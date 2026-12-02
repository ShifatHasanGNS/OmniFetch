use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::OmniError;

/// Maximum parallel HTTP connections allowed per task to prevent socket exhaustion.
pub const MAX_CONNECTIONS_LIMIT: u16 = 128;

/// Unique identifier for a download or scan task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskId(pub Uuid);

impl TaskId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for TaskId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Strategy used when scanning a web-page URL for downloadable resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageScanMode {
    Auto,
    SsrOnly,
    CsrBrowser,
}

/// Classification of the resource being fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadKind {
    Direct,
    Hls,
    Dash,
    LiveStream,
    Torrent,
    Magnet,
    Metalink,
    WebPageScan { mode: PageScanMode },
    PlatformMedia,
    BlobCapture,
}

/// Inclusive-start, exclusive-end byte range `[start_byte, end_byte_exclusive)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteRange {
    pub start_byte: u64,
    pub end_byte_exclusive: u64,
}

impl ByteRange {
    /// Creates a validated non-empty byte range.
    pub fn new(start_byte: u64, end_byte_exclusive: u64) -> Result<Self, OmniError> {
        if start_byte >= end_byte_exclusive {
            return Err(OmniError::InvalidInput {
                reason: format!(
                    "byte range start ({start_byte}) must be strictly less than end ({end_byte_exclusive})"
                ),
            });
        }
        Ok(Self {
            start_byte,
            end_byte_exclusive,
        })
    }

    pub fn length_bytes(&self) -> u64 {
        self.end_byte_exclusive - self.start_byte
    }
}

/// High-level media category used by `ContentFilter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaCategory {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    All,
}

/// Filter rules for selective content-type downloading from a web-page URL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFilter {
    pub categories: Vec<MediaCategory>,
    pub extensions: Vec<String>,
    pub mime_prefixes: Vec<String>,
    pub bytes_min: Option<u64>,
    pub bytes_max: Option<u64>,
    pub width_min_px: Option<u32>,
    pub height_min_px: Option<u32>,
    pub url_regex: Option<String>,
    pub exclude_regex: Option<String>,
    pub css_selector: Option<String>,
}

impl ContentFilter {
    /// Validates that numeric bounds are consistent.
    pub fn validate(&self) -> Result<(), OmniError> {
        if let (Some(min_b), Some(max_b)) = (self.bytes_min, self.bytes_max)
            && min_b > max_b
        {
            return Err(OmniError::InvalidInput {
                reason: format!("bytes_min ({min_b}) cannot exceed bytes_max ({max_b})"),
            });
        }
        Ok(())
    }
}

/// Supported hash algorithms for download integrity verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChecksumAlgorithm {
    Md5,
    Sha1,
    Sha256,
    Blake3,
    Crc32,
}

/// Post-download conversion or verification step attached to a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostProcessStep {
    VerifyChecksum {
        algorithm: ChecksumAlgorithm,
        expected_hex: String,
    },
    MuxStreams {
        container: String,
        faststart: bool,
    },
    ExtractAudio {
        format: String,
        bitrate_kbps: Option<u32>,
        embed_thumbnail: bool,
    },
    ConvertImage {
        target_format: String,
        quality: Option<u8>,
        strip_exif: bool,
    },
    ConvertSubtitle {
        target_format: String,
    },
    ExtractArchive {
        delete_archive_after: bool,
    },
}

/// User-facing request to enqueue a download or web-page scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub url: String,
    pub output_dir: PathBuf,
    pub filename_override: Option<String>,
    pub kind_hint: Option<DownloadKind>,
    pub headers: BTreeMap<String, String>,
    pub proxy_url: Option<String>,
    pub connections_max: u16,
    pub speed_limit_bytes_per_second: Option<u64>,
    pub post_process: Vec<PostProcessStep>,
    pub content_filter: Option<ContentFilter>,
}

impl DownloadRequest {
    /// Validates request invariants before accepting into the queue.
    pub fn validate(&self) -> Result<(), OmniError> {
        if self.url.trim().is_empty() {
            return Err(OmniError::InvalidInput {
                reason: "URL cannot be empty".into(),
            });
        }
        // Allow non-HTTP schemes like magnet:, thunder://, ipfs://, ed2k://, etc.
        let parsed = Url::parse(&self.url).map_err(|err| OmniError::InvalidUrl {
            url: self.url.clone(),
            reason: err.to_string(),
        })?;
        if parsed.scheme().is_empty() {
            return Err(OmniError::InvalidUrl {
                url: self.url.clone(),
                reason: "URL scheme is required".into(),
            });
        }
        if self.output_dir.as_os_str().is_empty() {
            return Err(OmniError::InvalidInput {
                reason: "output_dir cannot be empty".into(),
            });
        }
        if self.connections_max == 0 || self.connections_max > MAX_CONNECTIONS_LIMIT {
            return Err(OmniError::InvalidInput {
                reason: format!(
                    "connections_max ({}) must be between 1 and {MAX_CONNECTIONS_LIMIT}",
                    self.connections_max
                ),
            });
        }
        if let Some(filter) = &self.content_filter {
            filter.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{ByteRange, ContentFilter, DownloadRequest, MAX_CONNECTIONS_LIMIT};

    fn sample_request(url: &str) -> DownloadRequest {
        DownloadRequest {
            url: url.into(),
            output_dir: PathBuf::from("/tmp/downloads"),
            filename_override: None,
            kind_hint: None,
            headers: BTreeMap::new(),
            proxy_url: None,
            connections_max: 8,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        }
    }

    #[test]
    fn byte_range_rejects_empty_or_inverted_bounds() {
        assert!(ByteRange::new(0, 0).is_err());
        assert!(ByteRange::new(100, 50).is_err());
        let valid = ByteRange::new(0, 1024).expect("valid range");
        assert_eq!(valid.length_bytes(), 1024);
    }

    #[test]
    fn download_request_validates_url_connections_and_filter() {
        assert!(
            sample_request("https://example.com/file.zip")
                .validate()
                .is_ok()
        );
        assert!(sample_request("magnet:?xt=urn:btih:abc").validate().is_ok());
        assert!(sample_request("").validate().is_err());
        assert!(sample_request("not a url").validate().is_err());

        let mut zero_conn = sample_request("https://example.com/a");
        zero_conn.connections_max = 0;
        assert!(zero_conn.validate().is_err());

        let mut too_many_conn = sample_request("https://example.com/a");
        too_many_conn.connections_max = MAX_CONNECTIONS_LIMIT + 1;
        assert!(too_many_conn.validate().is_err());

        let mut bad_filter = sample_request("https://example.com");
        bad_filter.content_filter = Some(ContentFilter {
            bytes_min: Some(1000),
            bytes_max: Some(500),
            ..Default::default()
        });
        assert!(bad_filter.validate().is_err());
    }
}
