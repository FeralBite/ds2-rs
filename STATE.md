# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 1 — Retail Archive & Container Loading** (`ds2-vfs` priority VFS, `DS2_GAME_DIR` + `GameDataEbl.bhd`/`.bdt` archive mounting, `mods/load_order.toml` override layering, and `mod.toml` manifest parsing complete)
- **Next Target**: **Phase 1 (cont.) — RSA Decryption & Container Extraction** (RSA `BHD5` key injection, `DCX` decompression, full `BND4` entry extraction, and `PARAM`/`FMG` record decoding)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Phase 1 Implemented & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive fallback), `MemorySource`, clean-room `BhdBdtSource` (`BHD5` prime-37 hash index + streaming `.bdt` reads), priority-sorted `VirtualFileSystem` (`mods/load_order.toml` Layer 1 over `DS2_GAME_DIR` Layer 2), `mod.toml` manifest parser & dependency validation | Wire decrypted/key-injected retail RSA `BHD5` headers and optional `DCX` decompression pass-through |
| `ds2-formats` | **Scaffolded & Tested** | Bounds-checked `BinaryCursor`; header/table parsers for `BHD5`/`BDF4` (`bhd_bdt`), `BND4`, `PARAM`, `FMG` (UTF-16LE), `TPF`, `FLVER`, and Morpheme (`NMB1`) | `DCX` decompression, `BND4` file entry slicing, full `FLVER` vertex/material/bone decoding, and `PARAMDEF` typed field readers |
| `ds2-core` | **Scaffolded & Tested** | `Attributes`, `DerivedStats` (Agility, 60 FPS roll i-frames, 1.5x Powerstance check), deterministic 60 Hz `CharacterStateMachine`, `DamagePacket` / `DefenseProfile` / `resolve_hit` | Weapon scaling curves, equip-load roll distance/stamina regen penalties, poise regeneration timers |
| `ds2-render` | **Scaffolded & Tested** | `wgpu` headless initialization with `Backends::NOOP` CI fallback, 16-byte aligned `CameraUniform` (`bytemuck` + `glam`) | Windowed `winit` surface swapchain, depth buffer, `FLVER` mesh & `TPF` DDS texture GPU upload |
| `ds2-mod` | **Phase 1 Wired & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports; `ds2-vfs` `ModManifest` integration & `script_entry_point` execution from VFS | Lifecycle hooks (`on_tick`, `on_hit`), WASM script entry points, and hot-reload support |
| `ds2-app` | **Phase 1 Wired & Tested** | `DS2_GAME_DIR` resolution (direct `Game/` or Steam parent layout), `VirtualFileSystem::mount_game_dir` + `mount_mods_dir` (`load_order.toml` & `mod.toml` entry points), archive probing, subsystem bootstrap | Main simulation/render loop and interactive debug overlay |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Completed)*
2. **Phase 1 — Retail Asset Pipeline**: `ds2-vfs` priority VFS, `GameDataEbl.bhd`/`.bdt` archive source, `mods/load_order.toml` & `mod.toml` loader *(Done)*; RSA decryption, `DCX` decompression, full `BND4` / `PARAM` / `FMG` extraction *(In Progress)*.
3. **Phase 2 — Rendering & Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading.
4. **Phase 3 — Animation & Physics**: Morpheme runtime network evaluation and clean-room character controller / collision queries.
5. **Phase 4 — Combat & World Logic**: Enemy AI state machines, hitboxes, bonfire/world state, save-file schema.
6. **Phase 5 — Modding & Polish**: Full Lua/WASM event hooks, audio playback, parity validation.

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Encrypted Retail Archives (`BHD5`) & `DCX` Compression**:
   - `ds2-vfs::BhdBdtSource` implements unencrypted/decrypted `BHD5` bucket hash lookup (`prime-37` path hashing) and streaming `.bdt` reads, cleanly skipping RSA-encrypted retail headers with a warning.
   - Retail SotFS `.bhd` index files (`GameDataEbl.bhd`) are RSA-encrypted and individual archive entries may use AES-128 or `DCX` (`DFLT`/`ZSTD`) compression; RSA key injection, per-entry AES decryption, and `DCX` decompression are not yet implemented.
2. **Container & Asset Sub-Structures**:
   - `BND4`, `PARAM`, `TPF`, `FLVER`, and `Morpheme` currently parse header and index descriptors only; full vertex buffer unpacking (`FLVER`), material shader mapping (`MTD`), DDS texture extraction (`TPF`), and Morpheme 4.x state-graph evaluation are not yet implemented.
   - `MorphemeBundleHeader` uses a clean-room `NMB1` header layout pending full cross-verification against retail SotFS `.nmb` chunk tables.
3. **RPG & Combat Formulas (`ds2-core`)**:
   - `DerivedStats::compute_agility` approximates the 1:3 `ATN`/`ADP` contribution curve cleanly, and `DefenseProfile` uses a smooth hyperbolic physical mitigation curve (`100 / (100 + def)`); exact retail piecewise breakpoints, counter-damage multipliers, sweet-spot scaling, and poise hyper-armor frames are not yet frame-verified against retail SotFS.
   - Equip load percentage curves (roll distance & stamina recovery slowdown) are not yet modeled.
4. **Renderer (`ds2-render`)**:
   - Currently initializes a headless `wgpu` device/queue (with `NOOP` fallback for CI environments without GPUs) and defines `CameraUniform`; windowed surface presentation, deferred lighting, and shadow passes do not exist yet.
5. **Modding API (`ds2-mod`)**:
   - Exposes initial `ds2` proof-of-concept functions to Lua 5.4 and WASM (`wasmi`); event dispatching, `PARAM` mutation APIs, and capability permissions are not yet wired to a live frame loop.
