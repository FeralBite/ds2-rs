use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalTransform {
    pub translation: Vec3,
    pub rotation: Quat,
}

impl LocalTransform {
    pub fn interpolate(self, other: Self, t: f32) -> Self {
        Self {
            translation: self.translation.lerp(other.translation, t),
            rotation: shortest_slerp(self.rotation, other.rotation, t),
        }
    }
}

pub(super) fn shortest_slerp(a: Quat, b: Quat, t: f32) -> Quat {
    let b = if a.dot(b) < 0.0 { -b } else { b };
    a.slerp(b, t).normalize()
}

// NMP's transform buffer stores aligned Vector3 and Quat arrays. The metadata
// preceding the streams varies with the used-channel bitset. Require a whole
// stream of unit quaternions and allow SIMD padding between the arrays.
pub(super) fn read_bind_pose(payload: &[u8], offset: usize, count: usize) -> Vec<LocalTransform> {
    if offset == 0 || offset >= payload.len() || count == 0 {
        return vec![];
    }
    let data = &payload[offset..];
    for stride in [count.next_multiple_of(4), count] {
        for start in (0..=512).step_by(16) {
            let rotations = start + stride * 16;
            if rotations + count * 16 > data.len() {
                break;
            }
            // An unpadded stream can otherwise look like a padded one
            // starting one vector earlier, with the last joint lost.
            if (start + count * 16..rotations)
                .step_by(16)
                .any(|p| read_vec3_le(data, p) != Vec3::ZERO)
            {
                continue;
            }
            let mut pose = Vec::with_capacity(count);
            for i in 0..count {
                let t = read_vec3_le(data, start + i * 16);
                let r = rotations + i * 16;
                let q = Quat::from_vec4(read_vec3_le(data, r).extend(read_f32_le(data, r + 12)));
                if !t.is_finite() || !q.is_normalized() {
                    break;
                }
                pose.push(LocalTransform {
                    translation: morpheme_to_flver_translation(t),
                    rotation: morpheme_to_flver_quat(q),
                });
            }
            if pose.len() == count {
                return pose;
            }
        }
    }
    vec![]
}

impl MorphemeRig {
    /// Accumulate on the NMB hierarchy, including channels absent from every part.
    pub fn world_pose(&self, locals: &[LocalTransform]) -> Vec<Mat4> {
        let mut world = vec![Mat4::IDENTITY; locals.len()];
        let mut done = vec![false; locals.len()];
        let mut path = Vec::new();
        for i in 0..locals.len() {
            let mut j = i;
            while j < locals.len() && !done[j] {
                done[j] = true;
                path.push(j);
                j = self.parent_indices.get(j).copied().unwrap_or(-1) as usize;
            }
            let mut parent = world.get(j).copied().unwrap_or(Mat4::IDENTITY);
            while let Some(k) = path.pop() {
                parent *=
                    Mat4::from_rotation_translation(locals[k].rotation, locals[k].translation);
                world[k] = parent;
            }
        }
        world
    }

    /// Reconstruct missing bind streams from the complete character reference
    /// in model space. Re-express each joint relative to its *rig* parent.
    pub fn complete_bind_pose(&mut self, master: &Flver2) {
        let indices: Vec<_> = self
            .bone_names
            .iter()
            .map(|name| {
                master
                    .bones
                    .iter()
                    .position(|b| b.name.eq_ignore_ascii_case(name))
            })
            .collect();
        if self.parent_indices.len() != indices.len() {
            self.parent_indices = indices
                .iter()
                .map(|idx| {
                    idx.and_then(|i| usize::try_from(master.bones[i].parent_index).ok())
                        .and_then(|p| indices.iter().position(|&x| x == Some(p)))
                        .map_or(-1, |p| p as i32)
                })
                .collect();
        }
        if self.bind_pose.len() == indices.len() {
            return;
        }
        let bind = master.compute_bind_pose_matrices();
        let world: Vec<_> = indices
            .iter()
            .map(|idx| idx.map_or(Mat4::IDENTITY, |i| bind[i]))
            .collect();
        self.bind_pose = world
            .iter()
            .zip(&self.parent_indices)
            .map(|(&w, &p)| {
                let local = world
                    .get(p as usize)
                    .map_or(w, |parent| parent.inverse() * w);
                let (_, rotation, translation) = local.to_scale_rotation_translation();
                LocalTransform {
                    rotation: rotation.normalize(),
                    translation,
                }
            })
            .collect();
    }

    pub fn sample_pose(
        &self,
        map: Option<&[u16]>,
        clip: &NsaAnimationClip,
        time: f32,
        looping: bool,
    ) -> Vec<LocalTransform> {
        let mut pose = self.bind_pose.clone();
        let t = clip.resolve_sample_time(time, looping);
        for track in &clip.tracks {
            let Some(i) = self.channel_index(map, track.bone_index, clip.rig_bone_count) else {
                continue;
            };
            let Some(local) = pose.get_mut(i) else {
                continue;
            };
            if !track.translations.is_empty() {
                local.translation = sample_vec3_track(&track.translations, clip.duration, t);
            }
            if !track.rotations.is_empty() {
                local.rotation = sample_quat_track(&track.rotations, clip.duration, t);
            }
        }
        pose
    }

    pub fn inverse_bind_world(&self) -> Vec<Mat4> {
        self.world_pose(&self.bind_pose)
            .into_iter()
            .map(|bind| bind.inverse())
            .collect()
    }

    pub fn deltas(&self, pose: &[LocalTransform], inverse_bind: &[Mat4]) -> Vec<Mat4> {
        let mut world = self.world_pose(pose);
        for (anim, inv) in world.iter_mut().zip(inverse_bind) {
            *anim *= *inv;
        }
        world
    }
}

/// Cached FLVER-to-rig correspondence. With unchanged child bind local L,
/// (A_parent * L) * inverse(B_parent * L) = A_parent * inverse(B_parent).
/// Thus helpers inherit the nearest mapped delta exactly, even with local scale.
#[derive(Clone, Debug)]
pub struct SkinBinding(Vec<Option<usize>>);

impl SkinBinding {
    pub fn new(rig: &MorphemeRig, part: &Flver2) -> Self {
        let direct: Vec<_> = part
            .bones
            .iter()
            .map(|b| {
                rig.bone_names
                    .iter()
                    .position(|n| !n.is_empty() && n.eq_ignore_ascii_case(&b.name))
            })
            .collect();
        Self(
            (0..direct.len())
                .map(|mut i| {
                    for _ in 0..direct.len() {
                        if let Some(r) = *direct.get(i)? {
                            return Some(r);
                        }
                        i = part.bones[i].parent_index as usize;
                    }
                    None
                })
                .collect(),
        )
    }

    pub fn palette(&self, deltas: &[Mat4]) -> Vec<Mat4> {
        self.0
            .iter()
            .map(|r| {
                r.and_then(|i| deltas.get(i).copied())
                    .unwrap_or(Mat4::IDENTITY)
            })
            .collect()
    }

    pub fn world(&self, deltas: &[Mat4], bind: &[Mat4]) -> Vec<Mat4> {
        self.palette(deltas)
            .into_iter()
            .zip(bind)
            .map(|(delta, b)| delta * *b)
            .collect()
    }
}
