# OmniFetch

**OmniFetch** is an all-in-one, cross-platform download manager designed to handle every major downloadable resource and delivery method from a unified interface.

## Planned Capabilities

- **Accelerated Direct Downloads:** Multi-connection segmented HTTP/HTTPS, FTP/FTPS, and SFTP downloads with crash-safe sparse-file resume and mirror/Metalink aggregation.
- **Streaming & Adaptive Media:** Native parsing and muxing for HLS (`.m3u8`), DASH (`.mpd`), live streams, and separated audio/video tracks.
- **Platform & Gallery Extraction:** Support for major video, audio, social, and image-gallery platforms (e.g., YouTube, Facebook, Instagram, Twitter/X, and more) with playlists, subtitles, and metadata.
- **Peer-to-Peer (P2P):** Built-in BitTorrent (`.torrent` files and `magnet:` URIs) with DHT, PEX, selective file downloading, and seeding controls.
- **Browser Interception:** Companion browser integration to capture authenticated downloads, sniff streaming manifests, and handle `blob:` / MSE streams.
- **SSR & CSR Web-Page Scraping:** Dual extraction pipeline supporting both fast Server-Side Rendered (SSR) HTML parsing and headless-browser rendering for Client-Side Rendered (CSR / SPA) sites with dynamic JS loading, infinite scroll, and network-level media sniffing.
- **Bulk & Selective Content-Type Downloads:** Queue and download hundreds of items in bulk, or provide any web-page URL and filter to download only specific content types (e.g., images only, videos only, audio only, PDFs/documents, archives, or custom extension/regex/size rules).
- **Automation & Post-Processing:** Link grabber, obfuscated URI unwrapping (`thunder://`, `flashget://`, `qqdl://`), checksum verification, and automatic archive extraction.

## Inspiration & Reference Projects

- [`aria2/aria2`](https://github.com/aria2/aria2) — Multi-protocol, multi-source download engine
- [`anefzaoui/misterdownloadmanager`](https://github.com/anefzaoui/misterdownloadmanager) — Modern Rust desktop download manager architecture
- [`yt-dlp/yt-dlp`](https://github.com/yt-dlp/yt-dlp) — Modular media extractor and stream downloader

## Status

Early planning and architecture phase.
