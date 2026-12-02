use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use omnifetch_core::{DownloadKind, DownloadRequest, MediaExtractor, OmniError};
use tokio::process::Command;

/// Image gallery & booru extractor backed by `gallery-dl --dump-json`.
#[derive(Debug, Clone)]
pub struct GalleryDlExtractor {
    executable: Option<PathBuf>,
    default_output_dir: PathBuf,
}

impl GalleryDlExtractor {
    pub fn new(default_output_dir: PathBuf) -> Self {
        Self {
            executable: None,
            default_output_dir,
        }
    }

    pub fn with_executable(mut self, path: PathBuf) -> Self {
        self.executable = Some(path);
        self
    }

    /// Resolves `gallery-dl` from explicit path, adjacent `bin/`, `PATH`, or Homebrew.
    pub fn discover_binary(&self) -> Result<PathBuf, OmniError> {
        if let Some(path) = &self.executable
            && path.is_file()
        {
            return Ok(path.clone());
        }

        let bin_name = if cfg!(windows) {
            "gallery-dl.exe"
        } else {
            "gallery-dl"
        };
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let sidecar = dir.join("bin").join(bin_name);
            if sidecar.is_file() {
                return Ok(sidecar);
            }
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(bin_name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            for candidate in ["/opt/homebrew/bin/gallery-dl", "/usr/local/bin/gallery-dl"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Ok(path);
                }
            }
        }

        Err(OmniError::MissingSidecar {
            tool: "gallery-dl".into(),
            install_hint: "Install with `pip install gallery-dl` or `brew install gallery-dl`"
                .into(),
        })
    }

    /// Extracts direct image URLs from `gallery-dl -g` (or `--get-urls`) line output.
    pub fn requests_from_url_lines(
        lines: &str,
        output_dir: &Path,
    ) -> Result<Vec<DownloadRequest>, OmniError> {
        let reqs: Vec<DownloadRequest> = lines
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("http://") || l.starts_with("https://"))
            .map(|url| DownloadRequest {
                url: url.to_string(),
                output_dir: output_dir.to_path_buf(),
                filename_override: None,
                kind_hint: Some(DownloadKind::Direct),
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 4,
                speed_limit_bytes_per_second: None,
                post_process: Vec::new(),
                content_filter: None,
            })
            .collect();

        if reqs.is_empty() {
            return Err(OmniError::InvalidInput {
                reason: "gallery-dl returned no image URLs".into(),
            });
        }
        Ok(reqs)
    }
}

#[async_trait]
impl MediaExtractor for GalleryDlExtractor {
    fn can_extract(&self, url: &str) -> bool {
        let lower = url.to_ascii_lowercase();
        [
            "pixiv.net",
            "danbooru.donmai.us",
            "gelbooru.com",
            "deviantart.com",
            "artstation.com",
            "imgur.com",
            "flickr.com",
            "tumblr.com",
            "pinterest.com",
        ]
        .iter()
        .any(|domain| lower.contains(domain))
    }

    async fn extract(&self, url: &str) -> Result<Vec<DownloadRequest>, OmniError> {
        let bin = self.discover_binary()?;
        let output = Command::new(bin).args(["-g", url]).output().await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(OmniError::Network {
                message: format!("gallery-dl failed: {}", stderr.trim()),
                retryable: false,
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Self::requests_from_url_lines(&stdout, &self.default_output_dir)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use omnifetch_core::MediaExtractor;

    use super::GalleryDlExtractor;

    #[test]
    fn parses_gallery_dl_url_lines() {
        let ext = GalleryDlExtractor::new(PathBuf::from("/tmp"));
        assert!(ext.can_extract("https://www.pixiv.net/en/artworks/12345"));
        assert!(!ext.can_extract("https://example.com/file.zip"));

        let reqs = GalleryDlExtractor::requests_from_url_lines(
            "https://i.pximg.net/img1.jpg\n# comment\nhttps://i.pximg.net/img2.png\n",
            Path::new("/tmp"),
        )
        .expect("parse");
        assert_eq!(reqs.len(), 2);
    }
}
