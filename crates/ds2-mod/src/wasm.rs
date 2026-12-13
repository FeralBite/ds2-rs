//! WebAssembly mod runtime host backed by `wasmi`.

use wasmi::{Caller, Engine, Linker, Module, Store};

use crate::ModError;

/// Host state visible to instantiated WASM mod modules.
#[derive(Debug, Default)]
pub struct WasmHostState {
    pub api_version: i32,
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
            engine: Engine::default(),
        }
    }

    /// Compiles a WAT/WASM byte slice, links `ds2.api_version`, and invokes exported `export_fn() -> i32`.
    pub fn run_i32_export(&self, wasm_or_wat: &[u8], export_fn: &str) -> Result<i32, ModError> {
        let module = Module::new(&self.engine, wasm_or_wat)?;
        let mut store = Store::new(&self.engine, WasmHostState { api_version: 1 });
        let mut linker = Linker::new(&self.engine);

        linker
            .func_wrap(
                "ds2",
                "api_version",
                |caller: Caller<'_, WasmHostState>| -> i32 { caller.data().api_version },
            )
            .map_err(wasmi::Error::from)?;

        let instance = linker.instantiate_and_start(&mut store, &module)?;
        let func = instance.get_typed_func::<(), i32>(&store, export_fn)?;
        Ok(func.call(&mut store, ())?)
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
