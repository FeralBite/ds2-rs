//! Virtual file system and priority-layered mod override loader for `ds2-rs`.

pub mod archive;
pub mod manifest;
mod toml_lite;

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, warn};

pub use archive::{
    Bhd5ArchiveEntry, Bhd5ArchiveHeader, Bhd5ArchiveIndex, BhdBdtSource, bhd5_hash_path,
    encode_bhd_bdt_archive,
};
pub use manifest::{LoadOrder, LoadedMod, ModDependency, ModManifest};

/// Environment variable pointing to the user's retail Dark Souls II: SotFS directory.
pub const DS2_GAME_DIR_ENV: &str = "DS2_GAME_DIR";

/// Mount priority for Layer 2 retail `BHD5`/`BDT` archives (`GameDataEbl.bhd`/`.bdt`).
pub const BASE_ARCHIVE_PRIORITY: i32 = 0;

/// Mount priority for Layer 2 unpacked loose files inside `DS2_GAME_DIR`.
pub const BASE_DIR_PRIORITY: i32 = 10;

/// Starting mount priority for Layer 1 `mods/<mod_name>/` override folders.
pub const MOD_BASE_PRIORITY: i32 = 100;

/// Known retail SotFS archive pairs checked inside `DS2_GAME_DIR`.
pub const KNOWN_RETAIL_ARCHIVES: &[(&str, &str)] = &[
    ("GameDataEbl.bhd", "GameDataEbl.bdt"),
    ("DataEbl.bhd", "DataEbl.bdt"),
    ("HqChrEbl.bhd", "HqChrEbl.bdt"),
    ("HqMapEbl.bhd", "HqMapEbl.bdt"),
    ("HqObjEbl.bhd", "HqObjEbl.bdt"),
];

/// Errors returned by virtual file system operations.
#[derive(Debug, Error)]
pub enum VfsError {
    /// The supplied virtual path was empty or contained invalid traversal segments.
    #[error("invalid virtual path '{0}'")]
    InvalidPath(String),

    /// No mounted layer contained the requested asset.
    #[error("asset not found in any mounted VFS layer: '{0}'")]
    NotFound(String),

    /// `DS2_GAME_DIR` environment variable was unset or empty.
    #[error("{DS2_GAME_DIR_ENV} is not set; set {DS2_GAME_DIR_ENV} to your Dark Souls II: Scholar of the First Sin directory")]
    GameDirNotConfigured,

    /// `DS2_GAME_DIR` does not point to an existing directory.
    #[error("{DS2_GAME_DIR_ENV} points to '{}' which is not an existing directory", .0.display())]
    InvalidGameDir(PathBuf),

    /// Encountered an encrypted retail `BHD5`/`BDT` payload without decryption keys.
    #[error("encrypted archive detected at '{path}'; supply decrypted archives or key provider")]
    EncryptedArchive { path: String },

    /// Encountered a corrupt or unsupported `BHD5`/`BDT` archive structure.
    #[error("malformed archive '{path}': {detail}")]
    MalformedArchive { path: String, detail: String },

    /// Failed to parse a `mod.toml` manifest file.
    #[error("invalid mod manifest '{path}': {detail}")]
    ManifestParse { path: String, detail: String },

    /// Failed to parse `mods/load_order.toml`.
    #[error("invalid load order '{path}': {detail}")]
    LoadOrderParse { path: String, detail: String },

    /// A mod folder name in `load_order.toml` was empty or contained path traversal characters.
    #[error("invalid mod folder name '{0}' in load_order.toml")]
    InvalidModName(String),

    /// A mod listed in `mods/load_order.toml` was not found on disk.
    #[error("mod '{name}' listed in load_order.toml was not found at '{}'", path.display())]
    ModNotFound { name: String, path: PathBuf },

    /// A mod's declared dependency was missing or loaded after the dependent mod.
    #[error("mod '{mod_name}' requires dependency '{dependency}' to be loaded before it")]
    MissingDependency {
        mod_name: String,
        dependency: String,
    },

    /// Underlying filesystem I/O failure.
    #[error("I/O failure while reading '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Resolves and validates `DS2_GAME_DIR` from an optional environment value.
///
/// Accepts either the Steam parent directory (`.../Dark Souls II Scholar of the First Sin`)
/// containing a `Game/` subdirectory, or the `Game/` directory directly.
pub fn resolve_game_dir_from_os(env_val: Option<OsString>) -> Result<PathBuf, VfsError> {
    let raw = env_val
        .filter(|v| !v.is_empty())
        .ok_or(VfsError::GameDirNotConfigured)?;
    let candidate = PathBuf::from(&raw);
    if !candidate.is_dir() {
        return Err(VfsError::InvalidGameDir(candidate));
    }

    let steam_game_subdir = candidate.join("Game");
    if steam_game_subdir.is_dir() {
        Ok(steam_game_subdir)
    } else {
        Ok(candidate)
    }
}

/// Reads `DS2_GAME_DIR` from the process environment and resolves the game data root.
pub fn resolve_game_dir_from_env() -> Result<PathBuf, VfsError> {
    resolve_game_dir_from_os(std::env::var_os(DS2_GAME_DIR_ENV))
}

/// Normalized, case-insensitive virtual asset path using forward slashes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VfsPath(String);

impl VfsPath {
    /// Normalizes a raw DS2-style asset path (`\` -> `/`, trims leading `/`, ASCII-lowercased).
    ///
    /// Rejects empty paths and `.` / `..` traversal components.
    pub fn parse(raw: &str) -> Result<Self, VfsError> {
        let replaced = raw.trim().replace('\\', "/");
        let trimmed = replaced.trim_matches('/');
        if trimmed.is_empty() {
            return Err(VfsError::InvalidPath(raw.to_owned()));
        }

        let mut parts = Vec::new();
        for segment in trimmed.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                return Err(VfsError::InvalidPath(raw.to_owned()));
            }
            parts.push(segment.to_ascii_lowercase());
        }

        Ok(Self(parts.join("/")))
    }

    /// Returns the normalized string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VfsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Backing provider for a mounted VFS layer (loose game directory, mod folder, or archive).
pub trait AssetSource: Send + Sync {
    /// Human-readable layer name for diagnostics and override resolution logs.
    fn name(&self) -> &str;

    /// Returns `true` if the asset exists in this source.
    fn exists(&self, path: &VfsPath) -> bool;

    /// Reads the raw bytes of the asset from this source.
    fn read_bytes(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError>;
}

/// Loose-file directory source backed by the host filesystem.
#[derive(Debug, Clone)]
pub struct DirectorySource {
    name: String,
    root: PathBuf,
}

impl DirectorySource {
    /// Creates a new directory asset source rooted at `root`.
    pub fn new(name: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            root: root.into(),
        }
    }

    /// Resolves a normalized [`VfsPath`] to a host [`PathBuf`].
    pub fn resolve_host_path(&self, path: &VfsPath) -> PathBuf {
        let mut full = self.root.clone();
        for segment in path.as_str().split('/') {
            full.push(segment);
        }
        full
    }

    /// Returns the host root path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Case-insensitive fallback lookup on case-sensitive filesystems (e.g., Linux).
    fn find_host_path(&self, path: &VfsPath) -> Option<PathBuf> {
        let direct = self.resolve_host_path(path);
        if direct.is_file() {
            return Some(direct);
        }

        let mut current = self.root.clone();
        for segment in path.as_str().split('/') {
            let candidate = current.join(segment);
            if candidate.exists() {
                current = candidate;
                continue;
            }
            let entries = fs::read_dir(&current).ok()?;
            let mut matched = None;
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                if file_name.to_string_lossy().to_ascii_lowercase() == segment {
                    matched = Some(entry.path());
                    break;
                }
            }
            current = matched?;
        }

        if current.is_file() {
            Some(current)
        } else {
            None
        }
    }
}

impl AssetSource for DirectorySource {
    fn name(&self) -> &str {
        &self.name
    }

    fn exists(&self, path: &VfsPath) -> bool {
        self.find_host_path(path).is_some()
    }

    fn read_bytes(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError> {
        let host_path = self
            .find_host_path(path)
            .ok_or_else(|| VfsError::NotFound(path.to_string()))?;
        fs::read(&host_path).map_err(|source| VfsError::Io {
            path: host_path.display().to_string(),
            source,
        })
    }
}

/// In-memory asset source useful for tests, virtual patches, and embedded defaults.
#[derive(Debug, Clone)]
pub struct MemorySource {
    name: String,
    files: HashMap<VfsPath, Vec<u8>>,
}

impl MemorySource {
    /// Creates an empty named in-memory source.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            files: HashMap::new(),
        }
    }

    /// Inserts or replaces an asset entry inside this in-memory source.
    pub fn insert(&mut self, raw_path: &str, bytes: impl Into<Vec<u8>>) -> Result<(), VfsError> {
        let key = VfsPath::parse(raw_path)?;
        self.files.insert(key, bytes.into());
        Ok(())
    }
}

impl AssetSource for MemorySource {
    fn name(&self) -> &str {
        &self.name
    }

    fn exists(&self, path: &VfsPath) -> bool {
        self.files.contains_key(path)
    }

    fn read_bytes(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| VfsError::NotFound(path.to_string()))
    }
}

/// Diagnostics returned when mounting `DS2_GAME_DIR` as the base VFS layer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseMountReport {
    pub mounted_archives: Vec<String>,
    pub skipped_encrypted_archives: Vec<String>,
}

/// A mounted layer entry in the [`VirtualFileSystem`].
pub struct MountLayer {
    /// Higher priority layers shadow lower priority layers.
    pub priority: i32,
    mount_order: u64,
    source: Box<dyn AssetSource>,
}

/// Priority-ordered virtual file system supporting base retail data plus mod overrides.
#[derive(Default)]
pub struct VirtualFileSystem {
    layers: Vec<MountLayer>,
    next_order: u64,
    loaded_mods: Vec<LoadedMod>,
}

impl VirtualFileSystem {
    /// Creates an empty [`VirtualFileSystem`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a priority-ordered [`VirtualFileSystem`] from `game_dir` (Layer 2) and an optional
    /// `mods_dir` (Layer 1).
    pub fn from_roots(
        game_dir: impl AsRef<Path>,
        mods_dir: Option<&Path>,
    ) -> Result<Self, VfsError> {
        let mut vfs = Self::new();
        vfs.mount_game_dir(game_dir)?;
        if let Some(mods) = mods_dir {
            vfs.mount_mods_dir(mods)?;
        }
        Ok(vfs)
    }

    /// Resolves `DS2_GAME_DIR` from the environment and mounts base + optional `mods_dir` layers.
    pub fn from_env(mods_dir: Option<&Path>) -> Result<Self, VfsError> {
        let game_dir = resolve_game_dir_from_env()?;
        Self::from_roots(game_dir, mods_dir)
    }

    /// Mounts a source at `priority`. Higher priority wins; equal priority prefers newer mounts.
    pub fn mount(&mut self, priority: i32, source: impl AssetSource + 'static) {
        let mount_order = self.next_order;
        self.next_order += 1;
        debug!(layer = source.name(), priority, "mounting VFS layer");
        self.layers.push(MountLayer {
            priority,
            mount_order,
            source: Box::new(source),
        });
        self.layers.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.mount_order.cmp(&a.mount_order))
        });
    }

    /// Mounts Layer 2 (Base) from `DS2_GAME_DIR`:
    /// - Any unencrypted/decrypted `GameDataEbl.bhd`/`.bdt` (and sibling `*Ebl` archives) at
    ///   [`BASE_ARCHIVE_PRIORITY`].
    /// - Unpacked loose files in `game_dir` at [`BASE_DIR_PRIORITY`].
    pub fn mount_game_dir(&mut self, game_dir: impl AsRef<Path>) -> Result<BaseMountReport, VfsError> {
        let game_dir = game_dir.as_ref();
        if !game_dir.is_dir() {
            return Err(VfsError::InvalidGameDir(game_dir.to_path_buf()));
        }

        let mut report = BaseMountReport::default();

        for &(bhd_name, bdt_name) in KNOWN_RETAIL_ARCHIVES {
            let Some(bhd_path) = find_child_case_insensitive(game_dir, bhd_name) else {
                continue;
            };
            let Some(bdt_path) = find_child_case_insensitive(game_dir, bdt_name) else {
                continue;
            };
            if !bhd_path.is_file() || !bdt_path.is_file() {
                continue;
            }

            let layer_name = bhd_name.strip_suffix(".bhd").unwrap_or(bhd_name);
            match BhdBdtSource::open(layer_name, &bhd_path, &bdt_path) {
                Ok(archive_source) => {
                    self.mount(BASE_ARCHIVE_PRIORITY, archive_source);
                    report.mounted_archives.push(bhd_name.to_owned());
                }
                Err(VfsError::EncryptedArchive { path }) => {
                    warn!(
                        archive = %path,
                        "skipping encrypted retail archive (supply decrypted BHD5 or key provider)"
                    );
                    report.skipped_encrypted_archives.push(bhd_name.to_owned());
                }
                Err(err) => return Err(err),
            }
        }

        self.mount(
            BASE_DIR_PRIORITY,
            DirectorySource::new("ds2-game-dir", game_dir),
        );

        Ok(report)
    }

    /// Mounts Layer 1 (Highest) `mods/<mod_name>/` folders ordered by `mods/load_order.toml`.
    ///
    /// When `mods/load_order.toml` exists, only the listed mods are mounted in exact order
    /// (`MOD_BASE_PRIORITY + idx`, so later entries override earlier entries). When `load_order.toml`
    /// does not exist, immediate subdirectories of `mods_dir` are mounted in sorted order.
    pub fn mount_mods_dir(&mut self, mods_dir: impl AsRef<Path>) -> Result<Vec<LoadedMod>, VfsError> {
        let mods_dir = mods_dir.as_ref();
        if !mods_dir.exists() {
            return Ok(Vec::new());
        }
        if !mods_dir.is_dir() {
            return Err(VfsError::Io {
                path: mods_dir.display().to_string(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "mods path is not a directory",
                ),
            });
        }

        let load_order_path = mods_dir.join("load_order.toml");
        let mod_names = if load_order_path.is_file() {
            LoadOrder::from_file(&load_order_path)?.mods
        } else {
            let mut entries: Vec<String> = fs::read_dir(mods_dir)
                .map_err(|source| VfsError::Io {
                    path: mods_dir.display().to_string(),
                    source,
                })?
                .filter_map(Result::ok)
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            entries.sort();
            entries
        };

        let mut mounted_now = Vec::with_capacity(mod_names.len());
        for (idx, folder_name) in mod_names.into_iter().enumerate() {
            manifest::validate_mod_folder_name(&folder_name)?;
            let mod_root = mods_dir.join(&folder_name);
            if !mod_root.is_dir() {
                return Err(VfsError::ModNotFound {
                    name: folder_name,
                    path: mod_root,
                });
            }

            let manifest_path = mod_root.join("mod.toml");
            let mod_manifest = if manifest_path.is_file() {
                Some(ModManifest::from_file(&manifest_path)?)
            } else {
                None
            };

            let priority = MOD_BASE_PRIORITY + idx as i32;
            let layer_name = mod_manifest
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| folder_name.clone());
            self.mount(priority, DirectorySource::new(layer_name, &mod_root));

            let info = LoadedMod {
                folder_name,
                root: mod_root,
                priority,
                manifest: mod_manifest,
            };
            self.loaded_mods.push(info.clone());
            mounted_now.push(info);
        }

        Ok(mounted_now)
    }

    /// Returns metadata for all mods mounted via [`Self::mount_mods_dir`] in load order.
    pub fn loaded_mods(&self) -> &[LoadedMod] {
        &self.loaded_mods
    }

    /// Verifies that every loaded mod's declared dependencies were loaded before it.
    pub fn validate_mod_dependencies(&self) -> Result<(), VfsError> {
        let mut seen = HashSet::new();
        for loaded in &self.loaded_mods {
            if let Some(mod_manifest) = &loaded.manifest {
                for dep in &mod_manifest.dependencies {
                    if !seen.contains(dep.name.as_str()) {
                        return Err(VfsError::MissingDependency {
                            mod_name: mod_manifest.name.clone(),
                            dependency: dep.name.clone(),
                        });
                    }
                }
                seen.insert(mod_manifest.name.as_str());
            }
            seen.insert(loaded.folder_name.as_str());
        }
        Ok(())
    }

    /// Returns the number of mounted layers.
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// Returns the name of the highest-priority layer that contains `raw_path`.
    pub fn resolve_layer(&self, raw_path: &str) -> Result<&str, VfsError> {
        let path = VfsPath::parse(raw_path)?;
        for layer in &self.layers {
            if layer.source.exists(&path) {
                return Ok(layer.source.name());
            }
        }
        Err(VfsError::NotFound(path.to_string()))
    }

    /// Reads an asset from the highest-priority mounted layer that provides it.
    pub fn read(&self, raw_path: &str) -> Result<Vec<u8>, VfsError> {
        let path = VfsPath::parse(raw_path)?;
        for layer in &self.layers {
            if layer.source.exists(&path) {
                return layer.source.read_bytes(&path);
            }
        }
        Err(VfsError::NotFound(path.to_string()))
    }
}

fn find_child_case_insensitive(dir: &Path, expected_name: &str) -> Option<PathBuf> {
    let direct = dir.join(expected_name);
    if direct.exists() {
        return Some(direct);
    }
    let expected_lower = expected_name.to_ascii_lowercase();
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().to_ascii_lowercase() == expected_lower {
            return Some(entry.path());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ds2_vfs_test_{label}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            let mut entries: Vec<PathBuf> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(base, &path, out);
                } else {
                    let rel = path
                        .strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }

        let mut map = BTreeMap::new();
        walk(root, root, &mut map);
        map
    }

    #[test]
    fn normalizes_paths_and_rejects_traversal() {
        let p = VfsPath::parse(r"\Param\Regulation.bnd").expect("valid path");
        assert_eq!(p.as_str(), "param/regulation.bnd");

        assert!(matches!(VfsPath::parse(""), Err(VfsError::InvalidPath(_))));
        assert!(matches!(
            VfsPath::parse("../secret.bin"),
            Err(VfsError::InvalidPath(_))
        ));
        assert!(matches!(
            VfsPath::parse("param/../../etc/passwd"),
            Err(VfsError::InvalidPath(_))
        ));
    }

    #[test]
    fn mod_layer_overrides_base_layer_by_priority() {
        let mut base = MemorySource::new("retail-base");
        base.insert("param/gameparam.param", b"base-param".to_vec())
            .unwrap();
        base.insert("msg/english/item.fmg", b"base-msg".to_vec())
            .unwrap();

        let mut mod_a = MemorySource::new("mod-overhaul");
        mod_a
            .insert(r"PARAM\GameParam.param", b"mod-a-param".to_vec())
            .unwrap();

        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, base);
        vfs.mount(100, mod_a);

        assert_eq!(
            vfs.resolve_layer("param/gameparam.param").unwrap(),
            "mod-overhaul"
        );
        assert_eq!(
            vfs.read("param/gameparam.param").unwrap(),
            b"mod-a-param"
        );
        assert_eq!(
            vfs.resolve_layer("msg/english/item.fmg").unwrap(),
            "retail-base"
        );
        assert_eq!(vfs.read("msg/english/item.fmg").unwrap(), b"base-msg");
    }

    #[test]
    fn equal_priority_prefers_newer_mount() {
        let mut first = MemorySource::new("mod-1");
        first.insert("chr/c0001.bnd", b"v1".to_vec()).unwrap();

        let mut second = MemorySource::new("mod-2");
        second.insert("chr/c0001.bnd", b"v2".to_vec()).unwrap();

        let mut vfs = VirtualFileSystem::new();
        vfs.mount(50, first);
        vfs.mount(50, second);

        assert_eq!(vfs.resolve_layer("chr/c0001.bnd").unwrap(), "mod-2");
        assert_eq!(vfs.read("chr/c0001.bnd").unwrap(), b"v2");
    }

    #[test]
    fn directory_source_resolves_case_insensitively() {
        let temp_dir = unique_temp_dir("case_dir");
        let sub = temp_dir.join("Param");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Test.txt"), b"hello-ds2").unwrap();

        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, DirectorySource::new("dir", &temp_dir));

        let bytes = vfs.read("param/test.txt").unwrap();
        assert_eq!(bytes, b"hello-ds2");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn mock_mod_overrides_unpacked_base_file_without_modifying_ds2_game_dir() {
        let root = unique_temp_dir("unpacked_override");
        let game_dir = root.join("ds2_game_dir");
        let mods_dir = root.join("mods");

        fs::create_dir_all(game_dir.join("param")).unwrap();
        fs::create_dir_all(game_dir.join("msg").join("english")).unwrap();
        fs::write(game_dir.join("param").join("gameparam.param"), b"base-gameparam").unwrap();
        fs::write(
            game_dir.join("msg").join("english").join("item.fmg"),
            b"base-item-fmg",
        )
        .unwrap();

        let mod_dir = mods_dir.join("scholar-overhaul");
        fs::create_dir_all(mod_dir.join("param")).unwrap();
        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"scholar-overhaul\"]\n",
        )
        .unwrap();
        fs::write(
            mod_dir.join("mod.toml"),
            r#"
                name = "Scholar Overhaul"
                version = "1.0.0"
                author = "Drangleic"
                dependencies = []
                script_entry_point = "scripts/init.lua"
            "#,
        )
        .unwrap();
        fs::write(mod_dir.join("param").join("gameparam.param"), b"mod-gameparam").unwrap();

        let before = snapshot_tree(&game_dir);
        let vfs = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();

        assert_eq!(
            vfs.resolve_layer(r"\PARAM\GameParam.param").unwrap(),
            "Scholar Overhaul"
        );
        assert_eq!(vfs.read("param/gameparam.param").unwrap(), b"mod-gameparam");
        assert_eq!(
            vfs.resolve_layer("msg/english/item.fmg").unwrap(),
            "ds2-game-dir"
        );
        assert_eq!(vfs.read("msg/english/item.fmg").unwrap(), b"base-item-fmg");

        assert_eq!(vfs.loaded_mods().len(), 1);
        let manifest = vfs.loaded_mods()[0].manifest.as_ref().unwrap();
        assert_eq!(manifest.name, "Scholar Overhaul");
        assert_eq!(
            manifest.script_entry_point.as_deref(),
            Some("scripts/init.lua")
        );

        let after = snapshot_tree(&game_dir);
        assert_eq!(before, after, "DS2_GAME_DIR must never be modified");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mock_mod_overrides_gamedataebl_bhd_bdt_archive_without_modifying_ds2_game_dir() {
        let root = unique_temp_dir("archive_override");
        let game_dir = root.join("ds2_game_dir");
        let mods_dir = root.join("mods");
        fs::create_dir_all(&game_dir).unwrap();

        let (bhd, bdt) = encode_bhd_bdt_archive(
            Some("FRPG2_STEAM_GAME_DATA_EBL_SALT"),
            8,
            &[
                ("param/weapon.param", b"archive-weapon-base"),
                ("chr/c0001.bnd", b"archive-c0001"),
            ],
        )
        .unwrap();
        fs::write(game_dir.join("GameDataEbl.bhd"), bhd).unwrap();
        fs::write(game_dir.join("GameDataEbl.bdt"), bdt).unwrap();

        let mod_dir = mods_dir.join("weapon-rebalance");
        fs::create_dir_all(mod_dir.join("param")).unwrap();
        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"weapon-rebalance\"]\n",
        )
        .unwrap();
        fs::write(
            mod_dir.join("mod.toml"),
            r#"
                name = "Weapon Rebalance"
                version = "0.4.0"
                author = "Sunbro"
            "#,
        )
        .unwrap();
        fs::write(mod_dir.join("param").join("weapon.param"), b"mod-weapon-override").unwrap();

        let before = snapshot_tree(&game_dir);
        let vfs = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();

        assert_eq!(
            vfs.resolve_layer("param/weapon.param").unwrap(),
            "Weapon Rebalance"
        );
        assert_eq!(vfs.read("param/weapon.param").unwrap(), b"mod-weapon-override");

        assert_eq!(vfs.resolve_layer(r"\Chr\C0001.bnd").unwrap(), "GameDataEbl");
        assert_eq!(vfs.read(r"\Chr\C0001.bnd").unwrap(), b"archive-c0001");

        let after = snapshot_tree(&game_dir);
        assert_eq!(before, after, "DS2_GAME_DIR archives must remain untouched");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_order_toml_controls_mod_precedence_and_skips_unlisted_mods() {
        let root = unique_temp_dir("load_order");
        let game_dir = root.join("ds2_game_dir");
        let mods_dir = root.join("mods");

        fs::create_dir_all(game_dir.join("param")).unwrap();
        fs::write(game_dir.join("param").join("shared.bin"), b"base").unwrap();

        for (folder, content) in [
            ("mod-a", b"from-mod-a".as_slice()),
            ("mod-b", b"from-mod-b".as_slice()),
            ("mod-unlisted", b"from-unlisted".as_slice()),
        ] {
            let dir = mods_dir.join(folder);
            fs::create_dir_all(dir.join("param")).unwrap();
            fs::write(dir.join("param").join("shared.bin"), content).unwrap();
        }
        fs::write(
            mods_dir.join("mod-unlisted").join("param").join("only-unlisted.bin"),
            b"secret",
        )
        .unwrap();

        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"mod-a\", \"mod-b\"]\n",
        )
        .unwrap();

        let vfs = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();
        assert_eq!(vfs.resolve_layer("param/shared.bin").unwrap(), "mod-b");
        assert_eq!(vfs.read("param/shared.bin").unwrap(), b"from-mod-b");
        assert!(matches!(
            vfs.read("param/only-unlisted.bin"),
            Err(VfsError::NotFound(_))
        ));

        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"missing-mod\"]\n",
        )
        .unwrap();
        assert!(matches!(
            VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)),
            Err(VfsError::ModNotFound { .. })
        ));

        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"../escape\"]\n",
        )
        .unwrap();
        assert!(matches!(
            VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)),
            Err(VfsError::InvalidModName(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_mod_toml_manifest_and_validates_fields_and_dependencies() {
        let root = unique_temp_dir("deps_order");
        let game_dir = root.join("ds2_game_dir");
        let mods_dir = root.join("mods");
        fs::create_dir_all(&game_dir).unwrap();

        let dep_dir = mods_dir.join("core-hooks");
        let child_dir = mods_dir.join("combat-mod");
        fs::create_dir_all(&dep_dir).unwrap();
        fs::create_dir_all(&child_dir).unwrap();

        fs::write(
            dep_dir.join("mod.toml"),
            r#"
                name = "core-hooks"
                version = "1.0.0"
                author = "Maintainer"
            "#,
        )
        .unwrap();
        fs::write(
            child_dir.join("mod.toml"),
            r#"
                name = "combat-mod"
                version = "2.1.0"
                author = "Modder"
                dependencies = ["core-hooks"]
                script_entry_point = "scripts/combat.lua"
            "#,
        )
        .unwrap();

        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"core-hooks\", \"combat-mod\"]\n",
        )
        .unwrap();
        let vfs_ok = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();
        assert!(vfs_ok.validate_mod_dependencies().is_ok());

        fs::write(
            mods_dir.join("load_order.toml"),
            "mods = [\"combat-mod\", \"core-hooks\"]\n",
        )
        .unwrap();
        let vfs_bad_order = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();
        assert!(matches!(
            vfs_bad_order.validate_mod_dependencies(),
            Err(VfsError::MissingDependency { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }
}