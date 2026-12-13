//! Clean-room parser for `FLVER` 3D mesh/skeleton container headers.

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Parsed header of a `FLVER` 3D model (`.flv` / `.flver`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FlverHeader {
    pub big_endian: bool,
    pub version: u32,
    pub data_offset: u32,
    pub data_size: u32,
    pub dummy_count: i32,
    pub material_count: i32,
    pub bone_count: i32,
    pub mesh_count: i32,
    pub vertex_buffer_count: i32,
    pub bounding_min: Vec3,
    pub bounding_max: Vec3,
}

impl FlverHeader {
    /// Parses a little-endian `FLVER\0` header (e.g., version `0x20014` for SotFS).
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        let magic = cursor.read_array::<6>("FLVER magic")?;
        if &magic != b"FLVER\0" {
            return Err(FormatError::InvalidMagic {
                format: "FLVER",
                expected: *b"FLVE",
                found: [magic[0], magic[1], magic[2], magic[3]],
            });
        }

        let endian = cursor.read_array::<2>("FLVER endianness")?;
        let big_endian = match &endian {
            b"L\0" => false,
            b"B\0" => true,
            _ => {
                return Err(FormatError::MalformedRecord {
                    format: "FLVER",
                    detail: format!("unexpected endian marker: {endian:?}"),
                });
            }
        };
        if big_endian {
            return Err(FormatError::UnsupportedVersion {
                format: "FLVER",
                version: "big-endian FLVER not yet supported".to_owned(),
            });
        }

        let version = cursor.read_u32_le("FLVER version")?;
        let data_offset = cursor.read_u32_le("FLVER data_offset")?;
        let data_size = cursor.read_u32_le("FLVER data_size")?;
        let dummy_count = cursor.read_i32_le("FLVER dummy_count")?;
        let material_count = cursor.read_i32_le("FLVER material_count")?;
        let bone_count = cursor.read_i32_le("FLVER bone_count")?;
        let mesh_count = cursor.read_i32_le("FLVER mesh_count")?;
        let vertex_buffer_count = cursor.read_i32_le("FLVER vertex_buffer_count")?;

        let min_x = cursor.read_f32_le("FLVER bounding_min.x")?;
        let min_y = cursor.read_f32_le("FLVER bounding_min.y")?;
        let min_z = cursor.read_f32_le("FLVER bounding_min.z")?;
        let max_x = cursor.read_f32_le("FLVER bounding_max.x")?;
        let max_y = cursor.read_f32_le("FLVER bounding_max.y")?;
        let max_z = cursor.read_f32_le("FLVER bounding_max.z")?;

        Ok(Self {
            big_endian,
            version,
            data_offset,
            data_size,
            dummy_count,
            material_count,
            bone_count,
            mesh_count,
            vertex_buffer_count,
            bounding_min: Vec3::new(min_x, min_y, min_z),
            bounding_max: Vec3::new(max_x, max_y, max_z),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flver_header() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"FLVER\0");
        buf.extend_from_slice(b"L\0");
        buf.extend_from_slice(&0x20014u32.to_le_bytes());
        buf.extend_from_slice(&1024u32.to_le_bytes());
        buf.extend_from_slice(&8192u32.to_le_bytes());
        buf.extend_from_slice(&4i32.to_le_bytes()); // dummy
        buf.extend_from_slice(&2i32.to_le_bytes()); // material
        buf.extend_from_slice(&36i32.to_le_bytes()); // bone
        buf.extend_from_slice(&3i32.to_le_bytes()); // mesh
        buf.extend_from_slice(&3i32.to_le_bytes()); // vb
        for f in [-1.0f32, 0.0, -1.0, 1.0, 2.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }

        let hdr = FlverHeader::parse(&buf).unwrap();
        assert_eq!(hdr.version, 0x20014);
        assert_eq!(hdr.bone_count, 36);
        assert_eq!(hdr.bounding_min, Vec3::new(-1.0, 0.0, -1.0));
        assert_eq!(hdr.bounding_max, Vec3::new(1.0, 2.0, 1.0));
    }
}
