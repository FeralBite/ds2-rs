use super::*;
use ds2_formats::morpheme::LocalPose;

#[derive(Clone, Debug)]
pub struct SwapRoute {
    pub selection: Selection,
    pub filter: u16,
    pub mirror: bool,
    pub enter: f32,
    pub exit: f32,
}
impl SwapRoute {
    pub fn weight(&self, seconds: f32) -> f32 {
        (seconds / self.enter)
            .min((self.selection.seconds - seconds) / self.exit)
            .clamp(0., 1.)
    }
}

#[derive(Clone, Debug)]
pub struct GuardRoute {
    pub start: Selection,
    pub hold: Selection,
    pub recoil: Option<Selection>,
    pub breathe: Selection,
    pub enter: f32,
    pub crossfade: f32,
    pub exit: f32,
    pub fraction: f32,
    pub to_idle: f32,
    pub to_move: f32,
    movement: Option<GuardMovement>,
    filtered: Vec<u32>,
    reference: Selection,
}

#[derive(Clone, Debug)]
struct GuardMovement {
    reference: Selection,
    target: Selection,
    filtered: Vec<u32>,
    to_idle: f32,
    to_move: f32,
}

impl MorphemeRuntime {
    fn machine(&self, id: u16) -> Option<&StateMachineDef> {
        match &self.node(id)?.kind {
            Kind::Machine(m) => Some(m),
            _ => None,
        }
    }
    fn edge_duration(&self, machine: u16, from: u16, to: u16) -> Option<f32> {
        self.machine(machine)?.states.iter().find_map(|s| {
            let n = self.node(s.node)?;
            match n.kind {
                Kind::Transition { duration, .. } if n.children == [from, to] && duration > 0. => {
                    Some(duration)
                }
                _ => None,
            }
        })
    }
    /// The two hands share leaves but own different masks and mirror nodes.
    pub fn swap(&mut self, left: bool, style: u32) -> Option<SwapRoute> {
        let (name, pin) = if left {
            ("ChangeStance_L", self.pin("WeaponStorage_L")?)
        } else {
            ("ChangeStance_R", self.pin("WeaponStorage_R")?)
        };
        let msg = *self
            .network
            .messages
            .iter()
            .find(|(_, n)| n.as_str() == name)?
            .0;
        self.set(pin, Value::Float(style as f32));
        self.request(msg);
        let route = self.network.nodes.iter().find_map(|n| {
            let m = self.machine(n.id)?;
            let (dest, enter, _) = self.next(m, m.initial, &[], Some(msg))?;
            let bank = m.states.get(dest as usize)?.node;
            let inner = self.machine(bank)?;
            let (choice, _, _) = self.next(inner, inner.initial, &[], None)?;
            let filter = inner.states.get(choice as usize)?.node;
            self.mask(filter)?;
            let selection = self.select(filter, Branch::Stance)?;
            let exit = self.edge_duration(n.id, bank, m.states.get(m.initial as usize)?.node)?;
            let mirror = selection
                .path
                .iter()
                .any(|&id| self.node(id).is_some_and(|n| n.type_id == 135));
            Some((
                n.id,
                dest,
                bank,
                choice,
                SwapRoute {
                    selection,
                    filter,
                    mirror,
                    enter,
                    exit,
                },
            ))
        });
        self.messages.remove(&msg);
        let (id, dest, bank, choice, route) = route?;
        self.states.insert(id, dest);
        self.states.insert(bank, choice);
        Some(route)
    }

    fn guard_movement(&self) -> Option<GuardMovement> {
        let m = self.machine(self.guard_machine()?)?;
        let speed = self.pin("FB_Speed")?;
        let edge = |moving: bool| {
            m.states.iter().find_map(|s| {
                let edge = self.node(s.node)?;
                let Kind::Transition { duration, .. } = edge.kind else {
                    return None;
                };
                let matches_speed = s.requires.iter().any(|&idx| {
                    let Some(c) = m.conditions.get(idx as usize) else {
                        return false;
                    };
                    c.invert == moving
                        && matches!(c.test, Test::Control(pin, Compare::Eq, v)
                        if pin == speed && number(v) == Some(0.))
                });
                (matches_speed && duration > 0.).then_some((*edge.children.get(1)?, duration))
            })
        };
        let (_, to_idle) = edge(false)?;
        let (moving, to_move) = edge(true)?;
        let blend = self.node(moving)?;
        let mut filter = self.node(*blend.children.get(1)?)?;
        if let Kind::Switch(values) = &filter.kind {
            let x = number(self.control(filter.inputs.first()?.0)?)? as f32;
            let choice = values
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| (**a - x).abs().total_cmp(&(**b - x).abs()))?
                .0;
            filter = self.node(*filter.children.get(choice)?)?;
        }
        let Kind::Filter(sets) = &filter.kind else {
            return None;
        };
        let delta = self.node(*filter.children.first()?)?;
        Some(GuardMovement {
            reference: self.select(*delta.children.first()?, Branch::Action)?,
            target: self.select(*delta.children.get(1)?, Branch::Action)?,
            filtered: sets.first()?.clone(),
            to_idle,
            to_move,
        })
    }
    /// Follow the guard's feather layer through the fixed-time hold branch
    /// and its filtered MakeDelta child. The hit states are separate exits.
    pub fn guard_route(&self) -> Option<GuardRoute> {
        let stance = self.pin("GuardStance")?;
        let cancel = self.pin("GuardCancelSpeedCategory")?;
        let category = self.pin("GuardID_Category")?;
        let raise = self.guard(false)?;
        let switch = *raise.path.first()?;
        let speed = self.node(self.node(switch)?.parent)?;
        let start_id = speed.parent;
        let machine = self.node(start_id)?.parent;
        let start = self.select(start_id, Branch::Stance)?;
        if start.clip != raise.clip {
            return None;
        }
        let (hold_id, crossfade) = self.machine(machine)?.states.iter().find_map(|s| {
            self.mask(s.node)?;
            Some((s.node, self.edge_duration(machine, start_id, s.node)?))
        })?;
        let child = |id, i| self.node(id)?.children.get(i).copied();
        let blend = child(hold_id, 1)?;
        let fixed = child(blend, 0)?;
        let fraction = number(self.control(self.node(fixed)?.inputs.first()?.0)?)? as f32;
        let hold = self.select(hold_id, Branch::Stance)?;
        if hold.clip != raise.clip {
            return None;
        }
        let filter = child(blend, 1)?;
        let Kind::Filter(sets) = &self.node(filter)?.kind else {
            return None;
        };
        let delta = child(filter, 0)?;
        let reference = self.select(child(delta, 0)?, Branch::Action)?;
        let breathe = self.select(child(delta, 1)?, Branch::Action)?;
        let m = self.network.nodes.iter().find_map(|n| {
            let m = self.machine(n.id)?;
            let uses = |pin| {
                m.conditions
                    .iter()
                    .any(|c| matches!(c.test,Test::Control(id,_,_) if id==pin))
            };
            (uses(cancel) && uses(stance)).then_some(m)
        })?;
        let duration = |release: bool| {
            m.states.iter().find_map(|s| {
                let edge = self.node(s.node)?;
                let Kind::Transition { duration, .. } = edge.kind else {
                    return None;
                };
                let mut guard = false;
                for &idx in &s.requires {
                    let c = m.conditions.get(idx as usize)?;
                    match c.test {
                        Test::Control(id, Compare::Eq, v)
                            if id == stance && (number(v)? == 0.) == release =>
                        {
                            guard = true
                        }
                        Test::Control(id, _, _)
                            if (id == category || id == cancel) && self.matches(c, &[]) => {}
                        Test::EventRange(_, _) if !release => {}
                        _ => return None,
                    }
                }
                (guard && duration > 0.01).then_some(duration)
            })
        };
        let movement = self.guard_movement();
        Some(GuardRoute {
            recoil: self.guard(true),
            to_idle: movement.as_ref().map_or(crossfade, |m| m.to_idle),
            to_move: movement.as_ref().map_or(crossfade, |m| m.to_move),
            movement,
            start,
            hold,
            breathe,
            reference,
            filtered: sets.first()?.clone(),
            fraction,
            enter: duration(false)?,
            crossfade,
            exit: duration(true)?,
        })
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct GuardClock {
    pub elapsed: f32,
    pub weight: f32,
    pub standing: f32,
}
impl GuardClock {
    pub fn advance(&mut self, held: bool, dt: f32, route: &GuardRoute) {
        self.weight = (self.weight
            + if held {
                dt / route.enter
            } else {
                -dt / route.exit
            })
        .clamp(0., 1.);
        if self.weight <= 1e-6 {
            *self = Self::default()
        } else {
            self.elapsed += dt
        }
    }
    pub fn advance_gait(&mut self, moving: bool, dt: f32, route: &GuardRoute) {
        let target = if moving { 0. } else { 1. };
        if self.elapsed <= dt {
            self.standing = target;
        } else {
            self.standing +=
                (target - self.standing).clamp(-dt / route.to_move, dt / route.to_idle);
        }
    }
    pub fn layer(
        &self,
        r: &MorphemeRuntime,
        route: &GuardRoute,
        rig: &ds2_formats::MorphemeRig,
        base: &[LocalPose],
        mut sample: impl FnMut(&Selection, f32) -> Vec<LocalPose>,
    ) -> Vec<LocalPose> {
        let t = (self.elapsed - route.start.seconds).max(0.);
        let fade = (t / route.crossfade).min(1.);
        let mut out = base.to_vec();
        let mut authored = Vec::new();
        if fade < 1. {
            let start = sample(&route.start, self.elapsed.min(route.start.seconds));
            blend_layer(&mut out, &start, 1., r.mask(route.start.path[0]), false);
            authored = start;
        }
        if fade > 0. {
            let mut hold = sample(&route.hold, route.hold.seconds * route.fraction);
            let mut delta = sample(&route.breathe, t.rem_euclid(route.breathe.seconds));
            let reference = sample(&route.reference, 0.);
            apply_delta(&mut hold, &mut delta, reference, &route.filtered, 1.);
            let mut target = base.to_vec();
            blend_layer(&mut target, &hold, 1., r.mask(route.hold.path[0]), false);
            blend_layer(&mut out, &target, fade, None, false);
            if fade >= 1. {
                authored = hold;
            } else {
                blend_layer(&mut authored, &hold, fade, None, false);
            }
        }
        // At rest the authored raise/hold supplies the base as well. Crossfade
        // back to the locomotion base before applying the moving arm correction.
        blend_layer(&mut out, &authored, self.standing, None, false);
        if self.standing < 1.
            && let Some(m) = &route.movement
        {
            let mut delta = sample(&m.target, self.elapsed.rem_euclid(m.target.seconds));
            let reference = sample(&m.reference, 0.);
            apply_delta(
                &mut out,
                &mut delta,
                reference,
                &m.filtered,
                1. - self.standing,
            );
        }
        // Rebase the brace onto the feathered torso. Otherwise the gait's
        // pelvis yaw rotates the shield away from the incoming attack.
        if let (Some(source), Some(masked)) = (rig.world(&authored), rig.world(&out)) {
            for (i, name) in rig.bone_names.iter().enumerate() {
                if matches!(name.as_str(), "L_Clavicle" | "R_Clavicle")
                    && r.mask(route.hold.path[0])
                        .is_none_or(|m| m.get(i).is_some_and(|w| *w > 0.))
                    && let Ok(parent) = usize::try_from(rig.parent_indices[i])
                {
                    out[i].rotation =
                        glam::Quat::from_mat4(&(masked[parent].inverse() * source[i])).normalize();
                }
            }
        }
        out
    }
}

fn apply_delta(
    base: &mut [LocalPose],
    delta: &mut [LocalPose],
    reference: Vec<LocalPose>,
    filtered: &[u32],
    weight: f32,
) {
    if delta.len() != reference.len() {
        return;
    }
    for (i, (p, rest)) in delta.iter_mut().zip(reference).enumerate() {
        if filtered.contains(&(i as u32)) {
            *p = LocalPose::at(glam::Vec3::ZERO);
        } else {
            p.translation -= rest.translation;
            p.rotation = (rest.rotation.inverse() * p.rotation).normalize();
        }
    }
    blend_layer(base, delta, weight, None, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::morpheme_runtime::tests::synthetic;
    use glam::Vec3;

    #[test]
    fn swap_dispatches_message_and_feathers_over_moving_base() {
        let mut r = synthetic();
        let net = Arc::make_mut(&mut r.network);
        net.messages.insert(9, "ChangeStance_R".into());
        let Kind::Machine(mut inner) = net.nodes[0].kind.clone() else {
            unreachable!()
        };
        inner.conditions[0].test = Test::Control(53, Compare::Eq, Value::Float(30.));
        inner.states[1].node = 3;
        let mut edge = net.nodes[4].clone();
        edge.id = net.nodes.len() as u16;
        edge.children = vec![1, 3];
        net.nodes.push(edge);
        inner.states[3].node = (net.nodes.len() - 1) as u16;
        net.nodes[2].kind = Kind::Machine(inner);
        net.nodes[3].kind = Kind::Blend(BlendDef {
            knots: vec![0., 1.],
            masks: vec![vec![0., 0.5]],
            sync: false,
            additive: false,
        });
        net.nodes[3].children = vec![8, 9];
        let swap = r.swap(false, 30).unwrap();
        assert_eq!(swap.selection.clip, 2);
        assert!(swap.enter > 0. && swap.exit > 0.);
        let mut base = [LocalPose::at(Vec3::X); 2];
        blend_layer(
            &mut base,
            &[LocalPose::at(Vec3::Y); 2],
            swap.weight(0.1),
            r.mask(swap.filter),
            false,
        );
        assert_eq!(base[0].translation, Vec3::X);
        assert_eq!(base[1].translation, Vec3::new(0.75, 0.25, 0.));
        assert_eq!(swap.weight(1.), 0.);
        assert!(r.swap(false, 40).is_none());
    }

    #[test]
    fn guard_fades_breathes_and_releases_without_freezing_gait() {
        let mut r = synthetic();
        Arc::make_mut(&mut r.network).nodes[2].kind = Kind::Blend(BlendDef {
            knots: vec![0., 1.],
            masks: vec![vec![0., 1., 1., 1., 1.]],
            sync: false,
            additive: false,
        });
        let selection = |clip| Selection {
            path: vec![2],
            clip,
            seconds: 0.25,
            looping: clip == 3,
        };
        let route = GuardRoute {
            start: selection(1),
            hold: selection(1),
            recoil: None,
            breathe: selection(3),
            enter: 0.1,
            crossfade: 0.1,
            exit: 0.2,
            fraction: 0.95,
            movement: None,
            to_idle: 0.1,
            to_move: 0.2,
            filtered: vec![0],
            reference: selection(0),
        };
        let mut rig = ds2_formats::MorphemeRig::from_bone_names(
            ["Root", "Spine", "Spine1", "Head", "L_Hand"]
                .map(String::from)
                .to_vec(),
        );
        rig.parent_indices = vec![-1, 0, 1, 2, 2];
        rig.bind_locals = vec![LocalPose::at(Vec3::ZERO); 5];
        let mut clock = GuardClock::default();
        let mut previous = 0.;
        let mut hand = 0.;
        for tick in 0..60 {
            let held = tick < 45;
            clock.advance(held, 1. / 60., &route);
            assert!((clock.weight - previous).abs() < 0.18);
            previous = clock.weight;
            let mut pose = rig.bind_locals.clone();
            pose[0].translation.x = tick as f32;
            let layer = clock.layer(&r, &route, &rig, &pose, |id, t| {
                let mut v = rig.bind_locals.clone();
                v[4].translation.y = match id.clip {
                    1 => t,
                    3 => 0.01 * (std::f32::consts::TAU * t / 0.25).sin(),
                    _ => 0.,
                };
                v
            });
            crate::animation::guard_body(&rig, &mut pose, layer, clock.weight);
            assert_eq!(pose[0].translation.x, tick as f32);
            for i in [2, 3] {
                assert!(rig.world(&pose).unwrap()[i].z_axis.z > 0.99999);
            }
            if tick == 27 {
                hand = pose[4].translation.y;
            }
            if tick == 33 {
                assert_eq!(clock.weight, 1.);
                assert!((pose[4].translation.y - hand).abs() > 0.001);
            }
        }
        assert_eq!(clock.weight, 0.);
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn retail_item_use() {
    let v = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let bytes = v
        .read_decompressed(&ds2_vfs::VfsPath::parse("morpheme4/chr/c0001.anibnd.dcx").unwrap())
        .unwrap();
    let binder = ds2_formats::Bnd4Archive::parse(&bytes).unwrap();
    let raw = binder.entry_bytes_by_path("c0001.nmb").unwrap();
    let bundle = ds2_formats::MorphemeBundle::parse_simple_bundle(&raw).unwrap();
    let mut r = MorphemeRuntime::new(MorphemeNetwork::parse(&bundle, &raw).unwrap());
    let bytes = v.read("timeact/chr/c000100_pl.tae").unwrap();
    let bank = ds2_formats::timeact::TimeActBank::parse(&bytes).unwrap();
    let timelines = crate::timeact::compile_bank(
        &bank,
        &ds2_formats::timeact::resolve_tracks(
            &bank,
            ds2_formats::timeact::clip_tracks(&bundle, &raw),
            &binder,
        ),
    );
    let check = |selection: Selection, id, commit: Option<f32>| {
        let t = &timelines[&(selection.clip as i32)];
        assert_eq!(t.id, id);
        if let Some(at) = commit {
            assert!(!t.crossed_item_commit(0., at - 0.0001));
            assert!(t.crossed_item_commit(at - 0.0001, at));
        } else {
            assert!(!t.crossed_item_commit(-1., selection.seconds));
        }
    };
    for (motion, id, at) in [
        (50, 180050, Some(1.)),
        (30, 180030, Some(1.)),
        (170, 180170, None),
        (40, 180040, Some(1.)),
        (200, 180200, None),
    ] {
        check(
            r.begin_item_use(motion, 1., matches!(motion, 40 | 170))
                .unwrap(),
            id,
            at,
        );
        assert!(r.in_machine("BT_ItemUse"));
        assert!(r.item_mask().is_some());
    }
    check(r.next_item_stage().unwrap(), 180201, Some(0.5));
    check(r.next_item_stage().unwrap(), 180200, None);
    assert!(r.playback.as_ref().unwrap().normalized > 0.5);
    assert!(r.next_item_stage().is_none());
    check(r.begin_item_use(200, 1., false).unwrap(), 180200, None);
    check(r.next_item_stage().unwrap(), 180201, Some(0.5));
    assert!(r.request_item_use_loop(false));
    check(r.next_item_stage().unwrap(), 180201, Some(0.5));
    assert!(r.request_item_use_loop(true));
    check(r.next_item_stage().unwrap(), 180202, None);
    assert!(r.next_item_stage().is_none());
    check(r.begin_item_use(200, 1., true).unwrap(), 180200, None);
    check(r.next_item_stage().unwrap(), 180202, None);
    assert!(r.next_item_stage().is_none());
}

/// Independent playback keeps the underlying locomotion clock running.
#[derive(Clone, Debug)]
pub struct ItemUseRoute {
    pub speed: f32,
    pub graph: MorphemeRuntime,
    pub blend: f32,
}
impl MorphemeRuntime {
    fn item_message(&self, name: &str) -> Option<u32> {
        self.network
            .messages
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(&id, _)| id)
    }
    fn set_drink_up(&mut self, empty: bool) {
        if let Some(id) = self.pin("IsDrinkUp") {
            self.set(id, Value::Int(i32::from(empty)))
        }
    }
    pub fn set_item_motion(&mut self, blend: f32, speed: f32, direction: f32) {
        self.set_item_move_blend(blend);
        self.set_float("FB_Speed", speed);
        self.set_float("FrontDirection", direction);
        if let Some(pin) = self.pin("IsMoving") {
            self.set(pin, Value::Int(i32::from(speed > 0.)));
        }
    }
    fn set_item_move_blend(&mut self, blend: f32) {
        self.set_float("ItemUse_MoveBlend", blend.clamp(0., 1.))
    }
    pub fn item_mask(&self) -> Option<&[f32]> {
        self.playback
            .as_ref()?
            .selection
            .path
            .iter()
            .find_map(|&id| self.mask(id))
    }
    pub fn request_item_use_loop(&mut self, drink_up: bool) -> bool {
        self.set_drink_up(drink_up);
        let Some(a) = self.item_message("ItemUseLoop") else {
            return false;
        };
        self.request(a);
        true
    }
    pub fn begin_item_use(
        &mut self,
        motion_type: u32,
        speed: f32,
        drink_up: bool,
    ) -> Option<Selection> {
        let pin = self.pin("ItemUseCategory")?;
        self.set(pin, Value::Float(motion_type as f32));
        self.set_float("ItemUse_Speed", speed);
        self.set_drink_up(drink_up);
        self.set_item_move_blend(0.);
        let msg = self.item_message("ItemUse")?;
        self.messages.clear();
        self.request(msg);
        let entry = self.network.nodes.iter().find_map(|n| {
            let m = self.machine(n.id)?;
            let (dest, _, _) = self.next(m, m.initial, &[], Some(msg))?;
            let root = m.states.get(dest as usize)?.node;
            self.node(root)?
                .name
                .split('|')
                .any(|s| s == "BT_ItemUse")
                .then_some(root)
        });
        self.messages.remove(&msg);
        let mut id = entry?;
        let mut path = Vec::new();
        // The outer switch partitions ranges. Only exact knots in the inner
        // switches represent actions. Nearest-neighbor selection can play a different good.
        while path.len() < 64 && !path.contains(&id) {
            let n = self.node(id)?;
            path.push(id);
            id = match &n.kind {
                Kind::Machine(m) => {
                    let initial = m.states.get(m.initial as usize)?.node;
                    if matches!(self.node(initial)?.kind, Kind::Opaque(_))
                        && self.node(initial)?.children.is_empty()
                    {
                        m.states
                            .get(self.next(m, m.initial, &[], None)?.0 as usize)?
                            .node
                    } else {
                        initial
                    }
                }
                Kind::Switch(knots) if n.inputs.first()?.0 == pin => {
                    let x = motion_type as f32;
                    let idx = knots.iter().position(|&k| k == x).or_else(|| {
                        n.children.iter().position(|&child|{
 matches!(self.node(child).map(|c|&c.kind),Some(Kind::Switch(values)) if values.contains(&x))
 })
                    })?;
                    let child = *n.children.get(idx)?;
                    if matches!(self.node(child)?.kind, Kind::Switch(_)) {
                        child
                    } else {
                        if self.machine(child).is_some() {
                            self.states.remove(&child);
                        }
                        let selection = self.trace_selection(child, Branch::Action, &mut path)?;
                        return Some(self.install_item(selection, speed));
                    }
                }
                _ => *n.children.first()?,
            };
        }
        None
    }
    // Some multi-stage uses split one source around a loop. The entry
    // ends at the first sync boundary (611), and a distinct recovery
    // state resumes that same source after the intervening interval.
    fn item_segment(&self, selection: &Selection) -> Option<(f32, f32)> {
        let (&state, prefix) = selection.path.split_last()?;
        let m = self.machine(*prefix.last()?)?;
        let initial = m.states.get(m.initial as usize)?;
        if !initial.exits.iter().any(|&exit| {
            m.states[exit as usize]
                .requires
                .iter()
                .any(|&i| m.conditions[i as usize].type_id == 611)
        }) {
            return None;
        }
        let Kind::Leaf { clip, .. } = self.node(initial.node)?.kind else {
            return None;
        };
        if selection.clip != clip {
            return None;
        }
        let [_, enter, resume, ..] = self.network.contacts.get(&clip)?.as_slice() else {
            return None;
        };
        if !(0. < *enter && enter < resume && *resume < 1.) {
            return None;
        }
        Some(if state == initial.node {
            (0., *enter)
        } else {
            (*resume, 1.)
        })
    }
    fn install_item(&mut self, mut selection: Selection, speed: f32) -> Selection {
        let (normalized, end) = self.item_segment(&selection).unwrap_or((0., 1.));
        selection.seconds *= end;
        self.playback = Some(Playback {
            selection: selection.clone(),
            elapsed: normalized * selection.seconds,
            normalized,
            complete: false,
            blend: 1.,
            speed,
            transition_seconds: None,
        });
        selection
    }
    pub fn next_item_stage(&mut self) -> Option<Selection> {
        let p = self.playback.as_mut()?;
        p.complete = true;
        p.normalized = 1.;
        let speed = p.speed;
        let path = &self.playback.as_ref()?.selection.path;
        let switch = path
            .iter()
            .rposition(|&id| matches!(self.node(id).map(|n| &n.kind), Some(Kind::Switch(_))))?;
        let machine = *path.get(switch + 1)?;
        let m = self.machine(machine)?;
        let state = m
            .states
            .iter()
            .find(|s| Some(&s.node) == path.get(switch + 2))?;
        // At a clip boundary, prefer explicit message edges. The parser leaves
        // the network's end-of-clip predicates opaque (610/611).
        let mut automatic = None;
        let mut requested = None;
        for &exit in &state.exits {
            let edge = m.states.get(exit as usize)?;
            let mut message = false;
            if !edge.requires.iter().all(|&i| {
                m.conditions.get(i as usize).is_some_and(|c| {
                    message |= matches!(c.test, Test::Message(_));
                    (matches!(c.test, Test::Unknown) && matches!(c.type_id, 610 | 611) && !c.invert)
                        || self.matches(c, &[])
                })
            }) {
                continue;
            }
            let target = *self.node(edge.node)?.children.get(1)?;
            if message {
                requested = Some(target);
                break;
            }
            automatic.get_or_insert(target);
        }
        let mut prefix = path[..switch + 2].to_vec();
        self.messages.clear();
        let selection =
            self.trace_selection(requested.or(automatic)?, Branch::Action, &mut prefix)?;
        Some(self.install_item(selection, speed))
    }
}
