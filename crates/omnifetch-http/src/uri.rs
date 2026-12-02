use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use omnifetch_core::OmniError;

/// Decodes obfuscated download-manager wrapper URIs (`thunder://`, `flashget://`, `qqdl://`).
///
/// Standard URLs (`http://`, `https://`, `ftp://`, etc.) are returned unchanged.
pub fn unwrap_obfuscated_uri(raw: &str) -> Result<String, OmniError> {
    let trimmed = raw.trim();
    if let Some(encoded) = trimmed.strip_prefix("thunder://") {
        let decoded = decode_utf8(encoded, raw)?;
        let stripped = decoded
            .strip_prefix("AA")
            .and_then(|s| s.strip_suffix("ZZ"))
            .unwrap_or(&decoded);
        return Ok(stripped.to_string());
    }

    if let Some(rest) = trimmed.strip_prefix("flashget://") {
        let encoded = rest.split('&').next().unwrap_or(rest);
        let decoded = decode_utf8(encoded, raw)?;
        let stripped = decoded
            .strip_prefix("[FLASHGET]")
            .and_then(|s| s.strip_suffix("[FLASHGET]"))
            .unwrap_or(&decoded);
        return Ok(stripped.to_string());
    }

    if let Some(encoded) = trimmed.strip_prefix("qqdl://") {
        return decode_utf8(encoded, raw);
    }

    Ok(trimmed.to_string())
}

fn decode_utf8(encoded: &str, original: &str) -> Result<String, OmniError> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|err| OmniError::InvalidUrl {
            url: original.to_string(),
            reason: format!("invalid base64 in wrapped URI: {err}"),
        })?;
    String::from_utf8(bytes).map_err(|err| OmniError::InvalidUrl {
        url: original.to_string(),
        reason: format!("wrapped URI is not valid UTF-8: {err}"),
    })
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::unwrap_obfuscated_uri;

    #[test]
    fn unwraps_thunder_flashget_and_qqdl_uris() {
        let target = "https://example.com/archive.zip";

        let thunder = format!("thunder://{}", STANDARD.encode(format!("AA{target}ZZ")));
        assert_eq!(unwrap_obfuscated_uri(&thunder).expect("thunder"), target);

        let flashget = format!(
            "flashget://{}&1234",
            STANDARD.encode(format!("[FLASHGET]{target}[FLASHGET]"))
        );
        assert_eq!(unwrap_obfuscated_uri(&flashget).expect("flashget"), target);

        let qqdl = format!("qqdl://{}", STANDARD.encode(target));
        assert_eq!(unwrap_obfuscated_uri(&qqdl).expect("qqdl"), target);

        assert_eq!(unwrap_obfuscated_uri(target).expect("passthrough"), target);
    }

    #[test]
    fn rejects_invalid_base64_wrapper() {
        assert!(unwrap_obfuscated_uri("thunder://!!!invalid!!!").is_err());
    }
}
