use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use aes::Aes128;
use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use m3u8_rs::{KeyMethod, MediaPlaylist, Playlist};
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{EngineEvent, OmniError, TaskId, TaskProgress};
use reqwest::Client;
use reqwest::header::HeaderMap;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Downloads an HLS (`.m3u8`) stream, decrypting AES-128 segments if needed, and remuxes to MP4.
#[allow(clippy::too_many_arguments)]
pub async fn download_hls(
    task_id: TaskId,
    client: &Client,
    playlist_url: &str,
    headers: &HeaderMap,
    output_path: &Path,
    concurrency_max: usize,
    ffmpeg_path: Option<&Path>,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    let (media_url, media) = fetch_media_playlist(client, playlist_url, headers).await?;
    let base_url = Url::parse(&media_url).map_err(|e| OmniError::InvalidUrl {
        url: media_url.clone(),
        reason: e.to_string(),
    })?;

    if media.segments.is_empty() {
        return Err(OmniError::InvalidInput {
            reason: "HLS media playlist contains no segments".into(),
        });
    }

    let temp_dir = tempfile::tempdir()?;
    let init_bytes = fetch_init_segment(client, &base_url, &media, headers).await?;
    let total_segments = media.segments.len();
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    let semaphore = Arc::new(Semaphore::new(concurrency_max.max(1)));
    let started_at = Instant::now();

    let mut active_key: Option<m3u8_rs::Key> = None;
    let mut cached_key: Option<(String, [u8; 16])> = None;
    let mut jobs = Vec::with_capacity(total_segments);

    for (idx, seg) in media.segments.iter().enumerate() {
        if let Some(key) = &seg.key {
            active_key = if matches!(key.method, KeyMethod::None) {
                None
            } else {
                Some(key.clone())
            };
        }

        let seg_url = base_url
            .join(&seg.uri)
            .map_err(|e| OmniError::InvalidUrl {
                url: seg.uri.clone(),
                reason: e.to_string(),
            })?
            .to_string();

        let aes_key_iv = if let Some(key) = &active_key {
            match &key.method {
                KeyMethod::None => None,
                KeyMethod::AES128 => {
                    let key_uri = key.uri.as_deref().ok_or_else(|| OmniError::InvalidInput {
                        reason: "HLS AES-128 key missing URI".into(),
                    })?;
                    let full_key_url = base_url
                        .join(key_uri)
                        .map_err(|e| OmniError::InvalidUrl {
                            url: key_uri.to_string(),
                            reason: e.to_string(),
                        })?
                        .to_string();
                    let key_bytes = match &cached_key {
                        Some((u, k)) if u == &full_key_url => *k,
                        _ => {
                            let fetched = fetch_aes_key(client, &full_key_url, headers).await?;
                            cached_key = Some((full_key_url, fetched));
                            fetched
                        }
                    };
                    let iv = parse_hls_iv(key.iv.as_deref(), media.media_sequence + idx as u64)?;
                    Some((key_bytes, iv))
                }
                other => {
                    return Err(OmniError::UnsupportedDrm {
                        scheme: format!("HLS {other:?}"),
                    });
                }
            }
        } else {
            None
        };

        jobs.push((idx, seg_url, aes_key_iv));
    }

    let mut join_set = JoinSet::new();
    for (idx, seg_url, aes_key_iv) in jobs {
        let client = client.clone();
        let headers = headers.clone();
        let sem = Arc::clone(&semaphore);
        let counter = Arc::clone(&downloaded_bytes);
        let events = events.clone();
        let seg_path = temp_dir.path().join(format!("seg_{idx:06}.ts"));

        join_set.spawn(async move {
            let _permit = sem.acquire().await.map_err(|_| OmniError::Cancelled)?;
            let resp = client
                .get(&seg_url)
                .headers(headers)
                .send()
                .await
                .map_err(|e| OmniError::Network {
                    message: e.to_string(),
                    retryable: e.is_timeout() || e.is_connect(),
                })?;

            if !resp.status().is_success() {
                return Err(OmniError::HttpStatus {
                    status_code: resp.status().as_u16(),
                    message: format!("HLS segment {idx} failed"),
                    retry_after_seconds: None,
                });
            }

            let mut data = resp
                .bytes()
                .await
                .map_err(|e| OmniError::Network {
                    message: e.to_string(),
                    retryable: true,
                })?
                .to_vec();

            if let Some((key, iv)) = aes_key_iv {
                data = decrypt_aes128_cbc(&key, &iv, &data)?;
            }

            let len = data.len() as u64;
            tokio::fs::write(&seg_path, &data).await?;
            let total_done = counter.fetch_add(len, Ordering::Relaxed) + len;

            let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
            let _ = events.send(EngineEvent::Progress(TaskProgress {
                task_id,
                downloaded_bytes: total_done,
                total_bytes: None,
                speed_bytes_per_second: (total_done as f64 / elapsed) as u64,
                eta_seconds: None,
                active_connections: concurrency_max as u16,
            }));

            Ok::<(usize, PathBuf), OmniError>((idx, seg_path))
        });
    }

    let mut completed_paths = Vec::with_capacity(total_segments);
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(pair)) => completed_paths.push(pair),
            Ok(Err(err)) => return Err(err),
            Err(join_err) => {
                return Err(OmniError::Network {
                    message: format!("HLS worker panicked: {join_err}"),
                    retryable: false,
                });
            }
        }
    }
    completed_paths.sort_by_key(|(idx, _)| *idx);

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if let Some(init) = init_bytes {
        // fMP4 HLS: prepend init segment and concatenate segments directly.
        let mut combined = init;
        for (_, path) in &completed_paths {
            combined.extend_from_slice(&tokio::fs::read(path).await?);
        }
        tokio::fs::write(output_path, &combined).await?;
    } else if let Ok(ffmpeg) = FfmpegSidecar::discover(ffmpeg_path)
        && output_path.extension().and_then(|e| e.to_str()) != Some("ts")
    {
        let concat_path = temp_dir.path().join("concat.txt");
        let mut concat_body = String::new();
        for (_, path) in &completed_paths {
            concat_body.push_str(&format!("file '{}'\n", path.display()));
        }
        tokio::fs::write(&concat_path, concat_body).await?;
        ffmpeg
            .remux_concat(task_id, &concat_path, output_path, true, events)
            .await?;
    } else {
        let mut combined = Vec::new();
        for (_, path) in &completed_paths {
            combined.extend_from_slice(&tokio::fs::read(path).await?);
        }
        tokio::fs::write(output_path, &combined).await?;
    }

    Ok(downloaded_bytes.load(Ordering::Relaxed))
}

async fn fetch_media_playlist(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
) -> Result<(String, MediaPlaylist), OmniError> {
    let bytes = fetch_bytes(client, url, headers).await?;
    let parsed = m3u8_rs::parse_playlist_res(&bytes).map_err(|_| OmniError::InvalidInput {
        reason: format!("invalid HLS playlist at {url}"),
    })?;

    match parsed {
        Playlist::MediaPlaylist(media) => Ok((url.to_string(), media)),
        Playlist::MasterPlaylist(master) => {
            let best = master
                .variants
                .iter()
                .max_by_key(|v| v.bandwidth)
                .ok_or_else(|| OmniError::InvalidInput {
                    reason: "HLS master playlist has no variants".into(),
                })?;
            let base = Url::parse(url).map_err(|e| OmniError::InvalidUrl {
                url: url.to_string(),
                reason: e.to_string(),
            })?;
            let variant_url = base
                .join(&best.uri)
                .map_err(|e| OmniError::InvalidUrl {
                    url: best.uri.clone(),
                    reason: e.to_string(),
                })?
                .to_string();

            let variant_bytes = fetch_bytes(client, &variant_url, headers).await?;
            match m3u8_rs::parse_playlist_res(&variant_bytes) {
                Ok(Playlist::MediaPlaylist(media)) => Ok((variant_url, media)),
                _ => Err(OmniError::InvalidInput {
                    reason: format!("expected media playlist at {variant_url}"),
                }),
            }
        }
    }
}

async fn fetch_init_segment(
    client: &Client,
    base_url: &Url,
    media: &MediaPlaylist,
    headers: &HeaderMap,
) -> Result<Option<Vec<u8>>, OmniError> {
    let Some(first_map) = media.segments.iter().find_map(|s| s.map.as_ref()) else {
        return Ok(None);
    };
    let map_url = base_url
        .join(&first_map.uri)
        .map_err(|e| OmniError::InvalidUrl {
            url: first_map.uri.clone(),
            reason: e.to_string(),
        })?
        .to_string();
    Ok(Some(fetch_bytes(client, &map_url, headers).await?))
}

async fn fetch_aes_key(
    client: &Client,
    key_url: &str,
    headers: &HeaderMap,
) -> Result<[u8; 16], OmniError> {
    let bytes = fetch_bytes(client, key_url, headers).await?;
    if bytes.len() != 16 {
        return Err(OmniError::InvalidInput {
            reason: format!("HLS AES-128 key must be 16 bytes, got {}", bytes.len()),
        });
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&bytes);
    Ok(key)
}

async fn fetch_bytes(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
) -> Result<Vec<u8>, OmniError> {
    let resp = client
        .get(url)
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
            message: format!("failed to fetch {url}"),
            retry_after_seconds: None,
        });
    }
    Ok(resp
        .bytes()
        .await
        .map_err(|e| OmniError::Network {
            message: e.to_string(),
            retryable: true,
        })?
        .to_vec())
}

fn parse_hls_iv(iv_opt: Option<&str>, sequence: u64) -> Result<[u8; 16], OmniError> {
    if let Some(raw) = iv_opt {
        let stripped = raw.trim().trim_start_matches("0x").trim_start_matches("0X");
        let bytes = hex::decode(stripped).map_err(|err| OmniError::InvalidInput {
            reason: format!("invalid HLS IV hex '{raw}': {err}"),
        })?;
        if bytes.len() != 16 {
            return Err(OmniError::InvalidInput {
                reason: format!("HLS IV must be 16 bytes, got {}", bytes.len()),
            });
        }
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&bytes);
        return Ok(iv);
    }

    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&sequence.to_be_bytes());
    Ok(iv)
}

pub fn decrypt_aes128_cbc(
    key: &[u8; 16],
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>, OmniError> {
    let mut buf = ciphertext.to_vec();
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    let decrypted =
        dec.decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|_| OmniError::InvalidInput {
                reason: "HLS AES-128-CBC decryption failed".into(),
            })?;
    Ok(decrypted.to_vec())
}

#[cfg(test)]
mod tests {
    use aes::Aes128;
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::Response;
    use axum::routing::get;
    use omnifetch_core::TaskId;
    use reqwest::Client;
    use reqwest::header::HeaderMap;

    use super::download_hls;

    type Aes128CbcEnc = cbc::Encryptor<Aes128>;

    #[tokio::test]
    async fn downloads_and_decrypts_aes128_hls_segments() {
        let key = [0x42u8; 16];
        let iv = [0x00u8; 16];
        let seg0_plain = b"SEGMENT_ZERO_DATA_";
        let seg1_plain = b"SEGMENT_ONE_DATA!";

        let mut buf0 = vec![0u8; seg0_plain.len() + 16];
        buf0[..seg0_plain.len()].copy_from_slice(seg0_plain);
        let seg0_enc = Aes128CbcEnc::new(&key.into(), &iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf0, seg0_plain.len())
            .expect("enc0")
            .to_vec();

        let mut buf1 = vec![0u8; seg1_plain.len() + 16];
        buf1[..seg1_plain.len()].copy_from_slice(seg1_plain);
        let seg1_enc = Aes128CbcEnc::new(&key.into(), &iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf1, seg1_plain.len())
            .expect("enc1")
            .to_vec();

        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nmedia.m3u8\n";
        let media = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x00000000000000000000000000000000\n#EXTINF:2.0,\nseg0.ts\n#EXTINF:2.0,\nseg1.ts\n#EXT-X-ENDLIST\n";

        let app = Router::new()
            .route("/master.m3u8", get(move || async move { master }))
            .route("/media.m3u8", get(move || async move { media }))
            .route("/key.bin", get(move || async move { key.to_vec() }))
            .route(
                "/seg0.ts",
                get(move || {
                    let data = seg0_enc.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(axum::body::Body::from(data))
                            .expect("resp")
                    }
                }),
            )
            .route(
                "/seg1.ts",
                get(move || {
                    let data = seg1_enc.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(axum::body::Body::from(data))
                            .expect("resp")
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let out_path = dir.path().join("video.ts");
        let (tx, _rx) = flume::unbounded();

        download_hls(
            TaskId::new(),
            &Client::new(),
            &format!("http://{addr}/master.m3u8"),
            &HeaderMap::new(),
            &out_path,
            2,
            None,
            &tx,
        )
        .await
        .expect("download hls");

        let assembled = std::fs::read(&out_path).expect("read");
        assert_eq!(&assembled, b"SEGMENT_ZERO_DATA_SEGMENT_ONE_DATA!");
    }
}
