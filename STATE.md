# ds2-rs Project State

## Current Phase

- **Active Phase**: **Phase 4 — Collision, Locomotion & Morpheme Animation** *(Completed)* (`docs/specs/locomotion_and_anim.md` SotFS locomotion/skinning/Morpheme/HKX spec; `ds2-formats` `FLVER2` `YZX` bone hierarchy, inverse bind poses, `Dummy` weapon sockets, `.msb` `Collision` parts (`type == 3`), clean-room `hk_2014.1.0-r1` `.hkx` map collision parser, and Morpheme `.nmb` `SimpleBundle` + `.nsa` `AnimSourceNSA` static/dynamic bone tracks & `TrajectorySourceNSA` root-motion decoding; `ds2-core` `rapier3d` deterministic 60 Hz `CollisionWorld` + `PlayerCharacterController` capsule controller with slope/autostep/ground-snap, stamina/exhaustion delays, Phase 2 equip-load roll tiers, and strict `CharacterStateMachine` cancel windows; `ds2-render` WGSL GPU skeletal skinning bone palette uniform + rigidly attached weapon socket transforms keeping headless `Backends::NOOP` green; `ds2-app` Majula `h10_04_00_00` collision, `c0001` starter armor + weapon loading, animated pose evaluation, and `Tab` third-person follow-camera toggle)
- **Next Target**: **Phase 5 — Combat Hitboxes, Enemy AI, Audio & Live Modding Hooks** (weapon swing hitbox sweeps, enemy AI state machines, bonfire/world state, save-file schema, audio playback, and live `ds2-mod` frame-loop event hooks)

---

## Completed / Scaffolded Crates

| Crate | Status | Implemented Capabilities | Next Milestone |
| :--- | :--- | :--- | :--- |
| `ds2-vfs` | **Phase 1 Complete & Tested** | `VfsPath` normalization & traversal guards, `AssetSource` trait, `DirectorySource` (case-insensitive UXM fallback), `MemorySource`, `BhdBdtSource` (`BHD5` prime-37 hash index, RSA `RsaPublicKey` / `BhdKeyConfig` PEM & `DS2_BHD_RSA_*` env key injection, per-entry AES-128-ECB `.bdt` range decryption), `VirtualFileSystem::read_decompressed` (`DCX` pass-through), priority-sorted `mods/load_order.toml` Layer 1 over `DS2_GAME_DIR` Layer 2, `mod.toml` manifest parser & dependency validation | Streamline `enc_regulation.bnd.dcx` decryption and `PARAM`/`FMG` asset loaders |
| `ds2-formats` | **Phase 4 Complete & Tested** | `BinaryCursor` (LE/BE + UTF-16LE/BE + C-string); `DCX` (`DFLT`/zlib & `ZSTD`); `BND4` & `BXF4` (`BHF4`/`BDF4`) entry extraction; `enc_regulation` AES-CBC unwrapper; `PARAMDEF` + 32/64-bit `PARAM` + `FMG`; `TPF` + DDS/DXGI (`BC1`/`BC2`/`BC3`/`BC5`/`BC7`/`RGBA8`/`BGRA8`); `FLVER2` (`0x20010`) vertex/material/bone/faceset unpacker, `YZX` bind/inverse-bind matrices, `mesh.bone_indices` remapping, & `Dummy` weapon sockets (`20` R / `21` L); `.msb` `MODEL_PARAM_ST`, `MapPiece`, & `Collision` (`type == 3`, `h99_*` killplane filter); clean-room `.hkx` (`hk_2014.1.0-r1`) map collision parser; Morpheme `.nmb` `SimpleBundle` & `.nsa` `AnimSourceNSA` static/dynamic track + `TrajectorySourceNSA` root-motion decoder | Full Morpheme state-graph transitions, enemy `.anibnd` rigs, and audio banks (Phase 5) |
| `ds2-core` | **Phase 4 Complete & Tested** | Exact SotFS `DerivedStats` (Agility, 60 FPS roll & backstep i-frames, HP/Stamina/Equip Load/Natural Poise/Natural DEF), `AttackBonuses` (`STR`/`DEX`/`Magic`/`Fire`/`Lightning`/`Dark` BNS softcaps), `EquipLoadState` (roll tiers, roll distance, stamina regen), `PARAM`-backed domain records (`WeaponParamRecord`, `WeaponReinforceRecord`, `WeaponStatsAffectRecord`, `WeaponSpec`, `ArmorParamRecord`, `ArmorReinforceRecord`, `RingParamRecord`, `PlayerStatusParamRecord`), deterministic 60 Hz `CharacterStateMachine` with strict animation cancel windows & stamina/equip-load error checks, `rapier3d` (`enhanced-determinism`) `CollisionWorld` & `PlayerCharacterController` (analog deadzone + 8-dir snap, walk/strafe/jog/sprint speeds, capsule grounding, `50°` slope limit, `0.38 m` autostep), and `resolve_hit` (flat physical vs. linear elemental mitigation, counter + Old Leo Ring, sweet-spot, hyper-armor & `0.56/s` poise regen) | Enemy AI state machines, combat hitboxes, and world/bonfire state (Phase 5) |
| `ds2-render` | **Phase 4 Complete & Tested** | Headless (`Backends::NOOP` CI fallback) & windowed `winit` `wgpu` swapchain + `Depth32Float` + resize; native BCn & software `RGBA8` DDS texture upload; `FLVER2` instanced mesh upload; WGSL directional + hemisphere lighting, `_alp`/`_edge` alpha-cutout (`FrontFace::Ccw`), GPU skeletal skinning (`BonePaletteUniform` up to 128 bones at `@group(2)` with `Uint32x4`/`Float32x4` vertex attributes), and `compose_attached_weapon_matrix` for `Dummy`-socketed held items | Normal/specular/GI lightmap passes and shadows (Phase 5) |
| `ds2-mod` | **Phase 1 Wired & Tested** | Sandboxed Lua 5.4 host (`mlua` vendored) with `ds2` API bindings; `wasmi` WASM/WAT host with host function imports; `ds2-vfs` `ModManifest` integration & `script_entry_point` execution from VFS | Lifecycle hooks (`on_tick`, `on_hit`), WASM script entry points, and hot-reload support (Phase 5) |
| `ds2-app` | **Phase 4 Complete & Tested** | `DS2_GAME_DIR` + `mods/` VFS bootstrap, `--map <map_id>` (default `m10_04_00_00` Majula) `.msb`/`.mapbhd`/`.tpfbhd`/`.hkxbhd` scene loader, `load_player_assets` (`c0001.bnd`, starter armor parts, right-hand weapon, `c0001.anibnd.dcx` clips), `--headless` validation mode, 60 FPS `winit` + `gilrs` viewer with `Tab` toggle between Free-Cam and collision-aware third-person follow camera controlling the animated player character | Combat hitboxes, enemy spawning/AI, audio, and live mod tick loop (Phase 5) |

---

## Engine Phase Roadmap

1. **Phase 0 — Foundation**: 6-crate Cargo workspace, CI matrix (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), `STATE.md`, and atomic Git workflow. *(Completed)*
2. **Phase 1 — Retail Asset Pipeline**: `ds2-vfs` priority VFS, RSA-decrypted `BHD5` + AES-128 `.bdt` archives, `DCX` (`DFLT`/`ZSTD`) decompression, full `BND4` entry extraction, UXM `DirectorySource` fallback, `mods/load_order.toml` & `mod.toml` loader. *(Completed)*
3. **Phase 2 — `PARAM`/`FMG` & Exact `ds2-core` RPG Math**: `PARAMDEF` schemas, typed `PARAM` row decoding, `FMG` string lookup, exact SotFS Agility/weapon scaling/equip-load/poise formulas. *(Completed)*
4. **Phase 3 — Windowed `wgpu` Renderer, `TPF` DDS, & `FLVER` Maps**: Windowed `wgpu` loop, `TPF` DDS decoding, `FLVER` skinned/static mesh pipeline, map `.msb` layout loading. *(Completed)*
5. **Phase 4 — Collision, Locomotion & Morpheme Animation**: `.hkxbhd` collision queries, `rapier3d` character locomotion controller with strict cancel windows, GPU skeletal skinning + `Dummy` weapon sockets, and Morpheme `.nmb`/`.nsa` bone track & root-motion decoding. *(Completed)*
6. **Phase 5 — Combat Hitboxes, Enemy AI, Audio & Live Modding Hooks**: Weapon hitbox sweeps, enemy AI state machines, bonfire/world state, save-file schema, full Lua/WASM event hooks, audio playback, parity validation. *(Next Target)*

---

## Known Discrepancies (vs. Retail Dark Souls II: Scholar of the First Sin)

1. **Animation State-Graph & Audio (`ds2-formats` / `ds2-core`)**:
   - Morpheme `.nmb` `SimpleBundle` chunk scanning and `.nsa` `AnimSourceNSA` static/dynamic track + `TrajectorySourceNSA` root-motion decoding are implemented; full Morpheme state-machine graph transitions, blend trees, weapon hitbox event tracks, enemy AI, and audio playback remain for Phase 5.
2. **Renderer (`ds2-render`)**:
   - Forward-lit diffuse, alpha-cutout, GPU skeletal skinning, and rigid `Dummy` weapon attachment are implemented; normal/specular/GI lightmap sampling and shadow passes are not yet implemented.
3. **Modding API (`ds2-mod`)**:
   - Exposes initial `ds2` proof-of-concept functions to Lua 5.4 and WASM (`wasmi`); event dispatching, `PARAM` mutation APIs, and capability permissions are not yet wired to a live frame loop.
