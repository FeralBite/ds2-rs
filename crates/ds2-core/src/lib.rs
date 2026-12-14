//! Clean-room core gameplay mechanics: SotFS RPG math, `PARAM`-backed equipment records,
//! state machines, and combat resolution.

pub mod combat;
pub mod equipment;
pub mod state_machine;
pub mod stats;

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
pub use state_machine::{ActionState, CharacterStateMachine, StateTransitionError};
pub use stats::{
    AttackBonuses, Attributes, BACKSTEP_STARTUP_FRAMES_30FPS, BACKSTEP_STARTUP_FRAMES_60FPS,
    BASE_STAMINA_REGEN_PER_SEC, DerivedStats, EquipLoadState, RollTier, compute_dark_bonus,
    compute_dex_bonus, compute_equip_load_state, compute_fire_bonus, compute_lightning_bonus,
    compute_magic_bonus, compute_roll_distance_multiplier, compute_stamina_regen_rate,
    compute_str_bonus,
};
