# ds2-rs

A clean-room engine rewrite for *Dark Souls II: Scholar of the First Sin* written in Rust.

## Legal & Clean-Room Notice

This repository contains **no copyrighted game assets, decompiled machine code, or proprietary decryption keys**. You must supply your own legally owned retail installation of *Dark Souls II: Scholar of the First Sin* by setting the `DS2_GAME_DIR` environment variable.

## Workspace Architecture

- `crates/ds2-vfs` — Virtual file system and priority-layered mod override loader.
- `crates/ds2-formats` — Clean-room binary parsers for FromSoftware and Morpheme formats (`BDT`/`BHD`, `BND4`, `PARAM`, `FMG`, `TPF`, `FLVER`, `Morpheme`).
- `crates/ds2-core` — Clean-room RPG math (Agility, i-frames, Powerstance), character state machines, and combat resolution.
- `crates/ds2-render` — Cross-platform `wgpu` rendering backend and camera/scene uniform structures.
- `crates/ds2-mod` — Sandboxed Lua 5.4 (`mlua`) and WebAssembly (`wasmi`) modding hosts.
- `crates/ds2-app` — Application entry point reading `DS2_GAME_DIR` and bootstrapping engine subsystems.

## Quickstart

```bash
# Run the test suite
cargo test --workspace

# Launch ds2-app against a local Dark Souls II: Scholar of the First Sin install
DS2_GAME_DIR="/path/to/Dark Souls II Scholar of the First Sin" cargo run -p ds2-app
```

See [STATE.md](./STATE.md) for current implementation progress and known discrepancies.
