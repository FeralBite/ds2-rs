# ds2-rs Project State

**Next milestone — Phase 8A (Morpheme 4.1 player movesets)**

## Phase 7 — Data-Driven `TimeAct` Event Engine

**Complete & Verified in Majula** · PRs #44–#46

- **Parsing and playback.** The clean-room DS2 SotFS `TimeAct` parser in `ds2-formats` preserves unknown events and VFX/SFX events as raw payloads. `ds2-core` provides opt-in playback through `ActionTimeline` and `TimeActRunner`.
- **Live binding.** For `c0001` and Majula enemies, the viewer binds Morpheme clips to retail `TimeAct` timelines through `ds2-vfs`. The `F4` HUD shows live `TAE` IDs, frame progress, speed scale and active event flags.
- **Combat timing.** Retail events govern active hitbox windows, roll and backstep i-frames, 1H/2H parry windows and cancel windows for combo follow-ups and action handoffs. Speed-rate and timescale events restore Greataxe and Ultra Greatsword attack pacing.
- **Shields.** Upper-body guard blending eliminates torso and head twist. Small Shields, Medium Shields and Greatshields stay rigidly attached to the right hand in both 1H and 2H. The retail Greatshield moveset binds guard, bash and slam actions to `TimeAct` and has no parry.

## Phase 6B — Retail HUD, Live Equipment/Inventory UI & `SpEffectParam` Passives

**Complete (Functional Core Verified in Majula)** · PRs #41–#42

- **Item text and icons.** The UI loads live English names and descriptions from `FMG` files and retail item icons from `TPF` files through `ds2-vfs`.
- **Equipment and inventory.** The full SotFS layout provides 3 right-hand, 3 left-hand, 4 armor and 4 ring slots. The live retail `InventoryCatalog` filters out internal bare-body `ArmorParam` rows. Players can reliably hot-swap arbitrary retail weapons, shields, armor and rings in Majula.
- **Empty armor slots.** Bare-body meshes (`bd`, `am`, `lg`) fill empty slots. The renderer skins the bare head and hair and honors helmet flags that hide hair or the head.
- **Passives.** The data-driven `SpEffectParam` evaluator applies ring and special-armor effects in gameplay and reflects them in Equipment preview deltas and Player Status. Effects include percentage changes to HP, stamina and equip load, stamina regeneration, attack rating (AR), poise, defenses, attributes and periodic HP regeneration or drain.
- **Weapon combos.** Category-based combo mapping enables multi-hit follow-up attacks across the retail weapon catalog.
- **HUD and Start Menu.** The renderer slices HUD elements and frames from retail `menu` `TPF` atlases. The six-icon top-bar Start Menu shell includes Equipment, Inventory, Player Status, Messages, Options and System.

### Deferred Polish Backlog (Post-Core Mechanics)

These items do not block Phases 7–8.

- Replace the pixel debug font with the retail `.ccm` serif font, fix header-bar overlap and align HUD gauges.
- Slice the six exact retail Start Menu medallions and match retail Equipment and Player Status screen proportions.
- Add a default hair-color tint uniform for currently white, untinted hair. Resolve the bare loincloth diffuse texture to eliminate its white fallback.

## Phase 6A — Live PARAM Equipment, Stances, Equip Load, Stamina & Core Combat Polish

**Complete & Verified in Majula** · PRs #35–#39

- **Live equipment.** The loader decrypts retail `Game/enc_regulation.bnd.dcx` with AES-128-CTR and reads `WeaponParam`, `ArmorParam` and `RingParam`. The key comes from the external `DS2_REGULATION_AES_KEY` environment variable (`~/.config/ds2-rs/env`). Synthetic fixtures cover decryption and loadout behavior in headless CI.
- **Sockets and hitboxes.** Weapons and shields share a rigid `FLVER2` attachment pipeline across all four stances. Use `F2` to check socket gizmos against the rendered gear and hitboxes.
- **Stances.** The state machine supports `OneHanded`, `TwoHandedRight`, `TwoHandedLeft` and `Powerstance`. Upper-body stance changes and weapon swaps blend over ongoing locomotion.
- **Combat inputs.** In 1H, `L1` and `L2` trigger light and heavy attacks with a left-hand melee weapon. In either 2H stance, `L1` guards and `L2` parries with a compatible weapon. Shields support parries or bashes. Retail animation timing governs action commitment and buffered follow-ups.
- **Equip load and stamina.** Live load changes affect dodge physics and select `FastRoll` or `FatRoll`, fast or fat backsteps, and overloaded dodge clips above 100% load. Stamina recovery follows SotFS tuning for regeneration, post-action delay, the guard penalty and the deficit after exhaustion.

## Roadmap to retail parity

| Phase | Deliverable |
| --- | --- |
| **6B (Complete)** | Verified the retail HUD, live equipment and inventory UI, and `SpEffectParam` passives in Majula. |
| **7 (Complete & Verified in Majula)** | Retail `TimeAct` timelines drive combat timing for the player and Majula enemies. |
| **8A (Next) — Clean-Room Morpheme 4.1 `.nmb` Graph Runtime** | Parse networks and run player weapon and unique movesets alongside `TimeAct`, with `F4` telemetry and a toggleable fallback. |
| **8B — Full blending and enemy networks** | Execute blend trees, upper-body bone filters, cross-class Powerstance subgraphs and enemy state machines. Retire legacy clip tables after parity checks. |
| **9 — World scripting and enemy AI** | Run `EMEVD` and `ESD` scripts and drive enemy behavior from game data. |
| **10 — World, audio, saves and modding** | Stream all 28 maps, integrate `FMOD`/`kira` audio, support `.sl2` saves and stabilize the `ds2-mod` override and scripting SDK. |

### Phase 8A — Player movesets and fallback

- Parse Morpheme 4.1 `.nmb` network nodes, state machines, transitions, condition sets, control parameters, message requests, clip leaves and blend/filter metadata.
- Map `WeaponActionCategoryParam` values to graph control parameters. Add a clean-room `MorphemeRuntime` to select clips for player weapon classes and unique movesets. Keep `TimeAct` in charge of combat windows and playback speed.
- Show graph state and clip selection alongside the live `TAE` telemetry on `F4`. Keep a toggle to switch back to the existing clip tables so both paths can be compared in Majula.

### Phase 8B — Blending, Powerstance and enemies

Implement full blend trees, upper-body bone-filter nodes and cross-class Powerstance subgraphs. Run enemy `.nmb` state machines. Verify combat timing, shield poses and action handoffs against Phase 7 in Majula before retiring the hardcoded clip tables in `moveset.rs`.

## Implementation guide

Phases 0–5 established the six-crate workspace, asset pipeline, RPG math, rendering, locomotion and two-way combat in Majula.

| Crate | Current capabilities and limits |
| --- | --- |
| `ds2-vfs` | Mod overrides take priority over `DS2_GAME_DIR`. Supports packed archives and unpacked directories. |
| `ds2-formats` | Archive, equipment, text, texture, mesh, collision, navigation and `TimeAct` parsers. Morpheme support covers bundle scanning, clip sampling and root motion. |
| `ds2-core` | [RPG math](docs/specs/rpg_math.md), loadouts, stance-specific `MovesetSpec`, 60 Hz [locomotion](docs/specs/locomotion_and_anim.md), [combat and AI](docs/specs/combat_and_ai.md). Opt-in `TimeAct` playback drives action windows. AI still uses engine specifications. |
| `ds2-render` | [Rendering](docs/specs/rendering.md), multi-actor skinning, rigid attachments and debug overlays. Normal, specular and GI lightmap sampling and shadows remain open. |
| `ds2-app` | Majula viewer and headless validation. Start with `map_loader/gear.rs` for gear, `pose.rs` for blending and `viewer/encounter.rs` for combat. `F4` toggles the debug HUD and `F5` respawns enemies. |
| `ds2-mod` | [Lua and WASM SDK](docs/MODDING.md) with in-memory overrides. Live frame-loop integration remains open. |

The [world and saves proposal](docs/specs/world_and_saves.md) describes streaming and save design. Retail save inspection is read-only.
