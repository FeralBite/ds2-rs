# Phase 5c — World streaming, bonfires and saves

This clean-room SotFS proposal defines engine behavior and a new save format.
Treat retail field positions, entry roles and map-specific thresholds as
unverified until independently observed. Keep retail input read-only and
store engine saves in a separate application data directory.

## Streaming across a map boundary

Normalize each supported MSB `ConnectCollision` into a directed link with a
stable source map and part key, local collision reference, destination map ID,
and optional activation flag. Resolve the reference in the correct collision
table for that MSB version. Derive the preload volume from the referenced
collision bounds. Supply a validated crossing region, direction and map
placement from world metadata where the record lacks them. Never infer a
reverse link or an identity placement from coincident names.

1. Keep the current map pinned. Near an enabled link, request the destination
   through the VFS once per map generation. Use a larger release distance than
   preload distance to prevent repeated loading near the edge. Share requests
   from multiple links. Deduplicate cycles by map ID and generation.
2. Move from Unloaded through Loading and Staged to Resident. Workers prepare
   MSB placements, collision, navigation, models and textures without touching
   live simulation. Validate references and required assets before publication.
   Discard stale completions after cancellation, warp or load.
3. At a 60 Hz tick boundary, register staged maps in map ID order. Apply
   [persistent flags](#world-state) before spawning actors. Use one map-to-world
   transform for all systems. Assign seam colliders a single owner and connect
   only explicitly matched walkable portals. Render both maps during overlap.
4. On directional crossing, recheck the flag and destination readiness. If
   unavailable, hold movement at the last safe source position and retry.
   On failure keep the source playable, report the link and allow retreat.
   On success switch primary map once, preserving world pose, velocity,
   camera and action time. For local coordinates use
   `inverse(destination_to_world) * source_to_world * local_pose`.
5. Retire the old map only outside the release volume with no actor, path,
   transition or active simulation references. Commit world deltas first,
   detach physics and navigation at the tick boundary, then release render
   resources after outstanding GPU work. Evict unpinned maps first under
   memory pressure. Never drop the player's supporting collision.

Record activation ticks for replay. Replays wait for required assets at the
recorded tick and defer early results. I/O completion cannot advance game time.

## World state

Use stable content IDs across unloads. A global flag key is a numeric event ID.
A map flag key pairs a map ID with a numeric event ID. Bonfire and spawn keys
pair a map ID with a stable placement ID. Keep a registry of defaults, scope
and reset policy. Unknown IDs cannot trigger events.

| Operation | Commit at the end of the tick |
| --- | --- |
| Light | Add the bonfire key to the lit set once. Unlock travel where permitted. |
| Rest | Require a lit, reachable bonfire and safe interaction. Set the respawn key, refill HP, stamina and configured charges, clear rest-scoped effects and respawn eligible enemies. |
| Enemy death | Apply rewards and defeat flags once per spawn incarnation. Persist boss death and any configured kill counter. Ordinary defeated enemies stay absent across streaming until reset. |
| Door, shortcut or pickup | Commit the transition and its flag together. Reapplying the flag on load reconstructs the final state without repeating rewards. |
| Death or warp | Stage the checkpoint or eligible lit travel target, validate a safe grounded spawn, then commit the move and reset rest-scoped state. Fall back to the starting checkpoint for an unset respawn key. |

Order commands by tick, emitter ID and emitter sequence. Apply each command
against the preceding result and emit events only on actual changes. A rest
increments a reset epoch even for unloaded maps. Keep permanent flags, lit
bonfires and exhausted spawn counters across resets. Session-only triggers
expire on unload. Stream eviction alone never acts as a rest.

## Retail SL2 inspection

Open a user-selected copy of an `.sl2` read-only. For a supported BND4 variant,
validate the 64-byte header, version, flags, byte order, file count, entry stride
and data region before reading the directory. Bound all offset arithmetic,
name lengths and decompressed sizes. Reject truncation and conflicting ranges.

Represent each directory entry by ordinal, optional binder ID, decoded name,
data offset, stored length, expanded length and flags. For names such as
`USER_DATA0000` and `USER_DATA0001`, parse the four decimal digits as an
entry key and preserve gaps. Reject duplicate keys. Keep binder ID, directory
order and user-visible character slot distinct.

A supported version needs a verified table mapping entry keys to character
payloads, shared metadata or reserved entries. Only a validated occupancy
record can distinguish an empty slot from an occupied one. Leave unsupported
payloads opaque and report unknown occupancy. Never infer a fixed slot count,
character offsets or an empty character from entry size. Phase 5c provides
directory inspection only. No retail write-back or automatic conversion.

## Engine save v1

One file per engine slot. Save at a committed, safe checkpoint with no combat
or transfer pending. Resume in Idle. Reconstruct derived stats, poses, AI and
streaming caches from content and flags. The following synthetic JSON is a
complete minimal checkpoint.

```json
{
  "version": 1,
  "slot": 0,
  "generation": 7,
  "tick": 3600,
  "content": "fixture-v1",
  "player": {
    "map": "m10_04_00_00",
    "position": [1.0, 0.0, 2.0],
    "yaw_rad": 0.0,
    "hp": 800,
    "stamina": 90.0,
    "souls": 120,
    "attributes": [10, 10, 10, 10, 10, 10, 10, 10, 10],
    "items": [[1, 100, 1, 50]],
    "equipment": [["right_hand", 1]]
  },
  "world": {
    "epoch": 2,
    "lit": [["m10_04_00_00", 3]],
    "respawn": ["m10_04_00_00", 3],
    "global_flags": [[42, true]],
    "map_flags": [["m10_04_00_00", 8, true]],
    "spawns": [["m10_04_00_00", 12, 2, 2]]
  }
}
```

- All keys are required. Use unsigned 32-bit integers unless specified.
  Generation, tick, epoch, defeat epoch and souls are unsigned 64-bit.
  Content identifies the compatible asset and ordered mod set. Position is
  map-local XYZ in metres. Position, yaw and stamina are finite binary32.
- Attributes follow VGR, END, VIT, ATN, STR, DEX, ADP, INT, FTH. Item rows
  contain instance ID, item row ID, positive count and durability. Equipment
  pairs a slot name with an existing instance. Validate against content limits.
- Respawn is null or a lit key. Flag rows end in a Boolean override of the
  registered default. Spawn rows contain map, placement, lifetime kill count
  and last defeat epoch or null. A matching epoch suppresses ordinary respawn.
  Permanent defeat flags and exhaustion take priority.
- Reject duplicate object keys, duplicate record IDs, out-of-range values,
  unknown versions and incompatible content before mutating live state.
  Sort keyed arrays by key. Preserve positional array order.

### Binary envelope and recovery

Use the same schema for both encodings. The binary file contains ASCII
`DS2R` (4 bytes), version (u16 LE), reserved zero (u16 LE), payload byte
length (u32 LE), CRC-32/ISO-HDLC of the payload (u32 LE), then UTF-8 JSON
without a BOM. Require matching versions, an exact length with no trailing
bytes and a 16 MiB payload limit for both formats. CRC detects accidental
corruption. Decode integers without passing through floating point.

Serialize an immutable snapshot to a sibling temporary file. Flush and sync,
reopen and validate, preserve the previous valid generation as a backup,
then atomically replace the slot and sync the directory where supported.
Serialize writers per slot. On load validate primary then backup into scratch
state, stage the map and check the spawn before swapping worlds. Report
backup recovery. Preserve incompatible saves and keep the current world
intact if neither candidate loads. Never silently start a new slot.

## Headless acceptance

Use in-memory maps, synthetic binders and temporary engine slots. Exercise
A → B → A with delayed loads, stale results, disabled links and a missing
destination. Assert one player, continuous support and no duplicate rewards.
Rest while B is unloaded and verify ordinary respawn and permanent defeat on
return. Test sparse and duplicate USER_DATA keys, truncated entries, JSON and
binary round trips, bad lengths, CRC failure, future versions, dangling item
references and interrupted replacement with backup recovery.
