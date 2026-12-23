//! Fixed-tick perception and attack decisions. The caller owns collision and poses.
use crate::ActionState;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct AiBehaviorSpec {
    pub aggro: f32,
    pub cone_cos: f32,
    pub leash: f32,
    pub reach: f32,
    /// Maximum foot height difference for a melee approach.
    pub vertical_reach: f32,
    #[serde(alias = "speed")]
    pub walk_speed: f32,
    pub run_speed: f32,
    pub run_enter: f32,
    pub run_exit: f32,
    pub separation_radius: f32,
    pub spacing: u32,
    pub startup: u32,
    pub active: u32,
    pub recovery: u32,
    pub stamina_damage: f32,
    pub damage: f32,
    pub poise_damage: f32,
}
impl AiBehaviorSpec {
    /// The Majula skeleton's attack has one continuous parryable sweep.
    pub fn bind_timeact(&mut self, action: &crate::timeact::ActionTimeline) {
        if let [hit] = action.hits.as_slice() {
            let (start, end) = hit.time.ticks();
            let total = (action.duration * 60.).round() as u32;
            if start < end && end <= total {
                self.startup = start;
                self.active = end - start;
                self.recovery = total - end;
            }
        }
    }
}
impl Default for AiBehaviorSpec {
    fn default() -> Self {
        Self {
            aggro: 12.,
            cone_cos: 0.,
            leash: 24.,
            reach: 1.75,
            vertical_reach: 0.65,
            // c1000 TrajectorySourceNSA displacement / cycle duration (Walk 93, Jog 92).
            walk_speed: 1.955 / (32. / 30.),
            run_speed: 4.6 / 0.8,
            run_enter: 4.5,
            run_exit: 2.8,
            separation_radius: 1.25,
            spacing: 8,
            startup: 54,
            active: 9,
            recovery: 137,
            stamina_damage: 70.,
            damage: 145.,
            poise_damage: 25.,
        }
    }
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiState {
    #[default]
    Idle,
    Chase,
    CombatSpacing,
    Windup,
    Attack,
    Recover,
    Staggered,
    Parried,
    GuardBroken,
    Victim(crate::defense::CriticalKind),
    GettingUp(crate::defense::CriticalKind, u32),
    Dead,
    Leash,
}
#[derive(Default)]
pub struct EnemyAiStateMachine {
    pub spec: AiBehaviorSpec,
    pub state: AiState,
    pub frame: u32,
    pub swing: u64,
    pub running: bool,
}
impl EnemyAiStateMachine {
    pub fn finish_victim(&mut self, ticks: u32) {
        if let AiState::Victim(kind) = self.state {
            self.state = AiState::GettingUp(kind, ticks);
            self.frame = 0;
        }
    }
    pub fn protected(&self) -> bool {
        matches!(self.state, AiState::Victim(_) | AiState::GettingUp(..))
    }
    pub fn interrupt(&mut self, dead: bool) {
        self.running = false;
        self.state = if dead {
            AiState::Dead
        } else {
            AiState::Staggered
        };
        self.frame = 0;
    }
    pub fn tick(&mut self, action: ActionState, distance: f32, facing: f32, home: f32) {
        self.tick_with_height(action, distance, facing, home, 0.);
    }

    pub fn tick_with_height(
        &mut self,
        action: ActionState,
        distance: f32,
        facing: f32,
        home: f32,
        height: f32,
    ) {
        use AiState::*;
        let s = self.spec;
        self.frame = self.frame.saturating_add(1);
        let in_reach = distance <= s.reach && height.abs() <= s.vertical_reach;
        let next = match self.state {
            Dead => Dead,
            _ if action == ActionState::Dead => Dead,
            GettingUp(_, ticks) if self.frame >= ticks => Chase,
            Victim(_) | GettingUp(..) => self.state,
            Parried | GuardBroken if self.frame >= 168 => Chase,
            Parried | GuardBroken => self.state,
            _ if matches!(action, ActionState::Stagger { .. }) => Staggered,
            Leash if home < 0.15 => Idle,
            Leash => Leash,
            _ if home > s.leash => Leash,
            Idle if distance <= s.aggro && facing >= s.cone_cos => Chase,
            Chase if in_reach => CombatSpacing,
            CombatSpacing if !in_reach => Chase,
            CombatSpacing if self.frame >= s.spacing && facing > 0.95 => Windup,
            Windup if self.frame >= s.startup => Attack,
            Attack if self.frame >= s.active => Recover,
            Recover if self.frame >= s.recovery => Chase,
            Staggered => Chase,
            state => state,
        };
        let remaining = if next == Leash { home } else { distance };
        self.running = matches!(next, Chase | Leash)
            && (remaining > s.run_enter
                || (self.running && self.state == next && remaining >= s.run_exit));
        if next != self.state {
            self.state = next;
            self.frame = 0;
            if next == Windup {
                self.swing = self.swing.wrapping_add(1)
            }
        }
    }
    pub fn speed(&self) -> f32 {
        if self.running {
            self.spec.run_speed
        } else {
            self.spec.walk_speed
        }
    }
    pub fn attack_frame(&self) -> u32 {
        self.frame
            + match self.state {
                AiState::Attack => self.spec.startup,
                AiState::Recover => self.spec.startup + self.spec.active,
                _ => 0,
            }
    }
}
#[test]
fn pursuit_interruption_and_return() {
    use AiState::*;
    let mut ai = EnemyAiStateMachine::default();
    ai.tick(ActionState::Idle, 5., -1., 0.);
    assert_eq!(ai.state, Idle);
    ai.tick(ActionState::Idle, 5., 1., 0.);
    assert_eq!(ai.state, Chase);
    for i in 0..72 {
        ai.tick(ActionState::Idle, 1., 1., 3.);
        assert_eq!(
            ai.state,
            match i {
                0..8 => CombatSpacing,
                8..62 => Windup,
                62..71 => Attack,
                _ => Recover,
            }
        );
    }
    ai.tick(
        ActionState::Stagger {
            remaining_frames: 24,
        },
        1.,
        1.,
        3.,
    );
    assert_eq!(ai.state, Staggered);
    ai.tick(ActionState::Idle, 1., 1., 25.);
    assert_eq!(ai.state, Leash);
    ai.tick(ActionState::Idle, 1., 1., 0.);
    assert_eq!(ai.state, Idle);
    ai.tick(ActionState::Dead, 1., 1., 0.);
    assert_eq!(ai.state, Dead);
}

#[test]
fn chase_gait_has_hysteresis() {
    let mut ai = EnemyAiStateMachine::default();
    for (distance, running) in [
        (4.5, false),
        (4.6, true),
        (3.5, true),
        (2.8, true),
        (2.7, false),
        (4., false),
    ] {
        ai.tick(ActionState::Idle, distance, 1., 0.);
        assert_eq!(ai.state, AiState::Chase);
        assert_eq!(ai.running, running);
        assert_eq!(ai.speed(), if running { 5.75 } else { 1.8328124 });
    }
}

#[test]
fn chase_continues_below_a_melee_target() {
    let mut ai = EnemyAiStateMachine::default();
    for _ in 0..30 {
        ai.tick_with_height(ActionState::Idle, 1.5, 1., 0., 1.1);
        assert_eq!(ai.state, AiState::Chase);
    }
    ai.tick_with_height(ActionState::Idle, 1.5, 1., 0., 0.3);
    assert_eq!(ai.state, AiState::CombatSpacing);
}
