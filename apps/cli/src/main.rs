use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{
    ChecksumAlgorithm, ContentFilter, DownloadRequest, EngineEvent, MediaCategory, PageScanMode,
    PostProcessStep, TaskId,
};
use omnifetch_engine::{
    EngineConfig, NativeMessageRequest, NativeMessageResponse, OmniFetchEngine,
    read_native_message, write_native_message,
};
use omnifetch_extractor::{GalleryDlExtractor, YtDlpExtractor};
use omnifetch_scraper::discover_chromium_binary;

#[derive(Debug, Parser)]
#[command(name = "omnifetch", version, about = "Universal Rust download manager")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Download a single URL (HTTP, HLS, DASH, Magnet/Torrent, IPFS, or platform video).
    Download {
        url: String,
        #[arg(long, default_value = "./downloads")]
        output_dir: PathBuf,
        #[arg(long)]
        filename: Option<String>,
        #[arg(long, default_value_t = 8)]
        connections: u16,
        #[arg(long)]
        speed_limit: Option<u64>,
        #[arg(long)]
        proxy: Option<String>,
        #[arg(long)]
        verify_sha256: Option<String>,
        #[arg(long)]
        extract_audio: Option<String>,
        #[arg(long)]
        extract_archive: bool,
    },
    /// Download multiple URLs concurrently in a bulk queue.
    Bulk {
        urls: Vec<String>,
        #[arg(long)]
        input_file: Option<PathBuf>,
        #[arg(long, default_value = "./downloads")]
        output_dir: PathBuf,
        #[arg(long, default_value_t = 8)]
        connections: u16,
    },
    /// Scan an SSR or CSR web-page URL and bulk-download only matching content types.
    Scan {
        url: String,
        #[arg(long, value_enum, default_value_t = CliScanMode::Auto)]
        mode: CliScanMode,
        #[arg(long, value_enum)]
        category: Vec<CliCategory>,
        #[arg(long)]
        ext: Vec<String>,
        #[arg(long)]
        min_bytes: Option<u64>,
        #[arg(long)]
        css: Option<String>,
        #[arg(long, default_value = "./downloads")]
        output_dir: PathBuf,
    },
    /// Check external sidecar tools (`ffmpeg`, `yt-dlp`, `chromium`).
    Check,
    /// Run as a browser Native Messaging host reading length-prefixed JSON from stdin.
    NativeHost,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliScanMode {
    Auto,
    Ssr,
    Csr,
}

impl From<CliScanMode> for PageScanMode {
    fn from(val: CliScanMode) -> Self {
        match val {
            CliScanMode::Auto => PageScanMode::Auto,
            CliScanMode::Ssr => PageScanMode::SsrOnly,
            CliScanMode::Csr => PageScanMode::CsrBrowser,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliCategory {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    All,
}

impl From<CliCategory> for MediaCategory {
    fn from(val: CliCategory) -> Self {
        match val {
            CliCategory::Image => MediaCategory::Image,
            CliCategory::Video => MediaCategory::Video,
            CliCategory::Audio => MediaCategory::Audio,
            CliCategory::Document => MediaCategory::Document,
            CliCategory::Archive => MediaCategory::Archive,
            CliCategory::All => MediaCategory::All,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Command::Check => {
            run_diagnostics();
            Ok(())
        }
        Command::NativeHost => run_native_host().await,
        Command::Download {
            url,
            output_dir,
            filename,
            connections,
            speed_limit,
            proxy,
            verify_sha256,
            extract_audio,
            extract_archive,
        } => {
            let engine = OmniFetchEngine::new(EngineConfig {
                default_output_dir: output_dir.clone(),
                ..Default::default()
            })?;
            let rx = engine.subscribe();

            let mut post_process = Vec::new();
            if let Some(hex) = verify_sha256 {
                post_process.push(PostProcessStep::VerifyChecksum {
                    algorithm: ChecksumAlgorithm::Sha256,
                    expected_hex: hex,
                });
            }
            if let Some(format) = extract_audio {
                post_process.push(PostProcessStep::ExtractAudio {
                    format,
                    bitrate_kbps: Some(192),
                    embed_thumbnail: false,
                });
            }
            if extract_archive {
                post_process.push(PostProcessStep::ExtractArchive {
                    delete_archive_after: false,
                });
            }

            let id = engine
                .enqueue(DownloadRequest {
                    url,
                    output_dir,
                    filename_override: filename,
                    kind_hint: None,
                    headers: BTreeMap::new(),
                    proxy_url: proxy,
                    connections_max: connections,
                    speed_limit_bytes_per_second: speed_limit,
                    post_process,
                    content_filter: None,
                })
                .await?;

            wait_for_tasks(vec![id], rx).await
        }
        Command::Bulk {
            mut urls,
            input_file,
            output_dir,
            connections,
        } => {
            if let Some(path) = input_file {
                let contents = std::fs::read_to_string(&path)?;
                for line in contents.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('#') {
                        urls.push(trimmed.to_string());
                    }
                }
            }
            if urls.is_empty() {
                return Err("provide at least one URL or --input-file for bulk download".into());
            }
            let engine = OmniFetchEngine::new(EngineConfig {
                default_output_dir: output_dir.clone(),
                ..Default::default()
            })?;
            let rx = engine.subscribe();

            let requests = urls
                .into_iter()
                .map(|url| DownloadRequest {
                    url,
                    output_dir: output_dir.clone(),
                    filename_override: None,
                    kind_hint: None,
                    headers: BTreeMap::new(),
                    proxy_url: None,
                    connections_max: connections,
                    speed_limit_bytes_per_second: None,
                    post_process: Vec::new(),
                    content_filter: None,
                })
                .collect();

            let ids = engine.enqueue_bulk(requests).await?;
            wait_for_tasks(ids, rx).await
        }
        Command::Scan {
            url,
            mode,
            category,
            ext,
            min_bytes,
            css,
            output_dir,
        } => {
            let engine = OmniFetchEngine::new(EngineConfig {
                default_output_dir: output_dir.clone(),
                ..Default::default()
            })?;
            let rx = engine.subscribe();
            let filter = ContentFilter {
                categories: category.into_iter().map(Into::into).collect(),
                extensions: ext,
                bytes_min: min_bytes,
                css_selector: css,
                ..Default::default()
            };

            let (_scan_id, queued_ids) = engine
                .scan_and_enqueue(&url, mode.into(), filter, output_dir)
                .await?;
            println!(
                "Discovered and queued {} matching item(s).",
                queued_ids.len()
            );
            if queued_ids.is_empty() {
                return Ok(());
            }
            wait_for_tasks(queued_ids, rx).await
        }
    }
}

async fn wait_for_tasks(
    task_ids: Vec<TaskId>,
    rx: flume::Receiver<EngineEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut pending: HashSet<TaskId> = task_ids.into_iter().collect();
    let mut any_failed = false;

    while !pending.is_empty() {
        let Ok(event) = rx.recv_async().await else {
            break;
        };
        match event {
            EngineEvent::StateChanged { task_id, from, to } => {
                println!("[{task_id}] {from} -> {to}");
            }
            EngineEvent::Progress(p) => {
                let speed = format_bytes(p.speed_bytes_per_second);
                let done = format_bytes(p.downloaded_bytes);
                if let Some(total) = p.total_bytes {
                    let pct = if total > 0 {
                        (p.downloaded_bytes as f64 / total as f64) * 100.0
                    } else {
                        0.0
                    };
                    let total_str = format_bytes(total);
                    let eta_str = p
                        .eta_seconds
                        .map(|s| format!(" • ETA {s}s"))
                        .unwrap_or_default();
                    print!(
                        "\r[{}] {pct:.1}% ({done} / {total_str} • {speed}/s{eta_str})   ",
                        p.task_id
                    );
                } else {
                    print!("\r[{}] {done} ({speed}/s)   ", p.task_id);
                }
            }
            EngineEvent::Completed {
                task_id,
                output_path,
            } => {
                println!("\n[{task_id}] Completed -> {output_path}");
                pending.remove(&task_id);
            }
            EngineEvent::Failed {
                task_id,
                error_message,
                ..
            } => {
                eprintln!("\n[{task_id}] Failed: {error_message}");
                pending.remove(&task_id);
                any_failed = true;
            }
            EngineEvent::PageScanDiscovered {
                matched_count,
                total_scanned_count,
                ..
            } => {
                println!(
                    "Scan matched {matched_count} of {total_scanned_count} discovered resources."
                );
            }
            EngineEvent::PostProcessProgress {
                task_id,
                step_name,
                percent,
            } => {
                println!("[{task_id}] {step_name}: {percent:.0}%");
            }
            EngineEvent::Warning { task_id, message } => {
                eprintln!("[{task_id}] warning: {message}");
            }
        }
    }

    if any_failed {
        Err("one or more tasks failed".into())
    } else {
        Ok(())
    }
}

async fn run_native_host() -> Result<(), Box<dyn std::error::Error>> {
    let engine = OmniFetchEngine::new(EngineConfig::default())?;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();

    while let Some(msg) = read_native_message(&mut stdin)? {
        let resp = match msg {
            NativeMessageRequest::Ping => NativeMessageResponse::Pong,
            NativeMessageRequest::Enqueue { request } => match engine.enqueue(*request).await {
                Ok(task_id) => NativeMessageResponse::Queued { task_id },
                Err(err) => NativeMessageResponse::Error {
                    message: err.to_string(),
                },
            },
        };
        write_native_message(&mut stdout, &resp)?;
    }
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn run_diagnostics() {
    match FfmpegSidecar::discover(None) {
        Ok(ff) => println!("ffmpeg:     OK ({})", ff.executable().display()),
        Err(e) => println!("ffmpeg:     MISSING ({e})"),
    }
    let ytdlp = YtDlpExtractor::new(PathBuf::from("."));
    match ytdlp.discover_binary() {
        Ok(path) => println!("yt-dlp:     OK ({})", path.display()),
        Err(e) => println!("yt-dlp:     MISSING ({e})"),
    }
    let gallery = GalleryDlExtractor::new(PathBuf::from("."));
    match gallery.discover_binary() {
        Ok(path) => println!("gallery-dl: OK ({})", path.display()),
        Err(e) => println!("gallery-dl: MISSING ({e})"),
    }
    match discover_chromium_binary() {
        Ok(path) => println!("chromium:   OK ({})", path.display()),
        Err(e) => println!("chromium:   MISSING ({e})"),
    }
    let js_runtime = ["deno", "node", "bun"]
        .into_iter()
        .find(|bin| which_in_path(bin).is_some());
    match js_runtime {
        Some(rt) => println!("js-runtime: OK ({rt} — supports yt-dlp EJS n-challenge)"),
        None => {
            println!("js-runtime: MISSING (install `deno` or `node` for YouTube EJS n-challenge)")
        }
    }
}

fn which_in_path(bin: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{bin}.exe")
    } else {
        bin.to_string()
    };
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|d| d.join(&exe))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{Cli, CliCategory, CliScanMode, Command};

    #[test]
    fn parses_scan_command_with_selective_filters() {
        let cli = Cli::try_parse_from([
            "omnifetch",
            "scan",
            "https://example.com/gallery",
            "--mode",
            "csr",
            "--category",
            "image",
            "--ext",
            "webp",
            "--min-bytes",
            "4096",
        ])
        .expect("parse cli");

        match cli.command {
            Command::Scan {
                url,
                mode,
                category,
                ext,
                min_bytes,
                ..
            } => {
                assert_eq!(url, "https://example.com/gallery");
                assert!(matches!(mode, CliScanMode::Csr));
                assert!(matches!(category.as_slice(), [CliCategory::Image]));
                assert_eq!(ext, vec!["webp"]);
                assert_eq!(min_bytes, Some(4096));
            }
            _ => panic!("expected Scan command"),
        }
    }
}
