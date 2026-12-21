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
