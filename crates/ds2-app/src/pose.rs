//! Per-character visual transitions, independent of action locks and root motion.
use ds2_formats::morpheme::LocalPose;

#[derive(Debug, Clone, Copy)]
pub struct BlendDurations {
    pub locomotion: f32,
    pub action: f32,
    pub recovery: f32,
}

impl Default for BlendDurations {
    fn default() -> Self {
        Self {
            locomotion: 0.15,
            action: 0.08,
            recovery: 0.14,
        }
    }
}

#[derive(Default)]
pub struct PoseBlender {
    pub durations: BlendDurations,
    clip: Option<String>,
    looping: bool,
    sample_time: f32,
    elapsed: f32,
    duration: f32,
    outgoing: Vec<LocalPose>,
    current: Vec<LocalPose>,
}

impl PoseBlender {
    /// A one-shot can restart during its cancel window with the same clip key.
    pub fn update(
        &mut self,
        clip: Option<&str>,
        looping: bool,
        sample_time: f32,
        dt: f32,
        mut target: Vec<LocalPose>,
    ) -> &[LocalPose] {
        let changed = self.clip.as_deref() != clip
            || self.looping != looping
            || (!looping && sample_time < self.sample_time);
        if changed || self.current.len() != target.len() {
            self.duration = if self.current.len() != target.len() {
                0.
            } else if !looping {
                self.durations.action
            } else if !self.looping {
                self.durations.recovery
            } else {
                self.durations.locomotion
            };
            self.outgoing = std::mem::take(&mut self.current);
            self.elapsed = 0.;
            self.clip = clip.map(str::to_owned);
            self.looping = looping;
        } else {
            self.elapsed += dt.max(0.);
        }
        self.sample_time = sample_time;
        if self.elapsed < self.duration {
            let t = self.elapsed / self.duration;
            for (bone, from) in target.iter_mut().zip(&self.outgoing) {
                *bone = if t == 0. { *from } else { from.blend(*bone, t) };
            }
        }
        self.current = target;
        &self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

    #[test]
    fn opposite_sign_and_interrupted_fades_remain_continuous() {
        let mut b = PoseBlender::default();
        let q = Quat::from_rotation_x(1.);
        let start = LocalPose {
            translation: Vec3::ZERO,
            rotation: q,
        };
        let end = LocalPose {
            translation: Vec3::X,
            rotation: -q,
        };
        b.update(Some("idle"), true, 0., 0., vec![start]);
        assert_eq!(b.update(Some("walk"), true, 0., 0.02, vec![end])[0], start);
        let mid = b.update(Some("walk"), true, 0.075, 0.075, vec![end])[0];
        assert!(mid.rotation.abs_diff_eq(q, 1e-6));
        assert_eq!(mid.translation, Vec3::X * 0.5);
        assert_eq!(b.update(Some("roll"), false, 0., 0.02, vec![start])[0], mid);
        let roll = b.update(Some("roll"), false, 0.04, 0.04, vec![start])[0];
        assert_eq!(roll.translation, Vec3::X * 0.25);
        assert_eq!(b.update(Some("idle"), true, 0., 0.02, vec![start])[0], roll);
        assert_eq!(
            b.update(Some("idle"), true, 0.14, 0.14, vec![start])[0],
            start
        );
    }
}
