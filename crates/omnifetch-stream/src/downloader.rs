use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use omnifetch_core::{
    DownloadKind, DownloadOutcome, DownloadRequest, Downloader, EngineEvent, OmniError, TaskId,
    TaskState,
};
use omnifetch_storage::sanitize_filename;
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::dash::download_dash;
use crate::hls::download_hls;
use crate::live::{record_live_hls, record_rtmp_rtsp};

/// Streaming downloader handling HLS (`.m3u8`) and MPEG-DASH (`.mpd`) manifests.
#[derive(Default)]
pub struct StreamDownloader {
    ffmpeg_path: Option<PathBuf>,
}

impl StreamDownloader {
    pub fn new(ffmpeg_path: Option<PathBuf>) -> Self {
        Self { ffmpeg_path }
    }
}

#[async_trait]
impl Downloader for StreamDownloader {
    fn supports(&self, kind: &DownloadKind) -> bool {
        matches!(
            kind,
            DownloadKind::Hls | DownloadKind::Dash | DownloadKind::LiveStream
        )
    }

    async fn download(
        &self,
        task_id: TaskId,
        request: &DownloadRequest,
        events: flume::Sender<EngineEvent>,
    ) -> Result<DownloadOutcome, OmniError> {
        request.validate()?;
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent("OmniFetch/0.1")
            .build()
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: false,
            })?;

        let mut headers = HeaderMap::new();
        for (k, v) in &request.headers {
            let name =
                HeaderName::from_bytes(k.as_bytes()).map_err(|e| OmniError::InvalidInput {
                    reason: format!("invalid header name '{k}': {e}"),
                })?;
            let val = HeaderValue::from_str(v).map_err(|e| OmniError::InvalidInput {
                reason: format!("invalid header value '{k}': {e}"),
            })?;
            headers.insert(name, val);
        }

        let filename = request
            .filename_override
            .as_deref()
            .map(sanitize_filename)
            .unwrap_or_else(|| "stream.mp4".to_string());
        let output_path = request.output_dir.join(filename);

        let _ = events.send(EngineEvent::StateChanged {
            task_id,
            from: TaskState::Queued,
            to: TaskState::Downloading,
        });

        let lower = request.url.to_ascii_lowercase();
        let is_dash =
            matches!(request.kind_hint, Some(DownloadKind::Dash)) || lower.contains(".mpd");
        let is_rtmp_rtsp = lower.starts_with("rtmp://")
            || lower.starts_with("rtmps://")
            || lower.starts_with("rtmpe://")
            || lower.starts_with("rtsp://");
        let is_live = matches!(request.kind_hint, Some(DownloadKind::LiveStream));

        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

        let total_bytes = if is_rtmp_rtsp {
            record_rtmp_rtsp(
                &request.url,
                &output_path,
                self.ffmpeg_path.as_deref(),
                cancel_rx,
            )
            .await?
        } else if is_dash {
            download_dash(
                task_id,
                &client,
                &request.url,
                &headers,
                &output_path,
                self.ffmpeg_path.as_deref(),
                &events,
            )
            .await?
        } else if is_live {
            record_live_hls(
                task_id,
                &client,
                &request.url,
                &headers,
                &output_path,
                self.ffmpeg_path.as_deref(),
                cancel_rx,
                &events,
            )
            .await?
        } else {
            download_hls(
                task_id,
                &client,
                &request.url,
                &headers,
                &output_path,
                request.connections_max as usize,
                self.ffmpeg_path.as_deref(),
                &events,
            )
            .await?
        };

        Ok(DownloadOutcome {
            task_id,
            output_path,
            total_bytes,
        })
    }
}
