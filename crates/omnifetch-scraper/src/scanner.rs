use std::time::Duration;

use async_trait::async_trait;
use omnifetch_core::{
    ContentFilter, DiscoveredResource, EngineEvent, OmniError, PageScanMode, PageScanner, TaskId,
};
use reqwest::Client;

use crate::csr::scan_csr_page;
use crate::filter::{apply_content_filter, deduplicate_resources};
use crate::ssr::scan_ssr_html;

/// Dual-mode (SSR + CSR) web-page scanner with selective content-type filtering.
#[derive(Default)]
pub struct OmniPageScanner {
    scroll_steps: u32,
}

impl OmniPageScanner {
    pub fn new() -> Self {
        Self { scroll_steps: 2 }
    }

    pub fn with_scroll_steps(mut self, steps: u32) -> Self {
        self.scroll_steps = steps;
        self
    }
}

#[async_trait]
impl PageScanner for OmniPageScanner {
    async fn scan_page(
        &self,
        task_id: TaskId,
        url: &str,
        mode: PageScanMode,
        filter: &ContentFilter,
        events: flume::Sender<EngineEvent>,
    ) -> Result<Vec<DiscoveredResource>, OmniError> {
        filter.validate()?;

        let raw_items = match mode {
            PageScanMode::CsrBrowser => {
                scan_csr_page(url, filter.css_selector.as_deref(), self.scroll_steps).await?
            }
            PageScanMode::SsrOnly | PageScanMode::Auto => {
                let html = fetch_html(url).await?;
                let ssr = scan_ssr_html(url, &html, filter.css_selector.as_deref())?;
                if mode == PageScanMode::Auto && ssr.likely_csr_shell {
                    scan_csr_page(url, filter.css_selector.as_deref(), self.scroll_steps).await?
                } else {
                    ssr.resources
                }
            }
        };

        let total_scanned_count = raw_items.len();
        let deduped = deduplicate_resources(raw_items);
        let filtered = apply_content_filter(deduped, filter)?;

        let _ = events.send(EngineEvent::PageScanDiscovered {
            task_id,
            matched_count: filtered.len(),
            total_scanned_count,
        });

        Ok(filtered)
    }
}

async fn fetch_html(url: &str) -> Result<String, OmniError> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .user_agent("OmniFetch/0.1")
        .build()
        .map_err(|e| OmniError::Network {
            message: e.to_string(),
            retryable: false,
        })?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| OmniError::Network {
            message: e.to_string(),
            retryable: e.is_timeout() || e.is_connect(),
        })?;

    if !resp.status().is_success() {
        return Err(OmniError::HttpStatus {
            status_code: resp.status().as_u16(),
            message: format!("failed to fetch page {url}"),
            retry_after_seconds: None,
        });
    }

    resp.text().await.map_err(|e| OmniError::Network {
        message: e.to_string(),
        retryable: true,
    })
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::response::Html;
    use axum::routing::get;
    use omnifetch_core::{ContentFilter, MediaCategory, PageScanMode, PageScanner, TaskId};

    use super::OmniPageScanner;

    #[tokio::test]
    async fn scans_ssr_page_and_filters_only_documents() {
        let html = r#"
        <html><body>
          <img src="/banner.png">
          <a href="/files/report.pdf">Report</a>
          <a href="/files/report.pdf">Report Duplicate</a>
          <video src="/clips/intro.mp4"></video>
        </body></html>"#;

        let app = Router::new().route("/", get(move || async move { Html(html) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let scanner = OmniPageScanner::new();
        let (tx, rx) = flume::unbounded();
        let filter = ContentFilter {
            categories: vec![MediaCategory::Document],
            ..Default::default()
        };

        let results = scanner
            .scan_page(
                TaskId::new(),
                &format!("http://{addr}/"),
                PageScanMode::SsrOnly,
                &filter,
                tx,
            )
            .await
            .expect("scan");

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, format!("http://{addr}/files/report.pdf"));
        assert!(rx.try_recv().is_ok());
    }
}
