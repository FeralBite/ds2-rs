use super::*;
use crate::equipment::{EquippedWeapon, WeaponClass};
use ds2_formats::morpheme::LocalPose;

impl WeaponGraphControlBridge {
    /// Explicit strike requests differ from the shield's default guard slots.
    /// Small shields share the medium strike bank. Retain the equipped
    /// category's counter on heavy input (including special shield variants).
    pub fn strike(w: EquippedWeapon, two: bool, slot: usize) -> u32 {
        let code = w.motions[usize::from(two)][slot];
        if w.class != WeaponClass::Shield {
            return code;
        }
        match (two, slot) {
            (false, 2 | 3) => code,
            (false, _) => 45_010_030,
            (true, 1) => 45_030_020,
            (true, 2) => 45_030_030,
            (true, 3) => code,
            (true, _) => 45_030_010,
        }
    }
}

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
    pub breathe: Selection,
    pub enter: f32,
    pub crossfade: f32,
    pub exit: f32,
    pub fraction: f32,
    filtered: Vec<u32>,
    reference: u32,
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
            ("ChangeStance_L", 54)
        } else {
            ("ChangeStance_R", 53)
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

    /// Follow the guard's feather layer through the fixed-time hold branch
    /// and its filtered MakeDelta child. The hit states are separate exits.
    pub fn guard_route(&self) -> Option<GuardRoute> {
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
        let reference = self.select(child(delta, 0)?, Branch::Action)?.clip;
        let breathe = self.select(child(delta, 1)?, Branch::Action)?;
        let m = self.network.nodes.iter().find_map(|n| {
            let m = self.machine(n.id)?;
            let uses = |pin| {
                m.conditions
                    .iter()
                    .any(|c| matches!(c.test,Test::Control(id,_,_) if id==pin))
            };
            (uses(140) && uses(63)).then_some(m)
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
                        Test::Control(63, Compare::Eq, v) if (number(v)? == 0.) == release => {
                            guard = true
                        }
                        Test::Control(61 | 140, _, _) if self.matches(c, &[]) => {}
                        Test::EventRange(500, 530) if !release => {}
                        _ => return None,
                    }
                }
                (guard && duration > 0.01).then_some(duration)
            })
        };
        Some(GuardRoute {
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
    pub fn layer(
        &self,
        r: &MorphemeRuntime,
        route: &GuardRoute,
        rig: &ds2_formats::MorphemeRig,
        base: &[LocalPose],
        mut sample: impl FnMut(u32, f32) -> Vec<LocalPose>,
    ) -> Vec<LocalPose> {
        let t = (self.elapsed - route.start.seconds).max(0.);
        let fade = (t / route.crossfade).min(1.);
        let mut out = base.to_vec();
        let mut authored = Vec::new();
        if fade < 1. {
            let start = sample(route.start.clip, self.elapsed.min(route.start.seconds));
            blend_layer(&mut out, &start, 1., r.mask(route.start.path[0]), false);
            authored = start;
        }
        if fade > 0. {
            let mut hold = sample(route.hold.clip, route.hold.seconds * route.fraction);
            let mut delta = sample(route.breathe.clip, t.rem_euclid(route.breathe.seconds));
            let reference = sample(route.reference, 0.);
            for (i, (p, rest)) in delta.iter_mut().zip(reference).enumerate() {
                if route.filtered.contains(&(i as u32)) {
                    *p = LocalPose::at(glam::Vec3::ZERO);
                } else {
                    p.translation -= rest.translation;
                    p.rotation = (rest.rotation.inverse() * p.rotation).normalize();
                }
            }
            blend_layer(&mut hold, &delta, 1., None, true);
            let mut target = base.to_vec();
            blend_layer(&mut target, &hold, 1., r.mask(route.hold.path[0]), false);
            blend_layer(&mut out, &target, fade, None, false);
            if fade >= 1. {
                authored = hold;
            } else {
                blend_layer(&mut authored, &hold, fade, None, false);
            }
        }
        // Rebase the brace onto the feathered torso. Otherwise the gait's
        // pelvis yaw rotates the shield away from the incoming attack.
        if let (Some(source), Some(masked)) = (rig.world(&authored), rig.world(&out)) {
            for (i, name) in rig.bone_names.iter().enumerate() {
                if matches!(name.as_str(), "L_Clavicle" | "R_Clavicle")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::morpheme_runtime::tests::synthetic;
    use glam::Vec3;

    #[test]
    fn right_shield_strikes_use_hand_specific_graph_controls() {
        let mut w = PlayerLoadout::default().unarmed();
        w.class = WeaponClass::Shield;
        w.motions[0][2] = 44_010_290;
        for (two, slot, expected) in [
            (false, 0, 45_010_030),
            (false, 2, 44_010_290),
            (true, 0, 45_030_010),
            (true, 2, 45_030_030),
        ] {
            let mut net = (*synthetic().network).clone();
            let Kind::Machine(m) = &mut net.nodes[0].kind else {
                unreachable!()
            };
            m.conditions[0].test =
                Test::Control(29, Compare::Eq, Value::Float((expected % 1_000_000) as f32));
            net.clips.insert(
                2,
                format!(
                    "a{:02}_{:02}_{:04}_test.nsa",
                    expected / 1_000_000,
                    expected / 10000 % 100,
                    expected % 10000
                ),
            );
            let mut r = MorphemeRuntime::new(net);
            let route = r
                .attack(WeaponGraphControlBridge::strike(w, two, slot))
                .unwrap();
            assert_eq!(route.motion, expected);
            assert_eq!(route.state, 2);
            assert_ne!(route.motion / 10000 % 100, if two { 1 } else { 3 });
        }
    }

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
        edge.id = 10;
        edge.children = vec![1, 3];
        net.nodes.push(edge);
        inner.states[3].node = 10;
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
            breathe: selection(3),
            enter: 0.1,
            crossfade: 0.1,
            exit: 0.2,
            fraction: 0.95,
            filtered: vec![0],
            reference: 0,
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
                v[4].translation.y = match id {
                    1 => t,
                    3 => 0.01 * (std::f32::consts::TAU * t / 0.25).sin(),
                    _ => 0.,
                };
                v
            });
            crate::animation::guard_body(&rig, &mut pose, layer, clock.weight, false);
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
