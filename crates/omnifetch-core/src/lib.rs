//! Core domain types, state machine, error taxonomy, and traits for `OmniFetchEngine`.

pub mod error;
pub mod state;
pub mod traits;
pub mod types;

pub use error::OmniError;
pub use state::{EngineEvent, TaskProgress, TaskState};
pub use traits::{
    Converter, DiscoveredResource, DownloadOutcome, Downloader, MediaExtractor, PageScanner,
};
pub use types::{
    ByteRange, ChecksumAlgorithm, ContentFilter, DownloadKind, DownloadRequest,
    MAX_CONNECTIONS_LIMIT, MediaCategory, PageScanMode, PostProcessStep, TaskId,
};
