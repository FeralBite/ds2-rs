//! Library modules for `ds2-app`: CLI parsing, VFS map loader, free-cam controller, and viewer.

pub mod camera;
pub mod map_loader;
pub mod pose;
pub mod viewer;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Context;
use ds2_core::DerivedStats;
use ds2_formats::bhd_bdt::Bhd5Header;
use ds2_render::{GpuScene, Renderer, create_depth_target};
use ds2_vfs::resolve_game_dir_from_os;
use tracing::{debug, info};

pub use camera::{CameraInputState, CameraMode, FreeCamera, ThirdPersonCamera};
pub use map_loader::{
    CLIP_ID_BACKSTEP, CLIP_ID_FAST_ROLL, CLIP_ID_FAT_ROLL, CLIP_ID_IDLE, CLIP_ID_JOG,
    CLIP_ID_SPRINT, CLIP_ID_WALK, LoadedMapModel, LoadedMapScene, LoadedPlayerAssets,
    ResolvedPlayerClips, load_map_scene, load_player_assets, mount_vfs_with_mods,
};
pub use viewer::{run_windowed_viewer, run_windowed_viewer_with_options};

/// Environment variable pointing to the user's retail Dark Souls II: SotFS installation.
pub const DS2_GAME_DIR_ENV: &str = ds2_vfs::DS2_GAME_DIR_ENV;

/// Default map loaded when `--map` is omitted (Majula).
pub const DEFAULT_MAP_ID: &str = "m10_04_00_00";

/// Parsed command-line options for `ds2-app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    pub map_id: String,
    pub headless: bool,
    pub t_pose: bool,
    pub dump_rig_debug: bool,
    pub list_clips: Option<String>,
    pub show_help: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            map_id: DEFAULT_MAP_ID.to_owned(),
            headless: false,
            t_pose: false,
            dump_rig_debug: false,
            list_clips: None,
            show_help: false,
        }
    }
}

/// Parses `--dump-rig-debug`, `--list-clips [substring]`, `--map <map_id>`, `--map=<map_id>`, `--headless`, `--t-pose`, and `--help`/`-h`.
pub fn parse_cli_args<I, S>(args: I) -> anyhow::Result<CliArgs>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        let s = arg.as_ref();
        if s == "--help" || s == "-h" {
            parsed.show_help = true;
        } else if s == "--headless" {
            parsed.headless = true;
        } else if s == "--t-pose" {
            parsed.t_pose = true;
        } else if s == "--dump-rig-debug" {
            parsed.dump_rig_debug = true;
        } else if s == "--list-clips" {
            parsed.list_clips = Some(
                iter.next_if(|v| !v.as_ref().starts_with('-'))
                    .map(|v| v.as_ref().to_owned())
                    .unwrap_or_default(),
            );
        } else if s == "--map" {
            let val = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("--map requires a map id (e.g. m10_04_00_00)"))?;
            let trimmed = val.as_ref().trim();
            if trimmed.is_empty() {
                anyhow::bail!("--map value must not be empty");
            }
            parsed.map_id = trimmed.to_owned();
        } else if let Some(val) = s.strip_prefix("--map=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                anyhow::bail!("--map= value must not be empty");
            }
            parsed.map_id = trimmed.to_owned();
        } else {
            anyhow::bail!("unrecognized argument '{s}' (try --help)");
        }
    }
    Ok(parsed)
}

/// Summary of initialized engine subsystems returned by [`bootstrap_engine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSummary {
    pub game_root: PathBuf,
    pub vfs_layers: usize,
    pub detected_retail_archives: Vec<String>,
    pub render_backend: String,
}

/// Resolves and validates the `DS2_GAME_DIR` path without mutating process environment state.
///
/// Accepts either the Steam root (`.../Dark Souls II Scholar of the First Sin`) containing a
/// `Game/` subdirectory, or the `Game/` directory directly.
pub fn resolve_game_dir(env_val: Option<OsString>) -> anyhow::Result<PathBuf> {
    Ok(resolve_game_dir_from_os(env_val)?)
}

/// Mounts base/mod VFS layers, probes archive markers, and initializes mod/render/core subsystems.
pub fn bootstrap_engine(game_root: &Path) -> anyhow::Result<EngineSummary> {
    let (vfs, _mods) = mount_vfs_with_mods(game_root)?;

    let known_archives = [
        "GameDataEbl.bhd",
        "GameDataEbl.bdt",
        "DataEbl.bhd",
        "DataEbl.bdt",
    ];
    let mut detected_retail_archives = Vec::new();
    for archive in known_archives {
        if vfs.resolve_layer(archive).is_ok() {
            if archive.ends_with(".bhd")
                && let Ok(bytes) = vfs.read(archive)
            {
                let status = Bhd5Header::parse(&bytes);
                debug!(archive, ?status, "probed BHD5 header");
            }
            detected_retail_archives.push(archive.to_owned());
        }
    }

    let default_stats = DerivedStats::from_attributes(&ds2_core::Attributes::default());
    let renderer = Renderer::new_headless(true).context("failed to initialize wgpu renderer")?;

    info!(
        game_root = %game_root.display(),
        vfs_layers = vfs.layer_count(),
        loaded_mods = vfs.loaded_mods().len(),
        agility = default_stats.agility,
        render_backend = %renderer.backend_info().backend,
        "ds2-rs bootstrap complete"
    );

    Ok(EngineSummary {
        game_root: game_root.to_path_buf(),
        vfs_layers: vfs.layer_count(),
        detected_retail_archives,
        render_backend: renderer.backend_info().backend.clone(),
    })
}

/// Uploads `scene` to a headless `wgpu` renderer and submits one offscreen validation frame.
pub fn render_headless_validation(
    scene: &LoadedMapScene,
    width: u32,
    height: u32,
) -> anyhow::Result<usize> {
    let renderer =
        Renderer::new_headless(true).context("failed to initialize headless renderer")?;
    let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let inputs = scene.as_scene_inputs();
    let gpu_scene = GpuScene::upload(&renderer, color_format, &scene.textures, &inputs)?;

    let w = width.max(1);
    let h = height.max(1);
    let cam = FreeCamera::majula_spawn().uniform(w as f32 / h as f32);
    render_headless_frame(&renderer, &gpu_scene, &cam, w, h);
    Ok(gpu_scene.model_count())
}

fn render_headless_frame(
    renderer: &Renderer,
    gpu_scene: &GpuScene,
    cam: &ds2_render::CameraUniform,
    w: u32,
    h: u32,
) {
    let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let color_tex = renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("ds2-headless-color"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let (_depth_tex, depth_view) = create_depth_target(renderer.device(), w, h);

    gpu_scene.render_to_views(renderer, &color_view, &depth_view, cam);
}

#[cfg(test)]
#[path = "../../ds2-core/tests/support/loadout.rs"]
mod test_loadout;

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ds2_app_{label}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn list_clips_accepts_optional_filter_and_leaves_flags_alone() {
        assert!(parse_cli_args(["--dump-rig-debug"]).unwrap().dump_rig_debug);
        let all = parse_cli_args(["--list-clips", "--headless"]).unwrap();
        assert!(all.headless);
        assert_eq!(all.list_clips.as_deref(), Some(""));
        assert_eq!(
            parse_cli_args(["--list-clips", "Atk"])
                .unwrap()
                .list_clips
                .as_deref(),
            Some("Atk")
        );
    }

    #[test]
    fn parses_map_cli_flags() {
        let def = parse_cli_args::<[&str; 0], &str>([]).unwrap();
        assert_eq!(def.map_id, "m10_04_00_00");
        assert!(!def.headless);

        let custom = parse_cli_args(["--map", "m10_02_00_00", "--headless", "--t-pose"]).unwrap();
        assert_eq!(custom.map_id, "m10_02_00_00");
        assert!(custom.headless);
        assert!(custom.t_pose);

        let eq = parse_cli_args(["--map=m20_10_00_00"]).unwrap();
        assert_eq!(eq.map_id, "m20_10_00_00");
    }

    #[test]
    fn errors_when_ds2_game_dir_missing() {
        let err = resolve_game_dir(None).unwrap_err();
        assert!(err.to_string().contains(DS2_GAME_DIR_ENV));

        let empty = resolve_game_dir(Some(OsString::from(""))).unwrap_err();
        assert!(empty.to_string().contains(DS2_GAME_DIR_ENV));
    }

    #[test]
    fn resolves_steam_game_subdirectory_when_present() {
        let root = unique_temp_dir("steam_layout");
        let game_sub = root.join("Game");
        fs::create_dir_all(&game_sub).unwrap();

        let resolved = resolve_game_dir(Some(root.as_os_str().to_owned())).unwrap();
        assert_eq!(resolved, game_sub);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bootstrap_engine_initializes_subsystems_in_temp_dir() {
        let root = unique_temp_dir("bootstrap");
        let mod_dir = root.join("mods").join("001-patch");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::write(root.join("GameDataEbl.bdt"), b"BDF4").unwrap();

        let summary = bootstrap_engine(&root).unwrap();
        assert_eq!(summary.vfs_layers, 2);
        assert_eq!(
            summary.detected_retail_archives,
            vec!["GameDataEbl.bdt".to_owned()]
        );

        let _ = fs::remove_dir_all(&root);
    }
}
