use omnifetch_core::OmniError;

/// Supported local browsers for cookie extraction via `rookie`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    Chrome,
    Firefox,
    Brave,
    Edge,
    #[cfg(target_os = "macos")]
    Safari,
}

/// Single cookie entry parsed from a Netscape `cookies.txt` file or browser store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetscapeCookie {
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub name: String,
    pub value: String,
}

/// Imports live session cookies from an installed browser on macOS or Windows 11.
pub fn import_browser_cookies(
    browser: BrowserKind,
    domains: Option<Vec<String>>,
) -> Result<Vec<NetscapeCookie>, OmniError> {
    let raw = match browser {
        BrowserKind::Chrome => rookie::chrome(domains),
        BrowserKind::Firefox => rookie::firefox(domains),
        BrowserKind::Brave => rookie::brave(domains),
        BrowserKind::Edge => rookie::edge(domains),
        #[cfg(target_os = "macos")]
        BrowserKind::Safari => rookie::safari(domains),
    }
    .map_err(|err| OmniError::AuthRequired {
        reason: format!("failed to extract {browser:?} cookies: {err}"),
    })?;

    Ok(raw
        .into_iter()
        .map(|c| NetscapeCookie {
            domain: c.domain,
            path: c.path,
            secure: c.secure,
            name: c.name,
            value: c.value,
        })
        .collect())
}

/// Parses Netscape HTTP Cookie File format (`cookies.txt`).
pub fn parse_netscape_cookies(raw: &str) -> Vec<NetscapeCookie> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        out.push(NetscapeCookie {
            domain: cols[0].to_string(),
            path: cols[2].to_string(),
            secure: cols[3].eq_ignore_ascii_case("TRUE"),
            name: cols[5].to_string(),
            value: cols[6].to_string(),
        });
    }
    out
}

/// Builds a `Cookie` HTTP header value for `host` from parsed cookies.
pub fn build_cookie_header(cookies: &[NetscapeCookie], host: &str) -> Option<String> {
    let pairs: Vec<String> = cookies
        .iter()
        .filter(|c| domain_matches(&c.domain, host))
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    if pairs.is_empty() {
        None
    } else {
        Some(pairs.join("; "))
    }
}

fn domain_matches(cookie_domain: &str, host: &str) -> bool {
    let clean_cookie = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    let clean_host = host.to_ascii_lowercase();
    clean_host == clean_cookie || clean_host.ends_with(&format!(".{clean_cookie}"))
}

#[cfg(test)]
mod tests {
    use super::{build_cookie_header, parse_netscape_cookies};

    #[test]
    fn parses_cookies_txt_and_filters_by_host() {
        let raw = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1999999999\tSID\tabc123\n.other.com\tTRUE\t/\tFALSE\t1999999999\tID\txyz\n";
        let cookies = parse_netscape_cookies(raw);
        assert_eq!(cookies.len(), 2);
        assert_eq!(
            build_cookie_header(&cookies, "www.youtube.com").as_deref(),
            Some("SID=abc123")
        );
        assert_eq!(build_cookie_header(&cookies, "example.com"), None);
    }
}
