//! Clean-room parser for Dark Souls II: Scholar of the First Sin `.esd` (EZState) state machines.
//!
//! Supports both 64-bit (`fsSL`, retail SotFS) and 32-bit (`fSSL`) `DLSerial` ESD containers
//! across `ezstate/` (map event scripts, bonfires, NPC dialogue) and `ai` (enemy AI) scripts,
//! as well as optional `DCX` compression and `BND4` binder wrappers.

#[path = "esd_bytecode.rs"]
pub mod bytecode;

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

pub use bytecode::{EsdBinaryOp, EsdBytecode, EsdOp, EsdUnaryOp, decode_bytecode, format_expr};

use crate::bnd4::Bnd4Archive;
use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

const ESD_OUTER_HEADER_SIZE: usize = 0x6C;
const ESD_HEADER_TABLE_OFFSET: u32 = 0x54;
const ESD_TABLE_COUNT: u32 = 6;
const MAX_SUBCONDITION_DEPTH: usize = 32;
const MAX_EXPANDED_CONDITIONS: usize = 262_144;

/// Parsed Dark Souls II `.esd` (EZState) state-machine container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdFile {
    /// `true` for 64-bit pointer layout (`fsSL`, SotFS), `false` for 32-bit (`fSSL`).
    pub long_format: bool,
    /// Major ESD format version (`2` for DS2 / SotFS).
    pub version_major: u32,
    /// Minor ESD format version (`2` for DS2 / SotFS).
    pub version_minor: u32,
    /// Header unknown field at `+0x04` (`1` in retail SotFS).
    pub unk04: u32,
    /// Project header unknown field at `payload +0x00` (`1` in retail SotFS).
    pub project_unk0: u32,
    /// 16-byte project GUID stored in the `Project` header.
    pub project_guid: [u8; 16],
    /// Optional internal UTF-16LE project/script name.
    pub name: Option<String>,
    /// Ordered map of state groups keyed by state group ID.
    pub state_groups: BTreeMap<u32, EsdStateGroup>,
}

/// A single EZState state machine (e.g. a map event, NPC dialogue tree, bonfire, or enemy AI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdStateGroup {
    /// Unique state group identifier.
    pub id: u32,
    /// Ordered map of states inside this state group keyed by state ID.
    pub states: BTreeMap<u32, EsdState>,
}

/// A single state node inside an [`EsdStateGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdState {
    /// Unique state ID within the state group (`0` is the initial state).
    pub id: u32,
    /// Commands executed upon entering this state.
    pub entry_commands: Vec<EsdCommand>,
    /// Commands executed upon exiting this state.
    pub exit_commands: Vec<EsdCommand>,
    /// Commands executed each tick while remaining in this state.
    pub while_commands: Vec<EsdCommand>,
    /// Outgoing transition conditions evaluated in order.
    pub conditions: Vec<EsdCondition>,
}

/// A command call invoked on state entry, exit, tick, or condition pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdCommand {
    /// Command bank ID (retail DS2 SotFS uses banks `1`, `5`, `6`, `7`).
    pub bank: i32,
    /// Command ID within the bank.
    pub id: i32,
    /// Raw EZState bytecode slices for each command argument.
    pub args: Vec<Vec<u8>>,
}

impl EsdCommand {
    /// Decodes the argument bytecode at `index` into [`EsdBytecode`], if present.
    pub fn decode_arg(&self, index: usize) -> Option<Result<EsdBytecode, FormatError>> {
        self.args.get(index).map(|raw| EsdBytecode::decode(raw))
    }

    /// Decodes all argument bytecode slices in order.
    pub fn decode_args(&self) -> Result<Vec<EsdBytecode>, FormatError> {
        self.args
            .iter()
            .map(|raw| EsdBytecode::decode(raw))
            .collect()
    }
}

/// A transition condition (and optional nested sub-conditions) from an [`EsdState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdCondition {
    /// Target state ID on transition, or `None` when handled by sub-conditions / self-return.
    pub target_state: Option<u32>,
    /// Commands executed when this condition passes.
    pub pass_commands: Vec<EsdCommand>,
    /// Nested sub-conditions evaluated when this condition passes.
    pub subconditions: Vec<EsdCondition>,
    /// Raw EZState bytecode for the condition evaluator expression.
    pub evaluator: Vec<u8>,
}

impl EsdCondition {
    /// Decodes the condition's evaluator bytecode into [`EsdBytecode`].
    pub fn decode_evaluator(&self) -> Result<EsdBytecode, FormatError> {
        EsdBytecode::decode(&self.evaluator)
    }
}

impl EsdFile {
    /// Parses an `.esd` or `.esd.dcx` buffer into an [`EsdFile`].
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?;
        Self::parse_raw(&data)
    }

    /// Parses an uncompressed `ESD` (`fsSL` / `fSSL`) buffer into an [`EsdFile`].
    pub fn parse_raw(bytes: &[u8]) -> Result<Self, FormatError> {
        if bytes.len() < ESD_OUTER_HEADER_SIZE {
            return Err(FormatError::UnexpectedEof {
                context: "ESD outer header",
                offset: bytes.len(),
                needed: ESD_OUTER_HEADER_SIZE - bytes.len(),
            });
        }

        let mut cursor = BinaryCursor::new(bytes);
        let magic = cursor.read_array::<4>("ESD magic")?;
        let long_format = match &magic {
            b"fsSL" => true,
            b"fSSL" => false,
            _ => {
                return Err(FormatError::InvalidMagic {
                    format: "ESD",
                    expected: *b"fsSL",
                    found: magic,
                });
            }
        };

        let unk04 = cursor.read_u32_le("ESD unk04")?;
        let version_major = cursor.read_u32_le("ESD version_major")?;
        let version_minor = cursor.read_u32_le("ESD version_minor")?;
        let header_table_offset = cursor.read_u32_le("ESD header_table_offset")?;
        let data_size = cursor.read_u32_le("ESD data_size")?;
        let table_count = cursor.read_u32_le("ESD table_count")?;

        if header_table_offset != ESD_HEADER_TABLE_OFFSET || table_count != ESD_TABLE_COUNT {
            return Err(FormatError::UnsupportedVersion {
                format: "ESD",
                version: format!(
                    "{version_major}.{version_minor} (table_off=0x{header_table_offset:X}, tables={table_count})"
                ),
            });
        }

        let project_size = cursor.read_u32_le("ESD project_size")?;
        let project_count = cursor.read_u32_le("ESD project_count")?;
        let state_group_size = cursor.read_u32_le("ESD state_group_size")?;
        let _state_group_count = cursor.read_u32_le("ESD state_group_count")?;
        let state_size = cursor.read_u32_le("ESD state_size")?;
        let _state_count = cursor.read_u32_le("ESD state_count")?;
        let condition_size = cursor.read_u32_le("ESD condition_size")?;
        let _condition_count = cursor.read_u32_le("ESD condition_count")?;
        let command_call_size = cursor.read_u32_le("ESD command_call_size")?;
        let _command_call_count = cursor.read_u32_le("ESD command_call_count")?;
        let command_arg_size = cursor.read_u32_le("ESD command_arg_size")?;
        let _command_arg_count = cursor.read_u32_le("ESD command_arg_count")?;

        let _cond_ptrs_offset = cursor.read_u32_le("ESD cond_ptrs_offset")?;
        let _cond_ptrs_count = cursor.read_u32_le("ESD cond_ptrs_count")?;
        let _bytecode_end_offset = cursor.read_u32_le("ESD bytecode_end_offset")?;
        let _name_char_count = cursor.read_u32_le("ESD name_char_count")?;
        let _unk1_offset = cursor.read_u32_le("ESD unk1_offset")?;
        let _unk1_count = cursor.read_u32_le("ESD unk1_count")?;
        let _unk2_offset = cursor.read_u32_le("ESD unk2_offset")?;
        let _unk2_count = cursor.read_u32_le("ESD unk2_count")?;

        let expected_sizes = if long_format {
            (0x48, 0x20, 0x48, 0x38, 0x18, 0x10)
        } else {
            (0x2C, 0x10, 0x24, 0x1C, 0x10, 0x08)
        };
        if project_count != 1
            || (
                project_size,
                state_group_size,
                state_size,
                condition_size,
                command_call_size,
                command_arg_size,
            ) != expected_sizes
        {
            return Err(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!(
                    "unexpected struct sizes ({project_size:#x}, {state_group_size:#x}, {state_size:#x}, {condition_size:#x}, {command_call_size:#x}, {command_arg_size:#x}) for long_format={long_format}"
                ),
            });
        }

        let payload_len = usize::try_from(data_size).map_err(|_| FormatError::MalformedRecord {
            format: "ESD",
            detail: "data_size exceeds addressable memory".to_owned(),
        })?;
        let payload_end = ESD_OUTER_HEADER_SIZE
            .checked_add(payload_len)
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "ESD",
                detail: "payload end overflow".to_owned(),
            })?;
        if payload_end > bytes.len() {
            return Err(FormatError::UnexpectedEof {
                context: "ESD payload",
                offset: bytes.len(),
                needed: payload_end - bytes.len(),
            });
        }

        let payload = &bytes[ESD_OUTER_HEADER_SIZE..payload_end];
        let reader = EsdPayloadReader {
            data: payload,
            long_format,
        };

        let proj = reader.read_project()?;

        let name = if proj.name_len > 0 {
            let start = reader
                .resolve_offset(proj.name_offset, "ESD project name")?
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "ESD",
                    detail: "non-zero name_len with null name_offset".to_owned(),
                })?;
            Some(reader.read_utf16_name(start, proj.name_len)?)
        } else {
            None
        };

        let mut state_groups = BTreeMap::new();
        let mut expanded_total = 0usize;

        if proj.sg_count > 0 {
            let sg_base = reader
                .resolve_offset(proj.sg_offset, "ESD state_groups offset")?
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "ESD",
                    detail: "non-zero state_group_count with null offset".to_owned(),
                })?;
            let sg_stride = reader.ptr_size() * 4;
            reader.check_table_bounds(
                sg_base,
                proj.sg_count,
                sg_stride,
                "ESD state_groups table",
            )?;

            for gi in 0..proj.sg_count {
                let row = sg_base + gi * sg_stride;
                let raw_gid = reader.read_ptr_val(row, "ESD state_group id")?;
                let gid = u32::try_from(raw_gid).map_err(|_| FormatError::MalformedRecord {
                    format: "ESD",
                    detail: format!("invalid state group id {raw_gid}"),
                })?;
                let states_off_raw =
                    reader.read_ptr_val(row + reader.ptr_size(), "ESD states_offset")?;
                let state_count =
                    reader.read_count(row + reader.ptr_size() * 2, "ESD state_count")?;

                let group = reader.read_state_group(
                    gid,
                    states_off_raw,
                    state_count,
                    &mut expanded_total,
                )?;
                if state_groups.insert(gid, group).is_some() {
                    return Err(FormatError::MalformedRecord {
                        format: "ESD",
                        detail: format!("duplicate state group id {gid}"),
                    });
                }
            }
        }

        Ok(Self {
            long_format,
            version_major,
            version_minor,
            unk04,
            project_unk0: proj.unk0,
            project_guid: proj.guid,
            name,
            state_groups,
        })
    }

    /// Extracts and parses every `.esd` entry inside a `BND4` (or `.bnd.dcx`) container.
    pub fn parse_from_bnd(bytes: &[u8]) -> Result<Vec<(String, Self)>, FormatError> {
        let archive = Bnd4Archive::parse(bytes)?;
        let mut parsed = Vec::new();
        for entry in archive.entries() {
            let label = entry
                .virtual_path
                .as_deref()
                .or(entry.name.as_deref())
                .unwrap_or("");
            let is_esd_name = label.to_ascii_lowercase().ends_with(".esd")
                || label.to_ascii_lowercase().ends_with(".esd.dcx");
            if !is_esd_name {
                continue;
            }
            let entry_bytes = archive.entry_bytes(entry.index)?;
            let esd = Self::parse(&entry_bytes)?;
            parsed.push((label.to_owned(), esd));
        }
        Ok(parsed)
    }
}

struct EsdProjectHeader {
    unk0: u32,
    guid: [u8; 16],
    sg_offset: i64,
    sg_count: usize,
    name_offset: i64,
    name_len: usize,
}

struct EsdPayloadReader<'a> {
    data: &'a [u8],
    long_format: bool,
}

impl<'a> EsdPayloadReader<'a> {
    fn ptr_size(&self) -> usize {
        if self.long_format { 8 } else { 4 }
    }

    fn state_stride(&self) -> usize {
        self.ptr_size() * 9
    }

    fn condition_stride(&self) -> usize {
        self.ptr_size() * 7
    }

    fn command_stride(&self) -> usize {
        8 + self.ptr_size() * 2
    }

    fn arg_stride(&self) -> usize {
        self.ptr_size() * 2
    }

    fn read_u32(&self, offset: usize, context: &'static str) -> Result<u32, FormatError> {
        let end = offset.checked_add(4).ok_or(FormatError::UnexpectedEof {
            context,
            offset,
            needed: 4,
        })?;
        let slice = self
            .data
            .get(offset..end)
            .ok_or(FormatError::UnexpectedEof {
                context,
                offset,
                needed: 4,
            })?;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_i32(&self, offset: usize, context: &'static str) -> Result<i32, FormatError> {
        Ok(self.read_u32(offset, context)? as i32)
    }

    fn read_ptr_val(&self, offset: usize, context: &'static str) -> Result<i64, FormatError> {
        let width = self.ptr_size();
        let end = offset
            .checked_add(width)
            .ok_or(FormatError::UnexpectedEof {
                context,
                offset,
                needed: width,
            })?;
        let slice = self
            .data
            .get(offset..end)
            .ok_or(FormatError::UnexpectedEof {
                context,
                offset,
                needed: width,
            })?;
        if self.long_format {
            Ok(i64::from_le_bytes(slice.try_into().unwrap()))
        } else {
            Ok(i64::from(i32::from_le_bytes(slice.try_into().unwrap())))
        }
    }

    fn read_count(&self, offset: usize, context: &'static str) -> Result<usize, FormatError> {
        let raw = self.read_ptr_val(offset, context)?;
        if raw < 0 {
            return Err(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("negative count {raw} in {context}"),
            });
        }
        usize::try_from(raw).map_err(|_| FormatError::MalformedRecord {
            format: "ESD",
            detail: format!("count {raw} exceeds addressable memory in {context}"),
        })
    }

    fn resolve_offset(
        &self,
        raw: i64,
        context: &'static str,
    ) -> Result<Option<usize>, FormatError> {
        if raw == -1 {
            return Ok(None);
        }
        if raw < 0 {
            return Err(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("invalid negative offset {raw} in {context}"),
            });
        }
        let off = usize::try_from(raw).map_err(|_| FormatError::MalformedRecord {
            format: "ESD",
            detail: format!("offset {raw} exceeds addressable memory in {context}"),
        })?;
        if off > self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context,
                offset: off,
                needed: 1,
            });
        }
        Ok(Some(off))
    }

    fn check_table_bounds(
        &self,
        base: usize,
        count: usize,
        stride: usize,
        context: &'static str,
    ) -> Result<(), FormatError> {
        let bytes = count
            .checked_mul(stride)
            .ok_or(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("table byte size overflow in {context}"),
            })?;
        let end = base.checked_add(bytes).ok_or(FormatError::UnexpectedEof {
            context,
            offset: base,
            needed: bytes,
        })?;
        if end > self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context,
                offset: self.data.len(),
                needed: end - self.data.len(),
            });
        }
        Ok(())
    }

    fn read_project(&self) -> Result<EsdProjectHeader, FormatError> {
        let proj_size = if self.long_format { 0x48 } else { 0x2C };
        if self.data.len() < proj_size {
            return Err(FormatError::UnexpectedEof {
                context: "ESD project header",
                offset: self.data.len(),
                needed: proj_size - self.data.len(),
            });
        }
        let unk0 = self.read_u32(0, "ESD project_unk0")?;
        let mut guid = [0u8; 16];
        guid.copy_from_slice(&self.data[4..20]);

        let fields_base = if self.long_format { 0x18 } else { 0x14 };
        let ps = self.ptr_size();
        let sg_offset = self.read_ptr_val(fields_base, "ESD project sg_offset")?;
        let sg_count = self.read_count(fields_base + ps, "ESD project sg_count")?;
        let name_offset = self.read_ptr_val(fields_base + ps * 2, "ESD project name_offset")?;
        let name_len = self.read_count(fields_base + ps * 3, "ESD project name_len")?;
        Ok(EsdProjectHeader {
            unk0,
            guid,
            sg_offset,
            sg_count,
            name_offset,
            name_len,
        })
    }

    fn read_utf16_name(&self, start: usize, char_count: usize) -> Result<String, FormatError> {
        self.check_table_bounds(start, char_count, 2, "ESD project name")?;
        let mut units = Vec::with_capacity(char_count);
        for i in 0..char_count {
            let pos = start + i * 2;
            units.push(u16::from_le_bytes([self.data[pos], self.data[pos + 1]]));
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16(&units).map_err(|_| FormatError::InvalidEncoding { format: "ESD" })
    }

    fn read_state_group(
        &self,
        gid: u32,
        states_off_raw: i64,
        state_count: usize,
        expanded_total: &mut usize,
    ) -> Result<EsdStateGroup, FormatError> {
        let mut states = BTreeMap::new();
        if state_count == 0 {
            return Ok(EsdStateGroup { id: gid, states });
        }

        let states_base = self
            .resolve_offset(states_off_raw, "ESD state_group states_offset")?
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("state group {gid} has {state_count} states with null offset"),
            })?;
        let st_stride = self.state_stride();
        self.check_table_bounds(states_base, state_count, st_stride, "ESD states table")?;

        let mut state_offset_to_id = HashMap::with_capacity(state_count + 1);
        for si in 0..state_count {
            let st_pos = states_base + si * st_stride;
            let raw_sid = self.read_ptr_val(st_pos, "ESD state id")?;
            let sid = u32::try_from(raw_sid).map_err(|_| FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("invalid state id {raw_sid} in group {gid}"),
            })?;
            if state_offset_to_id.values().any(|&existing| existing == sid) {
                return Err(FormatError::MalformedRecord {
                    format: "ESD",
                    detail: format!("duplicate state id {sid} in group {gid}"),
                });
            }
            state_offset_to_id.insert(st_pos, sid);
        }

        // Retail SotFS allocates a trailing duplicate of slot 0 at `state_count` in each group.
        // Map its byte offset to slot 0's ID if present so target_state pointers resolve cleanly.
        if let Some(dup_pos) = states_base.checked_add(state_count * st_stride)
            && dup_pos + st_stride <= self.data.len()
            && let Ok(raw_dup_id) = self.read_ptr_val(dup_pos, "ESD duplicate state id")
            && let Ok(dup_id) = u32::try_from(raw_dup_id)
            && state_offset_to_id.get(&states_base) == Some(&dup_id)
        {
            state_offset_to_id.insert(dup_pos, dup_id);
        }

        let ps = self.ptr_size();
        let mut cond_memo: HashMap<usize, (EsdCondition, usize)> = HashMap::new();
        let mut active_conds: Vec<usize> = Vec::new();

        for si in 0..state_count {
            let st_pos = states_base + si * st_stride;
            let sid = state_offset_to_id[&st_pos];

            let cptr_off_raw = self.read_ptr_val(st_pos + ps, "ESD state cond_ptrs_offset")?;
            let cptr_cnt = self.read_count(st_pos + ps * 2, "ESD state cond_ptrs_count")?;
            let entry_off_raw =
                self.read_ptr_val(st_pos + ps * 3, "ESD state entry_cmds_offset")?;
            let entry_cnt = self.read_count(st_pos + ps * 4, "ESD state entry_cmds_count")?;
            let exit_off_raw = self.read_ptr_val(st_pos + ps * 5, "ESD state exit_cmds_offset")?;
            let exit_cnt = self.read_count(st_pos + ps * 6, "ESD state exit_cmds_count")?;
            let while_off_raw =
                self.read_ptr_val(st_pos + ps * 7, "ESD state while_cmds_offset")?;
            let while_cnt = self.read_count(st_pos + ps * 8, "ESD state while_cmds_count")?;

            let entry_commands = self.read_commands(entry_off_raw, entry_cnt)?;
            let exit_commands = self.read_commands(exit_off_raw, exit_cnt)?;
            let while_commands = self.read_commands(while_off_raw, while_cnt)?;
            let conditions = self.read_condition_ptrs(
                cptr_off_raw,
                cptr_cnt,
                &state_offset_to_id,
                &mut cond_memo,
                &mut active_conds,
                1,
                expanded_total,
            )?;

            states.insert(
                sid,
                EsdState {
                    id: sid,
                    entry_commands,
                    exit_commands,
                    while_commands,
                    conditions,
                },
            );
        }

        Ok(EsdStateGroup { id: gid, states })
    }

    #[allow(clippy::too_many_arguments)]
    fn read_condition_ptrs(
        &self,
        ptrs_off_raw: i64,
        ptrs_cnt: usize,
        state_offset_to_id: &HashMap<usize, u32>,
        cond_memo: &mut HashMap<usize, (EsdCondition, usize)>,
        active_conds: &mut Vec<usize>,
        depth: usize,
        expanded_total: &mut usize,
    ) -> Result<Vec<EsdCondition>, FormatError> {
        if ptrs_cnt == 0 {
            return Ok(Vec::new());
        }
        let base = self
            .resolve_offset(ptrs_off_raw, "ESD condition_ptrs offset")?
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "ESD",
                detail: "non-zero condition pointer count with null offset".to_owned(),
            })?;
        let ps = self.ptr_size();
        self.check_table_bounds(base, ptrs_cnt, ps, "ESD condition_ptrs")?;

        let mut out = Vec::with_capacity(ptrs_cnt);
        for i in 0..ptrs_cnt {
            let cond_off_raw = self.read_ptr_val(base + i * ps, "ESD condition pointer")?;
            let cond_off = self
                .resolve_offset(cond_off_raw, "ESD condition offset")?
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "ESD",
                    detail: "null condition pointer in condition pointer array".to_owned(),
                })?;
            out.push(self.read_condition(
                cond_off,
                state_offset_to_id,
                cond_memo,
                active_conds,
                depth,
                expanded_total,
            )?);
        }
        Ok(out)
    }

    fn read_condition(
        &self,
        cond_off: usize,
        state_offset_to_id: &HashMap<usize, u32>,
        cond_memo: &mut HashMap<usize, (EsdCondition, usize)>,
        active_conds: &mut Vec<usize>,
        depth: usize,
        expanded_total: &mut usize,
    ) -> Result<EsdCondition, FormatError> {
        if depth > MAX_SUBCONDITION_DEPTH {
            return Err(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("subcondition nesting exceeded limit {MAX_SUBCONDITION_DEPTH}"),
            });
        }
        if active_conds.contains(&cond_off) {
            return Err(FormatError::MalformedRecord {
                format: "ESD",
                detail: format!("cyclic condition reference at offset {cond_off:#x}"),
            });
        }
        if let Some((cached, subtree_size)) = cond_memo.get(&cond_off) {
            *expanded_total = expanded_total.saturating_add(*subtree_size);
            if *expanded_total > MAX_EXPANDED_CONDITIONS {
                return Err(FormatError::MalformedRecord {
                    format: "ESD",
                    detail: format!(
                        "expanded condition tree exceeded limit {MAX_EXPANDED_CONDITIONS}"
                    ),
                });
            }
            return Ok(cached.clone());
        }

        self.check_table_bounds(cond_off, 1, self.condition_stride(), "ESD condition")?;
        active_conds.push(cond_off);

        let result = (|| -> Result<(EsdCondition, usize), FormatError> {
            let ps = self.ptr_size();
            let tgt_off_raw = self.read_ptr_val(cond_off, "ESD condition target_state")?;
            let target_state = match self.resolve_offset(tgt_off_raw, "ESD target_state")? {
                None => None,
                Some(tgt_off) => {
                    let sid = state_offset_to_id.get(&tgt_off).copied().ok_or_else(|| {
                        FormatError::MalformedRecord {
                            format: "ESD",
                            detail: format!(
                                "condition at {cond_off:#x} points to invalid state offset {tgt_off:#x}"
                            ),
                        }
                    })?;
                    Some(sid)
                }
            };

            let pass_off_raw =
                self.read_ptr_val(cond_off + ps, "ESD condition pass_cmds_offset")?;
            let pass_cnt = self.read_count(cond_off + ps * 2, "ESD condition pass_cmds_count")?;
            let sub_off_raw =
                self.read_ptr_val(cond_off + ps * 3, "ESD condition subcond_ptrs_offset")?;
            let sub_cnt = self.read_count(cond_off + ps * 4, "ESD condition subcond_ptrs_count")?;
            let eval_off_raw =
                self.read_ptr_val(cond_off + ps * 5, "ESD condition evaluator_offset")?;
            let eval_len = self.read_count(cond_off + ps * 6, "ESD condition evaluator_len")?;

            let pass_commands = self.read_commands(pass_off_raw, pass_cnt)?;
            let evaluator = self.read_bytecode_slice(eval_off_raw, eval_len, "ESD evaluator")?;

            let before_sub = *expanded_total;
            *expanded_total = expanded_total.saturating_add(1);
            if *expanded_total > MAX_EXPANDED_CONDITIONS {
                return Err(FormatError::MalformedRecord {
                    format: "ESD",
                    detail: format!(
                        "expanded condition tree exceeded limit {MAX_EXPANDED_CONDITIONS}"
                    ),
                });
            }

            let subconditions = self.read_condition_ptrs(
                sub_off_raw,
                sub_cnt,
                state_offset_to_id,
                cond_memo,
                active_conds,
                depth + 1,
                expanded_total,
            )?;
            let subtree_size = expanded_total.saturating_sub(before_sub);

            Ok((
                EsdCondition {
                    target_state,
                    pass_commands,
                    subconditions,
                    evaluator,
                },
                subtree_size,
            ))
        })();

        active_conds.pop();
        let (cond, subtree_size) = result?;
        cond_memo.insert(cond_off, (cond.clone(), subtree_size));
        Ok(cond)
    }

    fn read_commands(
        &self,
        cmd_off_raw: i64,
        cmd_cnt: usize,
    ) -> Result<Vec<EsdCommand>, FormatError> {
        if cmd_cnt == 0 {
            return Ok(Vec::new());
        }
        let base = self
            .resolve_offset(cmd_off_raw, "ESD commands offset")?
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "ESD",
                detail: "non-zero command count with null offset".to_owned(),
            })?;
        let stride = self.command_stride();
        self.check_table_bounds(base, cmd_cnt, stride, "ESD commands table")?;

        let ps = self.ptr_size();
        let mut commands = Vec::with_capacity(cmd_cnt);
        for i in 0..cmd_cnt {
            let pos = base + i * stride;
            let bank = self.read_i32(pos, "ESD command bank")?;
            let id = self.read_i32(pos + 4, "ESD command id")?;
            let args_off_raw = self.read_ptr_val(pos + 8, "ESD command args_offset")?;
            let args_cnt = self.read_count(pos + 8 + ps, "ESD command args_count")?;
            let args = self.read_command_args(args_off_raw, args_cnt)?;
            commands.push(EsdCommand { bank, id, args });
        }
        Ok(commands)
    }

    fn read_command_args(
        &self,
        args_off_raw: i64,
        args_cnt: usize,
    ) -> Result<Vec<Vec<u8>>, FormatError> {
        if args_cnt == 0 {
            return Ok(Vec::new());
        }
        let base = self
            .resolve_offset(args_off_raw, "ESD command_args offset")?
            .ok_or_else(|| FormatError::MalformedRecord {
                format: "ESD",
                detail: "non-zero arg count with null offset".to_owned(),
            })?;
        let stride = self.arg_stride();
        self.check_table_bounds(base, args_cnt, stride, "ESD command_args table")?;

        let ps = self.ptr_size();
        let mut args = Vec::with_capacity(args_cnt);
        for i in 0..args_cnt {
            let pos = base + i * stride;
            let bc_off_raw = self.read_ptr_val(pos, "ESD arg bytecode_offset")?;
            let bc_len = self.read_count(pos + ps, "ESD arg bytecode_len")?;
            args.push(self.read_bytecode_slice(bc_off_raw, bc_len, "ESD command arg")?);
        }
        Ok(args)
    }

    fn read_bytecode_slice(
        &self,
        off_raw: i64,
        len: usize,
        context: &'static str,
    ) -> Result<Vec<u8>, FormatError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let start =
            self.resolve_offset(off_raw, context)?
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "ESD",
                    detail: format!("non-zero bytecode length {len} with null offset in {context}"),
                })?;
        let end = start.checked_add(len).ok_or(FormatError::UnexpectedEof {
            context,
            offset: start,
            needed: len,
        })?;
        let slice = self
            .data
            .get(start..end)
            .ok_or_else(|| FormatError::UnexpectedEof {
                context,
                offset: self.data.len(),
                needed: end.saturating_sub(self.data.len()),
            })?;
        Ok(slice.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bnd4::{Bnd4WriteEntry, encode_bnd4};
    use crate::dcx::encode_dcx_dflt;

    struct SyntheticEsdBuilder {
        long_format: bool,
        name: Option<String>,
        groups: Vec<EsdStateGroup>,
    }

    impl SyntheticEsdBuilder {
        fn new(long_format: bool, name: Option<&str>, groups: Vec<EsdStateGroup>) -> Self {
            Self {
                long_format,
                name: name.map(str::to_owned),
                groups,
            }
        }

        fn push_ptr(buf: &mut Vec<u8>, long: bool, val: i64) {
            if long {
                buf.extend_from_slice(&val.to_le_bytes());
            } else {
                buf.extend_from_slice(&(val as i32).to_le_bytes());
            }
        }

        fn patch_ptr(buf: &mut [u8], pos: usize, long: bool, val: i64) {
            if long {
                buf[pos..pos + 8].copy_from_slice(&val.to_le_bytes());
            } else {
                buf[pos..pos + 4].copy_from_slice(&(val as i32).to_le_bytes());
            }
        }

        fn build(&self) -> Vec<u8> {
            let long = self.long_format;
            let ps = if long { 8 } else { 4 };
            let proj_size = if long { 0x48 } else { 0x2C };
            let sg_stride = ps * 4;
            let st_stride = ps * 9;
            let cond_stride = ps * 7;
            let cmd_stride = 8 + ps * 2;
            let arg_stride = ps * 2;

            // Flatten tables in canonical DS2 order
            let mut payload = vec![0u8; proj_size];
            payload[0..4].copy_from_slice(&1u32.to_le_bytes());
            payload[4..20].copy_from_slice(&[0x11; 16]);

            let sg_offset = payload.len();
            payload.resize(sg_offset + self.groups.len() * sg_stride, 0);

            // Pre-assign state offsets (including +1 trailing duplicate slot per group)
            let states_start = payload.len();
            let mut group_state_maps: Vec<HashMap<u32, usize>> = Vec::new();
            let mut total_state_slots = 0usize;
            for g in &self.groups {
                let mut map = HashMap::new();
                for &sid in g.states.keys() {
                    let pos = states_start + total_state_slots * st_stride;
                    map.insert(sid, pos);
                    total_state_slots += 1;
                }
                if !g.states.is_empty() {
                    total_state_slots += 1;
                }
                group_state_maps.push(map);
            }
            payload.resize(states_start + total_state_slots * st_stride, 0);

            // Collect conditions, commands, args, cond_ptrs, bytecodes
            struct FlatCond<'a> {
                target_off: i64,
                cond: &'a EsdCondition,
                sub_indices: Vec<usize>,
                pass_cmd_start: usize,
            }
            let mut flat_conds: Vec<FlatCond<'_>> = Vec::new();
            let mut flat_cmds: Vec<&EsdCommand> = Vec::new();
            let mut flat_args: Vec<&[u8]> = Vec::new();

            fn collect_cond<'a>(
                cond: &'a EsdCondition,
                state_map: &HashMap<u32, usize>,
                flat_conds: &mut Vec<FlatCond<'a>>,
                flat_cmds: &mut Vec<&'a EsdCommand>,
                flat_args: &mut Vec<&'a [u8]>,
            ) -> usize {
                let pass_cmd_start = flat_cmds.len();
                for cmd in &cond.pass_commands {
                    flat_cmds.push(cmd);
                    for a in &cmd.args {
                        flat_args.push(a.as_slice());
                    }
                }
                let mut sub_indices = Vec::new();
                for sub in &cond.subconditions {
                    sub_indices.push(collect_cond(
                        sub, state_map, flat_conds, flat_cmds, flat_args,
                    ));
                }
                let idx = flat_conds.len();
                let target_off = cond
                    .target_state
                    .map(|sid| state_map[&sid] as i64)
                    .unwrap_or(-1);
                flat_conds.push(FlatCond {
                    target_off,
                    cond,
                    sub_indices,
                    pass_cmd_start,
                });
                idx
            }

            // Per-state metadata
            struct StateMeta {
                pos: usize,
                cond_indices: Vec<usize>,
                entry_start: usize,
                entry_cnt: usize,
                exit_start: usize,
                exit_cnt: usize,
                while_start: usize,
                while_cnt: usize,
            }
            let mut state_metas = Vec::new();

            for (gi, g) in self.groups.iter().enumerate() {
                let sg_pos = sg_offset + gi * sg_stride;
                Self::patch_ptr(&mut payload, sg_pos, long, i64::from(g.id));
                let first_state_pos = g
                    .states
                    .keys()
                    .next()
                    .map(|sid| group_state_maps[gi][sid] as i64)
                    .unwrap_or(-1);
                Self::patch_ptr(&mut payload, sg_pos + ps, long, first_state_pos);
                Self::patch_ptr(&mut payload, sg_pos + ps * 2, long, g.states.len() as i64);
                Self::patch_ptr(&mut payload, sg_pos + ps * 3, long, first_state_pos);

                for (&sid, st) in &g.states {
                    let st_pos = group_state_maps[gi][&sid];
                    let mut cond_indices = Vec::new();
                    for c in &st.conditions {
                        cond_indices.push(collect_cond(
                            c,
                            &group_state_maps[gi],
                            &mut flat_conds,
                            &mut flat_cmds,
                            &mut flat_args,
                        ));
                    }
                    let entry_start = flat_cmds.len();
                    for cmd in &st.entry_commands {
                        flat_cmds.push(cmd);
                        for a in &cmd.args {
                            flat_args.push(a.as_slice());
                        }
                    }
                    let exit_start = flat_cmds.len();
                    for cmd in &st.exit_commands {
                        flat_cmds.push(cmd);
                        for a in &cmd.args {
                            flat_args.push(a.as_slice());
                        }
                    }
                    let while_start = flat_cmds.len();
                    for cmd in &st.while_commands {
                        flat_cmds.push(cmd);
                        for a in &cmd.args {
                            flat_args.push(a.as_slice());
                        }
                    }
                    state_metas.push(StateMeta {
                        pos: st_pos,
                        cond_indices,
                        entry_start,
                        entry_cnt: st.entry_commands.len(),
                        exit_start,
                        exit_cnt: st.exit_commands.len(),
                        while_start,
                        while_cnt: st.while_commands.len(),
                    });
                }
            }

            let cond_table_start = payload.len();
            payload.resize(cond_table_start + flat_conds.len() * cond_stride, 0);
            let cmd_table_start = payload.len();
            payload.resize(cmd_table_start + flat_cmds.len() * cmd_stride, 0);
            let arg_table_start = payload.len();
            payload.resize(arg_table_start + flat_args.len() * arg_stride, 0);

            let cptr_start = payload.len();
            // Write condition pointer arrays for states and subconditions
            let mut sub_ptrs_offsets = vec![-1i64; flat_conds.len()];
            for (ci, fc) in flat_conds.iter().enumerate() {
                if !fc.sub_indices.is_empty() {
                    sub_ptrs_offsets[ci] = payload.len() as i64;
                    for &sub_idx in &fc.sub_indices {
                        Self::push_ptr(
                            &mut payload,
                            long,
                            (cond_table_start + sub_idx * cond_stride) as i64,
                        );
                    }
                }
            }
            for sm in &state_metas {
                let cptr_off = if sm.cond_indices.is_empty() {
                    -1
                } else {
                    let off = payload.len() as i64;
                    for &ci in &sm.cond_indices {
                        Self::push_ptr(
                            &mut payload,
                            long,
                            (cond_table_start + ci * cond_stride) as i64,
                        );
                    }
                    off
                };
                let sid = Self::read_ptr_static(&payload, sm.pos, long);
                let _ = sid;
                let cmd_off = |start: usize, cnt: usize| -> i64 {
                    if cnt == 0 {
                        -1
                    } else {
                        (cmd_table_start + start * cmd_stride) as i64
                    }
                };
                Self::patch_ptr(&mut payload, sm.pos + ps, long, cptr_off);
                Self::patch_ptr(
                    &mut payload,
                    sm.pos + ps * 2,
                    long,
                    sm.cond_indices.len() as i64,
                );
                Self::patch_ptr(
                    &mut payload,
                    sm.pos + ps * 3,
                    long,
                    cmd_off(sm.entry_start, sm.entry_cnt),
                );
                Self::patch_ptr(&mut payload, sm.pos + ps * 4, long, sm.entry_cnt as i64);
                Self::patch_ptr(
                    &mut payload,
                    sm.pos + ps * 5,
                    long,
                    cmd_off(sm.exit_start, sm.exit_cnt),
                );
                Self::patch_ptr(&mut payload, sm.pos + ps * 6, long, sm.exit_cnt as i64);
                Self::patch_ptr(
                    &mut payload,
                    sm.pos + ps * 7,
                    long,
                    cmd_off(sm.while_start, sm.while_cnt),
                );
                Self::patch_ptr(&mut payload, sm.pos + ps * 8, long, sm.while_cnt as i64);
            }

            // Patch state IDs and duplicate trailing slots
            for (gi, g) in self.groups.iter().enumerate() {
                for &sid in g.states.keys() {
                    let st_pos = group_state_maps[gi][&sid];
                    Self::patch_ptr(&mut payload, st_pos, long, i64::from(sid));
                }
                if let Some((&first_sid, _)) = g.states.iter().next() {
                    let first_pos = group_state_maps[gi][&first_sid];
                    let dup_pos = first_pos + g.states.len() * st_stride;
                    let first_slice = payload[first_pos..first_pos + st_stride].to_vec();
                    payload[dup_pos..dup_pos + st_stride].copy_from_slice(&first_slice);
                }
            }

            let cptr_count = (payload.len() - cptr_start) / ps;

            // Write bytecode slices for conditions & args
            let mut arg_cursor = 0usize;
            for (ci, cmd) in flat_cmds.iter().enumerate() {
                let cpos = cmd_table_start + ci * cmd_stride;
                payload[cpos..cpos + 4].copy_from_slice(&cmd.bank.to_le_bytes());
                payload[cpos + 4..cpos + 8].copy_from_slice(&cmd.id.to_le_bytes());
                let aoff = if cmd.args.is_empty() {
                    -1
                } else {
                    (arg_table_start + arg_cursor * arg_stride) as i64
                };
                Self::patch_ptr(&mut payload, cpos + 8, long, aoff);
                Self::patch_ptr(&mut payload, cpos + 8 + ps, long, cmd.args.len() as i64);
                for arg in &cmd.args {
                    let apos = arg_table_start + arg_cursor * arg_stride;
                    let bc_off = payload.len() as i64;
                    payload.extend_from_slice(arg);
                    Self::patch_ptr(&mut payload, apos, long, bc_off);
                    Self::patch_ptr(&mut payload, apos + ps, long, arg.len() as i64);
                    arg_cursor += 1;
                }
            }

            for (ci, fc) in flat_conds.iter().enumerate() {
                let pos = cond_table_start + ci * cond_stride;
                let ev_off = payload.len() as i64;
                payload.extend_from_slice(&fc.cond.evaluator);
                Self::patch_ptr(&mut payload, pos, long, fc.target_off);
                let pass_off = if fc.cond.pass_commands.is_empty() {
                    -1
                } else {
                    (cmd_table_start + fc.pass_cmd_start * cmd_stride) as i64
                };
                Self::patch_ptr(&mut payload, pos + ps, long, pass_off);
                Self::patch_ptr(
                    &mut payload,
                    pos + ps * 2,
                    long,
                    fc.cond.pass_commands.len() as i64,
                );
                Self::patch_ptr(&mut payload, pos + ps * 3, long, sub_ptrs_offsets[ci]);
                Self::patch_ptr(
                    &mut payload,
                    pos + ps * 4,
                    long,
                    fc.sub_indices.len() as i64,
                );
                Self::patch_ptr(&mut payload, pos + ps * 5, long, ev_off);
                Self::patch_ptr(
                    &mut payload,
                    pos + ps * 6,
                    long,
                    fc.cond.evaluator.len() as i64,
                );
            }

            let bytecode_end = payload.len();
            let (name_off, name_len) = if let Some(name) = &self.name {
                if payload.len() % 2 != 0 {
                    payload.push(0);
                }
                let off = payload.len() as i64;
                let mut units: Vec<u16> = name.encode_utf16().collect();
                units.push(0);
                for u in &units {
                    payload.extend_from_slice(&u.to_le_bytes());
                }
                (off, units.len() as i64)
            } else {
                (-1, 0)
            };

            // Patch Project header
            let fields_base = if long { 0x18 } else { 0x14 };
            Self::patch_ptr(&mut payload, fields_base, long, sg_offset as i64);
            Self::patch_ptr(
                &mut payload,
                fields_base + ps,
                long,
                self.groups.len() as i64,
            );
            Self::patch_ptr(&mut payload, fields_base + ps * 2, long, name_off);
            Self::patch_ptr(&mut payload, fields_base + ps * 3, long, name_len);

            let mut out = Vec::with_capacity(ESD_OUTER_HEADER_SIZE + payload.len());
            out.extend_from_slice(if long { b"fsSL" } else { b"fSSL" });
            for w in [
                1u32,
                2,
                2,
                ESD_HEADER_TABLE_OFFSET,
                payload.len() as u32,
                ESD_TABLE_COUNT,
                proj_size as u32,
                1,
                sg_stride as u32,
                self.groups.len() as u32,
                st_stride as u32,
                total_state_slots as u32,
                cond_stride as u32,
                flat_conds.len() as u32,
                cmd_stride as u32,
                flat_cmds.len() as u32,
                arg_stride as u32,
                flat_args.len() as u32,
                cptr_start as u32,
                cptr_count as u32,
                bytecode_end as u32,
                name_len as u32,
                bytecode_end as u32,
                0,
                payload.len() as u32,
                0,
            ] {
                out.extend_from_slice(&w.to_le_bytes());
            }
            out.extend_from_slice(&payload);
            out
        }

        fn read_ptr_static(buf: &[u8], pos: usize, long: bool) -> i64 {
            if long {
                i64::from_le_bytes(buf[pos..pos + 8].try_into().unwrap())
            } else {
                i64::from(i32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()))
            }
        }
    }

    fn sample_groups() -> Vec<EsdStateGroup> {
        let mut states0 = BTreeMap::new();
        states0.insert(
            0,
            EsdState {
                id: 0,
                entry_commands: vec![EsdCommand {
                    bank: 1,
                    id: 10,
                    args: vec![vec![0x41, 0xA1], vec![0x82, 100, 0, 0, 0, 0xA1]],
                }],
                exit_commands: vec![EsdCommand {
                    bank: 5,
                    id: 22,
                    args: vec![],
                }],
                while_commands: vec![EsdCommand {
                    bank: 6,
                    id: 33,
                    args: vec![vec![0x42, 0xA1]],
                }],
                conditions: vec![EsdCondition {
                    target_state: None,
                    pass_commands: vec![],
                    subconditions: vec![EsdCondition {
                        target_state: Some(1),
                        pass_commands: vec![EsdCommand {
                            bank: 7,
                            id: 99,
                            args: vec![vec![0x40, 0xA1]],
                        }],
                        subconditions: vec![],
                        evaluator: vec![0x82, 100, 0, 0, 0, 0x41, 0x85, 0x9F, 0xA1],
                    }],
                    evaluator: vec![0x41, 0xA1],
                }],
            },
        );
        states0.insert(
            1,
            EsdState {
                id: 1,
                entry_commands: vec![],
                exit_commands: vec![],
                while_commands: vec![],
                conditions: vec![EsdCondition {
                    target_state: Some(0),
                    pass_commands: vec![],
                    subconditions: vec![],
                    evaluator: vec![0x41, 0xA1],
                }],
            },
        );

        let mut states1 = BTreeMap::new();
        states1.insert(
            0,
            EsdState {
                id: 0,
                entry_commands: vec![],
                exit_commands: vec![],
                while_commands: vec![],
                conditions: vec![],
            },
        );

        vec![
            EsdStateGroup {
                id: 100,
                states: states0,
            },
            EsdStateGroup {
                id: 200,
                states: states1,
            },
        ]
    }

    #[test]
    fn round_trips_64bit_32bit_dcx_and_bnd4_esds() {
        let groups = sample_groups();
        for long_format in [true, false] {
            let raw =
                SyntheticEsdBuilder::new(long_format, Some("test_majula_esd"), groups.clone())
                    .build();
            let parsed = EsdFile::parse(&raw).unwrap();
            assert_eq!(parsed.long_format, long_format);
            assert_eq!(parsed.version_major, 2);
            assert_eq!(parsed.version_minor, 2);
            assert_eq!(parsed.name.as_deref(), Some("test_majula_esd"));
            assert_eq!(parsed.state_groups.len(), 2);
            assert_eq!(parsed.state_groups[&100], groups[0]);
            assert_eq!(parsed.state_groups[&200], groups[1]);

            let cond = &parsed.state_groups[&100].states[&0].conditions[0].subconditions[0];
            let bc = cond.decode_evaluator().unwrap();
            assert_eq!(bc.to_string(), "Query(100, [1]) == 0");

            let cmd_args = parsed.state_groups[&100].states[&0].entry_commands[0]
                .decode_args()
                .unwrap();
            assert_eq!(cmd_args.len(), 2);
            assert_eq!(cmd_args[0].to_string(), "1");
            assert_eq!(cmd_args[1].to_string(), "100");
        }

        // DCX-wrapped and BND4-wrapped round-trip
        let raw64 = SyntheticEsdBuilder::new(true, Some("dcx_esd"), groups.clone()).build();
        let dcx = encode_dcx_dflt(&raw64);
        let parsed_dcx = EsdFile::parse(&dcx).unwrap();
        assert_eq!(parsed_dcx.name.as_deref(), Some("dcx_esd"));

        let bnd = encode_bnd4(
            false,
            &[Bnd4WriteEntry {
                id: 0,
                path: "ezstate/event_test.esd",
                payload: &raw64,
                compress_zlib: false,
            }],
        );
        let from_bnd = EsdFile::parse_from_bnd(&bnd).unwrap();
        assert_eq!(from_bnd.len(), 1);
        assert_eq!(from_bnd[0].0, "ezstate/event_test.esd");
        assert_eq!(from_bnd[0].1.state_groups[&100], groups[0]);
    }

    #[test]
    fn rejects_malformed_truncated_oob_and_cyclic_esds() {
        // Invalid magic
        assert!(matches!(
            EsdFile::parse(b"NOPE\x00\x00\x00\x00"),
            Err(FormatError::UnexpectedEof { .. })
        ));
        let mut bad_magic = vec![0u8; ESD_OUTER_HEADER_SIZE];
        bad_magic[0..4].copy_from_slice(b"TAE ");
        assert!(matches!(
            EsdFile::parse(&bad_magic),
            Err(FormatError::InvalidMagic { format: "ESD", .. })
        ));

        // Non-ESD DLSerial header (table_off = 0x7C, table_count = 11)
        let mut non_esd = vec![0u8; ESD_OUTER_HEADER_SIZE + 64];
        non_esd[0..4].copy_from_slice(b"fsSL");
        non_esd[0x10..0x14].copy_from_slice(&0x7Cu32.to_le_bytes());
        non_esd[0x18..0x1C].copy_from_slice(&11u32.to_le_bytes());
        assert!(matches!(
            EsdFile::parse(&non_esd),
            Err(FormatError::UnsupportedVersion { format: "ESD", .. })
        ));

        // Truncated payload
        let valid = SyntheticEsdBuilder::new(true, None, sample_groups()).build();
        assert!(matches!(
            EsdFile::parse(&valid[..valid.len() - 16]),
            Err(FormatError::UnexpectedEof { .. })
        ));

        // Out-of-bounds state group offset
        let mut oob_sg = valid.clone();
        let bad_off = (oob_sg.len() as i64).to_le_bytes();
        oob_sg[ESD_OUTER_HEADER_SIZE + 0x18..ESD_OUTER_HEADER_SIZE + 0x20]
            .copy_from_slice(&bad_off);
        assert!(matches!(
            EsdFile::parse(&oob_sg),
            Err(FormatError::UnexpectedEof { .. })
        ));

        // Cyclic condition pointer (self-looping subcondition)
        let mut cyclic = valid.clone();
        // Locate condition 0 (subcondition) and condition 1 (parent) in payload:
        // State 0's condition_ptrs points to condition 1; make condition 0 point to itself as subcondition!
        let parsed = EsdFile::parse(&valid).unwrap();
        assert_eq!(parsed.state_groups.len(), 2);
        let payload_start = ESD_OUTER_HEADER_SIZE;
        let sg_off = i64::from_le_bytes(
            cyclic[payload_start + 0x18..payload_start + 0x20]
                .try_into()
                .unwrap(),
        ) as usize;
        let st0_off = i64::from_le_bytes(
            cyclic[payload_start + sg_off + 8..payload_start + sg_off + 16]
                .try_into()
                .unwrap(),
        ) as usize;
        let cptr_off = i64::from_le_bytes(
            cyclic[payload_start + st0_off + 8..payload_start + st0_off + 16]
                .try_into()
                .unwrap(),
        ) as usize;
        let cond1_off = i64::from_le_bytes(
            cyclic[payload_start + cptr_off..payload_start + cptr_off + 8]
                .try_into()
                .unwrap(),
        ) as usize;
        let sub_ptrs_off = i64::from_le_bytes(
            cyclic[payload_start + cond1_off + 24..payload_start + cond1_off + 32]
                .try_into()
                .unwrap(),
        ) as usize;
        // Overwrite sub_ptrs[0] to point back to cond1_off (self-cycle)
        cyclic[payload_start + sub_ptrs_off..payload_start + sub_ptrs_off + 8]
            .copy_from_slice(&(cond1_off as i64).to_le_bytes());
        assert!(matches!(
            EsdFile::parse(&cyclic),
            Err(FormatError::MalformedRecord { format: "ESD", .. })
        ));

        // Excessive subcondition nesting (> MAX_SUBCONDITION_DEPTH)
        let mut deep_cond = EsdCondition {
            target_state: Some(0),
            pass_commands: vec![],
            subconditions: vec![],
            evaluator: vec![0x41, 0xA1],
        };
        for _ in 0..=MAX_SUBCONDITION_DEPTH {
            deep_cond = EsdCondition {
                target_state: None,
                pass_commands: vec![],
                subconditions: vec![deep_cond],
                evaluator: vec![0x41, 0xA1],
            };
        }
        let mut deep_states = BTreeMap::new();
        deep_states.insert(
            0,
            EsdState {
                id: 0,
                entry_commands: vec![],
                exit_commands: vec![],
                while_commands: vec![],
                conditions: vec![deep_cond],
            },
        );
        let deep_raw = SyntheticEsdBuilder::new(
            true,
            None,
            vec![EsdStateGroup {
                id: 1,
                states: deep_states,
            }],
        )
        .build();
        assert!(matches!(
            EsdFile::parse(&deep_raw),
            Err(FormatError::MalformedRecord { format: "ESD", .. })
        ));
    }

    #[test]
    #[ignore = "requires local DS2_GAME_DIR retail Dark Souls II: SotFS installation"]
    fn audits_retail_sotfs_esd_and_bytecode_catalog() {
        use aes::Aes128;
        use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};
        use std::collections::BTreeSet;
        use std::fs::{self, File};
        use std::io::{Read, Seek, SeekFrom};
        use std::path::PathBuf;

        fn resolve_game_root() -> PathBuf {
            let raw = std::env::var_os("DS2_GAME_DIR").expect("DS2_GAME_DIR must be set");
            let p = PathBuf::from(raw);
            let sub = p.join("Game");
            if sub.is_dir() { sub } else { p }
        }

        fn bhd_hash(path: &str) -> u32 {
            let norm = format!("/{}", path.trim_matches('/').to_ascii_lowercase());
            norm.bytes()
                .fold(0u32, |h, b| h.wrapping_mul(37).wrapping_add(u32::from(b)))
        }

        // Minimal self-contained RSA-2048 public-key decryptor for GameDataEbl.bhd
        type U2048 = [u64; 32];

        fn from_be_bytes(bytes: &[u8]) -> U2048 {
            let mut out = [0u64; 32];
            for (i, &b) in bytes.iter().rev().enumerate() {
                let limb = i / 8;
                if limb < 32 {
                    out[limb] |= u64::from(b) << ((i % 8) * 8);
                }
            }
            out
        }

        fn to_be_bytes(v: &U2048, out: &mut [u8]) {
            for (i, slot) in out.iter_mut().rev().enumerate() {
                let limb = i / 8;
                *slot = if limb < 32 {
                    ((v[limb] >> ((i % 8) * 8)) & 0xFF) as u8
                } else {
                    0
                };
            }
        }

        fn cmp_u2048(a: &U2048, b: &U2048) -> std::cmp::Ordering {
            for i in (0..32).rev() {
                match a[i].cmp(&b[i]) {
                    std::cmp::Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            std::cmp::Ordering::Equal
        }

        fn sub_in_place(a: &mut U2048, b: &U2048) {
            let mut borrow = 0u128;
            for i in 0..32 {
                let ai = u128::from(a[i]);
                let bi = u128::from(b[i]) + borrow;
                if ai >= bi {
                    a[i] = (ai - bi) as u64;
                    borrow = 0;
                } else {
                    a[i] = ((1u128 << 64) + ai - bi) as u64;
                    borrow = 1;
                }
            }
        }

        fn add_mod(a: &U2048, b: &U2048, m: &U2048) -> U2048 {
            let mut sum = [0u64; 32];
            let mut carry = 0u128;
            for i in 0..32 {
                let s = u128::from(a[i]) + u128::from(b[i]) + carry;
                sum[i] = s as u64;
                carry = s >> 64;
            }
            if carry != 0 || cmp_u2048(&sum, m) != std::cmp::Ordering::Less {
                sub_in_place(&mut sum, m);
            }
            sum
        }

        fn mont_params(n: &U2048) -> (u64, U2048) {
            let mut inv = 1u64;
            for _ in 0..6 {
                inv = inv.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inv)));
            }
            let n0_prime = inv.wrapping_neg();
            let mut r2 = [0u64; 32];
            r2[0] = 1;
            for _ in 0..4096 {
                r2 = add_mod(&r2, &r2, n);
            }
            (n0_prime, r2)
        }

        fn mont_mul(a: &U2048, b: &U2048, n: &U2048, n0_prime: u64) -> U2048 {
            let mut t = [0u64; 34];
            for &ai in a {
                let mut carry = 0u128;
                for j in 0..32 {
                    let sum = u128::from(t[j]) + u128::from(ai) * u128::from(b[j]) + carry;
                    t[j] = sum as u64;
                    carry = sum >> 64;
                }
                let sum = u128::from(t[32]) + carry;
                t[32] = sum as u64;
                t[33] = (sum >> 64) as u64;

                let m = t[0].wrapping_mul(n0_prime);
                let mut carry = (u128::from(t[0]) + u128::from(m) * u128::from(n[0])) >> 64;
                for j in 1..32 {
                    let sum = u128::from(t[j]) + u128::from(m) * u128::from(n[j]) + carry;
                    t[j - 1] = sum as u64;
                    carry = sum >> 64;
                }
                let sum = u128::from(t[32]) + carry;
                t[31] = sum as u64;
                t[32] = t[33] + ((sum >> 64) as u64);
                t[33] = 0;
            }
            let mut out = [0u64; 32];
            out.copy_from_slice(&t[..32]);
            if t[32] != 0 || cmp_u2048(&out, n) != std::cmp::Ordering::Less {
                sub_in_place(&mut out, n);
            }
            out
        }

        fn pow_mod(base: &U2048, exp_be: &[u8], n: &U2048, n0_prime: u64, r2: &U2048) -> U2048 {
            let mut one = [0u64; 32];
            one[0] = 1;
            let b_mont = mont_mul(base, r2, n, n0_prime);
            let mut res_mont = mont_mul(&one, r2, n, n0_prime);
            for &byte in exp_be {
                for bit in (0..8).rev() {
                    res_mont = mont_mul(&res_mont, &res_mont, n, n0_prime);
                    if (byte >> bit) & 1 != 0 {
                        res_mont = mont_mul(&res_mont, &b_mont, n, n0_prime);
                    }
                }
            }
            mont_mul(&res_mont, &one, n, n0_prime)
        }

        fn parse_rsa_pem(pem: &str) -> (U2048, Vec<u8>) {
            let b64: String = pem
                .lines()
                .map(str::trim)
                .filter(|l| !l.starts_with("-----") && !l.is_empty())
                .collect();
            let mut der = Vec::with_capacity(b64.len() * 3 / 4);
            let mut acc = 0u32;
            let mut bits = 0u32;
            for b in b64.bytes() {
                let val = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    b'=' => break,
                    _ => continue,
                };
                acc = (acc << 6) | u32::from(val);
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    der.push(((acc >> bits) & 0xFF) as u8);
                }
            }
            fn tlv(buf: &[u8], pos: usize) -> (u8, &[u8], usize) {
                let tag = buf[pos];
                let mut p = pos + 1;
                let mut len = usize::from(buf[p]);
                p += 1;
                if len & 0x80 != 0 {
                    let n = len & 0x7F;
                    len = 0;
                    for _ in 0..n {
                        len = (len << 8) | usize::from(buf[p]);
                        p += 1;
                    }
                }
                (tag, &buf[p..p + len], p + len)
            }
            let (_, outer, _) = tlv(&der, 0);
            let (t1, v1, p1) = tlv(outer, 0);
            let (mod_bytes, exp_bytes) = if t1 == 0x30 {
                let (_, bit_val, _) = tlv(outer, p1);
                let (_, inner, _) = tlv(&bit_val[1..], 0);
                let (_, mb, pm) = tlv(inner, 0);
                let (_, eb, _) = tlv(inner, pm);
                (mb, eb)
            } else {
                let (_, eb, _) = tlv(outer, p1);
                (v1, eb)
            };
            let trimmed_mod = mod_bytes
                .iter()
                .position(|&b| b != 0)
                .map_or(&[][..], |i| &mod_bytes[i..]);
            let trimmed_exp = exp_bytes
                .iter()
                .position(|&b| b != 0)
                .map_or(&[][..], |i| &exp_bytes[i..]);
            (from_be_bytes(trimmed_mod), trimmed_exp.to_vec())
        }

        let game_root = resolve_game_root();
        let pem = fs::read_to_string(game_root.join("GameDataKeyCode.pem"))
            .expect("read GameDataKeyCode.pem");
        let (modulus, exp_be) = parse_rsa_pem(&pem);
        let (n0_prime, r2) = mont_params(&modulus);
        let enc_bhd = fs::read(game_root.join("GameDataEbl.bhd")).expect("read GameDataEbl.bhd");
        let block_in = 256usize;
        let block_out = 255usize;
        assert_eq!(enc_bhd.len() % block_in, 0);
        let mut plain_bhd = vec![0u8; (enc_bhd.len() / block_in) * block_out];
        for (i, chunk) in enc_bhd.chunks_exact(block_in).enumerate() {
            let c = from_be_bytes(chunk);
            let m = pow_mod(&c, &exp_be, &modulus, n0_prime, &r2);
            to_be_bytes(&m, &mut plain_bhd[i * block_out..(i + 1) * block_out]);
        }
        assert_eq!(&plain_bhd[0..4], b"BHD5");
        let file_size = u32::from_le_bytes(plain_bhd[12..16].try_into().unwrap()) as usize;
        plain_bhd.truncate(file_size);
        let bucket_count = u32::from_le_bytes(plain_bhd[16..20].try_into().unwrap()) as usize;
        let buckets_offset = u32::from_le_bytes(plain_bhd[20..24].try_into().unwrap()) as usize;

        struct AesKeySpec {
            key: [u8; 16],
            ranges: Vec<(i64, i64)>,
        }

        struct BhdEntry {
            hash: u32,
            size: usize,
            offset: u64,
            aes_key: Option<AesKeySpec>,
        }

        let mut entries = Vec::new();
        let mut by_hash = HashMap::new();
        for b in 0..bucket_count {
            let bpos = buckets_offset + b * 8;
            let cnt = u32::from_le_bytes(plain_bhd[bpos..bpos + 4].try_into().unwrap()) as usize;
            let off =
                u32::from_le_bytes(plain_bhd[bpos + 4..bpos + 8].try_into().unwrap()) as usize;
            for i in 0..cnt {
                let pos = off + i * 32;
                let hash = u32::from_le_bytes(plain_bhd[pos..pos + 4].try_into().unwrap());
                let size =
                    u32::from_le_bytes(plain_bhd[pos + 4..pos + 8].try_into().unwrap()) as usize;
                let data_off = u64::from_le_bytes(plain_bhd[pos + 8..pos + 16].try_into().unwrap());
                let aes_off =
                    u64::from_le_bytes(plain_bhd[pos + 24..pos + 32].try_into().unwrap()) as usize;
                let aes_key = if aes_off != 0 {
                    let mut key = [0u8; 16];
                    key.copy_from_slice(&plain_bhd[aes_off..aes_off + 16]);
                    let rcnt = i32::from_le_bytes(
                        plain_bhd[aes_off + 16..aes_off + 20].try_into().unwrap(),
                    ) as usize;
                    let mut ranges = Vec::with_capacity(rcnt);
                    for r in 0..rcnt {
                        let roff = aes_off + 20 + r * 16;
                        let s = i64::from_le_bytes(plain_bhd[roff..roff + 8].try_into().unwrap());
                        let e =
                            i64::from_le_bytes(plain_bhd[roff + 8..roff + 16].try_into().unwrap());
                        ranges.push((s, e));
                    }
                    Some(AesKeySpec { key, ranges })
                } else {
                    None
                };
                by_hash.insert(hash, entries.len());
                entries.push(BhdEntry {
                    hash,
                    size,
                    offset: data_off,
                    aes_key,
                });
            }
        }

        let mut bdt = File::open(game_root.join("GameDataEbl.bdt")).expect("open GameDataEbl.bdt");
        let read_bdt_prefix32 = |f: &mut File, e: &BhdEntry| -> [u8; 32] {
            let mut buf = [0u8; 32];
            f.seek(SeekFrom::Start(e.offset)).unwrap();
            f.read_exact(&mut buf).unwrap();
            if let Some(aes_spec) = &e.aes_key {
                let cipher = Aes128::new(&Array::from(aes_spec.key));
                for &(s, end) in &aes_spec.ranges {
                    if s == -1 || end == 0 || s == end || s >= 32 {
                        continue;
                    }
                    let start = s as usize;
                    let actual_end = if end == -1 {
                        32
                    } else {
                        (end as usize).min(32)
                    };
                    if actual_end > start {
                        for blk in buf[start..actual_end].as_chunks_mut::<16>().0 {
                            let mut arr = Array::from(*blk);
                            cipher.decrypt_block(&mut arr);
                            blk.copy_from_slice(&arr);
                        }
                    }
                }
            }
            buf
        };
        let read_bdt_entry = |f: &mut File, e: &BhdEntry| -> Vec<u8> {
            let mut buf = vec![0u8; e.size];
            f.seek(SeekFrom::Start(e.offset)).unwrap();
            f.read_exact(&mut buf).unwrap();
            if let Some(aes_spec) = &e.aes_key {
                let cipher = Aes128::new(&Array::from(aes_spec.key));
                for &(s, end) in &aes_spec.ranges {
                    if s == -1 || end == 0 || s == end {
                        continue;
                    }
                    let start = s as usize;
                    let actual_end = if end == -1 {
                        buf.len()
                    } else {
                        (end as usize).min(buf.len())
                    };
                    if actual_end > start {
                        for blk in buf[start..actual_end].as_chunks_mut::<16>().0 {
                            let mut arr = Array::from(*blk);
                            cipher.decrypt_block(&mut arr);
                            blk.copy_from_slice(&arr);
                        }
                    }
                }
            }
            buf
        };

        // 1. Verify named Majula event, talk/Emerald Herald/bonfire, and AI ESD files
        let majula_paths = [
            "ezstate/event_m10_04_00_00.esd",
            "ezstate/talk_m10_04_00_00.esd",
            "ezstate/ai100000.esd",
            "ezstate/ai100010.esd",
            "ezstate/ai227000.esd",
        ];
        for path in majula_paths {
            let idx = *by_hash
                .get(&bhd_hash(path))
                .unwrap_or_else(|| panic!("missing retail path {path}"));
            let bytes = read_bdt_entry(&mut bdt, &entries[idx]);
            let esd = EsdFile::parse(&bytes)
                .unwrap_or_else(|err| panic!("failed to parse {path}: {err}"));
            assert!(esd.long_format);
            assert!(!esd.state_groups.is_empty());
            if path == "ezstate/talk_m10_04_00_00.esd" {
                assert!(
                    esd.state_groups.contains_key(&7000),
                    "Emerald Herald state group 7000 missing"
                );
            }
        }

        // 2. Scan ALL retail ESD files in GameDataEbl and decode every bytecode stream
        let mut esd_files = 0usize;
        let mut event_files = 0usize;
        let mut talk_files = 0usize;
        let mut ai_files = 0usize;
        let mut total_groups = 0usize;
        let mut total_states = 0usize;
        struct AuditStats {
            total_conditions: usize,
            total_commands: usize,
            total_streams: usize,
            unknown_ops: usize,
            cmd_ids: BTreeSet<(i32, i32)>,
            query_ids: BTreeSet<i32>,
            opcode_histogram: [usize; 256],
        }

        let mut stats = AuditStats {
            total_conditions: 0,
            total_commands: 0,
            total_streams: 0,
            unknown_ops: 0,
            cmd_ids: BTreeSet::new(),
            query_ids: BTreeSet::new(),
            opcode_histogram: [0usize; 256],
        };

        fn audit_cmd(cmd: &EsdCommand, stats: &mut AuditStats) {
            stats.total_commands += 1;
            stats.cmd_ids.insert((cmd.bank, cmd.id));
            for arg in &cmd.args {
                audit_stream(arg, stats);
            }
        }

        fn audit_stream(bytes: &[u8], stats: &mut AuditStats) {
            stats.total_streams += 1;
            let bc = EsdBytecode::decode(bytes).expect("retail bytecode must decode cleanly");
            for (idx, op) in bc.ops().iter().enumerate() {
                let tag_idx = match op {
                    EsdOp::PushInt(v) if (-64..=63).contains(v) => (*v + 64) as usize,
                    EsdOp::PushFloat(_) => 0x80,
                    EsdOp::PushDouble(_) => 0x81,
                    EsdOp::PushInt(_) => 0x82,
                    EsdOp::GetEventArg => 0x83,
                    EsdOp::CallEnvQuery { argc } => {
                        if let Some(prev) = idx
                            .checked_sub(usize::from(*argc) + 1)
                            .and_then(|p| bc.ops().get(p))
                            && let EsdOp::PushInt(qid) = prev
                        {
                            stats.query_ids.insert(*qid);
                        }
                        0x84 + usize::from(*argc)
                    }
                    EsdOp::BinaryOp(EsdBinaryOp::Add) => 0x8C,
                    EsdOp::UnaryOp(EsdUnaryOp::Negate) => 0x8D,
                    EsdOp::BinaryOp(EsdBinaryOp::Sub) => 0x8E,
                    EsdOp::BinaryOp(EsdBinaryOp::Mul) => 0x8F,
                    EsdOp::BinaryOp(EsdBinaryOp::Div) => 0x90,
                    EsdOp::BinaryOp(EsdBinaryOp::Less) => 0x91,
                    EsdOp::BinaryOp(EsdBinaryOp::Greater) => 0x92,
                    EsdOp::BinaryOp(EsdBinaryOp::LessEqual) => 0x93,
                    EsdOp::BinaryOp(EsdBinaryOp::GreaterEqual) => 0x94,
                    EsdOp::BinaryOp(EsdBinaryOp::Equal) => 0x95,
                    EsdOp::BinaryOp(EsdBinaryOp::NotEqual) => 0x96,
                    EsdOp::UnaryOp(EsdUnaryOp::Abs) => 0x97,
                    EsdOp::BinaryOp(EsdBinaryOp::LogicalAnd) => 0x98,
                    EsdOp::BinaryOp(EsdBinaryOp::LogicalOr) => 0x99,
                    EsdOp::UnaryOp(EsdUnaryOp::LogicalNot) => 0x9A,
                    EsdOp::UnaryOp(EsdUnaryOp::LessZero) => 0x9B,
                    EsdOp::UnaryOp(EsdUnaryOp::GreaterZero) => 0x9C,
                    EsdOp::UnaryOp(EsdUnaryOp::LessEqualZero) => 0x9D,
                    EsdOp::UnaryOp(EsdUnaryOp::GreaterEqualZero) => 0x9E,
                    EsdOp::UnaryOp(EsdUnaryOp::EqualZero) => 0x9F,
                    EsdOp::UnaryOp(EsdUnaryOp::NotEqualZero) => 0xA0,
                    EsdOp::Terminate => 0xA1,
                    EsdOp::Nop => 0xA2,
                    EsdOp::GetMachineProperty(2) => 0xA3,
                    EsdOp::GetMachineProperty(3) => 0xA4,
                    EsdOp::GetMachineProperty(_) => 0xA3,
                    EsdOp::PushString(_) => 0xA5,
                    EsdOp::ContinueIfFalse => 0xA6,
                    EsdOp::StoreReg(r) => 0xA7 + usize::from(*r),
                    EsdOp::LoadReg(r) => 0xAF + usize::from(*r),
                    EsdOp::AbortIfFalse => 0xB7,
                    EsdOp::GetMachineArg => 0xB8,
                    EsdOp::GetMachineStatus => 0xB9,
                    EsdOp::PushMachineOngoing => 0xBA,
                    EsdOp::Unknown(b) => {
                        stats.unknown_ops += 1;
                        usize::from(*b)
                    }
                };
                stats.opcode_histogram[tag_idx] += 1;
            }
        }

        fn audit_cond(cond: &EsdCondition, stats: &mut AuditStats) {
            stats.total_conditions += 1;
            audit_stream(&cond.evaluator, stats);
            for cmd in &cond.pass_commands {
                audit_cmd(cmd, stats);
            }
            for sub in &cond.subconditions {
                audit_cond(sub, stats);
            }
        }

        for e in &entries {
            if e.size < ESD_OUTER_HEADER_SIZE {
                continue;
            }
            let pref = read_bdt_prefix32(&mut bdt, e);
            if &pref[0..4] != b"fsSL"
                || u32::from_le_bytes(pref[16..20].try_into().unwrap()) != ESD_HEADER_TABLE_OFFSET
            {
                continue;
            }
            let bytes = read_bdt_entry(&mut bdt, e);
            let esd = EsdFile::parse_raw(&bytes)
                .unwrap_or_else(|err| panic!("ESD parse failed for hash {:#010x}: {err}", e.hash));
            esd_files += 1;
            if let Some(name) = &esd.name {
                if name.starts_with("event_") {
                    event_files += 1;
                } else if name.starts_with("talk_") {
                    talk_files += 1;
                } else if name.starts_with("ai") {
                    ai_files += 1;
                }
            }
            total_groups += esd.state_groups.len();
            for group in esd.state_groups.values() {
                total_states += group.states.len();
                for state in group.states.values() {
                    for cmd in state
                        .entry_commands
                        .iter()
                        .chain(&state.exit_commands)
                        .chain(&state.while_commands)
                    {
                        audit_cmd(cmd, &mut stats);
                    }
                    for cond in &state.conditions {
                        audit_cond(cond, &mut stats);
                    }
                }
            }
        }

        println!(
            "Retail ESD audit: files={esd_files} (event={event_files}, talk={talk_files}, ai={ai_files}), \
             groups={total_groups}, states={total_states}, conditions={}, \
             commands={}, streams={}, unique_cmds={}, unique_queries={}, unknown_ops={}",
            stats.total_conditions,
            stats.total_commands,
            stats.total_streams,
            stats.cmd_ids.len(),
            stats.query_ids.len(),
            stats.unknown_ops
        );
        let active_ops: Vec<String> = (0x80..=0xFF)
            .filter(|&i| stats.opcode_histogram[i] > 0)
            .map(|i| format!("{i:#04x}:{}", stats.opcode_histogram[i]))
            .collect();
        println!("Active opcodes >= 0x80: {}", active_ops.join(", "));

        assert_eq!(esd_files, 538);
        assert_eq!(stats.unknown_ops, 0);
    }
}
