use super::*;

#[derive(Debug, Clone, Copy)]
#[allow(clippy::large_enum_variant)] // Keep the same Copy semantics as hand slots.
pub enum Gear {
    Hand(EquippedWeapon),
    Armor(ArmorPiece),
    Ring(EquippedRing),
    Belt(BeltItem),
}
impl Gear {
    pub fn id(self) -> u32 {
        match self {
            Self::Hand(w) => w.item_id,
            Self::Armor((a, _)) => a.item_id,
            Self::Ring((r, _)) => r.item_id,
            Self::Belt(b) => b.id,
        }
    }
    pub fn icon_id(self) -> u32 {
        if let Self::Belt(b) = self {
            b.icon_key()
        } else {
            self.id()
        }
    }
    pub fn weight(self) -> f32 {
        match self {
            Self::Hand(w) => w.spec.weight,
            Self::Armor((a, _)) => a.weight,
            Self::Ring((r, _)) => r.weight,
            Self::Belt(_) => 0.,
        }
    }
    pub fn group(self) -> usize {
        match self {
            Self::Hand(_) => 0,
            Self::Armor((a, _)) => a.slot_category as usize,
            Self::Ring(_) => 5,
            Self::Belt(_) => 6,
        }
    }
    pub fn requirements(self) -> (u32, u32) {
        if let Self::Hand(w) = self {
            (w.spec.req_str, w.spec.req_dex)
        } else {
            (0, 0)
        }
    }
}
#[derive(Clone, Debug)]
pub struct InventoryItem {
    pub gear: Gear,
    pub name: String,
    pub description: String,
    pub model: u32,
}
#[derive(Clone, Debug, Default)]
/// Ascending text IDs within hands, four armor categories, rings and belt goods. The second index covers all ItemParam rows.
pub struct InventoryCatalog(
    pub [Vec<InventoryItem>; 7],
    pub std::collections::BTreeMap<u32, InventoryItem>,
);
fn group(slot: usize) -> usize {
    match slot {
        0..6 => 0,
        6..10 => slot - 5,
        14..24 => 6,
        _ => 5,
    }
}
#[derive(Debug)]
pub struct EquipmentChoice<'a> {
    pub item: &'a InventoryItem,
    pub owned: u32,
    pub equipped: u32,
    pub available: u32,
    pub equipped_slots: Vec<usize>,
    pub eligibility: Result<(), EquipError>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EquipRequest {
    pub slot: usize,
    pub item_id: Option<u32>,
}
impl InventoryCatalog {
    pub fn items(&self, slot: usize) -> &[InventoryItem] {
        &self.0[group(slot)]
    }
    pub fn picker(&self, slot: usize, character: &CharacterState) -> Vec<EquipmentChoice<'_>> {
        if slot >= 24 {
            return Vec::new();
        }
        self.items(slot)
            .iter()
            .filter_map(|item| {
                let id = item.gear.id();
                let owned = character.bag().count(id);
                if owned == 0 {
                    return None;
                }
                let equipped_slots = character.equipped_slots(id);
                let equipped = equipped_slots.len() as u32;
                Some(EquipmentChoice {
                    item,
                    owned,
                    equipped,
                    available: owned.saturating_sub(equipped),
                    equipped_slots,
                    eligibility: character.check_slot(slot, item.gear),
                })
            })
            .collect()
    }
    pub fn get(&self, gear: Gear) -> Option<&InventoryItem> {
        let items = self.0.get(gear.group())?;
        let index = items
            .binary_search_by_key(&gear.id(), |i| i.gear.id())
            .ok()?;
        items.get(index)
    }
}
pub struct SpEffectEvaluator;
impl SpEffectEvaluator {
    pub fn evaluate(l: &PlayerLoadout) -> RingEffectModifiers {
        Self::evaluate_with(l, None)
    }
    pub fn evaluate_with(
        l: &PlayerLoadout,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> RingEffectModifiers {
        l.rings
            .iter()
            .flatten()
            .map(|(_, e)| e)
            .chain(l.armor.iter().flatten().map(|(a, _)| &a.effect))
            .copied()
            .chain(active.map(|r| r.combined_modifiers()))
            .fold(RingEffectModifiers::default(), Self::combine)
    }
    pub fn combine(mut out: RingEffectModifiers, e: RingEffectModifiers) -> RingEffectModifiers {
        for (v, b) in out.status_resist.iter_mut().zip(e.status_resist) {
            *v += b;
        }
        if let Some(mult) = e.incoming_damage_mult {
            out.incoming_damage_mult = Some(out.incoming_damage_mult.unwrap_or(1.) * mult);
        }
        for (v, b) in out.attributes.iter_mut().zip(e.attributes) {
            *v = v.saturating_add(b);
        }
        for i in 0..5 {
            out.attack[i] += e.attack[i];
            out.attack_ratio[i] = (1. + out.attack_ratio[i]) * (1. + e.attack_ratio[i]) - 1.;
        }
        for (v, b) in out
            .bonus_elemental_def
            .iter_mut()
            .zip(e.bonus_elemental_def)
        {
            *v += b;
        }
        out.physical_def += e.physical_def;
        out.bonus_poise += e.bonus_poise;
        out.hp_per_second += e.hp_per_second;
        out.recovery_flat += e.recovery_flat;
        out.stamina_regen_bonus_ratio += e.stamina_regen_bonus_ratio;
        for (v, b) in [
            (
                &mut out.outgoing_damage_bonus_ratio,
                e.outgoing_damage_bonus_ratio,
            ),
            (&mut out.hp_bonus_ratio, e.hp_bonus_ratio),
            (&mut out.stamina_bonus_ratio, e.stamina_bonus_ratio),
            (&mut out.equip_load_bonus_ratio, e.equip_load_bonus_ratio),
        ] {
            *v = (1. + *v) * (1. + b) - 1.;
        }
        out
    }
}
impl PlayerLoadout {
    /// Face, scalp, hair, torso, arms and legs, independent of inventory slots.
    pub fn bare_parts(&self) -> [bool; 6] {
        let head = self.armor[0].map(|(a, _)| a);
        let face = head.is_none_or(|a| !a.hide_face);
        let hair = head.is_none_or(|a| !a.hide_hair);
        [
            face,
            face,
            hair,
            self.armor[1].is_none(),
            self.armor[2].is_none(),
            self.armor[3].is_none(),
        ]
    }
    pub fn effects(&self) -> RingEffectModifiers {
        self.effects_with(None)
    }
    pub fn effects_with(
        &self,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> RingEffectModifiers {
        SpEffectEvaluator::evaluate_with(self, active)
    }
    pub fn effective_attrs(&self) -> Attributes {
        self.effective_attrs_with(None)
    }
    pub fn effective_attrs_with(
        &self,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> Attributes {
        let mut a = self.attrs;
        for (v, b) in [
            &mut a.vigor,
            &mut a.endurance,
            &mut a.vitality,
            &mut a.attunement,
            &mut a.strength,
            &mut a.dexterity,
            &mut a.adaptability,
            &mut a.intelligence,
            &mut a.faith,
        ]
        .into_iter()
        .zip(self.effects_with(active).attributes)
        {
            *v = v.saturating_add_signed(b).min(99);
        }
        a
    }
    pub fn rating(&self, w: EquippedWeapon, two: bool) -> AttackRatingBreakdown {
        self.rating_with(w, two, None)
    }
    pub fn rating_with(
        &self,
        w: EquippedWeapon,
        two: bool,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> AttackRatingBreakdown {
        let mut r = w.rating(self.effective_attrs_with(active), two);
        let e = self.effects_with(active);
        for (i, v) in [
            &mut r.physical,
            &mut r.magic,
            &mut r.fire,
            &mut r.lightning,
            &mut r.dark,
        ]
        .into_iter()
        .enumerate()
        {
            *v = (*v * (1. + e.attack_ratio[i]) + e.attack[i]).max(0.)
                * (1. + e.outgoing_damage_bonus_ratio);
        }
        r
    }
    pub fn packet(&self, w: EquippedWeapon, two: bool) -> crate::DamagePacket {
        self.packet_with(w, two, None)
    }
    pub fn packet_with(
        &self,
        w: EquippedWeapon,
        two: bool,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> crate::DamagePacket {
        self.rating_with(w, two, active).to_damage_packet(
            w.spec.physical_type,
            w.spec.poise_damage,
            w.spec.counter_strength,
        )
    }

    pub fn derived_maxima(&self) -> (i32, f32) {
        self.derived_maxima_with(None)
    }
    pub fn derived_maxima_with(
        &self,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> (i32, f32) {
        self.maxima_with(
            DerivedStats::compute_max_hp(&self.attrs) as i32,
            DerivedStats::compute_max_stamina(self.attrs.endurance) as f32,
            active,
        )
    }
    pub fn maxima(&self, base_hp: i32, base_stamina: f32) -> (i32, f32) {
        self.maxima_with(base_hp, base_stamina, None)
    }
    pub fn maxima_with(
        &self,
        base_hp: i32,
        base_stamina: f32,
        active: Option<&crate::sp_effect_runtime::SpEffectRuntime>,
    ) -> (i32, f32) {
        let (mut hp, mut stamina) = (base_hp as f32, base_stamina);
        let a = self.effective_attrs_with(active);
        hp += DerivedStats::compute_max_hp(&a) as f32
            - DerivedStats::compute_max_hp(&self.attrs) as f32;
        stamina += DerivedStats::compute_max_stamina(a.endurance) as f32
            - DerivedStats::compute_max_stamina(self.attrs.endurance) as f32;
        {
            let effect = self.effects_with(active);
            hp *= 1. + effect.hp_bonus_ratio;
            stamina *= 1. + effect.stamina_bonus_ratio;
        }
        ((hp as i32).max(1), stamina.max(1.))
    }
    pub fn equipped(&self, slot: usize) -> Option<Gear> {
        match slot {
            0..6 => {
                let left = slot >= 3;
                let i = (slot % 3 + 3 - self.active_slot(left)) % 3;
                (if left { self.left[i] } else { self.right[i] }).map(Gear::Hand)
            }
            6..10 => self.armor[slot - 6].map(Gear::Armor),
            14..24 => self.belt[slot - 14].map(Gear::Belt),
            10..14 => self.rings[slot - 10].map(Gear::Ring),
            _ => None,
        }
    }
    pub fn preview(&self, slot: usize, item: Option<Gear>) -> Self {
        let mut l = self.clone();
        if slot >= 24 || item.is_some_and(|g| g.group() != group(slot)) {
            return l;
        }
        if slot >= 14 {
            let index = slot - 14;
            let previous = l.active_belt_slot();
            if let Some(Gear::Belt(b)) = item {
                if let Some(k) = l
                    .belt
                    .iter()
                    .position(|s| s.is_some_and(|other| other.id == b.id))
                    && k != index
                {
                    return l;
                }
                l.belt[index] = Some(b)
            } else {
                l.belt[index] = None
            }
            l.active_belt = previous.unwrap_or(index);
            l.active_belt = l.active_belt_slot().unwrap_or_default();
            return l;
        }
        match item {
            Some(Gear::Hand(w)) => *l.hand_slot(slot) = Some(w),
            Some(Gear::Armor(a)) if (6..10).contains(&slot) => l.armor[slot - 6] = Some(a),
            Some(Gear::Ring(r)) if slot >= 10 => l.rings[slot - 10] = Some(r),
            None => match slot {
                0..6 => *l.hand_slot(slot) = None,
                6..10 => l.armor[slot - 6] = None,
                _ => l.rings[slot - 10] = None,
            },
            _ => {}
        }
        l.settle_stance();
        l
    }
    pub fn hand_ar(&self, left: bool) -> u32 {
        let hand = if left { self.left[0] } else { self.right[0] };
        hand.map_or(0, |w| {
            self.rating(
                w,
                self.two_handed() && left == (self.stance() == WeaponStance::TwoHandedLeft),
            )
            .total_display()
        })
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MenuMode {
    #[default]
    Closed,
    TopBar,
    Inventory,
    PlayerStatus,
    Messages,
    Options,
    System,
    SlotSelect,
    ItemPicker,
}
#[derive(Debug, Clone, Copy)]
pub enum MenuInput {
    Toggle,
    Back,
    Move(i32),
    Confirm,
    Remove,
}
#[derive(Default, Debug)]
pub struct PauseMenuState {
    pub tab: usize,
    pub category: usize,
    pub mode: MenuMode,
    pub slot: usize,
    pub cursor: usize,
    pub selected_item: Option<u32>,
}
pub const PAGE: usize = 24;
/// Positive values indicate an upgrade, including decreases in load and weight.
pub fn stat_delta(old: f32, new: f32, lower_is_better: bool) -> f32 {
    if lower_is_better {
        old - new
    } else {
        new - old
    }
}
pub type EquipmentMenuState = PauseMenuState;
impl PauseMenuState {
    pub const TABS: [&'static str; 6] = [
        "Equipment",
        "Inventory",
        "Player Status",
        "Messages",
        "Options",
        "System",
    ];
    pub const GROUPS: [&'static str; 5] = ["Weapons", "Shields", "Armor", "Rings", "Items"];
    pub fn browser<'a>(
        &self,
        c: &'a InventoryCatalog,
        character: &CharacterState,
    ) -> Vec<&'a InventoryItem> {
        let b = character.bag();
        if self.category == 4 {
            return b
                .entries
                .keys()
                .filter(|id| {
                    b.count(**id) > 0
                        && !c.0[..6].iter().flatten().any(|item| item.gear.id() == **id)
                })
                .filter_map(|id| {
                    c.1.get(id)
                        .or_else(|| c.0[6].iter().find(|i| i.gear.id() == *id))
                })
                .collect();
        }
        c.0.iter()
            .flatten()
            .filter(|i| b.count(i.gear.id()) > 0)
            .filter(|i| match i.gear {
                Gear::Hand(w) => self.category == usize::from(w.class.is_shield()),
                Gear::Armor(_) => self.category == 2,
                Gear::Ring(_) => self.category == 3,
                Gear::Belt(_) => self.category == 4,
            })
            .collect()
    }
    pub fn capture_gameplay(&self, input: &mut crate::LocomotionInput) {
        if self.captures() {
            *input = crate::LocomotionInput {
                camera_yaw: input.camera_yaw,
                strafe: input.strafe,
                ..Default::default()
            };
        }
    }
    pub fn captures(&self) -> bool {
        self.mode != MenuMode::Closed
    }
    /// Follow identity across insertions. If a highlighted item vanished, clamp
    /// the cursor but never let that same confirmation select its successor.
    pub fn reconcile(&mut self, c: &InventoryCatalog, character: &CharacterState) -> bool {
        let ids: Vec<u32> = match self.mode {
            MenuMode::ItemPicker => c
                .picker(self.slot, character)
                .iter()
                .map(|i| i.item.gear.id())
                .collect(),
            MenuMode::Inventory => self
                .browser(c, character)
                .iter()
                .map(|i| i.gear.id())
                .collect(),
            _ => {
                self.selected_item = None;
                return false;
            }
        };
        let old = self.selected_item;
        self.cursor = old
            .and_then(|id| ids.iter().position(|&key| key == id))
            .unwrap_or_else(|| self.cursor.min(ids.len().saturating_sub(1)));
        self.selected_item = ids.get(self.cursor).copied();
        old.is_some() && self.selected_item != old
    }
    pub fn input(
        &mut self,
        key: MenuInput,
        c: &InventoryCatalog,
        character: &CharacterState,
    ) -> Option<EquipRequest> {
        use MenuInput::*;
        use MenuMode::*;
        let changed = self.reconcile(c, character);
        let l = character.loadout();
        match (self.mode, key) {
            (Closed, Toggle) => self.mode = TopBar,
            (Closed, _) => {}
            (_, Toggle) | (TopBar, Back) => self.mode = Closed,
            (TopBar, Move(d)) => {
                self.tab = (self.tab as i64 + d.signum() as i64).rem_euclid(6) as usize
            }
            (TopBar, Confirm) => {
                self.cursor = 0;
                self.mode = [
                    SlotSelect,
                    Inventory,
                    PlayerStatus,
                    Messages,
                    Options,
                    System,
                ][self.tab];
            }
            (Inventory, Move(d)) => {
                if d.unsigned_abs() == 1 {
                    self.category =
                        (self.category as i32 + d).rem_euclid(Self::GROUPS.len() as i32) as usize;
                    self.cursor = 0;
                } else {
                    let len = self.browser(c, character).len();
                    let step = if d.unsigned_abs() == PAGE as u32 {
                        d
                    } else {
                        d.signum()
                    };
                    self.cursor = self
                        .cursor
                        .saturating_add_signed(step as isize)
                        .min(len.saturating_sub(1));
                }
            }
            (SlotSelect | Inventory | PlayerStatus | Messages | Options | System, Back) => {
                self.mode = TopBar
            }
            (TopBar | Inventory | PlayerStatus | Messages | Options | System, _) => {}
            (ItemPicker, Back) => self.mode = SlotSelect,
            (SlotSelect, Confirm) => {
                let items = c.picker(self.slot, character);
                self.cursor = items
                    .iter()
                    .position(|i| Some(i.item.gear.id()) == l.equipped(self.slot).map(Gear::id))
                    .unwrap_or(0);
                self.mode = ItemPicker;
            }
            (_, Remove) | (ItemPicker, Confirm) => {
                let item_id = if matches!(key, Remove) {
                    None
                } else {
                    if changed {
                        return None;
                    }
                    Some(self.selected_item?)
                };
                character.preview_equip(c, self.slot, item_id).ok()?;
                self.mode = SlotSelect;
                self.selected_item = None;
                return Some(EquipRequest {
                    slot: self.slot,
                    item_id,
                });
            }
            (_, Move(d)) => {
                let (i, n) = if self.mode == SlotSelect {
                    (&mut self.slot, 24)
                } else {
                    (&mut self.cursor, c.picker(self.slot, character).len())
                };
                *i = i.saturating_add_signed(d as isize).min(n.saturating_sub(1));
            }
        }
        self.selected_item = None;
        self.reconcile(c, character);
        None
    }
}
#[derive(Clone, Copy, Debug)]
pub struct HudLayout {
    pub width: f32,
    pub height: f32,
}
impl HudLayout {
    pub fn new(w: u32, h: u32) -> Self {
        let (w, h) = (w.max(1) as f32, h.max(1) as f32);
        let scale = (w / 1280.).min(h / 720.);
        Self {
            width: w / scale,
            height: h / scale,
        }
    }
    pub fn rect(self, x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
        [
            x / self.width,
            y / self.height,
            w / self.width,
            h / self.height,
        ]
    }
}

#[test]
fn goods_browser_excludes_equipment_even_with_item_metadata() {
    let mut c = InventoryCatalog::default();
    let mut bag = ItemBag::default();
    for id in [71, 72, 73] {
        let item = InventoryItem {
            gear: Gear::Belt(BeltItem {
                id,
                icon_id: id,
                max_num: 1,
                special_reset: false,
            }),
            name: id.to_string(),
            description: String::new(),
            model: 0,
        };
        c.1.insert(id, item);
        if id != 73 {
            bag.add(id, 1, &Default::default());
        }
    }
    c.0[5].push(InventoryItem {
        gear: Gear::Ring((
            RingParamRecord {
                item_id: 71,
                id: 71,
                weight: 0.,
                durability: 1.,
                repair_cost: 0,
                item_discovery: 0,
            },
            Default::default(),
        )),
        ..c.1[&71].clone()
    });
    let menu = PauseMenuState {
        category: 4,
        ..Default::default()
    };
    let goods = menu.browser(&c, &CharacterState::from_start(Default::default(), bag));
    assert_eq!(goods.len(), 1);
    assert_eq!(goods[0].gear.id(), 72);
}

#[derive(Debug, Clone)]
pub struct ArmorSwap(pub [Option<ArmorPiece>; 4]);
impl ArmorSwap {
    pub fn toggle(&mut self, loadout: &mut PlayerLoadout) {
        std::mem::swap(&mut loadout.armor, &mut self.0);
    }
}

impl InventoryCatalog {
    /// Keep asset loading in the caller. A failed piece discards the whole candidate.
    pub fn discover_armor<T>(
        &self,
        mut read: impl FnMut(usize, &InventoryItem) -> Option<T>,
    ) -> Option<(ArmorSwap, Vec<T>)> {
        self.armor_sets().into_iter().find_map(|set| {
            let assets = set
                .iter()
                .enumerate()
                .map(|(i, p)| read(i, self.get(Gear::Armor(*p))?))
                .collect::<Option<Vec<_>>>()?;
            Some((ArmorSwap(set.map(Some)), assets))
        })
    }

    /// Ranked complete sets. The caller verifies availability of the actual assets.
    fn armor_sets(&self) -> Vec<[ArmorPiece; 4]> {
        let mut sets = std::collections::BTreeMap::new();
        for entry in self.0[1..5].iter().flatten() {
            let Gear::Armor(piece) = entry.gear else {
                continue;
            };
            let Some(i) = piece.0.slot_category.checked_sub(1).filter(|&i| i < 4) else {
                continue;
            };
            let slots = sets.entry(entry.model).or_insert([None::<ArmorPiece>; 4]);
            let slot = &mut slots[i as usize];
            if slot.is_none_or(|p| p.0.weight < piece.0.weight) {
                *slot = Some(piece);
            }
        }
        let mut complete: Vec<_> = sets
            .into_values()
            .filter_map(|slots| match slots {
                [Some(a), Some(b), Some(c), Some(d)] => Some([a, b, c, d]),
                _ => None,
            })
            .collect();
        let weight = |set: &[ArmorPiece; 4]| set.iter().map(|p| p.0.weight).sum::<f32>();
        complete.sort_by(|a, b| weight(b).total_cmp(&weight(a)));
        complete
    }
    pub fn load_ring(&self, l: &PlayerLoadout) -> Option<EquippedRing> {
        let mut test = l.clone();
        test.rings = [None; 4];
        let mut best = test.defense_and_load().1.max_equip_load;
        let mut selected = None;
        for entry in &self.0[5] {
            let Gear::Ring(ring) = entry.gear else {
                continue;
            };
            if l.rings
                .iter()
                .flatten()
                .any(|r| r.0.item_id == ring.0.item_id)
            {
                continue;
            }
            test.rings[0] = Some(ring);
            let capacity = test.defense_and_load().1.max_equip_load;
            if capacity.is_finite() && capacity > best {
                best = capacity;
                selected = Some(ring);
            }
        }
        selected
    }
}
