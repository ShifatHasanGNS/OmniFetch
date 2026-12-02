//! Post-download verification, archive extraction, image/subtitle conversion, and FFmpeg muxing.

pub mod archive;
pub mod checksum;
pub mod converter;
pub mod ffmpeg;
pub mod image_conv;
pub mod subtitle;

pub use archive::extract_archive;
pub use checksum::{compute_file_checksum, verify_file_checksum};
pub use converter::OmniConverter;
pub use ffmpeg::FfmpegSidecar;
pub use image_conv::convert_image;
pub use subtitle::convert_subtitle;
