use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use omnifetch_core::{DownloadKind, DownloadRequest, MediaExtractor, OmniError};
use reqwest::Client;
use serde::Deserialize;
use url::Url;

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    #[serde(default)]
    assets: Vec<GitHubAsset>,
    tarball_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// Native Rust extractor for GitHub Releases (`github.com/{owner}/{repo}/releases...`).
#[derive(Debug, Clone)]
pub struct GitHubReleaseExtractor {
    output_dir: PathBuf,
}

impl GitHubReleaseExtractor {
    pub fn new(output_dir: PathBuf) -> Self {
        Self { output_dir }
    }

    /// Converts a GitHub Releases web URL into its GitHub REST API endpoint.
    pub fn api_url_for(raw_url: &str) -> Option<String> {
        let parsed = Url::parse(raw_url).ok()?;
        if !parsed.host_str()?.eq_ignore_ascii_case("github.com") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.collect();
        if segs.len() < 3 || segs[2] != "releases" {
            return None;
        }
        let owner = segs[0];
        let repo = segs[1];
        if segs.get(3).copied() == Some("tag")
            && let Some(tag) = segs.get(4)
        {
            return Some(format!(
                "https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}"
            ));
        }
        Some(format!(
            "https://api.github.com/repos/{owner}/{repo}/releases/latest"
        ))
    }

    /// Parses a GitHub Release JSON object into `DownloadRequest`s for all assets.
    pub fn requests_from_json(
        json_str: &str,
        output_dir: &Path,
    ) -> Result<Vec<DownloadRequest>, OmniError> {
        let release: GitHubRelease =
            serde_json::from_str(json_str).map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid GitHub release JSON: {err}"),
            })?;

        let mut reqs: Vec<DownloadRequest> = release
            .assets
            .into_iter()
            .map(|asset| DownloadRequest {
                url: asset.browser_download_url,
                output_dir: output_dir.to_path_buf(),
                filename_override: Some(asset.name),
                kind_hint: Some(DownloadKind::Direct),
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 8,
                speed_limit_bytes_per_second: None,
                post_process: Vec::new(),
                content_filter: None,
            })
            .collect();

        if reqs.is_empty()
            && let Some(tarball) = release.tarball_url
        {
            reqs.push(DownloadRequest {
                url: tarball,
                output_dir: output_dir.to_path_buf(),
                filename_override: Some("source.tar.gz".into()),
                kind_hint: Some(DownloadKind::Direct),
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 4,
                speed_limit_bytes_per_second: None,
                post_process: Vec::new(),
                content_filter: None,
            });
        }

        if reqs.is_empty() {
            return Err(OmniError::InvalidInput {
                reason: "GitHub release contains no downloadable assets".into(),
            });
        }
        Ok(reqs)
    }
}

#[async_trait]
impl MediaExtractor for GitHubReleaseExtractor {
    fn can_extract(&self, url: &str) -> bool {
        Self::api_url_for(url).is_some()
    }

    async fn extract(&self, url: &str) -> Result<Vec<DownloadRequest>, OmniError> {
        let api_url = Self::api_url_for(url).ok_or_else(|| OmniError::InvalidUrl {
            url: url.to_string(),
            reason: "not a GitHub Releases URL".into(),
        })?;

        let client = Client::builder()
            .user_agent("OmniFetch/0.1")
            .build()
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: false,
            })?;
        let resp = client
            .get(&api_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: e.is_timeout() || e.is_connect(),
            })?;
        if !resp.status().is_success() {
            return Err(OmniError::HttpStatus {
                status_code: resp.status().as_u16(),
                message: format!("GitHub API error for {api_url}"),
                retry_after_seconds: None,
            });
        }
        let body = resp.text().await.map_err(|e| OmniError::Network {
            message: e.to_string(),
            retryable: true,
        })?;
        Self::requests_from_json(&body, &self.output_dir)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::GitHubReleaseExtractor;

    #[test]
    fn maps_release_urls_and_parses_assets_json() {
        assert_eq!(
            GitHubReleaseExtractor::api_url_for("https://github.com/yt-dlp/yt-dlp/releases/latest")
                .as_deref(),
            Some("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
        );
        assert_eq!(
            GitHubReleaseExtractor::api_url_for(
                "https://github.com/aria2/aria2/releases/tag/release-1.37.0"
            )
            .as_deref(),
            Some("https://api.github.com/repos/aria2/aria2/releases/tags/release-1.37.0")
        );

        let json = r#"{
            "assets": [
                {"name": "app-macos.dmg", "browser_download_url": "https://github.com/o/r/releases/download/v1/app-macos.dmg"}
            ]
        }"#;
        let reqs = GitHubReleaseExtractor::requests_from_json(json, Path::new("/tmp"))
            .expect("parse assets");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].filename_override.as_deref(), Some("app-macos.dmg"));
    }
}
