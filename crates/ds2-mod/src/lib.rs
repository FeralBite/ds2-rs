//! Dual Lua 5.4 and WebAssembly (`wasmi`) modding runtime for `ds2-rs`.

mod events;
mod params;
use events::{ActiveMod, Event, Script};
pub use params::ParamOverrideRegistry;
use std::cell::RefCell;
pub mod lua;
pub mod wasm;

use ds2_vfs::{VfsError, VirtualFileSystem};
use thiserror::Error;

pub use ds2_vfs::manifest::ModCapability;
pub use ds2_vfs::{LoadOrder, LoadedMod, ModDependency, ModManifest};
pub use lua::LuaModHost;
pub use wasm::WasmModHost;

/// Errors emitted by the Lua or WASM modding hosts.
#[derive(Debug, Error)]
pub enum ModError {
    #[error("{owner} lacks permission {capability:?}")]
    PermissionDenied {
        owner: String,
        capability: ModCapability,
    },
    #[error("{owner} failed in {hook}: {source}")]
    Hook {
        owner: String,
        hook: &'static str,
        source: Box<ModError>,
    },
    #[error("damage must be a finite number")]
    InvalidDamage,
    #[error("invalid PARAM override or registry full")]
    InvalidOverride,
    #[error("expected a map ID like m10_04_00_00")]
    InvalidMap,

    #[error("Lua runtime error: {0}")]
    Lua(#[source] mlua::Error),

    #[error("WASM runtime error: {0}")]
    Wasm(#[source] wasmi::Error),

    #[error("VFS error loading mod asset: {0}")]
    Vfs(#[from] VfsError),

    #[error("mod script is not valid UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),

    #[error("unsupported script entry point extension '{0}'")]
    UnsupportedEntryPoint(String),
}

// Keep permission failures matchable across both guest callback boundaries.
impl From<mlua::Error> for ModError {
    fn from(error: mlua::Error) -> Self {
        error
            .downcast_ref::<Self>()
            .and_then(Self::denial)
            .unwrap_or(Self::Lua(error))
    }
}

impl wasmi::errors::HostError for ModError {}

impl From<wasmi::Error> for ModError {
    fn from(error: wasmi::Error) -> Self {
        error
            .downcast_ref::<Self>()
            .and_then(Self::denial)
            .unwrap_or(Self::Wasm(error))
    }
}

impl ModError {
    fn denial(&self) -> Option<Self> {
        match self {
            Self::PermissionDenied { owner, capability } => Some(Self::PermissionDenied {
                owner: owner.clone(),
                capability: *capability,
            }),
            _ => None,
        }
    }
}

/// Combined modding engine exposing both Lua scripting and sandboxed WASM execution.
pub struct ModEngine {
    /// Direct access to the most recently loaded Lua VM.
    pub lua: LuaModHost,
    pub wasm: WasmModHost,
    active: RefCell<Vec<ActiveMod>>,
}

impl ModEngine {
    /// Initializes both the Lua 5.4 host and the `wasmi` WASM host.
    pub fn new() -> Result<Self, ModError> {
        Ok(Self {
            lua: LuaModHost::new()?,
            wasm: WasmModHost::new(),
            active: RefCell::default(),
        })
    }

    /// Load a standalone Lua mod using its VFS path as its reload key.
    pub fn load_lua_from_vfs(&self, vfs: &VirtualFileSystem, path: &str) -> Result<(), ModError> {
        self.load_script(path, "entry.lua", &vfs.read(path)?)
    }

    /// Executes a [`ModManifest`]'s declared `script_entry_point` from the [`VirtualFileSystem`].
    ///
    /// Returns `Ok(true)` if an entry point was executed, or `Ok(false)` if the manifest declares none.
    pub fn run_manifest_entry_point(
        &self,
        vfs: &VirtualFileSystem,
        manifest: &ModManifest,
    ) -> Result<bool, ModError> {
        let Some(entry_point) = manifest.script_entry_point.as_deref() else {
            return Ok(false);
        };
        self.load_script_with_capabilities(
            &manifest.name,
            entry_point,
            &vfs.read(entry_point)?,
            manifest.capabilities.iter().copied(),
        )?;
        Ok(true)
    }

    /// Initialize a fresh instance before replacing the named mod in place.
    pub fn load_script(&self, name: &str, path: &str, bytes: &[u8]) -> Result<(), ModError> {
        self.load_script_with_capabilities(name, path, bytes, ModCapability::defaults())
    }

    /// Load an in-memory script with exactly the supplied permissions.
    pub fn load_script_with_capabilities(
        &self,
        name: &str,
        path: &str,
        bytes: &[u8],
        capabilities: impl IntoIterator<Item = ModCapability>,
    ) -> Result<(), ModError> {
        let params = ParamOverrideRegistry::new(name, capabilities);
        let script = match path.rsplit_once('.').map(|(_, ext)| ext) {
            Some("lua") => {
                let lua = LuaModHost::with_params(params.clone())?;
                lua.exec(&String::from_utf8(bytes.to_vec())?)?;
                Script::Lua(lua)
            }
            Some("wasm" | "wat") => {
                Script::Wasm(Box::new(self.wasm.instantiate(bytes, params.clone())?))
            }
            _ => return Err(ModError::UnsupportedEntryPoint(path.into())),
        };
        let mut candidate = ActiveMod {
            name: name.into(),
            script,
            params,
        };
        candidate.dispatch(Event::Init)?;
        if let Script::Lua(lua) = &candidate.script {
            self.lua.select(lua);
        }
        let mut active = self.active.borrow_mut();
        if let Some(slot) = active.iter_mut().find(|m| m.name == name) {
            *slot = candidate
        } else {
            active.push(candidate)
        }
        Ok(())
    }

    pub fn registry(&self, name: &str) -> Option<ParamOverrideRegistry> {
        self.active
            .borrow()
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.params.clone())
    }

    pub fn param_override(&self, table: &str, row: i32, field: &str) -> Option<f64> {
        self.active
            .borrow()
            .iter()
            .rev()
            .find_map(|m| m.params.get(table, row, field))
    }

    pub fn on_tick(&self, dt_secs: f64) -> Result<(), ModError> {
        for m in self.active.borrow_mut().iter_mut() {
            m.dispatch(Event::Tick(dt_secs))?;
        }
        Ok(())
    }

    pub fn on_map_load(&self, map_id: &str) -> Result<(), ModError> {
        for m in self.active.borrow_mut().iter_mut() {
            m.dispatch(Event::Map(map_id))?;
        }
        Ok(())
    }

    pub fn on_damage_calc(
        &self,
        attacker_id: i32,
        defender_id: i32,
        mut damage: f64,
    ) -> Result<f64, ModError> {
        if !damage.is_finite() {
            return Err(ModError::InvalidDamage);
        }
        for m in self.active.borrow_mut().iter_mut() {
            if let Some(value) = m.dispatch(Event::Damage(attacker_id, defender_id, damage))? {
                damage = value;
            }
        }
        Ok(damage)
    }
}

#[cfg(test)]
mod tests {
    use ds2_vfs::MemorySource;

    use super::*;

    #[test]
    fn runs_manifest_lua_entry_point_from_vfs() {
        let manifest = ModManifest::from_toml_str(
            r#"
                name = "Test Script Mod"
                version = "0.1.0"
                author = "ds2-rs"
                script_entry_point = "scripts/init.lua"
            "#,
        )
        .unwrap();

        let mut mod_src = MemorySource::new("test-script-mod");
        mod_src
            .insert(
                "scripts/init.lua",
                b"loaded_agility = ds2.compute_agility(10, 32)".to_vec(),
            )
            .unwrap();

        let mut vfs = VirtualFileSystem::new();
        vfs.mount(100, mod_src);

        let engine = ModEngine::new().unwrap();
        assert!(engine.run_manifest_entry_point(&vfs, &manifest).unwrap());
        assert_eq!(
            engine.lua.eval_i64("loaded_agility").unwrap(),
            i64::from(ds2_core::DerivedStats::compute_agility(10, 32))
        );
    }
}

#[cfg(test)]
mod lifecycle;
