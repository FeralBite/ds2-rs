//! Dual Lua 5.4 and WebAssembly (`wasmi`) modding runtime for `ds2-rs`.

pub mod lua;
pub mod wasm;

use ds2_vfs::{VfsError, VirtualFileSystem};
use thiserror::Error;

pub use ds2_vfs::{LoadOrder, LoadedMod, ModDependency, ModManifest};
pub use lua::LuaModHost;
pub use wasm::WasmModHost;

/// Errors emitted by the Lua or WASM modding hosts.
#[derive(Debug, Error)]
pub enum ModError {
    #[error("Lua runtime error: {0}")]
    Lua(#[from] mlua::Error),

    #[error("WASM runtime error: {0}")]
    Wasm(#[from] wasmi::Error),

    #[error("VFS error loading mod asset: {0}")]
    Vfs(#[from] VfsError),

    #[error("mod script is not valid UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),

    #[error("unsupported script entry point extension '{0}'")]
    UnsupportedEntryPoint(String),
}

/// Combined modding engine exposing both Lua scripting and sandboxed WASM execution.
pub struct ModEngine {
    pub lua: LuaModHost,
    pub wasm: WasmModHost,
}

impl ModEngine {
    /// Initializes both the Lua 5.4 host and the `wasmi` WASM host.
    pub fn new() -> Result<Self, ModError> {
        Ok(Self {
            lua: LuaModHost::new()?,
            wasm: WasmModHost::new(),
        })
    }

    /// Reads a Lua script from the [`VirtualFileSystem`] and executes it in the Lua host.
    pub fn load_lua_from_vfs(&self, vfs: &VirtualFileSystem, path: &str) -> Result<(), ModError> {
        let bytes = vfs.read(path)?;
        let script = String::from_utf8(bytes)?;
        self.lua.exec(&script)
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
        if entry_point.ends_with(".lua") {
            self.load_lua_from_vfs(vfs, entry_point)?;
            Ok(true)
        } else {
            Err(ModError::UnsupportedEntryPoint(entry_point.to_owned()))
        }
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
            .insert("scripts/init.lua", b"loaded_agility = ds2.compute_agility(10, 32)".to_vec())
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
