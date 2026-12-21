//! Virtual file system and priority-layered mod override loader for `ds2-rs`.

pub mod archive;
pub mod crypto;
#[cfg(test)]
mod hardening_tests;
pub mod manifest;
mod toml_lite;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, warn};

pub use archive::{
    Bhd5ArchiveEntry, Bhd5ArchiveHeader, Bhd5ArchiveIndex, BhdBdtSource, EncryptedBhdEntry,
    bhd5_hash_path, encode_bhd_bdt_archive, encode_encrypted_bhd_bdt_archive,
};
pub use crypto::{
    Bhd5AesKey, Bhd5AesRange, BhdKeyConfig, DS2_BHD_RSA_EXPONENT_ENV, DS2_BHD_RSA_KEY_ENV,
    DS2_BHD_RSA_KEY_PATH_ENV, DS2_BHD_RSA_MODULUS_ENV, RsaPublicKey,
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
    ("LqChrEbl.bhd", "LqChrEbl.bdt"),
    ("LqMapEbl.bhd", "LqMapEbl.bdt"),
    ("LqObjEbl.bhd", "LqObjEbl.bdt"),
    ("LqPartsEbl.bhd", "LqPartsEbl.bdt"),
    ("HqChrEbl.bhd", "HqChrEbl.bdt"),
    ("HqMapEbl.bhd", "HqMapEbl.bdt"),
    ("HqObjEbl.bhd", "HqObjEbl.bdt"),
    ("HqPartsEbl.bhd", "HqPartsEbl.bdt"),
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
    #[error(
        "{DS2_GAME_DIR_ENV} is not set; set {DS2_GAME_DIR_ENV} to your Dark Souls II: Scholar of the First Sin directory"
    )]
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

    /// Two distinct mods claim the same folder or manifest name.
    #[error("duplicate mod ID '{0}'")]
    DuplicateModId(String),

    /// A dependency chain leads back to a mod already in the chain.
    #[error("circular mod dependency: {0}")]
    CircularDependency(String),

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

    /// Invalid RSA or AES decryption key configuration.
    #[error("invalid archive decryption key: {detail}")]
    InvalidKey { detail: String },

    /// Failed to decompress a `DCX`-wrapped asset read through the VFS.
    #[error("failed to decompress '{path}': {source}")]
    Decompression {
        path: String,
        #[source]
        source: ds2_formats::FormatError,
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
#[serde(try_from = "String")]
pub struct VfsPath(String);

impl TryFrom<String> for VfsPath {
    type Error = VfsError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::parse(&raw)
    }
}

impl VfsPath {
    /// Normalizes a raw DS2-style asset path (`\` -> `/`, trims leading `/`, ASCII-lowercased).
    ///
    /// Collapses repeated separators. Rejects empty paths, traversal components,
    /// Windows drive prefixes, alternate data streams and trailing dots/spaces.
    pub fn parse(raw: &str) -> Result<Self, VfsError> {
        let replaced = raw.trim().replace('\\', "/");
        let trimmed = replaced.trim_matches('/');
        if trimmed.is_empty() {
            return Err(VfsError::InvalidPath(raw.to_owned()));
        }

        let mut parts = Vec::new();
        for segment in trimmed.split('/').filter(|part| !part.is_empty()) {
            if segment.ends_with(['.', ' ']) || segment.contains([':', '\0']) {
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

    /// Builds a priority-ordered [`VirtualFileSystem`] using an explicit [`BhdKeyConfig`].
    pub fn from_roots_with_keys(
        game_dir: impl AsRef<Path>,
        mods_dir: Option<&Path>,
        keys: &BhdKeyConfig,
    ) -> Result<Self, VfsError> {
        let mut vfs = Self::new();
        vfs.mount_game_dir_with_keys(game_dir, keys)?;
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

    /// Mounts Layer 2 (Base) from `DS2_GAME_DIR` using [`BhdKeyConfig::from_env`]:
    /// - `GameDataEbl.bhd`/`.bdt` (and sibling `*Ebl` archives) at [`BASE_ARCHIVE_PRIORITY`].
    /// - Unpacked loose files in `game_dir` at [`BASE_DIR_PRIORITY`].
    pub fn mount_game_dir(
        &mut self,
        game_dir: impl AsRef<Path>,
    ) -> Result<BaseMountReport, VfsError> {
        let keys = BhdKeyConfig::from_env()?;
        self.mount_game_dir_with_keys(game_dir, &keys)
    }

    /// Mounts Layer 2 (Base) from `DS2_GAME_DIR` using an explicit [`BhdKeyConfig`].
    pub fn mount_game_dir_with_keys(
        &mut self,
        game_dir: impl AsRef<Path>,
        keys: &BhdKeyConfig,
    ) -> Result<BaseMountReport, VfsError> {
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

            let rsa_key = keys.resolve_key_for_archive(bhd_name, Some(game_dir))?;
            let layer_name = bhd_name.strip_suffix(".bhd").unwrap_or(bhd_name);
            match BhdBdtSource::open_with_key(layer_name, &bhd_path, &bdt_path, rsa_key.as_ref()) {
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
    pub fn mount_mods_dir(
        &mut self,
        mods_dir: impl AsRef<Path>,
    ) -> Result<Vec<LoadedMod>, VfsError> {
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
        manifest::validate_dependencies(&self.loaded_mods)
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
        self.read_path(&path)
    }

    /// Reads an asset by normalized [`VfsPath`] from the highest-priority mounted layer.
    pub fn read_path(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError> {
        for layer in &self.layers {
            if layer.source.exists(path) {
                return layer.source.read_bytes(path);
            }
        }
        Err(VfsError::NotFound(path.to_string()))
    }

    /// Returns the original regulation bytes for the caller's regulation decoder.
    pub fn read_regulation(&self) -> Result<Vec<u8>, VfsError> {
        self.read("enc_regulation.bnd.dcx")
    }

    /// Reads a localized FMG or text archive relative to `menu/text/<language>/`.
    /// Nested paths such as `bloodmes/m10_04_00_00.fmg` are supported.
    pub fn read_localized_text(&self, language: &str, asset: &str) -> Result<Vec<u8>, VfsError> {
        if language.contains(['/', '\\']) {
            return Err(VfsError::InvalidPath(language.to_owned()));
        }
        let language = VfsPath::parse(language)?;
        let asset = VfsPath::parse(asset)?;
        self.read_decompressed(&VfsPath::parse(&format!("menu/text/{language}/{asset}"))?)
    }

    /// Tries the exact name then its optional `.dcx` variant within each layer,
    /// so compressed overrides take priority over unpacked retail files.
    pub fn read_decompressed(&self, path: &VfsPath) -> Result<Vec<u8>, VfsError> {
        let dcx = (!path.as_str().ends_with(".dcx")).then(|| VfsPath(format!("{path}.dcx")));
        for layer in &self.layers {
            for candidate in std::iter::once(path).chain(dcx.as_ref()) {
                if layer.source.exists(candidate) {
                    let bytes = layer.source.read_bytes(candidate)?;
                    return Self::decompress(candidate, bytes);
                }
            }
        }
        Err(VfsError::NotFound(path.to_string()))
    }

    fn decompress(path: &VfsPath, bytes: Vec<u8>) -> Result<Vec<u8>, VfsError> {
        if ds2_formats::dcx::is_dcx(&bytes) {
            ds2_formats::dcx::decompress_dcx(&bytes).map_err(|source| VfsError::Decompression {
                path: path.to_string(),
                source,
            })
        } else {
            Ok(bytes)
        }
    }
}

pub(crate) fn find_child_case_insensitive(dir: &Path, expected_name: &str) -> Option<PathBuf> {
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
        assert_eq!(vfs.read("param/gameparam.param").unwrap(), b"mod-a-param");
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
        fs::write(
            game_dir.join("param").join("gameparam.param"),
            b"base-gameparam",
        )
        .unwrap();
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
        fs::write(
            mod_dir.join("param").join("gameparam.param"),
            b"mod-gameparam",
        )
        .unwrap();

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
        fs::write(
            mod_dir.join("param").join("weapon.param"),
            b"mod-weapon-override",
        )
        .unwrap();

        let before = snapshot_tree(&game_dir);
        let vfs = VirtualFileSystem::from_roots(&game_dir, Some(&mods_dir)).unwrap();

        assert_eq!(
            vfs.resolve_layer("param/weapon.param").unwrap(),
            "Weapon Rebalance"
        );
        assert_eq!(
            vfs.read("param/weapon.param").unwrap(),
            b"mod-weapon-override"
        );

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
            mods_dir
                .join("mod-unlisted")
                .join("param")
                .join("only-unlisted.bin"),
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

        fs::write(mods_dir.join("load_order.toml"), "mods = [\"../escape\"]\n").unwrap();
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

    fn synthetic_rsa_keypair() -> (num_bigint::BigUint, num_bigint::BigUint, RsaPublicKey) {
        use num_bigint::{BigInt, BigUint};

        // Textbook primes: p = 2^255 - 19, q = 2^256 - 189 (511-bit modulus -> 64-byte blocks)
        let p = (BigUint::from(1u8) << 255) - 19u8;
        let q = (BigUint::from(1u8) << 256) - 189u8;
        let n: BigUint = &p * &q;
        let phi: BigUint = (&p - 1u8) * (&q - 1u8);
        let e = BigUint::from(65537u32);

        // Extended Euclidean algorithm for d = e^-1 mod phi
        let mut r0 = BigInt::from(phi.clone());
        let mut r1 = BigInt::from(e.clone());
        let mut t0 = BigInt::from(0i32);
        let mut t1 = BigInt::from(1i32);
        while r1 != BigInt::from(0i32) {
            let q_div = &r0 / &r1;
            let r_next = &r0 - &q_div * &r1;
            let t_next = &t0 - &q_div * &t1;
            r0 = r1;
            r1 = r_next;
            t0 = t1;
            t1 = t_next;
        }
        let phi_i = BigInt::from(phi);
        let d_i = ((t0 % &phi_i) + &phi_i) % &phi_i;
        let d = d_i.to_biguint().expect("modular inverse is positive");

        let pub_key = RsaPublicKey::from_components_be(&n.to_bytes_be(), &e.to_bytes_be()).unwrap();
        (d, n, pub_key)
    }

    fn encode_base64_for_test(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(char::from(TABLE[(b0 >> 2) as usize]));
            out.push(char::from(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize]));
            if chunk.len() > 1 {
                out.push(char::from(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize]));
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(char::from(TABLE[(b2 & 0x3F) as usize]));
            } else {
                out.push('=');
            }
        }
        out
    }

    fn der_tlv_for_test(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(len as u8);
        } else {
            let mut len_bytes = Vec::new();
            let mut tmp = len;
            while tmp > 0 {
                len_bytes.push((tmp & 0xFF) as u8);
                tmp >>= 8;
            }
            len_bytes.reverse();
            out.push(0x80 | (len_bytes.len() as u8));
            out.extend_from_slice(&len_bytes);
        }
        out.extend_from_slice(content);
        out
    }

    fn der_int_for_test(be_bytes: &[u8]) -> Vec<u8> {
        let mut content = be_bytes.to_vec();
        if content.is_empty() || (content[0] & 0x80) != 0 {
            content.insert(0, 0);
        }
        der_tlv_for_test(0x02, &content)
    }

    #[test]
    fn parses_pkcs1_spki_pem_hex_and_env_key_config() {
        let (_, _, pub_key) = synthetic_rsa_keypair();
        let mod_int = der_int_for_test(&pub_key.modulus_be());
        let exp_int = der_int_for_test(&pub_key.exponent_be());
        let mut pkcs1_seq = Vec::new();
        pkcs1_seq.extend_from_slice(&mod_int);
        pkcs1_seq.extend_from_slice(&exp_int);
        let pkcs1_der = der_tlv_for_test(0x30, &pkcs1_seq);

        let pkcs1_pem = format!(
            "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            encode_base64_for_test(&pkcs1_der)
        );
        assert_eq!(RsaPublicKey::from_pem(&pkcs1_pem).unwrap(), pub_key);

        let mut bit_str = vec![0x00u8];
        bit_str.extend_from_slice(&pkcs1_der);
        let mut spki_seq = der_tlv_for_test(0x30, &[0x05, 0x00]);
        spki_seq.extend_from_slice(&der_tlv_for_test(0x03, &bit_str));
        let spki_der = der_tlv_for_test(0x30, &spki_seq);
        let spki_pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            encode_base64_for_test(&spki_der)
        );
        assert_eq!(RsaPublicKey::from_pem(&spki_pem).unwrap(), pub_key);

        let mod_hex: String = pub_key
            .modulus_be()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let exp_hex: String = pub_key
            .exponent_be()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let combined = format!("{mod_hex}:{exp_hex}");
        let cfg = BhdKeyConfig::from_env_lookup(|name| match name {
            DS2_BHD_RSA_KEY_ENV => Some(OsString::from(&combined)),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            cfg.resolve_key_for_archive("GameDataEbl.bhd", None)
                .unwrap(),
            Some(pub_key)
        );
    }

    #[test]
    fn decrypts_rsa_bhd5_and_aes128_ecb_bdt_entries() {
        let (priv_d, modulus_n, pub_key) = synthetic_rsa_keypair();
        let aes_key_full = [0x11u8; 16];
        let aes_key_partial = [0x22u8; 16];

        // 48-byte payload with mixed active, EOF (-1), and sentinel (-1, -1) ranges.
        let partial_payload = b"0123456789ABCDEF__PLAIN_MIDDLE__FINAL_16_BYTES!!";
        let full_payload = b"AES_FULL_16_BYTE_ENCRYPTED_BLOCK";

        let (enc_bhd, bdt) = encode_encrypted_bhd_bdt_archive(
            Some("FRPG2_TEST_SALT"),
            4,
            &[
                EncryptedBhdEntry {
                    path: "raw/plain.txt",
                    payload: b"plain-16-bytes!!",
                    aes: None,
                },
                EncryptedBhdEntry {
                    path: "param/full_aes.bin",
                    payload: full_payload,
                    aes: Some((aes_key_full, &[(0, -1)])),
                },
                EncryptedBhdEntry {
                    path: "param/partial_aes.bin",
                    payload: partial_payload,
                    aes: Some((aes_key_partial, &[(0, 16), (-1, -1), (32, -1)])),
                },
            ],
            Some((&priv_d, &modulus_n)),
        )
        .unwrap();

        // Missing or wrong key reports EncryptedArchive cleanly.
        assert!(matches!(
            BhdBdtSource::from_bytes("GameDataEbl", &enc_bhd, bdt.clone()),
            Err(VfsError::EncryptedArchive { .. })
        ));
        let wrong_key =
            RsaPublicKey::from_components_be(&modulus_n.to_bytes_be(), &[0x03]).unwrap();
        assert!(matches!(
            BhdBdtSource::from_bytes_with_key(
                "GameDataEbl",
                &enc_bhd,
                bdt.clone(),
                Some(&wrong_key)
            ),
            Err(VfsError::EncryptedArchive { .. })
        ));

        let src = BhdBdtSource::from_bytes_with_key("GameDataEbl", &enc_bhd, bdt, Some(&pub_key))
            .unwrap();
        assert_eq!(
            src.read_bytes(&VfsPath::parse("raw/plain.txt").unwrap())
                .unwrap(),
            b"plain-16-bytes!!"
        );
        assert_eq!(
            src.read_bytes(&VfsPath::parse("param/full_aes.bin").unwrap())
                .unwrap(),
            full_payload
        );
        assert_eq!(
            src.read_bytes(&VfsPath::parse("param/partial_aes.bin").unwrap())
                .unwrap(),
            partial_payload
        );
    }

    #[test]
    fn vfs_mounts_encrypted_bhd_with_pem_discovery_uxm_fallback_and_read_decompressed() {
        use ds2_formats::bnd4::{Bnd4Archive, Bnd4WriteEntry, encode_bnd4};
        use ds2_formats::dcx::{encode_dcx_dflt, encode_dcx_zstd};

        let root = unique_temp_dir("retail_crypto_dcx");
        let game_dir = root.join("Game");
        let mods_dir = root.join("mods");
        fs::create_dir_all(game_dir.join("unpacked")).unwrap();
        fs::create_dir_all(mods_dir.join("patch").join("unpacked")).unwrap();

        let (priv_d, modulus_n, pub_key) = synthetic_rsa_keypair();
        let mod_int = der_int_for_test(&pub_key.modulus_be());
        let exp_int = der_int_for_test(&pub_key.exponent_be());
        let mut pkcs1_seq = Vec::new();
        pkcs1_seq.extend_from_slice(&mod_int);
        pkcs1_seq.extend_from_slice(&exp_int);
        let pkcs1_der = der_tlv_for_test(0x30, &pkcs1_seq);
        let pem = format!(
            "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            encode_base64_for_test(&pkcs1_der)
        );
        fs::write(game_dir.join("GameDataKeyCode.pem"), pem).unwrap();

        let inner_bnd = encode_bnd4(
            true,
            &[Bnd4WriteEntry {
                id: 7,
                path: "Param/Test.param",
                payload: b"test-param-inside-dcx-bnd4",
                compress_zlib: false,
            }],
        );
        let dflt_bnd_dcx = encode_dcx_dflt(&inner_bnd);
        let zstd_dcx = encode_dcx_zstd(b"zstd-decompressed-via-vfs");
        let aes_key = [0x42u8; 16];

        let (enc_bhd, bdt) = encode_encrypted_bhd_bdt_archive(
            Some("FRPG2_RETAIL_TEST"),
            4,
            &[
                EncryptedBhdEntry {
                    path: "font/test.fontbnd.dcx",
                    payload: &dflt_bnd_dcx,
                    aes: Some((aes_key, &[(0, -1)])),
                },
                EncryptedBhdEntry {
                    path: "data/zstd_asset.bin.dcx",
                    payload: &zstd_dcx,
                    aes: None,
                },
                EncryptedBhdEntry {
                    path: "unpacked/override_me.txt",
                    payload: b"from-archive-16!",
                    aes: None,
                },
            ],
            Some((&priv_d, &modulus_n)),
        )
        .unwrap();
        fs::write(game_dir.join("GameDataEbl.bhd"), enc_bhd).unwrap();
        fs::write(game_dir.join("GameDataEbl.bdt"), bdt).unwrap();

        // UXM-unpacked loose file overrides archive, and mod overrides UXM loose file.
        fs::write(
            game_dir.join("unpacked").join("override_me.txt"),
            b"from-uxm-unpacked",
        )
        .unwrap();
        fs::write(
            game_dir.join("unpacked").join("loose_only.txt"),
            b"uxm-loose-raw",
        )
        .unwrap();
        fs::write(
            mods_dir
                .join("patch")
                .join("unpacked")
                .join("override_me.txt"),
            b"from-mod-override",
        )
        .unwrap();

        let before = snapshot_tree(&game_dir);
        let vfs = VirtualFileSystem::from_roots_with_keys(
            &game_dir,
            Some(&mods_dir),
            &BhdKeyConfig::new(),
        )
        .unwrap();

        // Read compressed BND4 via read_decompressed (both explicit .dcx and implicit suffix).
        let bnd_bytes = vfs
            .read_decompressed(&VfsPath::parse("font/test.fontbnd.dcx").unwrap())
            .unwrap();
        let bnd = Bnd4Archive::parse(&bnd_bytes).unwrap();
        assert_eq!(
            &*bnd.entry_bytes_by_path("param/test.param").unwrap(),
            b"test-param-inside-dcx-bnd4"
        );
        assert_eq!(
            vfs.read_decompressed(&VfsPath::parse("data/zstd_asset.bin").unwrap())
                .unwrap(),
            b"zstd-decompressed-via-vfs"
        );

        // UXM loose file and mod priority remain intact.
        assert_eq!(
            vfs.read_decompressed(&VfsPath::parse("unpacked/loose_only.txt").unwrap())
                .unwrap(),
            b"uxm-loose-raw"
        );
        assert_eq!(
            vfs.read("unpacked/override_me.txt").unwrap(),
            b"from-mod-override"
        );

        let after = snapshot_tree(&game_dir);
        assert_eq!(before, after);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "requires local DS2_GAME_DIR retail Dark Souls II: SotFS installation"]
    fn extracts_real_retail_dcx_and_bnd4_from_ds2_game_dir() {
        let Some(raw_dir) = std::env::var_os(DS2_GAME_DIR_ENV).filter(|v| !v.is_empty()) else {
            return;
        };
        let game_dir = resolve_game_dir_from_os(Some(raw_dir)).unwrap();
        let mut vfs = VirtualFileSystem::new();
        let report = vfs.mount_game_dir(&game_dir).unwrap();
        if game_dir.join("GameDataKeyCode.pem").is_file() {
            assert!(
                report
                    .mounted_archives
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("GameDataEbl.bhd")),
                "expected GameDataEbl.bhd to mount with GameDataKeyCode.pem: {report:?}"
            );
        }

        let font_path = VfsPath::parse("font/English/FeFont_Small.fontbnd.dcx").unwrap();
        let font_bnd_bytes = vfs.read_decompressed(&font_path).unwrap();
        let font_bnd = ds2_formats::bnd4::Bnd4Archive::parse(&font_bnd_bytes).unwrap();
        assert!(!font_bnd.is_empty());
        let first_entry = font_bnd.entry_bytes(0).unwrap();
        assert!(!first_entry.is_empty());
    }
}
