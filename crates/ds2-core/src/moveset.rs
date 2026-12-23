//! Player attack profiles. All windows are zero-based simulation ticks.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttackKind {
    Light(usize),
    Heavy(usize),
    ShieldBash,
    RollingAttack,
    BackstepAttack,
    RunningAttack,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AttackStepSpec {
    #[serde(skip)]
    pub clip: Option<i32>,
    /// Authored contact end (60 Hz ticks), start speed and recovery speed.
    #[serde(default)]
    playback: Option<(u32, f32, f32)>,
    #[serde(skip)]
    clock: Option<crate::timeact::Playback>,
    pub stamina_cost: f32,
    pub duration_frames: u32,
    pub startup: u32,
    pub active: u32,
    pub windup_turn_frames: u32,
    pub combo_cancel_frame: u32,
    #[serde(default)]
    pub attack_handoffs: Option<[u32; 4]>,
    /// Keep the stamina cooldown independent of voluntary handoffs.
    #[serde(default)]
    pub recovery_start: Option<u32>,
    pub roll_cancel_frame: u32,
    pub move_cancel_frame: u32,
    pub fallback_distance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovesetSpec {
    pub r1_chain: Vec<AttackStepSpec>,
    #[serde(default)]
    pub shield_bash: Option<AttackStepSpec>,
    pub r2_chain: Vec<AttackStepSpec>,
    pub rolling_attack: AttackStepSpec,
    pub backstep_attack: AttackStepSpec,
    pub running_attack: AttackStepSpec,
}

impl AttackStepSpec {
    pub fn speed(&self, now: f32) -> f32 {
        if let Some(clock) = self.clock {
            return clock.speed(now);
        }
        self.playback.map_or(1., |(end, start, finish)| {
            if now * 60. < end as f32 {
                start
            } else {
                finish
            }
        })
    }
    pub fn seconds(&self, tick: u32) -> f32 {
        if let Some(clock) = self.clock {
            return clock.seconds(tick);
        }
        let t = tick as f32;
        let Some((end, start, finish)) = self.playback else {
            return t / 60.;
        };
        let split = end as f32 / start;
        (t.min(split) * start + (t - split).max(0.) * finish) / 60.
    }
}

impl Default for MovesetSpec {
    fn default() -> Self {
        Self::dagger_1h()
    }
}

impl MovesetSpec {
    /// Fallback profile for simulations without an equipment catalog.
    pub fn dagger_1h() -> Self {
        use AttackKind::*;
        let mut spec = Self::baseline();
        for (kind, id, duration) in [
            (Light(0), 228, 90),
            (Light(1), 222, 90),
            (Heavy(0), 164, 120),
            (Heavy(1), 326, 120),
            (RollingAttack, 340, 120),
            (BackstepAttack, 362, 120),
            (RunningAttack, 362, 120),
        ] {
            spec.bind_handoffs(kind, id, duration);
        }
        spec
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
            clip: None,
            playback: None,
            clock: None,
            stamina_cost: crate::DEFAULT_ATTACK_STAMINA_COST,
            duration_frames: light_frames,
            startup: 12,
            active: 6,
            windup_turn_frames: 8,
            combo_cancel_frame: 21,
            attack_handoffs: None,
            recovery_start: None,
            roll_cancel_frame: 24,
            move_cancel_frame: 29,
            fallback_distance: 0.62,
        };
        let heavy = AttackStepSpec {
            clip: None,
            playback: None,
            clock: None,
            stamina_cost: 36.,
            duration_frames: heavy_frames,
            startup: 22,
            active: 8,
            windup_turn_frames: 15,
            combo_cancel_frame: 35,
            attack_handoffs: None,
            recovery_start: None,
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
            shield_bash: None,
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
        let step = self.step_mut(kind);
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

    pub fn step_mut(&mut self, kind: AttackKind) -> Option<&mut AttackStepSpec> {
        use AttackKind::*;
        match kind {
            Light(i) => self.r1_chain.get_mut(i),
            Heavy(i) => self.r2_chain.get_mut(i),
            ShieldBash => self.shield_bash.as_mut(),
            RunningAttack => Some(&mut self.running_attack),
            BackstepAttack => Some(&mut self.backstep_attack),
            RollingAttack => Some(&mut self.rolling_attack),
        }
    }

    /// c0001 CancelControl duration ends, converted to 60 Hz ticks.
    /// Attack1L/H, Attack2L/H, Avoid, Move. Keep authored contact intact
    /// when a sampled weapon peak falls after a control event.
    pub fn bind_handoffs(&mut self, kind: AttackKind, id: i32, duration: u32) {
        let Some(step) = self.step_mut(kind) else {
            return;
        };
        let mut frames = match id {
            228 => [42, 48, 28, 36, 46, 58],
            222 => [34, 40, 28, 36, 40, 52],
            164 => [48, 54, 40, 51, 50, 72],
            326 => [48, 60, 48, 60, 54, 76],
            362 => [60, 60, 60, 60, 54, 72],
            340 => [56, 60, 50, 54, 54, 74],
            389 => [40, 46, 40, 46, 40, 56],
            377 => [40, 44, 40, 44, 40, 56],
            407 => [44, 50, 36, 46, 54, 76],
            237 => [54, 68, 50, 60, 60, 82],
            500 => [60, 60, 60, 60, 54, 76],
            476 => [46, 50, 42, 46, 40, 52],
            301 => [48, 50, 43, 51, 58, 80],
            282 => [50, 54, 46, 50, 62, 84],
            308 => [46, 46, 46, 46, 54, 76],
            325 => [60, 60, 60, 60, 69, 94],
            361 => [48, 54, 48, 54, 60, 80],
            214 => [40, 54, 40, 51, 50, 70],
            251 => [44, 54, 42, 51, 54, 74],
            193 => [54, 64, 50, 60, 78, 94],
            172 => [48, 54, 46, 50, 63, 88],
            227 => [68, 74, 64, 68, 84, 100],
            220 => [68, 74, 64, 68, 84, 100],
            156 => [100, 100, 100, 100, 100, 130],
            328 => [90, 100, 90, 100, 106, 136],
            352 => [76, 80, 76, 80, 82, 98],
            331 => [60, 60, 60, 60, 60, 78],
            383 => [64, 70, 64, 70, 78, 100],
            370 => [68, 68, 98, 98, 82, 104],
            236 => [62, 76, 57, 73, 87, 110],
            209 => [62, 76, 57, 73, 71, 96],
            490 => [76, 80, 76, 80, 79, 100],
            475 => [76, 80, 72, 76, 77, 96],
            417 => [44, 54, 40, 51, 54, 76],
            427 => [44, 54, 40, 51, 54, 76],
            438 => [44, 54, 40, 51, 56, 76],
            292 => [54, 68, 50, 60, 64, 76],
            276 => [66, 68, 66, 68, 64, 76],
            312 => [68, 90, 63, 68, 68, 110],
            346 => [70, 70, 70, 70, 80, 82],
            // Keep the fitted category window for unmeasured clips. Waiting
            // until duration resets the combo index to zero before dispatch.
            _ => [
                step.combo_cancel_frame,
                step.combo_cancel_frame,
                step.combo_cancel_frame,
                step.combo_cancel_frame,
                duration,
                duration,
            ],
        };
        step.duration_frames = duration;
        for f in &mut frames {
            *f = (*f).max(step.startup + step.active).min(duration);
        }
        let [light, heavy, left_light, left_heavy, dodge, movement] = frames;
        step.recovery_start.get_or_insert(step.move_cancel_frame);
        step.attack_handoffs = Some([light, heavy, left_light, left_heavy]);
        step.combo_cancel_frame = if matches!(kind, AttackKind::Heavy(_)) {
            heavy
        } else {
            light
        };
        step.roll_cancel_frame = dodge;
        step.move_cancel_frame = movement;
    }

    /// Apply after fitting contact and binding CancelControl in source ticks.
    /// Approximate the speed change at follow-through. Round event boundaries
    /// up so a handoff never precedes its source event.
    pub fn apply_playback(&mut self, kind: AttackKind, [start, finish]: [f32; 2]) {
        self.apply_motion(kind, [start, finish], None);
    }
    pub fn apply_motion(
        &mut self,
        kind: AttackKind,
        [start, finish]: [f32; 2],
        action: Option<&crate::timeact::ActionTimeline>,
    ) {
        let Some(s) = self.step_mut(kind) else { return };
        if s.clock.is_some()
            || s.playback.is_some()
            || ![start, finish].iter().all(|v| v.is_finite() && *v > 0.)
        {
            return;
        }
        let end = s.startup + s.active;
        let clock = action.and_then(|a| crate::timeact::TimeActRunner(a).playback([start, finish]));
        s.clock = clock;
        let ticks = |f: u32| {
            if let Some(c) = clock {
                return c.ticks(f as f32 / 60.);
            }
            (f.min(end) as f32 / start + f.saturating_sub(end) as f32 / finish).ceil() as u32
        };
        if clock.is_none() {
            s.playback = Some((end, start, finish));
        }
        s.duration_frames = ticks(s.duration_frames);
        s.startup = ticks(s.startup);
        s.active = ticks(end) - s.startup;
        s.windup_turn_frames = ticks(s.windup_turn_frames);
        s.combo_cancel_frame = ticks(s.combo_cancel_frame);
        s.attack_handoffs = s.attack_handoffs.map(|a| a.map(ticks));
        s.recovery_start = s.recovery_start.map(ticks);
        s.roll_cancel_frame = ticks(s.roll_cancel_frame);
        s.move_cancel_frame = ticks(s.move_cancel_frame);
    }

    pub fn step(&self, kind: AttackKind) -> Option<AttackStepSpec> {
        use AttackKind::*;
        match kind {
            Light(i) => self.r1_chain.get(i).copied(),
            Heavy(i) => self.r2_chain.get(i).copied(),
            ShieldBash => self.shield_bash,
            RollingAttack => Some(self.rolling_attack),
            BackstepAttack => Some(self.backstep_attack),
            RunningAttack => Some(self.running_attack),
        }
    }
}
