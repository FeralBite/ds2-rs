//! Lua 5.4 scripting host backed by `mlua`.

use ds2_core::DerivedStats;
use mlua::{Function, Lua, Table};

use crate::ModError;

/// Sandboxed Lua 5.4 VM exposing core `ds2` engine helpers to mod scripts.
pub struct LuaModHost {
    lua: Lua,
}

impl LuaModHost {
    /// Creates a new Lua 5.4 VM and registers the `ds2` global API table.
    pub fn new() -> Result<Self, ModError> {
        let lua = Lua::new();
        let ds2: Table = lua.create_table()?;

        ds2.set(
            "engine_version",
            lua.create_function(|_, ()| Ok(env!("CARGO_PKG_VERSION").to_owned()))?,
        )?;
        ds2.set(
            "compute_agility",
            lua.create_function(|_, (atn, adp): (u32, u32)| {
                Ok(DerivedStats::compute_agility(atn, adp))
            })?,
        )?;
        ds2.set(
            "roll_iframes_60fps",
            lua.create_function(|_, agility: u32| Ok(DerivedStats::roll_iframes_60fps(agility)))?,
        )?;

        lua.globals().set("ds2", ds2)?;
        Ok(Self { lua })
    }

    /// Executes a Lua mod script chunk.
    pub fn exec(&self, script: &str) -> Result<(), ModError> {
        self.lua.load(script).exec()?;
        Ok(())
    }

    /// Evaluates a Lua expression returning an `i64`.
    pub fn eval_i64(&self, expr: &str) -> Result<i64, ModError> {
        Ok(self.lua.load(expr).eval()?)
    }

    /// Invokes a named global Lua function taking no arguments and returning `String`.
    pub fn call_hook_str(&self, fn_name: &str) -> Result<String, ModError> {
        let func: Function = self.lua.globals().get(fn_name)?;
        Ok(func.call(())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_script_calls_ds2_core_bindings() {
        let host = LuaModHost::new().unwrap();
        host.exec(
            r#"
            function on_init()
                return "ds2-lua:" .. ds2.engine_version()
            end
            agility_test = ds2.compute_agility(10, 32)
            iframes_test = ds2.roll_iframes_60fps(agility_test)
            "#,
        )
        .unwrap();

        let agility = host.eval_i64("agility_test").unwrap();
        let iframes = host.eval_i64("iframes_test").unwrap();
        assert!(agility >= 105);
        assert!(iframes >= 13);
        assert!(host.call_hook_str("on_init").unwrap().starts_with("ds2-lua:"));
    }
}
