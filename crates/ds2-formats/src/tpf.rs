//! Clean-room parser for `TPF` texture package headers.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Parsed header of a `TPF` texture package (`.tpf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TpfHeader {
    pub data_size: u32,
    pub texture_count: u32,
    pub platform: u8,
    pub flags: u8,
    pub encoding: u8,
}

impl TpfHeader {
    /// Parses a 16-byte `TPF\0` package header.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic("TPF", *b"TPF\0")?;
        let data_size = cursor.read_u32_le("TPF data_size")?;
        let texture_count = cursor.read_u32_le("TPF texture_count")?;
        let platform = cursor.read_u8("TPF platform")?;
        let flags = cursor.read_u8("TPF flags")?;
        let encoding = cursor.read_u8("TPF encoding")?;
        let _pad = cursor.read_u8("TPF padding")?;

        Ok(Self {
            data_size,
            texture_count,
            platform,
            flags,
            encoding,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tpf_header_and_rejects_bad_magic() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TPF\0");
        buf.extend_from_slice(&4096u32.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&[0x00, 0x03, 0x01, 0x00]);

        let hdr = TpfHeader::parse(&buf).unwrap();
        assert_eq!(hdr.data_size, 4096);
        assert_eq!(hdr.texture_count, 3);
        assert_eq!(hdr.flags, 0x03);
        assert_eq!(hdr.encoding, 0x01);

        assert!(matches!(
            TpfHeader::parse(b"BAD\x00123456789012"),
            Err(FormatError::InvalidMagic { format: "TPF", .. })
        ));
    }
}
