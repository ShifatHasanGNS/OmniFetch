use omnifetch_core::OmniError;
use quick_xml::Reader;
use quick_xml::events::Event;

/// Media enclosure item parsed from an RSS/Podcast feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RssEnclosure {
    pub url: String,
    pub mime_type: Option<String>,
    pub length_bytes: Option<u64>,
}

/// Parses `<enclosure url="..." type="..." length="..."/>` entries from an RSS/Atom XML feed.
pub fn parse_rss_enclosures(xml: &str) -> Result<Vec<RssEnclosure>, OmniError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut items = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref elem)) | Ok(Event::Start(ref elem)) => {
                if elem.local_name().as_ref() == b"enclosure"
                    && let Some(url) = attr_val(elem, b"url")
                {
                    let mime_type = attr_val(elem, b"type");
                    let length_bytes =
                        attr_val(elem, b"length").and_then(|v| v.parse::<u64>().ok());
                    items.push(RssEnclosure {
                        url,
                        mime_type,
                        length_bytes,
                    });
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(OmniError::InvalidInput {
                    reason: format!("invalid RSS XML: {err}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(items)
}

fn attr_val(elem: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    elem.attributes().flatten().find_map(|attr| {
        if attr.key.local_name().as_ref() == key {
            Some(String::from_utf8_lossy(&attr.value).into_owned())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::parse_rss_enclosures;

    #[test]
    fn parses_podcast_rss_enclosures() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rss version="2.0"><channel>
          <item><title>Ep 1</title><enclosure url="https://cdn.pod.test/ep1.mp3" type="audio/mpeg" length="123456"/></item>
          <item><title>Ep 2</title><enclosure url="https://cdn.pod.test/ep2.m4a" type="audio/mp4"/></item>
        </channel></rss>"#;

        let items = parse_rss_enclosures(xml).expect("parse rss");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.pod.test/ep1.mp3");
        assert_eq!(items[0].length_bytes, Some(123456));
        assert_eq!(items[1].mime_type.as_deref(), Some("audio/mp4"));
    }
}
