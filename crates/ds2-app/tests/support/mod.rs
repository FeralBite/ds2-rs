use ds2_formats::ParamFile;
use ds2_formats::param::encode_param_table;
pub fn word(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
pub fn table(kind: &str, rows: &[(u32, &[u8])]) -> ParamFile {
    ParamFile::parse(&encode_param_table(
        kind,
        1,
        true,
        false,
        &rows.iter().map(|&(k, b)| (k, None, b)).collect::<Vec<_>>(),
    ))
    .unwrap()
}
pub fn status(hand: u32) -> Vec<u8> {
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
pub fn weapon() -> Vec<u8> {
    let mut b = vec![0; 188];
    word(&mut b, 12, 77123);
    word(&mut b, 16, 89123);
    word(&mut b, 52, 120f32.to_bits());
    b
}
pub fn group() -> Vec<u8> {
    let mut g = vec![255; 120];
    word(&mut g, 12, 75);
    g[86..88].copy_from_slice(&3u16.to_le_bytes());
    g
}
use ds2_app::map_loader::PlayerKit;
use ds2_formats::Bnd4Archive;
use ds2_vfs::{MemorySource, VirtualFileSystem};

pub fn put(layer: &mut MemorySource, name: &str, kind: &str, rows: &[(u32, &[u8])]) {
    layer
        .insert(
            &format!("param/{name}Param.param"),
            table(kind, rows).as_bytes(),
        )
        .unwrap();
}
pub fn item(at: usize, key: u32) -> Vec<u8> {
    let mut b = vec![0; 84];
    b[20..44].fill(255);
    word(&mut b, at, key);
    b[74] = 50;
    b
}
pub fn layer(hand: u32, weapon_id: u32, head: u32, vitality: u16) -> MemorySource {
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
pub fn base() -> VirtualFileSystem {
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
pub fn load(v: &VirtualFileSystem) -> anyhow::Result<PlayerKit> {
    let b = ds2_formats::bnd4::encode_bnd4(true, &[]);
    PlayerKit::from_regulation(v, &Bnd4Archive::parse(&b)?, None)
}

use ds2_formats::{RegulationKeyConfig, unwrap_regulation_ctr};
pub fn retail() -> (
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
