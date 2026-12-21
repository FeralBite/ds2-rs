//! Local-space cross-fades independent of the gameplay state machine.
use ds2_formats::morpheme::LocalTransform;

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
    active: Option<String>,
    looping: bool,
    sample_time: f32,
    elapsed: f32,
    duration: f32,
    outgoing: Vec<LocalTransform>,
    current: Vec<LocalTransform>,
}

impl PoseBlender {
    /// Frame zero of a transition is the last displayed pose. The destination
    /// continues playing during the fade, including on same-action restarts.
    pub fn update(
        &mut self,
        clip: Option<&str>,
        time: f32,
        looping: bool,
        dt: f32,
        mut incoming: Vec<LocalTransform>,
    ) -> &[LocalTransform] {
        let changed = self.active.as_deref() != clip
            || self.looping != looping
            || (!looping && time < self.sample_time);
        if changed || self.current.len() != incoming.len() {
            self.duration = if self.current.len() != incoming.len() {
                0.0
            } else if !looping {
                self.durations.action
            } else if !self.looping {
                self.durations.recovery
            } else {
                self.durations.locomotion
            };
            self.elapsed = 0.0;
            self.outgoing = std::mem::take(&mut self.current);
            self.active = clip.map(str::to_owned);
            self.looping = looping;
        } else {
            self.elapsed += dt.max(0.0);
        }
        self.sample_time = time;
        if self.elapsed < self.duration {
            let t = self.elapsed / self.duration;
            for (dst, src) in incoming.iter_mut().zip(&self.outgoing) {
                *dst = if t == 0.0 {
                    *src
                } else {
                    src.interpolate(*dst, t)
                };
            }
        }
        self.current = incoming;
        &self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

    #[test]
    fn opposite_sign_and_interrupted_fades_preserve_displayed_pose() {
        let q = Quat::from_rotation_y(1.2);
        let pose = |x, rotation| {
            vec![LocalTransform {
                translation: Vec3::X * x,
                rotation,
            }]
        };
        let mut b = PoseBlender::default();
        let idle = b.update(Some("idle"), 0., true, 0., pose(0., q))[0];
        assert_eq!(
            b.update(Some("walk"), 0., true, 0.02, pose(2., -q))[0],
            idle
        );
        let mid = b.update(Some("walk"), 0.075, true, 0.075, pose(2., -q))[0];
        assert!(mid.rotation.abs_diff_eq(q, 1e-5));
        assert_eq!(mid.translation, Vec3::X);
        assert_eq!(b.update(Some("roll"), 0., false, 0.02, pose(5., q))[0], mid);
        let roll = b.update(Some("roll"), 0.04, false, 0.04, pose(7., q))[0];
        assert_eq!(roll.translation.x, 4.);
        assert_eq!(b.update(Some("idle"), 0., true, 0.02, pose(0., q))[0], roll);
        assert_eq!(
            b.update(Some("idle"), 0.14, true, 0.14, pose(0., q))[0],
            idle
        );
    }
}
