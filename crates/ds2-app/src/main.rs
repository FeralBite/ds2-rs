//! Entry point for `ds2-rs` — reads `DS2_GAME_DIR` and bootstraps engine subsystems.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use ds2_core::DerivedStats;
use ds2_formats::bhd_bdt::Bhd5Header;
use ds2_mod::ModEngine;
use ds2_render::Renderer;
use ds2_vfs::{DirectorySource, VirtualFileSystem};
use tracing::{debug, info};
use tracing_subscriber::EnvFilter;

/// Environment variable pointing to the user's retail Dark Souls II: SotFS installation.
pub const DS2_GAME_DIR_ENV: &str = "DS2_GAME_DIR";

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
    let raw = env_val.filter(|v| !v.is_empty()).with_context(|| {
        format!(
            "{DS2_GAME_DIR_ENV} is not set; set {DS2_GAME_DIR_ENV} to your Dark Souls II: Scholar of the First Sin installation directory"
        )
    })?;

    let candidate = PathBuf::from(&raw);
    if !candidate.exists() {
        bail!(
            "{DS2_GAME_DIR_ENV} points to '{}' which does not exist",
            candidate.display()
        );
    }
    if !candidate.is_dir() {
        bail!(
            "{DS2_GAME_DIR_ENV} points to '{}' which is not a directory",
            candidate.display()
        );
    }

    let steam_game_subdir = candidate.join("Game");
    if steam_game_subdir.is_dir() {
        Ok(steam_game_subdir)
    } else {
        Ok(candidate)
    }
}

/// Mounts base/mod VFS layers, probes archive markers, and initializes mod/render/core subsystems.
pub fn bootstrap_engine(game_root: &Path) -> anyhow::Result<EngineSummary> {
    let mut vfs = VirtualFileSystem::new();
    vfs.mount(0, DirectorySource::new("retail-game", game_root));

    let mods_dir = game_root.join("mods");
    if mods_dir.is_dir() {
        let mut mod_entries: Vec<PathBuf> = fs::read_dir(&mods_dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        mod_entries.sort();
        for (idx, mod_path) in mod_entries.into_iter().enumerate() {
            let name = mod_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("mod-{idx}"));
            vfs.mount(100 + idx as i32, DirectorySource::new(name, mod_path));
        }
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

    let _mods = ModEngine::new().context("failed to initialize Lua/WASM mod engine")?;
    let default_stats = DerivedStats::from_attributes(&ds2_core::Attributes::default());
    let renderer = Renderer::new_headless(true).context("failed to initialize wgpu renderer")?;

    info!(
        game_root = %game_root.display(),
        vfs_layers = vfs.layer_count(),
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
