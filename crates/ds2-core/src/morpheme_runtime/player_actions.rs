//! Additional x64 transition attributes omitted by the general network decoder.
use super::*;
use ds2_formats::MorphemeBundle;

type Destinations = BTreeMap<u16, u16>;

fn read<const N: usize>(s: &[u8], at: usize) -> Option<[u8; N]> {
    s.get(at..)?.first_chunk().copied()
}
fn ptr(s: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(read(s, at)?)).ok()
}
fn half(s: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(read(s, at)?))
}

fn transition_attribute<'a>(
    bundle: &MorphemeBundle,
    raw: &'a [u8],
    g: &MorphemeNetwork,
    id: u16,
) -> Option<&'a [u8]> {
    let chunk = bundle.chunks.iter().find(|c| c.asset_type == 10)?;
    let net = raw.get(chunk.payload_offset..)?.get(..chunk.payload_size)?;
    let offsets = net.get(ptr(net, 152)?..)?;
    let i = usize::from(id);
    let end = if i + 1 == g.nodes.len() {
        ptr(net, 224)?
    } else {
        ptr(offsets, 8 * (i + 1))?
    };
    let node = net.get(ptr(offsets, i * 8)?..end)?;
    if half(node, 6)? != id || u32::from_le_bytes(read(node, 0)?) != g.nodes.get(i)?.type_id {
        return None;
    }
    let handles = ptr(node, 48)?;
    let attr = ptr(node, handles)?;
    (attr >= handles.checked_add(24)?).then_some(())?;
    node.get(attr..)
}

// The transition owns a relative pointer to a list header. Both the table
// and each entry pointer are relative to that header, not the table.
fn destinations(attr: &[u8], g: &MorphemeNetwork, target: u16) -> Option<Destinations> {
    let offset = ptr(attr, 48)?;
    if offset < 56 {
        return None;
    }
    let list = attr.get(offset..)?;
    let table = ptr(list, 0)?;
    let count = usize::from(half(list, 8)?);
    if table < 16 || !(1..=64).contains(&count) {
        return None;
    }
    let end = table.checked_add(count * 8)?;
    list.get(..end)?;
    let mut result = Destinations::new();
    let mut seen = BTreeSet::new();
    for i in 0..count {
        let at = ptr(list, table + i * 8)?;
        if at < end || !at.is_multiple_of(8) {
            return None;
        }
        let record = list.get(at..)?.get(..8)?;
        let machine = half(record, 2)?;
        let state = half(record, 4)?;
        let Kind::Machine(m) = &g.nodes.get(machine as usize)?.kind else {
            return None;
        };
        let mut members = m.states.iter().enumerate().filter(|(_, s)| s.node == state);
        let index = u16::try_from(members.next()?.0).ok()?;
        if members.next().is_some()
            || machine == state
            || matches!(g.nodes.get(state as usize)?.kind, Kind::Transition { .. })
            || result.insert(machine, index).is_some()
            || !seen.insert(state)
        {
            return None;
        }
    }
    // Walk the selected subtree only. A nested machine may be behind
    // forwarding nodes whose parent link is shared with another branch.
    let mut pending = vec![(target, false)];
    let mut active = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut budget = 512usize;
    while let Some((id, exit)) = pending.pop() {
        if exit {
            active.remove(&id);
            continue;
        }
        if !active.insert(id) {
            return None;
        }
        pending.push((id, true));
        budget = budget.checked_sub(1)?;
        if !visited.insert(id) {
            continue;
        }
        let node = g.nodes.get(id as usize)?;
        if let Kind::Machine(m) = &node.kind {
            pending.push((
                m.states
                    .get(*result.get(&id).unwrap_or(&m.initial) as usize)?
                    .node,
                false,
            ))
        } else {
            if node.children.len() > budget {
                return None;
            }
            pending.extend(node.children.iter().map(|&c| (c, false)))
        }
    }
    (result.contains_key(&target) && result.keys().all(|id| visited.contains(id))).then_some(result)
}

#[derive(Clone, Debug)]
pub struct PlayerActionBinding {
    pub selection: Selection,
    pub transition_seconds: f32,
    pub mirrored: bool,
    pub distance: Option<f32>,
}
#[derive(Clone, Copy, Debug)]
pub struct DodgeRequest {
    pub step: bool,
    pub tier: crate::RollTier,
    pub direction_deg: f32,
    pub locked: bool,
}

impl MorphemeRuntime {
    pub fn player(network: MorphemeNetwork, bundle: &MorphemeBundle, raw: &[u8]) -> Self {
        let assignments = network
            .nodes
            .iter()
            .filter_map(|n| {
                if !matches!(n.kind, Kind::Transition { sync: false, .. }) {
                    return None;
                }
                let target = *n.children.get(1)?;
                let a = transition_attribute(bundle, raw, &network, n.id)?;
                Some((n.id, destinations(a, &network, target)?))
            })
            .collect();
        let mut r = Self::new(network);
        r.destinations = Arc::new(assignments);
        r
    }

    // Use a request snapshot so a rejected binding cannot perturb other layers.
    fn dispatch_player(
        &mut self,
        message: &str,
        scope: &str,
        axis: Option<(u16, bool)>,
    ) -> Option<PlayerActionBinding> {
        let (&msg, _) = self
            .network
            .messages
            .iter()
            .find(|(_, s)| s.as_str() == message)?;
        self.messages.clear();
        self.request(msg);
        let graph = self.network.clone();
        let destinations = self.destinations.clone();
        for n in &graph.nodes {
            let Kind::Machine(m) = &n.kind else { continue };
            let Some(current) = m
                .states
                .get(*self.states.get(&n.id).unwrap_or(&m.initial) as usize)
            else {
                continue;
            };
            for &k in current.exits.iter().chain(&m.global.exits) {
                let edge = m.states.get(k as usize)?;
                let Some(dest) = destinations.get(&edge.node) else {
                    continue;
                };
                let requested=edge.requires.iter().any(|&j| {
                    matches!(m.conditions.get(j as usize),Some(Condition{test:Test::Message(x),invert:false,..}) if *x==msg)
                });
                if !requested
                    || !edge.requires.iter().all(|&j| {
                        m.conditions
                            .get(j as usize)
                            .is_some_and(|c| self.matches(c, &[]))
                    })
                {
                    continue;
                }
                let t = self.node(edge.node)?;
                let Kind::Transition { duration, .. } = t.kind else {
                    continue;
                };
                let root = *t.children.get(1)?;
                if !duration.is_finite()
                    || duration < 0.
                    || !m.states.iter().any(|s| s.node == root)
                {
                    return None;
                }
                self.states.extend(dest);
                let mut binding = self.player_branch(root, axis)?;
                if !binding
                    .selection
                    .path
                    .iter()
                    .any(|&i| graph.nodes[i as usize].name.split('|').any(|s| s == scope))
                {
                    continue;
                }
                if !dest.keys().all(|k| binding.selection.path.contains(k)) {
                    return None;
                }
                binding.transition_seconds = duration;
                binding.selection.path.splice(..0, [n.id, edge.node]);
                return Some(binding);
            }
        }
        None
    }

    fn player_branch(
        &mut self,
        mut id: u16,
        axis: Option<(u16, bool)>,
    ) -> Option<PlayerActionBinding> {
        let mut path = Vec::new();
        let mut mirrored = false;
        let mut distance = None;
        let g = self.network.clone();
        while path.len() < 62 && !path.contains(&id) {
            let n = g.nodes.get(id as usize)?;
            path.push(id);
            id = match &n.kind {
                Kind::Leaf {
                    clip,
                    seconds,
                    looping,
                } if seconds.is_finite() && *seconds > 0. => {
                    if axis.is_some() && distance.is_none() {
                        return None;
                    }
                    return Some(PlayerActionBinding {
                        selection: Selection {
                            clip: *clip,
                            seconds: *seconds,
                            looping: *looping,
                            path,
                        },
                        transition_seconds: 0.,
                        mirrored,
                        distance,
                    });
                }
                Kind::Machine(m) => {
                    m.states
                        .get(*self.states.get(&id).unwrap_or(&m.initial) as usize)?
                        .node
                }
                Kind::Blend(b) if !b.masks.is_empty() => *n.children.first()?,
                Kind::Blend(b) => {
                    let pin = n.inputs.first()?.0;
                    if let Some((_, long)) = axis.filter(|a| a.0 == pin) {
                        if b.knots.len() != n.children.len()
                            || !b.knots.iter().all(|v| v.is_finite())
                        {
                            return None;
                        }
                        let x = b.knots.iter().copied().reduce(if long {
                            f32::max
                        } else {
                            f32::min
                        })?;
                        self.set(pin, Value::Float(x));
                        distance = Some(x);
                    }
                    let x = number(self.control(pin)?)? as f32;
                    let (a, c, w) = tree::segment(&b.knots, n.children.len(), x)?;
                    *n.children.get(if w > 0.5 { c } else { a })?
                }
                Kind::Switch(knots) => {
                    let x = number(self.control(n.inputs.first()?.0)?)? as f32;
                    if !x.is_finite() || !knots.iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    let i = knots
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| (**a - x).abs().total_cmp(&(**b - x).abs()))?
                        .0;
                    *n.children.get(if i == n.children.len() { 0 } else { i })?
                }
                Kind::Filter(_) | Kind::Opaque(_)
                    if matches!(
                        n.type_id,
                        105 | 109 | 121 | 125 | 129 | 134 | 135 | 136 | 138 | 153 | 500
                    ) =>
                {
                    mirrored ^= n.type_id == 135;
                    *n.children.first()?
                }
                _ => return None,
            };
        }
        None
    }

    pub fn resolve_dodge(&self, req: DodgeRequest) -> Option<PlayerActionBinding> {
        use crate::RollTier::*;
        if !req.direction_deg.is_finite() {
            return None;
        }
        let mut r = self.clone();
        let (name, scope) = if req.step {
            ("Step", "SM_Step")
        } else {
            ("Dodge", "SM_Dodge")
        };
        let suffix = match req.tier {
            Fast => "",
            Fat => "StaminaEmpty",
            _ => "Failed",
        };
        r.set_float("FrontDirection", req.direction_deg);
        r.set_float(&format!("{name}Speed"), 1.);
        if let Some(pin) = r.pin("IsLockOn") {
            r.set(pin, Value::Int(req.locked.into()))
        }
        let axis = if req.tier.overloaded() {
            None
        } else {
            Some((r.pin(&format!("{name}Distance"))?, req.tier == Fast))
        };
        r.dispatch_player(&format!("{name}{suffix}"), scope, axis)
    }

    pub fn movement(&self, root: u16, speed: f32, direction: f32) -> Option<Selection> {
        let mut r = self.clone();
        r.set_float("FB_Speed", speed);
        r.set_float("FrontDirection", direction);
        // Sample the base gait, before applying the stance overlay.
        r.set_float("BlendWeight_1", 0.);
        Some(r.player_branch(root, None)?.selection)
    }
    pub fn locomotion_root(&self, role: &str) -> Option<u16> {
        let named = |name: &str| {
            self.network
                .nodes
                .iter()
                .find(|n| n.name.split('|').any(|p| p == name))
        };
        let speed = self.pin("FB_Speed");
        Some(match role {
            "fall" => named("BT_RollLanding")?.parent,
            "turn" => {
                self.network
                    .nodes
                    .iter()
                    .find(|n| {
                        matches!(n.kind, Kind::Switch(_))
                            && n.inputs.first().map(|x| x.0) == speed
                            && n.children
                                .iter()
                                .any(|&id| self.node(id).is_some_and(|c| c.type_id == 125))
                    })?
                    .id
            }
            "battle" => {
                self.network
                    .nodes
                    .iter()
                    .find(|n| {
                        n.type_id == 108
                            && n.inputs.first().map(|x| x.0) == speed
                            && n.children.len() == 2
                            && n.children.iter().any(|&i| {
                                self.node(i).is_some_and(|c| {
                                    matches!(c.kind, Kind::Leaf { looping: true, .. })
                                })
                            })
                            && n.children.iter().any(|&i| {
                                self.node(i).is_some_and(|c| {
                                    c.inputs.first().map(|x| x.0) == self.pin("FrontDirection")
                                })
                            })
                    })?
                    .id
            }
            _ => named(role)?.id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_nested_list() {
        let mut g = super::super::tests::synthetic().network.as_ref().clone();
        let nested = g.nodes[0].kind.clone();
        g.nodes[1].kind = nested;
        let mut a = vec![0u8; 112];
        for (at, v) in [
            (48, 64),
            (64, 16),
            (72, 2),
            (80, 32),
            (88, 40),
            (100, 1),
            (106, 1),
            (108, 3),
        ] {
            a[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
        }
        assert_eq!(destinations(&a, &g, 0), Some([(0, 0), (1, 2)].into()));
        for end in 0..a.len() {
            assert!(destinations(&a[..end], &g, 0).is_none())
        }
        for (at, v) in [
            (48, 0),
            (64, 0),
            (72, 99),
            (88, 32),
            (100, 3),
            (108, 99),
            (106, 0),
        ] {
            let mut bad = a.clone();
            bad[at] = v;
            assert!(destinations(&bad, &g, 0).is_none())
        }
        g.nodes[3].children.push(0);
        assert!(destinations(&a, &g, 0).is_none());
    }
}
