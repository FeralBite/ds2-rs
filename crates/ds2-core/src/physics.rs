//! Deterministic 60 Hz `rapier3d` collision world and SotFS player character controller.

use ds2_formats::HkxCollisionMesh;
use glam::{Mat4, Quat, Vec2, Vec3};
use rapier3d::control::{
    CharacterAutostep, CharacterLength, EffectiveCharacterMovement, KinematicCharacterController,
};
use rapier3d::geometry::{ColliderBuilder, ColliderHandle, Ray, TriMeshFlags};
use rapier3d::math::{Pose, Vector};
use rapier3d::parry::shape::Capsule;
use rapier3d::pipeline::{PhysicsWorld, QueryFilter};

use crate::state_machine::{ActionState, CharacterStateMachine, StateTransitionError};
use crate::state_machine::{CancelFrames, Command};
use crate::stats::{BACKSTEP_STARTUP_FRAMES_60FPS, EquipLoadState, RollTier};
use crate::{AttackKind, AttackStepSpec, MovesetSpec};

/// Fixed simulation timestep (60 Hz).
pub const FIXED_DT_60HZ: f32 = 1.0 / 60.0;
/// World gravity along `-Y` (`m/s²`).
pub const GRAVITY_Y: f32 = -9.81;
/// Radial analog stick deadzone.
pub const ANALOG_DEADZONE_RADIAL: f32 = 0.15;
/// Half-angle for soft 8-directional stick snapping (`±7.5°`).
pub const DIR8_SNAP_HALF_ANGLE_RAD: f32 = 7.5 * std::f32::consts::PI / 180.0;

/// Measured SotFS walk speed (`m/s`).
pub const WALK_SPEED: f32 = 1.71;
/// Baseline strafe speed (`m/s`).
pub const STRAFE_SPEED: f32 = 3.20;
/// Measured SotFS jog speed (`m/s`).
pub const JOG_SPEED: f32 = 4.30;
/// Measured SotFS sprint speed (`m/s`).
pub const SPRINT_SPEED: f32 = 6.00;

/// Sprint stamina drain per second.
pub const SPRINT_STAMINA_PER_SEC: f32 = 13.5;
/// Clean-room tuning. ChrEquipLoadParam row 1 contains 0/30/70/100/120,
/// but WeaponStaminaCostParam describes attacks, not dodge or recovery.
/// Preserve the stat curve and ring modifiers, pacing player recovery at
/// 36 points/s unloaded and one fifth of that rate while guarding.
pub const PLAYER_REGEN_BASE: f32 = 36.;
/// One-shot roll stamina cost.
pub const ROLL_STAMINA_COST: f32 = 30.0;
/// One-shot backstep stamina cost.
pub const BACKSTEP_STAMINA_COST: f32 = 22.0;
/// Default light attack stamina cost.
pub const DEFAULT_ATTACK_STAMINA_COST: f32 = 24.0;
/// Normal stamina regen delay (`0.70 s` @ 60 Hz).
pub const STAMINA_REGEN_DELAY_FRAMES: u32 = 42;
/// Exhausted stamina regen delay (`1.60 s` @ 60 Hz).
pub const STAMINA_EXHAUSTED_DELAY_FRAMES: u32 = 96;

/// Fast roll total duration in simulation ticks.
pub const FAST_ROLL_TOTAL_FRAMES: u32 = 92;
/// Fast recovery in simulation ticks.
pub const FAST_ROLL_CANCEL_FRAME: u32 = 48;
/// Fat roll total duration (60 Hz frames).
pub const FAT_ROLL_TOTAL_FRAMES: u32 = 108;
/// Heavy recovery in simulation ticks.
pub const FAT_ROLL_CANCEL_FRAME: u32 = 60;
/// Backstep total duration (60 Hz frames).
pub const BACKSTEP_TOTAL_FRAMES: u32 = 70;
/// Backstep cancel window start frame.
pub const BACKSTEP_CANCEL_FRAME: u32 = 30;

#[derive(Clone, Copy, Debug)]
pub struct BackstepSpec {
    pub frames: u32,
    pub distance: f32,
    pub cost: f32,
    pub attack: u32,
    pub dodge: u32,
}
impl RollTier {
    pub fn backstep(self) -> Option<BackstepSpec> {
        let (frames, distance, cost, attack, dodge) = match self {
            Self::Fast => (
                BACKSTEP_TOTAL_FRAMES,
                2.304276,
                BACKSTEP_STAMINA_COST,
                BACKSTEP_CANCEL_FRAME,
                28,
            ),
            // ShortTired trajectory and CancelControl. Cost is a tuning
            // fallback, using the roll budget for a heavy dodge.
            Self::Fat => (90, 0.499885, ROLL_STAMINA_COST, 40, 34),
            _ => (100, 0.5, ROLL_STAMINA_COST, 100, 100),
        };
        Some(BackstepSpec {
            frames,
            distance,
            cost,
            attack,
            dodge,
        })
    }
}
/// Maximum press-to-release duration (seconds) for a tap to trigger a dodge rather than Sprint.
pub const DODGE_TAP_MAX_DURATION_SEC: f32 = 0.250;

/// Default player capsule radius (`m`).
pub const CAPSULE_RADIUS: f32 = 0.35;
/// Default player capsule half-height (`m`, total height `1.70 m`).
pub const CAPSULE_HALF_HEIGHT: f32 = 0.50;
/// Maximum walkable slope angle (`60°`).
pub const MAX_SLOPE_CLIMB_ANGLE_RAD: f32 = 60.0 * std::f32::consts::PI / 180.0;
/// Maximum autostep height (`m`).
pub const AUTOSTEP_MAX_HEIGHT: f32 = 0.38;
/// Ground-snap distance descending ramps/stairs (`m`).
pub const GROUND_SNAP_DISTANCE: f32 = 0.25;

/// Applies DS2 SotFS radial deadzone (`0.15`) and `±7.5°` 8-directional snapping to a stick vector.
pub fn apply_sotfs_analog_deadzone(raw: Vec2) -> Vec2 {
    let mag = raw.length();
    if mag < ANALOG_DEADZONE_RADIAL {
        return Vec2::ZERO;
    }
    let scaled = ((mag - ANALOG_DEADZONE_RADIAL) / (1.0 - ANALOG_DEADZONE_RADIAL)).clamp(0.0, 1.0);
    let mut angle = raw.y.atan2(raw.x);
    let step = std::f32::consts::FRAC_PI_4;
    let nearest = (angle / step).round() * step;
    if (angle - nearest).abs() <= DIR8_SNAP_HALF_ANGLE_RAD {
        angle = nearest;
    }
    let (s, c) = angle.sin_cos();
    Vec2::new(c * scaled, s * scaled)
}

/// Classification of a static collider recorded for debug bounds inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColliderKind {
    TriMesh,
    ConvexHull,
}

/// World-space AABB recorded for each inserted static collider (`F2` wireframe bounds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColliderDebugAabb {
    pub kind: ColliderKind,
    pub min: Vec3,
    pub max: Vec3,
}

/// Aggregate collider counts and world-space bounds reported by [`CollisionWorld::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CollisionWorldStats {
    pub trimesh_count: usize,
    pub triangle_count: usize,
    pub convex_hull_count: usize,
    pub convex_vertex_count: usize,
    pub world_min: Vec3,
    pub world_max: Vec3,
}

/// Static map collision world backed by `rapier3d` with `enhanced-determinism`.
pub struct CollisionWorld {
    world: PhysicsWorld,
    opponents: Vec<ColliderHandle>,
    debug_aabbs: Vec<ColliderDebugAabb>,
    trimesh_count: usize,
    triangle_count: usize,
    convex_hull_count: usize,
    convex_vertex_count: usize,
}

#[derive(Clone, Copy)]
pub struct OpponentCollider(ColliderHandle);

const ENEMY_RADIUS: f32 = 0.32;
const ENEMY_CENTER: f32 = 0.62 + ENEMY_RADIUS;

// Keep the tangential component. Resolve pre-existing penetration over several ticks.
fn slide_past_actor(delta: Vec3, normal: Vec3, gap: f32) -> Vec3 {
    let minimum = if gap < 0. {
        (-gap * 0.25).min(0.04)
    } else {
        -gap
    };
    delta + normal * (minimum - delta.dot(normal)).max(0.)
}

fn terrain_controller(tuning: &LocomotionTuning) -> KinematicCharacterController {
    KinematicCharacterController {
        up: Vector::Y,
        offset: CharacterLength::Absolute(tuning.offset),
        slide: tuning.slide,
        autostep: Some(CharacterAutostep {
            max_height: CharacterLength::Absolute(tuning.autostep_max_height),
            min_width: CharacterLength::Absolute(tuning.autostep_min_width),
            include_dynamic_bodies: false,
        }),
        max_slope_climb_angle: tuning.max_slope_climb_angle,
        min_slope_slide_angle: tuning
            .min_slope_slide_angle
            .max(tuning.max_slope_climb_angle),
        snap_to_ground: Some(CharacterLength::Absolute(tuning.snap_to_ground)),
        normal_nudge_factor: 1.0e-4,
    }
}

impl Default for CollisionWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl CollisionWorld {
    /// Creates an empty collision world configured for deterministic 60 Hz steps.
    pub fn new() -> Self {
        let mut world = PhysicsWorld::new();
        world.gravity = Vector::new(0.0, GRAVITY_Y, 0.0);
        world.integration_parameters.dt = FIXED_DT_60HZ;
        Self {
            world,
            opponents: Vec::new(),
            debug_aabbs: Vec::new(),
            trimesh_count: 0,
            triangle_count: 0,
            convex_hull_count: 0,
            convex_vertex_count: 0,
        }
    }

    /// Inserts a static triangle mesh collider in `FLVER` Left-Handed Y-Up space.
    pub fn add_static_trimesh(
        &mut self,
        vertices: &[Vec3],
        triangles: &[[u32; 3]],
    ) -> Option<ColliderHandle> {
        if vertices.is_empty() || triangles.is_empty() {
            return None;
        }
        let vlen = vertices.len();
        let valid_tris: Vec<[u32; 3]> = triangles
            .iter()
            .copied()
            .filter(|&[a, b, c]| {
                a != b
                    && b != c
                    && a != c
                    && (a as usize) < vlen
                    && (b as usize) < vlen
                    && (c as usize) < vlen
            })
            .collect();
        if valid_tris.is_empty() {
            return None;
        }
        let pts: Vec<Vector> = vertices
            .iter()
            .map(|v| Vector::new(v.x, v.y, v.z))
            .collect();
        let builder = ColliderBuilder::trimesh_with_flags(
            pts.clone(),
            valid_tris.clone(),
            TriMeshFlags::FIX_INTERNAL_EDGES,
        )
        .or_else(|_| ColliderBuilder::trimesh(pts, valid_tris.clone()))
        .ok()?;
        let collider = builder.build();
        let handle = self.world.colliders.insert(collider);
        if let Some((bmin, bmax)) = compute_points_aabb(vertices) {
            self.debug_aabbs.push(ColliderDebugAabb {
                kind: ColliderKind::TriMesh,
                min: bmin,
                max: bmax,
            });
        }
        self.trimesh_count += 1;
        self.triangle_count += valid_tris.len();
        Some(handle)
    }

    /// Inserts a static convex hull collider in `FLVER` Left-Handed Y-Up space.
    pub fn add_static_convex_hull(&mut self, vertices: &[Vec3]) -> Option<ColliderHandle> {
        if vertices.len() < 4 {
            return None;
        }
        let pts: Vec<Vector> = vertices
            .iter()
            .map(|v| Vector::new(v.x, v.y, v.z))
            .collect();
        let collider = ColliderBuilder::convex_hull(&pts)?.build();
        let handle = self.world.colliders.insert(collider);
        if let Some((bmin, bmax)) = compute_points_aabb(vertices) {
            self.debug_aabbs.push(ColliderDebugAabb {
                kind: ColliderKind::ConvexHull,
                min: bmin,
                max: bmax,
            });
        }
        self.convex_hull_count += 1;
        self.convex_vertex_count += vertices.len();
        Some(handle)
    }

    /// Inserts all triangle meshes and convex hulls from a parsed [`HkxCollisionMesh`] transformed
    /// by `world_matrix`. Returns the number of colliders inserted.
    pub fn add_hkx_collision(&mut self, mesh: &HkxCollisionMesh, world_matrix: Mat4) -> usize {
        let mut added = 0usize;
        let tri = mesh.transformed_trimesh(world_matrix);
        if self
            .add_static_trimesh(&tri.vertices, &tri.triangles)
            .is_some()
        {
            added += 1;
        }
        for hull in &mesh.convex_hulls {
            let xformed: Vec<Vec3> = hull
                .vertices
                .iter()
                .map(|&v| world_matrix.transform_point3(v))
                .collect();
            if self.add_static_convex_hull(&xformed).is_some() {
                added += 1;
            }
        }
        added
    }

    /// Returns aggregate collider counts and world-space bounding extents.
    pub fn stats(&self) -> CollisionWorldStats {
        let mut world_min = Vec3::ZERO;
        let mut world_max = Vec3::ZERO;
        if let Some(first) = self.debug_aabbs.first() {
            world_min = first.min;
            world_max = first.max;
            for b in &self.debug_aabbs[1..] {
                world_min = world_min.min(b.min);
                world_max = world_max.max(b.max);
            }
        }
        CollisionWorldStats {
            trimesh_count: self.trimesh_count,
            triangle_count: self.triangle_count,
            convex_hull_count: self.convex_hull_count,
            convex_vertex_count: self.convex_vertex_count,
            world_min,
            world_max,
        }
    }

    /// Returns recorded world-space collider AABBs for debug wireframe visualization.
    pub fn debug_aabbs(&self) -> &[ColliderDebugAabb] {
        &self.debug_aabbs
    }

    /// Advances the `rapier3d` world and refreshes the broad-phase BVH for queries.
    pub fn step(&mut self) {
        self.world.step();
    }

    /// Casts a ray and returns `(distance, normal)` of the first hit.
    pub fn cast_ray_normal(&self, origin: Vec3, dir: Vec3, max_toi: f32) -> Option<(f32, Vec3)> {
        let n_dir = dir.normalize_or_zero();
        if n_dir == Vec3::ZERO {
            return None;
        }
        let ray = Ray::new(
            Vector::new(origin.x, origin.y, origin.z),
            Vector::new(n_dir.x, n_dir.y, n_dir.z),
        );
        let (_h, hit) =
            self.world
                .cast_ray_and_get_normal(&ray, max_toi, true, Default::default())?;
        Some((
            hit.time_of_impact,
            Vec3::new(hit.normal.x, hit.normal.y, hit.normal.z),
        ))
    }

    /// Opponents use separate movement and damage volumes.
    pub fn add_opponent(&mut self, foot: Vec3) -> OpponentCollider {
        let center = foot + Vec3::Y * ENEMY_CENTER;
        let handle = self.world.colliders.insert(
            ColliderBuilder::capsule_y(0.62, ENEMY_RADIUS)
                .translation(Vector::from_array(center.to_array()))
                .build(),
        );
        self.opponents.push(handle);
        OpponentCollider(handle)
    }

    pub fn place_opponent(&mut self, handle: OpponentCollider, foot: Vec3) {
        self.world.colliders[handle.0].set_translation(Vector::from_array(
            (foot + Vec3::Y * ENEMY_CENTER).to_array(),
        ));
    }

    // Read current transforms directly: the BVH only refreshes after all actors move.
    fn actor_motion(
        &self,
        actor: Option<ColliderHandle>,
        foot: Vec3,
        radius: f32,
        desired: Vec3,
        separation: f32,
    ) -> Vec3 {
        let mut motion = desired;
        let speed = desired.length();
        for &h in &self.opponents {
            let other = &self.world.colliders[h];
            if actor == Some(h) || !other.is_enabled() {
                continue;
            }
            let offset =
                foot + Vec3::Y * ENEMY_CENTER - Vec3::from_array(other.translation().to_array());
            if offset.y.abs() >= 1.7 {
                continue;
            }
            let away = offset.with_y(0.);
            let distance = away.length();
            let normal = away.try_normalize().unwrap_or(Vec3::X);
            let gap = distance - radius - ENEMY_RADIUS;
            if distance < separation {
                let weight = ((separation - distance)
                    / (separation - radius - ENEMY_RADIUS).max(0.01))
                .min(1.);
                // Consistent handedness lets even collinear pursuers pass each other.
                motion += (normal + 0.45 * Vec3::Y.cross(normal)) * speed * weight * weight;
                motion = motion.clamp_length_max(speed);
            }
            motion = slide_past_actor(motion, normal, gap);
        }
        motion
    }

    fn move_on_terrain(
        &self,
        center: Vec3,
        shape: Capsule,
        delta: Vec3,
        tuning: &LocomotionTuning,
    ) -> EffectiveCharacterMovement {
        let terrain = |h, _: &rapier3d::geometry::Collider| !self.opponents.contains(&h);
        let queries = self
            .world
            .query_pipeline_with_filter(QueryFilter::default().predicate(&terrain));
        // Keep Rapier's contact sweep active at rest. A zero displacement
        // takes its separate depenetration path, which can lose floor contact.
        let delta = if delta == Vec3::ZERO {
            -Vec3::Y * 0.003
        } else {
            delta
        };
        terrain_controller(tuning).move_shape(
            FIXED_DT_60HZ,
            &queries,
            &shape,
            &Pose::from_translation(Vector::from_array(center.to_array())),
            Vector::from_array(delta.to_array()),
            |_| {},
        )
    }

    /// Sweep only against terrain. Actors constrain horizontal motion separately.
    pub fn move_opponent(
        &mut self,
        handle: OpponentCollider,
        foot: Vec3,
        delta: Vec3,
        player: Vec3,
        separation: f32,
    ) -> Vec3 {
        self.move_opponent_with_tuning(
            handle,
            foot,
            delta,
            player,
            separation,
            &LocomotionTuning::default(),
        )
    }

    /// Use the same terrain settings as the active player.
    pub fn move_opponent_with_tuning(
        &mut self,
        handle: OpponentCollider,
        foot: Vec3,
        delta: Vec3,
        player: Vec3,
        separation: f32,
        tuning: &LocomotionTuning,
    ) -> Vec3 {
        let mut delta = self.actor_motion(Some(handle.0), foot, ENEMY_RADIUS, delta, separation);
        let offset = foot - player;
        if offset.y.abs() < 1.7 {
            let away = offset.with_y(0.);
            delta = slide_past_actor(
                delta,
                away.try_normalize().unwrap_or(Vec3::X),
                away.length() - ENEMY_RADIUS - CAPSULE_RADIUS,
            );
        }
        let moved = self.move_on_terrain(
            foot + Vec3::Y * ENEMY_CENTER,
            Capsule::new_y(0.62, ENEMY_RADIUS),
            delta.with_y(0.),
            tuning,
        );
        if !moved.grounded {
            return foot;
        }
        let next = foot + Vec3::from_array(moved.translation.to_array());
        self.place_opponent(handle, next);
        next
    }

    pub fn set_opponent_alive(&mut self, handle: OpponentCollider, alive: bool) {
        self.world.colliders[handle.0].set_enabled(alive);
        self.step();
    }

    /// Returns a reference to the underlying `rapier3d` [`PhysicsWorld`].
    pub fn inner(&self) -> &PhysicsWorld {
        &self.world
    }
}

fn compute_points_aabb(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    let first = *points.first()?;
    let mut min = first;
    let mut max = first;
    for &p in &points[1..] {
        if p.is_finite() {
            min = min.min(p);
            max = max.max(p);
        }
    }
    Some((min, max))
}

/// Distinguishes short tap-release dodge (`< 250 ms`) from hold Sprint (`>= 250 ms`) on a shared
/// dodge/dash button (`Space` / gamepad East button).
#[derive(Debug, Clone, Copy, Default)]
pub struct DodgeSprintInput {
    held_duration_sec: f32,
    consumed: bool,
}

impl DodgeSprintInput {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns (tap released, sprint held). Each down sample accounts for one tick.
    pub fn update(&mut self, button_down: bool, dt_sec: f32) -> (bool, bool) {
        if button_down {
            self.held_duration_sec += dt_sec.max(0.0);
            (false, self.held_duration_sec >= DODGE_TAP_MAX_DURATION_SEC)
        } else {
            let tap = !self.consumed
                && self.held_duration_sec > 0.0
                && self.held_duration_sec < DODGE_TAP_MAX_DURATION_SEC;
            self.reset();
            (tap, false)
        }
    }
}

/// Optional lengths in simulation ticks from the loaded animation set.
#[derive(Debug, Clone, Copy, Default)]
pub struct ActionClipFrames {
    pub fast_roll: Option<u32>,
    pub fat_roll: Option<u32>,
    pub backstep: Option<u32>,
    pub fat_backstep: Option<u32>,
    pub attack: Option<u32>,
    pub heavy_attack: Option<u32>,
    pub jump: Option<u32>,
    pub landing: Option<u32>,
}

fn turn_towards(yaw: f32, target: f32, turn_rate: f32) -> f32 {
    let delta = target - yaw;
    let limit = turn_rate * FIXED_DT_60HZ;
    let next = yaw + delta.sin().atan2(delta.cos()).clamp(-limit, limit);
    next.sin().atan2(next.cos())
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LocomotionTuning {
    pub walk: f32,
    pub jog: f32,
    pub sprint: f32,
    pub fast_roll_distance: f32,
    pub fat_roll_distance: f32,
    pub strafe: f32,
    pub acceleration: f32,
    pub braking: f32,
    pub turn_rate: f32,
    pub sprint_turn_rate: f32,
    pub pivot_angle: f32,
    pub pivot_frames: u32,
    pub landing_distance: f32,
    /// Upward takeoff velocity in m/s and airborne acceleration in m/s².
    pub jump_speed: f32,
    pub jump_gravity: f32,
    pub jump_sprint_multiplier: f32,
    /// Recovery at 60 Hz. None follows the animation length.
    pub landing_recovery_frames: Option<u32>,
    pub gravity: f32,
    /// Terrain angles in radians, measured from horizontal.
    pub max_slope_climb_angle: f32,
    pub min_slope_slide_angle: f32,
    /// Absolute terrain clearances in metres.
    pub autostep_max_height: f32,
    pub autostep_min_width: f32,
    pub snap_to_ground: f32,
    pub offset: f32,
    pub slide: bool,
}
impl Default for LocomotionTuning {
    fn default() -> Self {
        Self {
            walk: WALK_SPEED,
            jog: JOG_SPEED,
            sprint: SPRINT_SPEED,
            fast_roll_distance: 6.,
            fat_roll_distance: 3.6,
            strafe: STRAFE_SPEED,
            acceleration: 24.,
            braking: 32.,
            turn_rate: 10.,
            sprint_turn_rate: 6.,
            pivot_angle: 120_f32.to_radians(),
            pivot_frames: 12,
            landing_distance: 1.8,
            jump_speed: 4.6,
            jump_gravity: -17.0,
            jump_sprint_multiplier: 1.1,
            landing_recovery_frames: Some(36),
            gravity: GRAVITY_Y,
            max_slope_climb_angle: MAX_SLOPE_CLIMB_ANGLE_RAD,
            min_slope_slide_angle: MAX_SLOPE_CLIMB_ANGLE_RAD,
            autostep_max_height: AUTOSTEP_MAX_HEIGHT,
            autostep_min_width: 0.10,
            snap_to_ground: GROUND_SNAP_DISTANCE,
            offset: 0.02,
            slide: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpPhase {
    Takeoff,
    Fall,
    Land,
}

/// Active movement gait reported by [`PlayerCharacterController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocomotionGait {
    Idle,
    Walk,
    Strafe,
    Jog,
    Sprint,
    JogTurn180,
    WalkTurn180,
    Roll,
    Backstep,
    Jump,
    Attack,
}

/// A resolved hand request stays separate from playback until accepted.
#[derive(Debug, Clone, Copy)]
pub struct ParryRequest {
    pub button: crate::morpheme_runtime::HandButton,
    pub left: bool,
    pub clip: i32,
    pub clock: Option<crate::timeact::Playback>,
    pub spec: crate::defense::ShieldSpec,
}

/// Per-frame player control input for [`PlayerCharacterController::step_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct LocomotionInput {
    /// Raw stick/WASD vector (`x` right, `y` forward).
    pub move_stick: Vec2,
    /// Blended maximum horizontal speed during a belt action.
    pub movement_limit: Option<f32>,
    /// Camera yaw in radians used to project `move_stick` into world XZ.
    pub camera_yaw: f32,
    pub sprint: bool,
    pub strafe: bool,
    /// Direct action requests for callers that already classify their inputs.
    pub roll_pressed: bool,
    pub backstep_pressed: bool,
    pub dodge_down: bool,
    /// Press edge retained even for taps entirely between simulation ticks.
    pub dodge_pressed: bool,
    pub jump_pressed: bool,
    pub heavy_attack_pressed: bool,
    pub attack_pressed: bool,
    pub dual_pressed: bool,
    pub left_pressed: bool,
    pub critical_position: Option<Vec3>,
    pub block: bool,
    pub parry_pressed: bool,
    pub parry_request: Option<ParryRequest>,
    pub support_light_pressed: bool,
    pub shield_bash_pressed: bool,
    /// Optional exact horizontal roll speed (`m/s`) derived from `.nsa` root motion.
    pub roll_root_motion_speed: Option<f32>,
}

/// Deterministic 60 Hz player capsule controller integrated with [`CharacterStateMachine`].
#[derive(Debug, Clone)]
pub struct PlayerCharacterController {
    pub death_ticks: Option<u32>,
    pub action_graph: Option<crate::morpheme_runtime::MorphemeRuntime>,
    pub action_clips: std::sync::Arc<std::collections::HashMap<i32, String>>,
    pub action_binding: Option<crate::morpheme_runtime::PlayerActionBinding>,
    pub dodge_load: crate::stats::EquipLoadState,
    pub locked_on: bool,
    /// Center position of the physics capsule in `FLVER` world space.
    pub position: Vec3,
    /// Smoothed model heading in radians, independent of travel direction.
    pub facing_yaw: f32,
    pub vertical_velocity: f32,
    pub grounded: bool,
    pub gait: LocomotionGait,
    pub stamina: f32,
    pub max_stamina: f32,
    pub stamina_delay_frames: u32,
    pub exhausted: bool,
    pub equip_load: EquipLoadState,
    pub roll_iframes_60fps: u32,
    pub backstep_iframes_60fps: u32,
    pub state_machine: CharacterStateMachine,
    pub capsule_radius: f32,
    pub capsule_half_height: f32,
    pub clip_frames: ActionClipFrames,
    /// State simulated this tick, before advancing the action clock.
    pub playback_state: ActionState,
    /// Latched on a successful attack transition for the entire clip.
    pub heavy_attack: bool,
    pub moveset: MovesetSpec,
    pub dual_moveset: Option<MovesetSpec>,
    pub left_moveset: Option<MovesetSpec>,
    pub left_attack: bool,
    buffered_left: bool,
    pub parry_spec: Option<crate::defense::ShieldSpec>,
    pub dual_attack: bool,
    buffered_dual: bool,
    pub tuning: LocomotionTuning,
    pub attack_instance_id: u64,
    pub attack_kind: AttackKind,
    pub(crate) attack_step: AttackStepSpec,
    pub timelines: crate::timeact::Timelines,
    pub unmapped_attack: Option<AttackKind>,
    pub shield_clip: i32,
    pub parry_left: bool,
    buffered_parry: Option<ParryRequest>,
    pub parry_clock: Option<crate::timeact::Playback>,
    pub jump_phase: JumpPhase,
    pub phase_frame: u32,
    pub pivot_frame: u32,
    travel_direction: Vec3,
    speed: f32,
    jump_launch_speed: f32,
    dodge: DodgeSprintInput,
    sprint_retap_frames: u32,
    buffered_roll_dir: Vec3,
    action_direction: Vec3,
}

impl PlayerCharacterController {
    pub fn movement_speed(&self) -> f32 {
        self.speed
    }

    /// Creates a new player controller at `spawn_position` (capsule center).
    pub fn new(spawn_position: Vec3, max_stamina: f32, equip_load: EquipLoadState) -> Self {
        let moveset = MovesetSpec::default();
        Self {
            tuning: LocomotionTuning::default(),
            attack_instance_id: 0,
            death_ticks: None,
            action_graph: None,
            action_clips: Default::default(),
            action_binding: None,
            dodge_load: equip_load,
            locked_on: false,
            timelines: Default::default(),
            unmapped_attack: None,
            shield_clip: -1,
            parry_left: false,
            buffered_parry: None,
            parry_clock: None,
            attack_kind: AttackKind::Light(0),
            attack_step: moveset.r1_chain[0],
            moveset,
            dual_moveset: None,
            left_moveset: None,
            left_attack: false,
            buffered_left: false,
            parry_spec: None,
            dual_attack: false,
            buffered_dual: false,
            jump_phase: JumpPhase::Takeoff,
            phase_frame: 0,
            pivot_frame: 0,
            travel_direction: Vec3::Z,
            speed: 0.,
            jump_launch_speed: 0.,
            position: spawn_position,
            facing_yaw: 0.0,
            vertical_velocity: 0.0,
            grounded: false,
            gait: LocomotionGait::Idle,
            stamina: max_stamina,
            max_stamina,
            stamina_delay_frames: 0,
            exhausted: false,
            equip_load,
            roll_iframes_60fps: 20,
            backstep_iframes_60fps: 12,
            state_machine: CharacterStateMachine::new(),
            capsule_radius: CAPSULE_RADIUS,
            capsule_half_height: CAPSULE_HALF_HEIGHT,
            clip_frames: ActionClipFrames::default(),
            playback_state: ActionState::Idle,
            heavy_attack: false,
            dodge: DodgeSprintInput::default(),
            sprint_retap_frames: 0,
            buffered_roll_dir: Vec3::ZERO,
            action_direction: Vec3::Z,
        }
    }

    /// World-space position of the bottom of the player's feet.
    pub fn foot_position(&self) -> Vec3 {
        self.position - Vec3::Y * (self.capsule_half_height + self.capsule_radius)
    }

    /// Model matrix placing the player's feet at [`Self::foot_position`] oriented by `self.facing_yaw`.
    ///
    /// DS2 `FLVER` character models face `-Z` in bind space, so a `PI` yaw offset aligns the
    /// rendered mesh with world movement forward (`+Z` at `yaw == 0`).
    pub fn world_matrix(&self) -> Mat4 {
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(self.facing_yaw + std::f32::consts::PI),
            self.foot_position(),
        )
    }

    pub fn recovery_rate(&self, guarding: bool) -> f32 {
        self.equip_load.stamina_regen_per_sec
            * (PLAYER_REGEN_BASE / crate::stats::BASE_STAMINA_REGEN_PER_SEC)
            * if guarding { 0.2 } else { 1. }
    }

    /// Attempts to spend stamina and apply normal or exhausted regeneration delay.
    pub fn spend_stamina(&mut self, amount: f32) -> Result<(), StateTransitionError> {
        if self.exhausted || self.stamina <= 0.0 {
            return Err(StateTransitionError::InsufficientStamina);
        }
        self.stamina -= amount;
        self.start_regen_delay();
        Ok(())
    }

    /// Apply the normal or exhausted delay after a stamina expenditure.
    pub fn start_regen_delay(&mut self) {
        if self.stamina <= 0.0 {
            self.exhausted = true;
            self.stamina_delay_frames = STAMINA_EXHAUSTED_DELAY_FRAMES;
        } else {
            self.stamina_delay_frames = STAMINA_REGEN_DELAY_FRAMES;
        }
    }

    fn bind_controls(&mut self) {
        use crate::timeact::CancelKind::*;
        let state = self.state_machine.state();
        let Some(sample) = self.timeact_sample(state) else {
            return;
        };
        let a = sample.timeline;
        if a.cancels.is_empty() {
            return;
        }
        let release = |kind| {
            let Some(time) = a.release(kind) else {
                return u32::MAX;
            };
            let mut lo = 0;
            let mut hi = match state {
                ActionState::Parry {
                    startup,
                    active,
                    recovery,
                    ..
                } => startup + active + recovery,
                _ => state.default_cancel_start_frame().unwrap_or_default(),
            };
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let sec = match state {
                    ActionState::Attack { .. } => self.attack_seconds(mid),
                    ActionState::Parry { .. } => self.parry_seconds(mid),
                    _ => mid as f32 / 60.,
                };
                if sec < time { lo = mid + 1 } else { hi = mid }
            }
            lo
        };
        let combo = (0..4).map(|i| release(Combo(i))).min().unwrap();
        self.state_machine.set_windows(CancelFrames {
            combo,
            dodge: release(Roll),
            movement: release(Move),
        });
    }

    fn dodge_binding(
        &self,
        step: bool,
        direction_deg: f32,
    ) -> Option<crate::morpheme_runtime::PlayerActionBinding> {
        use crate::morpheme_runtime::*;
        #[cfg(test)]
        if self.action_graph.is_none() {
            return Some(PlayerActionBinding {
                selection: Selection {
                    clip: if step { 81002 } else { 81001 },
                    seconds: 1.,
                    looping: false,
                    path: vec![],
                },
                mirrored: false,
                distance: None,
                transition_seconds: 0.,
            });
        }
        let graph = self.action_graph.as_ref()?;
        let b = graph.resolve_dodge(DodgeRequest {
            step,
            direction_deg,
            tier: self.equip_load.roll_tier,
            locked: self.locked_on,
        })?;
        self.validate_binding(b)
    }
    fn validate_binding(
        &self,
        b: crate::morpheme_runtime::PlayerActionBinding,
    ) -> Option<crate::morpheme_runtime::PlayerActionBinding> {
        let graph = self.action_graph.as_ref()?;
        let id = i32::try_from(b.selection.clip).ok()?;
        let key = self.action_clips.get(&id)?;
        let track = self.timelines.get(&id)?;
        if !track.duration.is_finite()
            || track.duration <= 0.
            || !graph
                .network
                .clips
                .get(&b.selection.clip)?
                .strip_suffix(".nsa")?
                .eq_ignore_ascii_case(key)
        {
            return None;
        }
        Some(b)
    }
    /// A missing route still enters the dead state and starts the recovery clock.
    pub fn enter_death(
        &mut self,
        request: crate::morpheme_runtime::DeathRequest,
        items: &mut crate::item_use::ItemUseController,
        effects: &mut crate::sp_effect_runtime::SpEffectRuntime,
    ) -> bool {
        if self.death_ticks.is_some() {
            return false;
        }
        self.death_ticks = Some(0);
        self.reset_buttons();
        self.locked_on = false;
        self.buffered_parry = None;
        self.state_machine = CharacterStateMachine::for_playback(ActionState::Dead);
        self.playback_state = ActionState::Dead;
        items.cancel();
        effects.clear_temporary();
        self.action_binding = self
            .action_graph
            .as_ref()
            .and_then(|g| g.resolve_death(request))
            .and_then(|b| self.validate_binding(b));
        true
    }
    pub fn respawn_due(&self) -> bool {
        self.death_ticks.is_some_and(|t| t >= 150)
    }
    pub fn advance_death(&mut self) {
        if let Some(t) = &mut self.death_ticks {
            *t = t.saturating_add(1)
        }
    }
    pub fn respawn_at(&self, spawn: Vec3) -> Self {
        let mut fresh = Self::new(spawn, self.max_stamina, self.equip_load);
        fresh.clip_frames = self.clip_frames;
        fresh.action_graph = self.action_graph.clone();
        if let Some(g) = &mut fresh.action_graph {
            g.reset_player_playback()
        }
        fresh.action_clips = self.action_clips.clone();
        fresh.timelines = self.timelines.clone();
        fresh
    }

    fn commit_dodge(
        &mut self,
        next: ActionState,
        cost: f32,
        binding: crate::morpheme_runtime::PlayerActionBinding,
    ) -> Result<(), StateTransitionError> {
        if self.exhausted || self.stamina <= 0. {
            return Err(StateTransitionError::InsufficientStamina);
        }
        self.state_machine.transition(next)?;
        self.action_binding = Some(binding);
        self.dodge_load = self.equip_load;
        self.spend_stamina(cost)
    }
    /// Requests a roll honoring equip-load [`RollTier`], stamina, and cancel windows.
    pub fn try_roll(&mut self, world_dir: Vec3) -> Result<(), StateTransitionError> {
        let angle = if world_dir.length_squared() > 1e-4 {
            let a = world_dir.x.atan2(world_dir.z) - self.facing_yaw;
            a.sin().atan2(a.cos()).to_degrees()
        } else {
            0.
        };
        let binding = self
            .dodge_binding(false, angle)
            .ok_or(StateTransitionError::ActionLocked)?;
        let (total_frames, cancel_frame) = match self.equip_load.roll_tier {
            RollTier::Fast => (
                self.clip_frames.fast_roll.unwrap_or(FAST_ROLL_TOTAL_FRAMES),
                FAST_ROLL_CANCEL_FRAME,
            ),
            RollTier::Fat => (
                self.clip_frames.fat_roll.unwrap_or(FAT_ROLL_TOTAL_FRAMES),
                FAT_ROLL_CANCEL_FRAME,
            ),
            RollTier::Overburdened | RollTier::Encumbered => (90, 90),
        };
        let total_frames = if self.action_graph.is_some() {
            (binding.selection.seconds * 60.).round().max(1.) as u32
        } else {
            total_frames
        };
        let next = ActionState::Roll {
            frame: 0,
            total_frames,
            iframes: if self.equip_load.roll_tier.overloaded() {
                0
            } else {
                self.roll_iframes_60fps
            },
        };
        if !self.state_machine.can_enter(next) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.commit_dodge(next, ROLL_STAMINA_COST, binding)?;
        // No Move event on these tracks. Only a matching command can hand off early.
        self.state_machine.set_windows(CancelFrames {
            combo: if self.equip_load.roll_tier.overloaded() {
                total_frames
            } else if self.equip_load.roll_tier == RollTier::Fast {
                30
            } else {
                52
            },
            dodge: cancel_frame,
            movement: total_frames,
        });
        if !self.dodge_load.roll_tier.overloaded() {
            self.bind_controls();
        }
        self.action_direction = if world_dir.length_squared() > 1e-4 {
            world_dir.normalize()
        } else {
            let (sy, cy) = self.facing_yaw.sin_cos();
            Vec3::new(sy, 0.0, cy)
        };
        self.facing_yaw = self.action_direction.x.atan2(self.action_direction.z);
        Ok(())
    }

    /// Requests a backstep honoring stamina and cancel windows.
    pub fn try_backstep(&mut self) -> Result<(), StateTransitionError> {
        let spec = self
            .equip_load
            .roll_tier
            .backstep()
            .ok_or(StateTransitionError::EquipLoadBlocked)?;
        let binding = self
            .dodge_binding(true, 180.)
            .ok_or(StateTransitionError::ActionLocked)?;
        let next = ActionState::Backstep {
            frame: 0,
            startup_frames: BACKSTEP_STARTUP_FRAMES_60FPS,
            iframes: if self.equip_load.roll_tier.overloaded() {
                0
            } else {
                self.backstep_iframes_60fps
            },
            total_frames: if self.action_graph.is_some() {
                (binding.selection.seconds * 60.).round().max(1.) as u32
            } else if self.equip_load.roll_tier.overloaded() {
                spec.frames
            } else if self.equip_load.roll_tier == RollTier::Fast {
                self.clip_frames.backstep.unwrap_or(spec.frames)
            } else {
                self.clip_frames.fat_backstep.unwrap_or(spec.frames)
            },
        };
        if !self.state_machine.can_enter(next) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.commit_dodge(next, spec.cost, binding)?;
        self.state_machine.set_windows(CancelFrames {
            combo: spec.attack,
            dodge: spec.dodge,
            movement: spec.frames,
        });
        if !self.dodge_load.roll_tier.overloaded() {
            self.bind_controls();
        }
        let (sy, cy) = self.facing_yaw.sin_cos();
        self.action_direction = Vec3::new(-sy, 0.0, -cy);
        Ok(())
    }

    pub fn attack_seconds(&self, frame: u32) -> f32 {
        self.attack_step.seconds(frame)
    }

    /// Right and left swept volumes for the interval just integrated.
    pub fn active_hands(&self) -> [bool; 2] {
        if matches!(self.playback_state, ActionState::Attack { .. })
            && let Some(sample) = self.timeact_sample(self.playback_state)
        {
            let mut hands = [false; 2];
            for hit in sample.hits() {
                let (hand, _slot) = hit.hand_slot(self.left_attack, self.dual_attack);
                hands[hand] = true;
            }
            return hands;
        }
        if CharacterStateMachine::for_playback(self.playback_state).is_attack_active() {
            [!self.left_attack, self.left_attack || self.dual_attack]
        } else {
            [false; 2]
        }
    }

    /// Requests a default light attack honoring stamina and cancel windows.
    pub fn try_attack(&mut self) -> Result<(), StateTransitionError> {
        self.buffered_dual = false;
        self.buffered_left = false;
        self.start_attack(Command::Light)
    }

    // Mirrored actions exchange the source clip's primary and secondary tracks.
    fn combo_index(&self, left: bool, heavy: bool) -> usize {
        let mirrored = match self.state_machine.state() {
            ActionState::Parry { weapon_clip, .. } => weapon_clip.is_none() && self.parry_left,
            ActionState::Attack { .. } => self.left_attack,
            _ => false,
        };
        usize::from(heavy) + 2 * usize::from(left ^ mirrored)
    }

    /// None means no authored handoff tracks. The FSM then owns recovery.
    pub fn combo_allowed(&self, left: bool, heavy: bool) -> Option<bool> {
        let sample = self.timeact_sample(self.state_machine.state())?;
        let index = self.combo_index(left, heavy);
        (!sample.timeline.cancels.is_empty())
            .then(|| sample.allows(crate::timeact::CancelKind::Combo(index)))
    }

    fn start_parry(&mut self) -> Result<(), StateTransitionError> {
        let Some(request) = self.buffered_parry else {
            return Ok(());
        };
        let state = self.state_machine.state();
        let mut shield = request.spec;
        use crate::morpheme_runtime::HandButton::*;
        // In a two-hand stance the support button and the primary button
        // operate the same item, but request different cancel tracks.
        let off = matches!(request.button, L1 | L2);
        let secondary = off ^ (request.left && shield.weapon_parry_clip.is_some());
        let heavy = matches!(request.button, R2 | L2);
        if !crate::defense::free(state) && self.combo_allowed(secondary, heavy) != Some(true) {
            return Err(StateTransitionError::ActionLocked);
        }
        if !self.grounded || self.exhausted || self.stamina < shield.stamina_cost {
            return Ok(());
        }
        if let Some(t) = self.timelines.get(&request.clip)
            && let Some(w) = t.parries.first()
        {
            let at = |time: f32| {
                request
                    .clock
                    .map_or_else(|| (time * 60.).ceil() as u32, |clock| clock.ticks(time))
            };
            shield.startup = at(w.start);
            shield.active = at(w.end).saturating_sub(shield.startup);
            shield.recovery = at(t.duration).saturating_sub(shield.startup + shield.active);
        }
        if !shield.parry(&mut self.state_machine, &mut self.stamina) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.parry_left = request.left;
        self.shield_clip = request.clip;
        self.parry_clock = request.clock;
        self.bind_controls();
        self.start_regen_delay();
        Ok(())
    }

    fn start_attack(&mut self, command: Command) -> Result<(), StateTransitionError> {
        let heavy = !matches!(command, Command::Light | Command::SupportLight);
        use AttackKind::*;
        // CancelControl_Attack1H/2H ends later than the light follow-up.
        let dual = self.buffered_dual && self.dual_moveset.is_some();
        let left = self.buffered_left && !dual;
        let live = self.combo_allowed(dual || left, heavy);
        if live.is_none()
            && heavy
            && let ActionState::Roll { frame, .. } = self.state_machine.state()
            && frame
                < if self.dodge_load.roll_tier == RollTier::Fast {
                    54
                } else {
                    68
                }
        {
            return Err(StateTransitionError::ActionLocked);
        }
        let same_hand = self.dual_attack == dual && self.left_attack == left;
        if live == Some(false) {
            return Err(StateTransitionError::ActionLocked);
        } else if live.is_none()
            && let ActionState::Attack { frame, .. } = self.state_machine.state()
            && let Some(handoffs) = self.attack_step.attack_handoffs
            && frame < handoffs[self.combo_index(dual || left, heavy)]
        {
            return Err(StateTransitionError::ActionLocked);
        }
        let moveset = if left {
            self.left_moveset
                .as_ref()
                .ok_or(StateTransitionError::ActionLocked)?
        } else if dual {
            self.dual_moveset.as_ref().unwrap()
        } else {
            &self.moveset
        };
        let kind = match (heavy, self.state_machine.state(), self.attack_kind) {
            (false, _, _) if command == Command::SupportLight => SupportLight,
            (true, _, _) if command == Command::ShieldBash => ShieldBash,
            (false, ActionState::Roll { .. }, _) if !dual && !left => RollingAttack,
            (false, ActionState::Backstep { .. }, _) if !dual && !left => BackstepAttack,
            (false, ActionState::Attack { .. }, Light(i)) if same_hand => {
                Light((i + 1) % moveset.r1_chain.len().max(1))
            }
            (true, ActionState::Attack { .. }, Heavy(i))
                if same_hand && i + 1 < moveset.r2_chain.len() =>
            {
                Heavy(i + 1)
            }
            (true, _, _) => Heavy(0),
            _ if !dual && !left && self.gait == LocomotionGait::Sprint => RunningAttack,
            _ => Light(0),
        };
        let step = moveset
            .step(kind)
            .ok_or(StateTransitionError::ActionLocked)?;
        // An unbound step must never gain synthetic hit windows in live combat.
        if !self.timelines.is_empty()
            && step
                .clip
                .and_then(|id| self.timelines.get(&id))
                .is_none_or(|a| a.hits.is_empty())
        {
            self.unmapped_attack = Some(kind);
            return Err(StateTransitionError::ActionLocked);
        }
        #[cfg(test)]
        let mut step = step;
        #[cfg(test)]
        if self.timelines.is_empty()
            && let Some(total) = if heavy {
                self.clip_frames.heavy_attack
            } else {
                self.clip_frames.attack
            }
        {
            step.clip = None;
            step.duration_frames = total;
            step.attack_handoffs = None;
            step.recovery_start = None;
            step.combo_cancel_frame = total;
            step.roll_cancel_frame = total;
            step.move_cancel_frame = total;
            step.windup_turn_frames = 0;
        }
        let total = step.duration_frames.max(1);
        let startup = step.startup.min(total);
        let active = step.active.min(total - startup);
        let next = ActionState::Attack {
            frame: 0,
            startup,
            active,
            recovery: total - startup - active,
        };
        if !self.state_machine.can_enter(next) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.spend_stamina(step.stamina_cost)?;
        self.state_machine.transition(next)?;
        self.state_machine.set_windows(CancelFrames {
            combo: step
                .attack_handoffs
                .map_or(step.combo_cancel_frame, |a| *a.iter().min().unwrap())
                .max(startup + active),
            dodge: step.roll_cancel_frame.max(startup + active),
            movement: step.move_cancel_frame.max(startup + active),
        });
        self.attack_instance_id += 1;
        self.attack_kind = kind;
        self.attack_step = step;
        self.heavy_attack = heavy;
        self.dual_attack = dual;
        self.left_attack = left;
        self.bind_controls();
        Ok(())
    }

    /// Discard pending taps on focus or camera mode changes.
    pub fn reset_buttons(&mut self) {
        self.dodge.reset();
        self.state_machine.clear_buffer();
        self.sprint_retap_frames = 0;
    }

    fn start_jump(&mut self) -> Result<(), StateTransitionError> {
        if !self.state_machine.can_enter(ActionState::Locomotion) {
            return Err(StateTransitionError::ActionLocked);
        }
        self.spend_stamina(30.0)?;
        self.state_machine.transition(ActionState::Jump {
            frame: 0,
            clip_frames: self.clip_frames.jump.unwrap_or_default(),
            landed_at: None,
        })?;
        self.action_direction = Vec3::new(self.facing_yaw.sin(), 0.0, self.facing_yaw.cos());
        self.jump_launch_speed = self.tuning.sprint * self.tuning.jump_sprint_multiplier;
        self.vertical_velocity = self.tuning.jump_speed;
        self.jump_phase = JumpPhase::Takeoff;
        self.phase_frame = 0;
        self.grounded = false;
        Ok(())
    }

    /// Advances the character controller by one deterministic 60 Hz frame.
    pub fn step_frame(&mut self, world: &CollisionWorld, input: &LocomotionInput) {
        self.step_with_motion(world, input, |_| None);
    }

    /// Sample local (+Z forward) displacement after input transitions, before the capsule sweep.
    pub fn step_with_motion(
        &mut self,
        world: &CollisionWorld,
        input: &LocomotionInput,
        sample: impl FnOnce(&Self) -> Option<Vec3>,
    ) {
        if self.death_ticks.is_some() {
            return;
        }
        self.locked_on = input.strafe;
        let tune = self.tuning;
        let landing_ticks = tune
            .landing_recovery_frames
            .or(self.clip_frames.landing)
            .unwrap_or(44)
            .max(2);
        let dt = FIXED_DT_60HZ;
        let stick = apply_sotfs_analog_deadzone(input.move_stick);
        let stick_mag = stick.length().min(1.0);

        let (cam_sy, cam_cy) = input.camera_yaw.sin_cos();
        let cam_fwd = Vec3::new(cam_sy, 0.0, cam_cy);
        let cam_right = Vec3::new(cam_cy, 0.0, -cam_sy);
        let wish_dir = (cam_fwd * stick.y + cam_right * stick.x).normalize_or_zero();

        let pressed =
            input.dodge_pressed || (input.dodge_down && self.dodge.held_duration_sec == 0.0);
        let was_sprinting = self.gait == LocomotionGait::Sprint;
        // Releasing the shared key ends sprint, so retain a short re-press window.
        if was_sprinting && !input.dodge_down {
            self.sprint_retap_frames = 15;
        }
        let retap = pressed && (was_sprinting || self.sprint_retap_frames > 0);
        if retap {
            self.dodge.consumed = true;
        }
        let (tap, held) = self.dodge.update(input.dodge_down, dt);
        let tap = tap || (pressed && !input.dodge_down);
        if (retap || (was_sprinting && input.jump_pressed)) && self.grounded {
            let _ = self.start_jump();
        } else if input.roll_pressed || input.backstep_pressed || (tap && !retap) {
            if input.roll_pressed || (!input.backstep_pressed && stick_mag > 0.0) {
                self.buffered_roll_dir = wish_dir;
                self.state_machine.buffer(Command::Roll);
            } else {
                self.state_machine.buffer(Command::Backstep);
            }
        } else if input.parry_pressed
            && (input.parry_request.is_some() || self.parry_spec.is_some())
        {
            self.buffered_parry = input.parry_request.or_else(|| {
                self.parry_spec.map(|spec| ParryRequest {
                    button: if self.parry_left {
                        crate::morpheme_runtime::HandButton::L2
                    } else {
                        crate::morpheme_runtime::HandButton::R2
                    },
                    spec,
                    left: self.parry_left,
                    clip: spec.weapon_parry_clip.unwrap_or(self.shield_clip),
                    clock: self.parry_clock,
                })
            });
            self.state_machine.buffer(Command::Parry);
        } else if input.shield_bash_pressed || input.support_light_pressed {
            self.buffered_dual = false;
            self.buffered_left = false;
            self.state_machine.buffer(if input.shield_bash_pressed {
                Command::ShieldBash
            } else {
                Command::SupportLight
            });
        } else if input.heavy_attack_pressed {
            self.buffered_dual = input.dual_pressed;
            self.buffered_left = input.left_pressed;
            self.state_machine.buffer(Command::Heavy);
        } else if input.attack_pressed {
            self.buffered_dual = input.dual_pressed;
            self.buffered_left = input.left_pressed;
            self.state_machine.buffer(Command::Light);
        }
        if let Some(cmd) = self.state_machine.pending() {
            let result = match cmd {
                Command::Light | Command::Heavy | Command::ShieldBash | Command::SupportLight => {
                    self.start_attack(cmd)
                }
                Command::Roll => self.try_roll(self.buffered_roll_dir),
                Command::Backstep => self.try_backstep(),
                Command::Parry => self.start_parry(),
            };
            if result != Err(StateTransitionError::ActionLocked) {
                self.state_machine.clear_buffer();
            }
        }
        // Guard has its own release track, independent of movement or dodge.
        if input.block
            && self.grounded
            && self.state_machine.pending().is_none()
            && self
                .timeact_sample(self.state_machine.state())
                .is_some_and(|s| s.allows(crate::timeact::CancelKind::Guard))
        {
            self.state_machine = CharacterStateMachine::for_playback(ActionState::Locomotion);
        }
        if stick_mag > 0.
            && matches!(
                self.state_machine.state(),
                ActionState::Attack { .. } | ActionState::Roll { .. } | ActionState::Parry { .. }
            )
            && self.state_machine.pending().is_none()
        {
            let _ = self.state_machine.transition(ActionState::Locomotion);
        }
        if !matches!(
            self.state_machine.state(),
            ActionState::Idle | ActionState::Locomotion | ActionState::StanceSwitch { .. }
        ) {
            self.speed = 0.;
        }
        let forward = |yaw: f32| Vec3::new(yaw.sin(), 0., yaw.cos());
        let mut horiz_vel = Vec3::ZERO;
        let mut sprinting_now = false;

        match self.state_machine.state() {
            ActionState::Idle | ActionState::Locomotion | ActionState::StanceSwitch { .. } => {
                if stick_mag > 0.0 {
                    let can_sprint = input.movement_limit.is_none()
                        && !input.block
                        && (held || input.sprint)
                        && !self.exhausted
                        && self.equip_load.load_percent <= 100.0;
                    let (speed, gait) = if can_sprint {
                        sprinting_now = true;
                        (tune.sprint, LocomotionGait::Sprint)
                    } else if input.strafe {
                        (tune.strafe * stick_mag, LocomotionGait::Strafe)
                    } else if stick_mag < 0.5 {
                        (tune.walk * (stick_mag / 0.5).max(0.4), LocomotionGait::Walk)
                    } else {
                        (tune.jog * stick_mag, LocomotionGait::Jog)
                    };
                    let pivot = match self.gait {
                        LocomotionGait::Walk => Some(LocomotionGait::WalkTurn180),
                        LocomotionGait::Jog | LocomotionGait::Sprint => {
                            Some(LocomotionGait::JogTurn180)
                        }
                        _ => None,
                    };
                    if pivot.is_some() {
                        self.pivot_frame = 0;
                    }
                    let continuing = matches!(
                        self.gait,
                        LocomotionGait::JogTurn180 | LocomotionGait::WalkTurn180
                    );
                    let reversing = forward(self.facing_yaw).dot(wish_dir) < tune.pivot_angle.cos();
                    let braking = !input.strafe
                        && self.pivot_frame < tune.pivot_frames
                        && (continuing || (pivot.is_some() && reversing));
                    if braking {
                        self.gait = pivot.unwrap_or(self.gait);
                        self.pivot_frame += 1;
                        sprinting_now = false;
                    } else {
                        self.gait = gait;
                    }
                    if !input.strafe || can_sprint {
                        self.facing_yaw = turn_towards(
                            self.facing_yaw,
                            wish_dir.x.atan2(wish_dir.z),
                            if can_sprint {
                                tune.sprint_turn_rate
                            } else {
                                tune.turn_rate
                            },
                        );
                    }
                    let target = if braking { 0. } else { speed };
                    self.speed +=
                        (target - self.speed).clamp(-tune.braking * dt, tune.acceleration * dt);
                    self.travel_direction = if input.strafe && !can_sprint {
                        wish_dir
                    } else {
                        forward(self.facing_yaw)
                    };
                    if let Some(limit) = input.movement_limit {
                        self.speed = self.speed.min(limit);
                        if limit == 0. || (limit <= tune.walk && !input.strafe) {
                            self.gait = if limit > 0. {
                                LocomotionGait::Walk
                            } else {
                                LocomotionGait::Idle
                            };
                        }
                    }
                    horiz_vel = self.travel_direction * self.speed;
                    let _ = self.state_machine.transition(ActionState::Locomotion);
                } else {
                    self.speed = (self.speed - tune.braking * dt)
                        .max(0.)
                        .min(input.movement_limit.unwrap_or(f32::INFINITY));
                    horiz_vel = self.travel_direction * self.speed;
                    self.gait = LocomotionGait::Idle;
                    let _ = self.state_machine.transition(ActionState::Idle);
                }
            }
            ActionState::Roll {
                frame,
                total_frames,
                ..
            } => {
                self.gait = LocomotionGait::Roll;
                if let Some(rm_speed) = input.roll_root_motion_speed {
                    horiz_vel = self.action_direction * rm_speed.max(0.0);
                } else {
                    let active_frames = ((total_frames as f32) * (64.0 / 92.0)).round().max(1.0);
                    if (frame as f32) < active_frames {
                        let u = (frame as f32) / active_frames;
                        let base_dist = if self.dodge_load.roll_tier.overloaded() {
                            0.503
                        } else if self.dodge_load.roll_tier == RollTier::Fat {
                            tune.fat_roll_distance
                        } else {
                            tune.fast_roll_distance
                                * self.dodge_load.roll_distance_multiplier.max(0.4)
                        };
                        let active_dur = active_frames * FIXED_DT_60HZ;
                        let speed = (base_dist / active_dur) * 1.5 * (1.0 - u * u);
                        horiz_vel = self.action_direction * speed;
                    }
                }
            }
            ActionState::Jump {
                frame, landed_at, ..
            } => {
                self.gait = LocomotionGait::Jump;
                if let Some(start) = landed_at {
                    // Sum a linearly decaying impulse over the ticks after touchdown.
                    let ticks = landing_ticks;
                    let remaining = ticks.saturating_sub(frame - start) as f32;
                    let fraction = 2. * remaining / (ticks as f32 * (ticks - 1) as f32);
                    horiz_vel = self.action_direction * (tune.landing_distance * fraction / dt);
                } else {
                    // Takeoff and Fall change animation only. Carry until contact.
                    horiz_vel = self.action_direction * self.jump_launch_speed;
                }
            }
            ActionState::Backstep {
                frame,
                total_frames,
                ..
            } => {
                self.gait = LocomotionGait::Backstep;
                let spec = self.dodge_load.roll_tier.backstep();
                let travel = total_frames.clamp(1, 24);
                let distance = spec.map_or(0., |s| s.distance);
                if frame < travel {
                    horiz_vel = self.action_direction * (distance / (travel as f32 * dt));
                }
            }
            ActionState::Attack {
                frame,
                startup,
                active,
                ..
            } => {
                self.gait = LocomotionGait::Attack;
                if input.strafe && frame < startup {
                    self.facing_yaw = turn_towards(self.facing_yaw, input.camera_yaw, 18.);
                } else if !input.strafe
                    && frame < self.attack_step.windup_turn_frames.min(startup)
                    && stick_mag > 0.
                {
                    self.facing_yaw = turn_towards(
                        self.facing_yaw,
                        wish_dir.x.atan2(wish_dir.z),
                        tune.turn_rate,
                    );
                }
                let travel = (startup + active).max(1);
                if frame < travel {
                    horiz_vel = forward(self.facing_yaw)
                        * (self.attack_step.fallback_distance / (travel as f32 * dt));
                }
            }
            ActionState::Critical { .. } => {
                self.gait = LocomotionGait::Idle;
                if let Some(goal) = input.critical_position {
                    horiz_vel = (goal - self.foot_position())
                        .with_y(0.)
                        .clamp_length_max(0.08)
                        / dt;
                    self.facing_yaw = turn_towards(self.facing_yaw, input.camera_yaw, 0.14);
                }
            }
            _ => {
                self.gait = LocomotionGait::Idle;
            }
        }

        if input.strafe
            && !matches!(
                self.state_machine.state(),
                ActionState::Critical { .. }
                    | ActionState::BackstabAttempt { .. }
                    | ActionState::Parry { .. }
            )
            && matches!(self.gait, LocomotionGait::Idle | LocomotionGait::Strafe)
        {
            self.facing_yaw = turn_towards(self.facing_yaw, input.camera_yaw, tune.turn_rate);
        }
        self.sprint_retap_frames =
            if self.gait == LocomotionGait::Jog || self.gait == LocomotionGait::Walk {
                self.sprint_retap_frames.saturating_sub(1)
            } else {
                0
            };

        // Stamina drain / regen
        if sprinting_now {
            self.stamina = (self.stamina - SPRINT_STAMINA_PER_SEC * dt).max(0.0);
            if self.stamina <= 0.0 {
                self.exhausted = true;
                self.stamina_delay_frames = STAMINA_EXHAUSTED_DELAY_FRAMES;
            } else {
                self.stamina_delay_frames = STAMINA_REGEN_DELAY_FRAMES;
            }
        } else if self.stamina_delay_frames > 0 {
            // The dodge cooldown starts at recovery even with no queued action.
            let recovering = match self.state_machine.state() {
                ActionState::Parry {
                    weapon_clip: Some(_),
                    ..
                } => false,
                ActionState::Roll { frame, .. } => {
                    frame
                        >= if self.dodge_load.roll_tier == RollTier::Fast {
                            FAST_ROLL_CANCEL_FRAME
                        } else {
                            FAT_ROLL_CANCEL_FRAME
                        }
                }
                ActionState::Backstep { frame, .. } => frame >= 24,
                ActionState::Attack { frame, .. } => {
                    frame
                        >= self
                            .attack_step
                            .recovery_start
                            .unwrap_or(self.attack_step.move_cancel_frame)
                }
                _ => true,
            };
            if recovering {
                self.stamina_delay_frames -= 1;
            }
        } else {
            let guarding =
                input.block && self.grounded && crate::defense::free(self.state_machine.state());
            let rate = self.recovery_rate(guarding);
            self.stamina = (self.stamina + rate * dt).min(self.max_stamina);
            if self.exhausted && self.stamina > 0. {
                self.exhausted = false;
            }
        }

        // Gravity
        if self.grounded && self.vertical_velocity <= 0.0 {
            // Rapier projects horizontal input up the contact plane and snaps
            // on descents. Downward input subtracts from the uphill tangent.
            self.vertical_velocity = 0.;
        } else {
            let gravity = if matches!(
                self.state_machine.state(),
                ActionState::Jump {
                    landed_at: None,
                    ..
                }
            ) {
                tune.jump_gravity
            } else {
                tune.gravity
            };
            self.vertical_velocity += gravity * dt;
        }

        if matches!(
            self.gait,
            LocomotionGait::Attack | LocomotionGait::Roll | LocomotionGait::Backstep
        ) && let Some(delta) = sample(self).filter(|v| v.is_finite())
        {
            horiz_vel = Quat::from_rotation_y(self.facing_yaw) * delta / dt;
        }
        let horizontal = world.actor_motion(
            None,
            self.foot_position(),
            self.capsule_radius,
            horiz_vel.with_y(0.) * dt,
            0.,
        );
        let moved = world.move_on_terrain(
            self.position,
            Capsule::new_y(self.capsule_half_height, self.capsule_radius),
            horizontal.with_y(self.vertical_velocity * dt),
            &tune,
        );

        self.position += Vec3::new(
            moved.translation.x,
            moved.translation.y,
            moved.translation.z,
        );
        self.grounded = moved.grounded;
        if self.grounded && self.vertical_velocity <= 0.0 {
            self.vertical_velocity = 0.0;
        }

        if self.grounded && self.vertical_velocity <= 0.0 {
            self.state_machine.land_jump(landing_ticks);
        }
        if let ActionState::Jump {
            frame, landed_at, ..
        } = self.state_machine.state()
        {
            let phase = if landed_at.is_some() {
                JumpPhase::Land
            } else if self.vertical_velocity < 0. {
                JumpPhase::Fall
            } else {
                JumpPhase::Takeoff
            };
            self.phase_frame = if phase == self.jump_phase && frame > 0 {
                self.phase_frame.saturating_add(1)
            } else {
                0
            };
            self.jump_phase = phase;
        }
        self.playback_state = self.state_machine.state();
        if !matches!(
            self.playback_state,
            ActionState::Roll { .. } | ActionState::Backstep { .. }
        ) {
            self.action_binding = None;
        }
        self.state_machine.tick_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::compute_equip_load_state;

    fn make_quad(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        // Counter-clockwise winding viewed from +Y produces +Y outward normals in RH/rapier math.
        (vec![a, b, c, d], vec![[0, 2, 1], [0, 3, 2]])
    }

    fn grounded_player() -> (CollisionWorld, PlayerCharacterController) {
        let mut world = CollisionWorld::new();
        let (vertices, triangles) = make_quad(
            Vec3::new(-20., 0., -20.),
            Vec3::new(20., 0., -20.),
            Vec3::new(20., 0., 20.),
            Vec3::new(-20., 0., 20.),
        );
        world.add_static_trimesh(&vertices, &triangles);
        settle_player(world)
    }

    // A plane isolates the landing impulse from triangle contact tolerances.
    fn flat_jump_world() -> (CollisionWorld, PlayerCharacterController) {
        let mut world = CollisionWorld::new();
        world.world.colliders.insert(
            ColliderBuilder::halfspace(rapier3d::na::Unit::new_unchecked(Vector::Y)).build(),
        );
        settle_player(world)
    }

    fn settle_player(mut world: CollisionWorld) -> (CollisionWorld, PlayerCharacterController) {
        world.step();
        let mut player = PlayerCharacterController::new(
            Vec3::Y * 0.9,
            100.,
            compute_equip_load_state(12, 22., &[], 0.),
        );
        for _ in 0..30 {
            player.step_frame(&world, &LocomotionInput::default());
        }
        assert!(player.grounded);
        (world, player)
    }

    #[test]
    fn item_limit_bounds_sprint_run_and_strafe_even_at_speed() {
        for limit in [0., 0.35] {
            for (sprint, strafe) in [(true, false), (false, false), (true, true)] {
                let (world, mut player) = flat_jump_world();
                let mut input = LocomotionInput {
                    move_stick: Vec2::Y,
                    sprint,
                    strafe,
                    ..Default::default()
                };
                for _ in 0..30 {
                    player.step_frame(&world, &input);
                }
                assert!(player.movement_speed() > limit);
                input.movement_limit = Some(limit);
                for _ in 0..30 {
                    let before = player.position;
                    player.step_frame(&world, &input);
                    assert_eq!(player.movement_speed(), limit);
                    assert_ne!(player.gait, LocomotionGait::Sprint);
                    let distance = (player.position - before).with_y(0.).length();
                    assert!((distance - limit * FIXED_DT_60HZ).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn upper_body_changes_keep_gait_but_lock_attacks() {
        use crate::equipment::{GearChange, PlayerLoadout};
        for change in [
            GearChange::Cycle { left: true },
            GearChange::Cycle { left: false },
            GearChange::Toggle { hold: false },
            GearChange::Toggle { hold: true },
        ] {
            for (stick, sprint, strafe) in [
                (Vec2::Y * 0.4, false, false),
                (Vec2::Y, true, false),
                (Vec2::X, false, true),
            ] {
                let (world, mut p) = grounded_player();
                let input = LocomotionInput {
                    move_stick: stick,
                    sprint,
                    strafe,
                    ..Default::default()
                };
                p.step_frame(&world, &input);
                let gait = p.gait;
                p.state_machine
                    .transition(PlayerLoadout::default().switch_action(change))
                    .unwrap();
                for _ in 0..20 {
                    let prev = p.position;
                    assert_eq!(p.try_attack(), Err(StateTransitionError::ActionLocked));
                    p.step_frame(&world, &input);
                    assert!(matches!(p.playback_state, ActionState::StanceSwitch { .. }));
                    assert_eq!(p.gait, gait);
                    assert!(p.position.distance(prev) > 0.001);
                }
            }
        }
    }

    #[test]
    fn motion_rates_align_contact_and_buffered_handoffs() {
        use AttackKind::*;
        for (handoff, duration, startup, active, rates, total, link) in [
            (40, 90, 16, 10, [1.1, 1.2], 77, 36),
            (40, 120, 26, 11, [0.95, 1.], 122, 42),
            (64, 140, 35, 13, [1.2, 1.4], 106, 52),
        ] {
            let (world, mut p) = grounded_player();
            let m = &mut p.moveset;
            m.r1_chain[0].startup = startup;
            m.r1_chain[0].active = active;
            m.set_handoffs(Light(0), duration, [handoff; 6]);
            m.apply_playback(Light(0), rates);
            let step = m.r1_chain[0];
            assert_eq!(
                (step.duration_frames, step.combo_cancel_frame),
                (total, link)
            );
            assert!(
                step.seconds(total - 1) < duration as f32 / 60.
                    && step.seconds(total) >= duration as f32 / 60.
            );
            for frame in 0..=link {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        attack_pressed: frame == 0 || frame == link - 8,
                        ..Default::default()
                    },
                );
                assert_eq!(p.attack_kind, Light(usize::from(frame == link)));
                if frame < link - 1 {
                    assert_eq!(p.try_roll(Vec3::Z), Err(StateTransitionError::ActionLocked));
                }
            }
        }
    }

    #[test]
    fn left_combo_and_heavy_spend_offhand_stamina_and_only_sweep_left() {
        for heavy in [false, true] {
            let (world, mut p) = grounded_player();
            let mut left = MovesetSpec::dagger_1h();
            left.r1_chain[0].stamina_cost = 11.;
            left.r2_chain[0].stamina_cost = 17.;
            p.left_moveset = Some(left);
            let before = p.stamina;
            let mut swept = false;
            for frame in 0..=42 {
                let press = frame == 0 || (!heavy && frame == 39);
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        left_pressed: press,
                        attack_pressed: press && !heavy,
                        heavy_attack_pressed: press && heavy,
                        ..Default::default()
                    },
                );
                if frame == 0 {
                    assert_eq!(before - p.stamina, if heavy { 17. } else { 11. });
                }
                assert!(p.left_attack && !p.dual_attack);
                let [r, l] = p.active_hands();
                assert!(!r);
                swept |= l;
            }
            assert!(swept);
            assert_eq!(
                p.attack_kind,
                if heavy {
                    AttackKind::Heavy(0)
                } else {
                    AttackKind::Light(1)
                }
            );
        }
    }

    #[test]
    fn buffered_combo_starts_on_exact_frame_and_expires_without_followup() {
        for heavy in [false, true] {
            let (world, mut player) = grounded_player();
            let press = LocomotionInput {
                attack_pressed: !heavy,
                heavy_attack_pressed: heavy,
                ..Default::default()
            };
            player.step_frame(&world, &press);
            let steps = if heavy {
                vec![AttackKind::Heavy(1)]
            } else {
                vec![AttackKind::Light(1), AttackKind::Light(0)]
            };
            for kind in steps {
                let instance = player.attack_instance_id;
                let cancel = player.attack_step.combo_cancel_frame;
                for frame in 1..=cancel {
                    let input = if frame == cancel - 3 {
                        press
                    } else {
                        Default::default()
                    };
                    player.step_frame(&world, &input);
                    assert_eq!(player.playback_state.current_frame(), frame % cancel);
                }
                assert_eq!(player.attack_kind, kind);
                assert_eq!(player.attack_instance_id, instance + 1);
            }
            for _ in 1..player.attack_step.duration_frames {
                player.step_frame(&world, &Default::default());
            }
            assert_eq!(player.state_machine.state(), ActionState::Idle);
        }
    }

    #[test]
    fn dagger_late_taps_wait_for_the_requested_window() {
        for heavy in [false, true] {
            for cmd in [Command::Light, Command::Heavy, Command::Roll] {
                let (world, mut p) = grounded_player();
                p.start_attack(if heavy {
                    Command::Heavy
                } else {
                    Command::Light
                })
                .unwrap();
                let step = p.attack_step;
                let cancel = if cmd == Command::Roll {
                    step.roll_cancel_frame
                } else {
                    step.attack_handoffs.unwrap()[usize::from(cmd == Command::Heavy)]
                };
                let tap = cancel - 5;
                assert!(cancel > tap);
                for frame in 0..=cancel {
                    p.step_frame(
                        &world,
                        &LocomotionInput {
                            attack_pressed: frame == tap && cmd == Command::Light,
                            heavy_attack_pressed: frame == tap && cmd == Command::Heavy,
                            roll_pressed: frame == tap && cmd == Command::Roll,
                            ..Default::default()
                        },
                    );
                    if frame < cancel {
                        assert!(matches!(p.playback_state, ActionState::Attack { .. }));
                        assert_eq!(p.playback_state.current_frame(), frame);
                    }
                }
                assert_eq!(p.playback_state.current_frame(), 0);
                match cmd {
                    Command::Roll => assert_eq!(p.gait, LocomotionGait::Roll),
                    Command::Light => {
                        assert_eq!(p.attack_kind, AttackKind::Light(usize::from(!heavy)))
                    }
                    Command::Heavy => {
                        assert_eq!(p.attack_kind, AttackKind::Heavy(usize::from(heavy)))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn buffer_lasts_sixteen_ticks_including_press() {
        for lead in [15, 16] {
            let (world, mut p) = grounded_player();
            p.try_attack().unwrap();
            let cancel = p.attack_step.combo_cancel_frame;
            for frame in 0..=cancel {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        attack_pressed: frame == cancel - lead,
                        ..Default::default()
                    },
                );
            }
            assert_eq!(p.attack_kind, AttackKind::Light(usize::from(lead == 15)));
        }
    }

    #[test]
    fn contextual_light_attacks() {
        for (kind, cancel) in [
            (AttackKind::RollingAttack, 30),
            (AttackKind::BackstepAttack, BACKSTEP_CANCEL_FRAME),
            (AttackKind::RunningAttack, 1),
        ] {
            let (world, mut p) = grounded_player();
            p.equip_load.roll_tier = RollTier::Fast;
            for frame in 0..=cancel {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::Y,
                        sprint: kind == AttackKind::RunningAttack,
                        roll_pressed: frame == 0 && kind == AttackKind::RollingAttack,
                        backstep_pressed: frame == 0 && kind == AttackKind::BackstepAttack,
                        attack_pressed: frame == cancel.saturating_sub(2).max(1),
                        ..Default::default()
                    },
                );
                assert_eq!(p.gait == LocomotionGait::Attack, frame == cancel);
            }
            assert_eq!(p.attack_kind, kind);
        }
    }

    #[test]
    fn parry_request_keeps_active_hand_and_clock_until_its_combo_track_opens() {
        use crate::timeact::{ActionTimeline, CancelKind, CancelWindow, Window};
        for left in [false, true] {
            for next in [left, !left] {
                let (world, mut p) = flat_jump_world();
                let timeline = || ActionTimeline {
                    duration: 1.,
                    parries: vec![Window {
                        start: 0.1,
                        end: 0.3,
                    }],
                    cancels: [(1, 0.5), (3, 0.6)]
                        .map(|(index, start)| CancelWindow {
                            kind: CancelKind::Combo(index),
                            time: Window { start, end: 1. },
                        })
                        .into(),
                    ..Default::default()
                };
                p.timelines = std::sync::Arc::new([(11, timeline()), (12, timeline())].into());
                let release = if left == next { 30 } else { 36 };
                for tick in 0..=release {
                    let press = matches!(tick, 0 | 2 | 10) || tick == release - 3;
                    let hand = if tick == 0 { left } else { next };
                    let request = ParryRequest {
                        button: if hand {
                            crate::morpheme_runtime::HandButton::L2
                        } else {
                            crate::morpheme_runtime::HandButton::R2
                        },
                        left: hand,
                        clip: if tick == 0 { 11 } else { 12 },
                        clock: None,
                        spec: Default::default(),
                    };
                    p.step_frame(
                        &world,
                        &LocomotionInput {
                            parry_pressed: press,
                            parry_request: press.then_some(request),
                            ..Default::default()
                        },
                    );
                    let accepted = tick == release;
                    assert_eq!(p.parry_left, if accepted { next } else { left });
                    assert_eq!(
                        p.action_clip(p.playback_state),
                        Some(if accepted { 12 } else { 11 })
                    );
                    assert_eq!(
                        p.playback_state.current_frame(),
                        if accepted { 0 } else { tick }
                    );
                    assert_eq!(p.playback_state.is_parry_active(), (6..18).contains(&tick));
                    assert_eq!(p.stamina, p.max_stamina - if accepted { 40. } else { 20. });
                }
            }
        }
    }

    #[test]
    fn rolls_resist_movement_and_buffer_parry_at_end() {
        for (tier, total) in [(RollTier::Fast, 92), (RollTier::Fat, 108)] {
            let (world, mut p) = flat_jump_world();
            p.equip_load.roll_tier = tier;
            // Without authored cancels the next action waits for full recovery.
            p.parry_spec = Some(crate::defense::ShieldSpec {
                startup: 10,
                active: 10,
                recovery: 30,
                ..Default::default()
            });
            p.try_roll(Vec3::Z).unwrap();
            for frame in 0..total {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        block: true,
                        move_stick: Vec2::X,
                        attack_pressed: frame == 1,
                        roll_pressed: frame == 20,
                        parry_pressed: frame == total - 8,
                        ..Default::default()
                    },
                );
                assert!(matches!(p.playback_state,ActionState::Roll{frame:f,..} if f==frame));
            }
            for frame in 0..=50 {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        block: true,
                        move_stick: Vec2::Y,
                        attack_pressed: frame == 45,
                        ..Default::default()
                    },
                );
                assert_eq!(
                    matches!(p.playback_state, ActionState::Parry { .. }),
                    frame < 50
                );
            }
            assert!(matches!(
                p.playback_state,
                ActionState::Attack { frame: 0, .. }
            ));
        }
    }

    #[test]
    fn retail_commitment_and_load_tiers() {
        for (weight, frames) in [(33.24, 70), (33.25, 90), (47.5, 90), (47.51, 100)] {
            let (world, mut p) = grounded_player();
            p.equip_load = compute_equip_load_state(6, weight, &[], 0.);
            let spec = p.equip_load.roll_tier.backstep();
            assert_eq!(spec.map(|s| s.frames), Some(frames));
            let spec = spec.unwrap();
            p.try_backstep().unwrap();
            for frame in 0..=spec.attack {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::X,
                        block: true,
                        roll_pressed: frame == 1,
                        attack_pressed: frame == spec.attack - 4,
                        ..Default::default()
                    },
                );
                assert_eq!(p.gait == LocomotionGait::Backstep, frame < spec.attack);
            }
            assert_eq!(
                p.attack_kind,
                if p.equip_load.roll_tier.overloaded() {
                    AttackKind::Light(0)
                } else {
                    AttackKind::BackstepAttack
                }
            );
        }
        for (cmd, end) in [
            (Command::Light, 42),
            (Command::Heavy, 48),
            (Command::Roll, 46),
        ] {
            let (world, mut p) = grounded_player();
            p.moveset
                .set_handoffs(AttackKind::Light(0), 90, [42, 48, 28, 36, 46, 58]);
            p.try_attack().unwrap();
            for frame in 0..=end {
                let press = frame == end - 4;
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::Y,
                        block: true,
                        attack_pressed: frame == 1 || press && cmd == Command::Light,
                        heavy_attack_pressed: press && cmd == Command::Heavy,
                        roll_pressed: frame == 20 || press && cmd == Command::Roll,
                        ..Default::default()
                    },
                );
                assert_eq!(p.playback_state.current_frame(), frame % end);
            }
        }
    }

    #[test]
    fn recovery_windows_are_independent() {
        for roll in [true, false] {
            let (world, mut p) = grounded_player();
            p.try_attack().unwrap();
            let exit = if roll {
                p.attack_step.roll_cancel_frame
            } else {
                p.attack_step.move_cancel_frame
            };
            for frame in 0..=exit {
                let tap = roll && frame == exit - 3;
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        roll_pressed: tap,
                        move_stick: if tap || !roll { Vec2::X } else { Vec2::ZERO },
                        ..Default::default()
                    },
                );
                assert_eq!(p.gait == LocomotionGait::Attack, frame < exit);
            }
            assert_eq!(
                p.gait,
                if roll {
                    LocomotionGait::Roll
                } else {
                    LocomotionGait::Jog
                }
            );
            if roll {
                assert_eq!(p.facing_yaw, std::f32::consts::FRAC_PI_2);
            }
        }
    }

    #[test]
    fn motion_on_first_attack_tick_rotates_and_sweeps_into_wall() {
        let (mut world, mut p) = grounded_player();
        let (v, t) = make_quad(
            Vec3::new(2., 0., -3.),
            Vec3::new(2., 0., 3.),
            Vec3::new(2., 4., 3.),
            Vec3::new(2., 4., -3.),
        );
        world.add_static_trimesh(&v, &t);
        world.step();
        p.facing_yaw = std::f32::consts::FRAC_PI_2;
        p.step_with_motion(
            &world,
            &LocomotionInput {
                attack_pressed: true,
                ..Default::default()
            },
            |controller| {
                assert_eq!(controller.state_machine.current_frame(), 0);
                Some(Vec3::Z * 4.)
            },
        );
        assert!((1.5..1.7).contains(&p.position.x));
        assert!(p.position.z.abs() < 0.001);
        let x = p.position.x;
        p.step_with_motion(&world, &Default::default(), |_| Some(Vec3::ZERO));
        assert!((p.position.x - x).abs() < 0.001);
        let (world, mut p) = grounded_player();
        p.try_attack().unwrap();
        p.step_frame(&world, &Default::default());
        assert!(p.position.z > 0.);
    }

    #[test]
    fn shortest_turn_crosses_pi_in_both_directions_and_sprint_turns_slower() {
        use std::f32::consts::PI;
        for sign in [-1., 1.] {
            let target = sign * (-PI + 0.3);
            let next = turn_towards(sign * (PI - 0.1), target, 12.);
            assert!((next - sign * (-PI + 0.1)).abs() < 1e-5);
            assert!((turn_towards(next, target, 12.) - target).abs() < 1e-5);
        }
        let (world, mut player) = grounded_player();
        for (sprint, rate) in [(false, 10.), (true, 6.)] {
            player.facing_yaw = 0.;
            player.step_frame(
                &world,
                &LocomotionInput {
                    move_stick: Vec2::X,
                    sprint,
                    ..Default::default()
                },
            );
            assert!((player.facing_yaw - rate * FIXED_DT_60HZ).abs() < 1e-5);
        }
    }

    fn traverse_rock(angles: &[f32], climb: bool) {
        let (mut world, mut player) = grounded_player();
        let mut z = 1.;
        let mut y = 0.;
        let mut vertices = vec![];
        let mut triangles = vec![];
        for angle in angles.iter().copied().chain([0.]) {
            let run = if angle == 0. { 15. } else { 0.5 };
            let top = y + run * angle.to_radians().tan();
            let (points, faces) = make_quad(
                Vec3::new(-3., y, z),
                Vec3::new(3., y, z),
                Vec3::new(3., top, z + run),
                Vec3::new(-3., top, z + run),
            );
            let base = vertices.len() as u32;
            vertices.extend(points);
            triangles.extend(faces.into_iter().map(|f| f.map(|i| i + base)));
            z += run;
            y = top;
        }
        world.add_static_trimesh(&vertices, &triangles).unwrap();
        let mut enemy = Vec3::X * 1.5;
        let body = world.add_opponent(enemy);
        world.step();
        let input = LocomotionInput {
            move_stick: Vec2::Y,
            ..Default::default()
        };
        for _ in 0..200 {
            let before = [player.foot_position(), enemy];
            player.step_frame(&world, &input);
            enemy = world.move_opponent(body, enemy, Vec3::Z * 0.03, player.foot_position(), 1.25);
            for (old, new) in before.into_iter().zip([player.foot_position(), enemy]) {
                if climb {
                    assert!(
                        new.z > old.z && new.y >= old.y - 0.005,
                        "{old:?} -> {new:?}"
                    );
                } else {
                    assert!(new.z < 1. && new.y < 0.1, "{new:?}");
                }
            }
        }
        if climb {
            for foot in [player.foot_position(), enemy] {
                assert!(foot.z > z - 15. && (foot.y - y).abs() < 0.04, "{foot:?}");
            }
        }
    }

    #[test]
    fn both_capsules_climb_faceted_rock() {
        traverse_rock(&[58., 55., 32., 15.], true);
    }

    #[test]
    fn both_capsules_blocked_by_cliff() {
        traverse_rock(&[75.], false);
    }

    #[test]
    fn enemy_steps_onto_twenty_centimeter_curb() {
        let (mut world, _) = grounded_player();
        world.world.colliders.insert(
            ColliderBuilder::cuboid(2., 0.1, 2.)
                .translation(Vector::new(0., 0.1, 2.))
                .build(),
        );
        let mut foot = -Vec3::Z;
        let body = world.add_opponent(foot);
        world.step();
        for _ in 0..65 {
            foot = world.move_opponent(body, foot, Vec3::Z * 0.03, Vec3::Z * 5., 1.25);
        }
        assert!(foot.z > 0.7 && (foot.y - 0.2).abs() < 0.04, "{foot:?}");
    }

    #[test]
    fn grazing_an_actor_preserves_tangent_and_eases_overlap() {
        let (mut world, _) = grounded_player();
        let body = world.add_opponent(Vec3::ZERO);
        let foot = Vec3::X * 0.60;
        let desired = Vec3::new(-0.02, 0., 0.03);
        let motion = world.actor_motion(None, foot, CAPSULE_RADIUS, desired, 0.);
        assert!(motion.x > 0. && motion.x < CAPSULE_RADIUS + ENEMY_RADIUS - foot.x);
        assert_eq!(motion.z, desired.z);
        world.set_opponent_alive(body, false);
        assert_eq!(
            world.actor_motion(None, foot, CAPSULE_RADIUS, desired, 0.),
            desired
        );
    }

    #[test]
    fn tandem_pursuers_flank_without_overlap() {
        let (mut world, _) = grounded_player();
        let mut feet = [-Vec3::Z * 7., -Vec3::Z * 7.7];
        let bodies = feet.map(|p| world.add_opponent(p));
        let mut ais = [
            crate::ai::EnemyAiStateMachine::default(),
            Default::default(),
        ];
        world.step();
        for _ in 0..180 {
            for i in 0..2 {
                let ai = &mut ais[i];
                ai.tick(ActionState::Idle, feet[i].length(), 1., 0.);
                if ai.state == crate::ai::AiState::Chase {
                    feet[i] = world.move_opponent(
                        bodies[i],
                        feet[i],
                        -feet[i].with_y(0.).normalize() * ai.speed() * FIXED_DT_60HZ,
                        Vec3::ZERO,
                        ai.spec.separation_radius,
                    );
                }
            }
            assert!(
                (feet[0] - feet[1]).with_y(0.).length() >= 2. * ENEMY_RADIUS - 1e-4,
                "{feet:?}"
            );
        }
        assert!(feet.iter().all(|p| p.length() <= 1.75), "{feet:?}");
    }

    #[test]
    fn defeated_opponent_stops_blocking_until_respawn() {
        let mut world = CollisionWorld::new();
        let body = world.add_opponent(Vec3::Z * 2.);
        world.step();
        let blocked = |w: &CollisionWorld| w.cast_ray_normal(Vec3::Y, Vec3::Z, 3.).is_some();
        assert!(blocked(&world));
        world.set_opponent_alive(body, false);
        assert!(!blocked(&world));
        world.set_opponent_alive(body, true);
        assert!(blocked(&world));
    }

    #[test]
    fn locked_movement_separates_facing_from_travel() {
        let (world, mut p) = grounded_player();
        let mut input = LocomotionInput {
            strafe: true,
            move_stick: Vec2::X,
            ..Default::default()
        };
        for _ in 0..20 {
            p.step_frame(&world, &input);
        }
        assert!(p.position.x > 0.7 && p.position.z.abs() < 0.01);
        assert_eq!(p.facing_yaw, 0.);
        input.sprint = true;
        for _ in 0..20 {
            p.step_frame(&world, &input);
        }
        assert_eq!(p.gait, LocomotionGait::Sprint);
        assert!((p.facing_yaw - std::f32::consts::FRAC_PI_2).abs() < 0.01);
        input.attack_pressed = true;
        for _ in 0..12 {
            p.step_frame(&world, &input);
            input.attack_pressed = false;
        }
        assert!(p.facing_yaw.abs() < 0.01);
        let (_, mut p) = grounded_player();
        input.sprint = false;
        input.roll_pressed = true;
        input.camera_yaw = std::f32::consts::FRAC_PI_2;
        p.step_frame(&world, &input);
        assert!(p.facing_yaw.cos() < -0.99);
    }

    #[test]
    fn reversing_movement_pivots_the_model_over_multiple_ticks() {
        for (speed, sprint, rate) in [(0.4, false, 10.), (1., false, 10.), (1., true, 6.)] {
            let (world, mut player) = grounded_player();
            let mut input = LocomotionInput {
                move_stick: Vec2::Y * speed,
                sprint,
                ..Default::default()
            };
            player.step_frame(&world, &input);
            input.move_stick *= -1.;
            let mut forward = Vec3::Z;
            for tick in 1..=34 {
                player.step_frame(&world, &input);
                let next = player.world_matrix().transform_vector3(Vec3::NEG_Z);
                assert!(forward.angle_between(next) <= rate * FIXED_DT_60HZ + 1e-4);
                if tick == 1 {
                    assert_eq!(
                        player.gait,
                        if speed < 0.5 {
                            LocomotionGait::WalkTurn180
                        } else {
                            LocomotionGait::JogTurn180
                        }
                    );
                    assert!(next.z > 0.9 && next.x.abs() > 0.05);
                }
                forward = next;
            }
            assert!(forward.abs_diff_eq(Vec3::NEG_Z, 1e-5));
        }
    }

    #[test]
    fn tap_routes_on_release_and_locks_movement_until_recovery() {
        for moving in [false, true] {
            let (world, mut player) = grounded_player();
            for _ in 0..14 {
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        dodge_down: true,
                        ..Default::default()
                    },
                );
            }
            let frames = if moving { FAST_ROLL_TOTAL_FRAMES } else { 70 };
            let mut invulnerable = 0;
            for frame in 0..frames {
                let stick = if frame > 0 {
                    -Vec2::Y
                } else if moving {
                    Vec2::X
                } else {
                    Vec2::X * 0.1
                };
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: stick,
                        ..Default::default()
                    },
                );
                assert_eq!(player.playback_state.current_frame(), frame);
                assert_eq!(
                    player.gait,
                    if moving {
                        LocomotionGait::Roll
                    } else {
                        LocomotionGait::Backstep
                    }
                );
                assert_eq!(
                    player.facing_yaw,
                    if moving {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    }
                );
                invulnerable += u32::from(player.state_machine.is_invulnerable());
            }
            if moving {
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::Y,
                        ..Default::default()
                    },
                );
                assert_eq!(player.gait, LocomotionGait::Jog);
                assert!(player.position.x > 2.);
            } else {
                assert!(player.position.z < -1.);
                assert_eq!(invulnerable, player.backstep_iframes_60fps);
            }
        }
    }

    #[test]
    fn running_jump_carries_launch_velocity_over_three_meter_drop() {
        fn jump(drop: f32) -> f32 {
            let (mut world, mut player) = grounded_player();
            if drop > 0. {
                let (vertices, triangles) = make_quad(
                    Vec3::new(-5., drop, -10.),
                    Vec3::new(5., drop, -10.),
                    Vec3::new(5., drop, 0.),
                    Vec3::new(-5., drop, 0.),
                );
                world.add_static_trimesh(&vertices, &triangles);
                world.step();
            }
            player.position += Vec3::new(0., drop, -2.);
            let mut input = LocomotionInput {
                move_stick: Vec2::Y,
                sprint: true,
                ..Default::default()
            };
            for _ in 0..24 {
                player.step_frame(&world, &input);
            }
            assert!(player.grounded && player.gait == LocomotionGait::Sprint);
            let start = player.position;
            assert!((-1.0..0.0).contains(&start.z));
            input.jump_pressed = true;
            let mut fall_ticks = 0;
            for _ in 0..90 {
                let before = player.position;
                player.step_frame(&world, &input);
                let delta = player.position - before;
                assert!(delta.x.abs() < 0.001);
                assert!((delta.z / FIXED_DT_60HZ - 6.6).abs() < 0.01);
                match player.jump_phase {
                    JumpPhase::Takeoff => assert_eq!(fall_ticks, 0),
                    JumpPhase::Fall => fall_ticks += 1,
                    JumpPhase::Land => {
                        assert!(fall_ticks > 0);
                        assert!((start.y - player.position.y - drop).abs() < 0.05);
                        return player.position.z - start.z;
                    }
                }
                input = LocomotionInput {
                    move_stick: -Vec2::Y,
                    ..Default::default()
                };
                // Changes to ground speed after launch must not alter flight.
                player.tuning.sprint = 3.;
            }
            panic!("jump never landed");
        }

        let flat = jump(0.);
        let downhill = jump(3.);
        assert!(downhill > flat * 1.5, "{downhill} vs {flat}");
    }

    #[test]
    fn running_jump_arc_and_landing_carry() {
        let (world, mut player) = flat_jump_world();
        let start = player.position;
        player.start_jump().unwrap();
        let mut apex = 0_f32;
        let mut ticks = 0;
        while ticks < 60 {
            player.step_frame(&world, &Default::default());
            ticks += 1;
            apex = apex.max(player.position.y - start.y);
            if player.jump_phase == JumpPhase::Land {
                break;
            }
        }
        assert!((0.57..0.60).contains(&apex), "{apex}");
        assert!((30..=32).contains(&ticks), "{ticks}");
        let touchdown = player.position.z;
        assert!((touchdown - start.z - ticks as f32 * 6.6 * FIXED_DT_60HZ).abs() < 0.01);
        let mut previous = 0.101;
        for tick in 1..36 {
            let z = player.position.z;
            player.step_frame(&world, &Default::default());
            let delta = player.position.z - z;
            if tick == 1 {
                assert!((delta - 0.1).abs() < 0.001);
            }
            assert!(delta > 0. && delta < previous, "{tick} {delta} {previous}");
            previous = delta;
        }
        assert!((player.position.z - touchdown - 1.8).abs() < 0.01);
    }

    #[test]
    fn hold_threshold_and_running_jump_by_click_or_retap() {
        for retap in [false, true] {
            let (world, mut player) = flat_jump_world();
            let mut input = LocomotionInput {
                move_stick: Vec2::Y,
                dodge_down: true,
                ..Default::default()
            };
            for tick in 1..=15 {
                player.step_frame(&world, &input);
                assert_eq!(player.gait == LocomotionGait::Sprint, tick == 15);
            }
            assert!(player.stamina < 100.);
            if retap {
                input.dodge_down = false;
                player.step_frame(&world, &input);
                assert_eq!(player.gait, LocomotionGait::Jog);
                input.dodge_down = true;
            } else {
                input.jump_pressed = true;
                player.clip_frames.jump = Some(85);
            }
            let start = player.position;
            let launch_yaw = player.facing_yaw;
            let stamina = player.stamina;
            player.step_frame(&world, &input);
            assert!(player.vertical_velocity > 0. && player.stamina < stamina);
            assert_eq!(player.gait, LocomotionGait::Jump);
            assert_eq!(player.jump_phase, JumpPhase::Takeoff);
            let mut falling = false;
            let mut landing = None;
            let mut touchdown = None;
            for frame in 1..100 {
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::X,
                        ..Default::default()
                    },
                );
                assert_eq!(player.facing_yaw, launch_yaw);
                assert_eq!(player.playback_state.current_frame(), frame);
                if player.vertical_velocity < 0. {
                    assert_eq!(player.jump_phase, JumpPhase::Fall);
                    falling = true;
                }
                if player.grounded {
                    touchdown.get_or_insert(player.position.z);
                    assert_eq!(player.jump_phase, JumpPhase::Land);
                    assert_eq!(player.phase_frame, frame - *landing.get_or_insert(frame));
                    if player.state_machine.state() == ActionState::Idle {
                        assert_eq!(
                            frame + 1,
                            (landing.unwrap() + 36)
                                .max(player.clip_frames.jump.unwrap_or_default())
                        );
                        break;
                    }
                    assert_eq!(player.try_attack(), Err(StateTransitionError::ActionLocked));
                }
            }
            assert!(falling && landing.is_some());
            assert!(
                (player.position.z - touchdown.unwrap() - player.tuning.landing_distance).abs()
                    < 0.01
            );
            player.step_frame(&world, &Default::default());
            assert_eq!(player.gait, LocomotionGait::Idle);
            assert!(player.position.z > start.z + 3.);
            assert_eq!(player.state_machine.state(), ActionState::Idle);
        }
    }

    #[test]
    fn heavy_attack_has_later_hit_window_and_higher_cost() {
        let (world, mut light) = grounded_player();
        let mut heavy = light.clone();
        light.step_frame(
            &world,
            &LocomotionInput {
                attack_pressed: true,
                ..Default::default()
            },
        );
        heavy.step_frame(
            &world,
            &LocomotionInput {
                heavy_attack_pressed: true,
                ..Default::default()
            },
        );
        assert!(heavy.stamina < light.stamina);
        assert!(heavy.heavy_attack && !light.heavy_attack);
        for _ in 1..light.attack_step.startup {
            light.step_frame(&world, &LocomotionInput::default());
            heavy.step_frame(&world, &LocomotionInput::default());
        }
        assert!(light.state_machine.is_attack_active());
        assert!(!heavy.state_machine.is_attack_active());
        assert_eq!(heavy.gait, LocomotionGait::Attack);
    }

    #[test]
    fn resolved_lengths_override_defaults_without_movement_cancel() {
        for (gait, frames) in [
            (LocomotionGait::Roll, 96),
            (LocomotionGait::Backstep, 73),
            (LocomotionGait::Attack, 81),
        ] {
            let (world, mut player) = grounded_player();
            player.clip_frames = ActionClipFrames {
                fat_roll: Some(96),
                fat_backstep: Some(73),
                attack: Some(81),
                ..Default::default()
            };
            player.equip_load.roll_tier = RollTier::Fat;
            match gait {
                LocomotionGait::Roll => player.try_roll(Vec3::Z).unwrap(),
                LocomotionGait::Backstep => player.try_backstep().unwrap(),
                _ => player.try_attack().unwrap(),
            }
            for frame in 0..frames {
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: if gait == LocomotionGait::Roll {
                            Vec2::ZERO
                        } else {
                            Vec2::X
                        },
                        ..Default::default()
                    },
                );
                assert_eq!(player.gait, gait);
                assert_eq!(player.playback_state.current_frame(), frame);
                assert_eq!(player.facing_yaw, 0.);
            }
            assert_eq!(player.state_machine.state(), ActionState::Idle);
        }
    }

    #[test]
    fn sotfs_analog_deadzone_and_8dir_snap() {
        assert_eq!(
            apply_sotfs_analog_deadzone(Vec2::new(0.05, 0.08)),
            Vec2::ZERO
        );
        // Slightly off +X (5°) snaps cleanly to +X
        let rad = 5.0f32.to_radians();
        let snapped = apply_sotfs_analog_deadzone(Vec2::new(rad.cos(), rad.sin()));
        assert!((snapped.y).abs() < 1e-5);
        assert!((snapped.x - 1.0).abs() < 1e-5);
    }

    #[test]
    fn rapier_capsule_grounds_on_floor_and_respects_slope_limit() {
        let mut world = CollisionWorld::new();
        // Flat floor at Y = 0
        let (fv, ft) = make_quad(
            Vec3::new(-10.0, 0.0, -10.0),
            Vec3::new(10.0, 0.0, -10.0),
            Vec3::new(10.0, 0.0, 10.0),
            Vec3::new(-10.0, 0.0, 10.0),
        );
        world.add_static_trimesh(&fv, &ft);

        // Walkable 25° ramp rising along +Z starting at Z = 2
        let r25 = 25.0f32.to_radians();
        let (rv, rt) = make_quad(
            Vec3::new(-2.0, 0.0, 2.0),
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(2.0, 4.0 * r25.tan(), 2.0 + 4.0),
            Vec3::new(-2.0, 4.0 * r25.tan(), 2.0 + 4.0),
        );
        world.add_static_trimesh(&rv, &rt);

        // Steep 65° wall rising along -Z starting at Z = -2 (facing +Z toward player)
        let r65 = 65.0f32.to_radians();
        let (wv, wt) = make_quad(
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(-2.0, 4.0 * r65.sin(), -2.0 - 4.0 * r65.cos()),
            Vec3::new(2.0, 4.0 * r65.sin(), -2.0 - 4.0 * r65.cos()),
            Vec3::new(2.0, 0.0, -2.0),
        );
        world.add_static_trimesh(&wv, &wt);
        world.step();

        let eq = compute_equip_load_state(10, 20.0, &[], 0.0);
        let mut player = PlayerCharacterController::new(Vec3::new(0.0, 2.0, 0.0), 100.0, eq);

        // Settle onto floor
        let idle = LocomotionInput::default();
        for _ in 0..90 {
            player.step_frame(&world, &idle);
        }
        assert!(player.grounded, "player should settle onto floor");
        assert!(
            player.foot_position().y.abs() < 0.05,
            "foot y={} should be near 0",
            player.foot_position().y
        );

        // Walk up the 25° ramp (+Z)
        let fwd = LocomotionInput {
            move_stick: Vec2::new(0.0, 1.0),
            ..Default::default()
        };
        for _ in 0..60 {
            player.step_frame(&world, &fwd);
        }
        assert!(
            player.position.z > 2.5 && player.foot_position().y > 0.15,
            "expected climb on 25° ramp, got pos={:?} foot_y={}",
            player.position,
            player.foot_position().y
        );

        // Now test steep 65° slope blocks ascent
        let mut climber = PlayerCharacterController::new(Vec3::new(0.0, 0.87, -0.5), 100.0, eq);
        let back = LocomotionInput {
            move_stick: Vec2::new(0.0, -1.0),
            ..Default::default()
        };
        for _ in 0..90 {
            climber.step_frame(&world, &back);
        }
        assert!(
            climber.foot_position().y < 0.35,
            "steep 65° slope should block climbing, got foot_y={}",
            climber.foot_position().y
        );
    }

    #[test]
    fn state_machine_rejects_early_cancels_and_allows_cancel_window() {
        let mut sm = CharacterStateMachine::new();
        sm.transition_with_cancel_window(
            ActionState::Roll {
                frame: 0,
                total_frames: FAST_ROLL_TOTAL_FRAMES,
                iframes: 20,
            },
            Some(FAST_ROLL_CANCEL_FRAME),
        )
        .unwrap();

        // Advance to frame 30 (locked)
        for _ in 0..30 {
            sm.tick_frame();
        }
        assert!(!sm.is_in_cancel_window());
        assert_eq!(
            sm.transition(ActionState::Idle),
            Err(StateTransitionError::ActionLocked)
        );

        // Advance to recovery (cancel window open)
        for _ in 30..FAST_ROLL_CANCEL_FRAME {
            sm.tick_frame();
        }
        assert!(sm.is_in_cancel_window());
        assert!(sm.transition(ActionState::Locomotion).is_ok());

        // Unprofiled attacks must finish their recovery.
        sm.transition(ActionState::Attack {
            frame: 0,
            startup: 12,
            active: 6,
            recovery: 16,
        })
        .unwrap();
        for _ in 0..33 {
            sm.tick_frame();
        }
        assert_eq!(
            sm.transition(ActionState::Idle),
            Err(StateTransitionError::ActionLocked)
        );
        sm.tick_frame(); // frame 34
        assert!(sm.transition(ActionState::Idle).is_ok());
    }

    #[test]
    fn roll_attack_windows_follow_the_c0001_tracks() {
        for (tier, light, strong) in [(RollTier::Fast, 30, 54), (RollTier::Fat, 52, 68)] {
            for (heavy, start) in [(false, light), (true, strong)] {
                let (world, mut player) = flat_jump_world();
                player.equip_load.roll_tier = tier;
                player.try_roll(Vec3::Z).unwrap();
                for frame in 0..=start {
                    player.step_frame(
                        &world,
                        &LocomotionInput {
                            attack_pressed: !heavy && frame == start - 10,
                            heavy_attack_pressed: heavy && frame == start - 10,
                            move_stick: Vec2::Y,
                            ..Default::default()
                        },
                    );
                    assert_eq!(player.gait == LocomotionGait::Attack, frame == start);
                }
            }
        }
    }

    #[test]
    fn live_attack_requires_a_bound_hit_window() {
        let (_, mut p) = grounded_player();
        p.timelines = std::sync::Arc::new([(7, crate::timeact::ActionTimeline::default())].into());
        for clip in [None, Some(7), Some(8)] {
            p.moveset.r1_chain[0].clip = clip;
            let stamina = p.stamina;
            assert!(p.start_attack(Command::Light).is_err());
            assert_eq!(p.stamina, stamina);
            assert_eq!(p.unmapped_attack.take(), Some(AttackKind::Light(0)));
        }
    }

    #[test]
    fn buffered_followup_waits_for_scaled_source_release() {
        use crate::timeact::*;
        for (heavy, left) in [(false, false), (true, false), (false, true)] {
            let (world, mut p) = grounded_player();
            let kind = if heavy {
                AttackKind::Heavy(0)
            } else {
                AttackKind::Light(0)
            };
            let step = p.moveset.step_mut(kind).unwrap();
            step.clip = Some(7);
            step.duration_frames = 120;
            let action = ActionTimeline {
                id: 123,
                duration: 2.,
                speed_windows: [
                    Some(Window {
                        start: 0.,
                        end: 0.5,
                    }),
                    None,
                ],
                hits: vec![HitboxWindow {
                    time: Window {
                        start: 0.6,
                        end: 0.75,
                    },
                    selector: 0,
                }],
                cancels: vec![CancelWindow {
                    kind: CancelKind::Combo(usize::from(heavy)),
                    time: Window { start: 1., end: 2. },
                }],
                ..Default::default()
            };
            p.moveset.apply_motion(kind, [0.5, 1.], Some(&action));
            let follow = if heavy {
                AttackKind::Heavy(1)
            } else {
                AttackKind::Light(1)
            };
            p.moveset.step_mut(follow).unwrap().clip = Some(7);
            if left {
                p.left_moveset = Some(p.moveset.clone());
                p.buffered_left = true;
            }
            p.timelines = std::sync::Arc::new([(7, action)].into());
            p.start_attack(if heavy {
                Command::Heavy
            } else {
                Command::Light
            })
            .unwrap();
            let instance = p.attack_instance_id;
            // Half speed for 30 source ticks delays frame 60 until tick 90.
            for tick in 0..=90 {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        left_pressed: left,
                        attack_pressed: !heavy && tick == 78,
                        heavy_attack_pressed: heavy && tick == 78,
                        ..Default::default()
                    },
                );
                assert_eq!(p.left_attack, left);
                assert_eq!(p.attack_instance_id, instance + u64::from(tick == 90));
            }
        }
    }

    #[test]
    fn timeact_handoff_and_fallback() {
        use crate::timeact::*;
        let (world, player) = flat_jump_world();
        let clip = 81001;
        for live in [false, true] {
            let mut p = player.clone();
            if live {
                p.timelines = std::sync::Arc::new(
                    [(
                        clip,
                        ActionTimeline {
                            duration: 1.,
                            iframes: vec![Window {
                                start: 0.1,
                                end: 0.2,
                            }],
                            cancels: vec![CancelWindow {
                                kind: CancelKind::Roll,
                                time: Window {
                                    start: 0.25,
                                    end: 1.,
                                },
                            }],
                            ..Default::default()
                        },
                    )]
                    .into(),
                );
            }
            p.try_roll(Vec3::Z).unwrap();
            for frame in 0..=15 {
                p.step_frame(
                    &world,
                    &LocomotionInput {
                        roll_pressed: frame == 10,
                        ..Default::default()
                    },
                );
                assert_eq!(
                    p.playback_state.current_frame(),
                    if live && frame == 15 { 0 } else { frame }
                );
                assert_eq!(
                    p.combat_snapshot().is_invulnerable(),
                    !live || (6..12).contains(&frame)
                );
            }
        }
    }

    #[test]
    fn buffered_dodges_chain_on_first_recovery_tick() {
        for (weight, cancel, total) in [(33.24, 48, 92), (33.25, 60, 108)] {
            let (world, mut player) = flat_jump_world();
            player.equip_load = compute_equip_load_state(6, weight, &[], 0.);

            player.try_roll(Vec3::Z).unwrap();
            for frame in 0..=cancel {
                player.step_frame(
                    &world,
                    &LocomotionInput {
                        move_stick: Vec2::X,
                        dodge_down: (cancel - 12..cancel - 8).contains(&frame),
                        ..Default::default()
                    },
                );
                assert!(
                    matches!(player.playback_state,ActionState::Roll{frame:f,total_frames,..} if f==frame%cancel && total_frames==total)
                );
            }
            assert_eq!(player.stamina, 40.);
            assert_eq!(player.action_direction, Vec3::X);
        }
    }

    #[test]
    fn recovery_observes_load_guard_delay_and_debt() {
        let (world, mut p) = flat_jump_world();
        let recover = |weight, block| {
            let mut player = p.clone();
            player.equip_load = compute_equip_load_state(22, weight, &[], 0.);
            player.spend_stamina(50.).unwrap();
            let input = LocomotionInput {
                block,
                ..Default::default()
            };
            for _ in 0..STAMINA_REGEN_DELAY_FRAMES {
                player.step_frame(&world, &input);
            }
            assert_eq!(player.stamina, 50.);
            for _ in 0..60 {
                player.step_frame(&world, &input);
            }
            player.stamina - 50.
        };
        let light = recover(32.6, false);
        assert!(recover(68.5, false) < light * 0.6);
        assert!((recover(32.6, true) - 0.2 * light).abs() < 0.001);
        p.stamina = 10.;
        p.try_roll(Vec3::Z).unwrap();
        for _ in 0..FAST_ROLL_TOTAL_FRAMES {
            p.step_frame(&world, &Default::default());
        }
        assert_eq!(p.stamina, -20.);
        assert!(p.stamina_delay_frames > 0);
        assert_eq!(
            p.try_roll(Vec3::Z),
            Err(StateTransitionError::InsufficientStamina)
        );
        assert_eq!(
            p.try_attack(),
            Err(StateTransitionError::InsufficientStamina)
        );
        for _ in 0..240 {
            p.step_frame(&world, &Default::default());
            if p.stamina > 0. {
                break;
            }
            assert!(p.exhausted);
        }
        p.try_attack().unwrap();
        assert!(p.stamina < 0.);
    }

    #[test]
    fn load_boundaries_and_overweight_sprint() {
        let (world, mut p) = grounded_player();
        let load = |weight| compute_equip_load_state(6, weight, &[], 0.);
        let light = load(5.);
        let medium = load(32.);
        assert!(light.stamina_regen_per_sec > medium.stamina_regen_per_sec);
        assert!(light.roll_distance_multiplier > medium.roll_distance_multiplier);
        assert_eq!(medium.roll_tier, RollTier::Fast);
        for weight in [33.25, 47.5] {
            assert_eq!(load(weight).roll_tier, RollTier::Fat);
        }
        p.equip_load = load(47.51);
        assert_eq!(p.equip_load.roll_tier, RollTier::Overburdened);
        p.step_frame(
            &world,
            &LocomotionInput {
                move_stick: Vec2::Y,
                sprint: true,
                ..Default::default()
            },
        );
        assert_ne!(p.gait, LocomotionGait::Sprint);
    }

    #[test]
    fn failed_dodges_commit_without_invulnerability() {
        for weight in [48., 60.] {
            for roll in [true, false] {
                let (world, mut p) = grounded_player();
                p.equip_load = compute_equip_load_state(6, weight, &[], 0.);
                let stamina = p.stamina;
                let origin = p.position;
                for frame in 0..if roll { 90 } else { 100 } {
                    p.step_frame(
                        &world,
                        &LocomotionInput {
                            roll_pressed: frame == 0 && roll,
                            backstep_pressed: frame == 0 && !roll,
                            attack_pressed: frame == 12,
                            move_stick: Vec2::Y,
                            ..Default::default()
                        },
                    );
                    assert_eq!(
                        p.gait,
                        if roll {
                            LocomotionGait::Roll
                        } else {
                            LocomotionGait::Backstep
                        }
                    );
                    assert!(!p.state_machine.is_invulnerable());
                    if frame == 0 {
                        assert!(p.stamina < stamina);
                    }
                }
                assert_eq!(p.state_machine.state(), ActionState::Idle);
                assert!((p.position.distance(origin) - 0.5).abs() < 0.08);
            }
        }
    }
    #[test]
    fn exhaustion_preserves_delay() {
        let light = compute_equip_load_state(20, 10.0, &[], 0.0);
        let mut p2 = PlayerCharacterController::new(Vec3::ZERO, 20.0, light);
        assert!(p2.try_roll(Vec3::Z).is_ok());
        assert!(p2.exhausted);
        assert_eq!(p2.stamina_delay_frames, STAMINA_EXHAUSTED_DELAY_FRAMES);
    }

    #[test]
    fn tap_release_dodge_triggers_full_duration_roll_with_horizontal_displacement_and_hold_sprints()
    {
        let mut world = CollisionWorld::new();
        let (fv, ft) = make_quad(
            Vec3::new(-20.0, 0.0, -20.0),
            Vec3::new(20.0, 0.0, -20.0),
            Vec3::new(20.0, 0.0, 20.0),
            Vec3::new(-20.0, 0.0, 20.0),
        );
        world.add_static_trimesh(&fv, &ft);
        // Convex boulder positioned at Z = +12.0 directly in front of player path
        let boulder_verts = vec![
            Vec3::new(-1.0, 0.0, 11.0),
            Vec3::new(1.0, 0.0, 11.0),
            Vec3::new(-1.0, 0.0, 13.0),
            Vec3::new(1.0, 0.0, 13.0),
            Vec3::new(-1.0, 2.0, 11.0),
            Vec3::new(1.0, 2.0, 11.0),
            Vec3::new(-1.0, 2.0, 13.0),
            Vec3::new(1.0, 2.0, 13.0),
        ];
        world.add_static_convex_hull(&boulder_verts);
        world.step();

        let stats = world.stats();
        assert_eq!(stats.trimesh_count, 1);
        assert_eq!(stats.convex_hull_count, 1);

        let eq = compute_equip_load_state(12, 22.0, &[], 0.0);
        let mut player = PlayerCharacterController::new(Vec3::new(0.0, 0.9, 0.0), 100.0, eq);
        assert_eq!(player.stamina, 100.0);

        let mut dodge_input = DodgeSprintInput::default();
        // Settle player onto floor
        for _ in 0..30 {
            player.step_frame(&world, &LocomotionInput::default());
        }
        assert!(player.grounded);

        // 1. Short tap-release (100 ms < 250 ms) triggers a full-duration Roll
        let (r0, s0) = dodge_input.update(true, FIXED_DT_60HZ);
        assert!(!r0 && !s0);
        for _ in 0..5 {
            let (r, s) = dodge_input.update(true, FIXED_DT_60HZ);
            assert!(!r && !s);
        }
        let (roll_triggered, s_rel) = dodge_input.update(false, FIXED_DT_60HZ);
        assert!(roll_triggered && !s_rel);

        let start_z = player.position.z;
        player.step_frame(
            &world,
            &LocomotionInput {
                move_stick: Vec2::new(0.0, 1.0),
                dodge_pressed: true,
                ..Default::default()
            },
        );
        assert_eq!(player.gait, LocomotionGait::Roll);
        assert!(player.stamina < 100.0);

        // Run remaining 91 frames of the 92-frame fast roll without resetting early
        for f in 1..FAST_ROLL_TOTAL_FRAMES {
            assert!(
                matches!(player.state_machine.state(), ActionState::Roll { frame, .. } if frame == f),
                "expected active Roll frame {f}, got {:?}",
                player.state_machine.state()
            );
            player.step_frame(&world, &LocomotionInput::default());
        }
        assert_eq!(player.state_machine.state(), ActionState::Idle);
        assert!(
            player.position.z - start_z > 4.5,
            "expected roll horizontal displacement > 4.5 m, got {}",
            player.position.z - start_z
        );

        // 2. Wait for stamina regen delay and confirm stamina regenerates back to full
        for _ in 0..180 {
            player.step_frame(&world, &LocomotionInput::default());
        }
        assert!((player.stamina - 100.0).abs() < 1e-3);

        // 3. Hold >= 250 ms triggers Sprint and does NOT roll on release
        let mut sprinter_input = DodgeSprintInput::default();
        let mut saw_sprint = false;
        for _ in 0..20 {
            let (r, s) = sprinter_input.update(true, FIXED_DT_60HZ);
            assert!(!r);
            if s {
                saw_sprint = true;
            }
            player.step_frame(
                &world,
                &LocomotionInput {
                    move_stick: Vec2::new(0.0, 1.0),
                    sprint: s,
                    ..Default::default()
                },
            );
        }
        assert!(saw_sprint);
        let (roll_on_release, _) = sprinter_input.update(false, FIXED_DT_60HZ);
        assert!(!roll_on_release);

        // 4. Confirm convex boulder at Z = 11.0 blocks further forward sprint movement
        for _ in 0..180 {
            player.step_frame(
                &world,
                &LocomotionInput {
                    move_stick: Vec2::new(0.0, 1.0),
                    sprint: true,
                    ..Default::default()
                },
            );
        }
        assert!(
            player.position.z < 11.0,
            "convex boulder should block player before z=11.0, got z={}",
            player.position.z
        );
    }
}
