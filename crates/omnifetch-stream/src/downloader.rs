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

        let is_dash = matches!(request.kind_hint, Some(DownloadKind::Dash))
            || request.url.to_ascii_lowercase().contains(".mpd");

        let total_bytes = if is_dash {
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
