//! WebAssembly mod runtime host backed by `wasmi`.

use wasmi::{Caller, Engine, Linker, Module, Store};

use crate::{Event, ModCapability, ModError, ParamOverrideRegistry, events::RESTRICTED_HOOKS};
use wasmi::{Config, Instance, StoreLimits, StoreLimitsBuilder, WasmParams, WasmResults};

const FUEL: u64 = 500_000;

pub(crate) struct WasmScript {
    store: Store<WasmHostState>,
    instance: Instance,
}

impl WasmScript {
    fn call<P: WasmParams, R: WasmResults>(&mut self, name: &str, args: P) -> Result<R, ModError> {
        self.store.data().params.check_hook(name)?;
        self.store.set_fuel(FUEL)?;
        let func = self.instance.get_typed_func::<P, R>(&self.store, name)?;
        Ok(func.call(&mut self.store, args)?)
    }

    pub fn dispatch(&mut self, event: Event) -> Result<Option<f64>, ModError> {
        let name = event.name();
        if self.instance.get_export(&self.store, name).is_none() {
            return Ok(None);
        }
        match event {
            Event::Init => self.call::<_, ()>(name, ())?,
            Event::Tick(dt) => self.call::<_, ()>(name, dt)?,
            Event::Damage(a, d, n) => return self.call(name, (a, d, n)).map(Some),
            Event::Map(id) => {
                let mut parts = id.trim_start_matches(['m', 'M']).split('_');
                let mut next = || {
                    parts
                        .next()
                        .and_then(|v| v.parse::<u8>().ok())
                        .ok_or(ModError::InvalidMap)
                };
                let packed = i32::from_be_bytes([next()?, next()?, next()?, next()?]);
                if parts.next().is_some() {
                    return Err(ModError::InvalidMap);
                }
                self.call::<_, ()>(name, packed)?;
            }
        }
        Ok(None)
    }
}

/// Host state visible to instantiated WASM mod modules.
#[derive(Debug, Default)]
pub struct WasmHostState {
    pub api_version: i32,
    limits: StoreLimits,
    params: ParamOverrideRegistry,
}

/// Sandboxed WebAssembly execution host using `wasmi`.
pub struct WasmModHost {
    engine: Engine,
}

impl Default for WasmModHost {
    fn default() -> Self {
        Self::new()
    }
}

impl WasmModHost {
    /// Creates a new `wasmi` engine instance.
    pub fn new() -> Self {
        Self {
            engine: Engine::new(Config::default().consume_fuel(true)),
        }
    }

    /// Compiles a WAT/WASM byte slice, links `ds2.api_version`, and invokes exported `export_fn() -> i32`.
    pub fn run_i32_export(&self, wasm_or_wat: &[u8], export_fn: &str) -> Result<i32, ModError> {
        self.instantiate(wasm_or_wat, ParamOverrideRegistry::default())?
            .call(export_fn, ())
    }

    pub(crate) fn instantiate(
        &self,
        wasm_or_wat: &[u8],
        params: ParamOverrideRegistry,
    ) -> Result<WasmScript, ModError> {
        let module = Module::new(&self.engine, wasm_or_wat)?;
        // Check exports before the module start function can run.
        for (name, capability) in RESTRICTED_HOOKS {
            if module.get_export(name).is_some() {
                params.require(capability)?;
            }
        }
        let mut store = Store::new(
            &self.engine,
            WasmHostState {
                api_version: 1,
                params,
                limits: StoreLimitsBuilder::new()
                    .memory_size(8 * 1024 * 1024)
                    .memories(1)
                    .tables(1)
                    .table_elements(65536)
                    .build(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(FUEL)?;
        let mut linker = Linker::new(&self.engine);

        linker
            .func_wrap(
                "ds2",
                "api_version",
                |caller: Caller<'_, WasmHostState>| -> i32 { caller.data().api_version },
            )
            .map_err(wasmi::Error::from)?;

        linker
            .func_wrap(
                "ds2",
                "override_param",
                move |caller: Caller<'_, WasmHostState>,
                      tp: i32,
                      tl: i32,
                      row: i32,
                      fp: i32,
                      fl: i32,
                      value: f64|
                      -> Result<(), wasmi::Error> {
                    let params = &caller.data().params;
                    params
                        .require(ModCapability::ParamWrite)
                        .map_err(wasmi::Error::host)?;
                    let memory = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .ok_or_else(|| wasmi::Error::new("missing exported memory"))?;
                    let data = memory.data(&caller);
                    let read = |ptr: i32, len: i32| {
                        data.get(ptr as usize..)
                            .and_then(|s| s.get(..len as usize))
                            .filter(|s| s.len() <= 128)
                            .and_then(|s| std::str::from_utf8(s).ok())
                            .ok_or_else(|| wasmi::Error::new("invalid PARAM string"))
                    };
                    params
                        .register(read(tp, tl)?, row, read(fp, fl)?, value)
                        .map_err(|e| wasmi::Error::new(e.to_string()))
                },
            )
            .map_err(wasmi::Error::from)?;
        let instance = linker.instantiate_and_start(&mut store, &module)?;
        Ok(WasmScript { store, instance })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executes_wat_module_with_ds2_host_import() {
        let wat = br#"
            (module
              (import "ds2" "api_version" (func $api_version (result i32)))
              (func (export "mod_main") (result i32)
                call $api_version
                i32.const 41
                i32.add))
        "#;

        let host = WasmModHost::new();
        let result = host.run_i32_export(wat, "mod_main").unwrap();
        assert_eq!(result, 42);
    }
}
