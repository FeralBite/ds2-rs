//! Clean-room parser for `FMG` localized UTF-16LE message tables.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Parsed `FMG` string table mapping integer message IDs to localized UTF-16LE strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FmgTable {
    pub version: u8,
    pub big_endian: bool,
    pub strings: BTreeMap<u32, String>,
}

impl FmgTable {
    /// Parses a standard little-endian `FMG` table (`version 1` / `2` 64-bit).
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        let _unk00 = cursor.read_u8("FMG unk00")?;
        let big_endian = cursor.read_u8("FMG big_endian")? != 0;
        let version = cursor.read_u8("FMG version")?;
        let _unk03 = cursor.read_u8("FMG unk03")?;
        if big_endian {
            return Err(FormatError::UnsupportedVersion {
                format: "FMG",
                version: "big-endian FMG not yet supported".to_owned(),
            });
        }

        let _file_size = cursor.read_u32_le("FMG file_size")?;
        let _unk08 = cursor.read_u8("FMG unk08")?;
        let _unk09 = cursor.read_u8("FMG unk09")?;
        let _unk0a = cursor.read_u8("FMG unk0a")?;
        let _unk0b = cursor.read_u8("FMG unk0b")?;
        let group_count = cursor.read_i32_le("FMG group_count")?;
        let string_count = cursor.read_i32_le("FMG string_count")?;
        if group_count < 0 || string_count < 0 {
            return Err(FormatError::MalformedRecord {
                format: "FMG",
                detail: "negative group or string count".to_owned(),
            });
        }

        let wide = version == 2;
        let string_offsets_offset = if wide {
            let _pad14 = cursor.read_u32_le("FMG v2 alignment pad")?;
            let off = cursor.read_u64_le("FMG string_offsets_offset")?;
            let _unk20 = cursor.read_u64_le("FMG unk20")?;
            off as usize
        } else {
            let off = cursor.read_u32_le("FMG string_offsets_offset")?;
            let _unk18 = cursor.read_u32_le("FMG unk18")?;
            off as usize
        };

        let mut strings = BTreeMap::new();
        for _ in 0..group_count {
            let offset_index = cursor.read_i32_le("FMG group offset_index")?;
            let first_id = cursor.read_i32_le("FMG group first_id")?;
            let last_id = cursor.read_i32_le("FMG group last_id")?;
            if wide {
                let _pad = cursor.read_u32_le("FMG group pad")?;
            }
            if offset_index < 0 || last_id < first_id {
                return Err(FormatError::MalformedRecord {
                    format: "FMG",
                    detail: format!(
                        "invalid ID range: offset_index={offset_index}, first={first_id}, last={last_id}"
                    ),
                });
            }

            let count = (last_id - first_id + 1) as usize;
            let stride = if wide { 8 } else { 4 };
            for i in 0..count {
                let idx = offset_index as usize + i;
                if idx >= string_count as usize {
                    return Err(FormatError::MalformedRecord {
                        format: "FMG",
                        detail: "group offset index exceeds string_count".to_owned(),
                    });
                }
                let entry_pos = string_offsets_offset + idx * stride;
                let mut entry_cursor = BinaryCursor::new(data);
                entry_cursor.seek(entry_pos, "FMG string offset entry")?;
                let str_offset = if wide {
                    entry_cursor.read_u64_le("FMG string offset")? as usize
                } else {
                    entry_cursor.read_u32_le("FMG string offset")? as usize
                };

                if str_offset != 0 {
                    let text = entry_cursor.read_utf16le_at(str_offset, "FMG")?;
                    strings.insert((first_id + i as i32) as u32, text);
                }
            }
        }

        Ok(Self {
            version,
            big_endian,
            strings,
        })
    }

    /// Looks up a localized string by numeric message ID.
    pub fn lookup(&self, id: u32) -> Option<&str> {
        self.strings.get(&id).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fmg_v2_utf16le_table() {
        // Header (40 bytes) + 1 group (16 bytes) = 56 bytes before offset table.
        let offsets_offset = 56u64;
        let str0_off = offsets_offset + 16;

        let mut buf = Vec::new();
        buf.extend_from_slice(&[0, 0, 2, 0]); // version = 2, little-endian
        buf.extend_from_slice(&0u32.to_le_bytes()); // file_size placeholder
        buf.extend_from_slice(&[0, 0, 0, 0]);
        buf.extend_from_slice(&1i32.to_le_bytes()); // group_count
        buf.extend_from_slice(&2i32.to_le_bytes()); // string_count
        buf.extend_from_slice(&0u32.to_le_bytes()); // 8-byte alignment pad
        buf.extend_from_slice(&offsets_offset.to_le_bytes()); // string_offsets_offset
        buf.extend_from_slice(&0u64.to_le_bytes()); // unk

        // Group 0: offset_index = 0, ids 100..=101
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&100i32.to_le_bytes());
        buf.extend_from_slice(&101i32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());

        assert_eq!(buf.len() as u64, offsets_offset);

        let s0: Vec<u8> = "Estus Flask\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let str1_off = str0_off + s0.len() as u64;
        let s1: Vec<u8> = "Majula\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();

        buf.extend_from_slice(&str0_off.to_le_bytes());
        buf.extend_from_slice(&str1_off.to_le_bytes());
        assert_eq!(buf.len() as u64, str0_off);
        buf.extend_from_slice(&s0);
        buf.extend_from_slice(&s1);

        let table = FmgTable::parse(&buf).unwrap();
        assert_eq!(table.lookup(100), Some("Estus Flask"));
        assert_eq!(table.lookup(101), Some("Majula"));
        assert_eq!(table.lookup(102), None);
    }
}
