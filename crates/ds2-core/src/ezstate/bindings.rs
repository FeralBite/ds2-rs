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
    pub world: &'a mut EzStateWorld,
    pub(super) registry: &'a EsdBindingRegistry,
    pub(super) local: &'a mut Local,
    pub(super) data: &'a MapScripts,
    pub(super) debug: &'a mut EzStateDebugSummary,
}
pub(super) enum Condition {
    Flag(u32, bool),
    Group(i32),
    InMap(bool),
    Completed(u32, bool),
    Object(u32, i32),
    Examine(u32),
    Time(f32),
    Region(u32, u32, bool),
    Unsupported,
}
impl Host<'_> {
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
    fn unknown(&mut self, k: Syscall) {
        let count = self.debug.unhandled.entry(k).or_default();
        if *count == 0 {
            eprintln!("EZState unbound ({}, {})", k.0, k.1);
        }
        *count += 1;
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
        r.command(1, 132001, |h, a| {
            let start = arg(a, 0) as u32;
            let mut lines = VecDeque::new();
            if h.data.messages.contains_key(&start) {
                for (line, next) in h.data.messages.range(start..).map(|(_, v)| v) {
                    lines.push_back(line.clone());
                    if !next {
                        break;
                    }
                }
            }
            let d = h.dialogue();
            d.window = false;
            d.choices.clear();
            d.message = lines.pop_front();
            d.lines = lines;
        });
        r.command(1, 132002, |h, _| {
            h.world.dialogue = None;
        });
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
                    window: true,
                    ..Default::default()
                };
            });
        }
        r.query(0, 130421, |h, _| Int(h.local.result));
        for query in [130422, 130431] {
            r.query(0, query, |h, _| {
                Int(i32::from(
                    h.world
                        .dialogue
                        .as_ref()
                        .is_some_and(|d| d.window && d.message.is_some()),
                ))
            });
        }
        r.command(1, 130461, |h, a| {
            let choices = h
                .data
                .menus
                .get(&(arg(a, 3) as u32))
                .cloned()
                .unwrap_or_default();
            h.local.result = 0;
            let d = h.dialogue();
            d.message = None;
            d.window = false;
            d.choices = choices;
            d.selected = 0;
        });
        r.command(1, 130462, |h, _| {
            if let Some(d) = &mut h.world.dialogue {
                d.choices.clear()
            }
        });
        for id in [130463, 130464] {
            r.command(1, id, |h, _| h.local.result = 0);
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
