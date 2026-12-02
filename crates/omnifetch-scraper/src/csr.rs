use std::path::{Path, PathBuf};
use std::time::Duration;

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::network::{
    EventRequestWillBeSent, EventResponseReceived,
};
use chromiumoxide::cdp::browser_protocol::page::{CaptureSnapshotParams, PrintToPdfParams};
use futures_util::StreamExt;
use omnifetch_core::{DiscoveredResource, OmniError};

/// JavaScript init hook injected before page load to record `MediaSource` (`blob:`) chunks.
pub const MSE_BLOB_HOOK_JS: &str = r#"
(() => {
    window.__omnifetchMseChunks = [];
    const origAppend = SourceBuffer.prototype.appendBuffer;
    SourceBuffer.prototype.appendBuffer = function(data) {
        try {
            const copy = new Uint8Array(data instanceof ArrayBuffer ? data : data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength));
            window.__omnifetchMseChunks.push(Array.from(copy));
        } catch (_) {}
        return origAppend.apply(this, arguments);
    };
})();
"#;

/// Discovers an installed Chromium/Chrome/Edge binary on macOS or Windows 11.
pub fn discover_chromium_binary() -> Result<PathBuf, OmniError> {
    #[cfg(target_os = "macos")]
    let candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];

    #[cfg(target_os = "windows")]
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
    ];

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = ["/usr/bin/chromium", "/usr/bin/google-chrome"];

    for path_str in candidates {
        let path = PathBuf::from(path_str);
        if path.is_file() {
            return Ok(path);
        }
    }

    Err(OmniError::MissingSidecar {
        tool: "chromium".into(),
        install_hint:
            "Install Google Chrome, Chromium, Brave, or Microsoft Edge for CSR page scanning".into(),
    })
}

/// Renders a CSR/SPA page in headless Chromium, sniffing network media and rendered DOM elements.
pub async fn scan_csr_page(
    url: &str,
    css_selector: Option<&str>,
    scroll_steps: u32,
) -> Result<Vec<DiscoveredResource>, OmniError> {
    let chrome_exe = discover_chromium_binary()?;
    let config = BrowserConfig::builder()
        .chrome_executable(chrome_exe)
        .no_sandbox()
        .build()
        .map_err(|err| {
            OmniError::Storage(format!("failed to configure headless browser: {err}"))
        })?;

    let (mut browser, mut handler) =
        Browser::launch(config)
            .await
            .map_err(|err| OmniError::Network {
                message: format!("failed to launch headless browser: {err}"),
                retryable: false,
            })?;

    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });

    let page = browser
        .new_page("about:blank")
        .await
        .map_err(|err| OmniError::Network {
            message: format!("failed to create browser page: {err}"),
            retryable: false,
        })?;

    let mut req_events = page
        .event_listener::<EventRequestWillBeSent>()
        .await
        .map_err(|err| OmniError::Storage(err.to_string()))?;
    let mut resp_events = page
        .event_listener::<EventResponseReceived>()
        .await
        .map_err(|err| OmniError::Storage(err.to_string()))?;

    page.goto(url).await.map_err(|err| OmniError::Network {
        message: format!("navigation failed for {url}: {err}"),
        retryable: true,
    })?;

    // Wait briefly for JS hydration and optionally scroll to trigger lazy-loaded media.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for _ in 0..scroll_steps.min(10) {
        let _ = page
            .evaluate("window.scrollTo(0, document.body.scrollHeight);")
            .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let mut collected: Vec<DiscoveredResource> = Vec::new();
    while let Ok(Some(ev)) =
        tokio::time::timeout(Duration::from_millis(10), req_events.next()).await
    {
        let req_url = ev.request.url.clone();
        if looks_like_media_or_doc(&req_url) {
            collected.push(DiscoveredResource {
                url: req_url,
                filename_hint: None,
                mime_type: None,
                content_length_bytes: None,
                width_px: None,
                height_px: None,
            });
        }
    }
    while let Ok(Some(ev)) =
        tokio::time::timeout(Duration::from_millis(10), resp_events.next()).await
    {
        let mime = ev.response.mime_type.clone();
        if is_interesting_mime(&mime) {
            collected.push(DiscoveredResource {
                url: ev.response.url.clone(),
                filename_hint: None,
                mime_type: Some(mime),
                content_length_bytes: None,
                width_px: None,
                height_px: None,
            });
        }
    }

    let scope_expr = css_selector
        .map(|s| format!("document.querySelectorAll({:?})", s))
        .unwrap_or_else(|| "[document]".to_string());
    let dom_script = format!(
        r#"(() => {{
            const roots = {scope_expr};
            const urls = [];
            for (const root of roots) {{
                for (const el of root.querySelectorAll('a[href], img[src], video[src], audio[src], source[src]')) {{
                    const u = el.href || el.src || el.currentSrc;
                    if (u && !u.startsWith('javascript:')) urls.push(u);
                }}
            }}
            return urls;
        }})()"#
    );

    if let Ok(eval) = page.evaluate(dom_script).await
        && let Ok(dom_urls) = eval.into_value::<Vec<String>>()
    {
        for u in dom_urls {
            collected.push(DiscoveredResource {
                url: u,
                filename_hint: None,
                mime_type: None,
                content_length_bytes: None,
                width_px: None,
                height_px: None,
            });
        }
    }

    let _ = browser.close().await;
    handler_task.abort();
    Ok(collected)
}

fn looks_like_media_or_doc(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    [
        ".m3u8", ".mpd", ".mp4", ".webm", ".mp3", ".pdf", ".zip", ".png", ".jpg", ".webp",
    ]
    .iter()
    .any(|ext| lower.contains(ext))
}

fn is_interesting_mime(mime: &str) -> bool {
    mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == "application/pdf"
        || mime == "application/vnd.apple.mpegurl"
        || mime == "application/dash+xml"
}

/// Renders `url` in headless Chromium and saves a PDF via CDP `Page.printToPDF`.
pub async fn capture_page_pdf(url: &str, output_path: &Path) -> Result<PathBuf, OmniError> {
    let chrome_exe = discover_chromium_binary()?;
    let config = BrowserConfig::builder()
        .chrome_executable(chrome_exe)
        .no_sandbox()
        .build()
        .map_err(|err| {
            OmniError::Storage(format!("failed to configure headless browser: {err}"))
        })?;

    let (mut browser, mut handler) =
        Browser::launch(config)
            .await
            .map_err(|err| OmniError::Network {
                message: format!("failed to launch headless browser: {err}"),
                retryable: false,
            })?;

    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });

    let page = browser
        .new_page(url)
        .await
        .map_err(|err| OmniError::Network {
            message: format!("failed to open page {url}: {err}"),
            retryable: true,
        })?;
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let pdf_bytes = page
        .pdf(PrintToPdfParams::default())
        .await
        .map_err(|err| OmniError::Storage(format!("CDP printToPDF failed: {err}")))?;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    tokio::fs::write(output_path, pdf_bytes).await?;

    let _ = browser.close().await;
    handler_task.abort();
    Ok(output_path.to_path_buf())
}

/// Renders `url` in headless Chromium and saves a single-file `.mhtml` snapshot via CDP.
pub async fn capture_page_mhtml(url: &str, output_path: &Path) -> Result<PathBuf, OmniError> {
    let chrome_exe = discover_chromium_binary()?;
    let config = BrowserConfig::builder()
        .chrome_executable(chrome_exe)
        .no_sandbox()
        .build()
        .map_err(|err| {
            OmniError::Storage(format!("failed to configure headless browser: {err}"))
        })?;

    let (mut browser, mut handler) =
        Browser::launch(config)
            .await
            .map_err(|err| OmniError::Network {
                message: format!("failed to launch headless browser: {err}"),
                retryable: false,
            })?;

    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });

    let page = browser
        .new_page(url)
        .await
        .map_err(|err| OmniError::Network {
            message: format!("failed to open page {url}: {err}"),
            retryable: true,
        })?;
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let snap = page
        .execute(CaptureSnapshotParams::default())
        .await
        .map_err(|err| OmniError::Storage(format!("CDP captureSnapshot failed: {err}")))?;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    tokio::fs::write(output_path, snap.result.data.as_bytes()).await?;

    let _ = browser.close().await;
    handler_task.abort();
    Ok(output_path.to_path_buf())
}
