//! Per-character visual transitions, independent of action locks and root motion.
use ds2_formats::morpheme::LocalPose;

#[derive(Debug, Clone, Copy)]
pub struct BlendDurations {
    pub locomotion: f32,
    pub action: f32,
    pub combo: f32,
    pub recovery: f32,
}

impl Default for BlendDurations {
    fn default() -> Self {
        Self {
            locomotion: 0.15,
            action: 0.08,
            combo: 0.15,
            recovery: 0.16,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PoseKind {
    #[default]
    Loop,
    Action,
    Attack,
    Reaction,
}

#[derive(Default)]
pub struct PoseBlender {
    pub durations: BlendDurations,
    guard: GuardPhase,
    clip: Option<String>,
    kind: PoseKind,
    sample_time: f32,
    elapsed: f32,
    duration: f32,
    outgoing: Vec<LocalPose>,
    current: Vec<LocalPose>,
}

// c0001 has one 20-tick guard motion. HitLight and HitHeavy are reactions.
#[derive(Default, Debug, PartialEq, Clone, Copy)]
enum GuardPhase {
    #[default]
    Down,
    GuardStart(u32),
    GuardLoop,
    GuardEnd(u32),
}
impl GuardPhase {
    fn advance(&mut self, held: bool) -> u32 {
        use GuardPhase::*;
        let frame = match *self {
            Down => 0,
            GuardStart(f) | GuardEnd(f) => f,
            GuardLoop => 20,
        };
        *self = match (held, frame) {
            (true, 19..) => GuardLoop,
            (true, _) => GuardStart(frame + 1),
            (false, 0..=1) => Down,
            (false, _) => GuardEnd(frame - 1),
        };
        frame
    }
}

impl PoseBlender {
    pub(crate) fn guard_layer(
        &mut self,
        held: bool,
        locomotion: bool,
        both: bool,
        names: &[String],
        base: &mut [LocalPose],
        sample: impl FnOnce(f32, &[LocalPose]) -> Vec<LocalPose>,
    ) {
        if !locomotion {
            self.guard = GuardPhase::Down;
            return;
        }
        let frame = self.guard.advance(held);
        if frame == 0 {
            return;
        }
        let weight = (frame as f32 / 5.).min(1.);
        Self::upper_body(names, base, sample(frame as f32 / 60., base), both, weight);
    }

    pub(crate) fn upper_body(
        names: &[String],
        base: &mut [LocalPose],
        pose: Vec<LocalPose>,
        both: bool,
        weight: f32,
    ) {
        for ((bone, raised), name) in base.iter_mut().zip(pose).zip(names) {
            let mask = match name.as_str() {
                "Spine" | "Spine1" => {
                    if both {
                        1.
                    } else {
                        0.55
                    }
                }
                "R_Clavicle" | "R_UpperArm" | "R_Forearm" | "R_Hand" | "R_Weapon" if both => 1.,
                n if both && n.starts_with("R_Finger") => 1.,
                "L_Clavicle" | "L_UpperArm" | "L_Forearm" | "L_Hand" | "L_Weapon" => 1.,
                n if n.starts_with("L_Finger") => 1.,
                _ => continue,
            };
            *bone = bone.blend(raised, weight * mask);
        }
    }

    /// A one-shot can restart during its cancel window with the same clip key.
    pub fn update(
        &mut self,
        clip: Option<&str>,
        kind: PoseKind,
        sample_time: f32,
        dt: f32,
        mut target: Vec<LocalPose>,
    ) -> &[LocalPose] {
        let changed = self.clip.as_deref() != clip
            || self.kind != kind
            || (kind != PoseKind::Loop && sample_time < self.sample_time);
        if changed || self.current.len() != target.len() {
            self.duration = if self.current.len() != target.len() {
                0.
            } else if kind == PoseKind::Attack && self.kind == PoseKind::Attack {
                self.durations.combo
            } else if kind != PoseKind::Loop {
                self.durations.action
            } else if self.kind != PoseKind::Loop {
                self.durations.recovery
            } else {
                self.durations.locomotion
            };
            self.outgoing = std::mem::take(&mut self.current);
            // Reactions begin on the first step AFTER the impact freeze. The
            // outgoing pose was already displayed for the entire hitstop.
            self.elapsed = if kind == PoseKind::Reaction {
                dt.max(0.)
            } else {
                0.
            };
            self.clip = clip.map(str::to_owned);
            self.kind = kind;
        } else {
            self.elapsed += dt.max(0.);
        }
        self.sample_time = sample_time;
        if self.elapsed < self.duration {
            let t = self.elapsed / self.duration;
            let t = t * t * (3. - 2. * t);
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
        b.update(Some("idle"), PoseKind::Loop, 0., 0., vec![start]);
        assert_eq!(
            b.update(Some("walk"), PoseKind::Loop, 0., 0.02, vec![end])[0],
            start
        );
        let mid = b.update(Some("walk"), PoseKind::Loop, 0.075, 0.075, vec![end])[0];
        assert!(mid.rotation.abs_diff_eq(q, 1e-6));
        assert_eq!(mid.translation, Vec3::X * 0.5);
        assert_eq!(
            b.update(Some("roll"), PoseKind::Action, 0., 0.02, vec![start])[0],
            mid
        );
        let roll = b.update(Some("roll"), PoseKind::Action, 0.04, 0.04, vec![start])[0];
        assert_eq!(roll.translation, Vec3::X * 0.25);
        assert_eq!(
            b.update(Some("idle"), PoseKind::Loop, 0., 0.02, vec![start])[0],
            roll
        );
        assert_eq!(
            b.update(Some("idle"), PoseKind::Loop, 0.16, 0.16, vec![start])[0],
            start
        );
    }

    #[test]
    fn interrupted_combo_starts_from_the_displayed_pose() {
        for (first, second, recovery) in [("R1_1", "R1_2", "Jog"), ("R2_1", "R2_2", "Idle")] {
            let mut b = PoseBlender::default();
            let at = |x| vec![LocalPose::at(Vec3::X * x)];
            b.update(Some(first), PoseKind::Attack, 0.4, 0., at(0.));
            assert_eq!(
                b.update(Some(second), PoseKind::Attack, 0., 0.02, at(1.))[0],
                at(0.)[0]
            );
            let mid = b.update(Some(second), PoseKind::Attack, 0.0375, 0.0375, at(1.))[0];
            assert_eq!(mid.translation.x, 0.15625);
            assert_eq!(
                b.update(Some(first), PoseKind::Attack, 0., 0.02, at(2.))[0],
                mid
            );
            let end = b.update(Some(first), PoseKind::Attack, 0.15, 0.15, at(2.))[0];
            assert_eq!(end, at(2.)[0]);
            assert_eq!(
                b.update(Some(recovery), PoseKind::Loop, 0., 0.02, at(0.))[0],
                end
            );
            assert_eq!(
                b.update(Some(recovery), PoseKind::Loop, 0.08, 0.08, at(0.))[0],
                at(1.)[0]
            );
        }
    }
}

#[test]
fn reaction_advances_on_resume_and_restarts_from_current_pose() {
    use glam::Vec3;
    let mut b = PoseBlender::default();
    let dt = 1. / 60.;
    let at = |x| vec![LocalPose::at(Vec3::X * x)];
    b.update(Some("idle"), PoseKind::Loop, 0., dt, at(0.));
    let first = b.update(Some("hit"), PoseKind::Reaction, dt, dt, at(1.))[0];
    assert!((0.01..0.5).contains(&first.translation.x));
    for _ in 0..3 {
        assert_eq!(
            b.update(Some("hit"), PoseKind::Reaction, dt, 0., at(1.))[0],
            first
        );
    }
    let next = b.update(Some("hit"), PoseKind::Reaction, dt * 2., dt, at(1.))[0];
    assert!(next.translation.x > first.translation.x);
    assert_eq!(
        b.update(Some("hit"), PoseKind::Reaction, 0., 0., at(0.))[0],
        next
    );
}

#[test]
fn guard_reverses_without_replacing_gait() {
    use glam::Vec3;
    let mut b = PoseBlender::default();
    let names = ["Spine", "L_Hand", "L_Thigh", "R_Hand"].map(String::from);
    for tick in 0..=42 {
        let mut pose = [LocalPose::at(Vec3::ZERO); 4];
        b.guard_layer(tick < 22, true, false, &names, &mut pose, |t, _| {
            vec![LocalPose::at(Vec3::X * t); 4]
        });
        assert_eq!(pose[2..], [LocalPose::at(Vec3::ZERO); 2]);
        match tick {
            5 => assert_eq!(b.guard, GuardPhase::GuardStart(6)),
            20 => {
                assert_eq!(b.guard, GuardPhase::GuardLoop);
                assert!(pose[0].translation.x > 0.);
                assert_eq!(pose[1].translation.x, 20. / 60.);
            }
            22 => assert_eq!(b.guard, GuardPhase::GuardEnd(19)),
            42 => assert_eq!(b.guard, GuardPhase::Down),
            _ => {}
        }
    }
}

#[test]
fn two_hand_stance_and_guard_preserve_the_gait() {
    use glam::Vec3;
    let names = ["L_Hand", "R_Hand", "R_Thigh"].map(String::from);
    let mut blender = PoseBlender::default();
    for tick in 0..44 {
        let mut pose = [LocalPose::at(Vec3::ZERO); 3];
        PoseBlender::upper_body(&names, &mut pose, vec![LocalPose::at(Vec3::X); 3], true, 1.);
        blender.guard_layer(tick < 22, true, true, &names, &mut pose, |_, _| {
            vec![LocalPose::at(Vec3::Y); 3]
        });
        assert_eq!(pose[0], pose[1]);
        assert_eq!(pose[2], LocalPose::at(Vec3::ZERO));
        if tick == 21 {
            assert_eq!(pose[1], LocalPose::at(Vec3::Y));
        }
        if tick == 43 {
            assert_eq!(pose[1], LocalPose::at(Vec3::X));
        }
    }
}
