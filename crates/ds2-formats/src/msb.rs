//! Clean-room lightweight reader for 64-bit SotFS Map Studio Binary (`.msb`) files.

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

/// Model entry type in `MODEL_PARAM_ST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MsbModelType {
    MapPiece,
    Object,
    Enemy,
    Player,
    Collision,
    Navmesh,
    Other(u16),
}

impl MsbModelType {
    fn from_raw(raw: u16) -> Self {
        match raw {
            0 => Self::MapPiece,
            1 => Self::Object,
            2 => Self::Enemy,
            3 => Self::Collision,
            4 => Self::Navmesh,
            other => Self::Other(other),
        }
    }
}

/// Model declaration from `MODEL_PARAM_ST`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsbModelEntry {
    pub name: String,
    pub model_type: MsbModelType,
    pub type_index: u16,
}

/// Static `MapPiece` placement from `PARTS_PARAM_ST` (`part_type == 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsbMapPiecePart {
    pub name: String,
    pub type_index: u16,
    pub model_index: u32,
    pub model_name: String,
    pub translation: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl MsbMapPiecePart {
    /// Computes the local-to-world matrix in Left-Handed Y-Up space.
    pub fn world_matrix(&self) -> Mat4 {
        let rx = self.rotation_deg.x.to_radians();
        let ry = self.rotation_deg.y.to_radians();
        let rz = self.rotation_deg.z.to_radians();
        // Column vectors apply X first, then Z, then Y (verified against baked HKX).
        let rot = Quat::from_euler(EulerRot::YZX, ry, rz, rx);
        Mat4::from_scale_rotation_translation(self.scale, rot, self.translation)
    }
}

/// Static `Object` placement from `PARTS_PARAM_ST` (`part_type == 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsbObjectPart {
    /// Join key into the map's MapObjectInstanceParam (object type data +0).
    #[serde(default)]
    pub instance_id: u32,
    pub name: String,
    pub type_index: u16,
    pub model_index: u32,
    pub model_name: String,
    pub translation: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl MsbObjectPart {
    /// Computes the local-to-world matrix in Left-Handed Y-Up space.
    pub fn world_matrix(&self) -> Mat4 {
        let rx = self.rotation_deg.x.to_radians();
        let ry = self.rotation_deg.y.to_radians();
        let rz = self.rotation_deg.z.to_radians();
        let rot = Quat::from_euler(EulerRot::YXZ, ry, rx, rz);
        Mat4::from_scale_rotation_translation(self.scale, rot, self.translation)
    }
}

/// Static `Collision` placement from `PARTS_PARAM_ST` (`part_type == 3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsbCollisionPart {
    pub name: String,
    pub type_index: u16,
    pub model_index: u32,
    pub model_name: String,
    pub translation: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl MsbCollisionPart {
    /// Computes the local-to-world matrix in Left-Handed Y-Up space (1:1 with `FLVER` space).
    pub fn world_matrix(&self) -> Mat4 {
        let rx = self.rotation_deg.x.to_radians();
        let ry = self.rotation_deg.y.to_radians();
        let rz = self.rotation_deg.z.to_radians();
        let rot = Quat::from_euler(EulerRot::YXZ, ry, rx, rz);
        Mat4::from_scale_rotation_translation(self.scale, rot, self.translation)
    }

    /// Returns `true` for `h99_*` killplanes/triggers that should be excluded from walkable ground.
    pub fn is_killplane_or_trigger(&self) -> bool {
        self.model_name.to_ascii_lowercase().starts_with("h99")
            || self.name.to_ascii_lowercase().starts_with("h99")
    }
}

/// Parsed `.msb` map placement data (`MODEL_PARAM_ST` and `PARTS_PARAM_ST` entries).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MsbFile {
    pub models: Vec<MsbModelEntry>,
    pub map_pieces: Vec<MsbMapPiecePart>,
    pub objects: Vec<MsbObjectPart>,
    pub collisions: Vec<MsbCollisionPart>,
    pub connect_collisions: Vec<MsbCollisionPart>,
}

impl MsbFile {
    /// Parses a 64-bit SotFS `.msb` (or `.msb.dcx`) file.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        let mut cursor = BinaryCursor::new(&data);
        cursor.expect_magic("MSB", *b"MSB ")?;
        let _unk04 = cursor.read_i32_le("MSB unk04")?;
        let header_size = cursor.read_u32_le("MSB header_size")? as usize;
        let big_endian = cursor.read_u8("MSB big_endian")? != 0;
        let _bit_big_endian = cursor.read_u8("MSB bit_big_endian")?;
        let unicode = cursor.read_u8("MSB unicode")? != 0;
        let is_64bit_offset = cursor.read_u8("MSB is_64bit_offset")? != 0;

        if big_endian || !is_64bit_offset {
            return Err(FormatError::UnsupportedVersion {
                format: "MSB",
                version: format!("big_endian={big_endian}, 64bit={is_64bit_offset}"),
            });
        }

        let mut models = Vec::new();
        let mut map_pieces = Vec::new();
        let mut objects = Vec::new();
        let mut collisions = Vec::new();
        let mut connect_collisions = Vec::new();
        let mut section_offset = header_size.max(0x10);

        while section_offset != 0 {
            cursor.seek(section_offset, "MSB section header")?;
            let _version = cursor.read_u32_le("MSB section version")?;
            let offset_count = cursor.read_u32_le("MSB section offset_count")? as usize;
            let name_offset = cursor.read_u64_le("MSB section name_offset")? as usize;

            if offset_count == 0 {
                return Err(FormatError::MalformedRecord {
                    format: "MSB",
                    detail: format!("section at 0x{section_offset:X} has zero offset_count"),
                });
            }

            let entry_count = offset_count - 1;
            let mut entry_offsets = Vec::with_capacity(entry_count);
            for _ in 0..entry_count {
                entry_offsets.push(cursor.read_u64_le("MSB entry offset")? as usize);
            }
            let next_section_offset = cursor.read_u64_le("MSB next_section_offset")? as usize;

            let section_name = read_msb_string(&cursor, name_offset, unicode)?;
            match section_name.as_str() {
                "MODEL_PARAM_ST" => {
                    for eo in entry_offsets {
                        cursor.seek(eo, "MSB model entry")?;
                        let rel_name_off = cursor.read_u64_le("MSB model name_offset")? as usize;
                        let model_type =
                            MsbModelType::from_raw(cursor.read_u16_le("MSB model type")?);
                        let type_index = cursor.read_u16_le("MSB model type_index")?;
                        let name = read_msb_string(&cursor, eo + rel_name_off, unicode)?;
                        models.push(MsbModelEntry {
                            name,
                            model_type,
                            type_index,
                        });
                    }
                }
                "PARTS_PARAM_ST" => {
                    for eo in entry_offsets {
                        cursor.seek(eo, "MSB part entry")?;
                        let rel_name_off = cursor.read_u64_le("MSB part name_offset")? as usize;
                        let part_type = cursor.read_u16_le("MSB part type")?;
                        let type_index = cursor.read_u16_le("MSB part type_index")?;
                        let model_index = cursor.read_u32_le("MSB part model_index")?;
                        let tx = cursor.read_f32_le("MSB part tx")?;
                        let ty = cursor.read_f32_le("MSB part ty")?;
                        let tz = cursor.read_f32_le("MSB part tz")?;
                        let rx = cursor.read_f32_le("MSB part rx")?;
                        let ry = cursor.read_f32_le("MSB part ry")?;
                        let rz = cursor.read_f32_le("MSB part rz")?;
                        let sx = cursor.read_f32_le("MSB part sx")?;
                        let sy = cursor.read_f32_le("MSB part sy")?;
                        let sz = cursor.read_f32_le("MSB part sz")?;

                        if part_type == 0 {
                            let name = read_msb_string(&cursor, eo + rel_name_off, unicode)?;
                            let model_name = models
                                .get(model_index as usize)
                                .map(|m| m.name.clone())
                                .unwrap_or_default();
                            map_pieces.push(MsbMapPiecePart {
                                name,
                                type_index,
                                model_index,
                                model_name,
                                translation: Vec3::new(tx, ty, tz),
                                rotation_deg: Vec3::new(rx, ry, rz),
                                scale: Vec3::new(sx, sy, sz),
                            });
                        } else if part_type == 1 {
                            let name = read_msb_string(&cursor, eo + rel_name_off, unicode)?;
                            let model_name = models
                                .get(model_index as usize)
                                .map(|m| m.name.clone())
                                .unwrap_or_default();
                            cursor.seek(eo + 0x70, "MSB object type data pointer")?;
                            let offset = cursor.read_u64_le("MSB object type data")? as usize;
                            let instance_id = if offset == 0 {
                                0
                            } else {
                                cursor.seek(eo.saturating_add(offset), "MSB object type data")?;
                                cursor.read_u32_le("MSB object instance ID")?
                            };
                            objects.push(MsbObjectPart {
                                instance_id,
                                name,
                                type_index,
                                model_index,
                                model_name,
                                translation: Vec3::new(tx, ty, tz),
                                rotation_deg: Vec3::new(rx, ry, rz),
                                scale: Vec3::new(sx, sy, sz),
                            });
                        } else if part_type == 3 {
                            let name = read_msb_string(&cursor, eo + rel_name_off, unicode)?;
                            let model_name = models
                                .get(model_index as usize)
                                .map(|m| m.name.clone())
                                .unwrap_or_default();
                            collisions.push(MsbCollisionPart {
                                name,
                                type_index,
                                model_index,
                                model_name,
                                translation: Vec3::new(tx, ty, tz),
                                rotation_deg: Vec3::new(rx, ry, rz),
                                scale: Vec3::new(sx, sy, sz),
                            });
                        } else if part_type == 5 {
                            let name = read_msb_string(&cursor, eo + rel_name_off, unicode)?;
                            let model_name = models
                                .get(model_index as usize)
                                .map(|m| m.name.clone())
                                .unwrap_or_default();
                            connect_collisions.push(MsbCollisionPart {
                                name,
                                type_index,
                                model_index,
                                model_name,
                                translation: Vec3::new(tx, ty, tz),
                                rotation_deg: Vec3::new(rx, ry, rz),
                                scale: Vec3::new(sx, sy, sz),
                            });
                        }
                    }
                }
                _ => {}
            }

            section_offset = next_section_offset;
        }

        Ok(Self {
            models,
            map_pieces,
            objects,
            collisions,
            connect_collisions,
        })
    }
}

fn read_msb_string(
    cursor: &BinaryCursor<'_>,
    offset: usize,
    unicode: bool,
) -> Result<String, FormatError> {
    if unicode {
        cursor.read_utf16le_at(offset, "MSB string")
    } else {
        cursor.read_cstring_at(offset, "MSB string")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_piece_rotates_x_then_z_then_y() {
        let part = MsbMapPiecePart {
            name: "m0100_0004".into(),
            model_name: "m0100".into(),
            type_index: 0,
            model_index: 0,
            translation: Vec3::new(4., 5., 6.),
            rotation_deg: Vec3::splat(90.),
            scale: Vec3::splat(2.),
        };
        let point = part.world_matrix().transform_point3(Vec3::Y);
        assert!(point.abs_diff_eq(part.translation + 2. * Vec3::X, 1e-5));
    }

    fn push_utf16_le(buf: &mut Vec<u8>, s: &str) -> usize {
        let off = buf.len();
        for u in s.encode_utf16() {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        off
    }

    #[test]
    fn parses_synthetic_msb_models_and_map_pieces() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"MSB ");
        buf.extend_from_slice(&1i32.to_le_bytes());
        buf.extend_from_slice(&0x10u32.to_le_bytes());
        buf.extend_from_slice(&[0, 0, 1, 0xFF]); // le, bit_le, unicode, 64bit

        // Section 1: MODEL_PARAM_ST @ 0x10 (1 entry -> offset_count = 2)
        let sec1_off = buf.len();
        buf.resize(sec1_off + 32, 0);
        // Section 2: PARTS_PARAM_ST (2 entries: 1 MapPiece + 1 Object -> offset_count = 3)
        let sec2_off = buf.len();
        buf.resize(sec2_off + 40, 0);

        let sec1_name_off = push_utf16_le(&mut buf, "MODEL_PARAM_ST");
        let sec2_name_off = push_utf16_le(&mut buf, "PARTS_PARAM_ST");

        // Model[0] @ model0_off
        let model0_off = buf.len();
        buf.extend_from_slice(&16u64.to_le_bytes()); // rel_name_offset = 16
        buf.extend_from_slice(&0u16.to_le_bytes()); // MapPiece
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        push_utf16_le(&mut buf, "m0000");

        // Part[0] (MapPiece)
        let part0_off = buf.len();
        buf.extend_from_slice(&52u64.to_le_bytes()); // rel_name_offset = 52
        buf.extend_from_slice(&0u16.to_le_bytes()); // part_type = 0 (MapPiece)
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // model_index = 0
        for f in [10.0f32, 2.0, -5.0, 0.0, 90.0, 0.0, 1.0, 2.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        push_utf16_le(&mut buf, "m0000_0000");

        // Part[1] (Object, should be skipped by map_pieces)
        let part1_off = buf.len();
        buf.extend_from_slice(&128u64.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // part_type = 1 (Object)
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        for f in [0.0f32; 9] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.resize(part1_off + 0x70, 0);
        buf.extend_from_slice(&160u64.to_le_bytes());
        buf.resize(part1_off + 128, 0);
        push_utf16_le(&mut buf, "o00_0100_0000");
        buf.resize(part1_off + 160, 0);
        buf.extend_from_slice(&123456u32.to_le_bytes());

        // Patch section 1 header
        buf[sec1_off..sec1_off + 4].copy_from_slice(&5u32.to_le_bytes());
        buf[sec1_off + 4..sec1_off + 8].copy_from_slice(&2u32.to_le_bytes());
        buf[sec1_off + 8..sec1_off + 16].copy_from_slice(&(sec1_name_off as u64).to_le_bytes());
        buf[sec1_off + 16..sec1_off + 24].copy_from_slice(&(model0_off as u64).to_le_bytes());
        buf[sec1_off + 24..sec1_off + 32].copy_from_slice(&(sec2_off as u64).to_le_bytes());

        // Patch section 2 header
        buf[sec2_off..sec2_off + 4].copy_from_slice(&5u32.to_le_bytes());
        buf[sec2_off + 4..sec2_off + 8].copy_from_slice(&3u32.to_le_bytes());
        buf[sec2_off + 8..sec2_off + 16].copy_from_slice(&(sec2_name_off as u64).to_le_bytes());
        buf[sec2_off + 16..sec2_off + 24].copy_from_slice(&(part0_off as u64).to_le_bytes());
        buf[sec2_off + 24..sec2_off + 32].copy_from_slice(&(part1_off as u64).to_le_bytes());
        buf[sec2_off + 32..sec2_off + 40].copy_from_slice(&0u64.to_le_bytes());

        let msb = MsbFile::parse(&buf).unwrap();
        assert_eq!(msb.models.len(), 1);
        assert_eq!(msb.models[0].name, "m0000");
        assert_eq!(msb.map_pieces.len(), 1);
        let mp = &msb.map_pieces[0];
        assert_eq!(mp.name, "m0000_0000");
        assert_eq!(mp.model_name, "m0000");
        assert_eq!(mp.translation, Vec3::new(10.0, 2.0, -5.0));
        let world = mp.world_matrix();
        let transformed = world.transform_point3(Vec3::new(1.0, 0.0, 0.0));
        assert!((transformed.x - 10.0).abs() < 1e-4);
        assert!((transformed.z - (-6.0)).abs() < 1e-4);
        assert_eq!(msb.objects.len(), 1);
        assert_eq!(msb.objects[0].instance_id, 123456);
        assert_eq!(msb.objects[0].name, "o00_0100_0000");
    }
}
