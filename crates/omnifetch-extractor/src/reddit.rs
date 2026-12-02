use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use omnifetch_core::{DownloadKind, DownloadRequest, MediaExtractor, OmniError};
use reqwest::Client;
use serde::Deserialize;
use url::Url;

#[derive(Debug, Deserialize)]
struct RedditListingWrapper {
    data: RedditListingData,
}

#[derive(Debug, Deserialize)]
struct RedditListingData {
    children: Vec<RedditChild>,
}

#[derive(Debug, Deserialize)]
struct RedditChild {
    data: RedditPostData,
}

#[derive(Debug, Deserialize)]
struct RedditPostData {
    title: Option<String>,
    url: Option<String>,
    is_video: Option<bool>,
    media: Option<RedditMedia>,
}

#[derive(Debug, Deserialize)]
struct RedditMedia {
    reddit_video: Option<RedditVideo>,
}

#[derive(Debug, Deserialize)]
struct RedditVideo {
    fallback_url: Option<String>,
    hls_url: Option<String>,
}

/// Native Rust extractor for Reddit posts (`reddit.com/r/.../comments/...`).
#[derive(Debug, Clone)]
pub struct RedditExtractor {
    output_dir: PathBuf,
}

impl RedditExtractor {
    pub fn new(output_dir: PathBuf) -> Self {
        Self { output_dir }
    }

    /// Parses Reddit `.json` listing array response into `DownloadRequest`s.
    pub fn requests_from_json(
        json_str: &str,
        output_dir: &Path,
    ) -> Result<Vec<DownloadRequest>, OmniError> {
        let listings: Vec<RedditListingWrapper> =
            serde_json::from_str(json_str).map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid Reddit JSON: {err}"),
            })?;

        let post = listings
            .first()
            .and_then(|l| l.data.children.first())
            .map(|c| &c.data)
            .ok_or_else(|| OmniError::InvalidInput {
                reason: "Reddit JSON contains no post data".into(),
            })?;

        let mut reqs = Vec::new();
        if post.is_video == Some(true)
            && let Some(video) = post.media.as_ref().and_then(|m| m.reddit_video.as_ref())
        {
            if let Some(hls) = &video.hls_url {
                reqs.push(DownloadRequest {
                    url: hls.clone(),
                    output_dir: output_dir.to_path_buf(),
                    filename_override: post.title.as_ref().map(|t| format!("{t}.mp4")),
                    kind_hint: Some(DownloadKind::Hls),
                    headers: BTreeMap::new(),
                    proxy_url: None,
                    connections_max: 8,
                    speed_limit_bytes_per_second: None,
                    post_process: Vec::new(),
                    content_filter: None,
                });
            } else if let Some(fallback) = &video.fallback_url {
                reqs.push(DownloadRequest {
                    url: fallback.clone(),
                    output_dir: output_dir.to_path_buf(),
                    filename_override: post.title.as_ref().map(|t| format!("{t}.mp4")),
                    kind_hint: Some(DownloadKind::Direct),
                    headers: BTreeMap::new(),
                    proxy_url: None,
                    connections_max: 4,
                    speed_limit_bytes_per_second: None,
                    post_process: Vec::new(),
                    content_filter: None,
                });
            }
        } else if let Some(direct) = &post.url {
            reqs.push(DownloadRequest {
                url: direct.clone(),
                output_dir: output_dir.to_path_buf(),
                filename_override: None,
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
                reason: "Reddit post has no downloadable media".into(),
            });
        }
        Ok(reqs)
    }
}

#[async_trait]
impl MediaExtractor for RedditExtractor {
    fn can_extract(&self, url: &str) -> bool {
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        (host == "reddit.com" || host.ends_with(".reddit.com"))
            && parsed.path().contains("/comments/")
    }

    async fn extract(&self, url: &str) -> Result<Vec<DownloadRequest>, OmniError> {
        let clean = url.split('?').next().unwrap_or(url).trim_end_matches('/');
        let json_url = format!("{clean}.json");

        let client = Client::builder()
            .user_agent("OmniFetch/0.1 (by /u/omnifetch)")
            .build()
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: false,
            })?;
        let resp = client
            .get(&json_url)
            .send()
            .await
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: e.is_timeout() || e.is_connect(),
            })?;
        if !resp.status().is_success() {
            return Err(OmniError::HttpStatus {
                status_code: resp.status().as_u16(),
                message: format!("Reddit JSON fetch failed for {json_url}"),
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
    use std::path::{Path, PathBuf};

    use omnifetch_core::{DownloadKind, MediaExtractor};

    use super::RedditExtractor;

    #[test]
    fn parses_reddit_video_hls_post() {
        let ext = RedditExtractor::new(PathBuf::from("/tmp"));
        assert!(ext.can_extract("https://www.reddit.com/r/rust/comments/abc123/demo/"));
        assert!(!ext.can_extract("https://example.com/comments/1"));

        let json = r#"[{
            "data": {
                "children": [{
                    "data": {
                        "title": "Cool Clip",
                        "is_video": true,
                        "media": {
                            "reddit_video": {
                                "hls_url": "https://v.redd.it/xyz/HLSPlaylist.m3u8"
                            }
                        }
                    }
                }]
            }
        }]"#;

        let reqs = RedditExtractor::requests_from_json(json, Path::new("/tmp")).expect("parse");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].kind_hint, Some(DownloadKind::Hls));
        assert_eq!(reqs[0].filename_override.as_deref(), Some("Cool Clip.mp4"));
    }
}
