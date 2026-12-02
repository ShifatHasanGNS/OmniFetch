use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use m3u8_rs::Playlist;
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{EngineEvent, OmniError, TaskId, TaskProgress};
use reqwest::Client;
use reqwest::header::HeaderMap;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::watch;
use url::Url;

/// Polls a live HLS `.m3u8` sliding-window playlist until `#EXT-X-ENDLIST` or cancellation,
/// deduplicating segments by sequence number and remuxing on completion.
#[allow(clippy::too_many_arguments)]
pub async fn record_live_hls(
    task_id: TaskId,
    client: &Client,
    playlist_url: &str,
    headers: &HeaderMap,
    output_path: &Path,
    ffmpeg_path: Option<&Path>,
    mut cancel_rx: watch::Receiver<bool>,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    let temp_dir = tempfile::tempdir()?;
    let mut seen_sequences: HashSet<u64> = HashSet::new();
    let mut segment_paths: Vec<PathBuf> = Vec::new();
    let mut total_bytes: u64 = 0;
    let started_at = Instant::now();

    loop {
        if *cancel_rx.borrow() {
            break;
        }

        let resp = client
            .get(playlist_url)
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: e.is_timeout() || e.is_connect(),
            })?;
        if !resp.status().is_success() {
            return Err(OmniError::HttpStatus {
                status_code: resp.status().as_u16(),
                message: format!("live HLS playlist fetch failed for {playlist_url}"),
                retry_after_seconds: None,
            });
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| OmniError::Network {
                message: e.to_string(),
                retryable: true,
            })?
            .to_vec();

        let media = match m3u8_rs::parse_playlist_res(&body) {
            Ok(Playlist::MediaPlaylist(m)) => m,
            _ => {
                return Err(OmniError::InvalidInput {
                    reason: format!("expected media playlist for live HLS at {playlist_url}"),
                });
            }
        };

        let base_url = Url::parse(playlist_url).map_err(|e| OmniError::InvalidUrl {
            url: playlist_url.to_string(),
            reason: e.to_string(),
        })?;

        for (idx, seg) in media.segments.iter().enumerate() {
            let seq = media.media_sequence + idx as u64;
            if !seen_sequences.insert(seq) {
                continue;
            }
            let seg_url = base_url
                .join(&seg.uri)
                .map_err(|e| OmniError::InvalidUrl {
                    url: seg.uri.clone(),
                    reason: e.to_string(),
                })?
                .to_string();

            let seg_resp = client
                .get(&seg_url)
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| OmniError::Network {
                    message: e.to_string(),
                    retryable: true,
                })?;
            if seg_resp.status().is_success() {
                let bytes = seg_resp.bytes().await.map_err(|e| OmniError::Network {
                    message: e.to_string(),
                    retryable: true,
                })?;
                let seg_path = temp_dir.path().join(format!("live_{seq:08}.ts"));
                tokio::fs::write(&seg_path, &bytes).await?;
                total_bytes += bytes.len() as u64;
                segment_paths.push(seg_path);

                let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                let _ = events.send(EngineEvent::Progress(TaskProgress {
                    task_id,
                    downloaded_bytes: total_bytes,
                    total_bytes: None,
                    speed_bytes_per_second: (total_bytes as f64 / elapsed) as u64,
                    eta_seconds: None,
                    active_connections: 1,
                }));
            }
        }

        if media.end_list {
            break;
        }

        let poll_secs = (media.target_duration as f32 / 2.0).max(1.0);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs_f32(poll_secs)) => {}
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    break;
                }
            }
        }
    }

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if let Ok(ffmpeg) = FfmpegSidecar::discover(ffmpeg_path)
        && output_path.extension().and_then(|e| e.to_str()) != Some("ts")
    {
        let concat_path = temp_dir.path().join("live_concat.txt");
        let mut list = String::new();
        for p in &segment_paths {
            list.push_str(&format!("file '{}'\n", p.display()));
        }
        tokio::fs::write(&concat_path, list).await?;
        ffmpeg
            .remux_concat(task_id, &concat_path, output_path, true, events)
            .await?;
    } else {
        let mut combined = Vec::new();
        for p in &segment_paths {
            combined.extend_from_slice(&tokio::fs::read(p).await?);
        }
        tokio::fs::write(output_path, &combined).await?;
    }

    Ok(total_bytes)
}

/// Records an RTMP / RTSP / Icecast stream via FFmpeg, sending `q` on cancel for clean trailer finalization.
pub async fn record_rtmp_rtsp(
    stream_url: &str,
    output_path: &Path,
    ffmpeg_path: Option<&Path>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<u64, OmniError> {
    let ffmpeg = FfmpegSidecar::discover(ffmpeg_path)?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut child = Command::new(ffmpeg.executable())
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            stream_url,
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .arg(output_path)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take();
    tokio::select! {
        status = child.wait() => {
            let exit = status?;
            if !exit.success() {
                return Err(OmniError::Network {
                    message: format!("FFmpeg live recording exited with {exit}"),
                    retryable: false,
                });
            }
        }
        _ = cancel_rx.changed() => {
            if *cancel_rx.borrow()
                && let Some(ref mut pipe) = stdin
            {
                let _ = pipe.write_all(b"q\n").await;
                let _ = pipe.flush().await;
            }
            let _ = child.wait().await;
        }
    }

    let meta = tokio::fs::metadata(output_path).await?;
    Ok(meta.len())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::routing::get;
    use omnifetch_core::TaskId;
    use reqwest::Client;
    use reqwest::header::HeaderMap;
    use tokio::sync::watch;

    use super::record_live_hls;

    #[tokio::test]
    async fn live_hls_polls_sliding_window_deduplicates_and_stops_on_endlist() {
        let polls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/live.m3u8",
                get({
                    let polls = Arc::clone(&polls);
                    move || {
                        let count = polls.fetch_add(1, Ordering::SeqCst);
                        async move {
                            if count == 0 {
                                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:1.0,\nseg10.ts\n#EXTINF:1.0,\nseg11.ts\n".to_string()
                            } else {
                                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:11\n#EXTINF:1.0,\nseg11.ts\n#EXTINF:1.0,\nseg12.ts\n#EXT-X-ENDLIST\n".to_string()
                            }
                        }
                    }
                }),
            )
            .route("/seg10.ts", get(|| async { b"S10".to_vec() }))
            .route("/seg11.ts", get(|| async { b"S11".to_vec() }))
            .route("/seg12.ts", get(|| async { b"S12".to_vec() }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let out_path = dir.path().join("live.ts");
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let (tx, _rx) = flume::unbounded();

        let bytes = record_live_hls(
            TaskId::new(),
            &Client::new(),
            &format!("http://{addr}/live.m3u8"),
            &HeaderMap::new(),
            &out_path,
            None,
            cancel_rx,
            &tx,
        )
        .await
        .expect("record live hls");

        assert_eq!(bytes, 9);
        assert_eq!(std::fs::read(&out_path).expect("read"), b"S10S11S12");
    }
}
