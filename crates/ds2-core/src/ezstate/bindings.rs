use super::*;
use EsdValue::Int;
pub(super) const CANCEL: i32 = 19;
type Handler<T> = Box<dyn Fn(&mut Host<'_>, &[EsdValue]) -> T>;
#[derive(Default)]
pub struct EsdBindingRegistry {
    pub query_bank: i32,
    queries: Map<Syscall, Handler<EsdValue>>,
    commands: Map<Syscall, Handler<()>>,
}
pub struct Host<'a> {
    pub character: Option<&'a mut CharacterState>,
    pub world: &'a mut EzStateWorld,
    pub(super) registry: &'a EsdBindingRegistry,
    pub(super) local: &'a mut Local,
    pub(super) data: &'a MapScripts,
    pub(super) debug: &'a mut EzStateDebugSummary,
}
pub(super) enum Condition {
    Flag(u32, bool),
    CompareValue(i32, u32, ValueOperand, i32),
    Group(i32),
    InMap(bool),
    Completed(u32, bool),
    Object(u32, i32),
    Examine(u32),
    Time(f32),
    Region(u32, u32, bool),
    ItemCount(u32, i32, i32),
    Souls(bool, i32, i32),
    Unsupported,
}
#[derive(Clone, Copy)]
pub(super) enum ValueOperand {
    Literal(i32),
    Variable(i32, u32),
}
fn compare<T: Ord>(lhs: T, rhs: T, op: i32) -> bool {
    match op {
        0 => lhs == rhs,
        1 => lhs != rhs,
        2 => lhs > rhs,
        3 => lhs >= rhs,
        4 => lhs < rhs,
        5 => lhs <= rhs,
        _ => false,
    }
}
impl Host<'_> {
    fn event_value(&self, kind: i32, id: u32) -> Option<i64> {
        match kind {
            0 => Some(self.world.globals.read(id)),
            1 => Some(self.world.variables.read(id)),
            _ => None,
        }
    }

    pub fn owner(&self) -> u32 {
        self.local.event.owner
    }
    fn add(&mut self, g: i32, c: Condition) {
        self.local.groups.entry(g).or_default().push(c);
    }
    // Nested references in modded groups may be cyclic. Limit both depth
    // and total visits, including repeated references to the same subgroup.
    fn group(&self, id: i32, depth: usize, budget: &mut usize) -> bool {
        if depth == 0 || *budget == 0 {
            return false;
        }
        *budget -= 1;
        let Some(list) = self.local.groups.get(&id) else {
            return false;
        };
        let check = |c: &Condition| self.check(c, depth - 1, budget);
        if id >= 8 {
            list.iter().all(check)
        } else {
            list.iter().any(check)
        }
    }
    fn check(&self, c: &Condition, depth: usize, budget: &mut usize) -> bool {
        let w = &self.world;
        match *c {
            Condition::ItemCount(id, n, op) => {
                let count = self.character.as_ref().map_or(0, |c| c.bag.count(id)) as i32;
                match op {
                    0 => count == n,
                    1 => count != n,
                    2 => count > n,
                    3 => count < n,
                    4 => count >= n,
                    5 => count <= n,
                    _ => false,
                }
            }
            Condition::Souls(memory, rhs, op) => {
                let Some(c) = self.character.as_ref() else {
                    return false;
                };
                let lhs = if memory {
                    c.wallet.soul_memory
                } else {
                    c.wallet.souls
                } as i128;
                let rhs = i128::from(rhs);
                compare(lhs, rhs, op)
            }
            Condition::CompareValue(kind, id, rhs, op) => {
                let Some(lhs) = self.event_value(kind, id) else {
                    return false;
                };
                let rhs = match rhs {
                    ValueOperand::Literal(n) => i64::from(n),
                    ValueOperand::Variable(k, i) => {
                        let Some(v) = self.event_value(k, i) else {
                            return false;
                        };
                        v
                    }
                };
                compare(lhs, rhs, op)
            }
            Condition::Group(id) => self.group(id, depth, budget),
            Condition::Flag(id, on) => (w.flags.read(id) != 0) == on,
            Condition::InMap(on) => on,
            Condition::Completed(id, on) => w.completed.contains(&id) == on,
            Condition::Object(id, state) => w.object_states.get(&id) == Some(&state),
            Condition::Examine(id) => {
                w.interaction == Some(self.local.event.id)
                    && self.local.guide.is_some_and(|g| g.0 == id)
            }
            Condition::Time(t) => self.local.elapsed >= t,
            Condition::Region(start, end, inside) if start <= end => {
                let mut regions = self.data.regions.range(start..=end).peekable();
                regions.peek().is_some()
                    && regions.any(|(_, &(origin, size, yaw))| {
                        let p = glam::Quat::from_rotation_y(-yaw) * (w.player - origin);
                        p.x.abs() <= size.x * 0.5
                            && p.z.abs() <= size.z * 0.5
                            && p.y >= 0.
                            && p.y <= size.y
                    }) == inside
            }
            _ => false,
        }
    }
    // Until character AI supplies the flag, acknowledge only an unambiguous
    // single-exit synchronization test. Query IDs precede arguments on the stack.
    fn sync_value(&self, slot: i32) -> Option<i32> {
        use ds2_formats::esd::{EsdBinaryOp, EsdOp::*, decode_bytecode};
        let at = self.local.last?;
        let state = self
            .data
            .file(self.local.event)?
            .state_groups
            .get(&at.group)?
            .states
            .get(&at.state)?;
        let [exit] = state.conditions.as_slice() else {
            return None;
        };
        if !exit.subconditions.is_empty() {
            return None;
        }
        let ops = decode_bytecode(&exit.evaluator).ok()?;
        if ops.contains(&PushInt(132004)) {
            return None;
        }
        ops.iter().enumerate().find_map(|(i, _)| match &ops[i..] {
            [
                PushInt(130371),
                PushInt(key),
                CallEnvQuery { argc: 1 },
                PushInt(value),
                BinaryOp(EsdBinaryOp::Equal),
                ..,
            ]
            | [
                PushInt(130371),
                PushInt(key),
                CallEnvQuery { argc: 1 },
                ContinueIfFalse,
                PushInt(value),
                BinaryOp(EsdBinaryOp::Equal),
                ..,
            ] if *key == slot => Some(*value),
            _ => None,
        })
    }
    fn unknown(&mut self, k: Syscall) {
        let count = self.debug.unhandled.entry(k).or_default();
        if *count == 0 {
            eprintln!("EZState unbound ({}, {})", k.0, k.1);
        }
        *count += 1;
    }
    fn set_talk_action(&mut self, action: Option<i32>) {
        let owner = self.owner();
        self.local.talk_action = action;
        if let Some(id) = action {
            self.world.talk_actions.insert(owner, id);
        } else {
            self.world.talk_actions.remove(&owner);
        }
        if let Some(d) = self.world.dialogue.as_mut().filter(|d| d.speaker == owner) {
            d.talk_anim_id = action.or_else(|| self.data.talk_animations.get(&d.line_id?).copied());
        }
    }
    fn dialogue(&mut self) -> &mut Dialogue {
        let speaker = self.owner();
        self.world.dialogue.get_or_insert_with(|| Dialogue {
            speaker,
            ..Default::default()
        })
    }
}
fn arg(a: &[EsdValue], i: usize) -> i32 {
    if let Some(Int(x)) = a.get(i) { *x } else { 0 }
}
fn number(v: &EsdValue) -> f32 {
    match v {
        Int(x) => *x as f32,
        EsdValue::Float(x) => *x,
        EsdValue::Double(x) => *x as f32,
        _ => 0.,
    }
}
impl EsdBindingRegistry {
    pub fn query(
        &mut self,
        bank: i32,
        id: i32,
        f: impl Fn(&mut Host<'_>, &[EsdValue]) -> EsdValue + 'static,
    ) {
        self.queries.insert((bank, id), Box::new(f));
    }
    pub fn command(
        &mut self,
        bank: i32,
        id: i32,
        f: impl Fn(&mut Host<'_>, &[EsdValue]) + 'static,
    ) {
        self.commands.insert((bank, id), Box::new(f));
    }
    pub fn retail() -> Self {
        let mut r = Self::default();
        r.register_world();
        r.query(0, 3, |h, _| EsdValue::Float(h.local.elapsed));
        r.query(0, 4, |_, a| a.first().cloned().unwrap_or(Int(0)));
        r.query(0, 130031, |h, a| {
            Int(i32::from(h.world.completed.contains(&(arg(a, 0) as u32))))
        });
        r.query(
            0,
            6,
            |h, a| Int(h.world.flags.read(arg(a, 0) as u32) as i32),
        );
        r.command(1, 130101, |h, a| {
            if let [Int(id), Int(value)] = a
                && *id != 0
            {
                h.world.flags.write(*id as u32, i64::from(*value));
            }
        });
        r.command(1, 130123, |h, a| {
            if let [Int(id), Int(delta)] = a {
                let id = *id as u32;
                let old = h.world.variables.read(id);
                h.world
                    .variables
                    .write(id, old.wrapping_add(i64::from(*delta)));
            }
        });
        r.command(1, 130131, |h, a| {
            if let [Int(lo), Int(hi), Int(value)] = a
                && (*lo as u32) <= (*hi as u32)
            {
                for &id in h
                    .data
                    .flag_list
                    .range(*lo as u32..=*hi as u32)
                    .map(|(_, v)| v)
                {
                    h.world.flags.write(id, i64::from(*value));
                }
            }
        });
        for id in [130121, 130122] {
            r.query(0, id, move |h, a| {
                Int(if id == 130121 {
                    &h.world.variables
                } else {
                    &h.world.globals
                }
                .read(arg(a, 0) as u32) as i32)
            });
            r.command(1, id, move |h, a| {
                if let [Int(k), Int(v)] = a {
                    let store = if id == 130121 {
                        &mut h.world.variables
                    } else {
                        &mut h.world.globals
                    };
                    store.write(*k as u32, i64::from(*v));
                }
            });
        }
        r.command(1, 130124, |h, a| {
            if let [Int(id), Int(delta)] = a {
                let id = *id as u32;
                let g = &mut h.world.globals;
                g.write(id, g.read(id).saturating_add(i64::from(*delta)));
            }
        });
        r.command(1, 140311, |h, a| {
            if let [Int(group), Int(kind), Int(id), Int(n), Int(op)] = a {
                h.add(
                    *group,
                    Condition::CompareValue(*kind, *id as u32, ValueOperand::Literal(*n), *op),
                );
            }
        });
        r.command(1, 140321, |h, a| {
            if let [
                Int(group),
                Int(kind),
                Int(id),
                Int(other),
                Int(rhs),
                Int(op),
            ] = a
            {
                h.add(
                    *group,
                    Condition::CompareValue(
                        *kind,
                        *id as u32,
                        ValueOperand::Variable(*other, *rhs as u32),
                        *op,
                    ),
                );
            }
        });
        r.command(1, 130001, |h, _| h.local.done = true);
        r.command(1, 130002, |h, _| h.local.restart = true);
        r.command(1, 140301, |h, a| {
            if let [Int(g), Int(id), Int(value)] = a {
                h.add(*g, Condition::Flag(*id as u32, *value != 0));
            }
        });
        r.command(1, 140402, |h, a| {
            if let [Int(g), Int(on), Int(0)] = a {
                h.add(*g, Condition::InMap(*on != 0));
            }
        });
        r.command(1, 140501, |h, a| {
            if let [Int(g), Int(id), Int(value), Int(0)] = a {
                h.add(*g, Condition::Completed(*id as u32, *value != 0));
            }
        });
        r.command(1, 140511, |h, a| {
            if let [Int(g), seconds, Int(2 | 3), _] = a {
                h.add(*g, Condition::Time(number(seconds)));
            }
        });
        r.command(1, 140132, |h, a| {
            if let [Int(g), Int(lo), Int(hi), Int(value)] = a {
                h.add(*g, Condition::Region(*lo as u32, *hi as u32, *value != 0));
            }
        });
        r.command(1, 131635, |h, a| {
            if let [Int(state)] = a {
                h.world.object_states.insert(h.owner(), *state);
            }
        });
        r.command(1, 131636, |h, a| {
            if let [Int(id), Int(state)] = a {
                h.world.object_states.insert(*id as u32, *state);
            }
        });
        r.command(1, 140201, |h, a| {
            if let [Int(g), Int(id), Int(state), Int(0)] = a {
                h.add(*g, Condition::Object(*id as u32, *state));
            }
        });
        r.command(1, 140205, |h, a| {
            if let [Int(g), Int(id)] = a {
                let id = *id as u32;
                if let Some(key) = h.data.object_guides.get(&id) {
                    h.local.guide.get_or_insert((id, *key));
                }
                h.add(*g, Condition::Examine(id));
            }
        });
        r.command(1, 140001, |h, a| {
            if let [Int(parent), Int(child)] = a {
                h.add(*parent, Condition::Group(*child));
            }
        });
        r.query(0, 140001, |h, a| {
            let mut budget = 256;
            Int(i32::from(h.group(arg(a, 0), 32, &mut budget)))
        });
        r.command(1, 130408, |h, a| {
            if let [_, Int(key)] = a {
                h.local.guide = Some((h.owner(), *key as u32))
            }
        });
        r.command(1, 130407, |h, _| h.local.guide = None);
        r.query(0, 132003, |h, _| {
            Int(i32::from(h.world.interaction == Some(h.local.event.id)))
        });
        r.command(1, 132301, |h, a| {
            let id = arg(a, 0);
            h.set_talk_action((id >= 0).then_some(id));
        });
        r.command(1, 132303, |h, _| h.set_talk_action(None));
        r.query(0, 130341, |h, a| {
            Int(i32::from(h.local.talk_action == Some(arg(a, 0))))
        });
        r.command(1, 132001, |h, a| {
            let start = arg(a, 0) as u32;
            let mut lines = VecDeque::new();
            if h.data.messages.contains_key(&start) {
                for (&id, (line, next)) in h.data.messages.range(start..) {
                    lines.push_back((id, line.clone()));
                    if !next {
                        break;
                    }
                }
            }
            let action = h.local.talk_action;
            let data = h.data;
            let d = h.dialogue();
            d.kind = WindowKind::None;
            d.max_distance = [a.get(2), a.get(1)]
                .into_iter()
                .flatten()
                .map(number)
                .find(|&d| d > 0.);
            d.selected = 0;
            d.choices.clear();
            d.lines = lines;
            d.advance(data, action);
        });
        for id in [132002, 130404] {
            r.command(1, id, |h, _| {
                h.set_talk_action(None);
                h.world.dialogue = None;
            });
        }
        r.query(0, 132002, |h, _| {
            Int(i32::from(
                h.world
                    .dialogue
                    .as_ref()
                    .is_none_or(|d| d.message.is_none()),
            ))
        });
        // Modal FE windows are separate from the persistent NPC list.
        for command in [130441, 130443] {
            r.command(1, command, move |h, a| {
                let message = h.data.windows.get(&(arg(a, 0) as u32)).cloned();
                let choices = if command == 130441 {
                    h.data.answers.clone()
                } else {
                    vec![]
                };
                h.local.result = 0;
                let speaker = h.owner();
                *h.dialogue() = Dialogue {
                    speaker,
                    message,
                    choices,
                    kind: WindowKind::Modal,
                    ..Default::default()
                };
            });
        }
        r.query(0, 130421, |h, _| Int(h.local.result));
        for query in [130422, 130431] {
            r.query(0, query, |h, _| {
                Int(i32::from(h.world.dialogue.as_ref().is_some_and(|d| {
                    d.kind == WindowKind::Modal && d.message.is_some()
                })))
            });
        }
        r.command(1, 130461, |h, a| {
            h.local.npc_event_id = Some(arg(a, 3) as u32);
            let choices = h
                .data
                .menus
                .get(&(arg(a, 3) as u32))
                .cloned()
                .unwrap_or_default();
            h.local.result = 0;
            let d = h.dialogue();
            d.message = None;
            d.line_id = None;
            d.talk_anim_id = None;
            d.kind = WindowKind::None;
            d.max_distance = a.first().map(number).filter(|&r| r > 0.);
            d.choices = choices;
            d.selected = 0;
        });
        r.command(1, 130462, |h, _| {
            h.local.npc_event_id = None;
            if let Some(d) = &mut h.world.dialogue {
                d.choices.clear()
            }
        });
        r.command(1, 130463, |h, _| {
            h.local.result = 0;
            h.local.usage_result = 0;
        });
        r.command(1, 130464, |h, _| h.local.result = 0);
        r.command(1, 130465, |h, _| h.local.usage_result = 0);
        r.query(0, 130453, |h, _| Int(h.local.usage_result));
        r.command(1, 130455, |h, a| {
            h.world.service = (arg(a, 2) == 1).then(|| ActiveServiceMenu {
                event_id: h.local.event.id,
                speaker: h.owner(),
                kind: ServiceMenuKind::LevelUp,
                max_distance: h
                    .data
                    .guides
                    .get(&(arg(a, 1) as u32))
                    .map(|g| g.1)
                    .filter(|&r| r > 0.),
            });
        });
        r.query(0, 130434, |h, _| {
            Int(i32::from(
                h.world
                    .service
                    .is_some_and(|s| s.kind == ServiceMenuKind::LevelUp),
            ))
        });
        r.query(0, 130371, |h, a| {
            let [Int(slot)] = a else { return Int(0) };
            Int(h
                .world
                .own_ezstate_flags
                .get(&(h.owner(), *slot))
                .copied()
                .or_else(|| h.sync_value(*slot))
                .unwrap_or_default())
        });
        r.query(0, 132211, |h, _| {
            Int(h
                .character
                .as_ref()
                .map_or(0, |c| c.wallet.souls)
                .min(i32::MAX as u64) as i32)
        });
        r.query(0, 132212, |h, _| {
            Int(h
                .character
                .as_ref()
                .map_or(0, |c| c.wallet.soul_memory)
                .min(i32::MAX as u64) as i32)
        });
        r.command(1, 132211, |h, a| {
            let Some(c) = h.character.as_mut() else {
                return;
            };
            let delta = arg(a, 0);
            if delta < 0 {
                c.wallet
                    .deduct_souls_saturating(delta.unsigned_abs().into())
            } else {
                c.grant_souls(delta as u64)
            }
        });
        for (id, memory) in [(140701, false), (140702, true)] {
            r.command(1, id, move |h, a| {
                if let [Int(group), Int(rhs), Int(op), ..] = a {
                    h.add(*group, Condition::Souls(memory, *rhs, *op));
                }
            });
        }
        r.query(0, 130451, |h, _| {
            Int(i32::from(
                h.world
                    .dialogue
                    .as_ref()
                    .is_some_and(|d| !d.choices.is_empty()),
            ))
        });
        r.query(0, 130452, |h, _| Int(h.local.result));
        r
    }
}
impl EsdHost for Host<'_> {
    fn state_context(&mut self, at: EsdLocation, elapsed: f32, entering: bool) {
        self.local.elapsed = elapsed;
        if entering {
            self.local.groups.clear();
            if !self.local.event.talk
                && self
                    .local
                    .guide
                    .is_some_and(|g| self.data.object_guides.get(&g.0) == Some(&g.1))
            {
                self.local.guide = None;
            }
        }
        if let Some(from) = self.local.last.replace(at)
            && from != at
        {
            if self.debug.transitions.len() >= 16 {
                self.debug.transitions.pop_front();
            }
            self.debug
                .transitions
                .push_back((self.local.event.id, from, at));
        }
    }
    fn on_control(&mut self, b: i32, id: i32) {
        *self.debug.hits.entry((b, id)).or_default() += 1;
    }
    fn function_bank(&self) -> i32 {
        self.registry.query_bank
    }
    fn eval_function(&mut self, b: i32, id: i32, a: &[EsdValue]) -> Result<EsdValue, EsdVmError> {
        *self.debug.hits.entry((b, id)).or_default() += 1;
        Ok(if let Some(f) = self.registry.queries.get(&(b, id)) {
            f(self, a)
        } else {
            self.unknown((b, id));
            Int(0)
        })
    }
    fn exec_command(&mut self, b: i32, id: i32, a: &[EsdValue]) -> Result<(), EsdVmError> {
        *self.debug.hits.entry((b, id)).or_default() += 1;
        if let Some(f) = self.registry.commands.get(&(b, id)) {
            f(self, a)
        } else if b == 5 && self.registry.commands.contains_key(&(1, id)) {
            if let Some((cond, args)) = a.split_first()
                && cond.truthy()
            {
                self.exec_command(1, id, args)?;
            }
        } else {
            self.unknown((b, id));
            if b == 1 && (140000..141000).contains(&id) {
                self.add(arg(a, 0), Condition::Unsupported);
            }
        }
        Ok(())
    }
    fn control(&self, b: i32, id: i32, a: &[EsdValue]) -> Result<EsdControl, EsdVmError> {
        if self.registry.commands.contains_key(&(b, id)) {
            return Ok(EsdControl::Execute);
        }
        Ok(match (b, id, a) {
            (6, group, _)
                if self
                    .data
                    .file(self.local.event)
                    .is_some_and(|f| f.state_groups.contains_key(&(group as u32))) =>
            {
                EsdControl::Call(EsdLocation {
                    group: group as u32,
                    state: 0,
                })
            }
            (7, -1, [v]) => EsdControl::Return(v.clone()),
            _ => EsdControl::Execute,
        })
    }
}

impl Local {
    fn random(&mut self) -> u32 {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        self.rng
    }
}

impl Host<'_> {
    fn item_label(&self, id: u32) -> Label {
        self.data
            .item_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| Label {
                id,
                text: format!("Item {id}"),
            })
    }
    fn banner(&mut self, kind: WindowKind, message: Label, max_distance: Option<f32>) {
        self.world.dialogue = Some(Dialogue {
            speaker: self.owner(),
            kind,
            message: Some(message),
            max_distance,
            ..Default::default()
        });
    }
    fn award(&mut self, a: &[EsdValue]) {
        let id = arg(a, 0) as u32;
        let times = arg(a, 1).max(1) as u32;
        let grants = if let Some(lot) = self.data.item_lots.get(&id) {
            lot.resolve_grants(times, || self.local.random())
        } else if self.data.items.contains_key(&id) {
            vec![(id, times)]
        } else {
            return;
        };
        let mut labels = vec![];
        for (item, n) in grants {
            let added = self
                .character
                .as_mut()
                .map_or(0, |c| c.acquire(item, n, &self.data.items));
            if added > 0 {
                let mut line = self.item_label(item);
                if added > 1 {
                    line.text.push_str(&format!(" ×{added}"))
                }
                labels.push(line);
            }
        }
        if let Some(mut first) = labels.first().cloned() {
            for other in &labels[1..] {
                first.text.push('\n');
                first.text.push_str(&other.text)
            }
            self.banner(WindowKind::ItemAward, first, None);
        }
    }
}
impl EsdBindingRegistry {
    fn register_world(&mut self) {
        self.command(1, 1, |h, a| {
            let (x, y) = (i64::from(arg(a, 1)), i64::from(arg(a, 2)));
            let roll = x.min(y) + i64::from(h.local.random()) % (x.abs_diff(y) as i64 + 1);
            if let Some(v) = h.local.rand_slots.get_mut(arg(a, 0) as usize) {
                *v = roll as i32
            }
        });
        self.query(0, 1, |h, a| {
            Int(h
                .local
                .rand_slots
                .get(arg(a, 0) as usize)
                .copied()
                .unwrap_or(0))
        });
        self.command(1, 131602, |h, a| {
            h.world.unlock_infos.insert(
                h.owner(),
                UnlockInfo {
                    slot: arg(a, 0),
                    item_id: arg(a, 1) as u32,
                    open_text: arg(a, 2) as u32,
                    locked_text: arg(a, 3) as u32,
                    flag_id: arg(a, 4) as u32,
                },
            );
        });
        for id in [131638, 131630] {
            self.command(1, id, |h, a| {
                let obj = arg(a, 0) as u32;
                if arg(a, 1) != 0 {
                    h.world.disabled_guides.insert(obj);
                } else {
                    h.world.disabled_guides.remove(&obj);
                }
            });
        }
        self.command(1, 131641, |h, a| {
            h.world
                .object_attachments
                .insert(arg(a, 2) as u32, (arg(a, 0) as u32, arg(a, 1)));
        });
        self.query(0, 131001, |h, a| {
            Int(h
                .data
                .common_ints
                .get(&(arg(a, 0) as u32))
                .copied()
                .unwrap_or_default())
        });
        self.query(0, 131002, |h, a| {
            EsdValue::Float(
                h.data
                    .common_floats
                    .get(&(arg(a, 0) as u32))
                    .copied()
                    .unwrap_or_default(),
            )
        });
        self.query(0, 132251, |h, a| {
            Int(h
                .data
                .npc_info
                .get(&(arg(a, 0) as u32))
                .and_then(|r| r.get(arg(a, 1) as usize))
                .copied()
                .unwrap_or_default())
        });
        self.query(0, 130201, |h, _| {
            EsdValue::Float(
                h.data
                    .origin(h.local.event)
                    .map_or(0., |p| h.world.player.distance(*p)),
            )
        });
        self.query(0, 132202, |_, _| Int(1));
        self.query(0, 130301, |_, _| Int(100));
        self.query(0, 130302, |_, _| EsdValue::Float(1.));
        for id in [130602, 130311, 130321] {
            self.query(0, id, |_, _| Int(0));
        }
        self.command(1, 130431, |_, _| {});
        self.query(0, 131401, |h, a| {
            Int(h
                .character
                .as_ref()
                .map_or(0, |c| c.bag.count(arg(a, 0) as u32)) as i32)
        });
        self.query(0, 131402, |h, a| {
            Int(h.character.as_ref().is_some_and(|c| {
                c.bag
                    .can_add(arg(a, 0) as u32, arg(a, 1).max(0) as u32, &h.data.items)
            }) as i32)
        });
        self.query(0, 131403, |h, a| {
            Int(h
                .character
                .as_ref()
                .map_or(0, |c| c.equipped_count(arg(a, 0) as u32)) as i32)
        });
        self.query(0, 131431, |h, a| {
            let times = arg(a, 1).max(1) as u32;
            Int(h
                .data
                .item_lots
                .get(&(arg(a, 0) as u32))
                .is_some_and(|lot| {
                    let mut entries = lot.entries().peekable();
                    entries.peek().is_some()
                        && entries.all(|(id, n, _)| {
                            h.character.as_ref().is_some_and(|c| {
                                c.bag.can_add(id, n.saturating_mul(times), &h.data.items)
                            })
                        })
                }) as i32)
        });
        self.command(1, 131401, |h, a| {
            if let Some(c) = h.character.as_mut() {
                c.remove(arg(a, 0) as u32, arg(a, 1).max(0) as u32);
            }
        });
        self.command(1, 140801, |h, a| {
            h.add(
                arg(a, 0),
                Condition::ItemCount(arg(a, 1) as u32, arg(a, 2), arg(a, 3)),
            )
        });
        self.command(1, 131421, |h, _| {
            if let Some(c) = h.character.as_mut() {
                c.bag.strengthen_flask();
            }
        });
        self.query(0, 131421, |h, _| {
            Int(h
                .character
                .as_ref()
                .is_some_and(|c| c.bag.flask_at_max_strength()) as i32)
        });
        self.command(1, 131402, |h, a| h.award(a));
        self.command(1, 130494, |h, a| {
            let id = arg(a, 0) as u32;
            let item = h
                .data
                .item_lots
                .get(&id)
                .and_then(|lot| lot.entries().next())
                .map_or(id, |e| e.0);
            let range = arg(a, 2);
            let limit = h
                .data
                .guides
                .get(&(range as u32))
                .map(|g| g.1)
                .filter(|&r| range > 0 && r > 0.);
            h.banner(WindowKind::AwardFailed, h.item_label(item), limit)
        });
        self.command(1, 130447, |h, a| {
            if let Some(message) = h.data.windows.get(&(arg(a, 0) as u32)) {
                h.banner(WindowKind::EventMsg, message.clone(), None)
            }
        });
        for (query, kind) in [
            (130412, WindowKind::ItemAward),
            (130413, WindowKind::AwardFailed),
            (130432, WindowKind::EventMsg),
        ] {
            self.query(0, query, move |h, _| {
                Int(h
                    .world
                    .dialogue
                    .as_ref()
                    .is_some_and(|d| d.kind == kind && d.message.is_some())
                    as i32)
            });
        }
    }
}
