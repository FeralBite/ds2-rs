use super::*;
use crate::map_loader::EnemyAssets;
use ds2_core::defense::{self, ContactResult, CriticalKind, ShieldSpec};
use ds2_core::{
    Combatant, DamagePacket, DefenseProfile, HitOutcome,
    ai::{AiState, EnemyAiStateMachine},
    melee::{LockOn, Sweep, SwingHits, Target},
    navmesh::NavMesh,
    physics::OpponentCollider,
};
use glam::Quat;

pub(super) struct Enemy {
    pub id: usize,
    foot: Vec3,
    yaw: f32,
    body: OpponentCollider,
    fighter: Combatant,
    blender: crate::pose::PoseBlender,
    home: Vec3,
    ai: EnemyAiStateMachine,
    last_hit: Option<u64>,
    guard_riposte: bool,
    hand: [Vec3; 2],
    route: Vec<Vec3>,
    replan: u8,
    stalled: u8,
    sidestep: u8,
    stride: f32,
    travel: f32,
    pub palette: Vec<Mat4>,
    chest: Vec3,
}
fn player_fighter() -> Combatant {
    Combatant::new(750, 100., DefenseProfile::default())
}
fn fighter() -> Combatant {
    Combatant::new(
        420,
        100.,
        DefenseProfile {
            max_poise: 40.,
            ..Default::default()
        },
    )
}
impl Enemy {
    pub fn world(&self) -> Mat4 {
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(self.yaw + std::f32::consts::PI),
            self.foot,
        )
    }
    fn steer(
        &mut self,
        world: &mut CollisionWorld,
        nav: Option<&NavMesh>,
        player: Vec3,
        tuning: &ds2_core::LocomotionTuning,
    ) {
        let target = if self.ai.state == AiState::Leash {
            self.home
        } else {
            player
        };
        self.travel = 0.;
        use AiState::*;
        let moving = matches!(self.ai.state, Chase | Leash);
        if !moving {
            self.replan = 0;
            self.stalled = 0;
            self.sidestep = 0;
            self.stride = 0.;
        }
        if !moving && !matches!(self.ai.state, CombatSpacing | Windup) {
            return;
        }
        let mut goal = target;
        if moving {
            if self.replan == 0 {
                self.route = nav
                    .and_then(|n| n.path(self.foot, target))
                    .unwrap_or_else(|| vec![target]);
                self.route.reverse();
                self.replan = 12;
            }
            self.replan -= 1;
            while self.route.len() > 1
                && self.route.last().is_some_and(|&point| {
                    let offset = point - self.foot;
                    // Allow for capsule clearance above the nav surface. Keep
                    // aiming at an uphill portal until nearly aligned in XZ.
                    let radius = if offset.y > tuning.autostep_max_height {
                        0.03
                    } else {
                        0.12
                    };
                    horizontal(offset).length() < radius
                })
            {
                self.route.pop();
            }
            let Some(&waypoint) = self.route.last() else {
                return;
            };
            // The last point is projected onto the navmesh. On a slope it
            // may be downhill of the actual target.
            if self.route.len() > 1 || horizontal(waypoint - self.foot).length() > 0.12 {
                goal = waypoint;
            }
        }
        let d = horizontal(goal - self.foot);
        let angle = d.x.atan2(d.z) - self.yaw;
        self.yaw += angle.sin().atan2(angle.cos()).clamp(-0.10, 0.10);
        if moving && angle.cos() > 0.3 {
            let step = self.ai.speed() * FIXED_DT_60HZ;
            let delta = if self.sidestep > 0 {
                self.sidestep -= 1;
                Vec3::Y.cross(d.normalize_or_zero()) * step
            } else {
                d.clamp_length_max(step)
            };
            let before = self.foot;
            self.foot = world.move_opponent_with_tuning(
                self.body,
                before,
                delta,
                player,
                self.ai.spec.separation_radius,
                tuning,
            );
            self.travel = self.foot.distance(before);
            if delta.length() > 0.002 && self.travel < 0.002 {
                self.stalled += 1;
                if self.stalled == 24 {
                    self.stalled = 0;
                    self.replan = 0;
                    self.sidestep = 18;
                }
            } else {
                self.stalled = 0;
            }
        }
    }
    fn pose(&mut self, assets: &EnemyAssets) {
        use AiState::*;
        let seconds = self.ai.frame as f32 * FIXED_DT_60HZ;
        let (clip, time, kind) = match self.ai.state {
            Dead => (&assets.death, seconds, PoseKind::Action),
            Parried if self.ai.frame < 100 => (&assets.parried, seconds, PoseKind::Reaction),
            Parried => (
                &assets.stunned,
                seconds - 100. * FIXED_DT_60HZ,
                PoseKind::Loop,
            ),
            GuardBroken => (&assets.stagger, seconds.min(0.35), PoseKind::Reaction),
            Victim(kind) => {
                let clip = match kind {
                    CriticalKind::Backstab => &assets.backstab,
                    CriticalKind::Riposte if self.guard_riposte => &assets.guard_riposte,
                    CriticalKind::Riposte => &assets.riposte,
                };
                (
                    clip,
                    self.ai.frame as f32 * clip.duration / kind.spec().duration as f32,
                    PoseKind::Action,
                )
            }
            Staggered => (
                &assets.stagger,
                seconds.min(assets.stagger.duration),
                PoseKind::Reaction,
            ),
            Chase | Leash if self.travel > 0.002 => {
                let clip = if self.ai.running {
                    &assets.run
                } else {
                    &assets.walk
                };
                // Preserve cycle phase across gaits and advance only by ground travel.
                let cycle = horizontal(
                    clip.sample_root_motion(clip.duration) - clip.sample_root_motion(0.),
                )
                .length();
                self.stride = (self.stride + self.travel / cycle.max(0.001)).fract();
                (clip, self.stride * clip.duration, PoseKind::Loop)
            }
            Windup | Attack | Recover => (
                &assets.attack,
                self.ai.attack_frame() as f32 * FIXED_DT_60HZ,
                PoseKind::Attack,
            ),
            _ => (&assets.idle, seconds, PoseKind::Loop),
        };
        let world = self.world();
        let pose = assets.sample(clip, time, kind == PoseKind::Loop);
        let current = self
            .blender
            .update(Some(&clip.name), kind, time, FIXED_DT_60HZ, pose);
        let (palette, chest) = assets.skin_pose(current);
        let hand = world.transform_point3(assets.hand(current));
        // A short melee segment extends from the posed fist along the swing radius.
        let reach = horizontal(hand - world.transform_point3(chest)).normalize_or_zero();
        self.hand = [hand, hand + reach * 0.86];
        self.palette = palette;
        self.chest = self.world().transform_point3(chest);
    }
    fn hurt(&self) -> [Vec3; 2] {
        [self.foot + Vec3::Y * 0.4, self.chest + Vec3::Y * 0.17]
    }
    fn target(&self) -> Target {
        Target {
            id: self.id,
            chest: self.chest,
            alive: self.fighter.hp > 0,
        }
    }
}
const HURT_RADIUS: f32 = 0.38;
const BLADE_RADIUS: f32 = 0.065;

fn horizontal(mut v: Vec3) -> Vec3 {
    v.y = 0.;
    v
}
fn player_hurt(foot: Vec3) -> [Vec3; 2] {
    [foot + Vec3::Y * 0.36, foot + Vec3::Y * 1.42]
}
pub(super) struct Encounter {
    pub player: Combatant,
    pub shield: ShieldSpec,
    pub blocking: bool,
    pub guard_riposte: bool,
    paired: Option<usize>,
    pub death_ticks: u32,
    pub enemies: Vec<Enemy>,
    pub lock: LockOn,
    hits: SwingHits,
    pub hitstop: u8,
    blade: Option<[Vec3; 2]>,
    active: Option<Sweep>,
}

impl Default for Encounter {
    fn default() -> Self {
        Self {
            player: player_fighter(),
            shield: Default::default(),
            blocking: false,
            guard_riposte: false,
            paired: None,
            death_ticks: 0,
            enemies: vec![],
            lock: Default::default(),
            hits: Default::default(),
            hitstop: 0,
            blade: None,
            active: None,
        }
    }
}

fn blade_points(weapon: &ds2_formats::Flver2) -> Option<[Vec3; 2]> {
    let bind = weapon.compute_bind_pose_matrices();
    let point = |id| {
        weapon
            .socket_world_matrix(id, &bind)
            .map(|m| m.w_axis.truncate())
    };
    if let (Some(a), Some(b)) = (point(160), point(161))
        && a.is_finite()
        && b.is_finite()
        && a.distance(b) > 0.001
    {
        return Some([a, b]);
    }
    let min = weapon.header.bounding_min;
    let max = weapon.header.bounding_max;
    let size = max - min;
    if !size.is_finite() || size.min_element() < 0. || size.max_element() <= 0. {
        return None;
    }
    // The grip sits near the model origin. Extend down the longer side.
    let axis = size.max_position();
    let mut base = (min + max) * 0.5;
    base[axis] = 0f32.clamp(min[axis], max[axis]);
    let mut tip = base;
    tip[axis] = if min[axis].abs() > max[axis].abs() {
        min[axis]
    } else {
        max[axis]
    };
    Some([base, tip])
}

impl Encounter {
    pub fn spawn(scene: &LoadedMapScene, world: &mut CollisionWorld) -> Self {
        let mut result = Self::default();
        let Some(assets) = &scene.enemy_assets else {
            return result;
        };
        result.blade = scene
            .player_assets
            .as_ref()
            .and_then(|a| a.right_weapon.as_ref())
            .and_then(|(_, w)| blade_points(w));
        for (index, origin) in [Vec3::new(-12., 8., -20.), Vec3::new(-8., 8., -19.)]
            .into_iter()
            .enumerate()
        {
            let Some((distance, _)) = world
                .cast_ray_normal(origin, Vec3::NEG_Y, 6.)
                .filter(|(_, normal)| normal.y > 0.9)
            else {
                warn!(?origin, "no walkable skeleton spawn");
                continue;
            };
            let foot = origin - Vec3::Y * distance;
            let mut enemy = Enemy {
                id: index + 1,
                foot,
                yaw: std::f32::consts::PI,
                body: world.add_opponent(foot),
                fighter: fighter(),
                blender: Default::default(),
                home: foot,
                ai: Default::default(),
                last_hit: None,
                guard_riposte: false,
                hand: [foot; 2],
                route: vec![],
                replan: 0,
                stalled: 0,
                sidestep: 0,
                stride: 0.,
                travel: 0.,
                palette: vec![],
                chest: foot,
            };
            enemy.pose(assets);
            result.enemies.push(enemy);
        }
        world.step();
        result
    }
    pub fn reset(&mut self, world: &mut CollisionWorld, assets: &EnemyAssets) {
        for e in &mut self.enemies {
            e.fighter = fighter();
            e.ai = EnemyAiStateMachine {
                spec: e.ai.spec,
                ..Default::default()
            };
            e.last_hit = None;
            e.guard_riposte = false;
            e.foot = e.home;
            e.yaw = std::f32::consts::PI;
            e.replan = 0;
            e.route.clear();
            e.stalled = 0;
            e.sidestep = 0;
            e.stride = 0.;
            e.travel = 0.;
            world.place_opponent(e.body, e.home);
            e.blender = Default::default();
            e.pose(assets);
            world.set_opponent_alive(e.body, true);
        }
        self.player = player_fighter();
        self.paired = None;
        self.blocking = false;
        self.guard_riposte = false;
        self.death_ticks = 0;
        self.lock = Default::default();
        self.hits = Default::default();
        self.active = None;
        self.hitstop = 0;
    }
    fn targets(&self) -> Vec<Target> {
        self.enemies.iter().map(Enemy::target).collect()
    }
    pub fn select(&mut self, player: Vec3, camera: &ThirdPersonCamera, direction: i8) {
        let (eye, forward) = camera.view_ray();
        self.lock
            .select(player, eye, forward, &self.targets(), direction);
    }
    pub fn locked(&self) -> Option<Vec3> {
        self.enemies
            .iter()
            .find(|e| Some(e.id) == self.lock.0)
            .map(|e| e.chest)
    }
    pub fn prepare(&mut self, player: &mut PlayerCharacterController, input: &mut LocomotionInput) {
        let state = player.state_machine.state();
        let foot = player.foot_position();
        let eligible = |e: &Enemy, kind: CriticalKind| {
            e.fighter.hp > 0
                && kind
                    .spec()
                    .eligible(e.ai.state, foot - e.foot, e.yaw, player.facing_yaw)
        };
        if !matches!(
            state,
            ActionState::Grab { .. } | ActionState::Critical { .. }
        ) {
            self.paired = None;
        }
        if player.grounded && defense::free(state) {
            if input.parry_pressed
                && !player.exhausted
                && self
                    .shield
                    .parry(&mut player.state_machine, &mut player.stamina)
            {
                player.start_regen_delay();
                input.attack_pressed = false;
            } else if input.attack_pressed && !input.heavy_attack_pressed && !input.dodge_pressed {
                for kind in [CriticalKind::Riposte, CriticalKind::Backstab] {
                    let candidate = self
                        .enemies
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| {
                            self.lock.0.is_none_or(|id| id == e.id) && eligible(e, kind)
                        })
                        .min_by(|(_, a), (_, b)| {
                            a.foot
                                .distance_squared(foot)
                                .total_cmp(&b.foot.distance_squared(foot))
                        });
                    if let Some((i, e)) = candidate {
                        self.paired = Some(i);
                        input.attack_pressed = false;
                        self.guard_riposte = e.ai.state == AiState::GuardBroken;
                        let enemy = &mut self.enemies[i];
                        kind.spec().try_start(
                            &mut player.state_machine,
                            &mut enemy.ai,
                            foot - enemy.foot,
                            enemy.yaw,
                            player.facing_yaw,
                        );
                        if kind == CriticalKind::Riposte {
                            enemy.guard_riposte = self.guard_riposte;
                            enemy.fighter.fsm = Default::default();
                        }
                        break;
                    }
                }
            }
        }
        if let Some(i) = self.paired {
            let e = &mut self.enemies[i];
            if let ActionState::Grab { frame, confirm } = state
                && frame >= confirm
            {
                if CriticalKind::Backstab.spec().try_start(
                    &mut player.state_machine,
                    &mut e.ai,
                    foot - e.foot,
                    e.yaw,
                    player.facing_yaw,
                ) {
                    e.fighter.fsm = Default::default();
                } else {
                    self.paired = None;
                }
            }
            if let ActionState::Critical { kind, .. } = player.state_machine.state() {
                let yaw = e.yaw
                    + if kind == CriticalKind::Riposte {
                        std::f32::consts::PI
                    } else {
                        0.
                    };
                input.camera_yaw = yaw;
                input.critical_position = Some(e.foot - Vec3::new(yaw.sin(), 0., yaw.cos()) * 0.86);
            }
        }
        self.blocking = input.block && player.grounded;
    }

    pub fn tick(
        &mut self,
        world: &mut CollisionWorld,
        assets: &EnemyAssets,
        player: &mut PlayerCharacterController,
        previous_foot: Vec3,
        nav: Option<&NavMesh>,
        weapon: Option<[Mat4; 2]>,
    ) {
        self.active = weapon.zip(self.blade).map(|([a, b], points)| Sweep {
            start: points.map(|p| a.transform_point3(p)),
            end: points.map(|p| b.transform_point3(p)),
            radius: BLADE_RADIUS,
        });
        self.player.tick_frame();
        self.player.fsm = ds2_core::CharacterStateMachine::for_playback(player.playback_state);
        self.player.stamina = player.stamina;
        let foot = player.foot_position();
        let hurt = Sweep {
            start: player_hurt(previous_foot),
            end: player_hurt(foot),
            radius: 0.35,
        };
        let mut contacts = Vec::new();
        for (index, e) in self.enemies.iter_mut().enumerate() {
            let start = e.hurt();
            e.fighter.tick_frame();
            if self.paired == Some(index)
                && let ActionState::Critical {
                    kind,
                    frame,
                    duration,
                    ..
                } = player.playback_state
                && e.fighter.hp > 0
            {
                e.ai.frame = frame;
                e.pose(assets);
                if let Some(hit) = kind.spec().strike(
                    frame,
                    &mut e.fighter,
                    DamagePacket::simple_physical(100., 0.),
                ) {
                    info!(?kind, ?hit, hp = e.fighter.hp, "critical hit");
                    self.hitstop = 4;
                    if e.fighter.hp == 0 {
                        world.set_opponent_alive(e.body, false);
                        e.ai.interrupt(true);
                    }
                }
                if frame + 1 >= duration && e.fighter.hp > 0 {
                    e.ai.state = AiState::Chase;
                    e.ai.frame = 0;
                }
                continue;
            }
            let dir = horizontal(foot - e.foot);
            let facing = Vec3::new(e.yaw.sin(), 0., e.yaw.cos()).dot(dir.normalize_or_zero());
            let was = e.ai.state;
            e.ai.tick_with_height(
                e.fighter.fsm.state(),
                foot.distance(e.foot),
                facing,
                horizontal(e.home - e.foot).length(),
                foot.y - e.foot.y,
            );
            if e.ai.state != was {
                e.replan = 0;
                if e.ai.state == AiState::Windup {
                    let spec = e.ai.spec;
                    let _ = e.fighter.fsm.transition(ActionState::Attack {
                        frame: 0,
                        startup: spec.startup,
                        active: spec.active,
                        recovery: spec.recovery,
                    });
                } else if e.ai.state == AiState::Leash {
                    e.fighter.fsm = Default::default();
                }
            }
            e.steer(world, nav, foot, &player.tuning);
            let hand = e.hand;
            e.pose(assets);
            if e.ai.state == AiState::Attack
                && let Some(hit) = (Sweep {
                    start: hand,
                    end: e.hand,
                    radius: 0.15,
                })
                .contact(hurt)
            {
                contacts.push((index, hit, true));
            }
            if e.fighter.hp > 0
                && let Some(blade) = self.active
                && let Some(hit) = blade.contact(Sweep {
                    start,
                    end: e.hurt(),
                    radius: HURT_RADIUS,
                })
            {
                contacts.push((index, hit, false));
            }
        }
        world.step();
        contacts.sort_by(|a, b| a.1.time.total_cmp(&b.1.time).then(a.2.cmp(&b.2)));
        for (index, hit, incoming) in contacts {
            let e = &mut self.enemies[index];
            if incoming {
                let spec = e.ai.spec;
                let packet = DamagePacket::simple_physical(spec.damage, spec.poise_damage);
                if e.last_hit == Some(e.ai.swing) || e.ai.state != AiState::Attack {
                    continue;
                }
                let facing = Vec3::new(player.facing_yaw.sin(), 0., player.facing_yaw.cos())
                    .dot(horizontal(e.foot - foot).normalize_or_zero());
                let result = self.shield.intercept(
                    &mut self.player,
                    &mut e.ai,
                    self.blocking,
                    facing,
                    packet,
                    spec.stamina_damage,
                );
                match result {
                    ContactResult::Normal(
                        HitOutcome::EvadedByIframes | HitOutcome::AlreadyDead,
                    ) => continue,
                    ContactResult::Normal(HitOutcome::Hit {
                        hp_damage,
                        poise_broken,
                    }) => {
                        if poise_broken || self.player.hp == 0 {
                            player.state_machine = self.player.fsm;
                        }
                        println!(
                            "c1000#{} -> player damage={} hp={} poise={:.1}",
                            e.id, hp_damage, self.player.hp, self.player.poise
                        );
                    }
                    ContactResult::Parried => {
                        e.fighter.fsm = Default::default();
                        info!("PARRIED!");
                    }
                    ContactResult::Blocked(_) | ContactResult::GuardBroken(_) => {
                        player.stamina = self.player.stamina;
                        player.start_regen_delay();
                        player.state_machine = self.player.fsm;
                        info!(?result, stamina = player.stamina, "shield contact");
                    }
                }
                e.last_hit = Some(e.ai.swing);
                self.hitstop = 3;
                continue;
            }
            let mut packet =
                DamagePacket::simple_physical(100., if player.heavy_attack { 45. } else { 23. });
            packet.motion_multiplier = if player.heavy_attack { 1.55 } else { 1. };
            packet.sweet_spot = hit.zone();
            if let Some(HitOutcome::Hit {
                hp_damage,
                poise_broken,
            }) = self
                .hits
                .strike(player.attack_instance_id, e.id, &mut e.fighter, &packet)
            {
                let dead = e.fighter.hp == 0;
                // Avoid stacking a long impact hold on the incoming stagger fade.
                self.hitstop = self.hitstop.max(if poise_broken && !dead { 1 } else { 3 });
                if dead {
                    world.set_opponent_alive(e.body, false);
                }
                if dead || poise_broken {
                    // Hold the already sampled impact pose through hitstop. Start the
                    // transition only on the next unfrozen simulation tick.
                    e.ai.interrupt(dead);
                }
                println!(
                    "{:?} -> c1000#{} damage={} {:?} hp={} poise={:.1} stagger={} death={}",
                    player.attack_kind,
                    e.id,
                    hp_damage,
                    packet.sweet_spot,
                    e.fighter.hp,
                    e.fighter.poise,
                    poise_broken,
                    dead
                );
            }
        }
        self.lock.retain(player.position, &self.targets());
    }
    pub fn draw(
        &self,
        scene: &mut GpuScene,
        renderer: &Renderer,
        camera: &ds2_render::CameraUniform,
    ) {
        let mut shapes = Vec::new();
        for e in &self.enemies {
            scene.update_actor(e.id, renderer, e.world(), &[&e.palette], &[]);
            if e.fighter.hp > 0 {
                if e.ai.state == AiState::Attack {
                    shapes.push((e.hand, 0.15, [1., 0.5, 0., 1.]));
                }
                shapes.push((e.hurt(), HURT_RADIUS, [1., 0.16, 0.12, 1.]));
            }
        }
        if let Some(blade) = self.active {
            for segment in [blade.start, blade.end] {
                shapes.push((segment, blade.radius, [0., 1., 1., 1.]));
            }
        }
        scene.combat_overlay(renderer, camera, self.locked(), &shapes);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn retail_majula_melee() -> anyhow::Result<()> {
    let mut vfs = ds2_vfs::VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env()?)?;
    let scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID)?;
    let enemy = scene.enemy_assets.as_ref().unwrap();
    let spec = ds2_core::ai::AiBehaviorSpec::default();
    for (clip, speed) in [(&enemy.walk, spec.walk_speed), (&enemy.run, spec.run_speed)] {
        let travel =
            horizontal(clip.sample_root_motion(clip.duration) - clip.sample_root_motion(0.));
        assert!((travel.length() / clip.duration - speed).abs() < 1e-5);
    }
    let nav = scene.navmesh.as_ref().unwrap();
    assert_eq!(nav.triangles().count(), 3888);
    let player = scene.player_assets.as_ref().unwrap();
    assert!(
        player.clips_by_id[&695]
            .to_ascii_lowercase()
            .contains("dmgstagger")
    );
    assert!(
        player.clips_by_id[&705]
            .to_ascii_lowercase()
            .contains("dienormalslash_f")
    );
    for id in [64, 60, 66, 62, 55, 58, 57, 54] {
        assert!(
            player.clips_by_id[&id]
                .to_ascii_lowercase()
                .contains("sidewalk")
        );
    }
    let (_, weapon) = player.right_weapon.as_ref().unwrap();
    let [base, tip] = blade_points(weapon).unwrap();
    assert!((base.y + 0.073956).abs() < 1e-4 && (tip.y + 0.38211).abs() < 1e-4);
    let mut fallback = weapon.clone();
    fallback.dummies.clear();
    assert_eq!(
        blade_points(&fallback).unwrap()[1].y,
        weapon.header.bounding_min.y
    );
    let mut app = ViewerApp::new(scene, false);
    assert_eq!(app.encounter.enemies.len(), 2);
    app.camera_mode = CameraMode::ThirdPerson;
    for e in &app.encounter.enemies {
        let route = app
            .scene
            .navmesh
            .as_ref()
            .unwrap()
            .path(e.home, app.player.foot_position())
            .unwrap();
        assert!(!route.is_empty());
    }
    let mut ran = false;
    let mut walked = false;
    for _ in 0..280 {
        app.tick(Vec2::ZERO);
        for e in &app.encounter.enemies {
            if e.travel > 0.002 {
                ran |= e.ai.running;
                walked |= !e.ai.running;
            }
        }
        if app.encounter.player.hp < 750 {
            break;
        }
    }
    assert!(ran && walked);
    assert!(app.encounter.player.hp < 750);
    app.respawn();
    for _ in 0..30 {
        app.tick(Vec2::ZERO);
    }
    app.third_person_camera.update_from_player(
        app.player.foot_position(),
        &app.collision_world,
        (0., 0.),
        Vec2::ZERO,
        FIXED_DT_60HZ,
    );
    app.select(0);
    let target = app.encounter.lock.0.unwrap();
    app.select(1);
    assert_ne!(app.encounter.lock.0, Some(target));
    app.select(-1);
    assert_eq!(app.encounter.lock.0, Some(target));
    let renderer = Renderer::new_headless(true)?;
    let mut gpu = GpuScene::upload(
        &renderer,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        &Default::default(),
        &[],
    )?;
    app.upload_actors(&renderer, &mut gpu)?;
    gpu.set_debug_geometry(
        &renderer,
        &[],
        app.scene.navmesh.as_ref().unwrap().triangles(),
    );
    gpu.set_debug_wireframe_visible(true);
    let camera = app.third_person_camera.uniform(16. / 9.);
    app.encounter.draw(&mut gpu, &renderer, &camera);
    crate::render_headless_frame(&renderer, &gpu, &camera, 640, 360);
    renderer
        .device()
        .poll(wgpu::PollType::wait_indefinitely())?;
    for _ in 0..105 {
        app.tick(Vec2::Y);
    }
    let i = target - 1;
    let enemy = &app.encounter.enemies[i];
    println!(
        "foot {:?} chest {:?} player {:?}",
        enemy.foot,
        enemy.chest,
        app.player.foot_position()
    );
    assert!(app.player.foot_position().distance(enemy.foot) < 0.95);
    let mut stagger = false;
    for tick in 0..360 {
        app.queued.attack_pressed = tick % 12 == 0;
        app.tick(Vec2::ZERO);
        let e = &app.encounter.enemies[i];
        if !stagger && matches!(e.fighter.fsm.state(), ActionState::Stagger { .. }) {
            stagger = true;
            let palette = e.palette.clone();
            assert!(app.encounter.hitstop > 0);
            while app.encounter.hitstop > 0 {
                app.tick(Vec2::ZERO);
                assert_eq!(app.encounter.enemies[i].palette, palette);
            }
            app.tick(Vec2::ZERO);
            assert_ne!(app.encounter.enemies[i].palette, palette);
        }
        let e = &app.encounter.enemies[i];
        if e.fighter.hp == 0 {
            break;
        }
    }
    assert!(stagger);
    assert_eq!(app.encounter.enemies[i].fighter.hp, 0);
    assert_eq!(app.encounter.lock.0, None);
    for _ in 0..330 {
        app.tick(Vec2::ZERO);
    }
    let e = &app.encounter.enemies[i];
    println!("dead chest {:?}", e.chest);
    assert!(e.chest.y - e.foot.y < 0.7);
    for _ in 0..600 {
        if app.encounter.player.hp == 0 {
            break;
        }
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.player.hp, 0);
    for _ in 0..160 {
        app.tick(Vec2::Y);
        if app.encounter.player.hp > 0 {
            break;
        }
    }
    assert_eq!(app.encounter.player.hp, 750);
    assert_eq!(app.player.position, MAJULA_PLAYER_SPAWN);
    assert_eq!(app.player.stamina, app.player.max_stamina);
    for e in &mut app.encounter.enemies {
        assert_eq!(e.fighter.hp, 420);
        assert_eq!(e.foot, e.home);
        // Isolate the original queued heavy combo from incoming staggers.
        e.ai.spec.aggro = 0.;
    }
    for _ in 0..30 {
        app.tick(Vec2::ZERO);
    }
    app.third_person_camera.update_from_player(
        app.player.foot_position(),
        &app.collision_world,
        (0., 0.),
        Vec2::ZERO,
        FIXED_DT_60HZ,
    );
    app.select(0);
    let i = app.encounter.lock.0.unwrap() - 1;
    for _ in 0..105 {
        app.tick(Vec2::Y);
    }
    for tick in 0..82 {
        app.queued.heavy_attack_pressed = matches!(tick, 0 | 35);
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.player.attack_kind, ds2_core::AttackKind::Heavy(1));
    assert!(app.encounter.enemies[i].fighter.hp < 220);
    Ok(())
}

#[test]
fn roll_window_stagger_and_death_reset() {
    let mut app = ViewerApp::with_gamepad(Default::default(), false, None);
    let mut hits = SwingHits::default();
    let packet = DamagePacket::simple_physical(120., 45.);
    let target = &mut app.encounter.player;
    target.fsm = ds2_core::CharacterStateMachine::for_playback(ActionState::Roll {
        frame: 9,
        total_frames: 30,
        iframes: 10,
    });
    assert_eq!(
        hits.strike(1, 0, target, &packet),
        Some(HitOutcome::EvadedByIframes)
    );
    target.tick_frame();
    assert!(matches!(
        hits.strike(1, 0, target, &packet),
        Some(HitOutcome::Hit {
            poise_broken: true,
            ..
        })
    ));
    assert_eq!(target.poise, target.defense.max_poise);
    target.tick_frame();
    assert_eq!(hits.strike(1, 0, target, &packet), None);
    assert_eq!(
        target.fsm.state(),
        ActionState::Stagger {
            remaining_frames: 23
        }
    );
    hits.strike(2, 0, target, &DamagePacket::simple_physical(1000., 45.));
    assert_eq!(target.fsm.state(), ActionState::Dead);
    app.player.position = Vec3::ZERO;
    app.player.stamina = 0.;
    app.encounter.hitstop = 3;
    for _ in 0..153 {
        app.queued.attack_pressed = true;
        app.tick(Vec2::Y);
        assert_eq!(app.player.position, Vec3::ZERO);
    }
    assert_eq!(app.encounter.death_ticks, 150);
    app.tick(Vec2::Y);
    assert_eq!(app.encounter.player, player_fighter());
    assert_eq!(app.player.position, MAJULA_PLAYER_SPAWN);
    assert_eq!(app.player.stamina, app.player.max_stamina);
    assert_eq!(app.player.state_machine.state(), ActionState::Idle);
}

#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn retail_majula_rock_approach() -> anyhow::Result<()> {
    let mut vfs = ds2_vfs::VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env()?)?;
    let scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID)?;
    let nav = scene.navmesh.as_ref().unwrap();
    let mut world = scene.build_collision_world();
    let mut encounter = Encounter::spawn(&scene, &mut world);
    let enemy = &mut encounter.enemies[0];
    // Eastern skirt of m0100 at (-23.13, 6.64, -9.87).
    let origin = Vec3::new(-20.3, 8., -10.3);
    enemy.foot = origin - Vec3::Y * world.cast_ray_normal(origin, -Vec3::Y, 4.).unwrap().0;
    let summit = Vec3::new(-23.49, 8.09, -9.68);
    let start = enemy.foot;
    let mut player = PlayerCharacterController::new(
        start + Vec3::Y,
        100.,
        compute_equip_load_state(12, 22., &[], 0.),
    );
    for _ in 0..30 {
        player.step_frame(&world, &LocomotionInput::default());
    }
    for _ in 0..180 {
        let delta = summit - player.foot_position();
        if horizontal(delta).length() < 0.15 {
            break;
        }
        player.step_frame(
            &world,
            &LocomotionInput {
                move_stick: Vec2::Y,
                camera_yaw: delta.x.atan2(delta.z),
                ..Default::default()
            },
        );
    }
    let target = player.foot_position();
    assert!(target.distance(summit) < 0.35, "{start:?} -> {target:?}");
    enemy.yaw = -std::f32::consts::FRAC_PI_2;
    world.place_opponent(enemy.body, enemy.foot);
    world.step();
    let route = nav.path(start, target).unwrap();
    assert!(!route.is_empty());
    for _ in 0..240 {
        enemy.ai.tick_with_height(
            ds2_core::ActionState::Idle,
            enemy.foot.distance(target),
            1.,
            0.,
            target.y - enemy.foot.y,
        );
        if enemy.ai.state == AiState::CombatSpacing {
            break;
        }
        enemy.steer(&mut world, Some(nav), target, &player.tuning);
        assert_eq!(enemy.sidestep, 0, "{start:?} {:?} {route:?}", enemy.foot);
    }
    assert!(
        enemy.foot.y > start.y + 0.9 && enemy.ai.state == AiState::CombatSpacing,
        "{start:?} {:?} {route:?}",
        enemy.foot
    );
    Ok(())
}

#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn retail_defense_and_criticals() -> anyhow::Result<()> {
    let mut vfs = ds2_vfs::VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env()?)?;
    let scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID)?;
    let assets = scene.player_assets.as_ref().unwrap();
    let (name, shield) = assets.shield.as_ref().unwrap();
    assert!(name.to_lowercase().ends_with("sd_1010_m.flv"));
    assert!(!shield.meshes.is_empty());
    assert!(assets.textures.contains_key("sd_1010_m_d"));
    for id in [973, 977, 658, 506, 459, 468, 513] {
        let mut pose = assets.sample_pose(Some(&assets.clips_by_id[&id]), 0.3, false);
        if id == 506 {
            assets.mirror_parry(&mut pose);
        }
        let (bones, _, _) = assets.skin_pose(&pose);
        assert!(
            assets
                .skeleton
                .socket_world_matrix(21, &bones)
                .unwrap()
                .is_finite()
        );
    }
    let mut app = ViewerApp::with_gamepad(scene, false, None);
    for e in &mut app.encounter.enemies {
        e.ai.spec.aggro = 0.;
    }
    for _ in 0..40 {
        app.tick(Vec2::ZERO);
    }
    let foot = app.player.foot_position();
    let e = &mut app.encounter.enemies[0];
    e.foot = foot + Vec3::Z * 1.25;
    e.yaw = std::f32::consts::PI;
    e.ai.state = AiState::CombatSpacing;
    app.collision_world.place_opponent(e.body, e.foot);
    app.player.facing_yaw = 0.;
    app.key_block = true;
    for _ in 0..80 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.player.hp, 730);
    assert_eq!(app.player.stamina, app.player.max_stamina - 35.);
    app.key_block = false;
    for _ in 0..300 {
        let e = &app.encounter.enemies[0];
        if e.ai.state == AiState::Parried && defense::free(app.player.state_machine.state()) {
            break;
        }
        app.queued.parry_pressed = e.ai.state == AiState::Windup && e.ai.frame == 42;
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Parried);
    assert_eq!(app.encounter.player.hp, 730);
    app.queued.attack_pressed = true;
    for _ in 0..115 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].fighter.hp, 151);
    assert!(app.player.state_machine.is_invulnerable());
    app.respawn();
    assert!(app.encounter.paired.is_none());
    assert!(
        app.encounter
            .enemies
            .iter()
            .all(|e| e.ai.state == AiState::Idle)
    );
    for _ in 0..40 {
        app.tick(Vec2::ZERO);
    }
    let foot = app.player.foot_position();
    let e = &mut app.encounter.enemies[0];
    e.foot = foot + Vec3::Z;
    e.yaw = 0.;
    e.fighter.hp = 200;
    app.collision_world.place_opponent(e.body, e.foot);
    app.player.facing_yaw = 0.;
    app.queued.attack_pressed = true;
    for _ in 0..9 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Idle);
    assert!(!app.player.state_machine.is_invulnerable());
    for _ in 0..60 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Dead);
    assert_eq!(app.encounter.enemies[0].fighter.hp, 0);
    Ok(())
}
