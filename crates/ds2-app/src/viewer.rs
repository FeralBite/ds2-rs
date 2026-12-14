//! Windowed 60 FPS `winit` + `gilrs` free-cam map viewer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ds2_render::{GpuScene, Renderer};
use gilrs::{Axis, Button, Gilrs};
use glam::Vec2;
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::camera::{CameraInputState, FreeCamera};
use crate::map_loader::LoadedMapScene;

const TARGET_FRAME_TIME: Duration = Duration::from_nanos(16_666_667);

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
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gpu_scene: Option<GpuScene>,
    camera: FreeCamera,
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

        Self {
            scene,
            window: None,
            renderer: None,
            gpu_scene: None,
            camera: FreeCamera::majula_spawn(),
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
        self.camera.update(&self.input, dt);
        self.input.mouse_delta = (0.0, 0.0);

        let (Some(renderer), Some(gpu_scene)) = (&mut self.renderer, &self.gpu_scene) else {
            return;
        };
        let (w, h) = renderer.surface_size().unwrap_or((1280, 720));
        let aspect = w as f32 / (h.max(1) as f32);
        let cam_uniform = self.camera.uniform(aspect);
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
        let gpu_scene =
            match GpuScene::upload(&renderer, color_format, &self.scene.textures, &inputs) {
                Ok(s) => s,
                Err(err) => {
                    self.fatal_error = Some(err.into());
                    event_loop.exit();
                    return;
                }
            };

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
                        KeyCode::Space | KeyCode::KeyE => self.input.up = pressed,
                        KeyCode::ControlLeft | KeyCode::KeyQ => self.input.down = pressed,
                        KeyCode::ShiftLeft | KeyCode::ShiftRight => self.input.sprint = pressed,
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
