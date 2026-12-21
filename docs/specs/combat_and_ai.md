# Phase 5a — Melee combat and enemy AI

This clean-room SotFS design extends [locomotion and animation](locomotion_and_anim.md)
and [RPG math](rpg_math.md). The Phase 2 resolver owns damage. Timing tables,
socket pairs, perception thresholds and navigation records below are engine inputs.
Validate retail mappings against independently observed data before enabling them.
Keep fixtures synthetic and distribute no game assets.

## Fixed simulation step

Use a monotonically increasing tick at 60 Hz. Accumulate elapsed time, retain excess
time across frames and interpolate only for display. Express windows as zero-based
half-open intervals in simulation ticks. Convert each source event boundary to
the first tick at or after its timestamp using integer arithmetic.

1. Apply queued spawns and inputs in stable actor ID order. Advance existing
   combatants once via `Combatant::tick_frame` (including FSM and regeneration).
   A newly accepted action starts at frame zero after this advance.
2. Read perception from one world snapshot. Choose intents, request legal action
   transitions and move through the Phase 4 controller in actor ID order.
3. Evaluate CPU poses after root motion. Collect contacts for all actors before
   applying damage. Keep render interpolation and worker completion order out of simulation.
4. Resolve contacts by earliest time within the tick, then attacker ID, swing ID,
   target ID, weapon segment and hurtbox ID. Break exact ties lexicographically.
   A collected strike can trade even if its owner is interrupted this tick.
   Read the defender's current state for each call. Publish outcomes in that order
   and synchronize AI with death or stagger before the next decision.

## Swept capsules

An attack profile supplies startup, active and recovery lengths, motion value,
weapon segments and optional zone ranges. A segment names two weapon FLVER
`Dummy.reference_id` values, a radius in metres and an active interval within
the action's active frames. Character dummies 20 (right) and 21 (left) locate
the grip. They do not define the cutting edge.

- Compute each endpoint from the posed hand attachment, weapon grip correction
  and posed weapon dummy transform, using the Phase 4 attachment convention.
  Apply actor world placement once. Reject missing or ambiguous sockets and
  nonpositive radii with a profile diagnostic. Coincident endpoints form a sphere.
- Bind hurt capsules to bone-local point pairs on torso, head and limbs. Evaluate
  both points with the same pose clock as the weapon. Exclude self, dead actors
  and disallowed teams. The movement capsule stays independent.
- For each active tick sample both ends of its time interval. Never sweep from a
  previous clip, teleport or inactive frame. Subdivide curved motion at pose keys
  and deterministic midpoints until chord error is within the profile tolerance.
  Bound subdivision depth and report profiles that exceed the bound.
- Cull with swept bounds expanded by radii and tolerance. For each remaining
  pair, interpolate all four endpoints over each subinterval. Find the earliest
  time when segment distance is at most the sum of radii. Conservative advancement
  can bound closing speed by the sum of the two maximum endpoint speeds.
  Test initial overlap explicitly, handle zero speed and treat gaps within the
  configured tolerance as contact. Endpoint-only tests miss fast blades.
- Allocate a monotonically increasing swing ID on attack acceptance. Share a
  target set across every segment, hurtbox and active tick of that swing. Try
  only the earliest contact per target per tick. Record only `Hit`, including
  zero HP damage. An evasion can be retried on a later active tick. Clear on
  completion or interruption after queued contacts drain. A combo follow-up
  requires a new swing ID.

For example, a synthetic attack with 6 startup, 3 active and 8 recovery ticks
can sweep on frames 6, 7 and 8. A target that evades on 6 and takes a hit on
7 cannot take another on 8. The attacker remains vulnerable to counters on
frames 0 through 16 unless interrupted or cancelled.

## Phase 2 contract

Build one `DamagePacket` from weapon stats, motion value, physical type, ring
state and poise impulse. Classify the first contact by its closest point along
the segment (0 at start, 1 at end) and action frame. Use disjoint profile zones,
including the final endpoint in the last zone. Default to `Standard`.
Call `resolve_hit(&mut target, &packet)` exactly once per eligible attempt.

| Condition | Existing resolver behavior |
| --- | --- |
| Dead or invulnerable | `AlreadyDead` or `EvadedByIframes` leaves HP and poise unchanged. Roll immunity covers `[0, iframes)`, backstep covers `[startup, startup + iframes)`. Use the FSM's Agility-derived durations. |
| Defender in `ActionState::Attack` | Startup through recovery is counter-vulnerable until exit. Physical damage after defense uses `max(100, counter_strength) / 100`, with another 1.125× for Old Leo thrust counters. |
| Sweet spot | Both mitigated channels use 1.125× for `SweetSpot`, 0.8× for `LateSourSpot`, 1× for `CloseShaft` or `Standard`. Leave rounding to the resolver. |
| Surviving defender | Active attacking hyper-armor halves poise damage. A positive impulse reducing poise to zero or below resets it to maximum and forces 24 ticks of stagger. Passive recovery is 0.56/s. |
| HP reaches zero | Death takes precedence over stagger. Emit the death event once. |

## Spawn and navigation inputs

Treat these as normalized records. The current MSB model type alone cannot
establish an enemy part layout. Verify the SotFS part discriminator, offsets
and any external placement or parameter joins per version. Never infer a
think row from a model number or assume every map supplies an NGP navigation mesh.

| Enemy field | Meaning and validation |
| --- | --- |
| ID | Map ID and stable placement key, unique across streamed maps |
| `model` | Bounds-check the part model index against `MODEL_PARAM_ST` and require an enemy declaration. Resolve its name through the VFS. |
| transform | Finite translation in metres, rotation in degrees and positive scale. Use the same MSB transform conversion as map pieces, then apply map placement once. |
| `npc_param_id` | Signed row reference for stats, defenses and rig configuration |
| `think_param_id` | Signed behavior row reference for sight, leash, pursuit and attack selection |

Keep unresolved placements diagnostic-only. Reject invalid references before
spawning. Give each instance its own HP, poise, timers, home transform and path.

Load the map's SotFS `.ngp` (NGP) navigation mesh through the VFS. Decode
walkable polygons and their connectivity into a graph for A*. Give each polygon
a stable face ID, an ordered list of vertex indices and traversal flags. Resolve
each permitted connection to a destination face and a portal on the shared edge.
Preserve direction and boundary markers. Adjacent geometry alone does not grant
passage.

Check counts and ranges before allocation. Reject nonfinite vertices, degenerate
polygons and dangling links. Block forbidden flags, steep faces and portals
narrower than the actor diameter. Missing or invalid navigation leaves pursuit
stationary.

Project feet and goal to the nearest walkable faces within a bounded snap
distance, breaking ties by face ID. Run A* with centroid distance for both
edge cost and straight-line heuristic to the goal centroid. Order by (f, h,
face ID), visit neighbors in ID order and retain the first equal-cost parent.
Follow portal midpoints then the projected goal through the controller.
Replan on goal-face change, blocked path or profile timeout. On failure stop
and retry after the configured delay. Never steer directly through walls.

## EnemyAiStateMachine

SotFS `.esd` (ESD) state machines encode states, transition conditions and
commands. When a verified ESD binding applies to an enemy, resolve its state
and transition references and map supported conditions and commands to the
clean-room `EnemyAiStateMachine` contract below. Diagnose unsupported records.
The state names and tick rules here describe engine behavior and imply no
fixed retail state IDs or one-to-one mapping between enemies and ESD files.

Use integer tick timers and validated per-profile thresholds. Select the nearest
living hostile inside sight range and view cone with unobstructed line of sight,
breaking ties by actor ID. Death and forced stagger override ordinary transitions.
Each decision permits one ordinary transition. AI observes the character FSM
for combat timing and never advances a second animation clock.

| State | Action and exit |
| --- | --- |
| Idle | Scan from home. A visible candidate starts Detect. |
| Detect | Require consecutive visible ticks for the configured delay. Loss resets to Idle. Confirmation locks the target and enters Chase. |
| Chase | Follow the path to the last seen position. On target death, sight timeout or leash violation, clear target and path home, then Idle. With a target in reach, facing and visible with cooldown ready, request an attack. Enter Windup on acceptance. |
| Windup | Run attack startup with capped turning. Lock direction at the first active frame and enter Attack. Require positive startup and active durations. |
| Attack | Enable sweeps only while the action and segment windows agree. Finish recovery with hitboxes off. On action exit set cooldown and return to Chase. |
| Stagger | Cancel pending movement and swing. Wait for the forced action to end, then Chase a valid target or return home via Chase. |
| Dead | Disable attacks, perception and movement. Terminal for this spawn. Apply [world respawn policy](world_and_saves.md) when creating a new instance. |

## Headless acceptance

Use generated rigs, profiles and meshes. Sweep through a moving target between
samples, overlap two limbs and two enemies, then repeat with a fresh swing.
Expect one hit per enemy per swing. Check both sides of every immunity and
counter boundary, exact poise depletion and lethal priority. Test disconnected
and equal-cost paths, invalid references and sight loss. Replay the same inputs
at 30 and 144 render FPS and compare per-tick states, paths and ordered hits.
