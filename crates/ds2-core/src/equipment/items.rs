//! ItemParam ownership and ItemLotParam2 rewards. Item and lot keys have independent namespaces.
use ds2_formats::ParamFile;
use std::collections::BTreeMap as Map;

// Bound each slice by the next distinct data offset. Looking up each row
// independently scans the whole descriptor list for every lot.
pub(crate) fn param_rows(p: &ParamFile, size: usize) -> impl Iterator<Item = (u32, &[u8])> {
    let table = p.table();
    let end = if table.strings_offset == 0 {
        table
            .rows
            .iter()
            .map(|r| r.param_offset)
            .filter(|&o| o != 0)
            .min()
            .map_or(p.as_bytes().len(), |o| o as usize)
    } else {
        table.strings_offset as usize
    };
    let mut offsets: Vec<_> = table.rows.iter().map(|r| r.data_offset as usize).collect();
    offsets.sort_unstable();
    table.rows.iter().filter_map(move |r| {
        let start = r.data_offset as usize;
        let next = offsets.partition_point(|&o| o <= start);
        let limit = offsets.get(next).copied().unwrap_or(end).min(end);
        let stop = start.checked_add(size)?;
        if stop > limit {
            return None;
        }
        Some((r.id, p.as_bytes().get(start..stop)?))
    })
}
fn word(b: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        b[offset..offset + 4]
            .try_into()
            .expect("validated item row width"),
    )
}

#[derive(Clone, Debug, Default)]
pub struct ItemParamRecord {
    pub icon_id: i32,
    pub special_effect_id: i32,
    pub start_sfx_id: i32,
    pub action_sfx_id: i32,
    pub effect_sfx_id: i32,
    pub weapon_param_id: i32,
    pub armor_param_id: i32,
    pub arrow_param_id: i32,
    pub ring_param_id: i32,
    pub spell_param_id: i32,
    pub gesture_id: i32,
    pub sort_id: i32,
    pub price: i32,
    pub sale_price: i32,
    pub motion_speed_rate: f32,
    pub weight: f32,
    pub item_type_param_id: u32,
    pub item_usage_param_id: u32,
    pub acquire_flag: i16,
    pub max_num: u16,
    pub effect_fields: [u8; 3],
    pub menu_icon_category: i8,
    pub flags: [u8; 4],
    pub item_cate_type: u8,
    pub special_reset: bool,
}
impl ItemParamRecord {
    pub fn belt_equippable(&self) -> bool {
        self.menu_icon_category == 8 && self.item_cate_type == 8
    }
    pub fn parse(items: &ParamFile, types: &ParamFile) -> Map<u32, Self> {
        let types: Map<_, _> = param_rows(types, 28).collect();
        param_rows(items, 84)
            .map(|(id, b)| {
                let signed = |i| word(b, i) as i32;
                let item_type_param_id = word(b, 64);
                let ty = types.get(&item_type_param_id);
                (
                    id,
                    Self {
                        icon_id: signed(0),
                        special_effect_id: signed(4),
                        start_sfx_id: signed(8),
                        action_sfx_id: signed(12),
                        effect_sfx_id: signed(16),
                        weapon_param_id: signed(20),
                        armor_param_id: signed(24),
                        arrow_param_id: signed(28),
                        ring_param_id: signed(32),
                        spell_param_id: signed(36),
                        gesture_id: signed(40),
                        sort_id: signed(44),
                        price: signed(48),
                        sale_price: signed(52),
                        motion_speed_rate: f32::from_bits(word(b, 56)),
                        weight: f32::from_bits(word(b, 60)),
                        item_type_param_id,
                        item_usage_param_id: word(b, 68),
                        acquire_flag: i16::from_le_bytes([b[72], b[73]]),
                        max_num: u16::from_le_bytes([b[74], b[75]]),
                        effect_fields: [b[76], b[77], b[78]],
                        menu_icon_category: b[79] as i8,
                        flags: [b[80], b[81], b[82], b[83]],
                        item_cate_type: ty.map_or(0, |t| t[24]),
                        special_reset: ty.is_some_and(|t| t[27] & 1 != 0),
                    },
                )
            })
            .collect()
    }
}
/// Level rows also reference the refillable item directly, even when
/// ItemTypeParam has no special-reset bit set. A negative-one reference
/// denotes the unowned level, before the first usable flask.
pub fn join_flask_levels(items: &mut Map<u32, ItemParamRecord>, p: &ParamFile) -> Vec<u32> {
    param_rows(p, 8)
        .filter(|(_, b)| word(b, 0) != u32::MAX)
        .inspect(|(_, b)| {
            if let Some(d) = items.get_mut(&word(b, 0)) {
                d.special_reset = true;
            }
        })
        .map(|(id, b)| (id, u32::from(b[4])))
        .collect::<Map<_, _>>()
        .into_values()
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct ItemLotRecord {
    pub lot_drop_type: u8,
    pub lot_count: u8,
    pub item_num: [u8; 10],
    pub reinforce_level: [u8; 10],
    pub attribute: [u8; 10],
    pub ex_flag: [u8; 10],
    pub item_id: [u32; 10],
    pub item_weight: [f32; 10],
}
impl ItemLotRecord {
    pub fn parse(p: &ParamFile) -> Map<u32, Self> {
        param_rows(p, 124)
            .map(|(id, b)| {
                let bytes = |start: usize| std::array::from_fn(|i| b[start + i]);
                (
                    id,
                    Self {
                        lot_drop_type: b[0],
                        lot_count: b[1],
                        item_num: bytes(4),
                        reinforce_level: bytes(14),
                        attribute: bytes(24),
                        ex_flag: bytes(34),
                        item_id: std::array::from_fn(|i| word(b, 44 + i * 4)),
                        item_weight: std::array::from_fn(|i| f32::from_bits(word(b, 84 + i * 4))),
                    },
                )
            })
            .collect()
    }
    pub fn entries(&self) -> impl Iterator<Item = (u32, u32, f64)> + '_ {
        (0..10)
            .filter(|&i| self.item_id[i] != 0 && self.item_num[i] > 0)
            .map(|i| {
                let w = self.item_weight[i];
                (
                    self.item_id[i],
                    u32::from(self.item_num[i]),
                    if w.is_finite() {
                        f64::from(w.max(0.))
                    } else {
                        0.
                    },
                )
            })
    }
    pub fn resolve_grants(&self, times: u32, mut rng: impl FnMut() -> u32) -> Vec<(u32, u32)> {
        let entries: Vec<_> = self.entries().collect();
        let total: f64 = entries.iter().map(|e| e.2).sum();
        if !matches!(self.lot_drop_type, 0 | 2) || entries.len() < 2 || total == 0. {
            return entries
                .into_iter()
                .map(|(id, n, _)| (id, n.saturating_mul(times)))
                .collect();
        }
        (0..self.lot_count.max(1))
            .filter_map(|_| {
                let mut roll = f64::from(rng()) / (f64::from(u32::MAX) + 1.) * total;
                entries.iter().find_map(|&(id, n, w)| {
                    roll -= w;
                    (roll < 0.).then(|| (id, n.saturating_mul(times)))
                })
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BagEntry {
    pub count: u32,
    pub charges: Option<u32>,
}
#[derive(Clone, Debug)]
pub struct ItemBag {
    pub entries: Map<u32, BagEntry>,
    flask_capacities: Vec<u32>,
    flask_level: usize,
}
impl Default for ItemBag {
    fn default() -> Self {
        Self::new(vec![])
    }
}
impl ItemBag {
    pub fn new(mut flask_capacities: Vec<u32>) -> Self {
        if flask_capacities.is_empty() {
            flask_capacities.push(1)
        }
        Self {
            entries: Map::new(),
            flask_capacities,
            flask_level: 0,
        }
    }
    pub fn count(&self, id: u32) -> u32 {
        self.entries.get(&id).map_or(0, |e| e.count)
    }
    pub fn display_count(&self, id: u32) -> u32 {
        self.entries
            .get(&id)
            .map_or(0, |e| e.charges.unwrap_or(e.count))
    }
    fn remaining(&self, id: u32, defs: &Map<u32, ItemParamRecord>) -> u32 {
        u32::from(defs.get(&id).map_or(u16::MAX, |d| d.max_num.max(1)))
            .saturating_sub(self.count(id))
    }
    pub fn can_add(&self, id: u32, qty: u32, defs: &Map<u32, ItemParamRecord>) -> bool {
        qty > 0 && qty <= self.remaining(id, defs)
    }
    pub fn add(&mut self, id: u32, qty: u32, defs: &Map<u32, ItemParamRecord>) -> u32 {
        let added = qty.min(self.remaining(id, defs));
        if added > 0 {
            let charges = defs
                .get(&id)
                .is_some_and(|d| d.special_reset)
                .then(|| self.flask_max_charges());
            self.entries
                .entry(id)
                .or_insert(BagEntry { count: 0, charges })
                .count += added;
        }
        added
    }
    pub fn remove(&mut self, id: u32, qty: u32) -> u32 {
        let Some(e) = self.entries.get_mut(&id) else {
            return 0;
        };
        let removed = e.count.min(qty);
        e.count -= removed;
        if e.count == 0 {
            self.entries.remove(&id);
        }
        removed
    }
    pub fn flask_max_charges(&self) -> u32 {
        self.flask_capacities[self.flask_level]
    }
    pub fn recharge_on_rest(&mut self) {
        let max = self.flask_max_charges();
        for charges in self.entries.values_mut().filter_map(|e| e.charges.as_mut()) {
            *charges = max
        }
    }
    pub fn flask_at_max_strength(&self) -> bool {
        self.flask_level + 1 >= self.flask_capacities.len()
    }
    pub fn strengthen_flask(&mut self) -> bool {
        if self.flask_at_max_strength() {
            return false;
        }
        self.flask_level += 1;
        self.recharge_on_rest();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_picks_and_guaranteed_grants() {
        let mut lot = ItemLotRecord {
            lot_drop_type: 2,
            lot_count: 2,
            ..Default::default()
        };
        lot.item_id[0] = 41;
        lot.item_num[0] = 3;
        lot.item_weight[0] = 1.;
        lot.item_id[9] = 76;
        lot.item_num[9] = 1;
        lot.item_weight[9] = 3.;
        let mut rolls = [0, u32::MAX].into_iter();
        assert_eq!(
            lot.resolve_grants(2, || rolls.next().unwrap()),
            [(41, 6), (76, 2)]
        );
        lot.lot_drop_type = 1;
        assert_eq!(lot.resolve_grants(1, || panic!()), [(41, 3), (76, 1)]);
    }
}
