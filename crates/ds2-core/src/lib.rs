//! Clean-room core gameplay mechanics: SotFS RPG math, `PARAM`-backed equipment records,
//! state machines, and combat resolution.

pub mod ai;
pub mod animation;
pub mod combat;
pub mod defense;
pub mod equipment;
pub mod esd_vm;
pub mod ezstate;
pub mod item_use;
pub mod melee;
pub mod morpheme_runtime;
pub mod moveset;
pub mod navmesh;
pub mod sp_effect_runtime;
pub use moveset::{AttackKind, AttackStepSpec, MovesetSpec};
pub mod physics;
pub mod state_machine;
pub mod stats;
pub mod timeact;

pub use combat::{
    Combatant, DamagePacket, DefenseProfile, HitOutcome, PLAYER_INNATE_ELEMENTAL_DEF,
    POISE_REGEN_PER_SEC, SweetSpotZone, resolve_hit,
};
pub use equipment::{
    ArmorParamRecord, ArmorReinforceRecord, AttackRatingBreakdown, CoreParamError, ElementalSplit,
    PhysicalDamageType, PlayerStatusParamRecord, RingEffectModifiers, RingParamRecord,
    ScalingGrade, WeaponParamRecord, WeaponReinforceRecord, WeaponScalingFactors, WeaponSpec,
    WeaponStatsAffectRecord, aggregate_armor_and_rings,
};
pub use physics::{
    ANALOG_DEADZONE_RADIAL, AUTOSTEP_MAX_HEIGHT, BACKSTEP_CANCEL_FRAME, BACKSTEP_STAMINA_COST,
    BACKSTEP_TOTAL_FRAMES, CAPSULE_HALF_HEIGHT, CAPSULE_RADIUS, ColliderDebugAabb, ColliderKind,
    CollisionWorld, CollisionWorldStats, DEFAULT_ATTACK_STAMINA_COST, DIR8_SNAP_HALF_ANGLE_RAD,
    DODGE_TAP_MAX_DURATION_SEC, DodgeSprintInput, FAST_ROLL_CANCEL_FRAME, FAST_ROLL_TOTAL_FRAMES,
    FAT_ROLL_CANCEL_FRAME, FAT_ROLL_TOTAL_FRAMES, FIXED_DT_60HZ, GRAVITY_Y, GROUND_SNAP_DISTANCE,
    JOG_SPEED, JumpPhase, LocomotionGait, LocomotionInput, LocomotionTuning,
    MAX_SLOPE_CLIMB_ANGLE_RAD, PlayerCharacterController, ROLL_STAMINA_COST, SPRINT_SPEED,
    SPRINT_STAMINA_PER_SEC, STAMINA_EXHAUSTED_DELAY_FRAMES, STAMINA_REGEN_DELAY_FRAMES,
    STRAFE_SPEED, WALK_SPEED, apply_sotfs_analog_deadzone,
};
pub use state_machine::{ActionState, CharacterStateMachine, StateTransitionError};
pub use stats::{
    AttackBonuses, Attributes, BACKSTEP_STARTUP_FRAMES_30FPS, BACKSTEP_STARTUP_FRAMES_60FPS,
    BASE_STAMINA_REGEN_PER_SEC, DerivedStats, EquipLoadState, RollTier, compute_dark_bonus,
    compute_dex_bonus, compute_equip_load_state, compute_fire_bonus, compute_lightning_bonus,
    compute_magic_bonus, compute_roll_distance_multiplier, compute_stamina_regen_rate,
    compute_str_bonus,
};

#[cfg(test)]
extern crate self as ds2_core;

#[cfg(test)]
#[path = "../tests/support/loadout.rs"]
mod test_loadout;
