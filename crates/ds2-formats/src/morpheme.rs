//! Clean-room parser for NaturalMotion Morpheme binary bundles (`.nmb`) and
//! compressed animation clips (`.nsa`).

use std::collections::BTreeMap;

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::flver::Flver2;
#[cfg(test)]
use crate::flver::FlverBone;

use crate::{BinaryCursor, FormatError};

mod pose;
pub use pose::LocalPose;

/// Classification of a Morpheme binary bundle chunk used by Dark Souls II animation assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MorphemeAssetKind {
    NetworkDef,
    AnimationSource,
    Rig,
    Markup,
    Unknown(u32),
}

impl From<u32> for MorphemeAssetKind {
    fn from(raw: u32) -> Self {
        match raw {
            0x01 => Self::NetworkDef,
            0x02 => Self::AnimationSource,
            0x03 => Self::Rig,
            0x04 => Self::Markup,
            other => Self::Unknown(other),
        }
    }
}

/// Clean-room header descriptor for Morpheme `NMB1` runtime animation bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MorphemeBundleHeader {
    pub platform_tag: u32,
    pub asset_kind: MorphemeAssetKind,
    pub runtime_version: u32,
    pub alignment: u32,
    pub payload_size: u64,
}

impl MorphemeBundleHeader {
    /// Parses a clean-room `NMB1` Morpheme bundle header.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic("Morpheme", *b"NMB1")?;
        let platform_tag = cursor.read_u32_le("Morpheme platform_tag")?;
        let raw_kind = cursor.read_u32_le("Morpheme asset_kind")?;
        let runtime_version = cursor.read_u32_le("Morpheme runtime_version")?;
        let alignment = cursor.read_u32_le("Morpheme alignment")?;
        if alignment == 0 || !alignment.is_power_of_two() {
            return Err(FormatError::MalformedRecord {
                format: "Morpheme",
                detail: format!("invalid non-power-of-two alignment: {alignment}"),
            });
        }
        let payload_size = cursor.read_u64_le("Morpheme payload_size")?;

        Ok(Self {
            platform_tag,
            asset_kind: MorphemeAssetKind::from(raw_kind),
            runtime_version,
            alignment,
            payload_size,
        })
    }
}

/// Converts a Morpheme right-handed Z-up translation vector to `FLVER` left-handed Y-up space.
pub fn morpheme_to_flver_translation(t: Vec3) -> Vec3 {
    Vec3::new(t.x, t.z, t.y)
}

/// Converts a Morpheme right-handed Z-up quaternion to `FLVER` left-handed Y-up space.
pub fn morpheme_to_flver_quat(q: Quat) -> Quat {
    Quat::from_xyzw(-q.x, -q.z, -q.y, q.w).normalize()
}

/// Raw chunk descriptor inside a retail Morpheme 4.x `SimpleBundle` (`.nmb`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MorphemeBundleChunk {
    pub asset_type: u32,
    pub asset_id: u32,
    pub guid: [u8; 16],
    pub alignment: u32,
    pub platform_flags: u32,
    pub payload_offset: usize,
    pub payload_size: usize,
}

/// `AnimRigDef` descriptor extracted from a Morpheme `.nmb` bundle (`asset_type == 1`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MorphemeRig {
    pub hierarchy_offset: u64,
    pub trajectory_bone_index: u32,
    pub character_root_bone_index: u32,
    pub bone_name_map_offset: u64,
    pub bind_pose_offset: u64,
    pub bind_locals: Vec<LocalPose>,
    pub parent_indices: Vec<i32>,
    pub bone_names: Vec<String>,
}

impl MorphemeRig {
    /// Constructs a synthetic rig from an ordered list of bone names (for CI-safe unit tests).
    pub fn from_bone_names(bone_names: Vec<String>) -> Self {
        Self {
            bone_names,
            ..Default::default()
        }
    }

    /// Resolves an `.nsa` animation channel index to its bone name using `anim_to_rig` when
    /// available, falling back to the DS2 `CharacterWorldSpaceTM` offset convention or direct
    /// rig index lookup.
    pub fn channel_bone_name<'a>(
        &'a self,
        anim_to_rig: Option<&[u16]>,
        channel_index: usize,
        clip_channel_count: u32,
    ) -> Option<&'a str> {
        self.bone_names
            .get(self.channel_index(anim_to_rig, channel_index, clip_channel_count)?)
            .map(String::as_str)
    }

    fn channel_index(&self, map: Option<&[u16]>, channel: usize, count: u32) -> Option<usize> {
        if let Some(map) = map {
            return map.get(channel).copied().map(usize::from);
        }
        let skip_world = self
            .bone_names
            .first()
            .is_some_and(|n| n == "CharacterWorldSpaceTM")
            && count as usize + 1 == self.bone_names.len();
        channel.checked_add(usize::from(skip_world))
    }
}

/// Parsed Morpheme 4.x `SimpleBundle` (`.nmb`) container.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MorphemeBundle {
    pub chunks: Vec<MorphemeBundleChunk>,
    pub rigs: Vec<MorphemeRig>,
    pub anim_to_rig_maps: Vec<Vec<u16>>,
}

fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 {
        return value;
    }
    let rem = value % align;
    if rem == 0 {
        value
    } else {
        value + (align - rem)
    }
}

impl MorphemeBundle {
    /// Parses a retail Morpheme 4.x `SimpleBundle` (48-byte chunk header with `magic == 0x18`,
    /// `version == 10`).
    pub fn parse_simple_bundle(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        let mut chunks = Vec::new();
        let mut rigs = Vec::new();
        let mut anim_to_rig_maps = Vec::new();
        let mut pos = 0usize;

        while pos + 0x30 <= data.len() {
            let mut cursor = BinaryCursor::new(&data);
            cursor.seek(pos, "Morpheme chunk header")?;
            let magic = cursor.read_u32_le("Morpheme chunk magic")?;
            let version = cursor.read_u32_le("Morpheme chunk version")?;
            if magic != 0x18 || version != 10 {
                break;
            }
            let asset_type = cursor.read_u32_le("Morpheme asset_type")?;
            let asset_id = cursor.read_u32_le("Morpheme asset_id")?;
            let guid = cursor.read_array::<16>("Morpheme guid")?;
            let data_size = cursor.read_u64_le("Morpheme data_size")? as usize;
            let alignment = cursor.read_u32_le("Morpheme alignment")?.max(1);
            let platform_flags = cursor.read_u32_le("Morpheme platform_flags")?;

            let payload_start = align_up(pos + 0x30, alignment as usize);
            let payload_end =
                payload_start
                    .checked_add(data_size)
                    .ok_or(FormatError::UnexpectedEof {
                        context: "Morpheme chunk payload",
                        offset: payload_start,
                        needed: data_size,
                    })?;
            if payload_end > data.len() {
                return Err(FormatError::UnexpectedEof {
                    context: "Morpheme chunk payload",
                    offset: data.len(),
                    needed: payload_end - data.len(),
                });
            }

            if asset_type == 1 && data_size >= 0x40 {
                let p = &data[payload_start..payload_end];
                let hierarchy_offset = read_u64_le(p, 0x20);
                let trajectory_bone_index = read_u32_le(p, 0x28);
                let character_root_bone_index = read_u32_le(p, 0x2C);
                let bone_name_map_offset = read_u64_le(p, 0x30);
                let bind_pose_offset = read_u64_le(p, 0x38);

                let parent_indices = parse_rig_parent_indices(p, hierarchy_offset as usize);
                let bone_names = parse_nmp_string_table(p, bone_name_map_offset as usize);

                rigs.push(MorphemeRig {
                    hierarchy_offset,
                    trajectory_bone_index,
                    character_root_bone_index,
                    bone_name_map_offset,
                    bind_pose_offset,
                    bind_locals: pose::read_bind_pose(
                        p,
                        bind_pose_offset as usize,
                        parent_indices.len(),
                    ),
                    parent_indices,
                    bone_names,
                });
            } else if asset_type == 2 && data_size >= 0x4A {
                let p = &data[payload_start..payload_end];
                let map_type = read_u32_le(p, 0x00);
                if map_type == 1 {
                    let num_anim = read_u32_le(p, 0x38) as usize;
                    let rel = read_u64_le(p, 0x40) as usize;
                    let start = 0x38usize.saturating_add(rel);
                    if num_anim > 0
                        && num_anim <= 1024
                        && start.saturating_add(num_anim.saturating_mul(2)) <= p.len()
                    {
                        let mut map = Vec::with_capacity(num_anim);
                        for i in 0..num_anim {
                            map.push(read_u16_le(p, start + i * 2));
                        }
                        anim_to_rig_maps.push(map);
                    }
                }
            }

            chunks.push(MorphemeBundleChunk {
                asset_type,
                asset_id,
                guid,
                alignment,
                platform_flags,
                payload_offset: payload_start,
                payload_size: data_size,
            });
            pos = align_up(payload_end, 4);
        }

        if chunks.is_empty() {
            return Err(FormatError::MalformedRecord {
                format: "Morpheme",
                detail: "no valid SimpleBundle chunks found".to_owned(),
            });
        }

        Ok(Self {
            chunks,
            rigs,
            anim_to_rig_maps,
        })
    }
}

fn parse_rig_parent_indices(p: &[u8], hoff: usize) -> Vec<i32> {
    if hoff.saturating_add(0x10) > p.len() {
        return Vec::new();
    }
    let nb = read_u32_le(p, hoff) as usize;
    if nb == 0 || nb > 1024 {
        return Vec::new();
    }
    let start = hoff + 0x10;
    let end = start.saturating_add(nb.saturating_mul(4));
    if end > p.len() {
        return Vec::new();
    }
    let mut parents = Vec::with_capacity(nb);
    for i in 0..nb {
        let off = start + i * 4;
        parents.push(i32::from_le_bytes([
            p[off],
            p[off + 1],
            p[off + 2],
            p[off + 3],
        ]));
    }
    parents
}

fn parse_nmp_string_table(p: &[u8], nmap: usize) -> Vec<String> {
    if nmap.saturating_add(0x20) > p.len() {
        return Vec::new();
    }
    let num_entries = read_u32_le(p, nmap) as usize;
    if num_entries == 0 || num_entries > 1024 {
        return Vec::new();
    }
    let ids_rel = read_u64_le(p, nmap + 8) as usize;
    let offs_rel = read_u64_le(p, nmap + 0x10) as usize;
    let data_rel = read_u64_le(p, nmap + 0x18) as usize;

    let ids_start = nmap.saturating_add(ids_rel);
    let offs_start = nmap.saturating_add(offs_rel);
    let data_start = nmap.saturating_add(data_rel);
    let table_bytes = num_entries.saturating_mul(4);
    if ids_start.saturating_add(table_bytes) > p.len()
        || offs_start.saturating_add(table_bytes) > p.len()
        || data_start >= p.len()
    {
        return Vec::new();
    }

    let mut entries = Vec::with_capacity(num_entries);
    let mut all_valid_ids = true;
    for i in 0..num_entries {
        let id = read_u32_le(p, ids_start + i * 4) as usize;
        if id >= num_entries {
            all_valid_ids = false;
        }
        let off = read_u32_le(p, offs_start + i * 4) as usize;
        let str_pos = data_start.saturating_add(off);
        let name = if str_pos < p.len() {
            let tail = &p[str_pos..];
            let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            String::from_utf8_lossy(&tail[..end]).into_owned()
        } else {
            String::new()
        };
        entries.push((id, name));
    }

    if all_valid_ids {
        let mut out = vec![String::new(); num_entries];
        for (id, name) in entries {
            out[id] = name;
        }
        out
    } else {
        entries.into_iter().map(|(_, name)| name).collect()
    }
}

/// Evaluates a Morpheme `.nsa` clip onto a `FLVER2` skeleton by matching channel bone names
/// through `rig` (and optional `anim_to_rig` map) rather than raw numeric indices.
pub fn evaluate_morpheme_clip_on_flver(
    flver: &Flver2,
    rig: &MorphemeRig,
    anim_to_rig: Option<&[u16]>,
    clip: &NsaAnimationClip,
    time_sec: f32,
    looping: bool,
) -> Vec<Mat4> {
    let bind = flver.compute_bind_pose_matrices();
    let Some(inverse) = rig.inverse_bind() else {
        return bind;
    };
    let pose = rig.sample_pose(anim_to_rig, clip, time_sec, looping);
    let Some(delta) = rig.deltas(&pose, &inverse) else {
        return bind;
    };
    rig.palette_indices(flver)
        .into_iter()
        .zip(bind)
        .map(|(slot, b)| slot.map_or(b, |r| delta[r] * b))
        .collect()
}

/// Decoded local translation/rotation track for a single bone in `FLVER` LH Y-Up space.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NsaBoneTrack {
    pub bone_index: usize,
    pub translations: Vec<Vec3>,
    pub rotations: Vec<Quat>,
}

/// Decoded Morpheme `.nsa` (`AnimSourceNSA`) animation clip.
#[derive(Debug, Clone, PartialEq)]
pub struct NsaAnimationClip {
    pub name: String,
    pub clip_id: Option<i32>,
    pub duration: f32,
    pub sample_frequency: f32,
    pub rig_bone_count: u32,
    pub tracks: Vec<NsaBoneTrack>,
    /// Root-motion translation samples in `FLVER` Left-Handed Y-Up meters.
    pub root_motion: Vec<Vec3>,
}

impl NsaAnimationClip {
    /// Attaches an archive entry / Morpheme clip ID to this decoded clip.
    pub fn with_clip_id(mut self, id: i32) -> Self {
        self.clip_id = Some(id);
        self
    }

    /// Constructs a synthetic clip for CI-safe unit tests and runtime fallback poses.
    pub fn from_synthetic_tracks(
        name: impl Into<String>,
        duration: f32,
        sample_frequency: f32,
        rig_bone_count: u32,
        tracks: Vec<NsaBoneTrack>,
        root_motion: Vec<Vec3>,
    ) -> Self {
        Self {
            name: name.into(),
            clip_id: None,
            duration: duration.max(0.0),
            sample_frequency: sample_frequency.max(1.0),
            rig_bone_count,
            tracks,
            root_motion,
        }
    }

    /// Parses a Morpheme 4.x `AnimSourceNSA` binary buffer (`.nsa` or `.nsa.dcx`).
    ///
    /// Decodes header metadata (`duration`, `sample_frequency`, `rig_bone_count`), static
    /// position/rotation tracks (`StaticSectionNSA`), dynamic quantized tracks (`SectionDataNSA`),
    /// and root-motion samples (`TrajectorySourceNSA`), converting from Morpheme RH Z-up to
    /// `FLVER` LH Y-up space.
    pub fn parse(name: impl Into<String>, bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        if data.len() < 0xC0 {
            return Err(FormatError::UnexpectedEof {
                context: "NSA AnimSourceNSA header",
                offset: data.len(),
                needed: 0xC0 - data.len(),
            });
        }
        let duration = read_f32_le(&data, 0x28);
        let sample_frequency = read_f32_le(&data, 0x2C);
        let rig_bone_count = read_u32_le(&data, 0x30);
        let num_sections = read_u32_le(&data, 0x34) as usize;

        if !duration.is_finite()
            || duration < 0.0
            || !sample_frequency.is_finite()
            || sample_frequency <= 0.0
            || rig_bone_count == 0
            || rig_bone_count > 1024
        {
            return Err(FormatError::MalformedRecord {
                format: "NSA",
                detail: format!(
                    "invalid header duration={duration} freq={sample_frequency} bones={rig_bone_count}"
                ),
            });
        }

        let static_pos_chans_ptr = read_u64_le(&data, 0x40) as usize;
        let static_rot_chans_ptr = read_u64_le(&data, 0x48) as usize;
        let dyn_pos_tables_ptr = read_u64_le(&data, 0x50) as usize;
        let dyn_rot_tables_ptr = read_u64_le(&data, 0x58) as usize;
        let pos_means_qmin = read_vec3_le(&data, 0x60);
        let pos_means_qext = read_vec3_le(&data, 0x6C);
        let num_pos_qsets = read_u32_le(&data, 0x78) as usize;
        let num_rot_qsets = read_u32_le(&data, 0x7C) as usize;
        let pos_qsets_ptr = read_u64_le(&data, 0x80) as usize;
        let rot_qsets_ptr = read_u64_le(&data, 0x88) as usize;
        let static_sec_ptr = read_u64_le(&data, 0x90) as usize;
        let sec_ptrs_ptr = match read_u64_le(&data, 0xB0) {
            0 => read_u64_le(&data, 0x98) as usize,
            ptr => ptr as usize,
        };
        let traj_ptr = read_u64_le(&data, 0xB8) as usize;

        let pos_qsets = read_qsets(&data, pos_qsets_ptr, num_pos_qsets);
        let rot_qsets = read_qsets(&data, rot_qsets_ptr, num_rot_qsets);

        let mut track_map: BTreeMap<usize, NsaBoneTrack> = BTreeMap::new();

        // 1. Static tracks (`StaticSectionNSA`)
        let static_pos_chans = read_channel_set_table(&data, static_pos_chans_ptr);
        let static_rot_chans = read_channel_set_table(&data, static_rot_chans_ptr);
        if static_sec_ptr > 0 && static_sec_ptr.saturating_add(0x48) <= data.len() {
            let s_base = static_sec_ptr;
            let p_cnt = read_u32_le(&data, s_base) as usize;
            let r_cnt = read_u32_le(&data, s_base + 0x04) as usize;
            let pos_qmin = read_vec3_le(&data, s_base + 0x08);
            let pos_qext = read_vec3_le(&data, s_base + 0x14);
            let rot_qmin = read_vec3_le(&data, s_base + 0x20);
            let rot_qext = read_vec3_le(&data, s_base + 0x2C);
            let pos_rel = read_u64_le(&data, s_base + 0x38) as usize;
            let rot_rel = read_u64_le(&data, s_base + 0x40) as usize;

            if pos_rel > 0 {
                let p_start = s_base.saturating_add(pos_rel);
                for (ci, &chan) in static_pos_chans.iter().take(p_cnt).enumerate() {
                    let off = p_start.saturating_add(ci * 6);
                    if off.saturating_add(6) > data.len() {
                        break;
                    }
                    let u0 = read_u16_le(&data, off) as f32;
                    let u1 = read_u16_le(&data, off + 2) as f32;
                    let u2 = read_u16_le(&data, off + 4) as f32;
                    let p = pos_qmin + Vec3::new(u0, u1, u2) * pos_qext;
                    let bone_idx = chan as usize;
                    let entry = track_map.entry(bone_idx).or_insert_with(|| NsaBoneTrack {
                        bone_index: bone_idx,
                        ..Default::default()
                    });
                    entry.translations.push(morpheme_to_flver_translation(p));
                }
            }

            if rot_rel > 0 {
                let r_start = s_base.saturating_add(rot_rel);
                for (ci, &chan) in static_rot_chans.iter().take(r_cnt).enumerate() {
                    let off = r_start.saturating_add(ci * 6);
                    if off.saturating_add(6) > data.len() {
                        break;
                    }
                    let u0 = read_u16_le(&data, off) as f32;
                    let u1 = read_u16_le(&data, off + 2) as f32;
                    let u2 = read_u16_le(&data, off + 4) as f32;
                    let v = rot_qmin + Vec3::new(u0, u1, u2) * rot_qext;
                    let q = morpheme_to_flver_quat(tqa_to_quat(v));
                    let bone_idx = chan as usize;
                    let entry = track_map.entry(bone_idx).or_insert_with(|| NsaBoneTrack {
                        bone_index: bone_idx,
                        ..Default::default()
                    });
                    entry.rotations.push(q);
                }
            }
        }

        // 2. Dynamic tracks (`SectionDataNSA`)
        for sec_idx in 0..num_sections {
            let Some(sec_base) =
                read_u64_opt(&data, sec_ptrs_ptr.saturating_add(sec_idx * 8)).map(|v| v as usize)
            else {
                break;
            };
            if sec_base == 0 || sec_base.saturating_add(0x30) > data.len() {
                continue;
            }
            let dyn_pos_chans = read_u64_opt(&data, dyn_pos_tables_ptr.saturating_add(sec_idx * 8))
                .map(|p| read_channel_set_table(&data, p as usize))
                .unwrap_or_default();
            let dyn_rot_chans = read_u64_opt(&data, dyn_rot_tables_ptr.saturating_add(sec_idx * 8))
                .map(|p| read_channel_set_table(&data, p as usize))
                .unwrap_or_default();

            let num_samples = read_u32_le(&data, sec_base) as usize;
            let num_pos = read_u32_le(&data, sec_base + 0x04) as usize;
            let num_rot = read_u32_le(&data, sec_base + 0x08) as usize;
            let pos_samples_rel = read_u64_le(&data, sec_base + 0x10) as usize;
            let pos_qinfo_rel = read_u64_le(&data, sec_base + 0x18) as usize;
            let rot_samples_rel = read_u64_le(&data, sec_base + 0x20) as usize;
            let rot_qinfo_rel = read_u64_le(&data, sec_base + 0x28) as usize;

            if num_pos > 0 && !pos_qsets.is_empty() && pos_samples_rel > 0 && pos_qinfo_rel > 0 {
                let p_samples_base = sec_base.saturating_add(pos_samples_rel);
                let p_qinfo_base = sec_base.saturating_add(pos_qinfo_rel);
                for (ci, &chan) in dyn_pos_chans.iter().take(num_pos).enumerate() {
                    let qi_off = p_qinfo_base.saturating_add(ci * 6);
                    if qi_off.saturating_add(6) > data.len() {
                        break;
                    }
                    let mx = data[qi_off] as f32;
                    let my = data[qi_off + 1] as f32;
                    let mz = data[qi_off + 2] as f32;
                    let sx = data[qi_off + 3] as usize;
                    let sy = data[qi_off + 4] as usize;
                    let sz = data[qi_off + 5] as usize;
                    if sx >= pos_qsets.len() || sy >= pos_qsets.len() || sz >= pos_qsets.len() {
                        continue;
                    }
                    let p_mean = pos_means_qmin + Vec3::new(mx, my, mz) * pos_means_qext;
                    let bone_idx = chan as usize;
                    let entry = track_map.entry(bone_idx).or_insert_with(|| NsaBoneTrack {
                        bone_index: bone_idx,
                        ..Default::default()
                    });
                    for fi in 0..num_samples {
                        let s_off = p_samples_base.saturating_add((fi * num_pos + ci) * 4);
                        if s_off.saturating_add(4) > data.len() {
                            break;
                        }
                        let u = read_u32_le(&data, s_off);
                        let qx = ((u >> 21) & 0x7FF) as f32;
                        let qy = ((u >> 10) & 0x7FF) as f32;
                        let qz = (u & 0x3FF) as f32;
                        let dp = Vec3::new(
                            pos_qsets[sx].0.x + qx * pos_qsets[sx].1.x,
                            pos_qsets[sy].0.y + qy * pos_qsets[sy].1.y,
                            pos_qsets[sz].0.z + qz * pos_qsets[sz].1.z,
                        );
                        entry
                            .translations
                            .push(morpheme_to_flver_translation(p_mean + dp));
                    }
                }
            }

            if num_rot > 0 && !rot_qsets.is_empty() && rot_samples_rel > 0 && rot_qinfo_rel > 0 {
                let r_samples_base = sec_base.saturating_add(rot_samples_rel);
                let r_qinfo_base = sec_base.saturating_add(rot_qinfo_rel);
                let rot_stride = align_up(num_rot * 6, 4);
                for (ci, &chan) in dyn_rot_chans.iter().take(num_rot).enumerate() {
                    let qi_off = r_qinfo_base.saturating_add(ci * 6);
                    if qi_off.saturating_add(6) > data.len() {
                        break;
                    }
                    let mx = data[qi_off] as f32;
                    let my = data[qi_off + 1] as f32;
                    let mz = data[qi_off + 2] as f32;
                    let sx = data[qi_off + 3] as usize;
                    let sy = data[qi_off + 4] as usize;
                    let sz = data[qi_off + 5] as usize;
                    if sx >= rot_qsets.len() || sy >= rot_qsets.len() || sz >= rot_qsets.len() {
                        continue;
                    }
                    let q_mean = tqa_to_quat(Vec3::new(
                        (mx - 128.0) / 128.0,
                        (my - 128.0) / 128.0,
                        (mz - 128.0) / 128.0,
                    ));
                    let bone_idx = chan as usize;
                    let entry = track_map.entry(bone_idx).or_insert_with(|| NsaBoneTrack {
                        bone_index: bone_idx,
                        ..Default::default()
                    });
                    for fi in 0..num_samples {
                        let s_off = r_samples_base
                            .saturating_add(fi * rot_stride)
                            .saturating_add(ci * 6);
                        if s_off.saturating_add(6) > data.len() {
                            break;
                        }
                        let u0 = read_u16_le(&data, s_off) as f32;
                        let u1 = read_u16_le(&data, s_off + 2) as f32;
                        let u2 = read_u16_le(&data, s_off + 4) as f32;
                        let dx = rot_qsets[sx].0.x + u0 * rot_qsets[sx].1.x;
                        let dy = rot_qsets[sy].0.y + u1 * rot_qsets[sy].1.y;
                        let dz = rot_qsets[sz].0.z + u2 * rot_qsets[sz].1.z;
                        let q_morpheme = (q_mean * tqa_to_quat(Vec3::new(dx, dy, dz))).normalize();
                        entry.rotations.push(morpheme_to_flver_quat(q_morpheme));
                    }
                }
            }
        }

        // 3. TrajectorySourceNSA root motion
        let mut root_motion = Vec::new();
        if traj_ptr > 0 && traj_ptr.saturating_add(0x60) <= data.len() {
            let t_cnt = read_u32_le(&data, traj_ptr + 0x24) as usize;
            let qmin = read_vec3_le(&data, traj_ptr + 0x28);
            let qext = read_vec3_le(&data, traj_ptr + 0x34);
            let s_off = read_u64_le(&data, traj_ptr + 0x58) as usize;
            let samples_abs = traj_ptr.saturating_add(s_off);
            if t_cnt > 0
                && s_off > 0
                && qmin.is_finite()
                && qext.is_finite()
                && samples_abs.saturating_add(t_cnt.saturating_mul(4)) <= data.len()
            {
                root_motion.reserve(t_cnt);
                for i in 0..t_cnt {
                    let u = read_u32_le(&data, samples_abs + i * 4);
                    let p = Vec3::new(
                        ((u >> 21) & 0x7FF) as f32 * qext.x + qmin.x,
                        ((u >> 10) & 0x7FF) as f32 * qext.y + qmin.y,
                        (u & 0x3FF) as f32 * qext.z + qmin.z,
                    );
                    root_motion.push(morpheme_to_flver_translation(p));
                }
            }
        }

        let tracks: Vec<NsaBoneTrack> = track_map.into_values().collect();
        let max_track_samples = tracks
            .iter()
            .map(|t| t.translations.len().max(t.rotations.len()))
            .chain(std::iter::once(root_motion.len()))
            .max()
            .unwrap_or(0);
        let resolved_duration =
            if duration <= 1e-4 && max_track_samples > 1 && sample_frequency > 0.0 {
                (max_track_samples - 1) as f32 / sample_frequency
            } else {
                duration
            };

        Ok(Self {
            name: name.into(),
            clip_id: None,
            duration: resolved_duration,
            sample_frequency,
            rig_bone_count,
            tracks,
            root_motion,
        })
    }

    /// Wraps (when `looping`) or clamps (when non-looping) `time_sec` into `[0, self.duration]`.
    pub fn resolve_sample_time(&self, time_sec: f32, looping: bool) -> f32 {
        if self.duration <= 0.0 {
            return 0.0;
        }
        if looping {
            time_sec.rem_euclid(self.duration)
        } else {
            time_sec.clamp(0.0, self.duration)
        }
    }

    /// Samples a bone's local `(translation, rotation)` at `time_sec` (clamped into `[0, duration]`).
    pub fn sample_bone_local(&self, bone_index: usize, time_sec: f32) -> Option<(Vec3, Quat)> {
        self.sample_bone_local_mode(bone_index, time_sec, false)
    }

    /// Samples a bone's local `(translation, rotation)` at `time_sec` with explicit looping mode.
    pub fn sample_bone_local_mode(
        &self,
        bone_index: usize,
        time_sec: f32,
        looping: bool,
    ) -> Option<(Vec3, Quat)> {
        let track = self.tracks.iter().find(|t| t.bone_index == bone_index)?;
        let t = self.resolve_sample_time(time_sec, looping);
        let pos = sample_vec3_track(&track.translations, self.duration, t);
        let rot = sample_quat_track(&track.rotations, self.duration, t);
        Some((pos, rot))
    }

    /// Samples the root-motion translation in `FLVER` space at `time_sec` (clamped).
    pub fn sample_root_motion(&self, time_sec: f32) -> Vec3 {
        self.sample_root_motion_mode(time_sec, false)
    }

    /// Samples the root-motion translation in `FLVER` space at `time_sec` with explicit looping mode.
    pub fn sample_root_motion_mode(&self, time_sec: f32, looping: bool) -> Vec3 {
        if self.root_motion.is_empty() {
            return Vec3::ZERO;
        }
        let t = self.resolve_sample_time(time_sec, looping);
        sample_vec3_track(&self.root_motion, self.duration, t)
    }

    /// Converts clip duration to discrete 60 Hz frame count.
    pub fn duration_frames_60hz(&self) -> u32 {
        (self.duration * 60.0).round().max(0.0) as u32
    }
}

fn tqa_to_quat(v: Vec3) -> Quat {
    let v2 = v.length_squared();
    let denom = 1.0 + v2;
    Quat::from_xyzw(
        2.0 * v.x / denom,
        2.0 * v.y / denom,
        2.0 * v.z / denom,
        (1.0 - v2) / denom,
    )
    .normalize()
}

fn read_channel_set_table(data: &[u8], ptr: usize) -> Vec<u16> {
    if ptr == 0 || ptr.saturating_add(2) > data.len() {
        return Vec::new();
    }
    let count = read_u16_le(data, ptr) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = ptr.saturating_add(2 + i * 2);
        if off.saturating_add(2) > data.len() {
            break;
        }
        out.push(read_u16_le(data, off));
    }
    out
}

fn read_qsets(data: &[u8], ptr: usize, count: usize) -> Vec<(Vec3, Vec3)> {
    if ptr == 0 || count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = ptr.saturating_add(i * 24);
        if off.saturating_add(24) > data.len() {
            break;
        }
        out.push((read_vec3_le(data, off), read_vec3_le(data, off + 12)));
    }
    out
}

fn sample_vec3_track(samples: &[Vec3], duration: f32, time_sec: f32) -> Vec3 {
    if samples.is_empty() {
        return Vec3::ZERO;
    }
    if samples.len() == 1 || duration <= 0.0 {
        return samples[0];
    }
    let u = (time_sec.clamp(0.0, duration) / duration) * (samples.len() - 1) as f32;
    let i0 = (u.floor() as usize).min(samples.len() - 1);
    let i1 = (i0 + 1).min(samples.len() - 1);
    let frac = u - i0 as f32;
    samples[i0].lerp(samples[i1], frac)
}

fn sample_quat_track(samples: &[Quat], duration: f32, time_sec: f32) -> Quat {
    if samples.is_empty() {
        return Quat::IDENTITY;
    }
    if samples.len() == 1 || duration <= 0.0 {
        return samples[0].normalize();
    }
    let u = (time_sec.clamp(0.0, duration) / duration) * (samples.len() - 1) as f32;
    let i0 = (u.floor() as usize).min(samples.len() - 1);
    let i1 = (i0 + 1).min(samples.len() - 1);
    let frac = u - i0 as f32;
    samples[i0]
        .normalize()
        .slerp(samples[i1].normalize(), frac)
        .normalize()
}

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_u64_le(data: &[u8], off: usize) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&data[off..off + 8]);
    u64::from_le_bytes(arr)
}

fn read_u64_opt(data: &[u8], off: usize) -> Option<u64> {
    let slice = data.get(off..off.checked_add(8)?)?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Some(u64::from_le_bytes(arr))
}

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_vec3_le(data: &[u8], off: usize) -> Vec3 {
    Vec3::new(
        read_f32_le(data, off),
        read_f32_le(data, off + 4),
        read_f32_le(data, off + 8),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_morpheme_bundle_header() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"NMB1");
        buf.extend_from_slice(&0x5043_3634u32.to_le_bytes()); // "PC64" tag
        buf.extend_from_slice(&1u32.to_le_bytes()); // NetworkDef
        buf.extend_from_slice(&400u32.to_le_bytes());
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&2048u64.to_le_bytes());

        let hdr = MorphemeBundleHeader::parse(&buf).unwrap();
        assert_eq!(hdr.asset_kind, MorphemeAssetKind::NetworkDef);
        assert_eq!(hdr.alignment, 16);
        assert_eq!(hdr.payload_size, 2048);

        assert!(matches!(
            MorphemeBundleHeader::parse(b"XXXX123456789012345678901234"),
            Err(FormatError::InvalidMagic {
                format: "Morpheme",
                ..
            })
        ));
    }

    #[test]
    fn converts_basis_and_samples_synthetic_nsa_clip() {
        let flver_t = morpheme_to_flver_translation(Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(flver_t, Vec3::new(1.0, 3.0, 2.0));

        let q = morpheme_to_flver_quat(Quat::IDENTITY);
        assert!((q.w - 1.0).abs() < 1e-5);

        let clip = NsaAnimationClip::from_synthetic_tracks(
            "a00_04_5010_Jog_Female",
            0.767,
            60.0,
            73,
            vec![NsaBoneTrack {
                bone_index: 51,
                translations: vec![Vec3::ZERO, Vec3::new(0.0, 1.0, 0.0)],
                rotations: vec![
                    Quat::IDENTITY,
                    Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                ],
            }],
            vec![Vec3::ZERO, Vec3::new(0.0, 0.0, 3.3)],
        );
        assert_eq!(clip.duration_frames_60hz(), 46);
        let (t, _r) = clip.sample_bone_local(51, 0.767 * 0.5).unwrap();
        assert!((t.y - 0.5).abs() < 1e-4);
        assert!((clip.sample_root_motion(0.767).z - 3.3).abs() < 1e-4);
    }

    #[test]
    fn parses_synthetic_nsa_binary_tracks_and_trajectory() {
        let mut buf = vec![0u8; 0xC0];
        let write_u32 = |b: &mut [u8], off: usize, v: u32| {
            b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        let write_u64 = |b: &mut [u8], off: usize, v: u64| {
            b[off..off + 8].copy_from_slice(&v.to_le_bytes());
        };
        let write_f32 = |b: &mut [u8], off: usize, v: f32| {
            b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };

        // Header: duration=1.0s, freq=30Hz, bones=58, num_sections=1
        write_f32(&mut buf, 0x28, 1.0);
        write_f32(&mut buf, 0x2C, 30.0);
        write_u32(&mut buf, 0x30, 58);
        write_u32(&mut buf, 0x34, 1);

        // Static channel tables
        let static_pos_chans = buf.len();
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&3u16.to_le_bytes()); // bone 3
        let static_rot_chans = buf.len();
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes()); // bone 4

        // Dynamic channel tables (1 section)
        let dyn_pos_table0 = buf.len();
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // bone 1
        let dyn_rot_table0 = buf.len();
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes()); // bone 2

        let dyn_pos_tables_ptr = buf.len();
        buf.extend_from_slice(&(dyn_pos_table0 as u64).to_le_bytes());
        let dyn_rot_tables_ptr = buf.len();
        buf.extend_from_slice(&(dyn_rot_table0 as u64).to_le_bytes());

        // Quantization sets (1 pos qset, 1 rot qset)
        let pos_qsets_ptr = buf.len();
        for f in [0.0f32, 0.0, 0.0, 0.001, 0.001, 0.001] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        let rot_qsets_ptr = buf.len();
        for f in [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }

        // StaticSectionNSA: 1 pos (bone 3 -> (0.2, 0.4, 0.6) Morpheme -> (0.2, 0.6, 0.4) FLVER)
        // 1 rot (bone 4 -> identity)
        let static_sec_ptr = buf.len();
        buf.resize(static_sec_ptr + 0x48, 0);
        write_u32(&mut buf, static_sec_ptr, 1);
        write_u32(&mut buf, static_sec_ptr + 0x04, 1);
        write_f32(&mut buf, static_sec_ptr + 0x08, 0.0);
        write_f32(&mut buf, static_sec_ptr + 0x14, 0.1);
        write_f32(&mut buf, static_sec_ptr + 0x18, 0.1);
        write_f32(&mut buf, static_sec_ptr + 0x1C, 0.1);
        write_u64(&mut buf, static_sec_ptr + 0x38, 0x48);
        write_u64(&mut buf, static_sec_ptr + 0x40, 0x50);
        // pos @ +0x48
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&6u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // pad to +0x50
        // rot @ +0x50
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());

        // SectionDataNSA: 2 samples, 1 dyn pos (bone 1), 1 dyn rot (bone 2)
        let sec0_ptr = buf.len();
        buf.resize(sec0_ptr + 0x30, 0);
        write_u32(&mut buf, sec0_ptr, 2); // num_samples
        write_u32(&mut buf, sec0_ptr + 0x04, 1); // num_pos
        write_u32(&mut buf, sec0_ptr + 0x08, 1); // num_rot
        write_u64(&mut buf, sec0_ptr + 0x10, 0x30); // pos_samples_rel
        write_u64(&mut buf, sec0_ptr + 0x18, 0x38); // pos_qinfo_rel
        write_u64(&mut buf, sec0_ptr + 0x20, 0x40); // rot_samples_rel
        write_u64(&mut buf, sec0_ptr + 0x28, 0x50); // rot_qinfo_rel
        // pos sample 0: (0,0,0), sample 1: (100, 0, 200)
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&((100u32 << 21) | 200u32).to_le_bytes());
        // pos qinfo: mean=(0,0,0), qset=(0,0,0) + 2B pad
        buf.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        // rot samples (stride align4(6)=8): 2 frames of identity delta
        buf.extend_from_slice(&[0u8; 16]);
        // rot qinfo: mean=(128,128,128), qset=(0,0,0)
        buf.extend_from_slice(&[128, 128, 128, 0, 0, 0, 0, 0]);

        let sec_ptrs_ptr = buf.len();
        buf.extend_from_slice(&(sec0_ptr as u64).to_le_bytes());

        // TrajectorySourceNSA: 2 samples from (0,0,0) to (0, 3.0, 0) Morpheme -> (0, 0, 3.0) FLVER
        let traj_ptr = buf.len();
        buf.resize(traj_ptr + 0x60, 0);
        write_u32(&mut buf, traj_ptr + 0x24, 2); // t_cnt
        write_f32(&mut buf, traj_ptr + 0x34, 0.0); // qext.x
        write_f32(&mut buf, traj_ptr + 0x38, 3.0 / 2047.0); // qext.y
        write_f32(&mut buf, traj_ptr + 0x3C, 0.0); // qext.z
        write_u64(&mut buf, traj_ptr + 0x58, 0x60); // s_off
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(2047u32 << 10).to_le_bytes());

        // Wire header pointers
        write_u64(&mut buf, 0x40, static_pos_chans as u64);
        write_u64(&mut buf, 0x48, static_rot_chans as u64);
        write_u64(&mut buf, 0x50, dyn_pos_tables_ptr as u64);
        write_u64(&mut buf, 0x58, dyn_rot_tables_ptr as u64);
        write_u32(&mut buf, 0x78, 1);
        write_u32(&mut buf, 0x7C, 1);
        write_u64(&mut buf, 0x80, pos_qsets_ptr as u64);
        write_u64(&mut buf, 0x88, rot_qsets_ptr as u64);
        write_u64(&mut buf, 0x90, static_sec_ptr as u64);
        write_u64(&mut buf, 0xB0, sec_ptrs_ptr as u64);
        write_u64(&mut buf, 0xB8, traj_ptr as u64);

        let clip = NsaAnimationClip::parse("synthetic_jog", &buf).unwrap();
        assert_eq!(clip.rig_bone_count, 58);
        assert_eq!(clip.tracks.len(), 4);

        let (b3_pos, _) = clip.sample_bone_local(3, 0.0).unwrap();
        assert!((b3_pos - Vec3::new(0.2, 0.6, 0.4)).length() < 1e-4);

        let (b1_pos_end, _) = clip.sample_bone_local(1, 1.0).unwrap();
        assert!((b1_pos_end - Vec3::new(0.1, 0.2, 0.0)).length() < 1e-4);

        let (b2_rot, _) = clip.sample_bone_local(2, 0.5).unwrap();
        assert!(b2_rot == Vec3::ZERO);
        let (_, b2_q) = clip.sample_bone_local(2, 0.5).unwrap();
        assert!((b2_q.w.abs() - 1.0).abs() < 1e-4);

        // Exercise the spec's +0x98 section table and a non-identity TQA
        // residual on Morpheme Y (negative FLVER Z) in the padded second frame.
        write_u64(&mut buf, 0xB0, 0);
        write_u64(&mut buf, 0x98, sec_ptrs_ptr as u64);
        write_f32(&mut buf, rot_qsets_ptr + 16, 0.125);
        buf[sec0_ptr + 0x4a] = 2;
        let rotated = NsaAnimationClip::parse("rotation", &buf).unwrap();
        let (_, end_q) = rotated.sample_bone_local(2, 1.).unwrap();
        let expected = Quat::from_rotation_z(-4. * 0.25f32.atan());
        assert!(end_q.is_normalized() && end_q.abs_diff_eq(expected, 1e-5));

        // Exercise noncommuting mean and residual, and a static TQA scale.
        buf[sec0_ptr + 0x50] = 160;
        write_f32(&mut buf, static_sec_ptr + 0x34, 0.0625);
        buf[static_sec_ptr + 0x54] = 4;
        let mixed = NsaAnimationClip::parse("mixed", &buf).unwrap();
        let angle = -4. * 0.25f32.atan();
        let (_, dynamic) = mixed.sample_bone_local(2, 1.).unwrap();
        assert!(dynamic.abs_diff_eq(Quat::from_rotation_x(angle) * expected, 1e-5));
        let (_, fixed) = mixed.sample_bone_local(4, 0.).unwrap();
        assert!(fixed.abs_diff_eq(Quat::from_rotation_y(angle), 1e-5));

        let rm_end = clip.sample_root_motion(1.0);
        assert!((rm_end - Vec3::new(0.0, 0.0, 3.0)).length() < 1e-3);
    }

    fn test_bone(name: &str, parent_index: i16, translation: Vec3) -> FlverBone {
        FlverBone {
            name: name.to_owned(),
            parent_index,
            child_index: -1,
            next_sibling_index: -1,
            prev_sibling_index: -1,
            translation,
            rotation: Vec3::ZERO,
            scale: Vec3::ONE,
        }
    }
    fn test_master() -> Flver2 {
        use crate::flver::FlverHeader;
        Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 0,
                material_count: 0,
                bone_count: 3,
                mesh_count: 0,
                vertex_buffer_count: 0,
                bounding_min: Vec3::NEG_ONE,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![],
            materials: vec![],
            bones: vec![
                test_bone("Character", -1, Vec3::ZERO),
                test_bone("Pelvis", 0, Vec3::new(0.0, 1.0, 0.0)),
                test_bone("Head", 1, Vec3::new(0.0, 0.5, 0.0)),
            ],
            meshes: vec![],
        }
    }

    #[test]
    fn subset_leg_keeps_lengths_and_inherits_skipped_parent_bend() {
        let mut part = test_master();
        part.bones = vec![
            test_bone("L_Thigh", -1, Vec3::Y * 2.),
            test_bone("L_Calf", 0, Vec3::NEG_Y),
            test_bone("L_Foot", 1, Vec3::NEG_Y),
            test_bone("Strap", 1, Vec3::X * 0.2),
        ];
        part.header.bone_count = 4;
        let rig = MorphemeRig {
            bone_names: ["Root", "L_Thigh", "Spacer", "L_Calf", "L_Foot"]
                .map(String::from)
                .to_vec(),
            parent_indices: vec![-1, 0, 1, 2, 3],
            bind_locals: [Vec3::Y, Vec3::Y, -Vec3::Y * 0.4, -Vec3::Y * 0.6, -Vec3::Y]
                .map(LocalPose::at)
                .to_vec(),
            ..Default::default()
        };
        let quarter = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let clip = NsaAnimationClip::from_synthetic_tracks(
            "bend",
            1.,
            60.,
            2,
            [quarter.inverse(), quarter]
                .into_iter()
                .enumerate()
                .map(|(bone_index, q)| NsaBoneTrack {
                    bone_index,
                    rotations: vec![q],
                    translations: vec![],
                })
                .collect(),
            vec![],
        );
        let world = evaluate_morpheme_clip_on_flver(&part, &rig, Some(&[3, 1]), &clip, 0., false);
        let points: Vec<_> = world.iter().map(|m| m.w_axis.truncate()).collect();
        assert!(points[0].abs_diff_eq(Vec3::Y * 2., 1e-5));
        assert!((points[1] - points[0]).abs_diff_eq(Vec3::NEG_Z, 1e-5));
        assert!((points[2] - points[1]).abs_diff_eq(Vec3::NEG_Y, 1e-5));
        assert!((points[3] - points[1]).abs_diff_eq(Vec3::X * 0.2, 1e-5));
        for (animated, inv) in world.iter().zip(part.compute_inverse_bind_pose_matrices()) {
            assert!(((*animated * inv).determinant() - 1.).abs() < 1e-5);
        }
    }

    #[test]
    fn padded_bind_streams_match_flver_yzx_world_including_x_and_z() {
        let mut part = test_master();
        part.bones[1].translation = Vec3::new(1., 2., -3.);
        part.bones[1].rotation = Vec3::new(0.3, -0.4, 0.5);
        part.bones[2].translation = Vec3::new(-0.1, 0.5, 0.2);
        let mut payload = vec![0u8; 0x100];
        let q =
            Quat::from_rotation_z(0.4) * Quat::from_rotation_y(-0.5) * Quat::from_rotation_x(-0.3);
        for (i, (translation, rotation)) in [
            (Vec3::ZERO, Quat::IDENTITY),
            (Vec3::new(1., -3., 2.), q),
            (Vec3::new(-0.1, 0.2, 0.5), Quat::IDENTITY),
        ]
        .into_iter()
        .enumerate()
        {
            let pos = 0x90 + i * 16;
            for (j, v) in translation.extend(0.).to_array().into_iter().enumerate() {
                payload[pos + j * 4..pos + j * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            for (j, v) in rotation.to_array().into_iter().enumerate() {
                payload[pos + 64 + j * 4..pos + 68 + j * 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        let rig = MorphemeRig {
            parent_indices: vec![-1, 0, 1],
            bone_names: part.bones.iter().map(|b| b.name.clone()).collect(),
            bind_locals: pose::read_bind_pose(&payload, 0x40, 3),
            ..Default::default()
        };
        for (actual, expected) in rig
            .world(&rig.bind_locals)
            .unwrap()
            .iter()
            .zip(part.compute_bind_pose_matrices())
        {
            assert!(actual.abs_diff_eq(expected, 1e-5));
        }
        assert!(pose::read_bind_pose(&payload[..0xff], 0x40, 3).is_empty());
        // Same pose without the fourth SIMD lane. Zero header padding must
        // not shift all the translations by one bone.
        payload.copy_within(0xd0..0x100, 0xc0);
        payload[0x60..0x68].copy_from_slice(&0x50u64.to_le_bytes());
        payload[0x68..0x70].copy_from_slice(&0x80u64.to_le_bytes());
        assert_eq!(pose::read_bind_pose(&payload, 0x40, 3), rig.bind_locals);
    }

    #[test]
    fn calf_helpers_follow_the_same_side_calf_despite_thigh_parent() {
        let rig = MorphemeRig::from_bone_names(
            ["R_Calf", "L_Thigh", "R_Thigh", "L_Calf"]
                .map(String::from)
                .to_vec(),
        );
        let mut part = test_master();
        part.bones = vec![
            test_bone("L_Thigh", -1, Vec3::ZERO),
            test_bone("R_Thigh", -1, Vec3::ZERO),
            test_bone("LCalfTwist", 0, Vec3::NEG_Y),
            test_bone("RCalfTwist", 1, Vec3::NEG_Y),
        ];
        assert_eq!(
            rig.palette_indices(&part),
            [Some(1), Some(2), Some(3), Some(0)]
        );
    }

    #[test]
    fn forearm_delta_preserves_part_axes_and_unmapped_twist() {
        let mut rig = MorphemeRig::from_bone_names(vec!["R_Forearm".into()]);
        rig.parent_indices = vec![-1];
        rig.bind_locals = vec![LocalPose::at(Vec3::Y)];
        let quarter = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let q = morpheme_to_flver_quat(quarter.inverse());
        assert!((q * Vec3::Y).abs_diff_eq(Vec3::Z, 1e-5));
        let clip = NsaAnimationClip::from_synthetic_tracks(
            "roll",
            1.,
            30.,
            1,
            vec![NsaBoneTrack {
                bone_index: 0,
                rotations: vec![Quat::IDENTITY, -q],
                translations: vec![],
            }],
            vec![],
        );
        assert!(
            clip.sample_bone_local(0, 0.5)
                .unwrap()
                .1
                .dot(Quat::from_rotation_x(std::f32::consts::FRAC_PI_4))
                .abs()
                > 0.99999
        );
        for angle in [-0.7, 1.1] {
            let mut part = test_master();
            part.bones = vec![
                test_bone("R_Forearm", -1, Vec3::Y),
                test_bone("R_ForeTwist", 0, Vec3::Y),
                test_bone("Cuff", 1, Vec3::Z),
            ];
            part.bones[0].rotation.x = angle;
            let bind = part.compute_bind_pose_matrices();
            let slots = rig.palette_indices(&part);
            assert_eq!(slots, [Some(0); 3]);
            let deltas = rig
                .deltas(&rig.bind_locals, &rig.inverse_bind().unwrap())
                .unwrap();
            for slot in slots {
                assert_eq!(deltas[slot.unwrap()], Mat4::IDENTITY);
            }
            for t in [0., 1.] {
                let world = evaluate_morpheme_clip_on_flver(&part, &rig, None, &clip, t, false);
                for (w, b) in world.into_iter().zip(&bind) {
                    let skin = w * b.inverse();
                    assert!((skin.determinant() - 1.).abs() < 1e-5);
                    if t == 0. {
                        assert!(skin.abs_diff_eq(Mat4::IDENTITY, 1e-5));
                    } else {
                        assert!(w.abs_diff_eq(
                            Mat4::from_translation(Vec3::Y)
                                * Mat4::from_quat(quarter)
                                * Mat4::from_translation(-Vec3::Y)
                                * *b,
                            1e-5
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn different_part_pivots_preserve_bind_and_inherit_parent_rotation() {
        let master = test_master();
        let mut part = test_master();
        part.bones = vec![
            test_bone("Cuff", 1, Vec3::X),
            test_bone(" PEL_vis ", -1, Vec3::Y * 2.),
        ];
        part.header.bone_count = 2;
        let bind = master.compute_bind_pose_matrices();
        assert_eq!(
            part.retarget_skinning_from_master(&master.bones, &bind),
            [Mat4::IDENTITY; 2]
        );
        let mut rig = MorphemeRig::from_bone_names(vec!["pel-vis".into()]);
        rig.parent_indices = vec![-1];
        rig.bind_locals = vec![LocalPose::at(Vec3::Y)];
        let clip = NsaAnimationClip::from_synthetic_tracks(
            "pivot",
            1.,
            60.,
            1,
            vec![NsaBoneTrack {
                bone_index: 0,
                translations: vec![],
                rotations: vec![Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)],
            }],
            vec![],
        );
        let animated = evaluate_morpheme_clip_on_flver(&master, &rig, None, &clip, 0., false);
        let palette = part.retarget_skinning_from_master(&master.bones, &animated);
        let rest = part.compute_bind_pose_matrices();
        let cuff = (palette[0] * rest[0]).transform_point3(Vec3::ZERO);
        let pivot = (palette[1] * rest[1]).transform_point3(Vec3::ZERO);
        assert!(pivot.abs_diff_eq(Vec3::new(-1., 1., 0.), 1e-5));
        assert!((cuff - pivot).abs_diff_eq(Vec3::Y, 1e-5));
    }

    #[test]
    fn remaps_morpheme_channels_by_bone_name_across_mismatched_flver_bone_orders() {
        use crate::flver::{FlverHeader, FlverMesh, FlverVertex};
        use glam::Mat4;

        // Morpheme rig has extra bone 0 ("CharacterWorldSpaceTM") and reversed order for Pelvis/Head.
        let mut rig = MorphemeRig::from_bone_names(vec![
            "CharacterWorldSpaceTM".to_owned(),
            "Character".to_owned(),
            "Head".to_owned(),
            "Pelvis".to_owned(),
        ]);
        rig.parent_indices = vec![-1, 0, 3, 1];
        rig.bind_locals = [Vec3::ZERO, Vec3::ZERO, Vec3::Y * 0.5, Vec3::Y]
            .map(LocalPose::at)
            .to_vec();
        // anim_to_rig maps channel 0 -> rig[1], 1 -> rig[2] ("Head"), 2 -> rig[3] ("Pelvis").
        let anim_to_rig = [1u16, 2, 3];

        let master = test_master();
        let make_bone = test_bone;

        // Clip moves channel 1 ("Head") up by +0.25 relative to Pelvis (local y=0.75).
        let clip = NsaAnimationClip::from_synthetic_tracks(
            "mismatched_order_test",
            1.0,
            60.0,
            3,
            vec![NsaBoneTrack {
                bone_index: 1, // rig[2] == "Head", NOT master[1] == "Pelvis"!
                translations: vec![Vec3::new(0.0, 0.75, 0.0)],
                rotations: vec![Quat::IDENTITY],
            }],
            vec![],
        );

        let master_world =
            evaluate_morpheme_clip_on_flver(&master, &rig, Some(&anim_to_rig), &clip, 0.0, false);
        // Pelvis stays at bind y=1.0; Head moves to y=1.75.
        assert!((master_world[1].transform_point3(Vec3::ZERO).y - 1.0).abs() < 1e-5);
        assert!((master_world[2].transform_point3(Vec3::ZERO).y - 1.75).abs() < 1e-5);

        // Armor part FLVER has reordered bones plus an extra child bone ("Face_Nose") under Head.
        let part = Flver2 {
            header: FlverHeader {
                bone_count: 3,
                ..master.header
            },
            unicode: true,
            dummies: vec![],
            materials: vec![],
            bones: vec![
                make_bone("Head", -1, Vec3::new(0.0, 1.5, 0.0)),
                make_bone("Face_Nose", 0, Vec3::new(0.0, 0.0, -0.1)),
                make_bone("Pelvis", -1, Vec3::new(0.0, 1.0, 0.0)),
            ],
            meshes: vec![],
        };
        let palette = part.retarget_skinning_from_master(&master.bones, &master_world);
        // Head and its extra child Face_Nose both translate by +0.25 along Y.
        let head_disp = palette[0].transform_point3(Vec3::new(0.0, 1.5, 0.0));
        assert!((head_disp.y - 1.75).abs() < 1e-5);
        let nose_disp = palette[1].transform_point3(Vec3::new(0.0, 1.5, -0.1));
        assert!((nose_disp.y - 1.75).abs() < 1e-5);
        assert!((nose_disp.z - (-0.1)).abs() < 1e-5);
        // Pelvis stays at identity skin matrix.
        assert!((palette[2] - Mat4::IDENTITY).abs_diff_eq(Mat4::ZERO, 1e-5));

        // Rigid/unweighted submesh falls back to default_bone_index.
        let rigid = FlverMesh {
            is_dynamic: false,
            material_index: 0,
            default_bone_index: 2,
            bone_indices: vec![],
            vertices: vec![],
            face_sets: vec![],
        };
        let (ridx, rw) = rigid.resolve_vertex_skinning(&FlverVertex::default());
        assert_eq!(ridx, [2, 0, 0, 0]);
        assert_eq!(rw, [1.0, 0.0, 0.0, 0.0]);
    }
}
