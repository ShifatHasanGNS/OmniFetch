//! Persistent SQLite state store, high-throughput positional writer, and cross-platform path safety.

pub mod db;
pub mod paths;
pub mod writer;

pub use db::{SegmentRecord, StateStore, TaskRecord};
pub use paths::{
    ConflictPolicy, ensure_disk_space, part_file_path, resolve_conflict, sanitize_filename,
    to_platform_long_path,
};
pub use writer::PositionalWriter;
