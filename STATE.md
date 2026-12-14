# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 3 — Windowed `wgpu` Renderer, `TPF` DDS, & `FLVER` Maps** *(Completed)* (`docs/specs/rendering.md` SotFS format & LH coordinate spec; `ds2-formats` `BXF4` split binder, `TPF` + DDS/DXGI `BC1`/`BC2`/`BC3`/`BC5`/`BC7`/`RGBA8` decoders, `FLVER2` `0x20010` vertex/material/bone/faceset unpacker, and `.msb` `MapPiece` reader; `ds2-render` windowed `winit` swapchain + `Depth32Float` + native BCn / software `RGBA8` fallback + WGSL directional/alpha-cutout pipeline; `ds2-app` `--map` Majula 60 FPS `winit` + `gilrs` free-cam viewer)
- **Next Target**: **Phase 4 — Collision, Locomotion & Morpheme Animation** (`.hkxbhd` collision queries, character locomotion controller, and NaturalMotion Morpheme `.nmb` runtime evaluation)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Phase 1 Complete & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive UXM fallback), `MemorySource`, `BhdBdtSource` (`BHD5` prime-37 hash index, RSA `RsaPublicKey` / `BhdKeyConfig` PEM & `DS2_BHD_RSA_*` env key injection, per-entry AES-128-ECB `.bdt` range decryption), `VirtualFileSystem::read_decompressed` (`DCX` pass-through), priority-sorted `mods/load_order.toml` Layer 1 over `DS2_GAME_DIR` Layer 2, `mod.toml` manifest parser & dependency validation | Streamline `enc_regulation.bnd.dcx` decryption and `PARAM`/`FMG` asset loaders |
| `ds2-formats` | **Phase 3 Complete & Tested** | `BinaryCursor` (LE/BE + UTF-16LE/BE + C-string); `DCX` (`DFLT`/zlib & `ZSTD`); `BND4` & `BXF4` (`BHF4`/`BDF4`) entry extraction; `enc_regulation` AES-CBC unwrapper; `PARAMDEF` + 32/64-bit `PARAM` + `FMG`; `TPF` + DDS/DXGI (`BC1`/`BC2`/`BC3`/`BC5`/`BC7`/`RGBA8`/`BGRA8`); `FLVER2` (`0x20010`) vertex/material/bone/faceset unpacker; `.msb` `MODEL_PARAM_ST` & `MapPiece` reader; `BHD5`/`BDF4` & Morpheme (`NMB1`) headers | Full Morpheme `.nmb` state-graph & `.hkx` collision chunk decoding (Phase 4) |
| `ds2-core` | **Phase 2 Complete & Tested** | Exact SotFS `DerivedStats` (Agility, 60 FPS roll & backstep i-frames, HP/Stamina/Equip Load/Natural Poise/Natural DEF), `AttackBonuses` (`STR`/`DEX`/`Magic`/`Fire`/`Lightning`/`Dark` BNS softcaps), `EquipLoadState` (roll tiers, roll distance, stamina regen), `PARAM`-backed domain records (`WeaponParamRecord`, `WeaponReinforceRecord`, `WeaponStatsAffectRecord`, `WeaponSpec`, `ArmorParamRecord`, `ArmorReinforceRecord`, `RingParamRecord`, `PlayerStatusParamRecord`), deterministic 60 Hz `CharacterStateMachine`, and `resolve_hit` (flat physical vs. linear elemental mitigation, counter + Old Leo Ring, sweet-spot, hyper-armor & `0.56/s` poise regen) | Enemy AI state machines, hitboxes, and world/bonfire state (Phase 5) |
| `ds2-render` | **Phase 3 Complete & Tested** | Headless (`Backends::NOOP` CI fallback) & windowed `winit` `wgpu` swapchain + `Depth32Float` + resize; native BCn & software `RGBA8` DDS texture upload; `FLVER2` instanced mesh upload; WGSL directional + hemisphere lighting & `_alp`/`_edge` alpha-cutout pipeline (`FrontFace::Ccw`) | Normal/specular/GI lightmap passes, skinned bone matrices, and shadows (Phase 4/5) |
| `ds2-mod` | **Phase 1 Wired & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports; `ds2-vfs` `ModManifest` integration & `script_entry_point` execution from VFS | Lifecycle hooks (`on_tick`, `on_hit`), WASM script entry points, and hot-reload support |
| `ds2-app` | **Phase 3 Complete & Tested** | `DS2_GAME_DIR` + `mods/` VFS bootstrap, `--map <map_id>` (default `m10_04_00_00` Majula) `.msb`/`.mapbhd`/`.tpfbhd` scene loader, `--headless` validation mode, and 60 FPS `winit` + `gilrs` free-cam viewer (`WASD` + mouse look + analog sticks) | Locomotion, collision queries, and live mod tick loop (Phase 4/5) |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Completed)*
2. **Phase 1 — Retail Asset Pipeline**: `ds2-vfs` priority VFS, RSA-decrypted `BHD5` + AES-128 `.bdt` archives, `DCX` (`DFLT`/`ZSTD`) decompression, full `BND4` entry extraction, UXM `DirectorySource` fallback, `mods/load_order.toml` & `mod.toml` loader. *(Completed)*
3. **Phase 2 — `PARAM`/`FMG` & Exact `ds2-core` RPG Math**: `PARAMDEF` schemas, typed `PARAM` row decoding, `FMG` string lookup, exact SotFS Agility/weapon scaling/equip-load/poise formulas. *(Completed)*
4. **Phase 3 — Windowed `wgpu` Renderer, `TPF` DDS, & `FLVER` Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading. *(Completed)*
5. **Phase 4 — Collision, Locomotion & Morpheme Animation**: `.hkxbhd` collision queries, character locomotion controller, and NaturalMotion Morpheme `.nmb` runtime evaluation. *(Next Target)*
6. **Phase 5 — Combat, World Logic & Modding Polish**: Enemy AI state machines, hitboxes, bonfire/world state, save-file schema, full Lua/WASM event hooks, audio playback, parity validation.

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Container & Asset Sub-Structures**:
   - `BND4`, `BXF4`, `PARAMDEF`, `PARAM`, `FMG`, `TPF`/DDS, `FLVER2`, and `.msb` `MapPiece` placement decoding are implemented; Morpheme 4.x state-graph evaluation and `.hkx` collision chunk parsing (Phase 4) are not yet implemented.
   - `MorphemeBundleHeader` uses a clean-room `NMB1` header layout pending full cross-verification against retail SotFS `.nmb` chunk tables.
2. **Renderer (`ds2-render`)**:
   - Currently provides a forward-lit diffuse + alpha-cutout `wgpu` pass for static `FLVER2` map geometry; normal/specular/GI lightmap sampling, GPU bone skinning, and shadow passes are not yet implemented.
3. **Modding API (`ds2-mod`)**:
   - Exposes initial `ds2` proof-of-concept functions to Lua 5.4 and WASM (`wasmi`); event dispatching, `PARAM` mutation APIs, and capability permissions are not yet wired to a live frame loop.
