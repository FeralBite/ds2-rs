//! Clean-room parser for Dark Souls II: SotFS Havok Packfile (`.hkx`) map collision meshes.
//!
//! Supports `hk_2014.1.0-r1` (`file_version = 11`) packfiles stored in
//! `model/map/h<map_stem>.hkxbhd` / `.hkxbdt` archives, extracting triangle meshes from
//! `hkpStorageExtendedMeshShapeMeshSubpartStorage` directly in `FLVER` Left-Handed Y-Up meters.

use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

const HKX_MAGIC_0: u32 = 0x57E0_E057;
const HKX_MAGIC_1: u32 = 0x10C0_C010;
const HKX_SUBPART_CLASS: &str = "hkpStorageExtendedMeshShapeMeshSubpartStorage";

/// Triangle mesh collision payload in `FLVER` Left-Handed Y-Up space.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HkxTriMesh {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Optional convex hull collision payload in `FLVER` Left-Handed Y-Up space.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HkxConvexHull {
    pub vertices: Vec<Vec3>,
}

/// Parsed collision container extracted from a map `.hkx` (or `.hkx.dcx`) packfile.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HkxCollisionMesh {
    pub trimeshes: Vec<HkxTriMesh>,
    pub convex_hulls: Vec<HkxConvexHull>,
}

/// Maps a map ID (e.g. `"m10_04_00_00"`) to its collision archive stem (`"h10_04_00_00"`).
pub fn map_collision_archive_stem(map_id: &str) -> String {
    if let Some(rest) = map_id.strip_prefix('m') {
        format!("h{rest}")
    } else if map_id.starts_with('h') {
        map_id.to_owned()
    } else {
        format!("h{map_id}")
    }
}

#[derive(Debug, Clone, Copy)]
struct HkxSectionHeader {
    absolute_data_start: usize,
    local_fixups_offset: usize,
    global_fixups_offset: usize,
    virtual_fixups_offset: usize,
    exports_offset: usize,
}

impl HkxCollisionMesh {
    /// Parses a Havok `hk_2014.1.0-r1` packfile (`.hkx` or `.hkx.dcx`) and extracts all
    /// `hkpStorageExtendedMeshShapeMeshSubpartStorage` triangle meshes.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        let mut cursor = BinaryCursor::new(&data);

        let m0 = cursor.read_u32_le("HKX magic0")?;
        let m1 = cursor.read_u32_le("HKX magic1")?;
        if m0 != HKX_MAGIC_0 || m1 != HKX_MAGIC_1 {
            return Err(FormatError::InvalidMagic {
                format: "HKX",
                expected: HKX_MAGIC_0.to_le_bytes(),
                found: m0.to_le_bytes(),
            });
        }

        let _user_tag = cursor.read_i32_le("HKX user_tag")?;
        let file_version = cursor.read_i32_le("HKX file_version")?;
        if file_version != 11 {
            return Err(FormatError::UnsupportedVersion {
                format: "HKX",
                version: format!("file_version={file_version}"),
            });
        }

        let layout = cursor.read_array::<4>("HKX layout")?;
        let pointer_size = layout[0] as usize;
        if pointer_size != 8 && pointer_size != 4 {
            return Err(FormatError::MalformedRecord {
                format: "HKX",
                detail: format!("unsupported pointer size: {pointer_size}"),
            });
        }

        let num_sections = cursor.read_i32_le("HKX num_sections")?;
        if num_sections < 3 {
            return Err(FormatError::MalformedRecord {
                format: "HKX",
                detail: format!("expected at least 3 sections, got {num_sections}"),
            });
        }
        let _contents_section_index = cursor.read_i32_le("HKX contents_section_index")?;
        let _contents_section_offset = cursor.read_u32_le("HKX contents_section_offset")?;
        let _contents_class_name_section_index =
            cursor.read_i32_le("HKX contents_class_name_section_index")?;
        let _contents_class_name_section_offset =
            cursor.read_u32_le("HKX contents_class_name_section_offset")?;
        let _contents_version = cursor.read_bytes(16, "HKX contents_version")?;
        let _flags = cursor.read_i32_le("HKX flags")?;
        let max_predicate = cursor.read_i16_le("HKX max_predicate")?;
        let section_offset_extra = cursor.read_i16_le("HKX section_offset")?;

        let sections_start = if max_predicate > 0 {
            0x40usize.saturating_add(section_offset_extra.max(0) as usize)
        } else {
            0x40usize
        };

        let mut sections = Vec::with_capacity(num_sections as usize);
        let mut s_cursor = BinaryCursor::new(&data);
        s_cursor.seek(sections_start, "HKX section headers")?;
        for _ in 0..num_sections {
            let _tag = s_cursor.read_bytes(20, "HKX section tag")?;
            let absolute_data_start = s_cursor.read_u32_le("HKX abs_data_start")? as usize;
            let local_fixups_offset = s_cursor.read_u32_le("HKX local_fixups_off")? as usize;
            let global_fixups_offset = s_cursor.read_u32_le("HKX global_fixups_off")? as usize;
            let virtual_fixups_offset = s_cursor.read_u32_le("HKX virtual_fixups_off")? as usize;
            let exports_offset = s_cursor.read_u32_le("HKX exports_off")? as usize;
            let _imports_offset = s_cursor.read_u32_le("HKX imports_off")?;
            let _end_offset = s_cursor.read_u32_le("HKX end_off")?;
            let _pad = s_cursor.read_bytes(16, "HKX section pad")?;
            sections.push(HkxSectionHeader {
                absolute_data_start,
                local_fixups_offset,
                global_fixups_offset,
                virtual_fixups_offset,
                exports_offset,
            });
        }

        let class_sec = &sections[0];
        let data_sec = &sections[2];
        let data_base = data_sec.absolute_data_start;
        if data_base > data.len() {
            return Err(FormatError::UnexpectedEof {
                context: "HKX __data__ section",
                offset: data.len(),
                needed: data_base - data.len(),
            });
        }

        // Build local fixup map: src_rel -> dst_rel inside __data__
        let mut local_fixups = std::collections::HashMap::new();
        let lf_start = data_base.saturating_add(data_sec.local_fixups_offset);
        let lf_end = data_base
            .saturating_add(data_sec.global_fixups_offset)
            .min(data.len());
        let mut lf_pos = lf_start;
        while lf_pos + 8 <= lf_end {
            let src = read_u32_le(&data, lf_pos);
            let dst = read_u32_le(&data, lf_pos + 4);
            if src != u32::MAX && dst != u32::MAX {
                local_fixups.insert(src as usize, dst as usize);
            }
            lf_pos += 8;
        }

        // Walk virtual fixups to locate subpart storage objects
        let vf_start = data_base.saturating_add(data_sec.virtual_fixups_offset);
        let vf_end = data_base
            .saturating_add(data_sec.exports_offset)
            .min(data.len());
        let mut trimeshes = Vec::new();
        let mut vf_pos = vf_start;
        while vf_pos + 12 <= vf_end {
            let obj_rel = read_u32_le(&data, vf_pos);
            let class_sec_idx = read_u32_le(&data, vf_pos + 4);
            let class_name_rel = read_u32_le(&data, vf_pos + 8);
            vf_pos += 12;

            if obj_rel == u32::MAX || class_sec_idx != 0 || class_name_rel == u32::MAX {
                continue;
            }
            let name_abs = class_sec
                .absolute_data_start
                .saturating_add(class_name_rel as usize);
            let Ok(class_name) = cursor.read_cstring_at(name_abs, "HKX class name") else {
                continue;
            };
            if class_name != HKX_SUBPART_CLASS {
                continue;
            }

            let obj = obj_rel as usize;
            // vertices hkArray at obj + 0x10 (count at +0x18)
            let Some(&vert_rel) = local_fixups.get(&(obj + 0x10)) else {
                continue;
            };
            let vert_count = read_u32_opt(&data, data_base + obj + 0x18).unwrap_or(0) as usize;
            let vert_abs = data_base.saturating_add(vert_rel);
            let mut vertices = Vec::with_capacity(vert_count);
            for vi in 0..vert_count {
                let off = vert_abs + vi * 16;
                if off + 12 > data.len() {
                    break;
                }
                vertices.push(Vec3::new(
                    read_f32_le(&data, off),
                    read_f32_le(&data, off + 4),
                    read_f32_le(&data, off + 8),
                ));
            }

            let mut triangles = Vec::new();
            // indices8 at +0x20 (4 bytes per quad)
            if let Some(&idx_rel) = local_fixups.get(&(obj + 0x20)) {
                let count = read_u32_opt(&data, data_base + obj + 0x28).unwrap_or(0) as usize;
                let base = data_base.saturating_add(idx_rel);
                for qi in (0..count).step_by(4) {
                    if qi + 2 >= count || base + qi + 3 > data.len() {
                        break;
                    }
                    triangles.push([
                        u32::from(data[base + qi]),
                        u32::from(data[base + qi + 1]),
                        u32::from(data[base + qi + 2]),
                    ]);
                }
            }
            // indices16 at +0x30 (8 bytes per quad)
            if triangles.is_empty()
                && let Some(&idx_rel) = local_fixups.get(&(obj + 0x30))
            {
                let count = read_u32_opt(&data, data_base + obj + 0x38).unwrap_or(0) as usize;
                let base = data_base.saturating_add(idx_rel);
                for qi in (0..count).step_by(4) {
                    let off = base + qi * 2;
                    if qi + 2 >= count || off + 6 > data.len() {
                        break;
                    }
                    triangles.push([
                        u32::from(u16::from_le_bytes([data[off], data[off + 1]])),
                        u32::from(u16::from_le_bytes([data[off + 2], data[off + 3]])),
                        u32::from(u16::from_le_bytes([data[off + 4], data[off + 5]])),
                    ]);
                }
            }
            // indices32 at +0x40 (16 bytes per quad)
            if triangles.is_empty()
                && let Some(&idx_rel) = local_fixups.get(&(obj + 0x40))
            {
                let count = read_u32_opt(&data, data_base + obj + 0x48).unwrap_or(0) as usize;
                let base = data_base.saturating_add(idx_rel);
                for qi in (0..count).step_by(4) {
                    let off = base + qi * 4;
                    if qi + 2 >= count || off + 12 > data.len() {
                        break;
                    }
                    triangles.push([
                        read_u32_le(&data, off),
                        read_u32_le(&data, off + 4),
                        read_u32_le(&data, off + 8),
                    ]);
                }
            }

            if !vertices.is_empty() && !triangles.is_empty() {
                trimeshes.push(HkxTriMesh {
                    vertices,
                    triangles,
                });
            }
        }

        Ok(Self {
            trimeshes,
            convex_hulls: Vec::new(),
        })
    }

    /// Merges all sub-meshes and applies `transform` (typically `MsbCollisionPart::world_matrix()`).
    pub fn transformed_trimesh(&self, transform: Mat4) -> HkxTriMesh {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for mesh in &self.trimeshes {
            let base = vertices.len() as u32;
            vertices.extend(mesh.vertices.iter().map(|&v| transform.transform_point3(v)));
            triangles.extend(
                mesh.triangles
                    .iter()
                    .map(|&[a, b, c]| [base + a, base + b, base + c]),
            );
        }
        HkxTriMesh {
            vertices,
            triangles,
        }
    }
}

/// Builds a minimal valid synthetic `hk_2014.1.0-r1` packfile containing one
/// `hkpStorageExtendedMeshShapeMeshSubpartStorage` triangle mesh (for CI-safe unit tests).
pub fn encode_synthetic_hkx_trimesh(vertices: &[Vec3], triangles: &[[u32; 3]]) -> Vec<u8> {
    let mut class_data = Vec::new();
    let class_name_rel = class_data.len() as u32;
    class_data.extend_from_slice(HKX_SUBPART_CLASS.as_bytes());
    class_data.push(0);
    while class_data.len() % 16 != 0 {
        class_data.push(0);
    }

    // Build __data__ section: object (0x50 bytes) + vertices + indices32 quads
    let mut sec_data = vec![0u8; 0x50];
    let vert_rel = sec_data.len() as u32;
    for v in vertices {
        sec_data.extend_from_slice(&v.x.to_le_bytes());
        sec_data.extend_from_slice(&v.y.to_le_bytes());
        sec_data.extend_from_slice(&v.z.to_le_bytes());
        sec_data.extend_from_slice(&0.0f32.to_le_bytes());
    }
    let idx_rel = sec_data.len() as u32;
    for &[a, b, c] in triangles {
        sec_data.extend_from_slice(&a.to_le_bytes());
        sec_data.extend_from_slice(&b.to_le_bytes());
        sec_data.extend_from_slice(&c.to_le_bytes());
        sec_data.extend_from_slice(&0u32.to_le_bytes());
    }
    let vert_count = vertices.len() as u32;
    let idx_count = (triangles.len() * 4) as u32;
    sec_data[0x18..0x1C].copy_from_slice(&vert_count.to_le_bytes());
    sec_data[0x48..0x4C].copy_from_slice(&idx_count.to_le_bytes());

    let local_fixups_off = sec_data.len() as u32;
    sec_data.extend_from_slice(&0x10u32.to_le_bytes());
    sec_data.extend_from_slice(&vert_rel.to_le_bytes());
    sec_data.extend_from_slice(&0x40u32.to_le_bytes());
    sec_data.extend_from_slice(&idx_rel.to_le_bytes());

    let global_fixups_off = sec_data.len() as u32;
    let virtual_fixups_off = sec_data.len() as u32;
    sec_data.extend_from_slice(&0u32.to_le_bytes()); // obj_rel
    sec_data.extend_from_slice(&0u32.to_le_bytes()); // class section 0
    sec_data.extend_from_slice(&class_name_rel.to_le_bytes());
    let exports_off = sec_data.len() as u32;

    // Header (0x40) + predicate pad (0x10) + 3 section headers (3 * 0x40 = 0xC0) => 0x110
    let class_abs = 0x110u32;
    let data_abs = class_abs + class_data.len() as u32;

    let mut out = vec![0u8; 0x110];
    out[0..4].copy_from_slice(&HKX_MAGIC_0.to_le_bytes());
    out[4..8].copy_from_slice(&HKX_MAGIC_1.to_le_bytes());
    out[0x0C..0x10].copy_from_slice(&11i32.to_le_bytes()); // file_version
    out[0x10..0x14].copy_from_slice(&[8, 1, 0, 1]); // layout
    out[0x14..0x18].copy_from_slice(&3i32.to_le_bytes()); // num_sections
    out[0x28..0x36].copy_from_slice(b"hk_2014.1.0-r1");
    out[0x3C..0x3E].copy_from_slice(&21i16.to_le_bytes()); // max_predicate
    out[0x3E..0x40].copy_from_slice(&16i16.to_le_bytes()); // section_offset_extra

    // Section 0: __classnames__
    write_section_hdr(&mut out, 0x50, b"__classnames__", class_abs, 0, 0, 0, 0);
    // Section 1: __types__
    write_section_hdr(&mut out, 0x90, b"__types__", data_abs, 0, 0, 0, 0);
    // Section 2: __data__
    write_section_hdr(
        &mut out,
        0xD0,
        b"__data__",
        data_abs,
        local_fixups_off,
        global_fixups_off,
        virtual_fixups_off,
        exports_off,
    );

    out.extend_from_slice(&class_data);
    out.extend_from_slice(&sec_data);
    out
}

#[allow(clippy::too_many_arguments)]
fn write_section_hdr(
    out: &mut [u8],
    base: usize,
    name: &[u8],
    abs_start: u32,
    lf: u32,
    gf: u32,
    vf: u32,
    ex: u32,
) {
    out[base..base + name.len()].copy_from_slice(name);
    out[base + 20..base + 24].copy_from_slice(&abs_start.to_le_bytes());
    out[base + 24..base + 28].copy_from_slice(&lf.to_le_bytes());
    out[base + 28..base + 32].copy_from_slice(&gf.to_le_bytes());
    out[base + 32..base + 36].copy_from_slice(&vf.to_le_bytes());
    out[base + 36..base + 40].copy_from_slice(&ex.to_le_bytes());
    out[base + 40..base + 44].copy_from_slice(&ex.to_le_bytes());
    out[base + 44..base + 48].copy_from_slice(&ex.to_le_bytes());
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_u32_opt(data: &[u8], off: usize) -> Option<u32> {
    let s = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_hkx_trimesh_and_transforms_to_flver_space() {
        assert_eq!(map_collision_archive_stem("m10_04_00_00"), "h10_04_00_00");

        let verts = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 4.0),
        ];
        let tris = vec![[0, 1, 2]];
        let bytes = encode_synthetic_hkx_trimesh(&verts, &tris);
        let parsed = HkxCollisionMesh::parse(&bytes).unwrap();
        assert_eq!(parsed.trimeshes.len(), 1);
        assert_eq!(parsed.trimeshes[0].vertices, verts);
        assert_eq!(parsed.trimeshes[0].triangles, tris);

        let xformed =
            parsed.transformed_trimesh(Mat4::from_translation(Vec3::new(10.0, 5.0, -3.0)));
        assert_eq!(xformed.vertices[0], Vec3::new(10.0, 5.0, -3.0));
        assert_eq!(xformed.vertices[1], Vec3::new(14.0, 5.0, -3.0));
    }
}
