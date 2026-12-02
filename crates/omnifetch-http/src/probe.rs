use omnifetch_core::OmniError;
use omnifetch_storage::sanitize_filename;
use reqwest::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HeaderMap,
    LAST_MODIFIED, RANGE,
};
use reqwest::{Client, StatusCode};
use url::Url;

/// Server capability metadata discovered prior to starting segmented workers.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub final_url: String,
    pub total_bytes: Option<u64>,
    pub accepts_ranges: bool,
    pub filename: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Probes `url` using `HEAD` and falls back to `GET` with `Range: bytes=0-0` if needed.
pub async fn probe_url(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
) -> Result<ProbeResult, OmniError> {
    let head_resp = client.head(url).headers(headers.clone()).send().await;
    if let Ok(resp) = head_resp
        && resp.status().is_success()
    {
        let probe = extract_from_headers(resp.url().as_str(), resp.headers(), false);
        if probe.total_bytes.is_some() && probe.accepts_ranges {
            return Ok(probe);
        }
    }

    // Fallback: `GET` with `Range: bytes=0-0` works on servers that reject `HEAD`
    // or omit `Accept-Ranges` on `HEAD`.
    let mut range_headers = headers.clone();
    range_headers.insert(RANGE, "bytes=0-0".parse().expect("valid range header"));
    let resp = client
        .get(url)
        .headers(range_headers)
        .send()
        .await
        .map_err(map_reqwest_err)?;

    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(OmniError::AuthRequired {
            reason: format!("server returned {status} for {url}"),
        });
    }
    if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
        return Err(OmniError::HttpStatus {
            status_code: status.as_u16(),
            message: status
                .canonical_reason()
                .unwrap_or("HTTP error")
                .to_string(),
            retry_after_seconds: parse_retry_after(resp.headers()),
        });
    }

    let is_partial = status == StatusCode::PARTIAL_CONTENT;
    Ok(extract_from_headers(
        resp.url().as_str(),
        resp.headers(),
        is_partial,
    ))
}

fn extract_from_headers(final_url: &str, headers: &HeaderMap, is_partial: bool) -> ProbeResult {
    let content_range_total = headers
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total);

    let accepts_ranges = is_partial
        || headers
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));

    let total_bytes = content_range_total.or_else(|| {
        if is_partial {
            None
        } else {
            headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        }
    });

    let filename = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename)
        .or_else(|| filename_from_url(final_url))
        .map(|raw| sanitize_filename(&raw))
        .unwrap_or_else(|| "download".to_string());

    let etag = headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let last_modified = headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);

    ProbeResult {
        final_url: final_url.to_string(),
        total_bytes,
        accepts_ranges,
        filename,
        etag,
        last_modified,
    }
}

fn parse_content_range_total(header_value: &str) -> Option<u64> {
    let (_, total_part) = header_value.rsplit_once('/')?;
    if total_part.trim() == "*" {
        return None;
    }
    total_part.trim().parse::<u64>().ok()
}

/// Parses RFC 5987 (`filename*=UTF-8''...`) and RFC 6266 (`filename="..."`) dispositions.
pub fn parse_content_disposition_filename(header_value: &str) -> Option<String> {
    for part in header_value.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename*=") {
            let encoded = rest.split("''").nth(1).unwrap_or(rest).trim_matches('"');
            let decoded = percent_decode(encoded);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    for part in header_value.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename=") {
            let unquoted = rest.trim_matches('"').trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

fn filename_from_url(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    let segment = parsed.path_segments()?.next_back()?;
    let decoded = percent_decode(segment);
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn percent_decode(input: &str) -> String {
    url::form_urlencoded::parse(input.as_bytes())
        .map(|(k, v)| {
            if v.is_empty() {
                k.into_owned()
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

pub fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

pub fn map_reqwest_err(err: reqwest::Error) -> OmniError {
    if err.is_timeout() {
        return OmniError::Timeout { elapsed_ms: 30_000 };
    }
    let retryable = err.is_connect() || err.is_request() || err.is_body();
    OmniError::Network {
        message: err.to_string(),
        retryable,
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_content_disposition_filename, parse_content_range_total};

    #[test]
    fn parses_rfc5987_and_rfc6266_filenames() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"report.pdf\""),
            Some("report.pdf".to_string())
        );
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.bin\"; filename*=UTF-8''my%20video.mp4"
            ),
            Some("my video.mp4".to_string())
        );
    }

    #[test]
    fn parses_content_range_totals() {
        assert_eq!(parse_content_range_total("bytes 0-0/4096"), Some(4096));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
    }
}
