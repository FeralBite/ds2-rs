# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 1 — Retail Archive & Container Loading** *(Completed)* (`ds2-vfs` priority VFS, RSA-decrypted `BHD5` & per-entry AES-128-ECB `.bdt` archives, UXM `DirectorySource` fallback, transparent `DCX` `DFLT`/`ZSTD` decompression, full `BND4` entry extraction, `mods/load_order.toml` override layering, and `mod.toml` manifest parsing)
- **Next Target**: **Phase 2 — `PARAM`/`FMG` Record Decoding & Exact `ds2-core` RPG Math** (`PARAMDEF` typed field readers, `PARAM` row decoding, `FMG` string lookup integration, weapon scaling curves, equip-load roll/stamina penalties, and exact SotFS combat/Agility parity)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Phase 1 Complete & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive UXM fallback), `MemorySource`, `BhdBdtSource` (`BHD5` prime-37 hash index, RSA `RsaPublicKey` / `BhdKeyConfig` PEM & `DS2_BHD_RSA_*` env key injection, per-entry AES-128-ECB `.bdt` range decryption), `VirtualFileSystem::read_decompressed` (`DCX` pass-through), priority-sorted `mods/load_order.toml` Layer 1 over `DS2_GAME_DIR` Layer 2, `mod.toml` manifest parser & dependency validation | Streamline `enc_regulation.bnd.dcx` decryption and `PARAM`/`FMG` asset loaders |
| `ds2-formats` | **Phase 1 Complete & Tested** | Bounds-checked `BinaryCursor` (LE/BE + UTF-16LE/BE + C-string); `DCX` (`DFLT`/zlib & `ZSTD`) parser + `decompress_if_dcx`; full `BND4` entry table parsing, path normalization, & entry slicing with automatic `DCX`/zlib decompression; header/table parsers for `BHD5`/`BDF4` (`bhd_bdt`), `PARAM`, `FMG` (UTF-16LE), `TPF`, `FLVER`, and Morpheme (`NMB1`) | `PARAMDEF` typed field readers, `PARAM` row decoding, full `FLVER` vertex/material/bone decoding, and `TPF` DDS extraction |
| `ds2-core` | **Scaffolded & Tested** | `Attributes`, `DerivedStats` (Agility, 60 FPS roll i-frames, 1.5x Powerstance check), deterministic 60 Hz `CharacterStateMachine`, `DamagePacket` / `DefenseProfile` / `resolve_hit` | Exact SotFS weapon scaling curves, equip-load roll distance/stamina regen penalties, poise regeneration timers, and `PARAM`-driven stats |
| `ds2-render` | **Scaffolded & Tested** | `wgpu` headless initialization with `Backends::NOOP` CI fallback, 16-byte aligned `CameraUniform` (`bytemuck` + `glam`) | Windowed `winit` surface swapchain, depth buffer, `FLVER` mesh & `TPF` DDS texture GPU upload |
| `ds2-mod` | **Phase 1 Wired & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports; `ds2-vfs` `ModManifest` integration & `script_entry_point` execution from VFS | Lifecycle hooks (`on_tick`, `on_hit`), WASM script entry points, and hot-reload support |
| `ds2-app` | **Phase 1 Wired & Tested** | `DS2_GAME_DIR` resolution (direct `Game/` or Steam parent layout), `VirtualFileSystem::mount_game_dir` + `mount_mods_dir` (`load_order.toml` & `mod.toml` entry points), archive probing, subsystem bootstrap | Main simulation/render loop and interactive debug overlay |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Completed)*
2. **Phase 1 — Retail Asset Pipeline**: `ds2-vfs` priority VFS, RSA-decrypted `BHD5` + AES-128 `.bdt` archives, `DCX` (`DFLT`/`ZSTD`) decompression, full `BND4` entry extraction, UXM `DirectorySource` fallback, `mods/load_order.toml` & `mod.toml` loader. *(Completed)*
3. **Phase 2 — `PARAM`/`FMG` & Exact `ds2-core` RPG Math**: `PARAMDEF` schemas, typed `PARAM` row decoding, `FMG` string lookup, exact SotFS Agility/weapon scaling/equip-load/poise formulas. *(Next Target)*
4. **Phase 3 — Rendering & Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading.
5. **Phase 4 — Animation & Physics**: Morpheme runtime network evaluation and clean-room character controller / collision queries.
6. **Phase 5 — Combat, World Logic & Modding Polish**: Enemy AI state machines, hitboxes, bonfire/world state, save-file schema, full Lua/WASM event hooks, audio playback, parity validation.

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Retail Regulation Wrapping (`enc_regulation.bnd.dcx`)**:
   - `ds2-vfs` now supports RSA-decrypted `BHD5` headers (via user-supplied `BhdKeyConfig`, `DS2_BHD_RSA_*` env vars, or `DS2_GAME_DIR` `*KeyCode.pem` discovery), per-entry AES-128-ECB `.bdt` decryption, and transparent `DCX` (`DFLT`/`ZSTD`) decompression.
   - `enc_regulation.bnd.dcx` uses an additional game-specific AES-CBC wrapper outside `BHD5`/`DCX`; dedicated `enc_regulation` unwrapping is deferred to Phase 2 alongside `PARAM` decoding.
2. **Container & Asset Sub-Structures**:
   - `BND4` now supports full entry table parsing and payload extraction/decompression; `PARAM`, `TPF`, `FLVER`, and `Morpheme` currently parse header and index descriptors only. Full `PARAMDEF` typed row decoding (Phase 2), `FLVER` vertex/material unpacking & `TPF` DDS extraction (Phase 3), and Morpheme 4.x state-graph evaluation (Phase 4) are not yet implemented.
   - `MorphemeBundleHeader` uses a clean-room `NMB1` header layout pending full cross-verification against retail SotFS `.nmb` chunk tables.
3. **RPG & Combat Formulas (`ds2-core`)**:
   - `DerivedStats::compute_agility` approximates the 1:3 `ATN`/`ADP` contribution curve cleanly, and `DefenseProfile` uses a smooth hyperbolic physical mitigation curve (`100 / (100 + def)`); exact retail piecewise breakpoints, counter-damage multipliers, sweet-spot scaling, and poise hyper-armor frames are not yet frame-verified against retail SotFS.
   - Equip load percentage curves (roll distance & stamina recovery slowdown) are not yet modeled.
4. **Renderer (`ds2-render`)**:
   - Currently initializes a headless `wgpu` device/queue (with `NOOP` fallback for CI environments without GPUs) and defines `CameraUniform`; windowed surface presentation, deferred lighting, and shadow passes do not exist yet.
5. **Modding API (`ds2-mod`)**:
   - Exposes initial `ds2` proof-of-concept functions to Lua 5.4 and WASM (`wasmi`); event dispatching, `PARAM` mutation APIs, and capability permissions are not yet wired to a live frame loop.
