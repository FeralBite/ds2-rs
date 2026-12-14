//! Frame-based character action state machine.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned when an action transition is disallowed by the current state.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StateTransitionError {
    #[error("cannot transition while dead")]
    CharacterDead,

    #[error("cannot interrupt active action state")]
    ActionLocked,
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
    Attack {
        frame: u32,
        startup: u32,
        active: u32,
        recovery: u32,
    },
    Stagger {
        remaining_frames: u32,
    },
    Dead,
}

/// Deterministic 60 Hz character state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterStateMachine {
    state: ActionState,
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
        }
    }

    /// Returns the current [`ActionState`].
    pub fn state(&self) -> ActionState {
        self.state
    }

    /// Attempts to transition to `next`. `Stagger` and `Dead` may interrupt active states.
    pub fn transition(&mut self, next: ActionState) -> Result<(), StateTransitionError> {
        if matches!(self.state, ActionState::Dead) {
            return Err(StateTransitionError::CharacterDead);
        }

        match next {
            ActionState::Dead | ActionState::Stagger { .. } => {
                self.state = next;
                Ok(())
            }
            _ => match self.state {
                ActionState::Idle | ActionState::Locomotion => {
                    self.state = next;
                    Ok(())
                }
                ActionState::Roll { .. }
                | ActionState::Backstep { .. }
                | ActionState::Attack { .. }
                | ActionState::Stagger { .. } => Err(StateTransitionError::ActionLocked),
                ActionState::Dead => Err(StateTransitionError::CharacterDead),
            },
        }
    }

    /// Advances the current timed action by one 60 FPS frame.
    pub fn tick_frame(&mut self) {
        self.state = match self.state {
            ActionState::Idle => ActionState::Idle,
            ActionState::Locomotion => ActionState::Locomotion,
            ActionState::Roll {
                frame,
                total_frames,
                iframes,
            } => {
                let next = frame.saturating_add(1);
                if next >= total_frames {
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
                    ActionState::Idle
                } else {
                    ActionState::Stagger {
                        remaining_frames: remaining_frames - 1,
                    }
                }
            }
            ActionState::Dead => ActionState::Dead,
        };
    }

    /// Returns `true` when the character currently has roll or backstep invulnerability frames.
    pub fn is_invulnerable(&self) -> bool {
        match self.state {
            ActionState::Roll { frame, iframes, .. } => frame < iframes,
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
