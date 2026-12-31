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
