//! Platform media extractors (`yt-dlp` JSON bridge), Podcast RSS parser, and `cookies.txt` auth.

pub mod cookies;
pub mod rss;
pub mod ytdlp;

pub use cookies::{NetscapeCookie, build_cookie_header, parse_netscape_cookies};
pub use rss::{RssEnclosure, parse_rss_enclosures};
pub use ytdlp::YtDlpExtractor;
