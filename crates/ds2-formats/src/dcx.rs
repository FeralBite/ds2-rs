//! Clean-room parser and decompressor for FromSoftware `DCX` (`DFLT`/zlib and `ZSTD`) containers.

use std::borrow::Cow;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

const MAX_PREALLOC_BYTES: usize = 16 * 1024 * 1024;

/// Supported compression methods inside a `DCX` wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DcxCompression {
    /// Zlib / Deflate (`DFLT`).
    Dflt,
    /// Zstandard (`ZSTD`).
    Zstd,
}

/// Parsed big-endian `DCX\0` container header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DcxHeader {
    pub version: u32,
    pub dcs_offset: u32,
    pub dcp_offset: u32,
    pub uncompressed_size: u32,
    pub compressed_size: u32,
    pub compression: DcxCompression,
    pub payload_offset: usize,
}

impl DcxHeader {
    /// Parses a `DCX\0` header and validates the `DCS\0`, `DCP\0`, and `DCA\0` chunk bounds.
    ///
    /// All multi-byte integers in a `DCX` header are big-endian, even on PC.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(bytes);
        cursor.expect_magic("DCX", *b"DCX\0")?;

        let version = cursor.read_u32_be("DCX version")?;
        if version != 0x0001_0000 && version != 0x0001_1000 {
            return Err(FormatError::UnsupportedVersion {
                format: "DCX",
                version: format!("0x{version:08X}"),
            });
        }

        let dcs_offset = cursor.read_u32_be("DCX dcs_offset")?;
        let dcp_offset = cursor.read_u32_be("DCX dcp_offset")?;
        if dcs_offset < 0x18 || dcp_offset < dcs_offset.saturating_add(12) {
            return Err(FormatError::MalformedRecord {
                format: "DCX",
                detail: format!(
                    "invalid chunk offsets (dcs=0x{dcs_offset:X}, dcp=0x{dcp_offset:X})"
                ),
            });
        }

        cursor.seek(dcs_offset as usize, "DCX DCS offset")?;
        cursor.expect_magic("DCX", *b"DCS\0")?;
        let uncompressed_size = cursor.read_u32_be("DCX uncompressed_size")?;
        let compressed_size = cursor.read_u32_be("DCX compressed_size")?;

        cursor.seek(dcp_offset as usize, "DCX DCP offset")?;
        cursor.expect_magic("DCX", *b"DCP\0")?;
        let method = cursor.read_array::<4>("DCX method")?;
        let dcp_size = cursor.read_u32_be("DCX dcp_size")?;
        if dcp_size < 12 {
            return Err(FormatError::MalformedRecord {
                format: "DCX",
                detail: format!("invalid DCP block size {dcp_size}"),
            });
        }

        let compression = match &method {
            b"DFLT" => DcxCompression::Dflt,
            b"ZSTD" => DcxCompression::Zstd,
            _ => {
                return Err(FormatError::UnsupportedVersion {
                    format: "DCX",
                    version: String::from_utf8_lossy(&method).into_owned(),
                });
            }
        };

        let dca_offset = (dcp_offset as usize)
            .checked_add(dcp_size as usize)
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "DCX",
                detail: "DCA offset overflow".to_owned(),
            })?;

        cursor.seek(dca_offset, "DCX DCA offset")?;
        cursor.expect_magic("DCX", *b"DCA\0")?;
        let dca_size = cursor.read_u32_be("DCX dca_size")?;
        if dca_size < 8 {
            return Err(FormatError::MalformedRecord {
                format: "DCX",
                detail: format!("invalid DCA block size {dca_size}"),
            });
        }

        let payload_offset = dca_offset.checked_add(dca_size as usize).ok_or_else(|| {
            FormatError::MalformedRecord {
                format: "DCX",
                detail: "DCX payload offset overflow".to_owned(),
            }
        })?;

        let payload_end = payload_offset
            .checked_add(compressed_size as usize)
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "DCX",
                detail: "DCX payload end overflow".to_owned(),
            })?;
        if payload_end > bytes.len() {
            return Err(FormatError::UnexpectedEof {
                context: "DCX compressed payload",
                offset: bytes.len(),
                needed: payload_end - bytes.len(),
            });
        }

        Ok(Self {
            version,
            dcs_offset,
            dcp_offset,
            uncompressed_size,
            compressed_size,
            compression,
            payload_offset,
        })
    }
}

/// Returns `true` if `bytes` begins with the `DCX\0` container magic.
pub fn is_dcx(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[..4] == b"DCX\0"
}

/// Decompresses a `DFLT` (zlib-wrapped or raw deflate) payload stream.
pub(crate) fn decompress_dflt_stream(
    payload: &[u8],
    expected_size: Option<usize>,
) -> Result<Vec<u8>, FormatError> {
    let cap = expected_size.unwrap_or(0).min(MAX_PREALLOC_BYTES);
    let mut out = Vec::with_capacity(cap);

    let zlib_res = match expected_size {
        Some(exp) => ZlibDecoder::new(payload)
            .take((exp as u64).saturating_add(1))
            .read_to_end(&mut out),
        None => ZlibDecoder::new(payload).read_to_end(&mut out),
    };

    if let Err(zlib_err) = zlib_res {
        out.clear();
        let deflate_res = match expected_size {
            Some(exp) => DeflateDecoder::new(payload)
                .take((exp as u64).saturating_add(1))
                .read_to_end(&mut out),
            None => DeflateDecoder::new(payload).read_to_end(&mut out),
        };
        if let Err(deflate_err) = deflate_res {
            return Err(FormatError::DecompressionFailed {
                format: "DCX",
                detail: format!("zlib failed ({zlib_err}); raw deflate failed ({deflate_err})"),
            });
        }
    }

    if let Some(exp) = expected_size
        && out.len() != exp
    {
        return Err(FormatError::MalformedRecord {
            format: "DCX",
            detail: format!(
                "decompressed size {} did not match expected {exp}",
                out.len()
            ),
        });
    }

    Ok(out)
}

/// Parses and decompresses a `DCX\0` container (`DFLT`/zlib or `ZSTD`).
pub fn decompress_dcx(bytes: &[u8]) -> Result<Vec<u8>, FormatError> {
    let hdr = DcxHeader::parse(bytes)?;
    let payload_end = hdr.payload_offset + hdr.compressed_size as usize;
    let payload = &bytes[hdr.payload_offset..payload_end];
    let expected = hdr.uncompressed_size as usize;

    match hdr.compression {
        DcxCompression::Dflt => decompress_dflt_stream(payload, Some(expected)),
        DcxCompression::Zstd => {
            let mut dec = ruzstd::decoding::StreamingDecoder::new(payload).map_err(|e| {
                FormatError::DecompressionFailed {
                    format: "DCX",
                    detail: e.to_string(),
                }
            })?;
            let mut out = Vec::with_capacity(expected.min(MAX_PREALLOC_BYTES));
            (&mut dec)
                .take((expected as u64).saturating_add(1))
                .read_to_end(&mut out)
                .map_err(|e| FormatError::DecompressionFailed {
                    format: "DCX",
                    detail: e.to_string(),
                })?;
            if out.len() != expected {
                return Err(FormatError::MalformedRecord {
                    format: "DCX",
                    detail: format!(
                        "ZSTD decompressed size {} did not match expected {expected}",
                        out.len()
                    ),
                });
            }
            Ok(out)
        }
    }
}

/// Decompresses `bytes` when prefixed with `DCX\0`, or borrows `bytes` zero-copy otherwise.
pub fn decompress_if_dcx(bytes: &[u8]) -> Result<Cow<'_, [u8]>, FormatError> {
    if !is_dcx(bytes) {
        return Ok(Cow::Borrowed(bytes));
    }
    decompress_dcx(bytes).map(Cow::Owned)
}

/// Clean-room encoder wrapping `uncompressed` in a `DCX\0` (`DFLT`/zlib) container for tests.
pub fn encode_dcx_dflt(uncompressed: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(uncompressed)
        .expect("in-memory zlib write cannot fail");
    let compressed = encoder.finish().expect("in-memory zlib finish cannot fail");
    encode_dcx_with_payload(*b"DFLT", uncompressed.len() as u32, &compressed)
}

/// Clean-room encoder wrapping `uncompressed` in a `DCX\0` (`ZSTD`) container for tests.
pub fn encode_dcx_zstd(uncompressed: &[u8]) -> Vec<u8> {
    let compressed = ruzstd::encoding::compress_to_vec(
        uncompressed,
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    encode_dcx_with_payload(*b"ZSTD", uncompressed.len() as u32, &compressed)
}

fn encode_dcx_with_payload(method: [u8; 4], uncompressed_size: u32, compressed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(0x4C + compressed.len());
    out.extend_from_slice(b"DCX\0");
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&0x18u32.to_be_bytes()); // dcs_offset
    out.extend_from_slice(&0x24u32.to_be_bytes()); // dcp_offset
    out.extend_from_slice(&0x24u32.to_be_bytes()); // unk10
    out.extend_from_slice(&0x2Cu32.to_be_bytes()); // unk14

    // DCS chunk at 0x18
    out.extend_from_slice(b"DCS\0");
    out.extend_from_slice(&uncompressed_size.to_be_bytes());
    out.extend_from_slice(&(compressed.len() as u32).to_be_bytes());

    // DCP chunk at 0x24 (size = 0x20 = 32 bytes -> DCA at 0x44)
    out.extend_from_slice(b"DCP\0");
    out.extend_from_slice(&method);
    out.extend_from_slice(&0x20u32.to_be_bytes()); // dcp_size
    out.extend_from_slice(&0x0900_0000u32.to_be_bytes()); // compression level / flags
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0x0001_0100u32.to_be_bytes());

    // DCA chunk at 0x44 (size = 8 bytes -> payload at 0x4C)
    out.extend_from_slice(b"DCA\0");
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(compressed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_dflt_and_zstd_dcx_containers() {
        let payload =
            b"Dark Souls II: Scholar of the First Sin clean-room DCX test payload!".repeat(16);

        let dflt_dcx = encode_dcx_dflt(&payload);
        assert!(is_dcx(&dflt_dcx));
        let hdr = DcxHeader::parse(&dflt_dcx).unwrap();
        assert_eq!(hdr.compression, DcxCompression::Dflt);
        assert_eq!(hdr.uncompressed_size as usize, payload.len());
        assert_eq!(hdr.payload_offset, 0x4C);
        assert_eq!(decompress_dcx(&dflt_dcx).unwrap(), payload);

        let zstd_dcx = encode_dcx_zstd(&payload);
        assert!(is_dcx(&zstd_dcx));
        let zstd_hdr = DcxHeader::parse(&zstd_dcx).unwrap();
        assert_eq!(zstd_hdr.compression, DcxCompression::Zstd);
        assert_eq!(decompress_dcx(&zstd_dcx).unwrap(), payload);
    }

    #[test]
    fn decompress_if_dcx_borrows_raw_and_owns_compressed() {
        let raw = b"BND4_RAW_PAYLOAD";
        let borrowed = decompress_if_dcx(raw).unwrap();
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(&*borrowed, raw);

        let compressed = encode_dcx_dflt(raw);
        let owned = decompress_if_dcx(&compressed).unwrap();
        assert!(matches!(owned, Cow::Owned(_)));
        assert_eq!(&*owned, raw);
    }

    #[test]
    fn rejects_corrupt_or_truncated_dcx_cleanly() {
        let raw = b"Drangleic";
        let valid = encode_dcx_dflt(raw);

        assert!(matches!(
            DcxHeader::parse(&valid[..valid.len() - 2]),
            Err(FormatError::UnexpectedEof { .. })
        ));

        let mut bad_method = valid.clone();
        bad_method[0x28..0x2C].copy_from_slice(b"KRAK");
        assert!(matches!(
            DcxHeader::parse(&bad_method),
            Err(FormatError::UnsupportedVersion { format: "DCX", .. })
        ));

        let mut bad_payload = valid;
        let last = bad_payload.len() - 1;
        bad_payload[last] ^= 0xFF;
        assert!(matches!(
            decompress_dcx(&bad_payload),
            Err(FormatError::DecompressionFailed { format: "DCX", .. })
        ));
    }
}
