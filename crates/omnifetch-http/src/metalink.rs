use omnifetch_core::{ChecksumAlgorithm, OmniError};
use quick_xml::Reader;
use quick_xml::events::Event;

/// Parsed mirror URL from a Metalink v3 or v4 document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetalinkUrl {
    pub url: String,
    pub priority: u32,
    pub location: Option<String>,
}

/// Parsed file checksum from a Metalink document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetalinkHash {
    pub algorithm: ChecksumAlgorithm,
    pub hex_digest: String,
}

/// Parsed file entry from a `.metalink` (v3) or `.meta4` (v4) XML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetalinkFile {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub urls: Vec<MetalinkUrl>,
    pub hashes: Vec<MetalinkHash>,
}

/// Parses a Metalink v3 or v4 XML document into structured file entries with sorted mirrors.
pub fn parse_metalink(xml: &str) -> Result<Vec<MetalinkFile>, OmniError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut files = Vec::new();
    let mut current_file: Option<MetalinkFile> = None;
    let mut active_tag = String::new();
    let mut current_priority: u32 = 100;
    let mut current_location: Option<String> = None;
    let mut current_hash_type: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref elem)) => {
                let name = String::from_utf8_lossy(elem.local_name().as_ref()).to_string();
                active_tag = name.clone();
                if name == "file" {
                    let file_name = attr_value(elem, b"name").unwrap_or_else(|| "download".into());
                    current_file = Some(MetalinkFile {
                        name: file_name,
                        size_bytes: None,
                        urls: Vec::new(),
                        hashes: Vec::new(),
                    });
                } else if name == "url" {
                    current_priority = attr_value(elem, b"priority")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(100);
                    current_location = attr_value(elem, b"location");
                } else if name == "hash" {
                    current_hash_type = attr_value(elem, b"type");
                }
            }
            Ok(Event::Text(ref text)) => {
                let val = text
                    .unescape()
                    .map_err(|err| OmniError::InvalidInput {
                        reason: format!("invalid Metalink XML text: {err}"),
                    })?
                    .into_owned();
                if let Some(file) = current_file.as_mut() {
                    match active_tag.as_str() {
                        "size" => file.size_bytes = val.parse::<u64>().ok(),
                        "url" if !val.is_empty() => file.urls.push(MetalinkUrl {
                            url: val,
                            priority: current_priority,
                            location: current_location.take(),
                        }),
                        "hash" => {
                            if let Some(algo) = current_hash_type.as_deref().and_then(parse_algo) {
                                file.hashes.push(MetalinkHash {
                                    algorithm: algo,
                                    hex_digest: val.to_ascii_lowercase(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(ref elem)) => {
                let name = String::from_utf8_lossy(elem.local_name().as_ref()).to_string();
                if name == "file"
                    && let Some(mut file) = current_file.take()
                {
                    file.urls.sort_by_key(|u| u.priority);
                    files.push(file);
                }
                active_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(OmniError::InvalidInput {
                    reason: format!("failed to parse Metalink XML: {err}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(files)
}

fn attr_value(elem: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    elem.attributes().flatten().find_map(|attr| {
        if attr.key.local_name().as_ref() == key {
            Some(String::from_utf8_lossy(&attr.value).into_owned())
        } else {
            None
        }
    })
}

fn parse_algo(raw: &str) -> Option<ChecksumAlgorithm> {
    match raw.to_ascii_lowercase().as_str() {
        "md5" => Some(ChecksumAlgorithm::Md5),
        "sha-1" | "sha1" => Some(ChecksumAlgorithm::Sha1),
        "sha-256" | "sha256" => Some(ChecksumAlgorithm::Sha256),
        "blake3" => Some(ChecksumAlgorithm::Blake3),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use omnifetch_core::ChecksumAlgorithm;

    use super::parse_metalink;

    #[test]
    fn parses_meta4_urls_sorted_by_priority_and_hashes() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <metalink xmlns="urn:ietf:params:xml:ns:metalink">
          <file name="ubuntu.iso">
            <size>1048576</size>
            <hash type="sha-256">AABBCC</hash>
            <url location="us" priority="5">https://mirror-slow.example.com/ubuntu.iso</url>
            <url location="jp" priority="1">https://mirror-fast.example.com/ubuntu.iso</url>
          </file>
        </metalink>"#;

        let files = parse_metalink(xml).expect("parse metalink");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "ubuntu.iso");
        assert_eq!(files[0].size_bytes, Some(1_048_576));
        assert_eq!(
            files[0].urls[0].url,
            "https://mirror-fast.example.com/ubuntu.iso"
        );
        assert_eq!(files[0].hashes[0].algorithm, ChecksumAlgorithm::Sha256);
        assert_eq!(files[0].hashes[0].hex_digest, "aabbcc");
    }
}
