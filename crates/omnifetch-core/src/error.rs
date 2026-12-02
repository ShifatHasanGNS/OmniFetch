use thiserror::Error;

/// Unified error type for `OmniFetchEngine`.
///
/// Errors are partitioned into transient (retryable with backoff) and
/// actionable/terminal failures so the scheduler can decide automatically
/// whether to retry, pause for user intervention, or fail the task.
#[derive(Debug, Error)]
pub enum OmniError {
    #[error("invalid input: {reason}")]
    InvalidInput { reason: String },

    #[error("invalid URL '{url}': {reason}")]
    InvalidUrl { url: String, reason: String },

    #[error("invalid state transition from {from} to {to}")]
    InvalidStateTransition { from: String, to: String },

    #[error("network timeout after {elapsed_ms} ms")]
    Timeout { elapsed_ms: u64 },

    #[error("network transport error: {message}")]
    Network { message: String, retryable: bool },

    #[error("HTTP status {status_code}: {message}")]
    HttpStatus {
        status_code: u16,
        message: String,
        retry_after_seconds: Option<u64>,
    },

    #[error("authentication required: {reason}")]
    AuthRequired { reason: String },

    #[error("signed URL expired and must be refreshed")]
    ExpiredSignedUrl,

    #[error("unsupported DRM protection: {scheme}")]
    UnsupportedDrm { scheme: String },

    #[error("missing required sidecar tool '{tool}': {install_hint}")]
    MissingSidecar { tool: String, install_hint: String },

    #[error("checksum mismatch ({algorithm}): expected {expected}, got {actual}")]
    ChecksumMismatch {
        algorithm: String,
        expected: String,
        actual: String,
    },

    #[error(
        "insufficient disk space: required {required_bytes} bytes, available {available_bytes} bytes"
    )]
    DiskFull {
        required_bytes: u64,
        available_bytes: u64,
    },

    #[error("storage error: {0}")]
    Storage(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("operation cancelled")]
    Cancelled,
}

impl OmniError {
    /// Returns `true` when the scheduler should retry this failure with backoff.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Timeout { .. } => true,
            Self::Network { retryable, .. } => *retryable,
            Self::HttpStatus { status_code, .. } => {
                matches!(*status_code, 408 | 425 | 429 | 500 | 502 | 503 | 504)
            }
            _ => false,
        }
    }

    /// Returns `true` when user action (login, cookie refresh, sidecar install) can recover the task.
    pub fn is_actionable(&self) -> bool {
        matches!(
            self,
            Self::AuthRequired { .. } | Self::ExpiredSignedUrl | Self::MissingSidecar { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::OmniError;

    #[test]
    fn retryable_classification_covers_transient_and_terminal_cases() {
        assert!(OmniError::Timeout { elapsed_ms: 5000 }.is_retryable());
        assert!(
            OmniError::HttpStatus {
                status_code: 429,
                message: "rate limited".into(),
                retry_after_seconds: Some(10),
            }
            .is_retryable()
        );
        assert!(
            OmniError::HttpStatus {
                status_code: 503,
                message: "unavailable".into(),
                retry_after_seconds: None,
            }
            .is_retryable()
        );

        assert!(
            !OmniError::HttpStatus {
                status_code: 404,
                message: "not found".into(),
                retry_after_seconds: None,
            }
            .is_retryable()
        );
        assert!(!OmniError::ExpiredSignedUrl.is_retryable());
        assert!(!OmniError::Cancelled.is_retryable());
    }

    #[test]
    fn actionable_classification_identifies_recoverable_states() {
        assert!(
            OmniError::AuthRequired {
                reason: "cookie expired".into()
            }
            .is_actionable()
        );
        assert!(OmniError::ExpiredSignedUrl.is_actionable());
        assert!(
            OmniError::MissingSidecar {
                tool: "ffmpeg".into(),
                install_hint: "brew install ffmpeg".into(),
            }
            .is_actionable()
        );
        assert!(
            !OmniError::UnsupportedDrm {
                scheme: "Widevine".into()
            }
            .is_actionable()
        );
    }
}
