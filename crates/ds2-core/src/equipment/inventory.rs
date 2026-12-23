use super::*;

#[derive(Debug, Clone, Copy)]
#[allow(clippy::large_enum_variant)] // Keep the same Copy semantics as hand slots.
pub enum Gear {
    Hand(EquippedWeapon),
    Armor(ArmorPiece),
    Ring(EquippedRing),
}
impl Gear {
    pub fn id(self) -> u32 {
        match self {
            Self::Hand(w) => w.id,
            Self::Armor((a, _)) => a.id + 10_000_000,
            Self::Ring((r, _)) => r.id,
        }
    }
    pub fn weight(self) -> f32 {
        match self {
            Self::Hand(w) => w.spec.weight,
            Self::Armor((a, _)) => a.weight,
            Self::Ring((r, _)) => r.weight,
        }
    }
    pub fn group(self) -> usize {
        match self {
            Self::Hand(_) => 0,
            Self::Armor((a, _)) => a.slot_category as usize,
            Self::Ring(_) => 5,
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
/// Ascending text IDs within hands, four armor categories, and rings.
pub struct InventoryCatalog(pub [Vec<InventoryItem>; 6]);
fn group(slot: usize) -> usize {
    match slot {
        0..6 => 0,
        6..10 => slot - 5,
        _ => 5,
    }
}
impl InventoryCatalog {
    pub fn items(&self, slot: usize) -> &[InventoryItem] {
        &self.0[group(slot)]
    }
    pub fn get(&self, gear: Gear) -> Option<&InventoryItem> {
        let items = self.0.get(gear.group())?;
        let index = items
            .binary_search_by_key(&gear.id(), |i| i.gear.id())
            .ok()?;
        items.get(index)
    }
}
impl PlayerLoadout {
    pub fn maxima(&self, base_hp: i32, base_stamina: f32) -> (i32, f32) {
        let (mut hp, mut stamina) = (base_hp as f32, base_stamina);
        for (_, effect) in self.rings.iter().flatten() {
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
            10..14 => self.rings[slot - 10].map(Gear::Ring),
            _ => None,
        }
    }
    pub fn preview(&self, slot: usize, item: Option<Gear>) -> Self {
        let mut l = self.clone();
        if slot >= 14 || item.is_some_and(|g| g.group() != group(slot)) {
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
            w.rating(
                self.attrs,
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
pub struct EquipmentMenuState {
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
impl EquipmentMenuState {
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
        use MenuInput::*;
        use MenuMode::*;
        let items = c.items(self.slot);
        match (self.mode, key) {
            (Closed, Toggle) => self.mode = SlotSelect,
            (Closed, _) => {}
            (_, Toggle) | (SlotSelect, Back) => self.mode = Closed,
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
                    (&mut self.slot, 14)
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
