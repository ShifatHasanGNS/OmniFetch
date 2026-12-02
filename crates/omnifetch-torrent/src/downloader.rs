use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions};
use omnifetch_core::{
    DownloadKind, DownloadOutcome, DownloadRequest, Downloader, EngineEvent, OmniError, TaskId,
    TaskProgress, TaskState,
};

/// BitTorrent & Magnet link downloader powered by `librqbit`.
#[derive(Default)]
pub struct TorrentDownloader {
    disable_dht: bool,
}

impl TorrentDownloader {
    pub fn new() -> Self {
        Self { disable_dht: false }
    }

    pub fn with_disable_dht(mut self, disable: bool) -> Self {
        self.disable_dht = disable;
        self
    }

    /// Starts a `librqbit` session in `output_dir` and returns its `Arc<Session>`.
    pub async fn start_session(
        &self,
        output_dir: &std::path::Path,
    ) -> Result<Arc<Session>, OmniError> {
        std::fs::create_dir_all(output_dir)?;
        let opts = SessionOptions {
            disable_dht: self.disable_dht,
            ..Default::default()
        };
        Session::new_with_opts(output_dir.to_path_buf(), opts)
            .await
            .map_err(|err| OmniError::Network {
                message: format!("failed to initialize BitTorrent session: {err}"),
                retryable: false,
            })
    }
}

#[async_trait]
impl Downloader for TorrentDownloader {
    fn supports(&self, kind: &DownloadKind) -> bool {
        matches!(kind, DownloadKind::Torrent | DownloadKind::Magnet)
    }

    async fn download(
        &self,
        task_id: TaskId,
        request: &DownloadRequest,
        events: flume::Sender<EngineEvent>,
    ) -> Result<DownloadOutcome, OmniError> {
        request.validate()?;
        let session = self.start_session(&request.output_dir).await?;

        let _ = events.send(EngineEvent::StateChanged {
            task_id,
            from: TaskState::Queued,
            to: TaskState::Downloading,
        });

        let add_opts = AddTorrentOptions {
            overwrite: true,
            ..Default::default()
        };

        let response = session
            .add_torrent(AddTorrent::from_url(&request.url), Some(add_opts))
            .await
            .map_err(|err| OmniError::Network {
                message: format!("failed to add torrent '{}': {err}", request.url),
                retryable: false,
            })?;

        let handle = match response {
            AddTorrentResponse::Added(_, handle)
            | AddTorrentResponse::AlreadyManaged(_, handle) => handle,
            AddTorrentResponse::ListOnly(_) => {
                return Err(OmniError::InvalidInput {
                    reason: "torrent added in list-only mode unexpectedly".into(),
                });
            }
        };

        let poll_handle = Arc::clone(&handle);
        let poll_events = events.clone();
        let poller = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            loop {
                interval.tick().await;
                let stats = poll_handle.stats();
                let speed_bytes_per_sec = stats
                    .live
                    .as_ref()
                    .map(|l| (l.download_speed.mbps * 125_000.0) as u64)
                    .unwrap_or(0);
                let _ = poll_events.send(EngineEvent::Progress(TaskProgress {
                    task_id,
                    downloaded_bytes: stats.progress_bytes,
                    total_bytes: Some(stats.total_bytes),
                    speed_bytes_per_second: speed_bytes_per_sec,
                    eta_seconds: None,
                    active_connections: 0,
                }));
                if stats.finished {
                    break;
                }
            }
        });

        handle
            .wait_until_completed()
            .await
            .map_err(|err| OmniError::Network {
                message: format!("torrent download failed: {err}"),
                retryable: false,
            })?;

        poller.abort();
        let total_bytes = handle.stats().total_bytes;
        let output_path = request.output_dir.clone();

        Ok(DownloadOutcome {
            task_id,
            output_path,
            total_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use omnifetch_core::{DownloadKind, Downloader};

    use super::TorrentDownloader;

    #[test]
    fn supports_torrent_and_magnet_only() {
        let dl = TorrentDownloader::new();
        assert!(dl.supports(&DownloadKind::Torrent));
        assert!(dl.supports(&DownloadKind::Magnet));
        assert!(!dl.supports(&DownloadKind::Direct));
    }

    #[tokio::test]
    async fn initializes_offline_session_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dl = TorrentDownloader::new().with_disable_dht(true);
        let session = dl.start_session(dir.path()).await.expect("start session");
        session.stop().await;
    }
}
