//! Clean-room parser for `FLVER` / `FLVER2` 3D mesh, material, and skeleton containers.

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

/// Standard `FLVER2` `Dummy` reference ID for the right-hand weapon socket (`c0001.flv`).
pub const DUMMY_RIGHT_HAND_WEAPON: i16 = 20;
/// Standard `FLVER2` `Dummy` reference ID for the left-hand weapon/shield socket (`c0001.flv`).
pub const DUMMY_LEFT_HAND_WEAPON: i16 = 21;

/// `Dummy` attachment point record in a `FLVER2` model (64 bytes at offset `0x80`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FlverDummy {
    pub position: Vec3,
    pub color_bgra: [u8; 4],
    pub forward: Vec3,
    pub reference_id: i16,
    pub parent_bone_index: i16,
    pub upward: Vec3,
    pub attach_bone_index: i16,
    pub flag_unk2e: u8,
    pub use_upward_vector: bool,
}

impl FlverDummy {
    /// Computes the local attachment transform relative to its parent bone.
    ///
    /// Uses `forward` (`+Z`), `upward` (`+Y` when `use_upward_vector` is set or upward is
    /// non-degenerate), and `position` in Left-Handed Y-Up space.
    pub fn local_matrix(&self) -> Mat4 {
        let z = self.forward.normalize_or(Vec3::Z);
        let up_hint = if self.use_upward_vector && self.upward.length_squared() > 1e-6 {
            self.upward.normalize()
        } else if z.y.abs() > 0.99 {
            Vec3::X
        } else {
            Vec3::Y
        };
        let x = up_hint.cross(z).normalize_or(Vec3::X);
        let y = z.cross(x).normalize_or(Vec3::Y);
        Mat4::from_cols(
            x.extend(0.0),
            y.extend(0.0),
            z.extend(0.0),
            self.position.extend(1.0),
        )
    }
}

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
    /// Parses a little-endian `FLVER\0` header (e.g., version `0x20010` / `0x20014` for SotFS).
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

/// Semantic meaning of a vertex attribute inside a `FLVER2` `BufferLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlverLayoutSemantic {
    Position,
    BoneWeights,
    BoneIndices,
    Normal,
    Uv,
    Tangent,
    Bitangent,
    VertexColor,
    Unknown(u32),
}

impl FlverLayoutSemantic {
    fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Position,
            1 => Self::BoneWeights,
            2 => Self::BoneIndices,
            3 => Self::Normal,
            5 => Self::Uv,
            6 => Self::Tangent,
            7 => Self::Bitangent,
            10 => Self::VertexColor,
            other => Self::Unknown(other),
        }
    }
}

/// Binary storage type of a vertex attribute inside a `FLVER2` `BufferLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlverLayoutType {
    Float2,
    Float3,
    Float4,
    Byte4A,
    Byte4B,
    Short2toFloat2,
    Byte4C,
    Uv,
    UvPair,
    ShortBoneIndices,
    Short4toFloat4A,
    Byte4E,
    Short4toFloat4B,
    Unknown(u32),
}

impl FlverLayoutType {
    fn from_raw(raw: u32) -> Self {
        match raw {
            0x01 => Self::Float2,
            0x02 => Self::Float3,
            0x03 => Self::Float4,
            0x10 => Self::Byte4A,
            0x11 => Self::Byte4B,
            0x12 => Self::Short2toFloat2,
            0x13 => Self::Byte4C,
            0x15 => Self::Uv,
            0x16 => Self::UvPair,
            0x18 => Self::ShortBoneIndices,
            0x1A => Self::Short4toFloat4A,
            0x1C => Self::Byte4E,
            0x2E => Self::Short4toFloat4B,
            other => Self::Unknown(other),
        }
    }
}

/// Single member descriptor in a `FLVER2` `BufferLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlverLayoutMember {
    pub unk00: i32,
    pub struct_offset: usize,
    pub data_type: FlverLayoutType,
    pub semantic: FlverLayoutSemantic,
    pub semantic_index: u32,
}

/// Texture slot binding attached to a [`FlverMaterial`].
#[derive(Debug, Clone, PartialEq)]
pub struct FlverTextureSlot {
    pub slot_type: String,
    pub path: String,
    pub scale: Vec2,
}

impl FlverTextureSlot {
    /// Extracts the normalized lowercase texture filename stem (without directory or extension).
    pub fn texture_stem(&self) -> Option<String> {
        normalized_texture_stem(&self.path)
    }
}

/// Shared normalization for FLVER paths and TPF entry names.
pub fn normalized_texture_stem(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let file = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    // TPF entries can already be extensionless stems containing dots.
    let mut stem = file.trim().to_ascii_lowercase();
    if let Some((name, "dds" | "tga" | "png" | "bmp" | "psd" | "tif" | "tiff" | "jpg" | "jpeg")) =
        stem.rsplit_once('.')
    {
        stem.truncate(name.trim_end().len());
    }
    (!stem.is_empty()).then_some(stem)
}

/// Shared filter for diffuse slot paths and candidate TPF entry names.
pub fn normalized_diffuse_stem(path: &str) -> Option<String> {
    normalized_texture_stem(path).filter(|stem| !stem.ends_with("_n") && !stem.ends_with("_s"))
}

/// Material descriptor resolved with its texture slot bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct FlverMaterial {
    pub display_mask: Option<u8>,
    pub name: String,
    pub mtd_path: String,
    pub flags: i32,
    pub textures: Vec<FlverTextureSlot>,
}

fn gx_group(data: &[u8], offset: i32) -> Option<u8> {
    if offset <= 0 {
        return None;
    }
    let mut items = data.get(offset as usize..)?;
    while items.len() >= 12 {
        let word = |i: usize| i32::from_le_bytes(items[i..i + 4].try_into().unwrap());
        let id = word(0);
        let size = usize::try_from(word(8)).ok()?;
        if id == -1 || id == i32::MAX || size < 12 || size > items.len() {
            break;
        }
        if id == 1 && size >= 16 && (0..64).contains(&word(12)) {
            return Some(word(12) as u8);
        }
        items = &items[size..];
    }
    None
}

impl FlverMaterial {
    pub fn effective_display_group(&self) -> u8 {
        self.display_mask.unwrap_or(0)
    }

    /// Returns the lowercase texture stem for the first matching slot name (case-insensitive).
    pub fn texture_stem_for_slot(&self, slot: &str) -> Option<String> {
        self.textures
            .iter()
            .find(|t| t.slot_type.eq_ignore_ascii_case(slot))
            .and_then(FlverTextureSlot::texture_stem)
    }

    /// Returns the normalized stem and UV scale of the requested diffuse layer.
    pub fn diffuse_layer(&self, secondary: bool) -> Option<(String, Vec2)> {
        let names = if secondary {
            &[
                "g_DiffuseTexture2",
                "g_Diffuse2",
                "DiffuseTexture2",
                "Diffuse2",
            ][..]
        } else {
            &[
                "g_DiffuseTexture",
                "g_Diffuse",
                "g_DiffuseTexture1",
                "g_Diffuse1",
                "DiffuseTexture",
                "DiffuseTexture1",
                "Diffuse1",
                "Diffuse",
            ][..]
        };
        names.iter().find_map(|name| {
            self.textures
                .iter()
                .filter(|t| t.slot_type.trim().eq_ignore_ascii_case(name))
                .find_map(|t| {
                    let stem = normalized_diffuse_stem(&t.path)?;
                    let scale = if t.scale.is_finite() && t.scale != Vec2::ZERO {
                        t.scale
                    } else {
                        Vec2::ONE
                    };
                    Some((stem, scale))
                })
        })
    }

    pub fn diffuse_texture_stem(&self) -> Option<String> {
        self.diffuse_layer(false).map(|(stem, _)| stem)
    }

    /// Returns `true` when the `.mtd` shader name indicates alpha-cutout or alpha-tested foliage.
    pub fn uses_alpha_cutout(&self) -> bool {
        let file = self
            .mtd_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&self.mtd_path)
            .to_ascii_lowercase();
        file.contains("_alp") || file.contains("_edge") || file.contains("[decal]")
    }
}

/// Bone entry in a `FLVER2` skeleton hierarchy.
#[derive(Debug, Clone, PartialEq)]
pub struct FlverBone {
    pub name: String,
    pub parent_index: i16,
    pub child_index: i16,
    pub next_sibling_index: i16,
    pub prev_sibling_index: i16,
    pub translation: Vec3,
    pub rotation: Vec3,
    pub scale: Vec3,
}

impl FlverBone {
    pub fn matches_name(&self, name: &str) -> bool {
        fn key(s: &str) -> impl Iterator<Item = u8> + '_ {
            s.bytes()
                .filter(|c| !c.is_ascii_whitespace() && !matches!(c, b'_' | b'-' | 0))
                .map(|c| c.to_ascii_lowercase())
        }
        key(name).next().is_some() && key(name).eq(key(&self.name))
    }

    /// Converts the bone's local Euler rotation to a quaternion using DS2 SotFS intrinsic `YZX` order.
    pub fn local_rotation_quat(&self) -> Quat {
        Quat::from_euler(
            EulerRot::YZX,
            self.rotation.y,
            self.rotation.z,
            self.rotation.x,
        )
    }

    /// Computes the bone's local transform matrix relative to its parent bone.
    pub fn local_matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            self.scale,
            self.local_rotation_quat(),
            self.translation,
        )
    }
}

/// Unpacked vertex attributes in Dantelion Left-Handed Y-up space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlverVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub tangent: Vec4,
    pub uv0: Vec2,
    pub uv1: Vec2,
    pub color: Vec4,
    pub bone_indices: [u16; 4],
    pub bone_weights: [f32; 4],
}

impl Default for FlverVertex {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            normal: Vec3::Y,
            tangent: Vec4::new(1.0, 0.0, 0.0, 1.0),
            uv0: Vec2::ZERO,
            uv1: Vec2::ZERO,
            color: Vec4::ONE,
            bone_indices: [0; 4],
            bone_weights: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

/// Triangulated face set belonging to a [`FlverMesh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlverFaceSet {
    pub flags: u32,
    pub triangle_strip: bool,
    pub cull_backfaces: bool,
    pub indices: Vec<u32>,
}

impl FlverFaceSet {
    /// Returns `true` when this face set belongs to base LOD0 geometry (`flags & 0x8300_0000 == 0`).
    pub fn is_base_lod(&self) -> bool {
        (self.flags & 0x8300_0000) == 0
    }
}

/// Single submesh with unpacked vertices and triangulated face sets.
#[derive(Debug, Clone, PartialEq)]
pub struct FlverMesh {
    pub is_dynamic: bool,
    pub material_index: usize,
    pub default_bone_index: i32,
    pub bone_indices: Vec<i32>,
    pub vertices: Vec<FlverVertex>,
    pub face_sets: Vec<FlverFaceSet>,
}

impl FlverMesh {
    /// Remaps a vertex's compact per-mesh bone indices to global skeleton bone indices via
    /// `self.bone_indices` when populated (used by dynamic armor/weapon meshes).
    ///
    /// Rigid submeshes (`!self.is_dynamic`) or unweighted vertices fall back to
    /// `self.default_bone_index`.
    pub fn resolve_vertex_skinning(&self, vertex: &FlverVertex) -> ([u16; 4], [f32; 4]) {
        let fallback = u16::try_from(self.default_bone_index).unwrap_or(0);
        let rigid = ([fallback, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
        if !self.is_dynamic {
            return rigid;
        }
        let mut out_idx = [0; 4];
        let mut out_w = [0.; 4];
        for (i, &weight) in vertex.bone_weights.iter().enumerate() {
            if !weight.is_finite() || weight <= 0. {
                continue;
            }
            let local = vertex.bone_indices[i];
            let index = if self.bone_indices.is_empty() {
                local
            } else if let Some(global) = self
                .bone_indices
                .get(usize::from(local))
                .and_then(|&b| u16::try_from(b).ok())
            {
                global
            } else {
                continue;
            };
            out_idx[i] = index;
            out_w[i] = weight;
        }
        let sum: f32 = out_w.iter().sum();
        if sum <= 0. || !sum.is_finite() {
            return rigid;
        }
        let out_w = out_w.map(|w| w / sum);
        (out_idx, out_w)
    }
}

/// Fully decoded `FLVER2` 3D model.
#[derive(Debug, Clone, PartialEq)]
pub struct Flver2 {
    pub header: FlverHeader,
    pub unicode: bool,
    pub dummies: Vec<FlverDummy>,
    pub materials: Vec<FlverMaterial>,
    pub bones: Vec<FlverBone>,
    pub meshes: Vec<FlverMesh>,
}

#[derive(Debug, Clone, Copy)]
struct RawMaterial {
    display_mask: Option<u8>,
    name_offset: u32,
    mtd_offset: u32,
    texture_count: i32,
    texture_index: i32,
    flags: i32,
}

#[derive(Debug, Clone, Copy)]
struct RawMesh {
    is_dynamic: bool,
    material_index: i32,
    default_bone_index: i32,
    bone_count: i32,
    bone_indices_offset: i32,
    face_set_count: i32,
    face_set_indices_offset: i32,
    vertex_buffer_count: i32,
    vertex_buffer_indices_offset: i32,
}

#[derive(Debug, Clone, Copy)]
struct RawFaceSet {
    flags: u32,
    triangle_strip: bool,
    cull_backfaces: bool,
    index_count: i32,
    index_offset: u32,
    index_size: i32,
    vertex_index_bits: u8,
}

#[derive(Debug, Clone, Copy)]
struct RawVertexBuffer {
    layout_index: i32,
    vertex_size: usize,
    vertex_count: usize,
    buffer_size: usize,
    buffer_offset: usize,
}

impl Flver2 {
    /// Parses a `FLVER2` (or `.flv.dcx` / `.flver.dcx`) container, unpacking all vertices,
    /// triangulating all face sets, and resolving material texture slots.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::parse_with_layouts(bytes, |_| {})
    }

    /// Inspect each buffer layout while parsing, without retaining metadata on loaded models.
    pub fn parse_with_layouts(
        bytes: &[u8],
        mut inspect: impl FnMut(&[FlverLayoutMember]),
    ) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        let header = FlverHeader::parse(&data)?;
        if !(0x20000..0x30000).contains(&header.version) {
            return Err(FormatError::UnsupportedVersion {
                format: "FLVER2",
                version: format!("0x{:X}", header.version),
            });
        }

        let mut cursor = BinaryCursor::new(&data);
        cursor.seek(0x40, "FLVER2 extended header")?;
        let _true_face_count = cursor.read_i32_le("FLVER2 true_face_count")?;
        let _total_face_count = cursor.read_i32_le("FLVER2 total_face_count")?;
        let hdr_vertex_index_size = cursor.read_u8("FLVER2 vertex_index_size")?;
        let unicode = cursor.read_u8("FLVER2 unicode")? != 0;
        let _unk4a = cursor.read_u16_le("FLVER2 unk4a")?;
        let _unk4c = cursor.read_i32_le("FLVER2 unk4c")?;
        let face_set_count = cursor.read_i32_le("FLVER2 face_set_count")?;
        let buffer_layout_count = cursor.read_i32_le("FLVER2 buffer_layout_count")?;
        let texture_count = cursor.read_i32_le("FLVER2 texture_count")?;
        cursor.seek(0x80, "FLVER2 tables")?;

        // 1. Dummies (64 bytes each)
        let dummy_count = validate_non_neg(header.dummy_count, "dummy_count")?;
        let mut dummies = Vec::with_capacity(dummy_count);
        for _ in 0..dummy_count {
            let px = cursor.read_f32_le("FLVER2 dummy px")?;
            let py = cursor.read_f32_le("FLVER2 dummy py")?;
            let pz = cursor.read_f32_le("FLVER2 dummy pz")?;
            let color_bgra = cursor.read_array::<4>("FLVER2 dummy color_bgra")?;
            let fx = cursor.read_f32_le("FLVER2 dummy fx")?;
            let fy = cursor.read_f32_le("FLVER2 dummy fy")?;
            let fz = cursor.read_f32_le("FLVER2 dummy fz")?;
            let reference_id = cursor.read_i16_le("FLVER2 dummy reference_id")?;
            let parent_bone_index = cursor.read_i16_le("FLVER2 dummy parent_bone_index")?;
            let ux = cursor.read_f32_le("FLVER2 dummy ux")?;
            let uy = cursor.read_f32_le("FLVER2 dummy uy")?;
            let uz = cursor.read_f32_le("FLVER2 dummy uz")?;
            let attach_bone_index = cursor.read_i16_le("FLVER2 dummy attach_bone_index")?;
            let flag_unk2e = cursor.read_u8("FLVER2 dummy flag_unk2e")?;
            let use_upward_vector = cursor.read_u8("FLVER2 dummy use_upward_vector")? != 0;
            let _pad = cursor.read_bytes(16, "FLVER2 dummy pad")?;
            dummies.push(FlverDummy {
                position: Vec3::new(px, py, pz),
                color_bgra,
                forward: Vec3::new(fx, fy, fz),
                reference_id,
                parent_bone_index,
                upward: Vec3::new(ux, uy, uz),
                attach_bone_index,
                flag_unk2e,
                use_upward_vector,
            });
        }

        // 2. Materials (32 bytes each)
        let mat_count = validate_non_neg(header.material_count, "material_count")?;
        let mut raw_materials = Vec::with_capacity(mat_count);
        for _ in 0..mat_count {
            let name_offset = cursor.read_u32_le("FLVER2 mat name_offset")?;
            let mtd_offset = cursor.read_u32_le("FLVER2 mat mtd_offset")?;
            let tex_count = cursor.read_i32_le("FLVER2 mat texture_count")?;
            let tex_index = cursor.read_i32_le("FLVER2 mat texture_index")?;
            let flags = cursor.read_i32_le("FLVER2 mat flags")?;
            let gx_offset = cursor.read_i32_le("FLVER2 mat gx_offset")?;
            let _unk18 = cursor.read_i32_le("FLVER2 mat unk18")?;
            let _unk1c = cursor.read_i32_le("FLVER2 mat unk1c")?;
            raw_materials.push(RawMaterial {
                display_mask: gx_group(&data, gx_offset),
                name_offset,
                mtd_offset,
                texture_count: tex_count,
                texture_index: tex_index,
                flags,
            });
        }

        // 3. Bones (128 bytes each)
        let bone_count = validate_non_neg(header.bone_count, "bone_count")?;
        let mut bones = Vec::with_capacity(bone_count);
        for _ in 0..bone_count {
            let tx = cursor.read_f32_le("FLVER2 bone tx")?;
            let ty = cursor.read_f32_le("FLVER2 bone ty")?;
            let tz = cursor.read_f32_le("FLVER2 bone tz")?;
            let name_offset = cursor.read_u32_le("FLVER2 bone name_offset")?;
            let rx = cursor.read_f32_le("FLVER2 bone rx")?;
            let ry = cursor.read_f32_le("FLVER2 bone ry")?;
            let rz = cursor.read_f32_le("FLVER2 bone rz")?;
            let parent_index = cursor.read_i16_le("FLVER2 bone parent_index")?;
            let child_index = cursor.read_i16_le("FLVER2 bone child_index")?;
            let sx = cursor.read_f32_le("FLVER2 bone sx")?;
            let sy = cursor.read_f32_le("FLVER2 bone sy")?;
            let sz = cursor.read_f32_le("FLVER2 bone sz")?;
            let next_sibling_index = cursor.read_i16_le("FLVER2 bone next_sibling_index")?;
            let prev_sibling_index = cursor.read_i16_le("FLVER2 bone prev_sibling_index")?;
            let _rest = cursor.read_bytes(128 - 48, "FLVER2 bone tail")?;
            let name = read_flver_string(&cursor, name_offset as usize, unicode)?;
            bones.push(FlverBone {
                name,
                parent_index,
                child_index,
                next_sibling_index,
                prev_sibling_index,
                translation: Vec3::new(tx, ty, tz),
                rotation: Vec3::new(rx, ry, rz),
                scale: Vec3::new(sx, sy, sz),
            });
        }

        // 4. Meshes (48 bytes each)
        let mesh_count = validate_non_neg(header.mesh_count, "mesh_count")?;
        let mut raw_meshes = Vec::with_capacity(mesh_count);
        for _ in 0..mesh_count {
            let is_dynamic = cursor.read_u8("FLVER2 mesh is_dynamic")? != 0;
            let _pad = cursor.read_bytes(3, "FLVER2 mesh pad")?;
            let material_index = cursor.read_i32_le("FLVER2 mesh material_index")?;
            let _unk08 = cursor.read_i32_le("FLVER2 mesh unk08")?;
            let _unk0c = cursor.read_i32_le("FLVER2 mesh unk0c")?;
            let default_bone_index = cursor.read_i32_le("FLVER2 mesh default_bone_index")?;
            let bone_count = cursor.read_i32_le("FLVER2 mesh bone_count")?;
            let _bounding_box_offset = cursor.read_i32_le("FLVER2 mesh bbox_offset")?;
            let bone_indices_offset = cursor.read_i32_le("FLVER2 mesh bone_indices_offset")?;
            let fs_cnt = cursor.read_i32_le("FLVER2 mesh face_set_count")?;
            let fs_off = cursor.read_i32_le("FLVER2 mesh face_set_indices_offset")?;
            let vb_cnt = cursor.read_i32_le("FLVER2 mesh vb_count")?;
            let vb_off = cursor.read_i32_le("FLVER2 mesh vb_indices_offset")?;
            raw_meshes.push(RawMesh {
                is_dynamic,
                material_index,
                default_bone_index,
                bone_count,
                bone_indices_offset,
                face_set_count: fs_cnt,
                face_set_indices_offset: fs_off,
                vertex_buffer_count: vb_cnt,
                vertex_buffer_indices_offset: vb_off,
            });
        }

        // 5. FaceSets (32 bytes for version < 0x20015, 48 bytes for >= 0x20015)
        let fs_count = validate_non_neg(face_set_count, "face_set_count")?;
        let mut raw_face_sets = Vec::with_capacity(fs_count);
        for _ in 0..fs_count {
            let flags = cursor.read_u32_le("FLVER2 faceset flags")?;
            let triangle_strip = cursor.read_u8("FLVER2 faceset triangle_strip")? != 0;
            let cull_backfaces = cursor.read_u8("FLVER2 faceset cull_backfaces")? != 0;
            let _unk06 = cursor.read_i16_le("FLVER2 faceset unk06")?;
            let index_count = cursor.read_i32_le("FLVER2 faceset index_count")?;
            let index_offset = cursor.read_u32_le("FLVER2 faceset index_offset")?;
            let index_size = cursor.read_i32_le("FLVER2 faceset index_size")?;
            let _pad1 = cursor.read_bytes(12, "FLVER2 faceset pad1")?;
            let fs_bits = if header.version >= 0x20015 {
                let bits = cursor.read_i32_le("FLVER2 faceset vertex_index_bits")?;
                let _pad2 = cursor.read_bytes(12, "FLVER2 faceset pad2")?;
                bits
            } else {
                0
            };
            let vertex_index_bits = if fs_bits == 16 || fs_bits == 32 {
                fs_bits as u8
            } else if hdr_vertex_index_size == 16 || hdr_vertex_index_size == 32 {
                hdr_vertex_index_size
            } else if index_count > 0 && index_size == index_count * 4 {
                32
            } else {
                16
            };
            raw_face_sets.push(RawFaceSet {
                flags,
                triangle_strip,
                cull_backfaces,
                index_count,
                index_offset,
                index_size,
                vertex_index_bits,
            });
        }

        // 6. VertexBuffers (32 bytes each)
        let vb_count = validate_non_neg(header.vertex_buffer_count, "vertex_buffer_count")?;
        let mut raw_vbs = Vec::with_capacity(vb_count);
        for _ in 0..vb_count {
            let _buffer_index = cursor.read_i32_le("FLVER2 vb buffer_index")?;
            let layout_index = cursor.read_i32_le("FLVER2 vb layout_index")?;
            let vertex_size = validate_non_neg(
                cursor.read_i32_le("FLVER2 vb vertex_size")?,
                "vb vertex_size",
            )?;
            let vertex_count = validate_non_neg(
                cursor.read_i32_le("FLVER2 vb vertex_count")?,
                "vb vertex_count",
            )?;
            let _unk10 = cursor.read_i32_le("FLVER2 vb unk10")?;
            let _unk14 = cursor.read_i32_le("FLVER2 vb unk14")?;
            let buffer_size = validate_non_neg(
                cursor.read_i32_le("FLVER2 vb buffer_size")?,
                "vb buffer_size",
            )?;
            let buffer_offset = cursor.read_u32_le("FLVER2 vb buffer_offset")? as usize;
            raw_vbs.push(RawVertexBuffer {
                layout_index,
                vertex_size,
                vertex_count,
                buffer_size,
                buffer_offset,
            });
        }

        // 7. BufferLayouts (16 bytes each)
        let bl_count = validate_non_neg(buffer_layout_count, "buffer_layout_count")?;
        let mut layouts = Vec::with_capacity(bl_count);
        for _ in 0..bl_count {
            let member_count = validate_non_neg(
                cursor.read_i32_le("FLVER2 layout member_count")?,
                "layout member_count",
            )?;
            let _unk04 = cursor.read_i32_le("FLVER2 layout unk04")?;
            let _unk08 = cursor.read_i32_le("FLVER2 layout unk08")?;
            let members_offset = cursor.read_u32_le("FLVER2 layout members_offset")? as usize;
            let mut mcursor = BinaryCursor::new(&data);
            mcursor.seek(members_offset, "FLVER2 layout members")?;
            let mut members = Vec::with_capacity(member_count);
            for _ in 0..member_count {
                let unk00 = mcursor.read_i32_le("FLVER2 member unk00")?;
                let struct_offset = validate_non_neg(
                    mcursor.read_i32_le("FLVER2 member struct_offset")?,
                    "member struct_offset",
                )?;
                let data_type =
                    FlverLayoutType::from_raw(mcursor.read_u32_le("FLVER2 member type")?);
                let semantic =
                    FlverLayoutSemantic::from_raw(mcursor.read_u32_le("FLVER2 member semantic")?);
                let semantic_index = mcursor.read_u32_le("FLVER2 member index")?;
                members.push(FlverLayoutMember {
                    unk00,
                    struct_offset,
                    data_type,
                    semantic,
                    semantic_index,
                });
            }
            inspect(&members);
            layouts.push(members);
        }

        // 8. Textures (32 bytes each)
        let tex_count = validate_non_neg(texture_count, "texture_count")?;
        let mut raw_textures = Vec::with_capacity(tex_count);
        for _ in 0..tex_count {
            let path_offset = cursor.read_u32_le("FLVER2 tex path_offset")? as usize;
            let type_offset = cursor.read_u32_le("FLVER2 tex type_offset")? as usize;
            let scx = cursor.read_f32_le("FLVER2 tex scale.x")?;
            let scy = cursor.read_f32_le("FLVER2 tex scale.y")?;
            let _tail = cursor.read_bytes(16, "FLVER2 tex tail")?;
            let path = read_flver_string(&cursor, path_offset, unicode)?;
            let slot_type = read_flver_string(&cursor, type_offset, unicode)?;
            raw_textures.push(FlverTextureSlot {
                slot_type,
                path,
                scale: Vec2::new(scx, scy),
            });
        }

        // Resolve materials
        let mut materials = Vec::with_capacity(raw_materials.len());
        for rm in raw_materials {
            let name = read_flver_string(&cursor, rm.name_offset as usize, unicode)?;
            let mtd_path = read_flver_string(&cursor, rm.mtd_offset as usize, unicode)?;
            let start = usize::try_from(rm.texture_index).unwrap_or(raw_textures.len());
            let count = usize::try_from(rm.texture_count.max(0)).unwrap_or(0);
            let end = start.saturating_add(count).min(raw_textures.len());
            let textures = if start < end {
                raw_textures[start..end].to_vec()
            } else {
                Vec::new()
            };
            materials.push(FlverMaterial {
                display_mask: rm.display_mask,
                name,
                mtd_path,
                flags: rm.flags,
                textures,
            });
        }

        // Unpack meshes
        let data_base = header.data_offset as usize;
        let mut meshes = Vec::with_capacity(raw_meshes.len());
        for rm in raw_meshes {
            let bone_indices = read_i32_array(
                &data,
                rm.bone_indices_offset,
                rm.bone_count,
                "FLVER2 mesh bones",
            )?;
            let fs_indices = read_i32_array(
                &data,
                rm.face_set_indices_offset,
                rm.face_set_count,
                "FLVER2 mesh facesets",
            )?;
            let vb_indices = read_i32_array(
                &data,
                rm.vertex_buffer_indices_offset,
                rm.vertex_buffer_count,
                "FLVER2 mesh vertex buffers",
            )?;

            let mut vertices = Vec::new();
            for &vb_idx in &vb_indices {
                let vb =
                    raw_vbs
                        .get(vb_idx as usize)
                        .ok_or_else(|| FormatError::MalformedRecord {
                            format: "FLVER2",
                            detail: format!("vertex buffer index {vb_idx} out of range"),
                        })?;
                let layout = layouts.get(vb.layout_index as usize).ok_or_else(|| {
                    FormatError::MalformedRecord {
                        format: "FLVER2",
                        detail: format!("buffer layout index {} out of range", vb.layout_index),
                    }
                })?;
                unpack_vertex_buffer(&data, data_base, header.version, vb, layout, &mut vertices)?;
            }

            // Reject invalid global slots before discarding the skeleton size.
            if rm.is_dynamic {
                for vertex in &mut vertices {
                    for (&local, weight) in vertex.bone_indices.iter().zip(&mut vertex.bone_weights)
                    {
                        let global = if bone_indices.is_empty() {
                            i32::from(local)
                        } else {
                            bone_indices.get(usize::from(local)).copied().unwrap_or(-1)
                        };
                        if global as usize >= bones.len() {
                            *weight = 0.;
                        }
                    }
                }
            }
            let vertex_len = vertices.len() as u32;
            let mut face_sets = Vec::with_capacity(fs_indices.len());
            for &fs_idx in &fs_indices {
                let rfs = raw_face_sets.get(fs_idx as usize).ok_or_else(|| {
                    FormatError::MalformedRecord {
                        format: "FLVER2",
                        detail: format!("face set index {fs_idx} out of range"),
                    }
                })?;
                face_sets.push(triangulate_face_set(&data, data_base, rfs, vertex_len)?);
            }

            meshes.push(FlverMesh {
                is_dynamic: rm.is_dynamic,
                material_index: usize::try_from(rm.material_index.max(0)).unwrap_or(0),
                default_bone_index: rm.default_bone_index,
                bone_indices,
                vertices,
                face_sets,
            });
        }

        Ok(Self {
            header,
            unicode,
            dummies,
            materials,
            bones,
            meshes,
        })
    }

    /// Computes bind-pose world matrices for every bone by walking parent indices top-down.
    pub fn compute_bind_pose_matrices(&self) -> Vec<Mat4> {
        let local: Vec<Mat4> = self.bones.iter().map(FlverBone::local_matrix).collect();
        self.compute_world_bones_from_local(&local)
    }

    /// Computes inverse bind-pose matrices (`bind_world[i].inverse()`) for every bone.
    pub fn compute_inverse_bind_pose_matrices(&self) -> Vec<Mat4> {
        self.compute_bind_pose_matrices()
            .into_iter()
            .map(|m| m.inverse())
            .collect()
    }

    /// Computes world-space bone matrices from an array of local bone transforms.
    /// Handles arbitrary parent ordering via memoized recursion with cycle protection.
    pub fn compute_world_bones_from_local(&self, local_transforms: &[Mat4]) -> Vec<Mat4> {
        Self::world_from_locals(&self.bones, local_transforms)
    }

    fn world_from_locals(bones: &[FlverBone], local_transforms: &[Mat4]) -> Vec<Mat4> {
        let n = bones.len();
        let mut world: Vec<Option<Mat4>> = vec![None; n];
        let mut visiting = vec![false; n];

        fn resolve(
            idx: usize,
            bones: &[FlverBone],
            locals: &[Mat4],
            world: &mut [Option<Mat4>],
            visiting: &mut [bool],
        ) -> Mat4 {
            if let Some(m) = world[idx] {
                return m;
            }
            if visiting[idx] {
                return locals
                    .get(idx)
                    .copied()
                    .unwrap_or_else(|| bones[idx].local_matrix());
            }
            visiting[idx] = true;
            let local = locals
                .get(idx)
                .copied()
                .unwrap_or_else(|| bones[idx].local_matrix());
            let parent = bones[idx].parent_index;
            let result = if parent >= 0 && (parent as usize) < bones.len() {
                resolve(parent as usize, bones, locals, world, visiting) * local
            } else {
                local
            };
            visiting[idx] = false;
            world[idx] = Some(result);
            result
        }

        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(resolve(
                i,
                bones,
                local_transforms,
                &mut world,
                &mut visiting,
            ));
        }
        out
    }

    /// Computes the linear blend skinning palette: `skin[i] = animated_world[i] * inverse_bind[i]`.
    pub fn compute_skinning_matrices(
        &self,
        animated_world: &[Mat4],
        inverse_bind: &[Mat4],
    ) -> Vec<Mat4> {
        let n = self.bones.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let anim = animated_world.get(i).copied().unwrap_or(Mat4::IDENTITY);
            let inv = inverse_bind.get(i).copied().unwrap_or(Mat4::IDENTITY);
            out.push(anim * inv);
        }
        out
    }

    /// Returns all `Dummy` attachment points matching `reference_id`.
    pub fn dummies_by_reference_id(&self, reference_id: i16) -> Vec<&FlverDummy> {
        self.dummies
            .iter()
            .filter(|d| d.reference_id == reference_id)
            .collect()
    }

    /// Computes a `Dummy` attachment point's world-space transform given animated bone world matrices.
    pub fn dummy_world_matrix(&self, dummy: &FlverDummy, animated_world: &[Mat4]) -> Mat4 {
        let parent_world = if dummy.parent_bone_index >= 0 {
            animated_world
                .get(dummy.parent_bone_index as usize)
                .copied()
                .unwrap_or(Mat4::IDENTITY)
        } else {
            Mat4::IDENTITY
        };
        parent_world * dummy.local_matrix()
    }

    /// Resolves the first `Dummy` matching `reference_id` and returns its world-space matrix.
    pub fn socket_world_matrix(&self, reference_id: i16, animated_world: &[Mat4]) -> Option<Mat4> {
        let dummy = self
            .dummies
            .iter()
            .find(|d| d.reference_id == reference_id)?;
        Some(self.dummy_world_matrix(dummy, animated_world))
    }

    /// Builds a skinning palette for a part skeleton (e.g. armor piece) retargeted onto a master
    /// character skeleton (e.g. `c0001.flv`) by matching bone names.
    ///
    /// Extra child bones present only on the part (e.g. face or cloth bones) inherit the animated
    /// skinning delta of their nearest matched ancestor.
    pub fn retarget_skinning_from_master(
        &self,
        master_bones: &[FlverBone],
        master_animated_world: &[Mat4],
    ) -> Vec<Mat4> {
        let bind = Self::world_from_locals(master_bones, &[]);
        let palette: Vec<_> = master_animated_world
            .iter()
            .zip(bind)
            .map(|(&anim, rest)| {
                if anim == rest {
                    Mat4::IDENTITY
                } else {
                    anim * rest.inverse()
                }
            })
            .collect();
        self.master_palette_indices(master_bones)
            .into_iter()
            .map(|slot| {
                slot.and_then(|i| palette.get(i).copied())
                    .unwrap_or(Mat4::IDENTITY)
            })
            .collect()
    }

    /// Apply the same model-space skinning delta to all parts sharing a bone.
    /// For an unmapped child with bind local L, (A * L) * (B * L)^-1
    /// equals A * B^-1. Inheriting the parent palette preserves L exactly,
    /// including when the part omits ancestors or has a different bind pivot.
    pub fn master_palette_indices(&self, master_bones: &[FlverBone]) -> Vec<Option<usize>> {
        self.palette_indices(|bone| master_bones.iter().position(|b| b.matches_name(&bone.name)))
    }

    /// Resolve each slot directly against a rig, inheriting the nearest mapped ancestor.
    pub fn palette_indices(
        &self,
        lookup: impl Fn(&FlverBone) -> Option<usize>,
    ) -> Vec<Option<usize>> {
        let mapped: Vec<_> = self.bones.iter().map(lookup).collect();
        (0..self.bones.len())
            .map(|mut i| {
                // Bound the walk even for malformed cyclic hierarchies.
                for _ in 0..self.bones.len() {
                    if mapped[i].is_some() {
                        return mapped[i];
                    }
                    let parent = self.bones[i].parent_index as usize;
                    if parent >= self.bones.len() {
                        break;
                    }
                    i = parent;
                }
                None
            })
            .collect()
    }
}

fn validate_non_neg(value: i32, field: &'static str) -> Result<usize, FormatError> {
    usize::try_from(value).map_err(|_| FormatError::MalformedRecord {
        format: "FLVER2",
        detail: format!("negative {field}: {value}"),
    })
}

fn read_flver_string(
    cursor: &BinaryCursor<'_>,
    offset: usize,
    unicode: bool,
) -> Result<String, FormatError> {
    if unicode {
        cursor.read_utf16le_at(offset, "FLVER2 string")
    } else {
        cursor.read_cstring_at(offset, "FLVER2 string")
    }
}

fn read_i32_array(
    data: &[u8],
    offset: i32,
    count: i32,
    context: &'static str,
) -> Result<Vec<i32>, FormatError> {
    if count <= 0 || offset < 0 {
        return Ok(Vec::new());
    }
    let mut cursor = BinaryCursor::new(data);
    cursor.seek(offset as usize, context)?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        out.push(cursor.read_i32_le(context)?);
    }
    Ok(out)
}

fn unpack_vertex_buffer(
    data: &[u8],
    data_base: usize,
    version: u32,
    vb: &RawVertexBuffer,
    layout: &[FlverLayoutMember],
    out_vertices: &mut Vec<FlverVertex>,
) -> Result<(), FormatError> {
    let start = data_base
        .checked_add(vb.buffer_offset)
        .ok_or(FormatError::UnexpectedEof {
            context: "FLVER2 vertex buffer offset",
            offset: data_base,
            needed: vb.buffer_offset,
        })?;
    let required = vb
        .vertex_count
        .checked_mul(vb.vertex_size)
        .ok_or(FormatError::UnexpectedEof {
            context: "FLVER2 vertex buffer size",
            offset: start,
            needed: usize::MAX,
        })?
        .max(vb.buffer_size);
    let end = start
        .checked_add(required)
        .ok_or(FormatError::UnexpectedEof {
            context: "FLVER2 vertex buffer",
            offset: start,
            needed: required,
        })?;
    if end > data.len() {
        return Err(FormatError::UnexpectedEof {
            context: "FLVER2 vertex buffer",
            offset: data.len(),
            needed: end - data.len(),
        });
    }

    // Packed UVs gained an extra fractional bit in FLVER 0x2000F,
    // including SotFS (0x20010). Float UVs are already in texture units.
    let uv_divisor = if version >= 0x2000f { 2048.0 } else { 1024.0 };
    let buf = &data[start..end];
    if vb.vertex_count > out_vertices.len() {
        out_vertices.resize(vb.vertex_count, FlverVertex::default());
    }

    for (vi, dst) in out_vertices.iter_mut().take(vb.vertex_count).enumerate() {
        let v_base = vi * vb.vertex_size;
        let v_slice = &buf[v_base..v_base + vb.vertex_size];
        for member in layout {
            let off = member.struct_offset;
            match (member.semantic, member.data_type) {
                (FlverLayoutSemantic::Position, FlverLayoutType::Float3) => {
                    dst.position = read_vec3(v_slice, off)?;
                }
                (FlverLayoutSemantic::Position, FlverLayoutType::Float4) => {
                    let v = read_vec4(v_slice, off)?;
                    dst.position = v.truncate();
                }
                (FlverLayoutSemantic::Normal, FlverLayoutType::Float3) => {
                    dst.normal = read_vec3(v_slice, off)?.normalize_or(Vec3::Y);
                }
                (FlverLayoutSemantic::Normal, FlverLayoutType::Float4) => {
                    dst.normal = read_vec4(v_slice, off)?.truncate().normalize_or(Vec3::Y);
                }
                (
                    FlverLayoutSemantic::Normal,
                    FlverLayoutType::Byte4A
                    | FlverLayoutType::Byte4B
                    | FlverLayoutType::Byte4C
                    | FlverLayoutType::Byte4E,
                ) => {
                    let b = read_bytes4(v_slice, off)?;
                    let n = Vec3::new(
                        (f32::from(b[0]) - 127.0) / 127.0,
                        (f32::from(b[1]) - 127.0) / 127.0,
                        (f32::from(b[2]) - 127.0) / 127.0,
                    );
                    dst.normal = n.normalize_or(Vec3::Y);
                }
                (
                    FlverLayoutSemantic::Normal,
                    FlverLayoutType::Short4toFloat4A | FlverLayoutType::Short4toFloat4B,
                ) => {
                    let s = read_i16x4(v_slice, off)?;
                    let n = Vec3::new(
                        f32::from(s[0]) / 32767.0,
                        f32::from(s[1]) / 32767.0,
                        f32::from(s[2]) / 32767.0,
                    );
                    dst.normal = n.normalize_or(Vec3::Y);
                }
                (
                    FlverLayoutSemantic::Tangent,
                    FlverLayoutType::Byte4A
                    | FlverLayoutType::Byte4B
                    | FlverLayoutType::Byte4C
                    | FlverLayoutType::Byte4E,
                ) => {
                    let b = read_bytes4(v_slice, off)?;
                    dst.tangent = Vec4::new(
                        (f32::from(b[0]) - 127.0) / 127.0,
                        (f32::from(b[1]) - 127.0) / 127.0,
                        (f32::from(b[2]) - 127.0) / 127.0,
                        (f32::from(b[3]) - 127.0) / 127.0,
                    );
                }
                (FlverLayoutSemantic::Uv, ty) if member.semantic_index <= 1 => {
                    // DirectX DDS and wgpu both use +V down. Preserve signed tiling.
                    let packed = |offset| -> Result<Vec2, FormatError> {
                        let [u, v] = read_i16x2(v_slice, offset)?;
                        Ok(Vec2::new(f32::from(u), f32::from(v)) / uv_divisor)
                    };
                    let uv = match ty {
                        FlverLayoutType::Uv
                        | FlverLayoutType::Byte4C
                        | FlverLayoutType::Short2toFloat2 => packed(off)?,
                        FlverLayoutType::UvPair => {
                            if member.semantic_index == 0 {
                                dst.uv1 = packed(off + 4)?;
                            }
                            packed(off)?
                        }
                        FlverLayoutType::Float2 | FlverLayoutType::Float3 => {
                            read_vec2(v_slice, off)?
                        }
                        FlverLayoutType::Float4 => {
                            if member.semantic_index == 0 {
                                dst.uv1 = read_vec2(v_slice, off + 8)?;
                            }
                            read_vec2(v_slice, off)?
                        }
                        _ => continue,
                    };
                    if member.semantic_index == 0 {
                        dst.uv0 = uv;
                    } else {
                        dst.uv1 = uv;
                    }
                }
                (
                    FlverLayoutSemantic::VertexColor,
                    FlverLayoutType::Byte4A
                    | FlverLayoutType::Byte4B
                    | FlverLayoutType::Byte4C
                    | FlverLayoutType::Byte4E,
                ) if member.semantic_index == 0 => {
                    let b = read_bytes4(v_slice, off)?;
                    dst.color = Vec4::new(
                        f32::from(b[0]) / 255.0,
                        f32::from(b[1]) / 255.0,
                        f32::from(b[2]) / 255.0,
                        f32::from(b[3]) / 255.0,
                    );
                }
                (FlverLayoutSemantic::VertexColor, FlverLayoutType::Float4)
                    if member.semantic_index == 0 =>
                {
                    dst.color = read_vec4(v_slice, off)?;
                }
                (
                    FlverLayoutSemantic::BoneIndices,
                    FlverLayoutType::Byte4A
                    | FlverLayoutType::Byte4B
                    | FlverLayoutType::Byte4C
                    | FlverLayoutType::Byte4E,
                ) => {
                    let b = read_bytes4(v_slice, off)?;
                    dst.bone_indices = [
                        u16::from(b[0]),
                        u16::from(b[1]),
                        u16::from(b[2]),
                        u16::from(b[3]),
                    ];
                }
                (FlverLayoutSemantic::BoneIndices, FlverLayoutType::ShortBoneIndices) => {
                    let s = read_u16x4(v_slice, off)?;
                    dst.bone_indices = s;
                }
                (FlverLayoutSemantic::BoneWeights, FlverLayoutType::Byte4A) => {
                    dst.bone_weights =
                        read_bytes4(v_slice, off)?.map(|v| f32::from((v as i8).max(0)) / 127.);
                }
                (
                    FlverLayoutSemantic::BoneWeights,
                    FlverLayoutType::Byte4B | FlverLayoutType::Byte4C | FlverLayoutType::Byte4E,
                ) => {
                    dst.bone_weights = read_bytes4(v_slice, off)?.map(|v| f32::from(v) / 255.);
                }
                (
                    FlverLayoutSemantic::BoneWeights,
                    FlverLayoutType::Short2toFloat2
                    | FlverLayoutType::Short4toFloat4A
                    | FlverLayoutType::Short4toFloat4B,
                ) => {
                    dst.bone_weights =
                        read_i16x4(v_slice, off)?.map(|v| f32::from(v.max(0)) / 32767.);
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn read_bytes4(buf: &[u8], off: usize) -> Result<[u8; 4], FormatError> {
    let slice = buf.get(off..off + 4).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex attribute",
        offset: off,
        needed: 4,
    })?;
    Ok([slice[0], slice[1], slice[2], slice[3]])
}

fn read_i16x2(buf: &[u8], off: usize) -> Result<[i16; 2], FormatError> {
    let slice = buf.get(off..off + 4).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex i16x2",
        offset: off,
        needed: 4,
    })?;
    Ok([
        i16::from_le_bytes([slice[0], slice[1]]),
        i16::from_le_bytes([slice[2], slice[3]]),
    ])
}

fn read_i16x4(buf: &[u8], off: usize) -> Result<[i16; 4], FormatError> {
    let slice = buf.get(off..off + 8).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex i16x4",
        offset: off,
        needed: 8,
    })?;
    Ok([
        i16::from_le_bytes([slice[0], slice[1]]),
        i16::from_le_bytes([slice[2], slice[3]]),
        i16::from_le_bytes([slice[4], slice[5]]),
        i16::from_le_bytes([slice[6], slice[7]]),
    ])
}

fn read_u16x4(buf: &[u8], off: usize) -> Result<[u16; 4], FormatError> {
    let slice = buf.get(off..off + 8).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex u16x4",
        offset: off,
        needed: 8,
    })?;
    Ok([
        u16::from_le_bytes([slice[0], slice[1]]),
        u16::from_le_bytes([slice[2], slice[3]]),
        u16::from_le_bytes([slice[4], slice[5]]),
        u16::from_le_bytes([slice[6], slice[7]]),
    ])
}

fn read_vec2(buf: &[u8], off: usize) -> Result<Vec2, FormatError> {
    let s = buf.get(off..off + 8).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex vec2",
        offset: off,
        needed: 8,
    })?;
    Ok(Vec2::new(
        f32::from_le_bytes(s[0..4].try_into().unwrap()),
        f32::from_le_bytes(s[4..8].try_into().unwrap()),
    ))
}

fn read_vec3(buf: &[u8], off: usize) -> Result<Vec3, FormatError> {
    let s = buf.get(off..off + 12).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex vec3",
        offset: off,
        needed: 12,
    })?;
    Ok(Vec3::new(
        f32::from_le_bytes(s[0..4].try_into().unwrap()),
        f32::from_le_bytes(s[4..8].try_into().unwrap()),
        f32::from_le_bytes(s[8..12].try_into().unwrap()),
    ))
}

fn read_vec4(buf: &[u8], off: usize) -> Result<Vec4, FormatError> {
    let s = buf.get(off..off + 16).ok_or(FormatError::UnexpectedEof {
        context: "FLVER2 vertex vec4",
        offset: off,
        needed: 16,
    })?;
    Ok(Vec4::new(
        f32::from_le_bytes(s[0..4].try_into().unwrap()),
        f32::from_le_bytes(s[4..8].try_into().unwrap()),
        f32::from_le_bytes(s[8..12].try_into().unwrap()),
        f32::from_le_bytes(s[12..16].try_into().unwrap()),
    ))
}

fn triangulate_face_set(
    data: &[u8],
    data_base: usize,
    rfs: &RawFaceSet,
    vertex_count: u32,
) -> Result<FlverFaceSet, FormatError> {
    let count = validate_non_neg(rfs.index_count, "faceset index_count")?;
    let elem_bytes = usize::from(rfs.vertex_index_bits / 8);
    let byte_len = count
        .checked_mul(elem_bytes)
        .ok_or(FormatError::UnexpectedEof {
            context: "FLVER2 faceset index_size",
            offset: data_base,
            needed: usize::MAX,
        })?;
    if rfs.index_size > 0 && (rfs.index_size as usize) < byte_len {
        return Err(FormatError::MalformedRecord {
            format: "FLVER2",
            detail: format!(
                "faceset index_size {} smaller than needed {}",
                rfs.index_size, byte_len
            ),
        });
    }
    let start =
        data_base
            .checked_add(rfs.index_offset as usize)
            .ok_or(FormatError::UnexpectedEof {
                context: "FLVER2 faceset index_offset",
                offset: data_base,
                needed: rfs.index_offset as usize,
            })?;
    let end = start
        .checked_add(byte_len)
        .ok_or(FormatError::UnexpectedEof {
            context: "FLVER2 faceset indices",
            offset: start,
            needed: byte_len,
        })?;
    if end > data.len() {
        return Err(FormatError::UnexpectedEof {
            context: "FLVER2 faceset indices",
            offset: data.len(),
            needed: end - data.len(),
        });
    }

    let raw_bytes = &data[start..end];
    let restart = if rfs.vertex_index_bits == 32 {
        u32::MAX
    } else {
        u32::from(u16::MAX)
    };

    let read_idx = |i: usize| -> u32 {
        if rfs.vertex_index_bits == 32 {
            let b = &raw_bytes[i * 4..i * 4 + 4];
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            let b = &raw_bytes[i * 2..i * 2 + 2];
            u32::from(u16::from_le_bytes([b[0], b[1]]))
        }
    };

    let mut indices = Vec::new();
    if rfs.triangle_strip {
        let mut run = Vec::with_capacity(count);
        for i in 0..count {
            let idx = read_idx(i);
            if idx == restart {
                emit_strip(&run, vertex_count, &mut indices);
                run.clear();
            } else {
                run.push(idx);
            }
        }
        emit_strip(&run, vertex_count, &mut indices);
    } else {
        for chunk in (0..count).step_by(3) {
            if chunk + 2 >= count {
                break;
            }
            let a = read_idx(chunk);
            let b = read_idx(chunk + 1);
            let c = read_idx(chunk + 2);
            if a != restart
                && b != restart
                && c != restart
                && a != b
                && b != c
                && a != c
                && a < vertex_count
                && b < vertex_count
                && c < vertex_count
            {
                indices.extend_from_slice(&[a, b, c]);
            }
        }
    }

    Ok(FlverFaceSet {
        flags: rfs.flags,
        triangle_strip: rfs.triangle_strip,
        cull_backfaces: rfs.cull_backfaces,
        indices,
    })
}

fn emit_strip(run: &[u32], vertex_count: u32, out: &mut Vec<u32>) {
    for k in 0..run.len().saturating_sub(2) {
        let (a, b, c) = if k % 2 == 0 {
            (run[k], run[k + 1], run[k + 2])
        } else {
            (run[k + 1], run[k], run[k + 2])
        };
        if a != b && b != c && a != c && a < vertex_count && b < vertex_count && c < vertex_count {
            out.extend_from_slice(&[a, b, c]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_uvs_preserve_signed_tiling_and_primary_channel() {
        let data = [-512i16, 3072, 1024, 256, 99, 99, 99, 99]
            .map(i16::to_le_bytes)
            .concat();
        let vb = RawVertexBuffer {
            layout_index: 0,
            vertex_size: 16,
            vertex_count: 1,
            buffer_size: 16,
            buffer_offset: 0,
        };
        let pair = FlverLayoutMember {
            unk00: 0,
            struct_offset: 0,
            data_type: FlverLayoutType::UvPair,
            semantic: FlverLayoutSemantic::Uv,
            semantic_index: 0,
        };
        let layout = [
            pair,
            FlverLayoutMember {
                struct_offset: 8,
                semantic_index: 2,
                ..pair
            },
        ];
        for (version, factor) in [
            (0x2000e, 2.0),
            (0x2000f, 1.0),
            (0x20010, 1.0),
            (0x20014, 1.0),
        ] {
            let mut vertices = Vec::new();
            unpack_vertex_buffer(&data, 0, version, &vb, &layout, &mut vertices).unwrap();
            assert_eq!(vertices[0].uv0, Vec2::new(-0.25, 1.5) * factor);
            assert_eq!(vertices[0].uv1, Vec2::new(0.5, 0.125) * factor);
        }
    }

    #[test]
    fn separate_uv_sets_keep_uv0_and_directx_v_in_either_order() {
        let data = [512i16, -256, 4096, 1536].map(i16::to_le_bytes).concat();
        let vb = RawVertexBuffer {
            layout_index: 0,
            vertex_size: 8,
            vertex_count: 1,
            buffer_size: 8,
            buffer_offset: 0,
        };
        for data_type in [
            FlverLayoutType::Uv,
            FlverLayoutType::Short2toFloat2,
            FlverLayoutType::Byte4C,
        ] {
            for order in [[0, 1], [1, 0]] {
                let layout = order.map(|semantic_index| FlverLayoutMember {
                    unk00: 0,
                    struct_offset: semantic_index as usize * 4,
                    semantic: FlverLayoutSemantic::Uv,
                    semantic_index,
                    data_type,
                });
                let mut vertices = vec![];
                unpack_vertex_buffer(&data, 0, 0x20010, &vb, &layout, &mut vertices).unwrap();
                assert_eq!(vertices[0].uv0, Vec2::new(0.25, -0.125));
                assert_eq!(vertices[0].uv1, Vec2::new(2.0, 0.75));
            }
        }
    }

    #[test]
    fn diffuse_layers_require_exact_slots_and_reject_non_color_maps() {
        let slot = |name: &str, path: &str| FlverTextureSlot {
            slot_type: name.into(),
            path: path.into(),
            scale: Vec2::ONE,
        };
        let mut mat = FlverMaterial {
            display_mask: None,
            name: String::new(),
            mtd_path: String::new(),
            flags: 0,
            textures: vec![
                slot("g_BumpmapTexture", "first.dds"),
                slot("g_DiffuseTextureMask", "mask.dds"),
                slot("DiffuseTexture1", "shelf.01_N"),
                slot("g_DiffuseTexture2", "Ring.DDS"),
                slot("g_DiffuseTexture", "Wax_N.dds"),
                slot("g_Diffuse", "Wax_S.tga"),
            ],
        };
        assert_eq!(mat.diffuse_texture_stem(), None);
        assert_eq!(mat.diffuse_layer(true).unwrap().0, "ring");
        mat.textures
            .push(slot(" G_DIFFUSETEXTURE ", r"C:\props/Candle_D.TGA "));
        assert_eq!(mat.diffuse_texture_stem().as_deref(), Some("candle_d"));
    }

    #[test]
    fn material_groups_from_gx() {
        let mut b = vec![0u8; 0xc0];
        b[..8].copy_from_slice(b"FLVER\0L\0");
        b[8..12].copy_from_slice(&0x20010u32.to_le_bytes());
        b[24] = 2;
        for (i, g) in [0i32, 22].into_iter().enumerate() {
            b[0x94 + i * 32] = b.len() as u8;
            for w in [7, 0, 12, 1, 0, 16, g] {
                b.extend(w.to_le_bytes());
            }
        }
        let f = Flver2::parse(&b).unwrap();
        assert_eq!(
            f.materials
                .iter()
                .map(FlverMaterial::effective_display_group)
                .collect::<Vec<_>>(),
            [0, 22]
        );
        assert_eq!(f.materials[0].display_mask, Some(0));
        assert_eq!(gx_group(&b[..b.len() - 1], 0xdc), None);
    }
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

    #[test]
    fn parses_synthetic_flver2_with_strip_and_layout() {
        // Build a minimal FLVER2 (0x20010): 1 material, 1 bone, 1 mesh, 1 strip faceset, 1 vb, 1 layout, 1 texture.
        let mut buf = vec![0u8; 0x80];
        buf[0..6].copy_from_slice(b"FLVER\0");
        buf[6..8].copy_from_slice(b"L\0");
        buf[8..12].copy_from_slice(&0x20010u32.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&0i32.to_le_bytes()); // dummy
        buf[0x18..0x1C].copy_from_slice(&1i32.to_le_bytes()); // mat
        buf[0x1C..0x20].copy_from_slice(&1i32.to_le_bytes()); // bone
        buf[0x20..0x24].copy_from_slice(&1i32.to_le_bytes()); // mesh
        buf[0x24..0x28].copy_from_slice(&1i32.to_le_bytes()); // vb
        buf[0x48] = 16; // vertex_index_size
        buf[0x49] = 0; // ascii
        buf[0x50..0x54].copy_from_slice(&1i32.to_le_bytes()); // fs
        buf[0x54..0x58].copy_from_slice(&1i32.to_le_bytes()); // bl
        buf[0x58..0x5C].copy_from_slice(&1i32.to_le_bytes()); // tex

        // Table offsets:
        // 0x80: Mat (32) -> 0xA0
        // 0xA0: Bone (128) -> 0x120
        // 0x120: Mesh (48) -> 0x150
        // 0x150: FaceSet (32) -> 0x170
        // 0x170: VB (32) -> 0x190
        // 0x190: BL (16) -> 0x1A0
        // 0x1A0: Tex (32) -> 0x1C0
        let str_base = 0x1C0usize;
        let strings: &[(&str, usize)] = &[
            ("Mat0", 0),
            ("GI_Grass[D]_Alp_1bit.mtd", 5),
            ("Root", 30),
            (
                r"N:\FRPG2\data\Model\map\m10_04_00_00\tex\leaf_00_d.tga",
                35,
            ),
            ("g_DiffuseTexture", 95),
        ];
        buf.resize(str_base + 115, 0);
        for (s, off) in strings {
            buf[str_base + off..str_base + off + s.len()].copy_from_slice(s.as_bytes());
        }
        let mesh_arrays_off = buf.len();
        buf.extend_from_slice(&0i32.to_le_bytes()); // fs_indices[0] = 0
        buf.extend_from_slice(&0i32.to_le_bytes()); // vb_indices[0] = 0

        let layout_members_off = buf.len();
        // 3 members: Pos(Float3@0), Norm(Byte4B@12), UV0(Uv@16) -> stride 20
        for (soff, ty, sem) in [(0i32, 2u32, 0u32), (12, 0x11, 3), (16, 0x15, 5)] {
            buf.extend_from_slice(&0i32.to_le_bytes());
            buf.extend_from_slice(&soff.to_le_bytes());
            buf.extend_from_slice(&ty.to_le_bytes());
            buf.extend_from_slice(&sem.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
        }

        let data_offset = buf.len();
        buf[0x0C..0x10].copy_from_slice(&(data_offset as u32).to_le_bytes());
        // Strip indices: [0, 1, 2, 3] -> tris (0,1,2) and (2,1,3)
        for idx in [0u16, 1, 2, 3] {
            buf.extend_from_slice(&idx.to_le_bytes());
        }
        let vb_rel_off = buf.len() - data_offset;
        let verts: [(f32, f32, f32); 4] = [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (0.0, 1.0, 0.0),
            (1.0, 1.0, 0.0),
        ];
        for (x, y, z) in verts {
            buf.extend_from_slice(&x.to_le_bytes());
            buf.extend_from_slice(&y.to_le_bytes());
            buf.extend_from_slice(&z.to_le_bytes());
            buf.extend_from_slice(&[127, 254, 127, 0]); // +Y normal (127-biased)
            buf.extend_from_slice(&1024i16.to_le_bytes()); // u = 0.5
            buf.extend_from_slice(&2048i16.to_le_bytes()); // v = 1.0
        }
        let data_size = buf.len() - data_offset;
        buf[0x10..0x14].copy_from_slice(&(data_size as u32).to_le_bytes());

        // Fill Mat @ 0x80
        buf[0x80..0x84].copy_from_slice(&((str_base) as u32).to_le_bytes());
        buf[0x84..0x88].copy_from_slice(&((str_base + 5) as u32).to_le_bytes());
        buf[0x88..0x8C].copy_from_slice(&1i32.to_le_bytes());
        // Fill Bone @ 0xA0
        buf[0xAC..0xB0].copy_from_slice(&((str_base + 30) as u32).to_le_bytes());
        buf[0xBC..0xBE].copy_from_slice(&(-1i16).to_le_bytes());
        // Fill Mesh @ 0x120
        buf[0x140..0x144].copy_from_slice(&1i32.to_le_bytes()); // fs_cnt
        buf[0x144..0x148].copy_from_slice(&(mesh_arrays_off as i32).to_le_bytes());
        buf[0x148..0x14C].copy_from_slice(&1i32.to_le_bytes()); // vb_cnt
        buf[0x14C..0x150].copy_from_slice(&((mesh_arrays_off + 4) as i32).to_le_bytes());
        // Fill FaceSet @ 0x150
        buf[0x154] = 1; // triangle_strip
        buf[0x155] = 1; // cull_backfaces
        buf[0x158..0x15C].copy_from_slice(&4i32.to_le_bytes());
        buf[0x15C..0x160].copy_from_slice(&0u32.to_le_bytes());
        buf[0x160..0x164].copy_from_slice(&8i32.to_le_bytes());
        // Fill VB @ 0x170
        buf[0x178..0x17C].copy_from_slice(&20i32.to_le_bytes()); // vertex_size
        buf[0x17C..0x180].copy_from_slice(&4i32.to_le_bytes()); // vertex_count
        buf[0x188..0x18C].copy_from_slice(&80i32.to_le_bytes()); // buffer_size
        buf[0x18C..0x190].copy_from_slice(&(vb_rel_off as i32).to_le_bytes());
        // Fill BL @ 0x190
        buf[0x190..0x194].copy_from_slice(&3i32.to_le_bytes());
        buf[0x19C..0x1A0].copy_from_slice(&(layout_members_off as i32).to_le_bytes());
        // Fill Tex @ 0x1A0
        buf[0x1A0..0x1A4].copy_from_slice(&((str_base + 35) as u32).to_le_bytes());
        buf[0x1A4..0x1A8].copy_from_slice(&((str_base + 95) as u32).to_le_bytes());

        let flv = Flver2::parse(&buf).unwrap();
        assert_eq!(flv.materials.len(), 1);
        assert!(flv.materials[0].uses_alpha_cutout());
        assert_eq!(
            flv.materials[0].diffuse_texture_stem().as_deref(),
            Some("leaf_00_d")
        );
        assert_eq!(flv.meshes[0].vertices.len(), 4);
        assert!((flv.meshes[0].vertices[0].uv0.x - 0.5).abs() < 1e-4);
        assert!((flv.meshes[0].vertices[0].uv0.y - 1.0).abs() < 1e-4);
        assert!((flv.meshes[0].vertices[0].normal.y - 1.0).abs() < 1e-3);
        assert_eq!(flv.meshes[0].face_sets[0].indices, vec![0, 1, 2, 2, 1, 3]);
    }

    #[test]
    fn packed_weights_discard_invalid_influences_before_remapping_and_normalizing() {
        let mesh = FlverMesh {
            is_dynamic: true,
            material_index: 0,
            default_bone_index: 4,
            bone_indices: vec![7, -1, 3, 9],
            vertices: vec![],
            face_sets: vec![],
        };
        let vb = RawVertexBuffer {
            layout_index: 0,
            vertex_size: 8,
            vertex_count: 1,
            buffer_size: 8,
            buffer_offset: 0,
        };
        for (data_type, weights) in [
            (FlverLayoutType::Byte4A, [60, 30, 30, 255]),
            (FlverLayoutType::Byte4C, [180, 90, 40, 0]),
        ] {
            let indices = FlverLayoutMember {
                unk00: 0,
                struct_offset: 0,
                data_type: FlverLayoutType::Byte4B,
                semantic: FlverLayoutSemantic::BoneIndices,
                semantic_index: 0,
            };
            let layout = [
                indices,
                FlverLayoutMember {
                    struct_offset: 4,
                    data_type,
                    semantic: FlverLayoutSemantic::BoneWeights,
                    ..indices
                },
            ];
            let mut vertices = vec![];
            let bytes = [[2, 0, 1, 3], weights].concat();
            unpack_vertex_buffer(&bytes, 0, 0x20010, &vb, &layout, &mut vertices).unwrap();
            let (slots, w) = mesh.resolve_vertex_skinning(&vertices[0]);
            assert_eq!(slots, [3, 7, 0, 0]);
            assert!((w[0] - 2. / 3.).abs() < 1e-6);
            assert!((w.iter().sum::<f32>() - 1.).abs() < 1e-6);
        }
        assert_eq!(
            mesh.resolve_vertex_skinning(&FlverVertex::default()),
            ([4, 0, 0, 0], [1., 0., 0., 0.])
        );
    }

    #[test]
    fn computes_yzx_bind_pose_inverse_bind_and_dummy_socket_world() {
        let root = FlverBone {
            name: "Root".to_owned(),
            parent_index: -1,
            child_index: 1,
            next_sibling_index: -1,
            prev_sibling_index: -1,
            translation: Vec3::new(0.0, 1.0, 0.0),
            rotation: Vec3::new(0.0, std::f32::consts::FRAC_PI_2, 0.0),
            scale: Vec3::ONE,
        };
        let hand = FlverBone {
            name: "R_Weapon".to_owned(),
            parent_index: 0,
            child_index: -1,
            next_sibling_index: -1,
            prev_sibling_index: -1,
            translation: Vec3::new(0.0, 0.0, 0.5),
            rotation: Vec3::ZERO,
            scale: Vec3::ONE,
        };
        let dummy = FlverDummy {
            position: Vec3::new(0.0, 0.2, 0.0),
            color_bgra: [255; 4],
            forward: Vec3::Z,
            reference_id: DUMMY_RIGHT_HAND_WEAPON,
            parent_bone_index: 1,
            upward: Vec3::Y,
            attach_bone_index: -1,
            flag_unk2e: 0,
            use_upward_vector: true,
        };
        let flv = Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 1,
                material_count: 0,
                bone_count: 2,
                mesh_count: 0,
                vertex_buffer_count: 0,
                bounding_min: Vec3::ZERO,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![dummy],
            materials: vec![],
            bones: vec![root, hand],
            meshes: vec![],
        };

        let bind = flv.compute_bind_pose_matrices();
        let inv = flv.compute_inverse_bind_pose_matrices();
        let skin = flv.compute_skinning_matrices(&bind, &inv);
        for m in &skin {
            assert!((*m - Mat4::IDENTITY).abs_diff_eq(Mat4::ZERO, 1e-5));
        }

        // Verify socket world matrix locks to parent bone translation + dummy offset
        let sock = flv
            .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &bind)
            .expect("right-hand weapon socket should exist");
        let origin = sock.transform_point3(Vec3::ZERO);
        assert!((origin.x - 0.5).abs() < 1e-4);
        assert!((origin.y - 1.2).abs() < 1e-4);
        assert!(origin.z.abs() < 1e-4);

        // Verify dynamic mesh bone_indices remapping
        let mesh = FlverMesh {
            is_dynamic: true,
            material_index: 0,
            default_bone_index: 0,
            bone_indices: vec![12, 27, 51],
            vertices: vec![],
            face_sets: vec![],
        };
        let vert = FlverVertex {
            bone_indices: [2, 1, 0, 0],
            bone_weights: [0.7, 0.3, 0.0, 0.0],
            ..Default::default()
        };
        let (idx, weights) = mesh.resolve_vertex_skinning(&vert);
        assert_eq!(idx, [51, 27, 0, 0]);
        assert!((weights[0] - 0.7).abs() < 1e-5);
        assert!((weights[1] - 0.3).abs() < 1e-5);
        assert_eq!(weights[2], 0.0);
        assert_eq!(weights[3], 0.0);
    }
}
