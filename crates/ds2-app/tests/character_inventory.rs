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
    let a = k.character.loadout().attrs;
    let mut row = [0; 12];
    word(&mut row, 8, 11);
    let costs = LevelUpCostTable::parse(&table(
        "CHR_LEVEL_UP_SOULS_PARAM",
        &[(a.soul_level(), &row)],
    ));
    let mut session = LevelUpSession::new(a);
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
