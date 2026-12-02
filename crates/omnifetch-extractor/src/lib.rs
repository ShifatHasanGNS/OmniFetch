//! Platform media extractors (`yt-dlp`, `gallery-dl`, GitHub Releases, Reddit, RSS) and browser cookie auth.

pub mod cookies;
pub mod gallery_dl;
pub mod github;
pub mod reddit;
pub mod rss;
pub mod ytdlp;

pub use cookies::{
    BrowserKind, NetscapeCookie, build_cookie_header, import_browser_cookies,
    parse_netscape_cookies,
};
pub use gallery_dl::GalleryDlExtractor;
pub use github::GitHubReleaseExtractor;
pub use reddit::RedditExtractor;
pub use rss::{RssEnclosure, parse_rss_enclosures};
pub use ytdlp::YtDlpExtractor;
