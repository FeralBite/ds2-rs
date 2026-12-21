//! `mod.toml` manifest and `mods/load_order.toml` configuration parsers.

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

/// Declarative `mod.toml` manifest for a `ds2-rs` mod folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModManifest {
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub dependencies: Vec<ModDependency>,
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

        let section = match root.get("load_order") {
            Some(TomlValue::Table(tbl)) => tbl,
            _ => &root,
        };

        let raw_list = if let Some(val) = section.get("mods") {
            val
        } else if let Some(val) = section.get("order") {
            val
        } else if let Some(val) = root.get("load_order") {
            val
        } else {
            return Err(VfsError::LoadOrderParse {
                path: "<load_order.toml>".to_owned(),
                detail: "missing 'mods' (or 'load_order') array".to_owned(),
            });
        };

        let TomlValue::Array(items) = raw_list else {
            return Err(VfsError::LoadOrderParse {
                path: "<load_order.toml>".to_owned(),
                detail: "'mods' must be an array of mod folder names or tables".to_owned(),
            });
        };

        let mut mods = Vec::new();
        for item in items {
            match item {
                TomlValue::String(name) => {
                    validate_mod_folder_name(name)?;
                    mods.push(name.clone());
                }
                TomlValue::Table(tbl) => {
                    let enabled = match tbl.get("enabled") {
                        Some(TomlValue::Boolean(b)) => *b,
                        Some(_) => {
                            return Err(VfsError::LoadOrderParse {
                                path: "<load_order.toml>".to_owned(),
                                detail: "[[mods]].enabled must be a boolean".to_owned(),
                            });
                        }
                        None => true,
                    };
                    if !enabled {
                        continue;
                    }
                    let Some(TomlValue::String(name)) = tbl.get("name") else {
                        return Err(VfsError::LoadOrderParse {
                            path: "<load_order.toml>".to_owned(),
                            detail: "[[mods]] entry missing string 'name'".to_owned(),
                        });
                    };
                    validate_mod_folder_name(name)?;
                    mods.push(name.clone());
                }
                _ => {
                    return Err(VfsError::LoadOrderParse {
                        path: "<load_order.toml>".to_owned(),
                        detail: "'mods' elements must be strings or { name = \"...\" } tables"
                            .to_owned(),
                    });
                }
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

/// Validates that a mod folder name from `load_order.toml` is a single safe directory name.
pub(crate) fn validate_mod_folder_name(name: &str) -> Result<(), VfsError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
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
}
