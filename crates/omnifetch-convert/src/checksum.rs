use std::fs::File;
use std::io::Read;
use std::path::Path;

use digest::Digest;
use omnifetch_core::{ChecksumAlgorithm, OmniError};

const HASH_CHUNK_SIZE_BYTES: usize = 64 * 1024;

/// Computes the lowercase hex digest of `path` using `algorithm`.
pub fn compute_file_checksum(
    path: &Path,
    algorithm: ChecksumAlgorithm,
) -> Result<String, OmniError> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; HASH_CHUNK_SIZE_BYTES];

    match algorithm {
        ChecksumAlgorithm::Md5 => hash_with_digest::<md5::Md5>(&mut file, &mut buf),
        ChecksumAlgorithm::Sha1 => hash_with_digest::<sha1::Sha1>(&mut file, &mut buf),
        ChecksumAlgorithm::Sha256 => hash_with_digest::<sha2::Sha256>(&mut file, &mut buf),
        ChecksumAlgorithm::Blake3 => {
            let mut hasher = blake3::Hasher::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hasher.finalize().to_hex().to_string())
        }
        ChecksumAlgorithm::Crc32 => {
            let mut hasher = crc32fast::Hasher::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(format!("{:08x}", hasher.finalize()))
        }
    }
}

/// Verifies `path` against `expected_hex`, returning `OmniError::ChecksumMismatch` on mismatch.
pub fn verify_file_checksum(
    path: &Path,
    algorithm: ChecksumAlgorithm,
    expected_hex: &str,
) -> Result<(), OmniError> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    let actual = compute_file_checksum(path, algorithm)?;
    if actual != expected {
        return Err(OmniError::ChecksumMismatch {
            algorithm: format!("{algorithm:?}"),
            expected,
            actual,
        });
    }
    Ok(())
}

fn hash_with_digest<D: Digest>(file: &mut File, buf: &mut [u8]) -> Result<String, OmniError> {
    let mut hasher = D::new();
    loop {
        let n = file.read(buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use omnifetch_core::{ChecksumAlgorithm, OmniError};

    use super::{compute_file_checksum, verify_file_checksum};

    #[test]
    fn checksum_verification_passes_and_detects_mismatch() {
        let mut tmp = tempfile::NamedTempFile::new().expect("tempfile");
        tmp.write_all(b"omnifetch").expect("write");

        let sha = compute_file_checksum(tmp.path(), ChecksumAlgorithm::Sha256).expect("sha256");
        assert!(verify_file_checksum(tmp.path(), ChecksumAlgorithm::Sha256, &sha).is_ok());

        let err = verify_file_checksum(tmp.path(), ChecksumAlgorithm::Sha256, "0000")
            .expect_err("mismatch");
        assert!(matches!(err, OmniError::ChecksumMismatch { .. }));

        let blake = compute_file_checksum(tmp.path(), ChecksumAlgorithm::Blake3).expect("blake3");
        assert_eq!(blake.len(), 64);
    }
}
