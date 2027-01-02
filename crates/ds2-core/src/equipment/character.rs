use super::*;
use crate::stats::{LevelUpCostTable, LevelUpSession, SoulWallet};
use std::collections::BTreeMap;

/// Persistent player data. Scripts borrow this only for the duration of a step.
#[derive(Clone, Debug)]
pub struct CharacterState {
    loadout: PlayerLoadout,
    temporary: std::collections::BTreeSet<u32>,
    equipment_removed: bool,
    pub(crate) bag: ItemBag,
    pub(crate) wallet: SoulWallet,
}
impl CharacterState {
    pub(crate) fn from_start(mut loadout: PlayerLoadout, bag: ItemBag) -> Self {
        loadout.sync_belt_with_bag(&bag);
        Self {
            loadout,
            temporary: Default::default(),
            equipment_removed: false,
            bag,
            wallet: Default::default(),
        }
    }
    pub fn bag(&self) -> &ItemBag {
        &self.bag
    }
    pub fn wallet(&self) -> &SoulWallet {
        &self.wallet
    }
    pub fn grant_souls(&mut self, n: u64) {
        self.wallet.grant_souls(n)
    }
    pub fn acquire(&mut self, id: u32, n: u32, items: &BTreeMap<u32, ItemParamRecord>) -> u32 {
        self.bag.add(id, n, items)
    }
    pub fn remove(&mut self, id: u32, n: u32) -> u32 {
        let removed = self.bag.remove(id, n);
        if removed > 0 {
            self.temporary.remove(&id);
        }
        for slot in self
            .equipped_slots(id)
            .into_iter()
            .skip(self.bag.count(id) as usize)
        {
            self.equipment_removed |= slot < 14;
            self.loadout = self.loadout.preview(slot, None);
        }
        self.loadout.sync_belt_with_bag(&self.bag);
        removed
    }
    pub fn consume_one(&mut self, id: u32) -> bool {
        if self
            .bag
            .entries
            .get(&id)
            .is_some_and(|e| e.charges.is_some())
        {
            self.bag.consume_one(id)
        } else {
            self.remove(id, 1) > 0
        }
    }
    pub fn rest(&mut self) {
        self.bag.recharge_on_rest()
    }
    pub fn respawn(&mut self) {
        self.rest()
    }
    pub fn equipped_slots(&self, id: u32) -> Vec<usize> {
        (0..24)
            .filter(|&s| self.loadout.equipped(s).is_some_and(|g| g.id() == id))
            .collect()
    }
    pub fn equipped_count(&self, id: u32) -> u32 {
        self.equipped_slots(id).len() as u32
    }
    pub fn available_count(&self, id: u32) -> u32 {
        self.bag.count(id).saturating_sub(self.equipped_count(id))
    }
    pub fn level_up(&mut self, session: &LevelUpSession, costs: &LevelUpCostTable) -> bool {
        if session.base_attrs != self.loadout.attrs {
            return false;
        }
        let Some(attrs) = session.commit(costs, &mut self.wallet) else {
            return false;
        };
        self.loadout.attrs = attrs;
        true
    }
    pub fn purchase(
        &mut self,
        merchant: u32,
        id: u32,
        n: u32,
        cost: u64,
        items: &BTreeMap<u32, ItemParamRecord>,
    ) -> bool {
        if !self.bag.can_add(id, n, items) || !self.wallet.try_spend_at_merchant(merchant, cost) {
            return false;
        }
        self.bag.add(id, n, items);
        true
    }

    pub fn lend(&mut self, id: u32, items: &BTreeMap<u32, ItemParamRecord>) {
        if self.bag.count(id) == 0 && self.acquire(id, 1, items) == 1 {
            self.temporary.insert(id);
        }
    }
    pub fn return_loan(&mut self, id: u32) {
        if self.temporary.remove(&id) {
            self.remove(id, 1);
        }
    }
    pub fn loadout(&self) -> &PlayerLoadout {
        &self.loadout
    }
    pub fn apply_change(&mut self, change: GearChange) {
        self.loadout.apply_change(change)
    }
    pub fn cycle_belt(&mut self) -> bool {
        self.loadout.cycle_belt()
    }
    pub fn bind_strike_motions(&mut self, t: &crate::timeact::Timelines) {
        self.loadout.bind_strike_motions(t)
    }
    pub fn bind_palms(&mut self, sockets: [Option<i16>; 2]) {
        self.loadout.palm_sockets = sockets
    }
    pub fn take_equipment_removal(&mut self) -> bool {
        std::mem::take(&mut self.equipment_removed)
    }
    pub fn cycle_test_vitality(&mut self) {
        self.loadout.cycle_test_vitality()
    }
    pub fn refill_for_test_kit(&mut self, n: u32) {
        self.bag.refill_for_test_kit(n)
    }
    pub fn from_owned(
        loadout: PlayerLoadout,
        bag: ItemBag,
        wallet: SoulWallet,
    ) -> Result<Self, EquipError> {
        let mut c = Self {
            loadout,
            bag,
            wallet,
            temporary: Default::default(),
            equipment_removed: false,
        };
        c.validate_equipment()?;
        c.loadout.sync_belt_with_bag(&c.bag);
        Ok(c)
    }
    pub fn validate_equipment(&self) -> Result<(), EquipError> {
        for slot in 0..24 {
            if let Some(gear) = self.loadout.equipped(slot) {
                self.check_slot(slot, gear)?;
            }
        }
        Ok(())
    }
    pub(super) fn check_slot(&self, slot: usize, gear: Gear) -> Result<(), EquipError> {
        let id = gear.id();
        if id == self.loadout.unarmed().item_id {
            return Err(EquipError::InternalEquipment);
        }
        if !matches!(
            (slot, gear),
            (0..6, Gear::Hand(_)) | (10..14, Gear::Ring(_)) | (14..24, Gear::Belt(_))
        ) && !matches!((slot,gear),(6..10,Gear::Armor((a,_))) if usize::from(a.slot_category)==slot-5)
        {
            return Err(EquipError::IncompatibleSlot);
        }
        let owned = self.bag.count(id);
        if owned == 0 {
            return Err(EquipError::NotOwned);
        }
        let others = self
            .equipped_slots(id)
            .into_iter()
            .filter(|&s| s != slot)
            .count() as u32;
        // No verified variant-family field exists. Only identical ItemParam keys conflict.
        if others > 0 && slot >= 10 {
            return Err(if slot < 14 {
                EquipError::DuplicateRing
            } else {
                EquipError::DuplicateBeltItem
            });
        }
        if others >= owned {
            return Err(EquipError::NoAvailableCopy);
        }
        Ok(())
    }
    pub fn eligible(
        &self,
        catalog: &InventoryCatalog,
        slot: usize,
        id: u32,
    ) -> Result<Gear, EquipError> {
        if slot >= 24 {
            return Err(EquipError::InvalidSlot);
        }
        if id == self.loadout.unarmed().item_id {
            return Err(EquipError::InternalEquipment);
        }
        // Only the belt partition is populated from belt_equippable definitions.
        let gear = catalog
            .items(slot)
            .iter()
            .find(|i| i.gear.id() == id)
            .ok_or_else(|| {
                if catalog.0.iter().flatten().any(|i| i.gear.id() == id) {
                    EquipError::IncompatibleSlot
                } else {
                    EquipError::UnknownItem
                }
            })?
            .gear;
        self.check_slot(slot, gear)?;
        Ok(gear)
    }
    pub fn preview_equip(
        &self,
        catalog: &InventoryCatalog,
        slot: usize,
        id: Option<u32>,
    ) -> Result<PlayerLoadout, EquipError> {
        if slot >= 24 {
            return Err(EquipError::InvalidSlot);
        }
        let gear = id.map(|id| self.eligible(catalog, slot, id)).transpose()?;
        Ok(self.loadout.preview(slot, gear))
    }
    pub fn equip(
        &mut self,
        catalog: &InventoryCatalog,
        slot: usize,
        id: Option<u32>,
    ) -> Result<(), EquipError> {
        self.loadout = self.preview_equip(catalog, slot, id)?;
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EquipError {
    #[error("Invalid equipment slot")]
    InvalidSlot,
    #[error("Unknown item")]
    UnknownItem,
    #[error("Incompatible slot")]
    IncompatibleSlot,
    #[error("Item not owned")]
    NotOwned,
    #[error("All copies are equipped")]
    NoAvailableCopy,
    #[error("Only one copy can be equipped")]
    DuplicateRing,
    #[error("Already on the belt")]
    DuplicateBeltItem,
    #[error("Internal equipment")]
    InternalEquipment,
}
