//! Clean-room parser for `BND4` archive binder headers.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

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

impl Bnd4Header {
    /// Parses a 64-byte `BND4` header from `data`.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic("BND4", *b"BND4")?;
        let _unk04 = cursor.read_u8("BND4 unk04")?;
        let _unk05 = cursor.read_u8("BND4 unk05")?;
        let _unk06 = cursor.read_u8("BND4 unk06")?;
        let _unk07 = cursor.read_u8("BND4 unk07")?;
        let _big_endian_flag = cursor.read_u8("BND4 endian")?;
        let _unk09 = cursor.read_bytes(3, "BND4 header padding")?;
        let file_count = cursor.read_i32_le("BND4 file_count")?;
        if file_count < 0 {
            return Err(FormatError::MalformedRecord {
                format: "BND4",
                detail: format!("negative file count: {file_count}"),
            });
        }
        let _header_size = cursor.read_u64_le("BND4 header_size")?;
        let raw_version = cursor.read_array::<8>("BND4 version")?;
        let version_end = raw_version.iter().position(|&b| b == 0).unwrap_or(8);
        let version = std::str::from_utf8(&raw_version[..version_end])
            .map_err(|_| FormatError::InvalidEncoding { format: "BND4" })?
            .to_owned();

        let entry_header_size = cursor.read_u64_le("BND4 entry_header_size")?;
        let data_offset = cursor.read_u64_le("BND4 data_offset")?;
        let unicode = cursor.read_u8("BND4 unicode")? != 0;
        let format_flags = Bnd4FormatFlags::from_bits_retain(cursor.read_u8("BND4 format_flags")?);
        let _extended = cursor.read_bytes(14, "BND4 extended")?;

        Ok(Self {
            file_count,
            version,
            entry_header_size,
            data_offset,
            unicode,
            format_flags,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
