//! Golden test vectors for Dark Souls II: Scholar of the First Sin RPG math and
//! `PARAM`/`FMG` integration (100% CI-safe with synthetic fixtures).

use ds2_core::{
    ActionState, ArmorParamRecord, ArmorReinforceRecord, Attributes, BACKSTEP_STARTUP_FRAMES_60FPS,
    Combatant, DamagePacket, DefenseProfile, DerivedStats, HitOutcome, PhysicalDamageType,
    PlayerStatusParamRecord, RingEffectModifiers, RingParamRecord, RollTier, SweetSpotZone,
    WeaponParamRecord, WeaponReinforceRecord, WeaponSpec, WeaponStatsAffectRecord,
    aggregate_armor_and_rings, compute_dark_bonus, compute_dex_bonus, compute_equip_load_state,
    compute_fire_bonus, compute_lightning_bonus, compute_magic_bonus, compute_str_bonus,
    resolve_hit,
};
use ds2_formats::bnd4::{Bnd4WriteEntry, encode_bnd4};
use ds2_formats::dcx::encode_dcx_dflt;
use ds2_formats::fmg::{FmgCatalog, FmgTable};
use ds2_formats::param::{ParamFile, encode_param_table};
use ds2_formats::paramdef::{ParamDef, ParamFieldType, ParamValue};
use ds2_formats::regulation::{
    RegulationKeyConfig, encrypt_regulation_cbc, unwrap_regulation_archive,
};

fn default_value_for(ft: ParamFieldType) -> ParamValue {
    match ft {
        ParamFieldType::U8 => ParamValue::U8(0),
        ParamFieldType::I8 => ParamValue::I8(0),
        ParamFieldType::U16 => ParamValue::U16(0),
        ParamFieldType::I16 => ParamValue::I16(0),
        ParamFieldType::U32 => ParamValue::U32(0),
        ParamFieldType::I32 => ParamValue::I32(0),
        ParamFieldType::B32 => ParamValue::Bool(false),
        ParamFieldType::F32 => ParamValue::F32(0.0),
        ParamFieldType::F64 => ParamValue::F64(0.0),
        ParamFieldType::Dummy8 { len } => ParamValue::Bytes(vec![0u8; len]),
        ParamFieldType::FixStr { .. } | ParamFieldType::FixStrW { .. } => {
            ParamValue::Str(String::new())
        }
    }
}

fn default_row_values(def: &ParamDef) -> Vec<ParamValue> {
    def.fields
        .iter()
        .map(|f| default_value_for(f.field_type))
        .collect()
}

fn set_field(def: &ParamDef, values: &mut [ParamValue], name: &str, val: ParamValue) {
    let idx = def
        .fields
        .iter()
        .position(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing field '{name}' in {}", def.param_type));
    values[idx] = val;
}

#[test]
fn golden_deprived_starting_stats_and_sl838_caps() {
    // Verify Deprived directly and via decoded PLAYER_STATUS_PARAM binary row.
    let ps_def = PlayerStatusParamRecord::sotfs_paramdef();
    let mut ps_vals = default_row_values(&ps_def);
    set_field(&ps_def, &mut ps_vals, "Soul Level", ParamValue::U16(1));
    for stat in [
        "Vigor",
        "Endurance",
        "Attunement",
        "Vitality",
        "Strength",
        "Dexterity",
        "Intelligence",
        "Faith",
        "Adaptability",
    ] {
        set_field(&ps_def, &mut ps_vals, stat, ParamValue::U16(6));
    }
    let ps_row_bytes = ps_def.encode_row_values(&ps_vals).unwrap();
    let ps_param = encode_param_table(
        "PLAYER_STATUS_PARAM",
        10,
        true,
        true,
        &[(9, Some("Deprived"), &ps_row_bytes)],
    );
    let ps_file = ParamFile::parse(&ps_param).unwrap();
    let ps_decoded = ps_file.decode_row(9, &ps_def).unwrap();
    let ps_rec = PlayerStatusParamRecord::from_param_row(&ps_decoded).unwrap();
    let deprived = ps_rec.to_attributes();
    assert_eq!(deprived, Attributes::deprived());

    let stats = DerivedStats::from_attributes(&deprived);
    assert_eq!(stats.base_hp, 776);
    assert_eq!(stats.base_stamina, 92);
    assert!((stats.max_equip_load - 47.5).abs() < 1e-5);
    assert_eq!(stats.agility, 86);
    assert_eq!(stats.roll_iframes_60fps, 16);
    assert_eq!(stats.backstep_iframes_60fps, 6);
    assert!((stats.natural_poise - 1.8).abs() < 1e-5);
    assert_eq!(stats.natural_physical_def, 55);
    assert_eq!(stats.attack_bonuses.str_bns, 54);
    assert_eq!(stats.attack_bonuses.dex_bns, 54);
    assert_eq!(stats.attack_bonuses.magic_bns, 54);
    assert_eq!(stats.attack_bonuses.lightning_bns, 54);
    assert_eq!(stats.attack_bonuses.fire_bns, 63);
    assert_eq!(stats.attack_bonuses.dark_bns, 63);

    // SL 838 (all 99s)
    let max_attrs = Attributes {
        vigor: 99,
        endurance: 99,
        vitality: 99,
        attunement: 99,
        strength: 99,
        dexterity: 99,
        adaptability: 99,
        intelligence: 99,
        faith: 99,
    };
    let max_stats = DerivedStats::from_attributes(&max_attrs);
    assert_eq!(max_stats.base_hp, 2505);
    assert_eq!(max_stats.base_stamina, 200);
    assert!((max_stats.max_equip_load - 120.0).abs() < 1e-5);
    assert_eq!(max_stats.agility, 120);
    assert!((max_stats.natural_poise - 17.9).abs() < 1e-5);
    assert_eq!(max_stats.natural_physical_def, 200);
    assert_eq!(max_stats.attack_bonuses.str_bns, 200);
    assert_eq!(max_stats.attack_bonuses.fire_bns, 200);
    assert_eq!(max_stats.attack_bonuses.dark_bns, 200);
}

#[test]
fn golden_agility_piecewise_curve_and_60fps_roll_backstep_iframes() {
    // Piecewise Agility formula checks
    assert_eq!(DerivedStats::compute_agility(4, 5), 85); // x = 19 <= 20 -> 85
    assert_eq!(DerivedStats::compute_agility(6, 6), 86); // x = 24 -> 86
    assert_eq!(DerivedStats::compute_agility(10, 20), 97); // x = 70 -> 97.5 -> 97
    assert_eq!(DerivedStats::compute_agility(30, 30), 110); // x = 120 -> 110 softcap
    assert_eq!(DerivedStats::compute_agility(98, 99), 119); // x = 395 -> 119.96 -> 119
    assert_eq!(DerivedStats::compute_agility(99, 99), 120); // x = 396 -> 120 hardcap

    // Roll 60 FPS i-frame breakpoints
    let roll_vectors = [
        (85, 10),
        (86, 16),
        (88, 18),
        (92, 20),
        (96, 22),
        (99, 24),
        (105, 26),
        (111, 28),
        (114, 30),
        (116, 32),
        (120, 32),
    ];
    for (i, &(first, expected_60fps)) in roll_vectors.iter().enumerate() {
        let end = roll_vectors.get(i + 1).map_or(121, |&(next, _)| next);
        for agl in first..end {
            assert_eq!(
                DerivedStats::roll_iframes_60fps(agl),
                expected_60fps,
                "roll i-frames mismatch at AGL {agl}"
            );
        }
    }

    // Backstep 60 FPS i-frame breakpoints + 8 vulnerable startup frames
    let backstep_vectors = [(85, 6), (87, 10), (91, 12), (100, 14), (108, 16), (113, 18)];
    for (i, &(first, expected_60fps)) in backstep_vectors.iter().enumerate() {
        let end = backstep_vectors.get(i + 1).map_or(121, |&(next, _)| next);
        for agl in first..end {
            assert_eq!(
                DerivedStats::backstep_iframes_60fps(agl),
                expected_60fps,
                "backstep i-frames mismatch at AGL {agl}"
            );
        }
    }

    // Verify backstep startup vulnerability [0..8) and active window [8..18) at AGL 87
    let mut defender = Combatant::new(1000, 100.0, DefenseProfile::default());
    let iframes = DerivedStats::backstep_iframes_60fps(87);
    defender
        .fsm
        .transition(ActionState::Backstep {
            frame: 0,
            startup_frames: BACKSTEP_STARTUP_FRAMES_60FPS,
            iframes,
            total_frames: 24,
        })
        .unwrap();

    // Frame 0 (startup) -> hit!
    let chip = DamagePacket::simple_physical(30.0, 0.0);
    assert!(matches!(
        resolve_hit(&mut defender, &chip),
        HitOutcome::Hit { .. }
    ));

    // Advance to frame 8 -> invulnerable for 10 frames [8..18)
    for _ in 0..8 {
        defender.fsm.tick_frame();
    }
    assert!(defender.fsm.is_invulnerable());
    assert_eq!(
        resolve_hit(&mut defender, &chip),
        HitOutcome::EvadedByIframes
    );

    // Advance 10 more frames to frame 18 -> vulnerable again
    for _ in 0..10 {
        defender.fsm.tick_frame();
    }
    assert!(!defender.fsm.is_invulnerable());
}

#[test]
fn golden_70_percent_equip_load_boundary_and_ring_multipliers() {
    // Deprived VIT = 6 -> 47.5 max equip load; 70.0% = 33.25
    let at_70 = compute_equip_load_state(6, 33.25, &[], 0.0);
    assert!((at_70.max_equip_load - 47.5).abs() < 1e-5);
    assert!((at_70.load_percent - 70.0).abs() < 1e-4);
    assert_eq!(at_70.roll_tier, RollTier::Fast);
    assert!((at_70.roll_distance_multiplier - 0.65).abs() < 1e-4);
    assert!((at_70.stamina_regen_per_sec - 33.735).abs() < 1e-3);

    // Just over 70.0% -> Fat roll
    let over_70 = compute_equip_load_state(6, 33.30, &[], 0.0);
    assert_eq!(over_70.roll_tier, RollTier::Fat);

    // 100% -> Overburdened (roll disabled)
    let at_100 = compute_equip_load_state(6, 47.5, &[], 0.0);
    assert_eq!(at_100.roll_tier, RollTier::Overburdened);
    assert_eq!(at_100.roll_distance_multiplier, 0.0);
    assert!((at_100.stamina_regen_per_sec - 18.165).abs() < 1e-3);

    // 120% -> Encumbered (floor 10.38/s)
    let at_120 = compute_equip_load_state(6, 57.0, &[], 0.0);
    assert_eq!(at_120.roll_tier, RollTier::Encumbered);
    assert!((at_120.stamina_regen_per_sec - 10.38).abs() < 1e-3);

    // Multiplicative rings: Royal Soldier's Ring +2 (1.20) * Third Dragon Ring (1.125) = 1.35x
    let boosted_fast = compute_equip_load_state(6, 44.8, &[1.20, 1.125], 0.0);
    assert!((boosted_fast.max_equip_load - 47.5 * 1.35).abs() < 1e-4);
    assert_eq!(boosted_fast.roll_tier, RollTier::Fast);
    let boosted_fat = compute_equip_load_state(6, 47.5, &[1.20, 1.125], 0.0);
    assert_eq!(boosted_fat.roll_tier, RollTier::Fat);
}

#[test]
fn golden_weapon_ar_scaling_curves_and_param_fmg_combat_pipeline() {
    // 1. Stat bonus softcaps
    assert_eq!(compute_str_bonus(10), 57);
    assert_eq!(compute_str_bonus(20), 80);
    assert_eq!(compute_str_bonus(30), 102);
    assert_eq!(compute_str_bonus(40), 140);
    assert_eq!(compute_str_bonus(50), 155);
    assert_eq!(compute_str_bonus(99), 200);
    assert_eq!(compute_dex_bonus(40), 140);
    assert_eq!(compute_magic_bonus(40), 140);
    assert_eq!(compute_lightning_bonus(40), 140);
    assert_eq!(compute_fire_bonus(30, 30), 147);
    assert_eq!(compute_dark_bonus(30, 30), 162);
    assert_eq!(compute_dark_bonus(40, 40), 170);

    // 2. Build synthetic AES-CBC enc_regulation.bnd.dcx containing WEAPON_PARAM,
    // WEAPON_REINFORCE_PARAM, WEAPON_STATS_AFFECT_PARAM, ARMOR_PARAM, ARMOR_REINFORCE_PARAM, RING_PARAM.
    let w_def = WeaponParamRecord::sotfs_paramdef();
    let mut w_vals = default_row_values(&w_def);
    set_field(
        &w_def,
        &mut w_vals,
        "Weapon Reinforce ID",
        ParamValue::I32(100),
    );
    set_field(&w_def, &mut w_vals, "STR Requirement", ParamValue::I16(12));
    set_field(&w_def, &mut w_vals, "DEX Requirement", ParamValue::I16(12));
    set_field(&w_def, &mut w_vals, "Weight", ParamValue::F32(1.5));
    set_field(&w_def, &mut w_vals, "Max Durability", ParamValue::F32(60.0));
    set_field(
        &w_def,
        &mut w_vals,
        "Stamina Consumption (*10)",
        ParamValue::F32(150.0),
    );
    set_field(&w_def, &mut w_vals, "Damage Type", ParamValue::I16(3)); // Thrust
    set_field(&w_def, &mut w_vals, "Counter Damage", ParamValue::I16(140));
    set_field(
        &w_def,
        &mut w_vals,
        "Poise Damage (Float / 10)",
        ParamValue::F32(1.5),
    );
    let w_param = encode_param_table(
        "WEAPON_PARAM",
        24,
        true,
        true,
        &[(
            1050000,
            Some("Rapier"),
            &w_def.encode_row_values(&w_vals).unwrap(),
        )],
    );

    let wr_def = WeaponReinforceRecord::sotfs_paramdef();
    let mut wr_vals = default_row_values(&wr_def);
    set_field(
        &wr_def,
        &mut wr_vals,
        "Damage: Physical",
        ParamValue::F32(115.0),
    );
    set_field(
        &wr_def,
        &mut wr_vals,
        "Max Damage: Physical",
        ParamValue::F32(230.0),
    );
    set_field(
        &wr_def,
        &mut wr_vals,
        "Max Reinforcement Level",
        ParamValue::I32(10),
    );
    set_field(
        &wr_def,
        &mut wr_vals,
        "Weapon Stats Affect ID",
        ParamValue::I32(10),
    );
    let wr_param = encode_param_table(
        "WEAPON_REINFORCE_PARAM",
        9,
        true,
        true,
        &[(
            100,
            Some("Rapier Reinforce"),
            &wr_def.encode_row_values(&wr_vals).unwrap(),
        )],
    );

    let wsa_def = WeaponStatsAffectRecord::sotfs_paramdef();
    let mut wsa_vals = default_row_values(&wsa_def);
    set_field(
        &wsa_def,
        &mut wsa_vals,
        "Base Damage Multiplier",
        ParamValue::F32(1.0),
    );
    set_field(
        &wsa_def,
        &mut wsa_vals,
        "+10 - Physical Scaling: STR",
        ParamValue::F32(0.05),
    );
    set_field(
        &wsa_def,
        &mut wsa_vals,
        "+10 - Physical Scaling: DEX",
        ParamValue::F32(0.45),
    );
    let wsa_param = encode_param_table(
        "WEAPON_STATS_AFFECT_PARAM",
        3,
        true,
        true,
        &[(
            10,
            Some("Rapier Scaling"),
            &wsa_def.encode_row_values(&wsa_vals).unwrap(),
        )],
    );

    let a_def = ArmorParamRecord::sotfs_paramdef();
    let mut a_vals = default_row_values(&a_def);
    set_field(&a_def, &mut a_vals, "Armor ID", ParamValue::U32(3000));
    set_field(
        &a_def,
        &mut a_vals,
        "Armor Reinforce ID",
        ParamValue::U32(30),
    );
    set_field(&a_def, &mut a_vals, "Weight", ParamValue::F32(8.0));
    set_field(&a_def, &mut a_vals, "Poise", ParamValue::F32(20.0));
    let a_param = encode_param_table(
        "ARMOR_PARAM",
        7,
        true,
        true,
        &[(
            3000,
            Some("Elite Knight Armor"),
            &a_def.encode_row_values(&a_vals).unwrap(),
        )],
    );

    let ar_def = ArmorReinforceRecord::sotfs_paramdef();
    let mut ar_vals = default_row_values(&ar_def);
    set_field(
        &ar_def,
        &mut ar_vals,
        "Max Reinforce Level",
        ParamValue::U32(10),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Standard Defence",
        ParamValue::F32(100.0),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Max Standard Defence",
        ParamValue::F32(195.0),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Thrust Defence",
        ParamValue::F32(100.0),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Max Thrust Defence",
        ParamValue::F32(195.0),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Magic Absorption",
        ParamValue::F32(25.0),
    );
    set_field(
        &ar_def,
        &mut ar_vals,
        "Max Magic Absorption",
        ParamValue::F32(50.0),
    );
    let ar_param = encode_param_table(
        "ARMOR_REINFORCE_PARAM",
        7,
        true,
        true,
        &[(
            30,
            Some("Armor Reinforce"),
            &ar_def.encode_row_values(&ar_vals).unwrap(),
        )],
    );

    let r_def = RingParamRecord::sotfs_paramdef();
    let mut r_vals = default_row_values(&r_def);
    set_field(&r_def, &mut r_vals, "Weight", ParamValue::F32(0.5));
    set_field(&r_def, &mut r_vals, "Durability", ParamValue::F32(95.0));
    set_field(&r_def, &mut r_vals, "Repair Cost", ParamValue::I32(1200));
    let r_param = encode_param_table(
        "RING_PARAM",
        4,
        true,
        true,
        &[(
            4001,
            Some("Royal Soldier's Ring +2"),
            &r_def.encode_row_values(&r_vals).unwrap(),
        )],
    );

    let reg_bnd = encode_bnd4(
        true,
        &[
            Bnd4WriteEntry {
                id: 1,
                path: "Param/WEAPON_PARAM.param",
                payload: &w_param,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 2,
                path: "Param/WEAPON_REINFORCE_PARAM.param",
                payload: &wr_param,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 3,
                path: "Param/WEAPON_STATS_AFFECT_PARAM.param",
                payload: &wsa_param,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 4,
                path: "Param/ARMOR_PARAM.param",
                payload: &a_param,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 5,
                path: "Param/ARMOR_REINFORCE_PARAM.param",
                payload: &ar_param,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 6,
                path: "Param/RING_PARAM.param",
                payload: &r_param,
                compress_zlib: false,
            },
        ],
    );
    let reg_dcx = encode_dcx_dflt(&reg_bnd);
    let key_cfg = RegulationKeyConfig::from_key_bytes(&[0x42u8; 16]).unwrap();
    let enc_reg = encrypt_regulation_cbc(&reg_dcx, &key_cfg, [0x77u8; 16]);
    let unwrapped = unwrap_regulation_archive(&enc_reg, &key_cfg).unwrap();

    // Also resolve localized item name/description from FMG
    let names_fmg = FmgTable::encode_v2(&[(1050000, "Rapier")]);
    let desc_fmg = FmgTable::encode_v2(&[(1050000, "A standard thrusting sword.")]);
    let msg_bnd = encode_bnd4(
        true,
        &[
            Bnd4WriteEntry {
                id: 1,
                path: "menu/text/english/itemname.fmg",
                payload: &names_fmg,
                compress_zlib: false,
            },
            Bnd4WriteEntry {
                id: 2,
                path: "menu/text/english/itemdetail.fmg",
                payload: &desc_fmg,
                compress_zlib: false,
            },
        ],
    );
    let msg_archive = ds2_formats::bnd4::Bnd4Archive::parse(&msg_bnd).unwrap();
    let fmg_catalog = FmgCatalog::from_bnd4(&msg_archive).unwrap();
    assert_eq!(fmg_catalog.item_name(1050000), Some("Rapier"));

    // Decode records from unwrapped regulation BND4
    let w_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/WEAPON_PARAM.param")
            .unwrap(),
    )
    .unwrap();
    let wr_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/WEAPON_REINFORCE_PARAM.param")
            .unwrap(),
    )
    .unwrap();
    let wsa_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/WEAPON_STATS_AFFECT_PARAM.param")
            .unwrap(),
    )
    .unwrap();
    let a_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/ARMOR_PARAM.param")
            .unwrap(),
    )
    .unwrap();
    let ar_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/ARMOR_REINFORCE_PARAM.param")
            .unwrap(),
    )
    .unwrap();
    let r_file = ParamFile::parse(
        &unwrapped
            .entry_bytes_by_path("Param/RING_PARAM.param")
            .unwrap(),
    )
    .unwrap();

    let w_rec =
        WeaponParamRecord::from_param_row(&w_file.decode_row(1050000, &w_def).unwrap()).unwrap();
    let wr_rec =
        WeaponReinforceRecord::from_param_row(&wr_file.decode_row(100, &wr_def).unwrap()).unwrap();
    let wsa_rec =
        WeaponStatsAffectRecord::from_param_row(&wsa_file.decode_row(10, &wsa_def).unwrap())
            .unwrap();
    let a_rec =
        ArmorParamRecord::from_param_row(&a_file.decode_row(3000, &a_def).unwrap()).unwrap();
    let ar_rec =
        ArmorReinforceRecord::from_param_row(&ar_file.decode_row(30, &ar_def).unwrap()).unwrap();
    let r_rec = RingParamRecord::from_param_row(&r_file.decode_row(4001, &r_def).unwrap()).unwrap();

    // Rapier +10 at STR 10, DEX 40:
    // Base = 230, STR BNS = 57 * 0.05 = 2.85, DEX BNS = 140 * 0.45 = 63.0 -> 295.85 AR
    let attacker_attrs = Attributes {
        strength: 10,
        dexterity: 40,
        ..Attributes::deprived()
    };
    let spec = WeaponSpec::from_records(&w_rec, &wr_rec, &wsa_rec, 10);
    // 1H fails STR 12 requirement, 2H (effective STR 20 >= 12) meets it!
    assert!(
        !spec
            .compute_attack_rating(&attacker_attrs, false)
            .requirements_met
    );
    let ar_2h = spec.compute_attack_rating(&attacker_attrs, true);
    assert!(ar_2h.requirements_met);
    assert!((ar_2h.physical - 295.85).abs() < 1e-3);

    // Defender with Deprived stats + Elite Knight Armor +10 + Royal Soldier's Ring +2
    let def_attrs = Attributes::deprived();
    let (def_profile, equip_state) = aggregate_armor_and_rings(
        &def_attrs,
        0.0,
        &[(&a_rec, &ar_rec, 10)],
        &[(
            &r_rec,
            &RingEffectModifiers {
                equip_load_bonus_ratio: 0.20,
                ..RingEffectModifiers::default()
            },
        )],
    );
    // Natural DEF 55 + Armor +10 195 = 250 Thrust DEF (flat reduction = 0.2 * 250 = 50.0)
    assert!((def_profile.physical_def_for(PhysicalDamageType::Thrust) - 250.0).abs() < 1e-4);
    assert_eq!(equip_state.roll_tier, RollTier::Fast);

    // Standard hit: 295.85 - 50.0 = 245.85 -> floor = 245 HP
    let mut defender = Combatant::new(1000, 100.0, def_profile);
    let mut pkt =
        ar_2h.to_damage_packet(spec.physical_type, spec.poise_damage, spec.counter_strength);
    assert_eq!(
        resolve_hit(&mut defender, &pkt),
        HitOutcome::Hit {
            hp_damage: 245,
            poise_broken: false
        }
    );

    // Counter hit with Old Leo Ring (1.40 * 1.125 = 1.575x) during defender's active Attack
    defender
        .fsm
        .transition(ActionState::Attack {
            frame: 5,
            startup: 4,
            active: 6,
            recovery: 10,
        })
        .unwrap();
    pkt.leo_ring_active = true;
    // 245.85 * 1.575 = 387.21375 -> floor = 387 HP
    assert!(matches!(
        resolve_hit(&mut defender, &pkt),
        HitOutcome::Hit { hp_damage: 387, .. }
    ));

    // Elemental 99% cap (890 displayed + 100 innate = 990 points)
    let mut mage_def = Combatant::new(
        1000,
        100.0,
        DefenseProfile {
            elemental_def: [890.0, 0.0, 0.0, 0.0],
            ..DefenseProfile::default()
        },
    );
    let magic_pkt = DamagePacket {
        magic: 500.0,
        ..DamagePacket::default()
    };
    assert_eq!(
        resolve_hit(&mut mage_def, &magic_pkt),
        HitOutcome::Hit {
            // In f32, 500 * (1 - 0.99) = 4.999995 before the final floor.
            hp_damage: 4,
            poise_broken: false
        }
    );

    // Halberd sweet-spot (1.125x) vs sour-spot (0.8x) against 0 DEF
    let mut target_zero = Combatant::new(
        1000,
        100.0,
        DefenseProfile {
            physical_def: 0.0,
            max_poise: 100.0,
            ..DefenseProfile::default()
        },
    );
    let sweet_pkt = DamagePacket {
        physical: 200.0,
        sweet_spot: SweetSpotZone::SweetSpot,
        ..DamagePacket::default()
    };
    assert_eq!(
        resolve_hit(&mut target_zero, &sweet_pkt),
        HitOutcome::Hit {
            hp_damage: 225,
            poise_broken: false
        }
    );
    let sour_pkt = DamagePacket {
        physical: 200.0,
        sweet_spot: SweetSpotZone::LateSourSpot,
        ..DamagePacket::default()
    };
    assert_eq!(
        resolve_hit(&mut target_zero, &sour_pkt),
        HitOutcome::Hit {
            hp_damage: 160,
            poise_broken: false
        }
    );

    // Hyper-armor halves poise damage (40 -> 20) and poise regenerates at 0.56/s over 600 frames (+5.6)
    target_zero.hyper_armor_active = true;
    target_zero
        .fsm
        .transition(ActionState::Attack {
            frame: 5,
            startup: 4,
            active: 20,
            recovery: 10,
        })
        .unwrap();
    let poise_pkt = DamagePacket::simple_physical(10.0, 40.0);
    resolve_hit(&mut target_zero, &poise_pkt);
    assert!((target_zero.poise - 80.0).abs() < 1e-4);

    for _ in 0..600 {
        target_zero.tick_frame();
    }
    assert!((target_zero.poise - 85.6).abs() < 2e-3);
}

fn attacking_defender(frame: u32) -> Combatant {
    let mut target = Combatant::new(
        1000,
        100.0,
        DefenseProfile {
            physical_def: 100.0,
            thrust_def: Some(50.0),
            ..Default::default()
        },
    );
    target
        .fsm
        .transition(ActionState::Attack {
            frame,
            startup: 2,
            active: 2,
            recovery: 2,
        })
        .unwrap();
    target
}

#[test]
fn counter_window_leo_and_zones_on_split_damage() {
    // Thrust leaves 80 physical, magic leaves 90. Only physical gets the counter.
    let packet = DamagePacket {
        physical: 90.0,
        magic: 100.0,
        counter_strength: 150,
        physical_type: PhysicalDamageType::Thrust,
        leo_ring_active: true,
        ..Default::default()
    };
    let mut target = attacking_defender(0);
    for frame in 0..=6 {
        let mut probe = target.clone();
        assert_eq!(
            resolve_hit(&mut probe, &packet),
            HitOutcome::Hit {
                hp_damage: if frame < 6 { 225 } else { 170 },
                poise_broken: false
            },
            "frame {frame}"
        );
        target.tick_frame();
    }
    for (zone, expected) in [
        (SweetSpotZone::Standard, 225),
        (SweetSpotZone::CloseShaft, 225),
        (SweetSpotZone::SweetSpot, 253),
        (SweetSpotZone::LateSourSpot, 180),
    ] {
        let pkt = DamagePacket {
            sweet_spot: zone,
            ..packet
        };
        assert_eq!(
            resolve_hit(&mut attacking_defender(2), &pkt),
            HitOutcome::Hit {
                hp_damage: expected,
                poise_broken: false
            }
        );
    }
    for (kind, leo, strength, expected) in [
        (PhysicalDamageType::Thrust, false, 150, 210),
        (PhysicalDamageType::Slash, true, 150, 195),
        (PhysicalDamageType::Thrust, true, 0, 180),
    ] {
        let pkt = DamagePacket {
            physical_type: kind,
            leo_ring_active: leo,
            counter_strength: strength,
            ..packet
        };
        assert_eq!(
            resolve_hit(&mut attacking_defender(2), &pkt),
            HitOutcome::Hit {
                hp_damage: expected,
                poise_broken: false
            }
        );
    }
}

#[test]
fn mitigation_clamps_and_floors_once_after_adding_channels() {
    let defense = DefenseProfile {
        physical_def: 5000.0,
        elemental_def: [-200.0, 150.0, 400.0, 1200.0],
        ..Default::default()
    };
    // After motion, chip = 10, elements = 10.5 + 7.5 + 5 + ~0.5.
    let split = DamagePacket {
        physical: 50.0,
        magic: 5.25,
        fire: 5.0,
        lightning: 5.0,
        dark: 25.0,
        motion_multiplier: 2.0,
        ..Default::default()
    };
    for (packet, expected) in [
        (split, 33),
        (
            DamagePacket {
                motion_multiplier: -1.0,
                ..split
            },
            0,
        ),
        (
            DamagePacket {
                motion_multiplier: 0.0,
                ..split
            },
            0,
        ),
        (
            DamagePacket {
                physical: -100.0,
                magic: -2.0,
                ..Default::default()
            },
            0,
        ),
        (
            DamagePacket {
                dark: 0.1,
                ..Default::default()
            },
            1,
        ),
        (
            DamagePacket {
                physical: f32::MAX,
                motion_multiplier: 2.0,
                poise_damage: 100.0,
                ..Default::default()
            },
            i32::MAX,
        ),
        (
            DamagePacket {
                magic: f32::MAX,
                fire: f32::MAX,
                ..Default::default()
            },
            i32::MAX,
        ),
    ] {
        let mut target = Combatant::new(100, 100.0, defense);
        assert_eq!(
            resolve_hit(&mut target, &packet),
            HitOutcome::Hit {
                hp_damage: expected,
                poise_broken: false
            }
        );
        assert_eq!(target.hp, (100 - expected).max(0));
        if expected >= 100 {
            assert_eq!(target.fsm.state(), ActionState::Dead);
            assert_eq!(target.poise, defense.max_poise);
        }
    }
}

#[test]
fn hyper_armor_only_halves_active_hits_and_breaks_at_exact_zero() {
    for (frame, armor, impulse, remaining) in [
        (1, true, 40.0, 0.0),
        (2, true, 40.0, 20.0),
        (3, true, 79.0, 0.5),
        (3, true, 80.0, 0.0),
        (4, true, 41.0, 0.0),
        (2, false, 40.0, 0.0),
    ] {
        let mut target = attacking_defender(frame);
        target.hyper_armor_active = armor;
        let packet = DamagePacket::simple_physical(0.0, impulse);
        assert_eq!(
            resolve_hit(&mut target, &packet),
            HitOutcome::Hit {
                hp_damage: 0,
                poise_broken: remaining == 0.0
            }
        );
        if remaining > 0.0 {
            assert_eq!(target.poise, remaining);
        } else {
            assert_eq!(target.poise, 40.0);
            for remaining_frames in (1..=24).rev() {
                assert_eq!(
                    target.fsm.state(),
                    ActionState::Stagger { remaining_frames }
                );
                target.tick_frame();
            }
            assert_eq!(target.fsm.state(), ActionState::Idle);
        }
    }
}

#[test]
fn poise_regenerates_immediately_caps_and_stops_on_death() {
    let mut target = attacking_defender(0);
    target.poise = 0.0;
    for impulse in [-1.0, 0.0] {
        assert_eq!(
            resolve_hit(&mut target, &DamagePacket::simple_physical(0.0, impulse)),
            HitOutcome::Hit {
                hp_damage: 0,
                poise_broken: false
            }
        );
    }
    target.tick_frame();
    assert_eq!(target.poise, 0.56 / 60.0);
    for _ in 1..60 {
        target.tick_frame();
    }
    assert!((target.poise - 0.56).abs() < 1e-6);
    target.poise = 39.999;
    target.tick_frame();
    assert_eq!(target.poise, 40.0);
    target.poise = 1.0;
    target.hp = 0;
    target.tick_frame();
    assert_eq!(target.poise, 1.0);
}

#[test]
fn asymmetric_bonus_softcaps_and_load_extremes() {
    for (int, faith, fire, dark) in [
        (0, 0, 50, 50),
        (29, 30, 145, 157),
        (30, 30, 147, 162),
        (31, 30, 147, 162),
        (40, 20, 147, 117),
        (u32::MAX, 99, 200, 200),
    ] {
        let stats = DerivedStats::from_attributes(&Attributes {
            intelligence: int,
            faith,
            ..Default::default()
        });
        assert_eq!(
            (stats.attack_bonuses.fire_bns, stats.attack_bonuses.dark_bns),
            (fire, dark)
        );
    }
    let zero = compute_equip_load_state(6, -5.0, &[], -1.0);
    assert_eq!(zero.load_percent, 0.0);
    assert_eq!(zero.stamina_regen_per_sec, 0.0);
    let disabled = compute_equip_load_state(6, 0.0, &[0.0], 0.0);
    assert_eq!(disabled.roll_tier, RollTier::Encumbered);
    assert_eq!(disabled.load_percent, 120.0);
    let huge = compute_equip_load_state(99, f32::MAX, &[], 0.0);
    assert!(huge.load_percent.is_finite());
    assert_eq!(huge.roll_distance_multiplier, 0.0);
}
