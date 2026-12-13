//! Clean-room parser for FromSoftware `PARAM` gameplay parameter tables.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Row descriptor inside a `PARAM` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamRowDescriptor {
    pub id: u32,
    pub data_offset: u32,
    pub param_offset: u32,
}

/// Parsed `PARAM` header and row index table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamTable {
    pub strings_offset: u32,
    pub short_data_offset: u16,
    pub format_2d: u8,
    pub format_2e: u8,
    pub param_type: String,
    pub rows: Vec<ParamRowDescriptor>,
}

impl ParamTable {
    /// Parses a little-endian `PARAM` table header and its row descriptor entries.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        let strings_offset = cursor.read_u32_le("PARAM strings_offset")?;
        let short_data_offset = cursor.read_u16_le("PARAM short_data_offset")?;
        let _unk06 = cursor.read_u16_le("PARAM unk06")?;
        let _paramdef_data_version = cursor.read_u16_le("PARAM paramdef_data_version")?;
        let row_count = cursor.read_u16_le("PARAM row_count")?;
        let raw_type = cursor.read_array::<32>("PARAM param_type")?;
        let type_end = raw_type.iter().position(|&b| b == 0).unwrap_or(32);
        let param_type = std::str::from_utf8(&raw_type[..type_end])
            .map_err(|_| FormatError::InvalidEncoding { format: "PARAM" })?
            .to_owned();

        let _endianness = cursor.read_u8("PARAM endianness")?;
        let format_2d = cursor.read_u8("PARAM format_2d")?;
        let format_2e = cursor.read_u8("PARAM format_2e")?;
        let _paramdef_format_version = cursor.read_u8("PARAM paramdef_format_version")?;

        // Classic 32-bit row descriptors (12 bytes each); 64-bit extended tables begin at offset 0x40.
        if (format_2d & 0x80) != 0 {
            let _header_ext = cursor.read_bytes(16, "PARAM 64-bit header extension")?;
        }

        let mut rows = Vec::with_capacity(row_count as usize);
        for _ in 0..row_count {
            if (format_2d & 0x80) != 0 {
                let id = cursor.read_u32_le("PARAM row id")?;
                let _pad = cursor.read_u32_le("PARAM row pad")?;
                let data_offset = cursor.read_u64_le("PARAM row data_offset")? as u32;
                let param_offset = cursor.read_u64_le("PARAM row param_offset")? as u32;
                rows.push(ParamRowDescriptor {
                    id,
                    data_offset,
                    param_offset,
                });
            } else {
                let id = cursor.read_u32_le("PARAM row id")?;
                let data_offset = cursor.read_u32_le("PARAM row data_offset")?;
                let param_offset = cursor.read_u32_le("PARAM row param_offset")?;
                rows.push(ParamRowDescriptor {
                    id,
                    data_offset,
                    param_offset,
                });
            }
        }

        Ok(Self {
            strings_offset,
            short_data_offset,
            format_2d,
            format_2e,
            param_type,
            rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_param_table_and_row_descriptors() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&128u32.to_le_bytes()); // strings_offset
        buf.extend_from_slice(&72u16.to_le_bytes()); // short_data_offset
        buf.extend_from_slice(&0u16.to_le_bytes()); // unk06
        buf.extend_from_slice(&1u16.to_le_bytes()); // paramdef_data_version
        buf.extend_from_slice(&2u16.to_le_bytes()); // row_count
        let mut ptype = [0u8; 32];
        ptype[..15].copy_from_slice(b"WEAPON_PARAM_ST");
        buf.extend_from_slice(&ptype);
        buf.extend_from_slice(&[0, 0x03, 0x05, 0x01]); // endian, 2d, 2e, paramdef_fmt

        // Row 0
        buf.extend_from_slice(&1000u32.to_le_bytes());
        buf.extend_from_slice(&72u32.to_le_bytes());
        buf.extend_from_slice(&128u32.to_le_bytes());
        // Row 1
        buf.extend_from_slice(&1010u32.to_le_bytes());
        buf.extend_from_slice(&104u32.to_le_bytes());
        buf.extend_from_slice(&140u32.to_le_bytes());

        let table = ParamTable::parse(&buf).unwrap();
        assert_eq!(table.param_type, "WEAPON_PARAM_ST");
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].id, 1000);
        assert_eq!(table.rows[1].id, 1010);
    }
}
