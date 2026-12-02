use std::path::Path;

use dash_mpd::{AdaptationSet, MPD, Representation};
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{EngineEvent, OmniError, TaskId};
use reqwest::Client;
use reqwest::header::HeaderMap;
use url::Url;

/// Downloads and muxes an MPEG-DASH (`.mpd`) stream's best video + audio representations.
pub async fn download_dash(
    task_id: TaskId,
    client: &Client,
    mpd_url: &str,
    headers: &HeaderMap,
    output_path: &Path,
    ffmpeg_path: Option<&Path>,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    let xml = fetch_text(client, mpd_url, headers).await?;
    let mpd: MPD = dash_mpd::parse(&xml).map_err(|err| OmniError::InvalidInput {
        reason: format!("invalid DASH MPD manifest: {err}"),
    })?;

    let base_url = Url::parse(mpd_url).map_err(|e| OmniError::InvalidUrl {
        url: mpd_url.to_string(),
        reason: e.to_string(),
    })?;

    let period = mpd.periods.first().ok_or_else(|| OmniError::InvalidInput {
        reason: "DASH MPD contains no <Period>".into(),
    })?;

    let video_rep = select_best_representation(&period.adaptations, "video")?;
    let audio_rep = select_best_representation(&period.adaptations, "audio").ok();

    let temp_dir = tempfile::tempdir()?;
    let video_path = temp_dir.path().join("video_track.mp4");
    let video_bytes =
        download_representation_base_url(client, &base_url, video_rep, headers, &video_path)
            .await?;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if let Some(audio) = audio_rep {
        let audio_path = temp_dir.path().join("audio_track.m4a");
        let audio_bytes =
            download_representation_base_url(client, &base_url, audio, headers, &audio_path)
                .await?;
        let ffmpeg = FfmpegSidecar::discover(ffmpeg_path)?;
        ffmpeg
            .mux_video_audio(task_id, &video_path, &audio_path, output_path, true, events)
            .await?;
        Ok(video_bytes + audio_bytes)
    } else {
        tokio::fs::copy(&video_path, output_path).await?;
        Ok(video_bytes)
    }
}

fn select_best_representation<'a>(
    adaptations: &'a [AdaptationSet],
    kind: &str,
) -> Result<&'a Representation, OmniError> {
    let matching = adaptations
        .iter()
        .filter(|a| {
            a.contentType.as_deref() == Some(kind)
                || a.mimeType
                    .as_deref()
                    .is_some_and(|m| m.starts_with(&format!("{kind}/")))
        })
        .flat_map(|a| a.representations.iter());

    matching
        .max_by_key(|r| r.bandwidth.unwrap_or(0))
        .ok_or_else(|| OmniError::InvalidInput {
            reason: format!("no {kind} representation found in DASH MPD"),
        })
}

async fn download_representation_base_url(
    client: &Client,
    base_url: &Url,
    rep: &Representation,
    headers: &HeaderMap,
    out_path: &Path,
) -> Result<u64, OmniError> {
    let rel = rep
        .BaseURL
        .first()
        .map(|b| b.base.as_str())
        .ok_or_else(|| OmniError::InvalidInput {
            reason: "DASH representation missing BaseURL".into(),
        })?;
    let media_url = base_url
        .join(rel)
        .map_err(|e| OmniError::InvalidUrl {
            url: rel.to_string(),
            reason: e.to_string(),
        })?
        .to_string();

    let resp = client
        .get(&media_url)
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
            message: format!("failed to download DASH track {media_url}"),
            retry_after_seconds: None,
        });
    }
    let bytes = resp.bytes().await.map_err(|e| OmniError::Network {
        message: e.to_string(),
        retryable: true,
    })?;
    let len = bytes.len() as u64;
    tokio::fs::write(out_path, &bytes).await?;
    Ok(len)
}

async fn fetch_text(client: &Client, url: &str, headers: &HeaderMap) -> Result<String, OmniError> {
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
            message: format!("failed to fetch DASH MPD {url}"),
            retry_after_seconds: None,
        });
    }
    resp.text().await.map_err(|e| OmniError::Network {
        message: e.to_string(),
        retryable: true,
    })
}

#[cfg(test)]
mod tests {
    use super::select_best_representation;

    #[test]
    fn parses_mpd_and_selects_highest_bandwidth_video_and_audio() {
        let xml = r#"<?xml version="1.0"?>
        <MPD xmlns="urn:mpeg:dash:schema:mpd:2011" minBufferTime="PT1.5S" type="static">
          <Period>
            <AdaptationSet mimeType="video/mp4">
              <Representation id="v1" bandwidth="500000"><BaseURL>v500.mp4</BaseURL></Representation>
              <Representation id="v2" bandwidth="2000000"><BaseURL>v2000.mp4</BaseURL></Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="audio/mp4">
              <Representation id="a1" bandwidth="128000"><BaseURL>a128.m4a</BaseURL></Representation>
            </AdaptationSet>
          </Period>
        </MPD>"#;

        let mpd = dash_mpd::parse(xml).expect("parse mpd");
        let period = &mpd.periods[0];
        let best_v = select_best_representation(&period.adaptations, "video").expect("video");
        let best_a = select_best_representation(&period.adaptations, "audio").expect("audio");

        assert_eq!(best_v.id.as_deref(), Some("v2"));
        assert_eq!(best_a.id.as_deref(), Some("a1"));
    }
}
