# Phase 5 — Melee Combat, Navigation, Enemy AI, Defense & Criticals

This clean-room SotFS specification extends [locomotion and animation](locomotion_and_anim.md)
and [RPG math](rpg_math.md) and documents the implemented Phase 5 (5A, 5B, and 5C)
architecture across `ds2-formats`, `ds2-core`, `ds2-render`, and `ds2-app`.
The Phase 2 `resolve_hit` / `resolve_absorbed` contracts own damage and poise math.
Keep all automated test fixtures synthetic and distribute no game assets.

## Fixed 60 Hz Simulation & Encounter Loop

Simulation advances on a deterministic `FIXED_DT_60HZ` (`1 / 60 s`) accumulator in
`crates/ds2-app/src/viewer.rs` and `crates/ds2-app/src/viewer/encounter.rs`.
Windows are zero-based half-open intervals in 60 Hz simulation ticks.

- **Hitstop:** `Encounter::hitstop` freezes simulation ticks for `3` ticks on normal
  or shield hits, `1` tick on non-lethal poise breaks (so the impact hold does not stack
  onto the stagger blend), and `4` ticks on critical impacts. `PoseKind::Reaction`
  advances `elapsed` by `dt` on the first unfrozen step after hitstop so reactions start
  immediately from the held impact pose.
- **Death & Bonfire Respawn:** When `encounter.player.hp == 0`, lock-on clears and
  `player.playback_state` enters `ActionState::Dead` (clip `705`) for `150` ticks before
  respawning at `MAJULA_PLAYER_SPAWN = (-10.0, 6.6, -25.0)` and resetting enemies via
  `Encounter::reset` (also bound to `F5`).

Each unfrozen 60 Hz tick executes in order:

1. **`Encounter::prepare`:** Clears stale `paired` state when not in `BackstabAttempt`
   or `Critical`; intercepts `R1` (`attack_pressed`) for eligible `CriticalKind::Riposte`
   (checked first) or `CriticalKind::Backstab` (`CriticalSpec::try_start`); handles `V` /
   gamepad `L2` (`parry_pressed` -> `ShieldSpec::parry`); rechecks live grab-capsule
   overlap (`Reach::overlaps(e.hurt())`) during `ActionState::BackstabAttempt` ticks
   `10..=16` (`confirm..=GRAB_END`); aligns paired critical victim yaw and attacker
   `critical_position` (`e.foot - forward(yaw) * 0.86`); and updates grounded
   `blocking` (`G` / gamepad `L1`).
2. **Player Movement & Pose (`step_with_motion` + `update_player_pose`):** Integrates
   `PlayerCharacterController` with `TrajectorySourceNSA` root motion, samples
   `MorphemeRig` poses, applies `LoadedPlayerAssets::mirror_parry` for `ActionState::Parry`,
   blends upper-body guard via `PoseBlender::guard_layer`, cross-fades via
   `PoseBlender::update`, computes per-part skinning palettes, and updates `Dummy 20`
   right-hand weapon and `Dummy 21` left-hand shield world matrices.
3. **`Encounter::tick`:**
   - Builds the player's active weapon `Sweep` across `[previous_weapon, current_weapon]`
     when `player.playback_state` is `ActionState::Attack` inside `[startup, startup + active)`.
   - Advances `Combatant::tick_frame` for player and enemies, syncing `player.fsm` and
     `player.stamina` from `PlayerCharacterController`.
   - For a paired `AiState::Victim(kind)`, drives `e.ai.frame = frame`, calls `e.pose`,
     applies `CriticalSpec::strike` at `spec.impact`, and transitions to
     `AiState::GettingUp(kind, ticks)` on victim clip completion (or `AiState::Dead` at `0` HP).
   - Otherwise ticks `EnemyAiStateMachine::tick_with_height`, calls `e.steer` and
     `e.pose`, collects incoming enemy sweeps (checking active `Reach::interception` for
     parries before testing the `0.35 m` player hurtbox), and collects outgoing player
     blade sweeps (skipping dead or `e.ai.protected()` enemies).
   - Steps `CollisionWorld::step()`, sorts collected contacts by `(hit.time, incoming)`,
     resolves incoming contacts via `ShieldSpec::intercept` (or direct `resolve_hit` if a
     parry missed interception) and outgoing contacts via `SwingHits::strike`, then
     updates `LockOn::retain`.

## Swept Capsules, Weapon/Shield Sockets & Lock-On

Implemented in `crates/ds2-core/src/melee.rs` and `crates/ds2-app/src/map_loader.rs`:

- **`Sweep::contact`:** Runs up to `64` iterations of conservative advancement using
  `parry::query::details::closest_points_segment_segment_with_locations` over linearly
  interpolated `Segment` endpoints (`gap <= 0.0001 m`), advancing `time` by
  `gap / closing` where `closing` is bounded by the sum of maximum projected endpoint
  speeds along the separating normal.
- **`Contact::zone`:** Maps barycentric coordinate `along` along the attacker blade
  (`along < 0.25 => SweetSpotZone::LateSourSpot`, `>= 0.25 => SweetSpotZone::SweetSpot`).
- **`SwingHits`:** Tracks `(instance: u64, hit: HashSet<ActorId>)` per swing. Only
  `HitOutcome::Hit { .. }` consumes the target for that `instance`, allowing an i-frame
  evasion (`EvadedByIframes`) on an early active tick to connect on a later active tick
  of the same swing.
- **Sockets & Capsule Geometry:**
  - Right-hand weapon (`Dummy 20` * `weapon_grip`): blade segment from weapon `FLVER2`
    `Dummy 160` -> `Dummy 161` (fallback: origin-clamped base to furthest extent along
    the longest FLVER bounding-box axis), `BLADE_RADIUS = 0.065 m`.
  - Left-hand shield (`sd_1010_m.flv`): handle `Dummy 1` aligned to character `Dummy 21`
    via `shield_grip` so the shield face points outward during `Guard` (`972`/`73`) and
    laterally at idle (`5`).
  - Hurtboxes & enemy attack: player hurt capsule radius `0.35 m`; `c1000` hurt capsule
    `[foot + 0.4 Y, chest + 0.17 Y]` with `HURT_RADIUS = 0.38 m`; `c1000` melee sweep
    extends from posed `R_Hand` outward `0.86 m` horizontally from `chest` (`0.15 m` radius).
- **`LockOn`:** Acquires living targets within `16.0 m` and camera view cone
  `alignment >= 0.707` (scored by `alignment - distance * 0.0125`), retains up to
  `20.0 m`, cycles horizontally in camera space (`Tab`, mouse wheel, right-stick flick),
  and toggles (`Q`, middle mouse, `RStick`). While locked on, the player enters
  combat-ready idle (`73`) and 4-way `SideWalk` / `SideWalkJog` strafing.

## 64-Bit `NVG2` Navmesh & Triangle-Corridor Pathfinding

Implemented in `crates/ds2-formats/src/ngp.rs` and `crates/ds2-core/src/navmesh.rs`:

- **`Ngp::parse` (`NVG2` v2, 64-bit offsets):** Validates monotonic section offsets
  (`links`, `refs`, and per-chunk vertex, face-flag, triangle, and 16-byte half-edge
  tables) and finite vertex coordinates before allocation. Seals stale half-edges on
  collapsed retail triangles (`0x7fff` boundary marker) and pairs global cross-chunk
  boundary runs via packed `u32` references (`(packed >> 17) & 0x7f` chunk index,
  `packed & 0x7fff` edge index) verified within `0.001 m` endpoint tolerance.
- **`NavMesh`:** Marks faces walkable when `face.flags & 7 == 7` and
  `normal.y.abs() >= MAX_SLOPE_CLIMB_ANGLE_RAD.cos()`. `NavMesh::nearest` snaps within
  `1.5 m` using `parry::shape::Triangle::project_local_point`. `NavMesh::path` runs
  deterministic A* ordered by `((g + h).to_bits(), h.to_bits(), face_id)` over triangle
  centroids (accepting short valid portals such as Majula boulder faces `702-703` at
  `0.61 m` while skipping zero-length edges `<= f32::EPSILON`), returning `None` for
  off-mesh endpoints and `Some(vec![])` for disconnected terrain. `smooth` relaxes
  portal waypoints via `5` passes of `12`-step ternary search with a clamped `0.30 m`
  edge margin.

## Data-Driven `EnemyAiStateMachine`, Two-Gait Chase & Terrain Traversal

Implemented in `crates/ds2-core/src/ai.rs` and `crates/ds2-core/src/physics.rs`:

- **`AiBehaviorSpec` (`c1000` defaults):** `aggro = 12.0 m`, `cone_cos = 0.0`,
  `leash = 24.0 m`, `reach = 1.75 m`, `vertical_reach = 0.65 m`,
  `walk_speed = 1.955 / (32 / 30) ≈ 1.833 m/s`, `run_speed = 4.6 / 0.8 = 5.75 m/s`,
  `run_enter = 4.5 m`, `run_exit = 2.8 m`, `separation_radius = 1.25 m`, `spacing = 8`,
  `startup = 54`, `active = 9`, `recovery = 137`, `stamina_damage = 70.0`,
  `damage = 145.0`, `poise_damage = 25.0`.

| `AiState` | Behavior and Transitions |
| --- | --- |
| `Idle` | Scans from `home`. Enters `Chase` when `distance <= aggro && facing >= cone_cos`. |
| `Chase` | Follows `.ngp` path with hysteretic `Walk`/`Run` gait (`run_enter`/`run_exit`). Enters `CombatSpacing` when `distance <= reach && |dy| <= vertical_reach`. |
| `CombatSpacing` | Faces target for `spacing` ticks; returns to `Chase` if out of reach, or enters `Windup` when `facing > 0.95`. |
| `Windup` | Runs `startup` ticks (`54`) while turning toward target; transitions to `Attack`. |
| `Attack` | Runs `active` ticks (`9`) with swept `R_Hand` hitboxes active; transitions to `Recover`. |
| `Recover` | Runs `recovery` ticks (`137`) with hitboxes off; returns to `Chase`. |
| `Staggered` | Forced poise-break / hit interrupt; returns to `Chase` on next tick after FSM recovery. |
| `Parried` | `168` ticks (`34` start -> `29` stun loop); vulnerable to `Riposte`; returns to `Chase` on timeout. |
| `GuardBroken` | `168` ticks (`26` stagger); vulnerable to `Riposte`; returns to `Chase` on timeout. |
| `Victim(CriticalKind)` | Locked in paired critical animation driven by attacker frame; transitions to `GettingUp` or `Dead`. |
| `GettingUp(CriticalKind, u32)` | Recovery animation (`7` face-up / `8` face-down). `protected()` blocks regular hits and chain-criticals until `frame >= ticks`, then returns to `Chase`. |
| `Leash` | Triggered when `home > leash`; paths back to `home` and returns to `Idle` within `0.15 m`. |
| `Dead` | Terminal for this spawn; disables perception, collision, and attacks until respawn. |

- **Traversal & Crowd Separation:** `Enemy::steer` replans `.ngp` routes every `12`
  ticks, tightens uphill portal acceptance to `0.03 m` XZ when `offset.y > autostep_max_height`
  (otherwise `0.12 m`), advances stride phase purely by ground travel (`self.travel / cycle`),
  moves through `CollisionWorld::move_opponent_with_tuning` (slope climbing, autostep,
  and radial separation against player and sibling `OpponentCollider`s), and triggers an
  `18`-tick lateral sidestep + replan if stalled for `24` consecutive ticks.

## Shield Defense, Upper-Body Guard Layering & Medium-Shield Parry

Implemented in `crates/ds2-core/src/defense.rs` and `crates/ds2-app/src/pose.rs`:

- **`ShieldSpec` defaults:** `physical_percent = 85.0`, `elemental_percent = 50.0`,
  `stability = 50.0`, `arc_degrees = 140.0`, `startup = 12`, `active = 12`,
  `recovery = 66`, `stamina_cost = 20.0`.
- **Directional Blocking:** `ShieldSpec::intercept` checks `defender.hp > 0` and
  `facing_dot >= cos(arc_degrees / 2)` while `free(state)` or `GuardRecoil`. Drains
  `base_stamina_damage * (1 - stability / 100)`, calls `resolve_absorbed` with
  `poise_damage = 0.0`, and transitions to `ActionState::GuardBroken` (clip `658`) at
  `0` stamina or `ActionState::GuardRecoil` (clip `976`) otherwise, resetting stamina
  regen delay.
- **Upper-Body Guard Layering (`PoseBlender::guard_layer`):** Drives a `20`-tick
  `GuardPhase` (`Down -> GuardStart -> GuardLoop -> GuardEnd`) over clip `972` with a
  `5`-tick blend ramp (`(frame / 5.0).min(1.0)`) and per-bone weights (`Spine`/`Spine1`:
  `0.55`; `L_Clavicle`, `L_UpperArm`, `L_Forearm`, `L_Hand`, `L_Weapon`, `L_Finger*`:
  `1.0`), preserving lower-body walk/strafe motion while raising or lowering the shield.
- **Medium-Shield Parry:** `ShieldSpec::parry` enters `ActionState::Parry` (`12` startup,
  `12` active `[12..24)`, `66` recovery, `20` stamina). `LoadedPlayerAssets::mirror_parry`
  reflects right-hand clip `505` across model X relative to bind pose. During active ticks,
  `Reach` projects a frontal 3D parry capsule (visible under `F2`) that intercepts
  incoming enemy attack or torso capsules within the shield arc and transitions the
  enemy to `AiState::Parried` (`ContactResult::Parried`).

## Two-Stage Backstab Punch & Synced Riposte Criticals

Implemented in `crates/ds2-core/src/defense.rs` and `crates/ds2-app/src/viewer/encounter.rs`:

| `CriticalKind` | Reach | Cone / Elevation | Confirm | Duration | Impact | Multiplier | I-Frames |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `Backstab` | `2.0 m` | `140°` rear, `\|dy\| <= 0.9 m` | `10` (`GRAB_END = 16`) | `240` | `58` | `2.4x` | `240` |
| `Riposte` | `2.2 m` | `160°` front (`GuardBroken`) / `dot >= -0.001` (`Parried`), `\|dy\| <= 1.0 m` | `0` | `240` | `108` | `2.8x` | `240` |

- **Two-Stage Backstab Punch:** Pressing `R1` behind an eligible enemy enters
  `ActionState::BackstabAttempt` (clip `365`, `FistAttack1HandCatch_R_Hit`) without
  claiming or freezing the target. On ticks `10..=16`, both the live 3D grab capsule
  (`Reach::overlaps(e.hurt())`) and `CriticalSpec::eligible` must succeed to enter
  paired `ActionState::Critical` (`459`) + `AiState::Victim(Backstab)` (`24`); otherwise
  the punch whiffs cleanly back to `Idle`.
- **Riposte Priority & Follow-Up:** `Riposte` is evaluated before `Backstab` and may
  cancel directly out of `ActionState::Parry` recovery, selecting parry riposte (`513` /
  enemy `35`) vs. guard-break riposte (`468` / enemy `27`).
- **`GettingUp` Recovery:** Surviving victims transition to `AiState::GettingUp(kind, ticks)`
  (`face_down` clip `8` after backstab, `face_up` clip `7` after riposte; parry riposte
  victim clip `35` hands off at its native clip duration) with `protected()` immunity
  active until standing.

## Multi-Actor Rendering, `F2` Debug Volumes & `F4` 2D HUD

Implemented in `crates/ds2-render/src/pipeline.rs`:

- **Multi-Actor `GpuScene`:** `set_actor` and `update_actor` store isolated per-actor
  instance buffers, per-part `BonePaletteUniform` buffers/bind groups, and per-actor
  `AttachedItemInput` buffers.
- **`F2` Wireframe & `combat_overlay`:** Toggles static collision AABBs, cyan `.ngp`
  navmesh triangles (`set_debug_geometry`), and live 3D capsules (hurtboxes, active
  weapon/fist sweeps, parry volume, and backstab grab capsule). The constant-screen-size
  billboard lock-on reticle renders whenever `LockOn` is active.
- **`F4` 2D Debug HUD (`Hud` / `set_hud`):** Dependency-free `wgpu` screen-space quad
  overlay rendering top-left Player HP (crimson) and Stamina (green, or amber when
  exhausted / `GuardBroken`) and top-right locked/damaged/parried Enemy HP (crimson)
  and Poise (amber, or bright gold when `Parried`).

## Verified Phase 5 Animation Clips

- **Player (`c0001.anibnd.dcx`):**

| Role | Clip ID(s) | Notes |
| --- | --- | --- |
| Idle / Battle Idle | `5` / `73` | `73` active during lock-on / combat stance |
| `SideWalk` (F / B / L / R) | `70`, `72`, `71`, `69` | Lock-on slow strafe |
| `SideWalkJog` (F / B / L / R) | `55`, `58`, `57`, `54` | Lock-on fast strafe (`stick >= 0.5`) |
| Dagger `a21_01_` Attacks | `389`, `377`, `407`, `243`, `500`, `484` | R1_1, R1_2, R2_1, R2_2, Running/Backstep, Rolling |
| Guard / Recoil / Break | `972` / `976` / `658` | `972` upper-body bone-masked `20`-tick guard |
| Medium-Shield Parry | `505` | Model-space X-mirrored (`mirror_parry`) |
| Backstab Grab / Execute | `365` / `459` | `FistAttack1HandCatch_R_Hit` -> backstab execute |
| Riposte (Parry / Guard-Break) | `513` / `468` | Synced `240`-tick criticals |
| Stagger / Death | `695` / `705` | `24`-tick stagger; `150`-tick death before respawn |

- **Hollow Infantry (`c1000.anibnd.dcx`):**

| Role | Clip ID | Archive Name Fragment |
| --- | --- | --- |
| Idle / Walk / Run | `94` / `93` / `92` | `0000_Idle` / `0010_Walk_` / `0010_Jog_` |
| Melee Attack | `105` | `Attack_10_` |
| Stagger | `26` | `DmgStagger_B` (also used for `GuardBroken`) |
| Parried Start / Stun Loop | `34` / `29` | `DmgParryBreak_Sta` / `DmgParryBreak_Loo` |
| Backstab Victim | `24` | `CatchBackStabSlas` |
| Riposte Victim (Parry / Guard-Break) | `35` / `27` | `CatchParryBreakSl` / `CatchGuardBreakSl` |
| Get-Up (Face-Up / Face-Down) | `7` / `8` | `DmgDownFaceUpEnd` / `DmgDownFaceDownEn` |
| Death | `19` | `DieNormalSlash_F` |

## Headless & Retail Acceptance Coverage

- **Synthetic headless unit tests (`cargo test --workspace --locked`):** `ngp::triangle_and_corruption`,
  `navmesh::routes_around_missing_cell`, `navmesh::uphill_route_crosses_short_shared_edge_at_midpoint`,
  `melee::moving_capsules_cross_between_ticks`, `melee::followup_can_stagger_and_kill`,
  `melee::acquire_cycle_release`, `ai::pursuit_interruption_and_return`, `ai::chase_gait_has_hysteresis`,
  `ai::chase_continues_below_a_melee_target`, `defense::shield_arc_stability_and_guard_break`,
  `defense::active_parry_only_intercepts_frontal_hits`, `defense::frontal_riposte_protects_attacker_and_hits_once`,
  `defense::surviving_riposte_protects_until_standing`, `defense::backstab_rechecks_at_confirm_without_locking_early`,
  `encounter::medium_parry_checks_attack_or_torso_for_twelve_native_ticks`, and
  `encounter::moving_blocking_r1_prioritizes_riposte_and_rechecks_grab`.
- **Retail `#[ignore]` integration tests (`DS2_GAME_DIR`):** Majula `m10_04_00_00` navmesh
  boulder-slope traversal and `retail_defense_and_criticals` verifying `sd_1010_m.flv`
  sockets, clip frame counts, blocking, parry, riposte, `GettingUp` immunity, `F5`
  respawn, and backstab punch execution.
