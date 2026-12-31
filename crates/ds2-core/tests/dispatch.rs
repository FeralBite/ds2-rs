use ds2_core::equipment::WeaponStance::*;
use ds2_core::morpheme_runtime::*;
use ds2_formats::{morpheme_network::*, *};
#[test]
#[ignore = "requires local DS2_GAME_DIR and regulation key"]
fn verify_retail_moveset_parity_matrix() {
    let v = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let a = unwrap_regulation_ctr(
        &v.read_regulation().unwrap(),
        &RegulationKeyConfig::from_env().unwrap(),
    )
    .unwrap();
    let table = |s: &str| {
        ParamFile::parse(&a.entry_bytes_by_path(&format!("{s}Param.param")).unwrap()).unwrap()
    };
    let (w, t, c, m) = (
        table("Weapon"),
        table("WeaponType"),
        table("WeaponActionCategory"),
        table("WeaponAttackMotion"),
    );
    let f = FmgTable::parse(&v.read_localized_text("english", "itemname.fmg").unwrap()).unwrap();
    let data = v.read("morpheme4/chr/c0001.anibnd.dcx").unwrap();
    let b = Bnd4Archive::parse(&data).unwrap();
    let raw = b.entry_bytes_by_path("c0001.nmb").unwrap();
    let bundle = MorphemeBundle::parse_simple_bundle(&raw).unwrap();
    let g = MorphemeNetwork::parse(&bundle, &raw).unwrap();
    let bytes = v.read("timeact/chr/c000100_pl.tae").unwrap();
    let bank = timeact::TimeActBank::parse(&bytes).unwrap();
    let links = timeact::resolve_tracks(&bank, timeact::clip_tracks(&bundle, &raw), &b);
    let acts = ds2_core::timeact::compile_bank(&bank, &links);
    let r = MorphemeRuntime::new(g);

    let item = |id| {
        let mut item = test_loadout::loadout().unarmed();
        item.id = id;
        item.graph = WeaponGraphParams::read(&w, &t, id).unwrap();
        let slots = WeaponActionCategoryParam::read(&c, item.graph.category).unwrap();
        item.extra = ExtraMotions::read(&slots, &m);
        for (i, start) in [0, 10, 52].into_iter().enumerate() {
            for j in 0..3 {
                (item.motions[i][j], item.speeds[i][j]) = slots.motion(&m, start + j).unwrap();
            }
        }
        (item, slots)
    };
    let resolver = ActionDispatchResolver {
        runtime: &r,
        timelines: &acts,
    };
    let mut missing = Vec::new();
    println!("Item | Stance | Button | Kind | State | Clip | TAE | Flags");
    for id in [
        3400000, 1000000, 1220000, 1820000, 5210000, 2210000, 1700000, 5340000, 2800000, 3220000,
        3250000, 3530000, 11091000, 11220000, 11500000, 11590000, 1830000,
    ] {
        let name = f.lookup(id).unwrap_or("Barehanded");
        let (right, rs) = item(id);
        let (left, ls) = item(if id == 1830000 { 1831000 } else { id });
        for (stance, slots) in [
            (OneHanded, [0, 2, 40, 42]),
            (TwoHandedRight, [10, 12, 50, 51]),
            (TwoHandedLeft, [50, 51, 10, 12]),
            (Powerstance, [0, 2, 52, 54]),
        ] {
            for (button, slot) in HandButton::ALL.into_iter().zip(slots) {
                let table = if stance == TwoHandedLeft || (stance == OneHanded && slot >= 40) {
                    &ls
                } else {
                    &rs
                };
                let code = table.motion(&m, slot).unwrap().0;
                let Some(d) = resolver.resolve(stance, button, &right, &left) else {
                    missing.push((name, stance, button, code));
                    continue;
                };
                let timeline = &acts[&d.clip];
                assert_eq!(code, timeline.id);
                let hit = !timeline.hits.is_empty();
                let parry = !timeline.parries.is_empty();
                // Independent retail check: the motion descriptor distinguishes
                // guards. On the audited counter timelines the counter window
                // ends at or before contact ends. Bash protection extends past it.
                let row = m.table().row_bytes(m.as_bytes(), table.0[slot], 8).unwrap();
                let descriptor = u32::from_le_bytes(row[4..8].try_into().unwrap());
                let raw = bank.timelines.iter().find(|t| t.id == code).unwrap();
                let contact_end = raw
                    .events
                    .iter()
                    .filter(|e| e.kind == 2200)
                    .map(|e| e.end)
                    .max_by(f32::total_cmp);
                let counter = raw
                    .events
                    .iter()
                    .any(|e| e.kind == 1220 && contact_end.is_none_or(|end| e.end <= end));
                let expected = match (descriptor, counter, contact_end) {
                    (13, _, _) => ActionKind::Guard,
                    (_, true, _) => ActionKind::Parry,
                    (_, false, Some(_)) => ActionKind::Attack,
                    _ => panic!("No action evidence for {name} {stance:?} {button:?}"),
                };
                assert_eq!(d.kind, expected, "{name} {stance:?} {button:?}");
                assert_eq!(
                    d.left,
                    stance == TwoHandedLeft
                        || (stance != TwoHandedRight
                            && matches!(button, HandButton::L1 | HandButton::L2))
                );
                match d.kind {
                    ActionKind::Guard => {
                        let route = d.guard.unwrap();
                        assert!(r.mask(d.state).is_some());
                        assert_eq!(route.start.clip, route.hold.clip);
                        assert!(route.enter > 0. && route.exit > 0.);
                        assert!(
                            (route.to_move - 0.2).abs() < 1e-5
                                && (route.to_idle - 0.1).abs() < 1e-5,
                            "{name} {stance:?} {button:?}"
                        );
                        let mask = r.mask(d.state).unwrap();
                        let weights = [
                            "Pelvis",
                            "Spine",
                            "Spine1",
                            "Head",
                            "L_Clavicle",
                            "R_Clavicle",
                            "L_Calf",
                            "R_Calf",
                        ]
                        .map(|bone| {
                            let i = bundle.rigs[0]
                                .bone_names
                                .iter()
                                .position(|n| n == bone)
                                .unwrap();
                            mask[i]
                        });
                        println!(
                            "  GuardStance={} GuardID_Category={} GuardID_Number={} enter/hold/exit={:.2}/{:.2}/{:.2}s FB_Speed idle/move={:.2}/{:.2}s pelvis/spine/spine1/head/clavicles/calves={weights:?}",
                            if d.left { -1 } else { 1 },
                            code / 1_000_000,
                            code % 1_000_000,
                            route.enter,
                            route.crossfade,
                            route.exit,
                            route.to_idle,
                            route.to_move
                        );
                    }
                    ActionKind::Parry => assert!(parry),
                    ActionKind::Attack => assert!(hit),
                }
                if let Some(route) = d.attack {
                    let mut live = r.clone();
                    assert_eq!(
                        live.play_attack(&route, d.left, 0, 0., 1.)
                            .unwrap()
                            .selection
                            .clip,
                        d.clip as u32
                    );
                }
                println!(
                    "{name} | {stance:?} | {button:?} | {:?} | {} | {} | {code} | {}{}",
                    d.kind,
                    d.state,
                    d.clip,
                    if hit {
                        "[HIT]"
                    } else if d.kind == ActionKind::Guard {
                        "[GUARD]"
                    } else {
                        ""
                    },
                    if parry { "[PARRY]" } else { "" }
                );
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

#[cfg(test)]
#[path = "support/loadout.rs"]
mod test_loadout;
