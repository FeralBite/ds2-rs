# ds2-mod scripting SDK

[Hello Majula](../examples/mods/hello_majula) logs each map ID and multiplies damage by 1.25. Run its headless test from the workspace root with `cargo test -p ds2-mod --locked example_runs_from_manifest`. It loads the shipped manifest and script into a memory VFS and checks that 80 damage becomes 100. No game installation is required.

The app loads manifest entry points at startup. The SDK dispatches initialization on load. Tick, map and damage events require calls from the embedding application. Gameplay also needs to consult the override registry. Those integrations are pending in the app and combat loop.

## Install and order mods

Copy the example folder to `$DS2_GAME_DIR/mods/hello_majula/`. Its `mod.toml` contains these fields.

```toml
name = "Hello Majula"
version = "1.0.0"
author = "ds2-rs"
script_entry_point = "scripts/hello_majula.lua"
```

Use a unique manifest name. The runtime uses it to identify replacements. The parser accepts flat keys or a `[mod]` table. Supply name, version and author as strings. Optional `dependencies = ["Framework"]` lists dependencies by name. Place dependencies before dependents. Omit the entry point for asset-only mods. Supported script suffixes are `.lua`, `.wasm` and `.wat`.

In `mods/load_order.toml`, list **folder names** in execution order. Include any other mods you want enabled.

```toml
mods = ["hello_majula"]
```

With this file, only listed folders load. Without it, the VFS mounts immediate mod folders in sorted order. Each folder is a VFS root. To replace `map/example.bin`, put your file at `mods/hello_majula/map/example.bin`. Use relative paths without parent traversal. Later folders win collisions and all mod layers outrank base assets. Script paths also resolve through this shared VFS, so use a unique filename to avoid shadowing another entry point.

## Lifecycle

Define any subset of the following Lua globals or WASM exports. Each mod retains its own globals between calls.

| Lua 5.4 | WASM signature | When called |
| --- | --- | --- |
| `on_init()` | `on_init() -> ()` | Once after the Lua chunk or WASM start function, including reloads |
| `on_tick(dt_secs)` | `on_tick(f64) -> ()` | Each host tick, with elapsed seconds |
| `on_damage_calc(attacker_id, defender_id, base_damage)` | `on_damage_calc(i32, i32, f64) -> f64` | In load order, with the previous hook's result |
| `on_map_load(map_id)` | `on_map_load(i32) -> ()` | When the host reports a loaded map |

Lua receives integer actor IDs and a string map ID. WASM receives the four decimal map components packed as bytes, most significant first. For example, `m10_04_00_00` becomes `0x0a040000`. Damage hooks must return a finite number. Missing hooks pass damage through unchanged. Adding 5 then doubling turns 10 into 30. Reversing the order gives 25.

```lua
function on_map_load(map_id)
    ds2.log("Entered " .. map_id)
end

function on_damage_calc(attacker_id, defender_id, base_damage)
    return base_damage * 1.25
end
```

The equivalent damage hook in WAT uses the third argument.

```wat
(module
  (func (export "on_damage_calc") (param i32 i32 f64) (result f64)
    local.get 2
    f64.const 1.25
    f64.mul))
```

Lua provides `ds2.log(message)` through tracing, `ds2.engine_version()`, `ds2.compute_agility(atn, adp)` and `ds2.roll_iframes_60fps(agility)`. WASM can import `ds2.api_version() -> i32` (currently 1).

## PARAM overrides

Each mod owns a `ParamOverrideRegistry`. An override replaces a numeric field in memory. The following names and row are illustrative. The registry does not validate game schemas or write base files.

```lua
function on_init()
    ds2.override_param("Weapon", 42, "stamina_cost", 12.5)
end
```

WASM can import `ds2.override_param(table_ptr, table_len, row, field_ptr, field_len, value) -> ()`. The first five arguments are `i32` and the value is `f64`. Export linear memory as `memory`. Pass UTF-8 byte offsets and lengths excluding terminators. Invalid ranges trap.

Keys use case-sensitive, nonblank table and field names of up to 128 UTF-8 bytes each and a signed 32-bit row. Values must be finite. Each mod can register up to 4,096 distinct keys. Repeating a key replaces its value. Later mods take precedence.

## Embedding and reloading

Create a `ModEngine` and call `run_manifest_entry_point(&vfs, manifest)` for each mounted manifest in order. It returns `Ok(false)` for an absent entry point. For in-memory scripts use `load_script(name, path, bytes)`. The path selects the language.

```rust
use ds2_mod::{ModEngine, ModError};

fn simulate() -> Result<(), ModError> {
    let engine = ModEngine::new()?;
    engine.load_script("Balance", "balance.lua", b"function on_init() end")?;
    engine.on_map_load("m10_04_00_00")?;
    engine.on_tick(1.0 / 60.0)?;
    let damage = engine.on_damage_calc(7, 8, 80.0)?;
    assert_eq!(damage, 80.0);

    if let Some(params) = engine.registry("Balance") {
        params.register("Weapon", 42, "stamina_cost", 12.5)?;
        assert_eq!(params.get("Weapon", 42, "stamina_cost"), Some(12.5));
        params.reload([("Weapon", 42, "scaling", 1.2)])?;
    }
    let cost = engine.param_override("Weapon", 42, "stamina_cost").unwrap_or(20.0);
    assert_eq!(cost, 20.0);
    Ok(())
}
```

`ParamOverrideRegistry::default()` creates an empty registry. Clones share writes. `reload` validates the full replacement before committing it. Omitted keys fall back to earlier mods or the caller's base value. Pass an empty array to clear a layer.

To hot-reload a script, call the loader again with the same name. A successful load replaces the VM and registry in the original slot. Reacquire registry handles afterward. A load or initialization error leaves the previous instance active. The host decides when to reload.

## Limits and errors

Lua accepts text chunks with restricted base functions and the table, string, math and UTF-8 libraries. File access, package loading and protected calls are disabled. Each Lua VM has an 8 MiB allocation limit and a 500,000-instruction hook per invocation. WASM has no WASI imports, one linear memory up to 8 MiB, one table up to 65,536 elements and 500,000 fuel units per start or call.

Handle `Result` at the embedding boundary. A failing event stops dispatch and returns `ModError::Hook` with the mod name, hook and underlying error. Changes from already executed callbacks persist. Script parsing and instantiation can also return Lua or WASM errors before initialization.
