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
    Other(u32),
    Shield,
}

#[derive(Debug, Clone, Copy)]
pub struct EquippedWeapon {
    /// Independent off-hand and support motions with their authored rates.
    pub extra: crate::morpheme_runtime::ExtraMotions,
    pub graph: ds2_formats::morpheme_network::WeaponGraphParams,
    pub item_id: u32,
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
        matches!(self, Self::Shield)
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
        // Contact timing is fitted to the bound clip and its TimeAct handoffs.
        let delay = index as u32 * 2;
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
#[derive(Clone, Debug)]
pub struct PlayerLoadout {
    pub attrs: Attributes,
    /// Authored starting level plus purchased points, independent of stat bonuses.
    pub level: u32,
    strike_motions: Option<std::sync::Arc<std::collections::HashSet<u32>>>,
    pub palm_sockets: [Option<i16>; 2],
    pub right: [Option<EquippedWeapon>; 3],
    pub left: [Option<EquippedWeapon>; 3],
    /// Head, chest, hands and legs, in retail slot order.
    pub armor: [Option<ArmorPiece>; 4],
    pub rings: [Option<EquippedRing>; 4],
    unarmed: EquippedWeapon,
    stance: WeaponStance,
    active: [usize; 2],
    pub spell: Option<u32>,
    pub belt: [Option<BeltItem>; 10],
    pub(super) active_belt: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeltItem {
    pub id: u32,
    pub icon_id: u32,
    pub max_num: u16,
    pub special_reset: bool,
}
impl BeltItem {
    pub fn icon_key(self) -> u32 {
        if self.icon_id > 4 {
            self.icon_id
        } else {
            self.id
        }
    }
}
impl PlayerLoadout {
    pub fn active_belt_slot(&self) -> Option<usize> {
        (0..self.belt.len())
            .map(|n| (self.active_belt + n) % self.belt.len())
            .find(|&i| self.belt[i].is_some())
    }
    pub fn active_belt_item(&self) -> Option<BeltItem> {
        self.belt[self.active_belt_slot()?]
    }
    pub fn cycle_belt(&mut self) -> bool {
        let Some(current) = self.active_belt_slot() else {
            return false;
        };
        self.active_belt = (current + 1) % self.belt.len();
        self.active_belt = self.active_belt_slot().unwrap_or(current);
        self.active_belt != current
    }
    pub fn sync_belt_with_bag(&mut self, bag: &ItemBag) {
        for slot in &mut self.belt {
            if slot.is_some_and(|b| bag.count(b.id) == 0) {
                *slot = None
            }
        }
        self.active_belt = self.active_belt_slot().unwrap_or_default();
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GearChange {
    Cycle { left: bool },
    Toggle { hold: bool },
}

impl PlayerLoadout {
    pub fn new(attrs: Attributes, unarmed: EquippedWeapon) -> Self {
        Self {
            attrs,
            level: attrs.soul_level(),
            strike_motions: None,
            palm_sockets: [None; 2],
            unarmed,
            right: [None; 3],
            left: [None; 3],
            armor: [None; 4],
            rings: [None; 4],
            stance: WeaponStance::OneHanded,
            active: [0; 2],
            spell: None,
            belt: [None; 10],
            active_belt: 0,
        }
    }
    pub fn unarmed(&self) -> EquippedWeapon {
        self.unarmed
    }
    pub fn combat_primary(&self) -> EquippedWeapon {
        self.primary().unwrap_or_else(|| self.unarmed())
    }

    pub fn combat_left(&self) -> EquippedWeapon {
        self.left[0].unwrap_or_else(|| self.unarmed())
    }

    /// Map the available palm dummies into AttackCtrl channel order.
    pub fn fist_sockets(&self) -> [Option<i16>; 2] {
        use WeaponStance::*;
        let [r, l] = self.palm_sockets;
        match self.stance() {
            Powerstance if self.primary().is_none() => [l, r],
            TwoHandedLeft => [l.filter(|_| self.left[0].is_none()), None],
            TwoHandedRight => [r.filter(|_| self.right[0].is_none()), None],
            _ => [
                r.filter(|_| self.right[0].is_none()),
                l.filter(|_| self.left[0].is_none()),
            ],
        }
    }

    pub fn apply_change(&mut self, change: GearChange) {
        match change {
            GearChange::Cycle { left } => self.cycle(left),
            GearChange::Toggle { hold } => self.toggle(hold),
        }
    }

    /// Synthetic clock for headless controller tests without a NetworkDef.
    #[cfg(test)]
    pub(crate) fn switch_action(&self, change: GearChange) -> crate::ActionState {
        crate::ActionState::StanceSwitch {
            frame: 0,
            clip: 0,
            duration: 30,
            change,
        }
    }

    /// Re-evaluate remaining bands each time so equipment changes are reflected.
    pub(super) fn cycle_test_vitality(&mut self, cycle: &mut Option<(u32, usize)>) {
        use crate::RollTier;
        let (original, next) = cycle.take().unwrap_or((self.attrs.vitality, 0));
        let mut probe = self.clone();
        for band in next..3 {
            if let Some(v) = (1..=99).find(|&v| {
                probe.attrs.vitality = v;
                let tier = probe.defense_and_load().1.roll_tier;
                match band {
                    0 => tier.overloaded(),
                    1 => tier == RollTier::Fat,
                    _ => tier == RollTier::Fast,
                }
            }) && v != self.attrs.vitality
            {
                *cycle = Some((original, band + 1));
                self.attrs.vitality = v;
                return;
            }
        }
        self.attrs.vitality = original;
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

    pub fn left_melee(&self) -> Option<EquippedWeapon> {
        (self.stance() == WeaponStance::OneHanded).then(|| self.combat_left())
    }
    /// Nonempty PARAM motion banks can include guard and utility actions.
    /// Index authored hit windows once when the player TimeAct bank is bound.
    pub fn bind_strike_motions(&mut self, timelines: &crate::timeact::Timelines) {
        self.strike_motions = Some(std::sync::Arc::new(
            timelines
                .values()
                .filter(|t| !t.hits.is_empty())
                .map(|t| t.id)
                .collect(),
        ));
        self.settle_stance();
    }
    pub fn eligible(&self) -> bool {
        let (Some(r), Some(l)) = (self.right[0], self.left[0]) else {
            return self.right[0].is_none() && self.left[0].is_none();
        };
        if let Some(strikes) = &self.strike_motions
            && (!strikes.contains(&r.motions[0][0]) || !strikes.contains(&l.extra.left[0].0))
        {
            return false;
        }
        if self.powerstance_shortfall() != (0, 0) {
            return false;
        }
        // The two hand-specific switches must agree on the pose family.
        // Both action categories must supply dual light and heavy motions.
        let right = r.graph.poses[6];
        let left = l.graph.poses[7];
        (r.graph.weapon_type == l.graph.weapon_type && r.graph.category == l.graph.category
            || (right != 0 && right == left))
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
    pub fn defense_and_load(&self) -> (DefenseProfile, EquipLoadState) {
        self.defense_and_load_with(None)
    }
    pub fn defense_and_load_with(
        &self,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> (DefenseProfile, EquipLoadState) {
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
        defense_from_effects(
            &self.effective_attrs_with(active),
            weight,
            &armor,
            &rings,
            self.effects_with(active),
        )
    }
}

/// Express a right-authored grip in the opposite socket's bind basis.
/// Reflect both character and model X so the result remains a proper rotation.
/// The two palms have independent offsets. Seat the handle at the actual socket.
pub fn mirrored_grip(
    right: glam::Mat4,
    left: glam::Mat4,
    inverse_handle: glam::Mat4,
) -> glam::Mat4 {
    use glam::{Mat4, Vec3, Vec4};
    let reflect = Mat4::from_scale(Vec3::new(-1., 1., 1.));
    let mut grip = left.inverse() * reflect * right * inverse_handle * reflect;
    grip.w_axis = Vec4::W;
    grip * Mat4::from_translation(-inverse_handle.inverse().w_axis.truncate())
}

#[cfg(test)]
impl Default for PlayerLoadout {
    fn default() -> Self {
        crate::test_loadout::loadout()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WeaponStance::*;
    fn weapon(class: WeaponClass, stamina: f32) -> EquippedWeapon {
        EquippedWeapon {
            extra: Default::default(),
            graph: ds2_formats::morpheme_network::WeaponGraphParams {
                weapon_type: match class {
                    WeaponClass::Other(n) => n,
                    WeaponClass::Shield => 991,
                },
                ..Default::default()
            },
            id: 1,
            item_id: 1,
            name: "test",
            model: 1,
            class,
            guard: ShieldSpec::default(),
            stamina,
            costs: [[1.; 10]; 3],
            speeds: [[[1.; 2]; 7]; 3],
            motions: if class.is_shield() {
                [[71; 7], [71; 7], [0; 7]]
            } else {
                [[71; 7]; 3]
            },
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

    fn control_nodes() -> Vec<ds2_formats::morpheme_network::NodeDef> {
        use ds2_formats::morpheme_network::*;
        [
            (28, "AttackID_Category"),
            (29, "AttackID_Number"),
            (55, "AttackStance_R"),
            (56, "AttackStance_L"),
            (57, "AttackStance_R_2Weapon"),
            (58, "AttackStance_L_2Weapon"),
            (59, "AttackStance_LR"),
            (60, "TwoHandStance"),
            (172, "TwoWeaponStance"),
        ]
        .into_iter()
        .map(|(id, name)| NodeDef {
            id,
            name: format!("ControlParameters|{name}"),
            type_id: 0,
            flags: 0,
            parent: 0,
            children: vec![],
            inputs: vec![],
            kind: Kind::Control(Value::Float(0.)),
        })
        .collect()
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
            let mut w = weapon(WeaponClass::Other(617), 1.);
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
            nodes: control_nodes(),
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
        let mut right = weapon(WeaponClass::Other(723), 10.);
        let mut left = weapon(WeaponClass::Other(617), 10.);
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
            nodes: control_nodes(),
            clips: Default::default(),
            messages: Default::default(),
            contacts: Default::default(),
        });
        WeaponGraphControlBridge::apply(&mut runtime, &l);
        for cp in [57, 58] {
            assert_eq!(runtime.control(cp), Some(Value::Float(42.)));
        }
        assert_eq!(runtime.control(172), Some(Value::Float(2.)));
        l.left[0].as_mut().unwrap().graph.poses[7] = 43;
        assert!(!l.eligible());
        l.left[0] = Some(left);
        l.right[0].as_mut().unwrap().motions[2][2] = 0;
        assert!(!l.eligible());
    }

    #[test]
    fn cycle_includes_exactly_one_empty_slot_per_hand() {
        let w = Some(weapon(WeaponClass::Other(617), 12.));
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
        let mut c = CharacterState::from_start(Default::default(), Default::default());
        let mut catalog = InventoryCatalog::default();
        for slot in 0..24 {
            let id = slot as u32 + 1;
            let g = match slot {
                0..6 => Gear::Hand(EquippedWeapon {
                    id,
                    item_id: id,
                    ..weapon(WeaponClass::Other(617), 12.)
                }),
                6..10 => Gear::Armor((
                    ArmorParamRecord {
                        item_id: id,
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
                14..24 => Gear::Belt(BeltItem {
                    id,
                    icon_id: 0,
                    max_num: 9,
                    special_reset: false,
                }),
                _ => Gear::Ring((
                    RingParamRecord {
                        item_id: id,
                        id,
                        weight: 1.,
                        durability: 1.,
                        repair_cost: 0,
                        item_discovery: 0,
                    },
                    Default::default(),
                )),
            };
            catalog.0[g.group()].push(InventoryItem {
                gear: g,
                name: String::new(),
                description: String::new(),
                model: 0,
            });
            c.acquire(id, 1, &Default::default());
            c.equip(&catalog, slot, Some(id)).unwrap();
            assert_eq!(c.loadout().equipped(slot).unwrap().id(), g.id());
        }
        for left in [false, true] {
            let i = if left { 3 } else { 0 };
            c.equip(&catalog, i + 1, None).unwrap();
            c.apply_change(GearChange::Cycle { left });
            assert_eq!(c.loadout().active_slot(left), 1);
            c.apply_change(GearChange::Cycle { left });
            assert_eq!(c.loadout().active_slot(left), 2);
            assert_eq!(c.loadout().equipped(i).unwrap().id(), i as u32 + 1);
            c.apply_change(GearChange::Cycle { left });
            assert_eq!(c.loadout().active_slot(left), 0);
        }
        for i in 0..24 {
            c.equip(&catalog, i, None).unwrap();
            assert!(c.loadout().equipped(i).is_none());
        }
        c.apply_change(GearChange::Cycle { left: false });
        c.apply_change(GearChange::Cycle { left: true });
        assert!(c.loadout().primary().is_none() && c.loadout().left[0].is_none());
        assert_eq!(c.loadout().defense_and_load().1.equipped_weight, 0.);
    }
    #[test]
    fn belt_picker_rejects_duplicate_cycle_and_remove() {
        let mut c = InventoryCatalog::default();
        let mut bag = ItemBag::default();
        for id in [77, 88, 99] {
            let gear = Gear::Belt(BeltItem {
                id,
                icon_id: 0,
                max_num: 2,
                special_reset: false,
            });
            c.0[6].push(InventoryItem {
                gear,
                name: id.to_string(),
                description: String::new(),
                model: 0,
            });
            if id != 77 {
                bag.add(id, 1, &Default::default());
            }
        }
        let mut m = PauseMenuState {
            mode: MenuMode::SlotSelect,
            slot: 23,
            ..Default::default()
        };
        let mut owner = CharacterState::from_start(Default::default(), bag);
        m.input(MenuInput::Confirm, &c, &owner);
        let request = m.input(MenuInput::Confirm, &c, &owner).unwrap();
        owner.equip(&c, request.slot, request.item_id).unwrap();
        assert_eq!(owner.loadout().active_belt_item().unwrap().id, 88);
        owner.equip(&c, 14, Some(99)).unwrap();
        assert_eq!(
            owner.equip(&c, 14, Some(88)),
            Err(EquipError::DuplicateBeltItem)
        );
        owner.equip(&c, 14, None).unwrap();
        owner.equip(&c, 23, Some(99)).unwrap();
        owner.equip(&c, 14, Some(88)).unwrap();

        assert_eq!(owner.loadout().equipped(23).unwrap().id(), 99);
        assert!(owner.cycle_belt());
        assert_eq!(owner.loadout().active_belt_slot(), Some(0));
        owner.remove(88, 2);
        assert_eq!(owner.loadout().active_belt_slot(), Some(9));
        assert!(!owner.cycle_belt());
        m.category = 4;
        assert_eq!(m.browser(&c, &owner).len(), 1);
    }
    #[test]
    fn menu_captures_and_previews_before_confirmation() {
        let mut menu = EquipmentMenuState::default();
        let l = PlayerLoadout::default();
        let mut c = InventoryCatalog::default();
        let mut w = weapon(WeaponClass::Other(822), 30.);
        w.spec.weight = 100.;
        c.0[0].push(InventoryItem {
            gear: Gear::Hand(w),
            name: "test".into(),
            description: String::new(),
            model: 1,
        });
        let mut owner = CharacterState::from_start(l, Default::default());
        owner.acquire(w.item_id, 1, &Default::default());
        let l = owner.loadout();
        assert!(!menu.captures());
        menu.input(MenuInput::Toggle, &c, &owner);
        menu.input(MenuInput::Confirm, &c, &owner);
        assert!(menu.captures());
        let mut input = crate::LocomotionInput {
            attack_pressed: true,
            dodge_pressed: true,
            block: true,
            ..Default::default()
        };
        menu.capture_gameplay(&mut input);
        assert!(!input.attack_pressed && !input.dodge_pressed && !input.block);
        menu.input(MenuInput::Confirm, &c, &owner);
        assert_eq!(menu.mode, MenuMode::ItemPicker);
        let preview = owner.preview_equip(&c, menu.slot, Some(w.item_id)).unwrap();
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
        let changed = menu.input(MenuInput::Confirm, &c, &owner).unwrap();
        assert_eq!(menu.mode, MenuMode::SlotSelect);
        owner.equip(&c, changed.slot, changed.item_id).unwrap();
        assert!(owner.loadout().primary().is_some());
        menu.input(MenuInput::Back, &c, &owner);
        menu.input(MenuInput::Back, &c, &owner);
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
    use crate::morpheme_runtime::{ActionKind::*, HandButton::*};
    fn trigger(
        l: &PlayerLoadout,
        button: crate::morpheme_runtime::HandButton,
        parry: Option<ShieldSpec>,
    ) -> crate::PlayerCharacterController {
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
        p.parry_spec = parry;
        p.moveset.shield_bash = p.moveset.r2_chain.first().copied();
        let mut input = crate::LocomotionInput::default();
        button.apply(
            l.stance(),
            if parry.is_some() { Parry } else { Attack },
            &mut input,
        );
        p.step_frame(&crate::CollisionWorld::new(), &input);
        p
    }

    #[test]
    fn two_handed_parry_uses_primary_and_commits_through_recovery() {
        use crate::{ActionState, AttackKind, LocomotionInput};
        use WeaponClass::*;
        let world = crate::CollisionWorld::new();
        for (class, clip, startup, active, recovery) in [
            (Other(617), 508, 12, 8, 42),
            (Other(723), 505, 18, 6, 35),
            (Other(822), 347, 30, 10, 39),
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
                let heavy = trigger(&l, if stance == TwoHandedRight { R2 } else { L2 }, None);
                assert!(matches!(heavy.playback_state, ActionState::Attack { .. }));
                assert_eq!(heavy.attack_kind, AttackKind::Heavy(0));
                let mut p = trigger(
                    &l,
                    if stance == TwoHandedRight { L2 } else { R2 },
                    Some(ShieldSpec {
                        weapon_parry_clip: Some(clip),
                        startup,
                        active,
                        recovery,
                        ..l.combat_primary().guard
                    }),
                );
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
        l.right[0] = Some(weapon(WeaponClass::Other(617), 20.));
        l.left[0] = l.right[0];
        for stance in [OneHanded, Powerstance] {
            l.stance = stance;
            let p = trigger(&l, L2, None);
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
                trigger(&l, L2, Some(l.combat_left().guard)).playback_state,
                ActionState::Parry {
                    weapon_clip: None,
                    startup: 12,
                    active: 12,
                    ..
                }
            ));
            l.stance = TwoHandedLeft;
            assert_eq!(
                trigger(&l, if l.stance() == TwoHandedLeft { R2 } else { L2 }, None).attack_kind,
                AttackKind::ShieldBash
            );
            assert_eq!(trigger(&l, L2, None).attack_kind, AttackKind::Heavy(0));
        }
    }

    #[test]
    fn stance_requirements_and_swaps() {
        let mut l = PlayerLoadout::default();
        let sword = weapon(WeaponClass::Other(723), 21.);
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
        l.left[1] = Some(weapon(WeaponClass::Shield, 15.));
        l.cycle(true);
        assert_eq!(l.stance(), OneHanded);
        assert!(!l.eligible());
        l.toggle(true);
        assert_eq!(l.stance(), TwoHandedLeft);
        assert!(l.two_handed());
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
        assert!(!l.two_handed());
        l.toggle(false);
        assert!(l.two_handed());
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
        l.left[0] = Some(sword);
        l.toggle(true);
        assert_eq!(l.stance(), Powerstance);
        l.toggle(false);
        assert_eq!(l.stance(), OneHanded);
    }
    #[test]
    fn synthetic_dual_weapons_and_attainable_load_bands() {
        let mut l = PlayerLoadout::default();
        l.attrs.strength = 20;
        l.attrs.dexterity = 15;
        l.attrs.vitality = 22;
        let dagger = weapon(WeaponClass::Other(617), 12.);
        l.right[0] = Some(dagger);
        l.left[0] = Some(dagger);
        assert!(l.eligible());
        l.toggle(false);
        assert!(l.two_handed());
        l.toggle(true);
        assert_eq!(l.stance(), Powerstance);
        l.right[0].as_mut().unwrap().spec.weight = 65.5;
        assert_eq!(l.defense_and_load().1.roll_tier, crate::RollTier::Fat);
        let mut bag = ItemBag::default();
        bag.add(dagger.item_id, 2, &Default::default());
        let mut c = CharacterState::from_owned(l, bag, Default::default())
            .unwrap()
            .with_dev_tools(DevTools::Enabled);
        c.cycle_test_vitality();
        assert!(c.loadout().defense_and_load().1.roll_tier.overloaded());
        c.cycle_test_vitality();
        assert_eq!(
            c.loadout().defense_and_load().1.roll_tier,
            crate::RollTier::Fat
        );
        c.cycle_test_vitality();
        assert_eq!(
            c.loadout().defense_and_load().1.roll_tier,
            crate::RollTier::Fast
        );
        c.cycle_test_vitality();
        assert_eq!(c.loadout().attrs.vitality, 22);
    }

    #[test]
    fn greatshield_guards_and_bashes_from_either_hand() {
        use crate::AttackKind;
        {
            let class = WeaponClass::Shield;
            let mut l = PlayerLoadout::default();
            l.left[0] = Some(weapon(class, 10.));
            l.right[0] = Some(weapon(class, 10.));
            assert!(!l.eligible());
            let p = trigger(&l, L2, None);
            assert!(p.left_attack);
            assert_eq!(p.attack_kind, AttackKind::Heavy(0));
            for hold in [false, true] {
                l.toggle(hold);
                assert!(l.two_handed());
                assert_eq!(
                    trigger(&l, if l.stance() == TwoHandedLeft { R2 } else { L2 }, None)
                        .attack_kind,
                    AttackKind::ShieldBash
                );
                l.toggle(false);
            }
        }
    }

    #[test]
    fn mirrored_sockets_propagate_pitch_and_roll_without_moving_the_grip() {
        use glam::{Mat4, Vec3};
        let reflect = Mat4::from_scale(Vec3::new(-1., 1., 1.));
        let right = Mat4::from_translation(Vec3::NEG_X) * Mat4::from_rotation_z(0.6);
        let left = Mat4::from_translation(Vec3::X) * Mat4::from_rotation_y(1.2);
        let handle = Mat4::from_translation(Vec3::Y * 0.03) * Mat4::from_rotation_x(0.17);
        let grip = mirrored_grip(right, left, handle.inverse());
        let mut rig = ds2_formats::MorphemeRig::from_bone_names(
            ["R_Hand", "R_Weapon", "L_Hand", "L_Weapon"]
                .map(String::from)
                .into(),
        );
        rig.parent_indices = vec![-1, 0, -1, 2];
        let mut pose = vec![ds2_formats::morpheme::LocalPose::at(Vec3::ZERO); 4];
        for angle in [0., 0.3, -0.7] {
            pose[0].rotation = glam::Quat::from_rotation_x(angle);
            pose[1].rotation = glam::Quat::from_rotation_z(angle);
            pose[2].rotation = pose[0].rotation;
            pose[3].rotation = glam::Quat::from_rotation_z(-angle);
            let world = rig.world(&pose).unwrap();
            let motion = Mat4::from_rotation_x(angle) * Mat4::from_rotation_z(angle);
            let r = world[1] * right * handle.inverse();
            assert!(r.abs_diff_eq(motion * right * handle.inverse(), 1e-5));
            let socket = world[3] * left;
            let l = socket * grip;
            assert!((l * handle).w_axis.abs_diff_eq(socket.w_axis, 1e-5));
            assert!((l.determinant() - 1.).abs() < 1e-5);
            for axis in [Vec3::NEG_Z, Vec3::Y] {
                assert!(
                    l.transform_vector3(axis)
                        .abs_diff_eq((reflect * r).transform_vector3(axis), 1e-5)
                );
            }
        }
    }

    #[test]
    fn two_hand_controls_keep_the_selected_side() {
        use crate::morpheme_runtime::WeaponGraphControlBridge;
        use ds2_formats::morpheme_network::Value;
        for left in [true, false] {
            let mut l = PlayerLoadout::default();
            let mut w = weapon(WeaponClass::Shield, 10.);
            w.graph.poses[2] = 12;
            w.graph.poses[3] = 13;
            l.right[0] = Some(w);
            l.left[0] = Some(w);
            l.toggle(left);
            let mut r = crate::morpheme_runtime::MorphemeRuntime::new(
                ds2_formats::morpheme_network::MorphemeNetwork {
                    root: 0,
                    nodes: control_nodes(),
                    clips: Default::default(),
                    messages: Default::default(),
                    contacts: Default::default(),
                },
            );
            WeaponGraphControlBridge::apply(&mut r, &l);
            assert_eq!(
                r.control(60),
                Some(Value::Float(if left { -1. } else { 1. }))
            );
            assert_eq!(
                r.control(59),
                Some(Value::Float(if left { 13. } else { 12. }))
            );
        }
    }
    #[test]
    fn switches_commit_once_at_midpoint() {
        use crate::ActionState::*;
        use GearChange::*;
        let mut l = PlayerLoadout::default();
        let knife = weapon(WeaponClass::Other(617), 12.);
        l.right = [Some(knife); 3];
        l.left = [Some(weapon(WeaponClass::Shield, 12.)), Some(knife), None];
        l.attrs.strength = 99;
        l.attrs.dexterity = 99;
        let tap = Toggle { hold: false };
        let hold = Toggle { hold: true };
        let mut sm = crate::CharacterStateMachine::new();
        for (change, target) in [
            (tap, TwoHandedRight),
            (tap, OneHanded),
            (hold, TwoHandedLeft),
            (tap, OneHanded),
            (Cycle { left: false }, OneHanded),
            (Cycle { left: true }, OneHanded),
            (hold, Powerstance),
            (tap, OneHanded),
        ] {
            sm.transition(l.switch_action(change)).unwrap();
            while let StanceSwitch {
                frame, duration, ..
            } = sm.state()
            {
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
        l.right[2] = Some(weapon(WeaponClass::Other(617), 14.));
        l.armor[1] = Some((
            ArmorParamRecord {
                item_id: 1,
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
                item_id: 1,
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
            let class = WeaponClass::Other(family);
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
        let mut item = ItemParamRecord {
            armor_param_id: 57,
            flags: [0, 0, 4, 0],
            ..Default::default()
        };
        assert!(item.internal_armor());
        item.sort_id = 3;
        assert!(!item.internal_armor());
    }
    #[test]
    fn pause_hierarchy() {
        let c = InventoryCatalog::default();
        let l = CharacterState::from_start(Default::default(), Default::default());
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
    fn costs_follow_stance_and_contact_windows_follow_bound_clips() {
        let [a, b, c] = [
            (WeaponClass::Other(617), 14.4),
            (WeaponClass::Other(723), 21.),
            (WeaponClass::Other(822), 30.3),
        ]
        .map(|(class, cost)| weapon(class, cost).moveset(OneHanded).r1_chain[0]);
        assert_eq!([a.startup, b.startup], [c.startup; 2]);
        let windows = [(617, 19), (723, 30), (822, 42)].map(|(category, peak)| {
            let mut moves = weapon(WeaponClass::Other(category), 12.).moveset(OneHanded);
            moves.fit_clip(crate::AttackKind::Light(0), 110, peak);
            moves.r1_chain[0].startup
        });
        assert!(windows[0] < windows[1] && windows[1] < windows[2]);
        assert!(a.stamina_cost < b.stamina_cost && b.stamina_cost < c.stamina_cost);
        let mut w = weapon(WeaponClass::Other(617), 12.);
        w.costs[2][0] = 1.5;
        assert_eq!(w.moveset(Powerstance).r1_chain[0].stamina_cost, 18.);
    }
}
