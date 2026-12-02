use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omnifetch_convert::OmniConverter;
use omnifetch_core::{
    ContentFilter, Converter, DownloadKind, DownloadRequest, Downloader, EngineEvent,
    MediaExtractor, OmniError, PageScanMode, PageScanner, TaskId, TaskState,
};
use omnifetch_extractor::{
    GalleryDlExtractor, GitHubReleaseExtractor, RedditExtractor, YtDlpExtractor,
};
use omnifetch_http::HttpDownloader;
use omnifetch_scraper::OmniPageScanner;
use omnifetch_storage::StateStore;
use omnifetch_stream::StreamDownloader;
use omnifetch_torrent::{TorrentDownloader, resolve_ipfs_uri};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

/// Configuration for `OmniFetchEngine`.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub state_db_path: Option<PathBuf>,
    pub default_output_dir: PathBuf,
    pub max_concurrent_tasks: usize,
    pub ffmpeg_path: Option<PathBuf>,
    pub ytdlp_path: Option<PathBuf>,
    pub prevent_sleep_while_active: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            state_db_path: None,
            default_output_dir: PathBuf::from("./downloads"),
            max_concurrent_tasks: 4,
            ffmpeg_path: None,
            ytdlp_path: None,
            prevent_sleep_while_active: true,
        }
    }
}

struct TaskEntry {
    state: TaskState,
    request: DownloadRequest,
    handle: Option<JoinHandle<()>>,
}

struct EngineInner {
    config: EngineConfig,
    http: HttpDownloader,
    stream: StreamDownloader,
    torrent: TorrentDownloader,
    scraper: OmniPageScanner,
    ytdlp: YtDlpExtractor,
    gallery_dl: GalleryDlExtractor,
    github: GitHubReleaseExtractor,
    reddit: RedditExtractor,
    converter: OmniConverter,
    semaphore: Arc<Semaphore>,
    tasks: Mutex<HashMap<TaskId, TaskEntry>>,
    subscribers: Mutex<Vec<flume::Sender<EngineEvent>>>,
    wake_guard: Mutex<Option<keepawake::KeepAwake>>,
    active_count: Mutex<usize>,
}

/// Unified, UI-agnostic download & conversion orchestrator.
#[derive(Clone)]
pub struct OmniFetchEngine {
    inner: Arc<EngineInner>,
}

impl OmniFetchEngine {
    /// Initializes the engine and opens the SQLite state store (or in-memory DB if `None`).
    pub fn new(config: EngineConfig) -> Result<Self, OmniError> {
        let store = match &config.state_db_path {
            Some(path) => StateStore::open(path)?,
            None => StateStore::open_in_memory()?,
        };

        let mut ytdlp = YtDlpExtractor::new(config.default_output_dir.clone());
        if let Some(bin) = &config.ytdlp_path {
            ytdlp = ytdlp.with_executable(bin.clone());
        }

        let max_tasks = config.max_concurrent_tasks.max(1);
        let inner = EngineInner {
            http: HttpDownloader::new(store),
            stream: StreamDownloader::new(config.ffmpeg_path.clone()),
            torrent: TorrentDownloader::new(),
            scraper: OmniPageScanner::new(),
            ytdlp,
            gallery_dl: GalleryDlExtractor::new(config.default_output_dir.clone()),
            github: GitHubReleaseExtractor::new(config.default_output_dir.clone()),
            reddit: RedditExtractor::new(config.default_output_dir.clone()),
            converter: OmniConverter::new(config.ffmpeg_path.clone()),
            semaphore: Arc::new(Semaphore::new(max_tasks)),
            tasks: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(Vec::new()),
            wake_guard: Mutex::new(None),
            active_count: Mutex::new(0),
            config,
        };

        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    /// Subscribes to real-time `EngineEvent`s over a runtime-agnostic `flume` channel.
    pub fn subscribe(&self) -> flume::Receiver<EngineEvent> {
        let (tx, rx) = flume::unbounded();
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            subs.push(tx);
        }
        rx
    }

    /// Returns the last known state of `task_id`.
    pub fn task_state(&self, task_id: TaskId) -> Option<TaskState> {
        self.inner
            .tasks
            .lock()
            .ok()
            .and_then(|map| map.get(&task_id).map(|e| e.state))
    }

    /// Enqueues a single download request and returns its `TaskId`.
    pub async fn enqueue(&self, mut request: DownloadRequest) -> Result<TaskId, OmniError> {
        if request.url.starts_with("ipfs://") || request.url.starts_with("ipns://") {
            request.url = resolve_ipfs_uri(&request.url, None)?;
        }
        request.validate()?;

        let task_id = TaskId::new();
        {
            let mut tasks = self
                .inner
                .tasks
                .lock()
                .map_err(|_| OmniError::Storage("engine task table mutex poisoned".into()))?;
            tasks.insert(
                task_id,
                TaskEntry {
                    state: TaskState::Queued,
                    request: request.clone(),
                    handle: None,
                },
            );
        }

        let engine = self.clone();
        let handle = tokio::spawn(async move {
            engine.run_task(task_id, request).await;
        });

        if let Ok(mut tasks) = self.inner.tasks.lock()
            && let Some(entry) = tasks.get_mut(&task_id)
        {
            entry.handle = Some(handle);
        }

        Ok(task_id)
    }

    /// Enqueues a batch of download requests concurrently.
    pub async fn enqueue_bulk(
        &self,
        requests: Vec<DownloadRequest>,
    ) -> Result<Vec<TaskId>, OmniError> {
        let mut ids = Vec::with_capacity(requests.len());
        for req in requests {
            ids.push(self.enqueue(req).await?);
        }
        Ok(ids)
    }

    /// Scans a web-page URL (SSR or CSR), applies `filter`, and bulk-enqueues matched resources.
    pub async fn scan_and_enqueue(
        &self,
        url: &str,
        mode: PageScanMode,
        filter: ContentFilter,
        output_dir: PathBuf,
    ) -> Result<(TaskId, Vec<TaskId>), OmniError> {
        let scan_task_id = TaskId::new();
        let (tx, rx) = flume::unbounded();
        let forwarder = self.spawn_event_forwarder(rx);

        let discovered = self
            .inner
            .scraper
            .scan_page(scan_task_id, url, mode, &filter, tx)
            .await?;
        let _ = forwarder.await;

        let mut requests = Vec::with_capacity(discovered.len());
        for item in discovered {
            requests.push(DownloadRequest {
                url: item.url,
                output_dir: output_dir.clone(),
                filename_override: item.filename_hint,
                kind_hint: None,
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 8,
                speed_limit_bytes_per_second: None,
                post_process: Vec::new(),
                content_filter: None,
            });
        }

        let queued_ids = self.enqueue_bulk(requests).await?;
        Ok((scan_task_id, queued_ids))
    }

    /// Cancels an active or queued task.
    pub async fn cancel(&self, task_id: TaskId) -> Result<(), OmniError> {
        let handle = {
            let mut tasks = self
                .inner
                .tasks
                .lock()
                .map_err(|_| OmniError::Storage("engine task table mutex poisoned".into()))?;
            let entry = tasks
                .get_mut(&task_id)
                .ok_or_else(|| OmniError::InvalidInput {
                    reason: format!("unknown task_id {task_id}"),
                })?;
            let prev = entry.state;
            if entry.state.transition(TaskState::Cancelled).is_ok() {
                self.broadcast(EngineEvent::StateChanged {
                    task_id,
                    from: prev,
                    to: TaskState::Cancelled,
                });
            }
            entry.handle.take()
        };

        if let Some(h) = handle {
            h.abort();
        }
        Ok(())
    }

    /// Pauses an active or queued task while preserving `.omnifetch.part` and SQLite segments.
    pub async fn pause(&self, task_id: TaskId) -> Result<(), OmniError> {
        let handle = {
            let mut tasks = self
                .inner
                .tasks
                .lock()
                .map_err(|_| OmniError::Storage("engine task table mutex poisoned".into()))?;
            let entry = tasks
                .get_mut(&task_id)
                .ok_or_else(|| OmniError::InvalidInput {
                    reason: format!("unknown task_id {task_id}"),
                })?;
            let prev = entry.state;
            entry.state.transition(TaskState::Paused)?;
            self.broadcast(EngineEvent::StateChanged {
                task_id,
                from: prev,
                to: TaskState::Paused,
            });
            entry.handle.take()
        };

        if let Some(h) = handle {
            h.abort();
        }
        Ok(())
    }

    /// Resumes a paused task from persisted segments and `.omnifetch.part` state.
    pub async fn resume(&self, task_id: TaskId) -> Result<(), OmniError> {
        let request = {
            let mut tasks = self
                .inner
                .tasks
                .lock()
                .map_err(|_| OmniError::Storage("engine task table mutex poisoned".into()))?;
            let entry = tasks
                .get_mut(&task_id)
                .ok_or_else(|| OmniError::InvalidInput {
                    reason: format!("unknown task_id {task_id}"),
                })?;
            let prev = entry.state;
            entry.state.transition(TaskState::Queued)?;
            self.broadcast(EngineEvent::StateChanged {
                task_id,
                from: prev,
                to: TaskState::Queued,
            });
            entry.request.clone()
        };

        let engine = self.clone();
        let handle = tokio::spawn(async move {
            engine.run_task(task_id, request).await;
        });

        if let Ok(mut tasks) = self.inner.tasks.lock()
            && let Some(entry) = tasks.get_mut(&task_id)
        {
            entry.handle = Some(handle);
        }
        Ok(())
    }

    async fn run_task(&self, task_id: TaskId, request: DownloadRequest) {
        let _permit = match self.inner.semaphore.acquire().await {
            Ok(permit) => permit,
            Err(_) => return,
        };

        self.increment_active();
        let (tx, rx) = flume::unbounded();
        let forwarder = self.spawn_event_forwarder(rx);

        let outcome_res = self.execute_download(task_id, &request, tx.clone()).await;

        let final_res = match outcome_res {
            Ok(outcome) => {
                let mut current_path = outcome.output_path;
                if !request.post_process.is_empty() {
                    self.set_state(task_id, TaskState::PostProcessing);
                }
                let mut post_err = None;
                for step in &request.post_process {
                    match self
                        .inner
                        .converter
                        .apply(task_id, current_path.clone(), step, tx.clone())
                        .await
                    {
                        Ok(next_path) => current_path = next_path,
                        Err(err) => {
                            post_err = Some(err);
                            break;
                        }
                    }
                }
                match post_err {
                    Some(err) => Err(err),
                    None => Ok(current_path),
                }
            }
            Err(err) => Err(err),
        };

        drop(tx);
        let _ = forwarder.await;

        match final_res {
            Ok(final_path) => {
                self.set_state(task_id, TaskState::Completed);
                self.broadcast(EngineEvent::Completed {
                    task_id,
                    output_path: final_path.to_string_lossy().into_owned(),
                });
            }
            Err(err) => {
                self.set_state(task_id, TaskState::Failed);
                self.broadcast(EngineEvent::Failed {
                    task_id,
                    error_message: err.to_string(),
                    retryable: err.is_retryable(),
                });
            }
        }

        self.decrement_active();
    }

    async fn execute_download(
        &self,
        task_id: TaskId,
        request: &DownloadRequest,
        tx: flume::Sender<EngineEvent>,
    ) -> Result<omnifetch_core::DownloadOutcome, OmniError> {
        let kind = request.kind_hint.clone().unwrap_or_else(|| {
            classify_url(
                &request.url,
                &self.inner.ytdlp,
                &self.inner.gallery_dl,
                &self.inner.github,
                &self.inner.reddit,
            )
        });

        match kind {
            DownloadKind::Torrent | DownloadKind::Magnet => {
                self.inner.torrent.download(task_id, request, tx).await
            }
            DownloadKind::Hls | DownloadKind::Dash | DownloadKind::LiveStream => {
                self.inner.stream.download(task_id, request, tx).await
            }
            DownloadKind::PlatformMedia => {
                let extracted = if self.inner.github.can_extract(&request.url) {
                    self.inner.github.extract(&request.url).await?
                } else if self.inner.reddit.can_extract(&request.url) {
                    self.inner.reddit.extract(&request.url).await?
                } else if self.inner.gallery_dl.can_extract(&request.url) {
                    self.inner.gallery_dl.extract(&request.url).await?
                } else {
                    self.inner.ytdlp.extract(&request.url).await?
                };
                let first =
                    extracted
                        .into_iter()
                        .next()
                        .ok_or_else(|| OmniError::InvalidInput {
                            reason: "extractor returned no downloadable items".into(),
                        })?;
                let sub_kind = first.kind_hint.clone().unwrap_or(DownloadKind::Direct);
                if self.inner.stream.supports(&sub_kind) {
                    self.inner.stream.download(task_id, &first, tx).await
                } else {
                    self.inner.http.download(task_id, &first, tx).await
                }
            }
            _ => self.inner.http.download(task_id, request, tx).await,
        }
    }

    fn spawn_event_forwarder(&self, rx: flume::Receiver<EngineEvent>) -> JoinHandle<()> {
        let engine = self.clone();
        tokio::spawn(async move {
            while let Ok(ev) = rx.recv_async().await {
                if let EngineEvent::StateChanged { task_id, to, .. } = &ev {
                    engine.set_state(*task_id, *to);
                }
                engine.broadcast(ev);
            }
        })
    }

    fn set_state(&self, task_id: TaskId, next: TaskState) {
        if let Ok(mut tasks) = self.inner.tasks.lock()
            && let Some(entry) = tasks.get_mut(&task_id)
        {
            entry.state = next;
        }
    }

    fn broadcast(&self, event: EngineEvent) {
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            subs.retain(|tx| tx.send(event.clone()).is_ok());
        }
    }

    fn increment_active(&self) {
        if let Ok(mut count) = self.inner.active_count.lock() {
            *count += 1;
            if *count == 1
                && self.inner.config.prevent_sleep_while_active
                && let Ok(mut guard) = self.inner.wake_guard.lock()
                && guard.is_none()
            {
                *guard = keepawake::Builder::default()
                    .idle(true)
                    .reason("OmniFetch active downloads")
                    .app_name("OmniFetch")
                    .create()
                    .ok();
            }
        }
    }

    fn decrement_active(&self) {
        if let Ok(mut count) = self.inner.active_count.lock() {
            *count = count.saturating_sub(1);
            if *count == 0
                && let Ok(mut guard) = self.inner.wake_guard.lock()
            {
                *guard = None;
            }
        }
    }
}

fn classify_url(
    url: &str,
    ytdlp: &YtDlpExtractor,
    gallery_dl: &GalleryDlExtractor,
    github: &GitHubReleaseExtractor,
    reddit: &RedditExtractor,
) -> DownloadKind {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("magnet:") {
        DownloadKind::Magnet
    } else if lower.ends_with(".torrent") {
        DownloadKind::Torrent
    } else if lower.contains(".m3u8") {
        DownloadKind::Hls
    } else if lower.contains(".mpd") {
        DownloadKind::Dash
    } else if github.can_extract(url)
        || reddit.can_extract(url)
        || gallery_dl.can_extract(url)
        || ytdlp.can_extract(url)
    {
        DownloadKind::PlatformMedia
    } else {
        DownloadKind::Direct
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use axum::Router;
    use axum::response::Html;
    use axum::routing::get;
    use omnifetch_core::{
        ChecksumAlgorithm, ContentFilter, DownloadRequest, EngineEvent, MediaCategory,
        PageScanMode, PostProcessStep, TaskState,
    };
    use sha2::{Digest, Sha256};

    use super::{EngineConfig, OmniFetchEngine};

    #[tokio::test]
    async fn end_to_end_download_and_checksum_verification() {
        let payload = b"omnifetch-engine-end-to-end-payload".to_vec();
        let expected_sha = hex::encode(Sha256::digest(&payload));

        let app = Router::new().route(
            "/release.bin",
            get({
                let p = payload.clone();
                move || {
                    let body = p.clone();
                    async move { body }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let engine = OmniFetchEngine::new(EngineConfig {
            default_output_dir: dir.path().to_path_buf(),
            prevent_sleep_while_active: false,
            ..Default::default()
        })
        .expect("init engine");

        let rx = engine.subscribe();
        let task_id = engine
            .enqueue(DownloadRequest {
                url: format!("http://{addr}/release.bin"),
                output_dir: dir.path().to_path_buf(),
                filename_override: None,
                kind_hint: None,
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 2,
                speed_limit_bytes_per_second: None,
                post_process: vec![PostProcessStep::VerifyChecksum {
                    algorithm: ChecksumAlgorithm::Sha256,
                    expected_hex: expected_sha,
                }],
                content_filter: None,
            })
            .await
            .expect("enqueue");

        let completed_path = tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(ev) = rx.recv_async().await {
                match ev {
                    EngineEvent::Completed {
                        task_id: id,
                        output_path,
                    } if id == task_id => {
                        return output_path;
                    }
                    EngineEvent::Failed {
                        task_id: id,
                        error_message,
                        ..
                    } if id == task_id => {
                        panic!("task failed unexpectedly: {error_message}");
                    }
                    _ => {}
                }
            }
            panic!("event channel closed");
        })
        .await
        .expect("timeout");

        assert_eq!(engine.task_state(task_id), Some(TaskState::Completed));
        assert_eq!(std::fs::read(completed_path).expect("read"), payload);
    }

    #[tokio::test]
    async fn scan_and_enqueue_filters_only_documents_into_bulk_queue() {
        let html = r#"<html><body>
            <img src="/logo.png">
            <a href="/doc1.pdf">Doc 1</a>
            <a href="/doc2.pdf">Doc 2</a>
        </body></html>"#;

        let app = Router::new()
            .route("/", get(move || async move { Html(html) }))
            .route("/doc1.pdf", get(|| async { b"PDF-1".to_vec() }))
            .route("/doc2.pdf", get(|| async { b"PDF-2".to_vec() }))
            .route("/logo.png", get(|| async { b"PNG".to_vec() }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let engine = OmniFetchEngine::new(EngineConfig {
            default_output_dir: dir.path().to_path_buf(),
            prevent_sleep_while_active: false,
            ..Default::default()
        })
        .expect("init engine");

        let rx = engine.subscribe();
        let filter = ContentFilter {
            categories: vec![MediaCategory::Document],
            ..Default::default()
        };

        let (_scan_id, queued) = engine
            .scan_and_enqueue(
                &format!("http://{addr}/"),
                PageScanMode::SsrOnly,
                filter,
                dir.path().to_path_buf(),
            )
            .await
            .expect("scan and enqueue");

        assert_eq!(queued.len(), 2);

        let mut completed_count = 0usize;
        tokio::time::timeout(Duration::from_secs(5), async {
            while completed_count < 2 {
                if let Ok(EngineEvent::Completed { .. }) = rx.recv_async().await {
                    completed_count += 1;
                }
            }
        })
        .await
        .expect("bulk completion timeout");

        assert!(dir.path().join("doc1.pdf").exists());
        assert!(dir.path().join("doc2.pdf").exists());
        assert!(!dir.path().join("logo.png").exists());
    }
}
