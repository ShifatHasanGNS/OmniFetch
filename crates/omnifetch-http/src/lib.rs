//! Multi-connection segmented HTTP/HTTPS downloader, Metalink parser, URI unwrapper, and Mega crypto.

pub mod downloader;
pub mod mega;
pub mod metalink;
pub mod probe;
pub mod throttle;
pub mod uri;

pub use downloader::HttpDownloader;
pub use mega::{MegaFileKey, decrypt_ctr_chunk};
pub use metalink::{MetalinkFile, MetalinkHash, MetalinkUrl, parse_metalink};
pub use probe::{ProbeResult, probe_url};
pub use throttle::RateLimiter;
pub use uri::unwrap_obfuscated_uri;
