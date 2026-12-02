use omnifetch_core::OmniError;

const DEFAULT_IPFS_GATEWAY: &str = "https://ipfs.io";

/// Converts `ipfs://<CID>[/path]` or `ipns://<name>[/path]` URIs into an HTTP gateway URL.
pub fn resolve_ipfs_uri(uri: &str, gateway_base: Option<&str>) -> Result<String, OmniError> {
    let base = gateway_base
        .unwrap_or(DEFAULT_IPFS_GATEWAY)
        .trim_end_matches('/');

    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("ipfs://") {
        let clean = rest.trim_start_matches('/');
        if clean.is_empty() {
            return Err(OmniError::InvalidUrl {
                url: uri.to_string(),
                reason: "IPFS URI missing CID".into(),
            });
        }
        return Ok(format!("{base}/ipfs/{clean}"));
    }

    if let Some(rest) = trimmed.strip_prefix("ipns://") {
        let clean = rest.trim_start_matches('/');
        if clean.is_empty() {
            return Err(OmniError::InvalidUrl {
                url: uri.to_string(),
                reason: "IPNS URI missing name".into(),
            });
        }
        return Ok(format!("{base}/ipns/{clean}"));
    }

    Err(OmniError::InvalidUrl {
        url: uri.to_string(),
        reason: "expected ipfs:// or ipns:// scheme".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::resolve_ipfs_uri;

    #[test]
    fn resolves_ipfs_and_ipns_uris_with_default_or_custom_gateway() {
        assert_eq!(
            resolve_ipfs_uri("ipfs://QmTestCid/file.png", None).expect("ipfs"),
            "https://ipfs.io/ipfs/QmTestCid/file.png"
        );
        assert_eq!(
            resolve_ipfs_uri("ipns://docs.ipfs.tech", Some("http://127.0.0.1:8080/"))
                .expect("ipns"),
            "http://127.0.0.1:8080/ipns/docs.ipfs.tech"
        );
        assert!(resolve_ipfs_uri("ipfs://", None).is_err());
    }
}
