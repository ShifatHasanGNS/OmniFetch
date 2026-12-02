use std::path::{Path, PathBuf};

use omnifetch_core::OmniError;

/// Policy when the destination file already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    AutoRename,
    Overwrite,
    Skip,
}

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Sanitizes a filename so it is safe on both macOS (APFS) and Windows 11 (NTFS).
///
/// Strips control characters, replaces illegal path/Windows characters with `_`,
/// trims trailing dots/spaces (disallowed on Windows), and avoids reserved device names.
pub fn sanitize_filename(raw: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();

    while cleaned.ends_with(['.', ' ']) {
        cleaned.pop();
    }
    let cleaned = cleaned.trim_start().to_string();

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "download".to_string();
    }

    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or(&cleaned)
        .to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
        return format!("_{cleaned}");
    }

    cleaned
}

/// Returns the temporary `.omnifetch.part` path alongside the final target path.
pub fn part_file_path(final_path: &Path) -> PathBuf {
    let mut os_name = final_path.as_os_str().to_os_string();
    os_name.push(".omnifetch.part");
    PathBuf::from(os_name)
}

/// Resolves destination path conflicts according to `ConflictPolicy`.
///
/// Returns `Ok(None)` when `ConflictPolicy::Skip` is selected and the file exists.
pub fn resolve_conflict(
    final_path: &Path,
    policy: ConflictPolicy,
) -> Result<Option<PathBuf>, OmniError> {
    if !final_path.exists() {
        return Ok(Some(final_path.to_path_buf()));
    }
    match policy {
        ConflictPolicy::Overwrite => Ok(Some(final_path.to_path_buf())),
        ConflictPolicy::Skip => Ok(None),
        ConflictPolicy::AutoRename => {
            let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
            let stem = final_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("download");
            let ext = final_path.extension().and_then(|e| e.to_str());

            // Bound rename attempts to avoid infinite loops on pathological directories.
            for index in 1..=10_000u32 {
                let candidate_name = match ext {
                    Some(extension) => format!("{stem} ({index}).{extension}"),
                    None => format!("{stem} ({index})"),
                };
                let candidate = parent.join(candidate_name);
                if !candidate.exists() {
                    return Ok(Some(candidate));
                }
            }

            Err(OmniError::Storage(format!(
                "exhausted auto-rename attempts for {}",
                final_path.display()
            )))
        }
    }
}

/// Converts a path to a Windows extended-length (`\\?\`) path when needed.
///
/// On non-Windows platforms this returns the input path unchanged.
pub fn to_platform_long_path(path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let raw = path.as_os_str().to_string_lossy();
        if raw.len() >= 240 && !raw.starts_with(r"\\?\") && path.is_absolute() {
            return PathBuf::from(format!(r"\\?\{raw}"));
        }
    }
    path.to_path_buf()
}

/// Verifies that `dir` has at least `required_bytes` of available space.
pub fn ensure_disk_space(dir: &Path, required_bytes: u64) -> Result<(), OmniError> {
    if required_bytes == 0 {
        return Ok(());
    }
    let available = fs4::available_space(dir)?;
    if available < required_bytes {
        return Err(OmniError::DiskFull {
            required_bytes,
            available_bytes: available,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::{
        ConflictPolicy, ensure_disk_space, part_file_path, resolve_conflict, sanitize_filename,
    };

    #[test]
    fn sanitize_filename_handles_illegal_chars_and_reserved_names() {
        assert_eq!(
            sanitize_filename("report: 2026/12?.pdf"),
            "report_ 2026_12_.pdf"
        );
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename("trailing. . "), "trailing");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename(""), "download");
    }

    #[test]
    fn part_file_and_conflict_resolution_work_correctly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("archive.zip");
        assert_eq!(
            part_file_path(&target),
            dir.path().join("archive.zip.omnifetch.part")
        );

        assert_eq!(
            resolve_conflict(&target, ConflictPolicy::AutoRename).expect("no conflict"),
            Some(target.clone())
        );

        File::create(&target).expect("create existing");
        assert_eq!(
            resolve_conflict(&target, ConflictPolicy::Skip).expect("skip"),
            None
        );
        assert_eq!(
            resolve_conflict(&target, ConflictPolicy::Overwrite).expect("overwrite"),
            Some(target.clone())
        );
        assert_eq!(
            resolve_conflict(&target, ConflictPolicy::AutoRename).expect("rename"),
            Some(dir.path().join("archive (1).zip"))
        );
    }

    #[test]
    fn ensure_disk_space_rejects_impossible_allocation() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(ensure_disk_space(dir.path(), 1024).is_ok());
        assert!(ensure_disk_space(dir.path(), u64::MAX).is_err());
    }
}
