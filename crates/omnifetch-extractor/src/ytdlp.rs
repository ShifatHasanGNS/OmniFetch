use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use omnifetch_core::{DownloadKind, DownloadRequest, MediaExtractor, OmniError};
use serde::Deserialize;
use tokio::process::Command;

/// Structured subset of `yt-dlp --dump-single-json` output.
#[derive(Debug, Clone, Deserialize)]
pub struct YtDlpMetadata {
    pub title: Option<String>,
    pub url: Option<String>,
    pub protocol: Option<String>,
    #[serde(default)]
    pub formats: Vec<YtDlpFormat>,
    #[serde(default)]
    pub entries: Vec<YtDlpMetadata>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct YtDlpFormat {
    pub format_id: Option<String>,
    pub url: Option<String>,
    pub ext: Option<String>,
    pub protocol: Option<String>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub tbr: Option<f64>,
    #[serde(default)]
    pub http_headers: BTreeMap<String, String>,
}

/// Platform media extractor backed by `yt-dlp --dump-single-json`.
#[derive(Debug, Clone)]
pub struct YtDlpExtractor {
    executable: Option<PathBuf>,
    default_output_dir: PathBuf,
    cookies_file: Option<PathBuf>,
}

impl YtDlpExtractor {
    pub fn new(default_output_dir: PathBuf) -> Self {
        Self {
            executable: None,
            default_output_dir,
            cookies_file: None,
        }
    }

    pub fn with_executable(mut self, path: PathBuf) -> Self {
        self.executable = Some(path);
        self
    }

    pub fn with_cookies_file(mut self, path: PathBuf) -> Self {
        self.cookies_file = Some(path);
        self
    }

    /// Resolves `yt-dlp` from explicit path, adjacent `bin/`, `PATH`, or Homebrew.
    pub fn discover_binary(&self) -> Result<PathBuf, OmniError> {
        if let Some(path) = &self.executable
            && path.is_file()
        {
            return Ok(path.clone());
        }

        let bin_name = if cfg!(windows) {
            "yt-dlp.exe"
        } else {
            "yt-dlp"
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
            for candidate in ["/opt/homebrew/bin/yt-dlp", "/usr/local/bin/yt-dlp"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Ok(path);
                }
            }
        }

        Err(OmniError::MissingSidecar {
            tool: "yt-dlp".into(),
            install_hint:
                "Install with `pip install \"yt-dlp[default,curl-cffi]\"` or `brew install yt-dlp`"
                    .into(),
        })
    }

    /// Parses `yt-dlp --dump-single-json` output into one or more `DownloadRequest`s.
    pub fn requests_from_json(
        &self,
        json_str: &str,
        output_dir: &Path,
    ) -> Result<Vec<DownloadRequest>, OmniError> {
        let meta: YtDlpMetadata =
            serde_json::from_str(json_str).map_err(|err| OmniError::InvalidInput {
                reason: format!("failed to parse yt-dlp JSON: {err}"),
            })?;

        let mut requests = Vec::new();
        collect_requests(&meta, output_dir, &mut requests);
        if requests.is_empty() {
            return Err(OmniError::InvalidInput {
                reason: "yt-dlp returned no downloadable formats".into(),
            });
        }
        Ok(requests)
    }
}

#[async_trait]
impl MediaExtractor for YtDlpExtractor {
    fn can_extract(&self, url: &str) -> bool {
        let lower = url.to_ascii_lowercase();
        [
            "youtube.com",
            "youtu.be",
            "facebook.com",
            "fb.watch",
            "instagram.com",
            "twitter.com",
            "x.com",
            "tiktok.com",
            "twitch.tv",
            "vimeo.com",
            "reddit.com",
            "soundcloud.com",
        ]
        .iter()
        .any(|domain| lower.contains(domain))
    }

    async fn extract(&self, url: &str) -> Result<Vec<DownloadRequest>, OmniError> {
        let bin = self.discover_binary()?;
        let mut cmd = Command::new(bin);
        cmd.args(["--dump-single-json", "--no-warnings", "--flat-playlist"]);
        if let Some(cookies) = &self.cookies_file {
            cmd.arg("--cookies").arg(cookies);
        }
        cmd.arg(url);

        let output = cmd.output().await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("Sign in") || stderr.contains("cookies") {
                return Err(OmniError::AuthRequired {
                    reason: stderr.trim().to_string(),
                });
            }
            return Err(OmniError::Network {
                message: format!("yt-dlp failed: {}", stderr.trim()),
                retryable: false,
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        self.requests_from_json(&stdout, &self.default_output_dir)
    }
}

fn collect_requests(meta: &YtDlpMetadata, output_dir: &Path, out: &mut Vec<DownloadRequest>) {
    if !meta.entries.is_empty() {
        for entry in &meta.entries {
            collect_requests(entry, output_dir, out);
        }
        return;
    }

    // Prefer a combined video+audio format if available, otherwise fall back to best bitrate format or top-level URL.
    let best_fmt = meta
        .formats
        .iter()
        .filter(|f| f.url.is_some())
        .max_by(|a, b| {
            let a_both = is_combined(a);
            let b_both = is_combined(b);
            a_both
                .cmp(&b_both)
                .then_with(|| a.tbr.unwrap_or(0.0).total_cmp(&b.tbr.unwrap_or(0.0)))
        });

    if let Some(fmt) = best_fmt
        && let Some(fmt_url) = &fmt.url
    {
        let kind = classify_protocol(fmt.protocol.as_deref(), fmt_url);
        let filename_override = meta.title.as_ref().map(|t| {
            let ext = fmt.ext.as_deref().unwrap_or("mp4");
            format!("{t}.{ext}")
        });
        out.push(DownloadRequest {
            url: fmt_url.clone(),
            output_dir: output_dir.to_path_buf(),
            filename_override,
            kind_hint: Some(kind),
            headers: fmt.http_headers.clone(),
            proxy_url: None,
            connections_max: 8,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        });
    } else if let Some(direct_url) = &meta.url {
        let kind = classify_protocol(meta.protocol.as_deref(), direct_url);
        out.push(DownloadRequest {
            url: direct_url.clone(),
            output_dir: output_dir.to_path_buf(),
            filename_override: meta.title.clone(),
            kind_hint: Some(kind),
            headers: BTreeMap::new(),
            proxy_url: None,
            connections_max: 8,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        });
    }
}

fn is_combined(fmt: &YtDlpFormat) -> bool {
    let has_v = fmt.vcodec.as_deref().is_some_and(|v| v != "none");
    let has_a = fmt.acodec.as_deref().is_some_and(|a| a != "none");
    has_v && has_a
}

fn classify_protocol(proto: Option<&str>, url: &str) -> DownloadKind {
    let p = proto.unwrap_or_default().to_ascii_lowercase();
    let u = url.to_ascii_lowercase();
    if p.contains("m3u8") || u.contains(".m3u8") {
        DownloadKind::Hls
    } else if p.contains("dash") || u.contains(".mpd") {
        DownloadKind::Dash
    } else {
        DownloadKind::Direct
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use omnifetch_core::{DownloadKind, MediaExtractor};

    use super::YtDlpExtractor;

    #[test]
    fn parses_ytdlp_json_and_picks_best_combined_format() {
        let json = r#"{
            "title": "Sample Video",
            "formats": [
                {"format_id": "137", "url": "https://cdn.test/v.mp4", "ext": "mp4", "vcodec": "avc1", "acodec": "none", "tbr": 4000.0},
                {"format_id": "22", "url": "https://cdn.test/720p.mp4", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "tbr": 1500.0, "protocol": "https"}
            ]
        }"#;

        let extractor = YtDlpExtractor::new(PathBuf::from("/tmp"));
        assert!(extractor.can_extract("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(extractor.can_extract("https://x.com/user/status/123"));
        assert!(!extractor.can_extract("https://example.com/file.zip"));

        let reqs = extractor
            .requests_from_json(json, std::path::Path::new("/tmp"))
            .expect("parse json");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].url, "https://cdn.test/720p.mp4");
        assert_eq!(
            reqs[0].filename_override.as_deref(),
            Some("Sample Video.mp4")
        );
        assert_eq!(reqs[0].kind_hint, Some(DownloadKind::Direct));
    }
}
