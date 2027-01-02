//! Entry point for `ds2-rs` — mounts `DS2_GAME_DIR` + mods and runs the map viewer.

use ds2_app::{
    DS2_GAME_DIR_ENV,
    map_loader::{DevTools, load_map_scene_with_tools},
    mount_vfs_with_mods, parse_cli_args, render_headless_validation, resolve_game_dir,
    viewer::run_with_vfs,
};
use tracing::info;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = parse_cli_args(std::env::args().skip(1))?;
    if cli.show_help {
        println!(
            "ds2-app — Dark Souls II: SotFS clean-room map viewer\n\n\
             USAGE:\n  ds2-app [--map <map_id>] [--headless] [--t-pose]\n\n\
             OPTIONS:\n  --map <map_id>   Map ID to load (default: m10_04_00_00, Majula)\n  \
             --list-clips [substring]  List c0001 clip IDs, names and durations and exit\n  \
             --dump-rig-debug Compare rig and part bind poses and FastRoll midpoint, then exit\n  \
             --headless       Load scene, render one offscreen validation frame, and exit\n  \
             --t-pose         Render player with identity skin matrices (bind-pose check)\n  \
             -h, --help       Print this help message"
        );
        return Ok(());
    }

    let game_root = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV))?;
    if cli.dump_rig_debug || cli.list_clips.is_some() {
        let mut vfs = ds2_vfs::VirtualFileSystem::new();
        vfs.mount_game_dir(&game_root)?;
        vfs.mount_mods_dir(game_root.join("mods"))?;
        if cli.dump_rig_debug {
            return ds2_app::map_loader::dump_rig_debug(&vfs);
        }
        return ds2_app::map_loader::list_player_clips(
            &vfs,
            cli.list_clips.as_deref().unwrap_or_default(),
        );
    }
    let (vfs, _mods) = mount_vfs_with_mods(&game_root)?;
    let tools = DevTools::from_value(std::env::var("DS2_DEV_TOOLS").ok().as_deref());
    let scene = load_map_scene_with_tools(&vfs, &cli.map_id, tools)?;

    if cli.headless {
        let gpu_models = render_headless_validation(&scene, 1280, 720)?;
        info!(map_id = %cli.map_id, gpu_models, "headless validation render complete");
        return Ok(());
    }

    run_with_vfs(scene, cli.t_pose, vfs)
}
