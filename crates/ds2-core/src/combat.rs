//! Clean-room SotFS combat hit resolution, defense mitigation, counter/sweet-spot multipliers,
//! and poise regeneration.

use serde::{Deserialize, Serialize};

use crate::equipment::PhysicalDamageType;
use crate::state_machine::{ActionState, CharacterStateMachine};

/// Continuous passive poise regeneration rate in Dark Souls II (poise points/second).
pub const POISE_REGEN_PER_SEC: f32 = 0.56;

/// Innate player elemental defense baseline (`100` points = `10%` base mitigation).
pub const PLAYER_INNATE_ELEMENTAL_DEF: f32 = 100.0;

/// Spacing zone for weapons with sweet-spot mechanics (e.g. Halberds, Axes, Hammers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SweetSpotZone {
    #[default]
    Standard,
    /// Active blade sweet-spot (`9/8 = 1.125x` post-defense damage).
    SweetSpot,
    /// Close-range shaft hit (`1.0x`).
    CloseShaft,
    /// Late/whiff sour-spot (`4/5 = 0.8x` post-defense damage).
    LateSourSpot,
}

impl SweetSpotZone {
    /// Post-defense damage multiplier for this hit zone.
    pub fn multiplier(self) -> f32 {
        match self {
            Self::Standard | Self::CloseShaft => 1.0,
            Self::SweetSpot => 1.125,
            Self::LateSourSpot => 0.8,
        }
    }
}

/// Incoming multi-type damage and poise impulse from an attack hitbox.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DamagePacket {
    pub physical: f32,
    pub magic: f32,
    pub fire: f32,
    pub lightning: f32,
    pub dark: f32,
    pub poise_damage: f32,
    pub physical_type: PhysicalDamageType,
    pub motion_multiplier: f32,
    /// Weapon counter strength (`100` = no bonus, `140` = `1.4x`, `150` = `1.5x`).
    pub counter_strength: u16,
    /// Whether the attacker has the Old Leo Ring active (`1.125x` counter on Thrust).
    pub leo_ring_active: bool,
    pub sweet_spot: SweetSpotZone,
}

impl Default for DamagePacket {
    fn default() -> Self {
        Self {
            physical: 0.0,
            magic: 0.0,
            fire: 0.0,
            lightning: 0.0,
            dark: 0.0,
            poise_damage: 0.0,
            physical_type: PhysicalDamageType::Standard,
            motion_multiplier: 1.0,
            counter_strength: 100,
            leo_ring_active: false,
            sweet_spot: SweetSpotZone::Standard,
        }
    }
}

impl DamagePacket {
    /// Convenience constructor for a standard physical attack with `1.0x` motion value.
    pub fn simple_physical(physical: f32, poise_damage: f32) -> Self {
        Self {
            physical,
            poise_damage,
            ..Self::default()
        }
    }

    fn has_positive_damage(&self) -> bool {
        (self.physical > 0.0
            || self.magic > 0.0
            || self.fire > 0.0
            || self.lightning > 0.0
            || self.dark > 0.0)
            && self.motion_multiplier > 0.0
    }
}

/// Defender mitigation profile (`elemental_def`: `[Magic, Fire, Lightning, Dark]` defense points).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DefenseProfile {
    pub physical_def: f32,
    pub slash_def: Option<f32>,
    pub strike_def: Option<f32>,
    pub thrust_def: Option<f32>,
    pub elemental_def: [f32; 4],
    pub innate_elemental_def: f32,
    pub max_poise: f32,
}

impl Default for DefenseProfile {
    fn default() -> Self {
        Self {
            physical_def: 55.0,
            slash_def: None,
            strike_def: None,
            thrust_def: None,
            elemental_def: [0.0; 4],
            innate_elemental_def: PLAYER_INNATE_ELEMENTAL_DEF,
            max_poise: 40.0,
        }
    }
}

impl DefenseProfile {
    /// Returns the physical defense value applicable to `dmg_type`.
    pub fn physical_def_for(&self, dmg_type: PhysicalDamageType) -> f32 {
        match dmg_type {
            PhysicalDamageType::Standard => self.physical_def,
            PhysicalDamageType::Slash => self.slash_def.unwrap_or(self.physical_def),
            PhysicalDamageType::Strike => self.strike_def.unwrap_or(self.physical_def),
            PhysicalDamageType::Thrust => self.thrust_def.unwrap_or(self.physical_def),
        }
    }

    /// Computes linear elemental mitigation ratio (`0.0..=0.99`) for channel `idx` (`0..4`).
    pub fn elemental_mitigation_ratio(&self, idx: usize) -> f32 {
        let total_pts = (self.innate_elemental_def + self.elemental_def[idx]).max(0.0);
        (total_pts / 1000.0).clamp(0.0, 0.99)
    }
}

/// Mutable combat actor state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Combatant {
    pub hp: i32,
    pub stamina: f32,
    pub max_stamina: f32,
    pub stamina_regen_per_sec: f32,
    pub poise: f32,
    pub hyper_armor_active: bool,
    #[serde(skip)]
    pub timeact_poise: Option<f32>,
    pub defense: DefenseProfile,
    pub fsm: CharacterStateMachine,
}

impl Combatant {
    /// Creates a new combatant at full poise and `Idle` state.
    pub fn new(hp: i32, stamina: f32, defense: DefenseProfile) -> Self {
        Self {
            hp,
            stamina,
            max_stamina: stamina,
            stamina_regen_per_sec: crate::stats::BASE_STAMINA_REGEN_PER_SEC,
            poise: defense.max_poise,
            hyper_armor_active: false,
            timeact_poise: None,
            defense,
            fsm: CharacterStateMachine::new(),
        }
    }

    /// Advances one 60 FPS simulation frame: ticks FSM, regenerates poise (`0.56/s`), and regenerates stamina.
    pub fn tick_frame(&mut self) {
        self.fsm.tick_frame();
        if self.hp <= 0 || self.fsm.state() == ActionState::Dead {
            return;
        }
        if self.poise < self.defense.max_poise {
            self.poise = (self.poise + POISE_REGEN_PER_SEC / 60.0).min(self.defense.max_poise);
        }
        if matches!(
            self.fsm.state(),
            ActionState::Idle | ActionState::Locomotion
        ) && self.stamina < self.max_stamina
        {
            self.stamina = (self.stamina + self.stamina_regen_per_sec / 60.0).min(self.max_stamina);
        }
    }
}

/// Result of resolving an incoming [`DamagePacket`] against a [`Combatant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HitOutcome {
    EvadedByIframes,
    Hit { hp_damage: i32, poise_broken: bool },
    AlreadyDead,
}

/// Resolves an incoming [`DamagePacket`] using exact SotFS physical/elemental mitigation,
/// counter-hit & sweet-spot multipliers, and hyper-armor poise rules.
pub fn resolve_hit(target: &mut Combatant, packet: &DamagePacket) -> HitOutcome {
    resolve_absorbed(target, packet, 0., 0.)
}
pub(crate) fn resolve_absorbed(
    target: &mut Combatant,
    packet: &DamagePacket,
    physical: f32,
    elemental: f32,
) -> HitOutcome {
    if target.hp <= 0 || target.fsm.state() == ActionState::Dead {
        return HitOutcome::AlreadyDead;
    }

    if target.fsm.is_invulnerable() {
        return HitOutcome::EvadedByIframes;
    }

    let mv = packet.motion_multiplier.max(0.0);
    // Avoid 0 * infinity poisoning the other channels. Positive overflow
    // saturates at i32::MAX when the final damage is converted below.
    let scale = |damage: f32| {
        if damage > 0.0 && mv > 0.0 {
            damage * mv
        } else {
            0.0
        }
    };
    let raw_phys = scale(packet.physical);
    let phys_def = target
        .defense
        .physical_def_for(packet.physical_type)
        .max(0.0);
    let mitigated_phys = if raw_phys > 0.0 {
        (raw_phys - 0.2 * phys_def).max(raw_phys * 0.10)
    } else {
        0.0
    };

    let elem_inputs = [packet.magic, packet.fire, packet.lightning, packet.dark];
    let mitigated_elem: f32 = elem_inputs
        .iter()
        .enumerate()
        .map(|(idx, &dmg)| scale(dmg) * (1.0 - target.defense.elemental_mitigation_ratio(idx)))
        .sum();

    let is_counter = matches!(target.fsm.state(), ActionState::Attack { .. });
    let counter_mult = if is_counter {
        let base_counter = f32::from(packet.counter_strength.max(100)) / 100.0;
        let leo_mult =
            if packet.leo_ring_active && packet.physical_type == PhysicalDamageType::Thrust {
                1.125
            } else {
                1.0
            };
        base_counter * leo_mult
    } else {
        1.0
    };

    let sweet_mult = packet.sweet_spot.multiplier();
    let final_phys = mitigated_phys * counter_mult * sweet_mult;
    let final_elem = mitigated_elem * sweet_mult;

    let remaining = final_phys * (1. - physical) + final_elem * (1. - elemental);
    let total_damage = if packet.has_positive_damage()
        && (remaining > 0. || (physical == 0. && elemental == 0.))
    {
        remaining.floor().max(1.0) as i32
    } else {
        0
    };
    target.hp = (target.hp - total_damage).max(0);

    let mut poise_broken = false;
    if target.hp == 0 {
        let _ = target.fsm.transition(ActionState::Dead);
    } else {
        let hyper_mult = if let Some(mult) = target.timeact_poise {
            mult
        } else if target.hyper_armor_active && target.fsm.is_attack_active() {
            0.5
        } else {
            1.0
        };
        let effective_poise_dmg = packet.poise_damage.max(0.0) * hyper_mult;
        if effective_poise_dmg > 0.0 {
            target.poise -= effective_poise_dmg;
            if target.poise <= 0.0 {
                poise_broken = true;
                target.poise = target.defense.max_poise;
                let _ = target.fsm.transition(ActionState::Stagger {
                    remaining_frames: 24,
                });
            }
        }
    }

    HitOutcome::Hit {
        hp_damage: total_damage,
        poise_broken,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_iframes_evade_incoming_hit() {
        let mut defender = Combatant::new(1000, 100.0, DefenseProfile::default());
        defender
            .fsm
            .transition(ActionState::Roll {
                frame: 0,
                total_frames: 28,
                iframes: 22,
            })
            .unwrap();

        let packet = DamagePacket::simple_physical(250.0, 50.0);

        assert_eq!(
            resolve_hit(&mut defender, &packet),
            HitOutcome::EvadedByIframes
        );
        assert_eq!(defender.hp, 1000);

        for _ in 0..22 {
            defender.fsm.tick_frame();
        }
        assert!(!defender.fsm.is_invulnerable());
        assert!(matches!(
            resolve_hit(&mut defender, &packet),
            HitOutcome::Hit { .. }
        ));
    }

    #[test]
    fn poise_break_triggers_stagger_and_lethal_hit_sets_dead() {
        let mut defender = Combatant::new(300, 100.0, DefenseProfile::default());
        let heavy = DamagePacket::simple_physical(120.0, 45.0);

        let outcome = resolve_hit(&mut defender, &heavy);
        assert!(matches!(
            outcome,
            HitOutcome::Hit {
                poise_broken: true,
                ..
            }
        ));
        assert!(matches!(
            defender.fsm.state(),
            ActionState::Stagger {
                remaining_frames: 24
            }
        ));

        let lethal = DamagePacket::simple_physical(900.0, 10.0);
        assert!(matches!(
            resolve_hit(&mut defender, &lethal),
            HitOutcome::Hit { .. }
        ));
        assert_eq!(defender.hp, 0);
        assert_eq!(defender.fsm.state(), ActionState::Dead);
        assert_eq!(resolve_hit(&mut defender, &lethal), HitOutcome::AlreadyDead);
    }
}
