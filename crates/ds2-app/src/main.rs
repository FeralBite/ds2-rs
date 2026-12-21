//! Entry point for `ds2-rs` — mounts `DS2_GAME_DIR` + mods and runs the map viewer.

use ds2_app::{
    DS2_GAME_DIR_ENV, load_map_scene, mount_vfs_with_mods, parse_cli_args,
    render_headless_validation, resolve_game_dir, run_windowed_viewer_with_options,
};
use tracing::info;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    let cli = parse_cli_args(std::env::args().skip(1))?;
    if !cli.dump_rig_debug {
        tracing_subscriber::fmt()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .init();
    }
    if cli.show_help {
        println!(
            "ds2-app — Dark Souls II: SotFS clean-room map viewer\n\n\
             USAGE:\n  ds2-app [--map <map_id>] [--headless] [--t-pose] [--dump-rig-debug]\n\n\
             OPTIONS:\n  --map <map_id>   Map ID to load (default: m10_04_00_00, Majula)\n  \
             --headless       Load scene, render one offscreen validation frame, and exit\n  \
             --t-pose         Render player with identity skin matrices (bind-pose check)\n  \
             --dump-rig-debug Compare rig and armor bind poses and mid-roll transforms, then exit\n  \
             -h, --help       Print this help message"
        );
        return Ok(());
    }

    let game_root = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV))?;
    let (vfs, _mods) = mount_vfs_with_mods(&game_root)?;
    if cli.dump_rig_debug {
        return dump_rig_debug(&ds2_app::load_player_assets(&vfs)?);
    }
    let scene = load_map_scene(&vfs, &cli.map_id)?;

    if cli.headless {
        let gpu_models = render_headless_validation(&scene, 1280, 720)?;
        info!(map_id = %cli.map_id, gpu_models, "headless validation render complete");
        return Ok(());
    }

    run_windowed_viewer_with_options(scene, cli.t_pose)
}

fn dump_rig_debug(assets: &ds2_app::LoadedPlayerAssets) -> anyhow::Result<()> {
    use anyhow::Context;
    let rig = assets
        .rig
        .as_ref()
        .context("missing c0001.nmb AnimRigDef")?;
    let name = assets
        .resolved_clips
        .fast_roll
        .as_deref()
        .context("missing FastRoll")?;
    let clip = assets.clips.get(name).context("missing FastRoll clip")?;
    let time = clip.duration * 0.5;
    let bind = rig.world_pose(&rig.bind_pose);
    let pose = assets.sample_pose(Some(name), time, false);
    let anim = rig.world_pose(&pose);
    let (_, palettes, _) = assets.evaluate_rig_pose(&pose);
    println!(
        "c0001.nmb ({} bones, bind {}) FastRoll {name} @ {time:.3}s",
        bind.len(),
        if assets.reconstructed_bind {
            "reconstructed from master"
        } else {
            "NMB"
        }
    );
    println!("Model space in meters, quaternion xyzw");
    for (part_name, bones) in [
        ("lg_1100_m", &["L_Thigh", "L_Calf", "L_Foot"][..]),
        ("am_1100_m", &["L_UpperArm", "L_Forearm"][..]),
    ] {
        let ((_, part), palette) = assets
            .parts
            .iter()
            .zip(&palettes)
            .find(|((path, _), _)| path.to_ascii_lowercase().contains(part_name))
            .with_context(|| format!("missing {part_name}.flv"))?;
        let reference = part.compute_bind_pose_matrices();
        println!("{part_name}.flv ({} bones)", reference.len());
        for &bone in bones {
            let r = rig
                .bone_names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(bone));
            let f = part
                .bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case(bone));
            let (Some(r), Some(f)) = (r, f) else {
                println!("  {bone}: unmatched rig={r:?} part={f:?}");
                continue;
            };
            let (_, q, p) = anim[r].to_scale_rotation_translation();
            let (_, fq, fp) = (palette[f] * reference[f]).to_scale_rotation_translation();
            println!(
                "  {bone} bind rig={:.4} part={:.4}",
                bind[r].w_axis.truncate(),
                reference[f].w_axis.truncate()
            );
            println!("    roll rig={p:.4} q={q:.4} part={fp:.4} q={fq:.4}");
        }
    }
    Ok(())
}
