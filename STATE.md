# ds2-rs Project State

## Phase 6A — Live PARAM Equipment, Stances, Equip Load, Stamina & Core Combat Polish

**Complete & Verified in Majula** · PRs #35–#39 · **Next up is Phase 6B — Retail HUD & Live Inventory UI.**

- **Live equipment.** The loader decrypts retail `Game/enc_regulation.bnd.dcx` with AES-128-CTR and reads `WeaponParam`, `ArmorParam` and `RingParam`. The key comes from the external `DS2_REGULATION_AES_KEY` environment variable (`~/.config/ds2-rs/env`). Synthetic fixtures cover decryption and loadout behavior in headless CI.
- **Sockets and hitboxes.** Weapons and shields share a rigid `FLVER2` attachment pipeline across all four stances. Use `F2` to check socket gizmos against the rendered gear and hitboxes.
- **Stances.** The state machine supports `OneHanded`, `TwoHandedRight`, `TwoHandedLeft` and `Powerstance`. Upper-body stance changes and weapon swaps blend over ongoing locomotion.
- **Combat inputs.** In 1H, `L1` and `L2` trigger light and heavy attacks with a left-hand melee weapon. In either 2H stance, `L1` guards and `L2` parries with a compatible weapon. Shields support parries or bashes. Retail animation timing governs action commitment and buffered follow-ups.
- **Equip load and stamina.** Live load changes affect dodge physics and select `FastRoll` or `FatRoll`, fast or fat backsteps, and overloaded dodge clips above 100% load. Stamina recovery follows SotFS tuning for regeneration, post-action delay, the guard penalty and the deficit after exhaustion.

## Roadmap to retail parity

| Phase | Deliverable |
| --- | --- |
| **6B (Next) — Retail HUD & Live Inventory UI** | Load item names and descriptions from `FMG` and icons and HUD atlases from menu `TPF` files. Expose every equipment, ring and consumable slot so arbitrary retail gear combinations can be stress-tested in Majula. |
| **7 — Data-driven `TimeAct` events** | Parse `/timeact/chr` and add an opt-in runner for cancel windows, i-frames, active hitboxes, hyperarmor and mesh-swap frames. |
| **8 — Morpheme 4.1 graph runtime** | Implement a clean-room `.nmb` runtime for all weapon classes and enemy networks. Use `PARAM` categories to drive state machines, transitions, blend trees and bone masks. |
| **9 — World scripting and enemy AI** | Run `EMEVD` and `ESD` scripts and drive enemy behavior from game data. |
| **10 — World, audio, saves and modding** | Stream all 28 maps, integrate `FMOD`/`kira` audio, support `.sl2` saves and stabilize the `ds2-mod` override and scripting SDK. |

## Implementation guide

Phases 0–5 established the six-crate workspace, asset pipeline, RPG math, rendering, locomotion and two-way combat in Majula.

| Crate | Current capabilities and limits |
| --- | --- |
| `ds2-vfs` | Mod overrides take priority over `DS2_GAME_DIR`. Supports packed archives and unpacked directories. |
| `ds2-formats` | Archive, equipment, text, texture, mesh, collision and navigation parsers. Morpheme support covers bundle scanning, clip sampling and root motion. |
| `ds2-core` | [RPG math](docs/specs/rpg_math.md), loadouts, stance-specific `MovesetSpec`, 60 Hz [locomotion](docs/specs/locomotion_and_anim.md), [combat and AI](docs/specs/combat_and_ai.md). Action windows and AI still use engine specifications. |
| `ds2-render` | [Rendering](docs/specs/rendering.md), multi-actor skinning, rigid attachments and debug overlays. Normal, specular and GI lightmap sampling and shadows remain open. |
| `ds2-app` | Majula viewer and headless validation. Start with `map_loader/gear.rs` for gear, `pose.rs` for blending and `viewer/encounter.rs` for combat. `F4` toggles the debug HUD and `F5` respawns enemies. |
| `ds2-mod` | [Lua and WASM SDK](docs/MODDING.md) with in-memory overrides. Live frame-loop integration remains open. |

The [world and saves proposal](docs/specs/world_and_saves.md) describes streaming and save design. Retail save inspection is read-only.
