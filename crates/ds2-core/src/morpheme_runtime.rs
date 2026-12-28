//! Morpheme graph selection, pose evaluation and action playback.
mod dispatch;
pub use dispatch::*;
mod layers;
pub use layers::{GuardClock, GuardRoute, SwapRoute};
mod tree;
use crate::equipment::{Gear, InventoryCatalog, PlayerLoadout, WeaponStance};
use ds2_formats::morpheme_network::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub use tree::{MotionRoute, blend_layer};

#[derive(Clone, Debug)]
pub struct Selection {
    pub path: Vec<u16>,
    pub clip: u32,
    pub seconds: f32,
    pub looping: bool,
}
#[derive(Clone, Debug)]
pub struct AttackRoute {
    pub machine: u16,
    pub source: u16,
    pub transition: u16,
    pub state: u16,
    pub motion: u32,
    pub selection: Selection,
}
#[derive(Clone, Debug)]
pub struct Playback {
    pub selection: Selection,
    pub elapsed: f32,
    pub normalized: f32,
    pub complete: bool,
    pub blend: f32,
    pub speed: f32,
    pub transition_seconds: Option<f32>,
}
#[derive(Clone, Debug)]
pub struct MorphemeRuntime {
    pub network: Arc<MorphemeNetwork>,
    controls: BTreeMap<u16, Value>,
    messages: BTreeSet<u32>,
    states: BTreeMap<u16, u16>,
    timers: BTreeMap<u16, (f32, f32)>,
    pub playback: Option<Playback>,
    outgoing: Option<(Selection, f32)>,
    /// Machine and destination node for the last accepted hand request.
    pub attack_entry: Option<(u16, u16)>,
    pins: Arc<BTreeMap<String, u16>>,
    attack_machines: Arc<[u16]>,
    startup_root: Option<u16>,
}
fn number(v: Value) -> Option<f64> {
    Some(match v {
        Value::Int(i) => i as f64,
        Value::Float(x) => x as f64,
        Value::Bool(b) => u8::from(b) as f64,
        _ => return None,
    })
}
#[derive(Clone, Copy)]
enum Branch {
    Action,
    Stance,
    Motion,
}
impl MorphemeRuntime {
    pub fn new(network: MorphemeNetwork) -> Self {
        Self::from_shared(Arc::new(network))
    }

    pub fn from_shared(network: Arc<MorphemeNetwork>) -> Self {
        let controls = network
            .nodes
            .iter()
            .filter_map(|n| {
                if let Kind::Control(v) = n.kind {
                    Some((n.id, v))
                } else {
                    None
                }
            })
            .collect();
        let pins: BTreeMap<_, _> = network
            .nodes
            .iter()
            .filter_map(|n| Some((n.name.strip_prefix("ControlParameters|")?.to_owned(), n.id)))
            .collect();
        let attack_machines = network
            .nodes
            .iter()
            .filter_map(|n| {
                let Kind::Machine(m) = &n.kind else {
                    return None;
                };
                m.conditions
                    .iter()
                    .any(|c| matches!(c.test, Test::Control(pin, Compare::Eq, _) if Some(&pin)==pins.get("AttackID_Number")))
                    .then_some(n.id)
            })
            .collect();
        Self {
            attack_entry: None,
            startup_root: None,
            pins: Arc::new(pins),
            attack_machines,
            network,
            controls,
            messages: BTreeSet::new(),
            states: BTreeMap::new(),
            timers: BTreeMap::new(),
            playback: None,
            outgoing: None,
        }
    }
    /// Resolve nested startup dispatchers without advancing animation time.
    pub fn enter_startup(&mut self, startup: u8) -> Option<&Playback> {
        for value in [startup, 0] {
            self.startup_root = None;
            self.states.clear();
            self.timers.clear();
            self.messages.clear();
            self.playback = None;
            self.outgoing = None;
            for name in ["StartupType", "StartUpCategory"] {
                if let Some(pin) = self.pin(name) {
                    self.set(pin, Value::Int(value.into()));
                }
            }
            if value != 0
                && self.pin("StartUpCategory").is_some()
                && let Some((&id, _)) = self
                    .network
                    .messages
                    .iter()
                    .find(|(_, name)| name.as_str() == "StartUp")
            {
                self.request(id);
                // A layered humanoid graph can put the startup receiver on a
                // parallel branch, outside the default action traversal.
                let mut path = Vec::new();
                if let Some(selection) =
                    self.trace_selection(self.network.root, Branch::Action, &mut path)
                {
                    path = selection.path;
                }
                let receiver = self.network.nodes.iter().find_map(|node| {
                    let Kind::Machine(m) = &node.kind else {
                        return None;
                    };
                    self.next(m, m.initial, &[], Some(id)).map(|_| node.id)
                });
                self.startup_root = receiver.filter(|n| !path.contains(n));
            }
            for _ in 0..4 {
                self.step(self.network.root, 0., 1., &[]);
            }
            if self.playback.is_some() || value == 0 {
                break;
            }
        }
        self.playback.as_ref()
    }

    /// Probe on a copy so a missing transition cannot displace a posed idle.
    fn try_message(&mut self, name: &str, control: Option<(&str, f32)>) -> bool {
        let Some((&message, _)) = self
            .network
            .messages
            .iter()
            .find(|(_, n)| n.as_str() == name)
        else {
            return false;
        };
        let mut candidate = self.clone();
        if let Some((pin, value)) = control {
            if self.pin(pin).is_none() {
                return false;
            }
            candidate.set_float(pin, value);
        }
        candidate.request(message);
        for _ in 0..4 {
            candidate.step(self.network.root, 0., 1., &[]);
        }
        if let Some(p) = &candidate.playback
            && self
                .playback
                .as_ref()
                .is_none_or(|old| old.selection.path != p.selection.path)
        {
            *self = candidate;
            return true;
        }
        false
    }

    pub fn in_machine(&self, name: &str) -> bool {
        self.playback.as_ref().is_some_and(|p| {
            p.selection.path.iter().any(|&id| {
                self.node(id)
                    .is_some_and(|n| n.name.split('|').any(|s| s.eq_ignore_ascii_case(name)))
            })
        })
    }

    pub fn trigger_talk_action(&mut self, action: Option<i32>) -> bool {
        let action = action.filter(|&a| a >= 0);
        if self.pin("NPCActionCategory").is_some()
            && self.network.messages.values().any(|m| m == "NPCAction")
        {
            return action.is_some_and(|a| {
                self.try_message("NPCAction", Some(("NPCActionCategory", a as f32)))
            }) || self.try_message("NPCAction", Some(("NPCActionCategory", 4.)));
        }
        action.is_some_and(|a| self.try_message("Attack", Some(("AttackCategory_Ene", a as f32))))
            || (self.in_machine("SM_StartUp") && self.try_message("Idle", None))
    }

    /// Advance a placement without letting an exhausted one-shot strand the actor.
    pub fn step_npc(&mut self, startup: u8, dt: f32) {
        self.step(self.network.root, dt, 1., &[]);
        if self.playback.as_ref().is_some_and(|p| p.complete) {
            self.enter_startup(startup);
        }
    }

    pub fn return_to_startup_idle(&mut self, startup: u8) {
        self.try_message("NPCAction", Some(("NPCActionCategory", 1.)));
        let mut idle = self.clone();
        idle.enter_startup(startup);
        if self.playback.as_ref().is_none_or(|p| {
            p.complete
                || idle
                    .playback
                    .as_ref()
                    .is_none_or(|i| i.selection.path != p.selection.path)
        }) {
            *self = idle;
        }
    }

    /// A layered graph can leave the action branch on a reference pose.
    /// Use the rig's resolved locomotion idle in that case.
    pub fn enter_idle_clip(&mut self, clip: u32) -> Option<&Playback> {
        let leaf = self
            .network
            .nodes
            .iter()
            .find(|n| matches!(n.kind,Kind::Leaf{clip:id,looping:true,..} if id==clip))?;
        self.startup_root = Some(leaf.id);
        self.step(self.network.root, 0., 1., &[])
    }

    pub fn pin(&self, name: &str) -> Option<u16> {
        self.pins.get(name).copied()
    }
    pub fn set_float(&mut self, name: &str, value: f32) {
        if let Some(id) = self.pin(name) {
            self.set(id, Value::Float(value))
        }
    }
    pub fn set_guard(&mut self, code: u32, left: bool) {
        self.set_float("GuardID_Category", (code / 1_000_000) as f32);
        self.set_float("GuardID_Number", (code % 1_000_000) as f32);
        self.set_float("GuardStance", if left { -1. } else { 1. });
    }
    pub fn set(&mut self, id: u16, value: Value) {
        self.controls.insert(id, value);
    }
    pub fn request(&mut self, message: u32) {
        self.messages.insert(message);
    }
    fn matches(&self, c: &Condition, events: &[u32]) -> bool {
        let yes = match c.test {
            Test::Unknown => return false,
            Test::Message(id) => self.messages.contains(&id),
            Test::Event(id) => events.contains(&id),
            Test::EventRange(a, b) => events.iter().any(|x| (a..=b).contains(x)),
            Test::AtEnd => self.playback.as_ref().is_some_and(|p| p.complete),
            Test::Progress(x) => self.playback.as_ref().is_some_and(|p| p.normalized >= x),
            Test::Control(id, op, v) => {
                let (Some(x), Some(y)) =
                    (self.controls.get(&id).copied().and_then(number), number(v))
                else {
                    return false;
                };
                match op {
                    Compare::Eq => x == y,
                    Compare::Ne => x != y,
                    Compare::Lt => x < y,
                    Compare::Le => x <= y,
                    Compare::Gt => x > y,
                    Compare::Ge => x >= y,
                }
            }
        };
        yes != c.invert
    }
    fn node(&self, id: u16) -> Option<&NodeDef> {
        self.network.nodes.get(id as usize)
    }
    fn select(&self, id: u16, branch: Branch) -> Option<Selection> {
        self.trace_selection(id, branch, &mut Vec::new())
    }
    fn trace_selection(
        &self,
        mut id: u16,
        branch: Branch,
        path: &mut Vec<u16>,
    ) -> Option<Selection> {
        while path.len() < 64 && !path.contains(&id) {
            let n = self.node(id)?;
            path.push(id);
            id = match &n.kind {
                Kind::Leaf {
                    clip,
                    seconds,
                    looping,
                } if seconds.is_finite() && *seconds > 0. => {
                    return Some(Selection {
                        path: std::mem::take(path),
                        clip: *clip,
                        seconds: *seconds,
                        looping: *looping,
                    });
                }
                Kind::Machine(m) => {
                    m.states
                        .get(*self.states.get(&id).unwrap_or(&m.initial) as usize)?
                        .node
                }
                Kind::Blend(BlendDef { knots: values, .. }) if matches!(branch, Branch::Motion) => {
                    let x = number(self.control(n.inputs.first()?.0)?)? as f32;
                    let i = values.iter().position(|v| *v == x)?;
                    *n.children.get(i)?
                }
                Kind::Switch(values) => {
                    let x = number(*self.controls.get(&n.inputs.first()?.0)?)? as f32;
                    let index = values
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| (**a - x).abs().total_cmp(&(**b - x).abs()))?
                        .0;
                    *n.children
                        .get(if index == n.children.len() { 0 } else { index })?
                }
                Kind::Network => *n.children.first()?,
                // For the attack branch the first input is the action. Stance
                // filters instead overlay their second input over shared locomotion.
                Kind::Blend(b) if !b.masks.is_empty() && matches!(branch, Branch::Stance) => {
                    *n.children.get(1)?
                }
                Kind::Blend(_) | Kind::Filter(_) => *n.children.first()?,
                Kind::Opaque(_)
                    if matches!(
                        n.type_id,
                        109 | 114 | 121 | 125 | 129 | 134 | 135 | 138 | 153 | 500
                    ) =>
                {
                    *n.children.first()?
                }
                _ => return None,
            };
        }
        None
    }
    fn next(
        &self,
        m: &StateMachineDef,
        current: u16,
        events: &[u32],
        required_message: Option<u32>,
    ) -> Option<(u16, f32, bool)> {
        let state = m.states.get(current as usize)?;
        state.exits.iter().chain(&m.global.exits).find_map(|&k| {
            let edge = m.states.get(k as usize)?;
            if let Some(message) = required_message
                && !edge.requires.iter().any(|&k| {
                    m.conditions
                        .get(k as usize)
                        .is_some_and(|c| matches!(c.test,Test::Message(x) if x==message))
                })
            {
                return None;
            }
            if !edge.requires.iter().all(|&j| {
                m.conditions
                    .get(j as usize)
                    .is_some_and(|c| self.matches(c, events))
            }) {
                return None;
            }
            let n = self.node(edge.node)?;
            let Kind::Transition { duration, sync } = n.kind else {
                return None;
            };
            let target = *n.children.get(1)?;
            Some((
                m.states.iter().position(|s| s.node == target)? as u16,
                duration,
                sync,
            ))
        })
    }
    // The same hand request occurs at multiple levels. Use the nearest
    // ancestor accepting it from its entry state, leaving locomotion and
    // the shared reference/blend nodes to the viewer.
    fn dispatch_hand(&mut self, machine: u16, left: bool) -> Option<(u16, u16)> {
        let name = if left { "Attack_L" } else { "Attack_R" };
        let (&message, _) = self
            .network
            .messages
            .iter()
            .find(|(_, n)| n.as_str() == name)?;
        self.request(message);
        let mut id = machine;
        let mut result = None;
        for _ in 0..64 {
            let Some(node) = self.node(id) else { break };
            if let Kind::Machine(m) = &node.kind
                && let Some((to, duration, _)) = self.next(m, m.initial, &[], Some(message))
                && let Some(state) = m.states.get(to as usize)
            {
                result = Some((id, state.node));
                self.states.insert(id, to);
                self.timers.insert(id, (0., duration));
                break;
            }
            id = node.parent;
        }
        self.messages.remove(&message);
        result
    }
    /// Step a machine in exit priority order. Event IDs are supplied by the
    /// caller for the current frame only, including TimeAct handoff windows.
    pub fn step(&mut self, root: u16, dt: f32, speed: f32, events: &[u32]) -> Option<&Playback> {
        let root = if root == self.network.root {
            self.startup_root.unwrap_or(root)
        } else {
            root
        };
        if !dt.is_finite() || !speed.is_finite() || dt < 0. || speed < 0. {
            return None;
        }
        for (elapsed, _) in self.timers.values_mut() {
            *elapsed += dt
        }
        if let Some(p) = &mut self.playback {
            p.elapsed += dt * speed;
            if p.selection.looping {
                p.elapsed = p.elapsed.rem_euclid(p.selection.seconds)
            }
            p.normalized = (p.elapsed / p.selection.seconds).min(1.);
            p.complete = !p.selection.looping && p.normalized >= 1.;
        }
        let mut changed = false;
        let mut phase = 0.;
        if let Some((old, time)) = &mut self.outgoing {
            *time += dt * speed;
            if old.looping {
                *time = time.rem_euclid(old.seconds)
            } else {
                *time = time.min(old.seconds)
            }
        }
        // Startup dispatchers can initially end at a reference pose. Keep
        // the enclosing machines eligible even before a clip is selected.
        let mut machines = Vec::new();
        if let Some(selection) = self.trace_selection(root, Branch::Action, &mut machines) {
            machines = selection.path;
        }
        for id in machines {
            let Some(NodeDef {
                kind: Kind::Machine(m),
                ..
            }) = self.network.nodes.get(id as usize)
            else {
                continue;
            };
            let current = *self.states.get(&id).unwrap_or(&m.initial);
            let next = self.next(m, current, events, None);
            if let Some((to, duration, sync)) = next {
                self.outgoing = self
                    .playback
                    .as_ref()
                    .map(|p| (p.selection.clone(), p.elapsed));
                if sync {
                    phase = self.playback.as_ref().map_or(0., |p| p.normalized);
                }
                self.states.insert(id, to);
                self.timers.insert(id, (0., duration));
                changed = true;
                break;
            }
        }
        self.messages.clear();
        let Some(selection) = self.select(root, Branch::Action) else {
            self.playback = None;
            return None;
        };
        let blend = selection
            .path
            .iter()
            .filter_map(|i| self.timers.get(i))
            .filter(|(_, d)| *d > 0.)
            .map(|(t, d)| t / d)
            .fold(1., f32::min);
        if changed
            || self
                .playback
                .as_ref()
                .is_none_or(|p| p.selection.path != selection.path)
        {
            self.playback = Some(Playback {
                transition_seconds: selection
                    .path
                    .iter()
                    .rev()
                    .find_map(|id| self.timers.get(id).map(|(_, duration)| *duration)),
                elapsed: phase * selection.seconds,
                normalized: phase,
                selection,
                complete: false,
                speed,
                blend,
            })
        }
        if blend >= 1. {
            self.outgoing = None;
        }
        let p = self.playback.as_mut()?;
        p.speed = speed;
        p.blend = blend;
        Some(p)
    }
    /// Compile a moveset slot from a retail number condition and its category
    /// switches. Phase 7 still owns when this slot can be entered.
    pub fn attack(&mut self, code: u32) -> Option<AttackRoute> {
        if code == 0 {
            return None;
        }
        let category = code / 1_000_000;
        let number = code % 1_000_000;
        self.set_float("AttackID_Category", category as f32);
        self.set_float("AttackID_Number", number as f32);
        let number_pin = self.pin("AttackID_Number")?;
        let prefix = format!(
            "a{category:02}_{:02}_{:04}_",
            number / 10000,
            number % 10000
        );
        for &id in self.attack_machines.iter() {
            let n = self.node(id)?;
            let Kind::Machine(m) = &n.kind else { continue };
            for (source, state) in m.states.iter().enumerate() {
                for &index in &state.exits {
                    let edge = m.states.get(index as usize)?;
                    let Some((&one, [])) = edge.requires.split_first() else {
                        continue;
                    };
                    let c = m.conditions.get(one as usize)?;
                    if !matches!(c.test, Test::Control(pin, Compare::Eq, _) if pin==number_pin)
                        || c.invert
                        || !self.matches(c, &[])
                    {
                        continue;
                    }
                    let trans = self.node(edge.node)?;
                    if !matches!(trans.kind, Kind::Transition { .. }) {
                        continue;
                    }
                    let target = *trans.children.get(1)?;
                    if let Some(s) = self.select(target, Branch::Action)
                        && self.network.clips.get(&s.clip)?.starts_with(&prefix)
                    {
                        return Some(AttackRoute {
                            machine: n.id,
                            source: source as u16,
                            transition: edge.node,
                            state: target,
                            motion: code,
                            selection: s,
                        });
                    }
                }
            }
        }
        None
    }
    /// Enter a prevalidated attack only once Phase 7 accepts it. Use the
    /// existing action clock so rate changes cannot drift from hit detection.
    pub fn play_attack(
        &mut self,
        route: &AttackRoute,
        left: bool,
        frame: u32,
        seconds: f32,
        speed: f32,
    ) -> Option<&Playback> {
        let entering = frame == 0
            || self
                .playback
                .as_ref()
                .is_none_or(|p| p.selection.clip != route.selection.clip);
        if entering {
            self.playback = None;
            self.outgoing = None;
            self.attack_entry = self.dispatch_hand(route.machine, left);
            self.attack_entry?;
            self.set_float("AttackID_Category", (route.motion / 1_000_000) as f32);
            self.set_float("AttackID_Number", (route.motion % 1_000_000) as f32);
            self.states.insert(route.machine, route.source);
        }
        let p = self.step(
            route.machine,
            if entering { 0. } else { 1. / 60. },
            speed,
            &[],
        )?;
        if p.selection.clip != route.selection.clip {
            self.playback = None;
            return None;
        }
        let p = self.playback.as_mut()?;
        p.elapsed = seconds;
        p.normalized = (seconds / p.selection.seconds).clamp(0., 1.);
        p.complete = !p.selection.looping && p.normalized >= 1.;
        Some(p)
    }
    pub fn control(&self, id: u16) -> Option<Value> {
        self.controls.get(&id).copied()
    }
    fn guard_machine(&self) -> Option<u16> {
        let stance = self.pin("GuardStance")?;
        let motion = self.pin("GuardID_Number")?;
        // The global hand edge selects an entry state. Its number edge
        // selects the hand-specific guard machine, including mirror nodes.
        self.network.nodes.iter().find_map(|n| {
            let Kind::Machine(m) = &n.kind else {
                return None;
            };
            let edge = |s: &State, pin| {
                let &[idx] = s.requires.as_slice() else {
                    return None;
                };
                let c = m.conditions.get(idx as usize)?;
                if !matches!(c.test,Test::Control(id,Compare::Eq,_) if id==pin)
                    || !self.matches(c, &[])
                {
                    return None;
                }
                let [from, to] = self.node(s.node)?.children.as_slice() else {
                    return None;
                };
                Some((*from, *to))
            };
            let (_, start) = m.states.iter().find_map(|s| edge(s, stance))?;
            m.states
                .iter()
                .filter_map(|s| edge(s, motion))
                .find_map(|(from, to)| (from == start).then_some(to))
        })
    }
    pub fn guard(&self, recoil: bool) -> Option<Selection> {
        let cat = number(self.control(self.pin("GuardID_Category")?)?)? as u32;
        let code = number(self.control(self.pin("GuardID_Number")?)?)? as u32;
        let code = code.checked_add(if recoil { 10 } else { 0 })?;
        let category = self.pin("GuardID_Category")?;
        let prefix = format!("a{cat:02}_{:02}_{:04}_", code / 10000, code % 10000);
        let stance = self.pin("GuardStance")?;
        if number(self.control(stance)?)? == 0. {
            return self.switch_clip(category, &prefix);
        }
        let root = self.guard_machine()?;
        let mut pending = std::collections::VecDeque::from([root]);
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            let Some(n) = self.node(id) else { continue };
            if (recoil
                || self.node(n.parent).is_some_and(|p| {
                    p.inputs
                        .first()
                        .is_some_and(|x| Some(x.0) == self.pin("GuardSpeed"))
                }))
                && matches!(n.kind, Kind::Switch(_))
                && n.inputs.first().is_some_and(|p| p.0 == category)
                && let Some(s) = self.select(id, Branch::Stance)
                && self
                    .network
                    .clips
                    .get(&s.clip)
                    .is_some_and(|name| name.starts_with(&prefix))
            {
                return Some(s);
            }
            if !matches!(n.kind, Kind::Transition { .. }) {
                pending.extend(n.children.iter().copied())
            }
        }
        None
    }
    pub fn stance(&self, control: u16) -> Option<Selection> {
        let pose = number(*self.controls.get(&control)?)? as u32;
        let prefix = format!(
            "a{:02}_{:02}_{:04}_",
            pose / 10000,
            if Some(control) == self.pin("AttackStance_R_2Weapon") {
                45
            } else {
                pose / 100 % 100
            },
            pose % 100
        );
        self.switch_clip(control, &prefix).or_else(|| {
            (Some(control) == self.pin("AttackStance_L"))
                .then(|| {
                    self.switch_clip(
                        control,
                        &format!("a{:02}_42_{:04}_", pose / 10000, pose % 100),
                    )
                })
                .flatten()
        })
    }
    fn switch_clip(&self, control: u16, prefix: &str) -> Option<Selection> {
        self.network.nodes.iter().find_map(|n| {
            if !matches!(n.kind, Kind::Switch(_)) || n.inputs.first()?.0 != control {
                return None;
            }
            let s = self.select(n.id, Branch::Stance)?;
            self.network
                .clips
                .get(&s.clip)?
                .starts_with(prefix)
                .then_some(s)
        })
    }
}
pub struct WeaponGraphControlBridge;
impl WeaponGraphControlBridge {
    /// SotFS has paired rows with the same model and opener but different
    /// heavy attacks. Infer the off-hand variant only for an unambiguous
    /// pair. Do not replace the equipped item, its stats, or its costs.
    pub fn apply_left_variant(l: &mut PlayerLoadout, catalog: &InventoryCatalog) {
        let Some(w) = l.left[0].as_mut() else { return };
        if w.model != w.graph.category {
            return;
        }
        let mut variants = catalog.items(0).iter().filter_map(|item| {
            let Gear::Hand(v) = item.gear else {
                return None;
            };
            (v.model == w.model
                && v.class == w.class
                && v.graph.category.checked_sub(1) == Some(w.graph.category)
                && v.graph.weapon_type != w.graph.weapon_type
                && v.motions[0][..2] == w.motions[0][..2]
                && v.motions[0][2..4] != w.motions[0][2..4]
                && v.motions[1][..2] == w.motions[1][..2])
                .then_some(v)
        });
        if let (Some(v), None) = (variants.next(), variants.next()) {
            w.graph = v.graph;
            w.motions = v.motions;
            w.speeds = v.speeds;
            w.extra = v.extra;
        }
    }

    pub fn apply(r: &mut MorphemeRuntime, l: &PlayerLoadout) {
        let right = l.right[0].unwrap_or_else(|| l.unarmed()).graph.poses;
        let left = l.combat_left().graph.poses;
        let two = if l.stance() == WeaponStance::TwoHandedLeft {
            left[3]
        } else {
            right[2]
        };
        for (name, x) in [
            ("AttackStance_R", right[0]),
            ("AttackStance_L", left[1]),
            ("AttackStance_R_2Weapon", right[6]),
            ("AttackStance_L_2Weapon", left[7]),
            ("AttackStance_LR", two),
            (
                "TwoWeaponStance",
                2 * u32::from(l.stance() == WeaponStance::Powerstance),
            ),
        ] {
            r.set_float(name, x as f32)
        }
        r.set_float(
            "TwoHandStance",
            match l.stance() {
                WeaponStance::TwoHandedLeft => -1.,
                WeaponStance::TwoHandedRight => 1.,
                _ => 0.,
            },
        );
        r.set_float("GuardStance", 0.);
        let load = l.defense_and_load().1;
        r.set_float("LoadTotalWeight", load.equipped_weight);
        r.set_float("DodgeDistance", load.roll_distance_multiplier);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires DS2_GAME_DIR"]
    fn retail_network() {
        let v = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
        for name in ["c1000", "c0001"] {
            let bytes = v
                .read_decompressed(
                    &ds2_vfs::VfsPath::parse(&format!("morpheme4/chr/{name}.anibnd.dcx")).unwrap(),
                )
                .unwrap();
            let binder = ds2_formats::Bnd4Archive::parse(&bytes).unwrap();
            let raw = binder.entry_bytes_by_path(&format!("{name}.nmb")).unwrap();
            let g = MorphemeNetwork::parse(
                &ds2_formats::MorphemeBundle::parse_simple_bundle(&raw).unwrap(),
                &raw,
            )
            .unwrap();
            if name == "c0001" {
                let mut r = MorphemeRuntime::new(g.clone());
                for clip in [
                    5, 73, 39, 40, 947, 637, 620, 593, 592, 590, 767, 766, 764, 976, 658, 365, 459,
                    468, 513, 695, 705,
                ] {
                    let route = r.motion_route(clip).unwrap();
                    let p = r
                        .play_motion(&route, 0.1)
                        .unwrap_or_else(|| panic!("motion {clip}"));
                    assert_eq!(p.selection.clip, clip);
                }
                for left in [true, false] {
                    for style in [10, 20, 30] {
                        let swap = r.swap(left, style).expect("swap branch");
                        assert_eq!(swap.mirror, !left);
                        assert!(swap.enter > 0. && swap.exit > 0.);
                    }
                }
                for (cat, code) in [
                    (44, 320010),
                    (45, 320010),
                    (46, 320010),
                    (44, 340010),
                    (45, 340010),
                    (46, 340010),
                    (29, 330010),
                ] {
                    r.set(61, Value::Float(cat as f32));
                    r.set(62, Value::Float(code as f32));
                    let guard = r
                        .guard_route()
                        .unwrap_or_else(|| panic!("guard {cat} {code}"));
                    assert!(guard.breathe.looping);
                    assert!(guard.enter > 0. && guard.exit > 0.);
                }
            }
            let count = |f: fn(&Kind) -> bool| g.nodes.iter().filter(|n| f(&n.kind)).count();
            let machines = count(|k| matches!(k, Kind::Machine(_)));
            let controls = count(|k| matches!(k, Kind::Control(_)));
            println!(
                "{name} root {} nodes {} machines {machines} controls {controls} messages {} opaque {}",
                g.root,
                g.nodes.len(),
                g.messages.len(),
                count(|k| matches!(k, Kind::Opaque(_)))
            );
            assert!(machines > 0 && controls > 0);
            assert!(!g.contacts.is_empty());
            for ty in [105, 107, 108, 114] {
                assert!(
                    g.nodes
                        .iter()
                        .any(|n| n.type_id == ty
                            && matches!(n.kind, Kind::Blend(_) | Kind::Filter(_)))
                );
            }
        }
    }
    pub(super) fn synthetic() -> MorphemeRuntime {
        let machine = StateMachineDef {
            initial: 0,
            global: State::default(),
            states: vec![
                State {
                    node: 1,
                    exits: vec![3],
                    ..Default::default()
                },
                State {
                    node: 2,
                    exits: vec![4, 5],
                    ..Default::default()
                },
                State {
                    node: 3,
                    exits: vec![6],
                    ..Default::default()
                },
                State {
                    node: 4,
                    requires: vec![0],
                    ..Default::default()
                },
                State {
                    node: 5,
                    requires: vec![0, 1],
                    ..Default::default()
                },
                State {
                    node: 6,
                    requires: vec![2],
                    ..Default::default()
                },
                State {
                    node: 7,
                    requires: vec![2],
                    ..Default::default()
                },
            ],
            conditions: [Test::Message(9), Test::EventRange(10, 12), Test::AtEnd]
                .map(|test| Condition {
                    type_id: 0,
                    invert: false,
                    test,
                })
                .into(),
        };
        let leaf = |clip| Kind::Leaf {
            clip,
            seconds: 1.,
            looping: clip == 0,
        };
        let edge = || Kind::Transition {
            duration: 0.2,
            sync: false,
        };
        let kinds = [
            Kind::Machine(machine),
            leaf(0),
            Kind::Switch(vec![2., 3.]),
            leaf(3),
            edge(),
            edge(),
            edge(),
            edge(),
            leaf(1),
            leaf(2),
        ];
        let mut nodes: Vec<_> = kinds
            .into_iter()
            .enumerate()
            .map(|(i, kind)| NodeDef {
                id: i as u16,
                kind,
                name: String::new(),
                type_id: 0,
                flags: 0,
                parent: 0,
                inputs: vec![(28, 0)],
                children: match i {
                    2 => vec![8, 9],
                    4 => vec![1, 2],
                    5 => vec![2, 3],
                    6 => vec![2, 1],
                    7 => vec![3, 1],
                    _ => vec![],
                },
            })
            .collect();
        for (i, name) in [
            (28, "AttackID_Category"),
            (29, "AttackID_Number"),
            (53, "WeaponStorage_R"),
        ] {
            let mut n = nodes[1].clone();
            n.name = format!("ControlParameters|{name}");
            n.id = i;
            n.kind = Kind::Control(Value::Float(0.));
            nodes.push(n);
        }
        MorphemeRuntime::new(MorphemeNetwork {
            root: 0,
            nodes,
            messages: Default::default(),
            contacts: Default::default(),
            clips: Default::default(),
        })
    }
    #[test]
    fn startup_message_reaches_parallel_machine_and_advances() {
        let mut net = (*synthetic().network).clone();
        net.root = 1;
        net.nodes[10].name = "ControlParameters|StartUpCategory".into();
        net.messages.insert(9, "StartUp".into());
        let mut runtime = MorphemeRuntime::new(net);
        let root = runtime.network.root;
        let pose = runtime.enter_startup(3).unwrap();
        assert_eq!(pose.selection.clip, 2);
        assert_eq!(pose.elapsed, 0.);
        assert_eq!(runtime.step(root, 0.125, 1., &[]).unwrap().elapsed, 0.125);
        assert_eq!(runtime.enter_startup(0).unwrap().selection.clip, 0);
    }

    #[test]
    fn talk_returns_to_nonzero_startup() {
        let mut net = (*synthetic().network).clone();
        net.root = 1;
        net.nodes[10].name = "ControlParameters|StartUpCategory".into();
        net.nodes[11].name = "ControlParameters|NPCActionCategory".into();
        net.messages.insert(9, "StartUp".into());
        net.messages.insert(12, "NPCAction".into());
        let Kind::Machine(m) = &mut net.nodes[0].kind else {
            unreachable!()
        };
        m.conditions[1].test = Test::Message(12);
        m.states[4].requires = vec![1];
        m.states[2].exits.clear();
        let mut rt = MorphemeRuntime::new(net);
        assert_eq!(rt.enter_startup(3).unwrap().selection.clip, 2);
        for dt in [0., 1.1] {
            assert!(rt.trigger_talk_action(Some(87)));
            assert_eq!(rt.playback.as_ref().unwrap().selection.clip, 3);
            if dt == 0. {
                rt.return_to_startup_idle(3);
            } else {
                rt.step_npc(3, dt);
            }
            assert_eq!(rt.playback.as_ref().unwrap().selection.clip, 2);
        }
    }
    #[test]
    fn unmapped_startup_resets_to_idle() {
        let mut net = (*synthetic().network).clone();
        net.nodes[10].name = "ControlParameters|StartupType".into();
        net.nodes[0].kind = Kind::Switch(vec![0., 250.]);
        net.nodes[0].children = vec![1, 2];
        net.nodes[2].children.clear();
        let mut runtime = MorphemeRuntime::new(net);
        let idle = runtime.enter_startup(250).unwrap();
        assert_eq!(idle.selection.clip, 0);
        assert_eq!(idle.elapsed, 0.);
        assert!(matches!(runtime.control(28), Some(Value::Int(0))));
    }
    #[test]
    fn empty_hands_dispatch_attacks_and_parry_on_the_authored_clock() {
        use crate::{
            ActionState, CollisionWorld, LocomotionInput, PlayerCharacterController,
            melee::Sweep,
            timeact::{ActionTimeline, HitboxWindow, Window},
        };
        use glam::{Mat4, Vec3};
        let l = PlayerLoadout::default();
        for (left, parry) in [(false, false), (true, false), (true, true)] {
            let fist = if left {
                l.left_melee().unwrap()
            } else {
                l.combat_primary()
            };
            let code = if parry {
                fist.extra.left[2].0
            } else {
                fist.motions[0][0]
            };
            let mut net = (*synthetic().network).clone();
            // Entry accepts either hand. Control 29 selects the motion after dispatch.
            let Kind::Machine(m) = &mut net.nodes[0].kind else {
                unreachable!()
            };
            m.states[0].exits = vec![3, 4, 5];
            m.states[4].requires = vec![1];
            m.conditions[0].test =
                Test::Control(29, Compare::Eq, Value::Float((code % 1_000_000) as f32));
            m.conditions[1].test = Test::Message(7);
            m.conditions[2].test = Test::Message(8);
            net.messages = [(7, "Attack_R".into()), (8, "Attack_L".into())].into();
            net.clips
                .insert(1, format!("a01_01_{:04}_test.nsa", code % 10000));
            let mut r = MorphemeRuntime::new(net);
            WeaponGraphControlBridge::apply(&mut r, &l);
            let route = r.attack(code).unwrap();
            let clip = route.selection.clip as i32;
            assert!(route.selection.seconds > 0.);
            let window = Window {
                start: 2. / 60.,
                end: 4. / 60.,
            };
            let mut timeline = ActionTimeline {
                id: code,
                duration: route.selection.seconds,
                ..Default::default()
            };
            if parry {
                timeline.parries.push(window);
            } else {
                timeline.hits.push(HitboxWindow {
                    time: window,
                    selector: 0,
                });
            }
            let mut p = PlayerCharacterController::new(Vec3::Y, 100., l.defense_and_load().1);
            p.grounded = true;
            p.timelines = Arc::new([(clip, timeline)].into());
            p.parry_spec = parry.then_some(crate::defense::ShieldSpec {
                stamina_cost: fist.stamina,
                ..fist.guard
            });
            p.shield_clip = clip;
            p.moveset = fist.moveset(WeaponStance::OneHanded);
            p.moveset.r1_chain[0].clip = Some(clip);
            p.left_moveset = Some(p.moveset.clone());
            let mut input = LocomotionInput::default();
            let button = if parry {
                HandButton::L2
            } else if left {
                HandButton::L1
            } else {
                HandButton::R1
            };
            let d = ActionDispatchResolver {
                runtime: &r,
                timelines: &p.timelines,
            }
            .resolve(l.stance(), button, &fist, &fist)
            .unwrap();
            button.apply(l.stance(), d.kind, &mut input);
            let world = CollisionWorld::new();
            for frame in 0..5 {
                p.step_frame(&world, &input);
                input = Default::default();
                let state = p.playback_state;
                assert_eq!(p.action_clip(state), Some(clip));
                let sample = p.timeact_sample(state).unwrap();
                assert!(
                    r.play_attack(&route, left, frame, sample.now, sample.speed)
                        .is_some()
                );
                let active = (2..4).contains(&frame);
                if parry {
                    assert!(matches!(state, ActionState::Parry { .. }));
                    assert_eq!(state.is_parry_active(), active);
                    assert_eq!(sample.parry, active);
                } else {
                    assert_eq!(p.active_hands(), [active && !left, active && left]);
                    if active {
                        let socket = l.fist_sockets()[usize::from(left)].unwrap();
                        assert_eq!(socket, if left { 2 } else { 1 });
                        let sweep = Sweep::fist([Mat4::IDENTITY, Mat4::from_translation(Vec3::Z)]);
                        assert!(
                            sweep
                                .contact(Sweep::fist([Mat4::from_translation(Vec3::Z * 0.5); 2]))
                                .is_some()
                        );
                    }
                }
            }
            assert!(p.stamina < 100.);
        }
    }

    #[test]
    fn controls_progress_and_unsupported_conditions() {
        let mut r = synthetic();
        r.set(28, Value::Float(2.));
        r.set(5, Value::Int(-1));
        r.set(6, Value::Bool(true));
        let check = |r: &MorphemeRuntime, test, invert| {
            r.matches(
                &Condition {
                    type_id: 0,
                    test,
                    invert,
                },
                &[],
            )
        };
        for (op, expected) in [
            (Compare::Eq, false),
            (Compare::Ne, true),
            (Compare::Lt, true),
            (Compare::Le, true),
            (Compare::Gt, false),
            (Compare::Ge, false),
        ] {
            assert_eq!(
                check(&r, Test::Control(5, op, Value::Int(0)), false),
                expected
            );
        }
        assert!(check(
            &r,
            Test::Control(6, Compare::Eq, Value::Bool(false)),
            true
        ));
        assert!(!check(&r, Test::Unknown, true));
        r.request(9);
        r.step(0, 0., 1., &[]).unwrap();
        r.step(0, 0.25, 1., &[]).unwrap();
        assert!(check(&r, Test::Progress(0.25), false));
        assert!(!check(&r, Test::AtEnd, false));
        let n = Arc::make_mut(&mut r.network);
        n.nodes[2].children = vec![2, 2];
        assert!(r.step(0, 0., 1., &[]).is_none());
    }
    #[test]
    fn message_switch_cancel_and_return() {
        for category in [2, 3] {
            let mut r = synthetic();
            r.set(28, Value::Float(category as f32));
            assert_eq!(r.step(0, 2., 1., &[]).unwrap().selection.clip, 0);
            r.request(9);
            assert_eq!(r.step(0, 0., 1., &[]).unwrap().selection.clip, category - 1);
            r.request(9);
            let p = r.step(0, 0.1, 2., &[]).unwrap();
            assert_eq!((p.normalized, p.blend), (0.2, 0.5));
            assert_eq!(
                r.step(0, 0., 1., &[11]).unwrap().selection.clip,
                category - 1
            );
            r.request(9);
            assert_eq!(r.step(0, 0., 1., &[11]).unwrap().selection.clip, 3);
            assert_eq!(r.step(0, 1., 1., &[]).unwrap().selection.clip, 0);
        }
    }

    #[test]
    fn feather_preserves_motion_and_additive_composes() {
        use ds2_formats::morpheme::LocalPose;
        use glam::{Quat, Vec3};
        let mut r = synthetic();
        r.set(28, Value::Float(1.));
        for additive in [false, true] {
            Arc::make_mut(&mut r.network).nodes[2].kind = Kind::Blend(BlendDef {
                knots: vec![0., 1.],
                masks: vec![vec![0., 0.25, 1.]],
                sync: true,
                additive,
            });
            for phase in [0.2, 0.8] {
                let (p, count) = r
                    .evaluate(2, phase, |clip, t, _| {
                        let x = if clip == 1 { t } else { 1. };
                        Some(vec![
                            LocalPose {
                                translation: Vec3::X * x,
                                rotation: Quat::from_rotation_x(x)
                            };
                            3
                        ])
                    })
                    .unwrap();
                assert_eq!(count, 1);
                assert_eq!(p[0].translation.x, phase);
                let expected = if additive {
                    phase + 0.25
                } else {
                    phase * 0.75 + 0.25
                };
                assert!((p[1].translation.x - expected).abs() < 1e-5);
                assert!(
                    p[1].rotation
                        .abs_diff_eq(Quat::from_rotation_x(expected), 1e-5)
                );
            }
        }
    }
    #[test]
    fn nested_speed_and_wrapping_direction_preserve_filtered_channels() {
        use ds2_formats::morpheme::LocalPose;
        use glam::Vec3;
        let mut r = synthetic();
        let g = Arc::make_mut(&mut r.network);
        let axis = |knots| {
            Kind::Blend(BlendDef {
                knots,
                masks: vec![],
                sync: true,
                additive: false,
            })
        };
        // Idle and a circular two-direction walk. Suppress the walk's
        // first channel, so the idle transform must pass through.
        g.nodes[4].kind = axis(vec![0., 2.]);
        g.nodes[4].children = vec![1, 5];
        g.nodes[5].kind = Kind::Filter(vec![vec![0]]);
        g.nodes[5].children = vec![2];
        g.nodes[2].kind = axis(vec![-180., 0., 180.]);
        g.nodes[2].inputs = vec![(5, 0)];
        g.contacts.insert(0, vec![0.1, 0.7]);
        r.set(28, Value::Float(1.));
        for direction in [90., -270.] {
            r.set(5, Value::Float(direction));
            let (p, layers) = r
                .evaluate(4, 0.5, |clip, t, _| {
                    Some(vec![
                        LocalPose::at(Vec3::X * t),
                        LocalPose::at(Vec3::Y * clip as f32),
                    ])
                })
                .unwrap();
            assert_eq!(layers, 3);
            assert!((p[0].translation.x - 0.7).abs() < 1e-5);
            assert_eq!(p[1].translation.y, 0.75);
        }
    }

    #[test]
    fn synchronized_fade_samples_both_states() {
        use ds2_formats::morpheme::LocalPose;
        let mut r = synthetic();
        Arc::make_mut(&mut r.network).nodes[4].kind = Kind::Transition {
            duration: 0.2,
            sync: true,
        };
        r.set(28, Value::Float(2.));
        r.step(0, 0., 1., &[]).unwrap();
        r.request(9);
        assert_eq!(r.step(0, 0.25, 1., &[]).unwrap().elapsed, 0.25);
        r.step(0, 0.1, 1., &[]).unwrap();
        let (p, layers) = r
            .evaluate(0, 0.35, |clip, _, _| {
                Some(vec![LocalPose::at(glam::Vec3::X * clip as f32)])
            })
            .unwrap();
        assert_eq!(layers, 1);
        assert_eq!(p[0].translation.x, 0.5);
    }
    #[test]
    fn actor_messages_drive_idle_chase_attack_parry_riposte_getup() {
        let mut r = synthetic();
        let g = Arc::make_mut(&mut r.network);
        g.nodes.truncate(1);
        g.nodes[0].parent = u16::MAX;
        let mut states = Vec::new();
        let mut conditions = Vec::new();
        for i in 0..6u16 {
            states.push(State {
                node: i + 1,
                exits: vec![6 + i],
                ..Default::default()
            });
            conditions.push(Condition {
                type_id: 601,
                invert: false,
                test: Test::Message(100 + i as u32),
            });
            g.nodes.push(NodeDef {
                id: i + 1,
                name: String::new(),
                type_id: 104,
                flags: 0,
                parent: 0,
                children: vec![],
                inputs: vec![],
                kind: Kind::Leaf {
                    clip: i as u32,
                    looping: i < 2,
                    seconds: 1.,
                },
            });
        }
        for i in 0..6u16 {
            states.push(State {
                node: 7 + i,
                requires: vec![i],
                ..Default::default()
            });
            g.nodes.push(NodeDef {
                id: 7 + i,
                name: String::new(),
                type_id: 402,
                flags: 0,
                parent: 0,
                children: vec![i + 1, (i + 1) % 6 + 1],
                inputs: vec![],
                kind: Kind::Transition {
                    duration: 0.1,
                    sync: false,
                },
            });
        }
        g.nodes[0].children = states.iter().map(|s| s.node).collect();
        g.nodes[0].kind = Kind::Machine(StateMachineDef {
            initial: 0,
            states,
            conditions,
            global: State::default(),
        });
        for i in 0..6 {
            let route = r.motion_route(i).unwrap();
            assert_eq!(r.play_motion(&route, 0.).unwrap().selection.clip, i);
            r.request(100 + i);
            assert_eq!(r.step(0, 0.1, 1., &[]).unwrap().selection.clip, (i + 1) % 6);
        }
    }
}
