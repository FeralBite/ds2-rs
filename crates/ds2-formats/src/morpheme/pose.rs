//! Rig-local samples and model-space skinning deltas in FLVER coordinates.
use super::{
    Flver2, Mat4, MorphemeRig, NsaAnimationClip, Quat, Vec3, align_up, morpheme_to_flver_quat,
    morpheme_to_flver_translation, read_f32_le, read_u64_le, read_vec3_le, sample_quat_track,
    sample_vec3_track,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalPose {
    pub translation: Vec3,
    pub rotation: Quat,
}

impl LocalPose {
    pub fn at(translation: Vec3) -> Self {
        Self {
            translation,
            rotation: Quat::IDENTITY,
        }
    }

    pub fn blend(self, target: Self, t: f32) -> Self {
        // glam slerp negates the destination when the dot product is negative.
        Self {
            translation: self.translation.lerp(target.translation, t),
            rotation: self.rotation.slerp(target.rotation, t).normalize(),
        }
    }
}

// NMP DataBuffer stores aligned Vector3 and Quat streams. Locate the streams
// inside the bind attribute independently of the platform header size. Require
// unit quaternions for the entire rig and an identity world-space channel.
pub(super) fn read_bind_pose(payload: &[u8], offset: usize, count: usize) -> Vec<LocalPose> {
    if offset == 0 || count == 0 || offset >= payload.len() {
        return vec![];
    }
    let data = &payload[offset..];
    // The difference between the two relative element pointers is independent
    // of the DataBuffer base. Prefer it when present: header padding can look
    // exactly like a zero translation before an unpadded stream.
    let padded = align_up(count, 4);
    let header = &data[..data.len().saturating_sub(count * 32).min(1024)];
    let stride_hint = (0..header.len().saturating_sub(15))
        .step_by(8)
        .find_map(|i| {
            let pos = read_u64_le(header, i) as usize;
            let rot = read_u64_le(header, i + 8) as usize;
            if pos == 0 || pos > header.len() || !pos.is_multiple_of(16) {
                return None;
            }
            [padded, count].into_iter().find(|&n| rot == pos + n * 16)
        });
    let strides = if stride_hint == Some(count) {
        [count, padded]
    } else {
        [padded, count]
    };
    for stride in strides {
        let size = (stride + count) * 16;
        if data.len() < size {
            continue;
        }
        for start in (0..=(data.len() - size).min(1024)).step_by(16) {
            let rotation = start + stride * 16;
            let quat = |i: usize| {
                let p = rotation + i * 16;
                Quat::from_vec4(read_vec3_le(data, p).extend(read_f32_le(data, p + 12)))
            };
            if !read_vec3_le(data, start).abs_diff_eq(Vec3::ZERO, 1e-5)
                || quat(0).w.abs() < 0.99999
                || !(0..count).all(|i| {
                    quat(i).is_normalized() && read_vec3_le(data, start + i * 16).is_finite()
                })
            {
                continue;
            }
            return (0..count)
                .map(|i| LocalPose {
                    translation: morpheme_to_flver_translation(read_vec3_le(data, start + i * 16)),
                    rotation: morpheme_to_flver_quat(quat(i)),
                })
                .collect();
        }
    }
    vec![]
}

impl MorphemeRig {
    pub fn sample_pose(
        &self,
        map: Option<&[u16]>,
        clip: &NsaAnimationClip,
        seconds: f32,
        looping: bool,
    ) -> Vec<LocalPose> {
        let mut pose = self.bind_locals.clone();
        let time = clip.resolve_sample_time(seconds, looping);
        for track in &clip.tracks {
            let Some(local) = self
                .channel_index(map, track.bone_index, clip.rig_bone_count)
                .and_then(|r| pose.get_mut(r))
            else {
                continue;
            };
            if !track.translations.is_empty() {
                let p = sample_vec3_track(&track.translations, clip.duration, time);
                if p.is_finite() {
                    local.translation = p;
                }
            }
            if !track.rotations.is_empty() {
                let q = sample_quat_track(&track.rotations, clip.duration, time);
                if q.is_normalized() {
                    local.rotation = q;
                }
            }
        }
        pose
    }

    pub fn world(&self, locals: &[LocalPose]) -> Option<Vec<Mat4>> {
        let n = self.bone_names.len();
        if n == 0 || locals.len() != n || self.parent_indices.len() != n {
            return None;
        }
        let mut world = vec![Mat4::ZERO; n];
        let mut chain = Vec::new();
        for bone in 0..n {
            let mut r = bone;
            while world[r] == Mat4::ZERO {
                if chain.len() == n {
                    return None;
                }
                chain.push(r);
                let parent = self.parent_indices[r];
                if parent == -1 {
                    break;
                }
                r = parent as usize;
                if r >= n {
                    return None;
                }
            }
            while let Some(i) = chain.pop() {
                let local = locals[i];
                let m = Mat4::from_rotation_translation(local.rotation, local.translation);
                let parent = self.parent_indices[i];
                world[i] = if parent == -1 {
                    m
                } else {
                    world[parent as usize] * m
                };
            }
        }
        Some(world)
    }

    pub fn inverse_bind(&self) -> Option<Vec<Mat4>> {
        Some(
            self.world(&self.bind_locals)?
                .iter()
                .map(Mat4::inverse)
                .collect(),
        )
    }

    pub fn deltas(&self, locals: &[LocalPose], inverse: &[Mat4]) -> Option<Vec<Mat4>> {
        if inverse.len() != locals.len() {
            return None;
        }
        let mut world = self.world(locals)?;
        // Avoid inverse roundoff on the exact reference pose, including inherited slots.
        if locals == self.bind_locals {
            world.fill(Mat4::IDENTITY);
            return Some(world);
        }
        for (m, inv) in world.iter_mut().zip(inverse) {
            *m *= *inv;
        }
        Some(world)
    }

    pub fn palette_indices(&self, part: &Flver2) -> Vec<Option<usize>> {
        part.palette_indices(|bone| {
            self.bone_names
                .iter()
                .position(|name| bone.matches_name(name))
                .or_else(|| {
                    // The imported calf helpers are siblings of the calves under
                    // the thighs. Ancestor fallback would apply knee flexion backwards.
                    let driver = match bone.name.as_str() {
                        "LCalfTwist" => "L_Calf",
                        "RCalfTwist" => "R_Calf",
                        _ => return None,
                    };
                    self.bone_names.iter().position(|n| n == driver)
                })
        })
    }
}
