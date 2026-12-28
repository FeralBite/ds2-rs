use super::*;
use ds2_formats::esd::{EsdBytecode, EsdCommand, EsdCondition, EsdFile, EsdState};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EsdLocation {
    pub group: u32,
    pub state: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EsdDebugSnapshot {
    pub active: EsdLocation,
    pub call_depth: usize,
    pub elapsed_secs: f32,
    pub last_transition: Option<(EsdLocation, EsdLocation)>,
    pub last_command: Option<(i32, i32)>,
    pub finished: bool,
}

struct Frame {
    location: EsdLocation,
    elapsed: f32,
    entered: bool,
    evaluator: EsdEvaluator,
}
impl Frame {
    fn new(location: EsdLocation, args: Vec<EsdValue>) -> Self {
        Self {
            location,
            elapsed: 0.,
            entered: false,
            evaluator: EsdEvaluator {
                machine_args: args,
                ..Default::default()
            },
        }
    }
}

pub struct EsdMachine<'a> {
    file: &'a EsdFile,
    active: Frame,
    callers: Vec<Frame>,
    cache: HashMap<&'a [u8], EsdBytecode>,
    pub limits: EsdLimits,
    last_transition: Option<(EsdLocation, EsdLocation)>,
    last_command: Option<(i32, i32)>,
    result: Option<EsdValue>,
}

fn lookup(file: &EsdFile, at: EsdLocation) -> Result<&EsdState> {
    file.state_groups
        .get(&at.group)
        .ok_or(EsdVmError::MissingMachine(at.group))?
        .states
        .get(&at.state)
        .ok_or(EsdVmError::MissingState(at))
}

struct Tick<'h, H> {
    host: &'h mut H,
    ops: usize,
    transitions: usize,
}
impl<H> Tick<'_, H> {
    fn transition(&mut self) -> Result<()> {
        self.transitions = self
            .transitions
            .checked_sub(1)
            .ok_or(EsdVmError::TransitionLimit)?;
        Ok(())
    }
}

impl<'a> EsdMachine<'a> {
    pub fn new(file: &'a EsdFile, group: u32, state: u32) -> Result<Self> {
        let location = EsdLocation { group, state };
        lookup(file, location)?;
        Ok(Self {
            file,
            active: Frame::new(location, vec![]),
            callers: vec![],
            cache: HashMap::new(),
            limits: Default::default(),
            last_transition: None,
            last_command: None,
            result: None,
        })
    }
    pub fn with_args(mut self, args: Vec<EsdValue>) -> Self {
        self.active.evaluator.machine_args = args;
        self
    }
    pub fn result(&self) -> Option<&EsdValue> {
        self.result.as_ref()
    }
    pub fn snapshot(&self) -> EsdDebugSnapshot {
        EsdDebugSnapshot {
            active: self.active.location,
            elapsed_secs: self.active.elapsed,
            call_depth: self.callers.len(),
            last_command: self.last_command,
            last_transition: self.last_transition,
            finished: self.result.is_some(),
        }
    }
    fn eval(&mut self, raw: &'a [u8], tick: &mut Tick<impl EsdHost>) -> Result<EsdValue> {
        // Bound decode work even for malformed or unterminated string literals.
        if raw.len() > self.limits.max_ops.saturating_mul(16) {
            return Err(EsdVmError::OpLimit);
        }
        let code = match self.cache.entry(raw) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(EsdBytecode::decode(raw)?),
        };
        self.active
            .evaluator
            .run(code.ops(), tick.host, &mut tick.ops, self.limits.max_stack)
    }

    // Ordered depth-first search. Only the winning path runs pass commands.
    fn select(
        &mut self,
        conditions: &'a [EsdCondition],
        tick: &mut Tick<impl EsdHost>,
    ) -> Result<Vec<&'a EsdCondition>> {
        let mut levels = vec![conditions.iter()];
        let mut path = vec![];
        while let Some(level) = levels.last_mut() {
            let Some(c) = level.next() else {
                levels.pop();
                path.pop();
                continue;
            };
            if !self.eval(&c.evaluator, tick)?.truthy() {
                continue;
            }
            if c.target_state.is_some()
                || (c.subconditions.is_empty() && !c.pass_commands.is_empty())
            {
                path.push(c);
                return Ok(path);
            }
            path.push(c);
            levels.push(c.subconditions.iter());
        }
        Ok(vec![])
    }

    fn commands(
        &mut self,
        list: &'a [EsdCommand],
        tick: &mut Tick<impl EsdHost>,
    ) -> Result<(EsdControl, Vec<EsdValue>)> {
        for (i, c) in list.iter().enumerate() {
            spend(&mut tick.ops)?;
            let args = c
                .args
                .iter()
                .map(|arg| self.eval(arg, tick))
                .collect::<Result<Vec<_>>>()?;
            let control = tick.host.control(c.bank, c.id, &args)?;
            self.last_command = Some((c.bank, c.id));
            if control != EsdControl::Execute {
                if i + 1 != list.len() {
                    return Err(EsdVmError::InvalidControl);
                }
                tick.host.on_control(c.bank, c.id);
                return Ok((control, args));
            }
            tick.host.exec_command(c.bank, c.id, &args)?;
        }
        Ok((EsdControl::Execute, vec![]))
    }
    fn ordinary(&mut self, list: &'a [EsdCommand], tick: &mut Tick<impl EsdHost>) -> Result<()> {
        if self.commands(list, tick)?.0 != EsdControl::Execute {
            return Err(EsdVmError::InvalidControl);
        }
        Ok(())
    }

    /// Enter once, advance time and run while commands once, then follow
    /// immediate transitions until quiescent. Entry calls suspend the caller.
    /// A targetless return resumes its conditions without replaying entry.
    /// Host effects are not rolled back on error. Discard a faulted instance.
    pub fn step(&mut self, dt_secs: f32, host: &mut impl EsdHost) -> Result<()> {
        if !dt_secs.is_finite() || dt_secs < 0. {
            return Err(EsdVmError::InvalidTime);
        }
        if self.result.is_some() {
            return Ok(());
        }
        let mut tick = Tick {
            host,
            ops: self.limits.max_ops,
            transitions: self.limits.max_transitions_per_tick,
        };
        let mut advance = true;
        loop {
            let from = self.active.location;
            let state = lookup(self.file, from)?;
            tick.host
                .state_context(from, self.active.elapsed, !self.active.entered);
            if !self.active.entered {
                let (control, args) = self.commands(&state.entry_commands, &mut tick)?;
                self.active.entered = true;
                match control {
                    EsdControl::Call(to) => {
                        lookup(self.file, to)?;
                        tick.transition()?;
                        if self.callers.len() >= self.limits.max_call_depth {
                            return Err(EsdVmError::CallLimit);
                        }
                        self.callers
                            .push(std::mem::replace(&mut self.active, Frame::new(to, args)));
                        self.last_transition = Some((from, to));
                        continue;
                    }
                    EsdControl::Return(_) => return Err(EsdVmError::InvalidControl),
                    EsdControl::Execute => (),
                }
            }
            if advance {
                let elapsed = self.active.elapsed + dt_secs;
                if !elapsed.is_finite() {
                    return Err(EsdVmError::InvalidTime);
                }
                self.active.elapsed = elapsed;
                tick.host.state_context(from, elapsed, false);
                self.ordinary(&state.while_commands, &mut tick)?;
                advance = false;
            }
            let mut path = self.select(&state.conditions, &mut tick)?;
            let Some(leaf) = path.pop() else {
                return Ok(());
            };
            tick.transition()?;
            let target = leaf.target_state.map(|state| EsdLocation { state, ..from });
            if let Some(to) = target {
                lookup(self.file, to)?;
            }
            self.ordinary(&state.exit_commands, &mut tick)?;
            for parent in path {
                self.ordinary(&parent.pass_commands, &mut tick)?
            }
            match (target, self.commands(&leaf.pass_commands, &mut tick)?.0) {
                (Some(to), EsdControl::Execute) => {
                    self.active.location = to;
                    self.active.elapsed = 0.;
                    self.active.entered = false;
                    self.active.evaluator.child_result = None;
                }
                (None, EsdControl::Return(value)) => {
                    let Some(mut caller) = self.callers.pop() else {
                        self.result = Some(value);
                        return Ok(());
                    };
                    caller.evaluator.child_result = Some(value);
                    self.active = caller;
                }
                _ => return Err(EsdVmError::InvalidControl),
            }
            self.last_transition = Some((from, self.active.location));
        }
    }
}
