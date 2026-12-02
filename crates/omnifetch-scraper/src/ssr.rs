use omnifetch_core::{DiscoveredResource, OmniError};
use scraper::{ElementRef, Html, Selector};
use url::Url;

/// Result of parsing an SSR HTML document.
#[derive(Debug)]
pub struct SsrScanResult {
    pub resources: Vec<DiscoveredResource>,
    pub likely_csr_shell: bool,
}

/// Extracts media, document, and link resources from an SSR HTML document.
pub fn scan_ssr_html(
    base_url: &str,
    html: &str,
    css_selector: Option<&str>,
) -> Result<SsrScanResult, OmniError> {
    let base = Url::parse(base_url).map_err(|err| OmniError::InvalidUrl {
        url: base_url.to_string(),
        reason: err.to_string(),
    })?;
    let document = Html::parse_document(html);

    let scope_roots: Vec<ElementRef<'_>> = if let Some(sel_str) = css_selector {
        let sel = Selector::parse(sel_str).map_err(|err| OmniError::InvalidInput {
            reason: format!("invalid CSS selector '{sel_str}': {err:?}"),
        })?;
        document.select(&sel).collect()
    } else {
        vec![document.root_element()]
    };

    let mut resources = Vec::new();
    for root in &scope_roots {
        collect_from_root(&base, *root, &mut resources);
    }

    let likely_csr_shell = detect_csr_shell(&document, resources.len());
    Ok(SsrScanResult {
        resources,
        likely_csr_shell,
    })
}

fn collect_from_root(base: &Url, root: ElementRef<'_>, out: &mut Vec<DiscoveredResource>) {
    let pairs: &[(&str, &[&str], Option<&str>)] = &[
        ("a", &["href"], None),
        (
            "img",
            &["src", "data-src", "data-original"],
            Some("image/*"),
        ),
        ("video", &["src", "poster"], Some("video/*")),
        ("audio", &["src"], Some("audio/*")),
        ("source", &["src"], None),
        ("track", &["src"], Some("text/vtt")),
        ("meta[property='og:video']", &["content"], Some("video/*")),
        ("meta[property='og:image']", &["content"], Some("image/*")),
        ("meta[property='og:audio']", &["content"], Some("audio/*")),
    ];

    for (sel_str, attrs, mime_hint) in pairs {
        let Ok(sel) = Selector::parse(sel_str) else {
            continue;
        };
        for elem in root.select(&sel) {
            for attr in *attrs {
                if let Some(raw_val) = elem.value().attr(attr) {
                    push_resolved(base, raw_val, *mime_hint, elem, out);
                }
            }
            if matches!(*sel_str, "img" | "source")
                && let Some(srcset) = elem.value().attr("srcset")
            {
                for entry in srcset.split(',') {
                    if let Some(candidate) = entry.split_whitespace().next() {
                        push_resolved(base, candidate, *mime_hint, elem, out);
                    }
                }
            }
        }
    }
}

fn push_resolved(
    base: &Url,
    raw_url: &str,
    mime_hint: Option<&str>,
    elem: ElementRef<'_>,
    out: &mut Vec<DiscoveredResource>,
) {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("javascript:") {
        return;
    }
    let Ok(resolved) = base.join(trimmed) else {
        return;
    };
    let width_px = elem
        .value()
        .attr("width")
        .and_then(|v| v.parse::<u32>().ok());
    let height_px = elem
        .value()
        .attr("height")
        .and_then(|v| v.parse::<u32>().ok());

    out.push(DiscoveredResource {
        url: resolved.to_string(),
        filename_hint: None,
        mime_type: mime_hint.map(ToString::to_string),
        content_length_bytes: None,
        width_px,
        height_px,
    });
}

fn detect_csr_shell(document: &Html, found_count: usize) -> bool {
    if found_count > 0 {
        return false;
    }
    for id in ["#root", "#app", "#__next", "#__nuxt"] {
        if let Ok(sel) = Selector::parse(id)
            && let Some(el) = document.select(&sel).next()
            && el.inner_html().trim().is_empty()
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::scan_ssr_html;

    #[test]
    fn extracts_ssr_links_images_and_videos_with_css_scope() {
        let html = r#"
        <html><body>
          <nav><a href="/home">Home</a><img src="/logo.png"></nav>
          <main class="gallery">
            <img src="/photos/01.jpg" width="1920" height="1080">
            <a href="/docs/guide.pdf">Guide</a>
            <video src="https://cdn.example.com/clip.mp4"></video>
          </main>
        </body></html>"#;

        let scoped =
            scan_ssr_html("https://example.com/page", html, Some("main.gallery")).expect("scan");
        assert!(!scoped.likely_csr_shell);
        assert_eq!(scoped.resources.len(), 3);
        assert_eq!(
            scoped.resources[0].url,
            "https://example.com/docs/guide.pdf"
        );
        assert_eq!(scoped.resources[1].url, "https://example.com/photos/01.jpg");
        assert_eq!(scoped.resources[1].width_px, Some(1920));
        assert_eq!(scoped.resources[2].url, "https://cdn.example.com/clip.mp4");
    }

    #[test]
    fn detects_empty_spa_root_as_csr_shell() {
        let spa_html =
            r#"<html><body><div id="root"></div><script src="/bundle.js"></script></body></html>"#;
        let result = scan_ssr_html("https://spa.example.com", spa_html, None).expect("scan");
        assert!(result.likely_csr_shell);
    }
}
