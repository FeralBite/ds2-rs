//! Clean-room `BHD5`/`BDT` archive reader and VFS [`AssetSource`] for `GameDataEbl.bhd`/`.bdt`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{AssetSource, VfsError, VfsPath};

const BHD5_HEADER_SIZE: usize = 24;
const BDF4_HEADER_SIZE: usize = 32;

/// Normalizes a virtual path into canonical slash-separated lowercase form without a leading `/`.
fn normalize_hash_input(raw_path: &str) -> String {
    let without_drive = match raw_path.find(':') {
        Some(idx) => &raw_path[idx + 1..],
        None => raw_path,
    };
    let replaced = without_drive.trim().replace('\\', "/");
    let mut parts = Vec::new();
    for seg in replaced.split('/') {
        if !seg.is_empty() {
            parts.push(seg.to_ascii_lowercase());
        }
    }
    parts.join("/")
}

/// Computes the FromSoftware prime-37 `BHD5` path hash (`"/<normalized>"`).
pub fn bhd5_hash_path(raw_path: &str) -> u32 {
    let normalized = normalize_hash_input(raw_path);
    if normalized.is_empty() {
        return 0;
    }
    let mut hash = 0u32;
    hash = hash.wrapping_mul(37).wrapping_add(u32::from(b'/'));
    for byte in normalized.bytes() {
        hash = hash.wrapping_mul(37).wrapping_add(u32::from(byte));
    }
    hash
}

/// Fallback hash without a leading slash for compatibility with unprefixed tools/containers.
pub(crate) fn bhd5_hash_without_leading_slash(normalized: &str) -> u32 {
    let mut hash = 0u32;
    for byte in normalized.bytes() {
        hash = hash.wrapping_mul(37).wrapping_add(u32::from(byte));
    }
    hash
}

/// Parsed `BHD5` header metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bhd5ArchiveHeader {
    pub big_endian: bool,
    pub version: u32,
    pub file_size: u32,
    pub bucket_count: u32,
    pub buckets_offset: u32,
    pub salt: Option<String>,
}

/// Single file record inside a `BHD5` hash bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bhd5ArchiveEntry {
    pub file_name_hash: u32,
    pub padded_size: u32,
    pub data_offset: u64,
    pub salted_hash_offset: u64,
    pub aes_key_offset: u64,
    pub unpadded_size: Option<u64>,
}

impl Bhd5ArchiveEntry {
    /// Returns the exact payload length to read from the `.bdt` container.
    pub fn effective_size(&self) -> u64 {
        match self.unpadded_size {
            Some(size) if size > 0 => size,
            _ => u64::from(self.padded_size),
        }
    }
}

/// Parsed in-memory lookup index for a `BHD5` `.bhd` archive header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bhd5ArchiveIndex {
    pub header: Bhd5ArchiveHeader,
    pub entries: HashMap<u32, Bhd5ArchiveEntry>,
}

impl Bhd5ArchiveIndex {
    /// Parses an unencrypted/decrypted `BHD5` buffer, detecting RSA-encrypted retail headers cleanly.
    pub fn parse(data: &[u8], source_label: &str) -> Result<Self, VfsError> {
        if data.len() < 4 {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: "file shorter than 4-byte BHD5 magic".to_owned(),
            });
        }

        let magic = &data[..4];
        if magic != b"BHD5" {
            if data.len() >= 256 && magic.iter().any(|&b| !b.is_ascii_graphic()) {
                return Err(VfsError::EncryptedArchive {
                    path: source_label.to_owned(),
                });
            }
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!("invalid magic {magic:02X?}, expected BHD5"),
            });
        }

        if data.len() < BHD5_HEADER_SIZE {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!(
                    "truncated BHD5 header ({} bytes, need {BHD5_HEADER_SIZE})",
                    data.len()
                ),
            });
        }

        let endian_flag = data[4];
        let big_endian = match endian_flag {
            0xFF => false,
            0x01 => true,
            0x00 => {
                let le_ver = read_u32(data, 8, false, source_label)?;
                le_ver > 0xFFFF
            }
            _ => {
                let le_ver = read_u32(data, 8, false, source_label)?;
                le_ver > 0xFFFF
            }
        };

        let version = read_u32(data, 8, big_endian, source_label)?;
        let file_size = read_u32(data, 12, big_endian, source_label)?;
        let bucket_count = read_u32(data, 16, big_endian, source_label)?;
        let buckets_offset = read_u32(data, 20, big_endian, source_label)?;

        if (buckets_offset as usize) < BHD5_HEADER_SIZE || (buckets_offset as usize) > data.len() {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: format!("invalid buckets_offset {buckets_offset}"),
            });
        }

        let mut salt = None;
        if (buckets_offset as usize) > BHD5_HEADER_SIZE {
            if (buckets_offset as usize) < BHD5_HEADER_SIZE + 4 {
                return Err(VfsError::MalformedArchive {
                    path: source_label.to_owned(),
                    detail: "truncated salt length before buckets_offset".to_owned(),
                });
            }
            let salt_len = read_u32(data, BHD5_HEADER_SIZE, big_endian, source_label)? as usize;
            let salt_start = BHD5_HEADER_SIZE + 4;
            let salt_end =
                salt_start
                    .checked_add(salt_len)
                    .ok_or_else(|| VfsError::MalformedArchive {
                        path: source_label.to_owned(),
                        detail: "salt length overflow".to_owned(),
                    })?;
            if salt_end > buckets_offset as usize {
                return Err(VfsError::MalformedArchive {
                    path: source_label.to_owned(),
                    detail: format!(
                        "salt ({salt_len} bytes) extends past buckets_offset ({buckets_offset})"
                    ),
                });
            }
            let raw_salt = &data[salt_start..salt_end];
            let trimmed_end = raw_salt
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(raw_salt.len());
            let salt_str = std::str::from_utf8(&raw_salt[..trimmed_end]).map_err(|_| {
                VfsError::MalformedArchive {
                    path: source_label.to_owned(),
                    detail: "salt is not valid UTF-8".to_owned(),
                }
            })?;
            salt = Some(salt_str.to_owned());
        }

        let entry_stride: usize = if version == 511 {
            40
        } else if (buckets_offset as usize) > BHD5_HEADER_SIZE {
            32
        } else {
            16
        };

        let bucket_table_bytes = (bucket_count as usize).checked_mul(8).ok_or_else(|| {
            VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: "bucket table size overflow".to_owned(),
            }
        })?;
        let bucket_table_end = (buckets_offset as usize)
            .checked_add(bucket_table_bytes)
            .ok_or_else(|| VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: "bucket table end overflow".to_owned(),
            })?;
        if bucket_table_end > data.len() {
            return Err(VfsError::MalformedArchive {
                path: source_label.to_owned(),
                detail: "bucket table extends past end of BHD5 file".to_owned(),
            });
        }

        let mut entries = HashMap::new();
        for bucket_idx in 0..bucket_count as usize {
            let bucket_pos = (buckets_offset as usize) + bucket_idx * 8;
            let entry_count = read_u32(data, bucket_pos, big_endian, source_label)? as usize;
            let entries_offset =
                read_u32(data, bucket_pos + 4, big_endian, source_label)? as usize;

            let entries_bytes =
                entry_count
                    .checked_mul(entry_stride)
                    .ok_or_else(|| VfsError::MalformedArchive {
                        path: source_label.to_owned(),
                        detail: "bucket entry byte size overflow".to_owned(),
                    })?;
            let entries_end = entries_offset.checked_add(entries_bytes).ok_or_else(|| {
                VfsError::MalformedArchive {
                    path: source_label.to_owned(),
                    detail: "bucket entries end overflow".to_owned(),
                }
            })?;
            if entries_end > data.len() {
                return Err(VfsError::MalformedArchive {
                    path: source_label.to_owned(),
                    detail: format!("bucket {bucket_idx} entries extend past end of BHD5 file"),
                });
            }

            for i in 0..entry_count {
                let pos = entries_offset + i * entry_stride;
                let file_name_hash = read_u32(data, pos, big_endian, source_label)?;
                let padded_size = read_u32(data, pos + 4, big_endian, source_label)?;
                let data_offset = read_u64(data, pos + 8, big_endian, source_label)?;
                let (salted_hash_offset, aes_key_offset, unpadded_size) = match entry_stride {
                    16 => (0, 0, None),
                    32 => (
                        read_u64(data, pos + 16, big_endian, source_label)?,
                        read_u64(data, pos + 24, big_endian, source_label)?,
                        None,
                    ),
                    40 => (
                        read_u64(data, pos + 16, big_endian, source_label)?,
                        read_u64(data, pos + 24, big_endian, source_label)?,
                        Some(read_u64(data, pos + 32, big_endian, source_label)?),
                    ),
                    _ => unreachable!(),
                };

                entries.insert(
                    file_name_hash,
                    Bhd5ArchiveEntry {
                        file_name_hash,
                        padded_size,
                        data_offset,
                        salted_hash_offset,
                        aes_key_offset,
                        unpadded_size,
                    },
                );
            }
        }

        Ok(Self {
            header: Bhd5ArchiveHeader {
                big_endian,
                version,
                file_size,
                bucket_count,
                buckets_offset,
                salt,
            },
            entries,
        })
    }

    /// Looks up an entry matching a normalized [`VfsPath`].
    pub fn find_entry(&self, path: &VfsPath) -> Option<&Bhd5ArchiveEntry> {
        let primary = bhd5_hash_path(path.as_str());
        if let Some(entry) = self.entries.get(&primary) {
            return Some(entry);
        }
        let fallback = bhd5_hash_without_leading_slash(path.as_str());
        self.entries.get(&fallback)
    }
}

#[derive(Debug, Clone)]
enum BdtBacking {
    File { path: PathBuf, len: u64 },
    Memory(Vec<u8>),
}

impl BdtBacking {
    fn len(&self) -> u64 {
        match self {
            Self::File { len, .. } => *len,
            Self::Memory(bytes) => bytes.len() as u64,
        }
    }
}

/// Paired `BHD5` (`.bhd`) + `BDT` (`.bdt`) archive [`AssetSource`] (e.g., `GameDataEbl.bhd`/`.bdt`).
#[derive(Debug, Clone)]
pub struct BhdBdtSource {
    name: String,
    index: Bhd5ArchiveIndex,
    bdt: BdtBacking,
}

impl BhdBdtSource {
    /// Opens a `BHD5`/`.bdt` archive pair on disk without loading the `.bdt` payload into memory.
    pub fn open(
        name: impl Into<String>,
        bhd_path: impl AsRef<Path>,
        bdt_path: impl AsRef<Path>,
    ) -> Result<Self, VfsError> {
        let name = name.into();
        let bhd_path = bhd_path.as_ref();
        let bdt_path = bdt_path.as_ref();

        let bhd_bytes = fs::read(bhd_path).map_err(|source| VfsError::Io {
            path: bhd_path.display().to_string(),
            source,
        })?;
        let index = Bhd5ArchiveIndex::parse(&bhd_bytes, &bhd_path.display().to_string())?;

        let meta = fs::metadata(bdt_path).map_err(|source| VfsError::Io {
            path: bdt_path.display().to_string(),
            source,
        })?;
        if !meta.is_file() {
            return Err(VfsError::MalformedArchive {
                path: bdt_path.display().to_string(),
                detail: "BDT path is not a regular file".to_owned(),
            });
        }

        let bdt_len = meta.len();
        if bdt_len >= 4 {
            let mut file = File::open(bdt_path).map_err(|source| VfsError::Io {
                path: bdt_path.display().to_string(),
                source,
            })?;
            let mut prefix = [0u8; BDF4_HEADER_SIZE];
            let to_read = usize::min(bdt_len as usize, BDF4_HEADER_SIZE);
            file.read_exact(&mut prefix[..to_read])
                .map_err(|source| VfsError::Io {
                    path: bdt_path.display().to_string(),
                    source,
                })?;
            if &prefix[..4] == b"BDF4" && to_read < BDF4_HEADER_SIZE {
                return Err(VfsError::MalformedArchive {
                    path: bdt_path.display().to_string(),
                    detail: "truncated BDF4 header in BDT container".to_owned(),
                });
            }
        }

        Ok(Self {
            name,
            index,
            bdt: BdtBacking::File {
                path: bdt_path.to_path_buf(),
                len: bdt_len,
            },
        })
    }

    /// Constructs an in-memory `BHD5`/`.bdt` archive source (primarily for unit tests).
    pub fn from_bytes(
        name: impl Into<String>,
        bhd_bytes: &[u8],
        bdt_bytes: Vec<u8>,
    ) -> Result<Self, VfsError> {
        let name = name.into();
        let index = Bhd5ArchiveIndex::parse(bhd_bytes, &name)?;
        if bdt_bytes.len() >= 4 && &bdt_bytes[..4] == b"BDF4" && bdt_bytes.len() < BDF4_HEADER_SIZE
        {
            return Err(VfsError::MalformedArchive {
                path: name,
                detail: "truncated BDF4 header in BDT buffer".to_owned(),
            });
        }
        Ok(Self {
            name,
            index,
            bdt: BdtBacking::Memory(bdt_bytes),
        })
    }

    /// Returns the parsed `BHD5` index metadata.
    pub fn index(&self) -> &Bhd5ArchiveIndex {
        &self.index
    }
}

impl AssetSource for BhdBdtSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn exists(&self, path: &VfsPath) -> bool {
        self.index.find_entry(path).is_some()
    }

    fn read_bytes(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError> {
        let entry = self
            .index
            .find_entry(path)
            .ok_or_else(|| VfsError::NotFound(path.to_string()))?;

        if entry.aes_key_offset != 0 {
            return Err(VfsError::EncryptedArchive {
                path: format!("{}:{}", self.name, path),
            });
        }

        let size_u64 = entry.effective_size();
        let size = usize::try_from(size_u64).map_err(|_| VfsError::MalformedArchive {
            path: self.name.clone(),
            detail: format!("entry size {size_u64} exceeds addressable memory"),
        })?;
        let end = entry
            .data_offset
            .checked_add(size_u64)
            .ok_or_else(|| VfsError::MalformedArchive {
                path: self.name.clone(),
                detail: "entry offset + size overflow".to_owned(),
            })?;
        if end > self.bdt.len() {
            return Err(VfsError::MalformedArchive {
                path: self.name.clone(),
                detail: format!(
                    "entry slice [{}..{end}) exceeds BDT size {}",
                    entry.data_offset,
                    self.bdt.len()
                ),
            });
        }

        match &self.bdt {
            BdtBacking::File { path: bdt_path, .. } => {
                let mut file = File::open(bdt_path).map_err(|source| VfsError::Io {
                    path: bdt_path.display().to_string(),
                    source,
                })?;
                file.seek(SeekFrom::Start(entry.data_offset))
                    .map_err(|source| VfsError::Io {
                        path: bdt_path.display().to_string(),
                        source,
                    })?;
                let mut buf = vec![0u8; size];
                file.read_exact(&mut buf).map_err(|source| VfsError::Io {
                    path: bdt_path.display().to_string(),
                    source,
                })?;
                Ok(buf)
            }
            BdtBacking::Memory(bytes) => {
                let start = entry.data_offset as usize;
                Ok(bytes[start..start + size].to_vec())
            }
        }
    }
}

/// Clean-room encoder producing a valid `BHD5` `.bhd` index and `BDF4` `.bdt` payload container.
///
/// Intended for deterministic test fixtures so no copyrighted game files are ever bundled.
pub fn encode_bhd_bdt_archive(
    salt: Option<&str>,
    bucket_count: u32,
    files: &[(&str, &[u8])],
) -> Result<(Vec<u8>, Vec<u8>), VfsError> {
    if bucket_count == 0 {
        return Err(VfsError::MalformedArchive {
            path: "encode_bhd_bdt_archive".to_owned(),
            detail: "bucket_count must be >= 1".to_owned(),
        });
    }

    let mut bdt = Vec::new();
    bdt.extend_from_slice(b"BDF4");
    bdt.extend_from_slice(&[0u8; 12]);
    bdt.extend_from_slice(&(BDF4_HEADER_SIZE as u64).to_le_bytes());
    bdt.extend_from_slice(b"07D7R6\0\0");

    let mut buckets: Vec<Vec<(u32, u32, u64)>> = vec![Vec::new(); bucket_count as usize];
    for (raw_path, payload) in files {
        let parsed = VfsPath::parse(raw_path)?;
        let hash = bhd5_hash_path(parsed.as_str());
        let data_offset = bdt.len() as u64;
        bdt.extend_from_slice(payload);
        while bdt.len() % 16 != 0 {
            bdt.push(0);
        }
        let bucket_idx = (hash % bucket_count) as usize;
        buckets[bucket_idx].push((hash, payload.len() as u32, data_offset));
    }

    let salt_bytes = salt.map(|s| s.as_bytes());
    let buckets_offset = match salt_bytes {
        Some(bytes) => BHD5_HEADER_SIZE + 4 + bytes.len(),
        None => BHD5_HEADER_SIZE,
    };
    let entry_stride: usize = if salt_bytes.is_some() { 32 } else { 16 };
    let bucket_table_size = (bucket_count as usize) * 8;
    let mut next_entries_offset = buckets_offset + bucket_table_size;

    let mut bucket_table = Vec::with_capacity(bucket_table_size);
    let mut entries_blob = Vec::new();

    for bucket in &buckets {
        bucket_table.extend_from_slice(&(bucket.len() as u32).to_le_bytes());
        bucket_table.extend_from_slice(&(next_entries_offset as u32).to_le_bytes());
        for &(hash, padded_size, data_offset) in bucket {
            entries_blob.extend_from_slice(&hash.to_le_bytes());
            entries_blob.extend_from_slice(&padded_size.to_le_bytes());
            entries_blob.extend_from_slice(&data_offset.to_le_bytes());
            if entry_stride == 32 {
                entries_blob.extend_from_slice(&0u64.to_le_bytes()); // salted_hash_offset
                entries_blob.extend_from_slice(&0u64.to_le_bytes()); // aes_key_offset
            }
        }
        next_entries_offset += bucket.len() * entry_stride;
    }

    let total_bhd_size = next_entries_offset as u32;
    let mut bhd = Vec::with_capacity(total_bhd_size as usize);
    bhd.extend_from_slice(b"BHD5");
    bhd.extend_from_slice(&[0xFF, 0, 0, 0]);
    bhd.extend_from_slice(&1u32.to_le_bytes());
    bhd.extend_from_slice(&total_bhd_size.to_le_bytes());
    bhd.extend_from_slice(&bucket_count.to_le_bytes());
    bhd.extend_from_slice(&(buckets_offset as u32).to_le_bytes());
    if let Some(bytes) = salt_bytes {
        bhd.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        bhd.extend_from_slice(bytes);
    }
    bhd.extend_from_slice(&bucket_table);
    bhd.extend_from_slice(&entries_blob);

    Ok((bhd, bdt))
}

fn read_u32(
    data: &[u8],
    offset: usize,
    big_endian: bool,
    source_label: &str,
) -> Result<u32, VfsError> {
    let slice = data
        .get(offset..offset + 4)
        .ok_or_else(|| VfsError::MalformedArchive {
            path: source_label.to_owned(),
            detail: format!("unexpected EOF reading u32 at offset {offset}"),
        })?;
    let arr: [u8; 4] = slice.try_into().expect("4-byte slice");
    Ok(if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    })
}

fn read_u64(
    data: &[u8],
    offset: usize,
    big_endian: bool,
    source_label: &str,
) -> Result<u64, VfsError> {
    let slice = data
        .get(offset..offset + 8)
        .ok_or_else(|| VfsError::MalformedArchive {
            path: source_label.to_owned(),
            detail: format!("unexpected EOF reading u64 at offset {offset}"),
        })?;
    let arr: [u8; 8] = slice.try_into().expect("8-byte slice");
    Ok(if big_endian {
        u64::from_be_bytes(arr)
    } else {
        u64::from_le_bytes(arr)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_paths_deterministically_across_separators_and_case() {
        let a = bhd5_hash_path(r"\PARAM\GameParam.param");
        let b = bhd5_hash_path("param/gameparam.param");
        let c = bhd5_hash_path("Nul:/param/gameparam.param");
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_ne!(a, 0);
    }

    #[test]
    fn encodes_and_reads_salted_bhd5_bdt_archive() {
        let (bhd, bdt) = encode_bhd_bdt_archive(
            Some("FRPG2_STEAM_GAME_DATA_EBL_SALT"),
            8,
            &[
                ("param/gameparam.param", b"base-param-bytes"),
                ("chr/c0001.bnd", b"chr-bnd-bytes"),
            ],
        )
        .unwrap();

        let source = BhdBdtSource::from_bytes("GameDataEbl", &bhd, bdt).unwrap();
        assert_eq!(
            source.index().header.salt.as_deref(),
            Some("FRPG2_STEAM_GAME_DATA_EBL_SALT")
        );

        let p1 = VfsPath::parse(r"\Param\GameParam.param").unwrap();
        let p2 = VfsPath::parse("chr/c0001.bnd").unwrap();
        let missing = VfsPath::parse("map/missing.msb").unwrap();

        assert!(source.exists(&p1));
        assert_eq!(source.read_bytes(&p1).unwrap(), b"base-param-bytes");
        assert_eq!(source.read_bytes(&p2).unwrap(), b"chr-bnd-bytes");
        assert!(!source.exists(&missing));
    }

    #[test]
    fn detects_encrypted_rsa_bhd5_header() {
        let encrypted = vec![0xA5u8; 256];
        let err = Bhd5ArchiveIndex::parse(&encrypted, "GameDataEbl.bhd").unwrap_err();
        assert!(matches!(err, VfsError::EncryptedArchive { .. }));
    }
}
