use crate::{LuaModHost, ModCapability, ModError, ParamOverrideRegistry, wasm::WasmScript};

pub(crate) const RESTRICTED_HOOKS: [(&str, ModCapability); 3] = [
    ("on_tick", ModCapability::TickHook),
    ("on_map_load", ModCapability::MapHook),
    ("on_damage_calc", ModCapability::DamageHook),
];

impl ParamOverrideRegistry {
    pub(crate) fn check_hook(&self, name: &str) -> Result<(), ModError> {
        for (hook, capability) in RESTRICTED_HOOKS {
            if hook == name {
                return self.require(capability);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Event<'a> {
    Init,
    Tick(f64),
    Damage(i32, i32, f64),
    Map(&'a str),
}

impl Event<'_> {
    pub fn name(self) -> &'static str {
        match self {
            Self::Init => "on_init",
            Self::Tick(_) => "on_tick",
            Self::Damage(..) => "on_damage_calc",
            Self::Map(_) => "on_map_load",
        }
    }
}

pub(crate) enum Script {
    Lua(LuaModHost),
    Wasm(Box<WasmScript>),
}

pub(crate) struct ActiveMod {
    pub name: String,
    pub script: Script,
    pub params: ParamOverrideRegistry,
}

impl ActiveMod {
    pub fn dispatch(&mut self, event: Event) -> Result<Option<f64>, ModError> {
        match &mut self.script {
            Script::Lua(lua) => lua.dispatch(event),
            Script::Wasm(wasm) => wasm.dispatch(event),
        }
        .and_then(|result| {
            if result.is_some_and(|v| !v.is_finite()) {
                Err(ModError::InvalidDamage)
            } else {
                Ok(result)
            }
        })
        .map_err(|source| match source {
            ModError::PermissionDenied { .. } => source,
            _ => ModError::Hook {
                owner: self.name.clone(),
                hook: event.name(),
                source: Box::new(source),
            },
        })
    }
}
