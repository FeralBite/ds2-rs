//! Lua 5.4 scripting host backed by `mlua`.

use crate::{Event, ModCapability, ParamOverrideRegistry};
use ds2_core::DerivedStats;
use mlua::{Function, HookTriggers, Lua, StdLib, Table, Value, chunk::ChunkMode};
use std::cell::RefCell;

use crate::ModError;

/// Sandboxed Lua 5.4 VM exposing core `ds2` engine helpers to mod scripts.
#[derive(Clone)]
pub struct LuaModHost {
    vm: RefCell<Vm>,
}

#[derive(Clone)]
struct Vm {
    lua: Lua,
    params: ParamOverrideRegistry,
}

impl LuaModHost {
    /// Creates a new Lua 5.4 VM and registers the `ds2` global API table.
    pub fn new() -> Result<Self, ModError> {
        Self::with_params(ParamOverrideRegistry::default())
    }

    pub(crate) fn with_params(params: ParamOverrideRegistry) -> Result<Self, ModError> {
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8,
            Default::default(),
        )?;
        lua.set_memory_limit(8 * 1024 * 1024)?;
        // Prevent file access, bytecode loading and catching instruction-limit errors.
        for name in [
            "dofile",
            "loadfile",
            "load",
            "pcall",
            "xpcall",
            "setmetatable",
            "getmetatable",
        ] {
            lua.globals().set(name, Value::Nil)?;
        }
        // Guard both normal assignments and rawset, including during callbacks.
        let policy = params.clone();
        let checked_set =
            lua.create_function(move |lua, (table, key, value): (Table, Value, Value)| {
                if table == lua.globals()
                    && !value.is_nil()
                    && let Value::String(name) = &key
                    && let Ok(name) = name.to_str()
                {
                    policy.check_hook(&name).map_err(mlua::Error::external)?;
                }
                table.raw_set(key, value)?;
                Ok(table)
            })?;
        lua.globals().set("rawset", checked_set.clone())?;
        let globals_meta = lua.create_table()?;
        globals_meta.set("__newindex", checked_set)?;
        lua.globals().set_metatable(Some(globals_meta))?;

        // Lua's built-in output functions must respect the same policy as ds2.log.
        if params.require(ModCapability::Log).is_err() {
            for name in ["print", "warn"] {
                let policy = params.clone();
                lua.globals().set(
                    name,
                    lua.create_function(move |_, ()| {
                        policy
                            .require(ModCapability::Log)
                            .map_err(mlua::Error::external)
                    })?,
                )?;
            }
        }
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

        lua.globals().set("ds2", ds2.clone())?;
        let policy = params.clone();
        ds2.set(
            "log",
            lua.create_function(move |_, message: String| {
                policy
                    .require(ModCapability::Log)
                    .map_err(mlua::Error::external)?;
                tracing::info!(target:"ds2_mod::lua","{message}");
                Ok(())
            })?,
        )?;
        let registry = params.clone();
        ds2.set(
            "override_param",
            lua.create_function(
                move |_, (table, row, field, value): (String, i32, String, f64)| {
                    registry
                        .register(&table, row, &field, value)
                        .map_err(mlua::Error::external)
                },
            )?,
        )?;
        Ok(Self {
            vm: RefCell::new(Vm { lua, params }),
        })
    }

    pub(crate) fn select(&self, host: &Self) {
        self.vm.replace(host.vm.borrow().clone());
    }

    fn budget(&self) -> Result<Lua, ModError> {
        let lua = self.vm.borrow().lua.clone();
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(500_000),
            |_, _| Err(mlua::Error::runtime("instruction limit exceeded")),
        )?;
        Ok(lua)
    }

    pub(crate) fn dispatch(&self, event: Event) -> Result<Option<f64>, ModError> {
        let lua = self.budget()?;
        let Some(f) = lua.globals().raw_get::<Option<Function>>(event.name())? else {
            return Ok(None);
        };
        self.vm.borrow().params.check_hook(event.name())?;
        match event {
            Event::Init => f.call::<()>(())?,
            Event::Tick(dt) => f.call::<()>(dt)?,
            Event::Map(id) => f.call::<()>(id)?,
            Event::Damage(a, d, n) => {
                return match f.call::<Value>((a, d, n))? {
                    Value::Integer(v) => Ok(Some(v as f64)),
                    Value::Number(v) => Ok(Some(v)),
                    _ => Err(ModError::InvalidDamage),
                };
            }
        }
        Ok(None)
    }

    /// Executes a Lua mod script chunk.
    pub fn exec(&self, script: &str) -> Result<(), ModError> {
        self.budget()?
            .load(script)
            .set_mode(ChunkMode::Text)
            .exec()?;
        Ok(())
    }

    /// Evaluates a Lua expression returning an `i64`.
    pub fn eval_i64(&self, expr: &str) -> Result<i64, ModError> {
        Ok(self.budget()?.load(expr).set_mode(ChunkMode::Text).eval()?)
    }

    /// Invokes a named global Lua function taking no arguments and returning `String`.
    pub fn call_hook_str(&self, fn_name: &str) -> Result<String, ModError> {
        self.vm.borrow().params.check_hook(fn_name)?;
        let func: Function = self.budget()?.globals().get(fn_name)?;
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
        assert!(
            host.call_hook_str("on_init")
                .unwrap()
                .starts_with("ds2-lua:")
        );
    }
}
