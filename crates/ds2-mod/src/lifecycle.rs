use super::*;
use ds2_vfs::MemorySource;

#[test]
fn example_runs_from_manifest() {
    let manifest =
        ModManifest::from_toml_str(include_str!("../../../examples/mods/hello_majula/mod.toml"))
            .unwrap();
    let mut src = MemorySource::new("example");
    src.insert(
        "scripts/hello_majula.lua",
        include_bytes!("../../../examples/mods/hello_majula/scripts/hello_majula.lua").to_vec(),
    )
    .unwrap();
    let mut vfs = VirtualFileSystem::new();
    vfs.mount(1, src);
    let engine = ModEngine::new().unwrap();
    assert!(engine.run_manifest_entry_point(&vfs, &manifest).unwrap());
    engine.on_map_load("m10_04_00_00").unwrap();
    assert_eq!(engine.on_damage_calc(1, 2, 80.).unwrap(), 100.);
}

#[test]
fn persistent_mixed_hooks_chain_in_load_order() {
    let engine = ModEngine::new().unwrap();
    engine
        .load_script(
            "add",
            "a.lua",
            br#"
        function on_init() count = 1 end
        function on_tick(dt) count = count + dt end
        function on_map_load(id) assert(id == "m10_04_00_00") end
        function on_damage_calc(a,d,n) assert(a==7 and d==8) return n+count end
    "#,
        )
        .unwrap();
    engine
        .load_script(
            "multiply",
            "b.wat",
            br#"(module
        (import "ds2" "override_param" (func $set (param i32 i32 i32 i32 i32 f64)))
        (memory (export "memory") 1)
        (data (i32.const 0) "WeaponCost")
        (global $scale (mut f64) (f64.const 0))
        (func (export "on_init")
            f64.const 2 global.set $scale
            i32.const 0 i32.const 6 i32.const 9 i32.const 6 i32.const 4 f64.const 5 call $set)
        (func (export "on_tick") (param f64)
            global.get $scale local.get 0 f64.add global.set $scale)
        (func (export "on_map_load") (param i32)
            local.get 0 i32.const 0x0a040000 i32.ne if unreachable end
            global.get $scale f64.const 4 f64.add global.set $scale)
        (func (export "on_damage_calc") (param i32 i32 f64) (result f64)
            local.get 2 global.get $scale f64.mul))"#,
        )
        .unwrap();
    engine.on_tick(0.5).unwrap();
    engine.on_map_load("m10_04_00_00").unwrap();
    assert_eq!(engine.on_damage_calc(7, 8, 10.).unwrap(), 11.5 * 6.5);
    assert_eq!(engine.param_override("Weapon", 9, "Cost"), Some(5.));
}

#[test]
fn replacement_preserves_priority_and_discards_stale_state() {
    let engine = ModEngine::new().unwrap();
    engine
        .load_script("a", "a.lua", b"ds2.override_param('W',1,'cost',2); old=1")
        .unwrap();
    engine
        .load_script(
            "b",
            "b.lua",
            b"assert(old==nil); ds2.override_param('W',1,'cost',3)",
        )
        .unwrap();
    let get = || engine.param_override("W", 1, "cost");
    let reg = engine.registry("b").unwrap();
    assert!(
        reg.reload([("W", 1, "cost", 4.), ("W", 1, "bad", f64::NAN)])
            .is_err()
    );
    assert_eq!(get(), Some(3.));
    reg.reload([("W", 1, "cost", 5.)]).unwrap();
    assert!(
        engine
            .load_script("b", "b.lua", b"function on_init() error('reject') end")
            .is_err()
    );
    assert_eq!(get(), Some(5.));
    engine
        .load_script(
            "a",
            "a.lua",
            b"assert(old==nil); ds2.override_param('W',1,'cost',4)",
        )
        .unwrap();
    assert_eq!(get(), Some(5.));
    engine.load_script("b", "b.lua", b"").unwrap();
    assert_eq!(get(), Some(4.));
}

#[test]
fn faults_are_bounded_and_identify_the_hook() {
    let engine = ModEngine::new().unwrap();
    assert!(engine.load_script("bad", "a.lua", b"function (").is_err());
    assert!(engine.load_script("bad", "a.wasm", b"invalid").is_err());
    engine.load_script("bad","a.lua",b"assert(io==nil and os==nil and require==nil and loadfile==nil); function on_damage_calc() return 0/0 end; function on_tick() while true do end end").unwrap();
    assert!(matches!(
        engine.on_damage_calc(0, 1, 2.),
        Err(ModError::Hook {
            hook: "on_damage_calc",
            ..
        })
    ));
    assert!(matches!(
        engine.on_tick(1.),
        Err(ModError::Hook {
            hook: "on_tick",
            ..
        })
    ));
    engine
        .load_script(
            "bad",
            "a.wat",
            br#"(module (func (export "on_tick") (param f64) (loop br 0)))"#,
        )
        .unwrap();
    assert!(matches!(
        engine.on_tick(1.),
        Err(ModError::Hook {
            hook: "on_tick",
            ..
        })
    ));
}

#[test]
fn excessive_memory_requests_fail_without_losing_the_previous_script() {
    let engine = ModEngine::new().unwrap();
    engine
        .load_script(
            "test",
            "small.lua",
            b"function on_damage_calc(a,d,n) return n+1 end",
        )
        .unwrap();
    assert!(matches!(
        engine.load_script(
            "test",
            "big.lua",
            b"payload = string.rep('x', 9 * 1024 * 1024)"
        ),
        Err(ModError::Lua(_))
    ));
    assert!(matches!(
        engine.load_script("test", "big.wat", b"(module (memory 129))"),
        Err(ModError::Wasm(_))
    ));
    assert_eq!(engine.on_damage_calc(1, 2, 5.0).unwrap(), 6.0);
}
