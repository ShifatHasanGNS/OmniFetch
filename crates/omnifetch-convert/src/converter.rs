use std::path::PathBuf;

use async_trait::async_trait;
use omnifetch_core::{Converter, EngineEvent, OmniError, PostProcessStep, TaskId};

use crate::archive::extract_archive;
use crate::checksum::verify_file_checksum;
use crate::ffmpeg::FfmpegSidecar;
use crate::image_conv::convert_image;
use crate::subtitle::convert_subtitle;

/// Unified post-processing converter combining pure-Rust tools and the FFmpeg sidecar.
#[derive(Default)]
pub struct OmniConverter {
    ffmpeg_path: Option<PathBuf>,
}

impl OmniConverter {
    pub fn new(ffmpeg_path: Option<PathBuf>) -> Self {
        Self { ffmpeg_path }
    }
}

#[async_trait]
impl Converter for OmniConverter {
    async fn apply(
        &self,
        task_id: TaskId,
        input_path: PathBuf,
        step: &PostProcessStep,
        events: flume::Sender<EngineEvent>,
    ) -> Result<PathBuf, OmniError> {
        match step {
            PostProcessStep::VerifyChecksum {
                algorithm,
                expected_hex,
            } => {
                let algo = *algorithm;
                let expected = expected_hex.clone();
                let path = input_path.clone();
                tokio::task::spawn_blocking(move || verify_file_checksum(&path, algo, &expected))
                    .await
                    .map_err(|e| OmniError::Storage(e.to_string()))??;
                Ok(input_path)
            }
            PostProcessStep::MuxStreams {
                container,
                faststart,
            } => {
                let ffmpeg = FfmpegSidecar::discover(self.ffmpeg_path.as_deref())?;
                let out_path = input_path.with_extension(container.trim_start_matches('.'));
                if input_path.extension().and_then(|e| e.to_str()) == Some("txt") {
                    ffmpeg
                        .remux_concat(task_id, &input_path, &out_path, *faststart, &events)
                        .await
                } else {
                    Ok(input_path)
                }
            }
            PostProcessStep::ExtractAudio {
                format,
                bitrate_kbps,
                embed_thumbnail: _,
            } => {
                let ffmpeg = FfmpegSidecar::discover(self.ffmpeg_path.as_deref())?;
                ffmpeg
                    .extract_audio(task_id, &input_path, format, *bitrate_kbps, &events)
                    .await
            }
            PostProcessStep::ConvertImage {
                target_format,
                quality,
                strip_exif: _,
            } => {
                let fmt = target_format.clone();
                let q = *quality;
                tokio::task::spawn_blocking(move || convert_image(&input_path, &fmt, q))
                    .await
                    .map_err(|e| OmniError::Storage(e.to_string()))?
            }
            PostProcessStep::ConvertSubtitle { target_format } => {
                let fmt = target_format.clone();
                tokio::task::spawn_blocking(move || convert_subtitle(&input_path, &fmt))
                    .await
                    .map_err(|e| OmniError::Storage(e.to_string()))?
            }
            PostProcessStep::ExtractArchive {
                delete_archive_after,
            } => {
                let delete_after = *delete_archive_after;
                let dest_dir = input_path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(
                        input_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("extracted"),
                    );
                tokio::task::spawn_blocking(move || {
                    extract_archive(&input_path, &dest_dir, delete_after)
                })
                .await
                .map_err(|e| OmniError::Storage(e.to_string()))?
            }
        }
    }
}
