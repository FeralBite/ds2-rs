//! Clean-room parser for `TPF` texture packages and embedded DDS payloads.

use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::dds::DdsImage;
use crate::flver::normalized_texture_stem;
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

/// Single texture entry extracted from a [`TpfPackage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpfTextureEntry {
    pub name: String,
    pub format: u8,
    pub texture_type: u8,
    pub mip_count: u8,
    pub flags: u8,
    pub dds_bytes: Vec<u8>,
}

impl TpfTextureEntry {
    /// Parses the embedded DDS header and mip levels from `dds_bytes`.
    pub fn parse_dds(&self) -> Result<DdsImage, FormatError> {
        DdsImage::parse(&self.dds_bytes)
    }
}

/// Parsed `TPF` texture package containing named DDS entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpfPackage {
    pub header: TpfHeader,
    pub entries: Vec<TpfTextureEntry>,
}

impl TpfPackage {
    /// Parses a `TPF` (or `.tpf.dcx`) container into named texture entries.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        let header = TpfHeader::parse(&data)?;
        if header.platform != 0 {
            return Err(FormatError::UnsupportedVersion {
                format: "TPF",
                version: format!("unsupported TPF platform {}", header.platform),
            });
        }

        let count = header.texture_count as usize;
        let mut cursor = BinaryCursor::new(&data);
        cursor.seek(16, "TPF entry table")?;

        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let data_offset = cursor.read_u32_le("TPF entry data_offset")? as usize;
            let data_size = cursor.read_u32_le("TPF entry data_size")? as usize;
            let format = cursor.read_u8("TPF entry format")?;
            let texture_type = cursor.read_u8("TPF entry texture_type")?;
            let mip_count = cursor.read_u8("TPF entry mip_count")?;
            let flags = cursor.read_u8("TPF entry flags")?;
            let name_offset = cursor.read_u32_le("TPF entry name_offset")? as usize;
            let _float_struct_offset = cursor.read_u32_le("TPF entry float_struct_offset")?;

            let data_end =
                data_offset
                    .checked_add(data_size)
                    .ok_or(FormatError::UnexpectedEof {
                        context: "TPF entry DDS payload",
                        offset: data_offset,
                        needed: data_size,
                    })?;
            if data_end > data.len() {
                return Err(FormatError::UnexpectedEof {
                    context: "TPF entry DDS payload",
                    offset: data.len(),
                    needed: data_end - data.len(),
                });
            }

            let name = if header.encoding == 1 {
                cursor.read_utf16le_at(name_offset, "TPF entry name")?
            } else {
                cursor.read_cstring_at(name_offset, "TPF entry name")?
            };

            entries.push(TpfTextureEntry {
                name,
                format,
                texture_type,
                mip_count,
                flags,
                dds_bytes: data[data_offset..data_end].to_vec(),
            });
        }

        Ok(Self { header, entries })
    }

    /// Finds a unique entry using the same path and stem rules as FLVER slots.
    pub fn find_entry(&self, stem: &str) -> Option<&TpfTextureEntry> {
        let stem = normalized_texture_stem(stem)?;
        let mut matches = self
            .entries
            .iter()
            .filter(|entry| normalized_texture_stem(&entry.name).as_ref() == Some(&stem));
        let entry = matches.next()?;
        matches.next().is_none().then_some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dcx::encode_dcx_dflt;
    use crate::dds::{DdsPixelFormat, build_test_dds};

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

    #[test]
    fn parses_tpf_package_and_extracts_dds_entry() {
        let bc1_payload = [0xFFu8; 8];
        let dds = build_test_dds(4, 4, b"DXT1", None, &bc1_payload);
        let name = b"m10_04_rock_02_d\0";

        let name_offset = 16 + 20;
        let data_offset = name_offset + name.len();

        let mut tpf = Vec::new();
        tpf.extend_from_slice(b"TPF\0");
        tpf.extend_from_slice(&(dds.len() as u32).to_le_bytes());
        tpf.extend_from_slice(&1u32.to_le_bytes());
        tpf.extend_from_slice(&[0x00, 0x03, 0x02, 0x00]); // platform=0, flags=3, encoding=2

        tpf.extend_from_slice(&(data_offset as u32).to_le_bytes());
        tpf.extend_from_slice(&(dds.len() as u32).to_le_bytes());
        tpf.extend_from_slice(&[0x00, 0x00, 0x01, 0x00]);
        tpf.extend_from_slice(&(name_offset as u32).to_le_bytes());
        tpf.extend_from_slice(&0u32.to_le_bytes());

        tpf.extend_from_slice(name);
        tpf.extend_from_slice(&dds);

        let wrapped = encode_dcx_dflt(&tpf);
        let mut pkg = TpfPackage::parse(&wrapped).unwrap();
        assert_eq!(pkg.entries.len(), 1);
        let entry = pkg.find_entry("M10_04_ROCK_02_D").unwrap();
        let parsed_dds = entry.parse_dds().unwrap();
        assert_eq!(parsed_dds.width, 4);
        assert_eq!(parsed_dds.height, 4);
        assert_eq!(
            parsed_dds.format,
            DdsPixelFormat::Bc1RgbaUnorm { srgb: false }
        );
        assert_eq!(parsed_dds.mips[0].data, bc1_payload);

        pkg.entries[0].name = r"props\Shelf.01_D.DDS".into();
        assert!(pkg.find_entry("shelf.01_d").is_some());
        assert!(pkg.find_entry("props/SHELF.01_d.tga").is_some());
        assert!(pkg.find_entry("shelf").is_none());
        let mut duplicate = pkg.entries[0].clone();
        duplicate.name = "shelf.01_d".into();
        pkg.entries.push(duplicate);
        assert!(pkg.find_entry("shelf.01_d").is_none());
    }
}
