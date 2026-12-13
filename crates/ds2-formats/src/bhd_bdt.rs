//! Clean-room parser for `BHD5` archive headers and `BDF4` (`BDT`) data containers.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Parsed header of an unencrypted `BHD5` archive index (`.bhd`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bhd5Header {
    pub big_endian: bool,
    pub version: u32,
    pub file_size: u32,
    pub bucket_count: u32,
    pub buckets_offset: u32,
}

impl Bhd5Header {
    /// Parses a `BHD5` header, detecting un-decrypted retail RSA headers cleanly.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        let magic = cursor.read_array::<4>("BHD5 magic")?;
        if magic != *b"BHD5" {
            // Retail SotFS .bhd files are RSA-encrypted until decrypted with user-supplied keys.
            if data.len() >= 256 && magic.iter().any(|&b| !b.is_ascii_graphic()) {
                return Err(FormatError::EncryptedPayload { format: "BHD5" });
            }
            return Err(FormatError::InvalidMagic {
                format: "BHD5",
                expected: *b"BHD5",
                found: magic,
            });
        }

        let endian_flag = cursor.read_u8("BHD5 endian")?;
        let big_endian = endian_flag != 0;
        let _pad = cursor.read_bytes(3, "BHD5 header padding")?;
        let version = cursor.read_u32_le("BHD5 version")?;
        let file_size = cursor.read_u32_le("BHD5 file_size")?;
        let bucket_count = cursor.read_u32_le("BHD5 bucket_count")?;
        let buckets_offset = cursor.read_u32_le("BHD5 buckets_offset")?;

        Ok(Self {
            big_endian,
            version,
            file_size,
            bucket_count,
            buckets_offset,
        })
    }
}

/// Reader over an in-memory `BDF4` (`.bdt`) binary data archive.
#[derive(Debug, Clone)]
pub struct BdtReader<'a> {
    data: &'a [u8],
    version: String,
}

impl<'a> BdtReader<'a> {
    /// Validates the `BDF4` container header and constructs a [`BdtReader`].
    pub fn parse(data: &'a [u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic("BDF4", *b"BDF4")?;
        let _flags = cursor.read_bytes(12, "BDF4 flags")?;
        let _header_size = cursor.read_u64_le("BDF4 header_size")?;
        let raw_version = cursor.read_array::<8>("BDF4 version")?;
        let version_end = raw_version.iter().position(|&b| b == 0).unwrap_or(8);
        let version = std::str::from_utf8(&raw_version[..version_end])
            .map_err(|_| FormatError::InvalidEncoding { format: "BDF4" })?
            .to_owned();

        Ok(Self { data, version })
    }

    /// Returns the embedded binder version string (e.g., `"07D7R6"`).
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Slices a bounds-checked payload range from the BDT container.
    pub fn slice_range(&self, offset: u64, size: u64) -> Result<&'a [u8], FormatError> {
        let start = usize::try_from(offset).map_err(|_| FormatError::UnexpectedEof {
            context: "BDF4 slice offset",
            offset: usize::MAX,
            needed: 1,
        })?;
        let len = usize::try_from(size).map_err(|_| FormatError::UnexpectedEof {
            context: "BDF4 slice size",
            offset: start,
            needed: usize::MAX,
        })?;
        let end = start.checked_add(len).ok_or(FormatError::UnexpectedEof {
            context: "BDF4 slice end",
            offset: start,
            needed: len,
        })?;
        if end > self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context: "BDF4 payload",
                offset: start,
                needed: len,
            });
        }
        Ok(&self.data[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_bhd5_and_bdt_headers() {
        let mut bhd = Vec::new();
        bhd.extend_from_slice(b"BHD5");
        bhd.extend_from_slice(&[0, 0, 0, 0]);
        bhd.extend_from_slice(&1u32.to_le_bytes());
        bhd.extend_from_slice(&64u32.to_le_bytes());
        bhd.extend_from_slice(&4u32.to_le_bytes());
        bhd.extend_from_slice(&24u32.to_le_bytes());

        let parsed = Bhd5Header::parse(&bhd).unwrap();
        assert!(!parsed.big_endian);
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.bucket_count, 4);

        let mut bdt = Vec::new();
        bdt.extend_from_slice(b"BDF4");
        bdt.extend_from_slice(&[0u8; 12]);
        bdt.extend_from_slice(&48u64.to_le_bytes());
        bdt.extend_from_slice(b"07D7R6\0\0");
        bdt.extend_from_slice(b"PAYLOAD");

        let reader = BdtReader::parse(&bdt).unwrap();
        assert_eq!(reader.version(), "07D7R6");
        assert_eq!(reader.slice_range(32, 7).unwrap(), b"PAYLOAD");
    }

    #[test]
    fn detects_encrypted_or_invalid_bhd5() {
        let encrypted = vec![0x9Au8; 256];
        assert_eq!(
            Bhd5Header::parse(&encrypted),
            Err(FormatError::EncryptedPayload { format: "BHD5" })
        );
        assert!(matches!(
            Bhd5Header::parse(b"NOPE"),
            Err(FormatError::InvalidMagic { format: "BHD5", .. })
        ));
    }
}
