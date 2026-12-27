//! Player attack profiles. All windows are zero-based simulation ticks.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttackKind {
    Light(usize),
    Heavy(usize),
    SupportLight,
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
    pub support_light: Option<AttackStepSpec>,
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
        for (kind, duration, frames) in [
            (Light(0), 90, [42, 48, 28, 36, 46, 58]),
            (Light(1), 90, [34, 40, 28, 36, 40, 52]),
            (Heavy(0), 120, [48, 54, 40, 51, 50, 72]),
            (Heavy(1), 120, [48, 60, 48, 60, 54, 76]),
            (RollingAttack, 120, [56, 60, 50, 54, 54, 74]),
            (BackstepAttack, 120, [60, 60, 60, 60, 54, 72]),
            (RunningAttack, 120, [60, 60, 60, 60, 54, 72]),
        ] {
            spec.set_handoffs(kind, duration, frames);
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
            support_light: None,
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
            SupportLight => self.support_light.as_mut(),
            ShieldBash => self.shield_bash.as_mut(),
            RunningAttack => Some(&mut self.running_attack),
            BackstepAttack => Some(&mut self.backstep_attack),
            RollingAttack => Some(&mut self.rolling_attack),
        }
    }

    /// c0001 CancelControl duration ends, converted to 60 Hz ticks.
    /// Attack1L/H, Attack2L/H, Avoid, Move. Keep authored contact intact
    /// when a sampled weapon peak falls after a control event.
    pub fn bind_handoffs(
        &mut self,
        kind: AttackKind,
        action: Option<&crate::timeact::ActionTimeline>,
        duration: u32,
    ) {
        use crate::timeact::CancelKind::*;
        let Some(step) = self.step(kind) else { return };
        let frames = [Combo(0), Combo(1), Combo(2), Combo(3), Roll, Move].map(|k| {
            action
                .and_then(|a| a.release(k))
                .map(|s| (s * 60. - 0.0001).ceil() as u32)
                .unwrap_or(if matches!(k, Combo(_)) {
                    step.combo_cancel_frame
                } else {
                    duration
                })
        });
        self.set_handoffs(kind, duration, frames);
    }
    pub(crate) fn set_handoffs(&mut self, kind: AttackKind, duration: u32, mut frames: [u32; 6]) {
        let Some(step) = self.step_mut(kind) else {
            return;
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
            SupportLight => self.support_light,
            ShieldBash => self.shield_bash,
            RollingAttack => Some(self.rolling_attack),
            BackstepAttack => Some(self.backstep_attack),
            RunningAttack => Some(self.running_attack),
        }
    }
}
