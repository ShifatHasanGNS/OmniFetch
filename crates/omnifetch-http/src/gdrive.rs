use omnifetch_core::OmniError;
use reqwest::Client;
use url::Url;

/// Extracts a Google Drive file ID from `/file/d/<ID>/...` or `?id=<ID>` URLs.
pub fn extract_gdrive_file_id(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "drive.google.com" && host != "docs.google.com" {
        return None;
    }

    let segments: Vec<&str> = parsed.path_segments()?.collect();
    if let Some(pos) = segments.iter().position(|&s| s == "d")
        && let Some(id) = segments.get(pos + 1)
        && !id.is_empty()
    {
        return Some((*id).to_string());
    }

    for (k, v) in parsed.query_pairs() {
        if k == "id" && !v.is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

/// Parses Google Drive's large-file virus-scan HTML interstitial to build the confirmed download URL.
pub fn extract_gdrive_confirm_url(html: &str, file_id: &str) -> Option<String> {
    let action = extract_attr_near(html, "download-form", "action")
        .unwrap_or_else(|| "https://drive.usercontent.google.com/download".to_string());

    let confirm = extract_hidden_input_value(html, "confirm").unwrap_or_else(|| "t".to_string());
    let uuid = extract_hidden_input_value(html, "uuid");
    let id = extract_hidden_input_value(html, "id").unwrap_or_else(|| file_id.to_string());

    let mut url = Url::parse(&action).ok()?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("id", &id);
        qp.append_pair("export", "download");
        qp.append_pair("confirm", &confirm);
        if let Some(u) = uuid {
            qp.append_pair("uuid", &u);
        }
    }
    Some(url.to_string())
}

/// Resolves a Google Drive share URL to a direct download URL, bypassing the virus-scan interstitial if present.
pub async fn resolve_gdrive_url(client: &Client, raw_url: &str) -> Result<String, OmniError> {
    let Some(file_id) = extract_gdrive_file_id(raw_url) else {
        return Ok(raw_url.to_string());
    };
    let uc_url = format!("https://drive.google.com/uc?export=download&id={file_id}");
    let resp = client
        .get(&uc_url)
        .send()
        .await
        .map_err(|e| OmniError::Network {
            message: e.to_string(),
            retryable: e.is_timeout() || e.is_connect(),
        })?;

    let is_html = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/html"));

    if !is_html {
        return Ok(resp.url().to_string());
    }

    let html = resp.text().await.map_err(|e| OmniError::Network {
        message: e.to_string(),
        retryable: true,
    })?;
    Ok(extract_gdrive_confirm_url(&html, &file_id).unwrap_or(uc_url))
}

fn extract_attr_near(html: &str, id_marker: &str, attr_name: &str) -> Option<String> {
    let idx = html.find(id_marker)?;
    let window = &html[idx..html.len().min(idx + 512)];
    let needle = format!("{attr_name}=\"");
    let start = window.find(&needle)? + needle.len();
    let end = window[start..].find('"')?;
    Some(window[start..start + end].to_string())
}

fn extract_hidden_input_value(html: &str, input_name: &str) -> Option<String> {
    let needle = format!("name=\"{input_name}\"");
    let idx = html.find(&needle)?;
    let window = &html[idx..html.len().min(idx + 256)];
    let val_needle = "value=\"";
    let start = window.find(val_needle)? + val_needle.len();
    let end = window[start..].find('"')?;
    Some(window[start..start + end].to_string())
}

#[cfg(test)]
mod tests {
    use super::{extract_gdrive_confirm_url, extract_gdrive_file_id};

    #[test]
    fn extracts_file_id_from_share_and_uc_urls() {
        assert_eq!(
            extract_gdrive_file_id("https://drive.google.com/file/d/1AbCDefG_xyz/view?usp=sharing")
                .as_deref(),
            Some("1AbCDefG_xyz")
        );
        assert_eq!(
            extract_gdrive_file_id("https://drive.google.com/uc?id=999XYZ&export=download")
                .as_deref(),
            Some("999XYZ")
        );
        assert_eq!(extract_gdrive_file_id("https://example.com/file.zip"), None);
    }

    #[test]
    fn extracts_confirm_url_from_virus_scan_html() {
        let html = r#"
        <form id="download-form" action="https://drive.usercontent.google.com/download" method="get">
          <input type="hidden" name="id" value="1AbCDefG">
          <input type="hidden" name="confirm" value="t">
          <input type="hidden" name="uuid" value="u-1234">
        </form>"#;

        let resolved = extract_gdrive_confirm_url(html, "1AbCDefG").expect("confirm url");
        assert!(resolved.starts_with("https://drive.usercontent.google.com/download?"));
        assert!(resolved.contains("confirm=t"));
        assert!(resolved.contains("uuid=u-1234"));
    }
}
