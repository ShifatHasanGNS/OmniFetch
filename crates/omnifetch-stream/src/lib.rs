//! HLS (`.m3u8` + AES-128) and MPEG-DASH (`.mpd`) streaming downloader and muxer.

pub mod dash;
pub mod downloader;
pub mod hls;

pub use dash::download_dash;
pub use downloader::StreamDownloader;
pub use hls::{decrypt_aes128_cbc, download_hls};
