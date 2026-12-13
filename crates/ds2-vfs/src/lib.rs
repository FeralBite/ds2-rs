//! Virtual file system and priority-layered mod override loader for `ds2-rs`.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::debug;

/// Errors returned by virtual file system operations.
#[derive(Debug, Error)]
pub enum VfsError {
    /// The supplied virtual path was empty or contained invalid traversal segments.
    #[error("invalid virtual path '{0}'")]
    InvalidPath(String),

    /// No mounted layer contained the requested asset.
    #[error("asset not found in any mounted VFS layer: '{0}'")]
    NotFound(String),

    /// Underlying filesystem I/O failure.
    #[error("I/O failure while reading '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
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

/// Backing provider for a mounted VFS layer (loose game directory, mod folder, or in-memory archive).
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
}

impl VirtualFileSystem {
    /// Creates an empty [`VirtualFileSystem`].
    pub fn new() -> Self {
        Self::default()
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let temp_dir = std::env::temp_dir().join(format!(
            "ds2_vfs_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sub = temp_dir.join("Param");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Test.txt"), b"hello-ds2").unwrap();

        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, DirectorySource::new("dir", &temp_dir));

        let bytes = vfs.read("param/test.txt").unwrap();
        assert_eq!(bytes, b"hello-ds2");

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
