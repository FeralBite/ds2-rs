//! Windowed 60 FPS `winit` + `gilrs` free-cam map viewer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ds2_core::{
    ActionState, ColliderKind, CollisionWorld, FIXED_DT_60HZ, JumpPhase, LocomotionGait,
    LocomotionInput, PlayerCharacterController, RollTier, compute_equip_load_state,
};
use ds2_render::{
    AttachedItemInput, DebugAabbInput, GpuScene, Renderer, SkinnedMeshInput,
    compose_attached_weapon_matrix,
};
use gilrs::{Axis, Button, EventType, Gilrs};
use glam::{Mat4, Vec2, Vec3};
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::camera::{CameraInputState, CameraMode, FreeCamera, ThirdPersonCamera};
use crate::map_loader::{LoadedMapScene, LoadedPlayerAssets};
use crate::pose::PoseKind;
use ds2_formats::NsaAnimationClip;

/// Pose and trajectory share one clock. Cancel windows never rescale authored time.
fn action_sample<'a>(
    clips: &'a crate::map_loader::ResolvedPlayerClips,
    player: &PlayerCharacterController,
    state: ActionState,
) -> Option<(&'a str, f32, f32)> {
    let tick = FIXED_DT_60HZ;
    let name = match state {
        ActionState::Roll { .. } if player.equip_load.roll_tier == RollTier::Fat => {
            clips.fat_roll.as_ref().or(clips.fast_roll.as_ref())
        }
        ActionState::Roll { .. } => clips.fast_roll.as_ref(),
        ActionState::Backstep { .. } => clips.backstep.as_ref(),
        ActionState::Attack { .. } => clips.attacks.get(&player.attack_kind),
        _ => None,
    }?;
    let frame = state.current_frame();
    Some((name, frame as f32 * tick, (frame + 1) as f32 * tick))
}

fn action_motion(assets: &LoadedPlayerAssets, player: &PlayerCharacterController) -> Option<Vec3> {
    let state = player.state_machine.state();
    let (key, start, end) = action_sample(&assets.resolved_clips, player, state)?;
    let clip = assets.clips.get(key)?;
    let scale = if matches!(state, ActionState::Roll { .. })
        && player.equip_load.roll_tier == RollTier::Fast
    {
        player.equip_load.roll_distance_multiplier.max(0.4)
    } else {
        1.
    };
    Some(trajectory_delta(clip, start, end)? * scale)
}

fn trajectory_delta(clip: &NsaAnimationClip, start: f32, end: f32) -> Option<Vec3> {
    if clip.root_motion.len() < 2
        || !clip.root_motion.iter().any(|p| {
            let d = *p - clip.root_motion[0];
            d.x.abs() + d.z.abs() > 1e-5
        })
    {
        return None;
    }
    let delta =
        clip.sample_root_motion_mode(end, false) - clip.sample_root_motion_mode(start, false);
    // Model bind forward is -Z. Gravity controls vertical travel.
    Some(Vec3::new(-delta.x, 0., -delta.z))
}

const TARGET_FRAME_TIME: Duration = Duration::from_nanos(16_666_667);
const MAJULA_PLAYER_SPAWN: Vec3 = Vec3::new(-10.0, 6.6, -25.0);

/// Launches the windowed 60 FPS free-cam viewer for `scene`.
pub fn run_windowed_viewer(scene: LoadedMapScene) -> anyhow::Result<()> {
    run_windowed_viewer_with_options(scene, false)
}

/// Launches the windowed 60 FPS viewer for `scene` with optional `--t-pose` startup state.
pub fn run_windowed_viewer_with_options(scene: LoadedMapScene, t_pose: bool) -> anyhow::Result<()> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = ViewerApp::new(scene, t_pose);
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
    active_loop_clip: Option<String>,
    blender: crate::pose::PoseBlender,
    loop_anim_time_sec: f32,
    queued: LocomotionInput,
    space_held: bool,
    gamepad_east_held: bool,
    t_pose_enabled: bool,
    collision_debug_enabled: bool,
    input: CameraInputState,
    cursor_grabbed: bool,
    right_mouse_held: bool,
    gilrs: Option<Gilrs>,
    last_frame: Instant,
    fatal_error: Option<anyhow::Error>,
}

impl ViewerApp {
    fn new(scene: LoadedMapScene, t_pose_enabled: bool) -> Self {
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
        let mut player = PlayerCharacterController::new(MAJULA_PLAYER_SPAWN, 100.0, equip_load);
        if let Some(assets) = &scene.player_assets {
            player.clip_frames = assets.action_clip_frames();
        }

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
            active_loop_clip: None,
            blender: Default::default(),
            loop_anim_time_sec: 0.0,
            queued: LocomotionInput::default(),
            space_held: false,
            gamepad_east_held: false,
            t_pose_enabled,
            collision_debug_enabled: false,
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
        while let Some(event) = gilrs.next_event() {
            if self.camera_mode == CameraMode::ThirdPerson
                && let EventType::ButtonPressed(button, _) = event.event
            {
                match button {
                    Button::East => self.queued.dodge_pressed = true,
                    Button::LeftThumb => self.queued.jump_pressed = true,
                    Button::RightTrigger => self.queued.attack_pressed = true,
                    Button::RightTrigger2 => self.queued.heavy_attack_pressed = true,
                    _ => {}
                }
            }
        }

        let mut move_x = 0.0f32;
        let mut move_y = 0.0f32;
        let mut look_x = 0.0f32;
        let mut look_y = 0.0f32;
        let mut vert = 0.0f32;
        let mut east_held = false;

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
            if gamepad.is_pressed(Button::East) {
                east_held = true;
                if self.camera_mode == CameraMode::FreeCam {
                    vert -= 1.0;
                }
            }
            if gamepad.is_pressed(Button::LeftTrigger2) {
                vert -= 1.0;
            }
        }

        self.gamepad_east_held = east_held;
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
                    let dodge_down = self.space_held || self.gamepad_east_held;
                    let loc_input = LocomotionInput {
                        move_stick: move_vec,
                        camera_yaw: self.third_person_camera.yaw,
                        dodge_down,

                        ..std::mem::take(&mut self.queued)
                    };
                    self.player
                        .step_with_motion(&self.collision_world, &loc_input, |player| {
                            action_motion(self.scene.player_assets.as_ref()?, player)
                        });
                    self.sim_accumulator -= FIXED_DT_60HZ;
                }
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
                let (_wb, palettes, right_sock) = if self.t_pose_enabled {
                    assets.evaluate_t_pose()
                } else {
                    let (clip_name, sample_time_sec, looping) = match self.player.playback_state {
                        state @ (ActionState::Roll { .. }
                        | ActionState::Backstep { .. }
                        | ActionState::Attack { .. }) => {
                            self.active_loop_clip = None;
                            action_sample(&assets.resolved_clips, &self.player, state)
                                .map(|(key, t, _)| (Some(key), t, false))
                                .unwrap_or((assets.resolved_clips.idle.as_deref(), 0., false))
                        }
                        ActionState::Jump { .. } => {
                            self.active_loop_clip = None;
                            let clips = &assets.resolved_clips;
                            let key = match self.player.jump_phase {
                                JumpPhase::Takeoff => clips.jump.as_ref().or(clips.sprint.as_ref()),
                                JumpPhase::Fall => clips.fall.as_ref(),
                                JumpPhase::Land => clips.landing.as_ref(),
                            };
                            (
                                key.or(clips.idle.as_ref()).map(String::as_str),
                                self.player.phase_frame as f32 * FIXED_DT_60HZ,
                                self.player.jump_phase == JumpPhase::Fall,
                            )
                        }
                        _ if matches!(
                            self.player.gait,
                            LocomotionGait::WalkTurn180 | LocomotionGait::JogTurn180
                        ) =>
                        {
                            self.active_loop_clip = None;
                            let clips = &assets.resolved_clips;
                            let key = if self.player.gait == LocomotionGait::WalkTurn180 {
                                &clips.walk_turn
                            } else {
                                &clips.jog_turn
                            };
                            (
                                key.as_deref().or(clips.idle.as_deref()),
                                self.player.pivot_frame.saturating_sub(1) as f32 * FIXED_DT_60HZ,
                                false,
                            )
                        }
                        _ => {
                            let loop_clip = match self.player.gait {
                                LocomotionGait::Idle => assets.resolved_clips.idle.as_deref(),
                                LocomotionGait::Walk | LocomotionGait::Strafe => {
                                    assets.resolved_clips.walk.as_deref()
                                }
                                LocomotionGait::Jog => assets.resolved_clips.jog.as_deref(),
                                LocomotionGait::Sprint => assets.resolved_clips.sprint.as_deref(),
                                _ => assets.resolved_clips.idle.as_deref(),
                            };
                            if self.active_loop_clip.as_deref() != loop_clip {
                                self.active_loop_clip = loop_clip.map(str::to_owned);
                                self.loop_anim_time_sec = 0.0;
                            } else {
                                self.loop_anim_time_sec += dt.clamp(0.0, 0.1);
                            }
                            (loop_clip, self.loop_anim_time_sec, true)
                        }
                    };
                    let target = assets.sample_pose(clip_name, sample_time_sec, looping);
                    let kind = if looping {
                        PoseKind::Loop
                    } else if matches!(self.player.playback_state, ActionState::Attack { .. }) {
                        PoseKind::Attack
                    } else {
                        PoseKind::Action
                    };
                    let pose = self.blender.update(
                        clip_name,
                        kind,
                        sample_time_sec,
                        dt.clamp(0., 0.1),
                        target,
                    );
                    assets.skin_pose(pose)
                };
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

        let debug_aabbs: Vec<DebugAabbInput> = self
            .collision_world
            .debug_aabbs()
            .iter()
            .map(|b| DebugAabbInput {
                min: b.min,
                max: b.max,
                color: match b.kind {
                    ColliderKind::TriMesh => [0.2, 0.9, 0.35, 1.0],
                    ColliderKind::ConvexHull => [1.0, 0.65, 0.15, 1.0],
                },
            })
            .collect();
        gpu_scene.set_debug_aabbs(&renderer, &debug_aabbs);
        gpu_scene.set_debug_wireframe_visible(self.collision_debug_enabled);

        if let Some(assets) = &self.scene.player_assets {
            let (_wb, palettes, right_sock) = if self.t_pose_enabled {
                assets.evaluate_t_pose()
            } else {
                let idle_clip = assets.resolved_clips.idle.as_deref();
                assets.evaluate_pose_mode(idle_clip, 0.0, true)
            };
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
            t_pose = self.t_pose_enabled,
            "viewer initialized (Tab=camera, T=t-pose, F2=collider bounds, WASD+Shift+Space/Ctrl, Esc=release/exit)"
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
                self.space_held = false;
                self.gamepad_east_held = false;
                self.queued = LocomotionInput::default();
                self.player.reset_buttons();
                self.input = CameraInputState::default();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(new_size.width, new_size.height);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                MouseButton::Left | MouseButton::Right
                    if self.camera_mode == CameraMode::ThirdPerson =>
                {
                    if state == ElementState::Pressed {
                        if button == MouseButton::Right || self.input.sprint {
                            self.queued.heavy_attack_pressed = true;
                        } else {
                            self.queued.attack_pressed = true;
                        }
                        self.set_cursor_grab(true);
                    }
                }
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
                            self.space_held = pressed;
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat
                            {
                                self.queued.dodge_pressed = true;
                            }
                        }
                        KeyCode::KeyT if pressed && !event.repeat => {
                            self.t_pose_enabled = !self.t_pose_enabled;
                            self.blender = Default::default();
                            info!(
                                t_pose = self.t_pose_enabled,
                                "toggled T-pose bind-pose check"
                            );
                        }
                        KeyCode::F2 if pressed && !event.repeat => {
                            self.collision_debug_enabled = !self.collision_debug_enabled;
                            if let Some(gpu_scene) = &mut self.gpu_scene {
                                gpu_scene.set_debug_wireframe_visible(self.collision_debug_enabled);
                            }
                            info!(
                                enabled = self.collision_debug_enabled,
                                stats = ?self.collision_world.stats(),
                                "toggled F2 collision wireframe bounds"
                            );
                        }
                        KeyCode::KeyF
                            if self.camera_mode == CameraMode::ThirdPerson
                                && pressed
                                && !event.repeat =>
                        {
                            self.queued.jump_pressed = true;
                        }
                        KeyCode::KeyE => self.input.up = pressed,
                        KeyCode::ControlLeft | KeyCode::KeyQ => self.input.down = pressed,
                        KeyCode::ShiftLeft | KeyCode::ShiftRight => self.input.sprint = pressed,
                        KeyCode::Tab if pressed && !event.repeat => {
                            self.player.reset_buttons();
                            self.queued = LocomotionInput::default();
                            self.right_mouse_held = false;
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

#[test]
fn trajectory_preserves_signed_motion_and_stationary_ticks() {
    let point = Vec3::new(0.25, 1., -0.75);
    let dt = FIXED_DT_60HZ;
    let mut clip = NsaAnimationClip::from_synthetic_tracks(
        "step",
        2. * dt,
        60.,
        0,
        vec![],
        vec![Vec3::ZERO, point, point],
    );
    assert_eq!(
        trajectory_delta(&clip, 0., dt),
        Some(Vec3::new(-0.25, 0., 0.75))
    );
    assert_eq!(trajectory_delta(&clip, dt, 2. * dt), Some(Vec3::ZERO));
    clip.root_motion.clear();
    assert_eq!(trajectory_delta(&clip, 0., dt), None);
}

#[test]
fn dagger_combos_use_distinct_roles_and_sample_authored_seconds() {
    use crate::map_loader::ResolvedPlayerClips;
    use ds2_core::AttackKind::{Heavy, Light};
    let clips = ResolvedPlayerClips {
        attacks: [
            (Light(0), "R1_1"),
            (Light(1), "R1_2"),
            (Heavy(0), "R2_1"),
            (Heavy(1), "R2_2"),
        ]
        .map(|(kind, name)| (kind, name.to_owned()))
        .into(),
        ..Default::default()
    };
    let world = CollisionWorld::new();
    for (heavy, roles) in [
        (false, &["R1_1", "R1_2", "R1_1"][..]),
        (true, &["R2_1", "R2_2"][..]),
    ] {
        let mut player = PlayerCharacterController::new(
            Vec3::ZERO,
            100.,
            compute_equip_load_state(12, 22., &[], 0.),
        );
        let press = LocomotionInput {
            attack_pressed: !heavy,
            heavy_attack_pressed: heavy,
            ..Default::default()
        };
        player.step_frame(&world, &press);
        for (index, &role) in roles.iter().enumerate() {
            let next = index + 1 < roles.len();
            let until = if next {
                player
                    .moveset
                    .step(player.attack_kind)
                    .unwrap()
                    .combo_cancel_frame
            } else {
                31
            };
            assert_eq!(
                player
                    .moveset
                    .step(player.attack_kind)
                    .unwrap()
                    .duration_frames,
                if heavy { 120 } else { 90 }
            );
            for tick in 0..until {
                let (key, t, _) = action_sample(&clips, &player, player.playback_state).unwrap();
                assert_eq!(key, role);
                assert!((t - tick as f32 / 60.).abs() < 1e-6);
                if tick == 30 {
                    let clip = NsaAnimationClip::from_synthetic_tracks(
                        role,
                        1.5,
                        30.,
                        0,
                        vec![],
                        (0..=45).map(|i| Vec3::NEG_Z * i as f32).collect(),
                    );
                    assert!((clip.sample_root_motion(t).z + 15.).abs() < 1e-5);
                }
                let input = if next && tick + 4 == until {
                    press
                } else {
                    Default::default()
                };
                player.step_frame(&world, &input);
            }
        }
    }
}
