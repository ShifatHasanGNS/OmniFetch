use std::path::PathBuf;

use async_trait::async_trait;

use crate::error::OmniError;
use crate::state::EngineEvent;
use crate::types::{
    ContentFilter, DownloadKind, DownloadRequest, PageScanMode, PostProcessStep, TaskId,
};

/// Result produced by a completed download task before post-processing.
#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub task_id: TaskId,
    pub output_path: PathBuf,
    pub total_bytes: u64,
}

/// Discovered resource from scanning a web-page URL (SSR or CSR).
#[derive(Debug, Clone)]
pub struct DiscoveredResource {
    pub url: String,
    pub filename_hint: Option<String>,
    pub mime_type: Option<String>,
    pub content_length_bytes: Option<u64>,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
}

/// Core transport trait implemented by HTTP, Stream, and Torrent downloaders.
#[async_trait]
pub trait Downloader: Send + Sync {
    fn supports(&self, kind: &DownloadKind) -> bool;

    async fn download(
        &self,
        task_id: TaskId,
        request: &DownloadRequest,
        events: flume::Sender<EngineEvent>,
    ) -> Result<DownloadOutcome, OmniError>;
}

/// Web-page scanner trait implemented by SSR/CSR scrapers (`omnifetch-scraper`).
#[async_trait]
pub trait PageScanner: Send + Sync {
    async fn scan_page(
        &self,
        task_id: TaskId,
        url: &str,
        mode: PageScanMode,
        filter: &ContentFilter,
        events: flume::Sender<EngineEvent>,
    ) -> Result<Vec<DiscoveredResource>, OmniError>;
}

/// Media extractor trait implemented by platform/site extractors (`omnifetch-extractor`).
#[async_trait]
pub trait MediaExtractor: Send + Sync {
    fn can_extract(&self, url: &str) -> bool;

    async fn extract(&self, url: &str) -> Result<Vec<DownloadRequest>, OmniError>;
}

/// Post-download conversion & verification trait (`omnifetch-convert`).
#[async_trait]
pub trait Converter: Send + Sync {
    async fn apply(
        &self,
        task_id: TaskId,
        input_path: PathBuf,
        step: &PostProcessStep,
        events: flume::Sender<EngineEvent>,
    ) -> Result<PathBuf, OmniError>;
}
