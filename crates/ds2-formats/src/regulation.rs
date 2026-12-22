//! Clean-room `enc_regulation.bnd.dcx` AES-128-CTR and AES-CBC unwrappers.
//!
//! No copyrighted decryption keys are embedded in this crate. Callers must supply a key
//! via [`RegulationKeyConfig`] or the `DS2_REGULATION_AES_KEY` (and optional
//! `DS2_REGULATION_AES_IV`) environment variables.

use std::ffi::OsString;

use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes256};

use crate::FormatError;
use crate::bnd4::Bnd4Archive;
use crate::dcx::{DcxHeader, decompress_if_dcx, is_dcx};

/// Environment variable supplying a hex-encoded (or raw 16/32-byte) AES key for `enc_regulation.bnd.dcx`.
///
/// Accepts `<key_hex>` or `<key_hex>:<iv_hex>` (with optional `0x` prefixes).
pub const DS2_REGULATION_AES_KEY_ENV: &str = "DS2_REGULATION_AES_KEY";

/// Optional environment variable overriding the 16-byte AES-CBC initialization vector.
pub const DS2_REGULATION_AES_IV_ENV: &str = "DS2_REGULATION_AES_IV";

/// AES key length variants supported by [`RegulationKeyConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegulationAesKey {
    Aes128([u8; 16]),
    Aes256([u8; 32]),
}

/// User-supplied AES-CBC key (and optional explicit IV) for `enc_regulation.bnd.dcx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegulationKeyConfig {
    key: RegulationAesKey,
    explicit_iv: Option<[u8; 16]>,
}

impl RegulationKeyConfig {
    /// Constructs a [`RegulationKeyConfig`] from raw 16-byte (AES-128) or 32-byte (AES-256) key bytes.
    pub fn from_key_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let key = match bytes.len() {
            16 => {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(bytes);
                RegulationAesKey::Aes128(arr)
            }
            32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                RegulationAesKey::Aes256(arr)
            }
            other => {
                return Err(FormatError::InvalidKey {
                    format: "enc_regulation",
                    detail: format!("expected 16-byte or 32-byte AES key, got {other} bytes"),
                });
            }
        };
        Ok(Self {
            key,
            explicit_iv: None,
        })
    }

    /// Parses a hex key specification (`<key_hex>` or `<key_hex>:<iv_hex>`, optional `0x` prefix).
    pub fn from_hex(spec: &str) -> Result<Self, FormatError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(FormatError::InvalidKey {
                format: "enc_regulation",
                detail: "regulation AES key specification is empty".to_owned(),
            });
        }

        let (key_part, iv_part) = match trimmed.split_once(':') {
            Some((k, iv)) => (k.trim(), Some(iv.trim())),
            None => (trimmed, None),
        };

        let key_bytes = decode_hex(key_part)?;
        let mut cfg = Self::from_key_bytes(&key_bytes)?;
        if let Some(iv_hex) = iv_part {
            let iv_bytes = decode_hex(iv_hex)?;
            if iv_bytes.len() != 16 {
                return Err(FormatError::InvalidKey {
                    format: "enc_regulation",
                    detail: format!("expected 16-byte AES-CBC IV, got {} bytes", iv_bytes.len()),
                });
            }
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&iv_bytes);
            cfg.explicit_iv = Some(iv);
        }
        Ok(cfg)
    }

    /// Sets an explicit 16-byte AES-CBC IV instead of reading the IV from the first 16 bytes.
    pub fn with_iv(mut self, iv: [u8; 16]) -> Self {
        self.explicit_iv = Some(iv);
        self
    }

    /// Returns the configured [`RegulationAesKey`].
    pub fn key(&self) -> &RegulationAesKey {
        &self.key
    }

    /// Returns the optional explicit 16-byte IV.
    pub fn explicit_iv(&self) -> Option<[u8; 16]> {
        self.explicit_iv
    }

    /// Loads [`RegulationKeyConfig`] from `DS2_REGULATION_AES_KEY` (and optional `DS2_REGULATION_AES_IV`).
    pub fn from_env() -> Result<Self, FormatError> {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    /// Loads [`RegulationKeyConfig`] from a caller-provided environment lookup closure (test-safe).
    pub fn from_env_lookup<F>(lookup: F) -> Result<Self, FormatError>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let raw_key = lookup(DS2_REGULATION_AES_KEY_ENV)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| FormatError::InvalidKey {
                format: "enc_regulation",
                detail: format!("{DS2_REGULATION_AES_KEY_ENV} is not set"),
            })?;

        let key_str = raw_key.to_string_lossy();
        let mut cfg = if looks_like_hex_spec(&key_str) {
            Self::from_hex(&key_str)?
        } else {
            Self::from_key_bytes(key_str.as_bytes())?
        };

        if let Some(raw_iv) = lookup(DS2_REGULATION_AES_IV_ENV).filter(|v| !v.is_empty()) {
            let iv_str = raw_iv.to_string_lossy();
            let iv_bytes = if is_hex_string(iv_str.trim()) {
                decode_hex(iv_str.trim())?
            } else {
                iv_str.as_bytes().to_vec()
            };
            if iv_bytes.len() != 16 {
                return Err(FormatError::InvalidKey {
                    format: "enc_regulation",
                    detail: format!(
                        "{DS2_REGULATION_AES_IV_ENV} must be 16 bytes, got {} bytes",
                        iv_bytes.len()
                    ),
                });
            }
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&iv_bytes);
            cfg.explicit_iv = Some(iv);
        }

        Ok(cfg)
    }
}

// Retail header bytes 11..32 are opaque. CTR has no padding or authentication.
fn apply_ctr(
    data: &mut [u8],
    nonce: &[u8],
    config: &RegulationKeyConfig,
) -> Result<(), FormatError> {
    let RegulationAesKey::Aes128(key) = &config.key else {
        return Err(FormatError::InvalidKey {
            format: "enc_regulation",
            detail: "retail CTR requires AES-128".into(),
        });
    };
    let cipher = Aes128::new(&Array::from(*key));
    let mut counter = [0; 16];
    counter[0] = 0x80;
    counter[1..12].copy_from_slice(nonce);
    let mut value = u128::from_be_bytes(counter);
    for chunk in data.chunks_mut(16) {
        value += 1;
        let mut stream = Array::from(value.to_be_bytes());
        cipher.encrypt_block(&mut stream);
        for (byte, mask) in chunk.iter_mut().zip(stream.iter()) {
            *byte ^= mask;
        }
    }
    Ok(())
}

/// Encode a synthetic retail-format fixture. Use a unique nonce for every payload.
pub fn encrypt_regulation_ctr(
    data: &[u8],
    config: &RegulationKeyConfig,
    nonce: [u8; 11],
) -> Result<Vec<u8>, FormatError> {
    let mut out = vec![0; 32];
    out[..11].copy_from_slice(&nonce);
    out.extend_from_slice(data);
    apply_ctr(&mut out[32..], &nonce, config)?;
    Ok(out)
}

/// Read a retail SotFS CTR envelope with a caller-supplied key.
pub fn unwrap_regulation_ctr(
    data: &[u8],
    config: &RegulationKeyConfig,
) -> Result<Bnd4Archive<'static>, FormatError> {
    let mut bytes = data
        .get(32..)
        .ok_or(FormatError::UnexpectedEof {
            context: "CTR header",
            offset: data.len(),
            needed: 32usize.saturating_sub(data.len()),
        })?
        .to_vec();
    apply_ctr(&mut bytes, &data[..11], config)?;
    if !is_dcx(&bytes) && !bytes.starts_with(b"BND4") {
        return Err(FormatError::EncryptedPayload {
            format: "enc_regulation",
        });
    }
    Bnd4Archive::parse_owned(decompress_if_dcx(&bytes)?.into_owned())
}

/// Decrypts an AES-CBC wrapped `enc_regulation.bnd.dcx` buffer into a `DCX\0` or `BND4` byte stream.
///
/// If `encrypted` already begins with `DCX\0` or `BND4`, it is returned unchanged.
pub fn decrypt_regulation_bytes(
    encrypted: &[u8],
    config: &RegulationKeyConfig,
) -> Result<Vec<u8>, FormatError> {
    if is_dcx(encrypted) || (encrypted.len() >= 4 && &encrypted[..4] == b"BND4") {
        return Ok(encrypted.to_vec());
    }

    let (iv, ciphertext) = match config.explicit_iv {
        Some(iv) => {
            if encrypted.len() < 16 {
                return Err(FormatError::UnexpectedEof {
                    context: "enc_regulation ciphertext",
                    offset: encrypted.len(),
                    needed: 16 - encrypted.len(),
                });
            }
            (iv, encrypted)
        }
        None => {
            if encrypted.len() < 32 {
                return Err(FormatError::UnexpectedEof {
                    context: "enc_regulation IV + ciphertext",
                    offset: encrypted.len(),
                    needed: 32 - encrypted.len(),
                });
            }
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&encrypted[..16]);
            (iv, &encrypted[16..])
        }
    };

    let aligned_len = (ciphertext.len() / 16) * 16;
    let mut out = Vec::with_capacity(ciphertext.len());

    match &config.key {
        RegulationAesKey::Aes128(key) => {
            let cipher = Aes128::new(&Array::from(*key));
            decrypt_cbc_blocks(&cipher, iv, &ciphertext[..aligned_len], &mut out);
        }
        RegulationAesKey::Aes256(key) => {
            let cipher = Aes256::new(&Array::from(*key));
            decrypt_cbc_blocks(&cipher, iv, &ciphertext[..aligned_len], &mut out);
        }
    }

    if aligned_len < ciphertext.len() {
        out.extend_from_slice(&ciphertext[aligned_len..]);
    }

    let valid_magic = is_dcx(&out) || (out.len() >= 4 && &out[..4] == b"BND4");
    if !valid_magic {
        return Err(FormatError::EncryptedPayload {
            format: "enc_regulation",
        });
    }

    if is_dcx(&out)
        && let Ok(hdr) = DcxHeader::parse(&out)
    {
        let exact_len = hdr.payload_offset + hdr.compressed_size as usize;
        if exact_len <= out.len() {
            out.truncate(exact_len);
            return Ok(out);
        }
    }

    if ciphertext.len().is_multiple_of(16)
        && let Some(&pad_byte) = out.last()
    {
        let pad_len = pad_byte as usize;
        if (1..=16).contains(&pad_len)
            && out.len() >= pad_len + 4
            && out[out.len() - pad_len..].iter().all(|&b| b == pad_byte)
        {
            out.truncate(out.len() - pad_len);
        }
    }

    Ok(out)
}

/// Clean-room AES-CBC encoder for constructing synthetic `enc_regulation.bnd.dcx` test fixtures.
pub fn encrypt_regulation_cbc(
    plaintext: &[u8],
    config: &RegulationKeyConfig,
    iv: [u8; 16],
) -> Vec<u8> {
    let effective_iv = config.explicit_iv.unwrap_or(iv);
    let pad_len = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad_len, pad_len as u8);

    let mut out = if config.explicit_iv.is_some() {
        Vec::with_capacity(padded.len())
    } else {
        let mut v = Vec::with_capacity(16 + padded.len());
        v.extend_from_slice(&effective_iv);
        v
    };

    match &config.key {
        RegulationAesKey::Aes128(key) => {
            let cipher = Aes128::new(&Array::from(*key));
            encrypt_cbc_blocks(&cipher, effective_iv, &padded, &mut out);
        }
        RegulationAesKey::Aes256(key) => {
            let cipher = Aes256::new(&Array::from(*key));
            encrypt_cbc_blocks(&cipher, effective_iv, &padded, &mut out);
        }
    }

    out
}

/// Decrypts an `enc_regulation.bnd.dcx` buffer, decompresses its `DCX` wrapper, and parses the inner `BND4`.
pub fn unwrap_regulation_archive(
    encrypted: &[u8],
    config: &RegulationKeyConfig,
) -> Result<Bnd4Archive<'static>, FormatError> {
    let dcx_or_bnd = decrypt_regulation_bytes(encrypted, config)?;
    let bnd_bytes = decompress_if_dcx(&dcx_or_bnd)?.into_owned();
    Bnd4Archive::parse_owned(bnd_bytes)
}

fn decrypt_cbc_blocks<C: BlockCipherDecrypt>(
    cipher: &C,
    mut prev: [u8; 16],
    aligned_ciphertext: &[u8],
    out: &mut Vec<u8>,
) {
    for chunk in aligned_ciphertext.as_chunks::<16>().0 {
        let mut block = Array::try_from(chunk.as_slice()).expect("16-byte chunk");
        cipher.decrypt_block(&mut block);
        let mut plain = [0u8; 16];
        for i in 0..16 {
            plain[i] = block[i] ^ prev[i];
        }
        out.extend_from_slice(&plain);
        prev.copy_from_slice(chunk);
    }
}

fn encrypt_cbc_blocks<C: BlockCipherEncrypt>(
    cipher: &C,
    mut prev: [u8; 16],
    aligned_plaintext: &[u8],
    out: &mut Vec<u8>,
) {
    for chunk in aligned_plaintext.as_chunks::<16>().0 {
        let mut xored = [0u8; 16];
        for i in 0..16 {
            xored[i] = chunk[i] ^ prev[i];
        }
        let mut block = Array::try_from(xored.as_slice()).expect("16-byte block");
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
        prev.copy_from_slice(&block);
    }
}

fn looks_like_hex_spec(s: &str) -> bool {
    let trimmed = s.trim();
    if let Some((a, b)) = trimmed.split_once(':') {
        is_hex_string(a.trim()) && is_hex_string(b.trim())
    } else {
        is_hex_string(trimmed)
    }
}

fn is_hex_string(s: &str) -> bool {
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    !hex.is_empty() && hex.len().is_multiple_of(2) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn decode_hex(s: &str) -> Result<Vec<u8>, FormatError> {
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if !hex.len().is_multiple_of(2) {
        return Err(FormatError::InvalidKey {
            format: "enc_regulation",
            detail: "hex string must have an even number of digits".to_owned(),
        });
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, FormatError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(FormatError::InvalidKey {
            format: "enc_regulation",
            detail: format!("invalid hex digit '{}'", b as char),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::bnd4::{Bnd4WriteEntry, encode_bnd4};
    use crate::dcx::encode_dcx_dflt;

    use super::*;

    #[test]
    fn retail_ctr_header_and_partial_block() {
        let cfg = RegulationKeyConfig::from_key_bytes(&[0; 16]).unwrap();
        let payload = vec![42; 4099];
        let bnd = encode_bnd4(
            true,
            &[Bnd4WriteEntry {
                id: 1,
                path: "test.param",
                payload: &payload,
                compress_zlib: false,
            }],
        );
        for bytes in [bnd.clone(), encode_dcx_dflt(&bnd)] {
            let mut enc = encrypt_regulation_ctr(&bytes, &cfg, [7; 11]).unwrap();
            enc[11..32].fill(99);
            let archive = unwrap_regulation_ctr(&enc, &cfg).unwrap();
            assert_eq!(&*archive.entry_bytes(0).unwrap(), payload);
            enc[0] ^= 1;
            assert!(unwrap_regulation_ctr(&enc, &cfg).is_err());
            assert!(unwrap_regulation_ctr(&enc[..31], &cfg).is_err());
        }
    }

    #[test]
    fn roundtrips_aes128_and_aes256_cbc_regulation_bnd_dcx() {
        let bnd = encode_bnd4(
            true,
            &[Bnd4WriteEntry {
                id: 1,
                path: r"N:\FRPG2\Data\Param\Weapon.param",
                payload: b"synthetic-weapon-param-bytes",
                compress_zlib: false,
            }],
        );
        let dcx = encode_dcx_dflt(&bnd);
        let iv = [0x11u8; 16];

        // AES-128 with prepended IV
        let key128 = [0x22u8; 16];
        let cfg128 = RegulationKeyConfig::from_key_bytes(&key128).unwrap();
        let enc128 = encrypt_regulation_cbc(&dcx, &cfg128, iv);
        let archive128 = unwrap_regulation_archive(&enc128, &cfg128).unwrap();
        assert_eq!(
            &*archive128
                .entry_bytes_by_path("param/weapon.param")
                .unwrap(),
            b"synthetic-weapon-param-bytes"
        );

        // AES-256 with explicit IV
        let key256 = [0x33u8; 32];
        let cfg256 = RegulationKeyConfig::from_key_bytes(&key256)
            .unwrap()
            .with_iv(iv);
        let enc256 = encrypt_regulation_cbc(&dcx, &cfg256, [0u8; 16]);
        let archive256 = unwrap_regulation_archive(&enc256, &cfg256).unwrap();
        assert_eq!(
            &*archive256
                .entry_bytes_by_path("param/weapon.param")
                .unwrap(),
            b"synthetic-weapon-param-bytes"
        );
    }

    #[test]
    fn loads_key_config_from_env_lookup_and_rejects_wrong_key() {
        let mut env = HashMap::new();
        env.insert(
            DS2_REGULATION_AES_KEY_ENV,
            OsString::from("0x00112233445566778899aabbccddeeff"),
        );
        env.insert(
            DS2_REGULATION_AES_IV_ENV,
            OsString::from("ffeeddccbbaa99887766554433221100"),
        );

        let cfg = RegulationKeyConfig::from_env_lookup(|k| env.get(k).cloned()).unwrap();
        assert_eq!(
            cfg.key(),
            &RegulationAesKey::Aes128([
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
                0xEE, 0xFF
            ])
        );
        assert_eq!(
            cfg.explicit_iv(),
            Some([
                0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22,
                0x11, 0x00
            ])
        );

        let dcx = encode_dcx_dflt(b"BND4_DUMMY");
        let encrypted = encrypt_regulation_cbc(&dcx, &cfg, [0u8; 16]);
        let wrong_cfg = RegulationKeyConfig::from_key_bytes(&[0x99u8; 16])
            .unwrap()
            .with_iv([0u8; 16]);
        assert!(matches!(
            decrypt_regulation_bytes(&encrypted, &wrong_cfg),
            Err(FormatError::EncryptedPayload {
                format: "enc_regulation"
            })
        ));
    }
}
