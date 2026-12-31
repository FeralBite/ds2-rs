use super::*;

#[derive(Clone, Copy, Debug)]
pub struct ShopEntry {
    pub lineup_id: u32,
    pub item_id: u32,
    pub price: u64,
    pub remaining: Option<u32>,
}

impl EzStateRuntime<'_> {
    fn active_shop(&self) -> Option<&NpcEventRecord> {
        let ServiceMenuKind::Shop { npc_event_id } = self.world.service?.kind else {
            return None;
        };
        self.data.npc_events.get(&npc_event_id)
    }
    pub fn close_shop_overlay(&mut self) {
        if matches!(
            self.world.service.map(|s| s.kind),
            Some(ServiceMenuKind::Shop { .. })
        ) {
            self.world.service = None;
        }
    }
    fn shop_entry(&self, row: &ShopLineupRecord) -> Option<ShopEntry> {
        let w = &self.world;
        let flagged = |id: i32| id > 0 && w.flags.read(id as u32) != 0;
        let owned =
            |id| w.bag.count(id) > 0 || w.equipped_items.get(&id).copied().unwrap_or_default() > 0;
        if (row.sale_start_flag > 0 && !flagged(row.sale_start_flag))
            || flagged(row.sale_end_flag)
            || (row.sale_start_item != 0 && !owned(row.sale_start_item))
            || (row.sale_end_item != 0 && owned(row.sale_end_item))
        {
            return None;
        }
        let item = self.data.items.get(&row.item_id)?;
        if item.internal_weapon() {
            return None;
        }
        let remaining = match row.stock {
            -1 => None,
            1.. => Some(
                (row.stock as u32)
                    .saturating_sub(w.shop_sold.get(&row.id).copied().unwrap_or_default()),
            ),
            _ => return None,
        };
        if remaining == Some(0) {
            return None;
        }
        let price = if item.price <= 0 {
            row.price.max(0) as u64
        } else {
            if !row.price_rate.is_finite() || row.price_rate < 0. {
                return None;
            }
            (item.price as f32 * row.price_rate).round() as u64
        };
        Some(ShopEntry {
            lineup_id: row.id,
            item_id: row.item_id,
            price,
            remaining,
        })
    }
    pub fn visible_shop_entries(&self) -> Vec<ShopEntry> {
        let Some(npc) = self.active_shop() else {
            return vec![];
        };
        if npc.shop_start > npc.shop_end {
            return vec![];
        }
        let mut entries: Vec<_> = self
            .data
            .shop_lineup
            .range(npc.shop_start..=npc.shop_end)
            .filter_map(|(_, r)| self.shop_entry(r))
            .collect();
        entries.sort_by_key(|e| self.data.shop_lineup[&e.lineup_id].sort_id);
        entries
    }
    pub fn try_purchase_shop_item(&mut self, lineup_id: u32, quantity: u32) -> bool {
        let Some(npc) = self.active_shop() else {
            return false;
        };
        if !(npc.shop_start..=npc.shop_end).contains(&lineup_id) {
            return false;
        }
        let (merchant, key, change) = (npc.id, npc.event_value_id, npc.event_value_change_type);
        let Some(row) = self.data.shop_lineup.get(&lineup_id) else {
            return false;
        };
        let Some(entry) = self.shop_entry(row) else {
            return false;
        };
        let Some(cost) = entry.price.checked_mul(quantity.into()) else {
            return false;
        };
        let w = &mut self.world;
        let Some(service) = w.service else {
            return false;
        };
        let Some(i) = self
            .instances
            .iter_mut()
            .find(|i| i.local.event.id == service.event_id)
        else {
            return false;
        };
        if entry.remaining.is_some_and(|n| quantity > n)
            || !w.bag.can_add(row.item_id, quantity, &self.data.items)
            || !w.wallet.try_spend_at_merchant(merchant, cost)
        {
            return false;
        }
        w.bag.add(row.item_id, quantity, &self.data.items);
        let sold = w.shop_sold.entry(lineup_id).or_default();
        *sold = sold.saturating_add(quantity);
        if entry.remaining == Some(quantity) && row.sale_end_flag > 0 {
            w.flags.write(row.sale_end_flag as u32, 1);
        }
        if change == 1 && key != 0 {
            w.globals.write(
                key,
                w.globals
                    .read(key)
                    .saturating_add(i64::try_from(cost).unwrap_or(i64::MAX)),
            );
        }
        i.local.usage_result = 1;
        true
    }
}
