use super::*;
use crate::stats::{LevelUpCostTable, LevelUpSession, SoulWallet};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DevTools {
    #[default]
    Disabled,
    Enabled,
}
impl DevTools {
    pub fn from_value(value: Option<&str>) -> Self {
        if value == Some("1") {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}
#[derive(Clone, Debug, Default)]
struct DeveloperSession {
    // Each loan is exactly one previously missing copy. Loss consumes the loan
    // first, so a later purchase cannot be mistaken for a returned loan.
    loans: std::collections::BTreeSet<u32>,
    vitality: Option<(u32, usize)>,
}
/// Persistent player data. Scripts borrow this only for the duration of a step.
#[derive(Clone, Debug)]
pub struct CharacterState {
    loadout: PlayerLoadout,
    developer: Option<DeveloperSession>,
    equipment_removed: bool,
    pub(crate) bag: ItemBag,
    pub(crate) wallet: SoulWallet,
}
impl CharacterState {
    pub(crate) fn from_start(mut loadout: PlayerLoadout, bag: ItemBag) -> Self {
        loadout.sync_belt_with_bag(&bag);
        Self {
            loadout,
            developer: None,
            equipment_removed: false,
            bag,
            wallet: Default::default(),
        }
    }
    /// Configure a new session. A developer session cannot be converted back
    /// into a normal one because grants may have already been spent.
    pub fn with_dev_tools(mut self, tools: DevTools) -> Self {
        if tools == DevTools::Enabled {
            self.developer.get_or_insert_default();
        }
        self
    }
    pub fn dev_tools(&self) -> DevTools {
        if self.developer.is_some() {
            DevTools::Enabled
        } else {
            DevTools::Disabled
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
        if removed > 0
            && let Some(dev) = &mut self.developer
        {
            dev.loans.remove(&id);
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
    pub fn level_up_session(&self) -> LevelUpSession {
        let mut attrs = self.loadout.attrs;
        if let Some((original, _)) = self.developer.as_ref().and_then(|dev| dev.vitality) {
            attrs.vitality = original;
        }
        LevelUpSession::at_level(attrs, self.loadout.level)
    }
    pub fn level_up(&mut self, session: &LevelUpSession, costs: &LevelUpCostTable) -> bool {
        if session.base_level != self.loadout.level
            || session.base_attrs != self.level_up_session().base_attrs
        {
            return false;
        }
        let Some(attrs) = session.commit(costs, &mut self.wallet) else {
            return false;
        };
        self.end_test_vitality();
        self.loadout.level = session.target_level();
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
        if let Some(dev) = &mut self.developer
            && self.bag.count(id) == 0
            && self.bag.add(id, 1, items) == 1
        {
            dev.loans.insert(id);
        }
    }
    pub fn return_loan(&mut self, id: u32) {
        if let Some(dev) = &mut self.developer
            && dev.loans.remove(&id)
        {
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
        if let Some(dev) = &mut self.developer {
            self.loadout.cycle_test_vitality(&mut dev.vitality)
        }
    }
    pub fn end_test_vitality(&mut self) -> bool {
        if let Some((original, _)) = self.developer.as_mut().and_then(|d| d.vitality.take()) {
            self.loadout.attrs.vitality = original;
            return true;
        }
        false
    }
    pub fn refill_for_test_kit(&mut self, n: u32) {
        if self.developer.is_some() {
            self.bag.refill_for_test_kit(n)
        }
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
            developer: None,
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

#[test]
fn authored_levels_price_each_point_and_reject_stale_sessions() {
    use crate::stats::{Attributes, PlayerLevelUpSoulsRecord};
    let mut costs = LevelUpCostTable::default();
    for (level, price) in [(1, 11), (2, 17), (3, 23), (4, 29)] {
        costs.rows.insert(
            level,
            PlayerLevelUpSoulsRecord {
                soul_level_threshold: 0,
                increased_souls_from_threshold: 0,
                necessary_souls: price,
            },
        );
    }
    for stat in [1, 6] {
        let mut loadout = PlayerLoadout::default();
        loadout.attrs = Attributes::from_array([stat; 9]);
        loadout.level = 1;
        let mut c = CharacterState::from_start(loadout, ItemBag::default());
        c.grant_souls(80);
        let mut ui = c.level_up_session();
        assert!(!ui.step_attr(1, &costs, 10));
        for (index, price) in [11, 28, 51].into_iter().enumerate() {
            ui.selected_attr = index;
            assert!(ui.step_attr(1, &costs, c.wallet().souls));
            assert_eq!(ui.target_level(), index as u32 + 2);
            assert_eq!(ui.total_cost(&costs), Some(price));
            if stat == 6 {
                assert_eq!(ui.target_level(), ui.staged_attrs.soul_level());
            }
        }
        assert!(c.level_up(&ui, &costs));
        assert_eq!(c.wallet().souls, 29);
        let mut next = c.level_up_session();
        assert_eq!((next.base_level, next.base_attrs), (4, ui.staged_attrs));
        assert!(next.step_attr(1, &costs, 29));
        assert_eq!(next.target_level(), 5);
        next.base_level = 1;
        assert!(!c.level_up(&next, &costs));
        assert_eq!(c.wallet().souls, 29);
        next.base_level = 4;
        assert!(c.level_up(&next, &costs));
        assert_eq!((c.loadout().level, c.wallet().souls), (5, 0));
    }
}
