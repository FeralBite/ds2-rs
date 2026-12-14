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

        let _file_size = cursor.read_u32_le("FMG file_size")?;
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
            off as usize
        } else {
            let off = cursor.read_u32_le("FMG string_offsets_offset")?;
            let _unk18 = cursor.read_u32_le("FMG unk18")?;
            off as usize
        };

        let mut strings = BTreeMap::new();
        for _ in 0..group_count {
            let offset_index = cursor.read_i32_le("FMG group offset_index")?;
            let first_id = cursor.read_i32_le("FMG group first_id")?;
            let last_id = cursor.read_i32_le("FMG group last_id")?;
            if wide {
                let _pad = cursor.read_u32_le("FMG group pad")?;
            }
            if offset_index < 0 || last_id < first_id {
                return Err(FormatError::MalformedRecord {
                    format: "FMG",
                    detail: format!(
                        "invalid ID range: offset_index={offset_index}, first={first_id}, last={last_id}"
                    ),
                });
            }

            let count = (last_id - first_id + 1) as usize;
            let stride = if wide { 8 } else { 4 };
            for i in 0..count {
                let idx = offset_index as usize + i;
                if idx >= string_count as usize {
                    return Err(FormatError::MalformedRecord {
                        format: "FMG",
                        detail: "group offset index exceeds string_count".to_owned(),
                    });
                }
                let entry_pos = string_offsets_offset + idx * stride;
                let mut entry_cursor = BinaryCursor::new(data);
                entry_cursor.seek(entry_pos, "FMG string offset entry")?;
                let str_offset = if wide {
                    entry_cursor.read_u64_le("FMG string offset")? as usize
                } else {
                    entry_cursor.read_u32_le("FMG string offset")? as usize
                };

                if str_offset != 0 {
                    let text = entry_cursor.read_utf16le_at(str_offset, "FMG")?;
                    strings.insert((first_id + i as i32) as u32, text);
                }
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

    let mut groups: Vec<(i32, i32, i32, Vec<&str>)> = Vec::new();
    let mut string_count = 0i32;
    for (id, text) in sorted {
        let id_i32 = id as i32;
        if let Some((_, _, last_id, texts)) = groups.last_mut()
            && id_i32 == *last_id + 1
        {
            *last_id = id_i32;
            texts.push(text);
            string_count += 1;
            continue;
        }
        groups.push((string_count, id_i32, id_i32, vec![text]));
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
