//! Local retail integration test loading Majula (`m10_04_00_00`) from `DS2_GAME_DIR`.
//!
//! Marked `#[ignore]` so GitHub Actions CI passes without copyrighted retail assets.

use ds2_app::{
    DEFAULT_MAP_ID, load_map_scene, mount_vfs_with_mods, render_headless_validation,
    resolve_game_dir,
};
use ds2_vfs::DS2_GAME_DIR_ENV;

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
