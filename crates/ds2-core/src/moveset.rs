//! Player attack profiles. All windows are zero-based simulation ticks.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttackKind {
    Light(usize),
    Heavy(usize),
    RollingAttack,
    BackstepAttack,
    RunningAttack,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AttackStepSpec {
    pub stamina_cost: f32,
    pub duration_frames: u32,
    pub startup: u32,
    pub active: u32,
    pub windup_turn_frames: u32,
    pub combo_cancel_frame: u32,
    pub roll_cancel_frame: u32,
    pub move_cancel_frame: u32,
    pub fallback_distance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovesetSpec {
    pub r1_chain: Vec<AttackStepSpec>,
    pub r2_chain: Vec<AttackStepSpec>,
    pub rolling_attack: AttackStepSpec,
    pub backstep_attack: AttackStepSpec,
    pub running_attack: AttackStepSpec,
}

impl Default for MovesetSpec {
    fn default() -> Self {
        Self::dagger_1h()
    }
}

impl MovesetSpec {
    /// Fallback profile for simulations without an equipment catalog.
    pub fn dagger_1h() -> Self {
        Self::baseline()
    }
    pub(crate) fn baseline() -> Self {
        let mut spec = Self::one_handed(90, 120, 120);
        // Socket travel peaks around ticks 21–24 (light), 30–33 (heavy)
        // and 33–36 (dash). Leave a short follow-through before blending.
        for step in spec.r1_chain.iter_mut().chain([&mut spec.rolling_attack]) {
            step.startup = 16;
            step.active = 10;
            step.combo_cancel_frame = 30;
            step.roll_cancel_frame = 32;
            step.move_cancel_frame = 38;
        }
        for step in &mut spec.r2_chain {
            step.startup = 25;
            step.active = 10;
            step.combo_cancel_frame = 40;
            step.roll_cancel_frame = 44;
            step.move_cancel_frame = 50;
        }
        for step in [&mut spec.running_attack, &mut spec.backstep_attack] {
            step.startup = 16;
            step.active = 22;
            step.combo_cancel_frame = 44;
            step.roll_cancel_frame = 46;
            step.move_cancel_frame = 52;
        }
        spec
    }

    pub fn straight_sword_1h() -> Self {
        Self::one_handed(34, 54, 34)
    }

    fn one_handed(light_frames: u32, heavy_frames: u32, dash_frames: u32) -> Self {
        let light = AttackStepSpec {
            stamina_cost: crate::DEFAULT_ATTACK_STAMINA_COST,
            duration_frames: light_frames,
            startup: 12,
            active: 6,
            windup_turn_frames: 8,
            combo_cancel_frame: 21,
            roll_cancel_frame: 24,
            move_cancel_frame: 29,
            fallback_distance: 0.62,
        };
        let heavy = AttackStepSpec {
            stamina_cost: 36.,
            duration_frames: heavy_frames,
            startup: 22,
            active: 8,
            windup_turn_frames: 15,
            combo_cancel_frame: 35,
            roll_cancel_frame: 40,
            move_cancel_frame: 47,
            fallback_distance: 0.94,
        };
        Self {
            r1_chain: vec![
                light,
                AttackStepSpec {
                    startup: 10,
                    fallback_distance: 0.44,
                    ..light
                },
            ],
            r2_chain: vec![
                heavy,
                AttackStepSpec {
                    startup: 19,
                    combo_cancel_frame: 54,
                    fallback_distance: 1.12,
                    ..heavy
                },
            ],
            rolling_attack: AttackStepSpec {
                startup: 9,
                stamina_cost: 26.,
                fallback_distance: 0.88,
                ..light
            },
            backstep_attack: AttackStepSpec {
                duration_frames: dash_frames,
                stamina_cost: 27.,
                fallback_distance: 1.35,
                ..light
            },
            running_attack: AttackStepSpec {
                duration_frames: dash_frames,
                stamina_cost: 30.,
                fallback_distance: 1.65,
                ..light
            },
        }
    }

    /// Center the contact interval on measured blade travel and keep
    /// cancellation after contact. Clip ticks use unscaled authored time.
    pub fn fit_clip(&mut self, kind: AttackKind, duration: u32, peak: u32) {
        use AttackKind::*;
        let step = match kind {
            Light(i) => self.r1_chain.get_mut(i),
            Heavy(i) => self.r2_chain.get_mut(i),
            RunningAttack => Some(&mut self.running_attack),
            BackstepAttack => Some(&mut self.backstep_attack),
            RollingAttack => Some(&mut self.rolling_attack),
        };
        let Some(step) = step else { return };
        if duration < step.active || peak >= duration {
            return;
        }
        step.duration_frames = duration;
        step.startup = peak
            .saturating_sub(step.active / 2 + 1)
            .min(duration - step.active);
        let end = step.startup + step.active;
        step.combo_cancel_frame = step.combo_cancel_frame.max(end + 3).min(duration);
        step.roll_cancel_frame = step.roll_cancel_frame.max(end + 5).min(duration);
        step.move_cancel_frame = step.move_cancel_frame.max(end + 10).min(duration);
    }

    pub fn step(&self, kind: AttackKind) -> Option<AttackStepSpec> {
        use AttackKind::*;
        match kind {
            Light(i) => self.r1_chain.get(i).copied(),
            Heavy(i) => self.r2_chain.get(i).copied(),
            RollingAttack => Some(self.rolling_attack),
            BackstepAttack => Some(self.backstep_attack),
            RunningAttack => Some(self.running_attack),
        }
    }
}
