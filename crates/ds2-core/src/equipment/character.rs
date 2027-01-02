use super::*;
use crate::stats::{LevelUpCostTable, LevelUpSession, SoulWallet};
use std::collections::BTreeMap;

/// Persistent player data. Scripts borrow this only for the duration of a step.
#[derive(Clone, Debug)]
pub struct CharacterState {
    pub loadout: PlayerLoadout,
    pub(crate) bag: ItemBag,
    pub(crate) wallet: SoulWallet,
}
impl CharacterState {
    pub(crate) fn from_start(mut loadout: PlayerLoadout, bag: ItemBag) -> Self {
        loadout.sync_belt_with_bag(&bag);
        Self {
            loadout,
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
        for slot in self
            .equipped_slots(id)
            .into_iter()
            .skip(self.bag.count(id) as usize)
        {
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
    pub fn item_parts(&mut self) -> (&mut ItemBag, &mut PlayerLoadout) {
        (&mut self.bag, &mut self.loadout)
    }
}
