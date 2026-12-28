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
            Self::Hand(w) => w.id,
            Self::Armor((a, _)) => a.id + 10_000_000,
            Self::Ring((r, _)) => r.id,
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
impl InventoryCatalog {
    pub fn player_armor(model: u32, name: Option<&str>, localized: bool) -> bool {
        !matches!(model, 1001 | 1002) && (!localized || name.is_some_and(|s| !s.trim().is_empty()))
    }
    pub fn items(&self, slot: usize) -> &[InventoryItem] {
        &self.0[group(slot)]
    }
    pub fn picker(&self, slot: usize, bag: Option<&ItemBag>) -> Vec<&InventoryItem> {
        self.items(slot)
            .iter()
            .filter(|i| slot < 14 || bag.is_none_or(|b| b.count(i.gear.id()) > 0))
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
        let mut out = RingEffectModifiers::default();
        for e in l
            .rings
            .iter()
            .flatten()
            .map(|(_, e)| e)
            .chain(l.armor.iter().flatten().map(|(a, _)| &a.effect))
        {
            for (v, b) in out.attributes.iter_mut().zip(e.attributes) {
                *v += b;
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
                (&mut out.hp_bonus_ratio, e.hp_bonus_ratio),
                (&mut out.stamina_bonus_ratio, e.stamina_bonus_ratio),
                (&mut out.equip_load_bonus_ratio, e.equip_load_bonus_ratio),
            ] {
                *v = (1. + *v) * (1. + b) - 1.;
            }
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
        SpEffectEvaluator::evaluate(self)
    }
    pub fn effective_attrs(&self) -> Attributes {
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
        .zip(self.effects().attributes)
        {
            *v = v.saturating_add_signed(b).min(99);
        }
        a
    }
    pub fn rating(&self, w: EquippedWeapon, two: bool) -> AttackRatingBreakdown {
        let mut r = w.rating(self.effective_attrs(), two);
        let e = self.effects();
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
            *v = (*v * (1. + e.attack_ratio[i]) + e.attack[i]).max(0.);
        }
        r
    }
    pub fn packet(&self, w: EquippedWeapon, two: bool) -> crate::DamagePacket {
        self.rating(w, two).to_damage_packet(
            w.spec.physical_type,
            w.spec.poise_damage,
            w.spec.counter_strength,
        )
    }

    pub fn maxima(&self, base_hp: i32, base_stamina: f32) -> (i32, f32) {
        let (mut hp, mut stamina) = (base_hp as f32, base_stamina);
        let a = self.effective_attrs();
        hp += DerivedStats::compute_max_hp(&a) as f32
            - DerivedStats::compute_max_hp(&self.attrs) as f32;
        stamina += DerivedStats::compute_max_stamina(a.endurance) as f32
            - DerivedStats::compute_max_stamina(self.attrs.endurance) as f32;
        {
            let effect = self.effects();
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
                {
                    l.belt[k] = l.belt[index];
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
    pub fn browser<'a>(&self, c: &'a InventoryCatalog) -> Vec<&'a InventoryItem> {
        self.browser_with_bag(c, None)
    }
    pub fn browser_with_bag<'a>(
        &self,
        c: &'a InventoryCatalog,
        bag: Option<&ItemBag>,
    ) -> Vec<&'a InventoryItem> {
        if self.category == 4
            && let Some(b) = bag
        {
            return b
                .entries
                .keys()
                .filter_map(|id| {
                    c.1.get(id)
                        .or_else(|| c.0[6].iter().find(|i| i.gear.id() == *id))
                })
                .collect();
        }
        c.0.iter()
            .flatten()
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
    pub fn input(
        &mut self,
        key: MenuInput,
        c: &InventoryCatalog,
        l: &PlayerLoadout,
    ) -> Option<PlayerLoadout> {
        self.input_with_bag(key, c, None, l)
    }
    pub fn input_with_bag(
        &mut self,
        key: MenuInput,
        c: &InventoryCatalog,
        bag: Option<&ItemBag>,
        l: &PlayerLoadout,
    ) -> Option<PlayerLoadout> {
        use MenuInput::*;
        use MenuMode::*;
        let items = c.picker(self.slot, bag);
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
                    let len = self.browser_with_bag(c, bag).len();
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
            (SlotSelect, Confirm) if !items.is_empty() => {
                self.cursor = items
                    .iter()
                    .position(|i| Some(i.gear.id()) == l.equipped(self.slot).map(Gear::id))
                    .unwrap_or(0);
                self.mode = ItemPicker;
            }
            (_, Remove) | (ItemPicker, Confirm) => {
                self.mode = SlotSelect;
                let gear = if matches!(key, Remove) {
                    None
                } else {
                    Some(items.get(self.cursor)?.gear)
                };
                return Some(l.preview(self.slot, gear));
            }
            (_, Move(d)) => {
                let (i, n) = if self.mode == SlotSelect {
                    (&mut self.slot, 24)
                } else {
                    (&mut self.cursor, items.len())
                };
                *i = i.saturating_add_signed(d as isize).min(n.saturating_sub(1));
            }
            _ => {}
        }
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
