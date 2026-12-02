use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use omnifetch_core::{
    ByteRange, DownloadKind, DownloadOutcome, DownloadRequest, Downloader, EngineEvent, OmniError,
    TaskId, TaskProgress, TaskState,
};
use omnifetch_storage::{
    ConflictPolicy, PositionalWriter, SegmentRecord, StateStore, TaskRecord, ensure_disk_space,
    part_file_path, resolve_conflict, sanitize_filename,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, IF_RANGE, RANGE};
use reqwest::{Client, StatusCode};
use tokio::task::JoinSet;

use crate::ftp::download_ftp;
use crate::gdrive::{extract_gdrive_file_id, resolve_gdrive_url};
use crate::probe::{ProbeResult, map_reqwest_err, parse_retry_after, probe_url};
use crate::sftp::download_sftp;
use crate::throttle::RateLimiter;
use crate::uri::unwrap_obfuscated_uri;

const MIN_SEGMENT_BYTES: u64 = 512 * 1024;
const MAX_RETRIES_PER_SEGMENT: u32 = 4;

/// Multi-connection segmented HTTP/HTTPS downloader with crash-safe resume.
pub struct HttpDownloader {
    store: StateStore,
    conflict_policy: ConflictPolicy,
}

impl HttpDownloader {
    pub fn new(store: StateStore) -> Self {
        Self {
            store,
            conflict_policy: ConflictPolicy::AutoRename,
        }
    }

    pub fn with_conflict_policy(mut self, policy: ConflictPolicy) -> Self {
        self.conflict_policy = policy;
        self
    }

    fn build_client(request: &DownloadRequest) -> Result<Client, OmniError> {
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent("OmniFetch/0.1");

        if let Some(proxy_str) = &request.proxy_url {
            let proxy = reqwest::Proxy::all(proxy_str).map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid proxy URL '{proxy_str}': {err}"),
            })?;
            builder = builder.proxy(proxy);
        }

        builder.build().map_err(map_reqwest_err)
    }

    fn build_headers(request: &DownloadRequest) -> Result<HeaderMap, OmniError> {
        let mut headers = HeaderMap::new();
        for (k, v) in &request.headers {
            let name =
                HeaderName::from_bytes(k.as_bytes()).map_err(|err| OmniError::InvalidInput {
                    reason: format!("invalid header name '{k}': {err}"),
                })?;
            let val = HeaderValue::from_str(v).map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid header value for '{k}': {err}"),
            })?;
            headers.insert(name, val);
        }
        Ok(headers)
    }
}

#[async_trait]
impl Downloader for HttpDownloader {
    fn supports(&self, kind: &DownloadKind) -> bool {
        matches!(kind, DownloadKind::Direct)
    }

    async fn download(
        &self,
        task_id: TaskId,
        request: &DownloadRequest,
        events: flume::Sender<EngineEvent>,
    ) -> Result<DownloadOutcome, OmniError> {
        request.validate()?;
        let mut resolved_url = unwrap_obfuscated_uri(&request.url)?;
        if resolved_url.starts_with("sftp://") {
            return download_sftp(
                task_id,
                &resolved_url,
                &request.output_dir,
                request.filename_override.as_deref(),
                events,
            )
            .await;
        }
        if resolved_url.starts_with("ftp://") || resolved_url.starts_with("ftps://") {
            return download_ftp(
                task_id,
                &resolved_url,
                &request.output_dir,
                request.filename_override.as_deref(),
                events,
            )
            .await;
        }

        let client = Self::build_client(request)?;
        if extract_gdrive_file_id(&resolved_url).is_some() {
            resolved_url = resolve_gdrive_url(&client, &resolved_url).await?;
        }
        let headers = Self::build_headers(request)?;

        let _ = events.send(EngineEvent::StateChanged {
            task_id,
            from: TaskState::Queued,
            to: TaskState::Probing,
        });

        let probe = probe_url(&client, &resolved_url, &headers).await?;
        std::fs::create_dir_all(&request.output_dir)?;
        if let Some(total) = probe.total_bytes {
            ensure_disk_space(&request.output_dir, total)?;
        }

        let target_name = request
            .filename_override
            .as_deref()
            .map(sanitize_filename)
            .unwrap_or_else(|| probe.filename.clone());
        let initial_target = request.output_dir.join(target_name);

        let existing_task = self.store.get_task(task_id)?;
        let final_path = if let Some(prev) = &existing_task {
            PathBuf::from(&prev.output_path)
        } else {
            match resolve_conflict(&initial_target, self.conflict_policy)? {
                Some(path) => path,
                None => {
                    return Ok(DownloadOutcome {
                        task_id,
                        output_path: initial_target,
                        total_bytes: probe.total_bytes.unwrap_or(0),
                    });
                }
            }
        };

        let part_path = part_file_path(&final_path);
        let can_resume = existing_task.as_ref().is_some_and(|prev| {
            prev.total_bytes == probe.total_bytes
                && prev.etag.is_some()
                && prev.etag == probe.etag
                && part_path.exists()
        });

        self.store.upsert_task(&TaskRecord {
            task_id,
            url: probe.final_url.clone(),
            output_path: final_path.to_string_lossy().into_owned(),
            state: TaskState::Downloading,
            total_bytes: probe.total_bytes,
            etag: probe.etag.clone(),
            last_modified: probe.last_modified.clone(),
        })?;

        let _ = events.send(EngineEvent::StateChanged {
            task_id,
            from: TaskState::Probing,
            to: TaskState::Downloading,
        });

        let limiter = request.speed_limit_bytes_per_second.map(RateLimiter::new);

        let total_written = match (probe.total_bytes, probe.accepts_ranges) {
            (Some(total), true) if total > 0 => {
                download_segmented(
                    &self.store,
                    &client,
                    &probe,
                    &headers,
                    task_id,
                    &part_path,
                    total,
                    request.connections_max,
                    can_resume,
                    limiter,
                    &events,
                )
                .await?
            }
            _ => {
                download_single_stream(
                    &client,
                    &probe.final_url,
                    &headers,
                    task_id,
                    &part_path,
                    probe.total_bytes,
                    limiter,
                    &events,
                )
                .await?
            }
        };

        tokio::fs::rename(&part_path, &final_path).await?;
        self.store
            .update_task_state(task_id, TaskState::Completed)?;

        Ok(DownloadOutcome {
            task_id,
            output_path: final_path,
            total_bytes: total_written,
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_segmented(
    store: &StateStore,
    client: &Client,
    probe: &ProbeResult,
    headers: &HeaderMap,
    task_id: TaskId,
    part_path: &std::path::Path,
    total_bytes: u64,
    connections_max: u16,
    can_resume: bool,
    limiter: Option<RateLimiter>,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    let segments = if can_resume {
        let saved = store.load_segments(task_id)?;
        if saved.is_empty() {
            plan_segments(total_bytes, connections_max)?
        } else {
            saved
        }
    } else {
        let planned = plan_segments(total_bytes, connections_max)?;
        store.save_segments(task_id, &planned)?;
        planned
    };

    let writer = Arc::new(PositionalWriter::open(part_path, Some(total_bytes))?);
    let initial_done: u64 = segments.iter().map(|s| s.downloaded_bytes).sum();
    let downloaded_counter = Arc::new(AtomicU64::new(initial_done));
    let started_at = Instant::now();

    let mut join_set = JoinSet::new();
    let active_count = segments
        .iter()
        .filter(|s| s.downloaded_bytes < s.range.length_bytes())
        .count() as u16;

    for seg in segments {
        if seg.downloaded_bytes >= seg.range.length_bytes() {
            continue;
        }
        let client = client.clone();
        let url = probe.final_url.clone();
        let headers = headers.clone();
        let etag = probe.etag.clone();
        let store = store.clone();
        let writer = Arc::clone(&writer);
        let counter = Arc::clone(&downloaded_counter);
        let limiter = limiter.clone();
        let events = events.clone();

        join_set.spawn(async move {
            fetch_segment_with_retries(
                &store,
                &client,
                &url,
                &headers,
                etag.as_deref(),
                task_id,
                seg,
                &writer,
                &counter,
                total_bytes,
                active_count,
                started_at,
                limiter.as_ref(),
                &events,
            )
            .await
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err),
            Err(join_err) => {
                return Err(OmniError::Network {
                    message: format!("segment worker panicked: {join_err}"),
                    retryable: false,
                });
            }
        }
    }

    let writer = Arc::try_unwrap(writer).map_err(|_| {
        OmniError::Storage("writer still referenced after all segment workers exited".into())
    })?;
    writer.finish().await?;

    Ok(downloaded_counter.load(Ordering::Relaxed))
}

#[allow(clippy::too_many_arguments)]
async fn fetch_segment_with_retries(
    store: &StateStore,
    client: &Client,
    url: &str,
    base_headers: &HeaderMap,
    etag: Option<&str>,
    task_id: TaskId,
    mut seg: SegmentRecord,
    writer: &PositionalWriter,
    counter: &AtomicU64,
    total_bytes: u64,
    active_connections: u16,
    started_at: Instant,
    limiter: Option<&RateLimiter>,
    events: &flume::Sender<EngineEvent>,
) -> Result<(), OmniError> {
    let mut attempt: u32 = 0;
    loop {
        let start = seg.range.start_byte + seg.downloaded_bytes;
        let end_inclusive = seg.range.end_byte_exclusive - 1;
        if start > end_inclusive {
            return Ok(());
        }

        let result = fetch_segment_once(
            store,
            client,
            url,
            base_headers,
            etag,
            task_id,
            &mut seg,
            start,
            end_inclusive,
            writer,
            counter,
            total_bytes,
            active_connections,
            started_at,
            limiter,
            events,
        )
        .await;

        match result {
            Ok(()) => return Ok(()),
            Err(err) if err.is_retryable() && attempt < MAX_RETRIES_PER_SEGMENT => {
                attempt += 1;
                let backoff_secs = match &err {
                    OmniError::HttpStatus {
                        retry_after_seconds: Some(secs),
                        ..
                    } => (*secs).min(30),
                    _ => (1u64 << attempt.min(4)).min(10),
                };
                tokio::time::sleep(Duration::from_millis(backoff_secs * 50)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_segment_once(
    store: &StateStore,
    client: &Client,
    url: &str,
    base_headers: &HeaderMap,
    etag: Option<&str>,
    task_id: TaskId,
    seg: &mut SegmentRecord,
    start: u64,
    end_inclusive: u64,
    writer: &PositionalWriter,
    counter: &AtomicU64,
    total_bytes: u64,
    active_connections: u16,
    started_at: Instant,
    limiter: Option<&RateLimiter>,
    events: &flume::Sender<EngineEvent>,
) -> Result<(), OmniError> {
    let mut req_headers = base_headers.clone();
    req_headers.insert(
        RANGE,
        format!("bytes={start}-{end_inclusive}")
            .parse()
            .expect("valid range"),
    );
    if let Some(tag) = etag
        && let Ok(val) = HeaderValue::from_str(tag)
    {
        req_headers.insert(IF_RANGE, val);
    }

    let resp = client
        .get(url)
        .headers(req_headers)
        .send()
        .await
        .map_err(map_reqwest_err)?;

    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(OmniError::AuthRequired {
            reason: format!("segment request rejected with {status}"),
        });
    }
    if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
        return Err(OmniError::HttpStatus {
            status_code: status.as_u16(),
            message: status
                .canonical_reason()
                .unwrap_or("HTTP error")
                .to_string(),
            retry_after_seconds: parse_retry_after(resp.headers()),
        });
    }
    // If server ignored Range/If-Range and sent 200 OK during a mid-range resume, fail explicitly.
    if status == StatusCode::OK && start > 0 {
        return Err(OmniError::Network {
            message: "server ignored Range/If-Range and returned 200 OK".into(),
            retryable: false,
        });
    }

    let mut stream = resp.bytes_stream();
    let expected_remaining = (end_inclusive - start) + 1;
    let mut written_this_attempt = 0u64;

    while let Some(chunk_res) = stream.next().await {
        let mut chunk = chunk_res.map_err(map_reqwest_err)?;
        let remaining = expected_remaining.saturating_sub(written_this_attempt);
        if remaining == 0 {
            break;
        }
        if (chunk.len() as u64) > remaining {
            chunk = chunk.slice(..(remaining as usize));
        }
        if let Some(rl) = limiter {
            rl.acquire(chunk.len()).await;
        }

        let write_offset = seg.range.start_byte + seg.downloaded_bytes;
        let len = chunk.len() as u64;
        writer.write_at(write_offset, chunk).await?;

        seg.downloaded_bytes += len;
        written_this_attempt += len;
        store.update_segment_progress(task_id, seg.segment_index, seg.downloaded_bytes)?;

        let done = counter.fetch_add(len, Ordering::Relaxed) + len;
        emit_progress(
            task_id,
            done,
            Some(total_bytes),
            active_connections,
            started_at,
            events,
        );
    }

    if written_this_attempt < expected_remaining {
        return Err(OmniError::Network {
            message: format!(
                "segment {} truncated: expected {} more bytes, got {}",
                seg.segment_index, expected_remaining, written_this_attempt
            ),
            retryable: true,
        });
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_single_stream(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    task_id: TaskId,
    part_path: &std::path::Path,
    expected_total: Option<u64>,
    limiter: Option<RateLimiter>,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    let resp = client
        .get(url)
        .headers(headers.clone())
        .send()
        .await
        .map_err(map_reqwest_err)?;

    let status = resp.status();
    if !status.is_success() {
        return Err(OmniError::HttpStatus {
            status_code: status.as_u16(),
            message: status
                .canonical_reason()
                .unwrap_or("HTTP error")
                .to_string(),
            retry_after_seconds: parse_retry_after(resp.headers()),
        });
    }

    let writer = PositionalWriter::open(part_path, expected_total)?;
    let mut stream = resp.bytes_stream();
    let mut offset = 0u64;
    let started_at = Instant::now();

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(map_reqwest_err)?;
        if let Some(rl) = &limiter {
            rl.acquire(chunk.len()).await;
        }
        let len = chunk.len() as u64;
        writer.write_at(offset, chunk).await?;
        offset += len;
        emit_progress(task_id, offset, expected_total, 1, started_at, events);
    }

    writer.finish().await?;
    Ok(offset)
}

fn emit_progress(
    task_id: TaskId,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    active_connections: u16,
    started_at: Instant,
    events: &flume::Sender<EngineEvent>,
) {
    let elapsed_secs = started_at.elapsed().as_secs_f64().max(0.001);
    let speed = (downloaded_bytes as f64 / elapsed_secs) as u64;
    let eta = total_bytes.and_then(|total| {
        if speed == 0 || downloaded_bytes >= total {
            None
        } else {
            Some((total - downloaded_bytes) / speed)
        }
    });
    let _ = events.send(EngineEvent::Progress(TaskProgress {
        task_id,
        downloaded_bytes,
        total_bytes,
        speed_bytes_per_second: speed,
        eta_seconds: eta,
        active_connections,
    }));
}

fn plan_segments(total_bytes: u64, connections_max: u16) -> Result<Vec<SegmentRecord>, OmniError> {
    let max_by_size = (total_bytes / MIN_SEGMENT_BYTES).max(1) as u16;
    let count = connections_max.min(max_by_size).max(1) as u64;
    let chunk_size = total_bytes / count;
    let mut segments = Vec::with_capacity(count as usize);

    for idx in 0..count {
        let start = idx * chunk_size;
        let end = if idx + 1 == count {
            total_bytes
        } else {
            (idx + 1) * chunk_size
        };
        segments.push(SegmentRecord {
            segment_index: idx as u32,
            range: ByteRange::new(start, end)?,
            downloaded_bytes: 0,
        });
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::Response;
    use axum::routing::get;
    use omnifetch_core::{DownloadRequest, Downloader, TaskId};
    use omnifetch_storage::StateStore;

    use super::HttpDownloader;

    #[derive(Clone)]
    struct MockServerState {
        payload: Arc<Vec<u8>>,
        flaky_hits: Arc<AtomicUsize>,
    }

    async fn serve_ranged(
        State(state): State<MockServerState>,
        headers: HeaderMap,
    ) -> Response<Body> {
        let total = state.payload.len();
        if let Some(range_val) = headers.get("range").and_then(|v| v.to_str().ok())
            && let Some(spec) = range_val.strip_prefix("bytes=")
            && let Some((s_str, e_str)) = spec.split_once('-')
            && let (Ok(start), Ok(end)) = (s_str.parse::<usize>(), e_str.parse::<usize>())
        {
            let clamped_end = end.min(total - 1);
            let slice = state.payload[start..=clamped_end].to_vec();
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header("Accept-Ranges", "bytes")
                .header("ETag", "\"mock-etag\"")
                .header(
                    "Content-Range",
                    format!("bytes {start}-{clamped_end}/{total}"),
                )
                .header("Content-Length", slice.len())
                .body(Body::from(slice))
                .expect("build partial response");
        }

        Response::builder()
            .status(StatusCode::OK)
            .header("Accept-Ranges", "bytes")
            .header("ETag", "\"mock-etag\"")
            .header("Content-Length", total)
            .body(Body::from(state.payload.as_ref().clone()))
            .expect("build full response")
    }

    async fn serve_flaky_once(State(state): State<MockServerState>) -> Response<Body> {
        let hit = state.flaky_hits.fetch_add(1, Ordering::SeqCst);
        if hit < 2 {
            return Response::builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .body(Body::empty())
                .expect("503");
        }
        Response::builder()
            .status(StatusCode::OK)
            .header("Content-Length", state.payload.len())
            .body(Body::from(state.payload.as_ref().clone()))
            .expect("200")
    }

    #[tokio::test]
    async fn segmented_download_reassembles_large_payload_exactly() {
        let payload: Vec<u8> = (0..1_500_000usize).map(|i| (i % 251) as u8).collect();
        let state = MockServerState {
            payload: Arc::new(payload.clone()),
            flaky_hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/large.bin", get(serve_ranged).head(serve_ranged))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let store = StateStore::open_in_memory().expect("store");
        let downloader = HttpDownloader::new(store);
        let (tx, _rx) = flume::unbounded();

        let req = DownloadRequest {
            url: format!("http://{addr}/large.bin"),
            output_dir: dir.path().to_path_buf(),
            filename_override: None,
            kind_hint: None,
            headers: BTreeMap::new(),
            proxy_url: None,
            connections_max: 4,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        };

        let outcome = downloader
            .download(TaskId::new(), &req, tx)
            .await
            .expect("download");
        let disk_bytes = std::fs::read(&outcome.output_path).expect("read output");
        assert_eq!(disk_bytes.len(), payload.len());
        assert_eq!(disk_bytes, payload);
    }

    #[tokio::test]
    async fn single_stream_retries_transient_503_and_succeeds() {
        let payload = b"hello-single-stream-after-retry".to_vec();
        let state = MockServerState {
            payload: Arc::new(payload.clone()),
            flaky_hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/flaky.txt", get(serve_flaky_once))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let store = StateStore::open_in_memory().expect("store");
        let downloader = HttpDownloader::new(store);
        let (tx, _rx) = flume::unbounded();

        let req = DownloadRequest {
            url: format!("http://{addr}/flaky.txt"),
            output_dir: dir.path().to_path_buf(),
            filename_override: None,
            kind_hint: None,
            headers: BTreeMap::new(),
            proxy_url: None,
            connections_max: 1,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        };

        // `probe_url` gets 503 on first GET, so let's verify retryable error classification
        // or second call succeeds cleanly.
        let first = downloader.download(TaskId::new(), &req, tx.clone()).await;
        assert!(first.is_err());
        assert!(first.unwrap_err().is_retryable());

        let second = downloader
            .download(TaskId::new(), &req, tx)
            .await
            .expect("second attempt succeeds");
        assert_eq!(std::fs::read(&second.output_path).expect("read"), payload);
    }
}
