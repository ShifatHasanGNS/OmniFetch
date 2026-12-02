use std::collections::HashSet;

use omnifetch_core::{ContentFilter, DiscoveredResource, MediaCategory, OmniError};
use regex::Regex;
use url::Url;

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "avif", "gif", "svg", "bmp", "tiff", "ico", "jxl",
];
const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "avi", "flv", "m4v", "ts", "m3u8", "mpd",
];
const AUDIO_EXTS: &[&str] = &["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "alac"];
const DOC_EXTS: &[&str] = &[
    "pdf", "docx", "xlsx", "pptx", "epub", "mobi", "azw3", "cbz", "cbr", "csv", "txt", "md", "json",
];
const ARCHIVE_EXTS: &[&str] = &["zip", "tar", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar"];

/// Deduplicates discovered resources by URL while preserving discovery order.
pub fn deduplicate_resources(items: Vec<DiscoveredResource>) -> Vec<DiscoveredResource> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.url.clone()) {
            out.push(item);
        }
    }
    out
}

/// Filters `items` against `filter`, returning only matching resources.
pub fn apply_content_filter(
    items: Vec<DiscoveredResource>,
    filter: &ContentFilter,
) -> Result<Vec<DiscoveredResource>, OmniError> {
    filter.validate()?;
    let include_re = compile_optional_regex(filter.url_regex.as_deref())?;
    let exclude_re = compile_optional_regex(filter.exclude_regex.as_deref())?;

    let mut out = Vec::new();
    for item in items {
        if matches_one(&item, filter, include_re.as_ref(), exclude_re.as_ref()) {
            out.push(item);
        }
    }
    Ok(out)
}

fn compile_optional_regex(raw: Option<&str>) -> Result<Option<Regex>, OmniError> {
    let Some(pattern) = raw else {
        return Ok(None);
    };
    Regex::new(pattern)
        .map(Some)
        .map_err(|err| OmniError::InvalidInput {
            reason: format!("invalid regex '{pattern}': {err}"),
        })
}

fn matches_one(
    item: &DiscoveredResource,
    filter: &ContentFilter,
    include_re: Option<&Regex>,
    exclude_re: Option<&Regex>,
) -> bool {
    if let Some(re) = exclude_re
        && re.is_match(&item.url)
    {
        return false;
    }
    if let Some(re) = include_re
        && !re.is_match(&item.url)
    {
        return false;
    }

    if let (Some(min_b), Some(actual)) = (filter.bytes_min, item.content_length_bytes)
        && actual < min_b
    {
        return false;
    }
    if let (Some(max_b), Some(actual)) = (filter.bytes_max, item.content_length_bytes)
        && actual > max_b
    {
        return false;
    }
    if let (Some(min_w), Some(w)) = (filter.width_min_px, item.width_px)
        && w < min_w
    {
        return false;
    }
    if let (Some(min_h), Some(h)) = (filter.height_min_px, item.height_px)
        && h < min_h
    {
        return false;
    }

    let has_type_filter = !filter.categories.is_empty()
        || !filter.extensions.is_empty()
        || !filter.mime_prefixes.is_empty();
    if !has_type_filter {
        return true;
    }

    let ext = extract_extension(&item.url);
    let mime = item.mime_type.as_deref().unwrap_or_default();

    if !filter.extensions.is_empty()
        && let Some(e) = &ext
        && filter
            .extensions
            .iter()
            .any(|allowed| allowed.trim_start_matches('.').eq_ignore_ascii_case(e))
    {
        return true;
    }

    if !filter.mime_prefixes.is_empty()
        && !mime.is_empty()
        && filter
            .mime_prefixes
            .iter()
            .any(|prefix| mime.starts_with(prefix))
    {
        return true;
    }

    filter
        .categories
        .iter()
        .any(|cat| matches_category(*cat, ext.as_deref(), mime))
}

fn matches_category(category: MediaCategory, ext: Option<&str>, mime: &str) -> bool {
    match category {
        MediaCategory::All => true,
        MediaCategory::Image => {
            mime.starts_with("image/") || ext.is_some_and(|e| IMAGE_EXTS.contains(&e))
        }
        MediaCategory::Video => {
            mime.starts_with("video/")
                || mime == "application/vnd.apple.mpegurl"
                || mime == "application/dash+xml"
                || ext.is_some_and(|e| VIDEO_EXTS.contains(&e))
        }
        MediaCategory::Audio => {
            mime.starts_with("audio/") || ext.is_some_and(|e| AUDIO_EXTS.contains(&e))
        }
        MediaCategory::Document => {
            mime == "application/pdf"
                || mime.starts_with("text/csv")
                || ext.is_some_and(|e| DOC_EXTS.contains(&e))
        }
        MediaCategory::Archive => {
            mime == "application/zip"
                || mime == "application/x-7z-compressed"
                || ext.is_some_and(|e| ARCHIVE_EXTS.contains(&e))
        }
    }
}

pub fn extract_extension(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    let segment = parsed.path_segments()?.next_back()?;
    let (_, ext) = segment.rsplit_once('.')?;
    let clean = ext.to_ascii_lowercase();
    if clean.is_empty() || clean.len() > 10 {
        None
    } else {
        Some(clean)
    }
}

#[cfg(test)]
mod tests {
    use omnifetch_core::{ContentFilter, DiscoveredResource, MediaCategory};

    use super::{apply_content_filter, deduplicate_resources};

    fn item(url: &str, mime: Option<&str>, bytes: Option<u64>) -> DiscoveredResource {
        DiscoveredResource {
            url: url.into(),
            filename_hint: None,
            mime_type: mime.map(ToString::to_string),
            content_length_bytes: bytes,
            width_px: None,
            height_px: None,
        }
    }

    #[test]
    fn filters_by_category_size_and_deduplicates() {
        let raw = vec![
            item(
                "https://site.test/hero.png",
                Some("image/png"),
                Some(50_000),
            ),
            item(
                "https://site.test/hero.png",
                Some("image/png"),
                Some(50_000),
            ),
            item("https://site.test/pixel.png", Some("image/png"), Some(64)),
            item(
                "https://site.test/manual.pdf",
                Some("application/pdf"),
                Some(120_000),
            ),
        ];

        let deduped = deduplicate_resources(raw);
        assert_eq!(deduped.len(), 3);

        let img_filter = ContentFilter {
            categories: vec![MediaCategory::Image],
            bytes_min: Some(1024),
            ..Default::default()
        };
        let only_images = apply_content_filter(deduped.clone(), &img_filter).expect("filter");
        assert_eq!(only_images.len(), 1);
        assert_eq!(only_images[0].url, "https://site.test/hero.png");

        let pdf_filter = ContentFilter {
            extensions: vec!["pdf".into()],
            ..Default::default()
        };
        let only_pdfs = apply_content_filter(deduped, &pdf_filter).expect("filter pdf");
        assert_eq!(only_pdfs.len(), 1);
        assert_eq!(only_pdfs[0].url, "https://site.test/manual.pdf");
    }
}
