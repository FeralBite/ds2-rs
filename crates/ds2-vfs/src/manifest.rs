//! `mod.toml` manifest and `mods/load_order.toml` configuration parsers.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::toml_lite::{TomlTable, TomlValue, parse_toml};
use crate::{VfsError, VfsPath};

/// A declared mod dependency entry inside `mod.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDependency {
    pub name: String,
    pub version_req: Option<String>,
}

/// Host operations a mod may request in its manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ModCapability {
    Log,
    TickHook,
    MapHook,
    DamageHook,
    ParamWrite,
}

impl ModCapability {
    pub fn defaults() -> BTreeSet<Self> {
        BTreeSet::from([Self::Log])
    }
}

/// Declarative `mod.toml` manifest for a `ds2-rs` mod folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModManifest {
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub dependencies: Vec<ModDependency>,
    #[serde(default = "ModCapability::defaults")]
    pub capabilities: BTreeSet<ModCapability>,
    pub script_entry_point: Option<String>,
}

impl ModManifest {
    /// Parses a `mod.toml` manifest from TOML text.
    ///
    /// Supports both flat top-level keys (`name = "..."`) and a `[mod]` section table.
    pub fn from_toml_str(input: &str) -> Result<Self, VfsError> {
        let root = parse_toml(input).map_err(|e| VfsError::ManifestParse {
            path: "<mod.toml>".to_owned(),
            detail: e.to_string(),
        })?;

        let section = match root.get("mod") {
            Some(TomlValue::Table(tbl)) => tbl,
            Some(_) => {
                return Err(VfsError::ManifestParse {
                    path: "<mod.toml>".to_owned(),
                    detail: "'mod' must be a table".to_owned(),
                });
            }
            None => &root,
        };

        let name = read_required_string(section, &root, "name")?;
        let version = read_required_string(section, &root, "version")?;
        let author = read_author(section, &root)?;
        let dependencies = parse_dependencies(section, &root)?;
        let script_entry_point = parse_script_entry_point(section, &root)?;

        Ok(Self {
            name,
            version,
            author,
            dependencies,
            capabilities: parse_capabilities(lookup_field(section, &root, "capabilities"))?,
            script_entry_point,
        })
    }

    /// Reads and parses a `mod.toml` manifest file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, VfsError> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path).map_err(|source| VfsError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&raw).map_err(|err| match err {
            VfsError::ManifestParse { detail, .. } => VfsError::ManifestParse {
                path: path.display().to_string(),
                detail,
            },
            other => other,
        })
    }

    /// Returns the dependency names declared by this mod.
    pub fn dependency_names(&self) -> Vec<&str> {
        self.dependencies.iter().map(|d| d.name.as_str()).collect()
    }
}

/// Ordered list of mod folder names parsed from `mods/load_order.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadOrder {
    pub mods: Vec<String>,
}

impl LoadOrder {
    /// Parses a `load_order.toml` file from TOML text.
    ///
    /// Supports:
    /// - `mods = ["mod-a", "mod-b"]`
    /// - `load_order = ["mod-a", "mod-b"]`
    /// - `[load_order]` section containing `mods = [...]`
    /// - `[[mods]]` tables with `name = "..."` and optional `enabled = true|false`
    pub fn from_toml_str(input: &str) -> Result<Self, VfsError> {
        let root = parse_toml(input).map_err(|e| VfsError::LoadOrderParse {
            path: "<load_order.toml>".to_owned(),
            detail: e.to_string(),
        })?;

        let invalid = |detail: String| VfsError::LoadOrderParse {
            path: "<load_order.toml>".to_owned(),
            detail,
        };
        let mut lists = ["mods", "order", "load_order"]
            .into_iter()
            .filter_map(|key| root.get(key));
        let list = lists
            .next()
            .ok_or_else(|| invalid("missing 'mods' or 'load_order' array".into()))?;
        if lists.next().is_some() {
            return Err(invalid("multiple load order lists".into()));
        }
        let list = match list {
            TomlValue::Table(section) if root.contains_key("load_order") => {
                match (section.get("mods"), section.get("order")) {
                    (Some(list), None) | (None, Some(list)) => list,
                    _ => {
                        return Err(invalid(
                            "expected one 'mods' or 'order' array in [load_order]".into(),
                        ));
                    }
                }
            }
            other => other,
        };
        let TomlValue::Array(items) = list else {
            return Err(invalid(
                "'mods' must be an array of mod folder names or tables".into(),
            ));
        };

        let mut mods = Vec::new();
        let mut seen = HashSet::new();
        for (index, item) in items.iter().enumerate() {
            let error = |reason: &str| invalid(format!("mods[{index}] {reason}"));
            let (name, enabled) = match item {
                TomlValue::String(name) => (name, true),
                TomlValue::Table(tbl) => {
                    let Some(TomlValue::String(name)) = tbl.get("name") else {
                        return Err(error("requires a string 'name'"));
                    };
                    let enabled = match tbl.get("enabled") {
                        Some(TomlValue::Boolean(b)) => *b,
                        Some(_) => return Err(error("'enabled' must be a boolean")),
                        None => true,
                    };
                    (name, enabled)
                }
                _ => return Err(error("must be a string or table")),
            };
            validate_mod_folder_name(name)?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return Err(error(&format!("duplicates mod folder '{name}'")));
            }
            if enabled {
                mods.push(name.clone());
            }
        }

        Ok(Self { mods })
    }

    /// Reads and parses `load_order.toml` from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, VfsError> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path).map_err(|source| VfsError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&raw).map_err(|err| match err {
            VfsError::LoadOrderParse { detail, .. } => VfsError::LoadOrderParse {
                path: path.display().to_string(),
                detail,
            },
            other => other,
        })
    }
}

/// Metadata recorded for each mounted mod layer in [`crate::VirtualFileSystem`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedMod {
    pub folder_name: String,
    pub root: PathBuf,
    pub priority: i32,
    pub manifest: Option<ModManifest>,
}

/// Both folder names and manifest names are valid dependency IDs.
pub(crate) fn validate_dependencies(mods: &[LoadedMod]) -> Result<(), VfsError> {
    let mut ids = HashMap::new();
    for (index, loaded) in mods.iter().enumerate() {
        let aliases =
            std::iter::once(&loaded.folder_name).chain(loaded.manifest.iter().map(|m| &m.name));
        for alias in aliases {
            if let Some(previous) = ids.insert(alias.to_ascii_lowercase(), index)
                && previous != index
            {
                return Err(VfsError::DuplicateModId(alias.clone()));
            }
        }
    }

    let mut edges = vec![Vec::new(); mods.len()];
    let mut order_error = None;
    for (index, loaded) in mods.iter().enumerate() {
        let Some(manifest) = &loaded.manifest else {
            continue;
        };
        for dep in &manifest.dependencies {
            let missing = || VfsError::MissingDependency {
                mod_name: manifest.name.clone(),
                dependency: dep.name.clone(),
            };
            let &target = ids
                .get(&dep.name.to_ascii_lowercase())
                .ok_or_else(missing)?;
            edges[index].push(target);
            if target >= index {
                order_error.get_or_insert_with(missing);
            }
        }
    }

    // Only a forward edge or self-reference can close a cycle. Check these
    // before reporting a load-order error, without recursing on user input.
    let Some(error) = order_error else {
        return Ok(());
    };
    let mut done = vec![false; mods.len()];
    let mut active = vec![false; mods.len()];
    for start in 0..mods.len() {
        if done[start] {
            continue;
        }
        let mut stack = vec![(start, edges[start].iter())];
        active[start] = true;
        while let Some((node, children)) = stack.last_mut() {
            let Some(&next) = children.next() else {
                done[*node] = true;
                active[*node] = false;
                stack.pop();
                continue;
            };
            if active[next] {
                let chain = stack
                    .iter()
                    .map(|(id, _)| *id)
                    .skip_while(|&id| id != next)
                    .chain(std::iter::once(next))
                    .map(|id| {
                        mods[id]
                            .manifest
                            .as_ref()
                            .map_or(mods[id].folder_name.as_str(), |m| &m.name)
                    })
                    .collect::<Vec<_>>();
                return Err(VfsError::CircularDependency(chain.join(" -> ")));
            }
            if !done[next] {
                active[next] = true;
                stack.push((next, edges[next].iter()));
            }
        }
    }
    Err(error)
}

/// Validates that a mod folder name from `load_order.toml` is a single safe directory name.
pub(crate) fn validate_mod_folder_name(name: &str) -> Result<(), VfsError> {
    if name.trim() != name || name.contains(['/', '\\']) || VfsPath::parse(name).is_err() {
        return Err(VfsError::InvalidModName(name.to_owned()));
    }
    Ok(())
}

fn lookup_field<'a>(
    primary: &'a TomlTable,
    fallback: &'a TomlTable,
    key: &str,
) -> Option<&'a TomlValue> {
    primary.get(key).or_else(|| fallback.get(key))
}

fn read_required_string(
    primary: &TomlTable,
    fallback: &TomlTable,
    key: &str,
) -> Result<String, VfsError> {
    let val = lookup_field(primary, fallback, key).ok_or_else(|| VfsError::ManifestParse {
        path: "<mod.toml>".to_owned(),
        detail: format!("missing required field '{key}'"),
    })?;
    let TomlValue::String(s) = val else {
        return Err(VfsError::ManifestParse {
            path: "<mod.toml>".to_owned(),
            detail: format!("field '{key}' must be a string"),
        });
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(VfsError::ManifestParse {
            path: "<mod.toml>".to_owned(),
            detail: format!("field '{key}' must not be empty"),
        });
    }
    Ok(trimmed.to_owned())
}

fn read_author(primary: &TomlTable, fallback: &TomlTable) -> Result<String, VfsError> {
    if lookup_field(primary, fallback, "author").is_some() {
        return read_required_string(primary, fallback, "author");
    }
    if let Some(TomlValue::Array(authors)) = lookup_field(primary, fallback, "authors") {
        let mut names = Vec::new();
        for item in authors {
            let TomlValue::String(s) = item else {
                return Err(VfsError::ManifestParse {
                    path: "<mod.toml>".to_owned(),
                    detail: "'authors' array entries must be strings".to_owned(),
                });
            };
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                names.push(trimmed.to_owned());
            }
        }
        if !names.is_empty() {
            return Ok(names.join(", "));
        }
    }
    Err(VfsError::ManifestParse {
        path: "<mod.toml>".to_owned(),
        detail: "missing required field 'author'".to_owned(),
    })
}

fn parse_dependencies(
    primary: &TomlTable,
    fallback: &TomlTable,
) -> Result<Vec<ModDependency>, VfsError> {
    let Some(val) = lookup_field(primary, fallback, "dependencies") else {
        return Ok(Vec::new());
    };

    let mut deps = Vec::new();
    match val {
        TomlValue::Array(items) => {
            for item in items {
                match item {
                    TomlValue::String(name) => {
                        let trimmed = name.trim();
                        if trimmed.is_empty() {
                            return Err(VfsError::ManifestParse {
                                path: "<mod.toml>".to_owned(),
                                detail: "dependency name must not be empty".to_owned(),
                            });
                        }
                        deps.push(ModDependency {
                            name: trimmed.to_owned(),
                            version_req: None,
                        });
                    }
                    TomlValue::Table(tbl) => {
                        let Some(TomlValue::String(name)) = tbl.get("name") else {
                            return Err(VfsError::ManifestParse {
                                path: "<mod.toml>".to_owned(),
                                detail: "dependency table must contain string 'name'".to_owned(),
                            });
                        };
                        let trimmed = name.trim();
                        if trimmed.is_empty() {
                            return Err(VfsError::ManifestParse {
                                path: "<mod.toml>".to_owned(),
                                detail: "dependency name must not be empty".to_owned(),
                            });
                        }
                        let version_req =
                            match tbl.get("version").or_else(|| tbl.get("version_req")) {
                                Some(TomlValue::String(v)) => Some(v.trim().to_owned()),
                                Some(_) => {
                                    return Err(VfsError::ManifestParse {
                                        path: "<mod.toml>".to_owned(),
                                        detail: "dependency version must be a string".to_owned(),
                                    });
                                }
                                None => None,
                            };
                        deps.push(ModDependency {
                            name: trimmed.to_owned(),
                            version_req,
                        });
                    }
                    _ => {
                        return Err(VfsError::ManifestParse {
                            path: "<mod.toml>".to_owned(),
                            detail: "'dependencies' array items must be strings or tables"
                                .to_owned(),
                        });
                    }
                }
            }
        }
        TomlValue::Table(tbl) => {
            for (dep_name, dep_val) in tbl {
                let trimmed = dep_name.trim();
                if trimmed.is_empty() {
                    return Err(VfsError::ManifestParse {
                        path: "<mod.toml>".to_owned(),
                        detail: "dependency name must not be empty".to_owned(),
                    });
                }
                let version_req = match dep_val {
                    TomlValue::String(v) => Some(v.trim().to_owned()),
                    TomlValue::Boolean(true) => None,
                    _ => {
                        return Err(VfsError::ManifestParse {
                            path: "<mod.toml>".to_owned(),
                            detail: format!(
                                "dependency '{trimmed}' value must be a version string"
                            ),
                        });
                    }
                };
                deps.push(ModDependency {
                    name: trimmed.to_owned(),
                    version_req,
                });
            }
        }
        _ => {
            return Err(VfsError::ManifestParse {
                path: "<mod.toml>".to_owned(),
                detail: "'dependencies' must be an array or table".to_owned(),
            });
        }
    }

    Ok(deps)
}

fn parse_capabilities(value: Option<&TomlValue>) -> Result<BTreeSet<ModCapability>, VfsError> {
    let Some(value) = value else {
        return Ok(ModCapability::defaults());
    };
    let invalid = || VfsError::ManifestParse {
        path: "<mod.toml>".into(),
        detail: "'capabilities' must be an array of strings".into(),
    };
    let TomlValue::Array(items) = value else {
        return Err(invalid());
    };
    items
        .iter()
        .map(|item| {
            let TomlValue::String(name) = item else {
                return Err(invalid());
            };
            let key = serde::de::value::StrDeserializer::<serde::de::value::Error>::new(name);
            ModCapability::deserialize(key).map_err(|err| VfsError::ManifestParse {
                path: "<mod.toml>".into(),
                detail: format!("invalid capability: {err}"),
            })
        })
        .collect()
}

fn parse_script_entry_point(
    primary: &TomlTable,
    fallback: &TomlTable,
) -> Result<Option<String>, VfsError> {
    let val = lookup_field(primary, fallback, "script_entry_point")
        .or_else(|| lookup_field(primary, fallback, "entry_point"))
        .or_else(|| lookup_field(primary, fallback, "script"));
    let Some(val) = val else {
        return Ok(None);
    };
    let TomlValue::String(raw) = val else {
        return Err(VfsError::ManifestParse {
            path: "<mod.toml>".to_owned(),
            detail: "'script_entry_point' must be a string".to_owned(),
        });
    };
    let normalized = VfsPath::parse(raw).map_err(|_| VfsError::ManifestParse {
        path: "<mod.toml>".to_owned(),
        detail: format!("invalid 'script_entry_point' path '{raw}'"),
    })?;
    Ok(Some(normalized.as_str().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_and_sectioned_mod_manifests() {
        let flat = r#"
            name = "Scholar Balance"
            version = "0.2.1"
            author = "DrangleicModder"
            dependencies = ["core-framework", { name = "ui-tweaks", version = ">=1.0" }]
            script_entry_point = "scripts\\init.lua"
        "#;
        let parsed = ModManifest::from_toml_str(flat).unwrap();
        assert_eq!(parsed.name, "Scholar Balance");
        assert_eq!(parsed.version, "0.2.1");
        assert_eq!(parsed.author, "DrangleicModder");
        assert_eq!(
            parsed.dependency_names(),
            vec!["core-framework", "ui-tweaks"]
        );
        assert_eq!(
            parsed.script_entry_point.as_deref(),
            Some("scripts/init.lua")
        );

        let sectioned = r#"
            [mod]
            name = "Seamless Coop"
            version = "1.0.0"
            author = "CoopTeam"
            script_entry_point = "main.lua"

            [mod.dependencies]
            base-hooks = "^0.1"
        "#;
        let parsed_sec = ModManifest::from_toml_str(sectioned).unwrap();
        assert_eq!(parsed_sec.name, "Seamless Coop");
        assert_eq!(parsed_sec.dependency_names(), vec!["base-hooks"]);
    }

    #[test]
    fn rejects_invalid_mod_manifest_fields() {
        let missing_author = r#"
            name = "Broken"
            version = "1.0.0"
        "#;
        assert!(matches!(
            ModManifest::from_toml_str(missing_author),
            Err(VfsError::ManifestParse { .. })
        ));

        let traversal_entry = r#"
            name = "Evil"
            version = "1.0.0"
            author = "Test"
            script_entry_point = "../outside.lua"
        "#;
        assert!(matches!(
            ModManifest::from_toml_str(traversal_entry),
            Err(VfsError::ManifestParse { .. })
        ));
    }

    #[test]
    fn parses_load_order_formats_and_rejects_unsafe_mod_names() {
        let simple = r#"
            mods = ["base-fix", "combat-overhaul"]
        "#;
        let order = LoadOrder::from_toml_str(simple).unwrap();
        assert_eq!(order.mods, vec!["base-fix", "combat-overhaul"]);

        let table_array = r#"
            [[mods]]
            name = "first-mod"
            enabled = true

            [[mods]]
            name = "disabled-mod"
            enabled = false

            [[mods]]
            name = "second-mod"
        "#;
        let order2 = LoadOrder::from_toml_str(table_array).unwrap();
        assert_eq!(order2.mods, vec!["first-mod", "second-mod"]);

        let unsafe_name = r#"mods = ["../escape"]"#;
        assert!(matches!(
            LoadOrder::from_toml_str(unsafe_name),
            Err(VfsError::InvalidModName(_))
        ));
    }

    #[test]
    fn manifest_capabilities_distinguish_absent_empty_and_invalid() {
        let parse = |extra: &str| {
            ModManifest::from_toml_str(&format!(
                "[mod]\nname = \"Test\"\nversion = \"1\"\nauthor = \"Me\"\n{extra}"
            ))
        };
        assert_eq!(
            parse("").unwrap().capabilities,
            BTreeSet::from([ModCapability::Log])
        );
        assert!(parse("capabilities = []").unwrap().capabilities.is_empty());
        assert_eq!(
            parse(r#"capabilities = ["ParamWrite"]"#)
                .unwrap()
                .capabilities,
            BTreeSet::from([ModCapability::ParamWrite])
        );
        for invalid in [r#"["Typo"]"#, r#""Log""#, "[true]"] {
            assert!(matches!(
                parse(&format!("capabilities = {invalid}")),
                Err(VfsError::ManifestParse { .. })
            ));
        }
    }
}
