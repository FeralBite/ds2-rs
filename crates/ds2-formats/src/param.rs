//! Clean-room parser and typed row decoder for FromSoftware `PARAM` gameplay parameter tables.

use serde::{Deserialize, Serialize};

use crate::dcx::decompress_if_dcx;
use crate::paramdef::{DecodedParamRow, ParamDef};
use crate::{BinaryCursor, FormatError};

/// Row descriptor inside a `PARAM` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamRowDescriptor {
    pub id: u32,
    pub data_offset: u32,
    pub param_offset: u32,
}

/// Parsed `PARAM` header and row index table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamTable {
    pub strings_offset: u32,
    pub short_data_offset: u16,
    pub data_version: u16,
    pub big_endian: bool,
    pub format_2d: u8,
    pub format_2e: u8,
    pub param_type: String,
    pub rows: Vec<ParamRowDescriptor>,
}

/// Owned `PARAM` (or `.param.dcx`) container holding both the decompressed bytes and parsed index.
#[derive(Debug, Clone)]
pub struct ParamFile {
    data: Vec<u8>,
    table: ParamTable,
}

impl ParamFile {
    /// Parses a `.param` or `.param.dcx` buffer into an owned [`ParamFile`].
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let data = decompress_if_dcx(bytes)?.into_owned();
        let table = ParamTable::parse(&data)?;
        Ok(Self { data, table })
    }

    /// Returns the parsed [`ParamTable`] index.
    pub fn table(&self) -> &ParamTable {
        &self.table
    }

    /// Returns the raw decompressed `PARAM` byte slice.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// Decodes a single row by `id` using `def`.
    pub fn decode_row(&self, id: u32, def: &ParamDef) -> Result<DecodedParamRow, FormatError> {
        self.table.decode_row(&self.data, id, def)
    }

    /// Decodes every row in the table using `def`.
    pub fn decode_all_rows(&self, def: &ParamDef) -> Result<Vec<DecodedParamRow>, FormatError> {
        self.table.decode_all_rows(&self.data, def)
    }
}

impl ParamTable {
    /// Parses a `PARAM` table header and its row descriptor entries (32-bit classic and 64-bit SotFS).
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        if data.len() < 0x30 {
            return Err(FormatError::UnexpectedEof {
                context: "PARAM header",
                offset: data.len(),
                needed: 0x30 - data.len(),
            });
        }

        let endian_flag = data[0x2C];
        let big_endian = endian_flag == 0xFF || endian_flag == 1;
        let mut cursor = BinaryCursor::new(data);

        let strings_offset = read_u32(&mut cursor, big_endian, "PARAM strings_offset")?;
        let short_data_offset = read_u16(&mut cursor, big_endian, "PARAM short_data_offset")?;
        let _unk06 = read_u16(&mut cursor, big_endian, "PARAM unk06")?;
        let data_version = read_u16(&mut cursor, big_endian, "PARAM paramdef_data_version")?;
        let row_count = read_u16(&mut cursor, big_endian, "PARAM row_count")?;

        let raw_type = cursor.read_array::<32>("PARAM param_type")?;
        let _endianness = cursor.read_u8("PARAM endianness")?;
        let format_2d = cursor.read_u8("PARAM format_2d")?;
        let format_2e = cursor.read_u8("PARAM format_2e")?;
        let _paramdef_format_version = cursor.read_u8("PARAM paramdef_format_version")?;

        let param_type = if (format_2d & 0x80) != 0 {
            let type_bytes = [
                raw_type[4],
                raw_type[5],
                raw_type[6],
                raw_type[7],
                raw_type[8],
                raw_type[9],
                raw_type[10],
                raw_type[11],
            ];
            let type_off = if big_endian {
                u64::from_be_bytes(type_bytes)
            } else {
                u64::from_le_bytes(type_bytes)
            };
            let off = usize::try_from(type_off).map_err(|_| FormatError::MalformedRecord {
                format: "PARAM",
                detail: "param_type offset exceeds addressable memory".to_owned(),
            })?;
            if off == 0 {
                String::new()
            } else {
                cursor.read_cstring_at(off, "PARAM")?
            }
        } else {
            let type_end = raw_type.iter().position(|&b| b == 0).unwrap_or(32);
            std::str::from_utf8(&raw_type[..type_end])
                .map_err(|_| FormatError::InvalidEncoding { format: "PARAM" })?
                .to_owned()
        };

        let is_64bit =
            (format_2d & 0x04) != 0 || ((format_2d & 0x80) != 0 && short_data_offset == 0);
        if is_64bit {
            let _header_ext = cursor.read_bytes(16, "PARAM 64-bit header extension")?;
        }

        let index_end = cursor.offset() + usize::from(row_count) * if is_64bit { 24 } else { 12 };
        let invalid = || FormatError::MalformedRecord {
            format: "PARAM",
            detail: "invalid descriptor or string table offset".to_owned(),
        };
        if index_end > data.len()
            || (strings_offset != 0
                && !(index_end..=data.len()).contains(&(strings_offset as usize)))
        {
            return Err(invalid());
        }
        let data_start = index_end.max(usize::from(short_data_offset));
        let mut rows = Vec::with_capacity(row_count as usize);
        for _ in 0..row_count {
            let id = read_u32(&mut cursor, big_endian, "PARAM row id")?;
            if is_64bit {
                read_u32(&mut cursor, big_endian, "PARAM row pad")?;
            }
            let mut read_offset = |context| {
                if is_64bit {
                    u32::try_from(read_u64(&mut cursor, big_endian, context)?)
                        .map_err(|_| invalid())
                } else {
                    read_u32(&mut cursor, big_endian, context)
                }
            };
            let data_offset = read_offset("PARAM row data_offset")?;
            let param_offset = read_offset("PARAM row param_offset")?;
            if !(data_start..data.len()).contains(&(data_offset as usize))
                || (strings_offset != 0 && data_offset >= strings_offset)
                || (param_offset != 0
                    && (param_offset < strings_offset
                        || !(data_start..data.len()).contains(&(param_offset as usize))))
            {
                return Err(invalid());
            }
            rows.push(ParamRowDescriptor {
                id,
                data_offset,
                param_offset,
            });
        }

        Ok(Self {
            strings_offset,
            short_data_offset,
            data_version,
            big_endian,
            format_2d,
            format_2e,
            param_type,
            rows,
        })
    }

    /// Finds a row descriptor by `id`, returning `(row_index, descriptor)`.
    pub fn find_row(&self, id: u32) -> Option<(usize, &ParamRowDescriptor)> {
        let is_sorted = self.rows.windows(2).all(|w| w[0].id < w[1].id);
        if is_sorted {
            self.rows
                .binary_search_by_key(&id, |r| r.id)
                .ok()
                .map(|idx| (idx, &self.rows[idx]))
        } else {
            self.rows.iter().enumerate().find(|(_, r)| r.id == id)
        }
    }

    /// Reads the optional row name from the `PARAM` string table.
    pub fn row_name(
        &self,
        data: &[u8],
        row: &ParamRowDescriptor,
    ) -> Result<Option<String>, FormatError> {
        let off = row.param_offset as usize;
        if off == 0 {
            return Ok(None);
        }
        let cursor = BinaryCursor::new(data);
        let text = if (self.format_2e & 0x01) != 0 {
            if self.big_endian {
                cursor.read_utf16be_at(off, "PARAM row name")?
            } else {
                cursor.read_utf16le_at(off, "PARAM row name")?
            }
        } else {
            cursor.read_cstring_at(off, "PARAM row name")?
        };
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    /// Returns the raw `row_size`-byte data slice for row `id`.
    pub fn row_bytes<'a>(
        &self,
        data: &'a [u8],
        id: u32,
        row_size: usize,
    ) -> Result<&'a [u8], FormatError> {
        let row = self.require_row(id)?;
        self.slice_row(data, row, row_size)
    }

    fn require_row(&self, id: u32) -> Result<&ParamRowDescriptor, FormatError> {
        self.find_row(id)
            .map(|(_, row)| row)
            .ok_or_else(|| FormatError::EntryNotFound {
                format: "PARAM",
                entry: format!("row {id}"),
            })
    }

    fn slice_row<'a>(
        &self,
        data: &'a [u8],
        row: &ParamRowDescriptor,
        row_size: usize,
    ) -> Result<&'a [u8], FormatError> {
        let end = self
            .rows
            .iter()
            .map(|r| r.data_offset)
            .filter(|&offset| offset > row.data_offset)
            .min()
            .unwrap_or(u32::MAX);
        slice_row_bytes(self.row_data(data)?, row, row_size, end)
    }

    fn row_data<'a>(&self, data: &'a [u8]) -> Result<&'a [u8], FormatError> {
        let end = if self.strings_offset == 0 {
            self.rows
                .iter()
                .map(|r| r.param_offset)
                .filter(|&off| off != 0)
                .min()
                .map_or(data.len(), |off| off as usize)
        } else {
            self.strings_offset as usize
        };
        data.get(..end).ok_or(FormatError::UnexpectedEof {
            context: "PARAM row data",
            offset: 0,
            needed: end,
        })
    }

    /// Decodes a single row by `id` using `def`.
    pub fn decode_row(
        &self,
        data: &[u8],
        id: u32,
        def: &ParamDef,
    ) -> Result<DecodedParamRow, FormatError> {
        self.validate_schema(def)?;
        let row = self.require_row(id)?;
        let slice = self.slice_row(data, row, def.row_byte_size())?;
        let name = self.row_name(data, row)?;
        def.decode_row_slice(row.id, name, slice)
    }

    /// Decodes every row in the table using `def`.
    pub fn decode_all_rows(
        &self,
        data: &[u8],
        def: &ParamDef,
    ) -> Result<Vec<DecodedParamRow>, FormatError> {
        self.validate_schema(def)?;
        let row_size = def.row_byte_size();
        let payload = self.row_data(data)?;
        // Descriptor order need not match physical row order.
        let mut offsets: Vec<_> = self.rows.iter().map(|r| r.data_offset).collect();
        offsets.sort_unstable();
        offsets.dedup();
        let mut out = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let end = offsets
                .get(offsets.partition_point(|&off| off <= row.data_offset))
                .copied()
                .unwrap_or(u32::MAX);
            let slice = slice_row_bytes(payload, row, row_size, end)?;
            let name = self.row_name(data, row)?;
            out.push(def.decode_row_slice(row.id, name, slice)?);
        }
        Ok(out)
    }

    fn validate_schema(&self, def: &ParamDef) -> Result<(), FormatError> {
        if !self.param_type.is_empty() && self.param_type != def.param_type {
            return Err(FormatError::SchemaMismatch {
                expected: def.param_type.clone(),
                found: self.param_type.clone(),
            });
        }
        Ok(())
    }
}

/// Clean-room encoder producing a little-endian `PARAM` table for unit tests.
pub fn encode_param_table(
    param_type: &str,
    data_version: u16,
    is_64bit: bool,
    unicode_names: bool,
    rows: &[(u32, Option<&str>, &[u8])],
) -> Vec<u8> {
    let header_size = if is_64bit { 0x40 } else { 0x30 };
    let desc_size = if is_64bit { 24 } else { 12 };
    let data_start = header_size + rows.len() * desc_size;

    let mut data_blob = Vec::new();
    let mut data_offsets = Vec::with_capacity(rows.len());
    for (_, _, payload) in rows {
        data_offsets.push(data_start + data_blob.len());
        data_blob.extend_from_slice(payload);
    }

    let strings_offset = data_start + data_blob.len();
    let mut strings_blob = Vec::new();
    let mut name_offsets = Vec::with_capacity(rows.len());
    for (_, name, _) in rows {
        match name {
            Some(s) if !s.is_empty() => {
                name_offsets.push(strings_offset + strings_blob.len());
                if unicode_names {
                    for u in s.encode_utf16() {
                        strings_blob.extend_from_slice(&u.to_le_bytes());
                    }
                    strings_blob.extend_from_slice(&0u16.to_le_bytes());
                } else {
                    strings_blob.extend_from_slice(s.as_bytes());
                    strings_blob.push(0);
                }
            }
            _ => name_offsets.push(0),
        }
    }

    let format_2d = if is_64bit { 0x04 } else { 0x03 };
    let format_2e = if unicode_names { 0x07 } else { 0x06 };
    let short_data_offset = if is_64bit { 0 } else { data_start as u16 };

    let mut out = Vec::with_capacity(strings_offset + strings_blob.len());
    out.extend_from_slice(&(strings_offset as u32).to_le_bytes());
    out.extend_from_slice(&short_data_offset.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // unk06
    out.extend_from_slice(&data_version.to_le_bytes());
    out.extend_from_slice(&(rows.len() as u16).to_le_bytes());

    let mut ptype = [0u8; 32];
    let copy_len = param_type.len().min(32);
    ptype[..copy_len].copy_from_slice(&param_type.as_bytes()[..copy_len]);
    out.extend_from_slice(&ptype);
    out.extend_from_slice(&[0, format_2d, format_2e, 0x02]);

    if is_64bit {
        out.extend_from_slice(&(data_start as u64).to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    }

    for (idx, (id, _, _)) in rows.iter().enumerate() {
        if is_64bit {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(data_offsets[idx] as u64).to_le_bytes());
            out.extend_from_slice(&(name_offsets[idx] as u64).to_le_bytes());
        } else {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&(data_offsets[idx] as u32).to_le_bytes());
            out.extend_from_slice(&(name_offsets[idx] as u32).to_le_bytes());
        }
    }

    out.extend_from_slice(&data_blob);
    out.extend_from_slice(&strings_blob);
    out
}

fn slice_row_bytes<'a>(
    data: &'a [u8],
    row: &ParamRowDescriptor,
    row_size: usize,
    next_offset: u32,
) -> Result<&'a [u8], FormatError> {
    let start = row.data_offset as usize;
    let end = start
        .checked_add(row_size)
        .ok_or(FormatError::UnexpectedEof {
            context: "PARAM row slice",
            offset: start,
            needed: row_size,
        })?;
    if end > next_offset as usize {
        return Err(FormatError::MalformedRecord {
            format: "PARAM",
            detail: "row overlaps next row".to_owned(),
        });
    }
    if end > data.len() {
        return Err(FormatError::UnexpectedEof {
            context: "PARAM row slice",
            offset: data.len(),
            needed: end - data.len(),
        });
    }
    Ok(&data[start..end])
}

fn read_u16(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<u16, FormatError> {
    if big_endian {
        cursor.read_u16_be(context)
    } else {
        cursor.read_u16_le(context)
    }
}

fn read_u32(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<u32, FormatError> {
    if big_endian {
        cursor.read_u32_be(context)
    } else {
        cursor.read_u32_le(context)
    }
}

fn read_u64(
    cursor: &mut BinaryCursor<'_>,
    big_endian: bool,
    context: &'static str,
) -> Result<u64, FormatError> {
    if big_endian {
        cursor.read_u64_be(context)
    } else {
        cursor.read_u64_le(context)
    }
}

#[cfg(test)]
mod tests {
    use crate::dcx::encode_dcx_dflt;
    use crate::paramdef::{ParamFieldType, ParamValue};

    use super::*;

    #[test]
    fn row_slices_stop_at_next_payload_and_strings() {
        let def = ParamDef::new("T", 1).with_def_str("u32 value").unwrap();
        for wide in [false, true] {
            let mut data = encode_param_table(
                "T",
                1,
                wide,
                false,
                &[(2, None, &[1, 2]), (1, Some("name"), &[3, 4])],
            );
            let table = ParamTable::parse(&data).unwrap();
            for id in [1, 2] {
                assert!(table.row_bytes(&data, id, 2).is_ok());
                assert!(table.row_bytes(&data, id, usize::MAX).is_err());
                assert!(table.decode_row(&data, id, &def).is_err());
            }
            assert!(table.decode_all_rows(&data, &def).is_err());
            let pos = if wide { 0x48 } else { 0x34 };
            assert!(ParamTable::parse(&data[..pos]).is_err());
            if wide {
                for high in [pos + 4, pos + 12] {
                    data[high] = 1;
                    assert!(ParamTable::parse(&data).is_err());
                    data[high] = 0;
                }
            }
            for invalid in [1, data.len() as u32, u32::MAX] {
                data[pos..pos + 4].copy_from_slice(&invalid.to_le_bytes());
                assert!(ParamTable::parse(&data).is_err());
            }
        }
    }

    #[test]
    fn parses_param_table_and_row_descriptors() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&128u32.to_le_bytes()); // strings_offset
        buf.extend_from_slice(&72u16.to_le_bytes()); // short_data_offset
        buf.extend_from_slice(&0u16.to_le_bytes()); // unk06
        buf.extend_from_slice(&1u16.to_le_bytes()); // paramdef_data_version
        buf.extend_from_slice(&2u16.to_le_bytes()); // row_count
        let mut ptype = [0u8; 32];
        ptype[..15].copy_from_slice(b"WEAPON_PARAM_ST");
        buf.extend_from_slice(&ptype);
        buf.extend_from_slice(&[0, 0x03, 0x05, 0x01]); // endian, 2d, 2e, paramdef_fmt

        // Row 0
        buf.extend_from_slice(&1000u32.to_le_bytes());
        buf.extend_from_slice(&72u32.to_le_bytes());
        buf.extend_from_slice(&128u32.to_le_bytes());
        // Row 1
        buf.extend_from_slice(&1010u32.to_le_bytes());
        buf.extend_from_slice(&104u32.to_le_bytes());
        buf.extend_from_slice(&140u32.to_le_bytes());

        buf.resize(142, 0);
        let table = ParamTable::parse(&buf).unwrap();
        assert_eq!(table.param_type, "WEAPON_PARAM_ST");
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].id, 1000);
        assert_eq!(table.rows[1].id, 1010);
    }

    #[test]
    fn decodes_64bit_sotfs_param_rows_and_dcx_wrapped_param_file() {
        let def = ParamDef::new("RING_PARAM", 4)
            .with_def_str("f32 Weight")
            .unwrap()
            .with_def_str("f32 Durability")
            .unwrap()
            .with_def_str("s32 Repair Cost")
            .unwrap()
            .with_def_str("s32 Item Discovery")
            .unwrap();
        assert_eq!(def.fields[0].field_type, ParamFieldType::F32);

        let r0 = def
            .encode_row_values(&[
                ParamValue::F32(0.5),
                ParamValue::F32(95.0),
                ParamValue::I32(1200),
                ParamValue::I32(0),
            ])
            .unwrap();
        let r1 = def
            .encode_row_values(&[
                ParamValue::F32(1.0),
                ParamValue::F32(25.0),
                ParamValue::I32(1500),
                ParamValue::I32(100),
            ])
            .unwrap();

        let raw_param = encode_param_table(
            "RING_PARAM",
            4,
            true,
            true,
            &[
                (4001, Some("Royal Soldier's Ring +2"), &r0),
                (4002, Some("Covetous Gold Serpent Ring +2"), &r1),
            ],
        );
        let dcx_param = encode_dcx_dflt(&raw_param);
        let file = ParamFile::parse(&dcx_param).unwrap();
        let decoded = file.decode_row(4001, &def).unwrap();
        assert_eq!(decoded.name.as_deref(), Some("Royal Soldier's Ring +2"));
        assert_eq!(decoded.req_f32("Weight").unwrap(), 0.5);
        assert_eq!(decoded.req_f32("Durability").unwrap(), 95.0);
        assert_eq!(decoded.req_i32("Repair Cost").unwrap(), 1200);

        let all = file.decode_all_rows(&def).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].req_i32("Item Discovery").unwrap(), 100);
    }

    #[test]
    fn rejects_schema_mismatch_on_decode() {
        let raw_param = encode_param_table("RING_PARAM", 4, true, false, &[]);
        let table = ParamTable::parse(&raw_param).unwrap();
        let wrong_def = ParamDef::new("ARMOR_PARAM", 7);
        assert!(matches!(
            table.decode_all_rows(&raw_param, &wrong_def),
            Err(FormatError::SchemaMismatch { .. })
        ));
    }
}
