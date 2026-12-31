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
                let context = format!("{owner} grant_groups[{i}] PlayerStatusItemParam {key}");
                let group = groups
                    .get(key)
                    .ok_or_else(|| invalid(format!("{context} missing")))?;
                for (j, s) in stacks::<20>(group, 0, &context, "items")?
                    .into_iter()
                    .enumerate()
                {
                    if let Some(s) = s {
                        item(&s.item_id, &context, j)?;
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
    pub fn internal_armor(&self) -> bool {
        self.armor_param_id >= 0 && self.sort_id == 0 && self.flags[2] & 8 == 0
    }
}
