//! Deterministic 60 Hz `rapier3d` collision world and SotFS player character controller.

use ds2_formats::HkxCollisionMesh;
use glam::{Mat4, Quat, Vec2, Vec3};
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::geometry::{ColliderBuilder, ColliderHandle, Ray, TriMeshFlags};
use rapier3d::math::{Pose, Vector};
use rapier3d::parry::shape::Capsule;
use rapier3d::pipeline::PhysicsWorld;

use crate::state_machine::{ActionState, CharacterStateMachine, StateTransitionError};
use crate::stats::{BACKSTEP_STARTUP_FRAMES_60FPS, EquipLoadState, RollTier};

/// Fixed simulation timestep (60 Hz).
pub const FIXED_DT_60HZ: f32 = 1.0 / 60.0;
/// World gravity along `-Y` (`m/s²`).
pub const GRAVITY_Y: f32 = -9.81;
/// Radial analog stick deadzone.
pub const ANALOG_DEADZONE_RADIAL: f32 = 0.15;
/// Half-angle for soft 8-directional stick snapping (`±7.5°`).
pub const DIR8_SNAP_HALF_ANGLE_RAD: f32 = 7.5 * std::f32::consts::PI / 180.0;

/// Measured SotFS walk speed (`a00_03_5010_Walk_Female`, `m/s`).
pub const WALK_SPEED: f32 = 1.71;
/// Baseline strafe speed (`m/s`).
pub const STRAFE_SPEED: f32 = 3.20;
/// Measured SotFS jog speed (`a00_04_5010_Jog_Female`, `m/s`).
pub const JOG_SPEED: f32 = 4.30;
/// Measured SotFS sprint speed (`a00_05_5010_Dash_Female`, `m/s`).
pub const SPRINT_SPEED: f32 = 6.00;

/// Sprint stamina drain per second.
pub const SPRINT_STAMINA_PER_SEC: f32 = 13.5;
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

/// Fast roll total duration (60 Hz frames, matches `a00_12_0021` `1.5333 s`).
pub const FAST_ROLL_TOTAL_FRAMES: u32 = 92;
/// Fast roll cancel window start frame (active travel completes at ~frame 64).
pub const FAST_ROLL_CANCEL_FRAME: u32 = 64;
/// Fat roll total duration (60 Hz frames).
pub const FAT_ROLL_TOTAL_FRAMES: u32 = 92;
/// Fat roll cancel window start frame.
pub const FAT_ROLL_CANCEL_FRAME: u32 = 80;
/// Backstep total duration (60 Hz frames).
pub const BACKSTEP_TOTAL_FRAMES: u32 = 70;
/// Backstep cancel window start frame.
pub const BACKSTEP_CANCEL_FRAME: u32 = 24;
/// Maximum press-to-release duration (seconds) for a tap to trigger a dodge rather than Sprint.
pub const DODGE_TAP_MAX_DURATION_SEC: f32 = 0.250;

/// Default player capsule radius (`m`).
pub const CAPSULE_RADIUS: f32 = 0.35;
/// Default player capsule half-height (`m`, total height `1.70 m`).
pub const CAPSULE_HALF_HEIGHT: f32 = 0.50;
/// Maximum walkable slope angle (`50°`).
pub const MAX_SLOPE_CLIMB_ANGLE_RAD: f32 = 50.0 * std::f32::consts::PI / 180.0;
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
    debug_aabbs: Vec<ColliderDebugAabb>,
    trimesh_count: usize,
    triangle_count: usize,
    convex_hull_count: usize,
    convex_vertex_count: usize,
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
    pub attack: Option<u32>,
    pub heavy_attack: Option<u32>,
    pub jump: Option<u32>,
}

fn turn_towards(yaw: f32, target: f32, turn_rate: f32) -> f32 {
    let delta = target - yaw;
    let limit = turn_rate * FIXED_DT_60HZ;
    let next = yaw + delta.sin().atan2(delta.cos()).clamp(-limit, limit);
    next.sin().atan2(next.cos())
}

/// Active movement gait reported by [`PlayerCharacterController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocomotionGait {
    Idle,
    Walk,
    Strafe,
    Jog,
    Sprint,
    Roll,
    Backstep,
    Jump,
    Attack,
}

/// Per-frame player control input for [`PlayerCharacterController::step_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct LocomotionInput {
    /// Raw stick/WASD vector (`x` right, `y` forward).
    pub move_stick: Vec2,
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
    /// Optional exact horizontal roll speed (`m/s`) derived from `.nsa` root motion.
    pub roll_root_motion_speed: Option<f32>,
}

/// Deterministic 60 Hz player capsule controller integrated with [`CharacterStateMachine`].
#[derive(Debug, Clone)]
pub struct PlayerCharacterController {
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
    dodge: DodgeSprintInput,
    sprint_retap_frames: u32,
    action_direction: Vec3,
}

impl PlayerCharacterController {
    /// Creates a new player controller at `spawn_position` (capsule center).
    pub fn new(spawn_position: Vec3, max_stamina: f32, equip_load: EquipLoadState) -> Self {
        Self {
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

    /// Attempts to spend stamina and apply normal or exhausted regeneration delay.
    pub fn spend_stamina(&mut self, amount: f32) -> Result<(), StateTransitionError> {
        if self.exhausted || self.stamina <= 0.0 {
            return Err(StateTransitionError::InsufficientStamina);
        }
        self.stamina = (self.stamina - amount).max(0.0);
        if self.stamina <= 0.0 {
            self.exhausted = true;
            self.stamina_delay_frames = STAMINA_EXHAUSTED_DELAY_FRAMES;
        } else {
            self.stamina_delay_frames = STAMINA_REGEN_DELAY_FRAMES;
        }
        Ok(())
    }

    /// Requests a roll honoring equip-load [`RollTier`], stamina, and cancel windows.
    pub fn try_roll(&mut self, world_dir: Vec3) -> Result<(), StateTransitionError> {
        let (total_frames, cancel_frame) = match self.equip_load.roll_tier {
            RollTier::Fast => (
                self.clip_frames.fast_roll.unwrap_or(FAST_ROLL_TOTAL_FRAMES),
                FAST_ROLL_CANCEL_FRAME,
            ),
            RollTier::Fat => (
                self.clip_frames.fat_roll.unwrap_or(FAT_ROLL_TOTAL_FRAMES),
                FAT_ROLL_CANCEL_FRAME,
            ),
            RollTier::Overburdened | RollTier::Encumbered => {
                return Err(StateTransitionError::EquipLoadBlocked);
            }
        };
        if !self.state_machine.is_in_cancel_window() {
            return Err(StateTransitionError::ActionLocked);
        }
        self.spend_stamina(ROLL_STAMINA_COST)?;
        let next = ActionState::Roll {
            frame: 0,
            total_frames,
            iframes: self.roll_iframes_60fps,
        };
        self.state_machine
            .transition_with_cancel_window(next, Some(cancel_frame))?;
        self.action_direction = if world_dir.length_squared() > 1e-4 {
            world_dir.normalize()
        } else {
            let (sy, cy) = self.facing_yaw.sin_cos();
            Vec3::new(sy, 0.0, cy)
        };
        Ok(())
    }

    /// Requests a backstep honoring stamina and cancel windows.
    pub fn try_backstep(&mut self) -> Result<(), StateTransitionError> {
        if !self.state_machine.is_in_cancel_window() {
            return Err(StateTransitionError::ActionLocked);
        }
        self.spend_stamina(BACKSTEP_STAMINA_COST)?;
        let next = ActionState::Backstep {
            frame: 0,
            startup_frames: BACKSTEP_STARTUP_FRAMES_60FPS,
            iframes: self.backstep_iframes_60fps,
            total_frames: self.clip_frames.backstep.unwrap_or(BACKSTEP_TOTAL_FRAMES),
        };
        self.state_machine
            .transition_with_cancel_window(next, Some(BACKSTEP_CANCEL_FRAME))?;
        let (sy, cy) = self.facing_yaw.sin_cos();
        self.action_direction = Vec3::new(-sy, 0.0, -cy);
        Ok(())
    }

    /// Requests a default light attack honoring stamina and cancel windows.
    pub fn try_attack(&mut self) -> Result<(), StateTransitionError> {
        self.start_attack(false)
    }

    fn start_attack(&mut self, heavy: bool) -> Result<(), StateTransitionError> {
        if !self.state_machine.is_in_cancel_window() {
            return Err(StateTransitionError::ActionLocked);
        }
        let (startup, active, fallback, cost) = if heavy {
            (22, 8, 54, 36.0)
        } else {
            (12, 6, 34, DEFAULT_ATTACK_STAMINA_COST)
        };
        self.spend_stamina(cost)?;
        let total = if heavy {
            self.clip_frames.heavy_attack
        } else {
            self.clip_frames.attack
        }
        .unwrap_or(fallback);
        let startup = startup.min(total);
        let active = active.min(total - startup);
        let next = ActionState::Attack {
            frame: 0,
            startup,
            active,
            recovery: total - startup - active,
        };
        self.state_machine.transition(next)?;
        self.heavy_attack = heavy;
        Ok(())
    }

    /// Discard pending taps on focus or camera mode changes.
    pub fn reset_buttons(&mut self) {
        self.dodge.reset();
        self.sprint_retap_frames = 0;
    }

    fn start_jump(&mut self) -> Result<(), StateTransitionError> {
        if !self.state_machine.is_in_cancel_window() {
            return Err(StateTransitionError::ActionLocked);
        }
        self.spend_stamina(30.0)?;
        self.state_machine.transition(ActionState::Jump {
            frame: 0,
            clip_frames: self.clip_frames.jump.unwrap_or_default(),
            landed_at: None,
        })?;
        self.action_direction = Vec3::new(self.facing_yaw.sin(), 0.0, self.facing_yaw.cos());
        self.vertical_velocity = 4.2;
        self.grounded = false;
        Ok(())
    }

    /// Advances the character controller by one deterministic 60 Hz frame.
    pub fn step_frame(&mut self, world: &CollisionWorld, input: &LocomotionInput) {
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
                let _ = self.try_roll(wish_dir);
            } else {
                let _ = self.try_backstep();
            }
        } else if input.attack_pressed || input.heavy_attack_pressed {
            let _ = self.start_attack(input.heavy_attack_pressed);
        }

        let mut horiz_vel = Vec3::ZERO;
        let mut sprinting_now = false;

        match self.state_machine.state() {
            ActionState::Idle | ActionState::Locomotion => {
                if stick_mag > 0.0 {
                    let can_sprint = (held || input.sprint)
                        && !self.exhausted
                        && self.equip_load.roll_tier != RollTier::Encumbered;
                    let (speed, gait) = if can_sprint {
                        sprinting_now = true;
                        (SPRINT_SPEED, LocomotionGait::Sprint)
                    } else if input.strafe {
                        (STRAFE_SPEED * stick_mag, LocomotionGait::Strafe)
                    } else if stick_mag < 0.5 {
                        (
                            WALK_SPEED * (stick_mag / 0.5).max(0.4),
                            LocomotionGait::Walk,
                        )
                    } else {
                        (JOG_SPEED * stick_mag, LocomotionGait::Jog)
                    };
                    horiz_vel = wish_dir * speed;
                    self.gait = gait;
                    if gait != LocomotionGait::Strafe {
                        self.facing_yaw = turn_towards(
                            self.facing_yaw,
                            wish_dir.x.atan2(wish_dir.z),
                            if can_sprint { 6.0 } else { 10.0 },
                        );
                    }
                    let _ = self.state_machine.transition(ActionState::Locomotion);
                } else {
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
                        let base_dist = if self.equip_load.roll_tier == RollTier::Fat {
                            3.6
                        } else {
                            6.0 * self.equip_load.roll_distance_multiplier.max(0.4)
                        };
                        let active_dur = active_frames * FIXED_DT_60HZ;
                        let speed = (base_dist / active_dur) * 1.5 * (1.0 - u * u);
                        horiz_vel = self.action_direction * speed;
                    }
                }
            }
            ActionState::Jump { landed_at, .. } => {
                self.gait = LocomotionGait::Jump;
                if landed_at.is_none() {
                    horiz_vel = self.action_direction * SPRINT_SPEED;
                }
            }
            ActionState::Backstep {
                frame,
                total_frames,
                ..
            } => {
                self.gait = LocomotionGait::Backstep;
                // Keep the measured 2.304 m impulse independent of the recovery length.
                let travel = total_frames.clamp(1, BACKSTEP_CANCEL_FRAME);
                if frame < travel {
                    horiz_vel = self.action_direction * (2.304 / (travel as f32 * dt));
                }
            }
            ActionState::Attack { .. } => {
                self.gait = LocomotionGait::Attack;
            }
            ActionState::Stagger { .. } | ActionState::Dead => {
                self.gait = LocomotionGait::Idle;
            }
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
            self.stamina_delay_frames -= 1;
        } else {
            self.stamina =
                (self.stamina + self.equip_load.stamina_regen_per_sec * dt).min(self.max_stamina);
            if self.exhausted && self.stamina >= self.max_stamina * 0.25 {
                self.exhausted = false;
            }
        }

        // Gravity
        if self.grounded && self.vertical_velocity < 0.0 {
            self.vertical_velocity = -1.5;
        } else {
            self.vertical_velocity += GRAVITY_Y * dt;
        }

        let desired = Vector::new(
            horiz_vel.x * dt,
            self.vertical_velocity * dt,
            horiz_vel.z * dt,
        );

        let controller = KinematicCharacterController {
            up: Vector::Y,
            offset: CharacterLength::Absolute(0.02),
            slide: true,
            autostep: Some(CharacterAutostep {
                max_height: CharacterLength::Absolute(AUTOSTEP_MAX_HEIGHT),
                min_width: CharacterLength::Absolute(0.20),
                include_dynamic_bodies: false,
            }),
            max_slope_climb_angle: MAX_SLOPE_CLIMB_ANGLE_RAD,
            min_slope_slide_angle: MAX_SLOPE_CLIMB_ANGLE_RAD,
            snap_to_ground: Some(CharacterLength::Absolute(GROUND_SNAP_DISTANCE)),
            normal_nudge_factor: 1.0e-4,
        };

        let shape = Capsule::new_y(self.capsule_half_height, self.capsule_radius);
        let pos = Pose::from_translation(Vector::new(
            self.position.x,
            self.position.y,
            self.position.z,
        ));
        let queries = world.inner().query_pipeline();
        let moved = controller.move_shape(dt, &queries, &shape, &pos, desired, |_| {});

        self.position += Vec3::new(
            moved.translation.x,
            moved.translation.y,
            moved.translation.z,
        );
        self.grounded = moved.grounded;
        if self.grounded && self.vertical_velocity < 0.0 {
            self.vertical_velocity = 0.0;
        }

        if self.grounded && self.vertical_velocity <= 0.0 {
            self.state_machine.land_jump();
        }
        self.playback_state = self.state_machine.state();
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
                    assert!(next.z > 0.9 && next.x.abs() > 0.05);
                }
                forward = next;
            }
            assert!(forward.abs_diff_eq(Vec3::NEG_Z, 1e-5));
        }
    }

    #[test]
    fn tap_routes_on_release_after_deadzone_and_locks_the_full_dodge() {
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
            let frames = if moving { 92 } else { 70 };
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
                assert_eq!(player.facing_yaw, 0.);
                invulnerable += u32::from(player.state_machine.is_invulnerable());
            }
            assert_eq!(player.state_machine.state(), ActionState::Idle);
            if moving {
                assert!(player.position.x > 2.);
            } else {
                assert!(player.position.z < -1.);
                assert_eq!(invulnerable, player.backstep_iframes_60fps);
            }
        }
    }

    #[test]
    fn hold_threshold_and_running_jump_by_click_or_retap() {
        for retap in [false, true] {
            let (world, mut player) = grounded_player();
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
            let mut falling = false;
            let mut landing = None;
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
                falling |= player.vertical_velocity < 0.;
                if player.grounded {
                    landing.get_or_insert(frame);
                    if player.state_machine.state() == ActionState::Idle {
                        assert_eq!(
                            frame + 1,
                            (landing.unwrap() + 16)
                                .max(player.clip_frames.jump.unwrap_or_default())
                        );
                        break;
                    }
                    assert_eq!(player.try_attack(), Err(StateTransitionError::ActionLocked));
                }
            }
            assert!(falling && landing.is_some());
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
        for _ in 1..12 {
            light.step_frame(&world, &LocomotionInput::default());
            heavy.step_frame(&world, &LocomotionInput::default());
        }
        assert!(light.state_machine.is_attack_active());
        assert!(!heavy.state_machine.is_attack_active());
        assert_eq!(heavy.gait, LocomotionGait::Attack);
    }

    #[test]
    fn resolved_lengths_override_defaults_and_held_movement_cannot_cancel_playback() {
        for (gait, frames) in [
            (LocomotionGait::Roll, 96),
            (LocomotionGait::Backstep, 73),
            (LocomotionGait::Attack, 81),
        ] {
            let (world, mut player) = grounded_player();
            player.clip_frames = ActionClipFrames {
                fat_roll: Some(96),
                backstep: Some(73),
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
                        move_stick: Vec2::X,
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

        // Advance to frame 64 (cancel window open)
        for _ in 30..FAST_ROLL_CANCEL_FRAME {
            sm.tick_frame();
        }
        assert!(sm.is_in_cancel_window());
        assert!(sm.transition(ActionState::Locomotion).is_ok());

        // Attack cancel window opens at startup(12) + active(6) + ceil(16/2)(8) = 26
        sm.transition(ActionState::Attack {
            frame: 0,
            startup: 12,
            active: 6,
            recovery: 16,
        })
        .unwrap();
        for _ in 0..25 {
            sm.tick_frame();
        }
        assert_eq!(
            sm.transition(ActionState::Idle),
            Err(StateTransitionError::ActionLocked)
        );
        sm.tick_frame(); // frame 26
        assert!(sm.transition(ActionState::Idle).is_ok());
    }

    #[test]
    fn equip_load_and_exhaustion_block_roll() {
        let heavy = compute_equip_load_state(6, 55.0, &[], 0.0); // > 100% Overburdened/Encumbered
        let mut player = PlayerCharacterController::new(Vec3::ZERO, 100.0, heavy);
        assert_eq!(
            player.try_roll(Vec3::Z),
            Err(StateTransitionError::EquipLoadBlocked)
        );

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
