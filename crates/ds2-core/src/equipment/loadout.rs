use super::*;
use crate::{DefenseProfile, MovesetSpec, defense::ShieldSpec};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WeaponStance {
    #[default]
    OneHanded,
    TwoHandedRight,
    TwoHandedLeft,
    Powerstance,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponClass {
    Knife,
    StraightSword,
    Greatsword,
    Shield,
}

#[derive(Debug, Clone, Copy)]
pub struct EquippedWeapon {
    pub name: &'static str,
    pub model: u32,
    pub class: WeaponClass,
    pub spec: WeaponSpec,
    pub guard: ShieldSpec,
    pub stamina: f32,
    pub costs: [[f32; 10]; 3],
    /// Motion codes for the two light, two heavy, running, rolling and backstep attacks.
    pub motions: [[u32; 7]; 3],
}
impl EquippedWeapon {
    pub fn moveset(self, stance: WeaponStance) -> MovesetSpec {
        let index = match stance {
            WeaponStance::OneHanded => 0,
            WeaponStance::Powerstance => 2,
            _ => 1,
        };
        let costs = self.costs[index];
        // Timing estimates in ticks relative to the measured knife swings.
        // Action categories identify attacks, but do not contain frame events.
        let delay = match self.class {
            WeaponClass::Knife => 0,
            WeaponClass::StraightSword => 4,
            WeaponClass::Greatsword => 10,
            WeaponClass::Shield => 6,
        } + index as u32 * 2;
        let mut moves = MovesetSpec::baseline();
        let tune = |step: &mut crate::AttackStepSpec, i: usize| {
            step.stamina_cost = self.stamina * costs[i];
            step.startup += delay;
            step.active += delay / 3;
            step.combo_cancel_frame += 2 * delay;
            step.roll_cancel_frame += 2 * delay;
            step.move_cancel_frame += 2 * delay;
            step.duration_frames += 2 * delay;
        };
        for (i, step) in moves
            .r1_chain
            .iter_mut()
            .chain(&mut moves.r2_chain)
            .enumerate()
        {
            tune(step, i);
        }
        tune(&mut moves.running_attack, 4);
        tune(&mut moves.backstep_attack, 6);
        tune(&mut moves.rolling_attack, 5);
        moves
    }
    pub fn rating(self, attrs: Attributes, two_handed: bool) -> AttackRatingBreakdown {
        self.spec.compute_attack_rating(&attrs, two_handed)
    }
    pub fn packet(self, attrs: Attributes, two_handed: bool) -> DamagePacket {
        self.rating(attrs, two_handed).to_damage_packet(
            self.spec.physical_type,
            self.spec.poise_damage,
            self.spec.counter_strength,
        )
    }
}

pub type ArmorPiece = (ArmorParamRecord, ArmorReinforceRecord);
pub type EquippedRing = (RingParamRecord, RingEffectModifiers);
#[derive(Clone, Debug, Default)]
pub struct PlayerLoadout {
    pub attrs: Attributes,
    pub right: [Option<EquippedWeapon>; 3],
    pub left: [Option<EquippedWeapon>; 3],
    /// Head, chest, hands and legs, in retail slot order.
    pub armor: [Option<ArmorPiece>; 4],
    pub rings: [Option<EquippedRing>; 4],
    stance: WeaponStance,
}
impl PlayerLoadout {
    pub fn eligible(&self) -> bool {
        let (Some(r), Some(l)) = (self.right[0], self.left[0]) else {
            return false;
        };
        r.class != WeaponClass::Shield
            && r.class == l.class
            && [r, l]
                .iter()
                .all(|w| self.attrs.can_powerstance(w.spec.req_str, w.spec.req_dex))
    }
    pub fn stance(&self) -> WeaponStance {
        match self.stance {
            WeaponStance::Powerstance if !self.eligible() => WeaponStance::OneHanded,
            WeaponStance::TwoHandedLeft if self.left[0].is_none() => WeaponStance::OneHanded,
            WeaponStance::TwoHandedRight if self.right[0].is_none() => WeaponStance::OneHanded,
            s => s,
        }
    }
    pub fn toggle(&mut self, hold: bool) {
        use WeaponStance::*;
        let target = if !hold {
            TwoHandedRight
        } else if self.eligible() {
            Powerstance
        } else {
            TwoHandedLeft
        };
        self.stance = if self.stance() == target {
            OneHanded
        } else {
            target
        };
    }
    pub fn cycle(&mut self, left: bool) {
        let slots = if left {
            &mut self.left
        } else {
            &mut self.right
        };
        slots.rotate_left(1);
        self.stance = self.stance();
    }
    pub fn primary(&self) -> Option<EquippedWeapon> {
        if self.stance() == WeaponStance::TwoHandedLeft {
            self.left[0]
        } else {
            self.right[0]
        }
    }
    pub fn two_handed(&self) -> bool {
        matches!(
            self.stance(),
            WeaponStance::TwoHandedRight | WeaponStance::TwoHandedLeft
        )
    }
    pub fn guard(&self) -> Option<ShieldSpec> {
        if self.two_handed() {
            self.primary().map(|w| w.guard)
        } else {
            self.left[0]
                .filter(|w| w.class == WeaponClass::Shield)
                .map(|w| w.guard)
        }
    }
    pub fn defense_and_load(&self) -> (DefenseProfile, EquipLoadState) {
        let weight = self
            .right
            .iter()
            .chain(&self.left)
            .flatten()
            .map(|w| w.spec.weight)
            .sum();
        let armor: Vec<_> = self
            .armor
            .iter()
            .flatten()
            .map(|(a, r)| (a, r, 0))
            .collect();
        let rings: Vec<_> = self.rings.iter().flatten().map(|(a, r)| (a, r)).collect();
        aggregate_armor_and_rings(&self.attrs, weight, &armor, &rings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WeaponStance::*;
    fn weapon(class: WeaponClass, stamina: f32) -> EquippedWeapon {
        EquippedWeapon {
            name: "test",
            model: 1,
            class,
            guard: ShieldSpec::default(),
            stamina,
            costs: [[1.; 10]; 3],
            motions: [[0; 7]; 3],
            spec: WeaponSpec {
                req_str: 7,
                req_dex: 9,
                req_int: 0,
                req_fth: 0,
                base_damage: ElementalSplit {
                    physical: 90.,
                    ..Default::default()
                },
                scaling: WeaponScalingFactors {
                    str_scaling: 0.6,
                    ..Default::default()
                },
                physical_type: PhysicalDamageType::Slash,
                poise_damage: 20.,
                counter_strength: 120,
                weight: 3.,
            },
        }
    }
    #[test]
    fn stance_requirements_and_swaps() {
        let mut l = PlayerLoadout::default();
        let sword = weapon(WeaponClass::StraightSword, 21.);
        l.right[0] = Some(sword);
        l.left[0] = Some(sword);
        assert!(!l.eligible());
        l.attrs.dexterity = 13;
        l.attrs.strength = 9;
        assert!(!l.eligible());
        l.attrs.strength = 10;
        assert!(l.eligible());
        assert_eq!(l.stance(), OneHanded);
        let rating = |l: &PlayerLoadout| {
            l.primary()
                .unwrap()
                .rating(l.attrs, l.two_handed())
                .physical
        };
        let ar = rating(&l);
        l.toggle(false);
        assert_eq!(l.stance(), TwoHandedRight);
        assert!(rating(&l) > ar);
        l.toggle(true);
        assert_eq!(l.stance(), Powerstance);
        assert!(l.guard().is_none());
        l.left[1] = Some(weapon(WeaponClass::Shield, 15.));
        l.cycle(true);
        assert_eq!(l.stance(), OneHanded);
        assert!(!l.eligible());
        assert!(l.guard().is_some());
        l.toggle(true);
        assert_eq!(l.stance(), TwoHandedLeft);
    }
    #[test]
    fn equipment_totals_follow_every_slot() {
        let mut l = PlayerLoadout::default();
        let (base, empty) = l.defense_and_load();
        l.right[2] = Some(weapon(WeaponClass::Knife, 14.));
        l.armor[1] = Some((
            ArmorParamRecord {
                id: 1,
                armor_id: 1,
                slot_category: 2,
                reinforce_id: 1,
                weight: 12.,
                durability: 70.,
                poise: 17.,
            },
            ArmorReinforceRecord {
                id: 1,
                base_physical: [20.; 4],
                max_physical: [30.; 4],
                base_elemental: [0.; 4],
                max_elemental: [0.; 4],
                max_reinforce_level: 5,
            },
        ));
        let (d, load) = l.defense_and_load();
        assert_eq!(d.max_poise, base.max_poise + 17.);
        assert_eq!(d.physical_def, base.physical_def + 20.);
        assert_eq!(load.equipped_weight, 15.);
        l.rings[3] = Some((
            RingParamRecord {
                id: 1,
                weight: 0.2,
                durability: 100.,
                repair_cost: 0,
                item_discovery: 0,
            },
            RingEffectModifiers {
                equip_load_bonus_ratio: 0.1,
                ..Default::default()
            },
        ));
        let (_, boost) = l.defense_and_load();
        assert_eq!(boost.max_equip_load, empty.max_equip_load * 1.1);
        assert!(boost.load_percent < load.load_percent);
        l.armor[1] = None;
        assert_eq!(l.defense_and_load().0.max_poise, base.max_poise);
    }
    #[test]
    fn category_and_stance_select_costs_and_windows() {
        let [a, b, c] = [
            (WeaponClass::Knife, 14.4),
            (WeaponClass::StraightSword, 21.),
            (WeaponClass::Greatsword, 30.3),
        ]
        .map(|(class, cost)| weapon(class, cost).moveset(OneHanded).r1_chain[0]);
        assert!(a.startup < b.startup && b.startup < c.startup);
        assert!(a.stamina_cost < b.stamina_cost && b.stamina_cost < c.stamina_cost);
        let mut w = weapon(WeaponClass::Knife, 12.);
        w.costs[2][0] = 1.5;
        assert_eq!(w.moveset(Powerstance).r1_chain[0].stamina_cost, 18.);
    }
}
