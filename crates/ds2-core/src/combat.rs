//! Clean-room combat hit resolution, elemental mitigation, and poise breaks.

use serde::{Deserialize, Serialize};

use crate::state_machine::{ActionState, CharacterStateMachine};

/// Incoming multi-type damage and poise impulse from an attack hitbox.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DamagePacket {
    pub physical: f32,
    pub magic: f32,
    pub fire: f32,
    pub lightning: f32,
    pub dark: f32,
    pub poise_damage: f32,
}

/// Defender mitigation profile (`elemental_resist`: `[magic, fire, lightning, dark]`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DefenseProfile {
    pub physical_def: f32,
    pub elemental_resist: [f32; 4],
    pub max_poise: f32,
}

impl Default for DefenseProfile {
    fn default() -> Self {
        Self {
            physical_def: 50.0,
            elemental_resist: [0.1, 0.1, 0.1, 0.1],
            max_poise: 40.0,
        }
    }
}

/// Mutable combat actor state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Combatant {
    pub hp: i32,
    pub stamina: f32,
    pub poise: f32,
    pub defense: DefenseProfile,
    pub fsm: CharacterStateMachine,
}

impl Combatant {
    /// Creates a new combatant at full poise and `Idle` state.
    pub fn new(hp: i32, stamina: f32, defense: DefenseProfile) -> Self {
        Self {
            hp,
            stamina,
            poise: defense.max_poise,
            defense,
            fsm: CharacterStateMachine::new(),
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

/// Applies clean-room damage mitigation, i-frame evasion, poise depletion, and stagger/death transitions.
pub fn resolve_hit(target: &mut Combatant, packet: &DamagePacket) -> HitOutcome {
    if target.hp <= 0 || target.fsm.state() == ActionState::Dead {
        return HitOutcome::AlreadyDead;
    }

    if target.fsm.is_invulnerable() {
        return HitOutcome::EvadedByIframes;
    }

    // Physical defense uses a smooth diminishing-returns curve; elemental resists clamp to 99%.
    let phys_mitigation = 100.0 / (100.0 + target.defense.physical_def.max(0.0));
    let phys_dmg = packet.physical.max(0.0) * phys_mitigation;

    let elem_inputs = [packet.magic, packet.fire, packet.lightning, packet.dark];
    let elem_dmg: f32 = elem_inputs
        .iter()
        .zip(target.defense.elemental_resist.iter())
        .map(|(&dmg, &res)| dmg.max(0.0) * (1.0 - res.clamp(0.0, 0.99)))
        .sum();

    let total_damage = (phys_dmg + elem_dmg).round().max(1.0) as i32;
    target.hp = (target.hp - total_damage).max(0);

    let mut poise_broken = false;
    if target.hp == 0 {
        let _ = target.fsm.transition(ActionState::Dead);
    } else {
        target.poise -= packet.poise_damage.max(0.0);
        if target.poise <= 0.0 {
            poise_broken = true;
            target.poise = target.defense.max_poise;
            let _ = target
                .fsm
                .transition(ActionState::Stagger { remaining_frames: 24 });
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
                iframes: 11,
            })
            .unwrap();

        let packet = DamagePacket {
            physical: 250.0,
            magic: 0.0,
            fire: 0.0,
            lightning: 0.0,
            dark: 0.0,
            poise_damage: 50.0,
        };

        assert_eq!(resolve_hit(&mut defender, &packet), HitOutcome::EvadedByIframes);
        assert_eq!(defender.hp, 1000);

        for _ in 0..11 {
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
        let heavy = DamagePacket {
            physical: 120.0,
            magic: 0.0,
            fire: 0.0,
            lightning: 0.0,
            dark: 0.0,
            poise_damage: 45.0,
        };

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

        let lethal = DamagePacket {
            physical: 900.0,
            magic: 0.0,
            fire: 0.0,
            lightning: 0.0,
            dark: 0.0,
            poise_damage: 10.0,
        };
        assert!(matches!(
            resolve_hit(&mut defender, &lethal),
            HitOutcome::Hit { .. }
        ));
        assert_eq!(defender.hp, 0);
        assert_eq!(defender.fsm.state(), ActionState::Dead);
        assert_eq!(resolve_hit(&mut defender, &lethal), HitOutcome::AlreadyDead);
    }
}
