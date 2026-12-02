use aes::Aes128;
use aes::cipher::{BlockDecryptMut, KeyIvInit, StreamCipher, StreamCipherSeek};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use omnifetch_core::OmniError;

type Aes128Ctr = ctr::Ctr64BE<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Unpacked Mega.nz file key, nonce, and meta-MAC derived from a URL `#key` fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaFileKey {
    pub aes_key: [u8; 16],
    pub nonce: [u8; 8],
    pub meta_mac: [u8; 8],
}

impl MegaFileKey {
    /// Parses a Base64url-encoded 32-byte Mega file key fragment.
    pub fn from_fragment(fragment: &str) -> Result<Self, OmniError> {
        let trimmed = fragment.trim().trim_end_matches('=');
        let raw = URL_SAFE_NO_PAD
            .decode(trimmed)
            .map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid Mega key fragment: {err}"),
            })?;
        if raw.len() != 32 {
            return Err(OmniError::InvalidInput {
                reason: format!("Mega file key must unpack to 32 bytes, got {}", raw.len()),
            });
        }

        let mut aes_key = [0u8; 16];
        for i in 0..16 {
            aes_key[i] = raw[i] ^ raw[i + 16];
        }
        let mut nonce = [0u8; 8];
        nonce.copy_from_slice(&raw[16..24]);
        let mut meta_mac = [0u8; 8];
        meta_mac.copy_from_slice(&raw[24..32]);

        Ok(Self {
            aes_key,
            nonce,
            meta_mac,
        })
    }

    /// Creates an AES-128-CTR cipher positioned at `start_byte_offset`.
    pub fn ctr_at_offset(&self, start_byte_offset: u64) -> Aes128Ctr {
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&self.nonce);
        let mut cipher = Aes128Ctr::new(&self.aes_key.into(), &iv.into());
        cipher.seek(start_byte_offset);
        cipher
    }

    /// Decrypts Mega `at` attribute JSON (`MEGA{"n":"filename"}`) using AES-128-CBC (zero IV).
    pub fn decrypt_attributes(&self, encrypted_base64: &str) -> Result<String, OmniError> {
        let mut buf = URL_SAFE_NO_PAD
            .decode(encrypted_base64.trim().trim_end_matches('='))
            .map_err(|err| OmniError::InvalidInput {
                reason: format!("invalid Mega attributes base64: {err}"),
            })?;
        if buf.is_empty() || !buf.len().is_multiple_of(16) {
            return Err(OmniError::InvalidInput {
                reason: "Mega attributes ciphertext length must be a non-zero multiple of 16"
                    .into(),
            });
        }

        let zero_iv = [0u8; 16];
        let decryptor = Aes128CbcDec::new(&self.aes_key.into(), &zero_iv.into());
        decryptor
            .decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut buf)
            .map_err(|_| OmniError::InvalidInput {
                reason: "failed to decrypt Mega attributes".into(),
            })?;

        let trimmed = buf
            .iter()
            .position(|&b| b == 0)
            .map(|end| &buf[..end])
            .unwrap_or(&buf);
        let text = String::from_utf8(trimmed.to_vec()).map_err(|err| OmniError::InvalidInput {
            reason: format!("Mega attributes are not valid UTF-8: {err}"),
        })?;
        Ok(text.strip_prefix("MEGA").unwrap_or(&text).to_string())
    }
}

/// Decrypts `data` in place using an initialized Mega AES-128-CTR cipher.
pub fn decrypt_ctr_chunk(cipher: &mut Aes128Ctr, data: &mut [u8]) {
    cipher.apply_keystream(data);
}

#[cfg(test)]
mod tests {
    use aes::cipher::StreamCipher;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use super::{MegaFileKey, decrypt_ctr_chunk};

    #[test]
    fn mega_ctr_seek_and_decrypt_matches_full_stream() {
        let key_bytes = [0x11u8; 32];
        let fragment = URL_SAFE_NO_PAD.encode(key_bytes);
        let mega_key = MegaFileKey::from_fragment(&fragment).expect("parse key");

        let plaintext = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut ciphertext = plaintext.to_vec();
        let mut enc_cipher = mega_key.ctr_at_offset(0);
        enc_cipher.apply_keystream(&mut ciphertext);

        // Decrypt starting at an unaligned offset (19 bytes in) to verify block+skip seek.
        let offset = 19usize;
        let mut tail = ciphertext[offset..].to_vec();
        let mut dec_cipher = mega_key.ctr_at_offset(offset as u64);
        decrypt_ctr_chunk(&mut dec_cipher, &mut tail);

        assert_eq!(&tail, &plaintext[offset..]);
    }
}
