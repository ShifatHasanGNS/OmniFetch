//! BitTorrent (`.torrent` & `magnet:`) downloader via `librqbit` and IPFS URI resolution.

pub mod downloader;
pub mod ipfs;

pub use downloader::TorrentDownloader;
pub use ipfs::resolve_ipfs_uri;
