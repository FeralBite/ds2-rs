# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 0 — Clean-Room Foundation & Modular Workspace Bootstrap**
- **Next Target**: **Phase 1 — Retail Archive & Container Loading** (RSA `BHD5` key injection, `DCX` decompression, full `BND4` entry extraction, and `PARAM`/`FMG` record decoding)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Scaffolded & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive fallback), `MemorySource`, priority-sorted `VirtualFileSystem` override layers | Mount decrypted `BHD5`/`BDT` archive sources beneath loose mod override layers |
| `ds2-formats` | **Scaffolded & Tested** | Bounds-checked `BinaryCursor`; header/table parsers for `BHD5`/`BDF4` (`bhd_bdt`), `BND4`, `PARAM`, `FMG` (UTF-16LE), `TPF`, `FLVER`, and Morpheme (`NMB1`) | `DCX` decompression, `BND4` file entry slicing, full `FLVER` vertex/material/bone decoding, and `PARAMDEF` typed field readers |
| `ds2-core` | **Scaffolded & Tested** | `Attributes`, `DerivedStats` (Agility, 60 FPS roll i-frames, 1.5x Powerstance check), deterministic 60 Hz `CharacterStateMachine`, `DamagePacket` / `DefenseProfile` / `resolve_hit` | Weapon scaling curves, equip-load roll distance/stamina regen penalties, poise regeneration timers |
| `ds2-render` | **Scaffolded & Tested** | `wgpu` headless initialization with `Backends::NOOP` CI fallback, 16-byte aligned `CameraUniform` (`bytemuck` + `glam`) | Windowed `winit` surface swapchain, depth buffer, `FLVER` mesh & `TPF` DDS texture GPU upload |
| `ds2-mod` | **Scaffolded & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports | VFS-backed mod manifest discovery, lifecycle hooks (`on_tick`, `on_hit`), and hot-reload support |
| `ds2-app` | **Scaffolded & Tested** | `DS2_GAME_DIR` resolution (direct `Game/` or Steam parent layout), VFS base + `mods/*` mounting, archive probing, subsystem bootstrap | Main simulation/render loop and interactive debug overlay |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Current)*
2. **Phase 1 — Retail Asset Pipeline**: `DCX` decompression, `BHD5`/`BDT` archive VFS source, full `BND4` / `PARAM` / `FMG` extraction.
3. **Phase 2 — Rendering & Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading.
4. **Phase 3 — Animation & Physics**: Morpheme runtime network evaluation and clean-room character controller / collision queries.
5. **Phase 4 — Combat & World Logic**: Enemy AI state machines, hitboxes, bonfire/world state, save-file schema.
6. **Phase 5 — Modding & Polish**: Full Lua/WASM event hooks, audio playback, parity validation.

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Encrypted Retail Archives (`BHD5`) & `DCX` Compression**:
   - Retail SotFS `.bhd` index files (`GameDataEbl.bhd`) are RSA-encrypted; `ds2-formats::bhd_bdt::Bhd5Header::parse` detects encrypted payloads (`FormatError::EncryptedPayload`) but does not yet perform RSA decryption or `DCX` (`DFLT`/`ZSTD`) decompression.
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
