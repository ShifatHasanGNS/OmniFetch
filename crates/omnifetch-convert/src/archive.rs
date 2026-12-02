use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use omnifetch_core::OmniError;
use tar::Archive;
use xz2::read::XzDecoder;
use zip::ZipArchive;

/// Extracts `.zip`, `.tar`, `.tar.gz`/`.tgz`, `.tar.xz`, `.tar.zst`, or `.7z` into `dest_dir`.
pub fn extract_archive(
    archive_path: &Path,
    dest_dir: &Path,
    delete_archive_after: bool,
) -> Result<PathBuf, OmniError> {
    if !archive_path.exists() {
        return Err(OmniError::InvalidInput {
            reason: format!("archive does not exist: {}", archive_path.display()),
        });
    }
    std::fs::create_dir_all(dest_dir)?;

    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if name_lower.ends_with(".zip") {
        extract_zip(archive_path, dest_dir)?;
    } else if name_lower.ends_with(".tar.gz") || name_lower.ends_with(".tgz") {
        let file = BufReader::new(File::open(archive_path)?);
        let mut archive = Archive::new(GzDecoder::new(file));
        archive.unpack(dest_dir)?;
    } else if name_lower.ends_with(".tar.xz") || name_lower.ends_with(".txz") {
        let file = BufReader::new(File::open(archive_path)?);
        let mut archive = Archive::new(XzDecoder::new(file));
        archive.unpack(dest_dir)?;
    } else if name_lower.ends_with(".tar.zst") || name_lower.ends_with(".tzst") {
        let file = BufReader::new(File::open(archive_path)?);
        let decoder = zstd::stream::read::Decoder::new(file)?;
        let mut archive = Archive::new(decoder);
        archive.unpack(dest_dir)?;
    } else if name_lower.ends_with(".tar") {
        let file = BufReader::new(File::open(archive_path)?);
        let mut archive = Archive::new(file);
        archive.unpack(dest_dir)?;
    } else if name_lower.ends_with(".7z") {
        sevenz_rust::decompress_file(archive_path, dest_dir)
            .map_err(|err| OmniError::Storage(format!("7z extraction failed: {err}")))?;
    } else {
        return Err(OmniError::InvalidInput {
            reason: format!("unsupported archive extension: {name_lower}"),
        });
    }

    if delete_archive_after {
        std::fs::remove_file(archive_path)?;
    }

    Ok(dest_dir.to_path_buf())
}

fn extract_zip(archive_path: &Path, dest_dir: &Path) -> Result<(), OmniError> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| OmniError::Storage(format!("invalid zip archive: {err}")))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| OmniError::Storage(format!("zip entry error: {err}")))?;

        // `enclosed_name()` prevents zip-slip directory traversal attacks.
        let Some(rel_path) = entry.enclosed_name() else {
            return Err(OmniError::InvalidInput {
                reason: format!("unsafe path in zip entry: {}", entry.name()),
            });
        };
        let out_path = dest_dir.join(rel_path);

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut outfile = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut outfile)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::extract_archive;

    #[test]
    fn extracts_zip_and_optionally_deletes_archive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_path = dir.path().join("bundle.zip");
        let out_dir = dir.path().join("extracted");

        {
            let file = File::create(&zip_path).expect("create zip");
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("hello.txt", SimpleFileOptions::default())
                .expect("start file");
            zip.write_all(b"world").expect("write");
            zip.finish().expect("finish zip");
        }

        extract_archive(&zip_path, &out_dir, true).expect("extract");
        assert!(!zip_path.exists());
        assert_eq!(
            std::fs::read_to_string(out_dir.join("hello.txt")).expect("read"),
            "world"
        );
    }
}
