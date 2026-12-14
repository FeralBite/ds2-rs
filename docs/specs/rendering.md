# Dark Souls II: Scholar of the First Sin — Rendering, `TPF`, `FLVER2`, & `.msb` Format Specification

This specification documents the clean-room *Dark Souls II: Scholar of the First Sin* (SotFS) rendering asset formats, pixel encodings, vertex layouts, and coordinate conventions implemented across `ds2-formats`, `ds2-render`, and `ds2-app`.

---

## 1. SotFS Map Asset Container Hierarchy

For a given map identifier `<map_id>` (e.g., `m10_04_00_00` for Majula):

| Asset Role | Virtual Path Pattern | Container Type |
| :--- | :--- | :--- |
| Map Studio Binary (placements) | `map/<map_id>/<map_id>.msb` | 64-bit `MSB ` |
| MapPiece geometry binder | `model/map/<map_id>.mapbhd` + `model/map/<map_id>.mapbdt` | `BXF4` (`BHF4` + `BDF4`) |
| Map texture binder | `model/map/t<XX_YY_ZZ_WW>.tpfbhd` + `model/map/t<XX_YY_ZZ_WW>.tpfbdt` | `BXF4` (`BHF4` + `BDF4`) |

- For `m10_04_00_00`, the texture archive stem is `t10_04_00_00` (replacing the leading `'m'` with `'t'`).
- Inside `.mapbhd`/`.mapbdt`, each `MapPiece` model is stored at `<map_id>\<model_name>.flv.dcx` (e.g., `m10_04_00_00\m0000.flv.dcx`).
- Inside `.tpfbhd`/`.tpfbdt`, each texture package is stored at `<map_id>\<tex_stem>.tpf.dcx` (e.g., `m10_04_00_00\m10_04_rock_02_d.tpf.dcx`).
- In `BXF4`, `BHF4` uses the same 64-byte header and entry-table layout as `BND4`, while `data_offset` values index directly from byte `0` of the paired `BDF4` payload file.

---

## 2. `TPF` Texture Package & DDS / DXGI Pixel Formats

### 2.1 `TPF\0` Header (16 bytes, little-endian)

| Offset | Type | Field | Notes |
| :--- | :--- | :--- | :--- |
| `0x00` | `[u8; 4]` | `magic` | `"TPF\0"` |
| `0x04` | `u32` | `data_size` | Total DDS payload byte size |
| `0x08` | `u32` | `texture_count` | Number of texture entries |
| `0x0C` | `u8` | `platform` | `0x00` = PC |
| `0x0D` | `u8` | `flags` | Package flags |
| `0x0E` | `u8` | `encoding` | `0x01` = UTF-16LE names, `0x00`/`0x02` = single-byte C-string |
| `0x0F` | `u8` | `padding` | Reserved (`0x00`) |

### 2.2 PC `TPF` Entry Descriptor (20 bytes, starting at `0x10`)

| Offset | Type | Field | Notes |
| :--- | :--- | :--- | :--- |
| `0x00` | `u32` | `data_offset` | File-absolute offset to embedded DDS bytes |
| `0x04` | `u32` | `data_size` | Byte length of embedded DDS payload |
| `0x08` | `u8` | `format` | FromSoftware texture format ID (e.g., `0`/`1` = BC1, `5`/`23` = BC3) |
| `0x09` | `u8` | `texture_type` | `0` = 2D, `1` = Cubemap, `2` = Volume |
| `0x0A` | `u8` | `mip_count` | Mipmap count (`0` = full chain in DDS) |
| `0x0B` | `u8` | `flags` | Entry flags |
| `0x0C` | `u32` | `name_offset` | File-absolute offset to texture stem string |
| `0x10` | `u32` | `float_struct_offset` | Optional extra metadata offset (`0` if unused) |

### 2.3 DDS & DXGI Pixel Formats

Each `TPF` entry embeds a standard 128-byte DDS prefix (`"DDS "` + 124-byte `DDS_HEADER`), optionally followed by a 20-byte `DDS_HEADER_DXT10` when `ddspf.dwFourCC == "DX10"`.

For block-compressed formats (`4x4` texel blocks), each mip level `(w, h)` occupies:
```
blocks_x = max(1, (w + 3) / 4)
blocks_y = max(1, (h + 3) / 4)
mip_bytes = blocks_x * blocks_y * block_bytes
```

| Format | FourCC / `DDPF` | `DXGI_FORMAT` | Block / Texel Size | `wgpu::TextureFormat` | Software `RGBA8` Fallback |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `BC1` (`DXT1`) | `"DXT1"` | `71` (`UNORM`), `72` (`SRGB`) | 8 bytes / `4x4` | `Bc1RgbaUnorm` / `Bc1RgbaUnormSrgb` | RGB565 endpoints `c0, c1`; `c0 > c1` -> 4-color, `c0 <= c1` -> 3-color + transparent `[0,0,0,0]` |
| `BC2` (`DXT3`) | `"DXT3"` | `74` (`UNORM`), `75` (`SRGB`) | 16 bytes / `4x4` | `Bc2RgbaUnorm` / `Bc2RgbaUnormSrgb` | 64-bit explicit 4-bit alpha (`a * 17`) + opaque 4-color BC1 RGB |
| `BC3` (`DXT5`) | `"DXT5"` | `77` (`UNORM`), `78` (`SRGB`) | 16 bytes / `4x4` | `Bc3RgbaUnorm` / `Bc3RgbaUnormSrgb` | 8-byte interpolated alpha (`a0 > a1` 8-step vs `a0 <= a1` 6-step + `0`/`255`) + opaque BC1 RGB |
| `BC5` | `"ATI2"`, `"BC5U"`, `"BC5S"` | `83` (`UNORM`), `84` (`SNORM`) | 16 bytes / `4x4` | `Bc5RgUnorm` / `Bc5RgSnorm` | Two independent 8-byte interpolated R/G channels; `SNORM` mapped `((v.clamp(-127, 127) + 127) as u8)`, `B = 0`, `A = 255` |
| `BC7` | `"DX10"` | `98` (`UNORM`), `99` (`SRGB`) | 16 bytes / `4x4` | `Bc7RgbaUnorm` / `Bc7RgbaUnormSrgb` | Full modes `0..=7` decoder (1–3 subsets, partition & anchor tables, P-bits, rotation/index-selection, 64-weight interpolation) |
| `RGBA8` / `BGRA8` / `BGRX8` | `DDPF_RGB` 32-bit or `D3DFMT` `21`/`22` | `28`/`29` (`RGBA8`), `87`/`88` (`BGRA8`), `91` (`BGRX8`) | 4 bytes / texel | `Rgba8Unorm` / `Rgba8UnormSrgb` | Direct copy (`RGBA8`) or B/R channel swizzle (`BGRA8`, `A = 255` for `BGRX8`) |

Note on `wgpu` BC uploads: `queue.write_texture` for compressed mip levels must pass the physical block-aligned extent `base_extent.mip_level_size(level, D2).physical_size(format)` (minimum `4x4` for `2x2` and `1x1` tail mips). When `TEXTURE_COMPRESSION_BC` is unavailable (e.g., `Backends::NOOP` in CI) or texture dimensions are not multiples of 4, `ds2-render` decodes all mips via `DdsImage::decode_mip_to_rgba8` and uploads `Rgba8UnormSrgb` / `Rgba8Unorm`.

---

## 3. `FLVER2` (`0x20010`) Model Format

### 3.1 128-Byte Header (`0x00..0x80`, Little-Endian `FLVER\0` `L\0`)

- `0x00..0x40`: Core `FlverHeader` (`magic = "FLVER\0"`, `endian = "L\0"`, `version` [`0x20010` in SotFS], `data_offset`, `data_size`, `dummy_count`, `material_count`, `bone_count`, `mesh_count`, `vertex_buffer_count`, `bounding_min: Vec3`, `bounding_max: Vec3`).
- `0x40..0x80`: `FLVER2` extension:
  - `0x40` (`i32`): `true_face_count`
  - `0x44` (`i32`): `total_face_count`
  - `0x48` (`u8`): `vertex_index_size` (`16` or `32` bits; `0` if per-`FaceSet`)
  - `0x49` (`u8`): `unicode` (`1` = UTF-16LE strings, `0` = single-byte/Shift-JIS)
  - `0x50` (`i32`): `face_set_count`
  - `0x54` (`i32`): `buffer_layout_count`
  - `0x58` (`i32`): `texture_count`

### 3.2 Sequential Tables Starting at `0x80`

1. **`Dummy`** (`dummy_count * 64` bytes).
2. **`Material`** (`material_count * 32` bytes): `name_offset (u32)`, `mtd_offset (u32)`, `texture_count (i32)`, `texture_index (i32)`, `flags (i32)`, `gx_offset (i32)`, `unk18 (i32)`, `unk1c (i32)`.
3. **`Bone`** (`bone_count * 128` bytes): `translation (Vec3)`, `name_offset (u32)`, `rotation (Vec3)`, `parent_index (i16)`, `child_index (i16)`, `scale (Vec3)`, `next_sibling_index (i16)`, `prev_sibling_index (i16)`, `bounding_min (Vec3)`, `unk3c (i32)`, `bounding_max (Vec3)`, `48` reserved bytes.
4. **`Mesh`** (`mesh_count * 48` bytes): `is_dynamic (u8)`, `material_index (i32 @ +0x04)`, `default_bone_index (i32 @ +0x10)`, `bone_count (i32 @ +0x14)`, `bounding_box_offset (i32 @ +0x18)`, `bone_indices_offset (i32 @ +0x1C)`, `face_set_count (i32 @ +0x20)`, `face_set_indices_offset (i32 @ +0x24)`, `vertex_buffer_count (i32 @ +0x28)`, `vertex_buffer_indices_offset (i32 @ +0x2C)`.
5. **`FaceSet`**:
   - **Stride is `32` bytes for `version < 0x20015` (SotFS `0x20010`)**, and `48` bytes for `version >= 0x20015`.
   - Fields: `flags (u32 @ +0x00)`, `triangle_strip (u8 @ +0x04 != 0)`, `cull_backfaces (u8 @ +0x05 != 0)`, `unk06 (i16 @ +0x06)`, `index_count (i32 @ +0x08)`, `index_offset (u32 @ +0x0C, relative to header.data_offset)`, `index_size (i32 @ +0x10)`.
   - `flags` LOD/pass mask `0x8300_0000`: `(flags & 0x8300_0000) == 0` identifies base LOD0 geometry (`0x0100_0000` = LOD1, `0x0200_0000` = LOD2, `0x8000_0000` = motion-blur edge mesh).
   - **Triangulation**:
     - Triangle list (`triangle_strip == false`): triplets `(i0, i1, i2)`, skipping restart sentinels (`0xFFFF` for 16-bit, `0xFFFF_FFFF` for 32-bit) and degenerate triangles.
     - Triangle strip (`triangle_strip == true`): resets run on restart sentinel; for run step `k`, emits `(a, b, c)` when `k % 2 == 0` and `(b, a, c)` when `k % 2 == 1`, discarding degenerate (`a == b || b == c || a == c`) triangles.
6. **`VertexBuffer`** (`vertex_buffer_count * 32` bytes): `buffer_index`, `layout_index`, `vertex_size`, `vertex_count`, `unk10`, `unk14`, `buffer_size`, `buffer_offset` (relative to `header.data_offset`).
7. **`BufferLayout`** (`buffer_layout_count * 16` bytes): `member_count`, `unk04`, `unk08`, `members_offset` -> `member_count` 20-byte `LayoutMember` records (`unk00`, `struct_offset`, `data_type`, `semantic`, `semantic_index`).
8. **`Texture`** (`texture_count * 32` bytes): `path_offset (u32)`, `type_offset (u32)`, `scale ([f32; 2])`, `unk10`, `unk11`, `unk12`, `12` reserved bytes. Slot types include `g_DiffuseTexture`, `g_BumpmapTexture`, `g_SpecularTexture`, `g_GITexture`, `g_DetailBumpmapTexture`, and `g_BlendMaskTexture`.

### 3.3 `BufferLayout` Semantics & Attribute Types

| Semantic ID | Meaning |
| :--- | :--- |
| `0` | `Position` |
| `1` | `BoneWeights` |
| `2` | `BoneIndices` |
| `3` | `Normal` |
| `5` | `Uv` (indexed by `semantic_index` `0`, `1`, `2`, ...) |
| `6` | `Tangent` |
| `7` | `Bitangent` |
| `10` | `VertexColor` |

| Type ID | Layout | Decoding Rule |
| :--- | :--- | :--- |
| `0x01` (`1`) | `Float2` | `[f32; 2]` |
| `0x02` (`2`) | `Float3` | `[f32; 3]` |
| `0x03` (`3`) | `Float4` | `[f32; 4]` |
| `0x10` (`16`) | `Byte4A` | `[u8; 4]` |
| `0x11` (`17`) | `Byte4B` | `[u8; 4]`; **127-biased** `(b as f32 - 127.0) / 127.0` for `Normal`/`Tangent`/`Bitangent`; `b as f32 / 255.0` for `VertexColor`/`BoneWeights` |
| `0x12` (`18`) | `Short2toFloat2` | `[i16; 2]` |
| `0x13` (`19`) | `Byte4C` | `[u8; 4]`; same bias/normalization rule as `Byte4B` |
| `0x15` (`21`) | `Uv` | `[i16; 2]` divided by `1024.0` (`[u as f32 / 1024.0, v as f32 / 1024.0]`) |
| `0x16` (`22`) | `UvPair` | `[i16; 4]` divided by `1024.0` (two UV pairs) |
| `0x18` (`24`) | `ShortBoneIndices` | `[u16; 4]` |
| `0x1A` (`26`) | `Short4toFloat4A` | `[i16; 4]` divided by `32767.0` |
| `0x2E` (`46`) | `Short4toFloat4B` | `[i16; 4]` divided by `32767.0` |

---

## 4. Coordinate Handedness, Winding Order, UV Origin, & Alpha-Cutout

### 4.1 Coordinate System & `.msb` World Transforms

- **Handedness**: Native Dantelion **Left-Handed Y-Up** (`+X` Right, `+Y` Up, `+Z` Forward), 1 unit = 1 meter.
- **Camera Matrices**: `glam::Mat4::look_to_lh(eye, forward_norm, Vec3::Y)` and `glam::Mat4::perspective_lh(fov_y_rad, aspect, z_near, z_far)`, producing DirectX/WebGPU clip space (`NDC Z` in `[0, 1]`, `+Y` up).
- **`.msb` `MapPiece` Placement (`PARTS_PARAM_ST`, `part_type == 0`)**:
  - `translation: Vec3` (`+0x10`, meters), `rotation_deg: Vec3` (`+0x1C`, Euler degrees `(rx, ry, rz)`), `scale: Vec3` (`+0x28`).
  - Composed via:
    ```rust
    Mat4::from_scale_rotation_translation(
        scale,
        Quat::from_euler(EulerRot::YXZ, ry.to_radians(), rx.to_radians(), rz.to_radians()),
        translation,
    )
    ```

### 4.2 Triangle Winding Order (`FrontFace`)

- FromSoftware's SotFS exporter negates `Z` into left-handed space without reversing triangle vertex order (`FrontCounterClockwise = TRUE` in D3D11).
- Empirically verified on Majula `m0000.flv`: under `look_to_lh` + `perspective_lh`, 1960/1960 outward-facing triangles project to **Counter-Clockwise** NDC area (`wgpu::FrontFace::Ccw`).
- Pipeline rasterization state:
  - `front_face: wgpu::FrontFace::Ccw`
  - `cull_mode: Some(wgpu::Face::Back)` when `FaceSet.cull_backfaces == true`, `None` when `cull_backfaces == false`.
  - In the fragment shader, double-sided faces flip the interpolated normal when `!front_facing` so both sides of foliage cards light consistently.

### 4.3 UV Origin

- **Origin**: DirectX / `wgpu` **top-left `(0.0, 0.0)`** (`+U` right, `+V` down).
- `i16` UV coordinates are scaled by `1.0 / 1024.0` with **no** `1.0 - v` vertical flip and sampled with `AddressMode::Repeat`.

### 4.4 Alpha-Cutout Threshold

- **Threshold**: `0.5` (`if material.alpha_cutoff > 0.0 && texel.a < material.alpha_cutoff { discard; }`).
- **Material Gating**: Alpha-cutout (`alpha_cutoff = 0.5`) is enabled **only** for materials whose `.mtd` filename contains `_alp` or `_edge` (case-insensitive, e.g. `GI_Grass[D]_Alp_1bit.mtd`, `GI_M[DB]_Alp_1bit.mtd`). Opaque materials set `alpha_cutoff = 0.0` because SotFS diffuse textures frequently store unrelated specular/blend masks in the alpha channel.
