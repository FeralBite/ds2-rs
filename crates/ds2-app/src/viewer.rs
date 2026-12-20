//! Windowed 60 FPS `winit` + `gilrs` free-cam map viewer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ds2_core::{
    CollisionWorld, FIXED_DT_60HZ, LocomotionGait, LocomotionInput, PlayerCharacterController,
    compute_equip_load_state,
};
use ds2_render::{
    AttachedItemInput, GpuScene, Renderer, SkinnedMeshInput, compose_attached_weapon_matrix,
};
use gilrs::{Axis, Button, Gilrs};
use glam::{Mat4, Vec2, Vec3};
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::camera::{CameraInputState, CameraMode, FreeCamera, ThirdPersonCamera};
use crate::map_loader::LoadedMapScene;

const TARGET_FRAME_TIME: Duration = Duration::from_nanos(16_666_667);
const MAJULA_PLAYER_SPAWN: Vec3 = Vec3::new(-10.0, 6.6, -25.0);

/// Launches the windowed 60 FPS free-cam viewer for `scene`.
pub fn run_windowed_viewer(scene: LoadedMapScene) -> anyhow::Result<()> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = ViewerApp::new(scene);
    event_loop.run_app(&mut app)?;
    if let Some(err) = app.fatal_error {
        return Err(err);
    }
    Ok(())
}

struct ViewerApp {
    scene: LoadedMapScene,
    collision_world: CollisionWorld,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gpu_scene: Option<GpuScene>,
    camera: FreeCamera,
    third_person_camera: ThirdPersonCamera,
    camera_mode: CameraMode,
    player: PlayerCharacterController,
    sim_accumulator: f32,
    anim_time_sec: f32,
    roll_queued: bool,
    backstep_queued: bool,
    attack_queued: bool,
    input: CameraInputState,
    cursor_grabbed: bool,
    right_mouse_held: bool,
    gilrs: Option<Gilrs>,
    last_frame: Instant,
    fatal_error: Option<anyhow::Error>,
}

impl ViewerApp {
    fn new(scene: LoadedMapScene) -> Self {
        let gilrs = match Gilrs::new() {
            Ok(g) => {
                info!("initialized gilrs gamepad input");
                Some(g)
            }
            Err(err) => {
                warn!(%err, "gilrs gamepad backend unavailable; continuing with keyboard/mouse");
                None
            }
        };

        let collision_world = scene.build_collision_world();
        let equip_load = compute_equip_load_state(12, 22.0, &[], 0.0);
        let player = PlayerCharacterController::new(MAJULA_PLAYER_SPAWN, 100.0, equip_load);

        Self {
            scene,
            collision_world,
            window: None,
            renderer: None,
            gpu_scene: None,
            camera: FreeCamera::majula_spawn(),
            third_person_camera: ThirdPersonCamera::default(),
            camera_mode: CameraMode::FreeCam,
            player,
            sim_accumulator: 0.0,
            anim_time_sec: 0.0,
            roll_queued: false,
            backstep_queued: false,
            attack_queued: false,
            input: CameraInputState::default(),
            cursor_grabbed: false,
            right_mouse_held: false,
            gilrs,
            last_frame: Instant::now(),
            fatal_error: None,
        }
    }

    fn set_cursor_grab(&mut self, grabbed: bool) {
        self.cursor_grabbed = grabbed;
        if let Some(window) = &self.window {
            if grabbed {
                let _ = window
                    .set_cursor_grab(CursorGrabMode::Locked)
                    .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
                window.set_cursor_visible(false);
            } else {
                let _ = window.set_cursor_grab(CursorGrabMode::None);
                window.set_cursor_visible(true);
            }
        }
    }

    fn poll_gamepad(&mut self) {
        let Some(gilrs) = &mut self.gilrs else {
            return;
        };
        while let Some(_ev) = gilrs.next_event() {}

        let mut move_x = 0.0f32;
        let mut move_y = 0.0f32;
        let mut look_x = 0.0f32;
        let mut look_y = 0.0f32;
        let mut vert = 0.0f32;

        for (_id, gamepad) in gilrs.gamepads() {
            if !gamepad.is_connected() {
                continue;
            }
            move_x += gamepad.value(Axis::LeftStickX);
            move_y += gamepad.value(Axis::LeftStickY);
            look_x += gamepad.value(Axis::RightStickX);
            look_y += gamepad.value(Axis::RightStickY);
            if gamepad.is_pressed(Button::South) || gamepad.is_pressed(Button::RightTrigger2) {
                vert += 1.0;
            }
            if gamepad.is_pressed(Button::East) || gamepad.is_pressed(Button::LeftTrigger2) {
                vert -= 1.0;
            }
            if gamepad.is_pressed(Button::LeftThumb) {
                self.input.sprint = true;
            }
        }

        self.input.analog_move = Vec2::new(move_x.clamp(-1.0, 1.0), move_y.clamp(-1.0, 1.0));
        self.input.analog_look = Vec2::new(look_x.clamp(-1.0, 1.0), look_y.clamp(-1.0, 1.0));
        self.input.analog_vertical = vert.clamp(-1.0, 1.0);
    }

    fn render_frame(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;

        self.poll_gamepad();
        match self.camera_mode {
            CameraMode::FreeCam => {
                self.camera.update(&self.input, dt);
            }
            CameraMode::ThirdPerson => {
                let clamped_dt = dt.clamp(0.0, 0.1);
                self.sim_accumulator = (self.sim_accumulator + clamped_dt).min(0.25);
                let mut move_vec = self.input.analog_move;
                if self.input.forward {
                    move_vec.y += 1.0;
                }
                if self.input.backward {
                    move_vec.y -= 1.0;
                }
                if self.input.right {
                    move_vec.x += 1.0;
                }
                if self.input.left {
                    move_vec.x -= 1.0;
                }
                while self.sim_accumulator >= FIXED_DT_60HZ {
                    let loc_input = LocomotionInput {
                        move_stick: move_vec,
                        camera_yaw: self.third_person_camera.yaw,
                        sprint: self.input.sprint,
                        strafe: false,
                        roll_pressed: std::mem::take(&mut self.roll_queued),
                        backstep_pressed: std::mem::take(&mut self.backstep_queued),
                        attack_pressed: std::mem::take(&mut self.attack_queued),
                    };
                    self.player.step_frame(&self.collision_world, &loc_input);
                    self.sim_accumulator -= FIXED_DT_60HZ;
                }
                self.anim_time_sec += clamped_dt;
                self.third_person_camera.update_from_player(
                    self.player.foot_position(),
                    &self.collision_world,
                    self.input.mouse_delta,
                    self.input.analog_look,
                    dt,
                );
            }
        }
        self.input.mouse_delta = (0.0, 0.0);

        let (Some(renderer), Some(gpu_scene)) = (&mut self.renderer, &mut self.gpu_scene) else {
            return;
        };
        if self.camera_mode == CameraMode::ThirdPerson {
            let char_world = self.player.world_matrix();
            if let Some(assets) = &self.scene.player_assets {
                let prefixes: &[&str] = match self.player.gait {
                    LocomotionGait::Idle => &["a00_00_0000"],
                    LocomotionGait::Walk | LocomotionGait::Strafe => {
                        &["a00_03_5010", "a00_03_0000"]
                    }
                    LocomotionGait::Jog => &["a00_04_5010", "a00_04_0000"],
                    LocomotionGait::Sprint => &["a00_05_5010", "a00_05_0000"],
                    LocomotionGait::Roll => &["a00_12_0021", "a00_12_0020"],
                    LocomotionGait::Backstep => &["a00_11_0051"],
                    LocomotionGait::Attack => &["a20_01_0022", "a00_00_0000"],
                };
                let clip_name = assets.find_clip_by_prefixes(prefixes);
                let (_wb, palettes, right_sock) =
                    assets.evaluate_pose(clip_name, self.anim_time_sec);
                let palette_refs: Vec<&[Mat4]> = palettes.iter().map(Vec::as_slice).collect();
                let mut attached_worlds = Vec::new();
                if assets.right_weapon.is_some() {
                    attached_worlds.push(compose_attached_weapon_matrix(
                        char_world,
                        right_sock.unwrap_or(Mat4::IDENTITY),
                    ));
                }
                gpu_scene.update_player_actor(
                    renderer,
                    char_world,
                    &palette_refs,
                    &attached_worlds,
                );
            } else {
                gpu_scene.update_player_actor(renderer, char_world, &[], &[]);
            }
        }
        let (w, h) = renderer.surface_size().unwrap_or((1280, 720));
        let aspect = w as f32 / (h.max(1) as f32);
        let cam_uniform = match self.camera_mode {
            CameraMode::FreeCam => self.camera.uniform(aspect),
            CameraMode::ThirdPerson => self.third_person_camera.uniform(aspect),
        };
        if let Err(err) = gpu_scene.render_surface_frame(renderer, &cam_uniform) {
            warn!(%err, "surface frame render error");
        }
    }
}

impl ApplicationHandler for ViewerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title(format!("ds2-rs — {} Free-Cam Viewer", self.scene.map_id))
            .with_inner_size(LogicalSize::new(1280, 720));

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.fatal_error = Some(err.into());
                event_loop.exit();
                return;
            }
        };

        let size = window.inner_size();
        let display = Box::new(event_loop.owned_display_handle());
        let renderer = match Renderer::new_windowed_with_display(
            Some(display),
            window.clone(),
            size.width,
            size.height,
        ) {
            Ok(r) => r,
            Err(err) => {
                self.fatal_error = Some(err.into());
                event_loop.exit();
                return;
            }
        };

        let color_format = renderer
            .surface_format()
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);
        let inputs = self.scene.as_scene_inputs();
        let mut gpu_scene =
            match GpuScene::upload(&renderer, color_format, &self.scene.textures, &inputs) {
                Ok(s) => s,
                Err(err) => {
                    self.fatal_error = Some(err.into());
                    event_loop.exit();
                    return;
                }
            };

        if let Some(assets) = &self.scene.player_assets {
            let idle_clip = assets.find_clip_by_prefixes(&["a00_00_0000"]);
            let (_wb, palettes, right_sock) = assets.evaluate_pose(idle_clip, 0.0);
            let char_world = self.player.world_matrix();
            let skinned_inputs: Vec<SkinnedMeshInput<'_>> = assets
                .parts
                .iter()
                .zip(palettes.iter())
                .map(|((name, flver), mats)| SkinnedMeshInput {
                    name,
                    flver,
                    skin_matrices: mats,
                })
                .collect();
            let mut attached_inputs = Vec::new();
            if let Some((wp_name, wp_flver)) = &assets.right_weapon {
                attached_inputs.push(AttachedItemInput {
                    name: wp_name,
                    flver: wp_flver,
                    world_matrix: compose_attached_weapon_matrix(
                        char_world,
                        right_sock.unwrap_or(Mat4::IDENTITY),
                    ),
                });
            }
            if let Err(err) = gpu_scene.set_player_actor(
                &renderer,
                &assets.textures,
                char_world,
                &skinned_inputs,
                &attached_inputs,
            ) {
                warn!(%err, "failed to upload player actor meshes");
            }
        }

        info!(
            map_id = %self.scene.map_id,
            gpu_models = gpu_scene.model_count(),
            "viewer initialized (click window to capture mouse, WASD + Shift + Space/Ctrl, Esc to release/exit)"
        );

        self.window = Some(window);
        self.renderer = Some(renderer);
        self.gpu_scene = Some(gpu_scene);
        self.last_frame = Instant::now();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Focused(false) => {
                self.set_cursor_grab(false);
                self.right_mouse_held = false;
                self.input = CameraInputState::default();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(new_size.width, new_size.height);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                MouseButton::Left if state == ElementState::Pressed => {
                    self.set_cursor_grab(!self.cursor_grabbed);
                }
                MouseButton::Right => {
                    self.right_mouse_held = state == ElementState::Pressed;
                }
                _ => {}
            },
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                if let PhysicalKey::Code(code) = event.physical_key {
                    match code {
                        KeyCode::KeyW => self.input.forward = pressed,
                        KeyCode::KeyS => self.input.backward = pressed,
                        KeyCode::KeyA => self.input.left = pressed,
                        KeyCode::KeyD => self.input.right = pressed,
                        KeyCode::Space => {
                            self.input.up = pressed;
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat
                            {
                                self.roll_queued = true;
                            }
                        }
                        KeyCode::KeyE => {
                            self.input.up = pressed;
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat
                            {
                                self.attack_queued = true;
                            }
                        }
                        KeyCode::KeyR => {
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat
                            {
                                self.attack_queued = true;
                            }
                        }
                        KeyCode::ControlLeft => self.input.down = pressed,
                        KeyCode::KeyQ => {
                            self.input.down = pressed;
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat
                            {
                                self.backstep_queued = true;
                            }
                        }
                        KeyCode::ShiftLeft | KeyCode::ShiftRight => self.input.sprint = pressed,
                        KeyCode::Tab if pressed => {
                            self.camera_mode = match self.camera_mode {
                                CameraMode::FreeCam => CameraMode::ThirdPerson,
                                CameraMode::ThirdPerson => CameraMode::FreeCam,
                            };
                            info!(mode = ?self.camera_mode, "toggled camera mode");
                        }
                        KeyCode::Escape if pressed => {
                            if self.cursor_grabbed {
                                self.set_cursor_grab(false);
                            } else {
                                event_loop.exit();
                            }
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && (self.cursor_grabbed || self.right_mouse_held)
        {
            self.input.mouse_delta.0 += dx as f32;
            self.input.mouse_delta.1 += dy as f32;
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let elapsed = self.last_frame.elapsed();
        if elapsed < TARGET_FRAME_TIME {
            event_loop
                .set_control_flow(ControlFlow::WaitUntil(self.last_frame + TARGET_FRAME_TIME));
        } else {
            event_loop.set_control_flow(ControlFlow::Poll);
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}
