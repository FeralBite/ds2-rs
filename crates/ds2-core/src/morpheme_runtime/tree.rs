use super::*;
use ds2_formats::morpheme::LocalPose;

pub(super) fn segment(k: &[f32], count: usize, mut x: f32) -> Option<(usize, usize, f32)> {
    if count < 2 || !x.is_finite() || !(count..=count + 1).contains(&k.len()) {
        return None;
    }
    let start = k[0];
    let end = *k.last()?;
    if k.len() > count && start != end {
        let span = end - start;
        x = start + ((x - start) / span).rem_euclid(1.) * span;
    }
    let index = k
        .windows(2)
        .position(|pair| {
            if start <= end {
                x <= pair[1]
            } else {
                x >= pair[1]
            }
        })
        .unwrap_or(k.len() - 2);
    let span = k[index + 1] - k[index];
    let weight = if span == 0. {
        0.
    } else {
        ((x - k[index]) / span).clamp(0., 1.)
    };
    Some((index, (index + 1) % count, weight))
}

pub fn blend_layer(
    base: &mut [LocalPose],
    target: &[LocalPose],
    weight: f32,
    mask: Option<&[f32]>,
    additive: bool,
) {
    for (i, (a, b)) in base.iter_mut().zip(target).enumerate() {
        let t = (weight * mask.map_or(1., |v| v.get(i).copied().unwrap_or_default())).clamp(0., 1.);
        if t == 0. {
            continue;
        }
        if additive {
            a.translation += b.translation * t;
            a.rotation = (a.rotation * glam::Quat::IDENTITY.slerp(b.rotation, t)).normalize();
        } else {
            *a = a.blend(*b, t);
        }
    }
}

/// An absent transform passes the other child's channel through, even at
/// weight one. Restoring bind pose at a FilterTransforms node breaks this.
struct Buffer {
    stride: glam::Vec3,
    pose: Vec<LocalPose>,
    present: Vec<bool>,
    layers: usize,
}
impl MorphemeRuntime {
    /// A cycle is partitioned into equal event intervals. Each source
    /// maps the interval back to its own (possibly uneven) foot contacts.
    pub fn contact_phase(&self, clip: u32, phase: f32) -> f32 {
        let Some(track) = self.network.contacts.get(&clip).filter(|t| t.len() >= 2) else {
            return phase;
        };
        let index = phase.rem_euclid(1.) * track.len() as f32;
        let i = (index as usize).min(track.len() - 1);
        let next = track.get(i + 1).copied().unwrap_or(track[0] + 1.);
        (track[i] + (next - track[i]) * index.fract()).fract()
    }
    pub fn mask(&self, node: u16) -> Option<&[f32]> {
        let Kind::Blend(b) = &self.node(node)?.kind else {
            return None;
        };
        Some(b.masks.first()?)
    }
    /// Sample a synchronized tree. The caller owns the phase clock and
    /// the clip cache. Limit work for cyclic and exponentially shared graphs.
    pub fn evaluate(
        &self,
        root: u16,
        phase: f32,
        mut sample: impl FnMut(u32, f32, bool) -> Option<Vec<LocalPose>>,
    ) -> Option<(Vec<LocalPose>, usize)> {
        let (pose, layers, _) = self.evaluate_with_stride(root, phase, |id, t, mirror| {
            Some((sample(id, t, mirror)?, glam::Vec3::ZERO))
        })?;
        Some((pose, layers))
    }

    /// Blend signed root travel per cycle alongside the synchronized poses.
    pub fn evaluate_with_stride(
        &self,
        root: u16,
        phase: f32,
        mut sample: impl FnMut(u32, f32, bool) -> Option<(Vec<LocalPose>, glam::Vec3)>,
    ) -> Option<(Vec<LocalPose>, usize, glam::Vec3)> {
        if !phase.is_finite() {
            return None;
        }
        let mut p = self.visit(root, phase, (false, false), 0, &mut 256, &mut sample)?;
        if !p.present.iter().all(|x| *x) {
            return None;
        }
        if let Some((old, time)) = &self.outgoing
            && let Some(live) = &self.playback
            && live.selection.path.first() == Some(&root)
            && live.blend < 1.
        {
            let (mut source, stride) = sample(old.clip, *time, false)?;
            p.stride = stride.lerp(p.stride, live.blend);
            if source.len() != p.pose.len() {
                return None;
            }
            blend_layer(&mut source, &p.pose, live.blend, None, false);
            p.pose = source;
            p.layers += 1;
        }
        Some((p.pose, p.layers, p.stride))
    }
    fn visit(
        &self,
        id: u16,
        phase: f32,
        flags: (bool, bool),
        depth: u8,
        budget: &mut usize,
        sample: &mut impl FnMut(u32, f32, bool) -> Option<(Vec<LocalPose>, glam::Vec3)>,
    ) -> Option<Buffer> {
        if depth >= 64 {
            return None;
        }
        *budget = budget.checked_sub(1)?;
        let n = self.node(id)?;
        let (mirrored, sync) = flags;
        let sync = sync || matches!(&n.kind,Kind::Blend(b) if b.sync);
        let mut visit = |child| {
            self.visit(
                child,
                phase,
                (mirrored ^ (n.type_id == 135), sync),
                depth + 1,
                budget,
                sample,
            )
        };
        match &n.kind {
            Kind::Leaf { clip, seconds, .. } => {
                let time = if sync && matches!(n.kind, Kind::Leaf { looping: true, .. }) {
                    self.contact_phase(*clip, phase)
                } else {
                    phase
                };
                let (pose, stride) = sample(*clip, time * seconds, mirrored)?;
                Some(Buffer {
                    stride,
                    present: vec![true; pose.len()],
                    pose,
                    layers: 0,
                })
            }
            Kind::Filter(sets) => {
                let mut p = visit(*n.children.first()?)?;
                for &i in sets.first()? {
                    *p.present.get_mut(i as usize)? = false;
                }
                p.layers += 1;
                Some(p)
            }
            Kind::Blend(b) => {
                let x = number(self.control(n.inputs.first()?.0)?)? as f32;
                let (lo, hi, t) = segment(&b.knots, n.children.len(), x)?;
                if t == 0. {
                    let mut child = visit(n.children[lo])?;
                    child.layers += 1;
                    return Some(child);
                }
                let mut a = visit(n.children[lo])?;
                let other = visit(n.children[hi])?;
                if a.pose.len() != other.pose.len() {
                    return None;
                }
                let mut mask = vec![1.; a.pose.len()];
                for (i, w) in mask.iter_mut().enumerate() {
                    if !other.present[i] {
                        *w = 0.;
                    } else if !a.present[i] {
                        a.pose[i] = other.pose[i];
                        a.present[i] = true;
                        *w = 0.;
                    } else if let Some(weights) = b.masks.first() {
                        *w = *weights.get(i)?;
                    }
                }
                if !b.additive
                    && let Some(&weight) = mask.first()
                {
                    a.stride = a.stride.lerp(other.stride, t * weight);
                }
                blend_layer(&mut a.pose, &other.pose, t, Some(&mask), b.additive);
                a.layers += other.layers + 1;
                Some(a)
            }
            Kind::Machine(m) => visit(
                m.states
                    .get(*self.states.get(&id).unwrap_or(&m.initial) as usize)?
                    .node,
            ),
            Kind::Switch(_) => visit(*self.select(id, Branch::Action)?.path.get(1)?),
            Kind::Network => visit(*n.children.first()?),
            Kind::Opaque(_) if matches!(n.type_id, 109 | 125 | 134 | 135) => {
                visit(*n.children.first()?)
            }
            _ => None,
        }
    }
}

/// A scripted request bound to an authored leaf and its containing states.
/// Actor-specific naming belongs to the asset loader.
#[derive(Clone, Debug)]
pub struct MotionRoute {
    pub selection: Selection,
    states: Vec<(u16, u16)>,
    controls: Vec<(u16, Value)>,
}
impl MotionRoute {
    pub fn state_node(&self, runtime: &MorphemeRuntime) -> Option<u16> {
        let &(id, index) = self.states.first()?;
        let Kind::Machine(m) = &runtime.node(id)?.kind else {
            return None;
        };
        Some(m.states.get(index as usize)?.node)
    }
}
impl MorphemeRuntime {
    pub fn motion_route(&self, clip: u32) -> Option<MotionRoute> {
        self.network
            .nodes
            .iter()
            .filter(|n| matches!(n.kind,Kind::Leaf{clip:c,..} if c==clip))
            .find_map(|leaf| {
                let mut selection = self.select(leaf.id, Branch::Action)?;
                let mut states = Vec::new();
                let mut controls = Vec::new();
                let mut node = leaf;
                // Shared references can name an owner instead of a direct
                // parent. Follow real child edges, excluding transition links.
                while let Some(parent) = self
                    .node(node.parent)
                    .filter(|p| p.children.contains(&node.id))
                    .or_else(|| {
                        self.network.nodes.iter().find(|p| {
                            !matches!(p.kind, Kind::Transition { .. })
                                && p.children.contains(&node.id)
                        })
                    })
                {
                    if selection.path.len() >= 64 || selection.path.contains(&parent.id) {
                        break;
                    }
                    match &parent.kind {
                        Kind::Machine(m) => states.push((
                            parent.id,
                            m.states.iter().position(|s| s.node == node.id)? as u16,
                        )),
                        Kind::Switch(knots) | Kind::Blend(BlendDef { knots, .. }) => {
                            let i = parent.children.iter().position(|&id| id == node.id)?;
                            controls.push((parent.inputs.first()?.0, Value::Float(*knots.get(i)?)));
                        }
                        Kind::Network => break,
                        _ => {}
                    }
                    selection.path.push(parent.id);
                    node = parent;
                }
                // Only controls inside the innermost machine determine the
                // sampled leaf. Ancestor references may reuse those pins.
                controls.reverse();
                selection.path.reverse();
                (!states.is_empty()).then_some(MotionRoute {
                    selection,
                    states,
                    controls,
                })
            })
    }
    /// Feed authored requests to the same state machines used by step().
    /// Scripted reactions without a supported edge enter the mapped state
    /// directly. Keep the caller's travel or combat clock authoritative.
    pub fn play_motion(&mut self, route: &MotionRoute, time: f32) -> Option<&Playback> {
        if !time.is_finite() || time < 0. {
            return None;
        }
        if self
            .playback
            .as_ref()
            .is_none_or(|p| p.selection.clip != route.selection.clip)
        {
            let mut transition_seconds = None;
            self.controls.extend(route.controls.iter().copied());
            for &(id, dest) in route.states.iter().rev() {
                let Kind::Machine(m) = &self.node(id)?.kind else {
                    return None;
                };
                let current = *self.states.get(&id).unwrap_or(&m.initial);
                if current == dest {
                    continue;
                }
                let target = m.states.get(dest as usize)?.node;
                let request = m
                    .states
                    .get(current as usize)?
                    .exits
                    .iter()
                    .chain(&m.global.exits)
                    .find_map(|&i| {
                        let edge = m.states.get(i as usize)?;
                        if self.node(edge.node)?.children.get(1) != Some(&target) {
                            return None;
                        }
                        edge.requires
                            .iter()
                            .find_map(|&k| match m.conditions.get(k as usize)? {
                                Condition {
                                    test: Test::Message(msg),
                                    invert: false,
                                    ..
                                } => Some(*msg),
                                _ => None,
                            })
                    });
                // Consume a matching edge without stepping unrelated sibling
                // machines or advancing the caller's fixed combat clock.
                let network = Arc::clone(&self.network);
                let Kind::Machine(machine) = &network.nodes[id as usize].kind else {
                    return None;
                };
                if let Some(msg) = request {
                    self.request(msg);
                }
                let edge = self.next(machine, current, &[], request);
                if let Some(msg) = request {
                    self.messages.remove(&msg);
                }
                if let Some((to, duration, _)) = edge
                    && to == dest
                {
                    transition_seconds = Some(duration);
                }
                self.states.insert(id, dest);
            }
            let root = route.states.first()?.0;
            let selection = self.select(root, Branch::Motion)?;
            if selection.clip != route.selection.clip {
                return None;
            }
            self.outgoing = None;
            self.playback = Some(Playback {
                selection,
                transition_seconds,
                elapsed: 0.,
                normalized: 0.,
                complete: false,
                blend: 1.,
                speed: 1.,
            });
        }
        let p = self.playback.as_mut()?;
        let seconds = p.selection.seconds;
        p.elapsed = if p.selection.looping {
            time.rem_euclid(seconds)
        } else {
            time.min(seconds)
        };
        p.normalized = p.elapsed / seconds;
        p.complete = !p.selection.looping && time >= seconds;
        Some(p)
    }
}
