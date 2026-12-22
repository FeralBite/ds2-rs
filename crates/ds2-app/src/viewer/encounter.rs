use super::*;
use crate::map_loader::EnemyAssets;
use ds2_core::{
    Combatant, DamagePacket, DefenseProfile, HitOutcome,
    melee::{LockOn, Sweep, SwingHits, Target},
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
    age: u32,
    pub palette: Vec<Mat4>,
    chest: Vec3,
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
    fn pose(&mut self, assets: &EnemyAssets, player: Vec3) {
        let dir = player - self.foot;
        let seconds = self.age as f32 * FIXED_DT_60HZ;
        let (clip, time, kind) = match self.fighter.fsm.state() {
            ActionState::Dead => (&assets.death, seconds, PoseKind::Action),
            ActionState::Stagger { remaining_frames } => (
                &assets.stagger,
                (24 - remaining_frames) as f32 * FIXED_DT_60HZ,
                PoseKind::Action,
            ),
            _ => {
                if dir.length() < 12. {
                    self.yaw = dir.x.atan2(dir.z);
                }
                (&assets.idle, seconds, PoseKind::Loop)
            }
        };
        let pose = assets.sample(clip, time, kind == PoseKind::Loop);
        let current = self
            .blender
            .update(Some(&clip.name), kind, time, FIXED_DT_60HZ, pose);
        let (palette, chest) = assets.skin_pose(current);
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

#[derive(Default)]
pub(super) struct Encounter {
    pub enemies: Vec<Enemy>,
    pub lock: LockOn,
    hits: SwingHits,
    pub hitstop: u8,
    blade: Option<[Vec3; 2]>,
    active: Option<Sweep>,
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
                age: 0,
                palette: vec![],
                chest: foot,
            };
            enemy.pose(assets, MAJULA_PLAYER_SPAWN);
            result.enemies.push(enemy);
        }
        world.step();
        result
    }
    pub fn reset(&mut self, world: &mut CollisionWorld, assets: &EnemyAssets) {
        for e in &mut self.enemies {
            e.fighter = fighter();
            e.age = 0;
            e.blender = Default::default();
            e.pose(assets, MAJULA_PLAYER_SPAWN);
            world.set_opponent_alive(e.body, true);
        }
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
    pub fn tick(
        &mut self,
        world: &mut CollisionWorld,
        assets: &EnemyAssets,
        player: &PlayerCharacterController,
        weapon: Option<[Mat4; 2]>,
    ) {
        self.active = weapon.zip(self.blade).map(|([a, b], points)| Sweep {
            start: points.map(|p| a.transform_point3(p)),
            end: points.map(|p| b.transform_point3(p)),
            radius: BLADE_RADIUS,
        });
        let mut contacts = Vec::new();
        for (index, e) in self.enemies.iter_mut().enumerate() {
            let start = e.hurt();
            e.fighter.tick_frame();
            e.age = e.age.saturating_add(1);
            e.pose(assets, player.foot_position());
            if e.fighter.hp > 0
                && let Some(blade) = self.active
                && let Some(hit) = blade.contact(Sweep {
                    start,
                    end: e.hurt(),
                    radius: HURT_RADIUS,
                })
            {
                contacts.push((index, hit));
            }
        }
        contacts.sort_by(|a, b| a.1.time.total_cmp(&b.1.time));
        for (index, hit) in contacts {
            let e = &mut self.enemies[index];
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
                self.hitstop = 3;
                let dead = e.fighter.hp == 0;
                if dead {
                    world.set_opponent_alive(e.body, false);
                }
                if dead || poise_broken {
                    e.age = 0;
                    e.pose(assets, player.foot_position());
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
    let player = scene.player_assets.as_ref().unwrap();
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
        stagger |= matches!(e.fighter.fsm.state(), ActionState::Stagger { .. });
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
    app.encounter.reset(
        &mut app.collision_world,
        app.scene.enemy_assets.as_ref().unwrap(),
    );
    assert_eq!(app.encounter.enemies[i].fighter.hp, 420);
    app.select(0);
    assert_eq!(app.encounter.lock.0, Some(target));
    for tick in 0..82 {
        app.queued.heavy_attack_pressed = matches!(tick, 0 | 35);
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.player.attack_kind, ds2_core::AttackKind::Heavy(1));
    assert!(app.encounter.enemies[i].fighter.hp < 220);
    Ok(())
}
