//! Starting records use item keys. Equipment, spell and grant rows have separate namespaces.
use super::*;
use ds2_formats::{ParamFile, morpheme_network::WeaponGraphParams};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, CoreParamError>;
fn invalid(detail: impl Into<String>) -> CoreParamError {
    CoreParamError::InvalidField {
        field: "player start",
        detail: detail.into(),
    }
}

pub fn validate_table(file: &ParamFile, kind: &str, width: usize) -> Result<()> {
    let table = file.table();
    if table.param_type != kind || param_rows(file, width).count() != table.rows.len() {
        return Err(invalid(format!(
            "expected {kind} rows of at least {width} bytes, found {} or truncated data",
            table.param_type
        )));
    }
    let mut keys = std::collections::BTreeSet::new();
    for r in &table.rows {
        if !keys.insert(r.id) {
            return Err(invalid(format!("duplicate {kind} row {}", r.id)));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartingItem {
    pub item_id: u32,
    pub quantity: u32,
}
#[derive(Clone, Debug)]
pub struct PlayerStartRecord {
    pub status: PlayerStatusParamRecord,
    header: u32,
    pub right: [Option<u32>; 3],
    pub left: [Option<u32>; 3],
    pub armor: [Option<u32>; 4],
    pub rings: [Option<u32>; 4],
    pub belt: [Option<StartingItem>; 10],
    pub additional: [Option<u32>; 10],
    pub grant_groups: [Option<u32>; 3],
    pub grants: Vec<StartingItem>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedUnarmed {
    pub item_id: u32,
    pub weapon_param_id: u32,
}
#[derive(Debug)]
pub struct PlayerStartData {
    pub records: BTreeMap<u32, PlayerStartRecord>,
    pub unarmed: ResolvedUnarmed,
}

// Only called on rows checked at their full schema width.
fn refs<const N: usize>(
    b: &[u8],
    offset: usize,
    owner: &str,
    field: &str,
) -> Result<[Option<u32>; N]> {
    let mut out = [None; N];
    for (i, slot) in out.iter_mut().enumerate() {
        let at = offset + i * 4;
        match i32::from_le_bytes(b[at..at + 4].try_into().unwrap()) {
            -1 => (),
            id if id >= 0 => *slot = Some(id as u32),
            id => {
                return Err(invalid(format!(
                    "{owner} {field}[{i}] negative reference {id}"
                )));
            }
        }
    }
    Ok(out)
}
fn stacks<const N: usize>(
    b: &[u8],
    offset: usize,
    owner: &str,
    field: &str,
) -> Result<[Option<StartingItem>; N]> {
    let ids = refs::<N>(b, offset, owner, field)?;
    let mut out = [None; N];
    for (i, id) in ids.into_iter().enumerate() {
        let Some(item_id) = id else { continue };
        // Supplemental arrays also use zero as padding, even with a nonzero quantity.
        if offset == 0 && item_id == 0 {
            continue;
        }
        let at = offset + 4 * N + 2 * i;
        let quantity = u16::from_le_bytes([b[at], b[at + 1]]) as u32;
        if quantity == 0 {
            return Err(invalid(format!(
                "{owner} {field}[{i}] zero quantity for {item_id}"
            )));
        }
        out[i] = Some(StartingItem { item_id, quantity });
    }
    Ok(out)
}

impl PlayerStartData {
    pub fn decode(
        statuses: &ParamFile,
        groups: &ParamFile,
        items: &BTreeMap<u32, ItemParamRecord>,
        weapons: &ParamFile,
        types: &ParamFile,
    ) -> Result<Self> {
        validate_table(statuses, "PLAYER_STATUS_PARAM", 296)?;
        validate_table(groups, "PLAYER_STATUS_ITEM_PARAM", 120)?;
        validate_table(weapons, "WEAPON_PARAM", 188)?;
        validate_table(types, "WEAPON_TYPE_PARAM", 316)?;
        let groups: BTreeMap<_, _> = param_rows(groups, 120).collect();
        let mut records = BTreeMap::new();
        let mut candidates = BTreeMap::new();
        let def = PlayerStatusParamRecord::sotfs_paramdef();
        for (id, b) in param_rows(statuses, 296) {
            let status = PlayerStatusParamRecord::from_param_row(&statuses.decode_row(id, &def)?)?;
            let owner = format!("PlayerStatusParam {id}");
            let attrs = status.to_attributes().as_array();
            // Gift rows have no stats. The incomplete placeholder also has no hand references.
            if (status.soul_level == 0 && attrs == [0; 9])
                || (attrs.contains(&0) && b[136..160].iter().all(|&v| v == 255))
            {
                continue;
            }
            if status.soul_level == 0 || !attrs.iter().all(|v| (1..=99).contains(v)) {
                return Err(invalid(format!("{owner} invalid level or attributes")));
            }
            let mut r = PlayerStartRecord {
                status,
                header: u32::from_le_bytes(b[..4].try_into().unwrap()),
                right: refs(b, 136, &owner, "right")?,
                left: refs(b, 148, &owner, "left")?,
                armor: refs(b, 160, &owner, "armor")?,
                rings: refs(b, 176, &owner, "rings")?,
                belt: stacks(b, 36, &owner, "belt")?,
                additional: refs(b, 96, &owner, "additional")?,
                grant_groups: refs(b, 220, &owner, "grant_groups")?,
                grants: vec![],
            };
            let item = |key: &u32, field: &str, i: usize| {
                items
                    .get(key)
                    .ok_or_else(|| invalid(format!("{owner} {field}[{i}] missing ItemParam {key}")))
            };
            for (field, slots) in [("right", r.right), ("left", r.left)] {
                for (i, key) in slots.iter().enumerate() {
                    let Some(key) = key else { continue };
                    let d = item(key, field, i)?;
                    let wid = d.weapon_param_id;
                    if wid < 0 || WeaponGraphParams::read(weapons, types, wid as u32).is_err() {
                        return Err(invalid(format!(
                            "{owner} {field}[{i}] ItemParam {key} invalid WeaponParam/WeaponTypeParam {wid}"
                        )));
                    }
                    if d.internal_weapon() {
                        *candidates.entry(*key).or_insert(0usize) += 1;
                    }
                }
            }
            for (i, slot) in r.belt.iter().enumerate() {
                if let Some(s) = slot
                    && !item(&s.item_id, "belt", i)?.belt_equippable()
                {
                    return Err(invalid(format!(
                        "{owner} belt[{i}] incompatible item {}",
                        s.item_id
                    )));
                }
            }
            for (i, key) in r.additional.iter().enumerate() {
                if let Some(key) = key {
                    item(key, "additional", i)?;
                }
            }
            for (i, key) in r.grant_groups.iter().enumerate() {
                let Some(key) = key else { continue };
                let field = format!("grant_groups[{i}] PlayerStatusItemParam {key}");
                let context = format!("{owner} {field}");
                let group = groups
                    .get(key)
                    .ok_or_else(|| invalid(format!("{context} missing")))?;
                for (j, s) in stacks::<20>(group, 0, &context, "items")?
                    .into_iter()
                    .enumerate()
                {
                    if let Some(s) = s {
                        item(&s.item_id, &field, j)?;
                        r.grants.push(s);
                    }
                }
            }
            records.insert(id, r);
        }
        let mut found = candidates.into_iter();
        let Some((item_id, count)) = found.next() else {
            return Err(invalid(
                "missing internal unarmed hand references in PlayerStatusParam",
            ));
        };
        if found.next().is_some() || count < 2 {
            return Err(invalid(
                "ambiguous or insufficient unarmed hand references in PlayerStatusParam",
            ));
        }
        Ok(Self {
            records,
            unarmed: ResolvedUnarmed {
                item_id,
                weapon_param_id: items[&item_id].weapon_param_id as u32,
            },
        })
    }

    pub fn select(&self, key: Option<u32>) -> Result<&PlayerStartRecord> {
        if let Some(id) = key {
            return self.records.get(&id).ok_or_else(|| {
                invalid(format!("PlayerStatusParam {id} is not a starting record"))
            });
        }
        let mut frequencies = BTreeMap::new();
        for r in self.records.values() {
            *frequencies.entry(r.header).or_insert(0usize) += 1;
        }
        let mut unique = self
            .records
            .values()
            .filter(|r| frequencies[&r.header] == 1);
        match (unique.next(), unique.next()) {
            (Some(r), None) => Ok(r),
            _ => Err(invalid(
                "missing or ambiguous PlayerStatusParam prologue header",
            )),
        }
    }
}

impl ItemParamRecord {
    pub fn internal_weapon(&self) -> bool {
        self.weapon_param_id >= 0 && self.icon_id == 0 && self.sort_id == 0
    }
    /// Bare-body items share zero sort order and the internal-only flag
    /// pattern with the invisible hand entries, but can have a nonzero icon.
    pub fn internal_armor(&self) -> bool {
        self.armor_param_id >= 0 && self.sort_id == 0 && self.flags[2] == 4
    }
}

impl PlayerStartRecord {
    /// Build the authored character once, before attaching scripts.
    pub fn instantiate(
        &self,
        unarmed: EquippedWeapon,
        items: &BTreeMap<u32, ItemParamRecord>,
        catalog: &InventoryCatalog,
        levels: Vec<u32>,
    ) -> Result<CharacterState> {
        let mut l = PlayerLoadout::new(self.status.to_attributes(), unarmed);
        l.level = self.status.soul_level.into();
        let mut bag = ItemBag::new(levels);
        let equipment = self
            .right
            .iter()
            .chain(&self.left)
            .chain(&self.armor)
            .chain(&self.rings);
        for (slot, key) in equipment.enumerate() {
            let Some(key) = key else { continue };
            let field = match slot {
                0..=2 => "right",
                3..=5 => "left",
                6..=9 => "armor",
                _ => "ring",
            };
            let context = || {
                format!(
                    "PlayerStatusParam {} {field} slot {slot} ItemParam {key}",
                    self.status.id
                )
            };
            let d = items
                .get(key)
                .ok_or_else(|| invalid(format!("{} missing", context())))?;
            if (slot < 6 && (*key == unarmed.item_id || d.internal_weapon()))
                || ((6..10).contains(&slot) && d.internal_armor())
            {
                continue;
            }
            let entry = catalog
                .items(slot)
                .iter()
                .find(|i| i.gear.id() == *key)
                .ok_or_else(|| {
                    invalid(format!(
                        "{} missing or incompatible equipment row (weapon {}, armor {}, ring {})",
                        context(),
                        d.weapon_param_id,
                        d.armor_param_id,
                        d.ring_param_id
                    ))
                })?;
            if (slot >= 10 && bag.count(*key) > 0) || bag.add(*key, 1, items) != 1 {
                return Err(invalid(format!(
                    "{} duplicate ring or insufficient capacity",
                    context()
                )));
            }
            l = l.preview(slot, Some(entry.gear));
        }
        let definition = |key: &u32| {
            items.get(key).ok_or_else(|| {
                invalid(format!(
                    "PlayerStatusParam {} missing ItemParam {key}",
                    self.status.id
                ))
            })
        };
        for (i, s) in self.belt.iter().enumerate() {
            if let Some(s) = s {
                let d = definition(&s.item_id)?;
                if !d.belt_equippable()
                    || s.quantity == 0
                    || bag.count(s.item_id) > 0
                    || bag.add(s.item_id, s.quantity, items) != s.quantity
                {
                    return Err(invalid(format!(
                        "PlayerStatusParam {} belt slot {i} invalid quantity or duplicate ItemParam {}",
                        self.status.id, s.item_id
                    )));
                }
                l.belt[i] = Some(d.belt_item());
            }
        }
        for key in self.additional.iter().flatten() {
            let d = definition(key)?;
            if d.spell_param_id >= 0 && l.spell.is_none() {
                l.spell = Some(*key);
            }
            if !d.internal_weapon() && !d.internal_armor() {
                bag.add(*key, 1, items);
            }
        }
        for s in &self.grants {
            let d = definition(&s.item_id)?;
            if !d.internal_weapon() && !d.internal_armor() {
                bag.add(s.item_id, s.quantity, items);
            }
        }
        let c = CharacterState::from_start(l, bag);
        c.validate_equipment().map_err(|e| {
            invalid(format!(
                "PlayerStatusParam {} invalid equipment: {e}",
                self.status.id
            ))
        })?;
        Ok(c)
    }
}
impl ItemParamRecord {
    pub fn belt_item(&self) -> BeltItem {
        BeltItem {
            id: self.id,
            icon_id: self.icon_id.max(0) as u32,
            max_num: self.max_num,
            special_reset: self.special_reset,
        }
    }
}

/// The same graph, reinforcement and stamina joins apply to visible weapons and empty hands.
pub struct WeaponTables {
    pub weapons: ParamFile,
    pub types: ParamFile,
    pub actions: ParamFile,
    pub motion: ParamFile,
    pub stamina: ParamFile,
    pub reinforcements: ParamFile,
    pub scaling: ParamFile,
}

impl WeaponTables {
    pub fn equip(&self, item: &ItemParamRecord) -> Result<EquippedWeapon> {
        use crate::{defense::ShieldSpec, morpheme_runtime::ExtraMotions};
        let Self {
            weapons,
            types,
            actions,
            motion,
            stamina,
            reinforcements,
            scaling,
        } = self;
        let key = |v: i32, field: &str| {
            u32::try_from(v)
                .map_err(|_| invalid(format!("ItemParam {} invalid {field} {v}", item.id)))
        };
        // Both slices below have been bounded to the last field before reading.
        fn number(bytes: &[u8], at: usize) -> Result<f32> {
            let value = f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            if value.is_finite() && value >= 0. {
                Ok(value)
            } else {
                Err(invalid(format!("invalid equipment value at {at}")))
            }
        }
        let id = key(item.weapon_param_id, "WeaponParam")?;
        let w = weapons.decode_row(id, &WeaponParamRecord::sotfs_paramdef())?;
        let record = WeaponParamRecord::from_param_row(&w)?;
        let model = key(w.req_i32("Weapon Model ID")?, "Weapon Model ID")?;
        let graph = ds2_formats::morpheme_network::WeaponGraphParams::read(weapons, types, id)?;
        let actions = ds2_formats::morpheme_network::WeaponActionCategoryParam::read(
            actions,
            graph.category,
        )?;
        let weapon_type = graph.weapon_type;
        let mut speeds = [[[1.; 2]; 7]; 3];
        let mut motions = [[0; 7]; 3];
        // The first two banks have ten actions each. Dual attacks
        // have their own three entries after the guard and parry.
        for (bank, indices) in [
            [0, 1, 2, 3, 4, 5, 6],
            [10, 11, 12, 13, 14, 15, 16],
            [52, 53, 54, 54, 52, 52, 52],
        ]
        .into_iter()
        .enumerate()
        {
            for (slot, i) in indices.into_iter().enumerate() {
                if let Ok((code, rates)) = actions.motion(motion, i) {
                    motions[bank][slot] = code;
                    speeds[bank][slot] = rates;
                }
            }
        }
        let class = if item.menu_icon_category == 1 {
            WeaponClass::Shield
        } else {
            WeaponClass::Other(weapon_type)
        };
        let extra = ExtraMotions::read(&actions, motion);
        let rid = key(record.reinforce_id, "WeaponReinforceParam")?;
        let reinforce = WeaponReinforceRecord::from_param_row(
            &reinforcements.decode_row(rid, &WeaponReinforceRecord::sotfs_paramdef())?,
        )?;
        let stats = WeaponStatsAffectRecord::from_param_row(&scaling.decode_row(
            key(reinforce.stats_affect_id, "WeaponStatsAffectParam")?,
            &WeaponStatsAffectRecord::sotfs_paramdef(),
        )?)?;
        let spec = WeaponSpec::from_records(&record, &reinforce, &stats, 0).uninfused();
        let def = reinforcements
            .table()
            .row_bytes(reinforcements.as_bytes(), rid, 120)?;
        let guard = ShieldSpec {
            physical_percent: number(def, 80)?,
            elemental_percent: (number(def, 84)?
                + number(def, 88)?
                + number(def, 92)?
                + number(def, 96)?)
                / 4.,
            stability: number(def, 116)?,
            ..Default::default()
        };
        let cost_id = key(
            w.req_i32("Weapon Stamina Cost ID")?,
            "WeaponStaminaCostParam",
        )?;
        let mut costs = [[0.; 10]; 3];
        let cost_row = stamina
            .table()
            .row_bytes(stamina.as_bytes(), cost_id, 120)?;
        for (i, cost) in costs.iter_mut().flatten().enumerate() {
            *cost = number(cost_row, 4 * i)?;
        }
        if !spec.weight.is_finite()
            || !spec.base_damage.physical.is_finite()
            || !record.stamina_cost.is_finite()
            || record.stamina_cost <= 0.
        {
            return Err(invalid(format!("invalid weapon {id}")));
        }
        Ok(EquippedWeapon {
            extra,
            graph,
            id,
            item_id: item.id,
            name: if class.is_shield() {
                "Shield"
            } else {
                "Weapon"
            },
            model,
            class,
            spec,
            guard,
            stamina: record.stamina_cost,
            costs,
            speeds,
            motions,
        })
    }
}
