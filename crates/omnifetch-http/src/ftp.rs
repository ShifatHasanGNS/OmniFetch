use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use omnifetch_core::{DownloadOutcome, EngineEvent, OmniError, TaskId, TaskProgress, TaskState};
use omnifetch_storage::{part_file_path, sanitize_filename};
use suppaftp::types::FileType;
use suppaftp::{RustlsConnector, RustlsFtpStream};
use url::Url;

const FTP_CHUNK_BYTES: usize = 64 * 1024;

/// Downloads a file over `ftp://` or `ftps://` with `REST` resume support.
pub async fn download_ftp(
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

    let is_ftps = parsed.scheme().eq_ignore_ascii_case("ftps");
    let host = parsed
        .host_str()
        .ok_or_else(|| OmniError::InvalidUrl {
            url: raw_url.to_string(),
            reason: "FTP URL missing host".into(),
        })?
        .to_string();
    let port = parsed.port().unwrap_or(if is_ftps { 990 } else { 21 });
    let user = if parsed.username().is_empty() {
        "anonymous".to_string()
    } else {
        parsed.username().to_string()
    };
    let pass = parsed.password().unwrap_or("anonymous@").to_string();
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

    let part_clone = part_path.clone();
    let total_written = tokio::task::spawn_blocking(move || -> Result<u64, OmniError> {
        let addr = format!("{host}:{port}");
        let mut ftp = RustlsFtpStream::connect(&addr).map_err(ftp_err)?;
        if is_ftps {
            let mut root_store = rustls::RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let tls_config = rustls::ClientConfig::builder()
                .with_root_certificates(root_store)
                .with_no_client_auth();
            let connector = RustlsConnector::from(Arc::new(tls_config));
            ftp = ftp.into_secure(connector, &host).map_err(ftp_err)?;
        }
        transfer_ftp(
            &mut ftp,
            &user,
            &pass,
            &remote_path,
            &part_clone,
            task_id,
            &events,
        )
    })
    .await
    .map_err(|err| OmniError::Storage(format!("FTP worker panicked: {err}")))??;

    tokio::fs::rename(&part_path, &final_path).await?;
    Ok(DownloadOutcome {
        task_id,
        output_path: final_path,
        total_bytes: total_written,
    })
}

fn transfer_ftp(
    ftp: &mut RustlsFtpStream,
    user: &str,
    pass: &str,
    remote_path: &str,
    part_path: &Path,
    task_id: TaskId,
    events: &flume::Sender<EngineEvent>,
) -> Result<u64, OmniError> {
    ftp.login(user, pass).map_err(ftp_err)?;
    ftp.transfer_type(FileType::Binary).map_err(ftp_err)?;

    let total_size = ftp.size(remote_path).ok().map(|s| s as u64);
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .truncate(false)
        .open(part_path)?;
    let existing_len = file.metadata()?.len();
    if existing_len > 0 && ftp.resume_transfer(existing_len as usize).is_ok() {
        file.seek(SeekFrom::Start(existing_len))?;
    } else {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
    }

    let mut written = file.stream_position()?;
    let started_at = Instant::now();
    let mut reader = ftp.retr_as_stream(remote_path).map_err(ftp_err)?;
    let mut buf = vec![0u8; FTP_CHUNK_BYTES];

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        written += n as u64;

        let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
        let _ = events.send(EngineEvent::Progress(TaskProgress {
            task_id,
            downloaded_bytes: written,
            total_bytes: total_size,
            speed_bytes_per_second: (written as f64 / elapsed) as u64,
            eta_seconds: None,
            active_connections: 1,
        }));
    }

    ftp.finalize_retr_stream(reader).map_err(ftp_err)?;
    let _ = ftp.quit();
    file.sync_data()?;
    Ok(written)
}

fn ftp_err(err: suppaftp::FtpError) -> OmniError {
    OmniError::Network {
        message: format!("FTP error: {err}"),
        retryable: true,
    }
}
