//! Clean-room `PARAMDEF` schema parser and typed `PARAM` row field decoder.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Primitive field type supported by FromSoftware `PARAMDEF` schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamFieldType {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    B32,
    F32,
    F64,
    Dummy8 { len: usize },
    FixStr { len: usize },
    FixStrW { count: usize },
}

impl ParamFieldType {
    /// Byte size of the underlying storage unit for this field type.
    pub fn storage_unit_bytes(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::B32 | Self::F32 => 4,
            Self::F64 => 8,
            Self::Dummy8 { len } | Self::FixStr { len } => len,
            Self::FixStrW { count } => count.saturating_mul(2),
        }
    }

    /// Returns `true` if this field type can pack sub-byte bitfields.
    pub fn supports_bitfield(self) -> bool {
        matches!(
            self,
            Self::U8
                | Self::I8
                | Self::U16
                | Self::I16
                | Self::U32
                | Self::I32
                | Self::Dummy8 { len: 1 }
        )
    }

    fn display_type_name(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::I8 => "s8",
            Self::U16 => "u16",
            Self::I16 => "s16",
            Self::U32 => "u32",
            Self::I32 => "s32",
            Self::B32 => "b32",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Dummy8 { .. } => "dummy8",
            Self::FixStr { .. } => "fixstr",
            Self::FixStrW { .. } => "fixstrW",
        }
    }
}

/// Single field definition inside a [`ParamDef`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamFieldDef {
    pub name: String,
    pub field_type: ParamFieldType,
    pub bit_width: Option<u8>,
    pub default_value: Option<f64>,
}

impl ParamFieldDef {
    /// Creates a new non-bitfield [`ParamFieldDef`].
    pub fn new(name: impl Into<String>, field_type: ParamFieldType) -> Self {
        Self {
            name: name.into(),
            field_type,
            bit_width: None,
            default_value: None,
        }
    }

    /// Attaches a bit-width to an integer or 1-byte `dummy8` field.
    pub fn with_bit_width(mut self, bits: u8) -> Result<Self, FormatError> {
        self.validate_bit_width(bits)?;
        self.bit_width = Some(bits);
        Ok(self)
    }

    fn validate_bit_width(&self, bits: u8) -> Result<(), FormatError> {
        let max_bits = self.field_type.storage_unit_bytes().saturating_mul(8);
        if !self.field_type.supports_bitfield() || bits == 0 || usize::from(bits) > max_bits {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!(
                    "invalid bit_width {bits} for field '{}' of type {:?}",
                    self.name, self.field_type
                ),
            });
        }
        Ok(())
    }

    /// Parses a Paramdex-style C declaration string (e.g. `"u8 enableGuard:1 = 1"`, `"fixstr tag[16]"`).
    pub fn parse_def_str(def: &str) -> Result<Self, FormatError> {
        let trimmed = def.trim();
        let (decl_part, default_value) = match trimmed.split_once('=') {
            Some((left, right)) => {
                let val = right.trim().parse::<f64>().ok();
                (left.trim(), val)
            }
            None => (trimmed, None),
        };

        let mut parts = decl_part.splitn(2, char::is_whitespace);
        let type_tok =
            parts
                .next()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("missing type token in field def '{def}'"),
                })?;
        let rest = parts.next().unwrap_or("").trim();
        if rest.is_empty() {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!("missing field name in field def '{def}'"),
            });
        }

        let (name_and_arr, bit_width) = match rest.rsplit_once(':') {
            Some((lhs, bits_str))
                if bits_str.starts_with(['-', '+'])
                    || bits_str.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                let bits = bits_str
                    .parse::<u8>()
                    .map_err(|_| FormatError::MalformedRecord {
                        format: "PARAMDEF",
                        detail: format!("invalid bitfield width '{bits_str}' in '{def}'"),
                    })?;
                (lhs.trim(), Some(bits))
            }
            _ => (rest, None),
        };

        let (name, array_len) = if let Some(open) = name_and_arr.rfind('[') {
            if !name_and_arr.ends_with(']') {
                return Err(FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("malformed array brackets in '{def}'"),
                });
            }
            let len_str = &name_and_arr[open + 1..name_and_arr.len() - 1];
            let len =
                len_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| FormatError::MalformedRecord {
                        format: "PARAMDEF",
                        detail: format!("invalid array length '{len_str}' in '{def}'"),
                    })?;
            (name_and_arr[..open].trim(), Some(len))
        } else {
            (name_and_arr, None)
        };

        if name.is_empty()
            || array_len == Some(0)
            || (array_len.is_some() && !matches!(type_tok, "dummy8" | "fixstr" | "fixstrW"))
        {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!("invalid field name or array in '{def}'"),
            });
        }

        let field_type = match type_tok {
            "u8" => ParamFieldType::U8,
            "s8" | "i8" => ParamFieldType::I8,
            "u16" => ParamFieldType::U16,
            "s16" | "i16" => ParamFieldType::I16,
            "u32" => ParamFieldType::U32,
            "s32" | "i32" => ParamFieldType::I32,
            "b32" => ParamFieldType::B32,
            "f32" | "angle32" => ParamFieldType::F32,
            "f64" => ParamFieldType::F64,
            "dummy8" => ParamFieldType::Dummy8 {
                len: array_len.unwrap_or(1),
            },
            "fixstr" => ParamFieldType::FixStr {
                len: array_len.ok_or_else(|| FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("fixstr requires explicit length in '{def}'"),
                })?,
            },
            "fixstrW" => ParamFieldType::FixStrW {
                count: array_len.ok_or_else(|| FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("fixstrW requires explicit length in '{def}'"),
                })?,
            },
            other => {
                return Err(FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("unsupported PARAMDEF field type '{other}'"),
                });
            }
        };

        let mut field = Self {
            name: name.to_owned(),
            field_type,
            bit_width: None,
            default_value,
        };
        if let Some(bits) = bit_width {
            field = field.with_bit_width(bits)?;
        }
        Ok(field)
    }

    fn internal_name_with_suffix(&self) -> String {
        match (self.field_type, self.bit_width) {
            (_, Some(bits)) => format!("{}:{bits}", self.name),
            (ParamFieldType::Dummy8 { len }, None) if len > 1 => format!("{}[{len}]", self.name),
            (ParamFieldType::FixStr { len }, None) => format!("{}[{len}]", self.name),
            (ParamFieldType::FixStrW { count }, None) => format!("{}[{count}]", self.name),
            _ => self.name.clone(),
        }
    }
}

/// Typed value decoded from a `PARAM` row field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    Bool(bool),
    F32(f32),
    F64(f64),
    Bytes(Vec<u8>),
    Str(String),
}

impl ParamValue {
    pub fn as_u8(&self) -> Option<u8> {
        match *self {
            Self::U8(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_i8(&self) -> Option<i8> {
        match *self {
            Self::I8(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_u16(&self) -> Option<u16> {
        match *self {
            Self::U16(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_i16(&self) -> Option<i16> {
        match *self {
            Self::I16(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match *self {
            Self::U32(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match *self {
            Self::I32(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Self::F32(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::F64(v) => Some(v),
            Self::F32(v) => Some(f64::from(v)),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(v) => Some(v),
            Self::U8(v) => Some(v != 0),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::U8(v) => Some(i64::from(v)),
            Self::I8(v) => Some(i64::from(v)),
            Self::U16(v) => Some(i64::from(v)),
            Self::I16(v) => Some(i64::from(v)),
            Self::U32(v) => Some(i64::from(v)),
            Self::I32(v) => Some(i64::from(v)),
            Self::Bool(v) => Some(i64::from(v)),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::U8(v) => Some(u64::from(v)),
            Self::U16(v) => Some(u64::from(v)),
            Self::U32(v) => Some(u64::from(v)),
            Self::I8(v) if v >= 0 => Some(v as u64),
            Self::I16(v) if v >= 0 => Some(v as u64),
            Self::I32(v) if v >= 0 => Some(v as u64),
            Self::Bool(v) => Some(u64::from(v)),
            _ => None,
        }
    }
}

/// Decoded field entry inside a [`DecodedParamRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodedParamField {
    pub name: String,
    pub byte_offset: usize,
    pub bit_offset: Option<u8>,
    pub value: ParamValue,
}

/// Fully decoded `PARAM` row containing all schema fields in declaration order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodedParamRow {
    pub id: u32,
    pub name: Option<String>,
    pub fields: Vec<DecodedParamField>,
}

impl DecodedParamRow {
    /// Returns the field value at column index `index`.
    pub fn field_at(&self, index: usize) -> Option<&ParamValue> {
        self.fields.get(index).map(|f| &f.value)
    }

    /// Returns the first field matching `name`.
    pub fn get(&self, name: &str) -> Option<&ParamValue> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| &f.value)
    }

    /// Returns the `nth` (0-indexed) field matching `name` (useful for repeated field names).
    pub fn get_nth(&self, name: &str, nth: usize) -> Option<&ParamValue> {
        self.fields
            .iter()
            .filter(|f| f.name == name)
            .nth(nth)
            .map(|f| &f.value)
    }

    fn require_field(&self, name: &str) -> Result<&ParamValue, FormatError> {
        self.get(name).ok_or_else(|| FormatError::EntryNotFound {
            format: "PARAM",
            entry: name.to_owned(),
        })
    }

    pub fn req_u8(&self, name: &str) -> Result<u8, FormatError> {
        self.require_field(name)?
            .as_u8()
            .ok_or_else(|| type_err(name, "u8"))
    }

    pub fn req_i8(&self, name: &str) -> Result<i8, FormatError> {
        self.require_field(name)?
            .as_i8()
            .ok_or_else(|| type_err(name, "i8"))
    }

    pub fn req_u16(&self, name: &str) -> Result<u16, FormatError> {
        self.require_field(name)?
            .as_u16()
            .ok_or_else(|| type_err(name, "u16"))
    }

    pub fn req_i16(&self, name: &str) -> Result<i16, FormatError> {
        self.require_field(name)?
            .as_i16()
            .ok_or_else(|| type_err(name, "i16"))
    }

    pub fn req_u32(&self, name: &str) -> Result<u32, FormatError> {
        self.require_field(name)?
            .as_u32()
            .ok_or_else(|| type_err(name, "u32"))
    }

    pub fn req_i32(&self, name: &str) -> Result<i32, FormatError> {
        self.require_field(name)?
            .as_i32()
            .ok_or_else(|| type_err(name, "i32"))
    }

    pub fn req_f32(&self, name: &str) -> Result<f32, FormatError> {
        self.require_field(name)?
            .as_f32()
            .ok_or_else(|| type_err(name, "f32"))
    }

    pub fn req_bool(&self, name: &str) -> Result<bool, FormatError> {
        self.require_field(name)?
            .as_bool()
            .ok_or_else(|| type_err(name, "bool"))
    }

    pub fn req_str(&self, name: &str) -> Result<&str, FormatError> {
        self.require_field(name)?
            .as_str()
            .ok_or_else(|| type_err(name, "str"))
    }
}

fn type_err(name: &str, expected: &str) -> FormatError {
    FormatError::MalformedRecord {
        format: "PARAM",
        detail: format!("field '{name}' is not {expected}"),
    }
}

#[derive(Debug, Clone, Copy)]
struct ParamFieldLayout {
    byte_offset: usize,
    bit_offset: Option<(u8, u8)>,
}

/// Clean-room `PARAMDEF` schema describing the binary layout of a `PARAM` table's rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamDef {
    pub param_type: String,
    pub data_version: u16,
    pub big_endian: bool,
    pub unicode: bool,
    pub format_version: u16,
    pub fields: Vec<ParamFieldDef>,
}

impl ParamDef {
    /// Creates an empty little-endian [`ParamDef`] for `param_type`.
    pub fn new(param_type: impl Into<String>, data_version: u16) -> Self {
        Self {
            param_type: param_type.into(),
            data_version,
            big_endian: false,
            unicode: true,
            format_version: 201,
            fields: Vec::new(),
        }
    }

    /// Appends a [`ParamFieldDef`].
    pub fn with_field(mut self, field: ParamFieldDef) -> Self {
        self.fields.push(field);
        self
    }

    /// Parses and appends a Paramdex-style field declaration string.
    pub fn with_def_str(mut self, def: &str) -> Result<Self, FormatError> {
        self.fields.push(ParamFieldDef::parse_def_str(def)?);
        Ok(self)
    }

    /// Parses a Paramdex XML `<PARAMDEF>` document.
    pub fn from_xml(xml: &str) -> Result<Self, FormatError> {
        let cleaned = strip_xml_comments(xml.trim_start_matches('\u{FEFF}'));
        let param_type =
            extract_xml_tag(&cleaned, "ParamType").ok_or_else(|| FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: "missing <ParamType> element".to_owned(),
            })?;
        let data_version = extract_xml_tag(&cleaned, "DataVersion")
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(1);
        let big_endian = extract_xml_tag(&cleaned, "BigEndian")
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"));
        let unicode = extract_xml_tag(&cleaned, "Unicode")
            .is_none_or(|s| s.trim().eq_ignore_ascii_case("true"));
        let format_version = extract_xml_tag(&cleaned, "FormatVersion")
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(201);

        let mut fields = Vec::new();
        let mut rest = cleaned.as_str();
        while let Some(pos) = rest.find("<Field") {
            let after = &rest[pos..];
            let tag_end = after
                .find('>')
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: "unclosed <Field> tag".to_owned(),
                })?;
            let tag_head = &after[..tag_end];
            if let Some(def_val) = extract_xml_attr(tag_head, "Def") {
                fields.push(ParamFieldDef::parse_def_str(&def_val)?);
            }
            rest = &after[tag_end + 1..];
        }

        Ok(Self {
            param_type,
            data_version,
            big_endian,
            unicode,
            format_version,
            fields,
        })
    }

    /// Parses a classic little-endian binary `PARAMDEF` (v101–v104 fixed 0xB0-byte field records).
    pub fn from_binary(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(bytes);
        let _file_size = cursor.read_u32_le("PARAMDEF file_size")?;
        let header_size = cursor.read_u16_le("PARAMDEF header_size")?;
        let data_version = cursor.read_u16_le("PARAMDEF data_version")?;
        let field_count = cursor.read_u16_le("PARAMDEF field_count")?;
        let field_size = cursor.read_u16_le("PARAMDEF field_size")?;
        let raw_type = cursor.read_array::<32>("PARAMDEF param_type")?;
        let param_type = decode_fixed_cstring(&raw_type);
        let big_endian = cursor.read_u8("PARAMDEF big_endian")? != 0;
        let unicode = cursor.read_u8("PARAMDEF unicode")? != 0;
        let format_version = cursor.read_i16_le("PARAMDEF format_version")? as u16;

        if field_size < 0xB0 {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!("unsupported binary PARAMDEF field_size {field_size}"),
            });
        }

        if usize::from(header_size) < cursor.offset()
            || usize::from(header_size) > bytes.len()
            || usize::from(field_count)
                > (bytes.len() - usize::from(header_size)) / usize::from(field_size)
        {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: "invalid field table extent".to_owned(),
            });
        }
        let mut fields = Vec::with_capacity(field_count as usize);
        for idx in 0..field_count as usize {
            let entry_off = header_size as usize + idx * field_size as usize;
            cursor.seek(entry_off, "PARAMDEF field entry")?;
            let _display_name = cursor.read_bytes(0x40, "PARAMDEF display_name")?;
            let _display_type = cursor.read_array::<8>("PARAMDEF display_type")?;
            let _display_format = cursor.read_array::<8>("PARAMDEF display_format")?;
            let default_val = cursor.read_f32_le("PARAMDEF default")?;
            let _min = cursor.read_f32_le("PARAMDEF min")?;
            let _max = cursor.read_f32_le("PARAMDEF max")?;
            let _incr = cursor.read_f32_le("PARAMDEF increment")?;
            let _edit_flags = cursor.read_i32_le("PARAMDEF edit_flags")?;
            let _byte_count = cursor.read_i32_le("PARAMDEF byte_count")?;
            let _desc_off = cursor.read_i32_le("PARAMDEF desc_offset")?;
            let internal_type_raw = cursor.read_array::<32>("PARAMDEF internal_type")?;
            let internal_name_raw = cursor.read_array::<32>("PARAMDEF internal_name")?;
            let _sort_id = cursor.read_i32_le("PARAMDEF sort_id")?;

            let internal_type = decode_fixed_cstring(&internal_type_raw);
            let internal_name = decode_fixed_cstring(&internal_name_raw);
            let mut field =
                ParamFieldDef::parse_def_str(&format!("{internal_type} {internal_name}"))?;
            field.default_value = Some(f64::from(default_val));
            fields.push(field);
        }

        Ok(Self {
            param_type,
            data_version,
            big_endian,
            unicode,
            format_version,
            fields,
        })
    }

    /// Serializes this [`ParamDef`] as a little-endian v104 binary `PARAMDEF` (useful for tests).
    pub fn to_binary(&self) -> Vec<u8> {
        const HEADER_SIZE: usize = 0x30;
        const FIELD_SIZE: usize = 0xB0;
        let total_size = HEADER_SIZE + self.fields.len() * FIELD_SIZE;
        let mut out = Vec::with_capacity(total_size);

        out.extend_from_slice(&(total_size as u32).to_le_bytes());
        out.extend_from_slice(&(HEADER_SIZE as u16).to_le_bytes());
        out.extend_from_slice(&self.data_version.to_le_bytes());
        out.extend_from_slice(&(self.fields.len() as u16).to_le_bytes());
        out.extend_from_slice(&(FIELD_SIZE as u16).to_le_bytes());
        write_fixed_bytes(&mut out, self.param_type.as_bytes(), 32);
        out.push(u8::from(self.big_endian));
        out.push(u8::from(self.unicode));
        out.extend_from_slice(&104i16.to_le_bytes());

        for (idx, field) in self.fields.iter().enumerate() {
            write_fixed_bytes(&mut out, field.name.as_bytes(), 0x40);
            write_fixed_bytes(&mut out, field.field_type.display_type_name().as_bytes(), 8);
            write_fixed_bytes(&mut out, b"%d", 8);
            out.extend_from_slice(&(field.default_value.unwrap_or(0.0) as f32).to_le_bytes());
            out.extend_from_slice(&0.0f32.to_le_bytes()); // min
            out.extend_from_slice(&0.0f32.to_le_bytes()); // max
            out.extend_from_slice(&1.0f32.to_le_bytes()); // increment
            out.extend_from_slice(&0i32.to_le_bytes()); // edit_flags
            out.extend_from_slice(&(field.field_type.storage_unit_bytes() as i32).to_le_bytes());
            out.extend_from_slice(&0i32.to_le_bytes()); // desc_offset
            write_fixed_bytes(
                &mut out,
                field.field_type.display_type_name().as_bytes(),
                32,
            );
            write_fixed_bytes(&mut out, field.internal_name_with_suffix().as_bytes(), 32);
            out.extend_from_slice(&(idx as i32).to_le_bytes());
        }

        out
    }

    /// Computes the total byte size of a single row governed by this schema.
    /// Returns `usize::MAX` for invalid layouts. Decoding reports the layout error.
    pub fn row_byte_size(&self) -> usize {
        self.compute_layouts().map_or(usize::MAX, |(_, size)| size)
    }

    /// Decodes a raw row byte slice into a [`DecodedParamRow`].
    pub fn decode_row_slice(
        &self,
        id: u32,
        name: Option<String>,
        row_bytes: &[u8],
    ) -> Result<DecodedParamRow, FormatError> {
        let (layouts, total_size) = self.compute_layouts()?;
        if row_bytes.len() < total_size {
            return Err(FormatError::UnexpectedEof {
                context: "PARAM row data",
                offset: row_bytes.len(),
                needed: total_size - row_bytes.len(),
            });
        }

        let mut fields = Vec::with_capacity(self.fields.len());
        for (field, layout) in self.fields.iter().zip(layouts.iter()) {
            let value = decode_field_value(row_bytes, field, *layout, self.big_endian)?;
            fields.push(DecodedParamField {
                name: field.name.clone(),
                byte_offset: layout.byte_offset,
                bit_offset: layout.bit_offset.map(|(off, _)| off),
                value,
            });
        }

        Ok(DecodedParamRow { id, name, fields })
    }

    /// Encodes a slice of [`ParamValue`]s matching `self.fields` into raw row bytes (for tests).
    pub fn encode_row_values(&self, values: &[ParamValue]) -> Result<Vec<u8>, FormatError> {
        if values.len() != self.fields.len() {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!(
                    "expected {} field values, got {}",
                    self.fields.len(),
                    values.len()
                ),
            });
        }

        let (layouts, total_size) = self.compute_layouts()?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(total_size)
            .map_err(|_| FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: "row too large to allocate".to_owned(),
            })?;
        buf.resize(total_size, 0);
        for ((field, layout), value) in self.fields.iter().zip(layouts.iter()).zip(values.iter()) {
            encode_field_value(&mut buf, field, *layout, value, self.big_endian)?;
        }
        Ok(buf)
    }

    fn compute_layouts(&self) -> Result<(Vec<ParamFieldLayout>, usize), FormatError> {
        let mut layouts = Vec::with_capacity(self.fields.len());
        let mut cursor = 0usize;
        let mut active_bits: Option<(usize, usize, u8)> = None;

        for field in &self.fields {
            let unit_bytes = field.field_type.storage_unit_bytes();
            if unit_bytes == 0 || unit_bytes > isize::MAX as usize {
                return Err(FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: format!("invalid size for {}", field.name),
                });
            }
            if let Some(bits) = field.bit_width {
                field.validate_bit_width(bits)?;
                let unit_bits = (unit_bytes * 8) as u8;
                if let Some((container_off, container_bytes, next_bit)) = active_bits
                    && container_bytes == unit_bytes
                    && next_bit.saturating_add(bits) <= unit_bits
                {
                    layouts.push(ParamFieldLayout {
                        byte_offset: container_off,
                        bit_offset: Some((next_bit, bits)),
                    });
                    let updated = next_bit + bits;
                    active_bits = if updated == unit_bits {
                        None
                    } else {
                        Some((container_off, container_bytes, updated))
                    };
                    continue;
                }

                active_bits = (bits < unit_bits).then_some((cursor, unit_bytes, bits));
            } else {
                active_bits = None;
            }
            layouts.push(ParamFieldLayout {
                byte_offset: cursor,
                bit_offset: field.bit_width.map(|bits| (0, bits)),
            });
            cursor = cursor
                .checked_add(unit_bytes)
                .filter(|&end| end <= isize::MAX as usize)
                .ok_or_else(|| FormatError::MalformedRecord {
                    format: "PARAMDEF",
                    detail: "row size overflow".to_owned(),
                })?;
        }

        Ok((layouts, cursor))
    }
}

fn decode_field_value(
    row: &[u8],
    field: &ParamFieldDef,
    layout: ParamFieldLayout,
    big_endian: bool,
) -> Result<ParamValue, FormatError> {
    if let Some((bit_offset, bits)) = layout.bit_offset {
        let unit_bytes = field.field_type.storage_unit_bytes();
        let unit_bits = (unit_bytes * 8) as u8;
        let raw_u32 = match unit_bytes {
            1 => u32::from(row[layout.byte_offset]),
            2 => {
                let b = [row[layout.byte_offset], row[layout.byte_offset + 1]];
                u32::from(if big_endian {
                    u16::from_be_bytes(b)
                } else {
                    u16::from_le_bytes(b)
                })
            }
            4 => {
                let b = [
                    row[layout.byte_offset],
                    row[layout.byte_offset + 1],
                    row[layout.byte_offset + 2],
                    row[layout.byte_offset + 3],
                ];
                if big_endian {
                    u32::from_be_bytes(b)
                } else {
                    u32::from_le_bytes(b)
                }
            }
            _ => unreachable!("validated bitfield width"),
        };

        let shift_right = if big_endian {
            unit_bits - bit_offset - bits
        } else {
            bit_offset
        };
        let mask = if bits == 32 {
            u32::MAX
        } else {
            (1u32 << bits) - 1
        };
        let extracted = (raw_u32 >> shift_right) & mask;
        let signed = if bits == 32 {
            extracted as i32
        } else {
            let sign_shift = 32 - bits;
            ((extracted as i32) << sign_shift) >> sign_shift
        };

        return Ok(match field.field_type {
            ParamFieldType::U8 | ParamFieldType::Dummy8 { .. } => ParamValue::U8(extracted as u8),
            ParamFieldType::I8 => ParamValue::I8(signed as i8),
            ParamFieldType::U16 => ParamValue::U16(extracted as u16),
            ParamFieldType::I16 => ParamValue::I16(signed as i16),
            ParamFieldType::U32 => ParamValue::U32(extracted),
            ParamFieldType::I32 => ParamValue::I32(signed),
            _ => unreachable!("validated bitfield type"),
        });
    }

    let mut cursor = BinaryCursor::new(row);
    cursor.seek(layout.byte_offset, "PARAM field offset")?;
    Ok(match field.field_type {
        ParamFieldType::U8 => ParamValue::U8(cursor.read_u8("PARAM u8")?),
        ParamFieldType::I8 => ParamValue::I8(cursor.read_i8("PARAM i8")?),
        ParamFieldType::U16 => ParamValue::U16(if big_endian {
            cursor.read_u16_be("PARAM u16")?
        } else {
            cursor.read_u16_le("PARAM u16")?
        }),
        ParamFieldType::I16 => ParamValue::I16(if big_endian {
            cursor.read_i16_be("PARAM i16")?
        } else {
            cursor.read_i16_le("PARAM i16")?
        }),
        ParamFieldType::U32 => ParamValue::U32(if big_endian {
            cursor.read_u32_be("PARAM u32")?
        } else {
            cursor.read_u32_le("PARAM u32")?
        }),
        ParamFieldType::I32 => ParamValue::I32(if big_endian {
            cursor.read_i32_be("PARAM i32")?
        } else {
            cursor.read_i32_le("PARAM i32")?
        }),
        ParamFieldType::B32 => ParamValue::Bool(
            (if big_endian {
                cursor.read_u32_be("PARAM b32")?
            } else {
                cursor.read_u32_le("PARAM b32")?
            }) != 0,
        ),
        ParamFieldType::F32 => ParamValue::F32(if big_endian {
            cursor.read_f32_be("PARAM f32")?
        } else {
            cursor.read_f32_le("PARAM f32")?
        }),
        ParamFieldType::F64 => ParamValue::F64(if big_endian {
            cursor.read_f64_be("PARAM f64")?
        } else {
            cursor.read_f64_le("PARAM f64")?
        }),
        ParamFieldType::Dummy8 { len } => {
            ParamValue::Bytes(cursor.read_bytes(len, "PARAM dummy8")?.to_vec())
        }
        ParamFieldType::FixStr { len } => {
            let slice = cursor.read_bytes(len, "PARAM fixstr")?;
            ParamValue::Str(decode_fixed_cstring(slice))
        }
        ParamFieldType::FixStrW { count } => {
            let mut units = Vec::with_capacity(count);
            for _ in 0..count {
                let u = if big_endian {
                    cursor.read_u16_be("PARAM fixstrW")?
                } else {
                    cursor.read_u16_le("PARAM fixstrW")?
                };
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            let text = String::from_utf16(&units)
                .map_err(|_| FormatError::InvalidEncoding { format: "PARAMDEF" })?;
            ParamValue::Str(text)
        }
    })
}

fn encode_field_value(
    buf: &mut [u8],
    field: &ParamFieldDef,
    layout: ParamFieldLayout,
    value: &ParamValue,
    big_endian: bool,
) -> Result<(), FormatError> {
    if let Some((bit_offset, bits)) = layout.bit_offset {
        let unit_bytes = field.field_type.storage_unit_bytes();
        let unit_bits = (unit_bytes * 8) as u8;
        let mask = if bits == 32 {
            u32::MAX
        } else {
            (1u32 << bits) - 1
        };
        let raw_bits = value
            .as_i64()
            .ok_or_else(|| type_err(&field.name, "integer bitfield"))?
            as u32
            & mask;
        let shift = if big_endian {
            unit_bits - bit_offset - bits
        } else {
            bit_offset
        };

        match unit_bytes {
            1 => {
                buf[layout.byte_offset] = (buf[layout.byte_offset] & !((mask as u8) << shift))
                    | ((raw_bits << shift) as u8)
            }
            2 => {
                let cur = if big_endian {
                    u16::from_be_bytes([buf[layout.byte_offset], buf[layout.byte_offset + 1]])
                } else {
                    u16::from_le_bytes([buf[layout.byte_offset], buf[layout.byte_offset + 1]])
                };
                let next = (cur & !((mask as u16) << shift)) | ((raw_bits as u16) << shift);
                let b = if big_endian {
                    next.to_be_bytes()
                } else {
                    next.to_le_bytes()
                };
                buf[layout.byte_offset..layout.byte_offset + 2].copy_from_slice(&b);
            }
            4 => {
                let s = &buf[layout.byte_offset..layout.byte_offset + 4];
                let cur = if big_endian {
                    u32::from_be_bytes([s[0], s[1], s[2], s[3]])
                } else {
                    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
                };
                let next = (cur & !(mask << shift)) | (raw_bits << shift);
                let b = if big_endian {
                    next.to_be_bytes()
                } else {
                    next.to_le_bytes()
                };
                buf[layout.byte_offset..layout.byte_offset + 4].copy_from_slice(&b);
            }
            _ => unreachable!("validated bitfield width"),
        }
        return Ok(());
    }

    let off = layout.byte_offset;
    match (field.field_type, value) {
        (ParamFieldType::U8, ParamValue::U8(v)) => buf[off] = *v,
        (ParamFieldType::I8, ParamValue::I8(v)) => buf[off] = *v as u8,
        (ParamFieldType::U16, ParamValue::U16(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 2].copy_from_slice(&b);
        }
        (ParamFieldType::I16, ParamValue::I16(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 2].copy_from_slice(&b);
        }
        (ParamFieldType::U32, ParamValue::U32(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 4].copy_from_slice(&b);
        }
        (ParamFieldType::I32, ParamValue::I32(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 4].copy_from_slice(&b);
        }
        (ParamFieldType::B32, ParamValue::Bool(v)) => {
            let b = if big_endian {
                u32::from(*v).to_be_bytes()
            } else {
                u32::from(*v).to_le_bytes()
            };
            buf[off..off + 4].copy_from_slice(&b);
        }
        (ParamFieldType::F32, ParamValue::F32(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 4].copy_from_slice(&b);
        }
        (ParamFieldType::F64, ParamValue::F64(v)) => {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            buf[off..off + 8].copy_from_slice(&b);
        }
        (ParamFieldType::Dummy8 { len }, ParamValue::Bytes(bytes)) => {
            let copy_len = bytes.len().min(len);
            buf[off..off + copy_len].copy_from_slice(&bytes[..copy_len]);
        }
        (ParamFieldType::FixStr { len }, ParamValue::Str(s)) => {
            let raw = s.as_bytes();
            let copy_len = raw.len().min(len);
            buf[off..off + copy_len].copy_from_slice(&raw[..copy_len]);
        }
        (ParamFieldType::FixStrW { count }, ParamValue::Str(s)) => {
            for (idx, unit) in s.encode_utf16().take(count).enumerate() {
                let b = if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                };
                let pos = off + idx * 2;
                buf[pos..pos + 2].copy_from_slice(&b);
            }
        }
        _ => {
            return Err(FormatError::MalformedRecord {
                format: "PARAMDEF",
                detail: format!("value {:?} does not match field '{}'", value, field.name),
            });
        }
    }
    Ok(())
}

fn decode_fixed_cstring(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let slice = &raw[..end];
    match std::str::from_utf8(slice) {
        Ok(s) => s.to_owned(),
        Err(_) => slice.iter().map(|&b| char::from(b)).collect(),
    }
}

fn write_fixed_bytes(out: &mut Vec<u8>, src: &[u8], width: usize) {
    let copy_len = src.len().min(width);
    out.extend_from_slice(&src[..copy_len]);
    if copy_len < width {
        out.resize(out.len() + (width - copy_len), 0);
    }
}

fn strip_xml_comments(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 4..].find("-->") {
            rest = &rest[start + 4 + end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].trim().to_owned())
}

fn extract_xml_attr(tag_head: &str, attr: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{attr}={quote}");
        if let Some(pos) = tag_head.find(&needle) {
            let after = &tag_head[pos + needle.len()..];
            if let Some(end) = after.find(quote) {
                return Some(after[..end].to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_definitions_do_not_shift_following_fields() {
        for field in [
            "dummy8 pad[0]",
            "u8 a:0",
            "s8 b:-1",
            "s16 c:17",
            "dummy8 pad[2]:1",
            "u32 array[2]",
        ] {
            assert!(ParamFieldDef::parse_def_str(field).is_err(), "{field}");
        }
        let mut binary = ParamDef::new("T", 1)
            .with_def_str("s8 a")
            .unwrap()
            .to_binary();
        assert!(ParamDef::from_binary(&binary[..binary.len() - 1]).is_err());
        binary[4..6].fill(0);
        assert!(ParamDef::from_binary(&binary).is_err());
    }

    #[test]
    fn signed_bitfields_roll_over_change_width_and_flush_before_padding() {
        for big in [false, true] {
            let mut def = ParamDef::new("T", 1);
            def.big_endian = big;
            for field in [
                "u8 a:7",
                "s8 b:2",
                "dummy8 pad:6",
                "u8 c:1",
                "s16 d:4",
                "dummy8 pad[2]",
                "s32 e:32",
                "s8 f",
                "s16 g",
                "s32 h",
            ] {
                def = def.with_def_str(field).unwrap();
            }
            let mut bytes = if big {
                vec![0xfe, 0xbf, 0x80, 0x80, 0]
            } else {
                vec![0x7f, 0xfe, 1, 8, 0]
            };
            bytes.extend([0xaa, 0x55]);
            bytes.extend(if big {
                i32::MIN.to_be_bytes()
            } else {
                i32::MIN.to_le_bytes()
            });
            bytes.extend([0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
            assert_eq!(def.row_byte_size(), bytes.len());
            assert!(
                def.decode_row_slice(1, None, &bytes[..bytes.len() - 1])
                    .is_err()
            );
            let row = def.decode_row_slice(1, None, &bytes).unwrap();
            assert_eq!(row.req_u8("a").unwrap(), 127);
            assert_eq!(row.req_i8("b").unwrap(), -2);
            assert_eq!(row.req_u8("pad").unwrap(), 63);
            assert_eq!(row.req_u8("c").unwrap(), 1);
            assert_eq!(row.req_i16("d").unwrap(), -8);
            assert_eq!(
                row.get_nth("pad", 1),
                Some(&ParamValue::Bytes(vec![0xaa, 0x55]))
            );
            assert_eq!(row.req_i32("e").unwrap(), i32::MIN);
            assert_eq!(row.req_i8("f").unwrap(), i8::MIN);
            assert_eq!(row.req_i16("g").unwrap(), -1);
            assert_eq!(row.req_i32("h").unwrap(), -1);
            assert!(row.req_u32("h").is_err());
            assert_eq!(row.get("h").unwrap().as_u64(), None);
        }
    }

    #[test]
    fn invalid_public_field_layouts_return_errors() {
        for (ty, width) in [
            (ParamFieldType::U8, Some(0)),
            (ParamFieldType::I32, Some(33)),
            (ParamFieldType::F32, Some(1)),
            (ParamFieldType::Dummy8 { len: usize::MAX }, None),
        ] {
            let mut field = ParamFieldDef::new("bad", ty);
            field.bit_width = width;
            let def = ParamDef::new("T", 1).with_field(field);
            assert!(def.decode_row_slice(0, None, &[0; 8]).is_err());
            assert!(def.encode_row_values(&[ParamValue::U8(0)]).is_err());
        }
    }

    #[test]
    fn parses_xml_and_binary_paramdef_with_all_primitive_types_and_bitfields() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <PARAMDEF XmlVersion="1">
          <ParamType>TEST_SCHEMA_PARAM</ParamType>
          <DataVersion>5</DataVersion>
          <BigEndian>False</BigEndian>
          <Unicode>True</Unicode>
          <FormatVersion>201</FormatVersion>
          <Fields>
            <!-- Leading comment -->
            <Field Def="u8 flagA:1 = 1" />
            <Field Def="u8 flagB:3" />
            <Field Def="s8 signedNibble:4" />
            <Field Def="s16 strReq = -1" />
            <Field Def="u16 iconId" />
            <Field Def="s32 modelId" />
            <Field Def="u32 mask" />
            <Field Def="f32 weight" />
            <Field Def="fixstr asciiTag[8]" />
            <Field Def="fixstrW wideLabel[6]" />
          </Fields>
        </PARAMDEF>"#;

        let def = ParamDef::from_xml(xml).unwrap();
        assert_eq!(def.param_type, "TEST_SCHEMA_PARAM");
        assert_eq!(def.data_version, 5);
        assert_eq!(def.row_byte_size(), 1 + 2 + 2 + 4 + 4 + 4 + 8 + 12);

        let bin = def.to_binary();
        let from_bin = ParamDef::from_binary(&bin).unwrap();
        assert_eq!(from_bin.param_type, "TEST_SCHEMA_PARAM");
        assert_eq!(from_bin.fields.len(), def.fields.len());
        assert_eq!(from_bin.row_byte_size(), def.row_byte_size());

        let values = vec![
            ParamValue::U8(1),
            ParamValue::U8(5),
            ParamValue::I8(-3),
            ParamValue::I16(18),
            ParamValue::U16(4020),
            ParamValue::I32(-1),
            ParamValue::U32(0xDEAD_BEEF),
            ParamValue::F32(6.5),
            ParamValue::Str("rapier".to_owned()),
            ParamValue::Str("Majula".to_owned()),
        ];

        let encoded = def.encode_row_values(&values).unwrap();
        let decoded = def
            .decode_row_slice(100, Some("Espada Ropera".to_owned()), &encoded)
            .unwrap();

        assert_eq!(decoded.id, 100);
        assert_eq!(decoded.name.as_deref(), Some("Espada Ropera"));
        assert_eq!(decoded.req_u8("flagA").unwrap(), 1);
        assert_eq!(decoded.req_u8("flagB").unwrap(), 5);
        assert_eq!(decoded.req_i8("signedNibble").unwrap(), -3);
        assert_eq!(decoded.req_i16("strReq").unwrap(), 18);
        assert_eq!(decoded.req_u16("iconId").unwrap(), 4020);
        assert_eq!(decoded.req_i32("modelId").unwrap(), -1);
        assert_eq!(decoded.req_u32("mask").unwrap(), 0xDEAD_BEEF);
        assert_eq!(decoded.req_f32("weight").unwrap(), 6.5);
        assert_eq!(decoded.req_str("asciiTag").unwrap(), "rapier");
        assert_eq!(decoded.req_str("wideLabel").unwrap(), "Majula");
    }
}
