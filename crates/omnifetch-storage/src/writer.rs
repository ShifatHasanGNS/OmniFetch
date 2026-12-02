use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use omnifetch_core::OmniError;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::paths::to_platform_long_path;

/// Bounded queue depth between async network workers and the blocking disk writer.
const WRITER_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug)]
struct WriteChunk {
    offset: u64,
    data: Bytes,
}

/// High-throughput positional file writer backed by a dedicated `spawn_blocking` loop.
///
/// Uses `pwrite` (`write_at`) on Unix/macOS and `seek_write` on Windows so parallel
/// download segments can write out-of-order without cursor lock contention.
pub struct PositionalWriter {
    sender: mpsc::Sender<WriteChunk>,
    worker: JoinHandle<Result<(), OmniError>>,
}

impl PositionalWriter {
    /// Opens or creates `path` for positional writes.
    ///
    /// When `expected_len` is `Some(len)`, pre-allocates/sets file length via `set_len`
    /// so sparse blocks are reserved up front.
    pub fn open(path: &Path, expected_len: Option<u64>) -> Result<Self, OmniError> {
        let safe_path = to_platform_long_path(path);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&safe_path)?;

        if let Some(len) = expected_len
            && file.metadata()?.len() != len
        {
            file.set_len(len)?;
        }

        let file = Arc::new(file);
        let (sender, mut receiver) = mpsc::channel::<WriteChunk>(WRITER_CHANNEL_CAPACITY);

        let worker_file = Arc::clone(&file);
        let worker = tokio::task::spawn_blocking(move || -> Result<(), OmniError> {
            while let Some(chunk) = receiver.blocking_recv() {
                write_all_at(&worker_file, chunk.offset, &chunk.data)?;
            }
            worker_file.sync_data()?;
            Ok(())
        });

        Ok(Self { sender, worker })
    }

    /// Enqueues a positional chunk write. Applies backpressure when the channel is full.
    pub async fn write_at(&self, offset: u64, data: Bytes) -> Result<(), OmniError> {
        if data.is_empty() {
            return Ok(());
        }
        self.sender
            .send(WriteChunk { offset, data })
            .await
            .map_err(|_| {
                OmniError::Storage("positional writer task terminated unexpectedly".into())
            })
    }

    /// Flushes all queued writes and syncs data to disk.
    pub async fn finish(self) -> Result<(), OmniError> {
        drop(self.sender);
        self.worker
            .await
            .map_err(|err| OmniError::Storage(format!("writer task join failed: {err}")))?
    }
}

fn write_all_at(file: &File, mut offset: u64, mut buf: &[u8]) -> Result<(), OmniError> {
    while !buf.is_empty() {
        let written = platform_write_at(file, buf, offset);
        match written {
            Ok(0) => {
                return Err(OmniError::Io(std::io::Error::new(
                    ErrorKind::WriteZero,
                    "failed to write chunk bytes at offset",
                )));
            }
            Ok(n) => {
                offset = offset.saturating_add(n as u64);
                buf = &buf[n..];
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(OmniError::Io(err)),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn platform_write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}

#[cfg(windows)]
fn platform_write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::PositionalWriter;

    #[tokio::test]
    async fn out_of_order_positional_writes_assemble_exact_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("assembled.bin.omnifetch.part");

        let writer = PositionalWriter::open(&path, Some(15)).expect("open writer");
        writer
            .write_at(10, Bytes::from_static(b"WORLD"))
            .await
            .expect("write tail");
        writer
            .write_at(0, Bytes::from_static(b"HELLO"))
            .await
            .expect("write head");
        writer
            .write_at(5, Bytes::from_static(b"_____"))
            .await
            .expect("write mid");
        writer.finish().await.expect("finish");

        let content = std::fs::read(&path).expect("read back");
        assert_eq!(&content, b"HELLO_____WORLD");
    }
}
