use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use omnifetch_core::{DownloadOutcome, EngineEvent, OmniError, TaskId, TaskProgress, TaskState};
use omnifetch_storage::{PositionalWriter, part_file_path, sanitize_filename};
use russh::client;
use russh_sftp::client::SftpSession;
use tokio::io::AsyncReadExt;
use url::Url;

const SFTP_CHUNK_BYTES: usize = 64 * 1024;

struct SshClientHandler;

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Downloads a file over `sftp://[user[:pass]@]host[:port]/path` in pure Rust (`russh` + `russh-sftp`).
pub async fn download_sftp(
    task_id: TaskId,
    raw_url: &str,
    output_dir: &Path,
    filename_override: Option<&str>,
    events: flume::Sender<EngineEvent>,
) -> Result<DownloadOutcome, OmniError> {
    let parsed = Url::parse(raw_url).map_err(|err| OmniError::InvalidUrl {
        url: raw_url.to_string(),
        reason: err.to_string(),
    })?;

    let host = parsed
        .host_str()
        .ok_or_else(|| OmniError::InvalidUrl {
            url: raw_url.to_string(),
            reason: "SFTP URL missing host".into(),
        })?
        .to_string();
    let port = parsed.port().unwrap_or(22);
    let user = if parsed.username().is_empty() {
        "anonymous".to_string()
    } else {
        parsed.username().to_string()
    };
    let password = parsed.password().unwrap_or_default().to_string();
    let remote_path = parsed.path().to_string();

    let default_name = parsed
        .path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .unwrap_or("download");
    let filename = filename_override
        .map(sanitize_filename)
        .unwrap_or_else(|| sanitize_filename(default_name));

    std::fs::create_dir_all(output_dir)?;
    let final_path = output_dir.join(filename);
    let part_path = part_file_path(&final_path);

    let _ = events.send(EngineEvent::StateChanged {
        task_id,
        from: TaskState::Queued,
        to: TaskState::Downloading,
    });

    let config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(30)),
        ..Default::default()
    });
    let mut session = client::connect(config, (host.as_str(), port), SshClientHandler)
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP connect failed: {err}"),
            retryable: true,
        })?;

    let auth_res = session
        .authenticate_password(user, password)
        .await
        .map_err(|err| OmniError::AuthRequired {
            reason: format!("SFTP password auth failed: {err}"),
        })?;
    if !auth_res.success() {
        return Err(OmniError::AuthRequired {
            reason: "SFTP authentication rejected".into(),
        });
    }

    let channel = session
        .channel_open_session()
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP channel open failed: {err}"),
            retryable: true,
        })?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP subsystem request failed: {err}"),
            retryable: false,
        })?;

    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP session init failed: {err}"),
            retryable: false,
        })?;

    let metadata = sftp
        .metadata(&remote_path)
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP stat failed for {remote_path}: {err}"),
            retryable: false,
        })?;
    let total_size = metadata.size;

    let mut remote_file = sftp
        .open(&remote_path)
        .await
        .map_err(|err| OmniError::Network {
            message: format!("SFTP open failed for {remote_path}: {err}"),
            retryable: false,
        })?;

    let writer = PositionalWriter::open(&part_path, total_size)?;
    let mut buf = vec![0u8; SFTP_CHUNK_BYTES];
    let mut offset = 0u64;
    let started_at = Instant::now();

    loop {
        let n = remote_file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        writer
            .write_at(offset, Bytes::copy_from_slice(&buf[..n]))
            .await?;
        offset += n as u64;

        let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
        let _ = events.send(EngineEvent::Progress(TaskProgress {
            task_id,
            downloaded_bytes: offset,
            total_bytes: total_size,
            speed_bytes_per_second: (offset as f64 / elapsed) as u64,
            eta_seconds: None,
            active_connections: 1,
        }));
    }

    writer.finish().await?;
    tokio::fs::rename(&part_path, &final_path).await?;

    Ok(DownloadOutcome {
        task_id,
        output_path: final_path,
        total_bytes: offset,
    })
}
