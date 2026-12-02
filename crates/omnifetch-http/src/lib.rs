//! Multi-connection segmented HTTP/HTTPS downloader, Metalink parser, URI unwrapper, and Mega crypto.

pub mod debrid;
pub mod downloader;
pub mod ftp;
pub mod gdrive;
pub mod mega;
pub mod metalink;
pub mod probe;
pub mod sftp;
pub mod throttle;
pub mod uri;

pub use debrid::{DebridProvider, unrestrict_debrid_link};
pub use downloader::HttpDownloader;
pub use ftp::download_ftp;
pub use gdrive::{extract_gdrive_confirm_url, extract_gdrive_file_id, resolve_gdrive_url};
pub use mega::{MegaFileKey, decrypt_ctr_chunk};
pub use metalink::{MetalinkFile, MetalinkHash, MetalinkUrl, parse_metalink};
pub use probe::{ProbeResult, probe_url};
pub use sftp::download_sftp;
pub use throttle::RateLimiter;
pub use uri::unwrap_obfuscated_uri;
