//! Dual Lua 5.4 and WebAssembly (`wasmi`) modding runtime for `ds2-rs`.

pub mod lua;
pub mod wasm;

use ds2_vfs::{VfsError, VirtualFileSystem};
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
}

/// Declarative metadata for an installed `ds2-rs` mod package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub priority: i32,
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
}
