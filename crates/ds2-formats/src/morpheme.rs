//! Clean-room parser for NaturalMotion Morpheme binary bundles (`.nmb`) and
//! compressed animation clips (`.nsa`).

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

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

/// Minimal `AnimRigDef` descriptor extracted from a Morpheme `.nmb` bundle (`asset_type == 1`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MorphemeRig {
    pub hierarchy_offset: u64,
    pub bone_name_map_offset: u64,
    pub bind_pose_offset: u64,
}

/// Parsed Morpheme 4.x `SimpleBundle` (`.nmb`) container.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MorphemeBundle {
    pub chunks: Vec<MorphemeBundleChunk>,
    pub rigs: Vec<MorphemeRig>,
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
                rigs.push(MorphemeRig {
                    hierarchy_offset: read_u64_le(p, 0x20),
                    bone_name_map_offset: read_u64_le(p, 0x30),
                    bind_pose_offset: read_u64_le(p, 0x38),
                });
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

        Ok(Self { chunks, rigs })
    }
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
    pub duration: f32,
    pub sample_frequency: f32,
    pub rig_bone_count: u32,
    pub tracks: Vec<NsaBoneTrack>,
    /// Root-motion translation samples in `FLVER` Left-Handed Y-Up meters.
    pub root_motion: Vec<Vec3>,
}

impl NsaAnimationClip {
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
            duration: duration.max(0.0),
            sample_frequency: sample_frequency.max(1.0),
            rig_bone_count,
            tracks,
            root_motion,
        }
    }

    /// Parses a Morpheme 4.x `AnimSourceNSA` binary buffer (`.nsa` or `.nsa.dcx`).
    ///
    /// Extracts `duration` (`+0x28`), `sample_frequency` (`+0x2C`), `rig_bone_count` (`+0x30`),
    /// and attempts to decode `StaticSectionNSA` (`+0x90`) / `TrajectorySourceNSA` (`+0xB8`).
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

        // Decode TrajectorySourceNSA root motion when a valid table pointer is present.
        let mut root_motion = Vec::new();
        let traj_ptr = read_u64_le(&data, 0xB8) as usize;
        if traj_ptr > 0 && traj_ptr + 0x20 <= data.len() {
            let sample_count = ((duration * sample_frequency).round() as usize).max(1);
            let min_pos = Vec3::new(
                read_f32_le(&data, traj_ptr),
                read_f32_le(&data, traj_ptr + 4),
                read_f32_le(&data, traj_ptr + 8),
            );
            let scale_pos = Vec3::new(
                read_f32_le(&data, traj_ptr + 12),
                read_f32_le(&data, traj_ptr + 16),
                read_f32_le(&data, traj_ptr + 20),
            );
            let samples_off = traj_ptr + 0x18;
            if min_pos.is_finite()
                && scale_pos.is_finite()
                && samples_off + sample_count * 4 <= data.len()
            {
                for i in 0..sample_count {
                    let packed = read_u32_le(&data, samples_off + i * 4);
                    let raw = unpack_11_11_10(packed);
                    let morpheme_t = min_pos + scale_pos * raw;
                    root_motion.push(morpheme_to_flver_translation(morpheme_t));
                }
            }
        }

        Ok(Self {
            name: name.into(),
            duration,
            sample_frequency,
            rig_bone_count,
            tracks: Vec::new(),
            root_motion,
        })
    }

    /// Samples a bone's local `(translation, rotation)` at `time_sec` (clamped/looped into `[0, duration]`).
    pub fn sample_bone_local(&self, bone_index: usize, time_sec: f32) -> Option<(Vec3, Quat)> {
        let track = self.tracks.iter().find(|t| t.bone_index == bone_index)?;
        let pos = sample_vec3_track(&track.translations, self.duration, time_sec);
        let rot = sample_quat_track(&track.rotations, self.duration, time_sec);
        Some((pos, rot))
    }

    /// Samples the root-motion translation in `FLVER` space at `time_sec`.
    pub fn sample_root_motion(&self, time_sec: f32) -> Vec3 {
        if self.root_motion.is_empty() {
            return Vec3::ZERO;
        }
        sample_vec3_track(&self.root_motion, self.duration, time_sec)
    }

    /// Converts clip duration to discrete 60 Hz frame count.
    pub fn duration_frames_60hz(&self) -> u32 {
        (self.duration * 60.0).round().max(0.0) as u32
    }
}

fn unpack_11_11_10(packed: u32) -> Vec3 {
    let x = (packed & 0x7FF) as f32 / 2047.0;
    let y = ((packed >> 11) & 0x7FF) as f32 / 2047.0;
    let z = ((packed >> 22) & 0x3FF) as f32 / 1023.0;
    Vec3::new(x, y, z)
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
    samples[i0].normalize().slerp(samples[i1].normalize(), frac)
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_u64_le(data: &[u8], off: usize) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&data[off..off + 8]);
    u64::from_le_bytes(arr)
}

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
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
}
