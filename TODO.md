# TODO — OmniFetchEngine

> Living checklist tracking implementation progress against `PLAN.md`. Update status immediately as each task starts or completes.

## Phase 1: Workspace, Core Types, Storage & Segmented HTTP Engine
- [x] **1.1 Workspace & `omnifetch-core`**
  - [x] Initialize root `Cargo.toml` (`resolver = "3"`, `edition = "2024"`)
  - [x] Define `TaskId`, `DownloadRequest`, `DownloadKind`, `ContentFilter`, `PostProcessStep`
  - [x] Define `TaskState` state machine & transitions
  - [x] Define `OmniError` (retryable vs. actionable) & `EngineEvent`
  - [x] Define core traits (`Downloader`, `PageScanner`, `MediaExtractor`, `Converter`)
  - [x] Verify: `cargo test -p omnifetch-core` (state transitions & error classification)
- [x] **1.2 `omnifetch-storage`**
  - [x] SQLite schema & persistence (`rusqlite` `bundled`) for tasks, segments, and history
  - [x] Bounded `mpsc` → `spawn_blocking` positional writer (`write_at` on macOS, `seek_write` on Windows)
  - [x] Filename sanitization, Windows `\\?\` long-path handling, disk-space pre-check, atomic `.omnifetch.part` rename
  - [x] Verify: `cargo test -p omnifetch-storage`
- [x] **1.3 `omnifetch-http` (Core HTTP + Metalink + URI + Mega)**
  - [x] `HEAD` + `Range: bytes=0-0` probing & RFC 5987/6266 `Content-Disposition` filename resolution
  - [x] $N$-worker segmented downloader with `If-Range` resume & `PositionalWriter`
  - [x] Token-bucket rate limiter & bounded exponential-backoff retries
  - [x] URI unwrapper (`thunder://`, `flashget://`, `qqdl://`)
  - [x] Metalink v3/v4 parser (`quick-xml`)
  - [x] FTP/FTPS (`suppaftp` + `rustls` + `REST` resume) + Google Drive confirmation bypass
  - [x] Mega.nz `AES-128-CTR` stream & `at` attribute decryption
  - [x] Verify: `cargo test -p omnifetch-http` (in-process `axum` test server)

## Phase 2: Streaming, P2P Torrents & Conversions
- [x] **2.1 `omnifetch-convert`**
  - [x] Adapt pure-Rust checksums, archive extraction (`zip`, `tar`, `gz`, `xz`, `zstd`, `7z`), image conversion, and `.vtt`↔`.srt` subtitle conversion
  - [x] FFmpeg CLI sidecar (`-progress pipe:1`, macOS/Windows discovery, remux/mux/extract_audio)
  - [ ] Optional `zig c++` `libunrar` static build for RAR5 (deferred until needed)
  - [x] Verify: `cargo test -p omnifetch-convert`
- [x] **2.2 `omnifetch-stream`**
  - [x] HLS (`m3u8-rs` + `AES-128` decryption + `#EXT-X-KEY` state propagation) concurrent segment pool
  - [x] MPEG-DASH (`dash-mpd`) video/audio selection + FFmpeg muxing
  - [ ] Live sliding-window polling & RTMP/RTSP graceful recording (deferred to Phase 4 integration)
  - [x] Verify: `cargo test -p omnifetch-stream` (local `axum` server)
- [x] **2.3 `omnifetch-torrent`**
  - [x] `librqbit` session, `.torrent` & `magnet:` downloading, progress polling
  - [x] IPFS/IPNS gateway URI resolution
  - [x] Verify: `cargo test -p omnifetch-torrent`

## Phase 3: SSR/CSR Web-Page Scraping, `blob:` Capture & Bulk Filtering
- [x] **3.1 `omnifetch-scraper`**
  - [x] SSR HTML/DOM/OpenGraph/srcset scanner (`scraper`) + auto-escalation to CSR
  - [x] CSR headless Chromium (`chromiumoxide`) + network sniffing + auto-scroll
  - [x] `SourceBuffer.appendBuffer` `blob:`/MSE hook (`MSE_BLOB_HOOK_JS`) + `Page.printToPDF` (`capture_page_pdf`) / `Page.captureSnapshot` (`capture_page_mhtml`)
  - [x] `ContentFilter` engine + bulk queue deduplication
  - [x] Verify: `cargo test -p omnifetch-scraper` (local `axum` SSR & CSR test pages)

## Phase 4: Platform Extractors, Auth, Orchestrator & RPC
- [x] **4.1 `omnifetch-extractor`**
  - [x] Podcast RSS `<enclosure>` parser (`quick-xml`)
  - [x] `yt-dlp` (`--dump-single-json`) metadata bridge & binary discovery
  - [x] Netscape `cookies.txt` parser & host filter
  - [x] Verify: `cargo test -p omnifetch-extractor`
- [x] **4.2 `omnifetch-engine`**
  - [x] Unified task router (`Direct`, `Hls`/`Dash`/`LiveStream`, `Torrent`/`Magnet`, `PlatformMedia`, `ipfs://`), concurrency semaphore, `keepawake` RAII guard
  - [x] Post-download conversion pipeline (`OmniConverter`) & `flume` event broadcaster
  - [x] `scan_and_enqueue` SSR/CSR selective filtering + `enqueue_bulk`
  - [x] Localhost JSON/HTTP + WebSocket `EngineEvent` RPC server (`rpc.rs` with bearer-token auth)
  - [x] Verify: `cargo test --workspace` & `cargo clippy --workspace --all-targets -- -D warnings`

## Phase 5: Consumers (After Engine Sign-Off)
- [x] **5.1 Terminal CLI (`apps/cli` / `omnifetch`)** — `download`, `bulk`, `scan` (SSR/CSR + selective filtering), and `check` diagnostics
- [x] **5.2 GPUI Desktop App (`apps/desktop`)** for macOS Apple Silicon & Windows 11 (`GlobalTokio` + `flume`)

## Phase 6: Remaining Engine, Auth & Ecosystem Milestones
- [x] **6.1 Remaining Protocols, Archives & Live Streams**
  - [x] SFTP (`russh` + `russh-sftp`) in `omnifetch-http`
  - [ ] Optional `zig c++` `libunrar` static build for RAR5 in `omnifetch-convert` (deferred)
  - [x] Live HLS sliding-window polling & RTMP/RTSP graceful recording in `omnifetch-stream`
  - [x] Debrid REST unrestricting (Real-Debrid, AllDebrid, Premiumize) in `omnifetch-http`
- [x] **6.2 Native Extractors & Browser Auth**
  - [x] Native GitHub Releases & Reddit JSON extractors + `gallery-dl` bridge in `omnifetch-extractor`
  - [x] `rookie` browser cookie import (macOS & Windows 11)
  - [x] `yt-dlp` EJS JS-runtime (`deno`/`node`/`bun`) & `gallery-dl` diagnostics in `omnifetch check`
- [x] **6.3 Scheduler, Native Messaging & Browser Extension**
  - [x] Time-windowed scheduler & post-queue OS power hooks (`pmset` / `SetSuspendState`) in `omnifetch-engine`
  - [x] Native Messaging host (`omnifetch native-host` `stdin`/`stdout` length-prefixed JSON) + Chrome/Edge/Firefox MV3 extension (`extensions/browser/`)
- [x] **6.4 GPUI Desktop Polish & Release Packaging**
  - [x] URL input bar, pause/resume/cancel/retry controls, visual progress bars, settings & cookie panel (`rookie` + `cookies.txt` + companion RPC toggle)
  - [x] macOS `.app`/`.dmg` (`Info.plist`) & Windows 11 installer (`installer.iss`) + `release.yml` packaging
