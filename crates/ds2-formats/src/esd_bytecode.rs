//! Clean-room EZState bytecode decoder and stack-expression formatter for Dark Souls II: SotFS.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Unary operations supported by DS2 SotFS EZState bytecode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EsdUnaryOp {
    /// Arithmetic negation (`-x`, opcode `0x8D`).
    Negate,
    /// Absolute value (`abs(x)`, opcode `0x97`).
    Abs,
    /// Logical negation (`!x`, opcode `0x9A`).
    LogicalNot,
    /// Zero comparison (`x < 0`, opcode `0x9B`).
    LessZero,
    /// Zero comparison (`x > 0`, opcode `0x9C`).
    GreaterZero,
    /// Zero comparison (`x <= 0`, opcode `0x9D`).
    LessEqualZero,
    /// Zero comparison (`x >= 0`, opcode `0x9E`).
    GreaterEqualZero,
    /// Zero comparison (`x == 0`, opcode `0x9F`).
    EqualZero,
    /// Zero comparison (`x != 0`, opcode `0xA0`).
    NotEqualZero,
}

/// Binary operations supported by DS2 SotFS EZState bytecode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EsdBinaryOp {
    /// Addition (`+`, opcode `0x8C`).
    Add,
    /// Subtraction (`-`, opcode `0x8E`).
    Sub,
    /// Multiplication (`*`, opcode `0x8F`).
    Mul,
    /// Division (`/`, opcode `0x90`).
    Div,
    /// Less than (`<`, opcode `0x91`).
    Less,
    /// Greater than (`>`, opcode `0x92`).
    Greater,
    /// Less than or equal (`<=`, opcode `0x93`).
    LessEqual,
    /// Greater than or equal (`>=`, opcode `0x94`).
    GreaterEqual,
    /// Equality (`==`, opcode `0x95`).
    Equal,
    /// Inequality (`!=`, opcode `0x96`).
    NotEqual,
    /// Logical AND (`&&`, opcode `0x98`).
    LogicalAnd,
    /// Logical OR (`||`, opcode `0x99`).
    LogicalOr,
}

impl EsdBinaryOp {
    /// Returns the infix operator symbol for pretty-printing.
    pub fn symbol(&self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Less => "<",
            Self::Greater => ">",
            Self::LessEqual => "<=",
            Self::GreaterEqual => ">=",
            Self::Equal => "==",
            Self::NotEqual => "!=",
            Self::LogicalAnd => "&&",
            Self::LogicalOr => "||",
        }
    }
}

/// Decoded EZState stack-VM bytecode instruction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EsdOp {
    /// Pushes a 32-bit signed integer (inline `-64..=63` from `0x00..=0x7F`, or `0x82` `i32`).
    PushInt(i32),
    /// Pushes a 32-bit float (`0x80`).
    PushFloat(f32),
    /// Pushes a 64-bit float (`0x81`).
    PushDouble(f64),
    /// Pushes a null-terminated UTF-16LE string literal (`0xA5`).
    PushString(String),
    /// Pops an index and pushes an external/event argument (`0x83`).
    GetEventArg,
    /// Calls an environment query/function with `argc` (`0..=7`) arguments (`0x84..=0x8B`).
    ///
    /// Stack layout before call: `[..., func_id, arg_0, ..., arg_{argc-1}]`.
    CallEnvQuery { argc: u8 },
    /// Applies a unary operator to the top of the stack.
    UnaryOp(EsdUnaryOp),
    /// Applies a binary operator to the top two stack values (`lhs`, `rhs`).
    BinaryOp(EsdBinaryOp),
    /// Marks the end of an expression stream (`0xA1`).
    Terminate,
    /// No-op (`0xA2`).
    Nop,
    /// Pushes an internal machine property (`0xA3` -> `2`, `0xA4` -> `3`).
    GetMachineProperty(u8),
    /// Peeks the top of stack and continues if false (`0xA6`).
    ContinueIfFalse,
    /// Stores the top of stack into scratch register `0..=7` without popping (`0xA7..=0xAE`).
    StoreReg(u8),
    /// Pushes scratch register `0..=7` onto the stack (`0xAF..=0xB6`).
    LoadReg(u8),
    /// Short-circuit marker: aborts evaluation if the top of stack is false (`0xB7`).
    AbortIfFalse,
    /// Pops an index and pushes a callable sub-state-machine argument (`0xB8`).
    GetMachineArg,
    /// Pushes the child sub-state-machine return/status value (`0xB9`).
    GetMachineStatus,
    /// Pushes the ongoing state-machine sentinel `0x7FFF_FFFF` (`0xBA`).
    PushMachineOngoing,
    /// Preserves an unrecognized opcode byte (`0xBB..=0xFF`) without panicking.
    Unknown(u8),
}

/// Decoded EZState bytecode stream with expression formatting helpers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EsdBytecode {
    ops: Vec<EsdOp>,
}

impl EsdBytecode {
    /// Decodes an EZState bytecode slice into an [`EsdBytecode`] sequence.
    pub fn decode(bytes: &[u8]) -> Result<Self, FormatError> {
        Ok(Self {
            ops: decode_bytecode(bytes)?,
        })
    }

    /// Returns the decoded instruction slice.
    pub fn ops(&self) -> &[EsdOp] {
        &self.ops
    }

    /// Returns `true` if any instruction in the stream is [`EsdOp::Unknown`].
    pub fn has_unknown_ops(&self) -> bool {
        self.ops.iter().any(|op| matches!(op, EsdOp::Unknown(_)))
    }
}

impl fmt::Display for EsdBytecode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_expr(&self.ops))
    }
}

/// Decodes a raw EZState bytecode byte slice into a sequence of [`EsdOp`] instructions.
pub fn decode_bytecode(bytes: &[u8]) -> Result<Vec<EsdOp>, FormatError> {
    let mut cursor = BinaryCursor::new(bytes);
    let mut ops = Vec::new();

    while cursor.remaining() > 0 {
        let byte = cursor.read_u8("ESD bytecode opcode")?;
        let op = match byte {
            0x00..=0x7F => EsdOp::PushInt(i32::from(byte) - 64),
            0x80 => EsdOp::PushFloat(cursor.read_f32_le("ESD bytecode f32")?),
            0x81 => EsdOp::PushDouble(cursor.read_f64_le("ESD bytecode f64")?),
            0x82 => EsdOp::PushInt(cursor.read_i32_le("ESD bytecode i32")?),
            0x83 => EsdOp::GetEventArg,
            0x84..=0x8B => EsdOp::CallEnvQuery { argc: byte - 0x84 },
            0x8C => EsdOp::BinaryOp(EsdBinaryOp::Add),
            0x8D => EsdOp::UnaryOp(EsdUnaryOp::Negate),
            0x8E => EsdOp::BinaryOp(EsdBinaryOp::Sub),
            0x8F => EsdOp::BinaryOp(EsdBinaryOp::Mul),
            0x90 => EsdOp::BinaryOp(EsdBinaryOp::Div),
            0x91 => EsdOp::BinaryOp(EsdBinaryOp::Less),
            0x92 => EsdOp::BinaryOp(EsdBinaryOp::Greater),
            0x93 => EsdOp::BinaryOp(EsdBinaryOp::LessEqual),
            0x94 => EsdOp::BinaryOp(EsdBinaryOp::GreaterEqual),
            0x95 => EsdOp::BinaryOp(EsdBinaryOp::Equal),
            0x96 => EsdOp::BinaryOp(EsdBinaryOp::NotEqual),
            0x97 => EsdOp::UnaryOp(EsdUnaryOp::Abs),
            0x98 => EsdOp::BinaryOp(EsdBinaryOp::LogicalAnd),
            0x99 => EsdOp::BinaryOp(EsdBinaryOp::LogicalOr),
            0x9A => EsdOp::UnaryOp(EsdUnaryOp::LogicalNot),
            0x9B => EsdOp::UnaryOp(EsdUnaryOp::LessZero),
            0x9C => EsdOp::UnaryOp(EsdUnaryOp::GreaterZero),
            0x9D => EsdOp::UnaryOp(EsdUnaryOp::LessEqualZero),
            0x9E => EsdOp::UnaryOp(EsdUnaryOp::GreaterEqualZero),
            0x9F => EsdOp::UnaryOp(EsdUnaryOp::EqualZero),
            0xA0 => EsdOp::UnaryOp(EsdUnaryOp::NotEqualZero),
            0xA1 => EsdOp::Terminate,
            0xA2 => EsdOp::Nop,
            0xA3 => EsdOp::GetMachineProperty(2),
            0xA4 => EsdOp::GetMachineProperty(3),
            0xA5 => EsdOp::PushString(read_utf16le_cstring(&mut cursor)?),
            0xA6 => EsdOp::ContinueIfFalse,
            0xA7..=0xAE => EsdOp::StoreReg(byte - 0xA7),
            0xAF..=0xB6 => EsdOp::LoadReg(byte - 0xAF),
            0xB7 => EsdOp::AbortIfFalse,
            0xB8 => EsdOp::GetMachineArg,
            0xB9 => EsdOp::GetMachineStatus,
            0xBA => EsdOp::PushMachineOngoing,
            0xBB..=0xFF => EsdOp::Unknown(byte),
        };
        ops.push(op);
    }

    Ok(ops)
}

fn read_utf16le_cstring(cursor: &mut BinaryCursor<'_>) -> Result<String, FormatError> {
    let mut units = Vec::new();
    loop {
        let unit = cursor.read_u16_le("ESD bytecode utf16le string")?;
        if unit == 0 {
            return String::from_utf16(&units)
                .map_err(|_| FormatError::InvalidEncoding { format: "ESD" });
        }
        units.push(unit);
    }
}

/// Formats a decoded [`EsdOp`] instruction sequence as a human-readable stack expression.
pub fn format_expr(ops: &[EsdOp]) -> String {
    let mut stack: Vec<(String, bool)> = Vec::new();

    let pop_or_underflow = |stack: &mut Vec<(String, bool)>| -> (String, bool) {
        stack
            .pop()
            .unwrap_or_else(|| ("<underflow>".to_owned(), false))
    };

    let wrap_if_compound = |(expr, is_compound): (String, bool)| -> String {
        if is_compound {
            format!("({expr})")
        } else {
            expr
        }
    };

    for op in ops {
        match op {
            EsdOp::PushInt(v) => stack.push((v.to_string(), false)),
            EsdOp::PushFloat(v) => stack.push((format!("{v}"), false)),
            EsdOp::PushDouble(v) => stack.push((format!("{v}"), false)),
            EsdOp::PushString(s) => stack.push((format!("{s:?}"), false)),
            EsdOp::GetEventArg => {
                let (idx, _) = pop_or_underflow(&mut stack);
                stack.push((format!("EventArg({idx})"), false));
            }
            EsdOp::CallEnvQuery { argc } => {
                let mut args = Vec::with_capacity(usize::from(*argc));
                for _ in 0..*argc {
                    args.push(pop_or_underflow(&mut stack).0);
                }
                args.reverse();
                let (func_id, _) = pop_or_underflow(&mut stack);
                stack.push((format!("Query({func_id}, [{}])", args.join(", ")), false));
            }
            EsdOp::UnaryOp(unary) => {
                let val = pop_or_underflow(&mut stack);
                let rendered = match unary {
                    EsdUnaryOp::Negate => format!("-{}", wrap_if_compound(val)),
                    EsdUnaryOp::Abs => format!("abs({})", val.0),
                    EsdUnaryOp::LogicalNot => format!("!{}", wrap_if_compound(val)),
                    EsdUnaryOp::LessZero => format!("{} < 0", wrap_if_compound(val)),
                    EsdUnaryOp::GreaterZero => format!("{} > 0", wrap_if_compound(val)),
                    EsdUnaryOp::LessEqualZero => format!("{} <= 0", wrap_if_compound(val)),
                    EsdUnaryOp::GreaterEqualZero => format!("{} >= 0", wrap_if_compound(val)),
                    EsdUnaryOp::EqualZero => format!("{} == 0", wrap_if_compound(val)),
                    EsdUnaryOp::NotEqualZero => format!("{} != 0", wrap_if_compound(val)),
                };
                stack.push((rendered, true));
            }
            EsdOp::BinaryOp(binary) => {
                let rhs = pop_or_underflow(&mut stack);
                let lhs = pop_or_underflow(&mut stack);
                let rendered = format!(
                    "{} {} {}",
                    wrap_if_compound(lhs),
                    binary.symbol(),
                    wrap_if_compound(rhs)
                );
                stack.push((rendered, true));
            }
            EsdOp::Terminate => break,
            EsdOp::Nop | EsdOp::ContinueIfFalse | EsdOp::AbortIfFalse => {}
            EsdOp::GetMachineProperty(prop) => {
                stack.push((format!("MachineProp({prop})"), false));
            }
            EsdOp::StoreReg(reg) => {
                let top = pop_or_underflow(&mut stack);
                stack.push((format!("reg{reg} := {}", top.0), true));
            }
            EsdOp::LoadReg(reg) => {
                stack.push((format!("reg{reg}"), false));
            }
            EsdOp::GetMachineArg => {
                let (idx, _) = pop_or_underflow(&mut stack);
                stack.push((format!("Arg({idx})"), false));
            }
            EsdOp::GetMachineStatus => {
                stack.push(("MachineStatus".to_owned(), false));
            }
            EsdOp::PushMachineOngoing => {
                stack.push(("MachineOngoing".to_owned(), false));
            }
            EsdOp::Unknown(byte) => {
                stack.push((format!("Unknown(0x{byte:02X})"), false));
            }
        }
    }

    match stack.len() {
        0 => String::new(),
        1 => stack.pop().unwrap().0,
        _ => stack
            .into_iter()
            .map(|(expr, _)| expr)
            .collect::<Vec<_>>()
            .join("; "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_all_literals_queries_and_operators() {
        // Query(100, [1]) == 0
        // 100 -> 0x82 64 00 00 00, 1 -> 0x41, CallEnvQuery(1) -> 0x85, EqualZero -> 0x9F, End -> 0xA1
        let expr = [0x82, 100, 0, 0, 0, 0x41, 0x85, 0x9F, 0xA1];
        let decoded = EsdBytecode::decode(&expr).unwrap();
        assert_eq!(
            decoded.ops(),
            &[
                EsdOp::PushInt(100),
                EsdOp::PushInt(1),
                EsdOp::CallEnvQuery { argc: 1 },
                EsdOp::UnaryOp(EsdUnaryOp::EqualZero),
                EsdOp::Terminate,
            ]
        );
        assert_eq!(decoded.to_string(), "Query(100, [1]) == 0");
        assert!(!decoded.has_unknown_ops());

        // Small inline integer range: 0x00 (-64), 0x40 (0), 0x7F (63)
        let small = decode_bytecode(&[0x00, 0x40, 0x7F, 0xA1]).unwrap();
        assert_eq!(
            small,
            vec![
                EsdOp::PushInt(-64),
                EsdOp::PushInt(0),
                EsdOp::PushInt(63),
                EsdOp::Terminate,
            ]
        );

        // Float, double, UTF-16LE string
        let mut lit = vec![0x80];
        lit.extend_from_slice(&1.5f32.to_le_bytes());
        lit.push(0x81);
        lit.extend_from_slice(&2.25f64.to_le_bytes());
        lit.push(0xA5);
        for unit in "hi".encode_utf16() {
            lit.extend_from_slice(&unit.to_le_bytes());
        }
        lit.extend_from_slice(&0u16.to_le_bytes());
        lit.push(0xA1);
        let decoded_lit = decode_bytecode(&lit).unwrap();
        assert_eq!(
            decoded_lit,
            vec![
                EsdOp::PushFloat(1.5),
                EsdOp::PushDouble(2.25),
                EsdOp::PushString("hi".to_owned()),
                EsdOp::Terminate,
            ]
        );
    }

    #[test]
    fn decodes_registers_machine_ops_and_all_operators() {
        let mut stream = Vec::new();
        for op in [
            0x42, // PushInt(2)
            0x8D, // Negate
            0x97, // Abs
            0x9A, // LogicalNot
            0x9B, // LessZero
            0x9C, // GreaterZero
            0x9D, // LessEqualZero
            0x9E, // GreaterEqualZero
            0x9F, // EqualZero
            0xA0, // NotEqualZero
            0xA7, // StoreReg(0)
            0xAF, // LoadReg(0)
            0x8C, // Add
            0x41, // PushInt(1)
            0x8E, // Sub
            0x43, // PushInt(3)
            0x8F, // Mul
            0x42, // PushInt(2)
            0x90, // Div
            0x41, 0x91, // Less
            0x41, 0x92, // Greater
            0x41, 0x93, // LessEqual
            0x41, 0x94, // GreaterEqual
            0x41, 0x95, // Equal
            0x41, 0x96, // NotEqual
            0x41, 0x98, // LogicalAnd
            0x41, 0x99, // LogicalOr
            0xA6, // ContinueIfFalse
            0xB7, // AbortIfFalse
            0x40, 0x83, // GetEventArg
            0x40, 0xB8, // GetMachineArg
            0xB9, // GetMachineStatus
            0xBA, // PushMachineOngoing
            0xA2, // Nop
            0xA3, // GetMachineProperty(2)
            0xA4, // GetMachineProperty(3)
            0xFE, // Unknown(0xFE)
            0xA1, // Terminate
        ] {
            stream.push(op);
        }

        let bc = EsdBytecode::decode(&stream).unwrap();
        assert!(bc.has_unknown_ops());
        assert!(bc.ops().contains(&EsdOp::StoreReg(0)));
        assert!(bc.ops().contains(&EsdOp::LoadReg(0)));
        assert!(bc.ops().contains(&EsdOp::GetEventArg));
        assert!(bc.ops().contains(&EsdOp::GetMachineArg));
        assert!(bc.ops().contains(&EsdOp::GetMachineStatus));
        assert!(bc.ops().contains(&EsdOp::PushMachineOngoing));
        assert!(bc.ops().contains(&EsdOp::GetMachineProperty(2)));
        assert!(bc.ops().contains(&EsdOp::GetMachineProperty(3)));
        assert!(bc.ops().contains(&EsdOp::ContinueIfFalse));
        assert!(bc.ops().contains(&EsdOp::AbortIfFalse));
        assert!(bc.ops().contains(&EsdOp::Unknown(0xFE)));
        assert!(!bc.to_string().is_empty());
    }

    #[test]
    fn rejects_truncated_immediates_and_bad_utf16() {
        assert!(matches!(
            decode_bytecode(&[0x80, 0x00, 0x01]),
            Err(FormatError::UnexpectedEof { .. })
        ));
        assert!(matches!(
            decode_bytecode(&[0x81, 0x00, 0x01, 0x02]),
            Err(FormatError::UnexpectedEof { .. })
        ));
        assert!(matches!(
            decode_bytecode(&[0x82, 0x00]),
            Err(FormatError::UnexpectedEof { .. })
        ));
        // Unterminated UTF-16LE string
        assert!(matches!(
            decode_bytecode(&[0xA5, b'a', 0x00]),
            Err(FormatError::UnexpectedEof { .. })
        ));
        // Unpaired surrogate 0xD800
        assert!(matches!(
            decode_bytecode(&[0xA5, 0x00, 0xD8, 0x00, 0x00]),
            Err(FormatError::InvalidEncoding { format: "ESD" })
        ));
    }

    #[test]
    fn format_expr_handles_empty_and_underflow_without_panicking() {
        assert_eq!(format_expr(&[]), "");
        assert_eq!(
            format_expr(&[EsdOp::BinaryOp(EsdBinaryOp::Add)]),
            "<underflow> + <underflow>"
        );
        assert_eq!(format_expr(&[EsdOp::StoreReg(3)]), "reg3 := <underflow>");
    }
}
