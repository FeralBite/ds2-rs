//! Clean-room parser and entry extractor for `BND4` archive binder containers.

use std::borrow::Cow;
use std::io::Write;

use bitflags::bitflags;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};

use crate::dcx::{decompress_dflt_stream, decompress_if_dcx, is_dcx};
use crate::{BinaryCursor, FormatError};

const BND4_HEADER_SIZE: usize = 64;

bitflags! {
    /// Clean-room binder format bitflags stored in `BND4` headers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Bnd4FormatFlags: u8 {
        const BIG_ENDIAN = 0x01;
        const HAS_IDS = 0x02;
        const HAS_NAMES_1 = 0x04;
        const HAS_NAMES_2 = 0x08;
        const HAS_LONG_OFFSETS = 0x10;
        const HAS_COMPRESSION = 0x20;
        const HAS_FLAG_6 = 0x40;
        const HAS_FLAG_7 = 0x80;
    }
}

/// Parsed header of a `BND4` container (`.bnd`, `.chrbnd`, `.anibnd`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bnd4Header {
    pub file_count: i32,
    pub version: String,
    pub entry_header_size: u64,
    pub data_offset: u64,
    pub unicode: bool,
    pub format_flags: Bnd4FormatFlags,
}

#[derive(Debug, Clone, Copy)]
struct Bnd4Layout {
    big_endian: bool,
    bit_big_endian: bool,
    header_size: usize,
    logical_format: u8,
}

impl Bnd4Header {
    /// Parses a 64-byte `BND4` header from `data`.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let (header, _) = Self::parse_with_magic(data, *b"BND4", "BND4")?;
        Ok(header)
    }

    fn parse_with_layout(data: &[u8]) -> Result<(Self, Bnd4Layout), FormatError> {
        Self::parse_with_magic(data, *b"BND4", "BND4")
    }

    fn parse_with_magic(
        data: &[u8],
        magic: [u8; 4],
        format: &'static str,
    ) -> Result<(Self, Bnd4Layout), FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic(format, magic)?;
        let _unk04 = cursor.read_u8("BND4 unk04")?;
        let _unk05 = cursor.read_u8("BND4 unk05")?;
        let _unk06 = cursor.read_u8("BND4 unk06")?;
        let _unk07 = cursor.read_u8("BND4 unk07")?;
        let _unk08 = cursor.read_u8("BND4 unk08")?;
        let big_endian = cursor.read_u8("BND4 big_endian")? != 0;
        let bit_big_endian = cursor.read_u8("BND4 bit_little_endian")? == 0;
        let _unk0b = cursor.read_u8("BND4 unk0b")?;

        let file_count = read_i32(&mut cursor, big_endian, "BND4 file_count")?;
        if file_count < 0 {
            return Err(FormatError::MalformedRecord {
                format: "BND4",
                detail: format!("negative file count: {file_count}"),
            });
        }

        let header_size = read_u64(&mut cursor, big_endian, "BND4 header_size")?;
        let raw_version = cursor.read_array::<8>("BND4 version")?;
        let version_end = raw_version.iter().position(|&b| b == 0).unwrap_or(8);
        let version = std::str::from_utf8(&raw_version[..version_end])
            .map_err(|_| FormatError::InvalidEncoding { format: "BND4" })?
            .to_owned();

        let entry_header_size = read_u64(&mut cursor, big_endian, "BND4 entry_header_size")?;
        let data_offset = read_u64(&mut cursor, big_endian, "BND4 data_offset")?;
        let unicode = cursor.read_u8("BND4 unicode")? != 0;
        let raw_format = cursor.read_u8("BND4 format_flags")?;
        let format_flags = Bnd4FormatFlags::from_bits_retain(raw_format);
        let _extended = cursor.read_bytes(14, "BND4 extended")?;

        let primary_logical = if big_endian || bit_big_endian {
            raw_format
        } else {
            raw_format.reverse_bits()
        };
        let logical_format = if expected_entry_header_size(primary_logical) == entry_header_size {
            primary_logical
        } else if expected_entry_header_size(raw_format.reverse_bits()) == entry_header_size {
            raw_format.reverse_bits()
        } else if expected_entry_header_size(raw_format) == entry_header_size {
            raw_format
        } else {
            primary_logical
        };

        let header = Self {
            file_count,
            version,
            entry_header_size,
            data_offset,
            unicode,
            format_flags,
        };
        let layout = Bnd4Layout {
            big_endian,
            bit_big_endian,
            header_size: header_size.max(BND4_HEADER_SIZE as u64) as usize,
            logical_format,
        };
        Ok((header, layout))
    }
}

/// Metadata for a single file entry inside a [`Bnd4Archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bnd4Entry {
    pub index: usize,
    pub id: Option<i32>,
    pub name: Option<String>,
    pub virtual_path: Option<String>,
    pub flags: u8,
    pub is_compressed: bool,
    pub data_offset: u64,
    pub compressed_size: u64,
    pub uncompressed_size: Option<u64>,
}

/// Parsed `BND4` container supporting index, ID, and virtual-path entry extraction.
#[derive(Debug, Clone)]
pub struct Bnd4Archive<'a> {
    data: Cow<'a, [u8]>,
    header: Bnd4Header,
    entries: Vec<Bnd4Entry>,
}

impl<'a> Bnd4Archive<'a> {
    /// Parses a `BND4` container (or `.bnd.dcx` container transparently) and validates all entry bounds.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        Self::parse_from_cow(data)
    }

    /// Parses an owned `BND4` or `.bnd.dcx` byte vector into a `'static` [`Bnd4Archive`].
    pub fn parse_owned(bytes: Vec<u8>) -> Result<Bnd4Archive<'static>, FormatError> {
        let data = if is_dcx(&bytes) {
            Cow::Owned(crate::dcx::decompress_dcx(&bytes)?)
        } else {
            Cow::Owned(bytes)
        };
        Bnd4Archive::parse_from_cow(data)
    }

    fn parse_from_cow(data: Cow<'a, [u8]>) -> Result<Self, FormatError> {
        let (header, layout) = Bnd4Header::parse_with_layout(&data)?;
        let entries = parse_binder_entries(&data, data.len(), &header, &layout, "BND4")?;

        Ok(Self {
            data,
            header,
            entries,
        })
    }

    /// Returns the parsed `BND4` container header.
    pub fn header(&self) -> &Bnd4Header {
        &self.header
    }

    /// Returns all parsed entry descriptors in index order.
    pub fn entries(&self) -> &[Bnd4Entry] {
        &self.entries
    }

    /// Returns the number of entries in the binder.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the binder contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds an entry matching `virtual_path` (normalized exact match, then unique suffix match).
    pub fn find_entry_by_path(&self, virtual_path: &str) -> Option<&Bnd4Entry> {
        let target = normalize_bnd4_path(virtual_path);
        if target.is_empty() {
            return None;
        }

        if let Some(exact) = self
            .entries
            .iter()
            .find(|e| e.virtual_path.as_deref() == Some(target.as_str()))
        {
            return Some(exact);
        }

        let suffix = format!("/{target}");
        let mut matches = self.entries.iter().filter(|e| {
            e.virtual_path
                .as_deref()
                .is_some_and(|p| p.ends_with(&suffix))
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    /// Finds the first entry with the given resource `id`.
    pub fn find_entry_by_id(&self, id: i32) -> Option<&Bnd4Entry> {
        self.entries.iter().find(|e| e.id == Some(id))
    }

    /// Returns the raw stored slice for entry `index` without decompression.
    pub fn entry_raw_bytes(&self, index: usize) -> Result<&[u8], FormatError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| FormatError::EntryNotFound {
                format: "BND4",
                entry: format!("index {index}"),
            })?;
        let start = entry.data_offset as usize;
        let end = start + entry.compressed_size as usize;
        Ok(&self.data[start..end])
    }

    /// Returns entry `index` bytes, automatically decompressing inner `DCX` or binder-zlib payloads.
    pub fn entry_bytes(&self, index: usize) -> Result<Cow<'_, [u8]>, FormatError> {
        let raw = self.entry_raw_bytes(index)?;
        if is_dcx(raw) {
            return decompress_if_dcx(raw);
        }
        if self.entries[index].is_compressed {
            let expected = self.entries[index].uncompressed_size.map(|n| n as usize);
            return decompress_dflt_stream(raw, expected).map(Cow::Owned);
        }
        Ok(Cow::Borrowed(raw))
    }

    /// Extracts and decompresses the entry matching `virtual_path`.
    pub fn entry_bytes_by_path(&self, virtual_path: &str) -> Result<Cow<'_, [u8]>, FormatError> {
        let entry =
            self.find_entry_by_path(virtual_path)
                .ok_or_else(|| FormatError::EntryNotFound {
                    format: "BND4",
                    entry: virtual_path.to_owned(),
                })?;
        self.entry_bytes(entry.index)
    }

    /// Extracts and decompresses the entry matching `id`.
    pub fn entry_bytes_by_id(&self, id: i32) -> Result<Cow<'_, [u8]>, FormatError> {
        let entry = self
            .find_entry_by_id(id)
            .ok_or_else(|| FormatError::EntryNotFound {
                format: "BND4",
                entry: format!("id {id}"),
            })?;
        self.entry_bytes(entry.index)
    }
}

/// Parsed split `BXF4` (`BHF4` index + `BDF4` payload) binder container.
#[derive(Debug, Clone)]
pub struct Bxf4Archive<'a> {
    bdt_data: &'a [u8],
    header: Bnd4Header,
    entries: Vec<Bnd4Entry>,
}

impl<'a> Bxf4Archive<'a> {
    /// Parses a split `BHF4` (`.mapbhd` / `.tpfbhd`) + `BDF4` (`.mapbdt` / `.tpfbdt`) archive.
    pub fn parse(bhd_bytes: &'a [u8], bdt_bytes: &'a [u8]) -> Result<Self, FormatError> {
        let bhd_data = decompress_if_dcx(bhd_bytes)?;
        let (header, layout) = Bnd4Header::parse_with_magic(&bhd_data, *b"BHF4", "BHF4")?;
        if bdt_bytes.len() >= 4 && &bdt_bytes[..4] != b"BDF4" {
            return Err(FormatError::InvalidMagic {
                format: "BDF4",
                expected: *b"BDF4",
                found: [bdt_bytes[0], bdt_bytes[1], bdt_bytes[2], bdt_bytes[3]],
            });
        }
        let entries = parse_binder_entries(&bhd_data, bdt_bytes.len(), &header, &layout, "BXF4")?;
        Ok(Self {
            bdt_data: bdt_bytes,
            header,
            entries,
        })
    }

    /// Returns the parsed `BHF4` header.
    pub fn header(&self) -> &Bnd4Header {
        &self.header
    }

    /// Returns all parsed entry descriptors in index order.
    pub fn entries(&self) -> &[Bnd4Entry] {
        &self.entries
    }

    /// Returns the number of entries in the split binder.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the split binder contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds an entry matching `query` by normalized virtual path, suffix, or filename.
    pub fn find_entry(&self, query: &str) -> Option<&Bnd4Entry> {
        let target = normalize_bnd4_path(query);
        if target.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .entries
            .iter()
            .find(|e| e.virtual_path.as_deref() == Some(target.as_str()))
        {
            return Some(exact);
        }
        let suffix = format!("/{target}");
        let mut matches = self.entries.iter().filter(|e| {
            e.virtual_path
                .as_deref()
                .is_some_and(|p| p.ends_with(&suffix))
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    /// Returns the raw stored slice for entry `index` from the `BDF4` payload without decompression.
    pub fn raw_entry_bytes(&self, index: usize) -> Result<&'a [u8], FormatError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| FormatError::EntryNotFound {
                format: "BXF4",
                entry: format!("index {index}"),
            })?;
        let start = entry.data_offset as usize;
        let end = start + entry.compressed_size as usize;
        Ok(&self.bdt_data[start..end])
    }

    /// Extracts and transparently decompresses entry `index` (`DCX\0` or binder-zlib).
    pub fn extract_entry(&self, index: usize) -> Result<Cow<'a, [u8]>, FormatError> {
        let raw = self.raw_entry_bytes(index)?;
        if is_dcx(raw) {
            return decompress_if_dcx(raw);
        }
        if self.entries[index].is_compressed {
            let expected = self.entries[index].uncompressed_size.map(|n| n as usize);
            return decompress_dflt_stream(raw, expected).map(Cow::Owned);
        }
        Ok(Cow::Borrowed(raw))
    }
}

fn parse_binder_entries(
    bhd_data: &[u8],
    payload_len: usize,
    header: &Bnd4Header,
    layout: &Bnd4Layout,
    format: &'static str,
) -> Result<Vec<Bnd4Entry>, FormatError> {
    let expected_stride = expected_entry_header_size(layout.logical_format);
    if header.entry_header_size < expected_stride {
        return Err(FormatError::MalformedRecord {
            format,
            detail: format!(
                "entry_header_size {} smaller than required {expected_stride} for format 0x{:02X}",
                header.entry_header_size, layout.logical_format
            ),
        });
    }

    let file_count = header.file_count as usize;
    let stride =
        usize::try_from(header.entry_header_size).map_err(|_| FormatError::MalformedRecord {
            format,
            detail: "entry_header_size exceeds addressable memory".to_owned(),
        })?;

    let mut entries = Vec::with_capacity(file_count);
    for idx in 0..file_count {
        let entry_offset = layout
            .header_size
            .checked_add(
                idx.checked_mul(stride)
                    .ok_or_else(|| FormatError::MalformedRecord {
                        format,
                        detail: "entry table offset overflow".to_owned(),
                    })?,
            )
            .ok_or_else(|| FormatError::MalformedRecord {
                format,
                detail: "entry table offset overflow".to_owned(),
            })?;

        let mut cursor = BinaryCursor::new(bhd_data);
        cursor.seek(entry_offset, "binder entry header")?;

        let raw_flags = cursor.read_u8("binder entry flags")?;
        let _pad = cursor.read_bytes(3, "binder entry padding")?;
        let _marker = read_i32(&mut cursor, layout.big_endian, "binder entry marker")?;

        let logical_flags = if layout.big_endian || layout.bit_big_endian {
            raw_flags
        } else {
            raw_flags.reverse_bits()
        };
        let is_compressed = (logical_flags & 0x01) != 0;

        let compressed_size = read_u64(
            &mut cursor,
            layout.big_endian,
            "binder entry compressed_size",
        )?;
        let uncompressed_size = if (layout.logical_format & 0x20) != 0 {
            Some(read_u64(
                &mut cursor,
                layout.big_endian,
                "binder entry uncompressed_size",
            )?)
        } else {
            None
        };
        let data_offset = if (layout.logical_format & 0x10) != 0 {
            read_u64(&mut cursor, layout.big_endian, "binder entry data_offset")?
        } else {
            u64::from(read_u32(
                &mut cursor,
                layout.big_endian,
                "binder entry data_offset32",
            )?)
        };
        let id = if (layout.logical_format & 0x02) != 0 {
            Some(read_i32(&mut cursor, layout.big_endian, "binder entry id")?)
        } else {
            None
        };
        let name_offset = if (layout.logical_format & 0x0C) != 0 {
            Some(read_u32(
                &mut cursor,
                layout.big_endian,
                "binder entry name_offset",
            )?)
        } else {
            None
        };

        let start = usize::try_from(data_offset).map_err(|_| FormatError::UnexpectedEof {
            context: "binder entry data_offset",
            offset: payload_len,
            needed: 1,
        })?;
        let len = usize::try_from(compressed_size).map_err(|_| FormatError::UnexpectedEof {
            context: "binder entry compressed_size",
            offset: start,
            needed: usize::MAX,
        })?;
        let end = start.checked_add(len).ok_or(FormatError::UnexpectedEof {
            context: "binder entry payload",
            offset: start,
            needed: len,
        })?;
        if end > payload_len {
            return Err(FormatError::UnexpectedEof {
                context: "binder entry payload",
                offset: payload_len,
                needed: end - payload_len,
            });
        }

        let (name, virtual_path) = match name_offset {
            Some(noff) => {
                let raw_name = if header.unicode {
                    if layout.big_endian {
                        cursor.read_utf16be_at(noff as usize, "binder entry name")?
                    } else {
                        cursor.read_utf16le_at(noff as usize, "binder entry name")?
                    }
                } else {
                    cursor.read_cstring_at(noff as usize, "binder entry name")?
                };
                let norm = normalize_bnd4_path(&raw_name);
                let vpath = if norm.is_empty() { None } else { Some(norm) };
                (Some(raw_name), vpath)
            }
            None => (None, None),
        };

        entries.push(Bnd4Entry {
            index: idx,
            id,
            name,
            virtual_path,
            flags: raw_flags,
            is_compressed,
            data_offset,
            compressed_size,
            uncompressed_size,
        });
    }

    Ok(entries)
}

/// Normalizes a FromSoftware binder path (strips drive prefix, converts `\` to `/`, ASCII-lowercases).
pub fn normalize_bnd4_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_drive = match trimmed.find(':') {
        Some(colon_idx)
            if !trimmed[..colon_idx].contains('/') && !trimmed[..colon_idx].contains('\\') =>
        {
            &trimmed[colon_idx + 1..]
        }
        _ => trimmed,
    };
    let replaced = without_drive.replace('\\', "/");
    replaced
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(|seg| seg.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

/// Entry specification for [`encode_bnd4`] test fixtures.
#[derive(Debug, Clone, Copy)]
pub struct Bnd4WriteEntry<'a> {
    pub id: i32,
    pub path: &'a str,
    pub payload: &'a [u8],
    pub compress_zlib: bool,
}

/// Clean-room encoder producing a PC little-endian `BND4` container for unit tests.
pub fn encode_bnd4(unicode: bool, entries: &[Bnd4WriteEntry<'_>]) -> Vec<u8> {
    const ENTRY_SIZE: usize = 36;
    let table_size = entries.len() * ENTRY_SIZE;
    let names_start = BND4_HEADER_SIZE + table_size;

    let mut names_blob = Vec::new();
    let mut name_offsets = Vec::with_capacity(entries.len());
    for entry in entries {
        name_offsets.push((names_start + names_blob.len()) as u32);
        if unicode {
            for unit in entry.path.encode_utf16() {
                names_blob.extend_from_slice(&unit.to_le_bytes());
            }
            names_blob.extend_from_slice(&0u16.to_le_bytes());
        } else {
            names_blob.extend_from_slice(entry.path.as_bytes());
            names_blob.push(0);
        }
    }

    let mut data_start = names_start + names_blob.len();
    while !data_start.is_multiple_of(16) {
        data_start += 1;
    }

    let mut data_blob = Vec::new();
    let mut entry_records = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let (stored_bytes, flags): (Vec<u8>, u8) = if entry.compress_zlib {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(entry.payload)
                .expect("in-memory zlib write cannot fail");
            (
                enc.finish().expect("in-memory zlib finish cannot fail"),
                0xC0,
            )
        } else {
            (entry.payload.to_vec(), 0x40)
        };

        let offset = (data_start + data_blob.len()) as u32;
        let csize = stored_bytes.len() as u64;
        let usize_val = entry.payload.len() as u64;
        data_blob.extend_from_slice(&stored_bytes);
        while !data_blob.len().is_multiple_of(16) {
            data_blob.push(0);
        }

        entry_records.push((flags, csize, usize_val, offset, entry.id, name_offsets[idx]));
    }

    let mut out = Vec::with_capacity(data_start + data_blob.len());
    out.extend_from_slice(b"BND4");
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 0]); // unk04..08, big_endian=0, bit_le=1, unk0b=0
    out.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    out.extend_from_slice(&(BND4_HEADER_SIZE as u64).to_le_bytes());
    out.extend_from_slice(b"07D7R6\0\0");
    out.extend_from_slice(&(ENTRY_SIZE as u64).to_le_bytes());
    out.extend_from_slice(&(data_start as u64).to_le_bytes());
    out.push(u8::from(unicode));
    out.push(0x74); // PC bit-reversed 0x2E (HAS_IDS | HAS_NAMES_1 | HAS_NAMES_2 | HAS_COMPRESSION)
    out.extend_from_slice(&[0u8; 14]);

    for (flags, csize, usize_val, offset, id, noff) in entry_records {
        out.push(flags);
        out.extend_from_slice(&[0u8; 3]);
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&csize.to_le_bytes());
        out.extend_from_slice(&usize_val.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&noff.to_le_bytes());
    }

    out.extend_from_slice(&names_blob);
    out.resize(data_start, 0);
    out.extend_from_slice(&data_blob);
    out
}

fn expected_entry_header_size(logical_format: u8) -> u64 {
    let mut size = 16u64; // flags + pad + marker + compressed_size
    if (logical_format & 0x20) != 0 {
        size += 8; // uncompressed_size
    }
    size += if (logical_format & 0x10) != 0 { 8 } else { 4 }; // data_offset
    if (logical_format & 0x02) != 0 {
        size += 4; // id
    }
    if (logical_format & 0x0C) != 0 {
        size += 4; // name_offset
    }
    size
}

fn read_u32(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<u32, FormatError> {
    if big_endian {
        cursor.read_u32_be(context)
    } else {
        cursor.read_u32_le(context)
    }
}

fn read_i32(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<i32, FormatError> {
    if big_endian {
        cursor.read_i32_be(context)
    } else {
        cursor.read_i32_le(context)
    }
}

fn read_u64(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<u64, FormatError> {
    if big_endian {
        cursor.read_u64_be(context)
    } else {
        cursor.read_u64_le(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dcx::encode_dcx_dflt;

    #[test]
    fn parses_bnd4_header_and_rejects_truncation() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"BND4");
        buf.extend_from_slice(&[0u8; 8]);
        buf.extend_from_slice(&12i32.to_le_bytes());
        buf.extend_from_slice(&64u64.to_le_bytes());
        buf.extend_from_slice(b"07D7R6\0\0");
        buf.extend_from_slice(&36u64.to_le_bytes());
        buf.extend_from_slice(&512u64.to_le_bytes());
        buf.push(1); // unicode
        buf.push(0x74); // format_flags
        buf.extend_from_slice(&[0u8; 14]);

        let hdr = Bnd4Header::parse(&buf).unwrap();
        assert_eq!(hdr.file_count, 12);
        assert_eq!(hdr.version, "07D7R6");
        assert_eq!(hdr.entry_header_size, 36);
        assert_eq!(hdr.data_offset, 512);
        assert!(hdr.unicode);
        assert_eq!(hdr.format_flags, Bnd4FormatFlags::from_bits_retain(0x74));

        assert!(matches!(
            Bnd4Header::parse(&buf[..10]),
            Err(FormatError::UnexpectedEof { .. })
        ));
    }

    #[test]
    fn extracts_raw_zlib_and_inner_dcx_entries_by_index_id_and_path() {
        let dcx_inner = encode_dcx_dflt(b"inner-dcx-payload-bytes");
        let bnd_bytes = encode_bnd4(
            true,
            &[
                Bnd4WriteEntry {
                    id: 100,
                    path: r"N:\FRPG2\Data\Param\Weapon.param",
                    payload: b"raw-weapon-param",
                    compress_zlib: false,
                },
                Bnd4WriteEntry {
                    id: 200,
                    path: r"N:\FRPG2\Data\Msg\English\Item.fmg",
                    payload: b"zlib-compressed-fmg-payload",
                    compress_zlib: true,
                },
                Bnd4WriteEntry {
                    id: 300,
                    path: r"Lightprepass0\Decal_Dif.fpo.dcx",
                    payload: &dcx_inner,
                    compress_zlib: false,
                },
            ],
        );

        let archive = Bnd4Archive::parse(&bnd_bytes).unwrap();
        assert_eq!(archive.len(), 3);
        assert!(!archive.is_empty());

        assert_eq!(&*archive.entry_bytes(0).unwrap(), b"raw-weapon-param");
        assert_eq!(
            &*archive.entry_bytes_by_id(200).unwrap(),
            b"zlib-compressed-fmg-payload"
        );
        assert_eq!(
            &*archive.entry_bytes_by_path(r"\Param\Weapon.param").unwrap(),
            b"raw-weapon-param"
        );
        assert_eq!(
            &*archive
                .entry_bytes_by_path("lightprepass0/decal_dif.fpo.dcx")
                .unwrap(),
            b"inner-dcx-payload-bytes"
        );

        // Outer .bnd.dcx wrapper is also transparent.
        let wrapped_bnd = encode_dcx_dflt(&bnd_bytes);
        let from_dcx = Bnd4Archive::parse(&wrapped_bnd).unwrap();
        assert_eq!(
            &*from_dcx
                .entry_bytes_by_path("msg/english/item.fmg")
                .unwrap(),
            b"zlib-compressed-fmg-payload"
        );
    }

    #[test]
    fn rejects_missing_entries_and_out_of_bounds_slices() {
        let mut bnd_bytes = encode_bnd4(
            false,
            &[Bnd4WriteEntry {
                id: 1,
                path: "Shader/Test.fpo",
                payload: b"shader-bytes",
                compress_zlib: false,
            }],
        );
        let archive = Bnd4Archive::parse(&bnd_bytes).unwrap();
        assert!(matches!(
            archive.entry_bytes(9),
            Err(FormatError::EntryNotFound { format: "BND4", .. })
        ));
        assert!(matches!(
            archive.entry_bytes_by_path("Shader/Missing.fpo"),
            Err(FormatError::EntryNotFound { format: "BND4", .. })
        ));

        bnd_bytes.truncate(bnd_bytes.len() - 8);
        assert!(matches!(
            Bnd4Archive::parse(&bnd_bytes),
            Err(FormatError::UnexpectedEof { .. })
        ));
    }

    #[test]
    fn parses_bxf4_split_binder_and_extracts_entries() {
        let payload0 = encode_dcx_dflt(b"flver-mesh-bytes");
        let payload1 = b"mte-bytes".to_vec();

        let mut bdt = Vec::new();
        bdt.extend_from_slice(b"BDF4");
        bdt.extend_from_slice(&[0u8; 44]);
        let off0 = bdt.len() as u64;
        bdt.extend_from_slice(&payload0);
        let off1 = bdt.len() as u64;
        bdt.extend_from_slice(&payload1);

        let name0 = b"m10_04_00_00\\m0000.flv.dcx\0";
        let name1 = b"m10_04_00_00\\m0000.mte\0";
        let str_base = 64u32 + 2 * 36;
        let name0_off = str_base;
        let name1_off = str_base + name0.len() as u32;

        let mut bhd = Vec::new();
        bhd.extend_from_slice(b"BHF4");
        bhd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 0]); // bit_little_endian = 1
        bhd.extend_from_slice(&2i32.to_le_bytes());
        bhd.extend_from_slice(&64u64.to_le_bytes());
        bhd.extend_from_slice(b"15B27X34");
        bhd.extend_from_slice(&36u64.to_le_bytes());
        bhd.extend_from_slice(&0u64.to_le_bytes());
        bhd.push(0); // unicode = false
        bhd.push(0x74); // format flags
        bhd.extend_from_slice(&[0u8; 14]);

        for (id, off, sz, noff) in [
            (0i32, off0, payload0.len() as u64, name0_off),
            (1i32, off1, payload1.len() as u64, name1_off),
        ] {
            bhd.extend_from_slice(&[0x40, 0, 0, 0]);
            bhd.extend_from_slice(&(-1i32).to_le_bytes());
            bhd.extend_from_slice(&sz.to_le_bytes());
            bhd.extend_from_slice(&sz.to_le_bytes());
            bhd.extend_from_slice(&(off as u32).to_le_bytes());
            bhd.extend_from_slice(&id.to_le_bytes());
            bhd.extend_from_slice(&noff.to_le_bytes());
        }
        bhd.extend_from_slice(name0);
        bhd.extend_from_slice(name1);

        let bxf = Bxf4Archive::parse(&bhd, &bdt).unwrap();
        assert_eq!(bxf.len(), 2);
        let e0 = bxf.find_entry("m0000.flv.dcx").unwrap();
        assert_eq!(&*bxf.extract_entry(e0.index).unwrap(), b"flver-mesh-bytes");
        let e1 = bxf.find_entry("m10_04_00_00/m0000.mte").unwrap();
        assert_eq!(&*bxf.extract_entry(e1.index).unwrap(), b"mte-bytes");
    }
}
