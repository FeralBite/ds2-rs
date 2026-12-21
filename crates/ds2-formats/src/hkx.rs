//! Clean-room parser for Dark Souls II: SotFS Havok Packfile (`.hkx`) map and object collision.
//!
//! Supports `hk_2014.1.0-r1` (`file_version = 11`) packfiles stored in
//! `model/map/h<map_stem>.hkxbhd` / `.hkxbdt` and `model/obj/<obj_name>.bnd` archives, extracting
//! all rigid bodies and sub-shapes (`hkpListShape`, `hkpMoppBvTreeShape`, `hkpExtendedMeshShape`,
//! `CustomParamStorageExtendedMeshShape`, `hkpStorageExtendedMeshShapeMeshSubpartStorage`,
//! `hkpConvexVerticesShape`, `hkpBoxShape`, `hkpCylinderShape`, `hkpCapsuleShape`,
//! `hkpConvexTranslateShape`, `hkpConvexTransformShape`, `hkpTransformShape`) directly in `FLVER`
//! Left-Handed Y-Up meters.

use std::collections::{HashMap, HashSet};

use glam::{Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

const HKX_MAGIC_0: u32 = 0x57E0_E057;
const HKX_MAGIC_1: u32 = 0x10C0_C010;
const HKX_SUBPART_CLASS: &str = "hkpStorageExtendedMeshShapeMeshSubpartStorage";
const HKX_COUNT_MASK: u32 = 0x3FFF_FFFF;
const MAX_SHAPE_DEPTH: usize = 16;

/// Triangle mesh collision payload in `FLVER` Left-Handed Y-Up space.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HkxTriMesh {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Convex hull collision payload in `FLVER` Left-Handed Y-Up space.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HkxConvexHull {
    pub vertices: Vec<Vec3>,
}

/// Parsed collision container extracted from a map or object `.hkx` (or `.hkx.dcx`) packfile.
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

struct HkxParseContext<'a> {
    data: &'a [u8],
    data_base: usize,
    pointer_size: usize,
    local_fixups: HashMap<usize, usize>,
    global_fixups: HashMap<usize, usize>,
    objects_by_rel: HashMap<usize, String>,
}

impl<'a> HkxParseContext<'a> {
    fn resolve_ptr(&self, src_rel: usize) -> Option<usize> {
        self.global_fixups
            .get(&src_rel)
            .or_else(|| self.local_fixups.get(&src_rel))
            .copied()
    }

    fn read_array_len(&self, field_rel: usize) -> usize {
        self.data_base
            .checked_add(field_rel + 8)
            .and_then(|off| read_u32_opt(self.data, off))
            .map(|raw| (raw & HKX_COUNT_MASK) as usize)
            .unwrap_or(0)
    }

    fn extract_shape(
        &self,
        shape_rel: usize,
        parent_xform: Mat4,
        depth: usize,
        visited_leaves: &mut HashSet<usize>,
        trimeshes: &mut Vec<HkxTriMesh>,
        convex_hulls: &mut Vec<HkxConvexHull>,
    ) {
        if depth > MAX_SHAPE_DEPTH {
            return;
        }
        let Some(class_name) = self.objects_by_rel.get(&shape_rel) else {
            return;
        };

        match class_name.as_str() {
            "hkpMoppBvTreeShape" => {
                let child_rel = self
                    .resolve_ptr(shape_rel + 0x58)
                    .or_else(|| self.resolve_ptr(shape_rel + 0x30));
                if let Some(child) = child_rel {
                    self.extract_shape(
                        child,
                        parent_xform,
                        depth + 1,
                        visited_leaves,
                        trimeshes,
                        convex_hulls,
                    );
                }
            }
            "hkpListShape" => {
                let Some(&arr_rel) = self.local_fixups.get(&(shape_rel + 0x30)) else {
                    return;
                };
                let count = self.read_array_len(shape_rel + 0x30).min(4096);
                let stride = if self.pointer_size == 8 { 0x20 } else { 0x10 };
                for i in 0..count {
                    if let Some(child) = self.resolve_ptr(arr_rel.saturating_add(i * stride)) {
                        self.extract_shape(
                            child,
                            parent_xform,
                            depth + 1,
                            visited_leaves,
                            trimeshes,
                            convex_hulls,
                        );
                    }
                }
            }
            "hkpConvexTranslateShape" => {
                if let Some(child) = self.resolve_ptr(shape_rel + 0x30) {
                    let t = read_vec3_opt(self.data, self.data_base + shape_rel + 0x40)
                        .filter(|v| v.is_finite())
                        .unwrap_or(Vec3::ZERO);
                    self.extract_shape(
                        child,
                        parent_xform * Mat4::from_translation(t),
                        depth + 1,
                        visited_leaves,
                        trimeshes,
                        convex_hulls,
                    );
                }
            }
            "hkpConvexTransformShape" => {
                if let Some(child) = self.resolve_ptr(shape_rel + 0x30) {
                    let base = self.data_base + shape_rel;
                    let t = read_vec3_opt(self.data, base + 0x40)
                        .filter(|v| v.is_finite())
                        .unwrap_or(Vec3::ZERO);
                    let q = read_vec4_opt(self.data, base + 0x50)
                        .filter(|v| v.is_finite() && v.length_squared() > 1e-6)
                        .map(|v| Quat::from_xyzw(v.x, v.y, v.z, v.w).normalize())
                        .unwrap_or(Quat::IDENTITY);
                    let s = read_vec3_opt(self.data, base + 0x60)
                        .filter(|v| v.is_finite() && v.length_squared() > 1e-6)
                        .unwrap_or(Vec3::ONE);
                    let local = Mat4::from_scale_rotation_translation(s, q, t);
                    self.extract_shape(
                        child,
                        parent_xform * local,
                        depth + 1,
                        visited_leaves,
                        trimeshes,
                        convex_hulls,
                    );
                }
            }
            "hkpTransformShape" => {
                if let Some(child) = self.resolve_ptr(shape_rel + 0x30) {
                    let local = read_hk_transform(self.data, self.data_base + shape_rel + 0x50)
                        .unwrap_or(Mat4::IDENTITY);
                    self.extract_shape(
                        child,
                        parent_xform * local,
                        depth + 1,
                        visited_leaves,
                        trimeshes,
                        convex_hulls,
                    );
                }
            }
            "CustomParamStorageExtendedMeshShape" | "hkpStorageExtendedMeshShape" => {
                if let Some(&arr_rel) = self.local_fixups.get(&(shape_rel + 0x140)) {
                    let count = self.read_array_len(shape_rel + 0x140).min(4096);
                    for i in 0..count {
                        let ptr_rel = arr_rel.saturating_add(i * self.pointer_size);
                        if let Some(sub_rel) = self.resolve_ptr(ptr_rel) {
                            self.extract_shape(
                                sub_rel,
                                parent_xform,
                                depth + 1,
                                visited_leaves,
                                trimeshes,
                                convex_hulls,
                            );
                        }
                    }
                }
                if let Some(&arr_rel) = self.local_fixups.get(&(shape_rel + 0x150)) {
                    let count = self.read_array_len(shape_rel + 0x150).min(4096);
                    for i in 0..count {
                        let ptr_rel = arr_rel.saturating_add(i * self.pointer_size);
                        if let Some(sub_rel) = self.resolve_ptr(ptr_rel) {
                            self.extract_shape(
                                sub_rel,
                                parent_xform,
                                depth + 1,
                                visited_leaves,
                                trimeshes,
                                convex_hulls,
                            );
                        }
                    }
                }
            }
            "hkpExtendedMeshShape" => {
                // Embedded TrianglesSubpart at +0x30
                self.extract_embedded_triangles_subpart(
                    shape_rel + 0x30,
                    parent_xform,
                    visited_leaves,
                    trimeshes,
                );
                // m_trianglesSubparts array at +0xB8 (stride 0x58)
                if let Some(&arr_rel) = self.local_fixups.get(&(shape_rel + 0xB8)) {
                    let count = self.read_array_len(shape_rel + 0xB8).min(4096);
                    for i in 0..count {
                        self.extract_embedded_triangles_subpart(
                            arr_rel.saturating_add(i * 0x58),
                            parent_xform,
                            visited_leaves,
                            trimeshes,
                        );
                    }
                }
            }
            HKX_SUBPART_CLASS => {
                if !visited_leaves.insert(shape_rel) {
                    return;
                }
                if let Some(mesh) = self.extract_subpart_storage(shape_rel, parent_xform) {
                    trimeshes.push(mesh);
                }
            }
            "hkpConvexVerticesShape" => {
                if !visited_leaves.insert(shape_rel) {
                    return;
                }
                if let Some(hull) = self.extract_convex_vertices(shape_rel, parent_xform) {
                    convex_hulls.push(hull);
                }
            }
            "hkpBoxShape" => {
                if !visited_leaves.insert(shape_rel) {
                    return;
                }
                if let Some(hull) = self.extract_box_shape(shape_rel, parent_xform) {
                    convex_hulls.push(hull);
                }
            }
            "hkpCylinderShape" | "hkpCapsuleShape" => {
                if !visited_leaves.insert(shape_rel) {
                    return;
                }
                let is_cylinder = class_name == "hkpCylinderShape";
                if let Some(hull) =
                    self.extract_cylinder_or_capsule(shape_rel, is_cylinder, parent_xform)
                {
                    convex_hulls.push(hull);
                }
            }
            _ => {}
        }
    }

    fn extract_embedded_triangles_subpart(
        &self,
        sub_rel: usize,
        parent_xform: Mat4,
        visited_leaves: &mut HashSet<usize>,
        trimeshes: &mut Vec<HkxTriMesh>,
    ) {
        let Some(&vert_rel) = self.local_fixups.get(&(sub_rel + 0x20)) else {
            return;
        };
        let Some(&idx_rel) = self.local_fixups.get(&(sub_rel + 0x30)) else {
            return;
        };
        if !visited_leaves.insert(sub_rel) {
            return;
        }
        let base = self.data_base + sub_rel;
        let num_verts = read_u32_opt(self.data, base + 0x28).unwrap_or(0) as usize;
        let vert_stride = read_u16_opt(self.data, base + 0x10).unwrap_or(16) as usize;
        let num_tris = read_u32_opt(self.data, base + 0x18).unwrap_or(0) as usize;
        let idx_stride = read_u16_opt(self.data, base + 0x38).unwrap_or(2) as usize;
        let idx_type = self.data.get(base + 0x3A).copied().unwrap_or(2);
        if num_verts == 0 || num_tris == 0 || vert_stride < 12 || idx_stride == 0 {
            return;
        }

        let vert_abs = self.data_base.saturating_add(vert_rel);
        let mut vertices = Vec::with_capacity(num_verts);
        for vi in 0..num_verts {
            let off = vert_abs.saturating_add(vi * vert_stride);
            let Some(v) = read_vec3_opt(self.data, off) else {
                break;
            };
            vertices.push(parent_xform.transform_point3(v));
        }

        let vlen = vertices.len() as u32;
        let idx_abs = self.data_base.saturating_add(idx_rel);
        let mut triangles = Vec::with_capacity(num_tris);
        for ti in 0..num_tris {
            let off = idx_abs.saturating_add(ti * idx_stride);
            let tri = match idx_type {
                1 => {
                    if off + 3 <= self.data.len() {
                        Some([
                            u32::from(self.data[off]),
                            u32::from(self.data[off + 1]),
                            u32::from(self.data[off + 2]),
                        ])
                    } else {
                        None
                    }
                }
                3 => {
                    if off + 12 <= self.data.len() {
                        Some([
                            read_u32_le(self.data, off),
                            read_u32_le(self.data, off + 4),
                            read_u32_le(self.data, off + 8),
                        ])
                    } else {
                        None
                    }
                }
                _ => {
                    if off + 6 <= self.data.len() {
                        Some([
                            u32::from(read_u16_le(self.data, off)),
                            u32::from(read_u16_le(self.data, off + 2)),
                            u32::from(read_u16_le(self.data, off + 4)),
                        ])
                    } else {
                        None
                    }
                }
            };
            if let Some([a, b, c]) = tri
                && a < vlen
                && b < vlen
                && c < vlen
                && a != b
                && b != c
                && a != c
            {
                triangles.push([a, b, c]);
            }
        }

        if !vertices.is_empty() && !triangles.is_empty() {
            trimeshes.push(HkxTriMesh {
                vertices,
                triangles,
            });
        }
    }

    fn extract_subpart_storage(&self, obj: usize, parent_xform: Mat4) -> Option<HkxTriMesh> {
        let &vert_rel = self.local_fixups.get(&(obj + 0x10))?;
        let vert_count = self.read_array_len(obj + 0x10);
        let vert_abs = self.data_base.saturating_add(vert_rel);
        let mut vertices = Vec::with_capacity(vert_count);
        for vi in 0..vert_count {
            let off = vert_abs.saturating_add(vi * 16);
            if off + 12 > self.data.len() {
                break;
            }
            let v = Vec3::new(
                read_f32_le(self.data, off),
                read_f32_le(self.data, off + 4),
                read_f32_le(self.data, off + 8),
            );
            vertices.push(parent_xform.transform_point3(v));
        }

        let vlen = vertices.len() as u32;
        let mut triangles = Vec::new();
        // indices8 at +0x20 (4 bytes per quad)
        if let Some(&idx_rel) = self.local_fixups.get(&(obj + 0x20)) {
            let count = self.read_array_len(obj + 0x20);
            let base = self.data_base.saturating_add(idx_rel);
            for qi in (0..count).step_by(4) {
                if qi + 2 >= count || base + qi + 3 > self.data.len() {
                    break;
                }
                let tri = [
                    u32::from(self.data[base + qi]),
                    u32::from(self.data[base + qi + 1]),
                    u32::from(self.data[base + qi + 2]),
                ];
                if tri[0] < vlen && tri[1] < vlen && tri[2] < vlen {
                    triangles.push(tri);
                }
            }
        }
        // indices16 at +0x30 (8 bytes per quad)
        if let Some(&idx_rel) = self.local_fixups.get(&(obj + 0x30)) {
            let count = self.read_array_len(obj + 0x30);
            let base = self.data_base.saturating_add(idx_rel);
            for qi in (0..count).step_by(4) {
                let off = base + qi * 2;
                if qi + 2 >= count || off + 6 > self.data.len() {
                    break;
                }
                let tri = [
                    u32::from(read_u16_le(self.data, off)),
                    u32::from(read_u16_le(self.data, off + 2)),
                    u32::from(read_u16_le(self.data, off + 4)),
                ];
                if tri[0] < vlen && tri[1] < vlen && tri[2] < vlen {
                    triangles.push(tri);
                }
            }
        }
        // indices32 at +0x40 (16 bytes per quad)
        if let Some(&idx_rel) = self.local_fixups.get(&(obj + 0x40)) {
            let count = self.read_array_len(obj + 0x40);
            let base = self.data_base.saturating_add(idx_rel);
            for qi in (0..count).step_by(4) {
                let off = base + qi * 4;
                if qi + 2 >= count || off + 12 > self.data.len() {
                    break;
                }
                let tri = [
                    read_u32_le(self.data, off),
                    read_u32_le(self.data, off + 4),
                    read_u32_le(self.data, off + 8),
                ];
                if tri[0] < vlen && tri[1] < vlen && tri[2] < vlen {
                    triangles.push(tri);
                }
            }
        }

        if !vertices.is_empty() && !triangles.is_empty() {
            Some(HkxTriMesh {
                vertices,
                triangles,
            })
        } else {
            None
        }
    }

    fn extract_convex_vertices(&self, obj: usize, parent_xform: Mat4) -> Option<HkxConvexHull> {
        let &arr_rel = self.local_fixups.get(&(obj + 0x50))?;
        let blk_cnt = self.read_array_len(obj + 0x50);
        let num_verts = read_u32_opt(self.data, self.data_base + obj + 0x60).unwrap_or(0) as usize;
        let max_verts = if num_verts > 0 {
            num_verts.min(blk_cnt.saturating_mul(4))
        } else {
            blk_cnt.saturating_mul(4)
        };
        if max_verts < 4 {
            return None;
        }
        let arr_abs = self.data_base.saturating_add(arr_rel);
        let mut vertices = Vec::with_capacity(max_verts);
        for bi in 0..blk_cnt {
            let boff = arr_abs.saturating_add(bi * 48);
            if boff + 48 > self.data.len() {
                break;
            }
            for k in 0..4 {
                if vertices.len() >= max_verts {
                    break;
                }
                let x = read_f32_le(self.data, boff + k * 4);
                let y = read_f32_le(self.data, boff + 16 + k * 4);
                let z = read_f32_le(self.data, boff + 32 + k * 4);
                let v = Vec3::new(x, y, z);
                if v.is_finite() {
                    vertices.push(parent_xform.transform_point3(v));
                }
            }
        }
        if vertices.len() >= 4 {
            Some(HkxConvexHull { vertices })
        } else {
            None
        }
    }

    fn extract_box_shape(&self, obj: usize, parent_xform: Mat4) -> Option<HkxConvexHull> {
        let h = read_vec3_opt(self.data, self.data_base + obj + 0x30)?;
        if !h.is_finite() || h.x <= 0.0 || h.y <= 0.0 || h.z <= 0.0 {
            return None;
        }
        let mut vertices = Vec::with_capacity(8);
        for sx in [-1.0f32, 1.0] {
            for sy in [-1.0f32, 1.0] {
                for sz in [-1.0f32, 1.0] {
                    vertices.push(parent_xform.transform_point3(Vec3::new(
                        h.x * sx,
                        h.y * sy,
                        h.z * sz,
                    )));
                }
            }
        }
        Some(HkxConvexHull { vertices })
    }

    fn extract_cylinder_or_capsule(
        &self,
        obj: usize,
        is_cylinder: bool,
        parent_xform: Mat4,
    ) -> Option<HkxConvexHull> {
        let base = self.data_base + obj;
        let radius = if is_cylinder {
            read_f32_opt(self.data, base + 0x28)
                .filter(|&r| r.is_finite() && r > 0.0)
                .or_else(|| read_f32_opt(self.data, base + 0x20))
        } else {
            read_f32_opt(self.data, base + 0x20)
        }?;
        if !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let va = read_vec3_opt(self.data, base + 0x30)?;
        let vb = read_vec3_opt(self.data, base + 0x40)?;
        if !va.is_finite() || !vb.is_finite() {
            return None;
        }
        let axis = (vb - va).normalize_or(Vec3::Y);
        let ref_up = if axis.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
        let u = axis.cross(ref_up).normalize_or(Vec3::X);
        let v = axis.cross(u).normalize_or(Vec3::Z);

        const SEGMENTS: usize = 12;
        let mut vertices = Vec::with_capacity(SEGMENTS * 2);
        for end in [va, vb] {
            for i in 0..SEGMENTS {
                let ang = (i as f32) * std::f32::consts::TAU / (SEGMENTS as f32);
                let ring = end + (u * ang.cos() + v * ang.sin()) * radius;
                vertices.push(parent_xform.transform_point3(ring));
            }
        }
        Some(HkxConvexHull { vertices })
    }
}

impl HkxCollisionMesh {
    /// Parses a Havok `hk_2014.1.0-r1` packfile (`.hkx` or `.hkx.dcx`) and extracts all rigid
    /// bodies, compound shapes, triangle meshes, and convex hulls.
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

        // 1. Local fixups: src_rel -> dst_rel inside __data__
        let mut local_fixups = HashMap::new();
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

        // 2. Global fixups: (src_rel, dst_sec, dst_rel) referencing objects inside __data__
        let mut global_fixups = HashMap::new();
        let gf_start = data_base.saturating_add(data_sec.global_fixups_offset);
        let gf_end = data_base
            .saturating_add(data_sec.virtual_fixups_offset)
            .min(data.len());
        let mut gf_pos = gf_start;
        while gf_pos + 12 <= gf_end {
            let src = read_u32_le(&data, gf_pos);
            let dst_sec = read_u32_le(&data, gf_pos + 4);
            let dst = read_u32_le(&data, gf_pos + 8);
            if src != u32::MAX && dst_sec == 2 && dst != u32::MAX {
                global_fixups.insert(src as usize, dst as usize);
            }
            gf_pos += 12;
        }

        // 3. Virtual fixups: (obj_rel, class_sec_idx, class_name_rel)
        let vf_start = data_base.saturating_add(data_sec.virtual_fixups_offset);
        let vf_end = data_base
            .saturating_add(data_sec.exports_offset)
            .min(data.len());
        let mut virtual_objects = Vec::new();
        let mut objects_by_rel = HashMap::new();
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
            objects_by_rel.insert(obj_rel as usize, class_name.clone());
            virtual_objects.push((obj_rel as usize, class_name));
        }

        let ctx = HkxParseContext {
            data: &data,
            data_base,
            pointer_size,
            local_fixups,
            global_fixups,
            objects_by_rel,
        };

        let mut visited_leaves = HashSet::new();
        let mut trimeshes = Vec::new();
        let mut convex_hulls = Vec::new();

        // First pass: walk all hkpRigidBody instances with their local transforms
        for (obj_rel, class_name) in &virtual_objects {
            if class_name == "hkpRigidBody" {
                let rb_xform =
                    read_hk_transform(&data, data_base + obj_rel + 0x170).unwrap_or(Mat4::IDENTITY);
                if let Some(shape_rel) = ctx.resolve_ptr(obj_rel + 0x20) {
                    ctx.extract_shape(
                        shape_rel,
                        rb_xform,
                        0,
                        &mut visited_leaves,
                        &mut trimeshes,
                        &mut convex_hulls,
                    );
                }
            }
        }

        // Second pass: catch any standalone container or leaf shapes not attached to a rigid body
        for (obj_rel, class_name) in &virtual_objects {
            if matches!(
                class_name.as_str(),
                "hkpListShape"
                    | "hkpMoppBvTreeShape"
                    | "CustomParamStorageExtendedMeshShape"
                    | "hkpStorageExtendedMeshShape"
                    | "hkpExtendedMeshShape"
                    | HKX_SUBPART_CLASS
                    | "hkpConvexVerticesShape"
                    | "hkpBoxShape"
                    | "hkpCylinderShape"
                    | "hkpCapsuleShape"
            ) {
                ctx.extract_shape(
                    *obj_rel,
                    Mat4::IDENTITY,
                    0,
                    &mut visited_leaves,
                    &mut trimeshes,
                    &mut convex_hulls,
                );
            }
        }

        Ok(Self {
            trimeshes,
            convex_hulls,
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
    while !class_data.len().is_multiple_of(16) {
        class_data.push(0);
    }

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

    build_hkx_packfile(
        &class_data,
        &sec_data,
        local_fixups_off,
        global_fixups_off,
        virtual_fixups_off,
        exports_off,
    )
}

fn build_hkx_packfile(
    class_data: &[u8],
    sec_data: &[u8],
    local_fixups_off: u32,
    global_fixups_off: u32,
    virtual_fixups_off: u32,
    exports_off: u32,
) -> Vec<u8> {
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

    write_section_hdr(&mut out, 0x50, b"__classnames__", class_abs, 0, 0, 0, 0);
    write_section_hdr(&mut out, 0x90, b"__types__", data_abs, 0, 0, 0, 0);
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

    out.extend_from_slice(class_data);
    out.extend_from_slice(sec_data);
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

fn read_hk_transform(data: &[u8], off: usize) -> Option<Mat4> {
    let c0 = read_vec4_opt(data, off)?;
    let c1 = read_vec4_opt(data, off + 16)?;
    let c2 = read_vec4_opt(data, off + 32)?;
    let c3 = read_vec4_opt(data, off + 48)?;
    if !c0.is_finite() || !c1.is_finite() || !c2.is_finite() || !c3.is_finite() {
        return None;
    }
    let m = Mat4::from_cols(
        Vec4::new(c0.x, c0.y, c0.z, 0.0),
        Vec4::new(c1.x, c1.y, c1.z, 0.0),
        Vec4::new(c2.x, c2.y, c2.z, 0.0),
        Vec4::new(c3.x, c3.y, c3.z, 1.0),
    );
    let det = m.determinant().abs();
    if det > 0.01 && det < 1000.0 {
        Some(m)
    } else {
        None
    }
}

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn read_u16_opt(data: &[u8], off: usize) -> Option<u16> {
    let s = data.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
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

fn read_f32_opt(data: &[u8], off: usize) -> Option<f32> {
    let s = data.get(off..off + 4)?;
    Some(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_vec3_opt(data: &[u8], off: usize) -> Option<Vec3> {
    let x = read_f32_opt(data, off)?;
    let y = read_f32_opt(data, off + 4)?;
    let z = read_f32_opt(data, off + 8)?;
    Some(Vec3::new(x, y, z))
}

fn read_vec4_opt(data: &[u8], off: usize) -> Option<Vec4> {
    let x = read_f32_opt(data, off)?;
    let y = read_f32_opt(data, off + 4)?;
    let z = read_f32_opt(data, off + 8)?;
    let w = read_f32_opt(data, off + 12)?;
    Some(Vec4::new(x, y, z, w))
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

    #[test]
    fn parses_multi_shape_hkx_with_trimeshes_convex_hulls_and_rigidbody_transforms() {
        let mut class_data = Vec::new();
        let mut add_class = |name: &str| -> u32 {
            let off = class_data.len() as u32;
            class_data.extend_from_slice(name.as_bytes());
            class_data.push(0);
            off
        };
        let cls_rb = add_class("hkpRigidBody");
        let cls_list = add_class("hkpListShape");
        let cls_mopp = add_class("hkpMoppBvTreeShape");
        let cls_ext = add_class("CustomParamStorageExtendedMeshShape");
        let cls_sub = add_class(HKX_SUBPART_CLASS);
        let cls_conv = add_class("hkpConvexVerticesShape");
        let cls_ctrans = add_class("hkpConvexTranslateShape");
        let cls_box = add_class("hkpBoxShape");
        while class_data.len() % 16 != 0 {
            class_data.push(0);
        }

        let mut sec_data = Vec::new();
        let mut local_fx: Vec<(u32, u32)> = Vec::new();
        let mut global_fx: Vec<(u32, u32)> = Vec::new();
        let mut virtual_fx: Vec<(u32, u32)> = Vec::new();

        let alloc = |buf: &mut Vec<u8>, size: usize| -> u32 {
            while !buf.len().is_multiple_of(16) {
                buf.push(0);
            }
            let off = buf.len() as u32;
            buf.resize(buf.len() + size, 0);
            off
        };

        // RigidBody 0 at translation (5, 0, -2) -> hkpListShape with 3 children:
        //   [0] hkpMoppBvTreeShape -> CustomParamStorageExtendedMeshShape -> 2 SubpartStorage meshes
        //   [1] hkpConvexVerticesShape (tetrahedron in hkFourTransposedPoints)
        //   [2] hkpConvexTranslateShape (0, 2, 0) -> hkpBoxShape (half extents 1, 1, 1)
        let rb_off = alloc(&mut sec_data, 0x1B0);
        virtual_fx.push((rb_off, cls_rb));
        for (col_off, col) in [
            (0x170, [1.0f32, 0.0, 0.0, 0.0]),
            (0x180, [0.0, 1.0, 0.0, 0.0]),
            (0x190, [0.0, 0.0, 1.0, 0.0]),
            (0x1A0, [5.0, 0.0, -2.0, 1.0]),
        ] {
            for (k, f) in col.into_iter().enumerate() {
                sec_data[rb_off as usize + col_off + k * 4..rb_off as usize + col_off + k * 4 + 4]
                    .copy_from_slice(&f.to_le_bytes());
            }
        }

        let list_off = alloc(&mut sec_data, 0x60);
        virtual_fx.push((list_off, cls_list));
        global_fx.push((rb_off + 0x20, list_off));

        let child_info_off = alloc(&mut sec_data, 3 * 0x20);
        local_fx.push((list_off + 0x30, child_info_off));
        sec_data[list_off as usize + 0x38..list_off as usize + 0x3C]
            .copy_from_slice(&3u32.to_le_bytes());

        let mopp_off = alloc(&mut sec_data, 0x70);
        virtual_fx.push((mopp_off, cls_mopp));
        global_fx.push((child_info_off, mopp_off));

        let ext_off = alloc(&mut sec_data, 0x160);
        virtual_fx.push((ext_off, cls_ext));
        global_fx.push((mopp_off + 0x58, ext_off));

        // 2 SubpartStorage meshes referenced by CustomParamStorageExtendedMeshShape::m_meshstorage
        let sub_ptrs_off = alloc(&mut sec_data, 16);
        local_fx.push((ext_off + 0x140, sub_ptrs_off));
        sec_data[ext_off as usize + 0x148..ext_off as usize + 0x14C]
            .copy_from_slice(&2u32.to_le_bytes());

        for (si, x_shift) in [(0usize, 0.0f32), (1usize, 10.0f32)] {
            let sub_off = alloc(&mut sec_data, 0x50);
            virtual_fx.push((sub_off, cls_sub));
            global_fx.push((sub_ptrs_off + (si as u32) * 8, sub_off));

            let verts_off = alloc(&mut sec_data, 3 * 16);
            for (vi, v) in [
                Vec3::new(x_shift, 0.0, 0.0),
                Vec3::new(x_shift + 1.0, 0.0, 0.0),
                Vec3::new(x_shift, 0.0, 1.0),
            ]
            .into_iter()
            .enumerate()
            {
                let base = verts_off as usize + vi * 16;
                sec_data[base..base + 4].copy_from_slice(&v.x.to_le_bytes());
                sec_data[base + 4..base + 8].copy_from_slice(&v.y.to_le_bytes());
                sec_data[base + 8..base + 12].copy_from_slice(&v.z.to_le_bytes());
            }
            let idx_off = alloc(&mut sec_data, 8);
            sec_data[idx_off as usize..idx_off as usize + 6].copy_from_slice(&[0, 0, 1, 0, 2, 0]);
            local_fx.push((sub_off + 0x10, verts_off));
            sec_data[sub_off as usize + 0x18..sub_off as usize + 0x1C]
                .copy_from_slice(&3u32.to_le_bytes());
            local_fx.push((sub_off + 0x30, idx_off));
            sec_data[sub_off as usize + 0x38..sub_off as usize + 0x3C]
                .copy_from_slice(&4u32.to_le_bytes());
        }

        // hkpConvexVerticesShape (4 vertices packed in 1 hkFourTransposedPoints block)
        let conv_off = alloc(&mut sec_data, 0x70);
        virtual_fx.push((conv_off, cls_conv));
        global_fx.push((child_info_off + 0x20, conv_off));
        let blk_off = alloc(&mut sec_data, 48);
        let xs = [0.0f32, 2.0, 0.0, 0.0];
        let ys = [0.0f32, 0.0, 2.0, 0.0];
        let zs = [0.0f32, 0.0, 0.0, 2.0];
        for k in 0..4 {
            sec_data[blk_off as usize + k * 4..blk_off as usize + k * 4 + 4]
                .copy_from_slice(&xs[k].to_le_bytes());
            sec_data[blk_off as usize + 16 + k * 4..blk_off as usize + 16 + k * 4 + 4]
                .copy_from_slice(&ys[k].to_le_bytes());
            sec_data[blk_off as usize + 32 + k * 4..blk_off as usize + 32 + k * 4 + 4]
                .copy_from_slice(&zs[k].to_le_bytes());
        }
        local_fx.push((conv_off + 0x50, blk_off));
        sec_data[conv_off as usize + 0x58..conv_off as usize + 0x5C]
            .copy_from_slice(&1u32.to_le_bytes());
        sec_data[conv_off as usize + 0x60..conv_off as usize + 0x64]
            .copy_from_slice(&4u32.to_le_bytes());

        // hkpConvexTranslateShape (0, 2, 0) -> hkpBoxShape (half extents 1, 1, 1)
        let ctrans_off = alloc(&mut sec_data, 0x50);
        virtual_fx.push((ctrans_off, cls_ctrans));
        global_fx.push((child_info_off + 0x40, ctrans_off));
        sec_data[ctrans_off as usize + 0x44..ctrans_off as usize + 0x48]
            .copy_from_slice(&2.0f32.to_le_bytes());

        let box_off = alloc(&mut sec_data, 0x40);
        virtual_fx.push((box_off, cls_box));
        global_fx.push((ctrans_off + 0x30, box_off));
        for k in 0..3 {
            sec_data[box_off as usize + 0x30 + k * 4..box_off as usize + 0x30 + k * 4 + 4]
                .copy_from_slice(&1.0f32.to_le_bytes());
        }

        let lf_off = sec_data.len() as u32;
        for (src, dst) in local_fx {
            sec_data.extend_from_slice(&src.to_le_bytes());
            sec_data.extend_from_slice(&dst.to_le_bytes());
        }
        let gf_off = sec_data.len() as u32;
        for (src, dst) in global_fx {
            sec_data.extend_from_slice(&src.to_le_bytes());
            sec_data.extend_from_slice(&2u32.to_le_bytes()); // section 2 (__data__)
            sec_data.extend_from_slice(&dst.to_le_bytes());
        }
        let vf_off = sec_data.len() as u32;
        for (obj_rel, cls_rel) in virtual_fx {
            sec_data.extend_from_slice(&obj_rel.to_le_bytes());
            sec_data.extend_from_slice(&0u32.to_le_bytes());
            sec_data.extend_from_slice(&cls_rel.to_le_bytes());
        }
        let ex_off = sec_data.len() as u32;

        let bytes = build_hkx_packfile(&class_data, &sec_data, lf_off, gf_off, vf_off, ex_off);
        let parsed = HkxCollisionMesh::parse(&bytes).unwrap();
        assert_eq!(
            parsed.trimeshes.len(),
            2,
            "expected both SubpartStorage meshes"
        );
        assert_eq!(parsed.trimeshes[0].vertices[0], Vec3::new(5.0, 0.0, -2.0));
        assert_eq!(parsed.trimeshes[1].vertices[0], Vec3::new(15.0, 0.0, -2.0));
        assert_eq!(
            parsed.convex_hulls.len(),
            2,
            "expected convex vertices + box hull"
        );
        assert_eq!(parsed.convex_hulls[0].vertices.len(), 4);
        assert_eq!(
            parsed.convex_hulls[0].vertices[0],
            Vec3::new(5.0, 0.0, -2.0)
        );
        assert_eq!(parsed.convex_hulls[1].vertices.len(), 8);
        assert!(
            parsed.convex_hulls[1]
                .vertices
                .contains(&Vec3::new(6.0, 3.0, -1.0))
        );
    }
}
