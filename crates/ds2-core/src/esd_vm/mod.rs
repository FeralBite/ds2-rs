//! EZState execution over parsed files. All game bindings belong to the host.
use ds2_formats::esd::{EsdBinaryOp as B, EsdOp, EsdUnaryOp as U};
use thiserror::Error;
mod machine;
pub use machine::{EsdDebugSnapshot, EsdLocation, EsdMachine};
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum EsdValue {
    #[default]
    Null,
    Int(i32),
    Float(f32),
    Double(f64),
    String(String),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EsdVmError {
    #[error("operand stack underflow")]
    StackUnderflow,
    #[error("operand stack overflow")]
    StackOverflow,
    #[error("invalid result stack size {0}")]
    InvalidStack(usize),
    #[error("invalid register {0}")]
    InvalidRegister(u8),
    #[error("invalid argument {0}")]
    InvalidArgument(i32),
    #[error("invalid operand type")]
    TypeMismatch,
    #[error("division by zero")]
    DivisionByZero,
    #[error("integer overflow")]
    Overflow,
    #[error("unknown opcode {0:#x}")]
    UnknownOpcode(u8),
    #[error(transparent)]
    Decode(#[from] ds2_formats::FormatError),
    #[error("missing machine {0}")]
    MissingMachine(u32),
    #[error("missing state {0:?}")]
    MissingState(EsdLocation),
    #[error("operation budget exhausted")]
    OpLimit,
    #[error("transition budget exhausted")]
    TransitionLimit,
    #[error("machine call depth exceeded")]
    CallLimit,
    #[error("invalid machine control command position")]
    InvalidControl,
    #[error("invalid elapsed time")]
    InvalidTime,
    #[error("host error: {0}")]
    Host(String),
}
type Result<T> = std::result::Result<T, EsdVmError>;

/// The host identifies control commands by its own bindings. Calls forward
/// the evaluated arguments. Returns publish a value to the suspended caller.
#[derive(Debug, PartialEq)]
pub enum EsdControl {
    Execute,
    Call(EsdLocation),
    Return(EsdValue),
}

pub trait EsdHost {
    /// State-local context, including immediate transitions within a single step.
    fn state_context(&mut self, _at: EsdLocation, _elapsed: f32, _entering: bool) {}
    /// Observe VM control flow separately from ordinary commands.
    fn on_control(&mut self, _bank: i32, _id: i32) {}
    /// Query opcodes encode only a function ID. Supply its namespace here.
    fn function_bank(&self) -> i32;
    fn eval_function(&mut self, bank: i32, func_id: i32, args: &[EsdValue]) -> Result<EsdValue>;
    fn exec_command(&mut self, bank: i32, cmd_id: i32, args: &[EsdValue]) -> Result<()>;
    fn control(&self, _bank: i32, _cmd_id: i32, _args: &[EsdValue]) -> Result<EsdControl> {
        Ok(EsdControl::Execute)
    }
    fn event_arg(&mut self, index: i32) -> Result<EsdValue> {
        Err(EsdVmError::InvalidArgument(index))
    }
    fn machine_property(&mut self, property: u8) -> Result<EsdValue> {
        Err(EsdVmError::Host(format!(
            "unbound machine property {property}"
        )))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EsdLimits {
    /// Shared by all expressions and commands in a tick.
    pub max_ops: usize,
    pub max_stack: usize,
    pub max_transitions_per_tick: usize,
    pub max_call_depth: usize,
}
impl Default for EsdLimits {
    fn default() -> Self {
        Self {
            max_ops: 65536,
            max_stack: 256,
            max_transitions_per_tick: 128,
            max_call_depth: 64,
        }
    }
}

impl EsdValue {
    pub fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Int(n) => *n != 0,
            Self::Float(n) => *n != 0.,
            Self::Double(n) => *n != 0.,
            Self::String(s) => !s.is_empty(),
        }
    }
    fn int(&self) -> Result<i32> {
        if let Self::Int(n) = self {
            Ok(*n)
        } else {
            Err(EsdVmError::TypeMismatch)
        }
    }
    fn number(&self) -> Result<f64> {
        match self {
            Self::Int(n) => Ok((*n).into()),
            Self::Float(n) => Ok((*n).into()),
            Self::Double(n) => Ok(*n),
            _ => Err(EsdVmError::TypeMismatch),
        }
    }
    fn boolean(b: bool) -> Self {
        Self::Int(i32::from(b))
    }
    fn unary(self, op: U) -> Result<Self> {
        use EsdValue::*;
        Ok(match op {
            U::Negate | U::Abs => {
                let neg = op == U::Negate;
                match self {
                    Int(i) => Int(if neg {
                        i.checked_neg()
                    } else {
                        i.checked_abs()
                    }
                    .ok_or(EsdVmError::Overflow)?),
                    Float(f) => Float(if neg { -f } else { f.abs() }),
                    Double(d) => Double(if neg { -d } else { d.abs() }),
                    _ => return Err(EsdVmError::TypeMismatch),
                }
            }
            U::LogicalNot => Self::boolean(!self.truthy()),
            U::LessZero => Self::boolean(self.number()? < 0.),
            U::GreaterZero => Self::boolean(self.number()? > 0.),
            U::LessEqualZero => Self::boolean(self.number()? <= 0.),
            U::GreaterEqualZero => Self::boolean(self.number()? >= 0.),
            U::EqualZero => Self::boolean(self.number()? == 0.),
            U::NotEqualZero => Self::boolean(self.number()? != 0.),
        })
    }
    // Mixed operands widen to f64, which represents every i32 and f32 exactly.
    fn binary(self, op: B, rhs: Self) -> Result<Self> {
        use EsdValue::*;
        Ok(match op {
            B::LogicalAnd => Self::boolean(self.truthy() && rhs.truthy()),
            B::LogicalOr => Self::boolean(self.truthy() || rhs.truthy()),
            B::Equal | B::NotEqual => {
                let equal = match (self.number(), rhs.number()) {
                    (Ok(a), Ok(b)) => a == b,
                    _ => self == rhs,
                };
                Self::boolean(equal == (op == B::Equal))
            }
            B::Less => Self::boolean(self.number()? < rhs.number()?),
            B::Greater => Self::boolean(self.number()? > rhs.number()?),
            B::LessEqual => Self::boolean(self.number()? <= rhs.number()?),
            B::GreaterEqual => Self::boolean(self.number()? >= rhs.number()?),
            B::Add | B::Sub | B::Mul | B::Div => {
                if op == B::Div && rhs.number()? == 0. {
                    return Err(EsdVmError::DivisionByZero);
                }
                if let (Int(a), Int(b)) = (&self, &rhs) {
                    Int(match op {
                        B::Add => a.checked_add(*b),
                        B::Sub => a.checked_sub(*b),
                        B::Mul => a.checked_mul(*b),
                        _ => a.checked_div(*b),
                    }
                    .ok_or(EsdVmError::Overflow)?)
                } else {
                    let (a, b) = (self.number()?, rhs.number()?);
                    let n = match op {
                        B::Add => a + b,
                        B::Sub => a - b,
                        B::Mul => a * b,
                        _ => a / b,
                    };
                    if matches!((self, rhs), (Float(_), Float(_))) {
                        Float(n as f32)
                    } else {
                        Double(n)
                    }
                }
            }
        })
    }
}

fn spend(budget: &mut usize) -> Result<()> {
    *budget = budget.checked_sub(1).ok_or(EsdVmError::OpLimit)?;
    Ok(())
}

/// Scratch registers persist across sibling expressions within a frame.
/// The operand stack is local to each invocation.
#[derive(Default)]
pub struct EsdEvaluator {
    registers: [EsdValue; 8],
    pub machine_args: Vec<EsdValue>,
    pub child_result: Option<EsdValue>,
}
impl EsdEvaluator {
    pub fn evaluate(
        &mut self,
        ops: &[EsdOp],
        host: &mut impl EsdHost,
        limits: EsdLimits,
    ) -> Result<EsdValue> {
        let mut budget = limits.max_ops;
        self.run(ops, host, &mut budget, limits.max_stack)
    }
    fn run(
        &mut self,
        ops: &[EsdOp],
        host: &mut impl EsdHost,
        budget: &mut usize,
        max_stack: usize,
    ) -> Result<EsdValue> {
        use EsdOp::*;
        use EsdValue::*;
        use EsdVmError::StackUnderflow;
        let mut stack: Vec<EsdValue> = Vec::new();
        for op in ops {
            spend(budget)?;
            let value = match op {
                PushInt(i) => Int(*i),
                PushFloat(f) => Float(*f),
                PushDouble(d) => Double(*d),
                PushString(s) => String(s.clone()),
                Terminate => break,
                Nop => continue,
                Unknown(b) => return Err(EsdVmError::UnknownOpcode(*b)),
                UnaryOp(u) => stack.pop().ok_or(StackUnderflow)?.unary(*u)?,
                BinaryOp(b) => {
                    let rhs = stack.pop().ok_or(StackUnderflow)?;
                    stack.pop().ok_or(StackUnderflow)?.binary(*b, rhs)?
                }
                CallEnvQuery { argc } => {
                    let base = stack
                        .len()
                        .checked_sub(usize::from(*argc) + 1)
                        .ok_or(StackUnderflow)?;
                    let id = stack[base].int()?;
                    let result =
                        host.eval_function(host.function_bank(), id, &stack[base + 1..])?;
                    stack.truncate(base);
                    result
                }
                StoreReg(r) => {
                    *self
                        .registers
                        .get_mut(usize::from(*r))
                        .ok_or(EsdVmError::InvalidRegister(*r))? =
                        stack.last().ok_or(StackUnderflow)?.clone();
                    continue;
                }
                LoadReg(r) => self
                    .registers
                    .get(usize::from(*r))
                    .ok_or(EsdVmError::InvalidRegister(*r))?
                    .clone(),
                // ContinueIfFalse preserves the operand even in nested argument lists.
                ContinueIfFalse | AbortIfFalse => {
                    let top = stack.last().ok_or(StackUnderflow)?;
                    if matches!(op, AbortIfFalse) && !top.truthy() {
                        return Ok(Int(0));
                    }
                    continue;
                }
                GetEventArg => host.event_arg(stack.pop().ok_or(StackUnderflow)?.int()?)?,
                GetMachineProperty(p) => host.machine_property(*p)?,
                GetMachineArg => {
                    let index = stack.pop().ok_or(StackUnderflow)?.int()?;
                    self.machine_args
                        .get(index as usize)
                        .ok_or(EsdVmError::InvalidArgument(index))?
                        .clone()
                }
                GetMachineStatus => self.child_result.clone().unwrap_or(Int(i32::MAX)),
                PushMachineOngoing => Int(i32::MAX),
            };
            if stack.len() >= max_stack {
                return Err(EsdVmError::StackOverflow);
            }
            stack.push(value);
        }
        if stack.len() > 1 {
            return Err(EsdVmError::InvalidStack(stack.len()));
        }
        stack.pop().ok_or(StackUnderflow)
    }
}
