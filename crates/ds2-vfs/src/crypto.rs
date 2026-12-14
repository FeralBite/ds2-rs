//! Clean-room RSA `BHD5` header decryption, PEM/hex key configuration, and AES-128-ECB `.bdt`
//! range decryption. No copyrighted keys are embedded in this crate.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use aes::Aes128;
use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};

use crate::{VfsError, find_child_case_insensitive};

/// Environment variable accepting an inline PEM public key or `"<modulus_hex>:<exponent_hex>"`.
pub const DS2_BHD_RSA_KEY_ENV: &str = "DS2_BHD_RSA_KEY";

/// Environment variable pointing to a `.pem` public key file or directory of `.pem` files.
pub const DS2_BHD_RSA_KEY_PATH_ENV: &str = "DS2_BHD_RSA_KEY_PATH";

/// Environment variable accepting a big-endian hex RSA modulus for `BHD5` decryption.
pub const DS2_BHD_RSA_MODULUS_ENV: &str = "DS2_BHD_RSA_MODULUS";

/// Environment variable accepting a big-endian hex RSA exponent (defaults to `0x10001`).
pub const DS2_BHD_RSA_EXPONENT_ENV: &str = "DS2_BHD_RSA_EXPONENT";

const DEFAULT_EXPONENT_HEX: &str = "010001";

/// RSA public key used to decrypt retail `BHD5` archive index headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsaPublicKey {
    modulus: BigUint,
    exponent: BigUint,
    modulus_size: usize,
}

impl RsaPublicKey {
    /// Constructs an [`RsaPublicKey`] from big-endian modulus and exponent byte slices.
    pub fn from_components_be(modulus_be: &[u8], exponent_be: &[u8]) -> Result<Self, VfsError> {
        let modulus = BigUint::from_bytes_be(modulus_be);
        let exponent = BigUint::from_bytes_be(exponent_be);
        if modulus == BigUint::ZERO || exponent == BigUint::ZERO {
            return Err(VfsError::InvalidKey {
                detail: "RSA modulus and exponent must be non-zero".to_owned(),
            });
        }
        let modulus_size = (modulus.bits() as usize).div_ceil(8);
        if modulus_size < 8 {
            return Err(VfsError::InvalidKey {
                detail: format!("RSA modulus size {modulus_size} bytes is too small"),
            });
        }
        Ok(Self {
            modulus,
            exponent,
            modulus_size,
        })
    }

    /// Constructs an [`RsaPublicKey`] from big-endian hex strings (with optional `0x` prefix).
    pub fn from_hex(modulus_hex: &str, exponent_hex: &str) -> Result<Self, VfsError> {
        let mod_bytes = decode_hex(modulus_hex)?;
        let exp_bytes = decode_hex(exponent_hex)?;
        Self::from_components_be(&mod_bytes, &exp_bytes)
    }

    /// Parses a PKCS#1 (`-----BEGIN RSA PUBLIC KEY-----`) or SPKI (`-----BEGIN PUBLIC KEY-----`)
    /// PEM public key.
    pub fn from_pem(pem: &str) -> Result<Self, VfsError> {
        let mut base64_body = String::new();
        let mut in_body = false;
        let mut is_spki = false;
        let mut saw_header = false;

        for line in pem.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("-----BEGIN ") && trimmed.ends_with("-----") {
                saw_header = true;
                in_body = true;
                is_spki = trimmed == "-----BEGIN PUBLIC KEY-----";
                continue;
            }
            if trimmed.starts_with("-----END ") && trimmed.ends_with("-----") {
                break;
            }
            if in_body && !trimmed.is_empty() {
                base64_body.push_str(trimmed);
            }
        }

        if !saw_header || base64_body.is_empty() {
            return Err(VfsError::InvalidKey {
                detail: "PEM text missing BEGIN/END PUBLIC KEY block".to_owned(),
            });
        }

        let der = decode_base64(&base64_body)?;
        let (outer_tag, outer_val, _) = read_der_tlv(&der, 0)?;
        if outer_tag != 0x30 {
            return Err(VfsError::InvalidKey {
                detail: format!("expected DER SEQUENCE (0x30), found 0x{outer_tag:02X}"),
            });
        }

        let (mod_bytes, exp_bytes) = if is_spki {
            let (alg_tag, _, pos_after_alg) = read_der_tlv(outer_val, 0)?;
            let (bit_tag, bit_val, _) = read_der_tlv(outer_val, pos_after_alg)?;
            if alg_tag != 0x30 || bit_tag != 0x03 || bit_val.is_empty() || bit_val[0] != 0 {
                return Err(VfsError::InvalidKey {
                    detail: "malformed SPKI public key structure".to_owned(),
                });
            }
            let (inner_tag, inner_seq, _) = read_der_tlv(&bit_val[1..], 0)?;
            if inner_tag != 0x30 {
                return Err(VfsError::InvalidKey {
                    detail: "malformed SPKI inner RSAPublicKey".to_owned(),
                });
            }
            parse_pkcs1_rsa_public_key(inner_seq)?
        } else {
            parse_pkcs1_rsa_public_key(outer_val)?
        };

        Self::from_components_be(mod_bytes, exp_bytes)
    }

    /// Loads and parses a PEM public key file from disk.
    pub fn from_pem_file(path: impl AsRef<Path>) -> Result<Self, VfsError> {
        let path = path.as_ref();
        let pem = fs::read_to_string(path).map_err(|source| VfsError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_pem(&pem)
    }

    /// Returns the RSA modulus size in bytes (e.g. `256` for RSA-2048).
    pub fn modulus_size(&self) -> usize {
        self.modulus_size
    }

    /// Returns the modulus as big-endian bytes.
    pub fn modulus_be(&self) -> Vec<u8> {
        self.modulus.to_bytes_be()
    }

    /// Returns the exponent as big-endian bytes.
    pub fn exponent_be(&self) -> Vec<u8> {
        self.exponent.to_bytes_be()
    }

    /// Decrypts a raw RSA-encrypted `BHD5` buffer into plaintext `BHD5` bytes.
    ///
    /// Performs a fast check on block 0 (`BHD5` magic) and returns [`VfsError::EncryptedArchive`]
    /// if the supplied key does not decrypt the header.
    pub fn decrypt_bhd5(&self, ciphertext: &[u8], source_label: &str) -> Result<Vec<u8>, VfsError> {
        let k = self.modulus_size;
        let out_block = k - 1;
        if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(k) {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!(
                    "encrypted BHD5 length {} is not a non-zero multiple of RSA block size {k}",
                    ciphertext.len()
                ),
            });
        }

        let block_count = ciphertext.len() / k;
        let mut out = vec![0u8; block_count * out_block];

        // Fast check on block 0 so a wrong key fails immediately without decrypting every block.
        self.decrypt_block(&ciphertext[..k], &mut out[..out_block]);
        if out_block < 4 || &out[..4] != b"BHD5" {
            return Err(VfsError::EncryptedArchive {
                path: source_label.to_owned(),
            });
        }

        for idx in 1..block_count {
            let in_start = idx * k;
            let out_start = idx * out_block;
            self.decrypt_block(
                &ciphertext[in_start..in_start + k],
                &mut out[out_start..out_start + out_block],
            );
        }

        if out.len() >= 24 {
            let endian_flag = out[4];
            let le_ver = u32::from_le_bytes([out[8], out[9], out[10], out[11]]);
            let big_endian = match endian_flag {
                0xFF => false,
                0x01 => true,
                _ => le_ver > 0xFFFF,
            };
            let size_bytes = [out[12], out[13], out[14], out[15]];
            let file_size = if big_endian {
                u32::from_be_bytes(size_bytes)
            } else {
                u32::from_le_bytes(size_bytes)
            } as usize;
            if file_size >= 24 && file_size <= out.len() {
                out.truncate(file_size);
            }
        }

        Ok(out)
    }

    fn decrypt_block(&self, chunk: &[u8], dest: &mut [u8]) {
        debug_assert_eq!(chunk.len(), self.modulus_size);
        debug_assert_eq!(dest.len(), self.modulus_size - 1);

        let c = BigUint::from_bytes_be(chunk);
        let m = c.modpow(&self.exponent, &self.modulus);
        let m_be = m.to_bytes_be();
        dest.fill(0);

        if m_be.len() >= dest.len() {
            dest.copy_from_slice(&m_be[m_be.len() - dest.len()..]);
        } else {
            let pad = dest.len() - m_be.len();
            dest[pad..].copy_from_slice(&m_be);
        }
    }
}

/// Byte range inside a `.bdt` entry encrypted with AES-128-ECB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bhd5AesRange {
    pub start_offset: i64,
    pub end_offset: i64,
}

/// Per-entry AES-128 key and encrypted byte ranges stored inside a `BHD5` index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bhd5AesKey {
    pub key: [u8; 16],
    pub ranges: Vec<Bhd5AesRange>,
}

/// Decrypts all active AES-128-ECB byte ranges in `buf` in place.
pub fn decrypt_aes128_ecb_ranges(
    buf: &mut [u8],
    aes_key: &Bhd5AesKey,
    source_label: &str,
) -> Result<(), VfsError> {
    let cipher = Aes128::new(&Array::from(aes_key.key));
    for range in &aes_key.ranges {
        if range.start_offset == -1
            || range.end_offset == 0
            || range.start_offset == range.end_offset
        {
            continue;
        }
        if range.start_offset < 0 {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!("negative AES range start offset {}", range.start_offset),
            });
        }
        let start = range.start_offset as usize;
        let end = if range.end_offset == -1 {
            buf.len()
        } else if range.end_offset >= range.start_offset {
            range.end_offset as usize
        } else {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!(
                    "AES range end {} precedes start {}",
                    range.end_offset, range.start_offset
                ),
            });
        };

        if end > buf.len() {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!(
                    "AES range [{start}..{end}) exceeds payload len {}",
                    buf.len()
                ),
            });
        }
        if !(end - start).is_multiple_of(16) {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!("AES range [{start}..{end}) is not 16-byte aligned"),
            });
        }

        for chunk in buf[start..end].as_chunks_mut::<16>().0 {
            let mut block = Array::from(*chunk);
            cipher.decrypt_block(&mut block);
            chunk.copy_from_slice(&block);
        }
    }
    Ok(())
}

/// User-supplied RSA key configuration for decrypting retail `BHD5` archives.
///
/// Supports explicit keys per archive, a default fallback key, PEM directory lookup,
/// `DS2_BHD_RSA_*` environment variables, and automatic discovery of `*KeyCode.pem`
/// inside the user's `DS2_GAME_DIR`.
#[derive(Debug, Clone)]
pub struct BhdKeyConfig {
    default_key: Option<RsaPublicKey>,
    archive_keys: HashMap<String, RsaPublicKey>,
    discover_game_dir_pems: bool,
    pem_search_dir: Option<PathBuf>,
}

impl Default for BhdKeyConfig {
    fn default() -> Self {
        Self {
            default_key: None,
            archive_keys: HashMap::new(),
            discover_game_dir_pems: true,
            pem_search_dir: None,
        }
    }
}

impl BhdKeyConfig {
    /// Creates a new [`BhdKeyConfig`] with `DS2_GAME_DIR` sibling `.pem` discovery enabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a fallback RSA public key used when no archive-specific key matches.
    pub fn with_default_key(mut self, key: RsaPublicKey) -> Self {
        self.default_key = Some(key);
        self
    }

    /// Registers an RSA public key for a specific archive name (e.g. `"GameDataEbl"` or `"GameDataEbl.bhd"`).
    pub fn with_archive_key(mut self, archive_name: &str, key: RsaPublicKey) -> Self {
        let normalized = archive_name.trim().to_ascii_lowercase();
        let stem = normalized
            .strip_suffix(".bhd")
            .unwrap_or(&normalized)
            .to_owned();
        self.archive_keys.insert(normalized, key.clone());
        self.archive_keys.insert(stem, key);
        self
    }

    /// Enables or disables automatic discovery of `<Prefix>KeyCode.pem` inside `game_dir`.
    pub fn with_game_dir_pem_discovery(mut self, enabled: bool) -> Self {
        self.discover_game_dir_pems = enabled;
        self
    }

    /// Sets a directory to search for `<Prefix>KeyCode.pem` / `<Stem>.pem` files.
    pub fn with_pem_search_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.pem_search_dir = Some(dir.into());
        self
    }

    /// Loads key configuration from `DS2_BHD_RSA_*` environment variables.
    pub fn from_env() -> Result<Self, VfsError> {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    /// Loads key configuration from a caller-provided environment lookup closure (test-safe).
    pub fn from_env_lookup<F>(lookup: F) -> Result<Self, VfsError>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let mut cfg = Self::new();

        if let Some(raw_key) = non_empty_os_string(lookup(DS2_BHD_RSA_KEY_ENV)) {
            let s = raw_key.to_string_lossy();
            let key = if s.contains("-----BEGIN ") {
                RsaPublicKey::from_pem(&s)?
            } else if let Some((mod_hex, exp_hex)) = s.split_once(':') {
                RsaPublicKey::from_hex(mod_hex, exp_hex)?
            } else {
                RsaPublicKey::from_hex(&s, DEFAULT_EXPONENT_HEX)?
            };
            cfg.default_key = Some(key);
        } else if let Some(mod_os) = non_empty_os_string(lookup(DS2_BHD_RSA_MODULUS_ENV)) {
            let mod_hex = mod_os.to_string_lossy();
            let exp_os = non_empty_os_string(lookup(DS2_BHD_RSA_EXPONENT_ENV));
            let exp_hex = exp_os
                .as_ref()
                .map(|v| v.to_string_lossy())
                .unwrap_or(std::borrow::Cow::Borrowed(DEFAULT_EXPONENT_HEX));
            cfg.default_key = Some(RsaPublicKey::from_hex(&mod_hex, &exp_hex)?);
        }

        if let Some(key_path_os) = non_empty_os_string(lookup(DS2_BHD_RSA_KEY_PATH_ENV)) {
            let key_path = PathBuf::from(key_path_os);
            if key_path.is_dir() {
                cfg.pem_search_dir = Some(key_path);
            } else {
                cfg.default_key = Some(RsaPublicKey::from_pem_file(&key_path)?);
            }
        }

        Ok(cfg)
    }

    /// Resolves the best-matching [`RsaPublicKey`] for `archive_bhd_name`, if available.
    pub fn resolve_key_for_archive(
        &self,
        archive_bhd_name: &str,
        game_dir: Option<&Path>,
    ) -> Result<Option<RsaPublicKey>, VfsError> {
        let lower = archive_bhd_name.trim().to_ascii_lowercase();
        let stem = lower.strip_suffix(".bhd").unwrap_or(&lower);
        if let Some(key) = self
            .archive_keys
            .get(&lower)
            .or_else(|| self.archive_keys.get(stem))
        {
            return Ok(Some(key.clone()));
        }

        if let Some(key) = &self.default_key {
            return Ok(Some(key.clone()));
        }

        if let Some(dir) = &self.pem_search_dir
            && let Some(key) = find_archive_pem_in_dir(dir, archive_bhd_name)?
        {
            return Ok(Some(key));
        }

        if self.discover_game_dir_pems
            && let Some(dir) = game_dir
            && let Some(key) = find_archive_pem_in_dir(dir, archive_bhd_name)?
        {
            return Ok(Some(key));
        }

        Ok(None)
    }
}

fn non_empty_os_string(val: Option<OsString>) -> Option<OsString> {
    val.filter(|v| !v.is_empty())
}

fn find_archive_pem_in_dir(
    dir: &Path,
    archive_bhd_name: &str,
) -> Result<Option<RsaPublicKey>, VfsError> {
    let stem = archive_bhd_name
        .strip_suffix(".bhd")
        .or_else(|| archive_bhd_name.strip_suffix(".BHD"))
        .unwrap_or(archive_bhd_name);
    let prefix = stem
        .strip_suffix("Ebl")
        .or_else(|| stem.strip_suffix("ebl"))
        .unwrap_or(stem);

    let candidates = [format!("{prefix}KeyCode.pem"), format!("{stem}.pem")];
    for candidate in candidates {
        if let Some(pem_path) = find_child_case_insensitive(dir, &candidate)
            && pem_path.is_file()
        {
            return Ok(Some(RsaPublicKey::from_pem_file(pem_path)?));
        }
    }
    Ok(None)
}

fn parse_pkcs1_rsa_public_key(seq: &[u8]) -> Result<(&[u8], &[u8]), VfsError> {
    let (mod_tag, mod_bytes, pos) = read_der_tlv(seq, 0)?;
    let (exp_tag, exp_bytes, _) = read_der_tlv(seq, pos)?;
    if mod_tag != 0x02 || exp_tag != 0x02 {
        return Err(VfsError::InvalidKey {
            detail: "expected INTEGER modulus and exponent in PKCS#1 RSAPublicKey".to_owned(),
        });
    }
    Ok((mod_bytes, exp_bytes))
}

fn read_der_tlv(buf: &[u8], offset: usize) -> Result<(u8, &[u8], usize), VfsError> {
    let &tag = buf.get(offset).ok_or_else(|| VfsError::InvalidKey {
        detail: "unexpected EOF reading DER tag".to_owned(),
    })?;
    let &len_byte = buf.get(offset + 1).ok_or_else(|| VfsError::InvalidKey {
        detail: "unexpected EOF reading DER length".to_owned(),
    })?;

    let (len, content_start) = if (len_byte & 0x80) == 0 {
        (usize::from(len_byte), offset + 2)
    } else {
        let len_octets = usize::from(len_byte & 0x7F);
        if len_octets == 0 || len_octets > std::mem::size_of::<usize>() {
            return Err(VfsError::InvalidKey {
                detail: "unsupported DER length encoding".to_owned(),
            });
        }
        let len_slice = buf
            .get(offset + 2..offset + 2 + len_octets)
            .ok_or_else(|| VfsError::InvalidKey {
                detail: "unexpected EOF reading DER multi-byte length".to_owned(),
            })?;
        let mut len = 0usize;
        for &b in len_slice {
            len = (len << 8) | usize::from(b);
        }
        (len, offset + 2 + len_octets)
    };

    let content_end = content_start
        .checked_add(len)
        .ok_or_else(|| VfsError::InvalidKey {
            detail: "DER length overflow".to_owned(),
        })?;
    let content = buf
        .get(content_start..content_end)
        .ok_or_else(|| VfsError::InvalidKey {
            detail: "DER element extends past end of key".to_owned(),
        })?;

    Ok((tag, content, content_end))
}

fn decode_hex(raw: &str) -> Result<Vec<u8>, VfsError> {
    let cleaned: String = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim())
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(VfsError::InvalidKey {
            detail: "empty hex key component".to_owned(),
        });
    }
    let padded = if cleaned.len().is_multiple_of(2) {
        cleaned
    } else {
        format!("0{cleaned}")
    };

    let mut out = Vec::with_capacity(padded.len() / 2);
    for pair in padded.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).map_err(|_| VfsError::InvalidKey {
            detail: "invalid UTF-8 in hex key".to_owned(),
        })?;
        let byte = u8::from_str_radix(s, 16).map_err(|_| VfsError::InvalidKey {
            detail: format!("invalid hex byte '{s}'"),
        })?;
        out.push(byte);
    }
    Ok(out)
}

fn decode_base64(input: &str) -> Result<Vec<u8>, VfsError> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            vals.push(0xFFu8);
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => {
                return Err(VfsError::InvalidKey {
                    detail: format!("invalid base64 character '{}'", char::from(b)),
                });
            }
        };
        vals.push(v);
    }

    if !vals.len().is_multiple_of(4) {
        return Err(VfsError::InvalidKey {
            detail: "PEM base64 length is not a multiple of 4".to_owned(),
        });
    }

    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        if chunk[0] == 0xFF || chunk[1] == 0xFF {
            return Err(VfsError::InvalidKey {
                detail: "invalid base64 padding".to_owned(),
            });
        }
        let b0 = (chunk[0] << 2) | (chunk[1] >> 4);
        out.push(b0);
        if chunk[2] != 0xFF {
            let b1 = (chunk[1] << 4) | (chunk[2] >> 2);
            out.push(b1);
            if chunk[3] != 0xFF {
                let b2 = (chunk[2] << 6) | chunk[3];
                out.push(b2);
            }
        } else if chunk[3] != 0xFF {
            return Err(VfsError::InvalidKey {
                detail: "invalid base64 padding".to_owned(),
            });
        }
    }
    Ok(out)
}
