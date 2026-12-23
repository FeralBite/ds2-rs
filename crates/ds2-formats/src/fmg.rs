//! Clean-room parser, encoder, and multi-table catalog for `FMG` localized UTF-16LE message tables.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bnd4::Bnd4Archive;
use crate::dcx::decompress_if_dcx;
use crate::{BinaryCursor, FormatError};

/// Parsed `FMG` string table mapping integer message IDs to localized UTF-16LE strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FmgTable {
    pub version: u8,
    pub big_endian: bool,
    pub strings: BTreeMap<u32, String>,
}

impl FmgTable {
    /// Parses a standard little-endian `FMG` table (`version 1` 32-bit / `version 2` 64-bit),
    /// transparently decompressing `DCX\0` wrappers if present.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let raw = decompress_if_dcx(data)?;
        let data = &*raw;
        let mut cursor = BinaryCursor::new(data);
        let _unk00 = cursor.read_u8("FMG unk00")?;
        let big_endian = cursor.read_u8("FMG big_endian")? != 0;
        let version = cursor.read_u8("FMG version")?;
        let _unk03 = cursor.read_u8("FMG unk03")?;
        if big_endian {
            return Err(FormatError::UnsupportedVersion {
                format: "FMG",
                version: "big-endian FMG not yet supported".to_owned(),
            });
        }

        let file_size = cursor.read_u32_le("FMG file_size")? as usize;
        let malformed = |detail: &str| FormatError::MalformedRecord {
            format: "FMG",
            detail: detail.to_owned(),
        };
        if version > 2 || file_size != data.len() {
            return Err(malformed("invalid version or file size"));
        }
        let _unk08 = cursor.read_u8("FMG unk08")?;
        let _unk09 = cursor.read_u8("FMG unk09")?;
        let _unk0a = cursor.read_u8("FMG unk0a")?;
        let _unk0b = cursor.read_u8("FMG unk0b")?;
        let group_count = cursor.read_i32_le("FMG group_count")?;
        let string_count = cursor.read_i32_le("FMG string_count")?;
        if group_count < 0 || string_count < 0 {
            return Err(FormatError::MalformedRecord {
                format: "FMG",
                detail: "negative group or string count".to_owned(),
            });
        }

        let wide = version == 2;
        let string_offsets_offset = if wide {
            let _pad14 = cursor.read_u32_le("FMG v2 alignment pad")?;
            let off = cursor.read_u64_le("FMG string_offsets_offset")?;
            let _unk20 = cursor.read_u64_le("FMG unk20")?;
            usize::try_from(off).map_err(|_| malformed("offset table out of range"))?
        } else {
            let off = cursor.read_u32_le("FMG string_offsets_offset")?;
            let _unk18 = cursor.read_u32_le("FMG unk18")?;
            off as usize
        };

        let stride = if wide { 8 } else { 4 };
        let group_size = if wide { 16 } else { 12 };
        let string_count = string_count as usize;
        if string_offsets_offset < cursor.offset()
            || string_offsets_offset > data.len()
            || group_count as usize > (string_offsets_offset - cursor.offset()) / group_size
            || string_count > (data.len() - string_offsets_offset) / stride
        {
            return Err(malformed("invalid group or offset table extent"));
        }
        let strings_start = string_offsets_offset + string_count * stride;
        let mut entries = BinaryCursor::new(data);
        let mut strings = BTreeMap::new();
        let mut remaining = string_count;
        for _ in 0..group_count {
            let index = cursor.read_u32_le("FMG group offset_index")? as usize;
            let first = cursor.read_u32_le("FMG group first_id")?;
            let last = cursor.read_u32_le("FMG group last_id")?;
            if wide {
                cursor.read_u32_le("FMG group pad")?;
            }
            // Compare the inclusive range without adding one to u32::MAX.
            if last < first
                || index >= string_count
                || (last - first) as usize >= string_count - index
            {
                return Err(malformed("invalid ID range or offset index"));
            }
            remaining = remaining
                .checked_sub((last - first) as usize + 1)
                .ok_or_else(|| malformed("group lengths exceed string count"))?;
            entries.seek(
                string_offsets_offset + index * stride,
                "FMG string offset entry",
            )?;
            for id in first..=last {
                let offset = if wide {
                    usize::try_from(entries.read_u64_le("FMG string offset")?)
                        .map_err(|_| malformed("string offset out of range"))?
                } else {
                    entries.read_u32_le("FMG string offset")? as usize
                };
                if offset == 0 {
                    continue;
                }
                if offset < strings_start || offset % 2 != 0 {
                    return Err(malformed("invalid UTF-16 string offset"));
                }
                strings.insert(id, entries.read_utf16le_at(offset, "FMG")?);
            }
        }

        Ok(Self {
            version,
            big_endian,
            strings,
        })
    }

    /// Looks up a localized string by numeric message ID.
    pub fn lookup(&self, id: u32) -> Option<&str> {
        self.strings.get(&id).map(String::as_str)
    }

    /// Returns the number of populated strings in this table.
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// Returns `true` when the table contains zero strings.
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    /// Returns `true` if `id` is present in the table.
    pub fn contains_id(&self, id: u32) -> bool {
        self.strings.contains_key(&id)
    }

    /// Iterates over `(id, text)` pairs in ascending ID order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &str)> {
        self.strings.iter().map(|(&id, s)| (id, s.as_str()))
    }

    /// Encodes `(id, text)` pairs into a little-endian `FMG` v1 (32-bit) binary table for tests.
    pub fn encode_v1(entries: &[(u32, &str)]) -> Vec<u8> {
        encode_fmg(entries, false)
    }

    /// Encodes `(id, text)` pairs into a little-endian `FMG` v2 (64-bit SotFS) binary table for tests.
    pub fn encode_v2(entries: &[(u32, &str)]) -> Vec<u8> {
        encode_fmg(entries, true)
    }
}

/// Resolved localized text bundle for a single game item or entity ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalizedItemText<'a> {
    pub id: u32,
    pub name: Option<&'a str>,
    pub summary: Option<&'a str>,
    pub description: Option<&'a str>,
}

/// Multi-table `FMG` catalog resolving item names, summaries, and descriptions by numeric ID.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FmgCatalog {
    names: Vec<FmgTable>,
    summaries: Vec<FmgTable>,
    descriptions: Vec<FmgTable>,
    named_tables: BTreeMap<String, FmgTable>,
}

impl FmgCatalog {
    /// Creates an empty [`FmgCatalog`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an item-name [`FmgTable`].
    pub fn add_names_table(&mut self, table: FmgTable) {
        self.names.push(table);
    }

    /// Registers an item-summary/caption [`FmgTable`].
    pub fn add_summaries_table(&mut self, table: FmgTable) {
        self.summaries.push(table);
    }

    /// Registers an item-description/detail [`FmgTable`].
    pub fn add_descriptions_table(&mut self, table: FmgTable) {
        self.descriptions.push(table);
    }

    /// Stores a table under an explicit key (e.g. `"itemname.fmg"`).
    pub fn insert_named_table(&mut self, name: impl Into<String>, table: FmgTable) {
        self.named_tables.insert(name.into(), table);
    }

    /// Looks up a table registered under `name`.
    pub fn table(&self, name: &str) -> Option<&FmgTable> {
        self.named_tables.get(name)
    }

    /// Builds a [`FmgCatalog`] from all `.fmg` / `.fmg.dcx` entries inside a [`Bnd4Archive`].
    pub fn from_bnd4(archive: &Bnd4Archive<'_>) -> Result<Self, FormatError> {
        let mut catalog = Self::new();
        for entry in archive.entries() {
            let Some(vpath) = entry.virtual_path.as_deref() else {
                continue;
            };
            if !(vpath.ends_with(".fmg") || vpath.ends_with(".fmg.dcx")) {
                continue;
            }
            let bytes = archive.entry_bytes(entry.index)?;
            let table = FmgTable::parse(&bytes)?;
            let file_name = vpath.rsplit('/').next().unwrap_or(vpath);

            if file_name.contains("name") {
                catalog.add_names_table(table.clone());
            } else if file_name.contains("summary")
                || file_name.contains("simple")
                || file_name.contains("caption")
            {
                catalog.add_summaries_table(table.clone());
            } else if file_name.contains("detail")
                || file_name.contains("desc")
                || file_name.contains("explain")
                || file_name.contains("effect")
            {
                catalog.add_descriptions_table(table.clone());
            }

            catalog.insert_named_table(vpath.to_owned(), table);
        }
        Ok(catalog)
    }

    /// Resolves an item's display name by numeric `id`.
    pub fn item_name(&self, id: u32) -> Option<&str> {
        self.names.iter().find_map(|t| t.lookup(id))
    }

    /// Resolves an item's short summary by numeric `id`.
    pub fn item_summary(&self, id: u32) -> Option<&str> {
        self.summaries.iter().find_map(|t| t.lookup(id))
    }

    /// Resolves an item's full description by numeric `id`.
    pub fn item_description(&self, id: u32) -> Option<&str> {
        self.descriptions.iter().find_map(|t| t.lookup(id))
    }

    /// Resolves name, summary, and description for `id`, returning `None` if all three are absent.
    pub fn resolve_item(&self, id: u32) -> Option<LocalizedItemText<'_>> {
        let name = self.item_name(id);
        let summary = self.item_summary(id);
        let description = self.item_description(id);
        if name.is_none() && summary.is_none() && description.is_none() {
            None
        } else {
            Some(LocalizedItemText {
                id,
                name,
                summary,
                description,
            })
        }
    }
}

fn encode_fmg(entries: &[(u32, &str)], wide: bool) -> Vec<u8> {
    let mut sorted: Vec<(u32, &str)> = entries.to_vec();
    sorted.sort_by_key(|(id, _)| *id);
    sorted.dedup_by_key(|(id, _)| *id);

    let mut groups: Vec<(i32, u32, u32, Vec<&str>)> = Vec::new();
    let mut string_count = 0i32;
    for (id, text) in sorted {
        if let Some((_, _, last_id, texts)) = groups.last_mut()
            && last_id.checked_add(1) == Some(id)
        {
            *last_id = id;
            texts.push(text);
            string_count += 1;
            continue;
        }
        groups.push((string_count, id, id, vec![text]));
        string_count += 1;
    }

    let header_size = if wide { 40usize } else { 28usize };
    let group_size = if wide { 16usize } else { 12usize };
    let offset_stride = if wide { 8usize } else { 4usize };
    let offsets_offset = header_size + groups.len() * group_size;
    let strings_start = offsets_offset + (string_count as usize) * offset_stride;

    let mut strings_blob = Vec::new();
    let mut string_offsets = Vec::with_capacity(string_count as usize);
    for (_, _, _, texts) in &groups {
        for &text in texts {
            string_offsets.push(strings_start + strings_blob.len());
            for unit in text.encode_utf16() {
                strings_blob.extend_from_slice(&unit.to_le_bytes());
            }
            strings_blob.extend_from_slice(&0u16.to_le_bytes());
        }
    }

    let file_size = (strings_start + strings_blob.len()) as u32;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(&[0, 0, if wide { 2 } else { 1 }, 0]);
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&[1, 0, 0, 0]);
    out.extend_from_slice(&(groups.len() as i32).to_le_bytes());
    out.extend_from_slice(&string_count.to_le_bytes());
    if wide {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(offsets_offset as u64).to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    } else {
        out.extend_from_slice(&(offsets_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    for (offset_index, first_id, last_id, _) in groups {
        out.extend_from_slice(&offset_index.to_le_bytes());
        out.extend_from_slice(&first_id.to_le_bytes());
        out.extend_from_slice(&last_id.to_le_bytes());
        if wide {
            out.extend_from_slice(&0u32.to_le_bytes());
        }
    }

    for off in string_offsets {
        if wide {
            out.extend_from_slice(&(off as u64).to_le_bytes());
        } else {
            out.extend_from_slice(&(off as u32).to_le_bytes());
        }
    }

    out.extend_from_slice(&strings_blob);
    out
}

#[cfg(test)]
mod tests {
    use crate::bnd4::{Bnd4WriteEntry, encode_bnd4};
    use crate::dcx::encode_dcx_dflt;

    use super::*;

    #[test]
    fn sparse_ids_distinguish_null_offsets_from_empty_strings() {
        for wide in [false, true] {
            let mut data = encode_fmg(
                &[
                    (3, ""),
                    (4, "unused"),
                    (17, "水🌙"),
                    (i32::MAX as u32, "a"),
                    (1 << 31, "b"),
                    (u32::MAX, "end"),
                ],
                wide,
            );
            let (table, stride) = if wide {
                (40 + 4 * 16, 8)
            } else {
                (28 + 4 * 12, 4)
            };
            data[table + stride..table + 2 * stride].fill(0);
            let decoded = FmgTable::parse(&data).unwrap();
            assert_eq!(decoded.lookup(3), Some(""));
            assert_eq!(decoded.lookup(4), None);
            assert_eq!(decoded.lookup(16), None);
            assert_eq!(decoded.lookup(17), Some("水🌙"));
            assert_eq!(decoded.lookup(1 << 31), Some("b"));
            assert_eq!(decoded.lookup(u32::MAX), Some("end"));
        }
    }

    #[test]
    fn rejects_bad_ranges_offsets_and_utf16() {
        for wide in [false, true] {
            let data = encode_fmg(&[(0, "A"), (1, "B")], wide);
            let (header, table, stride, pointer) = if wide {
                (40, 56, 8, 24)
            } else {
                (28, 40, 4, 20)
            };
            for end in 0..data.len() {
                let mut truncated = data[..end].to_vec();
                if end >= 8 {
                    truncated[4..8].copy_from_slice(&(end as u32).to_le_bytes());
                }
                assert!(FmgTable::parse(&truncated).is_err(), "length {end}");
            }
            for (pos, len) in [
                (header, 4),
                (header + 8, 4),
                (pointer, stride),
                (table, stride),
            ] {
                let mut bad = data.clone();
                bad[pos..pos + len].fill(0xff);
                assert!(FmgTable::parse(&bad).is_err());
            }
            for offset in [2u32, (table + 2 * stride + 1) as u32] {
                let mut bad = data.clone();
                bad[table..table + 4].copy_from_slice(&offset.to_le_bytes());
                assert!(FmgTable::parse(&bad).is_err());
            }
            let mut bad = data;
            let start = table + 2 * stride;
            bad[start..start + 2].copy_from_slice(&0xd800u16.to_le_bytes());
            assert!(matches!(
                FmgTable::parse(&bad),
                Err(FormatError::InvalidEncoding { .. })
            ));
        }
    }

    #[test]
    fn parses_fmg_v2_utf16le_table() {
        let buf = FmgTable::encode_v2(&[(100, "Estus Flask"), (101, "Majula")]);
        let table = FmgTable::parse(&buf).unwrap();
        assert_eq!(table.lookup(100), Some("Estus Flask"));
        assert_eq!(table.lookup(101), Some("Majula"));
        assert_eq!(table.lookup(102), None);
        assert_eq!(table.len(), 2);
        assert!(table.contains_id(100));
    }

    #[test]
    fn resolves_item_names_and_descriptions_from_bnd4_fmg_catalog() {
        let names_fmg = FmgTable::encode_v2(&[
            (1020000, "Longsword"),
            (1050000, "Rapier"),
            (2010000, "Royal Soldier's Ring +2"),
        ]);
        let desc_fmg = encode_dcx_dflt(&FmgTable::encode_v2(&[
            (1020000, "A standard straight sword."),
            (1050000, "A thrusting sword favored for counter attacks."),
        ]));

        let bnd = encode_bnd4(
            true,
            &[
                Bnd4WriteEntry {
                    id: 1,
                    path: "menu/text/english/itemname.fmg",
                    payload: &names_fmg,
                    compress_zlib: false,
                },
                Bnd4WriteEntry {
                    id: 2,
                    path: "menu/text/english/itemdetail.fmg.dcx",
                    payload: &desc_fmg,
                    compress_zlib: false,
                },
            ],
        );

        let archive = Bnd4Archive::parse(&bnd).unwrap();
        let catalog = FmgCatalog::from_bnd4(&archive).unwrap();

        let rapier = catalog.resolve_item(1050000).unwrap();
        assert_eq!(rapier.name, Some("Rapier"));
        assert_eq!(
            rapier.description,
            Some("A thrusting sword favored for counter attacks.")
        );
        assert_eq!(catalog.item_name(2010000), Some("Royal Soldier's Ring +2"));
        assert!(catalog.resolve_item(9999999).is_none());
    }
}

impl FmgCatalog {
    pub fn display_name(&self, text_id: u32, param_id: u32) -> String {
        self.item_name(text_id)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("PARAM {param_id}"))
    }
}

#[test]
fn equipment_lookup_and_missing_name() {
    let mut c = FmgCatalog::new();
    c.add_names_table(FmgTable::parse(&FmgTable::encode_v1(&[(9, "Test"), (10, " ")])).unwrap());
    assert_eq!(c.display_name(9, 1), "Test");
    for i in [10, 11] {
        assert_eq!(c.display_name(i, 2), "PARAM 2");
    }
}
