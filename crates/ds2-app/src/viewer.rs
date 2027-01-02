//! Windowed 60 FPS `winit` + `gilrs` free-cam map viewer.

mod consumables;
pub use consumables::grant as grant_developer_kit;
use ds2_core::equipment::DevTools;
mod encounter;
mod inventory;
use ds2_core::equipment::{EquipmentMenuState, MenuInput, MenuMode, PAGE};
use ds2_core::ezstate::{EzStateRuntime, Input as EzInput, MapScripts, ServiceMenuKind, ShopEntry};
use ds2_core::stats::LevelUpSession;
use ds2_vfs::{VfsPath, VirtualFileSystem};

use ds2_core::equipment::{CharacterState, GearChange};
use encounter::Encounter;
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

use crate::map_loader::PlayerKit;

/// Map a button press while a menu owns input.
pub fn menu_button(button: Button) -> Option<KeyCode> {
    match button {
        Button::South => Some(KeyCode::Enter),
        Button::East => Some(KeyCode::Backspace),
        Button::West => Some(KeyCode::Delete),
        Button::LeftTrigger => Some(KeyCode::PageUp),
        Button::RightTrigger => Some(KeyCode::PageDown),
        Button::DPadUp => Some(KeyCode::ArrowUp),
        Button::DPadDown => Some(KeyCode::ArrowDown),
        Button::DPadLeft => Some(KeyCode::ArrowLeft),
        Button::DPadRight => Some(KeyCode::ArrowRight),
        _ => None,
    }
}
pub fn level_key(ui: &mut LevelUpSession, kit: &PlayerKit, key: KeyCode, input: &mut EzInput) {
    use KeyCode::*;
    match key {
        ArrowUp | KeyW | ArrowDown | KeyS => {
            let n = ui.base_attrs.as_array().len();
            let current = if ui.focus_confirm {
                n
            } else {
                ui.selected_attr
            };
            let next = (current + if matches!(key, ArrowUp | KeyW) { n } else { 1 }) % (n + 1);
            ui.focus_confirm = next == n;
            if !ui.focus_confirm {
                ui.selected_attr = next;
            }
        }
        ArrowLeft | KeyA | ArrowRight | KeyD => {
            let delta = if matches!(key, ArrowLeft | KeyA) {
                -1
            } else {
                1
            };
            ui.step_attr(delta, &kit.level_up_costs, kit.character.wallet().souls);
        }
        Enter | NumpadEnter => input.confirm = true,
        Escape | Backspace => input.cancel = true,
        _ => {}
    }
}

/// After ESD distance checks, return the service result or keep editing.
pub fn resolve_level_up(
    ui: &LevelUpSession,
    kit: &mut PlayerKit,
    input: EzInput,
    ez: &mut EzStateRuntime<'_>,
) -> Option<bool> {
    if !matches!(ez.world.service?.kind, ServiceMenuKind::LevelUp) {
        return None;
    }
    if input.cancel {
        ez.complete_service(false);
        return Some(false);
    }
    if !input.confirm || !kit.character.level_up(ui, &kit.level_up_costs) {
        return None;
    }
    ez.complete_service(true);
    Some(true)
}

fn apply_stance(
    assets: &LoadedPlayerAssets,
    poses: [Option<crate::map_loader::GraphPose>; 3],
    target: &mut [ds2_formats::morpheme::LocalPose],
    layers: &mut usize,
) -> Option<(u16, usize, i32)> {
    let mut summary = None;
    for pose in poses.into_iter().flatten() {
        let Some(mask) = pose.filter.and_then(|i| assets.graph.mask(i)) else {
            unmapped("stance mask", Some(pose.clip));
            continue;
        };
        let key = &assets.clips_by_id[&pose.clip];
        let mut layer = assets.sample_pose(Some(key), assets.clips[key].duration, false);
        if pose.mirror {
            assets.mirror_parry(&mut layer);
        }
        ds2_core::morpheme_runtime::blend_layer(target, &layer, 1., Some(mask), false);
        *layers += 1;
        summary = Some((pose.node, *layers, pose.clip));
    }
    summary
}

fn unmapped(role: &str, clip: Option<i32>) {
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    if let Ok(mut last) = LAST.lock()
        && last.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
    {
        warn!(role, ?clip, "[warn] unmapped NMB request");
        *last = Some(Instant::now());
    }
}

/// Pose and trajectory share one clock. Cancel windows never rescale authored time.
fn action_sample<'a>(
    clips: &'a crate::map_loader::ResolvedPlayerClips,
    player: &'a PlayerCharacterController,
    state: ActionState,
) -> Option<(&'a str, f32, f32)> {
    let tick = FIXED_DT_60HZ;
    let name = match state {
        ActionState::Roll { .. } | ActionState::Backstep { .. } => {
            player.action_clips.get(&player.action_clip(state)?)
        }
        ActionState::Attack { .. } if player.left_attack => clips.left.get(&player.attack_kind),
        ActionState::Attack { .. } if player.dual_attack => clips.dual.get(&player.attack_kind),
        ActionState::Attack { .. } => clips.attacks.get(&player.attack_kind),
        _ => None,
    }?;
    let frame = state.current_frame();
    let time = |f| {
        if matches!(state, ActionState::Attack { .. }) {
            player.attack_seconds(f)
        } else {
            f as f32 * tick
        }
    };
    Some((name, time(frame), time(frame + 1)))
}

fn battle_clip(
    assets: &LoadedPlayerAssets,
    locked: bool,
    gait: LocomotionGait,
    stick: Vec2,
) -> Option<i32> {
    if !locked {
        return None;
    }
    let r = &assets.graph;
    let selection = match gait {
        LocomotionGait::Idle => r.movement(r.locomotion_root("battle")?, 0., 0.)?,
        LocomotionGait::Strafe => assets.battle_selection(
            ds2_core::apply_sotfs_analog_deadzone(stick).length() >= 0.5,
            stick.x.atan2(stick.y).to_degrees(),
        )?,
        _ => return None,
    };
    i32::try_from(selection.clip).ok()
}

fn action_motion(assets: &LoadedPlayerAssets, player: &PlayerCharacterController) -> Option<Vec3> {
    let state = player.state_machine.state();
    let (key, start, end) = action_sample(&assets.resolved_clips, player, state)?;
    let clip = assets.clips.get(key)?;
    let scale = if matches!(state, ActionState::Roll { .. })
        && player.dodge_load.roll_tier == RollTier::Fast
    {
        player.dodge_load.roll_distance_multiplier.max(0.4)
    } else {
        1.
    };
    let mut delta = trajectory_delta(clip, start, end)?;
    if (player.left_attack && matches!(state, ActionState::Attack { .. }))
        || (matches!(
            state,
            ActionState::Roll { .. } | ActionState::Backstep { .. }
        ) && player.action_binding.as_ref().is_some_and(|b| b.mirrored))
    {
        delta.x = -delta.x;
    }
    Some(delta * scale)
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
    let vfs = if scene.player_assets.is_some() {
        crate::mount_vfs_with_mods(&ds2_vfs::resolve_game_dir_from_env()?)?.0
    } else {
        VirtualFileSystem::new()
    };
    run_with_vfs(scene, t_pose, vfs)
}

/// Retain the same mod layers for menu and equipment requests throughout play.
pub fn run_with_vfs(
    scene: LoadedMapScene,
    t_pose: bool,
    vfs: VirtualFileSystem,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let scripts = MapScripts::load(&scene.map_id, "english", |path| {
        vfs.read_decompressed(&VfsPath::parse(path).ok()?).ok()
    })
    .map_err(|e| warn!(%e,"map EZState unavailable"))
    .ok();
    let mut app = ViewerApp::new(scene, t_pose);
    app.ez = scripts.as_ref().map(EzStateRuntime::new);
    app.vfs = vfs;
    event_loop.run_app(&mut app)?;
    if let Some(err) = app.fatal_error {
        return Err(err);
    }
    Ok(())
}

pub const NPC_ACTOR_ID_BASE: usize = 10_000;

/// Inspect combat registrations without opening a window.
pub fn combat_actor_ids(scene: &LoadedMapScene, world: &mut CollisionWorld) -> Vec<usize> {
    Encounter::spawn(scene, world)
        .enemies
        .iter()
        .map(|e| e.id)
        .collect()
}

struct NpcActorInstance {
    authored_world: Mat4,
    yaw_offset: f32,
    actor_id: usize,
    world: Mat4,
    runtime: Option<ds2_core::morpheme_runtime::MorphemeRuntime>,
}

struct ShopMenuState {
    entries: Vec<ShopEntry>,
    selected: usize,
    quantity: u32,
    notice: &'static str,
}
impl ShopMenuState {
    fn move_by(&mut self, delta: i32) {
        self.selected =
            (self.selected as i32 + delta).rem_euclid(self.entries.len().max(1) as i32) as usize;
        self.quantity = 1;
    }
    fn update(
        &mut self,
        ez: &mut EzStateRuntime<'_>,
        mut character: Option<&mut CharacterState>,
        confirm: bool,
    ) {
        let selected = self.entries.get(self.selected).map(|e| e.lineup_id);
        if confirm
            && let Some(id) = selected
            && let Some(c) = character.as_deref_mut()
        {
            self.notice = if ez.try_purchase_shop_item(c, id, self.quantity) {
                "Purchased"
            } else {
                "Cannot buy - check souls, stock and bag capacity"
            };
            self.quantity = 1;
        }
        self.entries = character.map_or_else(Vec::new, |c| ez.visible_shop_entries(c));
        if let Some(i) = self
            .entries
            .iter()
            .position(|e| Some(e.lineup_id) == selected)
        {
            self.selected = i;
        } else {
            self.selected = self.selected.min(self.entries.len().saturating_sub(1));
            self.quantity = 1;
        }
    }
}

fn developer_key(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::F5 | KeyCode::F6 | KeyCode::F7 | KeyCode::F8 | KeyCode::F9
    )
}
/// Authorization precedes all input handling, including recovery cancellation.
pub fn dispatch_developer(tools: DevTools, key: KeyCode, action: impl FnOnce(KeyCode)) {
    if tools == DevTools::Enabled && developer_key(key) {
        action(key)
    }
}

pub struct ViewerApp<'a> {
    npcs: Vec<NpcActorInstance>,
    ez: Option<EzStateRuntime<'a>>,
    shop_ui: Option<ShopMenuState>,
    level_up_ui: Option<LevelUpSession>,
    service_stick: Option<Axis>,
    ez_input: EzInput,
    vfs: VirtualFileSystem,
    menu: EquipmentMenuState,
    suppress_pad: bool,
    scene: LoadedMapScene,
    collision_world: CollisionWorld,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gpu_scene: Option<GpuScene>,
    camera: FreeCamera,
    third_person_camera: ThirdPersonCamera,
    camera_mode: CameraMode,
    player: PlayerCharacterController,
    encounter: Encounter,
    flick_held: bool,
    palettes: Vec<Vec<Mat4>>,
    weapon: Option<Mat4>,
    shield: Option<Mat4>,
    shifted_mouse: bool,
    held_buttons: [bool; 4],
    pad_buttons: [bool; 4],
    key_block: bool,
    stance_start: Option<Instant>,
    last_block: bool,
    pad_block: bool,
    sim_accumulator: f32,
    active_loop_clip: Option<String>,
    blender: crate::pose::PoseBlender,
    loop_anim_time_sec: f32,
    gait_phase: f32,
    queued: LocomotionInput,
    space_held: bool,
    gamepad_east_held: bool,
    t_pose_enabled: bool,
    passive_hp: f32,
    use_requested: bool,
    show_hud: bool,
    collision_debug_enabled: bool,
    input: CameraInputState,
    cursor_grabbed: bool,
    right_mouse_held: bool,
    gilrs: Option<Gilrs>,
    kit_status: Option<(Instant, String)>,
    last_frame: Instant,
    fatal_error: Option<anyhow::Error>,
}

impl ViewerApp<'_> {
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

        Self::with_gamepad(scene, t_pose_enabled, gilrs)
    }
    fn with_gamepad(scene: LoadedMapScene, t_pose_enabled: bool, gilrs: Option<Gilrs>) -> Self {
        let mut collision_world = scene.build_collision_world();
        let npcs = scene
            .friendly_npcs
            .iter()
            .enumerate()
            .map(|(index, npc)| NpcActorInstance {
                actor_id: NPC_ACTOR_ID_BASE + index,
                authored_world: npc.spec.world_matrix(&collision_world),
                yaw_offset: 0.,
                world: npc.spec.world_matrix(&collision_world),
                runtime: npc.startup(),
            })
            .collect();
        let mut encounter = Encounter::spawn(&scene, &mut collision_world);
        let equip_load = scene
            .player_assets
            .as_ref()
            .map(|a| a.kit.character.loadout().defense_and_load().1)
            .unwrap_or_else(|| compute_equip_load_state(12, 0., &[], 0.));
        let mut player = PlayerCharacterController::new(MAJULA_PLAYER_SPAWN, 100.0, equip_load);
        if let Some(assets) = &scene.player_assets {
            player.clip_frames = assets.action_clip_frames();
            encounter.equip(assets, &mut player);
            if assets.kit.character.dev_tools() == DevTools::Enabled {
                println!(
                    "Developer tools enabled — temporary session\nF5 Manual respawn | F6 Toggle heavy armor | F7 Grant test consumables and 50,000 souls | F8 Cycle attainable load bands | F9 Toggle equip-load ring"
                );
            }
            println!(
                "Equipment Tab/Esc/Start | WASD/arrows/D-pad move, Enter/A confirm, Backspace/Esc/B back, X/Delete/pad X remove, Q/E or PgUp/PgDn or LB/RB page. Third person: 1/D-pad Right cycle R, 2/D-pad Left cycle L, 3 cycle belt, R use belt item. X or tap Y/Triangle two-hand right or exit any stance. Shift+X or hold Y/Triangle 350ms toggles Powerstance or two-hand left. G/L1 guard or dual light, V/L2 parry or strong, Space/B/Circle tap moving to roll, hold to sprint, F4 HUD"
            );
        }

        Self {
            npcs,
            ez: None,
            shop_ui: None,
            level_up_ui: None,
            service_stick: None,
            ez_input: Default::default(),
            vfs: VirtualFileSystem::new(),
            menu: Default::default(),
            suppress_pad: false,
            scene,
            collision_world,
            window: None,
            renderer: None,
            gpu_scene: None,
            camera: FreeCamera::majula_spawn(),
            third_person_camera: ThirdPersonCamera::default(),
            camera_mode: CameraMode::FreeCam,
            player,
            encounter,
            flick_held: false,
            palettes: vec![],
            weapon: None,
            shield: None,
            shifted_mouse: false,
            held_buttons: [false; 4],
            pad_buttons: [false; 4],
            key_block: false,
            stance_start: None,
            last_block: false,
            pad_block: false,
            sim_accumulator: 0.0,
            active_loop_clip: None,
            blender: Default::default(),
            loop_anim_time_sec: 0.0,
            gait_phase: 0.,
            queued: LocomotionInput::default(),
            space_held: false,
            gamepad_east_held: false,
            t_pose_enabled,
            passive_hp: 0.,
            use_requested: false,
            show_hud: false,
            collision_debug_enabled: false,
            input: CameraInputState::default(),
            cursor_grabbed: false,
            right_mouse_held: false,
            gilrs,
            kit_status: None,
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

    fn select(&mut self, direction: i8) {
        if self.camera_mode == CameraMode::ThirdPerson {
            self.encounter
                .select(self.player.position, &self.third_person_camera, direction);
        }
    }

    /// Exercise the same input and equipment pipeline without a window or gamepad.
    pub fn headless(assets: LoadedPlayerAssets) -> Self {
        let mut app = Self::with_gamepad(
            LoadedMapScene {
                player_assets: Some(assets),
                ..Default::default()
            },
            false,
            None,
        );
        app.camera_mode = CameraMode::ThirdPerson;
        app
    }
    pub fn player_kit(&self) -> Option<&crate::map_loader::PlayerKit> {
        self.scene
            .player_assets
            .as_ref()
            .map(LoadedPlayerAssets::player_kit)
    }
    fn dev_tools(&self) -> DevTools {
        self.player_kit()
            .map_or(DevTools::Disabled, |k| k.character.dev_tools())
    }
    pub fn developer_shortcut(&mut self, key: KeyCode) {
        dispatch_developer(self.dev_tools(), key, |key| {
            if self.menu.captures() || self.ez_captures_menu() {
                return;
            }
            match key {
                KeyCode::F5 => self.respawn(),
                KeyCode::F7 => {
                    if let Some(a) = &mut self.scene.player_assets
                        && let Some(status) = grant_developer_kit(
                            &a.kit.catalog,
                            &a.kit.consumables,
                            &mut a.kit.character,
                        )
                    {
                        println!("{status}");
                        self.kit_status = Some((Instant::now(), status));
                    }
                }
                _ => self.gear(key, false),
            }
        })
    }
    fn gear(&mut self, key: KeyCode, hold: bool) {
        if developer_key(key)
            && (self.dev_tools() != DevTools::Enabled || matches!(key, KeyCode::F5 | KeyCode::F7))
        {
            return;
        }

        if !self.cancel_item_recovery() {
            return;
        }
        if self.camera_mode != CameraMode::ThirdPerson {
            return;
        }
        let Some(a) = &mut self.scene.player_assets else {
            return;
        };
        if !ds2_core::defense::free(self.player.state_machine.state()) {
            let l = a.kit.character.loadout();
            println!(
                "Gear locked during action | Powerstance eligible={} STR/DEX shortfall {:?}",
                l.eligible(),
                l.powerstance_shortfall()
            );
            return;
        }
        match key {
            KeyCode::F6 => {
                if !a.swap_armor() {
                    return;
                }
            }
            KeyCode::F9 => {
                if !a.kit.toggle_ring() {
                    return;
                }
            }
            KeyCode::F8 => a.kit.character.cycle_test_vitality(),
            _ => {
                let change = match key {
                    KeyCode::Digit1 | KeyCode::Digit2 => GearChange::Cycle {
                        left: key == KeyCode::Digit2,
                    },
                    _ => GearChange::Toggle { hold },
                };
                if let GearChange::Cycle { left } = change
                    && !a.kit.character.loadout().can_cycle(left)
                {
                    return;
                }
                use ds2_core::equipment::WeaponStance;
                let (left, style) = match change {
                    GearChange::Cycle { left } => (left, if left { 20 } else { 30 }),
                    GearChange::Toggle { .. } => {
                        let mut next = a.kit.character.loadout().clone();
                        next.apply_change(change);
                        let left = [next.stance(), a.kit.character.loadout().stance()]
                            .contains(&WeaponStance::TwoHandedLeft);
                        (left, if left { 20 } else { 10 })
                    }
                };
                let Some(route) = a.graph.swap(left, style) else {
                    unmapped("swap", None);
                    return;
                };
                let clip = route.selection.clip as i32;
                if !a.timelines.contains_key(&clip) || !a.clips_by_id.contains_key(&clip) {
                    unmapped("swap", Some(clip));
                    return;
                }
                // Keep the 20-tick return-to-one-hand commitment while
                // retiming the hand-specific layer over that interval.
                let duration = if matches!(change, GearChange::Toggle { .. })
                    && a.kit.character.loadout().stance() != WeaponStance::OneHanded
                {
                    20
                } else {
                    (route.selection.seconds * 60.).round() as u32
                };
                if self
                    .player
                    .state_machine
                    .transition(ActionState::StanceSwitch {
                        clip,
                        change,
                        frame: 0,
                        duration,
                    })
                    .is_ok()
                {
                    a.previous_stance = [a.graph_arms[0], a.graph_arms[1], a.graph_pose];
                    a.swap = Some(route);
                }
                return;
            }
        }
        self.encounter.equip(a, &mut self.player);
        self.update_player_pose(Vec2::ZERO);
        if key == KeyCode::F6 {
            self.refresh_player_mesh();
        }
    }

    fn refresh_player_mesh(&mut self) {
        if let Some(mut scene) = self.gpu_scene.take() {
            if let Some(renderer) = &self.renderer
                && let Err(e) = self.upload_player(renderer, &mut scene)
            {
                println!("[warn] failed to load model {e:#}");
            }
            self.gpu_scene = Some(scene);
        }
    }

    fn reset_gameplay_input(&mut self) {
        self.input = Default::default();
        self.space_held = false;
        self.gamepad_east_held = false;
        self.shifted_mouse = false;
        self.held_buttons = [false; 4];
        self.pad_buttons = [false; 4];
        self.key_block = false;
        self.pad_block = false;
        self.stance_start = None;
        self.queued = Default::default();
        self.player.reset_buttons();
        self.suppress_pad = true;
    }

    fn menu_input(&mut self, input: MenuInput) {
        self.reset_gameplay_input();
        let Some(a) = &mut self.scene.player_assets else {
            return;
        };
        let next = self.menu.input(input, &a.kit.catalog, &a.kit.character);
        if let Some(next) = next {
            if !ds2_core::defense::free(self.player.state_machine.state()) {
                println!("Gear locked during action");
                return;
            }
            if let Err(e) = a.change_slot(&self.vfs, next.slot, next.item_id) {
                println!("[warn] failed to load model {e:#}");
                return;
            }
            if self.menu.slot < 14 {
                self.encounter.equip(a, &mut self.player);
                self.update_player_pose(Vec2::ZERO);
                self.refresh_player_mesh();
            }
        }
    }
    fn request_use_belt_item(&mut self) {
        if self.camera_mode == CameraMode::ThirdPerson
            && self.encounter.player.hp > 0
            && !self.menu.captures()
            && !self.ez.as_ref().is_some_and(|ez| ez.world.captures())
        {
            self.use_requested = true;
        }
    }
    fn cancel_item_recovery(&mut self) -> bool {
        if !self.encounter.item_use.active() {
            return true;
        }
        if self.encounter.item_use.cancellable(&self.player.timelines) {
            self.encounter.item_use.cancel();
            true
        } else {
            false
        }
    }
    fn clear_items(&mut self) {
        self.encounter.sp_effects.clear_temporary();
        self.encounter.item_use.cancel();
        self.use_requested = false;
        self.passive_hp = 0.;
    }
    fn step_item(&mut self, input: &mut LocomotionInput) {
        let state = self.player.state_machine.state();
        let Some(a) = &mut self.scene.player_assets else {
            return;
        };
        let flags = self.ez.as_ref().map(|ez| &ez.world.flags);

        let mut ctx = ds2_core::item_use::ItemContext {
            data: &a.kit.consumables,
            character: &mut a.kit.character,
            effects: &mut self.encounter.sp_effects,
            max_hp: self.encounter.max_hp,
            timelines: &a.timelines,
        };
        if std::mem::take(&mut self.use_requested) && ds2_core::defense::free(state) {
            if self.encounter.item_use.active() {
                self.encounter.item_use.queue_repeat(&ctx)
            } else {
                // Majula has no hollowing progression yet. The player starts living.
                let outcome = self
                    .encounter
                    .item_use
                    .try_start(&ctx, &a.graph, false, flags);
                tracing::debug!(?outcome, "belt item");
            }
        }
        if self.encounter.item_use.active() {
            let interrupt = input.dodge_pressed
                || input.roll_pressed
                || input.backstep_pressed
                || input.attack_pressed
                || input.heavy_attack_pressed
                || input.parry_pressed
                || input.block;
            if interrupt && self.encounter.item_use.cancellable(&a.timelines) {
                self.encounter.item_use.cancel();
            } else if ds2_core::defense::free(state) {
                *input = LocomotionInput {
                    move_stick: input.move_stick,
                    camera_yaw: input.camera_yaw,
                    strafe: input.strafe,
                    ..Default::default()
                };
            }
        }
        self.encounter.item_use.tick_60hz(
            &mut ctx,
            state,
            self.player.movement_speed(),
            self.player.tuning.sprint,
        );
        input.movement_limit = self.encounter.item_use.speed_limit();
        self.encounter
            .refresh_stats(a.kit.character.loadout(), &mut self.player);
    }
    fn cycle_belt(&mut self) {
        if !self.menu.captures()
            && !self.ez_captures_menu()
            && self.cancel_item_recovery()
            && let Some(a) = &mut self.scene.player_assets
        {
            a.kit.character.cycle_belt();
        }
    }
    fn service_key(&mut self, key: KeyCode) {
        use KeyCode::*;
        if let Some(ui) = &mut self.shop_ui {
            match key {
                ArrowUp | KeyW => ui.move_by(-1),
                ArrowDown | KeyS => ui.move_by(1),
                ArrowLeft | KeyA => ui.quantity = ui.quantity.saturating_sub(1).max(1),
                ArrowRight | KeyD => ui.quantity = ui.quantity.saturating_add(1),
                Enter | NumpadEnter | KeyE => self.ez_input.confirm = true,
                Escape | Backspace => self.ez_input.cancel = true,
                _ => return,
            }
            ui.notice = "";
            return;
        }
        if let (Some(ui), Some(a), Some(_)) =
            (&mut self.level_up_ui, &self.scene.player_assets, &self.ez)
        {
            level_key(ui, &a.kit, key, &mut self.ez_input);
        }
    }

    fn ez_has_dialogue(&self) -> bool {
        self.ez.as_ref().is_some_and(|ez| ez.world.has_dialogue())
    }
    fn ez_captures_menu(&self) -> bool {
        self.ez.as_ref().is_some_and(|ez| ez.world.captures_menu())
    }

    fn menu_key(&mut self, code: KeyCode, pressed: bool, repeat: bool) -> bool {
        use KeyCode::*;
        if self.level_up_ui.is_some() || self.shop_ui.is_some() {
            if pressed && !repeat {
                self.service_key(code);
            }
            return true;
        }
        let open = self.menu.captures();
        if !open && self.camera_mode == CameraMode::ThirdPerson && code != F4 {
            let modal = self.ez_captures_menu();
            let confirm = matches!(code, KeyE | Enter | NumpadEnter);
            if modal
                || (self.ez_has_dialogue() && (confirm || matches!(code, Escape | Backspace)))
                || (confirm && self.ez.as_ref().is_some_and(|ez| ez.world.prompt.is_some()))
            {
                if pressed && !repeat {
                    match code {
                        Escape | Backspace => self.ez_input.cancel = true,
                        ArrowUp | KeyW => self.ez_input.movement = -1,
                        ArrowDown | KeyS => self.ez_input.movement = 1,
                        _ if confirm => self.ez_input.confirm = true,
                        _ => {}
                    }
                    if modal {
                        self.reset_gameplay_input();
                    }
                }
                return true;
            }
        }
        if !open && !matches!(code, Tab | Escape) {
            return false;
        }
        if !pressed {
            return true;
        }
        let columns = if self.menu.mode == MenuMode::ItemPicker {
            6
        } else {
            8
        };
        let input = match code {
            Tab => MenuInput::Toggle,
            Escape if !open => MenuInput::Toggle,
            Escape | Backspace => MenuInput::Back,
            KeyW | ArrowUp => MenuInput::Move(-columns),
            KeyS | ArrowDown => MenuInput::Move(columns),
            KeyA | ArrowLeft => MenuInput::Move(-1),
            KeyD | ArrowRight => MenuInput::Move(1),
            KeyQ | PageUp => MenuInput::Move(-(PAGE as i32)),
            KeyE | PageDown => MenuInput::Move(PAGE as i32),
            Enter | NumpadEnter => MenuInput::Confirm,
            KeyX | Delete => MenuInput::Remove,
            _ => return true,
        };
        if !repeat || matches!(input, MenuInput::Move(_)) {
            self.menu_input(input);
        }
        true
    }
    fn poll_gamepad(&mut self) {
        let Some(gilrs) = &mut self.gilrs else {
            return;
        };
        let mut toggle = false;
        let mut stance = None;
        let mut events = vec![];
        while let Some(event) = gilrs.next_event() {
            events.push(event);
        }
        for event in events {
            if (self.level_up_ui.is_some() || self.shop_ui.is_some())
                && let EventType::AxisChanged(axis, v, _) = event.event
                && matches!(axis, Axis::LeftStickX | Axis::LeftStickY)
            {
                if v.abs() < 0.3 && self.service_stick == Some(axis) {
                    self.service_stick = None;
                } else if v.abs() > 0.65 && self.service_stick.is_none() {
                    self.service_stick = Some(axis);
                    self.service_key(match (axis, v > 0.) {
                        (Axis::LeftStickX, true) => KeyCode::ArrowRight,
                        (Axis::LeftStickX, false) => KeyCode::ArrowLeft,
                        (_, true) => KeyCode::ArrowUp,
                        _ => KeyCode::ArrowDown,
                    });
                }
                continue;
            }
            if let EventType::ButtonPressed(button, _) = event.event {
                let menu = self.menu.captures() || self.ez_captures_menu();
                let key = match button {
                    Button::Start => Some(KeyCode::Tab),
                    _ if menu => menu_button(button),
                    Button::South
                        if self.ez_has_dialogue()
                            || self.ez.as_ref().is_some_and(|ez| ez.world.prompt.is_some()) =>
                    {
                        Some(KeyCode::Enter)
                    }
                    _ => None,
                };
                if let Some(key) = key
                    && self.menu_key(key, true, false)
                {
                    continue;
                }
                if button == Button::West && !menu {
                    self.request_use_belt_item();
                } else if button == Button::DPadDown {
                    self.cycle_belt();
                } else if !menu && (button == Button::DPadLeft || button == Button::DPadRight) {
                    self.gear(
                        if button == Button::DPadLeft {
                            KeyCode::Digit2
                        } else {
                            KeyCode::Digit1
                        },
                        false,
                    );
                }
            }
            if self.menu.captures() || self.ez_captures_menu() {
                continue;
            }

            if let EventType::ButtonReleased(Button::North, _) = event.event
                && let Some(start) = self.stance_start.take()
            {
                stance = Some(start.elapsed() >= Duration::from_millis(350));
            }
            if self.camera_mode == CameraMode::ThirdPerson
                && let EventType::ButtonPressed(button, _) = event.event
            {
                match button {
                    Button::North => self.stance_start = Some(Instant::now()),
                    Button::LeftTrigger2 => self.queued.parry_pressed = true,
                    Button::RightThumb => toggle = true,
                    Button::East => self.queued.dodge_pressed = true,
                    Button::LeftThumb => self.queued.jump_pressed = true,
                    Button::RightTrigger => self.queued.attack_pressed = true,
                    Button::RightTrigger2 => self.queued.heavy_attack_pressed = true,
                    _ => {}
                }
            }
        }

        if self.menu.captures() || self.ez_captures_menu() {
            return;
        }
        let Some(gilrs) = &self.gilrs else { return };
        if self.suppress_pad {
            self.suppress_pad = gilrs
                .gamepads()
                .any(|(_, g)| g.is_pressed(Button::East) || g.is_pressed(Button::LeftTrigger));
            if self.suppress_pad {
                return;
            }
        }
        let mut move_x = 0.0f32;
        let mut move_y = 0.0f32;
        let mut look_x = 0.0f32;
        let mut look_y = 0.0f32;
        let mut vert = 0.0f32;
        let mut east_held = false;

        self.pad_block = false;
        self.pad_buttons = [false; 4];
        for (_id, gamepad) in gilrs.gamepads() {
            if !gamepad.is_connected() {
                continue;
            }
            self.pad_block |= self.camera_mode == CameraMode::ThirdPerson
                && gamepad.is_pressed(Button::LeftTrigger);
            for (down, key) in self.pad_buttons.iter_mut().zip([
                Button::RightTrigger,
                Button::RightTrigger2,
                Button::LeftTrigger,
                Button::LeftTrigger2,
            ]) {
                *down |= self.camera_mode == CameraMode::ThirdPerson && gamepad.is_pressed(key);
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

        if self
            .stance_start
            .is_some_and(|start| start.elapsed() >= Duration::from_millis(350))
        {
            stance = Some(true);
            self.stance_start = None;
        }
        if let Some(hold) = stance {
            self.gear(KeyCode::KeyX, hold);
        }
        if toggle {
            self.select(0);
        }
        if look_x.abs() < 0.35 {
            self.flick_held = false;
        }
        if !self.flick_held && look_x.abs() > 0.8 {
            self.flick_held = true;
            self.select(if look_x > 0. { 1 } else { -1 });
        }
        self.gamepad_east_held = east_held;
        self.input.analog_move = Vec2::new(move_x.clamp(-1.0, 1.0), move_y.clamp(-1.0, 1.0));
        self.input.analog_look = Vec2::new(look_x.clamp(-1.0, 1.0), look_y.clamp(-1.0, 1.0));
        self.input.analog_vertical = vert.clamp(-1.0, 1.0);
    }

    fn update_player_pose(&mut self, stick: Vec2) {
        let dt = FIXED_DT_60HZ;
        if let Some(assets) = &mut self.scene.player_assets {
            let state = self.player.playback_state;
            assets.pose_summary = None;
            {
                let r = &mut assets.graph;
                let guard = if !self.encounter.blocking {
                    0.
                } else if assets.guard_left {
                    -1.
                } else {
                    1.
                };
                r.set_float("GuardStance", guard);
                r.set_float("FB_Speed", self.player.movement_speed());
                r.set_float("FrontDirection", stick.x.atan2(stick.y).to_degrees());
            }
            let live = {
                let r = &mut assets.graph;
                if let ActionState::Attack { frame, .. } | ActionState::Parry { frame, .. } = state
                    && let Some(sample) = self.player.bound_sample(state)
                    && let Some(route) = self
                        .player
                        .action_clip(state)
                        .and_then(|id| assets.graph_routes.get(&id))
                {
                    let parry = matches!(state, ActionState::Parry { .. });
                    let left = assets.kit.character.loadout().stance()
                        == ds2_core::equipment::WeaponStance::TwoHandedLeft
                        || if parry {
                            self.player.parry_left
                        } else {
                            self.player.left_attack || self.player.dual_attack
                        };
                    r.play_attack(
                        route,
                        left,
                        frame,
                        if parry {
                            sample.now
                        } else {
                            self.player.attack_seconds(frame + 1)
                        },
                        sample.speed,
                    )
                    .map(|p| (p.selection.clip as i32, p.elapsed, p.selection.looping))
                } else {
                    if r.attack_entry.is_some() {
                        r.playback = None;
                    }
                    r.attack_entry = None;
                    None
                }
            };
            let (wb, palettes, primary_sock) = if self.t_pose_enabled {
                assets.evaluate_t_pose()
            } else {
                let action = |id: i32, seconds: f32| {
                    (
                        assets.clips_by_id.get(&id).map(String::as_str),
                        seconds,
                        false,
                    )
                };
                use ds2_core::morpheme_runtime::PlayerReaction;
                let reaction = |role, frame: u32| {
                    let key = assets
                        .reactions
                        .get(&role)
                        .and_then(|id| assets.clips_by_id.get(id));
                    (key.map(String::as_str), frame as f32 * dt, false)
                };
                let (mut clip_name, sample_time_sec, mut looping) = match self.player.playback_state
                {
                    ActionState::Parry { .. } | ActionState::Attack { .. } => {
                        self.active_loop_clip = None;
                        let Some((id, t, looping)) = live else {
                            unmapped("attack/parry", self.player.action_clip(state));
                            return;
                        };
                        (assets.clips_by_id.get(&id).map(String::as_str), t, looping)
                    }
                    ActionState::GuardRecoil { frame } => {
                        let Some(id) = assets
                            .guard_route
                            .as_ref()
                            .and_then(|route| route.recoil.as_ref())
                            .and_then(|s| i32::try_from(s.clip).ok())
                        else {
                            unmapped("recoil", None);
                            return;
                        };
                        action(id, frame as f32 * dt)
                    }
                    ActionState::GuardBroken { frame } => {
                        reaction(PlayerReaction::GuardBreak, frame)
                    }
                    ActionState::BackstabAttempt { frame, .. } => {
                        reaction(PlayerReaction::BackstabAttempt, frame)
                    }
                    ActionState::Critical { frame, kind, .. } => {
                        use ds2_core::defense::CriticalKind;
                        let motion = match kind {
                            CriticalKind::Backstab => PlayerReaction::Backstab,
                            CriticalKind::Riposte if self.encounter.guard_riposte => {
                                PlayerReaction::GuardRiposte
                            }
                            CriticalKind::Riposte => PlayerReaction::Riposte,
                        };
                        reaction(motion, frame)
                    }
                    ActionState::Stagger { remaining_frames } => {
                        self.active_loop_clip = None;
                        reaction(
                            PlayerReaction::Stagger,
                            24u32.saturating_sub(remaining_frames),
                        )
                    }
                    ActionState::Dead => {
                        let Some(id) = self.player.action_clip(state) else {
                            return;
                        };
                        action(id, self.player.death_ticks.unwrap_or_default() as f32 * dt)
                    }
                    state @ (ActionState::Roll { .. } | ActionState::Backstep { .. }) => {
                        self.active_loop_clip = None;
                        let Some(sample) = self.player.bound_sample(state) else {
                            unmapped("dodge", self.player.action_clip(state));
                            return;
                        };
                        action(self.player.action_clip(state).unwrap(), sample.now)
                    }
                    ActionState::Jump { .. } => {
                        self.active_loop_clip = None;
                        let clips = &assets.resolved_clips;
                        let key = match self.player.jump_phase {
                            JumpPhase::Takeoff => clips.jump.as_ref(),
                            JumpPhase::Fall => clips.fall.as_ref(),
                            JumpPhase::Land => clips.landing.as_ref(),
                        };
                        (
                            key.map(String::as_str),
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
                            key.as_deref(),
                            self.player.pivot_frame.saturating_sub(1) as f32 * FIXED_DT_60HZ,
                            false,
                        )
                    }
                    _ => {
                        let loop_clip = {
                            battle_clip(
                                assets,
                                self.encounter.locked().is_some(),
                                self.player.gait,
                                stick,
                            )
                            .and_then(|id| assets.clips_by_id.get(&id).map(String::as_str))
                            .or(match self.player.gait {
                                LocomotionGait::Idle => assets.resolved_clips.idle.as_deref(),
                                LocomotionGait::Strafe => assets.resolved_clips.walk.as_deref(),
                                LocomotionGait::Walk => assets.resolved_clips.walk.as_deref(),
                                LocomotionGait::Jog => assets.resolved_clips.jog.as_deref(),
                                LocomotionGait::Sprint => assets.resolved_clips.sprint.as_deref(),
                                _ => assets.resolved_clips.idle.as_deref(),
                            })
                        };
                        if self.active_loop_clip.as_deref() != loop_clip {
                            self.active_loop_clip = loop_clip.map(str::to_owned);
                            self.loop_anim_time_sec = 0.0;
                        } else {
                            self.loop_anim_time_sec += dt;
                        }
                        (loop_clip, self.loop_anim_time_sec, true)
                    }
                };

                let mut layers = 0;
                let gait = match self.player.gait {
                    LocomotionGait::Walk | LocomotionGait::Jog | LocomotionGait::Sprint => {
                        assets.gait_trees[0]
                    }
                    LocomotionGait::Strafe => assets.gait_trees[1],
                    _ => None,
                };
                let Some(base) = clip_name.and_then(|k| assets.clips.get(k)) else {
                    unmapped("pose", None);
                    return;
                };
                let Some(id) = base.clip_id else {
                    unmapped("clip", None);
                    return;
                };
                let mut target;
                let mut sample_time_sec = sample_time_sec;
                let mut transition = None;
                if looping && let Some(root) = gait {
                    let item = self.encounter.item_use.route();
                    let r = item.map_or(&assets.graph, |route| &route.graph);
                    if item.is_none() {
                        self.gait_phase = (self.gait_phase + dt / base.duration).fract();
                    }
                    let Some((pose, count, stride)) = assets.sample_gait(r, root, self.gait_phase)
                    else {
                        unmapped("gait", Some(id));
                        return;
                    };
                    if let Some(route) = item {
                        let distance = route.speed * dt;
                        let cycle = stride.length();
                        let advance = if distance == 0. {
                            0.
                        } else if cycle > 1e-5 {
                            distance / cycle
                        } else {
                            dt / base.duration
                        };
                        self.gait_phase = (self.gait_phase + advance).fract();
                    }
                    target = pose;
                    layers = count;
                    assets.pose_summary = Some((root, count, id));
                } else {
                    if !looping {
                        self.gait_phase = 0.;
                    }
                    if matches!(
                        state,
                        ActionState::Roll { .. } | ActionState::Backstep { .. } | ActionState::Dead
                    ) {
                        let Some(b) = &self.player.action_binding else {
                            return;
                        };
                        transition = Some(b.transition_seconds);
                        assets.pose_summary = b.selection.path.last().map(|&node| (node, 1, id));
                    } else {
                        let r = &mut assets.graph;
                        if live.is_none() {
                            if let std::collections::hash_map::Entry::Vacant(e) =
                                assets.motions.entry(id)
                                && let Some(route) = r.motion_route(id as u32)
                            {
                                e.insert(route);
                            }
                            if assets
                                .motions
                                .get(&id)
                                .and_then(|route| r.play_motion(route, sample_time_sec))
                                .is_none()
                            {
                                unmapped("motion", Some(id));
                                return;
                            }
                        }
                        let Some(p) = &r.playback else {
                            unmapped("playback", Some(id));
                            return;
                        };
                        sample_time_sec = p.elapsed;
                        transition = p.transition_seconds.filter(|t| *t > 0.001);
                        assets.pose_summary = Some((*p.selection.path.last().unwrap(), 1, id));
                    }
                    target = assets.sample_pose(clip_name, sample_time_sec, looping);
                }
                if (matches!(
                    state,
                    ActionState::Roll { .. } | ActionState::Backstep { .. } | ActionState::Dead
                ) && self
                    .player
                    .action_binding
                    .as_ref()
                    .is_some_and(|b| b.mirrored))
                    || (matches!(state, ActionState::GuardRecoil { .. })
                        && assets
                            .guard_route
                            .as_ref()
                            .and_then(|g| g.recoil.as_ref())
                            .is_some_and(|s| {
                                s.path
                                    .iter()
                                    .any(|&i| assets.graph.network.nodes[i as usize].type_id == 135)
                            }))
                    || (matches!(state, ActionState::Parry { .. })
                        && self.player.parry_left
                        && !assets.kit.character.loadout().two_handed())
                    || (matches!(self.player.playback_state, ActionState::Attack { .. })
                        && self.player.left_attack)
                    || (matches!(
                        state,
                        ActionState::Attack { .. } | ActionState::Parry { .. }
                    ) && assets.kit.character.loadout().stance()
                        == ds2_core::equipment::WeaponStance::TwoHandedLeft
                        && (assets.kit.character.loadout().primary().is_none()
                            || assets.primary_socket() == ds2_formats::DUMMY_LEFT_HAND_WEAPON))
                {
                    assets.mirror_parry(&mut target);
                }
                if let Some(rig) = &assets.rig {
                    let free = ds2_core::defense::free(self.player.playback_state);
                    if free || matches!(state, ActionState::StanceSwitch { .. }) {
                        let current = [
                            assets.graph_arms[0],
                            assets.graph_arms[1],
                            assets.graph_pose,
                        ];
                        // Evaluate both stances over this tick's gait. Equipment
                        // changes at the handoff, without replacing the base pose.
                        let handoff = if let ActionState::StanceSwitch {
                            frame, duration, ..
                        } = state
                            && let Some(route) = &assets.swap
                        {
                            let elapsed = frame.saturating_sub(duration / 2) as f32 * dt;
                            (elapsed / route.exit.min(duration as f32 * dt * 0.5)).min(1.)
                        } else {
                            1.
                        };
                        let base = (handoff < 1.).then(|| target.clone());
                        assets.pose_summary =
                            apply_stance(assets, current, &mut target, &mut layers)
                                .or(assets.pose_summary);
                        if let Some(mut previous) = base {
                            apply_stance(
                                assets,
                                assets.previous_stance,
                                &mut previous,
                                &mut layers,
                            );
                            ds2_core::morpheme_runtime::blend_layer(
                                &mut target,
                                &previous,
                                1. - handoff,
                                None,
                                false,
                            );
                        }
                    }
                    if let ActionState::StanceSwitch {
                        frame,
                        clip,
                        duration,
                        ..
                    } = state
                        && let Some(route) = &assets.swap
                        && let Some(key) = assets.clips_by_id.get(&clip)
                        && let Some(mask) = assets.graph.mask(route.filter)
                    {
                        let time = route.selection.seconds * frame as f32 / duration as f32;
                        let mut layer = assets.sample_pose(Some(key), time, false);
                        if route.mirror {
                            assets.mirror_parry(&mut layer);
                        }
                        ds2_core::morpheme_runtime::blend_layer(
                            &mut target,
                            &layer,
                            route.weight(time),
                            Some(mask),
                            false,
                        );
                        assets.pose_summary =
                            Some((*route.selection.path.last().unwrap(), layers + 1, clip));
                    }
                    self.blender.guard_frame = None;
                    if free && let Some(route) = &assets.guard_route {
                        let r = &assets.graph;
                        let clock = &mut self.blender.guard;
                        clock.advance(self.encounter.blocking, dt, route);
                        if clock.weight > 0. {
                            clock.advance_gait(self.player.movement_speed() > 0., dt, route);
                            let layer = clock.layer(r, route, rig, &target, |s, time| {
                                assets.guard_sample(s, time)
                            });
                            ds2_core::animation::guard_body(rig, &mut target, layer, clock.weight);
                            let holding = clock.elapsed >= route.start.seconds;
                            let sel = if holding { &route.hold } else { &route.start };
                            let t = if holding {
                                route.fraction * sel.seconds
                            } else {
                                clock.elapsed
                            };
                            self.blender.guard_frame = Some((60. * t).round() as u32);
                            assets.pose_summary = Some((
                                *sel.path.last().unwrap(),
                                layers + 1 + usize::from(holding),
                                sel.clip as i32,
                            ));
                        }
                    } else {
                        self.blender.guard = Default::default();
                        if free && self.encounter.blocking {
                            unmapped("guard", None);
                        }
                    }
                }
                if let Some(route) = self.encounter.item_use.route()
                    && let Some(p) = &route.graph.playback
                    && let Some(key) = assets.clips_by_id.get(&(p.selection.clip as i32))
                {
                    let mut item = assets.sample_pose(Some(key), p.elapsed, false);
                    if let Some(mask) = route.graph.item_mask() {
                        ds2_core::morpheme_runtime::blend_layer(
                            &mut item,
                            &target,
                            route.blend,
                            Some(mask),
                            false,
                        );
                    }
                    clip_name = Some(key.as_str());
                    looping = false;
                    sample_time_sec = p.elapsed;
                    transition = p.transition_seconds;
                    target = item;
                    assets.pose_summary = Some((
                        *p.selection.path.last().unwrap(),
                        layers + 1,
                        p.selection.clip as i32,
                    ));
                }
                let kind = if looping {
                    PoseKind::Loop
                } else if matches!(self.player.playback_state, ActionState::Attack { .. }) {
                    PoseKind::Attack
                } else {
                    PoseKind::Action
                };
                self.blender.transition_seconds = transition;
                let pose = self
                    .blender
                    .update(clip_name, kind, sample_time_sec, dt, target);
                assets.skin_pose(pose)
            };

            self.palettes = palettes;
            self.shield = assets
                .shield
                .as_ref()
                .and_then(|_| {
                    assets
                        .skeleton
                        .socket_world_matrix(ds2_formats::DUMMY_LEFT_HAND_WEAPON, &wb)
                })
                .map(|socket| {
                    compose_attached_weapon_matrix(
                        self.player.world_matrix(),
                        assets.item_transform(socket, true),
                    )
                });
            self.weapon = primary_sock
                .filter(|_| assets.right_weapon.is_some())
                .map(|socket| {
                    compose_attached_weapon_matrix(
                        self.player.world_matrix(),
                        assets.item_transform(socket, false),
                    )
                });
            // Mesh transforms stay in GPU attachment order. Combat also needs
            // animated sockets for empty hands, which have no GPU attachment.
            self.encounter.attachments = [self.weapon, self.shield];
            for (item, dummy) in self
                .encounter
                .attachments
                .iter_mut()
                .zip(assets.kit.character.loadout().fist_sockets())
            {
                if let Some(id) = dummy {
                    *item = assets
                        .skeleton
                        .socket_world_matrix(id, &wb)
                        .map(|m| self.player.world_matrix() * m);
                }
            }
        }
    }

    fn respawn(&mut self) {
        self.clear_items();
        if let Some(a) = &mut self.scene.player_assets {
            a.kit.character.respawn()
        }
        if let Some(assets) = &self.scene.enemy_assets {
            self.encounter.reset(&mut self.collision_world, assets);
        } else {
            self.encounter = Default::default();
        }
        let mut fresh = self.player.respawn_at(MAJULA_PLAYER_SPAWN);
        if let Some(pos) = self.ez.as_ref().and_then(EzStateRuntime::active_spawn) {
            fresh.position += pos - fresh.foot_position();
        }
        if let Some(a) = &mut self.scene.player_assets {
            a.graph.reset_player_playback();
            a.swap = None;
            a.bind_gear();
            self.encounter.equip(a, &mut fresh);
        }
        self.encounter.player.hp = self.encounter.max_hp;
        fresh.stamina = fresh.max_stamina;
        self.gait_phase = 0.;
        self.loop_anim_time_sec = 0.;
        self.player = fresh;
        self.blender = Default::default();
        self.active_loop_clip = None;
        self.queued = Default::default();
        self.update_player_pose(Vec2::ZERO);
    }
    fn tick(&mut self, move_vec: Vec2) {
        if let Some(a) = &self.scene.player_assets
            && self.encounter.player.hp > 0
        {
            self.encounter
                .sp_effects
                .tick_60hz(&mut self.encounter.player.hp, self.encounter.max_hp);
            let rate = a.kit.character.loadout().effects().hp_per_second;
            if rate == 0. || rate.signum() != self.passive_hp.signum() {
                self.passive_hp = 0.;
            }
            self.passive_hp += rate / 60.;
            let delta = self.passive_hp.trunc() as i32;
            self.passive_hp -= delta as f32;
            self.encounter.player.hp =
                (self.encounter.player.hp + delta).clamp(1, self.encounter.max_hp);
        }
        if self.encounter.player.hp == 0 {
            self.use_requested = false;
            self.passive_hp = 0.;
            self.queued = Default::default();
            self.encounter.lock = Default::default();
            self.encounter.blocking = false;
            if self.player.enter_death(
                ds2_core::morpheme_runtime::DeathRequest {
                    direction_deg: self.encounter.death_direction,
                    ..Default::default()
                },
                &mut self.encounter.item_use,
                &mut self.encounter.sp_effects,
            ) && self.player.action_binding.is_none()
            {
                unmapped("death", None);
            }
        } else if !ds2_core::defense::free(self.player.state_machine.state()) {
            self.encounter.item_use.cancel();
        }
        if self.encounter.hitstop > 0 {
            self.encounter.hitstop -= 1;
            return;
        }
        if self.encounter.player.hp == 0 {
            if self.player.respawn_due() {
                self.respawn();
            } else {
                self.update_player_pose(Vec2::ZERO);
                self.player.advance_death();
            }
            return;
        }
        let ez_menu_before = self.ez_captures_menu();
        if let Some(ez) = &mut self.ez {
            let input = std::mem::take(&mut self.ez_input);
            let mut character = self
                .scene
                .player_assets
                .as_mut()
                .map(|a| &mut a.kit.character);
            ez.step_with_character(
                FIXED_DT_60HZ,
                self.player.foot_position(),
                input,
                character.as_deref_mut(),
            );
            // Resolve input after the distance check, before refreshing the HUD.
            let shop = matches!(
                ez.world.service.map(|s| s.kind),
                Some(ServiceMenuKind::Shop { .. })
            );
            if !shop {
                self.shop_ui = None;
            }
            if shop {
                self.level_up_ui = None;
                if let Some(ui) = &mut self.shop_ui {
                    if input.cancel {
                        ez.close_shop_overlay();
                        self.shop_ui = None;
                    } else {
                        ui.update(ez, character, input.confirm);
                    }
                } else {
                    self.service_stick = None;
                    self.shop_ui = Some(ShopMenuState {
                        entries: character.map_or_else(Vec::new, |c| ez.visible_shop_entries(c)),
                        selected: 0,
                        quantity: 1,
                        notice: "",
                    });
                }
            } else if ez.world.service.is_none() {
                self.level_up_ui = None;
            } else if let Some(a) = &mut self.scene.player_assets {
                if let Some(ui) = &self.level_up_ui {
                    if let Some(committed) = resolve_level_up(ui, &mut a.kit, input, ez) {
                        if committed {
                            self.encounter
                                .refresh_stats(a.kit.character.loadout(), &mut self.player);
                        }
                        self.level_up_ui = None;
                    }
                } else {
                    self.service_stick = None;
                    if a.kit.character.end_test_vitality() {
                        self.encounter
                            .refresh_stats(a.kit.character.loadout(), &mut self.player);
                    }
                    self.level_up_ui = Some(a.kit.character.level_up_session());
                }
            } else {
                ez.complete_service(false);
            }

            if ez.world.bonfire.refill_hp_stamina_estus {
                self.clear_items();
                if let Some(a) = &self.scene.player_assets {
                    self.encounter
                        .refresh_stats(a.kit.character.loadout(), &mut self.player);
                }
                self.encounter.player.hp = self.encounter.max_hp;
                self.player.stamina = self.player.max_stamina;
                self.player.exhausted = false;
                self.player.stamina_delay_frames = 0;
            }
        }
        if let Some(a) = &mut self.scene.player_assets
            && a.kit.character.take_equipment_removal()
        {
            a.refresh_removed_gear();
            self.encounter.equip(a, &mut self.player);
            self.update_player_pose(Vec2::ZERO);
            self.refresh_player_mesh();
        }
        self.sync_and_step_npcs(FIXED_DT_60HZ);
        let ez_menu = ez_menu_before || self.ez_captures_menu();
        if !ez_menu_before && ez_menu {
            self.reset_gameplay_input();
        }
        if let ActionState::StanceSwitch {
            frame,
            duration,
            change,
            ..
        } = self.player.state_machine.state()
            && self
                .player
                .timeact_sample(self.player.state_machine.state())
                .map_or(frame == duration / 2, |s| s.swap)
            && let Some(a) = &mut self.scene.player_assets
        {
            a.kit.character.apply_change(change);
            a.bind_gear();
            self.encounter.equip(a, &mut self.player);
            self.refresh_player_mesh();
        }
        let previous_foot = self.player.foot_position();
        let lock = self.encounter.locked();
        let yaw = lock
            .map(|p| {
                let delta = p - self.player.position;
                delta.x.atan2(delta.z)
            })
            .unwrap_or(self.third_person_camera.yaw);
        let mut input = LocomotionInput {
            block: self.key_block || self.pad_block,
            move_stick: move_vec,
            camera_yaw: yaw,
            strafe: lock.is_some(),
            dodge_down: self.space_held || self.gamepad_east_held,
            ..std::mem::take(&mut self.queued)
        };
        self.menu.capture_gameplay(&mut input);
        if ez_menu {
            self.queued = Default::default();
            if let Some(ez) = &self.ez {
                ez.world.capture_gameplay(&mut input);
            }
            if !self.ez_captures_menu() {
                input = LocomotionInput {
                    camera_yaw: yaw,
                    strafe: lock.is_some(),
                    ..Default::default()
                };
            }
        }
        if ez_menu || self.menu.captures() {
            self.use_requested = false;
        }
        self.step_item(&mut input);
        let rising = input.block && !self.last_block;
        self.last_block = input.block;
        if let Some(a) = &mut self.scene.player_assets {
            use ds2_core::morpheme_runtime::{ActionKind, HandButton};
            let l = a.kit.character.loadout();
            let edges = [
                input.attack_pressed,
                input.heavy_attack_pressed,
                rising,
                input.parry_pressed,
            ];
            let block = input.block;
            input.block = false;
            input.attack_pressed = false;
            input.heavy_attack_pressed = false;
            input.parry_pressed = false;
            for (i, pressed) in edges.into_iter().enumerate() {
                let Some(d) = &a.dispatch[i] else { continue };
                let held = if i == 2 {
                    block
                } else {
                    self.held_buttons[i] || self.pad_buttons[i] || (i == 1 && self.shifted_mouse)
                };
                if self.encounter.item_use.active()
                    || !pressed
                        && !(held
                            && !self.menu.captures()
                            && !ez_menu
                            && d.kind == ActionKind::Guard)
                {
                    continue;
                }
                let item = if d.left {
                    l.combat_left()
                } else {
                    l.combat_primary()
                };
                HandButton::ALL[i].apply(l.stance(), d.kind, &mut input);
                match d.kind {
                    ActionKind::Guard => {
                        self.encounter.shield = item.guard;
                        if a.guard_left != d.left
                            || a.guard_route
                                .as_ref()
                                .is_none_or(|g| g.hold.clip != d.clip as u32)
                        {
                            a.guard_left = d.left;
                            a.guard_route = d.guard.clone();
                            a.graph.set_guard(d.motion.0, d.left);
                            self.blender.guard = Default::default();
                        }
                    }
                    ActionKind::Parry => {
                        let mut spec = item.guard;
                        if (if d.left { l.left[0] } else { l.right[0] }).is_none() {
                            spec.stamina_cost = item.stamina;
                        }
                        spec.weapon_parry_clip = l.two_handed().then_some(d.clip);
                        input.parry_request = Some(ds2_core::physics::ParryRequest {
                            button: HandButton::ALL[i],
                            left: d.left,
                            clip: d.clip,
                            spec,
                            clock: a.timelines.get(&d.clip).and_then(|t| {
                                ds2_core::timeact::TimeActRunner(t).playback(d.motion.1)
                            }),
                        });
                    }
                    ActionKind::Attack => {}
                }
            }
        }
        self.encounter.prepare(&mut self.player, &mut input);
        let [previous, previous_left] = self.encounter.attachments;
        let before_motion = self.player.position;
        self.player
            .step_with_motion(&self.collision_world, &input, |player| {
                action_motion(self.scene.player_assets.as_ref()?, player)
            });
        if let Some(kind) = self.player.unmapped_attack.take() {
            unmapped(
                "attack",
                self.player.moveset.step(kind).and_then(|step| step.clip),
            );
        }
        if matches!(
            self.player.playback_state,
            ActionState::Roll { frame: 0, .. }
        ) {
            encounter::log_load(&self.player, false);
        }
        if let ActionState::Backstep {
            frame: 0,
            total_frames,
            ..
        } = self.player.playback_state
        {
            println!(
                "[Backstep] tier={:?} clip={:?} frames={total_frames}",
                self.player.dodge_load.roll_tier,
                self.player.action_clip(self.player.playback_state)
            );
        }
        let delta = (self.player.position - before_motion).with_y(0.);
        let local = glam::Quat::from_rotation_y(-self.player.facing_yaw) * delta;
        self.encounter.item_use.set_motion(
            delta.length() / FIXED_DT_60HZ,
            local.x.atan2(local.z).to_degrees(),
        );
        self.update_player_pose(input.move_stick);
        let [primary, secondary] = self.encounter.attachments;
        self.encounter.guard_item = if (self.encounter.blocking
            && ds2_core::defense::free(self.player.playback_state))
            || matches!(self.player.playback_state, ActionState::Parry { .. })
        {
            if self.scene.player_assets.as_ref().is_some_and(|a| {
                a.kit.character.loadout().two_handed()
                    || if matches!(self.player.playback_state, ActionState::Parry { .. }) {
                        !self.player.parry_left
                    } else {
                        !a.guard_left
                    }
            }) {
                primary
            } else {
                secondary
            }
        } else {
            None
        };
        if let Some(assets) = &self.scene.enemy_assets {
            // playback_state identifies the interval just integrated. The FSM has already advanced.
            let [right, left] = self.player.active_hands();
            let sweep = |active: bool, from: Option<Mat4>, to| {
                from.zip(to)
                    .filter(|_| active && !self.t_pose_enabled)
                    .map(|(a, b)| [a, b])
            };
            let sweeps = [
                sweep(right, previous, primary),
                sweep(left, previous_left, secondary),
            ];
            self.encounter.tick(
                &mut self.collision_world,
                assets,
                &mut self.player,
                previous_foot,
                self.scene.navmesh.as_ref(),
                sweeps,
            );
        }
    }

    fn sync_and_step_npcs(&mut self, dt: f32) {
        let (Some(renderer), Some(gpu)) = (&self.renderer, &mut self.gpu_scene) else {
            return;
        };
        for (actor, npc) in self.npcs.iter_mut().zip(&self.scene.friendly_npcs) {
            let id = actor.actor_id;
            let active = self.ez.as_ref().map_or(npc.default_enabled, |ez| {
                ez.is_generator_enabled(npc.spec.generator_id)
            });
            if !active {
                if gpu.remove_actor(id) {
                    actor.runtime = npc.startup();
                    actor.world = actor.authored_world;
                    actor.yaw_offset = 0.;
                }
                continue;
            }
            let conversing = actor.runtime.as_mut().is_some_and(|rt| {
                rt.sync_conversation(
                    npc.spec.start_up_state_type,
                    npc.spec.generator_id,
                    self.ez.as_ref().map(|ez| &ez.world),
                )
            });
            let mut pose = npc.step(actor.runtime.as_mut(), actor.world, dt);
            let delta = self.player.foot_position() - actor.world.w_axis.truncate();
            let target = if pose.can_turn && conversing && delta.x.hypot(delta.z) > f32::EPSILON {
                delta.x.atan2(delta.z) - npc.spec.location.rotation_deg.y.to_radians()
            } else {
                0.
            };
            let angle = target - actor.yaw_offset;
            let step = angle.sin().atan2(angle.cos()).clamp(-6. * dt, 6. * dt);
            if step.abs() > 1e-6 {
                actor.yaw_offset += step;
                let origin = actor.authored_world.w_axis.truncate();
                let yaw = Mat4::from_translation(origin)
                    * Mat4::from_rotation_y(actor.yaw_offset)
                    * Mat4::from_translation(-origin);
                let world = yaw * actor.authored_world;
                let change = world * actor.world.inverse();
                for item in &mut pose.attached {
                    *item = change * *item;
                }
                actor.world = world;
            }
            // The scene owns upload state, including after surface recreation.
            if gpu.has_actor(id) {
                let palettes: Vec<_> = pose.palettes.iter().map(Vec::as_slice).collect();
                gpu.update_actor(id, renderer, actor.world, &palettes, &pose.attached);
            } else {
                let parts: Vec<_> = npc
                    .visual
                    .parts
                    .iter()
                    .zip(&pose.palettes)
                    .map(|(part, skin_matrices)| SkinnedMeshInput {
                        skin_tint: npc.spec.visual.skin_tint(),
                        name: &part.name,
                        flver: &part.mesh,
                        skin_matrices,
                    })
                    .collect();
                let items: Vec<_> = npc
                    .visual
                    .items
                    .iter()
                    .zip(&pose.attached)
                    .map(|(item, &world_matrix)| AttachedItemInput {
                        name: &item.part.name,
                        flver: &item.part.mesh,
                        world_matrix,
                    })
                    .collect();
                if let Err(error) = gpu.set_actor(
                    id,
                    renderer,
                    &npc.visual.textures(),
                    actor.world,
                    &parts,
                    &items,
                ) {
                    warn!(%error,id,"failed to upload friendly NPC");
                }
            }
            gpu.set_actor_display_masks(id, &pose.part_display_masks);
        }
    }

    fn upload_player(&self, renderer: &Renderer, gpu_scene: &mut GpuScene) -> anyhow::Result<()> {
        if let Some(assets) = &self.scene.player_assets {
            let (wb, palettes, primary_sock) = if self.t_pose_enabled {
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
                    skin_tint: [1.; 3],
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
                        assets.item_transform(primary_sock.unwrap_or(Mat4::IDENTITY), false),
                    ),
                });
            }
            if let Some((name, flver)) = &assets.shield
                && let Some(socket) = assets
                    .skeleton
                    .socket_world_matrix(ds2_formats::DUMMY_LEFT_HAND_WEAPON, &wb)
            {
                attached_inputs.push(AttachedItemInput {
                    name,
                    flver,
                    world_matrix: compose_attached_weapon_matrix(
                        char_world,
                        assets.item_transform(socket, true),
                    ),
                });
            }
            gpu_scene.set_actor(
                0,
                renderer,
                &assets.textures,
                char_world,
                &skinned_inputs,
                &attached_inputs,
            )?;
            gpu_scene.set_actor_display_masks(0, &assets.player_display_masks());
        }

        Ok(())
    }
    fn upload_actors(&self, renderer: &Renderer, gpu_scene: &mut GpuScene) -> anyhow::Result<()> {
        self.upload_player(renderer, gpu_scene)?;
        if let Some(assets) = &self.scene.enemy_assets {
            for e in &self.encounter.enemies {
                let part = SkinnedMeshInput {
                    skin_tint: [1.; 3],
                    name: "c1000.flv",
                    flver: &assets.mesh,
                    skin_matrices: &e.palette,
                };
                gpu_scene.set_actor(e.id, renderer, &assets.textures, e.world(), &[part], &[])?;
            }
        }
        Ok(())
    }

    fn render_frame(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;

        self.poll_gamepad();
        match self.camera_mode {
            CameraMode::FreeCam if self.menu.captures() => {
                self.sim_accumulator = (self.sim_accumulator + dt.min(0.1)).min(0.25);
                while self.sim_accumulator >= FIXED_DT_60HZ {
                    self.tick(Vec2::ZERO);
                    self.sim_accumulator -= FIXED_DT_60HZ;
                }
            }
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
                    self.tick(move_vec);
                    self.sim_accumulator -= FIXED_DT_60HZ;
                }
                if let Some(chest) = self.encounter.locked() {
                    self.third_person_camera.follow_lock(
                        self.player.foot_position(),
                        chest,
                        &self.collision_world,
                        dt,
                    );
                } else {
                    self.third_person_camera.update_from_player(
                        self.player.foot_position(),
                        &self.collision_world,
                        self.input.mouse_delta,
                        self.input.analog_look,
                        dt,
                    );
                }
            }
        }
        self.input.mouse_delta = (0.0, 0.0);

        let (Some(renderer), Some(gpu_scene)) = (&mut self.renderer, &mut self.gpu_scene) else {
            return;
        };
        if (self.camera_mode == CameraMode::ThirdPerson || self.menu.captures())
            && !self.palettes.is_empty()
        {
            let palettes: Vec<_> = self.palettes.iter().map(Vec::as_slice).collect();
            gpu_scene.update_actor(
                0,
                renderer,
                self.player.world_matrix(),
                &palettes,
                &self
                    .weapon
                    .into_iter()
                    .chain(self.shield)
                    .collect::<Vec<_>>(),
            );
        }
        let (w, h) = renderer.surface_size().unwrap_or((1280, 720));
        let aspect = w as f32 / (h.max(1) as f32);
        let cam_uniform = match self.camera_mode {
            CameraMode::FreeCam => self.camera.uniform(aspect),
            CameraMode::ThirdPerson => self.third_person_camera.uniform(aspect),
        };
        let mut hud = ds2_render::pipeline::Hud::default();
        if let Some(a) = &self.scene.player_assets {
            self.menu.reconcile(&a.kit.catalog, &a.kit.character);
            inventory::draw(
                renderer,
                gpu_scene,
                &mut hud,
                &self.vfs,
                a,
                &self.menu,
                self.level_up_ui.as_ref(),
                self.shop_ui.as_ref(),
                &self.player,
                &self.encounter,
                self.blender.guard_frame,
                self.show_hud,
            );
        }
        if let Some(ez) = &self.ez
            && !self.menu.captures()
            && self.shop_ui.is_none()
        {
            inventory::draw_ezstate(
                &mut hud,
                ez,
                self.show_hud,
                ds2_core::equipment::HudLayout::new(w, h),
            );
        }
        if let Some((start, status)) = &self.kit_status
            && start.elapsed() < Duration::from_secs(5)
            && !self.menu.captures()
        {
            hud.text([0.25, 0.96], [0.0011, 0.0021], status, [1., 0.85, 0.5, 1.]);
        }
        gpu_scene.set_hud(renderer, &hud);
        self.encounter.draw(gpu_scene, renderer, &cam_uniform);
        if let Err(err) = gpu_scene.render_surface_frame(renderer, &cam_uniform) {
            warn!(%err, "surface frame render error");
        }
    }
}

impl ApplicationHandler for ViewerApp<'_> {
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
        gpu_scene.set_debug_geometry(
            &renderer,
            &debug_aabbs,
            self.scene.navmesh.iter().flat_map(|n| n.triangles()),
        );
        gpu_scene.set_debug_wireframe_visible(self.collision_debug_enabled);

        if let Err(error) = self.upload_actors(&renderer, &mut gpu_scene) {
            self.fatal_error = Some(error);
            event_loop.exit();
            return;
        }
        info!(
            map_id = %self.scene.map_id,
            gpu_models = gpu_scene.model_count(),
            t_pose = self.t_pose_enabled,
            "viewer initialized (C=camera/cycle, Q/MMB/R3=lock, F/L3=jump, G/L1=block, V/L2=parry, LMB/R1=light or critical, RMB/R2=heavy, T=t-pose, F4=debug HUD (off), F2=colliders+navmesh, WASD+Shift+Space/Ctrl, F10=release/exit)"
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
                self.shifted_mouse = false;
                self.held_buttons = [false; 4];
                self.pad_buttons = [false; 4];
                self.key_block = false;
                self.queued = LocomotionInput::default();
                self.player.reset_buttons();
                self.input = CameraInputState::default();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(new_size.width, new_size.height);
                }
            }
            WindowEvent::MouseWheel { .. } | WindowEvent::MouseInput { .. }
                if self.menu.captures() || self.ez_captures_menu() => {}
            WindowEvent::MouseWheel { delta, .. } => {
                let y = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if y != 0. {
                    self.select(if y > 0. { 1 } else { -1 });
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                MouseButton::Middle if state == ElementState::Pressed => self.select(0),
                MouseButton::Left | MouseButton::Right
                    if self.camera_mode == CameraMode::ThirdPerson =>
                {
                    let down = state == ElementState::Pressed;
                    if button == MouseButton::Left {
                        self.shifted_mouse = down && self.input.sprint;
                        self.held_buttons[0] = down && !self.shifted_mouse;
                    } else {
                        self.held_buttons[1] = down;
                    }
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
                    if developer_key(code) {
                        if pressed && !event.repeat {
                            self.developer_shortcut(code);
                        }
                        return;
                    }
                    if self.menu_key(code, pressed, event.repeat) {
                        return;
                    }
                    match code {
                        KeyCode::KeyR if pressed && !event.repeat => self.request_use_belt_item(),
                        KeyCode::Digit3 if pressed && !event.repeat => self.cycle_belt(),
                        KeyCode::KeyX | KeyCode::Digit1 | KeyCode::Digit2
                            if pressed && !event.repeat =>
                        {
                            self.gear(code, self.input.sprint)
                        }
                        KeyCode::KeyG => {
                            self.key_block = pressed && self.camera_mode == CameraMode::ThirdPerson
                        }
                        KeyCode::KeyV
                            if pressed
                                && !event.repeat
                                && self.camera_mode == CameraMode::ThirdPerson =>
                        {
                            self.held_buttons[3] = true;
                            self.queued.parry_pressed = true
                        }
                        KeyCode::KeyV => self.held_buttons[3] = pressed,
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
                        KeyCode::F4 if pressed && !event.repeat => {
                            self.show_hud = !self.show_hud;
                            encounter::log_load(&self.player, self.encounter.blocking);
                            info!(visible = self.show_hud, "debug HUD");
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
                        KeyCode::KeyQ if self.camera_mode == CameraMode::ThirdPerson => {
                            if pressed && !event.repeat {
                                self.select(0);
                            }
                        }
                        KeyCode::ControlLeft | KeyCode::KeyQ => self.input.down = pressed,
                        KeyCode::ShiftLeft | KeyCode::ShiftRight => self.input.sprint = pressed,
                        KeyCode::KeyC
                            if pressed && !event.repeat && self.encounter.lock.0.is_some() =>
                        {
                            self.select(1)
                        }
                        KeyCode::KeyC if pressed && !event.repeat => {
                            self.player.reset_buttons();
                            self.shifted_mouse = false;
                            self.held_buttons = [false; 4];
                            self.pad_buttons = [false; 4];
                            self.key_block = false;
                            self.queued = LocomotionInput::default();
                            self.right_mouse_held = false;
                            self.camera_mode = match self.camera_mode {
                                CameraMode::FreeCam => CameraMode::ThirdPerson,
                                CameraMode::ThirdPerson => CameraMode::FreeCam,
                            };
                            info!(mode = ?self.camera_mode, "toggled camera mode");
                        }
                        KeyCode::F10 if pressed => {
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
            && !self.menu.captures()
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

#[test]
fn roll_sampling_keeps_committed_clip() {
    use ds2_core::morpheme_runtime::*;
    let mut p =
        PlayerCharacterController::new(Vec3::ZERO, 100., compute_equip_load_state(6, 0., &[], 0.));
    p.action_binding = Some(PlayerActionBinding {
        selection: Selection {
            clip: 81007,
            path: vec![],
            seconds: 2.,
            looping: false,
        },
        mirrored: false,
        transition_seconds: 0.,
        distance: None,
    });
    p.action_clips = std::sync::Arc::new([(81007, "custom".into())].into());
    for weight in [20., 34., 50.] {
        p.equip_load = compute_equip_load_state(6, weight, &[], 0.);
        let roll = ActionState::Roll {
            frame: 3,
            total_frames: 120,
            iframes: 20,
        };
        assert_eq!(
            action_sample(&Default::default(), &p, roll).unwrap().0,
            "custom"
        );
    }
}

#[test]
fn ezstate_captures_keyboard_and_mapped_pad_buttons() {
    let data = MapScripts::default();
    let mut ez = EzStateRuntime::new(&data);
    ez.world.dialogue = Some(Default::default());
    let mut app = ViewerApp::with_gamepad(Default::default(), false, None);
    app.camera_mode = CameraMode::ThirdPerson;
    app.ez = Some(ez);
    app.input.forward = true;
    assert!(!app.menu_key(KeyCode::KeyW, true, false));
    for key in [KeyCode::KeyE, KeyCode::Enter] {
        assert!(app.menu_key(key, true, false));
        assert!(app.ez_input.confirm && app.input.forward);
        app.ez_input.confirm = false;
    }
    let start = app.player.position;
    app.tick(Vec2::Y);
    assert_ne!(
        (app.player.position.x, app.player.position.z),
        (start.x, start.z)
    );
    let world = &mut app.ez.as_mut().unwrap().world;
    world.dialogue = None;
    world.bonfire.resting = true;
    assert!(app.menu_key(KeyCode::KeyW, true, false));
    assert_eq!(app.ez_input.movement, -1);
    assert!(!app.input.forward);
    assert!(app.menu_key(KeyCode::KeyS, true, false));
    app.queued.attack_pressed = true;
    app.queued.dodge_pressed = true;
    assert!(app.menu_key(KeyCode::ArrowDown, true, false));
    assert_eq!(app.ez_input.movement, 1);
    assert!(app.menu_key(KeyCode::Enter, true, false));
    assert!(app.ez_input.confirm);
    assert!(!app.queued.attack_pressed && !app.queued.dodge_pressed);
    app.player =
        PlayerCharacterController::new(start, app.player.max_stamina, app.player.equip_load);
    let before = app.player.position;
    app.player.grounded = false;
    app.encounter.blocking = true;
    app.tick(Vec2::Y);
    assert_ne!(app.player.position.y, before.y);
    assert_eq!(
        (app.player.position.x, app.player.position.z),
        (before.x, before.z)
    );
    assert!(!app.encounter.blocking);
    assert!(app.menu_key(KeyCode::Backspace, true, false));
    app.tick(Vec2::ZERO);
    assert!(!app.ez_captures_menu());
    assert!(!app.menu.captures());
}

#[test]
#[ignore = "requires DS2_GAME_DIR and DS2_REGULATION_AES_KEY"]
fn retail_friendly_gpu_lifecycle() {
    let vfs = VirtualFileSystem::from_env(None).unwrap();
    let scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID).unwrap();
    let mut app = ViewerApp::with_gamepad(scene, false, None);
    let renderer = Renderer::new_headless(true).unwrap();
    app.gpu_scene = Some(
        GpuScene::upload(
            &renderer,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &Default::default(),
            &[],
        )
        .unwrap(),
    );
    app.renderer = Some(renderer);
    assert!(!app.npcs.is_empty());
    let combat_count = app.encounter.enemies.len();
    for active in [true, true, false, true] {
        for npc in &mut app.scene.friendly_npcs {
            npc.default_enabled = active;
        }
        app.sync_and_step_npcs(FIXED_DT_60HZ);
        let gpu = app.gpu_scene.as_ref().unwrap();
        assert!(app.npcs.iter().all(|a| gpu.has_actor(a.actor_id) == active));
        assert_eq!(app.encounter.enemies.len(), combat_count);
    }
}

#[test]
fn shop_captures_pause_and_gameplay_until_cancel() {
    let data = MapScripts::default();
    let mut ez = EzStateRuntime::new(&data);
    ez.world.service = Some(ds2_core::ezstate::ActiveServiceMenu {
        event_id: 9,
        speaker: 7,
        kind: ServiceMenuKind::Shop { npc_event_id: 3 },
        max_distance: None,
    });
    let mut app = ViewerApp::with_gamepad(Default::default(), false, None);
    app.camera_mode = CameraMode::ThirdPerson;
    app.ez = Some(ez);
    app.tick(Vec2::ZERO);
    assert!(app.shop_ui.is_some());
    let start = app.player.position;
    for key in [
        KeyCode::Tab,
        KeyCode::KeyW,
        KeyCode::ArrowRight,
        KeyCode::KeyR,
    ] {
        assert!(app.menu_key(key, true, false));
    }
    assert_eq!(app.shop_ui.as_ref().unwrap().quantity, 2);
    assert!(!app.menu.captures());
    app.tick(Vec2::Y);
    assert_eq!(app.player.position.x, start.x);
    assert_eq!(app.player.position.z, start.z);
    assert!(app.menu_key(KeyCode::Escape, true, false));
    app.tick(Vec2::ZERO);
    assert!(app.shop_ui.is_none() && !app.ez_captures_menu());
}
