//! SSR and CSR (headless Chromium) web-page scanning, `ContentFilter`, and bulk deduplication.

pub mod csr;
pub mod filter;
pub mod scanner;
pub mod ssr;

pub use csr::{
    MSE_BLOB_HOOK_JS, capture_page_mhtml, capture_page_pdf, discover_chromium_binary, scan_csr_page,
};
pub use filter::{apply_content_filter, deduplicate_resources};
pub use scanner::OmniPageScanner;
pub use ssr::{SsrScanResult, scan_ssr_html};
