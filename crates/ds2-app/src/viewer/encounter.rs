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
    pub graph: Option<ds2_core::morpheme_runtime::MorphemeRuntime>,
    hit_active: bool,
    foot: Vec3,
    yaw: f32,
    body: OpponentCollider,
    pub(super) fighter: Combatant,
    blender: crate::pose::PoseBlender,
    home: Vec3,
    ai: EnemyAiStateMachine,
    recent_damage: u16,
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
pub(super) const PLAYER_HP: i32 = 750;
pub(super) const ENEMY_HP: i32 = 420;
fn player_fighter() -> Combatant {
    Combatant::new(PLAYER_HP, 100., DefenseProfile::default())
}
fn fighter() -> Combatant {
    Combatant::new(
        ENEMY_HP,
        100.,
        DefenseProfile {
            max_poise: 40.,
            ..Default::default()
        },
    )
}
impl Enemy {
    pub(super) fn attacking(&self) -> bool {
        matches!(
            self.ai.state,
            AiState::Windup | AiState::Attack | AiState::Recover
        )
    }
    fn new(id: usize, foot: Vec3, world: &mut CollisionWorld) -> Self {
        Self {
            id,
            graph: None,
            hit_active: false,
            foot,
            yaw: std::f32::consts::PI,
            body: world.add_opponent(foot),
            fighter: fighter(),
            blender: Default::default(),
            home: foot,
            ai: Default::default(),
            recent_damage: 0,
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
        }
    }

    fn critical_candidate(
        &self,
        kind: CriticalKind,
        player: &PlayerCharacterController,
        ready: bool,
    ) -> bool {
        let offset = player.foot_position() - self.foot;
        let accepted = ready
            && self.fighter.hp > 0
            && kind
                .spec()
                .eligible(self.ai.state, offset, self.yaw, player.facing_yaw);
        let distance = horizontal(offset).length();
        if accepted || distance >= 4. {
            return accepted;
        }
        let dir = horizontal(offset).normalize_or_zero();
        let angle = forward(self.yaw).angle_between(dir).to_degrees();
        let tag = match kind {
            CriticalKind::Riposte
                if matches!(self.ai.state, AiState::Parried | AiState::GuardBroken) =>
            {
                "RIPOSTE"
            }
            CriticalKind::Backstab if angle > 90. => "BACKSTAB",
            _ => return false,
        };
        let facing = forward(player.facing_yaw).angle_between(-dir).to_degrees();
        println!(
            "[{tag}] rejected #{} {:?} XZ={distance:.2} dy={:.2} victim={angle:.0} facing={facing:.0} ready={ready}",
            self.id, self.ai.state, offset.y
        );
        false
    }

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
            GettingUp(kind, _) => (assets.recovery(kind), seconds, PoseKind::Action),
            Victim(kind) => {
                let clip = match kind {
                    CriticalKind::Backstab => &assets.backstab,
                    CriticalKind::Riposte if self.guard_riposte => &assets.guard_riposte,
                    CriticalKind::Riposte => &assets.riposte,
                };
                (clip, seconds.min(clip.duration), PoseKind::Action)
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
        let graph = self.graph.get_or_insert_with(|| assets.graph.clone());
        let playback = clip
            .clip_id
            .and_then(|id| assets.routes.get(&id))
            .and_then(|route| graph.play_motion(route, time));
        self.blender.transition_seconds = playback.and_then(|p| p.transition_seconds);
        let Some(playback) = playback else {
            self.hit_active = false;
            super::unmapped("enemy", clip.clip_id);
            return;
        };
        let time = playback.elapsed;
        self.hit_active = kind == PoseKind::Attack
            && clip
                .clip_id
                .and_then(|id| assets.timelines.get(&id))
                .is_some_and(|action| {
                    ds2_core::timeact::TimeActRunner(action)
                        .sample((time - FIXED_DT_60HZ).max(0.), time)
                        .hits()
                        .next()
                        .is_some()
                });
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
fn forward(yaw: f32) -> Vec3 {
    Vec3::new(yaw.sin(), 0., yaw.cos())
}

#[derive(Clone, Copy)]
struct Reach {
    shape: Sweep,
    active: bool,
    parry: bool,
}
impl Reach {
    fn for_action(state: ActionState, foot: Vec3, yaw: f32) -> Option<Self> {
        let (parry, active, offset, radius) = match state {
            ActionState::Parry { .. } => (true, state.is_parry_active(), 0.85, 0.75),
            ActionState::BackstabAttempt { frame, confirm } => (
                false,
                (confirm..=defense::GRAB_END).contains(&frame),
                1.,
                0.65,
            ),
            _ => return None,
        };
        let center = foot + forward(yaw) * offset;
        let segment = [center + Vec3::Y * 0.75, center + Vec3::Y * 1.3];
        Some(Self {
            shape: Sweep {
                start: segment,
                end: segment,
                radius,
            },
            active,
            parry,
        })
    }
    fn interception(
        self,
        shield: ShieldSpec,
        facing: f32,
        attack: Sweep,
        torso: Sweep,
    ) -> Option<ds2_core::melee::Contact> {
        if !self.parry || !self.active || facing < (shield.arc_degrees.to_radians() * 0.5).cos() {
            return None;
        }
        attack
            .contact(self.shape)
            .or_else(|| self.shape.contact(torso))
    }

    fn overlaps(self, torso: [Vec3; 2]) -> bool {
        self.active
            && self
                .shape
                .contact(Sweep {
                    start: torso,
                    end: torso,
                    radius: HURT_RADIUS,
                })
                .is_some()
    }
}

pub(super) struct Encounter {
    pub item_use: ds2_core::item_use::ItemUseController,
    pub sp_effects: ds2_core::sp_effect_runtime::SpEffectRuntime,
    pub max_hp: i32,
    pub player: Combatant,
    pub shield: ShieldSpec,
    pub blocking: bool,
    pub attachments: [Option<Mat4>; 2],
    riposte_requested: bool,
    pub guard_item: Option<Mat4>,
    pub guard_riposte: bool,
    paired: Option<usize>,
    pub death_direction: f32,
    pub enemies: Vec<Enemy>,
    pub lock: LockOn,
    hits: [SwingHits; 2],
    packets: [DamagePacket; 2],
    fists: [bool; 2],
    offhand: Option<[Vec3; 2]>,
    second: Option<Sweep>,
    pub hitstop: u8,
    blade: Option<[Vec3; 2]>,
    active: Option<Sweep>,
    reach: Option<Reach>,
}

impl Default for Encounter {
    fn default() -> Self {
        Self {
            item_use: Default::default(),
            sp_effects: Default::default(),
            max_hp: PLAYER_HP,
            player: player_fighter(),
            shield: Default::default(),
            blocking: false,
            attachments: [None; 2],
            riposte_requested: false,
            guard_item: None,
            guard_riposte: false,
            paired: None,
            death_direction: 0.,
            enemies: vec![],
            lock: Default::default(),
            hits: Default::default(),
            fists: [false; 2],
            packets: [DamagePacket::simple_physical(100., 23.); 2],
            offhand: None,
            second: None,
            hitstop: 0,
            blade: None,
            active: None,
            reach: None,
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

pub(super) fn log_load(p: &PlayerCharacterController, guard: bool) {
    let l = p.equip_load;
    let tier = match l.roll_tier {
        ds2_core::RollTier::Fast => "FastRoll",
        ds2_core::RollTier::Fat => "FatRoll",
        _ => "Overencumbered",
    };
    println!(
        "Load {:.1}/{:.1} ({:.1}%) {tier} clip {:?} | recovery {:.2}/s after {} ticks | stamina {:.1} | roll cost {}",
        l.equipped_weight,
        l.max_equip_load,
        l.load_percent,
        p.action_clip(p.playback_state),
        p.recovery_rate(guard),
        p.stamina_delay_frames,
        p.stamina,
        ds2_core::physics::ROLL_STAMINA_COST
    );
}

impl Encounter {
    pub fn refresh_stats(
        &mut self,
        l: &ds2_core::equipment::PlayerLoadout,
        player: &mut PlayerCharacterController,
    ) {
        let active = Some(&self.sp_effects);
        let (def, load) = l.defense_and_load_with(active);
        let (hp, stamina) = l.derived_maxima_with(active);
        self.player.hp = self
            .player
            .hp
            .saturating_add((hp - self.max_hp).max(0))
            .min(hp);
        self.max_hp = hp;
        player.stamina = (player.stamina + (stamina - player.max_stamina).max(0.)).min(stamina);
        let stats = ds2_core::stats::DerivedStats::from_attributes(&l.effective_attrs_with(active));
        player.roll_iframes_60fps = stats.roll_iframes_60fps;
        player.backstep_iframes_60fps = stats.backstep_iframes_60fps;
        player.max_stamina = stamina;
        self.player.poise = (self.player.poise + def.max_poise - self.player.defense.max_poise)
            .clamp(0., def.max_poise);
        self.player.defense = def;
        // The controller owns player recovery. This combat snapshot only ticks poise.
        self.player.stamina_regen_per_sec = 0.;
        player.equip_load = load;
        let w = l.combat_primary();
        self.packets = [
            l.packet_with(w, l.two_handed(), active),
            l.packet_with(l.combat_left(), false, active),
        ];
    }
    pub fn equip(
        &mut self,
        assets: &crate::map_loader::LoadedPlayerAssets,
        player: &mut PlayerCharacterController,
    ) {
        use ds2_core::equipment::WeaponStance;
        let l = assets.kit.character.loadout();
        self.refresh_stats(l, player);
        let w = l.combat_primary();
        let def = &self.player.defense;
        let stance = l.stance();
        player.moveset = assets.moveset(if l.two_handed() {
            stance
        } else {
            WeaponStance::OneHanded
        });
        player.left_moveset = assets.left_moveset();
        player.dual_moveset = (stance == WeaponStance::Powerstance).then(|| assets.moveset(stance));
        assets.bind_player_actions(player);
        player.parry_spec = None;
        player.parry_clock = None;
        if let Some(id) = assets.graph_parry {
            player.shield_clip = id;
            let item = if assets.parry_left {
                l.combat_left()
            } else {
                w
            };
            player.parry_spec = Some(ShieldSpec {
                weapon_parry_clip: l.two_handed().then_some(id),
                ..item.guard
            });
        }
        self.shield = if assets.guard_left {
            l.combat_left().guard
        } else {
            w.guard
        };
        self.fists = l.fist_sockets().map(|d| d.is_some());
        self.blade = assets
            .right_weapon
            .as_ref()
            .and_then(|(_, m)| blade_points(m));
        self.offhand = assets.shield.as_ref().and_then(|(_, m)| blade_points(m));
        self.active = None;
        self.second = None;
        println!(
            "Gear {:?} | {stance:?} | AR {} | poise {:.1} | VIT {} | Powerstance eligible={} STR/DEX shortfall {:?}",
            [l.right[0], l.left[0]].map(|v| v.map(|w| w.item_id)),
            l.rating(w, l.two_handed()).total_display(),
            def.max_poise,
            l.effective_attrs().vitality,
            l.eligible(),
            l.powerstance_shortfall()
        );
        log_load(player, self.blocking && assets.guard_route.is_some());
    }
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
            let mut enemy = Enemy::new(index + 1, foot, world);
            if let Some(action) = assets
                .attack
                .clip_id
                .and_then(|id| assets.timelines.get(&id))
            {
                enemy.ai.spec.bind_timeact(action);
            }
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
            e.recent_damage = 0;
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
            e.graph = None;
            e.pose(assets);
            world.set_opponent_alive(e.body, true);
        }
        self.player = player_fighter();
        self.max_hp = PLAYER_HP;
        self.paired = None;
        self.blocking = false;
        self.attachments = [None; 2];
        self.riposte_requested = false;
        self.guard_item = None;
        self.guard_riposte = false;
        self.death_direction = 0.;
        self.lock = Default::default();
        self.hits = Default::default();
        self.active = None;
        self.reach = None;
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
        if !matches!(
            state,
            ActionState::BackstabAttempt { .. } | ActionState::Critical { .. }
        ) {
            self.paired = None;
        }
        // A confirmed parry can reserve its contextual riposte, but cannot
        // skip the shield recovery. Recheck range and victim at handoff.
        if let ActionState::Parry { weapon_clip, .. } = state {
            if weapon_clip.is_none() && player.combo_allowed(false, false) == Some(true) {
                input.attack_pressed |= std::mem::take(&mut self.riposte_requested);
            } else if input.attack_pressed
                && self.enemies.iter().any(|e| e.ai.state == AiState::Parried)
            {
                self.riposte_requested = true;
                input.attack_pressed = false;
            }
        } else {
            // Weapon parries reserve a confirmed riposte until the first free tick.
            input.attack_pressed |=
                std::mem::take(&mut self.riposte_requested) && defense::free(state);
        }
        if input.attack_pressed && !input.dual_pressed && !input.left_pressed && player.stamina > 0.
        {
            for kind in [CriticalKind::Riposte, CriticalKind::Backstab] {
                let spec = kind.spec();
                let ready = player.grounded
                    && (defense::free(state)
                        || (kind == CriticalKind::Riposte
                            && matches!(state, ActionState::Parry { .. })));
                let candidate = self
                    .enemies
                    .iter()
                    .enumerate()
                    .filter(|(_, enemy)| enemy.critical_candidate(kind, player, ready))
                    .min_by_key(|(_, enemy)| {
                        let distance = horizontal(enemy.foot - foot).length_squared();
                        (self.lock.0 != Some(enemy.id), distance.to_bits())
                    });
                if let Some((index, _)) = candidate {
                    let e = &mut self.enemies[index];
                    self.guard_riposte = e.ai.state == AiState::GuardBroken;
                    if spec.try_start(
                        &mut player.state_machine,
                        &mut e.ai,
                        foot - e.foot,
                        e.yaw,
                        player.facing_yaw,
                    ) {
                        self.paired = Some(index);
                        input.attack_pressed = false;
                        if kind == CriticalKind::Riposte {
                            e.guard_riposte = self.guard_riposte;
                            e.fighter.fsm = Default::default();
                            println!("[RIPOSTE] execute #{}", e.id);
                        } else {
                            println!("[BACKSTAB] attempt #{}", e.id);
                        }
                        break;
                    }
                }
            }
        }
        if let Some(i) = self.paired {
            let e = &mut self.enemies[i];
            if let ActionState::BackstabAttempt { frame, confirm } = state
                && (confirm..=defense::GRAB_END).contains(&frame)
            {
                self.reach = Reach::for_action(state, foot, player.facing_yaw);
                if self.reach.is_some_and(|r| r.overlaps(e.hurt()))
                    && CriticalKind::Backstab.spec().try_start(
                        &mut player.state_machine,
                        &mut e.ai,
                        foot - e.foot,
                        e.yaw,
                        player.facing_yaw,
                    )
                {
                    e.fighter.fsm = Default::default();
                    println!("[BACKSTAB] execute #{}", e.id);
                } else if frame == defense::GRAB_END {
                    println!(
                        "[BACKSTAB] missed #{} {:?} XZ={:.2}",
                        e.id,
                        e.ai.state,
                        horizontal(foot - e.foot).length()
                    );
                    self.paired = None;
                }
            }
            if let ActionState::Critical { kind, .. } = player.state_machine.state() {
                // Rotate the victim onto the approach line, avoiding a lateral slide through its capsule.
                let offset = horizontal(foot - e.foot);
                let yaw = (-offset.x).atan2(-offset.z);
                let target = if kind == CriticalKind::Riposte {
                    yaw + std::f32::consts::PI
                } else {
                    yaw
                };
                let delta = target - e.yaw;
                e.yaw += delta.sin().atan2(delta.cos()).clamp(-0.16, 0.16);
                input.camera_yaw = yaw;
                input.critical_position = Some(e.foot - forward(yaw) * 0.86);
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
        weapons: [Option<[Mat4; 2]>; 2],
    ) {
        let sweep = |([a, b], points): ([Mat4; 2], [Vec3; 2])| Sweep {
            start: points.map(|p| a.transform_point3(p)),
            end: points.map(|p| b.transform_point3(p)),
            radius: BLADE_RADIUS,
        };
        let volume = |i: usize, points| {
            if self.fists[i] {
                weapons[i].map(Sweep::fist)
            } else {
                weapons[i].zip(points).map(sweep)
            }
        };
        // A paired heavy can strike twice with the same fist in distinct
        // TimeAct windows. Keep one hit per target within each window.
        for (hand, previous) in [self.active, self.second].iter().enumerate() {
            if self.fists[hand] && previous.is_none() && weapons[hand].is_some() {
                self.hits[hand] = SwingHits::default();
            }
        }
        self.active = volume(0, self.blade);
        self.second = volume(1, self.offhand);
        self.player.tick_frame();
        self.player.fsm = player.combat_snapshot();
        self.player.timeact_poise = player
            .timeact_sample(player.playback_state)
            .and_then(|s| s.poise);
        self.player.stamina = player.stamina;
        let foot = player.foot_position();
        // Keep the actual contact capsule visible on the first execution tick.
        if !matches!(
            player.playback_state,
            ActionState::Critical {
                kind: CriticalKind::Backstab,
                frame: 0,
                ..
            }
        ) {
            self.reach = Reach::for_action(player.playback_state, foot, player.facing_yaw);
            if let Some(reach) = &mut self.reach
                && reach.parry
            {
                reach.active = self.player.fsm.parry_active();
            }
            if let Some(reach) = &mut self.reach
                && reach.parry
                && let Some(item) = self.guard_item
            {
                let segment = [-0.20, 0.20].map(|y| item.transform_point3(Vec3::Y * y));
                reach.shape.start = segment;
                reach.shape.end = segment;
            }
        }
        let hurt = Sweep {
            start: player_hurt(previous_foot),
            end: player_hurt(foot),
            radius: 0.35,
        };
        let mut contacts = Vec::new();
        for (index, e) in self.enemies.iter_mut().enumerate() {
            let start = e.hurt();
            e.recent_damage = e.recent_damage.saturating_sub(1);
            e.fighter.tick_frame();
            if self.paired == Some(index)
                && let ActionState::Critical {
                    kind,
                    frame,
                    duration,
                    ..
                } = player.playback_state
                && e.ai.state == AiState::Victim(kind)
                && e.fighter.hp > 0
            {
                e.ai.frame = frame;
                e.pose(assets);
                if let Some(hit) = kind.spec().strike(frame, &mut e.fighter, self.packets[0]) {
                    e.recent_damage = 180;
                    info!(?kind, ?hit, hp = e.fighter.hp, "critical hit");
                    self.hitstop = 4;
                    if e.fighter.hp == 0 {
                        world.set_opponent_alive(e.body, false);
                        e.ai.interrupt(true);
                    }
                }
                // Parry victim 35 ends a second before the player's execution.
                let end = if kind == CriticalKind::Riposte && !e.guard_riposte {
                    (assets.riposte.duration / FIXED_DT_60HZ).round() as u32
                } else {
                    duration
                };
                if frame + 1 >= end {
                    e.ai.finish_victim(
                        (assets.recovery(kind).duration / FIXED_DT_60HZ).round() as u32
                    );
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
            if e.ai.state == AiState::Attack && e.hit_active {
                let attack = Sweep {
                    start: hand,
                    end: e.hand,
                    radius: 0.15,
                };
                let facing =
                    forward(player.facing_yaw).dot(horizontal(e.foot - foot).normalize_or_zero());
                let interception = self.reach.and_then(|r| {
                    r.interception(
                        self.shield,
                        facing,
                        attack,
                        Sweep {
                            start,
                            end: e.hurt(),
                            radius: HURT_RADIUS,
                        },
                    )
                });
                if let Some(hit) = interception.or_else(|| attack.contact(hurt)) {
                    contacts.push((index, hit, true, interception.is_some(), 0));
                }
            }
            if e.fighter.hp > 0 && !e.ai.protected() {
                for (hand, blade) in [self.active, self.second].into_iter().enumerate() {
                    if let Some(hit) = blade.and_then(|b| {
                        b.contact(Sweep {
                            start,
                            end: e.hurt(),
                            radius: HURT_RADIUS,
                        })
                    }) {
                        contacts.push((index, hit, false, false, hand));
                    }
                }
            }
        }
        world.step();
        contacts.sort_by(|a, b| a.1.time.total_cmp(&b.1.time).then(a.2.cmp(&b.2)));
        for (index, hit, incoming, intercepted, hand) in contacts {
            let e = &mut self.enemies[index];
            if incoming {
                let spec = e.ai.spec;
                let packet = DamagePacket::simple_physical(spec.damage, spec.poise_damage);
                if e.last_hit == Some(e.ai.swing) || e.ai.state != AiState::Attack {
                    continue;
                }
                let facing = Vec3::new(player.facing_yaw.sin(), 0., player.facing_yaw.cos())
                    .dot(horizontal(e.foot - foot).normalize_or_zero());
                let result =
                    if !intercepted && matches!(player.playback_state, ActionState::Parry { .. }) {
                        ContactResult::Normal(ds2_core::resolve_hit(&mut self.player, &packet))
                    } else {
                        self.shield.intercept(
                            &mut self.player,
                            &mut e.ai,
                            self.blocking,
                            facing,
                            packet,
                            spec.stamina_damage,
                        )
                    };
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
                        println!("[PARRY] connected #{}", e.id);
                    }
                    ContactResult::Blocked(_) | ContactResult::GuardBroken(_) => {
                        player.stamina = self.player.stamina;
                        player.start_regen_delay();
                        player.state_machine = self.player.fsm;
                        info!(?result, stamina = player.stamina, "shield contact");
                    }
                }
                if self.player.hp == 0 {
                    let direction =
                        Quat::from_rotation_y(-player.facing_yaw) * horizontal(e.foot - foot);
                    self.death_direction = direction.x.atan2(direction.z).to_degrees();
                }
                e.last_hit = Some(e.ai.swing);
                self.hitstop = 3;
                continue;
            }
            let mut packet = self.packets[hand];
            if player.heavy_attack {
                packet.poise_damage *= 2.;
            }
            packet.motion_multiplier = if player.heavy_attack { 1.55 } else { 1. };
            if !self.fists[hand] {
                packet.sweet_spot = hit.zone();
            }
            if let Some(HitOutcome::Hit {
                hp_damage,
                poise_broken,
            }) = self.hits[hand].strike(player.attack_instance_id, e.id, &mut e.fighter, &packet)
            {
                e.recent_damage = 180;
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
        for item in self.attachments.into_iter().flatten() {
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                shapes.push((
                    [item.w_axis.truncate(), item.transform_point3(axis * 0.16)],
                    0.,
                    axis.extend(1.).to_array(),
                ));
            }
        }
        // Draw the animated attachment in addition to the gameplay reach.
        if let Some(item) = self.guard_item {
            shapes.push((
                [-0.20, 0.20].map(|y| item.transform_point3(Vec3::Y * y)),
                0.14,
                [0.3, 0.8, 1., 1.],
            ));
        }
        if let Some(r) = self.reach {
            let color = if !r.active {
                [0.36, 0.34, 0.12, 1.]
            } else if r.parry {
                [1., 1., 0., 1.]
            } else {
                [0., 1., 1., 1.]
            };
            shapes.push((r.shape.end, r.shape.radius, color));
        }
        for e in &self.enemies {
            scene.update_actor(e.id, renderer, e.world(), &[&e.palette], &[]);
            if e.fighter.hp > 0 {
                if e.ai.state == AiState::Attack && e.hit_active {
                    shapes.push((e.hand, 0.15, [1., 0.5, 0., 1.]));
                }
                if matches!(e.ai.state, AiState::Parried | AiState::GuardBroken) {
                    let mark = e.foot + Vec3::Y * 2.;
                    shapes.push(([mark, mark + Vec3::Y * 0.22], 0.12, [1., 1., 0., 1.]));
                }
                shapes.push((e.hurt(), HURT_RADIUS, [1., 0.16, 0.12, 1.]));
            }
        }
        for blade in self.active.into_iter().chain(self.second) {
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
    let mut scene = crate::map_loader::load_map_scene_with_tools(
        &vfs,
        crate::DEFAULT_MAP_ID,
        ds2_core::equipment::DevTools::Enabled,
    )?;
    scene
        .player_assets
        .as_mut()
        .unwrap()
        .equip_retail_combat_fixture(
            &vfs,
            [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
        );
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
    for (id, time) in [(5, 0.), (73, 0.), (972, 0.32)] {
        let (_, _, socket) =
            player.skin_pose(&player.sample_pose(Some(&player.clips_by_id[&id]), time, false));
        let matrix = compose_attached_weapon_matrix(
            Mat4::from_rotation_y(std::f32::consts::PI),
            socket.unwrap() * player.weapon_grip,
        );
        let blade = matrix.transform_point3(tip) - matrix.transform_point3(base);
        assert!(
            blade.normalize().z > 0.45
                && blade.normalize().abs_diff_eq(
                    -socket.unwrap().y_axis.truncate() * Vec3::new(-1., 1., -1.),
                    1e-4
                ),
            "clip {id}: {blade:?}"
        );
    }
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
    let start_hp = app.encounter.max_hp;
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
        if app.encounter.player.hp < start_hp {
            break;
        }
    }
    assert!(ran && walked);
    assert!(app.encounter.player.hp < start_hp);
    let starting_items = app
        .scene
        .player_assets
        .as_ref()
        .unwrap()
        .kit
        .character
        .bag()
        .entries
        .clone();
    assert!(!starting_items.is_empty());
    app.respawn();
    assert_eq!(
        *app.scene
            .player_assets
            .as_ref()
            .unwrap()
            .kit
            .character
            .bag()
            .entries,
        *starting_items
    );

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
    // A full 40-poise target now dies before the fifth 10-poise
    // dagger hit can stagger it. Start this hitstop fixture at half poise.
    app.encounter.enemies[i].fighter.poise = 20.;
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
    // Allow the remaining enemy time to deplete the derived HP pool.
    for _ in 0..1800 {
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
    assert_eq!(app.encounter.player.hp, app.encounter.max_hp);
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
    // The second linked heavy reaches full extension around tick 62.
    for tick in 0..145 {
        app.queued.heavy_attack_pressed = matches!(tick, 0 | 48);
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.player.attack_kind, ds2_core::AttackKind::Heavy(1));
    assert!(app.encounter.enemies[i].fighter.hp < 220);
    app.respawn();
    app.gpu_scene = Some(gpu);
    app.renderer = Some(renderer);
    use winit::keyboard::KeyCode::*;
    for hold in [false, true] {
        app.gear(KeyX, hold);
        app.gear(Digit1, false);
        for tick in 0..30 {
            app.tick(Vec2::ZERO);
            assert_eq!(app.shield.is_some(), tick < 15);
        }
        app.key_block = true;
        for _ in 0..25 {
            app.tick(Vec2::Y);
        }
        assert!(app.encounter.blocking);
        assert_eq!(app.encounter.guard_item, app.weapon);
        app.key_block = false;
        app.gear(KeyX, false);
        for _ in 0..20 {
            app.tick(Vec2::ZERO);
        }
        assert!(app.shield.is_some());
        assert_eq!(
            app.scene
                .player_assets
                .as_ref()
                .unwrap()
                .kit
                .character
                .loadout()
                .stance(),
            ds2_core::equipment::WeaponStance::OneHanded
        );
    }
    for key in [Digit1, Digit1, Digit1, F6, F9, Digit2] {
        app.gear(key, false);
        for _ in 0..30 {
            app.tick(Vec2::ZERO);
        }
        assert!(app.fatal_error.is_none());
    }
    for heavy in [false, true] {
        app.player.stamina = app.player.max_stamina;
        let mut swept = false;
        for frame in 0..100 {
            app.key_block = !heavy && matches!(frame, 0 | 32);
            app.queued.parry_pressed = heavy && frame == 0;
            app.tick(Vec2::ZERO);
            if frame == 0 {
                assert!(app.player.left_attack && !app.player.dual_attack);
                assert!(app.player.stamina < app.player.max_stamina);
            }
            assert!(app.encounter.active.is_none());
            swept |= app.encounter.second.is_some();
        }
        assert!(swept);
        assert_eq!(
            app.player.attack_kind,
            if heavy {
                ds2_core::AttackKind::Heavy(0)
            } else {
                ds2_core::AttackKind::Light(1)
            }
        );
        for _ in 0..30 {
            if defense::free(app.player.state_machine.state()) {
                break;
            }
            app.tick(Vec2::ZERO);
        }
    }
    app.player.stamina = app.player.max_stamina;
    app.gear(KeyX, true);
    for _ in 0..30 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.player.equip_load.roll_tier, ds2_core::RollTier::Fat);
    assert!(app.player.dual_moveset.is_some());
    for _ in 0..35 {
        app.tick(Vec2::ZERO);
    }
    app.key_block = true;
    let mut hands = [false; 2];
    let mut together = false;
    for _ in 0..40 {
        app.tick(Vec2::ZERO);
        let sweeps = [
            app.encounter.active.is_some(),
            app.encounter.second.is_some(),
        ];
        together |= sweeps == [true, true];
        for i in 0..2 {
            hands[i] |= sweeps[i]
        }
        if app.player.timelines.contains_key(&417) {
            let time = app
                .player
                .attack_seconds(app.player.playback_state.current_frame());
            assert_eq!(
                sweeps,
                [
                    (28. / 60. ..36. / 60.).contains(&time),
                    (16. / 60. ..22. / 60.).contains(&time)
                ]
            );
        }
    }
    assert!(app.player.dual_attack && hands == [true, true]);
    assert_eq!(together, !app.player.timelines.contains_key(&417));
    let renderer = app.renderer.as_ref().unwrap();
    crate::render_headless_frame(renderer, app.gpu_scene.as_ref().unwrap(), &camera, 640, 360);
    renderer
        .device()
        .poll(wgpu::PollType::wait_indefinitely())?;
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
    assert_eq!(app.player.death_ticks, Some(150));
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
    let mut scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID)?;
    scene
        .player_assets
        .as_mut()
        .unwrap()
        .equip_retail_combat_fixture(
            &vfs,
            [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
        );
    let assets = scene.player_assets.as_ref().unwrap();
    let (name, shield) = assets.shield.as_ref().unwrap();
    assert!(name.to_lowercase().ends_with("sd_1230_m.flv"));
    assert!(!shield.meshes.is_empty());
    assert!(assets.textures.contains_key("sd_1230_m_d"));
    let handle = shield
        .socket_world_matrix(1, &shield.compute_bind_pose_matrices())
        .unwrap();
    for (id, frames) in [
        (73, 64),
        (70, 78),
        (72, 78),
        (71, 46),
        (69, 46),
        (972, 20),
        (505, 90),
        (365, 90),
        (459, 240),
        (468, 240),
        (513, 240),
    ] {
        assert_eq!(
            assets.clips[&assets.clips_by_id[&id]].duration_frames_60hz(),
            frames
        );
    }
    for id in [5, 73, 972, 976, 658, 505, 365, 459, 468, 513] {
        let mut pose = assets.sample_pose(Some(&assets.clips_by_id[&id]), 0.3, false);
        if id == 505 {
            assets.mirror_parry(&mut pose);
        }
        let (bones, _, _) = assets.skin_pose(&pose);
        let socket = assets.skeleton.socket_world_matrix(21, &bones).unwrap();
        let shield_pose = assets.item_transform(socket, true);
        assert!(
            (shield_pose * handle)
                .w_axis
                .abs_diff_eq(socket.w_axis, 1e-5)
        );
        assert!((shield_pose * assets.shield_grip.inverse()).abs_diff_eq(socket, 1e-5));
        if id == 5 {
            assert!(-shield_pose.z_axis.x > 0.8);
        }
        if id == 73 || id == 972 {
            assert!(shield_pose.z_axis.z > 0.8);
        }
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
    assert_eq!(app.encounter.player.hp, app.encounter.max_hp);
    assert_eq!(app.player.stamina, app.player.max_stamina - 31.5);
    app.key_block = false;
    for _ in 0..300 {
        let e = &app.encounter.enemies[0];
        if e.ai.state == AiState::Parried {
            break;
        }
        app.queued.parry_pressed = e.ai.state == AiState::Windup && e.ai.frame == 42;
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Parried);
    assert!(matches!(
        app.player.state_machine.state(),
        ActionState::Parry { .. }
    ));
    assert_eq!(app.encounter.player.hp, app.encounter.max_hp);
    app.queued.attack_pressed = true;
    for _ in 0..54 {
        if matches!(
            app.player.state_machine.state(),
            ActionState::Critical { .. }
        ) {
            break;
        }
        assert_eq!(app.encounter.enemies[0].fighter.hp, 420);
        app.tick(Vec2::ZERO);
    }
    assert!(matches!(
        app.player.playback_state,
        ActionState::Critical { frame: 0, .. }
    ));
    for _ in 0..115 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].fighter.hp, 162);
    assert!(app.player.state_machine.is_invulnerable());
    for _ in 0..90 {
        app.tick(Vec2::ZERO);
    }
    assert!(matches!(
        app.encounter.enemies[0].ai.state,
        AiState::GettingUp(CriticalKind::Riposte, 120)
    ));
    for _ in 0..110 {
        app.tick(Vec2::ZERO);
    }
    assert!(!app.encounter.enemies[0].ai.protected());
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
    for _ in 0..6 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Idle);
    assert!(!app.player.state_machine.is_invulnerable());
    for _ in 0..70 {
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Dead);
    assert_eq!(app.encounter.enemies[0].fighter.hp, 0);

    // Two-handed Dagger: reserve R1 on deflect, then wait out the full commitment.
    app.respawn();
    for _ in 0..40 {
        app.tick(Vec2::ZERO);
    }
    app.camera_mode = CameraMode::ThirdPerson;
    app.gear(KeyCode::KeyX, false);
    for _ in 0..31 {
        app.tick(Vec2::ZERO);
    }
    app.player.facing_yaw = 0.;
    let e = &mut app.encounter.enemies[0];
    e.foot = app.player.foot_position() + Vec3::Z * 1.25;
    e.yaw = std::f32::consts::PI;
    e.ai.state = AiState::Windup;
    e.ai.frame = 42;
    app.collision_world.place_opponent(e.body, e.foot);
    app.queued.parry_pressed = true;
    let assets = app.scene.player_assets.as_ref().unwrap();
    let sub = assets.dispatch[3].as_ref().unwrap();
    let timeline = &assets.timelines[&sub.clip];
    let clock = ds2_core::timeact::TimeActRunner(timeline)
        .playback(sub.motion.1)
        .unwrap();
    let clip = sub.clip;
    let duration = clock.ticks(timeline.duration);
    let active = timeline.parries[0];
    for frame in 0..duration {
        app.tick(Vec2::ZERO);
        assert!(
            matches!(app.player.playback_state, ActionState::Parry { weapon_clip: Some(id), frame: f, .. } if f == frame && id==clip)
        );
        assert_eq!(
            app.encounter.reach.unwrap().active,
            active.contains(clock.seconds(frame))
        );
        while app.encounter.hitstop > 0 {
            app.tick(Vec2::ZERO);
        }
        if frame == 20 {
            assert_eq!(app.encounter.enemies[0].ai.state, AiState::Parried);
            app.queued.attack_pressed = true;
        }
    }
    app.tick(Vec2::ZERO);
    assert!(matches!(
        app.player.playback_state,
        ActionState::Critical {
            kind: CriticalKind::Riposte,
            frame: 0,
            ..
        }
    ));

    // Exercise the viewer's raw L2/R2 edges, including the displayed and
    // collision hand on ticks when the FSM refuses the new request.
    let a = app.scene.player_assets.as_mut().unwrap();
    a.kit
        .character
        .apply_change(ds2_core::equipment::GearChange::Toggle { hold: false });
    a.seed_slot(0, a.kit.character.loadout().left[0].map(|w| w.item_id));
    a.bind_gear();
    let d = a.dispatch[3].as_ref().unwrap();
    let t = &a.timelines[&d.clip];
    let release = t.release(ds2_core::timeact::CancelKind::Combo(3)).unwrap();
    let handoff = ds2_core::timeact::TimeActRunner(t)
        .playback(d.motion.1)
        .unwrap()
        .ticks(release);
    for left in [true, false] {
        app.respawn();
        for e in &mut app.encounter.enemies {
            e.ai.spec.aggro = 0.;
        }
        for _ in 0..40 {
            app.tick(Vec2::ZERO);
        }
        for frame in 0..=handoff {
            let first = frame == 0;
            if first || frame == 2 || frame == 20 || frame == handoff - 3 {
                app.queued.parry_pressed = left == first;
                app.queued.heavy_attack_pressed = left != first;
            }
            app.tick(Vec2::ZERO);
            let active_left = left ^ (frame == handoff);
            assert_eq!(app.player.parry_left, active_left);
            assert_eq!(
                app.encounter.guard_item,
                if active_left { app.shield } else { app.weapon }
            );
            assert!(
                matches!(app.player.playback_state,ActionState::Parry{frame:f,..} if f==frame%handoff)
            );
        }
    }
    Ok(())
}

#[test]
fn medium_parry_checks_attack_or_torso_for_twelve_native_ticks() {
    let shield = ShieldSpec::default();
    let mut player = player_fighter();
    assert!(shield.parry(&mut player.fsm, &mut player.stamina));
    let capsule = |z| {
        let start = player_hurt(Vec3::Z * z);
        Sweep {
            start,
            end: start,
            radius: 0.15,
        }
    };
    let (near, far) = (capsule(1.6), capsule(3.));
    for tick in 0..90 {
        let r = Reach::for_action(player.fsm.state(), Vec3::ZERO, 0.).unwrap();
        assert_eq!(r.active, (12..24).contains(&tick));
        assert!(r.interception(shield, 1., far, far).is_none());
        assert!(r.interception(shield, -1., near, near).is_none());
        for (attack, torso) in [(near, far), (far, near)] {
            if r.interception(shield, 1., attack, torso).is_some() {
                let mut ai = EnemyAiStateMachine {
                    state: AiState::Attack,
                    ..Default::default()
                };
                assert_eq!(
                    shield.intercept(&mut player, &mut ai, false, 1., DamagePacket::default(), 0.),
                    ContactResult::Parried
                );
                assert_eq!(ai.state, AiState::Parried);
            } else {
                assert!(!r.active);
            }
        }
        player.fsm.tick_frame();
    }
    assert!(defense::free(player.fsm.state()));
}

#[test]
fn moving_blocking_r1_prioritizes_riposte_and_rechecks_grab() {
    for (riposte, whiff) in [(true, false), (false, false), (false, true)] {
        let mut world = CollisionWorld::new();
        let mut player = PlayerCharacterController::new(
            Vec3::ZERO,
            100.,
            compute_equip_load_state(12, 22., &[], 0.),
        );
        player.grounded = true;
        let foot = player.foot_position();
        let mut encounter = Encounter::default();
        let mut rear = Enemy::new(1, foot + Vec3::Z * 1.5, &mut world);
        rear.yaw = 0.;
        rear.chest = rear.foot + Vec3::Y;
        encounter.enemies.push(rear);
        encounter.lock.0 = Some(1);
        if riposte {
            let mut front = Enemy::new(2, foot + Vec3::Z * 2.1 + Vec3::Y * 0.95, &mut world);
            front.ai.state = AiState::Parried;
            encounter.enemies.push(front);
        }
        let mut input = LocomotionInput {
            attack_pressed: true,
            block: true,
            move_stick: Vec2::X,
            ..Default::default()
        };
        encounter.prepare(&mut player, &mut input);
        assert!(!input.attack_pressed);
        if !riposte {
            assert!(matches!(
                player.state_machine.state(),
                ActionState::BackstabAttempt { frame: 0, .. }
            ));
            if whiff {
                // Still eligible by cone and distance, but outside the grab capsule.
                let e = &mut encounter.enemies[0];
                e.foot = foot + Vec3::new(1.3, 0., 1.);
                e.chest = e.foot + Vec3::Y;
                assert!(CriticalKind::Backstab.spec().eligible(
                    e.ai.state,
                    foot - e.foot,
                    e.yaw,
                    player.facing_yaw
                ));
            }
            for frame in 1..=defense::GRAB_END + 1 {
                player.state_machine.tick_frame();
                encounter.prepare(&mut player, &mut input);
                if frame < 10 || whiff {
                    assert!(matches!(
                        player.state_machine.state(),
                        ActionState::BackstabAttempt { .. }
                    ));
                    assert!(input.critical_position.is_none());
                } else if frame == 10 {
                    assert!(matches!(
                        player.state_machine.state(),
                        ActionState::Critical { frame: 0, .. }
                    ));
                    assert!(encounter.reach.unwrap().active);
                }
            }
            if whiff {
                for _ in defense::GRAB_END + 1..90 {
                    player.state_machine.tick_frame();
                }
                assert_eq!(player.state_machine.state(), ActionState::Idle);
                assert!(encounter.paired.is_none());
                continue;
            }
        }
        let kind = if riposte {
            CriticalKind::Riposte
        } else {
            CriticalKind::Backstab
        };
        let victim = &mut encounter.enemies[usize::from(riposte)];
        assert_eq!(victim.ai.state, AiState::Victim(kind));
        assert!(player.state_machine.is_invulnerable());
        assert!(
            input
                .critical_position
                .unwrap()
                .abs_diff_eq(victim.foot - Vec3::Z * 0.86, 1e-5)
        );
        assert!(
            kind.spec()
                .strike(
                    kind.spec().impact,
                    &mut victim.fighter,
                    DamagePacket::simple_physical(100., 0.)
                )
                .is_some()
        );
        assert!(victim.fighter.hp < 220);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_unarmed_majula() -> anyhow::Result<()> {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None)?;
    let mut scene = crate::load_map_scene(&vfs, crate::DEFAULT_MAP_ID)?;
    scene
        .player_assets
        .as_mut()
        .unwrap()
        .equip_retail_combat_fixture(
            &vfs,
            [1000000, 1220000, 1820000, 11230000, 1000000, 11010000],
        );
    let assets = scene.player_assets.as_mut().unwrap();
    for slot in [1, 2, 4, 5] {
        assets.seed_slot(slot, None)
    }
    let mut app = ViewerApp::with_gamepad(scene, false, None);
    app.camera_mode = CameraMode::ThirdPerson;
    for e in &mut app.encounter.enemies {
        e.ai.spec.aggro = 0.;
    }
    for _ in 0..30 {
        app.tick(Vec2::ZERO);
    }
    for key in [KeyCode::Digit1, KeyCode::Digit2] {
        app.gear(key, false);
        for _ in 0..32 {
            app.tick(Vec2::Y);
        }
    }
    assert!(app.weapon.is_none() && app.shield.is_none());
    app.third_person_camera.update_from_player(
        app.player.foot_position(),
        &app.collision_world,
        (0., 0.),
        Vec2::ZERO,
        FIXED_DT_60HZ,
    );
    app.select(0);
    let i = app.encounter.lock.0.unwrap() - 1;
    for _ in 0..110 {
        app.tick(Vec2::Y);
    }
    for action in 0..3 {
        let hp = app.encounter.enemies[i].fighter.hp;
        let stamina = app.player.stamina;
        app.queued.attack_pressed = action == 0;
        app.key_block = action == 1;
        app.queued.parry_pressed = action == 2;
        let mut active = false;
        for frame in 0..145 {
            app.tick(Vec2::ZERO);
            app.key_block = false;
            if frame == 0 {
                assert!(app.player.stamina < stamina);
            }
            let state = app.player.playback_state;
            if matches!(
                state,
                ActionState::Attack { .. } | ActionState::Parry { .. }
            ) {
                let sample = app.player.timeact_sample(state).unwrap();
                let graph = &app.scene.player_assets.as_ref().unwrap().graph;
                assert_eq!(
                    graph.playback.as_ref().unwrap().selection.clip as i32,
                    app.player.action_clip(state).unwrap()
                );
                if action == 2 {
                    assert_eq!(sample.parry, app.encounter.reach.unwrap().active);
                    active |= sample.parry;
                } else {
                    let sweeps = [app.encounter.active, app.encounter.second];
                    assert_eq!(sweeps[action].is_some(), sample.hits().next().is_some());
                    assert!(sweeps[1 - action].is_none());
                    active |= sweeps[action].is_some();
                }
            }
        }
        assert!(active);
        if action != 2 {
            let enemy = &app.encounter.enemies[i].fighter;
            assert!(
                enemy.hp < hp && enemy.poise < enemy.defense.max_poise,
                "action {action}"
            );
        }
    }
    app.gear(KeyCode::KeyX, true);
    for _ in 0..42 {
        app.tick(Vec2::ZERO);
    }
    for heavy in [false, true] {
        app.key_block = !heavy;
        app.queued.parry_pressed = heavy;
        let mut seen = [false; 2];
        for _ in 0..200 {
            app.tick(Vec2::ZERO);
            app.key_block = false;
            if matches!(app.player.playback_state, ActionState::Attack { .. }) {
                assert!(app.player.dual_attack);
                seen[0] |= app.encounter.active.is_some();
                seen[1] |= app.encounter.second.is_some();
            }
        }
        assert_eq!(seen, [true, true]);
    }

    // Exit Powerstance, draw and sheathe both items while moving.
    app.respawn();
    app.gear(KeyCode::KeyX, false);
    for _ in 0..30 {
        app.tick(Vec2::ZERO);
    }
    for armed in [true, false] {
        for key in [KeyCode::Digit1, KeyCode::Digit2] {
            app.gear(key, false);
            for _ in 0..32 {
                app.tick(Vec2::Y);
            }
        }
        assert_eq!([app.weapon.is_some(), app.shield.is_some()], [armed; 2]);
    }

    // Intercept a real swing and reserve the existing contextual riposte.
    app.respawn();
    for _ in 0..40 {
        app.tick(Vec2::ZERO);
    }
    let e = &mut app.encounter.enemies[0];
    e.foot = app.player.foot_position() + Vec3::Z * 1.25;
    e.yaw = std::f32::consts::PI;
    e.ai.state = AiState::CombatSpacing;
    app.collision_world.place_opponent(e.body, e.foot);
    app.player.facing_yaw = 0.;
    for _ in 0..180 {
        let e = &app.encounter.enemies[0];
        if e.ai.state == AiState::Parried {
            break;
        }
        app.queued.parry_pressed = e.ai.state == AiState::Windup && e.ai.frame == 42;
        app.tick(Vec2::ZERO);
    }
    assert_eq!(app.encounter.enemies[0].ai.state, AiState::Parried);
    app.queued.attack_pressed = true;
    for _ in 0..90 {
        app.tick(Vec2::ZERO);
        if matches!(
            app.player.playback_state,
            ActionState::Critical {
                kind: CriticalKind::Riposte,
                ..
            }
        ) {
            return Ok(());
        }
    }
    panic!("bare parry did not hand off to riposte")
}

#[test]
fn level_up_refresh_preserves_deficits_and_updates_combat() {
    use ds2_core::stats::{Attributes, DerivedStats};
    let mut l = crate::test_loadout::loadout();
    let mut weapon = l.unarmed();
    weapon.spec.scaling.str_scaling = 1.;
    l.right[0] = Some(weapon);
    let mut p = PlayerCharacterController::new(Vec3::ZERO, 100., l.defense_and_load().1);
    let mut enc = Encounter::default();
    enc.refresh_stats(&l, &mut p);
    let old = (
        enc.max_hp,
        p.max_stamina,
        p.equip_load.max_equip_load,
        p.roll_iframes_60fps,
        enc.player.defense.max_poise,
        enc.player.defense.physical_def,
        enc.packets[0].physical,
    );
    enc.player.hp = enc.max_hp - 63;
    p.stamina = p.max_stamina - 12.;
    l.attrs = Attributes::from_array([40; 9]);
    enc.refresh_stats(&l, &mut p);
    let stats = DerivedStats::from_attributes(&l.attrs);
    assert_eq!(
        l.derived_maxima_with(Some(&enc.sp_effects)),
        (stats.base_hp as i32, stats.base_stamina as f32)
    );
    assert!(enc.max_hp > old.0 && p.max_stamina > old.1);
    assert_eq!(enc.player.hp, enc.max_hp - 63);
    assert_eq!(p.stamina, p.max_stamina - 12.);
    assert!(p.equip_load.max_equip_load > old.2);
    assert!(p.roll_iframes_60fps > old.3);
    assert_eq!(
        p.roll_iframes_60fps,
        DerivedStats::roll_iframes_60fps(stats.agility)
    );
    assert!(enc.player.defense.max_poise > old.4);
    assert!(enc.player.defense.physical_def > old.5);
    assert!(enc.packets[0].physical > old.6);
}

#[test]
#[ignore = "requires DS2_GAME_DIR and retail regulation credentials"]
fn retail_viewer_death_recovers_after_hitstop() {
    let v = VirtualFileSystem::from_env(None).unwrap();
    let assets = crate::load_player_assets(&v).unwrap();
    let expected = assets.kit.character.loadout().defense_and_load().1;
    let scene = LoadedMapScene {
        player_assets: Some(assets),
        ..Default::default()
    };
    let mut app = ViewerApp::with_gamepad(scene, false, None);
    let hp = app.encounter.max_hp;
    let stamina = app.player.max_stamina;
    app.encounter.player.hp = 0;
    app.player.stamina = 0.;
    app.encounter.hitstop = 3;
    app.encounter.lock.0 = Some(1);
    app.use_requested = true;
    app.passive_hp = 0.5;
    let start = app.player.position;
    for tick in 0..153u32 {
        app.queued.attack_pressed = true;
        app.tick(Vec2::X);
        assert_eq!(app.player.position, start);
        assert_eq!(app.encounter.player.hp, 0);
        assert_eq!(app.player.death_ticks, Some((tick + 1).saturating_sub(3)));
        assert_eq!(app.player.action_clip(ActionState::Dead), Some(705));
        assert!(!app.use_requested && !app.queued.attack_pressed && app.encounter.lock.0.is_none());
        assert_eq!(app.passive_hp, 0.);
    }
    app.tick(Vec2::ZERO);
    assert_eq!(app.encounter.player.hp, hp);
    assert_eq!(app.player.stamina, stamina);
    assert_eq!(app.player.equip_load, expected);
    assert_eq!(app.player.playback_state, ActionState::Idle);
    assert!(app.player.death_ticks.is_none() && app.player.action_binding.is_none());
    let a = app.scene.player_assets.as_ref().unwrap();
    assert_eq!(a.graph.playback.as_ref().unwrap().selection.clip, 5);
}
