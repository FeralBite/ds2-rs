use ds2_formats::*;
fn archive() -> Bnd4Archive<'static> {
    let v = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    unwrap_regulation_ctr(
        &v.read_regulation().unwrap(),
        &RegulationKeyConfig::from_env().unwrap(),
    )
    .unwrap()
}
use ds2_core::equipment::*;
use ds2_formats::sp_effect::*;
#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_active() {
    let a = archive();
    let table = |s: &str| {
        ParamFile::parse(&a.entry_bytes_by_path(&format!("{s}Param.param")).unwrap()).unwrap()
    };
    let mut items =
        ItemParamRecord::parse_with_usage(&table("Item"), &table("ItemType"), &table("ItemUsage"));
    let sub = a.entry_bytes_by_path("SpEffectMustSub.emevd").unwrap();
    let scripts = decode_all_sp_effects(
        &a.entry_bytes_by_path("SpEffectActiveItem.emevd").unwrap(),
        Some(&sub),
    );
    use ds2_core::sp_effect_runtime::{ApplyOutcome, SpEffectRuntime};
    assert_eq!(scripts.len(), 173);
    join_flask_levels(&mut items, &table("EstusFlaskLvData"));
    let flask = &items[&60155000];
    assert!(flask.special_reset);
    let ty = flask.item_type.unwrap();
    assert_eq!(ty.item_motion_type, 200);
    assert_eq!(
        items[&(ty.item_id_when_failure as u32)]
            .item_type
            .unwrap()
            .item_motion_type,
        40
    );
    assert!(flask.item_usage.unwrap().permit_offline);
    let limits = EstusMaxReinforceRecord::parse(&table("EstusFlaskMaxReinforce"))[&1];
    assert_eq!((limits.min_level, limits.max_level), (1, 6));
    for (level, duration) in [1.8, 2., 2.1, 2.3, 2.5, 2.6].into_iter().enumerate() {
        let id = flask
            .reinforced_effect_id(level as u8, limits, &scripts)
            .unwrap();
        let script = &scripts[&id];
        let amount = 550 + level as i32 * 50;
        assert_eq!(
            script.heals,
            [SpEffectHeal {
                kind: HealKind::FlatHp(amount as f32),
                time_sec: duration,
                ends_when_max_hp: true
            }]
        );
        let mut r = SpEffectRuntime::default();
        assert_eq!(
            r.apply_active_item(id, flask, script, 2000),
            ApplyOutcome::Applied
        );
        let mut hp = 10;
        for _ in 0..(duration * 60.).round() as usize {
            r.tick_60hz(&mut hp, 2000)
        }
        assert_eq!(hp, 10 + amount);
        assert!(r.active.is_empty());
    }
    for (id, hp, time_sec, ends_when_max_hp) in
        [(60010000, 500., 11.1, true), (60035000, 2000., 44.4, false)]
    {
        assert_eq!(
            scripts[&(items[&id].special_effect_id as u32)].heals,
            [SpEffectHeal {
                kind: HealKind::FlatHp(hp),
                time_sec,
                ends_when_max_hp
            }]
        );
    }
    assert_eq!(scripts[&60070000].status_clears, [0, 8]);
    let mut r = SpEffectRuntime::default();
    for (id, time) in [(60180000, 90.), (60310000, 60.), (60239000, 120.)] {
        assert_eq!(
            r.apply_active_item(id, &items[&id], &scripts[&id], 1000),
            ApplyOutcome::Applied
        );
        assert_eq!(r.active.len(), 1);
        assert_eq!(r.active[0].total_sec, time);
        let m = r.combined_modifiers();
        match id {
            60180000 => assert_eq!(m.bonus_elemental_def, [0., 150., 0., 0.]),
            60310000 => assert_eq!(1. + m.stamina_regen_bonus_ratio, 1.15),
            _ => {
                assert_eq!(m.incoming_damage_mult, Some(0.8));
                assert_eq!(1. + m.outgoing_damage_bonus_ratio, 1.2);
            }
        }
    }
    let speed = AgilitySpeedTable::parse(&table("PhysicalStatsPerLevelStatValues"));
    assert_eq!(speed.scale_for(1), 0.975);
    assert_eq!(speed.scale_for(99), 1.2);
}
#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_passives() {
    let a = archive();
    let sub = a.entry_bytes_by_path("SpEffectMustSub.emevd").unwrap();
    let ring = a.entry_bytes_by_path("SpEffectRing.emevd").unwrap();
    let rings = decode_all_sp_effects(&ring, Some(&sub));
    let passive = |id| RingEffectModifiers::from_sp_effect_passive(&rings[&id], |_| None);
    for (index, id) in [40060000, 40070000, 40080000, 40090000]
        .into_iter()
        .enumerate()
    {
        let mut expected = [0.; 4];
        expected[index] = 50.;
        assert_eq!(passive(id).bonus_elemental_def, expected);
    }
    assert_eq!(passive(40400000).hp_per_second, 2.);
    assert_eq!(
        ring_effect::modifiers(&ring, 40400000)
            .unwrap()
            .heal_per_second,
        2.
    );
    let armor = decode_all_sp_effects(
        &a.entry_bytes_by_path("SpEffectArmor.emevd").unwrap(),
        Some(&sub),
    );
    assert!(armor.values().any(|s| !s.heals.is_empty()));
}
