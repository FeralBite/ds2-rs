# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 2 — `PARAM`/`FMG` Record Decoding & Exact `ds2-core` RPG Math** *(Completed)* (`ds2-formats` clean-room `enc_regulation.bnd.dcx` AES-CBC unwrapping, `PARAMDEF` typed field readers & bitfields, 32/64-bit `PARAM` row decoding, `FMG` UTF-16LE catalog lookup; `docs/specs/rpg_math.md` exact SotFS math spec; `ds2-core` exact Agility/i-frame/BNS/equip-load/mitigation/counter/sweet-spot/poise math, `PARAM`-backed domain records, and CI-safe golden tests)
- **Next Target**: **Phase 3 — Windowed `wgpu` Renderer, `TPF` DDS, & `FLVER` Maps** (`winit` windowed swapchain & depth buffer, `TPF` DDS texture extraction/upload, `FLVER` vertex/material/bone decoding, and `.msb` map layout loading)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Phase 1 Complete & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive UXM fallback), `MemorySource`, `BhdBdtSource` (`BHD5` prime-37 hash index, RSA `RsaPublicKey` / `BhdKeyConfig` PEM & `DS2_BHD_RSA_*` env key injection, per-entry AES-128-ECB `.bdt` range decryption), `VirtualFileSystem::read_decompressed` (`DCX` pass-through), priority-sorted `mods/load_order.toml` Layer 1 over `DS2_GAME_DIR` Layer 2, `mod.toml` manifest parser & dependency validation | Streamline `enc_regulation.bnd.dcx` decryption and `PARAM`/`FMG` asset loaders |
| `ds2-formats` | **Phase 2 Complete & Tested** | Bounds-checked `BinaryCursor` (LE/BE + UTF-16LE/BE + C-string); `DCX` (`DFLT`/zlib & `ZSTD`) parser + `decompress_if_dcx`; full `BND4` entry table parsing, path normalization, & entry slicing with automatic `DCX`/zlib decompression; clean-room `enc_regulation` AES-CBC unwrapper (`DS2_REGULATION_AES_KEY`/`IV` env/config); `PARAMDEF` (XML + v104 binary) typed field readers & bitfields; 32/64-bit `PARAM` row decoding (`ParamFile`); `FMG` v1/v2 UTF-16LE `FmgCatalog` lookup; header/table parsers for `BHD5`/`BDF4` (`bhd_bdt`), `TPF`, `FLVER`, and Morpheme (`NMB1`) | Full `FLVER` vertex/material/bone decoding and `TPF` DDS extraction |
| `ds2-core` | **Phase 2 Complete & Tested** | Exact SotFS `DerivedStats` (Agility, 60 FPS roll & backstep i-frames, HP/Stamina/Equip Load/Natural Poise/Natural DEF), `AttackBonuses` (`STR`/`DEX`/`Magic`/`Fire`/`Lightning`/`Dark` BNS softcaps), `EquipLoadState` (roll tiers, roll distance, stamina regen), `PARAM`-backed domain records (`WeaponParamRecord`, `WeaponReinforceRecord`, `WeaponStatsAffectRecord`, `WeaponSpec`, `ArmorParamRecord`, `ArmorReinforceRecord`, `RingParamRecord`, `PlayerStatusParamRecord`), deterministic 60 Hz `CharacterStateMachine`, and `resolve_hit` (flat physical vs. linear elemental mitigation, counter + Old Leo Ring, sweet-spot, hyper-armor & `0.56/s` poise regen) | Enemy AI state machines, hitboxes, and world/bonfire state (Phase 5) |
| `ds2-render` | **Scaffolded & Tested** | `wgpu` headless initialization with `Backends::NOOP` CI fallback, 16-byte aligned `CameraUniform` (`bytemuck` + `glam`) | Windowed `winit` surface swapchain, depth buffer, `FLVER` mesh & `TPF` DDS texture GPU upload |
| `ds2-mod` | **Phase 1 Wired & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports; `ds2-vfs` `ModManifest` integration & `script_entry_point` execution from VFS | Lifecycle hooks (`on_tick`, `on_hit`), WASM script entry points, and hot-reload support |
| `ds2-app` | **Phase 1 Wired & Tested** | `DS2_GAME_DIR` resolution (direct `Game/` or Steam parent layout), `VirtualFileSystem::mount_game_dir` + `mount_mods_dir` (`load_order.toml` & `mod.toml` entry points), archive probing, subsystem bootstrap | Main simulation/render loop and interactive debug overlay |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Completed)*
2. **Phase 1 — Retail Asset Pipeline**: `ds2-vfs` priority VFS, RSA-decrypted `BHD5` + AES-128 `.bdt` archives, `DCX` (`DFLT`/`ZSTD`) decompression, full `BND4` entry extraction, UXM `DirectorySource` fallback, `mods/load_order.toml` & `mod.toml` loader. *(Completed)*
3. **Phase 2 — `PARAM`/`FMG` & Exact `ds2-core` RPG Math**: `PARAMDEF` schemas, typed `PARAM` row decoding, `FMG` string lookup, exact SotFS Agility/weapon scaling/equip-load/poise formulas. *(Completed)*
4. **Phase 3 — Windowed `wgpu` Renderer, `TPF` DDS, & `FLVER` Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading. *(Next Target)*
5. **Phase 4 — Animation & Physics**: Morpheme runtime network evaluation and clean-room character controller / collision queries.
6. **Phase 5 — Combat, World Logic & Modding Polish**: Enemy AI state machines, hitboxes, bonfire/world state, save-file schema, full Lua/WASM event hooks, audio playback, parity validation.

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Container & Asset Sub-Structures**:
   - `BND4`, `PARAMDEF`, `PARAM`, and `FMG` now support full parsing and typed row/string decoding; `TPF` DDS extraction and `FLVER` vertex/material unpacking (Phase 3), plus Morpheme 4.x state-graph evaluation (Phase 4), are not yet implemented.
   - `MorphemeBundleHeader` uses a clean-room `NMB1` header layout pending full cross-verification against retail SotFS `.nmb` chunk tables.
2. **Renderer (`ds2-render`)**:
   - Currently initializes a headless `wgpu` device/queue (with `NOOP` fallback for CI environments without GPUs) and defines `CameraUniform`; windowed surface presentation, deferred lighting, and shadow passes do not exist yet.
3. **Modding API (`ds2-mod`)**:
   - Exposes initial `ds2` proof-of-concept functions to Lua 5.4 and WASM (`wasmi`); event dispatching, `PARAM` mutation APIs, and capability permissions are not yet wired to a live frame loop.
