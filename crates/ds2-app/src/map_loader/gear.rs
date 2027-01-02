use super::*;
use anyhow::{Result, ensure};
use ds2_core::equipment::*;
use ds2_core::morpheme_runtime::{ActionDispatchResolver, ActionKind, HandButton};
use ds2_formats::{ParamFile, RegulationKeyConfig, unwrap_regulation_ctr};

pub(super) const ARMOR_PATHS: [(&str, &str); 4] =
    [("head", "hd"), ("body", "bd"), ("arm", "am"), ("leg", "lg")];

type Mesh = (String, Flver2);
#[derive(Clone, Debug)]
struct ArmorOverride {
    original: [Option<u32>; 4],
    temporary: [u32; 4],
}

#[derive(Clone, Debug)]
pub struct Kit {
    pub character: CharacterState,
    pub level_up_costs: ds2_core::stats::LevelUpCostTable,
    face_masks: HashMap<u32, u64>,
    pub start: PlayerStartRecord,
    armor: Option<ArmorSwap>,
    ring: Option<(Option<u32>, u32)>,
    armor_override: Option<ArmorOverride>,
    developer_parts: Vec<(u32, Mesh)>,
    hidden_body: Vec<(u32, Mesh)>,
    spare_parts: Vec<(u32, Mesh)>,
    pub catalog: InventoryCatalog,
    pub consumables: ds2_core::item_use::Consumables,
    items: HashMap<(bool, u32), Mesh>,
    peaks: HashMap<(u32, String), u32>,
    // Only dynamic textures need eviction. Startup textures include the face,
    // base parts and shared skin, which must survive a loadout change.
    dynamic_textures: HashMap<String, Vec<u32>>,
}

pub(super) fn row(file: &ParamFile, id: u32, size: usize) -> Result<&[u8]> {
    Ok(file.table().row_bytes(file.as_bytes(), id, size)?)
}
/// Prefer the player variant, but some armor records only ship the other cut.
fn part_path(vfs: &VirtualFileSystem, dir: &str, prefix: &str, model: u32, armor: bool) -> String {
    if armor && let Some(path) = part_path_for_gender(vfs, dir, prefix, model, 'm') {
        return path;
    }
    format!("model/parts/{dir}/{prefix}_{model:04}_m.bnd")
}

pub(super) fn part_path_for_gender(
    vfs: &VirtualFileSystem,
    dir: &str,
    prefix: &str,
    model: u32,
    preferred: char,
) -> Option<String> {
    [preferred, if preferred == 'm' { 'f' } else { 'm' }]
        .into_iter()
        .map(|g| format!("model/parts/{dir}/{prefix}_{model:04}_{g}.bnd"))
        .find(|path| vfs.resolve_layer(path).is_ok())
}

pub(super) fn equip_interfere_group_masks(row: &[u8]) -> (u64, u64) {
    let (mut cull, mut show) = (0, 0);
    if let Some(actions) = row.get(8..72) {
        for (group, action) in actions.iter().enumerate() {
            match action {
                1 => cull |= 1 << group,
                2 => show |= 1 << group,
                _ => {}
            }
        }
    }
    (cull, show)
}
pub(super) fn helmet_face_hair_display_mask(row: &[u8]) -> u64 {
    let (cull, show) = equip_interfere_group_masks(row);
    !cull | show
}
pub(super) fn helmet_mask(mask: &[u8]) -> (bool, bool) {
    let visible = helmet_face_hair_display_mask(mask);
    let hidden = |a: u32, b: u32| visible & ((1u64 << a) | (1u64 << b)) == 0;
    let face = hidden(28, 29);
    (face, face || hidden(51, 55))
}

#[test]
fn helmet_group_actions() {
    let mut row = [0; 72];
    for g in [51, 55, 57] {
        row[8 + g] = 1;
    }
    row[8 + 63] = 2;
    assert_eq!(helmet_mask(&row), (false, true));
    assert_eq!(equip_interfere_group_masks(&row).1, 1 << 63);
    let vis = helmet_face_hair_display_mask(&row);
    for g in [28, 29, 61, 63] {
        assert_ne!(vis & (1u64 << g), 0);
    }
    for g in [51, 55, 57] {
        assert_eq!(vis & (1u64 << g), 0);
    }
    row[36..38].fill(1);
    row[59..68].fill(1);
    assert_eq!(helmet_mask(&row), (true, true));
}

pub(super) fn item_grip(mesh: &Flver2) -> Mat4 {
    mesh.socket_world_matrix(1, &mesh.compute_bind_pose_matrices())
        .filter(|g| g.is_finite() && g.determinant().abs() > 1e-6)
        .map_or(Mat4::IDENTITY, |g| g.inverse())
}

impl Kit {
    pub(super) fn load(vfs: &VirtualFileSystem) -> Result<Self> {
        let cfg = RegulationKeyConfig::from_env()
            .context("Set DS2_REGULATION_AES_KEY to load retail equipment")?;
        let archive = unwrap_regulation_ctr(&vfs.read_regulation()?, &cfg)?;
        Self::from_regulation(vfs, &archive, None)
    }

    pub fn from_regulation(
        vfs: &VirtualFileSystem,
        archive: &Bnd4Archive,
        key: Option<u32>,
    ) -> Result<Self> {
        let table = |name: &str, kind: &str, width: usize| -> Result<ParamFile> {
            let path = format!("{name}Param.param");
            let bytes = load_regulation_entry(vfs, archive, &path).with_context(|| path.clone())?;
            let file = ParamFile::parse(&bytes).with_context(|| path.clone())?;
            validate_table(&file, kind, width).with_context(|| path)?;
            Ok(file)
        };
        let weapons = table("Weapon", "WEAPON_PARAM", 188)?;
        let reinforcements = table("WeaponReinforce", "WEAPON_REINFORCE_PARAM", 244)?;
        let scaling = table("WeaponStatsAffect", "WEAPON_STATS_AFFECT_PARAM", 404)?;
        let types = table("WeaponType", "WEAPON_TYPE_PARAM", 316)?;
        let actions = table("WeaponActionCategory", "WEAPON_ACTION_CATEGORY_PARAM", 256)?;
        let motion = table("WeaponAttackMotion", "WEAPON_ATTACK_MOTION_PARAM", 80)?;
        let stamina = table("WeaponStaminaCost", "WEAPON_STAMINA_COST_PARAM", 256)?;
        let mut definitions = ItemParamRecord::parse_with_usage(
            &table("Item", "ITEM_PARAM", 84)?,
            &table("ItemType", "ITEM_TYPE_PARAM", 28)?,
            &table("ItemUsage", "ITEM_USAGE_PARAM", 8)?,
        );
        let levels = join_flask_levels(
            &mut definitions,
            &table("EstusFlaskLvData", "ESTUS_FLASK_LV_DATA_PARAM", 8)?,
        );
        let data = PlayerStartData::decode(
            &table("PlayerStatus", "PLAYER_STATUS_PARAM", 296)?,
            &table("PlayerStatusItem", "PLAYER_STATUS_ITEM_PARAM", 120)?,
            &definitions,
            &weapons,
            &types,
        )?;
        let start = data.select(key)?.clone();
        let weapon_tables = WeaponTables {
            weapons,
            types,
            actions,
            motion,
            stamina,
            reinforcements,
            scaling,
        };
        let armor = table("Armor", "ARMOR_PARAM", 84)?;
        let ar = table("ArmorReinforce", "ARMOR_REINFORCE_PARAM", 116)?;
        let masks = table("EquipInterfere", "EQUIP_INTERFERE_PARAM", 148)?;
        let damage = table("PlayerDamage", "DAMAGE_PARAM", 124)?;
        let subs = load_regulation_entry(vfs, archive, "SpEffectMustSub.emevd")?;
        let scripts = |name: &str| -> Result<_> {
            let bytes = load_regulation_entry(vfs, archive, name)?;
            Ok(ds2_formats::sp_effect::decode_all_sp_effects(
                &bytes,
                Some(&subs),
            ))
        };
        let armor_events = scripts("SpEffectArmor.emevd")?;
        let passive = |data: &std::collections::BTreeMap<u32, _>, id: u32| {
            data.get(&id)
                .map(|script| {
                    RingEffectModifiers::from_sp_effect_passive(script, |key| {
                        let d = row(&damage, key, 16).ok()?;
                        Some(u16::from_le_bytes([d[12], d[13]]) as f32)
                    })
                })
                .unwrap_or_default()
        };
        let unarmed = weapon_tables
            .equip(&definitions[&data.unarmed.item_id])
            .with_context(|| {
                format!(
                    "unarmed ItemParam {} WeaponParam {}",
                    data.unarmed.item_id, data.unarmed.weapon_param_id
                )
            })?;
        ensure!(
            unarmed.motions[0][..4].iter().all(|&id| id != 0)
                && unarmed.extra.left.iter().all(|m| m.0 != 0),
            "unarmed WeaponAttackMotion references missing"
        );
        let mut face_masks = HashMap::new();
        let decorate = |mut piece: ArmorParamRecord,
                        d: &ds2_formats::DecodedParamRow,
                        face_masks: &mut HashMap<u32, u64>| {
            piece.effect = passive(&armor_events, piece.item_id);
            if piece.slot_category == 1
                && let Ok(key) = d.req_u32("Equip Interfere ID")
                && let Ok(mask) = row(&masks, key, 72)
            {
                (piece.hide_face, piece.hide_hair) = helmet_mask(mask);
                face_masks.insert(piece.id, helmet_face_hair_display_mask(mask));
            }
            piece
        };
        let rings = table("Ring", "RING_PARAM", 16)?;
        let effects = scripts("SpEffectRing.emevd")?;
        let mut text = ds2_formats::FmgCatalog::new();
        let english = |path: &str| -> Result<_> {
            Ok(ds2_formats::FmgTable::parse(
                &vfs.read_localized_text("english", path)?,
            )?)
        };
        let names = english("itemname.fmg");

        if let Ok(t) = names {
            text.add_names_table(t);
        }
        if let Ok(t) = english("detailedexplanation.fmg") {
            text.add_descriptions_table(t);
        }
        let mut catalog = InventoryCatalog::default();
        let mut add = |gear: Gear, model: u32, id: u32| {
            let key = gear.id();
            catalog.0[gear.group()].push(InventoryItem {
                gear,
                model,
                name: text.display_name(key, id),
                description: text.item_description(key).unwrap_or_default().to_owned(),
            });
        };
        for (&id, d) in &definitions {
            if d.internal_weapon() {
                continue;
            }
            if d.weapon_param_id >= 0
                && let Ok(w) = weapon_tables.equip(d)
            {
                add(Gear::Hand(w), w.model, id);
            }
            if let Ok(key) = u32::try_from(d.armor_param_id)
                && let Ok(decoded) = armor.decode_row(key, &ArmorParamRecord::sotfs_paramdef())
                && let Ok(mut piece) = ArmorParamRecord::from_param_row(&decoded)
                && (1..=4).contains(&piece.slot_category)
                && let Ok(model) = decoded.req_u32("Armor Set ID")
                && let Ok(row) =
                    ar.decode_row(piece.reinforce_id, &ArmorReinforceRecord::sotfs_paramdef())
                && let Ok(def) = ArmorReinforceRecord::from_param_row(&row)
            {
                piece.item_id = id;
                add(
                    Gear::Armor((decorate(piece, &decoded, &mut face_masks), def)),
                    model,
                    id,
                );
            }
            if let Ok(key) = u32::try_from(d.ring_param_id)
                && let Ok(row) = rings.decode_row(key, &RingParamRecord::sotfs_paramdef())
                && let Ok(mut piece) = RingParamRecord::from_param_row(&row)
            {
                piece.item_id = id;
                add(Gear::Ring((piece, passive(&effects, id))), 0, id);
            }
        }
        for (&id, d) in &definitions {
            if d.internal_weapon() || d.internal_armor() {
                continue;
            }
            let gear = Gear::Belt(d.belt_item());
            let item = InventoryItem {
                gear,
                model: 0,
                name: text.display_name(id, id),
                description: text.item_description(id).unwrap_or_default().to_owned(),
            };
            if d.belt_equippable() {
                catalog.0[6].push(item.clone());
            }
            catalog.1.insert(id, item);
        }
        for items in &mut catalog.0 {
            items.sort_by_key(|i| i.gear.id());
        }
        let character = start.instantiate(unarmed, &definitions, &catalog, levels)?;
        for slot in &mut catalog.0[1..5] {
            slot.retain(|i| !definitions[&i.gear.id()].internal_armor());
        }
        let shields = catalog.0[0]
            .iter()
            .filter(|i| matches!(i.gear,Gear::Hand(w) if w.class.is_shield()))
            .count();
        println!(
            "Inventory: {} weapons, {shields} shields, {} armor, {} rings",
            catalog.0[0].len() - shields,
            catalog.0[1..5].iter().map(Vec::len).sum::<usize>(),
            catalog.0[5].len()
        );
        Ok(Self {
            level_up_costs: ds2_core::stats::LevelUpCostTable::parse(&table(
                "PlayerLevelUpSouls",
                "CHR_LEVEL_UP_SOULS_PARAM",
                12,
            )?),
            consumables: ds2_core::item_use::Consumables {
                items: definitions,
                active_item_effects: scripts("SpEffectActiveItem.emevd")?,
                agility_speeds: AgilitySpeedTable::parse(&table(
                    "PhysicalStatsPerLevelStatValues",
                    "PHYS_STATS_PER_LEVEL_STAT_PARAM",
                    148,
                )?),
                limits: EstusMaxReinforceRecord::parse(&table(
                    "EstusFlaskMaxReinforce",
                    "ESTUS_FLASK_MAX_REINFORCE_PARAM",
                    4,
                )?)
                .into_values()
                .next()
                .context("missing reinforcement limits")?,
            },
            character,
            start,
            armor: None,
            face_masks,
            ring: None,
            armor_override: None,
            developer_parts: vec![],
            catalog,
            hidden_body: vec![],
            spare_parts: vec![],
            items: HashMap::new(),
            peaks: HashMap::new(),
            dynamic_textures: HashMap::new(),
        })
    }
    pub(super) fn meshes(
        &mut self,
        vfs: &VirtualFileSystem,
        mut read: impl FnMut(&[&str]) -> Option<Mesh>,
    ) -> Result<()> {
        for w in self
            .character
            .loadout()
            .right
            .iter()
            .chain(&self.character.loadout().left)
            .flatten()
        {
            let shield = w.class.is_shield();
            let (dir, prefix) = if shield {
                ("shield", "sd")
            } else {
                ("weapon", "wp")
            };
            if self.items.contains_key(&(shield, w.model)) {
                continue;
            }
            let path = format!("model/parts/{dir}/{prefix}_{}_m.bnd", w.model);
            self.items.insert(
                (shield, w.model),
                read(&[&path]).with_context(|| path.clone())?,
            );
        }
        if self.character.dev_tools() == DevTools::Enabled
            && let Some((armor, parts)) = self.catalog.discover_armor(|i, item| {
                let (dir, prefix) = ARMOR_PATHS[i];
                let path = part_path_for_gender(vfs, dir, prefix, item.model, 'm')?;
                let mesh = read(&[&path])?;
                if !mesh
                    .1
                    .meshes
                    .iter()
                    .any(|m| !m.vertices.is_empty() && !m.face_sets.is_empty())
                {
                    return None;
                }
                Some((item.gear.id(), mesh))
            })
        {
            self.armor = Some(armor);
            self.developer_parts = parts;
        }
        Ok(())
    }
    pub(super) fn armor_path(&self, vfs: &VirtualFileSystem, index: usize) -> Option<String> {
        let item = self
            .catalog
            .get(self.character.loadout().equipped(index + 6)?)?;
        let (dir, prefix) = ARMOR_PATHS[index];
        Some(part_path(vfs, dir, prefix, item.model, true))
    }
    pub fn toggle_ring(&mut self) -> bool {
        if self.character.dev_tools() != DevTools::Enabled {
            return false;
        }
        if let Some((previous, id)) = self.ring.take() {
            if self.character.equip(&self.catalog, 10, previous).is_err() {
                let _ = self.character.equip(&self.catalog, 10, None);
            }
            self.character.return_loan(id);
            return true;
        }
        let Some((ring, _)) = self.catalog.load_ring(self.character.loadout()) else {
            return false;
        };
        let id = ring.item_id;
        let previous = self.character.loadout().equipped(10).map(Gear::id);
        self.character.lend(id, &self.consumables.items);
        if self.character.equip(&self.catalog, 10, Some(id)).is_err() {
            self.character.return_loan(id);
            return false;
        }
        self.ring = Some((previous, id));
        true
    }
    pub fn toggle_armor(&mut self, armor: &ArmorSwap) -> bool {
        if self.character.dev_tools() != DevTools::Enabled {
            return false;
        }
        if let Some(active) = self.armor_override.take() {
            for (i, id) in active.original.into_iter().enumerate() {
                if self.character.equip(&self.catalog, 6 + i, id).is_err() {
                    let _ = self.character.equip(&self.catalog, 6 + i, None);
                }
                self.character.return_loan(active.temporary[i]);
            }
            return true;
        }
        // Stage only the initial grant. Restoration works on the live character,
        // so intervening purchases, levels and consumable use survive.
        let mut next = self.character.clone();
        let mut temporary = [0; 4];
        for (i, piece) in armor.0.iter().enumerate() {
            let Some((a, _)) = piece else { return false };
            next.lend(a.item_id, &self.consumables.items);
            if next.equip(&self.catalog, 6 + i, Some(a.item_id)).is_err() {
                return false;
            }
            temporary[i] = a.item_id;
        }
        self.armor_override = Some(ArmorOverride {
            original: self
                .character
                .loadout()
                .armor
                .map(|p| p.map(|(a, _)| a.item_id)),
            temporary,
        });
        self.character = next;
        true
    }
    pub(super) fn mesh(&self, w: EquippedWeapon) -> Option<Mesh> {
        self.items.get(&(w.class.is_shield(), w.model)).cloned()
    }
}

impl LoadedPlayerAssets {
    pub fn level_up_costs(&self) -> &ds2_core::stats::LevelUpCostTable {
        &self.kit.level_up_costs
    }
    fn motion_loadout(&self) -> PlayerLoadout {
        let mut l = self.kit.character.loadout().clone();
        ds2_core::morpheme_runtime::WeaponGraphControlBridge::apply_left_variant(
            &mut l,
            &self.kit.catalog,
        );
        l
    }
    pub(crate) fn moveset(&self, stance: WeaponStance) -> ds2_core::MovesetSpec {
        let w = self.motion_loadout().combat_primary();
        let clips = if stance == WeaponStance::Powerstance {
            &self.resolved_clips.dual
        } else {
            &self.resolved_clips.attacks
        };
        self.fit_moveset(w, stance, clips, false)
    }
    pub(crate) fn left_moveset(&self) -> Option<ds2_core::MovesetSpec> {
        Some(self.fit_moveset(
            self.motion_loadout().left_melee()?,
            WeaponStance::OneHanded,
            &self.resolved_clips.left,
            true,
        ))
    }
    fn fit_moveset(
        &self,
        w: EquippedWeapon,
        stance: WeaponStance,
        clips: &HashMap<AttackKind, String>,
        left: bool,
    ) -> ds2_core::MovesetSpec {
        let mut result = w.moveset(stance);
        if clips.contains_key(&AttackKind::SupportLight) {
            result.support_light = result.r1_chain.first().copied();
        }
        if clips.contains_key(&AttackKind::ShieldBash) && result.shield_bash.is_none() {
            result.shield_bash = result.r2_chain.first().copied();
        }
        for (&kind, name) in clips {
            if let Some(&peak) = self.kit.peaks.get(&(w.model, name.clone())) {
                result.fit_clip(kind, self.clips[name].duration_frames_60hz(), peak);
            }
            let id = self.clips[name].clip_id.unwrap_or(-1);
            if let Some(step) = result.step_mut(kind) {
                step.clip = self.clips[name].clip_id;
            }
            result.bind_handoffs(
                kind,
                self.timelines.get(&id),
                self.clips[name].duration_frames_60hz(),
            );
            {
                let bank = match stance {
                    WeaponStance::OneHanded => 0,
                    WeaponStance::Powerstance => 2,
                    _ => 1,
                };
                let slot = match kind {
                    AttackKind::Light(i) => i,
                    AttackKind::Heavy(i) => 2 + i,
                    AttackKind::SupportLight => 0,
                    AttackKind::ShieldBash => 2,
                    AttackKind::RunningAttack => 4,
                    AttackKind::RollingAttack => 5,
                    AttackKind::BackstepAttack => 6,
                };
                let rates = if kind == AttackKind::ShieldBash {
                    w.extra.support[1].1
                } else if left && slot < 4 {
                    w.extra.left[slot].1
                } else if kind == AttackKind::SupportLight {
                    w.extra.support[0].1
                } else {
                    w.speeds[bank][slot]
                };
                result.apply_motion(kind, rates, self.timelines.get(&id));
            }
        }
        result
    }
    pub(crate) fn player_display_masks(&self) -> Vec<u64> {
        let mask = self.kit.character.loadout().armor[0]
            .and_then(|(piece, _)| self.kit.face_masks.get(&piece.id).copied())
            .unwrap_or(u64::MAX);
        self.loaded_part_ids
            .iter()
            .map(|(_, id)| {
                if BASE_PARTS.iter().any(|(_, key, path)| {
                    PartOwner::Base(*key) == *id && path.starts_with("model/parts/face/")
                }) {
                    mask
                } else {
                    u64::MAX
                }
            })
            .collect()
    }
    pub(super) fn sync_body(&mut self) {
        let visible = self.kit.character.loadout().bare_parts();
        for (i, &(_, id, _)) in BASE_PARTS.iter().enumerate() {
            if visible[i] {
                if let Some(j) = self.kit.hidden_body.iter().position(|(key, _)| *key == id) {
                    let (_, mesh) = self.kit.hidden_body.swap_remove(j);
                    self.part_skins.push(
                        self.rig
                            .as_ref()
                            .map(|r| PartSkin::new(&mesh.1, r))
                            .unwrap_or_default(),
                    );
                    self.loaded_part_ids
                        .push((mesh.0.clone(), PartOwner::Base(id)));
                    self.parts.push(mesh);
                }
            } else if let Some(j) = self
                .loaded_part_ids
                .iter()
                .position(|(_, key)| *key == PartOwner::Base(id))
            {
                self.kit.hidden_body.push((id, self.parts.remove(j)));
                self.loaded_part_ids.remove(j);
                self.part_skins.remove(j);
            }
        }
    }
    pub(crate) fn swap_armor(&mut self) -> bool {
        if self.kit.character.dev_tools() != DevTools::Enabled {
            return false;
        }
        let kit = &mut self.kit;
        let Some(armor) = kit.armor.clone() else {
            println!("F6 armor unavailable");
            return false;
        };
        if !kit.toggle_armor(&armor) {
            return false;
        }
        // Restoring a displaced piece whose last copy was taken by a script
        // must also leave its old mesh hidden.
        // Keep the verified set available even if a menu change replaces a
        // temporary piece or a script removes one before the next toggle.
        let enabling = kit.armor_override.is_some();
        let spare = if enabling {
            kit.developer_parts.clone()
        } else {
            std::mem::take(&mut kit.spare_parts)
        };
        for i in (0..self.parts.len()).rev() {
            if let PartOwner::Armor(id) = self.loaded_part_ids[i].1 {
                self.loaded_part_ids.remove(i);
                let mesh = self.parts.remove(i);
                if enabling {
                    kit.spare_parts.push((id, mesh));
                }
                self.part_skins.remove(i);
            }
        }
        kit.spare_parts.reverse();
        for (id, mesh) in spare {
            if kit.character.equipped_count(id) == 0 {
                continue;
            }
            self.loaded_part_ids
                .push((mesh.0.clone(), PartOwner::Armor(id)));
            self.part_skins.push(
                self.rig
                    .as_ref()
                    .map(|r| PartSkin::new(&mesh.1, r))
                    .unwrap_or_default(),
            );
            self.parts.push(mesh);
        }
        self.sync_body();
        true
    }
    // Forced removals never need new assets. Drop orphaned meshes even when a
    // subsequent GPU upload fails, then expose the existing bare-body parts.
    pub(crate) fn refresh_removed_gear(&mut self) {
        for i in (0..self.parts.len()).rev() {
            if let PartOwner::Armor(id) = self.loaded_part_ids[i].1
                && self.kit.character.equipped_count(id) == 0
            {
                self.parts.remove(i);
                self.part_skins.remove(i);
                self.loaded_part_ids.remove(i);
            }
        }
        self.sync_body();
        self.bind_gear();
    }
    pub(crate) fn change_slot(
        &mut self,
        vfs: &VirtualFileSystem,
        slot: usize,
        id: Option<u32>,
    ) -> Result<()> {
        let next = self
            .kit
            .character
            .preview_equip(&self.kit.catalog, slot, id)?;
        if self.kit.character.loadout().equipped(slot).map(Gear::id) == id {
            return Ok(());
        }

        if (14..24).contains(&slot) {
            self.kit.character.equip(&self.kit.catalog, slot, id)?;
            return Ok(());
        }
        let gear = next.equipped(slot);
        let mut replacement = vec![];
        if let Some(item) = gear.and_then(|g| self.kit.catalog.get(g))
            && slot < 10
        {
            let (dir, prefix) = match item.gear {
                Gear::Hand(w) if w.class.is_shield() => ("shield", "sd"),
                Gear::Hand(_) => ("weapon", "wp"),
                _ => [("head", "hd"), ("body", "bd"), ("arm", "am"), ("leg", "lg")][slot - 6],
            };
            let path = part_path(vfs, dir, prefix, item.model, slot >= 6);
            let bytes = vfs
                .read_decompressed(&VfsPath::parse(&path)?)
                .with_context(|| path.clone())?;
            let bnd = Bnd4Archive::parse(&bytes)?;
            let mut textures = HashMap::new();
            for entry in bnd.entries() {
                let name = entry
                    .virtual_path
                    .as_deref()
                    .or(entry.name.as_deref())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if name.ends_with(".flv") || name.ends_with(".flver") {
                    let mut mesh = Flver2::parse(&bnd.entry_bytes(entry.index)?)?;
                    ensure!(
                        mesh.bones.len() <= 1024
                            && mesh
                                .meshes
                                .iter()
                                .flat_map(|m| &m.vertices)
                                .all(|v| v.position.is_finite()),
                        "invalid mesh in {path}"
                    );
                    if !mesh
                        .meshes
                        .iter()
                        .any(|m| !m.vertices.is_empty() && !m.face_sets.is_empty())
                    {
                        continue;
                    }
                    if slot >= 6 && self.kit.start.armor[slot - 6] == Some(item.gear.id()) {
                        skinning::bind_cape(&mut mesh);
                        skinning::weld_manchette_weights(&mut mesh);
                    }
                    replacement.push((name, mesh));
                } else if name.ends_with(".tpf") {
                    for t in TpfPackage::parse(&bnd.entry_bytes(entry.index)?)?.entries {
                        if let Ok(dds) = t.parse_dds() {
                            textures.insert(t.name.to_ascii_lowercase(), dds);
                        }
                    }
                }
            }
            ensure!(!replacement.is_empty(), "no mesh in {path}");
            if let Gear::Hand(w) = item.gear {
                // Rigid parts share one item transform. Keep the primary grip and
                // dummies, and rebase material indices from additional FLVERs.
                let mut main = replacement.remove(0);
                for (_, mut extra) in replacement.drain(..) {
                    for mesh in &mut extra.meshes {
                        mesh.material_index = mesh
                            .material_index
                            .checked_add(main.1.materials.len())
                            .context("material index overflow")?;
                    }
                    main.1.meshes.extend(extra.meshes);
                    main.1.materials.extend(extra.materials);
                }
                self.kit.items.insert((w.class.is_shield(), w.model), main);
            }
            for (stem, dds) in textures {
                if !self.textures.contains_key(&stem)
                    || self.kit.dynamic_textures.contains_key(&stem)
                {
                    let owners = self.kit.dynamic_textures.entry(stem.clone()).or_default();
                    if !owners.contains(&item.gear.id()) {
                        owners.push(item.gear.id());
                    }
                }
                self.textures.insert(stem, dds);
            }
        }
        if (6..10).contains(&slot) {
            if let Some(old) = self.kit.character.loadout().equipped(slot) {
                for i in (0..self.parts.len()).rev() {
                    if self.loaded_part_ids[i].1 == PartOwner::Armor(old.id()) {
                        self.loaded_part_ids.remove(i);
                        self.parts.remove(i);
                        self.part_skins.remove(i);
                    }
                }
            }
            if let Some(g) = gear {
                for mesh in replacement {
                    self.part_skins.push(
                        self.rig
                            .as_ref()
                            .map(|r| PartSkin::new(&mesh.1, r))
                            .unwrap_or_default(),
                    );
                    self.loaded_part_ids
                        .push((mesh.0.clone(), PartOwner::Armor(g.id())));
                    self.parts.push(mesh);
                }
            }
        }
        self.kit.items.retain(|key, _| {
            next.right
                .iter()
                .chain(&next.left)
                .flatten()
                .any(|w| (w.class.is_shield(), w.model) == *key)
        });
        self.kit.dynamic_textures.retain(|stem, owners| {
            owners.retain(|id| {
                (0..10).any(|i| next.equipped(i).is_some_and(|g| g.id() == *id))
                    || self.kit.spare_parts.iter().any(|(key, _)| key == id)
            });
            if owners.is_empty() {
                self.textures.remove(stem);
            }
            !owners.is_empty()
        });
        self.kit.character.equip(&self.kit.catalog, slot, id)?;
        self.sync_body();
        self.bind_gear();
        Ok(())
    }
    pub(crate) fn sample_gait(
        &self,
        graph: &ds2_core::morpheme_runtime::MorphemeRuntime,
        root: u16,
        phase: f32,
    ) -> Option<(Vec<LocalPose>, usize, glam::Vec3)> {
        graph.evaluate_with_stride(root, phase, |id, time, mirror| {
            let key = self.clips_by_id.get(&(id as i32))?;
            let mut pose = self.sample_pose(Some(key), time, true);
            let track = &self.clips.get(key)?.root_motion;
            let mut stride = match (track.first(), track.last()) {
                (Some(a), Some(b)) => (*b - *a).with_y(0.),
                _ => glam::Vec3::ZERO,
            };
            if mirror {
                self.mirror_parry(&mut pose);
                stride.x = -stride.x;
            }
            Some((pose, stride))
        })
    }
    pub(crate) fn guard_sample(
        &self,
        selection: &ds2_core::morpheme_runtime::Selection,
        time: f32,
    ) -> Vec<ds2_formats::morpheme::LocalPose> {
        let mut pose = self.sample_pose(
            self.clips_by_id
                .get(&(selection.clip as i32))
                .map(String::as_str),
            time,
            false,
        );
        if selection
            .path
            .iter()
            .any(|&i| self.graph.network.nodes[i as usize].type_id == 135)
        {
            self.mirror_parry(&mut pose);
        }
        pose
    }
    pub(crate) fn guard_clip(&self) -> Option<&str> {
        let id = i32::try_from(self.guard_route.as_ref()?.hold.clip).ok()?;
        self.clips_by_id.get(&id).map(String::as_str)
    }

    // A left two-hand guard has the plate on L_Weapon even though the
    // renderer stores the single equipped mesh in its primary slot.
    pub(crate) fn primary_socket(&self) -> i16 {
        let l = self.kit.character.loadout();
        if l.stance() == WeaponStance::TwoHandedLeft
            && l.primary().is_some_and(|w| w.class.is_shield())
        {
            ds2_formats::DUMMY_LEFT_HAND_WEAPON
        } else {
            DUMMY_RIGHT_HAND_WEAPON
        }
    }

    pub(crate) fn item_transform(&self, socket: Mat4, left: bool) -> Mat4 {
        socket
            * if left {
                self.shield_grip
            } else {
                self.weapon_grip
            }
    }

    #[cfg(test)]
    pub(crate) fn motion_clip(&self, code: u32) -> Option<String> {
        if code == 0 {
            return None;
        }
        let prefix = format!(
            "a{:02}_{:02}_{:04}_",
            code / 1_000_000,
            code / 10000 % 100,
            code % 10000
        );
        self.clips
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .min()
            .cloned()
    }
    pub(crate) fn bind_gear(&mut self) {
        let l = &self.motion_loadout();
        let left_primary = self.primary_socket() == ds2_formats::DUMMY_LEFT_HAND_WEAPON;
        self.graph_routes.clear();
        self.gait_trees = [None; 2];
        self.graph_pose = None;
        self.graph_arms = [None; 2];
        self.guard_route = None;
        self.graph_parry = None;
        let mut routes = HashMap::new();

        let r = &mut self.graph;
        {
            ds2_core::morpheme_runtime::WeaponGraphControlBridge::apply(r, l);
            // Find speed axes by topology. The strafe axis nests two
            // speed banks over a circular direction axis.
            use ds2_formats::morpheme_network::Kind;
            let nodes = &r.network.nodes;
            for n in nodes.iter().filter(|n| {
                n.type_id == 108
                    && n.inputs
                        .first()
                        .is_some_and(|x| Some(x.0) == r.pin("FB_Speed"))
            }) {
                if n.children.len() >= 5
                    && n.children.iter().all(|&id| {
                        nodes
                            .get(id as usize)
                            .is_some_and(|c| matches!(c.type_id, 107 | 125))
                    })
                {
                    self.gait_trees[0] = Some(n.id);
                }
                if n.children.len() == 2
                    && n.children.iter().all(|&id| {
                        nodes.get(id as usize).is_some_and(|child| {
                            matches!(child.kind, Kind::Blend(_))
                                && child.children.iter().any(|&k| {
                                    nodes.get(k as usize).is_some_and(|axis| {
                                        axis.inputs
                                            .first()
                                            .is_some_and(|x| Some(x.0) == r.pin("FrontDirection"))
                                            && axis.type_id == 108
                                    })
                                })
                        })
                    })
                {
                    self.gait_trees[1] = Some(n.id);
                }
            }
            let bind = |s: ds2_core::morpheme_runtime::Selection| {
                let id = i32::try_from(s.clip).ok()?;
                let key = self.clips_by_id.get(&id)?;
                let name = r.network.clips.get(&s.clip)?.strip_suffix(".nsa")?;
                if !key.eq_ignore_ascii_case(name) {
                    return None;
                }
                Some(GraphPose {
                    filter: s.path.iter().copied().find(|&id| r.mask(id).is_some()),
                    clip: id,
                    switch: *s.path.first()?,
                    node: *s.path.last()?,
                    mirror: s
                        .path
                        .iter()
                        .any(|&id| r.network.nodes[id as usize].type_id == 135),
                })
            };
            if l.two_handed() || l.stance() == WeaponStance::Powerstance {
                self.graph_pose = r
                    .pin(if l.two_handed() {
                        "AttackStance_LR"
                    } else {
                        "AttackStance_R_2Weapon"
                    })
                    .and_then(|id| r.stance(id))
                    .and_then(bind);
                if left_primary && let Some(pose) = &mut self.graph_pose {
                    pose.mirror = true;
                }
            } else {
                self.graph_arms = [
                    r.pin("AttackStance_R")
                        .and_then(|id| r.stance(id))
                        .and_then(bind),
                    r.pin("AttackStance_L")
                        .and_then(|id| r.stance(id))
                        .and_then(bind),
                ];
            }
            let resolver = ActionDispatchResolver {
                runtime: r,
                timelines: &self.timelines,
            };
            self.dispatch = HandButton::ALL.map(|button| {
                let d =
                    resolver.resolve(l.stance(), button, &l.combat_primary(), &l.combat_left())?;
                // Validate the hand message and number transition on a snapshot
                // before either a strike or a parry can enter the input buffer.
                if let Some(route) = &d.attack {
                    r.clone().play_attack(route, d.left, 0, 0., 1.)?;
                }
                Some(d)
            });
            for d in self.dispatch.iter().flatten() {
                if let Some(route) = &d.attack {
                    routes.insert(d.clip, route.clone());
                }
            }
            if let Some(d) = self
                .dispatch
                .iter()
                .flatten()
                .rev()
                .find(|d| d.kind == ActionKind::Parry)
            {
                self.graph_parry = Some(d.clip);
                self.parry_left = d.left;
            }
            if let Some(d) = self
                .dispatch
                .iter()
                .flatten()
                .rev()
                .find(|d| d.kind == ActionKind::Guard)
            {
                self.guard_left = d.left;
                self.guard_route = d.guard.clone();
                r.set_guard(d.motion.0, d.left);
            }
        }
        self.right_weapon = l.primary().and_then(|w| self.kit.mesh(w));
        self.shield = l.left[0]
            .filter(|_| !l.two_handed())
            .and_then(|w| self.kit.mesh(w));
        let grip =
            |item: &Option<Mesh>| item.as_ref().map_or(Mat4::IDENTITY, |(_, m)| item_grip(m));
        self.weapon_grip = grip(&self.right_weapon);
        self.shield_grip = grip(&self.shield);
        // Only plates need the mirrored face convention. Preserve authored
        // blade and tip frames for off-hand melee weapons.
        if (self.shield.is_some() || left_primary)
            && l.left[0].is_some_and(|w| w.class.is_shield())
            && let Some(right) = self
                .skeleton
                .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &self.bind_pose)
            && let Some(left) = self
                .skeleton
                .socket_world_matrix(ds2_formats::DUMMY_LEFT_HAND_WEAPON, &self.bind_pose)
        {
            let grip = if left_primary {
                &mut self.weapon_grip
            } else {
                &mut self.shield_grip
            };
            *grip = mirrored_grip(right, left, *grip);
        }
        let primary = l.combat_primary();
        use AttackKind::*;

        let mut resolve = |code| {
            if let Some(s) = r.attack(code)
                && let Ok(id) = i32::try_from(s.selection.clip)
                && let Some(key) = self.clips_by_id.get(&id)
                && r.network.clips[&s.selection.clip]
                    .strip_suffix(".nsa")
                    .is_some_and(|name| key.eq_ignore_ascii_case(name))
                && self.timelines.contains_key(&id)
            {
                routes.insert(id, s);
                return Some(key.to_owned());
            }
            None
        };
        let mut attacks = HashMap::new();
        let mut dual = HashMap::new();
        let mut left = HashMap::new();
        for (i, kind) in [
            Light(0),
            Light(1),
            Heavy(0),
            Heavy(1),
            RunningAttack,
            RollingAttack,
            BackstepAttack,
        ]
        .into_iter()
        .enumerate()
        {
            let code = primary.motions[usize::from(l.two_handed())][i];
            if let Some(key) = resolve(code) {
                attacks.insert(kind, key);
            }
            if i < 4
                && let Some(w) = l.left_melee()
                && let Some(key) = resolve(w.extra.left[i].0)
            {
                left.insert(kind, key);
            }
            if i < 4
                && l.stance() == WeaponStance::Powerstance
                && let Some(key) = resolve(primary.motions[2][i])
            {
                dual.insert(kind, key);
            }
        }
        if l.two_handed() {
            let sub = if l.stance() == WeaponStance::TwoHandedLeft {
                0
            } else {
                2
            };
            for (index, kind) in [(sub, SupportLight), (sub + 1, ShieldBash)] {
                if let Some(d) = &self.dispatch[index]
                    && d.kind == ActionKind::Attack
                    && let Some(key) = self.clips_by_id.get(&d.clip)
                {
                    attacks.insert(kind, key.clone());
                }
            }
        }
        self.graph_routes = routes;
        r.playback = None;
        r.attack_entry = None;
        // Sample every other tick through the first swing. Cache by model
        // as well as clip because several weapons share animations.
        for (weapon, item, grip, bank) in [
            (
                Some(primary),
                &self.right_weapon,
                self.weapon_grip,
                &attacks,
            ),
            (Some(primary), &self.right_weapon, self.weapon_grip, &dual),
            (l.left_melee(), &self.shield, self.shield_grip, &left),
        ] {
            let (Some(w), Some((_, mesh))) = (weapon, item) else {
                continue;
            };
            let Some(tip) = mesh.socket_world_matrix(161, &mesh.compute_bind_pose_matrices())
            else {
                continue;
            };
            let point = grip.transform_point3(tip.w_axis.truncate());
            for name in bank.values() {
                let key = (w.model, name.clone());
                if self.kit.peaks.contains_key(&key) {
                    continue;
                }
                let duration = self.clips[name].duration_frames_60hz();
                let peak = (10..(duration * 3 / 5).min(90))
                    .step_by(2)
                    .filter_map(|frame| {
                        let mut pose = self.sample_pose(Some(name), frame as f32 / 60., false);
                        if left_primary {
                            self.mirror_parry(&mut pose);
                        }
                        let (_, _, socket) = self.skin_pose(&pose);
                        Some((frame, -socket?.transform_point3(point).z))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((frame, _)) = peak {
                    self.kit.peaks.insert(key, frame);
                }
            }
        }
        self.resolved_clips.left = left;
        self.resolved_clips.attacks = attacks;
        self.resolved_clips.dual = dual;
        use ds2_core::morpheme_runtime::PlayerReaction::*;
        self.reactions.clear();
        let r = &self.graph;
        // Critical attacks share the weapon's authored one-hand motion
        // category. The catch and unsupported weapon variants use bare hands.
        let hand = l.combat_primary().motions[0][0] / 1_000_000;
        let bare = l.unarmed().motions[0][0] / 1_000_000;
        for role in [
            GuardBreak,
            Stagger,
            BackstabAttempt,
            Backstab,
            Riposte,
            GuardRiposte,
        ] {
            let category = if role == BackstabAttempt { bare } else { hand };
            if let Some(route) = r
                .reaction(role, category)
                .or_else(|| (category != bare).then(|| r.reaction(role, bare)).flatten())
                && let Ok(id) = i32::try_from(route.selection.clip)
                && self.timelines.contains_key(&id)
                && let Some(name) = self.clips_by_id.get(&id)
                && r.network
                    .clips
                    .get(&route.selection.clip)
                    .and_then(|s| s.strip_suffix(".nsa"))
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            {
                self.reactions.insert(role, id);
                self.motions.insert(id, route);
            }
        }
    }
}

#[cfg(test)]
impl LoadedPlayerAssets {
    // Shared only by the ignored retail combat and mesh regressions.
    pub(crate) fn seed_slot(&mut self, slot: usize, id: Option<u32>) {
        if let Some(id) = id
            && self.kit.character.available_count(id) == 0
        {
            assert_eq!(
                self.kit
                    .character
                    .acquire(id, 1, &self.kit.consumables.items),
                1
            );
        }
        self.kit
            .character
            .equip(&self.kit.catalog, slot, id)
            .unwrap();
    }
    fn fixture_attrs(&mut self, edit: impl FnOnce(&mut ds2_core::Attributes)) {
        let c = &self.kit.character;
        let mut l = c.loadout().clone();
        edit(&mut l.attrs);
        self.kit.character = CharacterState::from_owned(l, c.bag().clone(), c.wallet().clone())
            .unwrap()
            .with_dev_tools(c.dev_tools());
    }
    pub(crate) fn equip_retail_combat_fixture(&mut self, vfs: &VirtualFileSystem, keys: [u32; 6]) {
        self.fixture_attrs(|a| {
            *a = ds2_core::Attributes {
                strength: 20,
                dexterity: 15,
                vitality: 22,
                ..Default::default()
            }
        });
        for (slot, key) in keys.into_iter().enumerate() {
            assert_eq!(
                self.kit
                    .character
                    .acquire(key, 1, &self.kit.consumables.items),
                1
            );
            self.change_slot(vfs, slot, Some(key)).unwrap();
        }
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and DS2_REGULATION_AES_KEY"]
fn retail_kit() {
    const DAGGER_CLIPS: [(AttackKind, &str, &str, i32); 7] = [
        (AttackKind::Light(0), "R1_1", "a21_01_0010_", 389),
        (AttackKind::Light(1), "R1_2", "a21_01_0020_", 377),
        (AttackKind::Heavy(0), "R2_1", "a21_01_0030_", 407),
        (AttackKind::Heavy(1), "R2_2", "a21_01_0031_", 243),
        (
            AttackKind::RunningAttack,
            "RunningAttack",
            "a21_01_0210_",
            500,
        ),
        (
            AttackKind::BackstepAttack,
            "BackstepAttack",
            "a21_01_0210_",
            500,
        ),
        (
            AttackKind::RollingAttack,
            "RollingAttack",
            "a21_01_0220_",
            484,
        ),
    ];

    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env().unwrap())
        .unwrap();
    let mut a = load_player_assets_with_tools(&vfs, DevTools::Enabled).unwrap();
    a.equip_retail_combat_fixture(
        &vfs,
        [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
    );
    for (kind, _, prefix, id) in DAGGER_CLIPS {
        let key = &a.clips_by_id[&id];
        assert!(key.starts_with(prefix));
        assert_eq!(a.clips[key].clip_id, Some(id), "{kind:?}");
    }
    let kit = &a.kit;
    let mut audited = std::collections::HashSet::new();
    for item in kit.catalog.items(0) {
        let Gear::Hand(w) = item.gear else { continue };
        let Some(name) = a.motion_clip(w.motions[0][0]) else {
            continue;
        };
        let id = a.clips[&name].clip_id.unwrap();
        if ![389, 384, 383, 261, 380].contains(&id) || !audited.insert(id) {
            continue;
        }
        let kind = AttackKind::Light(0);
        let moves = a.fit_moveset(
            w,
            WeaponStance::OneHanded,
            &HashMap::from([(kind, name)]),
            false,
        );
        let step = moves.step(kind).unwrap();
        let action = &a.timelines[&id];
        let release = action
            .release(ds2_core::timeact::CancelKind::Combo(0))
            .unwrap();
        let tick = (0..step.duration_frames)
            .find(|&f| step.seconds(f) >= release)
            .unwrap();
        println!(
            "R1 clip {id} duration {} combo {tick} source {} rates {:?}",
            step.duration_frames,
            release * 60.,
            w.speeds[0][0]
        );
        for (window, rate) in action.speed_windows.iter().zip(w.speeds[0][0]) {
            let window = window.unwrap();
            assert_eq!(step.speed((window.start + window.end) * 0.5), rate);
        }
        assert!(step.seconds(step.duration_frames - 1) < action.duration);
        assert!(step.seconds(step.duration_frames) + 1e-5 >= action.duration);
    }
    assert!(audited.contains(&261) && audited.contains(&380));
    for gear in (0..10)
        .filter_map(|i| kit.character.loadout().equipped(i))
        .chain(
            kit.armor
                .as_ref()
                .unwrap()
                .0
                .into_iter()
                .flatten()
                .map(Gear::Armor),
        )
        .chain([Gear::Ring(
            kit.catalog.load_ring(kit.character.loadout()).unwrap(),
        )])
    {
        let item = kit.catalog.get(gear).unwrap();
        assert!(!item.name.starts_with("PARAM ") && !item.description.is_empty());
    }
    assert_eq!(
        kit.character
            .loadout()
            .primary()
            .unwrap()
            .spec
            .base_damage
            .physical,
        57.
    );
    assert_eq!(kit.character.loadout().combat_left().guard.stability, 55.);
    assert!(
        (kit.catalog
            .load_ring(kit.character.loadout())
            .unwrap()
            .1
            .equip_load_bonus_ratio
            - 0.2)
            .abs()
            < 1e-5
    );
    assert_eq!(kit.armor.as_ref().unwrap().0[1].unwrap().0.poise, 36.);
    assert_eq!(
        a.kit.character.loadout().defense_and_load().1.roll_tier,
        ds2_core::RollTier::Fast
    );
    assert_eq!(a.action_clip_frames().fast_roll, Some(92));
    assert_eq!(a.action_clip_frames().fat_roll, Some(108));
    assert_eq!(a.action_clip_frames().fat_backstep, Some(90));
    for (id, ticks) in [
        (5, 120),
        (29, 20),
        (24, 30),
        (116, 30),
        (117, 30),
        (101, 30),
        (99, 40),
        (47, 64),
        (46, 46),
        (43, 36),
        (508, 90),
        (505, 90),
        (347, 140),
        (590, 90),
        (764, 100),
        (767, 70),
        (766, 90),
    ] {
        assert_eq!(a.clips[&a.clips_by_id[&id]].duration_frames_60hz(), ticks);
    }
    for (stance, guard) in [(85, 952), (86, 953)] {
        if stance == 86 {
            a.kit
                .character
                .apply_change(ds2_core::equipment::GearChange::Cycle { left: true });
            a.kit
                .character
                .apply_change(ds2_core::equipment::GearChange::Cycle { left: true });
        }
        a.bind_gear();
        let one = if stance == 86 { 973 } else { 972 };
        assert_eq!(a.guard_clip(), Some(a.clips_by_id[&one].as_str()));
        for gait in [5, 47, 46, 43, 70, 72, 71, 69] {
            for t in [0., 0.2, 0.4, 0.6] {
                let mut pose = a.sample_pose(Some(&a.clips_by_id[&gait]), t, true);
                let bones = a.skin_pose(&pose).0;
                let hand = a.skeleton.socket_world_matrix(21, &bones).unwrap();
                let plate = a.item_transform(hand, true);
                assert!((plate * a.shield_grip.inverse()).abs_diff_eq(hand, 1e-5));
                let layer = a.sample_pose(a.guard_clip(), 20. / 60., false);
                let rig = a.rig.as_ref().unwrap();
                let expected = rig.world(&layer).unwrap();
                ds2_core::animation::upper_body(rig, &mut pose, layer, 1.);
                let blended = rig.world(&pose).unwrap();
                for bone in ["Spine", "Head", "R_UpperArm", "L_Hand"] {
                    let i = rig.bone_names.iter().position(|n| n == bone).unwrap();
                    assert!(
                        expected[i]
                            .to_scale_rotation_translation()
                            .1
                            .dot(blended[i].to_scale_rotation_translation().1)
                            .abs()
                            > 0.9999,
                        "{bone} gait {gait}"
                    );
                }
                let bones = a.skin_pose(&pose).0;
                let socket = a.skeleton.socket_world_matrix(21, &bones).unwrap();
                let item = a.item_transform(socket, true);
                assert!(item.z_axis.z > 0.85, "guard {one} gait {gait} {item:?}");
                assert!((item * a.shield_grip.inverse()).abs_diff_eq(socket, 1e-5));
            }
        }
        a.kit
            .character
            .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
        a.bind_gear();
        assert!(a.shield.is_none());
        assert_eq!(a.graph_pose.map(|p| p.clip), Some(stance));
        let bash = if stance == 86 { 310 } else { 312 };
        assert_eq!(
            a.resolved_clips.attacks[&AttackKind::ShieldBash],
            a.clips_by_id[&bash]
        );
        assert_eq!(a.guard_clip(), Some(a.clips_by_id[&guard].as_str()));
        let m = &a.right_weapon.as_ref().unwrap().1;
        let handle = m
            .socket_world_matrix(1, &m.compute_bind_pose_matrices())
            .unwrap();
        for id in [stance, guard] {
            for gait in [5, 47, 46, 43, 70, 72, 71, 69, 55, 58, 57, 54] {
                for t in [0., 0.2, 0.4, 0.6] {
                    let mut pose = a.sample_pose(Some(&a.clips_by_id[&gait]), t, true);
                    let rig = a.rig.as_ref().unwrap();
                    if id == guard {
                        // Sample the NMB hold, including its mirror and reference
                        // layers. The raw raise clip is still turning at 0.33 s.
                        let route = a.guard_route.as_ref().unwrap();
                        let clock = ds2_core::morpheme_runtime::GuardClock {
                            elapsed: route.start.seconds + route.crossfade + t,
                            standing: 1.,
                            weight: 1.,
                        };
                        let layer =
                            clock.layer(&a.graph, route, rig, &pose, |s, t| a.guard_sample(s, t));
                        ds2_core::animation::guard_body(rig, &mut pose, layer, 1.);
                    } else {
                        let mut layer = a.sample_pose(Some(&a.clips_by_id[&id]), 0.33, false);
                        if a.graph_pose.unwrap().mirror {
                            a.mirror_parry(&mut layer);
                        }
                        ds2_core::animation::upper_body(rig, &mut pose, layer, 1.);
                    }
                    let (_, _, socket) = a.skin_pose(&pose);
                    let socket = socket.unwrap();
                    let transform = a.item_transform(socket, false);
                    let face = transform.transform_vector3(glam::Vec3::NEG_Z);
                    // Only the guard presents the face forward. Idle can
                    // carry the shield sideways, with the same rigid grip.
                    if id == guard {
                        assert!(face.z < -0.5, "guard {id} gait {gait} t={t} face={face:?}");
                    }
                    assert!((transform * handle).w_axis.abs_diff_eq(socket.w_axis, 1e-5));
                    assert!((transform * a.weapon_grip.inverse()).abs_diff_eq(socket, 1e-5));
                }
            }
        }
        a.kit
            .character
            .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
        a.bind_gear();
        assert!(a.shield.is_some());
    }
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Cycle { left: true });
    a.bind_gear();
    assert!(a.swap_armor());
    // Retain the measured heavy-set regression independently of F6 discovery.
    for (slot, id) in (6..10).zip([21160100, 21160101, 21160102, 21160103]) {
        let gear = a
            .kit
            .catalog
            .items(slot)
            .iter()
            .find(|i| i.gear.id() == id)
            .unwrap()
            .gear;
        a.kit
            .character
            .acquire(gear.id(), 1, &a.kit.consumables.items);
        a.change_slot(&vfs, slot, Some(gear.id())).unwrap();
    }
    assert_eq!(a.kit.character.loadout().armor[1].unwrap().0.poise, 51.);
    let heavy = a.kit.character.loadout().defense_and_load().1;
    assert_eq!((heavy.equipped_weight, heavy.max_equip_load), (68.5, 71.5));
    a.kit.character.cycle_test_vitality();
    assert!(a.kit.character.loadout().defense_and_load().1.load_percent > 100.);
    a.kit.character.cycle_test_vitality();
    assert!(a.kit.character.loadout().defense_and_load().1.load_percent >= 70.);
    a.fixture_attrs(|a| a.vitality = 40);
    assert!(a.kit.toggle_ring());
    println!("ring {:?}", a.kit.character.loadout().defense_and_load().1);
    assert!(a.kit.character.loadout().defense_and_load().1.load_percent < 70.);
    assert!(a.kit.toggle_ring());
    a.kit.character.cycle_test_vitality();
    a.kit.character.cycle_test_vitality();

    assert_eq!(
        a.kit.character.loadout().defense_and_load().1.roll_tier,
        ds2_core::RollTier::Fat
    );
    assert!(
        a.parts
            .iter()
            .filter(|(name, _)| name.contains("1160"))
            .count()
            == 4
    );
    let (_, palettes, _) = a.evaluate_t_pose();
    assert_eq!(palettes.len(), a.parts.len());
    assert!(a.swap_armor());
    use AttackKind::*;
    let roles = [
        Light(0),
        Light(1),
        Heavy(0),
        Heavy(1),
        RunningAttack,
        RollingAttack,
        BackstepAttack,
    ];
    for banks in [
        [
            [228, 222, 164, 326, 362, 340, 362],
            [389, 377, 407, 237, 500, 476, 500],
        ],
        [
            [301, 282, 308, 325, 361, 340, 361],
            [214, 251, 193, 172, 500, 476, 500],
        ],
        [
            [227, 220, 156, 328, 352, 331, 352],
            [383, 370, 236, 209, 490, 475, 490],
        ],
    ] {
        for ids in banks {
            a.kit
                .character
                .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
            a.bind_gear();
            assert_eq!(a.shield.is_none(), a.kit.character.loadout().two_handed());
            assert!(a.weapon_grip.is_finite());
            assert_eq!(a.resolved_clips.attacks.len(), 7);
            assert!(a.guard_clip().is_some());
            for (kind, id) in roles.into_iter().zip(ids) {
                assert_eq!(a.resolved_clips.attacks[&kind], a.clips_by_id[&id]);
            }
        }
        let shield = a.kit.character.loadout().left[0];
        a.seed_slot(
            3 + a.kit.character.loadout().active_slot(true),
            a.kit.character.loadout().right[0].map(|w| w.item_id),
        );
        a.bind_gear();
        let left = a.left_moveset().unwrap();
        for (kind, id) in roles.into_iter().zip(banks[1]).take(4) {
            assert_eq!(a.resolved_clips.left[&kind], a.clips_by_id[&id]);
            let step = left.step(kind).unwrap();
            if let Some(action) = a.timelines.get(&id) {
                println!(
                    "clip {id} -> {} fallback {}..{} live {:?} dual {:?}",
                    action.id,
                    step.startup,
                    step.startup + step.active,
                    action
                        .hits
                        .iter()
                        .map(|h| {
                            let at = |t| {
                                (0..step.duration_frames)
                                    .find(|&f| step.seconds(f) >= t)
                                    .unwrap_or(step.duration_frames)
                            };
                            (at(h.time.start), at(h.time.end))
                        })
                        .collect::<Vec<_>>(),
                    a.kit.character.loadout().primary().unwrap().motions[2][..4]
                        .iter()
                        .map(|&code| a.motion_clip(code).and_then(|key| a.clips[&key].clip_id))
                        .collect::<Vec<_>>()
                );
            }
            if let Some(action) = a.timelines.get(&id) {
                assert!(step.seconds(step.duration_frames - 1) < action.duration);
                assert!(step.seconds(step.duration_frames) + 1e-5 >= action.duration);
            }
            assert_eq!(
                step.duration_frames,
                a.moveset(WeaponStance::OneHanded)
                    .step(kind)
                    .unwrap()
                    .duration_frames
            );
        }
        a.seed_slot(
            3 + a.kit.character.loadout().active_slot(true),
            shield.map(|w| w.item_id),
        );
        a.kit
            .character
            .apply_change(ds2_core::equipment::GearChange::Cycle { left: false });
    }
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Cycle { left: true });
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
    a.bind_gear();
    assert_eq!(
        a.kit.character.loadout().stance(),
        WeaponStance::Powerstance
    );
    assert_eq!(a.resolved_clips.dual.len(), 4);
    for (kind, id) in roles.into_iter().zip([417, 427, 438, 438]) {
        assert_eq!(a.resolved_clips.dual[&kind], a.clips_by_id[&id]);
    }
    assert!(a.shield.as_ref().unwrap().0.contains("1000"));
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_inventory_swaps() {
    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env().unwrap())
        .unwrap();
    let mut a = load_player_assets_with_tools(&vfs, DevTools::Enabled).unwrap();
    a.equip_retail_combat_fixture(
        &vfs,
        [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
    );
    for (slot, (dir, prefix)) in [("head", "hd"), ("body", "bd"), ("arm", "am"), ("leg", "lg")]
        .into_iter()
        .enumerate()
    {
        for item in a
            .kit
            .catalog
            .items(slot + 6)
            .iter()
            .filter(|i| !i.name.starts_with("PARAM "))
        {
            let path = part_path(&vfs, dir, prefix, item.model, true);
            assert!(vfs.resolve_layer(&path).is_ok(), "missing model {path}");
            if path.ends_with("_f.bnd") {
                let next = Some(item.gear.id());
                a.kit
                    .character
                    .acquire(item.gear.id(), 1, &a.kit.consumables.items);
                a.change_slot(&vfs, slot + 6, next).unwrap();
                break;
            }
        }
    }
    // Verify complete motion banks without loading every weapon mesh.
    let mut checked = 0;
    let mut missing = 0;
    for item in a.kit.catalog.items(0) {
        let Gear::Hand(w) = item.gear else { continue };
        if !(21..=37).contains(&(w.motions[0][0] / 1_000_000)) {
            continue;
        }
        for (bank, stance) in [WeaponStance::OneHanded, WeaponStance::TwoHandedRight]
            .into_iter()
            .enumerate()
        {
            let mut clips = HashMap::new();
            for (i, kind) in [
                AttackKind::Light(0),
                AttackKind::Light(1),
                AttackKind::Heavy(0),
                AttackKind::Heavy(1),
            ]
            .into_iter()
            .enumerate()
            {
                let code = w.motions[bank][i];
                if let Some(name) = a.motion_clip(code) {
                    clips.insert(kind, name);
                }
            }
            if clips.len() != 4 {
                missing += 1;
                continue;
            }
            let moves = a.fit_moveset(w, stance, &clips, false);
            for kind in [AttackKind::Light(0), AttackKind::Heavy(0)] {
                let step = moves.step(kind).unwrap();
                assert!(
                    step.combo_cancel_frame < step.duration_frames,
                    "family {} {kind:?} {} / {}",
                    w.motions[0][0] / 1_000_000,
                    step.combo_cancel_frame,
                    step.duration_frames
                );
            }
            checked += 1;
        }
    }
    println!("Motion banks checked {checked}, incomplete {missing}");
    assert!(checked > 0);
    assert_eq!(missing, 0);
    let before = a.kit.character.loadout().primary().unwrap();
    let id = a.kit.character.loadout().equipped(1).unwrap().id();
    assert_eq!(a.kit.character.acquire(id, 1, &a.kit.consumables.items), 1);
    a.kit
        .character
        .preview_equip(&a.kit.catalog, 0, Some(id))
        .unwrap();
    let error = a
        .change_slot(&VirtualFileSystem::new(), 0, Some(id))
        .unwrap_err();
    assert!(error.to_string().contains("model/parts/"), "{error:#}");
    assert_eq!(a.kit.character.loadout().primary().unwrap().id, before.id);
    assert!(a.right_weapon.is_some());
    for slot in 0..14 {
        let next = None;
        a.change_slot(&vfs, slot, next).unwrap();
        assert!(a.kit.character.loadout().equipped(slot).is_none());
    }
    assert!(a.right_weapon.is_none() && a.shield.is_none());
    for &(_, id, _) in &BASE_PARTS {
        let j = a
            .loaded_part_ids
            .iter()
            .position(|(_, key)| *key == PartOwner::Base(id))
            .unwrap();
        if id <= 1003 {
            for t in [0., 0.25, 0.5] {
                let (_, pal, _) = a.evaluate_pose_mode(a.resolved_clips.idle.as_deref(), t, true);
                for mesh in &a.parts[j].1.meshes {
                    let mut min = 99f32;
                    for v in &mesh.vertices {
                        let (indices, weights) = mesh.resolve_vertex_skinning(v);
                        let y = indices
                            .into_iter()
                            .zip(weights)
                            .map(|(i, w)| pal[j][i as usize].transform_point3(v.position).y * w)
                            .sum::<f32>();
                        min = min.min(y);
                    }
                    assert!(min > 1.0, "face layer {id} min y {min}");
                }
            }
        }
    }

    for slot in [0, 3, 6, 7, 8, 9, 10] {
        let gear = a
            .kit
            .catalog
            .items(slot)
            .iter()
            .rev()
            .find(|i| {
                let compatible = match i.gear {
                    Gear::Hand(w) => (w.class.is_shield()) == (slot == 3),
                    _ => true,
                };
                compatible && !i.name.starts_with("PARAM ")
            })
            .unwrap()
            .gear;
        a.kit
            .character
            .acquire(gear.id(), 1, &a.kit.consumables.items);
        a.change_slot(&vfs, slot, Some(gear.id())).unwrap();
        assert_eq!(
            a.kit.character.loadout().equipped(slot).unwrap().id(),
            gear.id()
        );
    }
    assert!(a.right_weapon.is_some() && a.shield.is_some());
    assert_eq!(a.parts.len(), a.evaluate_t_pose().1.len());
    let before = a.kit.character.loadout().armor;
    let owners = a.loaded_part_ids.clone();
    assert!(a.swap_armor());
    assert_eq!(a.kit.character.loadout().armor[1].unwrap().0.id, 12510101);
    assert!(a.swap_armor());
    assert_eq!(a.kit.character.loadout().armor, before);
    assert_eq!(a.loaded_part_ids.len(), owners.len());
    assert!(owners.iter().all(|owner| a.loaded_part_ids.contains(owner)));
}

#[test]
#[ignore = "requires DS2_GAME_DIR and DS2_REGULATION_AES_KEY"]
fn retail_shield_guard_and_bash() {
    use AttackKind::*;
    use glam::Vec3;
    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env().unwrap())
        .unwrap();
    let mut a = load_player_assets(&vfs).unwrap();
    a.equip_retail_combat_fixture(
        &vfs,
        [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
    );
    let mut parry = None;
    for name in [
        "Silver Eagle Kite Shield",
        "Small Leather Shield",
        "Crimson Parma",
        "Drangleic Shield",
        "Tower Shield",
        "Twin Dragon Greatshield",
        "Havel's Greatshield",
    ] {
        let gear = a
            .kit
            .catalog
            .items(0)
            .iter()
            .find(|i| i.name == name)
            .unwrap_or_else(|| panic!("{name}"))
            .gear;
        let Gear::Hand(w) = gear else { panic!() };

        assert!(w.class.is_shield());
        let great = matches!(
            name,
            "Tower Shield" | "Twin Dragon Greatshield" | "Havel's Greatshield"
        );
        for slot in [0, 3] {
            a.kit
                .character
                .acquire(gear.id(), 1, &a.kit.consumables.items);
            a.change_slot(&vfs, slot, Some(gear.id())).unwrap();
        }
        assert_eq!(
            a.dispatch[1].as_ref().unwrap().kind == ActionKind::Attack,
            great
        );
        // A greatshield can be the raised off-hand plate during the other
        // hand's parry, even though its own heavy action is a bash.
        if !great {
            let right = a.dispatch[1].as_ref().unwrap();
            let left = a.dispatch[3].as_ref().unwrap();
            assert_eq!(right.state, left.state);
            assert_eq!(right.clip, left.clip);
            parry = Some(right.clip);
        }
        let check_mirror = |mut pose: Vec<LocalPose>| {
            let sockets = |pose: &[LocalPose]| {
                let (bones, _, r) = a.skin_pose(pose);
                let l = a
                    .skeleton
                    .socket_world_matrix(ds2_formats::DUMMY_LEFT_HAND_WEAPON, &bones)
                    .unwrap();
                [
                    a.item_transform(r.unwrap(), false),
                    a.item_transform(l, true),
                ]
            };
            let orig = sockets(&pose);
            a.mirror_parry(&mut pose);
            let mirrored = sockets(&pose);
            for (r, l) in orig.into_iter().zip(mirrored.into_iter().rev()) {
                for axis in [Vec3::NEG_Z, Vec3::Y] {
                    let v = r.transform_vector3(axis);
                    assert!(
                        l.transform_vector3(axis).abs_diff_eq(v.with_x(-v.x), 1e-3),
                        "{name} {axis:?}"
                    );
                }
            }
        };
        check_mirror(a.sample_pose(a.resolved_clips.idle.as_deref(), 0., true));
        for t in [0.1, 0.33, 0.6] {
            check_mirror(a.sample_pose(Some(&a.clips_by_id[&parry.unwrap()]), t, false));
        }
        let [right, left] = [0, 2].map(|slot| {
            let mut pose = a.sample_pose(a.resolved_clips.idle.as_deref(), 0., true);
            let route = a.dispatch[slot].as_ref().unwrap().guard.as_ref().unwrap();
            let rig = a.rig.as_ref().unwrap();
            let layer = ds2_core::morpheme_runtime::GuardClock {
                elapsed: 1.,
                standing: 1.,
                weight: 1.,
            }
            .layer(&a.graph, route, rig, &pose, |s, t| a.guard_sample(s, t));
            ds2_core::animation::guard_body(rig, &mut pose, layer, 1.);
            check_mirror(pose.clone());
            let (bones, _, r) = a.skin_pose(&pose);
            if slot == 0 {
                a.item_transform(r.unwrap(), false)
            } else {
                a.item_transform(
                    a.skeleton
                        .socket_world_matrix(ds2_formats::DUMMY_LEFT_HAND_WEAPON, &bones)
                        .unwrap(),
                    true,
                )
            }
        });
        for axis in [Vec3::NEG_Z, Vec3::Y] {
            let v = right.transform_vector3(axis);
            assert!(
                left.transform_vector3(axis).dot(v.with_x(-v.x)) > 0.99,
                "{name} guard {axis:?}"
            );
        }
        for (both, left) in [(false, false), (false, true), (true, false), (true, true)] {
            if both {
                a.kit
                    .character
                    .apply_change(ds2_core::equipment::GearChange::Toggle { hold: left });
                a.bind_gear();
            }
            let l = a.kit.character.loadout();
            assert_eq!(l.two_handed(), both);
            let main = if left { 2 } else { 0 };
            let sub = 2 - main;
            let route = a.dispatch[main]
                .as_ref()
                .unwrap()
                .guard
                .as_ref()
                .expect("guard route");
            let graph = &a.graph;
            assert!(
                graph.mask(route.start.path[0]).is_some()
                    && graph.mask(route.hold.path[0]).is_some()
            );
            assert_eq!(a.dispatch[main].as_ref().unwrap().kind, ActionKind::Guard);
            assert_eq!(
                a.dispatch[main + 1].as_ref().unwrap().kind,
                if great {
                    ActionKind::Attack
                } else {
                    ActionKind::Parry
                }
            );
            if both {
                for (i, kind) in [(sub, SupportLight), (sub + 1, ShieldBash)] {
                    let d = a.dispatch[i].as_ref().unwrap();
                    assert_eq!(d.kind, ActionKind::Attack);
                    assert_eq!(a.moveset(l.stance()).step(kind).unwrap().clip, Some(d.clip));
                    assert!(!a.timelines[&d.clip].hits.is_empty());
                }
            }
            let rig = a.rig.as_ref().unwrap();
            let held = |elapsed| {
                let mut pose = a.sample_pose(Some(&a.clips_by_id[&5]), 0., false);
                let clock = ds2_core::morpheme_runtime::GuardClock {
                    elapsed,
                    standing: 1.,
                    weight: 1.,
                };
                let layer = clock.layer(graph, route, rig, &pose, |s, t| a.guard_sample(s, t));
                ds2_core::animation::guard_body(rig, &mut pose, layer, 1.);
                rig.world(&pose).unwrap()
            };
            let hand = rig
                .bone_names
                .iter()
                .position(|n| n == if left { "L_Hand" } else { "R_Hand" })
                .unwrap();
            assert!(
                !held(0.6)[hand].abs_diff_eq(held(1.4)[hand], 1e-5),
                "frozen hold {name}"
            );
            assert!(held(0.6)[hand].abs_diff_eq(held(0.6 + route.breathe.seconds)[hand], 1e-4));

            let upright = rig
                .world(&a.sample_pose(a.resolved_clips.idle.as_deref(), 0., false))
                .unwrap();
            let braced = held(route.start.seconds + route.crossfade + 0.1);
            for bone in ["Pelvis", "L_Calf", "R_Calf", "Spine"] {
                let i = rig.bone_names.iter().position(|b| b == bone).unwrap();
                assert!(
                    !upright[i].abs_diff_eq(braced[i], 1e-4),
                    "{name} {both} {bone} frozen"
                );
                if bone == "Pelvis" {
                    assert!(
                        braced[i].w_axis.y < upright[i].w_axis.y,
                        "{name} {both} pelvis height {} vs {}",
                        braced[i].w_axis.y,
                        upright[i].w_axis.y
                    );
                }
            }
            let inv = rig.inverse_bind().unwrap();
            for gait in [5, 47, 46, 43, 70, 72, 71, 69, 55, 58, 57, 54] {
                for t in [0., 0.2, 0.4, 0.6] {
                    let mut pose = a.sample_pose(Some(&a.clips_by_id[&gait]), t, true);
                    if let Some(id) = a.graph_pose.map(|p| p.clip) {
                        ds2_core::animation::upper_body(
                            rig,
                            &mut pose,
                            a.sample_pose(Some(&a.clips_by_id[&id]), 0.33, false),
                            1.,
                        );
                    }
                    let clock = ds2_core::morpheme_runtime::GuardClock {
                        elapsed: 0.6 + t,
                        standing: 0.,
                        weight: 1.,
                    };
                    let layer = clock.layer(graph, route, rig, &pose, |s, t| a.guard_sample(s, t));
                    ds2_core::animation::guard_body(rig, &mut pose, layer, 1.);
                    let world = rig.world(&pose).unwrap();
                    for n in ["Spine1", "Head"] {
                        let i = rig.bone_names.iter().position(|b| b == n).unwrap();
                        assert!((world[i] * inv[i]).z_axis.z > 0.99999);
                    }
                    let (_, _, socket) = a.skin_pose(&pose);
                    let socket = socket.unwrap();
                    let plate = a.item_transform(socket, false);
                    assert!((plate * a.weapon_grip.inverse()).abs_diff_eq(socket, 1e-5));
                    assert!(plate.determinant() > 0.999);
                }
            }
        }
        a.kit
            .character
            .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_graph_routes() {
    let v = VirtualFileSystem::from_env(None).unwrap();
    let mut a = load_player_assets(&v).unwrap();
    a.equip_retail_combat_fixture(&v, [1000000, 1220000, 1820000, 11230000, 1000000, 11010000]);
    use ds2_core::morpheme_runtime::PlayerReaction::*;
    for (role, id) in [
        (GuardBreak, 658),
        (Stagger, 695),
        (BackstabAttempt, 365),
        (Backstab, 459),
        (GuardRiposte, 468),
        (Riposte, 513),
    ] {
        assert_eq!(a.reactions.get(&role), Some(&id));
        assert!(a.motions.contains_key(&id));
    }
    assert_eq!(
        a.graph
            .resolve_death(Default::default())
            .unwrap()
            .selection
            .clip,
        705
    );
    let mut chains = std::collections::HashSet::new();
    let mut codes = std::collections::BTreeSet::new();
    for item in a.kit.catalog.items(0) {
        let Gear::Hand(w) = item.gear else { continue };
        if (20..=37).contains(&(w.motions[0][0] / 1_000_000)) {
            codes.extend(w.motions.into_iter().flatten().filter(|&x| x != 0));
        }
    }
    let r = &mut a.graph;
    let missing = codes
        .iter()
        .copied()
        .filter(|&code| r.attack(code).is_none())
        .collect::<Vec<_>>();
    println!("coverage {} unique codes, missing {missing:?}", codes.len());
    // Non-attack slots can point to guard/utility leaves or absent banks.
    // Every available strike with a live hit window must dispatch.
    for code in missing {
        if let Some(key) = a.motion_clip(code)
            && let Some(id) = a.clips[&key].clip_id
        {
            assert!(
                a.timelines.get(&id).is_none_or(|a| a.hits.is_empty()),
                "missing attack {code}"
            );
        }
    }
    let mut variants = 0;
    for item in a.kit.catalog.items(0) {
        let Gear::Hand(w) = item.gear else { continue };
        let mut l = a.kit.character.loadout().clone();
        l.left[0] = Some(w);
        ds2_core::morpheme_runtime::WeaponGraphControlBridge::apply_left_variant(
            &mut l,
            &a.kit.catalog,
        );
        if l.left[0].unwrap().graph.category != w.graph.category {
            variants += 1;
            assert_eq!(item.name, "Majestic Greatsword");
        }
    }
    assert_eq!(variants, 1);
    for name in [
        "Dagger",
        "Longsword",
        "Uchigatana",
        "Twinblade",
        "Spear",
        "Halberd",
        "Whip",
        "Havel's Greatshield",
        "Santier's Spear",
        "Majestic Greatsword",
        "Bone Fist",
    ] {
        let items: Vec<_> = a
            .kit
            .catalog
            .items(0)
            .iter()
            .filter(|i| i.name == name)
            .map(|i| i.gear)
            .collect();
        assert!(!items.is_empty(), "{name}");
        for item in items {
            let Gear::Hand(w) = item else { panic!() };
            a.seed_slot(0, Some(w.item_id));
            for bank in 0..2 {
                a.bind_gear();
                if bank == 1 {
                    assert!(a.graph_pose.is_some(), "{name} stance");
                    assert!(
                        a.guard_route.as_ref().is_some_and(|g| g.recoil.is_some()),
                        "{name} guard"
                    );
                } else {
                    assert!(a.graph_arms[0].is_some(), "{name} arm");
                }
                if a.dispatch[0]
                    .as_ref()
                    .is_some_and(|d| d.kind == ActionKind::Guard)
                {
                    assert!(a.guard_route.is_some());
                    a.kit
                        .character
                        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
                    continue;
                }
                let mut chain = vec![];
                for kind in [
                    AttackKind::Light(0),
                    AttackKind::Light(1),
                    AttackKind::Heavy(0),
                ] {
                    let key = &a.resolved_clips.attacks[&kind];
                    let id = a.clips[key].clip_id.unwrap();
                    let route = a
                        .graph_routes
                        .get(&id)
                        .unwrap_or_else(|| panic!("{name} {bank} {kind:?} {id}"));
                    let r = &mut a.graph;
                    let live = r.play_attack(route, false, 0, 0., 1.).unwrap();
                    assert_eq!(live.selection.clip, id as u32);
                    assert_eq!(a.timelines[&id].id, route.motion);
                    let live = r.play_attack(route, false, 1, 1. / 60., 1.).unwrap();
                    assert!(live.normalized > 0.);
                    chain.push((
                        id,
                        a.timelines[&id].id,
                        route.state,
                        *live.selection.path.last().unwrap(),
                    ));
                }
                println!(
                    "{name} {} cat {} bank {bank} {chain:?} pose {:?}",
                    w.id, w.graph.category, a.graph_pose
                );
                chains.insert(chain);
                let nmb = &a.resolved_clips.attacks;

                if !w.class.is_shield()
                    && let Some(key) = nmb.get(&AttackKind::ShieldBash)
                {
                    assert_eq!(bank, 1);
                    let id = a.clips[key].clip_id.unwrap();
                    assert_eq!(a.timelines[&id].id, w.extra.support[1].0);
                    assert!(!a.timelines[&id].hits.is_empty());
                }

                a.kit
                    .character
                    .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
            }
        }
    }
    assert!(chains.len() >= 6);
    let mut paired = a.kit.catalog.items(0).iter().filter_map(|item| {
        let Gear::Hand(w) = item.gear else {
            return None;
        };
        (item.name == "Majestic Greatsword").then_some(w)
    });
    let base = paired.next().unwrap();
    let alt = paired.next().unwrap();
    a.seed_slot(3, Some(base.item_id));
    a.bind_gear();
    let heavy = AttackKind::Heavy(0);
    let id = a.left_moveset().unwrap().step(heavy).unwrap().clip.unwrap();
    assert_eq!(a.graph_routes[&id].motion, alt.motions[0][2]);
    assert_eq!(a.timelines[&id].id, alt.motions[0][2]);
    assert_eq!(a.kit.character.loadout().left[0].unwrap().id, base.id);

    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
    a.bind_gear();
    assert_eq!(
        a.kit.character.loadout().stance(),
        WeaponStance::TwoHandedLeft
    );
    let special = a
        .moveset(a.kit.character.loadout().stance())
        .step(AttackKind::ShieldBash)
        .unwrap()
        .clip
        .unwrap();
    assert_eq!(a.timelines[&special].id, alt.extra.support[1].0);
    println!(
        "left variant heavy {id}/{} secondary {special}/{}",
        a.timelines[&id].id, a.timelines[&special].id
    );
    assert!(a.graph_parry.is_none());
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
    let w = a.kit.character.loadout().right[0].unwrap();
    a.seed_slot(0, None);
    a.seed_slot(3, Some(w.item_id));
    a.bind_gear();
    let id = a.clips[&a.resolved_clips.left[&AttackKind::Light(0)]]
        .clip_id
        .unwrap();
    let route = &a.graph_routes[&id];
    let r = &mut a.graph;
    assert!(r.play_attack(route, true, 0, 0., 1.).is_some());
    assert!(r.attack_entry.is_some());
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
    a.bind_gear();
    assert_eq!(
        a.kit.character.loadout().stance(),
        WeaponStance::TwoHandedLeft
    );
    assert!(a.graph_pose.is_some());
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
    a.seed_slot(0, Some(w.item_id));
    a.fixture_attrs(|a| {
        a.strength = 99;
        a.dexterity = 99
    });
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
    a.bind_gear();
    assert_eq!(
        a.kit.character.loadout().stance(),
        WeaponStance::Powerstance
    );
    for kind in [
        AttackKind::Light(0),
        AttackKind::Light(1),
        AttackKind::Heavy(0),
    ] {
        let key = &a.resolved_clips.dual[&kind];
        let id = a.clips[key].clip_id.unwrap();
        let route = &a.graph_routes[&id];
        assert_eq!(a.timelines[&id].id, route.motion);
        assert!(a.graph.play_attack(route, true, 0, 0., 1.).is_some());
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_unarmed() {
    use AttackKind::*;
    use WeaponStance::*;
    let v = VirtualFileSystem::from_env(None).unwrap();
    let mut a = load_player_assets(&v).unwrap();
    a.equip_retail_combat_fixture(&v, [1000000, 1220000, 1820000, 11230000, 1000000, 11010000]);
    assert!(
        a.kit
            .catalog
            .items(0)
            .iter()
            .all(|i| !a.kit.consumables.items[&i.gear.id()].internal_weapon())
    );
    a.seed_slot(0, None);
    a.seed_slot(3, None);
    for stance in [OneHanded, TwoHandedRight, Powerstance, TwoHandedLeft] {
        if stance == TwoHandedLeft {
            a.seed_slot(0, a.kit.character.loadout().right[1].map(|w| w.item_id));
        }
        if stance != OneHanded {
            a.kit
                .character
                .apply_change(ds2_core::equipment::GearChange::Toggle {
                    hold: stance != TwoHandedRight,
                });
        }
        assert_eq!(a.kit.character.loadout().stance(), stance);
        a.bind_gear();
        assert!(a.right_weapon.is_none() && a.shield.is_none());
        if stance != Powerstance {
            assert!(a.graph_parry.is_some());
            assert!(!a.timelines[&a.graph_parry.unwrap()].parries.is_empty());
        }
        if a.kit.character.loadout().two_handed() {
            assert!(a.guard_route.as_ref().is_some_and(|g| g.recoil.is_some()));
        }
        for (left, moves) in [(false, Some(a.moveset(stance))), (true, a.left_moveset())] {
            let Some(moves) = moves else { continue };
            for kind in [Light(0), Light(1), Heavy(0), Heavy(1)] {
                if left && matches!(kind, Heavy(_)) {
                    continue;
                }
                let step = moves.step(kind).unwrap();
                let id = step.clip.unwrap();
                let route = &a.graph_routes[&id];
                let timeline = &a.timelines[&id];
                assert_eq!(route.motion, timeline.id);
                assert!(step.duration_frames > 0 && !timeline.hits.is_empty());
                let mut runtime = a.graph.clone();
                assert!(
                    runtime
                        .play_attack(
                            route,
                            left || matches!(stance, TwoHandedLeft | Powerstance),
                            0,
                            0.,
                            1.
                        )
                        .is_some()
                );
                for h in &timeline.hits {
                    let mut pose = a.sample_pose(
                        Some(&a.clips_by_id[&id]),
                        (h.time.start + h.time.end) * 0.5,
                        false,
                    );
                    if left || stance == TwoHandedLeft {
                        a.mirror_parry(&mut pose);
                    }
                    let (bones, _, _) = a.skin_pose(&pose);
                    let (channel, _) = h.hand_slot(left, stance == Powerstance);
                    let dummy = a.kit.character.loadout().fist_sockets()[channel].unwrap();
                    let palm = a.skeleton.socket_world_matrix(dummy, &bones).unwrap();
                    assert!(palm.is_finite());
                    if matches!(kind, Light(_)) {
                        assert!(palm.w_axis.z < -0.45, "wrong fist for {stance:?} {kind:?}");
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_pose_trees() {
    use ds2_core::morpheme_runtime::blend_layer;
    use ds2_formats::morpheme_network::Value;
    let v = VirtualFileSystem::from_env(None).unwrap();
    let mut a = load_player_assets(&v).unwrap();
    a.equip_retail_combat_fixture(&v, [1000000, 1220000, 1820000, 11230000, 1000000, 11010000]);
    for (right, left) in [
        ("Claymore", "Longsword"),
        ("Longsword", "Dagger"),
        ("Uchigatana", "Scimitar"),
        ("Longsword", "Longsword"),
        ("Twinblade", "Twinblade"),
    ] {
        let weapon = |name: &str| {
            a.kit
                .catalog
                .items(0)
                .iter()
                .find_map(|item| match item.gear {
                    Gear::Hand(w) if item.name == name => Some(w),
                    _ => None,
                })
                .unwrap()
        };
        let (r, l) = (weapon(right), weapon(left));
        if a.kit.character.loadout().stance() != WeaponStance::OneHanded {
            a.kit
                .character
                .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false })
        }
        a.seed_slot(0, Some(r.item_id));
        a.seed_slot(3, Some(l.item_id));
        a.fixture_attrs(|x| {
            x.strength = 99;
            x.dexterity = 99
        });
        let load = a.kit.character.loadout();
        println!(
            "{right}/{left} shared pose {} dual banks {:?} eligible {}",
            r.graph.poses[6] == l.graph.poses[7],
            [r, l].map(|w| w.motions[2][..3].iter().all(|&x| x != 0)),
            load.eligible()
        );
        assert_eq!(load.eligible(), right != "Claymore");
        if !load.eligible() {
            continue;
        }
        a.kit
            .character
            .apply_change(ds2_core::equipment::GearChange::Toggle { hold: true });
        a.bind_gear();
        assert!(a.graph_pose.is_some(), "{right}");
        let mut hands = [false; 2];
        for kind in [
            AttackKind::Light(0),
            AttackKind::Light(1),
            AttackKind::Heavy(0),
        ] {
            let id = a.clips[&a.resolved_clips.dual[&kind]].clip_id.unwrap();
            let route = &a.graph_routes[&id];
            let timeline = &a.timelines[&id];
            assert_eq!(timeline.id, route.motion);
            for hit in &timeline.hits {
                let sample = ds2_core::timeact::TimeActRunner(timeline).sample(0., hit.time.start);
                for active in sample.hits() {
                    hands[active.hand_slot(false, true).0] = true;
                }
            }
            assert!(a.graph.play_attack(route, true, 0, 0., 1.).is_some());
        }
        assert_eq!(hands, [true, true], "{right}/{left}");
    }
    let mut graph = a.graph.clone();
    for (index, root) in a.gait_trees.into_iter().enumerate() {
        let root = root.expect("speed tree");
        for speed in [0.5, 1.7, 3., 4.3, 6.] {
            graph.set(1, Value::Float(speed));
            graph.set(5, Value::Float(45.));
            let (mut p, layers) = graph
                .evaluate(root, 0.3, |id, t, mirror| {
                    let mut p = a.sample_pose(Some(a.clips_by_id.get(&(id as i32))?), t, true);
                    if mirror {
                        a.mirror_parry(&mut p);
                    }
                    Some(p)
                })
                .unwrap_or_else(|| panic!("tree {index} speed {speed}"));
            assert!(layers > 0);
            let stance = a.graph_pose.unwrap();
            let mask = graph.mask(stance.filter.unwrap()).unwrap();
            assert_eq!(mask.len(), p.len());
            let layer = a.sample_pose(Some(&a.clips_by_id[&stance.clip]), 1., false);
            blend_layer(&mut p, &layer, 1., Some(mask), false);
            assert!(
                p.iter()
                    .all(|x| x.rotation.is_normalized() && x.translation.is_finite())
            );
        }
    }

    // Reproduce the old full-strength arm overlay and compare it with
    // the graph on the same two running samples, including empty hands.
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
    for bare in [false, true] {
        if bare {
            a.seed_slot(0, None);
            a.seed_slot(3, None);
        }
        a.bind_gear();
        let r = &a.graph;
        let rig = a.rig.as_ref().unwrap();
        let mut graph = r.clone();
        graph.set(1, Value::Float(4.3));
        let samples = [0.15, 0.65].map(|phase| {
            let (mut p, _) = graph
                .evaluate(a.gait_trees[0].unwrap(), phase, |id, t, mirror| {
                    let mut p = a.sample_pose(Some(a.clips_by_id.get(&(id as i32))?), t, true);
                    if mirror {
                        a.mirror_parry(&mut p);
                    }
                    Some(p)
                })
                .unwrap();
            let mut old = p.clone();
            for (side, pose) in a.graph_arms.iter().enumerate() {
                let Some(pose) = pose else { continue };
                let key = &a.clips_by_id[&pose.clip];
                let mut layer = a.sample_pose(Some(key), a.clips[key].duration, false);
                if pose.mirror {
                    a.mirror_parry(&mut layer);
                }
                let mask = r.mask(pose.filter.expect("stance filter")).unwrap();
                blend_layer(&mut p, &layer, 1., Some(mask), false);
                ds2_core::animation::arm_stance(rig, &mut old, layer, side == 1);
            }
            (p, old)
        });
        for name in ["R_UpperArm", "L_UpperArm"] {
            let i = rig.bone_names.iter().position(|n| n == name).unwrap();
            let angle = samples[0].0[i]
                .rotation
                .angle_between(samples[1].0[i].rotation);
            let old = samples[0].1[i]
                .rotation
                .angle_between(samples[1].1[i].rotation);
            println!(
                "bare {bare} {name} swing {:.1} vs {:.1} degrees",
                angle.to_degrees(),
                old.to_degrees()
            );
            assert!(angle > old + 0.01);
        }
        // Rolls do not use a stance overlay. Only the outgoing run can
        // differ, and both paths must converge after the action fade.
        use crate::pose::{PoseBlender, PoseKind};
        for roll in [&a.resolved_clips.fast_roll, &a.resolved_clips.fat_roll] {
            let key = roll.as_deref().unwrap();
            let dt = 1. / 60.;
            let mut paths = [PoseBlender::default(), PoseBlender::default()];
            for (path, run) in paths.iter_mut().zip([&samples[0].0, &samples[0].1]) {
                path.update(None, PoseKind::Loop, 0., dt, run.clone());
            }
            for tick in 0..=6 {
                let t = tick as f32 * dt;
                let raw = a.sample_pose(Some(key), t, false);
                for path in &mut paths {
                    let displayed = path.update(Some(key), PoseKind::Action, t, dt, raw.clone());
                    if tick >= 5 {
                        assert_eq!(displayed, raw);
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_belt_playback() {
    use ds2_core::{ActionState, item_use::*, sp_effect_runtime::SpEffectRuntime};
    let vfs = VirtualFileSystem::from_env(None).unwrap();
    let assets = load_player_assets(&vfs).unwrap();
    let mut data = assets.kit.consumables.clone();
    let flask = 60155000;
    let failure = data.items[&flask].item_type.unwrap().item_id_when_failure as u32;
    assert_eq!(failure, 60155010);
    assert_eq!(data.items[&failure].item_type.unwrap().item_motion_type, 40);
    for (id, count, cap, change) in [
        (flask, 1, 0., 0.8),
        (flask, 2, 0., 0.8),
        (60010000, 1, 0.3, 2.),
        (60310000, 1, 0.2, 2.),
    ] {
        if count > 1 {
            // Exercise a mod enabling repeats after checking the unmodified flask.
            data.items
                .get_mut(&id)
                .unwrap()
                .item_usage
                .as_mut()
                .unwrap()
                .allow_multiple_use = true;
        }
        let ty = data.items[&id].item_type.unwrap();
        assert_eq!(
            (
                ty.item_use_max_speed,
                ty.speed_change_sec,
                ty.speed_return_sec
            ),
            (cap, change, 0.5)
        );
        let mut character = CharacterState::from_owned(
            PlayerLoadout::new(
                assets.kit.character.loadout().attrs,
                assets.kit.character.loadout().unarmed(),
            ),
            ItemBag::new(vec![count]),
            Default::default(),
        )
        .unwrap();
        character.acquire(id, 1, &data.items);
        character.equip(&assets.kit.catalog, 14, Some(id)).unwrap();
        let mut effects = SpEffectRuntime::default();
        let mut ctx = ItemContext {
            data: &data,
            character: &mut character,
            effects: &mut effects,
            max_hp: 1500,
            timelines: &assets.timelines,
        };
        let mut c = ItemUseController::default();
        for attempt in 0..=usize::from(id == flask) {
            assert_eq!(
                c.try_start(&ctx, &assets.graph, false, None),
                StartItemOutcome::Started
            );
            c.set_motion(cap, 45.);
            let route = c.route().unwrap();
            assert_eq!(route.blend, if cap > 0. { 1. } else { 0. });
            for root in assets.gait_trees {
                let (_, _, stride) = assets
                    .sample_gait(&route.graph, root.unwrap(), 0.25)
                    .unwrap();
                if cap > 0. {
                    assert!(stride.length() > 1e-5, "missing stride for {id} {root:?}");
                }
            }
            let mut commits = 0;
            let mut stages = Vec::new();
            for _ in 0..1200 {
                let Some(route) = c.route() else { break };
                let clip = route.graph.playback.as_ref().unwrap().selection.clip as i32;
                assert!(assets.clips_by_id.contains_key(&clip));
                let stage = assets.timelines[&clip].id;
                if stage == 180200 && stages.contains(&180201) {
                    assert!(route.graph.playback.as_ref().unwrap().elapsed > 0.8);
                }
                stages.push(stage);
                if ctx.character.bag().display_count(id) > 1 {
                    c.queue_repeat(&ctx);
                }
                let before = ctx.character.bag().display_count(id);
                c.tick_60hz(&mut ctx, ActionState::Locomotion, 6., 6.);
                assert_eq!(c.speed_limit(), Some(cap));
                commits += before - ctx.character.bag().display_count(id);
            }
            assert!(!c.active());
            stages.dedup();
            if attempt == 1 {
                assert_eq!(stages, [180200, 180202]);
            } else if id == flask {
                assert_eq!(stages, [180200, 180201, 180200]);
            }
            assert_eq!(
                commits,
                if attempt == 1 {
                    0
                } else if id == flask {
                    count
                } else {
                    1
                }
            );
            assert_eq!(ctx.character.bag().display_count(id), 0);
            assert!(!ctx.effects.active.is_empty());
        }
    }
}
