use super::*;
use crate::equipment::param_rows as rows;
use ds2_formats::{FmgTable, MsbFile, ParamFile, RegulationKeyConfig, unwrap_regulation_ctr};

type LoadResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("validated PARAM row width"))
}
fn position(b: &[u8]) -> Vec3 {
    Vec3::from_array([0, 4, 8].map(|i| f32::from_bits(word(b, i))))
}
fn label(t: &FmgTable, id: u32) -> Option<Label> {
    Some(Label {
        id,
        text: t.lookup(id)?.to_owned(),
    })
}

// Engine KeyGuideParam roles. These are replaceable PARAM slots, not FMG,
// bonfire, map object, generator or event IDs.
#[derive(Clone, Copy)]
pub struct GuideRoles {
    pub light: u32,
    pub rest: u32,
}
impl Default for GuideRoles {
    fn default() -> Self {
        Self {
            light: 900,
            rest: 901,
        }
    }
}
pub(super) const BUY: i32 = 2;
pub(super) const LEAVE: i32 = 8;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeneratorLocation {
    pub position: Vec3,
    pub rotation_deg: Vec3,
    pub inherit_instance_id: u32,
}

type Gate = ([u8; 4], [u32; 3]);
fn gate(r: &[u8]) -> Gate {
    (
        [r[0], r[1], r[2], r[3]],
        [word(r, 4), word(r, 8), word(r, 12)],
    )
}

#[derive(Default)]
pub struct MapScripts {
    pub event: Option<EsdFile>,
    pub talk: Option<EsdFile>,
    pub bonfires: Map<u32, Vec3>,
    pub generators: Map<u32, Vec3>,
    pub objects: Map<u32, Vec3>,
    pub roles: GuideRoles,
    pub items: Map<u32, ItemParamRecord>,
    pub item_lots: Map<u32, ItemLotRecord>,
    pub npc_events: Map<u32, NpcEventRecord>,
    pub shop_lineup: Map<u32, ShopLineupRecord>,
    pub flask_levels: Vec<u32>,
    pub(super) common_floats: Map<u32, f32>,
    pub(super) common_ints: Map<u32, i32>,
    pub(super) npc_info: Map<u32, [i32; 6]>,
    pub(super) item_names: Map<u32, Label>,
    pub(super) events: Vec<Event>,
    pub(super) object_guides: Map<u32, u32>,
    pub(super) guides: Map<u32, (Label, f32, f32)>,
    pub(super) flag_list: Map<u32, u32>,
    pub talk_animations: Map<u32, i32>,
    pub(super) messages: Map<u32, (Label, bool)>,
    pub(super) menus: Map<u32, Vec<Choice>>,
    pub(super) windows: Map<u32, Label>,
    pub(super) answers: Vec<Choice>,
    pub(super) fire_menu: Vec<Choice>,
    pub(super) regions: Map<u32, (Vec3, Vec3, f32)>,
    pub locations: Map<u32, GeneratorLocation>,
    gates: Map<u32, Gate>,
    stop_gates: Map<u32, Gate>,
}
impl MapScripts {
    pub(super) fn read_talk_row(&mut self, id: u32, r: &[u8]) -> u32 {
        if r.len() >= 12 {
            let action = word(r, 8) as i32;
            if action >= 0 {
                self.talk_animations.insert(id, action);
            }
        }
        if r.len() >= 8 && word(r, 4) != 0 {
            word(r, 4)
        } else {
            word(r, 0)
        }
    }

    pub(super) fn origin(&self, event: Event) -> Option<&Vec3> {
        if event.talk {
            &self.generators
        } else {
            &self.objects
        }
        .get(&event.owner)
    }
    pub(super) fn load_npc_info(&mut self, table: &ParamFile) {
        self.npc_info = rows(table, 48)
            .map(|(id, r)| (id, std::array::from_fn(|i| word(r, 24 + i * 4) as i32)))
            .collect();
    }
    /// Supply the same decompressed VFS reader used by the map loader.
    pub fn load(
        map: &str,
        language: &str,
        mut read: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> LoadResult<Self> {
        let mut scripts = Self::default();
        for (kind, out) in [("event", &mut scripts.event), ("talk", &mut scripts.talk)] {
            if let Some(bytes) = read(&format!("ezstate/{kind}_{map}.esd")) {
                *out = Some(EsdFile::parse(&bytes)?);
            }
        }
        if scripts.event.is_none() && scripts.talk.is_none() {
            return Err("no map ESD files".into());
        }
        let mut required = |path: &str| read(path).ok_or_else(|| format!("missing {path}"));
        let msb = MsbFile::parse(&required(&format!("map/{map}/{map}.msb"))?)?;
        let regulation = unwrap_regulation_ctr(
            &required("enc_regulation.bnd.dcx")?,
            &RegulationKeyConfig::from_env()?,
        )?;
        let mut text = |name: &str| -> LoadResult<_> {
            Ok(FmgTable::parse(&required(&format!(
                "menu/text/{language}/{name}.fmg"
            ))?)?)
        };
        scripts.item_names = text("itemname")?
            .iter()
            .map(|(id, t)| (id, Label { id, text: t.into() }))
            .collect();
        let guide = text("keyguide")?;
        let windows = text("mapevent")?;
        scripts.windows = windows
            .iter()
            .map(|(id, t)| {
                (
                    id,
                    Label {
                        id,
                        text: t.to_owned(),
                    },
                )
            })
            .collect();
        let common = text("common")?;
        // The two-answer window uses the first pair in the second common
        // section. Keep the FMG keys with the localized strings.
        let mut common_sections = common
            .strings
            .keys()
            .map(|id| id / 100)
            .collect::<BTreeSet<_>>()
            .into_iter();
        if let Some(section) = common_sections.nth(1) {
            scripts.answers = common
                .iter()
                .filter(|(id, _)| id / 100 == section)
                .take(2)
                .enumerate()
                .map(|(index, (id, t))| Choice {
                    result: index as i32 + 1,
                    label: Label {
                        id,
                        text: t.to_owned(),
                    },
                })
                .collect();
        }
        let fire = text("bofire")?;
        let npc = text("npcmenu")?;
        let lines = if scripts.talk.is_some() {
            Some(text(&format!("talk/{map}"))?)
        } else {
            None
        };
        let mut table = |name: &str| -> LoadResult<_> {
            let path = format!("{name}.param");
            if let Some(b) = read(&format!("param/{path}")) {
                return Ok(ParamFile::parse(&b)?);
            }
            Ok(ParamFile::parse(&regulation.entry_bytes_by_path(&path)?)?)
        };
        scripts.items = ItemParamRecord::parse(&table("ItemParam")?, &table("ItemTypeParam")?);
        for name in [
            "ItemLotParam2_Other",
            "ItemLotParam2_Chr",
            "ItemLotParam2_SvrEvent",
        ] {
            scripts
                .item_lots
                .extend(ItemLotRecord::parse(&table(name)?));
        }
        if let Ok(extra) = table("ItemLotParam") {
            scripts.item_lots.extend(ItemLotRecord::parse(&extra));
        }
        scripts.flask_levels =
            join_flask_levels(&mut scripts.items, &table("EstusFlaskLvDataParam")?);
        scripts.common_floats = rows(&table("EventCommonParamFloat")?, 4)
            .map(|(id, r)| (id, f32::from_bits(word(r, 0))))
            .collect();
        if let Ok(t) = table("EventCommonParam") {
            scripts.common_ints = rows(&t, 4).map(|(id, r)| (id, word(r, 0) as i32)).collect();
        }
        scripts.load_npc_info(&table("NpcInfoParam")?);
        for (id, r) in rows(&table("KeyGuideParam")?, 12) {
            if let Some(l) = label(&guide, word(r, 0)) {
                scripts.guides.insert(
                    id,
                    (l, f32::from_bits(word(r, 4)), f32::from_bits(word(r, 8))),
                );
            }
        }
        scripts.flag_list = rows(&table("EventFlagListParam")?, 4)
            .map(|(id, r)| (id, word(r, 0)))
            .collect();
        scripts.npc_events = NpcEventRecord::parse(&table("NpcEventParam")?);
        scripts.shop_lineup = ShopLineupRecord::parse(&table("ShopLineupParam")?);
        let fires = table("MapObjectBonfireParam")?;
        // The first bofire section and the NPC menu share a section origin.
        if let Some((&base, _)) = fire.strings.first_key_value() {
            scripts.fire_menu = [2, 1, 3, 4, LEAVE]
                .into_iter()
                .filter_map(|result| {
                    Some(Choice {
                        result,
                        label: label(&fire, base.checked_add(result as u32)?)?,
                    })
                })
                .collect();
            scripts.menus = scripts
                .npc_events
                .iter()
                .map(|(&id, event)| (id, event.menu(&npc, base)))
                .collect();
        }
        let mut param = |name: &str| -> LoadResult<_> {
            let path = format!("param/{name}_{map}.param");
            Ok(ParamFile::parse(
                &read(&path).ok_or_else(|| format!("missing {path}"))?,
            )?)
        };
        let instances = param("mapobjectinstanceparam")?;
        let mut prefabs = Map::new();
        for obj in &msb.objects {
            let Ok(row) = instances
                .table()
                .row_bytes(instances.as_bytes(), obj.instance_id, 25)
            else {
                continue;
            };
            scripts.objects.insert(obj.instance_id, obj.translation);
            let control = word(row, 0);
            if row[24] == 7 && fires.table().find_row(control).is_some() {
                scripts.bonfires.insert(control, obj.translation);
            }
        }
        if let Some(lines) = lines {
            let table = param("npctalkparam")?;
            // Use the widest available prefix even for shortened mod rows.
            let mut talk_rows = Map::new();
            for size in [4, 8, 12, 14] {
                talk_rows.extend(rows(&table, size));
            }
            for (id, r) in talk_rows {
                let text = scripts.read_talk_row(id, r);
                if let Some(l) = label(&lines, text) {
                    scripts
                        .messages
                        .insert(id, (l, r.get(13).is_some_and(|&b| b != 0)));
                }
            }
            scripts.read_generators(&param("generatorlocation")?, &param("generatorparam")?);
        }
        if let Ok(loc) = param("eventlocation") {
            for (id, r) in rows(&loc, 40) {
                if r[24] == 3 {
                    scripts.regions.insert(
                        id,
                        (
                            position(r),
                            position(&r[28..]),
                            f32::from_bits(word(r, 16)).to_radians(),
                        ),
                    );
                }
            }
        }
        scripts.read_events(&param("eventparam")?);
        for obj in msb.objects {
            if !scripts.objects.contains_key(&obj.instance_id) {
                continue;
            }
            let guide = prefabs.entry(obj.model_name).or_insert_with_key(|model| {
                read(&format!("prefabeditor/{model}.pfbbin")).and_then(|bytes| prefab_guide(&bytes))
            });
            if let Some(id) = *guide {
                scripts.object_guides.insert(obj.instance_id, id);
            }
        }
        Ok(scripts)
    }
    pub(super) fn file(&self, e: Event) -> Option<&EsdFile> {
        if e.talk {
            self.talk.as_ref()
        } else {
            self.event.as_ref()
        }
    }
    /// Placement discovery also works without localized text or executable ESDs.
    pub fn from_generator_tables(
        locations: &ParamFile,
        generators: &ParamFile,
        events: &ParamFile,
    ) -> Self {
        let mut scripts = Self::default();
        scripts.read_generators(locations, generators);
        scripts.read_events(events);
        scripts
    }

    fn read_generators(&mut self, locations: &ParamFile, generators: &ParamFile) {
        for (id, r) in rows(locations, 12) {
            let position = position(r);
            self.generators.insert(id, position);
            self.locations.insert(
                id,
                GeneratorLocation {
                    position,
                    rotation_deg: Vec3::ZERO,
                    inherit_instance_id: 0,
                },
            );
        }
        for (id, r) in rows(locations, 32) {
            if let Some(loc) = self.locations.get_mut(&id) {
                loc.rotation_deg = position(&r[12..]);
                loc.inherit_instance_id = word(r, 28);
            }
        }
        self.gates = rows(generators, 28)
            .map(|(id, r)| (id, gate(&r[12..])))
            .collect();
        self.stop_gates = rows(generators, 44)
            .filter(|(_, r)| r[29..32] != [0; 3])
            .map(|(id, r)| (id, gate(&r[28..])))
            .collect();
    }

    fn read_events(&mut self, events: &ParamFile) {
        for (id, r) in rows(events, 13) {
            let owner = word(r, 4);
            let talk = r[10] == 1;
            let fire = (r[11] == 4).then(|| u32::from(u16::from_le_bytes([r[8], r[9]])));
            if r[10] > 1 || (talk && !self.generators.contains_key(&owner)) {
                continue;
            }
            self.events.push(Event {
                id,
                owner,
                group: word(r, 0),
                talk,
                fire,
                external: r[11] == 3,
            });
        }
    }

    pub fn talk_generators(&self) -> BTreeSet<u32> {
        self.events
            .iter()
            .filter(|e| e.talk)
            .map(|e| e.owner)
            .collect()
    }

    pub fn enabled(&self, id: u32, w: &EzStateWorld) -> bool {
        self.gates.get(&id).is_none_or(|g| Self::eval_gate(g, w))
            && !self
                .stop_gates
                .get(&id)
                .is_some_and(|g| Self::eval_gate(g, w))
    }
    fn eval_gate((types, args): &Gate, w: &EzStateWorld) -> bool {
        let [a, b, c] = [0, 1, 2].map(|i| match types[i + 1] {
            1 => true,
            7 => w.flags.read(args[i]) != 0,
            8 => w.flags.read(args[i]) == 0,
            13 => w.completed.contains(&args[i]),
            _ => false,
        });
        match types[0] {
            0 => a,
            1 => a && b,
            2 => a || b,
            3 => a && b && c,
            4 => a || b || c,
            5 => (a && b) || c,
            6 => (a || b) && c,
            _ => false,
        }
    }
    pub(super) fn fire_guide(&self, id: u32, w: &EzStateWorld) -> Option<(u32, u32)> {
        self.bonfires.get(&id)?;
        Some((
            id,
            if w.bonfire.lit.read(id) == 0 {
                self.roles.light
            } else {
                self.roles.rest
            },
        ))
    }
    pub(super) fn prompt(
        &self,
        e: Event,
        entity: u32,
        key: u32,
        player: Vec3,
    ) -> Option<(f32, Label)> {
        let origin = if e.fire.is_some() {
            self.bonfires.get(&entity)
        } else if e.talk {
            self.generators.get(&entity)
        } else {
            self.objects.get(&entity)
        }?;
        let (label, radius, height) = self.guides.get(&key)?;
        let delta = player - *origin;
        let d = delta.length_squared();
        let inside = if *height > 0. {
            delta.y.abs() <= *height && delta.x * delta.x + delta.z * delta.z <= radius * radius
        } else {
            d <= radius * radius
        };
        inside.then(|| (d, label.clone()))
    }
}

// PFBB EventAction 5015 has one FormDesign argument (guide row, action).
// Require the complete aligned action -> chunk -> blob pointer chain.
fn prefab_guide(bytes: &[u8]) -> Option<u32> {
    if !bytes.starts_with(b"PFBBFRPG2") {
        return None;
    }
    let deref = |record: &[u8]| {
        let at = usize::try_from(u64::from_le_bytes(record.get(8..16)?.try_into().ok()?)).ok()?;
        bytes.get(at..)?.get(..16)
    };
    bytes.windows(16).step_by(8).find_map(|a| {
        if word(a, 0) != 5015 || word(a, 4) != 1 {
            return None;
        }
        let chunk = deref(a)?;
        if word(chunk, 0) != 0 {
            return None;
        }
        let blob = deref(chunk)?;
        if word(blob, 0) != 8 {
            return None;
        }
        Some(word(deref(blob)?, 0))
    })
}

#[derive(Clone, Debug, Default)]
pub struct NpcEventRecord {
    pub id: u32,
    pub menu_flags: [u8; 4],
    pub shop_start: u32,
    pub shop_end: u32,
    pub event_flag: u32,
    pub offer_item: u32,
    pub trade_start: u32,
    pub gesture_item: u32,
    pub name_id: u16,
    pub menu_type: u8,
    pub event_value_change_type: u8,
    pub event_value_id: u32,
    pub ladder_start: u32,
    pub ladder_end: u32,
    pub trade_end: u32,
}
impl NpcEventRecord {
    pub(super) fn menu(&self, npc: &FmgTable, base: u32) -> Vec<Choice> {
        // NpcEventParam gate, ESD result, localized FMG section offset.
        // The level-up branch returns 21 but uses the nineteenth label.
        [
            (self.menu_flags[0] & 1 != 0, BUY, 2),
            (self.menu_flags[3] & 4 != 0, 21, 19),
            (self.menu_flags[3] & 1 != 0, 16, 16),
            (true, 17, 17),
        ]
        .into_iter()
        .filter(|&(enabled, _, _)| enabled)
        .filter_map(|(_, result, offset)| {
            Some(Choice {
                result,
                label: label(npc, base.checked_add(offset)?)?,
            })
        })
        .collect()
    }

    pub fn parse(p: &ParamFile) -> Map<u32, Self> {
        if p.table().param_type != "NPC_EVENT_PARAM" {
            return Map::new();
        }
        rows(p, 48)
            .map(|(id, r)| {
                (
                    id,
                    Self {
                        id,
                        menu_flags: r[..4].try_into().unwrap(),
                        shop_start: word(r, 4),
                        shop_end: word(r, 8),
                        event_flag: word(r, 12),
                        offer_item: word(r, 16),
                        trade_start: word(r, 20),
                        gesture_item: word(r, 24),
                        name_id: word(r, 28) as u16,
                        menu_type: r[30],
                        event_value_change_type: r[31],
                        event_value_id: word(r, 32),
                        ladder_start: word(r, 36),
                        ladder_end: word(r, 40),
                        trade_end: word(r, 44),
                    },
                )
            })
            .collect()
    }
}
#[derive(Clone, Debug, Default)]
pub struct ShopLineupRecord {
    pub id: u32,
    pub item_id: u32,
    pub price: i32,
    pub sale_start_flag: i32,
    pub sale_end_flag: i32,
    pub sale_start_item: u32,
    pub sale_end_item: u32,
    pub sort_id: u32,
    pub price_rate: f32,
    pub stock: i8,
}
impl ShopLineupRecord {
    pub fn parse(p: &ParamFile) -> Map<u32, Self> {
        if p.table().param_type != "SHOP_LINEUP_PARAM" {
            return Map::new();
        }
        rows(p, 36)
            .map(|(id, r)| {
                (
                    id,
                    Self {
                        id,
                        item_id: word(r, 0),
                        price: word(r, 4) as i32,
                        sale_start_flag: word(r, 8) as i32,
                        sale_end_flag: word(r, 12) as i32,
                        sale_start_item: word(r, 16),
                        sale_end_item: word(r, 20),
                        sort_id: word(r, 24),
                        price_rate: f32::from_bits(word(r, 28)),
                        stock: r[32] as i8,
                    },
                )
            })
            .collect()
    }
}
