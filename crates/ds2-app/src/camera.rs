//! Left-handed Y-up free-cam controller supporting `WASD` + mouse look and `gilrs` analog sticks.

use ds2_core::CollisionWorld;
use ds2_render::CameraUniform;
use glam::{Mat4, Vec2, Vec3};

// Allow a view across Majula's entire m0990 dome (6,841.5 m radius).
const MAP_FAR_PLANE: f32 = 15_000.0;
const STICK_DEADZONE: f32 = 0.15;

/// Active camera mode toggled via `Tab` inside the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraMode {
    #[default]
    FreeCam,
    ThirdPerson,
}

/// Orbiting third-person follow camera with collision raycast pull-in.
#[derive(Debug, Clone)]
pub struct ThirdPersonCamera {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target_offset: Vec3,
    pub fov_y_rad: f32,
    pub z_near: f32,
    pub z_far: f32,
    pub mouse_sensitivity: f32,
    pub stick_look_speed: f32,
    eye: Vec3,
    target: Vec3,
}

impl Default for ThirdPersonCamera {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.25,
            distance: 4.0,
            target_offset: Vec3::new(0.0, 1.45, 0.0),
            fov_y_rad: 60.0f32.to_radians(),
            z_near: 0.2,
            z_far: MAP_FAR_PLANE,
            mouse_sensitivity: 0.0025,
            stick_look_speed: 2.4,
            eye: Vec3::new(0.0, 2.0, -4.0),
            target: Vec3::new(0.0, 1.45, 0.0),
        }
    }
}

impl ThirdPersonCamera {
    pub fn view_ray(&self) -> (Vec3, Vec3) {
        (self.eye, (self.target - self.eye).normalize_or(Vec3::Z))
    }

    pub fn follow_lock(&mut self, foot: Vec3, chest: Vec3, world: &CollisionWorld, dt: f32) {
        let delta = chest - (foot + self.target_offset);
        let yaw = delta.x.atan2(delta.z) - self.yaw;
        let blend = 1. - (-9. * dt.clamp(0., 0.1)).exp();
        self.yaw += yaw.sin().atan2(yaw.cos()) * blend;
        let pitch =
            (0.22 - delta.y.atan2(delta.with_y(0.).length() + self.distance)).clamp(-0.35, 0.65);
        self.pitch += (pitch - self.pitch) * blend;
        self.update_from_player(foot, world, (0., 0.), Vec2::ZERO, dt);
    }

    /// Updates orbit angles and resolves camera eye position against map collision.
    pub fn update_from_player(
        &mut self,
        player_foot: Vec3,
        world: &CollisionWorld,
        mouse_delta: (f32, f32),
        analog_look: Vec2,
        dt_secs: f32,
    ) {
        let dt = dt_secs.clamp(0.0, 0.25);
        let stick = apply_radial_deadzone(analog_look, STICK_DEADZONE);
        self.yaw += mouse_delta.0 * self.mouse_sensitivity + stick.x * self.stick_look_speed * dt;
        self.pitch = (self.pitch + mouse_delta.1 * self.mouse_sensitivity
            - stick.y * self.stick_look_speed * dt)
            .clamp(-0.65, 1.25);

        self.target = player_foot + self.target_offset;
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let back_dir = Vec3::new(-sy * cp, sp, -cy * cp).normalize();

        let desired_dist = self.distance;
        let actual_dist =
            if let Some((hit_d, _n)) = world.cast_ray_normal(self.target, back_dir, desired_dist) {
                (hit_d - 0.25).clamp(0.5, desired_dist)
            } else {
                desired_dist
            };
        self.eye = self.target + back_dir * actual_dist;
    }

    /// Computes the Left-Handed DirectX/WebGPU view-projection matrix.
    pub fn view_proj_matrix(&self, aspect_ratio: f32) -> Mat4 {
        let fwd = (self.target - self.eye).normalize_or(Vec3::Z);
        let view = glam::camera::lh::view::look_to_mat4(self.eye, fwd, Vec3::Y);
        let proj = glam::camera::lh::proj::directx::perspective(
            self.fov_y_rad,
            aspect_ratio.max(0.01),
            self.z_near,
            self.z_far,
        );
        proj * view
    }

    /// Builds a GPU [`CameraUniform`] for the current frame.
    pub fn uniform(&self, aspect_ratio: f32) -> CameraUniform {
        CameraUniform::from_matrix(self.view_proj_matrix(aspect_ratio), self.eye)
    }
}

/// Input snapshot accumulated over a frame for [`FreeCamera::update`].
#[derive(Debug, Clone, Copy, Default)]
pub struct CameraInputState {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub sprint: bool,
    pub mouse_delta: (f32, f32),
    pub analog_move: Vec2,
    pub analog_look: Vec2,
    pub analog_vertical: f32,
}

/// Smooth Left-Handed Y-Up free-cam controller (`+X` Right, `+Y` Up, `+Z` Forward).
#[derive(Debug, Clone)]
pub struct FreeCamera {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y_rad: f32,
    pub z_near: f32,
    pub z_far: f32,
    pub base_speed: f32,
    pub sprint_multiplier: f32,
    pub mouse_sensitivity: f32,
    pub stick_look_speed: f32,
}

impl Default for FreeCamera {
    fn default() -> Self {
        Self::majula_spawn()
    }
}

impl FreeCamera {
    /// Default camera spawn overlooking Majula's Far Fire & Monument plaza.
    pub fn majula_spawn() -> Self {
        let position = Vec3::new(0.0, 12.0, -12.0);
        let target = Vec3::new(-22.0, 4.0, -56.0);
        let dir = (target - position).normalize();
        let yaw = dir.x.atan2(dir.z);
        let pitch = dir.y.clamp(-1.0, 1.0).asin();
        Self {
            position,
            yaw,
            pitch,
            fov_y_rad: 60.0f32.to_radians(),
            z_near: 0.2,
            z_far: MAP_FAR_PLANE,
            base_speed: 18.0,
            sprint_multiplier: 3.5,
            mouse_sensitivity: 0.0025,
            stick_look_speed: 2.4,
        }
    }

    /// Returns the normalized forward vector in Left-Handed Y-Up space.
    pub fn forward(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(sy * cp, sp, cy * cp).normalize()
    }

    /// Returns the normalized right vector (`Vec3::Y × forward`) in Left-Handed Y-Up space.
    pub fn right(&self) -> Vec3 {
        Vec3::Y.cross(self.forward()).normalize()
    }

    /// Applies keyboard, mouse, and analog stick inputs for `dt_secs`.
    pub fn update(&mut self, input: &CameraInputState, dt_secs: f32) {
        let dt = dt_secs.clamp(0.0, 0.25);

        let stick_look = apply_radial_deadzone(input.analog_look, STICK_DEADZONE);
        self.yaw += input.mouse_delta.0 * self.mouse_sensitivity
            + stick_look.x * self.stick_look_speed * dt;
        self.pitch = (self.pitch - input.mouse_delta.1 * self.mouse_sensitivity
            + stick_look.y * self.stick_look_speed * dt)
            .clamp(-1.54, 1.54);

        let fwd = self.forward();
        let right = self.right();

        let mut move_vec = Vec3::ZERO;
        if input.forward {
            move_vec += fwd;
        }
        if input.backward {
            move_vec -= fwd;
        }
        if input.right {
            move_vec += right;
        }
        if input.left {
            move_vec -= right;
        }
        if input.up {
            move_vec += Vec3::Y;
        }
        if input.down {
            move_vec -= Vec3::Y;
        }

        let stick_move = apply_radial_deadzone(input.analog_move, STICK_DEADZONE);
        move_vec += fwd * stick_move.y + right * stick_move.x;
        move_vec += Vec3::Y * input.analog_vertical;

        if move_vec.length_squared() > 1e-6 {
            let speed = if input.sprint {
                self.base_speed * self.sprint_multiplier
            } else {
                self.base_speed
            };
            let dir = if move_vec.length_squared() > 1.0 {
                move_vec.normalize()
            } else {
                move_vec
            };
            self.position += dir * speed * dt;
        }
    }

    /// Computes the Left-Handed DirectX/WebGPU view-projection matrix (`NDC Z in [0, 1]`).
    pub fn view_proj_matrix(&self, aspect_ratio: f32) -> Mat4 {
        let view = glam::camera::lh::view::look_to_mat4(self.position, self.forward(), Vec3::Y);
        let proj = glam::camera::lh::proj::directx::perspective(
            self.fov_y_rad,
            aspect_ratio.max(0.01),
            self.z_near,
            self.z_far,
        );
        proj * view
    }

    /// Builds a GPU [`CameraUniform`] for the current frame.
    pub fn uniform(&self, aspect_ratio: f32) -> CameraUniform {
        CameraUniform::from_matrix(self.view_proj_matrix(aspect_ratio), self.position)
    }
}

/// Applies a radial deadzone and smoothly rescales the remaining `[deadzone, 1.0]` range.
pub fn apply_radial_deadzone(raw: Vec2, deadzone: f32) -> Vec2 {
    let mag = raw.length();
    if mag <= deadzone {
        return Vec2::ZERO;
    }
    let scaled = ((mag - deadzone) / (1.0 - deadzone)).min(1.0);
    (raw / mag) * scaled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_converges_without_snapping_and_frames_both_actors() {
        let mut camera = ThirdPersonCamera::default();
        let world = CollisionWorld::new();
        let chest = Vec3::new(9., 1.2, 5.);
        camera.follow_lock(Vec3::ZERO, chest, &world, 1. / 60.);
        assert!(camera.yaw > 0. && camera.yaw < 0.25);
        for _ in 0..60 {
            camera.follow_lock(Vec3::ZERO, chest, &world, 1. / 60.);
        }
        let vp = camera.view_proj_matrix(16. / 9.);
        for p in [Vec3::ZERO, Vec3::Y * 1.8, chest] {
            let ndc = vp.project_point3(p);
            assert!(ndc.x.abs() < 1. && ndc.y.abs() < 1. && (0.0..1.).contains(&ndc.z));
        }
    }

    #[test]
    fn both_cameras_project_across_majulas_sky_dome() {
        let free = FreeCamera::majula_spawn();
        let follow = ThirdPersonCamera::default();
        for (camera, eye, forward) in [
            (free.view_proj_matrix(1.0), free.position, free.forward()),
            (
                follow.view_proj_matrix(1.0),
                follow.eye,
                (follow.target - follow.eye).normalize(),
            ),
        ] {
            for distance in [6841.5, 2.0 * 6841.5] {
                let clip = camera * (eye + forward * distance).extend(1.);
                assert!(clip.z > 0. && clip.z < clip.w, "{clip:?}");
            }
        }
    }

    #[test]
    fn wasd_and_analog_stick_move_camera_in_lh_space() {
        let mut cam = FreeCamera {
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            ..FreeCamera::majula_spawn()
        };

        // Forward at yaw=0, pitch=0 is +Z in LH space
        let input = CameraInputState {
            forward: true,
            ..Default::default()
        };
        cam.update(&input, 0.1);
        assert!(cam.position.z > 1.0);
        assert!(cam.position.x.abs() < 1e-5);

        // Right strafe is +X in LH space
        cam.position = Vec3::ZERO;
        let strafe = CameraInputState {
            analog_move: Vec2::new(1.0, 0.0),
            ..Default::default()
        };
        cam.update(&strafe, 0.1);
        assert!(cam.position.x > 1.0);

        // Deadzone suppresses stick drift
        assert_eq!(
            apply_radial_deadzone(Vec2::new(0.05, -0.08), 0.15),
            Vec2::ZERO
        );
    }
}
