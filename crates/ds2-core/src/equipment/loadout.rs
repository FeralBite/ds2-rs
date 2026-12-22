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
    /// Viewer test presets. At 68.5 units VIT 10 overloads the kit,
    /// while VIT 40 lets the Royal Soldier's Ring cross the fast threshold.
    pub fn cycle_test_vitality(&mut self) {
        self.attrs.vitality = match self.attrs.vitality {
            22 => 10,
            10 => 40,
            _ => 22,
        };
    }

    /// c0001 uses shared gait cycles with a separate upper-body stance track.
    pub fn stance_clip(&self) -> Option<i32> {
        use WeaponClass::*;
        Some(match (self.stance(), self.primary()?.class) {
            (WeaponStance::OneHanded, _) => return None,
            (WeaponStance::Powerstance, Greatsword) => 99,
            (WeaponStance::Powerstance, _) => 101,
            (_, Knife) => 94,
            (_, StraightSword) => 92,
            (_, Greatsword) => 91,
            (_, Shield) if self.primary()?.model == 1010 => 86,
            (_, Shield) => 85,
        })
    }

    /// Raise (hold last sample, reverse on release) and light contact.
    /// The 0020/0030 tracks are HitLight/HitHeavy, not loop/release.
    pub fn guard_clips(&self) -> Option<(i32, i32)> {
        self.guard()?;
        Some(if !self.two_handed() {
            if self.left[0]?.model == 1010 {
                (973, 977)
            } else {
                (972, 976)
            }
        } else {
            let w = self.primary()?;
            match w.class {
                WeaponClass::Shield if w.model == 1010 => (953, 959),
                WeaponClass::Shield => (952, 958),
                WeaponClass::Greatsword => (954, 961),
                _ => (955, 962),
            }
        })
    }

    pub fn powerstance_shortfall(&self) -> (u32, u32) {
        let mut required = (0, 0);
        for w in [self.right[0], self.left[0]].into_iter().flatten() {
            required.0 = required.0.max(w.spec.req_str.saturating_mul(3) / 2);
            required.1 = required.1.max(w.spec.req_dex.saturating_mul(3) / 2);
        }
        (
            required.0.saturating_sub(self.attrs.strength),
            required.1.saturating_sub(self.attrs.dexterity),
        )
    }

    pub fn eligible(&self) -> bool {
        let (Some(r), Some(l)) = (self.right[0], self.left[0]) else {
            return false;
        };
        r.class != WeaponClass::Shield
            && r.class == l.class
            && self.powerstance_shortfall() == (0, 0)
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
        self.stance = if self.stance() == target || (!hold && self.stance() != OneHanded) {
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

/// Shield Dummy 1 has -Z toward the emblem. Dummy 21 uses +Z out.
/// For Dummy 20 take the midpoint of the stance and raised guard forward
/// directions expressed in the sword socket frame. Keep the grip rigid
/// through bashes. The small shield has a different wrist twist.
pub fn shield_grip(handle: glam::Mat4, right: bool, small: bool) -> glam::Mat4 {
    use glam::{Mat4, Vec3};
    let rotation = if right {
        let (normal, down) = if small {
            (Vec3::new(-0.68, 0.39, -0.13), Vec3::new(0.18, 0.82, -0.54))
        } else {
            (Vec3::new(-0.77, 0.28, 0.12), Vec3::new(-0.06, 0.96, 0.28))
        };
        let z = -normal.normalize();
        let y = z.cross(down).normalize();
        Mat4::from_cols(
            y.cross(z).extend(0.),
            y.extend(0.),
            z.extend(0.),
            glam::Vec4::W,
        )
    } else {
        Mat4::from_rotation_y(std::f32::consts::PI)
    };
    rotation
        * Mat4::from_translation(Vec3::NEG_Z * if right { 0.045 } else { 0.025 })
        * handle.inverse()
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
        assert_eq!(l.stance_clip(), Some(85));
        assert_eq!(l.guard_clips(), Some((952, 958)));
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
        assert_eq!(l.guard_clips(), Some((972, 976)));
        assert_eq!(l.stance_clip(), None);
        l.toggle(false);
        assert_eq!(l.guard_clips(), Some((955, 962)));
        assert_eq!(l.stance_clip(), Some(92));
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
        l.left[0] = Some(sword);
        l.toggle(true);
        assert_eq!(l.stance_clip(), Some(101));
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
    }
    #[test]
    fn dagger_kit_and_load_presets() {
        let mut l = PlayerLoadout::default();
        l.attrs.strength = 20;
        l.attrs.dexterity = 15;
        l.attrs.vitality = 22;
        let dagger = weapon(WeaponClass::Knife, 12.);
        l.right[0] = Some(dagger);
        l.left[0] = Some(dagger);
        assert!(l.eligible());
        l.toggle(false);
        assert_eq!(l.stance_clip(), Some(94));
        l.toggle(true);
        assert_eq!(l.stance_clip(), Some(101));
        let load = |l: &PlayerLoadout, weight| {
            compute_equip_load_state(l.attrs.vitality, weight, &[], 0.)
                .roll_tier
                .clip_id()
        };
        assert_eq!(load(&l, 32.6), Some(593));
        assert_eq!(load(&l, 68.5), Some(592));
        l.cycle_test_vitality();
        assert_eq!(load(&l, 68.5), None);
        l.cycle_test_vitality();
        assert_eq!(load(&l, 68.5), Some(592));
        assert_eq!(
            compute_equip_load_state(l.attrs.vitality, 68.7, &[1.1], 0.)
                .roll_tier
                .clip_id(),
            Some(593)
        );
        l.cycle_test_vitality();
        assert_eq!(l.attrs.vitality, 22);
    }

    #[test]
    fn shield_faces_forward_in_sampled_socket_frames() {
        use glam::{Mat4, Vec3};
        for (right, small, forward) in [
            (false, false, Vec3::new(0.017, -0.287, 0.958)),
            (true, false, Vec3::new(-0.93, 0.05, -0.36)),
            (true, false, Vec3::new(-0.608, 0.514, 0.605)),
            (true, true, Vec3::new(-0.89, -0.10, -0.44)),
            (true, true, Vec3::new(-0.461, 0.871, 0.171)),
        ] {
            let grip = shield_grip(Mat4::IDENTITY, right, small);
            assert!(grip.transform_vector3(Vec3::NEG_Z).dot(forward) > 0.7);
            assert!(grip.w_axis.truncate().dot(forward) > 0.02);
        }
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
