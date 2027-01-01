use ds2_formats::{ParamFile, RegulationKeyConfig, unwrap_regulation_ctr};
fn retail() -> (
    ds2_vfs::VirtualFileSystem,
    ds2_formats::Bnd4Archive<'static>,
) {
    let dir = ds2_app::resolve_game_dir(std::env::var_os("DS2_GAME_DIR")).unwrap();
    let (v, _) = ds2_app::mount_vfs_with_mods(&dir).unwrap();
    let a = unwrap_regulation_ctr(
        &v.read_regulation().unwrap(),
        &RegulationKeyConfig::from_env().unwrap(),
    )
    .unwrap();
    (v, a)
}
use ds2_core::equipment::*;
use ds2_formats::param::encode_param_table;
fn word(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn table(kind: &str, rows: &[(u32, &[u8])]) -> ParamFile {
    ParamFile::parse(&encode_param_table(
        kind,
        1,
        true,
        false,
        &rows.iter().map(|&(k, b)| (k, None, b)).collect::<Vec<_>>(),
    ))
    .unwrap()
}
fn status(hand: u32) -> Vec<u8> {
    let mut b = vec![255; 296];
    for (i, at) in [4, 6, 12, 14, 16, 18, 20, 22, 24, 26]
        .into_iter()
        .enumerate()
    {
        b[at..at + 2].copy_from_slice(&(i as u16 + 2).to_le_bytes());
    }
    for at in [136, 144, 152, 156] {
        word(&mut b, at, hand);
    }
    for (at, key) in [
        (140, 71),
        (160, 72),
        (184, 73),
        (44, 74),
        (96, 75),
        (224, 76),
    ] {
        word(&mut b, at, key);
    }
    b[80..82].copy_from_slice(&7u16.to_le_bytes());
    b
}
fn weapon() -> Vec<u8> {
    let mut b = vec![0; 188];
    word(&mut b, 12, 77123);
    word(&mut b, 16, 89123);
    word(&mut b, 52, 120f32.to_bits());
    b
}
fn group() -> Vec<u8> {
    let mut g = vec![255; 120];
    word(&mut g, 12, 75);
    g[86..88].copy_from_slice(&3u16.to_le_bytes());
    g
}
fn decode(b: &[u8], item: u32, w: i32) -> Result<PlayerStartData, CoreParamError> {
    let defs = [
        (
            item,
            ItemParamRecord {
                id: item,
                weapon_param_id: w,
                ..Default::default()
            },
        ),
        (
            71,
            ItemParamRecord {
                id: 71,
                weapon_param_id: 83,
                icon_id: 12,
                ..Default::default()
            },
        ),
        (
            74,
            ItemParamRecord {
                id: 74,
                item_cate_type: 8,
                menu_icon_category: 8,
                ..Default::default()
            },
        ),
        (
            75,
            ItemParamRecord {
                id: 75,
                ..Default::default()
            },
        ),
    ]
    .into();
    PlayerStartData::decode(
        &table("PLAYER_STATUS_PARAM", &[(93751, b)]),
        &table("PLAYER_STATUS_ITEM_PARAM", &[(76, &group())]),
        &defs,
        &table(
            "WEAPON_PARAM",
            &[(83, &weapon()), (91, &weapon()), (87, &weapon())],
        ),
        &table("WEAPON_TYPE_PARAM", &[(89123, &[0; 316])]),
    )
}
#[test]
fn starting_status_decodes_all_supported_slots() {
    let data = decode(&status(67), 67, 91).unwrap();
    let r = data.select(None).unwrap();
    assert_eq!(r.status.soul_level, 2);
    assert_eq!(
        r.status.to_attributes().as_array(),
        [3, 4, 6, 5, 7, 8, 11, 9, 10]
    );
    assert_eq!(r.right, [Some(67), Some(71), Some(67)]);
    assert_eq!(r.left, [None, Some(67), Some(67)]);
    assert_eq!(r.armor, [Some(72), None, None, None]);
    assert_eq!(r.rings, [None, None, Some(73), None]);
    assert_eq!(r.additional[0], Some(75));
    assert_eq!(
        r.belt[2],
        Some(StartingItem {
            item_id: 74,
            quantity: 7
        })
    );
    assert_eq!(r.grant_groups, [None, Some(76), None]);
    assert_eq!(
        r.grants,
        [StartingItem {
            item_id: 75,
            quantity: 3
        }]
    );
}
#[test]
fn starting_status_accepts_custom_row_keys() {
    let d = decode(&status(67), 67, 91).unwrap();
    assert_eq!(d.select(Some(93751)).unwrap().status.id, 93751);
    assert!(d.select(Some(93752)).is_err());
}
#[test]
fn unarmed_item_and_weapon_ids_can_relocate_independently() {
    for (item_id, weapon_param_id) in [(67, 91), (68, 91), (67, 87), (68, 87)] {
        assert_eq!(
            decode(&status(item_id), item_id, weapon_param_id as i32)
                .unwrap()
                .unarmed,
            ResolvedUnarmed {
                item_id,
                weapon_param_id
            }
        );
    }
}
#[test]
fn truncated_starting_rows_are_rejected() {
    assert!(decode(&status(67)[..295], 67, 91).is_err());
}
#[test]
fn missing_starting_reference_is_diagnostic() {
    for (i, w) in [(66, 91), (67, -1), (67, 999)] {
        assert!(
            decode(&status(67), i, w)
                .unwrap_err()
                .to_string()
                .contains("93751 right[0]")
        );
    }
    for (at, msg) in [
        (224, "PlayerStatusItemParam"),
        (140, "negative"),
        (44, "belt[2]"),
    ] {
        let mut b = status(67);
        word(&mut b, at, if at == 140 { u32::MAX - 1 } else { 444 });
        assert!(decode(&b, 67, 91).unwrap_err().to_string().contains(msg));
    }
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_starting_status_layout() {
    let (_, a) = retail();
    let t = |n: &str| {
        ParamFile::parse(&a.entry_bytes_by_path(&format!("{n}Param.param")).unwrap()).unwrap()
    };
    let s = t("PlayerStatus");
    assert_eq!(s.table().param_type, "PLAYER_STATUS_PARAM");
    assert_eq!(s.table().rows.len(), 18);
    assert_eq!(
        s.table().rows[1].data_offset - s.table().rows[0].data_offset,
        296
    );
    let items = ItemParamRecord::parse_with_usage(&t("Item"), &t("ItemType"), &t("ItemUsage"));
    let d = PlayerStartData::decode(
        &s,
        &t("PlayerStatusItem"),
        &items,
        &t("Weapon"),
        &t("WeaponType"),
    )
    .unwrap();
    assert_eq!(
        d.records.keys().copied().collect::<Vec<_>>(),
        [10, 20, 30, 50, 70, 80, 90, 100, 110]
    );
    let r = d.select(None).unwrap();
    assert_eq!(r.status.id, 10);
    assert_eq!(r.grant_groups, [Some(1010), Some(1011), Some(1012)]);
    assert_eq!(r.grants.len(), 3);
    assert_eq!(
        d.records
            .values()
            .flat_map(|r| r.right.iter().chain(&r.left))
            .filter(|&&x| x == Some(d.unarmed.item_id))
            .count(),
        42
    );
    let r = &d.records[&90];
    assert_eq!(
        r.status.to_attributes().as_array(),
        [7, 6, 9, 7, 6, 6, 12, 5, 5]
    );
    assert_eq!(r.rings, [Some(40060000), None, None, None]);
    assert_eq!(
        r.belt
            .iter()
            .flatten()
            .map(|x| x.quantity)
            .collect::<Vec<_>>(),
        [20, 8, 4, 5, 2, 1, 1]
    );
}

use ds2_app::map_loader::PlayerKit;
use ds2_formats::Bnd4Archive;
use ds2_vfs::{MemorySource, VirtualFileSystem};

fn put(layer: &mut MemorySource, name: &str, kind: &str, rows: &[(u32, &[u8])]) {
    layer
        .insert(
            &format!("param/{name}Param.param"),
            table(kind, rows).as_bytes(),
        )
        .unwrap();
}
fn item(at: usize, key: u32) -> Vec<u8> {
    let mut b = vec![0; 84];
    b[20..44].fill(255);
    word(&mut b, at, key);
    b[74] = 50;
    b
}
fn layer(hand: u32, weapon_id: u32, head: u32, vitality: u16) -> MemorySource {
    let mut src = MemorySource::new("player");
    let mut b = status(hand);
    word(&mut b, 160, head);
    b[16..18].copy_from_slice(&vitality.to_le_bytes());
    put(
        &mut src,
        "PlayerStatus",
        "PLAYER_STATUS_PARAM",
        &[(93751, &b)],
    );
    let mut visible = item(20, 83);
    word(&mut visible, 0, 159);
    let mut quick = item(0, 171);
    quick[79] = 8;
    let mut armor = item(24, 813);
    word(&mut armor, 44, 8);
    put(
        &mut src,
        "Item",
        "ITEM_PARAM",
        &[
            (75, &item(0, 161)),
            (74, &quick),
            (73, &item(32, 456)),
            (head, &armor),
            (71, &visible),
            (hand, &item(20, weapon_id)),
        ],
    );
    let mut w = weapon();
    word(&mut w, 32, 2.5f32.to_bits());
    put(
        &mut src,
        "Weapon",
        "WEAPON_PARAM",
        &[(weapon_id, &weapon()), (83, &w)],
    );
    src
}
fn base() -> VirtualFileSystem {
    let mut src = layer(67, 91, 72, 13);
    let mut types = vec![0; 28];
    types[24] = 8;
    let mut armor = vec![0; 84];
    armor[5] = 1;
    word(&mut armor, 8, 849);
    word(&mut armor, 52, 6f32.to_bits());
    let mut motion = vec![0; 80];
    word(&mut motion, 0, 889111);
    word(&mut motion, 8, 1f32.to_bits());
    word(&mut motion, 12, 1f32.to_bits());
    put(
        &mut src,
        "PlayerStatusItem",
        "PLAYER_STATUS_ITEM_PARAM",
        &[(76, &group())],
    );
    put(&mut src, "ItemType", "ITEM_TYPE_PARAM", &[(0, &types)]);
    put(
        &mut src,
        "WeaponAttackMotion",
        "WEAPON_ATTACK_MOTION_PARAM",
        &[(0, &motion)],
    );
    put(
        &mut src,
        "WeaponType",
        "WEAPON_TYPE_PARAM",
        &[(89123, &[0; 316])],
    );
    put(
        &mut src,
        "WeaponActionCategory",
        "WEAPON_ACTION_CATEGORY_PARAM",
        &[(77123, &[0; 256])],
    );
    put(&mut src, "Armor", "ARMOR_PARAM", &[(813, &armor)]);
    put(&mut src, "Ring", "RING_PARAM", &[(456, &[0; 16])]);
    for (name, kind, size) in [
        ("ItemUsage", "ITEM_USAGE_PARAM", 8),
        ("EstusFlaskLvData", "ESTUS_FLASK_LV_DATA_PARAM", 8),
        ("WeaponReinforce", "WEAPON_REINFORCE_PARAM", 244),
        ("WeaponStatsAffect", "WEAPON_STATS_AFFECT_PARAM", 404),
        ("WeaponStaminaCost", "WEAPON_STAMINA_COST_PARAM", 256),
        ("ArmorReinforce", "ARMOR_REINFORCE_PARAM", 116),
        ("EquipInterfere", "EQUIP_INTERFERE_PARAM", 148),
        ("PlayerDamage", "DAMAGE_PARAM", 124),
        ("PlayerLevelUpSouls", "CHR_LEVEL_UP_SOULS_PARAM", 12),
        (
            "PhysicalStatsPerLevelStatValues",
            "PHYS_STATS_PER_LEVEL_STAT_PARAM",
            148,
        ),
        (
            "EstusFlaskMaxReinforce",
            "ESTUS_FLASK_MAX_REINFORCE_PARAM",
            4,
        ),
    ] {
        put(&mut src, name, kind, &[(0, &vec![0; size])]);
    }
    for name in ["MustSub", "ActiveItem", "Ring", "Armor"] {
        src.insert(&format!("emevd/SpEffect{name}.emevd"), vec![])
            .unwrap();
    }
    let mut v = VirtualFileSystem::new();
    v.mount(0, src);
    v
}
fn load(v: &VirtualFileSystem) -> anyhow::Result<PlayerKit> {
    let b = ds2_formats::bnd4::encode_bnd4(true, &[]);
    PlayerKit::from_regulation(v, &Bnd4Archive::parse(&b)?, None)
}

#[test]
fn vfs_override_replaces_starting_attributes_and_gear() {
    let mut v = base();
    let a = load(&v).unwrap();
    v.mount(1, layer(69, 93, 79, 41));
    let b = load(&v).unwrap();
    assert_eq!(
        (a.loadout.attrs.vitality, b.loadout.attrs.vitality),
        (13, 41)
    );
    assert_eq!(
        [&a, &b].map(|k| k.loadout.equipped(6).unwrap().id()),
        [72, 79]
    );
    assert!(
        b.loadout.defense_and_load().1.max_equip_load
            > a.loadout.defense_and_load().1.max_equip_load
    );
    assert_eq!(b.loadout.defense_and_load().1.equipped_weight, 8.5);
    assert!(!b.catalog.1.contains_key(&72));
    let mut bad = MemorySource::new("bad");
    bad.insert("param/ItemParam.param", vec![1, 2, 3]).unwrap();
    v.mount(2, bad);
    assert!(load(&v).unwrap_err().to_string().contains("ItemParam"));
}
#[test]
fn vfs_override_relocates_unarmed_references() {
    let mut v = base();
    for (priority, i, w) in [(1, 69, 91), (2, 69, 93), (3, 68, 93)] {
        v.mount(priority, layer(i, w, 72, 13));
        let k = load(&v).unwrap();
        for hand in [k.loadout.combat_primary(), k.loadout.combat_left()] {
            assert_eq!((hand.item_id, hand.id), (i, w));
            assert_eq!(hand.graph.category, 77123);
        }
        assert!(!k.consumables.items.contains_key(&67));
    }
}
#[test]
fn unarmed_type_alone_does_not_identify_bare_hands() {
    let k = load(&base()).unwrap();
    let bare = k.loadout.combat_left();
    let visible = k.loadout.right[1].unwrap();
    assert_eq!(bare.graph.weapon_type, visible.graph.weapon_type);
    assert_eq!(visible.item_id, 71);
    assert!(k.catalog.get(Gear::Hand(visible)).is_some());
    assert!(k.catalog.get(Gear::Hand(bare)).is_none());
    assert!(k.loadout.left.iter().all(Option::is_none));
}
#[test]
fn ambiguous_unarmed_candidates_are_rejected() {
    let mut v = base();
    let mut src = MemorySource::new("ambiguous");
    put(
        &mut src,
        "Item",
        "ITEM_PARAM",
        &[
            (67, &item(20, 91)),
            (71, &item(20, 83)),
            (74, &{
                let mut b = item(0, 99);
                b[79] = 8;
                b
            }),
            (75, &item(0, 101)),
        ],
    );
    v.mount(1, src);
    assert!(load(&v).unwrap_err().to_string().contains("ambiguous"));
}
#[test]
fn armor_item_id_is_independent_of_armor_row_id() {
    let k = load(&base()).unwrap();
    let a = k.loadout.armor[0].unwrap().0;
    assert_eq!((a.item_id, a.id), (72, 813));
    assert_eq!(
        k.catalog.get(k.loadout.equipped(6).unwrap()).unwrap().model,
        849
    );
    let r = k.loadout.rings[2].unwrap().0;
    assert_eq!((r.item_id, r.id), (73, 456));
}
#[test]
fn missing_equipment_rows_and_ambiguous_prologue_are_diagnostic() {
    for (name, kind, size, field) in [
        ("Armor", "ARMOR_PARAM", 84, "armor"),
        ("Ring", "RING_PARAM", 16, "ring"),
        (
            "PlayerStatusItem",
            "PLAYER_STATUS_ITEM_PARAM",
            120,
            "grant_groups",
        ),
    ] {
        let mut v = base();
        let mut src = MemorySource::new("missing");
        put(&mut src, name, kind, &[(999, &vec![0; size])]);
        v.mount(1, src);
        let err = load(&v).unwrap_err().to_string();
        assert!(err.contains(field) && err.contains("93751"), "{err}");
    }
    let mut v = base();
    let mut src = MemorySource::new("ambiguous");
    put(
        &mut src,
        "PlayerStatus",
        "PLAYER_STATUS_PARAM",
        &[(91, &status(67)), (92, &status(67))],
    );
    v.mount(1, src);
    assert!(load(&v).unwrap_err().to_string().contains("ambiguous"));
}
#[test]
fn starting_grants_are_applied_once() {
    let mut k = load(&base()).unwrap();
    let mut bag = k.take_initial_bag().unwrap();
    assert_eq!(
        [67, 71, 72, 73, 74, 75].map(|id| bag.count(id)),
        [0, 1, 1, 1, 7, 4]
    );
    k.loadout.sync_belt_with_bag(&bag);
    assert_eq!(k.loadout.active_belt_slot(), Some(2));
    bag.consume_one(74);
    let scripts = ds2_core::ezstate::MapScripts::default();
    let mut ez = ds2_core::ezstate::EzStateRuntime::with_bag(&scripts, bag);
    let bag = &mut ez.world.bag;
    bag.recharge_on_rest();
    assert!(k.take_initial_bag().is_none());
    assert_eq!(bag.count(74), 6);
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_unarmed_resolution() {
    let (v, a) = retail();
    let k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let w = k.loadout.unarmed();
    assert_eq!(w.id, 3400000);
    assert_eq!(k.consumables.items[&w.item_id].weapon_param_id, w.id as i32);
    assert_eq!(k.start.right, [Some(w.item_id); 3]);
    assert_eq!(k.start.left, [Some(w.item_id); 3]);
    let weapons = ParamFile::parse(&a.entry_bytes_by_path("WeaponParam.param").unwrap()).unwrap();
    let types = ParamFile::parse(&a.entry_bytes_by_path("WeaponTypeParam.param").unwrap()).unwrap();
    let peers = weapons
        .table()
        .rows
        .iter()
        .filter(|row| {
            ds2_formats::morpheme_network::WeaponGraphParams::read(&weapons, &types, row.id)
                .is_ok_and(|g| g.weapon_type == w.graph.weapon_type)
        })
        .count();
    assert_eq!(peers, 8);
    assert!(!k.catalog.1.contains_key(&3401000));
    assert!(
        k.catalog
            .items(0)
            .iter()
            .all(|i| !k.consumables.items[&i.gear.id()].internal_weapon())
    );
    let player = ds2_app::load_player_assets(&v).unwrap();
    assert!(player.right_weapon.is_none() && player.shield.is_none());
    for bank in [&player.resolved_clips.attacks, &player.resolved_clips.left] {
        let name = &bank[&ds2_core::AttackKind::Light(0)];
        let clip = player.clips[name].clip_id.unwrap();
        assert!(!player.timelines[&clip].hits.is_empty());
    }
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_authenticated_starting_loadouts() {
    let (v, a) = retail();
    for key in [10, 20, 30, 50, 70, 80, 90, 100, 110] {
        let mut k = PlayerKit::from_regulation(&v, &a, Some(key)).unwrap();
        let bag = k.take_initial_bag().unwrap();
        let l = &k.loadout;
        assert_eq!(k.start.status.id, key);
        assert_eq!(l.attrs, k.start.status.to_attributes());
        for s in k.start.grants.iter().chain(k.start.belt.iter().flatten()) {
            assert_eq!(bag.count(s.item_id), s.quantity);
        }
        for slot in 0..14 {
            if let Some(g) = l.equipped(slot) {
                assert!(bag.count(g.id()) >= 1);
            }
        }
        match key {
            10 | 110 => {
                assert_eq!(l.attrs.as_array(), [if key == 10 { 1 } else { 6 }; 9]);
                assert!(!l.can_cycle(true) && !l.can_cycle(false));
                if key == 10 {
                    assert_eq!(
                        l.armor.map(|p| p.unwrap().0.item_id),
                        [21100100, 21100101, 21100102, 21100103]
                    );
                } else {
                    assert_eq!(l.armor, [None; 4]);
                }
            }
            20 => {
                assert_eq!(l.right[0].unwrap().item_id, 1200000);
                assert_eq!(l.left[0].unwrap().item_id, 11020000);
                assert!(l.left[0].unwrap().class.is_shield());
            }
            90 => {
                assert_eq!(l.rings[0].unwrap().0.item_id, 40060000);
                assert_eq!(
                    [60010000, 60550000, 60240000].map(|id| bag.count(id)),
                    [20, 8, 4]
                );
            }
            _ => assert!(l.can_cycle(false)),
        }
    }
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_vfs_override_relocates_player_data() {
    let (mut v, a) = retail();
    let original = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let bare = original.loadout.unarmed();
    let mut src = MemorySource::new("relocated");
    let (new_item, new_weapon) = (870013, 891753);
    for (name, size) in [("PlayerStatus", 296), ("Item", 84), ("Weapon", 188)] {
        let file = ParamFile::parse(
            &a.entry_bytes_by_path(&format!("{name}Param.param"))
                .unwrap(),
        )
        .unwrap();
        let t = file.table();
        let mut rows = vec![];
        for row in &t.rows {
            let mut key = row.id;
            let mut b = t.row_bytes(file.as_bytes(), key, size).unwrap().to_vec();
            match name {
                "Item" if key == bare.item_id => {
                    key = new_item;
                    word(&mut b, 20, new_weapon);
                }
                "Weapon" if key == bare.id => key = new_weapon,
                "PlayerStatus" => {
                    for at in (136..160).step_by(4) {
                        if b[at..at + 4] == bare.item_id.to_le_bytes() {
                            word(&mut b, at, new_item);
                        }
                    }
                    if key == original.start.status.id {
                        b[6..8].copy_from_slice(&17u16.to_le_bytes());
                        word(&mut b, 160, u32::MAX);
                    }
                }
                _ => (),
            }
            rows.push((key, b));
        }
        put(
            &mut src,
            name,
            &t.param_type,
            &rows
                .iter()
                .map(|(id, b)| (*id, b.as_slice()))
                .collect::<Vec<_>>(),
        );
    }
    v.mount(i32::MAX, src);
    let k = PlayerKit::from_regulation(&v, &a, None).unwrap();
    let w = k.loadout.combat_left();
    assert_eq!((w.item_id, w.id), (new_item, new_weapon));
    assert_eq!(w.motions, bare.motions);
    assert_eq!(k.loadout.attrs.vigor, 17);
    assert!(k.loadout.armor[0].is_none());
    assert!(
        k.loadout.defense_and_load().1.equipped_weight
            < original.loadout.defense_and_load().1.equipped_weight
    );
}

#[test]
fn developer_armor_is_discovered_and_reversible() {
    let mut k = load(&base()).unwrap();
    let initial = k.loadout.armor;
    let template = k.catalog.0[1][0].clone();
    for (model, weight, n) in [(43, 12., 4), (47, 17., 4), (61, 19., 4), (67, 32., 3)] {
        for (slot, entries) in k.catalog.0.iter_mut().enumerate().take(n + 1).skip(1) {
            let mut e = template.clone();
            e.model = model;
            let Gear::Armor((a, _)) = &mut e.gear else {
                unreachable!()
            };
            a.weight = weight;
            a.slot_category = slot as u8;
            a.item_id = model * 31 + slot as u32 * 5;
            e.name = "arbitrary".into();
            entries.push(e);
        }
    }
    let (mut swap, assets) = k
        .catalog
        .discover_armor(|slot, item| (item.model != 61 || slot != 3).then_some(item.model))
        .unwrap();
    assert_eq!(assets, [47; 4]);
    swap.toggle(&mut k.loadout);
    assert_eq!(k.loadout.defense_and_load().1.equipped_weight, 70.5);
    swap.toggle(&mut k.loadout);
    assert_eq!(k.loadout.armor, initial);
}
#[test]
fn developer_ring_is_discovered_from_effects() {
    use ds2_formats::sp_effect::{SpEffectInstruction, SpEffectScript, TimedStatModifier};
    let mut k = load(&base()).unwrap();
    k.loadout.rings.swap(0, 2);
    let original = k.loadout.rings;
    for (id, rate) in [(88, 0.7), (92, 1.25), (94, 1.05)] {
        let mut e = k.catalog.0[5][0].clone();
        let Gear::Ring((ring, effect)) = &mut e.gear else {
            unreachable!()
        };
        ring.item_id = id;
        ring.id = id + 77;
        let script = SpEffectScript {
            modifiers: vec![TimedStatModifier {
                duration: 0.,
                instruction: SpEffectInstruction::EquipLoadRate(rate),
            }],
            ..Default::default()
        };
        *effect = RingEffectModifiers::from_sp_effect_passive(&script, |_| None);
        k.catalog.0[5].push(e);
    }
    let before = k.loadout.defense_and_load().1.max_equip_load;
    assert!(k.toggle_ring());
    assert_eq!(k.loadout.equipped(10).unwrap().id(), 92);
    assert_eq!(k.loadout.defense_and_load().1.max_equip_load, 1.25 * before);
    let best = k.loadout.rings[0];
    assert!(k.toggle_ring());
    assert_eq!(k.loadout.rings, original);
    k.loadout.rings[1] = best;
    assert!(k.toggle_ring());
    assert_eq!(k.loadout.equipped(10).unwrap().id(), 94);
}
#[test]
fn developer_vitality_uses_current_load_bands() {
    use ds2_core::RollTier;
    let mut k = load(&base()).unwrap();
    let l = &mut k.loadout;
    let before = l.attrs;
    l.armor[0].as_mut().unwrap().0.weight = 65.;
    l.rings[2].as_mut().unwrap().1.equip_load_bonus_ratio = 0.1;
    l.cycle_test_vitality();
    assert!(l.defense_and_load().1.roll_tier.overloaded());
    l.cycle_test_vitality();
    assert_eq!(l.defense_and_load().1.roll_tier, RollTier::Fat);
    l.cycle_test_vitality();
    assert_eq!(l.defense_and_load().1.roll_tier, RollTier::Fast);
    l.cycle_test_vitality();
    assert_eq!(l.attrs, before);
    l.armor.fill(None);
    l.cycle_test_vitality();
    assert_eq!(l.defense_and_load().1.roll_tier, RollTier::Fast);
    l.cycle_test_vitality();
    assert_eq!(l.attrs, before);
}
#[test]
fn missing_developer_equipment_is_safe() {
    let mut k = load(&base()).unwrap();
    let before = k.loadout.rings;
    assert!(!k.toggle_ring());
    assert_eq!(k.loadout.rings, before);
    assert!(k.catalog.discover_armor(|_, _| Some(())).is_none());
}
#[test]
fn equipment_selectors_stay_data_driven() {
    let gear = include_str!("../src/map_loader/gear.rs")
        .split("#[cfg(test)]")
        .next()
        .unwrap();
    let map = include_str!("../src/map_loader.rs");
    assert!(!map.contains("IMPORTED_SET_PARTS"));
    let start = include_str!("../../ds2-core/src/equipment/player_start.rs");
    for line in gear.lines().chain(start.lines()).map(str::trim) {
        assert!(!line.contains("const UNARMED") && !line.contains("WeaponClass::from_motion"));
        for call in ["weapon(", "set_unarmed(", ".decode_row("] {
            if let Some((_, arg)) = line.split_once(call) {
                assert!(
                    !arg.trim_start().starts_with(|c: char| c.is_ascii_digit()),
                    "{line}"
                );
            }
        }
    }
}

#[test]
fn unarmed_resolves_from_status_item_and_weapon_links() {
    let k = load(&base()).unwrap();
    let w = k.loadout.combat_primary();
    assert_eq!((w.item_id, w.id, w.graph.weapon_type), (67, 91, 89123));
    assert_eq!(w.motions[0][0], 889111);
    assert_eq!(w.stamina, 12.);
    for (name, kind, width) in [
        ("WeaponActionCategory", "WEAPON_ACTION_CATEGORY_PARAM", 256),
        ("WeaponAttackMotion", "WEAPON_ATTACK_MOTION_PARAM", 80),
        ("WeaponStaminaCost", "WEAPON_STAMINA_COST_PARAM", 256),
    ] {
        let mut v = base();
        let mut src = MemorySource::new("broken reference");
        put(&mut src, name, kind, &[(981, &vec![0; width])]);
        v.mount(1, src);
        assert!(load(&v).unwrap_err().to_string().contains("unarmed"));
    }
}

#[test]
fn uninfused_weapon_preserves_distinct_elemental_damage() {
    let mut v = base();
    let mut src = MemorySource::new("split");
    let mut row = vec![0; 244];
    word(&mut row, 0, 43f32.to_bits());
    word(&mut row, 4, 11f32.to_bits());
    put(
        &mut src,
        "WeaponReinforce",
        "WEAPON_REINFORCE_PARAM",
        &[(0, &row)],
    );
    v.mount(1, src);
    let k = load(&v).unwrap();
    assert_eq!(
        k.loadout.combat_primary().spec.base_damage,
        ElementalSplit {
            physical: 43.,
            magic: 11.,
            ..Default::default()
        }
    );
}

use ds2_core::{
    ActionState, PlayerCharacterController, RollTier, compute_equip_load_state,
    morpheme_runtime::*, timeact::*,
};
use glam::Vec3;
use std::sync::Arc;

fn actor(weight: f32) -> PlayerCharacterController {
    PlayerCharacterController::new(
        Vec3::ZERO,
        100.,
        compute_equip_load_state(6, weight, &[], 0.),
    )
}
fn retail_player() -> ds2_app::LoadedPlayerAssets {
    let (v, _) = retail();
    ds2_app::load_player_assets(&v).unwrap()
}
#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_dodge_graph_dispatch() {
    use RollTier::*;
    let a = retail_player();
    for (step, tier, clip, motion, frames, release) in [
        (false, Fast, 593, 120021, 92, 48),
        (false, Fat, 592, 120030, 108, 60),
        (false, Overburdened, 590, 120040, 90, 59),
        (true, Fast, 767, 110031, 70, 28),
        (true, Fat, 766, 110051, 90, 34),
        (true, Encumbered, 764, 110081, 100, 65),
    ] {
        let r = a.player_graph();
        let req = DodgeRequest {
            step,
            tier,
            direction_deg: 0.,
            locked: false,
        };
        let b = r.resolve_dodge(req).unwrap_or_else(|| panic!("{req:?}"));
        assert_eq!(b.selection.clip, clip);
        assert!(
            b.selection
                .path
                .iter()
                .any(|&i| r.network.nodes[i as usize]
                    .name
                    .contains(match (step, tier) {
                        (true, Fast) => "BT_Step",
                        (true, Fat) => "BT_StepStaminaEmpty",
                        (true, _) => "BT_StepFailed",
                        (false, Fast) => "BT_DodgeTakeoff",
                        (false, Fat) => "BT_DodgeTakeoffStaminaEmpty",
                        (false, _) => "BT_DodgeTakeoffFailed",
                    }))
        );
        let key = &a.clips_by_id[&(clip as i32)];
        assert_eq!(a.clips[key].duration_frames_60hz(), frames);
        let track = &a.timelines[&(clip as i32)];
        assert_eq!(track.id, motion);
        assert_eq!(track.iframes.is_empty(), tier.overloaded());
        assert_eq!(
            (track.release(CancelKind::Roll).unwrap() * 60.).round() as u32,
            release
        );
        let pose = a.sample_pose(Some(key), 0.2, false);
        assert!(
            !pose.is_empty()
                && pose
                    .iter()
                    .all(|p| p.translation.is_finite() && p.rotation.is_finite())
        );
        if step {
            let mut mirror = r.clone();
            mirror.set(
                r.pin("IsSwitchStance").unwrap(),
                ds2_formats::morpheme_network::Value::Int(1),
            );
            let other = mirror.resolve_dodge(req).unwrap();
            assert_ne!(other.mirrored, b.mirrored);
            assert_eq!(other.distance, b.distance);
        }
    }
    let c = &a.resolved_clips;
    for (name, id) in [
        (&c.idle, 5),
        (&c.walk, 47),
        (&c.jog, 46),
        (&c.sprint, 43),
        (&c.walk_turn, 40),
        (&c.jog_turn, 39),
        (&c.jump, 947),
        (&c.fall, 637),
        (&c.landing, 620),
    ] {
        assert_eq!(name.as_ref(), a.clips_by_id.get(&id), "role {id}");
    }
    let graph = a.player_graph();
    let battle = graph.locomotion_root("battle").unwrap();
    assert_eq!(graph.movement(battle, 0., 0.).unwrap().clip, 73);
    for (angle, walk, jog) in [(0., 70, 55), (180., 72, 58), (-90., 71, 57), (90., 69, 54)] {
        assert_eq!(a.battle_selection(false, angle).unwrap().clip, walk);
        assert_eq!(a.battle_selection(true, angle).unwrap().clip, jog);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_roll_timing_and_stamina() {
    use RollTier::*;
    let a = retail_player();
    for (weight, tier, total, release) in [
        (33.24, Fast, 92, 48),
        (33.25, Fat, 108, 60),
        (47.5, Fat, 108, 60),
        (47.51, Overburdened, 90, 90),
        (57., Encumbered, 90, 90),
    ] {
        let mut p = actor(weight);
        a.bind_player_actions(&mut p);
        assert_eq!(p.equip_load.roll_tier, tier);
        p.roll_iframes_60fps = 8;
        p.try_roll(Vec3::X).unwrap();
        assert_eq!(p.facing_yaw, std::f32::consts::FRAC_PI_2);
        assert_eq!(p.stamina, 70.);
        let state = p.state_machine.state();
        assert!(matches!(state,ActionState::Roll{total_frames,..} if total_frames==total));
        let clip = &a.clips[&a.clips_by_id[&p.action_clip(state).unwrap()]];
        assert!(clip.duration.is_finite() && clip.duration > 0.);
        if !tier.overloaded() {
            let delta = clip.sample_root_motion_mode(clip.duration, false)
                - clip.sample_root_motion_mode(0., false);
            assert!(delta.is_finite() && delta.z < 0.);
        } else {
            let mut walking = actor(weight);
            walking.step_frame(
                &ds2_core::CollisionWorld::new(),
                &ds2_core::LocomotionInput {
                    move_stick: glam::Vec2::Y,
                    sprint: true,
                    ..Default::default()
                },
            );
            assert_ne!(walking.gait, ds2_core::LocomotionGait::Sprint);
        }
        for f in 0..release {
            p.playback_state = p.state_machine.state();
            assert_eq!(
                p.combat_snapshot().is_invulnerable(),
                !tier.overloaded() && (6..14).contains(&f)
            );
            assert!(p.try_roll(Vec3::Z).is_err());
            p.state_machine.tick_frame();
        }
        p.try_roll(Vec3::Z).unwrap();
        assert_eq!(p.stamina, 40.);
        let mut p = actor(weight);
        a.bind_player_actions(&mut p);
        p.try_backstep().unwrap();
        assert_eq!(p.stamina, if tier == Fast { 78. } else { 70. });
    }
}

use ds2_formats::morpheme_network::*;
fn fixture(step: bool, shift: u16, broken: bool) -> PlayerCharacterController {
    action_fixture(step, shift, broken, false)
}
fn action_fixture(step: bool, shift: u16, broken: bool, death: bool) -> PlayerCharacterController {
    let base = usize::from(shift);
    let node = |id, kind| NodeDef {
        id,
        name: String::new(),
        type_id: 0,
        flags: 0,
        parent: 0,
        children: vec![],
        inputs: vec![],
        kind,
    };
    let mut nodes: Vec<_> = (0..shift + 18).map(|i| node(i, Kind::Network)).collect();
    let mut raw = vec![0; 1024 + nodes.len() * 320];
    word(&mut raw, 152, 256);
    let mut messages = std::collections::BTreeMap::new();
    let mut clips = std::collections::BTreeMap::new();
    let mut names = std::collections::HashMap::new();
    let mut bank = std::collections::HashMap::new();
    let state = |node| State {
        node,
        ..Default::default()
    };
    let mut outer = StateMachineDef {
        initial: 0,
        states: vec![state(shift + 1)],
        global: State::default(),
        conditions: vec![],
    };
    let mut inner = StateMachineDef {
        initial: 0,
        states: vec![],
        global: State::default(),
        conditions: vec![],
    };
    let prefix = if step { "Step" } else { "Dodge" };
    for (i, suffix) in ["", "StaminaEmpty", "Failed"].into_iter().enumerate() {
        let edge = shift + 2 + i as u16;
        let branch = shift + 5 + i as u16;
        let message = 87000 + u32::from(edge);
        messages.insert(message, format!("{prefix}{suffix}"));
        outer.conditions.push(Condition {
            type_id: 0,
            invert: false,
            test: Test::Message(message),
        });
        outer.global.exits.push(i as u16 + 1);
        outer.states.push(State {
            requires: vec![i as u16],
            ..state(edge)
        });
        inner.states.push(state(branch));
        let t = &mut nodes[edge as usize];
        t.kind = Kind::Transition {
            duration: 0.17,
            sync: false,
        };
        t.children = vec![u16::MAX, shift + 1];
        t.type_id = 402;
        let start = 1024 + edge as usize * 320;
        word(&mut raw, 256 + edge as usize * 8, start as u32);
        word(&mut raw, 264 + edge as usize * 8, start as u32 + 320);
        let n = &mut raw[start..];
        word(n, 0, 402);
        word(n, 6, edge.into());
        word(n, 48, 96);
        word(n, 96, 128);
        let a = &mut n[128..];
        word(a, 48, 96);
        word(a, 96, 16);
        word(a, 104, 1);
        word(a, 112, if broken { u32::MAX } else { 24 });
        word(a, 122, (shift + 1).into());
        word(a, 124, branch.into());
        let b = &mut nodes[branch as usize];
        b.name = format!("SM_{prefix}|custom_{suffix}");
        b.kind = Kind::Blend(BlendDef {
            knots: vec![1.25, 8.75],
            masks: vec![],
            additive: false,
            sync: false,
        });
        b.inputs.push((shift + 8, 0));
        b.children = vec![shift + 10 + i as u16 * 2, shift + 11 + i as u16 * 2];
    }
    nodes[base].kind = Kind::Machine(outer);
    nodes[base + 1].kind = Kind::Machine(inner);
    for (i, pin) in [format!("{prefix}Distance"), "FrontDirection".into()]
        .into_iter()
        .enumerate()
    {
        nodes[base + 8 + i].name = format!("ControlParameters|{pin}");
        nodes[base + 8 + i].kind = Kind::Control(Value::Float(0.));
    }
    for i in 10..18 {
        let clip = 88000 + base as u32 + i as u32;
        let key = format!("flower{clip}");
        nodes[base + i].kind = Kind::Leaf {
            clip,
            seconds: 2.,
            looping: false,
        };
        clips.insert(clip, format!("{key}.nsa"));
        names.insert(clip as i32, key);
        bank.insert(
            clip as i32,
            ActionTimeline {
                id: clip + 80000,
                duration: 2.,
                iframes: vec![Window {
                    start: 0.2,
                    end: 0.6,
                }],
                cancels: vec![CancelWindow {
                    kind: CancelKind::Roll,
                    time: Window {
                        start: 0.5,
                        end: 2.,
                    },
                }],
                ..Default::default()
            },
        );
    }
    nodes[base + 11].kind = Kind::Switch(vec![0., 90.]);
    nodes[base + 11].inputs.push((shift + 9, 0));
    nodes[base + 11].children = vec![shift + 16, shift + 17];
    if step {
        nodes[base + 16].kind = Kind::Opaque(vec![]);
        nodes[base + 16].type_id = 135;
        nodes[base + 16].children.push(shift + 17)
    }
    if death {
        let category = shift - 1;
        for (id, name, value) in [
            (category, "DieCategory", Value::Int(-1)),
            (shift + 8, "DieHitCategory", Value::Float(8.75)),
            (shift + 9, "DieDirection", Value::Float(0.)),
        ] {
            nodes[id as usize].name = format!("ControlParameters|{name}");
            nodes[id as usize].kind = Kind::Control(value);
        }
        nodes[base + 5].name = "SM_Die|ordinary".into();
        let Kind::Machine(m) = &mut nodes[base].kind else {
            unreachable!()
        };
        m.global.exits.truncate(1);
        m.states[1].requires.push(m.conditions.len() as u16);
        m.conditions.push(Condition {
            type_id: 0,
            invert: false,
            test: Test::Control(category, Compare::Eq, Value::Int(85723)),
        });
        *messages.get_mut(&(87002 + u32::from(shift))).unwrap() = "Die".into();
    }
    let g = MorphemeNetwork {
        nodes,
        root: shift,
        messages,
        clips,
        contacts: Default::default(),
    };
    let bundle = ds2_formats::MorphemeBundle {
        chunks: vec![ds2_formats::morpheme::MorphemeBundleChunk {
            asset_type: 10,
            asset_id: 0,
            guid: [0; 16],
            alignment: 16,
            platform_flags: 0,
            payload_offset: 0,
            payload_size: raw.len(),
        }],
        ..Default::default()
    };
    let mut p = actor(0.);
    p.action_graph = Some(MorphemeRuntime::player(g, &bundle, &raw));
    p.timelines = Arc::new(bank);
    p.action_clips = Arc::new(names);
    p
}
#[test]
fn custom_dodge_graph_resolves_relocated_leaves() {
    for shift in [3, 31] {
        let mut p = fixture(false, shift, false);
        p.try_roll(Vec3::Z).unwrap();
        assert_eq!(
            p.action_clip(p.state_machine.state()),
            Some(88016 + i32::from(shift))
        );
    }
}
#[test]
fn dodge_dispatch_applies_nested_destinations() {
    for (weight, branch) in [(0., 5), (34., 6), (60., 7)] {
        let mut p = fixture(false, 13, false);
        p.equip_load = actor(weight).equip_load;
        p.try_roll(Vec3::Z).unwrap();
        assert!(
            p.action_binding
                .unwrap()
                .selection
                .path
                .contains(&(13 + branch))
        );
    }
}
#[test]
fn backstep_dispatch_preserves_mirror_and_distance() {
    let p = fixture(true, 9, false);
    let b = p
        .action_graph
        .unwrap()
        .resolve_dodge(DodgeRequest {
            step: true,
            tier: RollTier::Fast,
            direction_deg: 0.,
            locked: true,
        })
        .unwrap();
    assert!(b.mirrored);
    assert_eq!(b.distance, Some(8.75));
}
#[test]
fn directional_dodge_uses_authored_controls() {
    let mut p = fixture(false, 14, false);
    p.facing_yaw = 0.;
    p.try_roll(Vec3::X).unwrap();
    assert_eq!(p.action_binding.unwrap().selection.clip, 88031);
}
#[test]
fn malformed_nested_transition_is_rejected() {
    let mut p = fixture(false, 3, true);
    assert!(p.try_roll(Vec3::Z).is_err());
    assert_eq!(p.stamina, 100.);
}
#[test]
fn missing_graph_references_fail_without_partial_commit() {
    for i in 0..3 {
        let mut p = fixture(false, 3, false);
        match i {
            0 => p.timelines = Default::default(),
            1 => p.action_clips = Default::default(),
            _ => p.action_graph = None,
        }
        assert!(p.try_roll(Vec3::Z).is_err());
        assert_eq!(p.stamina, 100.);
        assert!(p.action_binding.is_none());
        assert_eq!(p.state_machine.state(), ActionState::Idle);
    }
}
#[test]
fn dodge_binding_is_stable_during_equipment_changes() {
    let mut p = fixture(false, 3, false);
    p.try_roll(Vec3::Z).unwrap();
    p.equip_load = actor(60.).equip_load;
    assert_eq!(
        p.bound_sample(p.state_machine.state()).unwrap().timeline.id,
        168019
    );
    assert_eq!(p.dodge_load.roll_tier, RollTier::Fast);
}
#[test]
fn timeact_override_changes_evade_and_cancel_windows() {
    let mut p = fixture(false, 3, false);
    p.roll_iframes_60fps = 4;
    p.try_roll(Vec3::Z).unwrap();
    for f in 0..30 {
        p.playback_state = p.state_machine.state();
        assert_eq!(p.combat_snapshot().is_invulnerable(), (12..16).contains(&f));
        assert!(p.try_roll(Vec3::Z).is_err());
        p.state_machine.tick_frame()
    }
    p.try_roll(Vec3::Z).unwrap();
    assert_eq!(p.stamina, 40.);
}

#[test]
fn relocated_strafe_axis_wraps_and_selects_direction() {
    let p = fixture(false, 7, false);
    let mut g = (*p.action_graph.unwrap().network).clone();
    let n = &mut g.nodes[18];
    n.kind = Kind::Blend(BlendDef {
        knots: vec![-180., -90., 0., 90., 180.],
        masks: vec![],
        sync: true,
        additive: false,
    });
    n.children = vec![19, 20, 21, 22];
    let r = MorphemeRuntime::new(g);
    for (angle, key) in [
        (0., 88021),
        (90., 88022),
        (-90., 88020),
        (180., 88019),
        (-180., 88019),
    ] {
        assert_eq!(r.movement(18, 1., angle).unwrap().clip, key);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_player_reaction_routes() {
    use PlayerReaction::*;
    let a = retail_player();
    for (role, clip, motion) in [
        (GuardBreak, 658, 161010),
        (Stagger, 695, 161210),
        (BackstabAttempt, 365, 20010280),
        (Backstab, 459, 21010300),
        (Riposte, 513, 21010310),
        (GuardRiposte, 468, 21010320),
    ] {
        let mut graph = a.player_graph().clone();
        let route = graph
            .reaction(role, motion / 1_000_000)
            .unwrap_or_else(|| panic!("missing {role:?}"));
        assert_eq!(route.selection.clip, clip);
        assert_eq!(a.timelines[&(clip as i32)].id, motion);
        assert_eq!(
            graph.play_motion(&route, 0.15).unwrap().selection.clip,
            clip
        );
        assert!(
            !a.sample_pose(Some(&a.clips_by_id[&(clip as i32)]), 0.15, false)
                .is_empty()
        );
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_death_graph_dispatch() {
    let a = retail_player();
    let g = a.player_graph();
    for (angle, clip) in [(0., 705), (180., 704)] {
        let b = g
            .resolve_death(DeathRequest {
                direction_deg: angle,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(b.selection.clip, clip);
        let id = clip as i32;
        let t = &a.timelines[&id];
        if angle == 0. {
            assert_eq!(t.id, 170010);
        }
        assert!(t.mapped() + t.unknown > 0);
        let pose = a.sample_pose(Some(&a.clips_by_id[&id]), 0.3, false);
        assert!(
            !pose.is_empty()
                && pose
                    .iter()
                    .all(|p| p.translation.is_finite() && p.rotation.is_finite())
        );
        assert!(b.selection.path.iter().any(|&id| {
            let n = &g.network.nodes[id as usize];
            n.name.ends_with("SM_Die")
                && n.children.iter().any(|&i| {
                    matches!(
                        g.network.nodes[i as usize].kind,
                        Kind::Leaf { looping: true, .. }
                    )
                })
        }));
    }
}

use ds2_core::{
    item_use::{ItemContext, ItemUseController, StartItemOutcome},
    sp_effect_runtime::{ApplyOutcome, SpEffectRuntime},
};

#[test]
fn custom_death_categories_resolve_through_graph() {
    let p = action_fixture(false, 19, false, true);
    let graph = p.action_graph.unwrap();
    let req = DeathRequest {
        category: Some(85723),
        hit_category: Some(8.75),
        direction_deg: 90.,
    };
    assert_eq!(graph.resolve_death(req).unwrap().selection.clip, 88036);
    assert_eq!(
        graph
            .resolve_death(Default::default())
            .unwrap()
            .selection
            .clip,
        88035
    );
    assert!(
        graph
            .resolve_death(DeathRequest {
                category: Some(-77),
                ..req
            })
            .is_none()
    );
    assert!(graph.playback.is_none());
}
#[test]
fn death_dispatches_once_and_clears_temporary_effects() {
    let mut p = action_fixture(false, 19, false, true);
    let mut items = ItemUseController::default();
    let mut effects = SpEffectRuntime::default();
    effects.pending_status_clears.push(3);
    p.locked_on = true;
    assert!(p.enter_death(Default::default(), &mut items, &mut effects));
    assert!(effects.pending_status_clears.is_empty() && !p.locked_on);
    p.advance_death();
    assert!(!p.enter_death(
        DeathRequest {
            direction_deg: 90.,
            ..Default::default()
        },
        &mut items,
        &mut effects
    ));
    assert_eq!(p.action_clip(ActionState::Dead), Some(88035));
    assert_eq!(p.death_ticks, Some(1));
}
#[test]
fn respawn_recovers_from_death_graph() {
    for broken in [false, true] {
        let mut p = action_fixture(false, 19, broken, true);
        p.enter_death(
            Default::default(),
            &mut Default::default(),
            &mut Default::default(),
        );
        assert_eq!(p.action_binding.is_none(), broken);
        for _ in 0..150 {
            assert!(!p.respawn_due());
            assert!(p.try_attack().is_err());
            p.advance_death();
        }
        assert!(p.respawn_due());
        let fresh = p.respawn_at(Vec3::X);
        assert_eq!(fresh.position, Vec3::X);
        assert_eq!(fresh.state_machine.state(), ActionState::Idle);
        assert!(
            fresh.action_binding.is_none()
                && fresh.death_ticks.is_none()
                && fresh.action_graph.unwrap().playback.is_none()
        );
    }
}
#[test]
fn player_runtime_resolves_without_retail_identifiers() {
    let kit = load(&base()).unwrap();
    let mut p = fixture(false, 23, false);
    p.equip_load = kit.loadout.defense_and_load().1;
    WeaponGraphControlBridge::apply(p.action_graph.as_mut().unwrap(), &kit.loadout);
    p.try_roll(Vec3::Z).unwrap();
    let state = p.state_machine.state();
    let clip = p.action_clip(state).unwrap();
    assert_eq!(
        p.bound_sample(state).unwrap().timeline.id,
        clip as u32 + 80000
    );
    assert!(p.action_clips[&clip].starts_with("flower"));
}
#[test]
fn player_animation_selectors_stay_data_driven() {
    for src in [
        include_str!("../src/lib.rs"),
        include_str!("../src/map_loader.rs"),
        include_str!("../src/map_loader/gear.rs"),
        include_str!("../src/viewer.rs"),
        include_str!("../src/viewer/encounter.rs"),
        include_str!("../../ds2-core/src/stats.rs"),
        include_str!("../../ds2-core/src/equipment/loadout.rs"),
        include_str!("../../ds2-core/src/physics.rs"),
        include_str!("../../ds2-core/src/timeact.rs"),
        include_str!("../../ds2-core/src/morpheme_runtime/player_actions.rs"),
    ] {
        let src = src.split("#[test]").next().unwrap();
        let src = src.split("#[ignore").next().unwrap();
        let compact: String = src.chars().filter(|c| !c.is_whitespace()).collect();
        for forbidden in [
            "CLIP_ID_",
            "roll_tier.clip_id(",
            "fnclip_id(self)",
            "scripted:HashMap",
            "constUNARMED",
            "IMPORTED_SET_PARTS",
            "fnstrafe_clip(",
            "find_clip_by_id_or_prefixes",
            "fnresolve_role",
            "constDAGGER_CLIPS",
        ] {
            assert!(!compact.contains(forbidden), "{forbidden}")
        }
        for call in [
            "scripted(",
            ".motion_route(",
            ".clips_by_id.get(&",
            "battle_clip(",
            ".set_unarmed(",
        ] {
            for rest in compact.split(call).skip(1) {
                assert!(!rest.starts_with(|c: char| c.is_ascii_digit()), "{call}");
            }
        }
        for rest in compact.split("\"a").skip(1) {
            let bytes = rest.as_bytes();
            assert!(!matches!(
                bytes,
                [
                    b'0'..=b'9',
                    b'0'..=b'9',
                    b'_',
                    b'0'..=b'9',
                    b'0'..=b'9',
                    b'_',
                    ..
                ]
            ));
        }
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_death_lockout_and_respawn() {
    let a = retail_player();
    let kit = a.player_kit();
    let data = &kit.consumables;
    let mut loadout = kit.loadout.clone();
    let id = 60010000;
    let Gear::Belt(slot) = kit.catalog.1[&id].gear else {
        panic!("missing belt entry")
    };
    loadout.belt = [None; 10];
    loadout.belt[0] = Some(slot);
    let mut bag = ItemBag::new(vec![1]);
    bag.add(id, 1, &data.items);
    let mut effects = SpEffectRuntime::default();
    let mut items = ItemUseController::default();
    let mut p = actor(0.);
    a.bind_player_actions(&mut p);
    let ctx = ItemContext {
        data,
        loadout: &mut loadout,
        bag: &mut bag,
        effects: &mut effects,
        max_hp: 1500,
        timelines: &a.timelines,
    };
    assert_eq!(
        items.try_start(&ctx, a.player_graph(), false, None),
        StartItemOutcome::Started
    );
    let item = &data.items[&id];
    let key = item
        .reinforced_effect_id(0, data.limits, &data.active_item_effects)
        .unwrap();
    assert_eq!(
        effects.apply_active_item(key, item, &data.active_item_effects[&key], 1500),
        ApplyOutcome::Applied
    );
    assert!(items.active() && !effects.active.is_empty());
    p.locked_on = true;
    assert!(p.enter_death(Default::default(), &mut items, &mut effects));
    assert!(!items.active() && effects.active.is_empty() && !p.locked_on);
    let world = ds2_core::CollisionWorld::new();
    for frame in 0..150 {
        assert_eq!(p.death_ticks, Some(frame));
        assert!(!p.respawn_due());
        assert!(!p.enter_death(Default::default(), &mut items, &mut effects));
        assert_eq!(p.action_clip(ActionState::Dead), Some(705));
        p.step_frame(
            &world,
            &ds2_core::LocomotionInput {
                move_stick: glam::Vec2::X,
                attack_pressed: true,
                ..Default::default()
            },
        );
        assert_eq!(p.position, Vec3::ZERO);
        assert_eq!(p.state_machine.state(), ActionState::Dead);
        p.advance_death();
    }
    assert!(p.respawn_due());
    let mut fresh = p.respawn_at(Vec3::Z);
    a.bind_player_actions(&mut fresh);
    assert_eq!(fresh.stamina, fresh.max_stamina);
    assert_eq!(fresh.equip_load, p.equip_load);
    assert!(fresh.action_binding.is_none());
    fresh.try_roll(Vec3::X).unwrap();
    assert_eq!(fresh.action_clip(fresh.state_machine.state()), Some(593));
}
