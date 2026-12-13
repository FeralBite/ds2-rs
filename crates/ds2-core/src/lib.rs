//! Clean-room core gameplay mechanics: RPG math, state machines, and combat logic.

pub mod combat;
pub mod state_machine;
pub mod stats;

pub use combat::{Combatant, DamagePacket, DefenseProfile, HitOutcome, resolve_hit};
pub use state_machine::{ActionState, CharacterStateMachine, StateTransitionError};
pub use stats::{Attributes, DerivedStats};
