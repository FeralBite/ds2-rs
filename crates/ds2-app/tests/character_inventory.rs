mod support;
use ds2_app::map_loader::PlayerKit;
use ds2_core::{ezstate::*, stats::*};
use ds2_formats::esd::{EsdFile, EsdState, EsdStateGroup};
use support::*;

fn kit() -> PlayerKit {
    load(&base()).unwrap()
}

fn shop(k: &PlayerKit) -> MapScripts {
    let empty = table("EMPTY_PARAM", &[(1, &[0; 4])]);
    let mut data =
        MapScripts::from_generator_tables(&empty, &empty, &table("EVENT_PARAM", &[(9, &[0; 13])]));
    let state = EsdState {
        id: 0,
        entry_commands: vec![],
        exit_commands: vec![],
        while_commands: vec![],
        conditions: vec![],
    };
    let group = EsdStateGroup {
        id: 0,
        states: [(0, state)].into(),
    };
    data.event = Some(EsdFile {
        long_format: true,
        version_major: 2,
        version_minor: 2,
        unk04: 1,
        project_unk0: 1,
        project_guid: [0; 16],
        name: None,
        state_groups: [(0, group)].into(),
    });
    data.items = k.consumables.items.clone();
    data.npc_events.insert(
        8,
        NpcEventRecord {
            id: 8,
            shop_start: 1,
            shop_end: 2,
            ..Default::default()
        },
    );
    for (id, item_id, stock) in [(1, 71, -1), (2, 73, 1)] {
        data.shop_lineup.insert(
            id,
            ShopLineupRecord {
                id,
                item_id,
                stock,
                price: 7,
                price_rate: 1.,
                ..Default::default()
            },
        );
    }
    data
}
fn open(data: &MapScripts) -> EzStateRuntime<'_> {
    let mut rt = EzStateRuntime::new(data);
    rt.world.service = Some(ActiveServiceMenu {
        event_id: 9,
        speaker: 8,
        kind: ServiceMenuKind::Shop { npc_event_id: 8 },
        max_distance: None,
    });
    rt
}
fn staged(k: &PlayerKit) -> (LevelUpSession, LevelUpCostTable) {
    let mut session = k.character.level_up_session();
    let mut row = [0; 12];
    word(&mut row, 8, 11);
    let costs = LevelUpCostTable::parse(&table(
        "CHR_LEVEL_UP_SOULS_PARAM",
        &[(session.base_level, &row)],
    ));
    assert!(session.step_attr(1, &costs, k.character.wallet().souls));
    (session, costs)
}
#[test]
fn starting_character_has_one_authoritative_owner() {
    let k = kit();
    let c = &k.character;
    assert_eq!(c.loadout().attrs, k.start.status.to_attributes());
    assert_eq!(
        [67, 71, 72, 73, 74, 75].map(|id| c.bag().count(id)),
        [0, 1, 1, 1, 7, 4]
    );
    for s in 0..24 {
        if let Some(g) = c.loadout().equipped(s) {
            assert!(c.bag().count(g.id()) >= c.equipped_count(g.id()))
        }
    }
}
#[test]
fn esd_attachment_preserves_character_and_grants() {
    let mut c = kit().character;
    c.grant_souls(31);
    c.consume_one(74);
    let data = MapScripts::default();
    for _ in 0..2 {
        EzStateRuntime::new(&data).step_with_character(
            0.,
            Default::default(),
            Default::default(),
            Some(&mut c),
        );
    }
    assert_eq!(
        (c.bag().count(74), c.bag().count(75), c.wallet().souls),
        (6, 4, 31)
    );
}
#[test]
fn character_remains_usable_without_esd() {
    let mut c = kit().character;
    assert!(c.consume_one(74));
    c.grant_souls(33);
    c.respawn();
    assert_eq!((c.bag().count(74), c.wallet().soul_memory), (6, 33));
}
#[test]
fn purchase_level_up_rest_and_respawn_share_character() {
    let mut k = kit();
    let data = shop(&k);
    let mut rt = open(&data);
    k.character.grant_souls(50);
    assert!(rt.try_purchase_shop_item(&mut k.character, 1, 1));
    let (session, costs) = staged(&k);
    let c = &mut k.character;
    assert!(c.level_up(&session, &costs));
    assert!(!c.level_up(&session, &costs));
    c.rest();
    c.respawn();
    assert_eq!(c.loadout().attrs, session.staged_attrs);
    assert_eq!(
        (
            c.wallet().souls,
            c.wallet().soul_memory,
            c.wallet().spent_souls[&8]
        ),
        (32, 50, 7)
    );
    assert_eq!((c.bag().count(71), c.equipped_count(71)), (2, 1));
}
#[test]
fn failed_purchase_preserves_character_and_stock() {
    let mut k = kit();
    let data = shop(&k);
    let mut rt = open(&data);
    let c = &mut k.character;
    assert!(!rt.try_purchase_shop_item(c, 2, 1));
    assert!(rt.world.shop_sold.is_empty());
    c.grant_souls(20);
    assert!(!rt.try_purchase_shop_item(c, 2, 2));
    assert_eq!((c.bag().count(73), c.wallet().souls), (1, 20));
    assert!(rt.try_purchase_shop_item(c, 2, 1));
    assert!(!rt.try_purchase_shop_item(c, 2, 1));
    assert_eq!((rt.world.shop_sold[&2], c.wallet().souls), (1, 13));
}
#[test]
fn cancelled_level_up_preserves_wallet_and_attributes() {
    let mut k = kit();
    k.character.grant_souls(60);
    let attrs = k.character.loadout().attrs;
    {
        let (session, _) = staged(&k);
        assert_ne!(attrs, session.staged_attrs);
    }
    assert_eq!(k.character.loadout().attrs, attrs);
    assert_eq!(k.character.wallet().souls, 60);
}
use ds2_core::equipment::*;

// Keep the parsed row references but relocate the possession keys.
fn empty() -> PlayerKit {
    let mut k = kit();
    let l = k.character.loadout();
    k.character = CharacterState::from_owned(
        PlayerLoadout::new(l.attrs, l.unarmed()),
        ItemBag::new(vec![2, 4]),
        Default::default(),
    )
    .unwrap();
    for (id, source, group) in [
        (81, 71, 0),
        (82, 71, 0),
        (83, 73, 5),
        (84, 74, 6),
        (85, 72, 2),
        (86, 72, 3),
        (87, 72, 4),
    ] {
        let mut d = k.consumables.items[&source].clone();
        d.id = id;
        d.special_reset = id == 84;
        k.consumables.items.insert(id, d);
        let mut entry = k.catalog.0[match source {
            71 => 0,
            72 => 1,
            73 => 5,
            _ => 6,
        }]
        .iter()
        .find(|i| i.gear.id() == source)
        .unwrap()
        .clone();
        match &mut entry.gear {
            Gear::Hand(w) => {
                w.item_id = id;
                if id == 82 {
                    w.class = WeaponClass::Shield
                }
            }
            Gear::Armor((a, _)) => {
                a.item_id = id;
                a.slot_category = group as u8;
            }
            Gear::Ring((r, e)) => {
                r.item_id = id;
                e.hp_per_second = 3.;
            }
            Gear::Belt(b) => {
                b.id = id;
                b.special_reset = true;
            }
        }
        k.catalog.0[group].push(entry);
    }
    k
}
fn give(k: &mut PlayerKit, id: u32, n: u32) {
    assert_eq!(k.character.acquire(id, n, &k.consumables.items), n);
    k.character.validate_equipment().unwrap();
}
fn equip(k: &mut PlayerKit, s: usize, id: Option<u32>) -> Result<(), EquipError> {
    let result = k.character.equip(&k.catalog, s, id);
    k.character.validate_equipment().unwrap();
    result
}
fn equipped(id: u32, n: u32, s: usize) -> PlayerKit {
    let mut k = empty();
    give(&mut k, id, n);
    equip(&mut k, s, Some(id)).unwrap();
    k
}
#[test]
fn unowned_catalog_item_cannot_be_equipped_directly() {
    let mut k = empty();
    assert_eq!(equip(&mut k, 0, Some(71)), Err(EquipError::NotOwned));
    assert_eq!(
        equip(&mut k, 0, Some(67)),
        Err(EquipError::InternalEquipment)
    );
    assert_eq!(k.character.acquire(67, 1, &k.consumables.items), 0);
}
#[test]
fn relocated_item_ids_preserve_equipment_identity() {
    let mut k = equipped(81, 1, 0);
    assert_eq!(k.character.loadout().primary().unwrap().id, 83);
    assert_eq!(equip(&mut k, 3, Some(71)), Err(EquipError::NotOwned));
    assert_eq!(k.character.equipped_count(81), 1);
}
#[test]
fn single_weapon_copy_cannot_fill_two_slots() {
    let mut k = equipped(71, 1, 0);
    assert_eq!(equip(&mut k, 3, Some(71)), Err(EquipError::NoAvailableCopy));
    assert_eq!(k.character.equipped_slots(71), [0]);
}
#[test]
fn second_weapon_copy_unlocks_second_hand() {
    let mut k = equipped(71, 1, 0);
    give(&mut k, 71, 1);
    equip(&mut k, 3, Some(71)).unwrap();
    assert_eq!(k.character.equipped_slots(71), [0, 3]);
    assert_eq!(equip(&mut k, 1, Some(71)), Err(EquipError::NoAvailableCopy));
}
#[test]
fn shield_copies_obey_the_same_reservation_rules() {
    let mut k = equipped(82, 1, 3);
    assert!(k.character.loadout().combat_left().class.is_shield());
    assert_eq!(equip(&mut k, 0, Some(82)), Err(EquipError::NoAvailableCopy));
    give(&mut k, 82, 1);
    equip(&mut k, 0, Some(82)).unwrap();
    assert_eq!(k.character.available_count(82), 0);
}
#[test]
fn inactive_hand_slots_reserve_owned_copies() {
    let mut k = equipped(71, 1, 5);
    assert_eq!(equip(&mut k, 1, Some(71)), Err(EquipError::NoAvailableCopy));
    k.character.apply_change(GearChange::Cycle { left: true });
    assert_eq!(k.character.equipped_slots(71), [5]);
}
#[test]
fn reconfirming_current_slot_does_not_require_another_copy() {
    for (s, id) in [(0, 71), (6, 72), (10, 73), (14, 74)] {
        let mut k = equipped(id, 1, s);
        equip(&mut k, s, Some(id)).unwrap();
        assert_eq!(k.character.available_count(id), 0);
    }
}
#[test]
fn unequipping_releases_copy_without_removing_ownership() {
    let mut k = equipped(71, 1, 0);
    equip(&mut k, 0, None).unwrap();
    assert_eq!(k.character.available_count(71), 1);
    equip(&mut k, 3, Some(71)).unwrap();
}
#[test]
fn ownership_loss_reconciles_slots_deterministically() {
    let mut k = equipped(71, 2, 3);
    equip(&mut k, 0, Some(71)).unwrap();
    give(&mut k, 72, 1);
    equip(&mut k, 6, Some(72)).unwrap();
    let c = &mut k.character;
    c.remove(71, 1);
    assert_eq!(c.equipped_slots(71), [0]);
    assert!(c.take_equipment_removal());
    c.remove(71, 1);
    assert_eq!(c.equipped_count(71), 0);
    assert_eq!(c.equipped_slots(72), [6]);
    c.validate_equipment().unwrap();
}
#[test]
fn failed_equipment_change_is_atomic() {
    let mut k = equipped(71, 1, 0);
    k.character.grant_souls(17);
    let before = format!("{:?}", k.character);
    for (s, id, error) in [
        (24, 71, EquipError::InvalidSlot),
        (usize::MAX, 71, EquipError::InvalidSlot),
        (0, 81, EquipError::NotOwned),
        (0, 999, EquipError::UnknownItem),
    ] {
        assert_eq!(equip(&mut k, s, Some(id)), Err(error));
        assert_eq!(before, format!("{:?}", k.character));
    }
}
#[test]
fn armor_requires_ownership_and_correct_decoded_slot() {
    let mut k = empty();
    for (s, id) in (6..10).zip([72, 85, 86, 87]) {
        assert_eq!(equip(&mut k, s, Some(id)), Err(EquipError::NotOwned));
        give(&mut k, id, 1);
        assert_eq!(
            equip(&mut k, 6 + (s - 5) % 4, Some(id)),
            Err(EquipError::IncompatibleSlot)
        );
        equip(&mut k, s, Some(id)).unwrap();
    }
}
#[test]
fn unequipping_armor_preserves_possession() {
    let mut k = equipped(72, 1, 6);
    equip(&mut k, 6, None).unwrap();
    assert_eq!(k.character.available_count(72), 1);
}
#[test]
fn duplicate_ring_is_rejected_even_with_multiple_copies() {
    let mut k = equipped(73, 2, 11);
    assert_eq!(equip(&mut k, 10, Some(73)), Err(EquipError::DuplicateRing));
    assert_eq!(k.character.equipped_slots(73), [11]);
}
#[test]
fn distinct_ring_items_are_not_grouped_by_icon_or_name() {
    let mut k = equipped(73, 1, 10);
    give(&mut k, 83, 1);
    equip(&mut k, 11, Some(83)).unwrap();
    let [Some((a, _)), Some((b, _)), ..] = k.character.loadout().rings else {
        panic!()
    };
    assert_eq!(a.id, b.id);
    assert_ne!(a.item_id, b.item_id);
}
#[test]
fn unverified_variant_families_do_not_override_distinct_item_keys() {
    let mut k = equipped(73, 1, 10);
    let mut variant = k.catalog.0[5][0].clone();
    let Gear::Ring((r, _)) = &mut variant.gear else {
        unreachable!()
    };
    r.item_id = 83;
    k.catalog.0[5][1] = variant;
    give(&mut k, 83, 1);
    equip(&mut k, 11, Some(83)).unwrap();
    assert_eq!(k.character.equipped_slots(73), [10]);
    assert_eq!(k.character.equipped_slots(83), [11]);
}
#[test]
fn ring_replacement_preserves_unrelated_effects() {
    let mut k = equipped(83, 1, 11);
    give(&mut k, 73, 1);
    let effect = k.character.loadout().effects().hp_per_second;
    assert_eq!(effect, 3.);
    equip(&mut k, 10, Some(73)).unwrap();
    equip(&mut k, 10, None).unwrap();
    assert_eq!(k.character.loadout().effects().hp_per_second, effect);
}
#[test]
fn belt_rejects_duplicate_item_assignments() {
    let mut k = equipped(74, 7, 14);
    assert_eq!(
        equip(&mut k, 23, Some(74)),
        Err(EquipError::DuplicateBeltItem)
    );
    assert_eq!(k.character.equipped_slots(74), [14]);
}
#[test]
fn last_consumable_removes_its_belt_assignment() {
    let mut k = equipped(74, 1, 15);
    assert!(k.character.consume_one(74));
    assert_eq!(k.character.loadout().active_belt_slot(), None);
}
fn depleted() -> PlayerKit {
    let mut k = equipped(84, 1, 23);
    assert!(k.character.consume_one(84));
    assert!(k.character.consume_one(84));
    assert!(!k.character.consume_one(84));
    k
}
#[test]
fn empty_refillable_flask_remains_owned_and_slotted() {
    let k = depleted();
    let c = &k.character;
    assert_eq!((c.bag().count(84), c.bag().display_count(84)), (1, 0));
    assert_eq!(c.equipped_slots(84), [23]);
}
#[test]
fn rest_recharges_without_regranting_flask() {
    let mut k = depleted();
    k.character.rest();
    k.character.rest();
    assert_eq!(
        (
            k.character.bag().count(84),
            k.character.bag().display_count(84)
        ),
        (1, 2)
    );
}
#[test]
fn belt_cursor_recovers_after_stack_depletion() {
    let mut k = equipped(74, 1, 20);
    give(&mut k, 84, 1);
    equip(&mut k, 15, Some(84)).unwrap();
    assert_eq!(k.character.loadout().active_belt_slot(), Some(6));
    k.character.consume_one(74);
    assert_eq!(k.character.loadout().active_belt_slot(), Some(1));
}

#[test]
fn catalog_is_independent_of_owned_possessions() {
    let mut k = empty();
    let all = k.catalog.items(0).len();
    assert!(all >= 3);
    assert!(k.catalog.picker(0, &k.character).is_empty());
    give(&mut k, 71, 1);
    assert_eq!(k.catalog.items(0).len(), all);
    assert_eq!(k.catalog.picker(0, &k.character).len(), 1);
}
#[test]
fn all_equipment_categories_filter_by_ownership() {
    let mut k = empty();
    for s in 0..24 {
        assert!(k.catalog.picker(s, &k.character).is_empty());
    }
    for id in [71, 72, 85, 86, 87, 73, 74] {
        give(&mut k, id, 1);
    }
    for s in 0..24 {
        let items = k.catalog.picker(s, &k.character);
        assert_eq!(items.len(), 1);
        let i = &items[0];
        assert_eq!((i.owned, i.equipped, i.available), (1, 0, 1));
        assert!(i.eligibility.is_ok());
    }
    let k = depleted();
    assert_eq!(
        k.catalog.picker(14, &k.character)[0].eligibility,
        Err(EquipError::DuplicateBeltItem)
    );
}
#[test]
fn inventory_browser_excludes_unowned_equipment() {
    let mut k = empty();
    for (category, id) in [71, 82, 72, 73, 74].into_iter().enumerate() {
        let menu = PauseMenuState {
            category,
            ..Default::default()
        };
        assert!(menu.browser(&k.catalog, &k.character).is_empty());
        give(&mut k, id, 1);
        let items = menu.browser(&k.catalog, &k.character);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].gear.id(), id);
    }
}
#[test]
fn empty_pickers_are_safe_for_all_navigation() {
    use MenuInput::*;
    let k = empty();
    for slot in 0..24 {
        let mut m = PauseMenuState {
            slot,
            mode: MenuMode::SlotSelect,
            ..Default::default()
        };
        for _ in 0..2 {
            for key in [Confirm, Move(1), Move(-1), Move(24), Move(-24), Confirm] {
                assert!(m.input(key, &k.catalog, &k.character).is_none());
                assert_eq!((m.mode, m.cursor), (MenuMode::ItemPicker, 0));
            }
            m.input(Back, &k.catalog, &k.character);
            assert_eq!(m.mode, MenuMode::SlotSelect);
        }
    }
    let mut m = PauseMenuState {
        mode: MenuMode::Inventory,
        ..Default::default()
    };
    for _ in 0..5 {
        for key in [Move(1), Move(6), Move(-24), Confirm] {
            assert!(m.input(key, &k.catalog, &k.character).is_none());
            assert_eq!(m.cursor, 0);
        }
    }
}
#[test]
fn picker_preserves_identity_and_rechecks_before_confirmation() {
    let mut k = empty();
    give(&mut k, 81, 1);
    give(&mut k, 82, 1);
    let mut m = PauseMenuState {
        mode: MenuMode::SlotSelect,
        ..Default::default()
    };
    m.input(MenuInput::Confirm, &k.catalog, &k.character);
    give(&mut k, 71, 1);
    m.reconcile(&k.catalog, &k.character);
    assert_eq!((m.cursor, m.selected_item), (1, Some(81)));
    k.character.remove(81, 1);
    assert!(
        m.input(MenuInput::Confirm, &k.catalog, &k.character)
            .is_none()
    );
    assert_eq!(m.selected_item, Some(82));
    equip(&mut k, 3, Some(82)).unwrap();
    assert!(
        m.input(MenuInput::Confirm, &k.catalog, &k.character)
            .is_none()
    );
    let choices = k.catalog.picker(0, &k.character);
    assert_eq!(choices[1].equipped_slots, [3]);
    assert_eq!(choices[1].eligibility, Err(EquipError::NoAvailableCopy));
}
#[test]
fn purchase_immediately_unlocks_picker_entry() {
    let mut k = empty();
    let data = shop(&k);
    let mut rt = open(&data);
    k.character.grant_souls(20);
    for (line, slot) in [(1, 0), (2, 10)] {
        assert!(k.catalog.picker(slot, &k.character).is_empty());
        assert!(rt.try_purchase_shop_item(&mut k.character, line, 1));
        assert_eq!(k.catalog.picker(slot, &k.character).len(), 1);
    }
}
#[test]
fn script_removal_is_visible_to_the_next_equipped_query() {
    use ds2_core::esd_vm::{EsdHost, EsdValue};
    let mut k = equipped(71, 1, 0);
    let mut data = shop(&k);
    data.event
        .as_mut()
        .unwrap()
        .state_groups
        .get_mut(&0)
        .unwrap()
        .states
        .get_mut(&0)
        .unwrap()
        .entry_commands
        .push(ds2_formats::esd::EsdCommand {
            bank: 99,
            id: 11,
            args: vec![],
        });
    let mut rt = EzStateRuntime::new(&data);
    rt.registry.command(99, 11, |host, _| {
        let id = EsdValue::Int(71);
        assert_eq!(
            host.eval_function(0, 131403, std::slice::from_ref(&id))
                .unwrap(),
            EsdValue::Int(1)
        );
        host.exec_command(1, 131401, &[id.clone(), EsdValue::Int(1)])
            .unwrap();
        assert_eq!(
            host.eval_function(0, 131403, std::slice::from_ref(&id))
                .unwrap(),
            EsdValue::Int(0)
        );
    });
    rt.step_with_character(
        1. / 60.,
        Default::default(),
        Default::default(),
        Some(&mut k.character),
    );
    assert_eq!(k.character.bag().count(71), 0);
}

fn retail_table(a: &ds2_formats::Bnd4Archive<'_>, name: &str) -> ds2_formats::ParamFile {
    ds2_formats::ParamFile::parse(
        &a.entry_bytes_by_path(&format!("{name}Param.param"))
            .unwrap(),
    )
    .unwrap()
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_all_starting_characters_satisfy_ownership() {
    let (v, a) = retail();
    let t = |name| retail_table(&a, name);
    let defs = ItemParamRecord::parse_with_usage(&t("Item"), &t("ItemType"), &t("ItemUsage"));
    let starts = PlayerStartData::decode(
        &t("PlayerStatus"),
        &t("PlayerStatusItem"),
        &defs,
        &t("Weapon"),
        &t("WeaponType"),
    )
    .unwrap();
    assert_eq!(starts.records.len(), 9);
    for (&key, r) in &starts.records {
        let k = PlayerKit::from_regulation(&v, &a, Some(key)).unwrap();
        let c = &k.character;
        assert_eq!(c.loadout().attrs, r.status.to_attributes());
        assert_eq!(c.loadout().level, u32::from(r.status.soul_level));
        c.validate_equipment().unwrap();
        for (slot, id) in r
            .right
            .iter()
            .chain(&r.left)
            .chain(&r.armor)
            .chain(&r.rings)
            .enumerate()
        {
            let expected =
                id.filter(|id| !defs[id].internal_weapon() && !defs[id].internal_armor());
            assert_eq!(c.loadout().equipped(slot).map(Gear::id), expected);
            if let Some(id) = expected {
                assert!(c.bag().count(id) >= c.equipped_count(id));
                assert!(c.eligible(&k.catalog, slot, id).is_ok());
            }
        }
        for (i, s) in r.belt.iter().enumerate() {
            assert_eq!(
                c.loadout().belt[i].map(|b| b.id),
                s.as_ref().map(|s| s.item_id)
            );
        }
        for s in r.grants.iter().chain(r.belt.iter().flatten()) {
            assert_eq!(c.bag().count(s.item_id), s.quantity);
        }
        for d in defs
            .values()
            .filter(|d| d.internal_weapon() || d.internal_armor())
        {
            assert_eq!(c.bag().count(d.id), 0);
            assert!(!k.catalog.0.iter().flatten().any(|i| i.gear.id() == d.id));
        }
        if key == starts.select(None).unwrap().status.id {
            assert!(k.catalog.picker(0, c).is_empty() && k.catalog.picker(10, c).is_empty());
            assert!(c.loadout().armor.iter().all(Option::is_some));
        }
    }
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_ring_layout_and_duplicate_exclusion() {
    let (v, a) = retail();
    let mut k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let rings = retail_table(&a, "Ring");
    let rows = &rings.table().rows;
    assert!(
        rows.windows(2)
            .all(|w| w[1].data_offset - w[0].data_offset == 16)
    );
    let mut duplication = std::collections::BTreeSet::new();
    for i in &k.catalog.0[5] {
        let Gear::Ring((r, _)) = i.gear else { panic!() };
        let d = &k.consumables.items[&r.item_id];
        assert_eq!(d.ring_param_id as u32, r.id);
        duplication.insert(d.sp_effect_duplication());
        let raw = rings.table().row_bytes(rings.as_bytes(), r.id, 16).unwrap();
        let field = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        assert_eq!(
            [
                r.weight.to_bits(),
                r.durability.to_bits(),
                r.repair_cost as u32,
                r.item_discovery as u32
            ],
            [field(0), field(4), field(8), field(12)]
        );
    }
    println!(
        "RingParam {} rows of 16 bytes, {} ItemParam references, duplication values {duplication:?}",
        rows.len(),
        k.catalog.0[5].len()
    );
    assert_eq!(duplication.len(), 1);
    let ids: Vec<_> = k.catalog.0[5].iter().map(|i| i.gear.id()).take(2).collect();
    give(&mut k, ids[0], 2);
    give(&mut k, ids[1], 1);
    equip(&mut k, 10, Some(ids[0])).unwrap();
    assert_eq!(
        equip(&mut k, 11, Some(ids[0])),
        Err(EquipError::DuplicateRing)
    );
    equip(&mut k, 11, Some(ids[1])).unwrap();
    equip(&mut k, 10, None).unwrap();
    equip(&mut k, 12, Some(ids[0])).unwrap();
}

fn npc_service<'a>(
    map: &'a MapScripts,
    k: &mut PlayerKit,
    owner: u32,
    choice: i32,
) -> EzStateRuntime<'a> {
    let c = &mut k.character;
    let before = format!("{c:?}");
    let mut rt = EzStateRuntime::new(map);
    assert_eq!(format!("{c:?}"), before);
    let pos = map.generators[&owner];
    c.grant_souls(500_000);
    for _ in 0..900 {
        if rt.world.service.is_some() {
            return rt;
        }
        let mut input = Input::default();
        if let Some(d) = &rt.world.dialogue {
            input.confirm = true;
            if let Some(i) = d.choices.iter().position(|x| x.result == choice) {
                input.movement = i as i32 - d.selected as i32;
            }
        } else {
            input.confirm = rt.world.prompt.as_ref().is_some_and(|p| p.entity == owner)
        }
        rt.step_with_character(1. / 60., pos, input, Some(c));
    }
    panic!("NPC service not reached")
}
fn scripts(v: &ds2_vfs::VirtualFileSystem, map: &str) -> MapScripts {
    MapScripts::load(map, "english", |p| {
        v.read_decompressed(&ds2_vfs::VfsPath::parse(p).ok()?).ok()
    })
    .unwrap()
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_majula_purchase_unlocks_equipment_copies() {
    let (v, a) = retail();
    let mut k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let map = scripts(&v, "m10_04_00_00");
    let weapon = k
        .catalog
        .items(0)
        .iter()
        .find(|i| matches!(i.gear,Gear::Hand(w) if !w.class.is_shield()))
        .unwrap()
        .gear
        .id();
    assert_eq!(equip(&mut k, 0, Some(weapon)), Err(EquipError::NotOwned));
    assert!(k.catalog.picker(0, &k.character).is_empty());
    let mut rt = npc_service(&map, &mut k, 105, 2);
    let ServiceMenuKind::Shop { npc_event_id } = rt.world.service.unwrap().kind else {
        panic!()
    };
    let entries = rt.visible_shop_entries(&k.character);
    let shield = entries
        .iter()
        .find(|e| {
            e.remaining.is_none()
                && k.catalog.items(0).iter().any(
                    |i| matches!(i.gear,Gear::Hand(w) if w.class.is_shield()&&w.item_id==e.item_id),
                )
        })
        .unwrap();
    let id = shield.item_id;
    let balance = k.character.wallet().souls;
    for n in 1..=2 {
        assert!(rt.try_purchase_shop_item(&mut k.character, shield.lineup_id, 1));
        assert_eq!(k.character.wallet().souls, balance - shield.price * n);
        assert_eq!(
            k.character.wallet().spent_souls[&npc_event_id],
            shield.price * n
        );
        assert_eq!(k.character.bag().count(id), n as u32);
        for s in [0, 3] {
            assert!(
                k.catalog
                    .picker(s, &k.character)
                    .iter()
                    .any(|i| i.item.gear.id() == id)
            );
        }
        if n == 1 {
            equip(&mut k, 0, Some(id)).unwrap();
            let before = format!("{:?}", k.character);
            assert_eq!(equip(&mut k, 3, Some(id)), Err(EquipError::NoAvailableCopy));
            assert_eq!(before, format!("{:?}", k.character));
        }
    }
    equip(&mut k, 3, Some(id)).unwrap();
    assert_eq!(k.character.equipped_slots(id), [0, 3]);
    assert_eq!(k.character.available_count(id), 0);
    equip(&mut k, 0, None).unwrap();
    assert_eq!(k.character.available_count(id), 1);
    k.character.rest();
    k.character.respawn();
    assert_eq!(k.character.bag().count(id), 2);
    assert_eq!(k.character.equipped_slots(id), [3]);
    let (armor, s) = entries
        .iter()
        .find_map(|e| {
            (6..10)
                .find(|&s| {
                    k.character.bag().count(e.item_id) == 0
                        && k.catalog.items(s).iter().any(|i| i.gear.id() == e.item_id)
                })
                .map(|s| (e, s))
        })
        .unwrap();
    assert!(rt.try_purchase_shop_item(&mut k.character, armor.lineup_id, 1));
    assert!(
        k.catalog
            .picker(s, &k.character)
            .iter()
            .any(|i| i.item.gear.id() == armor.item_id)
    );
    equip(&mut k, s, Some(armor.item_id)).unwrap();
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_shalquoir_purchase_unlocks_owned_ring() {
    let (v, a) = retail();
    let mut k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let map = scripts(&v, "m10_04_00_00");
    let mut rt = npc_service(&map, &mut k, 415, 2);
    let (entry, effect) = rt
        .visible_shop_entries(&k.character)
        .into_iter()
        .filter_map(|e| {
            if e.remaining != Some(1) {
                return None;
            }
            k.catalog.items(10).iter().find_map(|i| match i.gear {
                Gear::Ring((r, m)) if r.item_id == e.item_id => Some((e, (r, m))),
                _ => None,
            })
        })
        .max_by_key(|(_, (r, m))| (*m != Default::default(), r.weight > 0.))
        .unwrap();
    let (record, effect) = effect;
    println!(
        "Merchant ring weight {}, nonzero decoded passive {}",
        record.weight,
        effect != Default::default()
    );
    let weight = k.character.loadout().defense_and_load().1.equipped_weight;
    let id = entry.item_id;
    assert!(k.catalog.picker(10, &k.character).is_empty());
    let before = k.character.loadout().effects();
    assert!(rt.try_purchase_shop_item(&mut k.character, entry.lineup_id, 1));
    assert!(!rt.try_purchase_shop_item(&mut k.character, entry.lineup_id, 1));
    assert_eq!(k.catalog.picker(10, &k.character)[0].item.gear.id(), id);
    equip(&mut k, 10, Some(id)).unwrap();
    assert_eq!(k.character.loadout().rings[0], Some((record, effect)));
    assert!(record.weight > 0.);
    assert!(
        (k.character.loadout().defense_and_load().1.equipped_weight - weight - record.weight).abs()
            < 0.001
    );
    assert_eq!(
        k.character.loadout().effects(),
        SpEffectEvaluator::combine(before, effect)
    );
    assert_eq!(equip(&mut k, 11, Some(id)), Err(EquipError::DuplicateRing));
    equip(&mut k, 10, None).unwrap();
    assert_eq!(k.character.bag().count(id), 1);
    assert_eq!(k.character.loadout().effects(), before);
}

use ds2_app::viewer::{ViewerApp, dispatch_developer, grant_developer_kit};
use winit::keyboard::KeyCode::{F5, F6, F7, F8, F9};

fn developer_fixture(tools: DevTools) -> PlayerKit {
    let mut k = empty();
    k.character = k.character.with_dev_tools(tools);
    for item in k.catalog.0[1..5].iter_mut().flatten() {
        if let Gear::Armor((a, _)) = &mut item.gear {
            a.weight = 16.25;
        }
    }
    if let Gear::Ring((_, effect)) = &mut k.catalog.0[5][1].gear {
        effect.equip_load_bonus_ratio = 0.25;
    }
    let d = k.consumables.items.get_mut(&74).unwrap();
    d.max_num = 4;
    d.special_effect_id = 17;
    d.item_usage = Some(ItemUsageRecord {
        permit_offline: true,
        condition: 1,
        ..Default::default()
    });
    use ds2_formats::sp_effect::{HealKind, SpEffectHeal, SpEffectScript};
    k.consumables.active_item_effects.insert(
        17,
        SpEffectScript {
            heals: vec![SpEffectHeal {
                kind: HealKind::FlatHp(30.),
                time_sec: 2.,
                ends_when_max_hp: true,
            }],
            ..Default::default()
        },
    );
    k
}
fn armor(k: &PlayerKit) -> ArmorSwap {
    k.catalog.discover_armor(|_, _| Some(())).unwrap().0
}

#[test]
fn normal_mode_ignores_all_developer_gear_shortcuts() {
    for value in [None, Some(""), Some("0"), Some("true"), Some("1 ")] {
        assert_eq!(DevTools::from_value(value), DevTools::Disabled);
    }
    assert_eq!(DevTools::from_value(Some("1")), DevTools::Enabled);
    let mut k = developer_fixture(DevTools::default());
    give(&mut k, 84, 1);
    equip(&mut k, 23, Some(84)).unwrap();
    k.character.consume_one(84);
    k.character.grant_souls(20);
    assert!(open(&shop(&k)).try_purchase_shop_item(&mut k.character, 1, 1));
    let before = format!("{:?}", k.character);
    for key in [F5, F6, F7, F8, F9] {
        dispatch_developer(k.character.dev_tools(), key, |_| {
            panic!("disabled shortcut dispatched")
        });
    }
    assert!(!k.toggle_armor(&armor(&k)));
    assert!(!k.toggle_ring());
    k.character.cycle_test_vitality();
    k.character.lend(83, &k.consumables.items);
    k.character.refill_for_test_kit(3);
    assert!(grant_developer_kit(&k.catalog, &k.consumables, &mut k.character).is_none());
    assert_eq!(format!("{:?}", k.character), before);
}
#[path = "../../ds2-core/tests/support/item_graph.rs"]
mod item_graph;
#[test]
fn disabled_shortcuts_preserve_item_recovery_and_input() {
    let mut input = ds2_core::LocomotionInput {
        attack_pressed: true,
        dodge_pressed: true,
        ..Default::default()
    };
    let mut recovery = ds2_core::item_use::ItemUseController::default();
    use ds2_core::{
        item_use::{ItemContext, StartItemOutcome},
        timeact::ClipTimeline,
    };
    use ds2_formats::timeact::{ClipTracks, TimeActArg, TimeActEvent, TimeActTimeline};
    let mut k = developer_fixture(DevTools::Disabled);
    give(&mut k, 74, 2);
    equip(&mut k, 14, Some(74)).unwrap();
    let item = k.consumables.items.get_mut(&74).unwrap();
    item.motion_speed_rate = 1.;
    k.consumables.agility_speeds = Default::default();
    item.item_type.as_mut().unwrap().item_motion_type = 811;
    let timeline = ClipTimeline::compile(
        &TimeActTimeline {
            id: 17,
            frames: 45,
            tracks: vec![],
            events: vec![TimeActEvent {
                kind: 220000,
                start: 0.5,
                end: 1.1,
                args: TimeActArg(&[]),
            }],
        },
        &ClipTracks {
            seconds: 1.5,
            ..Default::default()
        },
    );
    let mut ctx = ItemContext {
        character: &mut k.character,
        data: &k.consumables,
        effects: &mut Default::default(),
        max_hp: 500,
        timelines: &std::sync::Arc::new([(13, timeline)].into()),
    };
    assert_eq!(
        recovery.try_start(&ctx, &item_graph::graph(), false, None),
        StartItemOutcome::Started
    );
    for _ in 0..40 {
        recovery.tick_60hz(&mut ctx, ds2_core::ActionState::Idle, 0., 6.);
    }
    assert!(recovery.active() && recovery.cancellable(ctx.timelines));
    assert_eq!(ctx.character.bag().count(74), 1);
    let before = format!("{input:?} {recovery:?}");
    let mut calls = 0;
    for key in [F5, F6, F7, F8, F9] {
        dispatch_developer(DevTools::Disabled, key, |_| {
            calls += 1;
            recovery.cancel();
            input = Default::default();
        });
        assert_eq!(format!("{input:?} {recovery:?}"), before);
    }
    assert_eq!(calls, 0);
    for key in [F5, F6, F7, F8, F9] {
        dispatch_developer(DevTools::Enabled, key, |_| calls += 1);
    }
    assert_eq!(calls, 5);
}
#[test]
fn developer_armor_toggle_tracks_temporary_copies() {
    let mut k = developer_fixture(DevTools::Enabled);
    let a = armor(&k);
    give(&mut k, 85, 2);
    assert!(k.toggle_armor(&a));
    k.character.validate_equipment().unwrap();
    assert_eq!(
        [72, 85, 86, 87].map(|id| k.character.bag().count(id)),
        [1, 2, 1, 1]
    );
    assert!(k.toggle_armor(&a));
    assert_eq!(
        [72, 85, 86, 87].map(|id| k.character.bag().count(id)),
        [0, 2, 0, 0]
    );
    assert_eq!(k.character.loadout().armor, [None; 4]);
}
#[test]
fn developer_ring_toggle_preserves_preowned_copies() {
    let mut k = developer_fixture(DevTools::Enabled);
    give(&mut k, 73, 1);
    give(&mut k, 83, 2);
    equip(&mut k, 10, Some(73)).unwrap();
    assert!(k.toggle_ring());
    assert_eq!(k.character.equipped_slots(83), [10]);
    assert!(k.toggle_ring());
    assert_eq!(k.character.bag().count(83), 2);
    assert_eq!(k.character.equipped_slots(73), [10]);
    assert!(k.toggle_ring());
    k.character.remove(73, 1);
    assert!(k.toggle_ring());
    assert!(k.character.loadout().rings[0].is_none());
}
#[test]
fn developer_toggles_preserve_intervening_purchases() {
    let mut k = developer_fixture(DevTools::Enabled);
    let a = armor(&k);
    let mut data = shop(&k);
    data.shop_lineup.get_mut(&1).unwrap().item_id = 85;
    data.shop_lineup.get_mut(&2).unwrap().item_id = 83;
    let mut rt = open(&data);
    k.character.grant_souls(30);
    assert!(k.toggle_armor(&a));
    assert!(k.toggle_ring());
    k.character.remove(85, 1);
    for line in [1, 2] {
        assert!(rt.try_purchase_shop_item(&mut k.character, line, 1));
    }
    assert!(k.toggle_armor(&a));
    assert!(k.toggle_ring());
    assert_eq!([85, 83].map(|id| k.character.bag().count(id)), [1, 1]);
    assert_eq!(
        (
            k.character.wallet().souls,
            k.character.wallet().spent_souls[&8]
        ),
        (16, 14)
    );
}
#[test]
fn developer_vitality_cycle_restores_legitimate_attributes() {
    let mut k = developer_fixture(DevTools::Enabled);
    assert!(k.toggle_armor(&armor(&k)));
    let original = k.character.loadout().attrs;
    for tier in [ds2_core::RollTier::Fat, ds2_core::RollTier::Fast] {
        k.character.cycle_test_vitality();
        if tier == ds2_core::RollTier::Fat
            && k.character
                .loadout()
                .defense_and_load()
                .1
                .roll_tier
                .overloaded()
        {
            k.character.cycle_test_vitality();
        }
        assert_eq!(k.character.loadout().defense_and_load().1.roll_tier, tier);
    }
    k.character.cycle_test_vitality();
    assert_eq!(k.character.loadout().attrs, original);
    k.character.grant_souls(40);
    let (mut s, costs) = staged(&k);
    s.staged_attrs = original;
    s.staged_attrs.vitality += 1;
    k.character.cycle_test_vitality();
    assert_ne!(k.character.loadout().attrs, original);
    assert!(k.character.level_up(&s, &costs));
    assert!(!k.character.end_test_vitality());
    assert_eq!(k.character.loadout().attrs, s.staged_attrs);
}
#[test]
fn developer_consumables_use_normal_bag_capacity() {
    let mut k = developer_fixture(DevTools::Enabled);
    give(&mut k, 84, 1);
    equip(&mut k, 14, Some(84)).unwrap();
    for _ in 0..2 {
        grant_developer_kit(&k.catalog, &k.consumables, &mut k.character).unwrap();
    }
    assert_eq!(k.character.bag().count(74), 3);
    assert_eq!(k.character.equipped_slots(74), [15]);
    assert_eq!(k.character.equipped_slots(84), [14]);
    assert_eq!(
        (k.character.wallet().souls, k.character.wallet().soul_memory),
        (100_000, 100_000)
    );
}
#[test]
fn developer_session_does_not_contaminate_normal_start() {
    let initial = kit();
    let mut dev = kit();
    dev.character = dev.character.with_dev_tools(DevTools::Enabled);
    grant_developer_kit(&dev.catalog, &dev.consumables, &mut dev.character).unwrap();
    assert_eq!(dev.character.wallet().souls, 50_000);
    let fresh = kit();
    assert_eq!(
        format!("{:?}", fresh.character),
        format!("{:?}", initial.character)
    );
}
#[test]
fn developer_discovery_failure_is_atomic() {
    let mut k = developer_fixture(DevTools::Enabled);
    let before = format!("{:?}", k.character);
    assert!(
        k.catalog
            .discover_armor(|i, _| (i != 3).then_some(()))
            .is_none()
    );
    let mut incomplete = armor(&k);
    incomplete.0[3] = None;
    assert!(!k.toggle_armor(&incomplete));
    k.catalog.0[5].clear();
    assert!(!k.toggle_ring());
    assert_eq!(format!("{:?}", k.character), before);
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_developer_tools_are_opt_in_and_isolated() {
    let (v, a) = retail();
    let viewer = |tools| {
        ViewerApp::headless(ds2_app::map_loader::load_player_assets_with_tools(&v, tools).unwrap())
    };
    let mut normal = viewer(DevTools::Disabled);
    let initial = format!("{:?}", normal.player_kit().unwrap().character);
    for key in [F5, F6, F7, F8, F9] {
        normal.developer_shortcut(key);
        assert_eq!(
            format!("{:?}", normal.player_kit().unwrap().character),
            initial
        );
    }
    drop(normal);
    let mut dev = viewer(DevTools::Enabled);
    let original = dev.player_kit().unwrap().character.clone();
    let equipment = |c: &CharacterState| {
        (0..14)
            .map(|s| c.loadout().equipped(s).map(Gear::id))
            .collect::<Vec<_>>()
    };
    dev.developer_shortcut(F6);
    let c = &dev.player_kit().unwrap().character;
    c.validate_equipment().unwrap();
    assert_ne!(c.loadout().armor, original.loadout().armor);
    let mut tiers = Vec::new();
    for _ in 0..4 {
        dev.developer_shortcut(F8);
        let c = &dev.player_kit().unwrap().character;
        if c.loadout().attrs == original.loadout().attrs {
            break;
        }
        tiers.push(c.loadout().defense_and_load().1.roll_tier);
    }
    assert!(!tiers.is_empty());
    assert_eq!(
        dev.player_kit().unwrap().character.loadout().attrs,
        original.loadout().attrs
    );
    let load = dev
        .player_kit()
        .unwrap()
        .character
        .loadout()
        .defense_and_load()
        .1
        .max_equip_load;
    dev.developer_shortcut(F9);
    let c = &dev.player_kit().unwrap().character;
    c.validate_equipment().unwrap();
    assert!(c.loadout().defense_and_load().1.max_equip_load > load);
    dev.developer_shortcut(F9);
    dev.developer_shortcut(F6);
    let c = &dev.player_kit().unwrap().character;
    assert_eq!(equipment(c), equipment(&original));
    assert_eq!(*c.bag().entries, *original.bag().entries);
    dev.developer_shortcut(F7);
    let c = &dev.player_kit().unwrap().character;
    assert_eq!((c.wallet().souls, c.wallet().soul_memory), (50_000, 50_000));
    assert!(
        c.loadout()
            .belt
            .iter()
            .flatten()
            .filter(|b| c.bag().count(b.id) >= 3)
            .count()
            >= 3
    );
    c.validate_equipment().unwrap();
    let fresh = PlayerKit::from_regulation(&v, &a, None).unwrap();
    assert_eq!(fresh.character.wallet().souls, 0);
    assert_eq!(*fresh.character.bag().entries, *original.bag().entries);
}

use ds2_app::viewer::{level_key, menu_button, resolve_level_up};
use gilrs::Button;
use winit::keyboard::KeyCode;

fn leveling_kit(stat: u16) -> PlayerKit {
    let mut v = base();
    let mut layer = ds2_vfs::MemorySource::new("leveling");
    let mut row = status(67);
    row[4..6].copy_from_slice(&1u16.to_le_bytes());
    for at in [6, 12, 14, 16, 18, 20, 22, 24, 26] {
        row[at..at + 2].copy_from_slice(&stat.to_le_bytes());
    }
    put(
        &mut layer,
        "PlayerStatus",
        "PLAYER_STATUS_PARAM",
        &[(93751, &row)],
    );
    let prices = [11, 17, 23, 29].map(|price| {
        let mut row = [0; 12];
        word(&mut row, 8, price);
        row
    });
    put(
        &mut layer,
        "PlayerLevelUpSouls",
        "CHR_LEVEL_UP_SOULS_PARAM",
        &[
            (1, &prices[0]),
            (2, &prices[1]),
            (3, &prices[2]),
            (4, &prices[3]),
        ],
    );
    v.mount(10, layer);
    let mut k = load(&v).unwrap();
    k.character.grant_souls(100);
    k
}

#[test]
fn keyboard_and_pad_level_up_across_sessions() {
    use KeyCode::*;
    let pad = |b| menu_button(b).unwrap();
    let map = MapScripts::default();
    let service = Some(ActiveServiceMenu {
        event_id: 9,
        speaker: 8,
        kind: ServiceMenuKind::LevelUp,
        max_distance: None,
    });
    for stat in [1, 6] {
        let mut k = leveling_kit(stat);
        let mut rt = EzStateRuntime::new(&map);
        let initial = k.character.loadout().attrs;
        assert_eq!(initial.as_array(), [stat.into(); 9]);
        for cancel in [Escape, Backspace, pad(Button::East)] {
            rt.world.service = service;
            let mut ui = k.character.level_up_session();
            let mut input = Input::default();
            for key in [KeyD, cancel] {
                level_key(&mut ui, &k, key, &mut input);
            }
            assert_eq!(ui.target_level(), 2);
            assert_eq!(resolve_level_up(&ui, &mut k, input, &mut rt), Some(false));
            assert!(rt.world.service.is_none());
            assert_eq!(
                (
                    k.character.loadout().attrs,
                    k.character.loadout().level,
                    k.character.wallet().souls
                ),
                (initial, 1, 100)
            );
        }
        rt.world.service = service;
        let mut ui = k.character.level_up_session();
        let mut input = Input::default();
        for key in [KeyD, KeyA, ArrowRight] {
            level_key(&mut ui, &k, key, &mut input);
        }
        assert_eq!(
            (ui.target_level(), ui.total_cost(&k.level_up_costs)),
            (2, Some(11))
        );
        for key in [
            KeyS,
            KeyW,
            pad(Button::DPadDown),
            pad(Button::DPadRight),
            pad(Button::DPadLeft),
            KeyD,
            ArrowDown,
            KeyD,
            Enter,
        ] {
            level_key(&mut ui, &k, key, &mut input);
        }
        assert_eq!(
            (ui.target_level(), ui.total_cost(&k.level_up_costs)),
            (4, Some(51))
        );
        let before = DerivedStats::from_attributes(&initial);
        let preview = DerivedStats::from_attributes(&ui.staged_attrs);
        assert!(
            preview.base_hp > before.base_hp
                && preview.base_stamina > before.base_stamina
                && preview.max_equip_load > before.max_equip_load
        );
        assert_eq!(resolve_level_up(&ui, &mut k, input, &mut rt), Some(true));
        assert!(rt.world.service.is_none());
        assert_eq!(k.character.wallet().souls, 49);
        rt.world.service = service;
        let mut next = k.character.level_up_session();
        assert_eq!((next.base_level, next.base_attrs), (4, ui.staged_attrs));
        let mut input = Input::default();
        for key in [pad(Button::DPadRight), pad(Button::South)] {
            level_key(&mut next, &k, key, &mut input);
        }
        assert_eq!(
            (next.target_level(), next.total_cost(&k.level_up_costs)),
            (5, Some(29))
        );
        assert_eq!(resolve_level_up(&next, &mut k, input, &mut rt), Some(true));
        assert_eq!(
            (k.character.loadout().level, k.character.wallet().souls),
            (5, 20)
        );
        assert_eq!(k.character.loadout().attrs, next.staged_attrs);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation configuration"]
fn retail_prologue_levels_up_and_returns_to_herald_menu() {
    let (v, a) = retail();
    let mut k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let map = scripts(&v, "m10_04_00_00");
    let mut rt = npc_service(&map, &mut k, 205, 21);
    assert_eq!(rt.world.service.unwrap().kind, ServiceMenuKind::LevelUp);
    let mut ui = k.character.level_up_session();
    assert_eq!((ui.base_level, ui.base_attrs.as_array()), (1, [1; 9]));
    let before = k.character.loadout().derived_maxima();
    let balance = k.character.wallet().souls;
    let mut input = Input::default();
    for key in [KeyCode::KeyD, KeyCode::KeyS, KeyCode::KeyD, KeyCode::Enter] {
        level_key(&mut ui, &k, key, &mut input);
    }
    let cost = k.level_up_costs.staged_cost(1, 3).unwrap();
    assert!(cost > 0);
    let pos = map.generators[&205];
    rt.step_with_character(1. / 60., pos, input, Some(&mut k.character));
    assert_eq!(resolve_level_up(&ui, &mut k, input, &mut rt), Some(true));
    assert_eq!(k.character.wallet().souls, balance - cost);
    assert_eq!(k.character.loadout().level, 3);
    let after = k.character.loadout().derived_maxima();
    assert!(after.0 > before.0 && after.1 > before.1);
    for _ in 0..400 {
        rt.step_with_character(1. / 60., pos, Input::default(), Some(&mut k.character));
        if rt
            .world
            .dialogue
            .as_ref()
            .is_some_and(|d| d.choices.iter().any(|c| c.result == 21))
        {
            assert!(rt.world.service.is_none());
            return;
        }
    }
    panic!("Herald did not return to OpenNpcMenu");
}
