use ds2_core::{
    equipment::{BeltItem, CharacterState, Gear, InventoryCatalog},
    item_use::Consumables,
    sp_effect_runtime::{ApplyOutcome, SpEffectRuntime},
};

pub fn grant(
    catalog: &InventoryCatalog,
    data: &Consumables,
    character: &mut CharacterState,
) -> Option<String> {
    if character.dev_tools() != ds2_core::equipment::DevTools::Enabled {
        return None;
    }
    let mut heal = None;
    let mut defense = Vec::new();
    let mut stamina = Vec::new();
    let mut unsupported = None;
    for entry in &catalog.0[6] {
        let Gear::Belt(slot) = entry.gear else {
            continue;
        };
        let Some(item) = data.items.get(&slot.id) else {
            continue;
        };
        if item.special_reset
            || item.item_type.is_none()
            || !character.bag().can_add(slot.id, 1, &data.items)
        {
            continue;
        }
        if item.enchant_type() != 0 {
            unsupported.get_or_insert(slot);
            continue;
        }
        let Some(key) = item.reinforced_effect_id(0, data.limits, &data.active_item_effects) else {
            continue;
        };
        let script = &data.active_item_effects[&key];
        // Evaluate in isolation so current buffs cannot bias the kit.
        let mut effects = SpEffectRuntime::default();
        if effects.apply_active_item(key, item, script, 100) == ApplyOutcome::Unsupported {
            if !script.unsupported_tags.is_empty() {
                unsupported.get_or_insert(slot);
            }
            continue;
        }
        let Some(effect) = effects.active.first() else {
            continue;
        };
        if !character.bag().can_add(slot.id, 3, &data.items)
            || !item.item_usage.is_some_and(|u| {
                u.permit_offline && matches!(u.condition, 1 | 7) && u.event_flag <= 0
            })
        {
            continue;
        }
        if effect.hot.is_some() {
            heal.get_or_insert(slot);
            continue;
        }
        if effect.target_region == 0 || !effect.total_sec.is_finite() || effect.total_sec <= 0. {
            continue;
        }
        if effect.modifiers.bonus_elemental_def.iter().any(|&v| v > 0.) {
            defense.push((slot, effect.target_region));
        }
        if effect.modifiers.stamina_regen_bonus_ratio > 0. {
            stamina.push((slot, effect.target_region));
        }
    }
    let pair = defense
        .iter()
        .flat_map(|a| stamina.iter().map(move |b| (a, b)))
        .filter(|(a, b)| a.0.id != b.0.id)
        .max_by_key(|(a, b)| a.1 == b.1);
    let (def, regen) = match pair {
        Some((a, b)) => (Some(a.0), Some(b.0)),
        None => (
            defense.first().map(|a| a.0),
            stamina.first().filter(|_| defense.is_empty()).map(|b| b.0),
        ),
    };
    let mut summary = Vec::new();
    let mut add = |label, slot: Option<BeltItem>, count| {
        let Some(slot) = slot else {
            summary.push(format!("{label} unavailable"));
            return;
        };
        let added = character.acquire(slot.id, count, &data.items);
        if added > 0
            && character.equipped_count(slot.id) == 0
            && let Some(index) = character.loadout().belt.iter().position(Option::is_none)
        {
            let _ = character.equip(catalog, 14 + index, Some(slot.id));
        }
        let name = catalog
            .1
            .get(&slot.id)
            .map_or("?", |entry| entry.name.as_str());
        println!("F7 {label} +{added} {name} ({})", slot.id);
        summary.push(format!("{label} +{added}"));
    };
    add("Heal", heal, 3);
    add("Resist", def, 3);
    add("Stamina", regen, 3);
    add("Unsupported", unsupported, 1);
    if character
        .bag()
        .entries
        .iter()
        .any(|(id, e)| e.count > 0 && data.items.get(id).is_some_and(|d| d.special_reset))
    {
        character.refill_for_test_kit(3);
        summary.push(format!("Flask x{}", character.bag().flask_max_charges()));
    }
    character.grant_souls(50_000);
    Some(format!(
        "Souls {} | F7  {}",
        character.wallet().souls,
        summary.join("  ")
    ))
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_consumables_kit() {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let assets = crate::map_loader::load_player_assets_with_tools(
        &vfs,
        ds2_core::equipment::DevTools::Enabled,
    )
    .unwrap();
    let mut kit = assets.kit;
    let status = grant(&kit.catalog, &kit.consumables, &mut kit.character).unwrap();
    assert!(!status.contains("unavailable"), "{status}");
    use ds2_core::item_use::{ItemContext, ItemUseController, StartItemOutcome};
    for slot in kit.character.loadout().belt.iter().flatten() {
        let mut character = kit.character.clone();
        while character.loadout().active_belt_item().unwrap().id != slot.id {
            assert!(character.cycle_belt());
        }
        let ctx = ItemContext {
            data: &kit.consumables,
            character: &mut character,
            effects: &mut SpEffectRuntime::default(),
            max_hp: 1000,
            timelines: &assets.timelines,
        };
        let outcome = ItemUseController::default().try_start(&ctx, &assets.graph, false, None);
        assert_eq!(
            outcome,
            if ctx.character.bag().count(slot.id) == 1 {
                StartItemOutcome::Unsupported
            } else {
                StartItemOutcome::Started
            }
        );
    }
}

#[test]
fn kit_matches_decoded_effects_and_preserves_occupied_slots() {
    use ds2_core::equipment::{InventoryItem, ItemParamRecord, join_flask_levels};
    use ds2_formats::{ParamFile, param::encode_param_table, sp_effect::decode_sp_effect};

    // One event with a single instruction and inline argument data.
    let script = |bank: u32, op: u32, words: &[u32]| {
        let mut evd = vec![0; 224];
        evd[..8].copy_from_slice(b"EVD\0\0\xff\0\0");
        let size = (words.len() * 4) as u64;
        for (offset, value) in [
            (16, 1u64),
            (24, 144),
            (32, 1),
            (40, 192),
            (72, 224),
            (112, size),
            (120, 224),
            (144, 99),
            (152, 1),
            (192, u64::from(bank) | (u64::from(op) << 32)),
            (200, size),
        ] {
            evd[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        evd.extend(words.iter().flat_map(|v| v.to_le_bytes()));
        decode_sp_effect(&evd, None, 99).unwrap()
    };
    let table = |name: &str, rows: &[(u32, Option<&str>, &[u8])]| {
        ParamFile::parse(&encode_param_table(name, 1, true, false, rows)).unwrap()
    };
    let rows = [(31, 0), (31, 0), (32, 7), (33, 7), (33, 9), (34, 0)].map(|(effect, region)| {
        let mut row = [0u8; 84];
        row[20..44].fill(255);
        row[4] = effect;
        row[56..60].copy_from_slice(&1f32.to_le_bytes());
        row[64] = 8;
        row[68] = 4;
        row[74] = 9;
        row[76] = region;
        row[79] = 8;
        row
    });
    let mut ty = [0; 28];
    ty[24] = 8;
    let mut items = ItemParamRecord::parse_with_usage(
        &table(
            "ITEM_PARAM",
            &rows
                .iter()
                .enumerate()
                .map(|(i, r)| (i as u32 + 71, None, r.as_slice()))
                .collect::<Vec<_>>(),
        ),
        &table("ITEM_TYPE_PARAM", &[(8, None, &ty)]),
        &table("ITEM_USAGE_PARAM", &[(4, None, &[0, 0, 0, 0, 7, 76, 0, 0])]),
    );
    let levels = join_flask_levels(
        &mut items,
        &table(
            "ESTUS_FLASK_LV_DATA_PARAM",
            &[
                (1, None, &[71, 0, 0, 0, 1, 0, 0, 0]),
                (2, None, &[71, 0, 0, 0, 4, 0, 0, 0]),
            ],
        ),
    );
    let mut catalog = InventoryCatalog::default();
    for item in items.values() {
        let entry = InventoryItem {
            gear: Gear::Belt(BeltItem {
                id: item.id,
                icon_id: 0,
                max_num: item.max_num,
                special_reset: item.special_reset,
            }),
            name: item.id.to_string(),
            description: String::new(),
            model: 0,
        };
        catalog.0[6].push(entry.clone());
        catalog.1.insert(item.id, entry);
    }
    let time = 8f32.to_bits();
    let data = Consumables {
        items,
        active_item_effects: [
            (31, script(101050, 0, &[50, time, 1])),
            (32, script(100090, 4, &[time, (15 << 16) | 2])),
            (33, script(100090, 1, &[time, 1.4f32.to_bits()])),
            (34, script(100120, 9, &[])),
        ]
        .into(),
        ..Default::default()
    };
    let mut character = CharacterState::from_owned(
        crate::test_loadout::loadout(),
        ds2_core::equipment::ItemBag::new(levels),
        Default::default(),
    )
    .unwrap()
    .with_dev_tools(ds2_core::equipment::DevTools::Enabled);
    grant(&catalog, &data, &mut character).unwrap();
    assert_eq!(character.bag().flask_max_charges(), 1);
    assert_eq!(
        [71, 72, 73, 74, 75, 76].map(|id| character.bag().count(id)),
        [0, 3, 3, 3, 0, 1]
    );
    assert_eq!(
        character
            .loadout()
            .belt
            .iter()
            .flatten()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [72, 73, 74, 76]
    );
    character.acquire(71, 1, &data.items);
    assert!(character.consume_one(71));
    let before = character.loadout().belt;
    grant(&catalog, &data, &mut character).unwrap();
    assert_eq!(character.loadout().belt, before);
    assert_eq!(character.bag().flask_max_charges(), 4);
    assert_eq!(character.bag().display_count(71), 4);
}
