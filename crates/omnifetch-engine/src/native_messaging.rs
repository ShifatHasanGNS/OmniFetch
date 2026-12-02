use std::io::{Read, Write};

use omnifetch_core::{DownloadRequest, OmniError, TaskId};
use serde::{Deserialize, Serialize};

const MAX_NATIVE_MESSAGE_BYTES: usize = 1024 * 1024;

/// Inbound message from Chrome/Edge/Firefox Native Messaging host (`stdin`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum NativeMessageRequest {
    Ping,
    Enqueue { request: Box<DownloadRequest> },
}

/// Outbound response written to `stdout` for the browser extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NativeMessageResponse {
    Pong,
    Queued { task_id: TaskId },
    Error { message: String },
}

/// Reads a single 4-byte little-endian length-prefixed JSON message from `reader`.
pub fn read_native_message<R: Read>(
    reader: &mut R,
) -> Result<Option<NativeMessageRequest>, OmniError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(OmniError::Io(err)),
    }

    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_NATIVE_MESSAGE_BYTES {
        return Err(OmniError::InvalidInput {
            reason: format!("invalid native message length: {len} bytes"),
        });
    }

    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;

    let parsed: NativeMessageRequest =
        serde_json::from_slice(&payload).map_err(|err| OmniError::InvalidInput {
            reason: format!("invalid native message JSON: {err}"),
        })?;
    Ok(Some(parsed))
}

/// Writes a single 4-byte little-endian length-prefixed JSON response to `writer`.
pub fn write_native_message<W: Write>(
    writer: &mut W,
    response: &NativeMessageResponse,
) -> Result<(), OmniError> {
    let json = serde_json::to_vec(response).map_err(|err| OmniError::Storage(err.to_string()))?;
    let len = u32::try_from(json.len()).map_err(|_| OmniError::InvalidInput {
        reason: "response exceeds u32 length".into(),
    })?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&json)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use omnifetch_core::TaskId;

    use super::{
        NativeMessageRequest, NativeMessageResponse, read_native_message, write_native_message,
    };

    #[test]
    fn round_trips_length_prefixed_native_messages() {
        let payload = br#"{"action":"ping"}"#;
        let mut framed = Vec::new();
        framed.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        framed.extend_from_slice(payload);

        let mut reader = Cursor::new(framed);
        let decoded = read_native_message(&mut reader)
            .expect("read")
            .expect("some");
        assert!(matches!(decoded, NativeMessageRequest::Ping));
        assert!(read_native_message(&mut reader).expect("eof").is_none());

        let mut out = Vec::new();
        let id = TaskId::new();
        write_native_message(&mut out, &NativeMessageResponse::Queued { task_id: id })
            .expect("write");
        let len = u32::from_le_bytes(out[..4].try_into().expect("4 bytes")) as usize;
        assert_eq!(out.len(), 4 + len);
    }
}
