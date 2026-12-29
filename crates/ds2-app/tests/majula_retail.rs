//! Local retail integration test loading Majula (`m10_04_00_00`) from `DS2_GAME_DIR`.
//!
//! Marked `#[ignore]` so GitHub Actions CI passes without copyrighted retail assets.

use ds2_app::{
    CLIP_ID_FAST_ROLL, CLIP_ID_IDLE, CLIP_ID_JOG, CLIP_ID_SPRINT, CLIP_ID_WALK, DEFAULT_MAP_ID,
    load_map_scene, load_player_assets, mount_vfs_with_mods, render_headless_validation,
    resolve_game_dir,
};
use ds2_formats::DUMMY_RIGHT_HAND_WEAPON;
use ds2_vfs::DS2_GAME_DIR_ENV;
use glam::{Mat4, Vec3};

#[test]
#[ignore = "requires local DS2_GAME_DIR retail Dark Souls II: SotFS installation"]
fn loads_and_renders_retail_majula_m10_04_00_00() {
    let game_dir = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV))
        .unwrap_or_else(|e| panic!("set {DS2_GAME_DIR_ENV} to run this test: {e}"));

    let (vfs, _mods) = mount_vfs_with_mods(&game_dir).expect("mount DS2_GAME_DIR + mods");
    let scene = load_map_scene(&vfs, DEFAULT_MAP_ID).expect("load Majula m10_04_00_00");

    assert!(
        scene.placed_instance_count >= 400,
        "expected >= 400 placed MapPiece instances in Majula, got {}",
        scene.placed_instance_count
    );
    assert!(
        scene.models.len() >= 80,
        "expected >= 80 unique MapPiece FLVER2 models in Majula, got {}",
        scene.models.len()
    );
    assert!(
        scene.textures.len() >= 200,
        "expected >= 200 decoded DDS textures for Majula, got {}",
        scene.textures.len()
    );

    let gpu_models =
        render_headless_validation(&scene, 1280, 720).expect("render Majula validation frame");
    assert!(gpu_models >= 70);
}

#[test]
#[ignore = "requires local DS2_GAME_DIR retail Dark Souls II: SotFS installation"]
fn loads_majula_collision_and_player_character_with_weapon_from_retail() {
    let game_dir = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV))
        .unwrap_or_else(|e| panic!("set {DS2_GAME_DIR_ENV} to run this test: {e}"));

    let (vfs, _mods) = mount_vfs_with_mods(&game_dir).expect("mount DS2_GAME_DIR + mods");
    let scene = load_map_scene(&vfs, DEFAULT_MAP_ID).expect("load Majula m10_04_00_00");
    assert!(
        !scene.collision_meshes.is_empty(),
        "expected Majula HKX collision meshes from h10_04_00_00"
    );

    let world = scene.build_collision_world();
    let stats = world.stats();
    assert!(
        stats.trimesh_count >= 34,
        "expected >= 34 map collision trimeshes in Majula, got {}",
        stats.trimesh_count
    );
    assert!(
        stats.convex_hull_count >= 100,
        "expected >= 100 object convex-hull colliders in Majula, got {}",
        stats.convex_hull_count
    );
    let hit = world.cast_ray_normal(Vec3::new(-10.0, 20.0, -25.0), -Vec3::Y, 40.0);
    assert!(
        hit.is_some(),
        "expected downward raycast to hit Majula ground near (-10, -25)"
    );

    let player = load_player_assets(&vfs).expect("load player c0001 skeleton/weapon/clips");
    let costs = player.level_up_costs();
    assert!(!costs.rows.is_empty());
    assert_eq!(costs.cost_for_next_level(1), Some(500));
    assert!(
        player.skeleton.bones.len() >= 50,
        "expected c0001 skeleton with >= 50 bones"
    );
    let rig = player
        .rig
        .as_ref()
        .expect("expected Morpheme AnimRigDef parsed from c0001.nmb");
    assert_eq!(rig.bone_names.len(), 59);
    assert_eq!(
        rig.bone_names.first().map(String::as_str),
        Some("CharacterWorldSpaceTM")
    );
    for expected_part in ["hd_1100_m", "bd_1100_m", "am_1100_m", "lg_1100_m"] {
        assert!(
            player
                .parts
                .iter()
                .any(|(name, _)| name.to_ascii_lowercase().contains(expected_part)),
            "expected Imported Set part '{expected_part}' loaded"
        );
    }
    for (role, id) in [
        ("Idle", CLIP_ID_IDLE),
        ("Walk", CLIP_ID_WALK),
        ("Jog", CLIP_ID_JOG),
        ("Sprint", CLIP_ID_SPRINT),
        ("FastRoll", CLIP_ID_FAST_ROLL),
    ] {
        assert!(
            player.clips_by_id.contains_key(&id),
            "expected verified {role} clip ID {id} in c0001.anibnd.dcx"
        );
    }
    assert!(
        player
            .skeleton
            .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &player.bind_pose)
            .is_some(),
        "expected right-hand weapon Dummy socket (ref 20) in c0001.flv"
    );
    assert!(
        player.right_weapon.is_some(),
        "expected at least one weapon FLVER loaded for right-hand socket"
    );
    assert!(
        !player.clips.is_empty(),
        "expected Morpheme .nsa clips loaded from c0001.anibnd.dcx"
    );

    let (_tb, t_palettes, _ts) = player.evaluate_t_pose();
    assert_eq!(t_palettes.len(), player.parts.len());
    for pal in &t_palettes {
        for m in pal {
            assert!((*m - Mat4::IDENTITY).abs_diff_eq(Mat4::ZERO, 1e-5));
        }
    }

    let idle = player.resolved_clips.idle.as_deref();
    let (_wb, palettes, right_sock) = player.evaluate_pose_mode(idle, 0.0, true);
    assert_eq!(palettes.len(), player.parts.len());
    assert!(
        right_sock.is_some(),
        "expected evaluated right-hand weapon socket transform"
    );
}

#[test]
#[ignore = "requires DS2_GAME_DIR and DS2_REGULATION_AES_KEY"]
fn verify_retail_majula_friendly_npc_models() {
    use ds2_app::{
        map_loader::npc::NpcVisualSpec,
        viewer::{NPC_ACTOR_ID_BASE, combat_actor_ids},
    };
    use ds2_core::ezstate::{EzStateRuntime, MapScripts};
    use std::collections::HashSet;
    let dir = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV)).unwrap();
    let (vfs, _mods) = mount_vfs_with_mods(&dir).unwrap();
    let scene = load_map_scene(&vfs, DEFAULT_MAP_ID).unwrap();
    let scripts = MapScripts::load(DEFAULT_MAP_ID, "english", |path| {
        vfs.read_decompressed(&ds2_vfs::VfsPath::parse(path).ok()?)
            .ok()
    })
    .unwrap();
    let mut ez = EzStateRuntime::new(&scripts);
    let dt = 1. / 60.;
    for _ in 0..4 {
        ez.step(dt, Vec3::ZERO, Default::default());
    }
    let mut collision = scene.build_collision_world();
    let mut active = 0;
    let mut genders = HashSet::new();
    let mut skin_tints = std::collections::HashMap::new();
    let mut humans = HashSet::new();
    let talk_table = ds2_formats::ParamFile::parse(
        &vfs.read(&format!("param/npctalkparam_{DEFAULT_MAP_ID}.param"))
            .unwrap(),
    )
    .unwrap();
    let line_ids: std::collections::BTreeSet<_> =
        talk_table.table().rows.iter().map(|row| row.id).collect();
    let mut conversations = HashSet::new();
    let mut smiths = HashSet::new();
    let mut bespoke = std::collections::HashMap::new();
    assert_eq!(scene.friendly_npcs.len(), 24);
    for npc in &scene.friendly_npcs {
        let spec = &npc.spec;
        let world = spec.world_matrix(&collision);
        let pos = world.w_axis.truncate();
        if ez.is_generator_enabled(spec.generator_id) {
            active += 1;
            let anchor = scripts.generators[&spec.generator_id];
            assert_eq!((pos.x, pos.z), (anchor.x, anchor.z));
            assert!((pos.y - anchor.y).abs() <= 0.35);
        }
        let mut runtime = npc.startup().expect("missing animation network");
        assert!(
            runtime.playback.is_some(),
            "startup failed for {:?}",
            spec.visual
        );
        let pose = npc.step(Some(&mut runtime), world, dt);
        assert!(pose.animated, "missing motion for {:?}", spec.visual);
        if let NpcVisualSpec::BespokeRig {
            model_id: 7005,
            anim_id,
            ..
        } = spec.visual
        {
            let path = format!("morpheme4/chr/c{anim_id:04}.anibnd.dcx");
            let bytes = vfs
                .read_decompressed(&ds2_vfs::VfsPath::parse(&path).unwrap())
                .unwrap();
            let archive = ds2_formats::Bnd4Archive::parse(&bytes).unwrap();
            let raw = archive
                .entry_bytes_by_path(&format!("c{anim_id:04}.nmb"))
                .unwrap();
            let bundle = ds2_formats::MorphemeBundle::parse_simple_bundle(&raw).unwrap();
            let rig = &bundle.rigs[0];
            let mesh = &npc.visual.parts[0].mesh;
            let bind = mesh.compute_bind_pose_matrices();
            let drivers = rig.palette_indices(mesh);
            let mut graph = runtime.clone();
            for seconds in [0., 0.25, 0.5] {
                let sample = npc.step(Some(&mut graph), world, seconds);
                assert!(sample.animated);
                let palette = &sample.palettes[0];
                let packed = ds2_render::pack_palette(palette, bind.len());
                assert_eq!(packed.len(), bind.len());
                let point = |i: usize| {
                    Mat4::from_cols_array_2d(&packed[i].matrix)
                        .transform_point3(bind[i].w_axis.truncate())
                };
                let mut inherited = 0;
                for (i, bone) in mesh.bones.iter().enumerate() {
                    assert_eq!(packed[i].matrix, palette[i].to_cols_array_2d());
                    let Ok(parent) = usize::try_from(bone.parent_index) else {
                        continue;
                    };
                    // Animated cloth channels may key their own translations.
                    // Arm roll helpers also have independent procedural drivers.
                    let standing_skirt = graph.playback.as_ref().unwrap().selection.clip == 12
                        && bone.name.contains("Skirt");
                    if !standing_skirt
                        && (drivers[i] != drivers[parent]
                            || drivers[i].is_none()
                            || matches!(
                                bone.name.as_str(),
                                "LUpArmTwist" | "RUpArmTwist" | "L_ForeTwist" | "R_ForeTwist"
                            ))
                    {
                        continue;
                    }
                    let rest = bind[i].w_axis.distance(bind[parent].w_axis);
                    assert!(
                        (point(i).distance(point(parent)) - rest).abs() < 1e-4,
                        "detached {} from {}",
                        bone.name,
                        mesh.bones[parent].name
                    );
                    inherited += usize::from(!standing_skirt);
                }
                assert!(inherited > 0);
            }
        }
        let parts: Vec<_> = npc
            .visual
            .parts
            .iter()
            .chain(npc.visual.items.iter().map(|a| &a.part))
            .map(|part| ds2_render::SkinnedMeshInput {
                skin_tint: spec.visual.skin_tint(),
                name: &part.name,
                flver: &part.mesh,
                skin_matrices: &[],
            })
            .collect();
        let missing =
            ds2_render::pipeline::unresolved_actor_diffuses(&parts, &npc.visual.textures());
        let gen_id = spec.generator_id;
        assert!(missing.is_empty(), "{gen_id}: {missing:?}");
        if let NpcVisualSpec::HumanoidParts {
            hide_face,
            head_armor_set,
            face_hair_display_mask: mask,
            ..
        } = spec.visual
        {
            // The installed regulation assigns the hat to the other merchant.
            if spec.enemy_id == 766000 {
                assert!(!hide_face && head_armor_set.is_none());
                assert!(parts.iter().any(|p| p.name == "fc_7660_m.flv"));
                for g in [29, 61, 63] {
                    assert_ne!(mask & (1u64 << g), 0);
                }
            }
            if gen_id == 105 {
                assert!(!hide_face && head_armor_set.is_some());
                assert!(parts.iter().any(|p| p.name.starts_with("hd_")));
                assert!(parts.iter().any(|p| p.name == "fc_7610_m.flv"));
                assert_eq!(mask & (1 << 57), 0);
                for g in [29, 61, 63] {
                    assert_ne!(mask & (1u64 << g), 0);
                }
            }
            for (part, &visible) in parts.iter().zip(&pose.part_display_masks) {
                assert_eq!(
                    visible,
                    if part.name.starts_with("fc_") || part.name.starts_with("fg_") {
                        mask
                    } else {
                        u64::MAX
                    }
                );
            }
        }
        if matches!(gen_id, 120 | 122) {
            smiths.insert(gen_id);
            let mask = pose.part_display_masks[0];
            assert_eq!(mask & (1 | (1 << 22)), 1);
            assert_eq!(mask & (3 << 20), if gen_id == 122 { 3 << 20 } else { 0 });
            assert!(!pose.can_turn);
        }
        let mut world_state = ds2_core::ezstate::EzStateWorld::default();
        if matches!(gen_id, 100 | 105 | 120 | 135 | 205) {
            conversations.insert(gen_id);
            let mut talk = EzStateRuntime::new(&scripts);
            if gen_id == 135 {
                let t = ds2_formats::ParamFile::parse(
                    &vfs.read(&format!("param/generatorparam_{DEFAULT_MAP_ID}.param"))
                        .unwrap(),
                )
                .unwrap();
                let row = t.table().row_bytes(t.as_bytes(), gen_id, 44).unwrap();
                // Satisfy the gated placement using its own GeneratorParam operands.
                for i in 0..3 {
                    let j = 16 + 4 * i;
                    let flag = u32::from_le_bytes(row[j..j + 4].try_into().unwrap());
                    match row[13 + i] {
                        7 => talk.world.flags.write(flag, 1),
                        13 => {
                            talk.world.completed.insert(flag);
                        }
                        _ => {}
                    }
                }
            }
            for _ in 0..6 {
                talk.step(dt, pos, Default::default());
            }
            talk.step(
                dt,
                pos,
                ds2_core::ezstate::Input {
                    confirm: true,
                    ..Default::default()
                },
            );
            let d = talk.world.dialogue.as_ref().expect("missing conversation");
            assert_eq!(d.speaker, gen_id);
            let line = d.line_id.expect("missing talk row");
            assert_eq!(d.talk_anim_id, scripts.talk_animations.get(&line).copied());
            if gen_id == 135 {
                assert!(d.talk_anim_id.is_some());
            }
            world_state = talk.world;
        }
        if matches!(gen_id, 100 | 105 | 120 | 135 | 205 | 270) {
            let mut rt = runtime.clone();
            let startup = runtime.playback.as_ref().unwrap().selection.clip;
            let (prefix, looping) = match gen_id {
                100 => ("a77_03_0041_", true),
                105 | 135 => ("a77_04_0040_", false),
                120 => ("a75_01_7111_", false),
                205 => ("a75_01_7101_", false),
                // The placed startup has only damage exits and global pose selectors.
                270 => ("a75_01_7120_", true),
                _ => unreachable!(),
            };
            let d = world_state.dialogue.get_or_insert_default();
            d.speaker = gen_id;
            // The gated speaker uses the opening row from its talk group.
            let first = d.line_id.unwrap_or(77700000);
            let lines: Vec<_> = line_ids.range(first..).copied().take(3).collect();
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[0], first);
            let mut previous = 0.;
            let mut clip = None;
            for line in lines {
                let d = world_state.dialogue.as_mut().unwrap();
                d.line_id = Some(line);
                d.talk_anim_id = scripts.talk_animations.get(&line).copied();
                assert!(rt.sync_conversation(spec.start_up_state_type, gen_id, Some(&world_state)));
                assert!(npc.step(Some(&mut rt), world, dt).animated);
                let p = rt.playback.as_ref().unwrap();
                let name = &rt.network.clips[&p.selection.clip];
                assert!(name.starts_with(prefix), "{gen_id} selected {name}");
                assert_eq!(p.selection.looping, looping);
                assert_eq!(*clip.get_or_insert(p.selection.clip), p.selection.clip);
                assert!(p.elapsed > previous);
                previous = p.elapsed;
            }
            let seconds = rt.playback.as_ref().unwrap().selection.seconds;
            assert!(npc.step(Some(&mut rt), world, seconds + dt).animated);
            assert_eq!(rt.playback.as_ref().unwrap().selection.clip, clip.unwrap());
            world_state.dialogue = None;
            world_state.talk_actions.remove(&gen_id);
            assert!(!rt.sync_conversation(spec.start_up_state_type, gen_id, Some(&world_state)));
            assert_eq!(rt.playback.as_ref().unwrap().selection.clip, startup);
            assert!(npc.step(Some(&mut rt), world, dt).animated);
        }
        let next = npc.step(Some(&mut runtime), world, dt);
        assert!(next.animated && runtime.playback.as_ref().unwrap().elapsed > 0.);
        assert!(!npc.visual.parts.is_empty());
        assert_eq!(pose.palettes.len(), npc.visual.parts.len());
        assert_eq!(pose.attached.len(), npc.visual.items.len());
        assert!(pose.attached.iter().all(|m| m.is_finite()));
        for (part, palette) in npc.visual.parts.iter().zip(pose.palettes) {
            assert!(!part.name.ends_with("_s.flv"));
            assert!(part.mesh.meshes.iter().any(|m| !m.vertices.is_empty()));
            assert!(!palette.is_empty() && palette.iter().all(|m| m.is_finite()));
        }
        match spec.visual {
            NpcVisualSpec::BespokeRig { model_id, .. } => {
                if let Some(previous) = bespoke.insert(model_id, &npc.visual) {
                    assert!(std::sync::Arc::ptr_eq(previous, &npc.visual));
                }
            }
            NpcVisualSpec::HumanoidParts {
                gender,
                face_type,
                npc_status_id,
                hide_face,
                ..
            } => {
                genders.insert(gender);
                humans.insert(npc_status_id);
                if matches!(npc_status_id, 7410 | 7660) {
                    let tint = spec.visual.skin_tint();
                    eprintln!("status {npc_status_id} linear skin factor {tint:?}");
                    assert!(tint.iter().all(|&c| c > 0. && c < 1.));
                    skin_tints.insert(npc_status_id, tint);
                    let mut body = false;
                    let mut scalp = false;
                    let mut baked = false;
                    for part in &parts {
                        for mat in &part.flver.materials {
                            let factor =
                                ds2_render::pipeline::material_skin_tint(mat, part.skin_tint);
                            let stem = mat.diffuse_texture_stem().unwrap_or_default();
                            match stem.as_str() {
                                "bd_1001_m_1_d" => body = true,
                                "fg_2001_a_d" => scalp = true,
                                _ => {
                                    baked |= stem == format!("fc_{npc_status_id}_m_d");
                                    assert_eq!(factor, [1.; 3]);
                                    continue;
                                }
                            }
                            assert!(mat.mtd_path.contains("Human[Skin]"));
                            assert_eq!(factor, tint);
                        }
                    }
                    assert!(body && baked);
                    assert_eq!(scalp, npc_status_id == 7410);
                }
                if !hide_face {
                    let prefix = match face_type {
                        0 => "fc_",
                        1 => "fg_",
                        2 => continue,
                        _ => panic!("unexpected face type"),
                    };
                    assert!(
                        npc.visual.parts.iter().any(|p| p.name.starts_with(prefix)),
                        "missing {prefix} face"
                    );
                }
            }
        }
    }
    assert_ne!(skin_tints[&7410], skin_tints[&7660]);
    assert_eq!(conversations, HashSet::from([100, 105, 120, 135, 205]));
    assert_eq!(smiths, HashSet::from([120, 122]));
    assert!(active > 0);
    assert!(humans.len() >= 4 && genders.contains(&0) && genders.contains(&1));
    assert!(bespoke.len() >= 8);
    assert!(
        combat_actor_ids(&scene, &mut collision)
            .iter()
            .all(|&id| id < NPC_ACTOR_ID_BASE)
    );
}
