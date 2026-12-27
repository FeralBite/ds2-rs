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
    /// Other retail motion families use generic timing until their clips are fitted.
    Other(u32),
    Shield,
    Greatshield,
}

#[derive(Debug, Clone, Copy)]
pub struct EquippedWeapon {
    /// 1H defense (guard or bare parry), 2H guard and 2H secondary action.
    pub defense_motions: [u32; 3],
    pub secondary_rates: [f32; 2],
    pub graph: ds2_formats::morpheme_network::WeaponGraphParams,
    pub id: u32,
    pub name: &'static str,
    pub model: u32,
    pub class: WeaponClass,
    pub spec: WeaponSpec,
    pub guard: ShieldSpec,
    pub stamina: f32,
    pub costs: [[f32; 10]; 3],
    /// Start and end playback multipliers, indexed like motions.
    pub speeds: [[[f32; 2]; 7]; 3],
    /// Motion codes for the two light, two heavy, running, rolling and backstep attacks.
    pub motions: [[u32; 7]; 3],
}
impl WeaponClass {
    pub fn is_shield(self) -> bool {
        matches!(self, Self::Shield | Self::Greatshield)
    }
    pub fn from_motion(weapon_type: u32, motion: u32) -> Self {
        match (weapon_type, motion / 1_000_000) {
            (460..=466, 46) => Self::Greatshield,
            (410..=466 | 580, _) => Self::Shield,
            (_, 21) => Self::Knife,
            (_, 29) => Self::StraightSword,
            (_, 31) => Self::Greatsword,
            (_, family) => Self::Other(family),
        }
    }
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
            WeaponClass::Other(22 | 23) => 2,
            WeaponClass::Other(26 | 32 | 36 | 37) => 10,
            WeaponClass::Other(24 | 25 | 27 | 28 | 30 | 33 | 34 | 35) => 6,
            WeaponClass::StraightSword | WeaponClass::Other(_) => 4,
            WeaponClass::Greatsword => 10,
            WeaponClass::Greatshield => 10,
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
        if self.class.is_shield() && index == 1 {
            moves.shield_bash = Some(moves.r2_chain[0]);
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
    unarmed: Option<EquippedWeapon>,
    stance: WeaponStance,
    active: [usize; 2],
    pub spell: Option<u32>,
    pub quick_item: Option<u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GearChange {
    Cycle { left: bool },
    Toggle { hold: bool },
}

/// Forward, back, left and right SideWalk / SideWalkJog clips.
pub fn strafe_clip(stick: glam::Vec2) -> i32 {
    let index = if stick.x.abs() > stick.y.abs() {
        if stick.x > 0. { 3 } else { 2 }
    } else if stick.y > 0. {
        0
    } else {
        1
    };
    if crate::apply_sotfs_analog_deadzone(stick).length() >= 0.5 {
        [55, 58, 57, 54][index]
    } else {
        [70, 72, 71, 69][index]
    }
}

impl PlayerLoadout {
    /// Keep the combat profile separate from inventory, meshes and equip load.
    pub fn set_unarmed(&mut self, weapon: EquippedWeapon) {
        self.unarmed = Some(weapon);
    }

    pub fn unarmed(&self) -> EquippedWeapon {
        self.unarmed.unwrap_or_else(|| EquippedWeapon {
            id: 0,
            model: 0,
            name: "Unarmed",
            class: WeaponClass::Other(0),
            graph: Default::default(),
            guard: Default::default(),
            defense_motions: [1_010_003, 0, 1_010_003],
            secondary_rates: [1.; 2],
            stamina: 12.,
            costs: [[1.; 10]; 3],
            speeds: [[[1.; 2]; 7]; 3],
            // Synthetic motion identifiers for simulations without regulation.
            motions: [[
                1_010_001, 1_010_002, 1_010_004, 1_010_005, 1_010_001, 1_010_001, 1_010_001,
            ]; 3],
            spec: WeaponSpec {
                req_str: 0,
                req_dex: 0,
                req_int: 0,
                req_fth: 0,
                base_damage: ElementalSplit {
                    physical: 12.,
                    ..Default::default()
                },
                scaling: Default::default(),
                physical_type: PhysicalDamageType::Strike,
                poise_damage: 5.,
                counter_strength: 100,
                weight: 0.,
            },
        })
    }

    pub fn combat_primary(&self) -> EquippedWeapon {
        self.primary().unwrap_or_else(|| self.unarmed())
    }

    pub fn combat_left(&self) -> EquippedWeapon {
        self.left[0].unwrap_or_else(|| self.unarmed())
    }

    /// c0001 palm dummies in AttackCtrl channel order. In the paired
    /// fist clips selector 5 extends the right hand and 0 extends the left.
    pub fn fist_sockets(&self) -> [Option<i16>; 2] {
        use WeaponStance::*;
        match self.stance() {
            Powerstance if self.primary().is_none() => [Some(2), Some(1)],
            TwoHandedLeft => [self.left[0].is_none().then_some(2), None],
            TwoHandedRight => [self.right[0].is_none().then_some(1), None],
            _ => [
                self.right[0].is_none().then_some(1),
                self.left[0].is_none().then_some(2),
            ],
        }
    }

    pub fn unarmed_parry_motion(&self) -> Option<u32> {
        match self.stance() {
            WeaponStance::OneHanded if self.left[0].is_none() => {
                Some(self.unarmed().defense_motions[0])
            }
            WeaponStance::TwoHandedLeft | WeaponStance::TwoHandedRight
                if self.primary().is_none() =>
            {
                Some(self.unarmed().defense_motions[2])
            }
            _ => None,
        }
    }

    pub fn apply_change(&mut self, change: GearChange) {
        match change {
            GearChange::Cycle { left } => self.cycle(left),
            GearChange::Toggle { hold } => self.toggle(hold),
        }
    }

    pub fn switch_action(&self, change: GearChange) -> crate::ActionState {
        let mut target = self.clone();
        target.apply_change(change);
        let (clip, duration) = match change {
            GearChange::Cycle { left: true } => (117, 30),
            GearChange::Cycle { left: false } => (24, 30),
            _ => match target.stance() {
                WeaponStance::OneHanded => (29, 20),
                WeaponStance::Powerstance if target.stance_clip() == Some(99) => (99, 40),
                WeaponStance::Powerstance => (101, 30),
                WeaponStance::TwoHandedRight => (116, 30),
                WeaponStance::TwoHandedLeft => (117, 30),
            },
        };
        crate::ActionState::StanceSwitch {
            frame: 0,
            clip,
            duration,
            change,
        }
    }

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
        Some(match (self.stance(), self.combat_primary().class) {
            (WeaponStance::OneHanded, _) => return None,
            (WeaponStance::Powerstance, Greatsword) => 99,
            (WeaponStance::Powerstance, _) => 101,
            (_, Knife) => 94,
            (_, StraightSword | Other(_)) => 92,
            (_, Greatsword) => 91,
            (_, Greatshield) => 27,
            (_, Shield) if self.primary()?.model == 1010 => 86,
            (_, Shield) => 85,
        })
    }

    /// The _03_ bank is walk for a00 and attacks for weapon families.
    /// Hold the class pose over each shared gait, including lock-on strafes.
    pub fn stance_gait(
        &self,
        gait: crate::LocomotionGait,
        stick: glam::Vec2,
    ) -> Option<(i32, i32)> {
        use crate::LocomotionGait::*;
        let pose = self.stance_clip()?;
        let base = match gait {
            Idle => 5,
            Walk => 47,
            Jog => 46,
            Sprint => 43,
            Strafe => strafe_clip(stick),
            _ => return None,
        };
        Some((base, pose))
    }

    /// Raise (hold last sample, reverse on release) and light contact.
    /// The 0020/0030 tracks are HitLight/HitHeavy, not loop/release.
    pub fn guard_clips(&self) -> Option<(i32, i32)> {
        self.guard()?;
        Some(if !self.two_handed() {
            if self.left[0]?.class == WeaponClass::Greatshield {
                (971, 975)
            } else if self.left[0]?.model == 1010 {
                (973, 977)
            } else {
                (972, 976)
            }
        } else {
            let w = self.combat_primary();
            match w.class {
                WeaponClass::Greatshield => (951, 957),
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
            required.0.saturating_sub(self.effective_attrs().strength),
            required.1.saturating_sub(self.effective_attrs().dexterity),
        )
    }

    /// WeaponActionCategory slot 51 -> WeaponAttackMotion -> c0001 binder ID.
    /// Standing startup, active and recovery at 60 Hz (SotFS Parry frame
    /// table, darksouls2.wiki.gg/wiki/Parry). NSA tails extend past recovery.
    pub fn parry_spec(&self) -> Option<ShieldSpec> {
        if self.unarmed_parry_motion().is_some() {
            let fist = self.unarmed();
            return Some(ShieldSpec {
                stamina_cost: fist.stamina,
                ..fist.guard
            });
        }
        let guard = self.guard()?;
        if !self.two_handed() {
            return (self.left[0]?.class != WeaponClass::Greatshield).then_some(guard);
        }
        let (clip, startup, active, recovery) = match self.combat_primary().class {
            WeaponClass::Knife => (508, 12, 8, 42),
            WeaponClass::StraightSword => (505, 18, 6, 35),
            WeaponClass::Greatsword => (347, 30, 10, 39),
            WeaponClass::Shield | WeaponClass::Greatshield | WeaponClass::Other(_) => return None,
        };
        Some(ShieldSpec {
            weapon_parry_clip: Some(clip),
            startup,
            active,
            recovery,
            ..guard
        })
    }

    /// L1 is held for guard and edge-triggered for attacks. L2 enters
    /// as a parry request until the stance selects a melee action.
    pub fn route_left(&self, input: &mut crate::LocomotionInput, rising: bool) {
        if self.two_handed() {
            if self.parry_spec().is_none() {
                input.shield_bash_pressed = std::mem::take(&mut input.parry_pressed);
            }
        } else if self.unarmed_parry_motion().is_some() {
            input.block = false;
            if rising && !input.parry_pressed {
                input.left_pressed = true;
                input.attack_pressed = true;
            }
        } else if self.left[0].is_some_and(|w| w.class == WeaponClass::Greatshield) {
            if std::mem::take(&mut input.parry_pressed) {
                input.left_pressed = true;
                input.heavy_attack_pressed = true;
            }
        } else if self.guard().is_none() {
            input.dual_pressed =
                self.stance() == WeaponStance::Powerstance && (rising || input.parry_pressed);
            input.left_pressed = self.left_melee().is_some() && (rising || input.parry_pressed);
            if input.left_pressed || input.dual_pressed {
                input.attack_pressed |= rising;
                input.heavy_attack_pressed |= input.parry_pressed;
            }
            input.block = false;
            input.parry_pressed = false;
        }
    }

    pub fn left_melee(&self) -> Option<EquippedWeapon> {
        Some(self.combat_left())
            .filter(|w| self.stance() == WeaponStance::OneHanded && w.class != WeaponClass::Shield)
    }
    pub fn eligible(&self) -> bool {
        let (Some(r), Some(l)) = (self.right[0], self.left[0]) else {
            return self.right[0].is_none() && self.left[0].is_none();
        };
        if r.class.is_shield() || l.class.is_shield() || self.powerstance_shortfall() != (0, 0) {
            return false;
        }
        if r.graph.category == 0 && l.graph.category == 0 {
            return r.class == l.class && !matches!(r.class, WeaponClass::Other(_));
        }
        // The two hand-specific switches must agree on the pose family.
        // Both action categories must supply dual light and heavy motions.
        let right = r.graph.poses[6];
        let left = l.graph.poses[7];
        (r.class == l.class || (right != 0 && right == left))
            && [r, l]
                .iter()
                .all(|w| w.motions[2][..3].iter().all(|&x| x != 0))
    }
    pub fn stance(&self) -> WeaponStance {
        match self.stance {
            WeaponStance::Powerstance if !self.eligible() => WeaponStance::OneHanded,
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
    // Combat always reads the front of each hand. Translate stable menu slot
    // numbers to the rotated storage used by the stance and combat code.
    pub fn active_slot(&self, left: bool) -> usize {
        self.active[usize::from(left)]
    }
    pub(super) fn hand_slot(&mut self, slot: usize) -> &mut Option<EquippedWeapon> {
        let i = (slot % 3 + 3 - self.active_slot(slot >= 3)) % 3;
        if slot < 3 {
            &mut self.right[i]
        } else {
            &mut self.left[i]
        }
    }
    pub(super) fn settle_stance(&mut self) {
        self.stance = self.stance();
    }
    pub fn can_cycle(&self, left: bool) -> bool {
        let slots = if left { &self.left } else { &self.right };
        slots.iter().any(Option::is_some)
    }

    pub fn cycle(&mut self, left: bool) {
        let slots = if left {
            &mut self.left
        } else {
            &mut self.right
        };
        let index = &mut self.active[usize::from(left)];
        // From a weapon take the next slot. From bare hands skip redundant empties.
        let steps = if slots[0].is_some() {
            1
        } else {
            slots.iter().position(Option::is_some).unwrap_or(0)
        };
        slots.rotate_left(steps);
        *index = (*index + steps) % 3;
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
            Some(self.combat_primary().guard)
        } else {
            self.left[0]
                .filter(|w| w.class.is_shield())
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
        aggregate_armor_and_rings(&self.effective_attrs(), weight, &armor, &rings)
    }
}

/// Dummy 20's +Z points inward in the right-hand gait. Keep the plate
/// vertical on the outer (-X) side, rotating it clear of the forearm.
/// Two-hand poses already use the frontal basis shared by both hands.
pub fn right_shield_transform(
    socket: glam::Mat4,
    inverse_handle: glam::Mat4,
    elbow: Option<glam::Vec3>,
    both: bool,
) -> glam::Mat4 {
    use glam::Vec3;
    if both {
        return shield_transform(socket, inverse_handle, None, true);
    }
    let mut frame = socket;
    // Wrist roll during lock-on can point the palm almost straight back.
    // Start from the lateral normal and use the elbow for clearance.
    frame.z_axis = Vec3::NEG_X.extend(0.);
    let horizontal = elbow.map(|e| e.with_y(socket.w_axis.y));
    shield_transform(frame, inverse_handle, horizontal, false)
}

/// Both shield meshes have a -Z face and a +Y crest. Dummy 1's axes
/// include a quarter turn and ten degrees of tilt. Anchor its origin but
/// resolve the plate in character space, independent of wrist pronation.
/// Dummy 21 points out of the palm. The two-hand grip on 20 points down.
pub fn shield_transform(
    socket: glam::Mat4,
    inverse_handle: glam::Mat4,
    elbow: Option<glam::Vec3>,
    two_handed: bool,
) -> glam::Mat4 {
    use glam::{Mat4, Vec3};
    let outward = if two_handed {
        Vec3::NEG_Z
    } else {
        socket.z_axis.truncate().with_y(0.).normalize_or(Vec3::X)
    };
    // Sprint swings the wrist inward. Keep the elbow behind the grip
    // plane without sliding the handle away from the palm.
    let mut back = -outward;
    if let Some(elbow) = elbow {
        let arm = (elbow - socket.w_axis.truncate()).normalize_or_zero();
        if back.dot(arm) < 0.0 {
            back = back.reject_from_normalized(arm).normalize_or(back);
        }
    }
    let right = Vec3::Y.cross(back).normalize_or(Vec3::X);
    let basis = Mat4::from_cols(
        right.extend(0.),
        back.cross(right).extend(0.),
        back.extend(0.),
        socket.w_axis,
    );
    let grip = inverse_handle.inverse().w_axis.truncate();
    basis * Mat4::from_translation(-grip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use WeaponStance::*;
    fn weapon(class: WeaponClass, stamina: f32) -> EquippedWeapon {
        EquippedWeapon {
            defense_motions: [0; 3],
            secondary_rates: [1.; 2],
            graph: Default::default(),
            id: 1,
            name: "test",
            model: 1,
            class,
            guard: ShieldSpec::default(),
            stamina,
            costs: [[1.; 10]; 3],
            speeds: [[[1.; 2]; 7]; 3],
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
    fn graph_controls_follow_synthetic_params_and_hands() {
        use crate::morpheme_runtime::{MorphemeRuntime, WeaponGraphControlBridge};
        use ds2_formats::{ParamFile, morpheme_network::*, param::encode_param_table};
        let table = |name: &str, id, words: &[u32]| {
            let data: Vec<_> = words.iter().flat_map(|x| x.to_le_bytes()).collect();
            ParamFile::parse(&encode_param_table(
                name,
                1,
                true,
                false,
                &[(id, None, &data)],
            ))
            .unwrap()
        };
        let make = |base| {
            let weapons = table("WEAPON_PARAM", base, &[0, 0, 0, base + 1, base + 2]);
            let types = table(
                "WEAPON_TYPE_PARAM",
                base + 2,
                &[
                    0,
                    base,
                    base + 1,
                    base + 2,
                    base + 3,
                    0,
                    0,
                    base + 6,
                    base + 7,
                ],
            );
            let mut w = weapon(WeaponClass::Knife, 1.);
            w.graph = WeaponGraphParams::read(&weapons, &types, base).unwrap();
            let mut slots = [0; 64];
            slots[0] = base + 10;
            slots[10] = base + 11;
            let actions = table("WEAPON_ACTION_CATEGORY_PARAM", base + 1, &slots);
            let category = WeaponActionCategoryParam::read(&actions, w.graph.category).unwrap();
            for (i, slot) in [0, 10].into_iter().enumerate() {
                let code = base * 1000000 + slot as u32;
                let motions = table(
                    "WEAPON_ATTACK_MOTION_PARAM",
                    base + 10 + i as u32,
                    &[code, 0, 1f32.to_bits(), 1f32.to_bits()],
                );
                w.motions[i][0] = category.motion(&motions, slot).unwrap().0;
            }
            w
        };
        let mut l = PlayerLoadout::default();
        l.right[0] = Some(make(3));
        l.left[0] = Some(make(8));
        let mut r = MorphemeRuntime::new(MorphemeNetwork {
            root: 0,
            nodes: vec![],
            messages: Default::default(),
            contacts: Default::default(),
            clips: Default::default(),
        });
        for (stance, pose, code) in [
            (WeaponStance::OneHanded, 5., 3000000),
            (WeaponStance::TwoHandedRight, 5., 3000010),
            (WeaponStance::TwoHandedLeft, 11., 8000010),
        ] {
            l.stance = stance;
            WeaponGraphControlBridge::apply(&mut r, &l);
            for (id, x) in [(55, 3.), (56, 9.), (57, 9.), (58, 15.), (59, pose)] {
                assert_eq!(r.control(id), Some(Value::Float(x)));
            }
            let motion = l.primary().unwrap().motions[usize::from(l.two_handed())][0];
            assert_eq!(motion, code);
            assert!(r.attack(motion).is_none());
            assert_eq!(r.control(28), Some(Value::Float((code / 1000000) as f32)));
            assert_eq!(r.control(29), Some(Value::Float((code % 1000000) as f32)));
        }
    }

    #[test]
    fn cross_class_requires_shared_pose_and_dual_actions() {
        use crate::morpheme_runtime::{MorphemeRuntime, WeaponGraphControlBridge};
        use ds2_formats::morpheme_network::*;
        let mut l = PlayerLoadout::default();
        l.attrs.strength = 99;
        l.attrs.dexterity = 99;
        let mut right = weapon(WeaponClass::StraightSword, 10.);
        let mut left = weapon(WeaponClass::Knife, 10.);
        right.graph.category = 1;
        left.graph.category = 2;
        right.graph.poses[6] = 42;
        left.graph.poses[7] = 42;
        for w in [&mut right, &mut left] {
            w.motions[2][..3].copy_from_slice(&[1, 2, 3]);
        }
        l.right[0] = Some(right);
        l.left[0] = Some(left);
        l.toggle(true);
        assert_eq!(l.stance(), Powerstance);
        let mut runtime = MorphemeRuntime::new(MorphemeNetwork {
            root: 0,
            nodes: vec![],
            clips: Default::default(),
            messages: Default::default(),
            contacts: Default::default(),
        });
        WeaponGraphControlBridge::apply(&mut runtime, &l);
        for cp in [57, 58] {
            assert_eq!(runtime.control(cp), Some(Value::Float(42.)));
        }
        assert_eq!(runtime.control(172), Some(Value::Float(1.)));
        l.left[0].as_mut().unwrap().graph.poses[7] = 43;
        assert!(!l.eligible());
        l.left[0] = Some(left);
        l.right[0].as_mut().unwrap().motions[2][2] = 0;
        assert!(!l.eligible());
    }

    #[test]
    fn cycle_includes_exactly_one_empty_slot_per_hand() {
        let w = Some(weapon(WeaponClass::Knife, 12.));
        for left in [false, true] {
            for (slots, expected) in [
                ([w, None, None], &[1, 0][..]),
                ([w, w, None], &[1, 2, 0]),
                ([w, None, w], &[1, 2, 0]),
                ([w, w, w], &[1, 2, 0]),
                ([None; 3], &[0]),
            ] {
                let mut l = PlayerLoadout::default();
                if left {
                    l.left = slots;
                } else {
                    l.right = slots;
                }
                assert_eq!(l.can_cycle(left), slots[0].is_some());
                for &index in expected.iter().cycle().take(expected.len() * 2) {
                    l.cycle(left);
                    assert_eq!(l.active_slot(left), index);
                    assert_eq!(l.active_slot(!left), 0);
                    let active = if left { l.left[0] } else { l.right[0] };
                    assert_eq!(active.is_some(), slots[index].is_some());
                }
            }
        }
    }

    #[test]
    fn all_slots_have_stable_indices_and_empty_hands_are_safe() {
        let mut l = PlayerLoadout::default();
        for slot in 0..14 {
            let id = slot as u32 + 1;
            let g = match slot {
                0..6 => Gear::Hand(EquippedWeapon {
                    id,
                    ..weapon(WeaponClass::Knife, 12.)
                }),
                6..10 => Gear::Armor((
                    ArmorParamRecord {
                        effect: Default::default(),
                        hide_face: false,
                        hide_hair: false,
                        id,
                        armor_id: id,
                        slot_category: (slot - 5) as u8,
                        reinforce_id: 0,
                        weight: 1.,
                        durability: 1.,
                        poise: 2.,
                    },
                    ArmorReinforceRecord {
                        id,
                        base_physical: [0.; 4],
                        max_physical: [0.; 4],
                        base_elemental: [0.; 4],
                        max_elemental: [0.; 4],
                        max_reinforce_level: 0,
                    },
                )),
                _ => Gear::Ring((
                    RingParamRecord {
                        id,
                        weight: 1.,
                        durability: 1.,
                        repair_cost: 0,
                        item_discovery: 0,
                    },
                    Default::default(),
                )),
            };
            l = l.preview(slot, Some(g));
            assert_eq!(l.equipped(slot).unwrap().id(), g.id());
        }
        for left in [false, true] {
            let i = if left { 3 } else { 0 };
            l = l.preview(i + 1, None);
            l.cycle(left);
            assert_eq!(l.active_slot(left), 1);
            l.cycle(left);
            assert_eq!(l.active_slot(left), 2);
            assert_eq!(l.equipped(i).unwrap().id(), i as u32 + 1);
            l.cycle(left);
            assert_eq!(l.active_slot(left), 0);
        }
        for i in 0..14 {
            l = l.preview(i, None);
            assert!(l.equipped(i).is_none());
        }
        l.cycle(false);
        l.cycle(true);
        assert!(l.primary().is_none() && l.guard().is_none());
        assert_eq!(l.defense_and_load().1.equipped_weight, 0.);
    }
    #[test]
    fn menu_captures_and_previews_before_confirmation() {
        let mut menu = EquipmentMenuState::default();
        let l = PlayerLoadout::default();
        let mut c = InventoryCatalog::default();
        let mut w = weapon(WeaponClass::Greatsword, 30.);
        w.spec.weight = 100.;
        c.0[0].push(InventoryItem {
            gear: Gear::Hand(w),
            name: "test".into(),
            description: String::new(),
            model: 1,
        });
        assert!(!menu.captures());
        menu.input(MenuInput::Toggle, &c, &l);
        menu.input(MenuInput::Confirm, &c, &l);
        assert!(menu.captures());
        let mut input = crate::LocomotionInput {
            attack_pressed: true,
            dodge_pressed: true,
            block: true,
            ..Default::default()
        };
        menu.capture_gameplay(&mut input);
        assert!(!input.attack_pressed && !input.dodge_pressed && !input.block);
        menu.input(MenuInput::Confirm, &c, &l);
        assert_eq!(menu.mode, MenuMode::ItemPicker);
        let preview = l.preview(menu.slot, Some(c.items(0)[0].gear));
        assert!(
            stat_delta(
                l.hand_ar(false) as f32,
                preview.hand_ar(false) as f32,
                false
            ) > 0.
        );
        assert!(
            stat_delta(
                l.defense_and_load().1.load_percent,
                preview.defense_and_load().1.load_percent,
                true
            ) < 0.
        );
        assert_ne!(
            preview.defense_and_load().1.roll_tier,
            l.defense_and_load().1.roll_tier
        );
        assert!(l.primary().is_none());
        let changed = menu.input(MenuInput::Confirm, &c, &l).unwrap();
        assert_eq!(menu.mode, MenuMode::SlotSelect);
        assert!(changed.primary().is_some());
        menu.input(MenuInput::Back, &c, &changed);
        menu.input(MenuInput::Back, &c, &changed);
        assert!(!menu.captures());
    }
    #[test]
    fn hud_anchors_fit() {
        for (w, h) in [(1920, 1080), (2520, 1080), (1024, 768)] {
            let l = HudLayout::new(w, h);
            for [x, y, width, height] in [
                l.rect(14., 17., 392., 68.),
                l.rect(23., l.height - 260., 220., 245.),
                l.rect(l.width - 250., l.height - 72., 217., 42.),
                l.rect((l.width - 1216.) / 2., (l.height - 642.) / 2., 1216., 642.),
            ] {
                assert!(
                    x >= 0.
                        && y >= 0.
                        && width > 0.
                        && height > 0.
                        && x + width <= 1.
                        && y + height <= 1.
                );
            }
        }
    }
    fn trigger(l: &PlayerLoadout, l2: bool) -> crate::PlayerCharacterController {
        let mut p =
            crate::PlayerCharacterController::new(glam::Vec3::Y, 100., l.defense_and_load().1);
        p.grounded = true;
        p.moveset = l.primary().unwrap().moveset(if l.two_handed() {
            l.stance()
        } else {
            OneHanded
        });
        p.left_moveset = l.left_melee().map(|w| w.moveset(OneHanded));
        p.dual_moveset =
            (l.stance() == Powerstance).then(|| l.primary().unwrap().moveset(Powerstance));
        p.parry_spec = l.parry_spec();
        let mut input = crate::LocomotionInput {
            parry_pressed: l2,
            heavy_attack_pressed: !l2,
            ..Default::default()
        };
        l.route_left(&mut input, false);
        p.step_frame(&crate::CollisionWorld::new(), &input);
        p
    }

    #[test]
    fn two_handed_parry_uses_primary_and_commits_through_recovery() {
        use crate::{ActionState, AttackKind, LocomotionInput};
        use WeaponClass::*;
        let world = crate::CollisionWorld::new();
        for (class, clip, startup, active, recovery) in [
            (Knife, 508, 12, 8, 42),
            (StraightSword, 505, 18, 6, 35),
            (Greatsword, 347, 30, 10, 39),
        ] {
            for stance in [TwoHandedRight, TwoHandedLeft] {
                let mut l = PlayerLoadout {
                    stance,
                    ..Default::default()
                };
                l.right[0] = Some(weapon(Shield, 10.));
                l.left[0] = Some(weapon(class, 25.));
                if stance == TwoHandedRight {
                    std::mem::swap(&mut l.right, &mut l.left);
                }
                let heavy = trigger(&l, false);
                assert!(matches!(heavy.playback_state, ActionState::Attack { .. }));
                assert_eq!(heavy.attack_kind, AttackKind::Heavy(0));
                let mut p = trigger(&l, true);
                for frame in 0..startup + active + recovery {
                    if frame > 0 {
                        p.step_frame(
                            &world,
                            &LocomotionInput {
                                move_stick: glam::Vec2::Y,
                                attack_pressed: frame == 50,
                                roll_pressed: frame == 60,
                                ..Default::default()
                            },
                        );
                    }
                    assert_eq!(
                        p.playback_state,
                        ActionState::Parry {
                            frame,
                            weapon_clip: Some(clip),
                            startup,
                            active,
                            recovery,
                        }
                    );
                    assert_eq!(
                        p.playback_state.is_parry_active(),
                        (startup..startup + active).contains(&frame)
                    );
                    assert_eq!(p.active_hands(), [false; 2]);
                    assert_eq!(p.stamina, 80.);
                    assert_eq!(p.stamina_delay_frames, crate::STAMINA_REGEN_DELAY_FRAMES);
                }
                assert!(crate::defense::free(p.state_machine.state()));
            }
        }
    }

    #[test]
    fn left_trigger_preserves_one_hand_dual_and_shield_actions() {
        use crate::{ActionState, AttackKind};
        let mut l = PlayerLoadout::default();
        l.attrs.strength = 20;
        l.attrs.dexterity = 20;
        l.right[0] = Some(weapon(WeaponClass::Knife, 20.));
        l.left[0] = l.right[0];
        for stance in [OneHanded, Powerstance] {
            l.stance = stance;
            let p = trigger(&l, true);
            assert!(matches!(p.playback_state, ActionState::Attack { .. }));
            assert_eq!(p.attack_kind, AttackKind::Heavy(0));
            assert_eq!(
                (p.left_attack, p.dual_attack),
                (stance == OneHanded, stance == Powerstance)
            );
        }
        for model in [1010, 1230] {
            l.left[0] = Some(EquippedWeapon {
                model,
                ..weapon(WeaponClass::Shield, 10.)
            });
            l.stance = OneHanded;
            assert!(matches!(
                trigger(&l, true).playback_state,
                ActionState::Parry {
                    weapon_clip: None,
                    startup: 12,
                    active: 12,
                    ..
                }
            ));
            l.stance = TwoHandedLeft;
            assert_eq!(trigger(&l, true).attack_kind, AttackKind::ShieldBash);
            assert_eq!(trigger(&l, false).attack_kind, AttackKind::Heavy(0));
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
        assert_eq!(load(&l, 68.5), Some(590));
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
    fn greatshield_guards_and_bashes_from_either_hand() {
        use crate::AttackKind;
        for ty in [460, 461, 465, 466] {
            let class = WeaponClass::from_motion(ty, 46_320_010);
            assert_eq!(class, WeaponClass::Greatshield);
            let mut l = PlayerLoadout::default();
            l.left[0] = Some(weapon(class, 10.));
            l.right[0] = Some(weapon(class, 10.));
            assert!(!l.eligible());
            assert_eq!(l.guard_clips(), Some((971, 975)));
            assert!(l.parry_spec().is_none());
            let p = trigger(&l, true);
            assert!(p.left_attack);
            assert_eq!(p.attack_kind, AttackKind::Heavy(0));
            for hold in [false, true] {
                l.toggle(hold);
                assert_eq!(l.stance_clip(), Some(27));
                assert_eq!(l.guard_clips(), Some((951, 957)));
                assert!(l.parry_spec().is_none());
                assert_eq!(trigger(&l, true).attack_kind, AttackKind::ShieldBash);
                l.toggle(false);
            }
        }
    }

    #[test]
    fn right_plate_faces_out_and_keeps_crest_upright() {
        use glam::{Mat4, Vec3};
        let socket = Mat4::from_translation(Vec3::NEG_X * 0.3)
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * Mat4::from_rotation_z(1.1);
        for (ty, motion, sign) in [
            (410, 44_320_010, -1.),
            (430, 45_320_010, -1.),
            (460, 46_320_010, 1.),
        ] {
            assert!(WeaponClass::from_motion(ty, motion).is_shield());
            let handle = Mat4::from_translation(Vec3::Y * 0.03)
                * Mat4::from_rotation_x(0.17)
                * Mat4::from_rotation_z(sign * std::f32::consts::FRAC_PI_2);
            for both in [false, true] {
                let plate = right_shield_transform(socket, handle.inverse(), Some(Vec3::Y), both);
                assert!((plate * handle).w_axis.abs_diff_eq(socket.w_axis, 1e-5));
                assert!(plate.y_axis.truncate().abs_diff_eq(Vec3::Y, 1e-5));
                let face = if both { Vec3::NEG_Z } else { Vec3::NEG_X };
                assert!(plate.transform_vector3(Vec3::NEG_Z).abs_diff_eq(face, 1e-5));
            }
        }
    }

    #[test]
    fn shield_axes_and_guard_tracks_follow_the_equipped_class() {
        use glam::{Mat4, Vec3};
        for (model, one, two) in [
            (1010, (973, 977), (953, 959)),
            (1230, (972, 976), (952, 958)),
        ] {
            let mut l = PlayerLoadout::default();
            let mut shield = weapon(WeaponClass::Shield, 10.);
            shield.model = model;
            l.left[0] = Some(shield);
            let grip = Mat4::from_translation(Vec3::Y * 0.01)
                * Mat4::from_rotation_x(-10f32.to_radians())
                * Mat4::from_rotation_z(-std::f32::consts::FRAC_PI_2);
            for (both, axis) in [(false, Vec3::X), (false, Vec3::NEG_Z), (true, Vec3::NEG_Z)] {
                if both {
                    l.toggle(true);
                }
                assert_eq!(l.guard_clips(), Some(if both { two } else { one }));
                assert!(l.left_melee().is_none());
                let mut input = crate::LocomotionInput {
                    block: true,
                    parry_pressed: true,
                    ..Default::default()
                };
                l.route_left(&mut input, true);
                assert!(input.block);
                assert_eq!(input.parry_pressed, !both);
                assert!(!input.left_pressed);
                let socket = Mat4::from_translation(Vec3::X * 0.3)
                    * Mat4::from_rotation_y(if axis == Vec3::X {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        std::f32::consts::PI
                    })
                    * Mat4::from_rotation_x(0.23)
                    * Mat4::from_rotation_z(1.2);
                let item = shield_transform(socket, grip.inverse(), None, both);
                assert!((item * grip).w_axis.abs_diff_eq(socket.w_axis, 1e-5));
                assert!(item.transform_vector3(Vec3::NEG_Z).abs_diff_eq(axis, 1e-5));
                assert!(item.transform_vector3(Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5));
            }
        }
    }
    #[test]
    fn two_hand_gaits_keep_class_pose() {
        use crate::LocomotionGait::*;
        use glam::Vec2;
        for (class, pose) in [
            (WeaponClass::Knife, 94),
            (WeaponClass::StraightSword, 92),
            (WeaponClass::Greatsword, 91),
            (WeaponClass::Shield, 85),
        ] {
            for left in [true, false] {
                let mut l = PlayerLoadout::default();
                l.right[0] = Some(weapon(class, 10.));
                l.left[0] = l.right[0];
                l.toggle(left);
                for (gait, stick, id) in [
                    (Idle, Vec2::ZERO, 5),
                    (Walk, Vec2::Y, 47),
                    (Jog, Vec2::Y, 46),
                    (Sprint, Vec2::Y, 43),
                    (Strafe, Vec2::X, 54),
                    (Strafe, -Vec2::X * 0.4, 71),
                ] {
                    assert_eq!(l.stance_gait(gait, stick), Some((id, pose)));
                }
            }
        }
    }
    #[test]
    fn switches_commit_once_at_midpoint() {
        use crate::ActionState::*;
        use GearChange::*;
        let mut l = PlayerLoadout::default();
        let knife = weapon(WeaponClass::Knife, 12.);
        l.right = [Some(knife); 3];
        l.left = [Some(weapon(WeaponClass::Shield, 12.)), Some(knife), None];
        l.attrs.strength = 99;
        l.attrs.dexterity = 99;
        let tap = Toggle { hold: false };
        let hold = Toggle { hold: true };
        let mut sm = crate::CharacterStateMachine::new();
        for (change, id, target) in [
            (tap, 116, TwoHandedRight),
            (tap, 29, OneHanded),
            (hold, 117, TwoHandedLeft),
            (tap, 29, OneHanded),
            (Cycle { left: false }, 24, OneHanded),
            (Cycle { left: true }, 117, OneHanded),
            (hold, 101, Powerstance),
            (tap, 29, OneHanded),
        ] {
            sm.transition(l.switch_action(change)).unwrap();
            while let StanceSwitch {
                frame,
                clip,
                duration,
                ..
            } = sm.state()
            {
                assert_eq!(clip, id);
                assert!(sm.transition(l.switch_action(tap)).is_err());
                if frame == duration / 2 {
                    l.apply_change(change);
                }
                sm.tick_frame();
            }
            for _ in 0..80 {
                sm.tick_frame();
                assert_eq!(sm.state(), Idle);
                assert_eq!(l.stance(), target);
            }
        }
    }
    #[test]
    fn equipment_totals_follow_every_slot() {
        let mut l = PlayerLoadout::default();
        let (base, empty) = l.defense_and_load();
        l.right[2] = Some(weapon(WeaponClass::Knife, 14.));
        l.armor[1] = Some((
            ArmorParamRecord {
                effect: Default::default(),
                hide_face: false,
                hide_hair: false,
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
        l.cycle(false);
        let mut boosted = l.armor[1].unwrap();
        boosted.0.effect = RingEffectModifiers {
            hp_bonus_ratio: 0.1,
            stamina_bonus_ratio: 0.2,
            hp_per_second: -2.,
            bonus_poise: 5.,
            stamina_regen_bonus_ratio: 0.2,
            attack: [10., 0., 0., 0., 0.],
            ..Default::default()
        };
        boosted.0.effect.attributes[4] = 3;
        let preview = l.preview(7, Some(Gear::Armor(boosted)));
        assert_eq!(preview.effects().hp_per_second, -2.);
        assert_eq!(preview.effective_attrs().strength, l.attrs.strength + 3);
        assert!(preview.maxima(750, 100.).0 > 750);
        assert!(preview.maxima(750, 100.).1 > 100.);
        assert!(preview.hand_ar(false) > l.hand_ar(false));
        let (buffed, cap) = preview.defense_and_load();
        assert_eq!(cap.max_equip_load, boost.max_equip_load);
        assert!(cap.stamina_regen_per_sec > boost.stamina_regen_per_sec);
        assert_eq!(buffed.max_poise, d.max_poise + 5.);
        l.armor[1] = None;
        assert_eq!(l.defense_and_load().0.max_poise, base.max_poise);
    }
    #[test]
    fn unmeasured_category_clips_allow_followups() {
        for family in 21..=37 {
            let class = WeaponClass::from_motion(140, family * 1_000_000);
            for id in [987, 654] {
                let mut w = weapon(class, 12.);
                w.id = id;
                for stance in [OneHanded, TwoHandedRight, TwoHandedLeft] {
                    let mut moves = w.moveset(stance);
                    for kind in [crate::AttackKind::Light(0), crate::AttackKind::Heavy(0)] {
                        moves.fit_clip(kind, 100, 36);
                        moves.bind_handoffs(kind, None, 100);
                        moves.apply_playback(kind, [0.9, 1.1]);
                        let s = moves.step(kind).unwrap();
                        assert!(
                            s.attack_handoffs
                                .unwrap()
                                .iter()
                                .all(|&t| t >= s.startup + s.active && t < s.duration_frames)
                        );
                    }
                    assert!(moves.r1_chain.len() > 1 && moves.r2_chain.len() > 1);
                }
            }
        }
    }
    #[test]
    fn bare_parts_and_catalog() {
        assert_eq!(PlayerLoadout::default().bare_parts(), [true; 6]);
        for model in [1001, 1002] {
            assert!(!InventoryCatalog::player_armor(
                model,
                Some("internal"),
                false
            ));
        }
        assert!(!InventoryCatalog::player_armor(55, None, true));
        assert!(InventoryCatalog::player_armor(55, Some("test"), true));
    }
    #[test]
    fn pause_hierarchy() {
        let c = InventoryCatalog::default();
        let l = PlayerLoadout::default();
        for (i, mode) in [
            MenuMode::SlotSelect,
            MenuMode::Inventory,
            MenuMode::PlayerStatus,
            MenuMode::Messages,
            MenuMode::Options,
            MenuMode::System,
        ]
        .into_iter()
        .enumerate()
        {
            let mut m = PauseMenuState::default();
            m.input(MenuInput::Toggle, &c, &l);
            assert_eq!(m.mode, MenuMode::TopBar);
            for _ in 0..i {
                m.input(MenuInput::Move(1), &c, &l);
            }
            m.input(MenuInput::Confirm, &c, &l);
            assert_eq!(m.mode, mode);
            assert!(m.captures());
            m.input(MenuInput::Back, &c, &l);
            assert_eq!(m.mode, MenuMode::TopBar);
            m.input(MenuInput::Back, &c, &l);
            assert!(!m.captures());
        }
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
