# ds2-mod scripting SDK

[Hello Majula](../examples/mods/hello_majula) logs each map ID and multiplies damage by 1.25. Run its headless test from the workspace root with `cargo test -p ds2-mod --locked example_runs_from_manifest`. It loads both shipped manifests and scripts through an in-memory VFS. Hello Majula turns 80 damage into 100. [WASM Damage Tweak](../examples/mods/wasm_damage_tweak) then multiplies that result by 1.5 to produce 150. No game installation is required.

The app loads manifest entry points at startup. The SDK dispatches initialization on load. Tick, map and damage events require calls from the embedding application. Gameplay also needs to consult the override registry. Those integrations are pending in the app and combat loop.

## Install and order mods

Copy both example folders under `$DS2_GAME_DIR/mods/`. Hello Majula’s `mod.toml` contains these fields.

```toml
name = "Hello Majula"
version = "1.0.0"
author = "ds2-rs"
script_entry_point = "scripts/hello_majula.lua"
capabilities = ["Log", "MapHook", "DamageHook"]
```

Use a unique manifest name. The runtime uses it to identify replacements. The parser accepts flat keys or a `[mod]` table. Supply name, version and author as strings. Optional `dependencies = ["Framework"]` lists dependencies by name. Place dependencies before dependents. Omit the entry point for asset-only mods. Supported script suffixes are `.lua`, `.wasm` and `.wat`.

In `mods/load_order.toml`, list **folder names** in execution order. Include any other mods you want enabled.

```toml
mods = ["hello_majula", "wasm_damage_tweak"]
```

With this file, only listed folders load. Without it, the VFS mounts immediate mod folders in sorted order. Each folder is a VFS root. To replace `map/example.bin`, put your file at `mods/hello_majula/map/example.bin`. Use relative paths without parent traversal. Later folders win collisions and all mod layers outrank base assets. Script paths also resolve through this shared VFS, so use a unique filename to avoid shadowing another entry point.

## Capabilities

Declare permissions next to `script_entry_point`, either at the top level or in `[mod]`. The SDK grants exactly the listed permissions. Review the list before enabling a mod. Names are case-sensitive and unknown names fail manifest parsing.

| Name | Permitted operation |
| --- | --- |
| `Log` | Write messages with Lua `ds2.log` |
| `TickHook` | Register and run `on_tick` |
| `MapHook` | Register and run `on_map_load` |
| `DamageHook` | Register and run `on_damage_calc` |
| `ParamWrite` | Call `ds2.override_param` or change the mod’s registry with `register` or `reload` |

Older manifests still parse. Omitting `capabilities` grants only `Log`. An explicit `capabilities = []` grants nothing. Initialization, version queries and pure stat helpers remain available. Add the relevant permissions to older scripts before loading restricted hooks or writing overrides.

Lua checks global hook assignments, including assignments made after initialization. WASM checks exports before the start function. Both hosts check override calls even during initialization. A denial returns `ModError::PermissionDenied { owner, capability }` directly and prevents the operation. A failed replacement leaves the previous mod active.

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

## Write and test a WAT mod

Create `wasm_damage_tweak/mod.toml` alongside the Lua mod. Only the damage hook is needed.

```toml
name = "WASM Damage Tweak"
version = "1.0.0"
author = "ds2-rs"
script_entry_point = "scripts/wasm_damage_tweak.wat"
capabilities = ["DamageHook"]
```

Save the following module in `wasm_damage_tweak/scripts/wasm_damage_tweak.wat`. The third argument (index 2) holds the current damage. The two actor IDs are unused.

```wat
(module
  (func (export "on_damage_calc") (param i32 i32 f64) (result f64)
    local.get 2
    f64.const 1.5
    f64.mul))
```

`wasmi` reads WAT directly. For a compiled module, change the entry point to the corresponding `.wasm` file and keep the export signature. Run `cargo test -p ds2-mod --locked example_runs_from_manifest` from the workspace root. If you change the multiplier in the shipped example, update the expected product in `crates/ds2-mod/src/lifecycle.rs`.

Lua provides `ds2.log(message)` through tracing, `ds2.engine_version()`, `ds2.compute_agility(atn, adp)` and `ds2.roll_iframes_60fps(agility)`. WASM can import `ds2.api_version() -> i32` (currently 1).

## PARAM overrides

Declare `ParamWrite` for the following examples. Each mod owns a `ParamOverrideRegistry`. An override replaces a numeric field in memory. The following names and row are illustrative. The registry does not validate game schemas or write base files.

```lua
function on_init()
    ds2.override_param("Weapon", 42, "stamina_cost", 12.5)
end
```

WASM can import `ds2.override_param(table_ptr, table_len, row, field_ptr, field_len, value) -> ()`. The first five arguments are `i32` and the value is `f64`. Export linear memory as `memory`. Pass UTF-8 byte offsets and lengths excluding terminators. Invalid ranges trap.

Keys use case-sensitive, nonblank table and field names of up to 128 UTF-8 bytes each and a signed 32-bit row. Values must be finite. Each mod can register up to 4,096 distinct keys. Repeating a key replaces its value. Later mods take precedence.

## Embedding and reloading

Create a `ModEngine` and call `run_manifest_entry_point(&vfs, manifest)` for each mounted manifest in order. It returns `Ok(false)` for an absent entry point. For in-memory scripts use `load_script(name, path, bytes)`. The path selects the language. This loader grants only `Log`. Use `load_script_with_capabilities` to supply an explicit set.

```rust
use ds2_mod::{ModCapability, ModEngine, ModError};

fn simulate() -> Result<(), ModError> {
    let engine = ModEngine::new()?;
    engine.load_script_with_capabilities(
        "Balance", "balance.lua", b"function on_init() end", [ModCapability::ParamWrite],
    )?;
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

`ParamOverrideRegistry::default()` creates an empty, read-only registry. Use `ParamOverrideRegistry::new("Balance", [ModCapability::ParamWrite])` for a writable standalone registry. Clones share writes. `reload` validates the full replacement before committing it. Omitted keys fall back to earlier mods or the caller's base value. Pass an empty array to clear a layer.

To hot-reload a script, call the loader again with the same name. A successful load replaces the VM and registry in the original slot. Reacquire registry handles afterward. A load or initialization error leaves the previous instance active. The host decides when to reload.

## Limits and errors

Lua accepts text chunks with restricted base functions and the table, string, math and UTF-8 libraries. File access, package loading and protected calls are disabled. Each Lua VM has an 8 MiB allocation limit and a 500,000-instruction hook per invocation. WASM has no WASI imports, one linear memory up to 8 MiB, one table up to 65,536 elements and 500,000 fuel units per start or call.

Handle `Result` at the embedding boundary. A failing event stops dispatch. Apart from permission denials, callback failures return `ModError::Hook` with the mod name, hook and underlying error. Changes from already executed callbacks persist. Script parsing and instantiation can also return Lua or WASM errors before initialization.
