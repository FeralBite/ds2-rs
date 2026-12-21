# Dark Souls II: SotFS — Collision, Locomotion, FLVER Skinning & Morpheme Animation Spec (Pass 1)

This specification documents the clean-room reverse-engineered data formats and deterministic 60 Hz runtime parameters used by `ds2-formats`, `ds2-core`, `ds2-render`, and `ds2-app` for Phase 4 (`phase-4/collision-locomotion-anim`) in Majula (`m10_04_00_00`).

All simulation timings are expressed in **60 Hz fixed frames** (`DT = 1.0 / 60.0` s). Spatial units are **meters** in the `FLVER` **left-handed Y-up** world coordinate system.

---

## 1. Locomotion Parameters & Analog Input Shaping

### 1.1 8-Directional Analog Deadzone & Snap
Player movement stick input `(raw_x, raw_y)` is processed before world-space projection:

1. **Radial deadzone**: `DEADZONE_RADIAL = 0.15`.
   - If `hypot(raw_x, raw_y) < 0.15`, output is `(0.0, 0.0)`.
   - Otherwise rescale magnitude linearly from `[0.15, 1.0]` to `[0.0, 1.0]`, clamped to `1.0`.
2. **8-directional soft snap**: `DIR8_SNAP_HALF_ANGLE = 7.5°`.
   - If the rescaled input angle lies within `±7.5°` of any cardinal or diagonal axis (`0°, 45°, 90°, ..., 315°`), snap the direction angle to that exact axis while preserving the rescaled magnitude.

### 1.2 Gait Speeds (Measured from `c0001.anibnd.dcx`)
| Gait | Speed (`m/s`) | Source / Notes |
| --- | --- | --- |
| Walk | `1.71` | `a00_03_5010_Walk_Female` (`1.823 m / 1.067 s = 1.71 m/s`) |
| Strafe | `3.20` | Locked-on / lateral combat movement baseline |
| Jog | `4.30` | `a00_04_5010_Jog_Female` (`3.300 m / 0.767 s = 4.30 m/s`) |
| Sprint (Dash) | `6.00` | `a00_05_5010_Dash_Female` (`3.600 m / 0.600 s = 6.00 m/s`) |

### 1.3 Stamina Costs & Regeneration Delays
| Action / Parameter | Value | Notes |
| --- | --- | --- |
| Sprint drain | `13.5 / s` | Continuous while sprinting and moving |
| Roll cost | `30.0` | One-shot stamina deduction on transition |
| Backstep cost | `22.0` | One-shot stamina deduction on transition |
| Default attack cost | `24.0` | Baseline light attack cost when weapon data is absent |
| Normal regen delay | `42` frames (`0.70 s`) | Applied after spending stamina while above `0.0` |
| Exhausted regen delay | `96` frames (`1.60 s`) | Applied when stamina drops to `<= 0.0` |
| Base regen rate | `45.0 / s` | Scaled by Phase 2 equip-load penalty curve |

### 1.4 Capsule Character Controller (`rapier3d`)
| Parameter | Value | Notes |
| --- | --- | --- |
| Simulation tick | `60 Hz` (`1/60 s`) | Deterministic `enhanced-determinism` feature |
| Gravity | `-9.81 m/s²` | Applied along `-Y` |
| Capsule radius | `0.35 m` | Player collision cylinder radius |
| Capsule half-height | `0.50 m` | Total standing height `1.70 m` (`2 * 0.50 + 2 * 0.35`) |
| Max slope climb angle | `50°` | Slopes above `50°` block upward walk/jog |
| Min slope slide angle | `50°` | Steep slopes prevent sticking |
| Autostep max height | `0.38 m` | Staircase / curb step-up tolerance |
| Snap to ground distance | `0.25 m` | Keeps capsule grounded descending ramps/stairs |

---

## 2. Strict Animation Locks & Cancel Windows

`CharacterStateMachine` enforces strict animation locking at 60 Hz: any state transition requested while in a locked action is **rejected** (`StateTransitionError`) unless `current_frame >= cancel_window_start`.

| Action State | Total Frames (60 Hz) | Cancel Window Start | Allowed Cancel Window | Notes |
| --- | --- | --- | --- | --- |
| Fast Roll (`<= 70%` equip load) | `92` | `64` | `64..92` | Matches `a00_12_0021` (`1.5333 s` = `92` frames @ 60 Hz; active travel `0..64`) |
| Fat Roll (`> 70%` equip load) | `108` | `80` | `80..108` | Heavier recovery lock |
| Backstep | `38` | `24` | `24..38` | Brief i-frame/momentum commitment |
| Attack | `startup + active + recovery` | `startup + active + ceil(recovery / 2)` | `start..total` | Half-recovery cancel window |

- `cancel_start_override: Option<u32>` allows an explicit override per transition (for clip-driven windows).
- Returning to `Idle` clears `cancel_start_override` back to `None`.
- Exhausted/insufficient stamina or Phase 2 `EquipLoadState` restrictions return `StateTransitionError::InsufficientStamina` or `StateTransitionError::EquipLoadBlocked`.
- Character models (`FLVER2`) face `-Z` in bind space; `PlayerCharacterController::world_matrix()` applies a `PI` yaw offset so `yaw = 0` aligns the rendered character with `+Z` world movement.
- Shared dodge/dash input (`Space` / gamepad `Button::East`): short tap-release (`< 250 ms`) triggers Roll; hold (`>= 250 ms`) latches Sprint without rolling on release.

---

## 3. `FLVER2` Bone Hierarchy, Skinning & `Dummy` Weapon Sockets

### 3.1 Bone Local-to-World Hierarchy (`0x20010`)
- Each `FlverBone` stores `translation: Vec3`, `rotation: Vec3` (radians), `scale: Vec3`, `parent_index: i16`, `first_child_index: i16`, `next_sibling_index: i16`, and `previous_sibling_index: i16`.
- Verified against retail `c0001.nmb` (`max_err = 0.00000039`), DS2 SotFS stores local bone Euler angles in intrinsic **`YZX`** order:
  ```rust
  let q = Quat::from_euler(EulerRot::YZX, rot.y, rot.z, rot.x);
  let local = Mat4::from_scale_rotation_translation(scale, q, translation);
  ```
- Bind-pose world matrices accumulate top-down from root (`parent_index == -1`):
  `world[i] = world[parent] * local[i]`.
- Inverse bind pose matrices are `inv_bind[i] = world_bind[i].inverse()`.
- Linear blend skinning palette matrix for bone `i`:
  `skin[i] = world_anim[i] * inv_bind[i]`.
- Dynamic armor/part meshes (e.g. `BD_1010_M.flv`, 24 bones, 8 meshes) store compact per-mesh `bone_indices` tables; vertex bone indices index into `mesh.bone_indices` rather than directly into the global skeleton array.
- When retargeting parts onto the master character skeleton (`c0001.flv`, 73 bones), bone matching uses bone name lookup to build the skinning palette relative to the master animated world matrices.

### 3.2 `Dummy` Attachment Points (64-byte Record @ `0x80`)
Each `FlverDummy` record is 64 bytes:

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `Vec3` (`[f32; 3]`) | `position` |
| `+0x0C` | `[u8; 4]` | `color_bgra` |
| `+0x10` | `Vec3` (`[f32; 3]`) | `forward` |
| `+0x1C` | `i16` | `reference_id` |
| `+0x1E` | `i16` | `parent_bone_index` |
| `+0x20` | `Vec3` (`[f32; 3]`) | `upward` |
| `+0x2C` | `i16` | `attach_bone_index` (`-1` in SotFS `c0001.flv`) |
| `+0x2E` | `u8` | `flag_unk2e` |
| `+0x2F` | `bool` | `use_upward_vector` |
| `+0x30` | `[u8; 16]` | reserved/padding |

Key character weapon sockets in `model/chr/c0001.bnd` -> `c0001.flv` (53 dummies, 73 bones, 0 meshes):
- `reference_id = 20`: **Right-Hand Weapon** (`Bone[51] R_Weapon`)
- `reference_id = 21`: **Left-Hand Weapon / Shield** (`Bone[27] L_Weapon`)
- `reference_id = 30 / 31`: hip sheaths
- `reference_id = 32`: back slot

Socket world matrix composition:
```text
dummy_local = basis_from_forward_up(dummy.forward, dummy.upward, dummy.position)
socket_world = character_world * animated_bone_world[dummy.parent_bone_index] * dummy_local
```
When attaching a weapon model (`wp_1000_m.bnd` -> `WP_1000_M.flv`), the weapon's model matrix is multiplied on the right of `socket_world` so held items remain rigidly locked to the animated hand bone.

---

## 4. Morpheme 4.x (`.nmb` / `.nsa`) Animation Tracks & Root Motion

### 4.1 Retail Archive Location
- Character animations reside in **`morpheme4/chr/c0001.anibnd.dcx`** (also `c0000`, `c1000`), a UTF-16LE `BND4` container holding `\c0001.nmb` and individual `\<clip>.nsa` files.

### 4.2 `.nmb` (`SimpleBundle`) Container Header
Each chunk in a `SimpleBundle` begins with a 48-byte header:

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `u32` | `magic` (`0x18`) |
| `+0x04` | `u32` | `version` (`10`) |
| `+0x08` | `u32` | `asset_type` (`1` = `AnimRigDef`) |
| `+0x0C` | `u32` | `asset_id` |
| `+0x10` | `[u8; 16]` | `guid` |
| `+0x20` | `u64` | `data_size` |
| `+0x28` | `u32` | `alignment` |
| `+0x2C` | `u32` | `platform_flags` |

- `payload_start = align_up(chunk_pos + 0x30, alignment)`
- `next_chunk = align_up(payload_start + data_size, 4)`
- For `asset_type == 1` (`AnimRigDef`, 59 bones in `c0001.nmb`):
  - `hierarchy_offset` at `payload + 0x20` (`num_bones` at `+0x00`, inline `i32` parent indices starting at `+0x10`)
  - `trajectory_bone_index` (`u32`) at `payload + 0x28`, `character_root_bone_index` (`u32`) at `payload + 0x2C`
  - `bone_name_map_offset` (`NMP::StringTable`) at `payload + 0x30` (`rig[0] = "CharacterWorldSpaceTM"`, `rig[1] = "Character"`, ...)
  - `bind_pose_offset` at `payload + 0x38`
- For `asset_type == 2` (`RigToAnimMap`, `map_type == 1`):
  - Maps 58 `.nsa` animation channels (`0..57`) to `AnimRigDef` bone indices `1..58` (`anim_to_rig` table).
- Because `c0001.nmb` (59 bones) and `c0001.flv` (73 bones) differ in bone count and order, `.nsa` channels are resolved **by bone name** via `MorphemeRig` + `RigToAnimMap` before writing `FLVER2` local transforms.
- Prologue starter equipment mounted on `c0001` is the **Imported Set**: `hd_1100_m` (`21100100`), `bd_1100_m` (`21100101`), `am_1100_m` (`21100102`), `lg_1100_m` (`21100103`), plus optional base face `fg_1001_m` (`1001`).

### 4.3 `.nsa` (`AnimSourceNSA`) Track Decoding
Key header fields inside `AnimSourceNSA`:
- `+0x28`: `duration: f32` (seconds)
- `+0x2C`: `sample_frequency: f32` (Hz)
- `+0x30`: `rig_bone_count: u32`
- `+0x40` / `+0x48`: static position / rotation `ChannelSetTable` pointers
- `+0x50` / `+0x58`: dynamic position / rotation `ChannelSetTable` pointer arrays
- `+0x60..0x78`: global position quantization set (`QSet`)
- `+0x80` / `+0x88`: dynamic `QSet` arrays
- `+0x90`: `StaticSectionNSA` (`pos_rel` at `+0x38`, `rot_rel` at `+0x40` are byte offsets from `static_base`; static rotations use `u16x3` tan-quarter-angle encoding)
- `+0x98`: `SectionDataNSA` pointer array (`11-11-10` packed `u32` positions + `align4(num_rot * 6)` `u16x3` rotations with 6-byte `[mx, my, mz, sx, sy, sz]` `qinfo`)
- `+0xB8`: `TrajectorySourceNSA` (`11-11-10` packed `u32` root-motion deltas/positions)

### 4.4 Measured Retail Clip Durations (`c0001`)
| Role | Clip ID | Clip Name | Duration (`s`) | Frames @ 60 Hz | Root Motion Dist (`m`) | Mean Speed (`m/s`) |
| --- | --- | --- | --- | --- | --- | --- |
| Idle | `5` | `a00_00_0000_Idle` | `2.000` | `120` | `0.000` | `0.00` |
| Walk | `47` | `a00_03_0010_Walk` | `1.067` | `64` | `1.823` | `1.71` |
| Jog | `46` | `a00_04_0010_Jog` | `0.767` | `46` | `3.300` | `4.30` |
| Sprint | `43` | `a00_05_0010_Dash` | `0.600` | `36` | `3.600` | `6.00` |
| Fast Roll | `593` | `a00_12_0021_DodgeRollingLong` | `1.533` | `92` | `6.000` | — |
| Fat Roll | `594` | `a00_12_0020_DodgeRollingShort` | `1.533` | `92` | `3.200` | — |
| Backstep | `767` | `a00_11_0031_StepBackRightLong` | `1.167` | `70` | `2.304` | — |

### 4.5 Coordinate Basis Conversion (Morpheme -> `FLVER`)
Morpheme stores transforms in **right-handed Z-up** space; `FLVER` uses **left-handed Y-up**:
```text
t_flver = ( tx,  tz,  ty)
q_flver = (-qx, -qz, -qy, qw)
```

---

## 5. Map Collision (`.msb` & `.hkx`) Coordinate Alignment

### 5.1 `.msb` Model & Part Types
In both `MODEL_PARAM_ST` and `PARTS_PARAM_ST`:
- `type == 1`: **`Object`** (placed props/boulders/rocks; intact `<key>_h.hkx` loaded from `model/obj/<key>.bnd`)
- `type == 3`: **`Collision`** (solid map collision geometry; `h99_*` entries are killplanes/triggers and excluded from walkable colliders)
- `type == 4`: **`Navmesh`**
- `type == 5`: **`ConnectCollision`** (secondary map collision parts, deduplicated against `type == 3`)

### 5.2 Havok Collision Archive & Packfile Layout
- Map collision archives live at `model/map/h<stem>.hkxbhd` + `.hkxbdt` (e.g. `h10_04_00_00.hkxbhd` / `.hkxbdt` for Majula `m10_04_00_00`).
- Object collision packfiles live inside `model/obj/<obj_model>.bnd` (preferring `<obj_model>_h.hkx` over fractured `*_1_h.hkx` variants).
- Each `.hkx` is a `DCX`-compressed Havok Packfile (`0x57E0E057, 0x10C0C010`), `file_version = 11`, SDK `hk_2014.1.0-r1`, layout `[8, 1, 0, 1]`, 3 sections (`__classnames__`, `__types__`, `__data__`).
- The parser resolves `local_fixups`, `global_fixups`, and `virtual_fixups`, traversing every `hkpRigidBody` (`m_transform` @ `+0x170`) and compound/leaf shape:
  - `hkpMoppBvTreeShape`, `hkpListShape`, `hkpConvexTranslateShape`, `hkpConvexTransformShape`, `hkpTransformShape`
  - `CustomParamStorageExtendedMeshShape`, `hkpStorageExtendedMeshShape`, `hkpExtendedMeshShape`
  - `hkpStorageExtendedMeshShapeMeshSubpartStorage` (`vertices` @ `+0x10`, `indices8` @ `+0x20`, `indices16` @ `+0x30`, `indices32` @ `+0x40`)
  - `hkpConvexVerticesShape` (`m_rotatedVertices` `hkFourTransposedPoints` @ `+0x50`, `num_verts` @ `+0x60`), `hkpBoxShape` (`half_extents` @ `+0x30`), `hkpCylinderShape`, `hkpCapsuleShape`.

### 5.3 Alignment with `FLVER` World Space
Havok collision vertices are already authored **1:1 in left-handed Y-up meters** matching `FLVER` `MapPiece` space once transformed by `MsbCollisionPart::world_matrix()`. No axis swap or scale conversion is required.

Verified by retail raycasts in Majula (`m10_04_00_00`):
- At `(X, Z) = (-10.0, -25.0)`: `FLVER m0000` `Y = 5.641` vs `HKX h02_1000` `Y = 5.632`
- At `(X, Z) = (9.68, -16.96)`: `FLVER m1608` `Y = 5.731` vs `HKX h02_3700` `Y = 5.728`
