# ds2-rs Project State

**Current phase · 9C** — Finish character, inventory and hub services. Start with 9C-1, removing the remaining hardcoded player identifiers.

## Phase 9B-2 — Complete

### Slice 1 — Belt consumables and shared `SpEffectRuntime`

- **Effects** (PR #66, `a4bee7a`). The EVD decoder reads `Ring`, `Armor`, `ActiveItem` and `MustSub` bytecode. Equipment and consumables share a 60 Hz runtime for healing over time and elemental and stamina buffs.
- **Belt use** (PR #67, `cc862fe`). Morpheme drives `BT_ItemUse`. The effect commits at `TimeAct` event `220000`.
- **Estus and movement** (PR #68, `e041a40` and PR #69, `ff5c31e`). Drinking the last charge exits normally. Starting at zero charges triggers the empty shake. `ItemTypeParam` caps walking speed during use. `F4` gives ESD and consumable telemetry separate rows, and `F7` grants a data-driven test kit.

### Slice 2 — Souls economy, Emerald Herald and merchant shops

- **Souls and stats** (PR #70, `d2e72bf`). `SoulWallet` tracks `souls`, `soul_memory` and per-merchant `spent_souls`. The HUD shows live `SOULS`. `PlayerLevelUpSoulsParam` sets costs, `LevelUpSession` handles stat changes and `derived_maxima_with` recalculates live HP and stamina maxima.
- **Emerald Herald** (PR #70, `d2e72bf` and PR #73, `9b275d2`). ESD opens `LEVEL UP` with `130455`, checks menu state with `130434` and reads usage with `130453`. Commands `130463`/`130464`/`130465` clear both results, selection only or usage only, respectively. The “Level up” label comes independently from `npcmenu.fmg`.
- **Majula purchases** (PR #71, `dcc895e` and PR #73, `9b275d2`). `ShopLineupParam` and 48-byte `NpcEventParam` rows drive Maughlin and Sweet Shalquoir. Prices use `ItemParam.price × price_rate`, falling back to the lineup price for nonpositive base prices. Finite stock persists across visits, unlimited stock stays available and `ItemBag` tracks multiple equipment copies. Maughlin’s spending tiers use the DS2 ESD comparison table for `140311`/`140321`.
- **Encounter regression** (PR #72, `2b25464`). Retail encounter tests use derived maximum HP.

## Regression gates and parity rules

**Headless baseline at `9b275d2`** — 306 passed, 0 failed, 33 ignored across the workspace. Run in CI without retail assets.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

**Optional local retail gate** — All ignored suites in `ds2-core` and `ds2-app` were reported passing locally against `DS2_GAME_DIR`. Keep asset-dependent tests marked `#[ignore]`.

```sh
cargo test -p ds2-core -p ds2-app -- --ignored --nocapture
```

### Do Not Defer

- Remove hardcoded runtime IDs. Keep numeric lookups open to custom data and honor `ds2-vfs` overrides without Rust edits.
- Use authored enemy spawns and AI. Bind gameplay timing and decisions to `TimeAct` and ESD through the single retail runtime.
- Enforce equipment ownership and quantities. Verify combat, status and progression math, hollowing, bloodstains and native saves with headless CI regressions.

## Sequential roadmap · Phases 9–14

Keep commits small and limit each PR to one or two crates. Run the headless gate for every step and the optional retail gate when assets are available.

### Phase 9C — Finish character, inventory and hub services · Current

- **9C-1** (`ds2-core`, `ds2-app`) — Resolve unarmed and starter gear in `gear.rs`, roll clips in `stats.rs` and the death clip in `viewer.rs` from data. Test relocated IDs and VFS overrides.
- **9C-2** (`ds2-core`, `ds2-app`) — Separate the full catalog from weapons, shields, armor and rings owned in `ItemBag`. Check quantities on equip and isolate `F6`–`F9` developer grants from normal play.
- **9C-3** (`ds2-core`, `ds2-app`) — Wire bonfire `ITEM BOX` and `BURN` (Sublime Bone Dust) and Emerald Herald capacity upgrades with Estus Flask Shards. Optionally decode consumable Soul EMEVD `100130[1]` / `101130[0]` in a separate `ds2-formats` and `ds2-core` PR.

### Phase 10 — Data-driven enemies, authored AI and combat parity

- **10A** (`ds2-formats`, `ds2-core`) — Parse enemy generators, character resources, defenses, rewards and attack references.
- **10B** (`ds2-core`, `ds2-app`) — Spawn actors from generators. Replace the fixed `c1000` skeleton loader in `enemy.rs` and manual coordinates in `encounter.rs`.
- **10C** (`ds2-core`, `ds2-app`) — Audit retail AI sources including `ai/*.esd`. Land parser changes separately first if needed, then bind authored perception, targeting and actions to Morpheme and `TimeAct`.
- **10D** (`ds2-formats`, `ds2-core`) — Resolve stamina and poise damage, multi-hit definitions and mitigation vectors.
- **10E** (`ds2-core`, `ds2-app`) — Replace prototype combat stats with resolved actor data and use authored `TimeAct` hit windows in live combat.

### Phase 11 — Rewards, respawn rules, hollowing and bloodstains

- **11A** (`ds2-core`, `ds2-app`) — Award enemy souls and `ItemLotParam` drops through `SoulWallet` and `ItemBag`. Guard against duplicate rewards.
- **11B** (`ds2-core`, `ds2-app`) — Distinguish rest, death and developer resets. Apply authored respawn limits and defeat counters while preserving flags and one-time rewards.
- **11C** (`ds2-core`, `ds2-app`) — Complete the **first in-memory loop** with hollowing, maximum HP loss, Human Effigy restoration, soul loss, bloodstain placement and recovery across consecutive deaths.

### Phase 12 — Native saves and the first persistent playable loop

- **12A** (`ds2-core`) — Version a native snapshot separate from retail `.sl2`. Cover character, wallet, inventory, flags, checkpoints and encounters with round-trip and corruption tests.
- **12B** (`ds2-core`, `ds2-app`) — Implement New Game, Continue, map and character restoration and atomic autosaves at gameplay boundaries.
- **12C** (`ds2-core`, `ds2-app`) — Run a deterministic headless regression covering acquire → equip → fight → earn → die → recover → rest → level up → save/reload.

### Phase 13 — Extended core mechanics and bosses

- **13A–13B** — Status buildup, resistance, activation, decay, cures and live gauges.
- **13C–13D** — Blacksmith reinforcement, infusion, durability, repair and merchant sell-back (`bUptrade`).
- **13E–13F** — Projectile simulation, bullets, ammo, aiming, bows, crossbows and throwables.
- **13G–13H** — Magic data and live casting with attunement, catalysts, cast counts and replenishment.
- **13I–13J** — `.msb` treasure pickups, doors, chests, levers and fog gates, then boss triggers, arena state, phases and permanent rewards.

### Phase 14 — Multi-map world and campaign traversal

- **14A** (`ds2-formats`, `ds2-core`) — Parse world connections.
- **14B** (`ds2-core`, `ds2-app`) — Stage, publish and safely unload maps.
- **14C** — Connect the first map pair with crossing detection, continuous collision and actor migration.
- **14D** — Populate bonfire `TRAVEL` with discovered destinations and validate warps.
- **14E–14F** — Persist state across maps and run campaign regressions.

## Deferred polish and post-parity backlog

- **Use speed** — Walking during Lifegem and other item use works in 9B-2. Tune the speed reduction curve to match retail.
- **Consumable Souls** — Decode EMEVD `100130[1]` / `101130[0]` if still open after 9C-3.

### Post-parity

- **Rendering** — Full retail lighting, normal and specular maps, GI, shadows, particles and environmental VFX. Polish hair tint, cloth, bare loincloth textures and skin seams.
- **UI and dialogue** — Match retail `.ccm` fonts, HUD ornaments, gauges, header spacing, Start Menu medallions and equipment/status proportions. Crossfade dialogue exits instead of resetting `startup_type` to frame 0. Keep bespoke rigs without talk gestures in `SM_StartUp` idle to avoid Lenigrast’s wake-up transition.
- **Presentation** — Full audio playback (preserve event hooks now), cinematics and the character appearance editor.
- **World and tools** — Bulk all-map loading, retail `.sl2` import/export, live Lua/WASM scripting SDK, modding GUI, multiplayer/online and broad performance optimization.

## Earlier Phase 9 milestones

### Phase 9B-1 — Majula interactions and NPCs · Complete

- **World events and dialogue** (PR #58, `d27ed40` and PR #59, `efb2184`). Majula runs EZState world events, bonfire interactions and NPC dialogue in real time.
- **Item awards and belt** (PR #59, `efb2184`). `ItemParam` and `ItemLotParam` drive awards into `ItemBag`, including the Emerald Herald’s Estus Flask grant. Players can equip items in 10 belt slots and see the selected item on the HUD. Resting at a bonfire replenishes Estus charges.
- **NPC visibility** (PR #60, `b5e6a2e` and PR #61, `769369c`). Majula renders friendly NPCs with both `c0001` and bespoke `cXXXX` rigs. `TimeAct` event 2501 controls prop culling and `EquipInterfereParam` masks hide conflicting equipment groups.
- **Skin and cloth** (PR #62, `9bafbe2` and PR #63, `7e77ce4`). `NpcPlayerSkinParam` supplies NPC skin tints. Inherited bone transforms and runtime-sized GPU palettes correct waist and cloth skinning on bespoke rigs.
- **Talk animations** (PR #61, `769369c` and PR #64, `4f0e0b1`). The ESD bridge routes talk actions through Morpheme and synchronizes each NPC’s animation with the conversation.

### Phase 9A — ESD VM · Complete · PR #57, `e72dacd`

The `ds2-core` stack VM evaluates EZState bytecode and executes state machines. The `EsdHost` trait connects scripts to game commands and queries.

### Phase 9 Prep — Complete · PR #51

`ds2-formats` parses `.esd` (EZState) binaries in `esd.rs` and decodes bytecode in `esd_bytecode.rs`.

### Public Repository Readiness — Complete · `db7fd5f`, `6687423`

The repository is public with a [license](LICENSE) and `.gitignore` safeguards for retail assets, saves and secrets. Linux and Windows CI in [ci.yml](.github/workflows/ci.yml) uses read-only permissions (`contents: read`), skips docs-only pushes and PRs via `paths-ignore` and cancels superseded runs outside `main` via `concurrency`. Only pushes to `main` and manual runs on `main` produce release artifacts.

## Phase 8B — Morpheme blending, Powerstance and enemy networks

**Complete & Verified in Majula** · PRs #52–#55

- **Pose evaluation (#52).** Full Morpheme 4.1 pose-tree evaluation includes `Blend2`, `BlendN`, 2D blends, per-bone `FeatherBlend` weights, additive layers and smooth cross-fades. Natural arm and torso sway has returned during locomotion.
- **Shared gameplay pipeline (#52–#53).** Cross-class Powerstance and Majula enemy AI use the same `MorphemeRuntime` and `TimeActRunner` pipeline. The full `NMB` cutover retired the clip-ID tables, live `LEGACY` fallback and runtime toggle. Headless fixtures remain isolated for CI.
- **Action dispatch and guard (#54).** The data-driven `ActionDispatchResolver` handles `1H`, `2H_R`, `2H_L` and `Powerstance`, mirroring hands (`L <-> R`) between the two-handed stances. Guard uses the retail full-body bracing posture. The ignored `verify_retail_moveset_parity_matrix` checks retail dispatch. Headless tests cover custom categories, relocated controls and hand mirroring.
- **Shields and parries (#55).** Propagating retail shield socket rotation corrected vertical angles at idle and in guard and restored symmetry between `L2` and `R2` parries. `TimeAct` and `.nmb` data determine when parries lock actions and when cancellation is allowed.

## Phase 8A — Morpheme 4.1 `.nmb` Network Graph Parser, `WeaponActionCategoryParam` Bridge & Core `MorphemeRuntime`

**Complete & Verified in Majula** · PRs #48–#49

- **Network and weapon data.** `ds2-formats` parses Morpheme 4.1 `NetworkDef` graphs with bounds checks and loads `WeaponActionCategoryParam` from `enc_regulation.bnd.dcx`.
- **Live movesets.** In `ds2-core`, `WeaponGraphControlBridge` maps weapon categories to graph controls. The clean-room `MorphemeRuntime` selects retail movesets for standard and unique weapon classes directly from `c0001.nmb`. Phase 7 `TimeAct` controls combat windows and playback speed. The `F4` HUD shows live `NMB` state, node and category alongside `TAE` and `SPD`.
- **Barehanded combat.** Internal barehanded `WeaponParam` rows route attacks through `NMB` and `TimeAct`, including left-hand `L1` and `L2` attacks. Hitboxes follow the fist sockets.
- **Three-slot cycling.** Each hand cycles through all occupied slots. If any slot is empty, the cycle includes exactly one barehanded stop.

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

## Phase 6A — Live PARAM Equipment, Stances, Equip Load, Stamina & Core Combat Polish

**Complete & Verified in Majula** · PRs #35–#39

- **Live equipment.** The loader decrypts retail `Game/enc_regulation.bnd.dcx` with AES-128-CTR and reads `WeaponParam`, `ArmorParam` and `RingParam`. The key is supplied externally. Synthetic fixtures cover decryption and loadout behavior in headless CI.
- **Sockets and hitboxes.** Weapons and shields share a rigid `FLVER2` attachment pipeline across all four stances. Use `F2` to check socket gizmos against the rendered gear and hitboxes.
- **Stances.** The state machine supports `OneHanded`, `TwoHandedRight`, `TwoHandedLeft` and `Powerstance`. Upper-body stance changes and weapon swaps blend over ongoing locomotion.
- **Combat inputs.** In 1H, `L1` and `L2` trigger light and heavy attacks with a left-hand melee weapon. Two-handed guard and parry inputs mirror with the active hand. Shields support parries or bashes. Retail animation timing governs action commitment and buffered follow-ups.
- **Equip load and stamina.** Live load changes affect dodge physics and select `FastRoll` or `FatRoll`, fast or fat backsteps, and overloaded dodge clips above 100% load. Stamina recovery follows SotFS tuning for regeneration, post-action delay, the guard penalty and the deficit after exhaustion.

## Implementation guide

Phases 0–5 established the six-crate workspace, asset pipeline, RPG math, rendering, locomotion and two-way combat in Majula.

| Crate | Current capabilities and limits |
| --- | --- |
| `ds2-vfs` | Mod overrides take priority over `DS2_GAME_DIR`. Supports packed archives and unpacked directories. |
| `ds2-formats` | Archive, equipment, text, texture, mesh, collision, navigation, `TimeAct` and `ESD` parsers, plus an EZState bytecode decoder. Morpheme support covers bundle scanning, `NetworkDef` parsing, clip sampling and root motion. |
| `ds2-core` | [RPG math](docs/specs/rpg_math.md), loadouts, `ActionDispatchResolver`, 60 Hz [locomotion](docs/specs/locomotion_and_anim.md), [combat and AI](docs/specs/combat_and_ai.md). Players and enemies share `MorphemeRuntime` and `TimeActRunner`. The ESD VM drives Majula interactions and item awards through EZState and `ItemBag`. Enemy decisions still use engine specifications pending ESD integration. |
| `ds2-render` | [Rendering](docs/specs/rendering.md), multi-actor skinning, rigid attachments and debug overlays. Normal, specular and GI lightmap sampling and shadows remain open. |
| `ds2-app` | Majula viewer and headless validation. Start with `map_loader/gear.rs` for gear, `pose.rs` for blending and `viewer/encounter.rs` for combat. `F4` toggles the debug HUD and `F5` respawns enemies. |
| `ds2-mod` | [Lua and WASM SDK](docs/MODDING.md) with in-memory overrides. Live frame-loop integration remains open. |

The [world and saves proposal](docs/specs/world_and_saves.md) describes streaming and save design. Retail save inspection is read-only.
