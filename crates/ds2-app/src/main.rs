//! Entry point for `ds2-rs` — reads `DS2_GAME_DIR` and bootstraps engine subsystems.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Context;
use ds2_core::DerivedStats;
use ds2_formats::bhd_bdt::Bhd5Header;
use ds2_mod::ModEngine;
use ds2_render::Renderer;
use ds2_vfs::{VirtualFileSystem, resolve_game_dir_from_os};
use tracing::{debug, info};
use tracing_subscriber::EnvFilter;

/// Environment variable pointing to the user's retail Dark Souls II: SotFS installation.
pub const DS2_GAME_DIR_ENV: &str = ds2_vfs::DS2_GAME_DIR_ENV;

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
    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(game_root)
        .with_context(|| format!("failed to mount {DS2_GAME_DIR_ENV} at '{}'", game_root.display()))?;

    let mods_dir = game_root.join("mods");
    let loaded_mods = vfs
        .mount_mods_dir(&mods_dir)
        .with_context(|| format!("failed to mount mods directory '{}'", mods_dir.display()))?;
    if !loaded_mods.is_empty() {
        vfs.validate_mod_dependencies()
            .context("invalid mod dependency load order")?;
    }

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

    let mods = ModEngine::new().context("failed to initialize Lua/WASM mod engine")?;
    for loaded in &loaded_mods {
        if let Some(manifest) = &loaded.manifest {
            mods.run_manifest_entry_point(&vfs, manifest)
                .with_context(|| format!("failed to run entry point for mod '{}'", manifest.name))?;
        }
    }
    let default_stats = DerivedStats::from_attributes(&ds2_core::Attributes::default());
    let renderer = Renderer::new_headless(true).context("failed to initialize wgpu renderer")?;

    info!(
        game_root = %game_root.display(),
        vfs_layers = vfs.layer_count(),
        loaded_mods = loaded_mods.len(),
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

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let game_root = resolve_game_dir(std::env::var_os(DS2_GAME_DIR_ENV))?;
    let summary = bootstrap_engine(&game_root)?;

    info!(
        archives = ?summary.detected_retail_archives,
        adapter_backend = %summary.render_backend,
        "ready"
    );
    Ok(())
}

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
