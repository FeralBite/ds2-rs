//! Minimal, zero-dependency TOML parser for `mod.toml` and `load_order.toml`.

use std::collections::BTreeMap;
use std::fmt;

/// Key-value table produced by [`parse_toml`].
pub(crate) type TomlTable = BTreeMap<String, TomlValue>;

/// Subset of TOML values needed by `ds2-vfs` manifest and load-order configs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TomlValue {
    String(String),
    Integer(i64),
    Boolean(bool),
    Array(Vec<TomlValue>),
    Table(TomlTable),
}

/// Syntax error returned while parsing TOML text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TomlParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for TomlParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for TomlParseError {}

/// Parses a TOML document into a root [`TomlTable`].
pub(crate) fn parse_toml(input: &str) -> Result<TomlTable, TomlParseError> {
    let trimmed_bom = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut parser = Parser::new(trimmed_bom);
    parser.parse_document()
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn err(&self, message: impl Into<String>) -> TomlParseError {
        TomlParseError {
            line: self.line,
            message: message.into(),
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.src[self.pos..].starts_with(pat)
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
        }
        Some(ch)
    }

    fn skip_horizontal_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comment_to_eol(&mut self) {
        if self.peek() == Some(b'#') {
            while let Some(b) = self.peek() {
                if b == b'\n' || b == b'\r' {
                    break;
                }
                self.advance_char();
            }
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            self.skip_horizontal_ws();
            if self.peek() == Some(b'#') {
                self.skip_comment_to_eol();
            }
            if self.starts_with("\r\n") {
                self.pos += 2;
                self.line += 1;
            } else if self.peek() == Some(b'\n') {
                self.pos += 1;
                self.line += 1;
            } else {
                break;
            }
        }
    }

    fn expect_line_end(&mut self) -> Result<(), TomlParseError> {
        self.skip_horizontal_ws();
        self.skip_comment_to_eol();
        if self.is_eof() {
            return Ok(());
        }
        if self.starts_with("\r\n") {
            self.pos += 2;
            self.line += 1;
            return Ok(());
        }
        if self.peek() == Some(b'\n') {
            self.pos += 1;
            self.line += 1;
            return Ok(());
        }
        Err(self.err("expected end of line"))
    }

    fn parse_document(&mut self) -> Result<TomlTable, TomlParseError> {
        let mut root = TomlTable::new();
        let mut active_path: Vec<(String, bool)> = Vec::new();

        loop {
            self.skip_ws_and_comments();
            if self.is_eof() {
                break;
            }

            if self.peek() == Some(b'[') {
                let is_array_table = self.starts_with("[[");
                self.pos += if is_array_table { 2 } else { 1 };
                self.skip_horizontal_ws();
                let key_path = self.parse_key_path()?;
                self.skip_horizontal_ws();
                if is_array_table {
                    if !self.starts_with("]]") {
                        return Err(self.err("expected ']]' to close array table header"));
                    }
                    self.pos += 2;
                } else {
                    if self.peek() != Some(b']') {
                        return Err(self.err("expected ']' to close table header"));
                    }
                    self.pos += 1;
                }
                self.expect_line_end()?;

                let mut new_path: Vec<(String, bool)> = key_path
                    .iter()
                    .enumerate()
                    .map(|(idx, seg)| (seg.clone(), is_array_table && idx + 1 == key_path.len()))
                    .collect();

                ensure_table_path(&mut root, &mut new_path, is_array_table, self.line)?;
                active_path = new_path;
            } else {
                let key_line = self.line;
                let key_path = self.parse_key_path()?;
                self.skip_horizontal_ws();
                if self.peek() != Some(b'=') {
                    return Err(self.err("expected '=' after key"));
                }
                self.pos += 1;
                self.skip_horizontal_ws();
                let value = self.parse_value()?;
                self.expect_line_end()?;

                let target = resolve_active_table_mut(&mut root, &active_path, key_line)?;
                insert_dotted_key(target, &key_path, value, key_line)?;
            }
        }

        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, TomlParseError> {
        let mut segments = Vec::new();
        loop {
            self.skip_horizontal_ws();
            segments.push(self.parse_single_key()?);
            self.skip_horizontal_ws();
            if self.peek() == Some(b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(segments)
    }

    fn parse_single_key(&mut self) -> Result<String, TomlParseError> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(false),
            Some(b'\'') => self.parse_literal_string(false),
            Some(_) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == start {
                    return Err(self.err("expected key"));
                }
                Ok(self.src[start..self.pos].to_owned())
            }
            None => Err(self.err("unexpected end of file while reading key")),
        }
    }

    fn parse_value(&mut self) -> Result<TomlValue, TomlParseError> {
        self.skip_horizontal_ws();
        if self.starts_with("\"\"\"") {
            return self.parse_basic_string(true).map(TomlValue::String);
        }
        if self.starts_with("'''") {
            return self.parse_literal_string(true).map(TomlValue::String);
        }
        match self.peek() {
            Some(b'"') => self.parse_basic_string(false).map(TomlValue::String),
            Some(b'\'') => self.parse_literal_string(false).map(TomlValue::String),
            Some(b'[') => self.parse_array().map(TomlValue::Array),
            Some(b'{') => self.parse_inline_table().map(TomlValue::Table),
            Some(b't') if self.starts_with("true") => {
                self.pos += 4;
                Ok(TomlValue::Boolean(true))
            }
            Some(b'f') if self.starts_with("false") => {
                self.pos += 5;
                Ok(TomlValue::Boolean(false))
            }
            Some(b) if b == b'+' || b == b'-' || b.is_ascii_digit() => {
                self.parse_integer().map(TomlValue::Integer)
            }
            Some(other) => {
                Err(self.err(format!("unexpected character '{}' in value", other as char)))
            }
            None => Err(self.err("unexpected end of file while reading value")),
        }
    }

    fn parse_integer(&mut self) -> Result<i64, TomlParseError> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut digits = String::new();
        let mut last_underscore = true;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                digits.push(b as char);
                self.pos += 1;
                last_underscore = false;
            } else if b == b'_' {
                if last_underscore {
                    return Err(self.err("invalid underscore placement in integer"));
                }
                last_underscore = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if digits.is_empty() || last_underscore {
            return Err(self.err("invalid integer literal"));
        }
        let sign = if self.bytes.get(start) == Some(&b'-') {
            "-"
        } else {
            ""
        };
        let combined = format!("{sign}{digits}");
        combined
            .parse::<i64>()
            .map_err(|e| self.err(format!("invalid integer '{combined}': {e}")))
    }

    fn parse_basic_string(&mut self, multiline: bool) -> Result<String, TomlParseError> {
        if multiline {
            self.pos += 3;
            if self.starts_with("\r\n") {
                self.pos += 2;
                self.line += 1;
            } else if self.peek() == Some(b'\n') {
                self.pos += 1;
                self.line += 1;
            }
        } else {
            self.pos += 1;
        }

        let mut out = String::new();
        loop {
            if multiline && self.starts_with("\"\"\"") {
                self.pos += 3;
                while self.peek() == Some(b'"') && out.ends_with("") {
                    if self.starts_with("\"\"\"") {
                        break;
                    }
                    out.push('"');
                    self.pos += 1;
                }
                return Ok(out);
            }
            if !multiline && self.peek() == Some(b'"') {
                self.pos += 1;
                return Ok(out);
            }

            let line_before = self.line;
            let ch = self
                .advance_char()
                .ok_or_else(|| self.err("unterminated string literal"))?;
            if !multiline && (ch == '\n' || ch == '\r') {
                return Err(TomlParseError {
                    line: line_before,
                    message: "newline inside single-line string literal".to_owned(),
                });
            }
            if ch == '\\' {
                if multiline && self.skip_line_ending_backslash() {
                    continue;
                }
                let esc = self
                    .advance_char()
                    .ok_or_else(|| self.err("unterminated escape sequence"))?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'u' => out.push(self.parse_unicode_escape(4)?),
                    'U' => out.push(self.parse_unicode_escape(8)?),
                    other => {
                        return Err(self.err(format!("unsupported escape sequence '\\{other}'")));
                    }
                }
            } else {
                out.push(ch);
            }
        }
    }

    fn skip_line_ending_backslash(&mut self) -> bool {
        let saved_pos = self.pos;
        let saved_line = self.line;
        self.skip_horizontal_ws();
        let has_eol = if self.starts_with("\r\n") {
            self.pos += 2;
            self.line += 1;
            true
        } else if self.peek() == Some(b'\n') {
            self.pos += 1;
            self.line += 1;
            true
        } else {
            false
        };
        if !has_eol {
            self.pos = saved_pos;
            self.line = saved_line;
            return false;
        }
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' {
                self.advance_char();
            } else {
                break;
            }
        }
        true
    }

    fn parse_unicode_escape(&mut self, digits: usize) -> Result<char, TomlParseError> {
        let mut hex = String::with_capacity(digits);
        for _ in 0..digits {
            let ch = self
                .advance_char()
                .ok_or_else(|| self.err("incomplete unicode escape"))?;
            hex.push(ch);
        }
        let code = u32::from_str_radix(&hex, 16)
            .map_err(|_| self.err(format!("invalid hex in unicode escape '\\u{hex}'")))?;
        char::from_u32(code)
            .ok_or_else(|| self.err(format!("invalid unicode scalar value U+{code:04X}")))
    }

    fn parse_literal_string(&mut self, multiline: bool) -> Result<String, TomlParseError> {
        if multiline {
            self.pos += 3;
            if self.starts_with("\r\n") {
                self.pos += 2;
                self.line += 1;
            } else if self.peek() == Some(b'\n') {
                self.pos += 1;
                self.line += 1;
            }
        } else {
            self.pos += 1;
        }

        let mut out = String::new();
        loop {
            if multiline && self.starts_with("'''") {
                self.pos += 3;
                return Ok(out);
            }
            if !multiline && self.peek() == Some(b'\'') {
                self.pos += 1;
                return Ok(out);
            }
            let line_before = self.line;
            let ch = self
                .advance_char()
                .ok_or_else(|| self.err("unterminated literal string"))?;
            if !multiline && (ch == '\n' || ch == '\r') {
                return Err(TomlParseError {
                    line: line_before,
                    message: "newline inside single-line literal string".to_owned(),
                });
            }
            out.push(ch);
        }
    }

    fn parse_array(&mut self) -> Result<Vec<TomlValue>, TomlParseError> {
        self.pos += 1; // consume '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(items);
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(items);
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<TomlTable, TomlParseError> {
        self.pos += 1; // consume '{'
        let mut table = TomlTable::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(table);
            }
            let key_path = self.parse_key_path()?;
            self.skip_horizontal_ws();
            if self.peek() != Some(b'=') {
                return Err(self.err("expected '=' inside inline table"));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            insert_dotted_key(&mut table, &key_path, value, self.line)?;
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(table);
                }
                _ => return Err(self.err("expected ',' or '}' in inline table")),
            }
        }
    }
}

fn ensure_table_path(
    root: &mut TomlTable,
    path: &mut [(String, bool)],
    is_array_table: bool,
    line: usize,
) -> Result<(), TomlParseError> {
    let mut current = root;
    for (idx, (key, is_arr)) in path.iter().enumerate() {
        let is_last = idx + 1 == path.len();
        if *is_arr || (is_last && is_array_table) {
            let entry = current
                .entry(key.clone())
                .or_insert_with(|| TomlValue::Array(Vec::new()));
            let arr = match entry {
                TomlValue::Array(arr) => arr,
                _ => {
                    return Err(TomlParseError {
                        line,
                        message: format!("'{key}' is not an array of tables"),
                    });
                }
            };
            arr.push(TomlValue::Table(TomlTable::new()));
            current = match arr.last_mut() {
                Some(TomlValue::Table(tbl)) => tbl,
                _ => unreachable!("just pushed a table"),
            };
        } else {
            let entry = current
                .entry(key.clone())
                .or_insert_with(|| TomlValue::Table(TomlTable::new()));
            current = match entry {
                TomlValue::Table(tbl) => tbl,
                TomlValue::Array(arr) if !is_last => match arr.last_mut() {
                    Some(TomlValue::Table(tbl)) => tbl,
                    _ => {
                        return Err(TomlParseError {
                            line,
                            message: format!("'{key}' has no active table element"),
                        });
                    }
                },
                _ => {
                    return Err(TomlParseError {
                        line,
                        message: format!("'{key}' conflicts with an existing non-table value"),
                    });
                }
            };
        }
    }
    Ok(())
}

fn resolve_active_table_mut<'a>(
    root: &'a mut TomlTable,
    path: &[(String, bool)],
    line: usize,
) -> Result<&'a mut TomlTable, TomlParseError> {
    let mut current = root;
    for (key, is_arr) in path {
        current = match current.get_mut(key) {
            Some(TomlValue::Table(tbl)) if !*is_arr => tbl,
            Some(TomlValue::Array(arr)) => match arr.last_mut() {
                Some(TomlValue::Table(tbl)) => tbl,
                _ => {
                    return Err(TomlParseError {
                        line,
                        message: format!("array table '{key}' is empty"),
                    });
                }
            },
            _ => {
                return Err(TomlParseError {
                    line,
                    message: format!("table '{key}' could not be resolved"),
                });
            }
        };
    }
    Ok(current)
}

fn insert_dotted_key(
    table: &mut TomlTable,
    key_path: &[String],
    value: TomlValue,
    line: usize,
) -> Result<(), TomlParseError> {
    let Some((first, rest)) = key_path.split_first() else {
        return Err(TomlParseError {
            line,
            message: "empty key path".to_owned(),
        });
    };

    if rest.is_empty() {
        if table.contains_key(first) {
            return Err(TomlParseError {
                line,
                message: format!("duplicate key '{first}'"),
            });
        }
        table.insert(first.clone(), value);
        return Ok(());
    }

    let sub = table
        .entry(first.clone())
        .or_insert_with(|| TomlValue::Table(TomlTable::new()));
    match sub {
        TomlValue::Table(sub_tbl) => insert_dotted_key(sub_tbl, rest, value, line),
        _ => Err(TomlParseError {
            line,
            message: format!("key '{first}' is not a table"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_strings_arrays_and_tables() {
        let doc = r#"
            # Leading comment
            name = "Scholar Overhaul" # trailing comment
            version = '1.2.3'
            enabled = true
            priority = -10_000
            tags = [
                "combat", # inline comment
                "balance",
            ]

            [dependencies]
            core-lib = "^1.0"

            [[mods]]
            name = "first"
            options = { strict = false, retries = 3 }

            [[mods]]
            name = "second"
        "#;

        let parsed = parse_toml(doc).expect("valid toml");
        assert_eq!(
            parsed.get("name"),
            Some(&TomlValue::String("Scholar Overhaul".to_owned()))
        );
        assert_eq!(
            parsed.get("version"),
            Some(&TomlValue::String("1.2.3".to_owned()))
        );
        assert_eq!(parsed.get("enabled"), Some(&TomlValue::Boolean(true)));
        assert_eq!(parsed.get("priority"), Some(&TomlValue::Integer(-10_000)));
        assert_eq!(
            parsed.get("tags"),
            Some(&TomlValue::Array(vec![
                TomlValue::String("combat".to_owned()),
                TomlValue::String("balance".to_owned()),
            ]))
        );

        let deps = match parsed.get("dependencies") {
            Some(TomlValue::Table(t)) => t,
            other => panic!("expected dependencies table, got {other:?}"),
        };
        assert_eq!(
            deps.get("core-lib"),
            Some(&TomlValue::String("^1.0".to_owned()))
        );

        let mods = match parsed.get("mods") {
            Some(TomlValue::Array(a)) => a,
            other => panic!("expected mods array, got {other:?}"),
        };
        assert_eq!(mods.len(), 2);
    }

    #[test]
    fn reports_line_number_on_syntax_or_duplicate_key_error() {
        let err = parse_toml("name = \"ok\"\nname = \"dup\"\n").unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.message.contains("duplicate key"));

        let bad_syntax = parse_toml("a = 1\nb = \"unterminated\n").unwrap_err();
        assert_eq!(bad_syntax.line, 2);
    }
}
