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
    let a = k.character.loadout.attrs;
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
    assert_eq!(c.loadout.attrs, k.start.status.to_attributes());
    assert_eq!(
        [67, 71, 72, 73, 74, 75].map(|id| c.bag().count(id)),
        [0, 1, 1, 1, 7, 4]
    );
    for s in 0..24 {
        if let Some(g) = c.loadout.equipped(s) {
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
    assert_eq!(c.loadout.attrs, session.staged_attrs);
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
    let attrs = k.character.loadout.attrs;
    {
        let (session, _) = staged(&k);
        assert_ne!(attrs, session.staged_attrs);
    }
    assert_eq!(k.character.loadout.attrs, attrs);
    assert_eq!(k.character.wallet().souls, 60);
}
