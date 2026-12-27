//! Frame-based character action state machine.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned when an action transition is disallowed by the current state.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StateTransitionError {
    #[error("cannot transition while dead")]
    CharacterDead,

    #[error("cannot interrupt active action state outside cancel window")]
    ActionLocked,

    #[error("insufficient stamina for requested action")]
    InsufficientStamina,

    #[error("action blocked by current equip load tier")]
    EquipLoadBlocked,
}

/// Frame-driven character action state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionState {
    Idle,
    Locomotion,
    Roll {
        frame: u32,
        total_frames: u32,
        iframes: u32,
    },
    Backstep {
        frame: u32,
        startup_frames: u32,
        iframes: u32,
        total_frames: u32,
    },
    StanceSwitch {
        frame: u32,
        clip: i32,
        duration: u32,
        change: crate::equipment::GearChange,
    },
    Jump {
        frame: u32,
        clip_frames: u32,
        landed_at: Option<u32>,
    },
    Attack {
        frame: u32,
        startup: u32,
        active: u32,
        recovery: u32,
    },
    Stagger {
        remaining_frames: u32,
    },
    GuardRecoil {
        frame: u32,
    },
    GuardBroken {
        frame: u32,
    },
    Parry {
        #[serde(default)]
        weapon_clip: Option<i32>,
        frame: u32,
        startup: u32,
        active: u32,
        recovery: u32,
    },
    BackstabAttempt {
        frame: u32,
        confirm: u32,
    },
    Critical {
        kind: crate::defense::CriticalKind,
        frame: u32,
        duration: u32,
        iframes: u32,
    },
    Dead,
}

impl ActionState {
    pub fn is_parry_active(self) -> bool {
        matches!(self, Self::Parry { frame, startup, active, .. }
            if (startup..startup.saturating_add(active)).contains(&frame))
    }

    /// Returns the default 60 Hz cancel-window start frame for locked actions, if any.
    pub fn default_cancel_start_frame(&self) -> Option<u32> {
        match *self {
            ActionState::Roll { total_frames, .. } | ActionState::Backstep { total_frames, .. } => {
                Some(total_frames)
            }
            ActionState::Attack {
                startup,
                active,
                recovery,
                ..
            } => Some(startup.saturating_add(active).saturating_add(recovery)),
            _ => None,
        }
    }

    /// Returns the current frame index for timed states (`0` for non-timed states).
    pub fn current_frame(&self) -> u32 {
        match *self {
            ActionState::StanceSwitch { frame, .. }
            | ActionState::Parry { frame, .. }
            | ActionState::Critical { frame, .. }
            | ActionState::BackstabAttempt { frame, .. }
            | ActionState::GuardRecoil { frame }
            | ActionState::GuardBroken { frame }
            | ActionState::Roll { frame, .. }
            | ActionState::Backstep { frame, .. }
            | ActionState::Jump { frame, .. }
            | ActionState::Attack { frame, .. } => frame,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Command {
    Light,
    Heavy,
    SupportLight,
    ShieldBash,
    Parry,
    Roll,
    Backstep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CancelFrames {
    pub combo: u32,
    pub dodge: u32,
    pub movement: u32,
}

/// Deterministic 60 Hz character state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterStateMachine {
    state: ActionState,
    #[serde(default)]
    pending: Option<(Command, u32)>,
    #[serde(default)]
    windows: Option<CancelFrames>,
    cancel_start_override: Option<u32>,
    /// Frame-local overrides for a sampled combat snapshot.
    #[serde(skip)]
    pub(crate) sampled_invulnerable: Option<bool>,
    #[serde(skip)]
    pub(crate) sampled_attack: Option<bool>,
    #[serde(skip)]
    pub(crate) sampled_parry: Option<bool>,
}

impl Default for CharacterStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl CharacterStateMachine {
    /// Creates a new state machine in [`ActionState::Idle`].
    pub fn new() -> Self {
        Self {
            state: ActionState::Idle,
            pending: None,
            windows: None,
            cancel_start_override: None,
            sampled_invulnerable: None,
            sampled_attack: None,
            sampled_parry: None,
        }
    }

    /// Build a combat snapshot for the interval just integrated.
    pub fn for_playback(state: ActionState) -> Self {
        Self {
            state,
            ..Self::new()
        }
    }

    pub fn parry_active(&self) -> bool {
        self.sampled_parry
            .unwrap_or_else(|| self.state.is_parry_active())
    }

    pub fn state(&self) -> ActionState {
        self.state
    }

    /// Returns the current frame index for timed states (`0` for non-timed states).
    pub fn current_frame(&self) -> u32 {
        self.state.current_frame()
    }

    /// Returns the active cancel-window start frame, honoring any explicit override.
    pub fn cancel_window_start(&self) -> Option<u32> {
        self.cancel_start_override
            .or_else(|| self.state.default_cancel_start_frame())
    }

    /// Returns `true` if the state machine may currently accept voluntary state transitions.
    pub fn is_in_cancel_window(&self) -> bool {
        match self.state {
            ActionState::Idle | ActionState::Locomotion => true,
            ActionState::Roll { frame, .. }
            | ActionState::Backstep { frame, .. }
            | ActionState::Attack { frame, .. } => self
                .cancel_window_start()
                .is_some_and(|start| frame >= start),
            _ => false,
        }
    }

    /// Attempts to transition to `next`. `Stagger` and `Dead` may interrupt active states.
    /// Other transitions during `Roll`, `Backstep`, or `Attack` succeed only inside the active
    /// cancel window.
    pub fn transition(&mut self, next: ActionState) -> Result<(), StateTransitionError> {
        self.transition_with_cancel_window(next, None)
    }

    /// Attempts to transition to `next`, optionally overriding its cancel-window start frame.
    pub fn transition_with_cancel_window(
        &mut self,
        next: ActionState,
        cancel_start_override: Option<u32>,
    ) -> Result<(), StateTransitionError> {
        if matches!(self.state, ActionState::Dead) {
            return Err(StateTransitionError::CharacterDead);
        }

        let forced = matches!(next, ActionState::Dead | ActionState::Stagger { .. });
        if !forced && !self.can_enter(next) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.sampled_invulnerable = None;
        self.sampled_attack = None;
        self.sampled_parry = None;
        self.state = next;
        self.windows = None;
        self.cancel_start_override = if forced { None } else { cancel_start_override };
        if !matches!(next, ActionState::Locomotion | ActionState::Idle) {
            self.pending = None;
        }
        Ok(())
    }

    pub(crate) fn combo_released(&self) -> bool {
        self.windows
            .is_some_and(|w| self.current_frame() >= w.combo)
    }

    pub(crate) fn can_enter(&self, next: ActionState) -> bool {
        if let Some(w) = self.windows {
            let start = match next {
                ActionState::Attack { .. } | ActionState::Parry { .. } => w.combo,
                ActionState::Roll { .. } | ActionState::Backstep { .. } => w.dodge,
                _ => w.movement,
            };
            self.current_frame() >= start
        } else {
            self.is_in_cancel_window()
        }
    }

    pub(crate) fn set_windows(&mut self, w: CancelFrames) {
        self.cancel_start_override = Some(w.combo.min(w.dodge).min(w.movement));
        self.windows = Some(w);
    }

    pub(crate) fn buffer(&mut self, command: Command) {
        self.pending = Some((command, 16));
    }

    pub(crate) fn pending(&self) -> Option<Command> {
        self.pending.map(|p| p.0)
    }
    pub(crate) fn clear_buffer(&mut self) {
        self.pending = None;
    }

    /// Record the first capsule touchdown. Falling off a ledge extends the jump lock.
    pub(crate) fn land_jump(&mut self, landing_frames: u32) {
        if let ActionState::Jump {
            frame,
            landed_at,
            clip_frames,
        } = &mut self.state
        {
            let start = *landed_at.get_or_insert(*frame);
            *clip_frames = (*clip_frames).max(start.saturating_add(landing_frames));
        }
    }

    /// Advances the current timed action by one 60 FPS frame.
    pub fn tick_frame(&mut self) {
        self.sampled_invulnerable = None;
        self.sampled_attack = None;
        self.sampled_parry = None;
        self.pending = self
            .pending
            .and_then(|(cmd, left)| (left > 1).then(|| (cmd, left - 1)));
        use ActionState::*;
        let timed = match &mut self.state {
            StanceSwitch {
                frame, duration, ..
            } => Some((frame, *duration)),
            GuardRecoil { frame } => Some((frame, 24)),
            GuardBroken { frame } => Some((frame, 100)),
            Parry {
                frame,
                startup,
                active,
                recovery,
                ..
            } => Some((
                frame,
                startup.saturating_add(*active).saturating_add(*recovery),
            )),
            BackstabAttempt { frame, .. } => Some((frame, 90)),
            Critical {
                frame, duration, ..
            } => Some((frame, *duration)),
            _ => None,
        };
        if let Some((frame, end)) = timed {
            *frame = frame.saturating_add(1);
            if *frame >= end {
                self.state = Idle;
                self.windows = None;
                self.cancel_start_override = None;
            }
            return;
        }
        self.state = match self.state {
            ActionState::Idle => ActionState::Idle,
            ActionState::Jump {
                frame,
                clip_frames,
                landed_at,
            } => {
                let next = frame.saturating_add(1);
                if next >= clip_frames && landed_at.is_some() {
                    self.cancel_start_override = None;
                    ActionState::Idle
                } else {
                    ActionState::Jump {
                        frame: next,
                        clip_frames,
                        landed_at,
                    }
                }
            }
            ActionState::Locomotion => ActionState::Locomotion,
            ActionState::Roll {
                frame,
                total_frames,
                iframes,
            } => {
                let next = frame.saturating_add(1);
                if next >= total_frames {
                    self.cancel_start_override = None;
                    self.windows = None;
                    ActionState::Idle
                } else {
                    ActionState::Roll {
                        frame: next,
                        total_frames,
                        iframes,
                    }
                }
            }
            ActionState::Backstep {
                frame,
                startup_frames,
                iframes,
                total_frames,
            } => {
                let next = frame.saturating_add(1);
                if next >= total_frames {
                    self.cancel_start_override = None;
                    self.windows = None;
                    ActionState::Idle
                } else {
                    ActionState::Backstep {
                        frame: next,
                        startup_frames,
                        iframes,
                        total_frames,
                    }
                }
            }
            ActionState::Attack {
                frame,
                startup,
                active,
                recovery,
            } => {
                let next = frame.saturating_add(1);
                let total = startup.saturating_add(active).saturating_add(recovery);
                if next >= total {
                    self.windows = None;
                    self.cancel_start_override = None;
                    ActionState::Idle
                } else {
                    ActionState::Attack {
                        frame: next,
                        startup,
                        active,
                        recovery,
                    }
                }
            }
            ActionState::Stagger { remaining_frames } => {
                if remaining_frames <= 1 {
                    self.cancel_start_override = None;
                    ActionState::Idle
                } else {
                    ActionState::Stagger {
                        remaining_frames: remaining_frames - 1,
                    }
                }
            }
            ActionState::Dead => ActionState::Dead,
            _ => unreachable!(),
        };
    }

    /// Returns `true` when the character currently has roll or backstep invulnerability frames.
    pub fn is_invulnerable(&self) -> bool {
        if let Some(active) = self.sampled_invulnerable {
            return active;
        }
        match self.state {
            ActionState::Critical { frame, iframes, .. }
            | ActionState::Roll { frame, iframes, .. } => frame < iframes,
            ActionState::Backstep {
                frame,
                startup_frames,
                iframes,
                ..
            } => frame >= startup_frames && frame < startup_frames.saturating_add(iframes),
            _ => false,
        }
    }

    /// Returns `true` when an attack hitbox window is currently active.
    pub fn is_attack_active(&self) -> bool {
        if let Some(active) = self.sampled_attack {
            return active;
        }
        matches!(
            self.state,
            ActionState::Attack {
                frame,
                startup,
                active,
                ..
            } if frame >= startup && frame < startup.saturating_add(active)
        )
    }
}
