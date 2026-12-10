//! JSON: a table out as an array of objects keyed by the header row, and an array of
//! objects (or of arrays) back in as a table.
//!
//! ## Typing only what cannot be misread
//!
//! The typed writer turns a column into numbers or booleans only when **every** filled
//! cell in it is one, by JSON's own grammar — so a column of ZIP codes with one `02134`
//! stays strings rather than becoming `2134` everywhere else, and `1,204` (a thousands
//! separator, or a decimal comma?) stays a string. A number keeps the digits it was
//! written with (`1.50` is written `1.50`, not `1.5`), and a number with more than 15
//! significant digits stays a string, because a JavaScript reader would round an account
//! number. `true` and `false` are booleans; `TRUE`, `yes` and `Y` are words. An empty
//! cell is `null`. "Keep as strings" turns all of that off.
//!
//! Those rules are what make CSV → JSON → CSV the identity, which the tests hold.
//!
//! ## Why the reader is hand-written
//!
//! `serde_json` without `preserve_order` sorts an object's keys, and without
//! `arbitrary_precision` reads `1.50` as `1.5` — and turning either feature on would
//! change it for every other user of `serde_json` in the crate, because Cargo features
//! unify. A table's columns have an order and its cells have the digits the user typed,
//! so this reads JSON itself: RFC 8259, strict, bounded in depth.

use super::table::{first_row_is_header, Table, MAX_CELLS, MAX_COLUMNS};
use std::collections::HashMap;

/// How deep the reader follows nested arrays and objects. A table is two levels; a cell
/// holding a nested object is a third. Past this the text is not a table.
const MAX_DEPTH: usize = 64;

/// The most significant digits a cell may have and still be typed as a number: what an
/// IEEE double — a JavaScript number — holds exactly.
const MAX_SIGNIFICANT_DIGITS: usize = 15;

/// A JSON value that keeps what `serde_json::Value` throws away.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// The literal, exactly as written.
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// Members in document order.
    Object(Vec<(String, Json)>),
}

/// Read `text` as one JSON value, or `None` if it is not valid JSON.
pub fn parse(text: &str) -> Option<Json> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = reader.value(0)?;
    reader.skip_space();
    (reader.at == reader.bytes.len()).then_some(value)
}

/// `text` as a table, when it is a JSON array of objects or an array of arrays whose
/// cells are scalars (a nested value becomes its JSON text in the cell).
pub fn table(text: &str) -> Option<Table> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('[') {
        return None;
    }
    let Json::Array(items) = parse(text)? else {
        return None;
    };
    items_table(items)
}

/// The complete elements at the start of a JSON array that has been cut off — what a
/// 4 KiB preview of a long JSON clip is. `None` unless at least two elements are whole,
/// and never for text that is not an array, so prose cannot get here.
pub fn table_of_prefix(text: &str) -> Option<Table> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    reader.skip_space();
    if reader.bytes.get(reader.at) != Some(&b'[') {
        return None;
    }
    reader.at += 1;
    let mut items = Vec::new();
    while let Some(item) = reader.value(1) {
        items.push(item);
        reader.skip_space();
        if !reader.eat(",") {
            break;
        }
    }
    if items.len() < 2 {
        return None;
    }
    items_table(items)
}

fn items_table(items: Vec<Json>) -> Option<Table> {
    match items.first()? {
        Json::Object(_) => {
            // Keys in first-seen order, found through a map: a `Vec::contains` per key was
            // quadratic in the number of distinct keys, and a megabyte of them is a few
            // hundred billion comparisons. Past `MAX_COLUMNS` it is not a table, and it is
            // refused before a single row is allocated.
            let mut keys: Vec<String> = Vec::new();
            let mut index: HashMap<&str, usize> = HashMap::new();
            for item in &items {
                let Json::Object(members) = item else {
                    return None;
                };
                for (key, _) in members {
                    if !index.contains_key(key.as_str()) {
                        if keys.len() >= MAX_COLUMNS {
                            return None;
                        }
                        index.insert(key.as_str(), keys.len());
                        keys.push(key.clone());
                    }
                }
            }
            if (items.len() + 1).saturating_mul(keys.len()) > MAX_CELLS {
                return None;
            }
            let mut rows = Vec::with_capacity(items.len() + 1);
            for item in &items {
                let Json::Object(members) = item else {
                    return None;
                };
                let mut row = vec![String::new(); keys.len()];
                for (key, value) in members {
                    row[index[key.as_str()]] = cell_text(value);
                }
                rows.push(row);
            }
            rows.insert(0, keys);
            Table::new(rows, true)
        }
        Json::Array(_) => {
            let mut rows = Vec::with_capacity(items.len());
            let mut cells = 0usize;
            for item in &items {
                let Json::Array(values) = item else {
                    return None;
                };
                cells = cells.saturating_add(values.len());
                if values.len() > MAX_COLUMNS || cells > MAX_CELLS {
                    return None;
                }
                rows.push(values.iter().map(cell_text).collect::<Vec<_>>());
            }
            let header = first_row_is_header(&rows);
            Table::new(rows, header)
        }
        _ => None,
    }
}

/// A value as cell text: a string as itself, a number as written, `null` as empty, and
/// an array or object as its compact JSON.
fn cell_text(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::Bool(b) => b.to_string(),
        Json::Number(n) => n.clone(),
        Json::String(s) => s.clone(),
        Json::Array(_) | Json::Object(_) => {
            let mut out = String::new();
            write_compact(&mut out, value);
            out
        }
    }
}

fn write_compact(out: &mut String, value: &Json) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(n) => out.push_str(n),
        Json::String(s) => out.push_str(&quote(s)),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact(out, item);
            }
            out.push(']');
        }
        Json::Object(members) => {
            out.push('{');
            for (i, (key, item)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&quote(key));
                out.push(':');
                write_compact(out, item);
            }
            out.push('}');
        }
    }
}

/// A string as a JSON string literal.
fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("a str always serialises")
}

/// What a column becomes in typed JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnType {
    Number,
    Bool,
    String,
}

/// Write a table as a pretty-printed JSON array of objects keyed by its header.
///
/// `typed` infers numbers, booleans and nulls per column (see the module docs); without
/// it every value is a string and an empty cell is `""`.
///
/// Keys come from the header row, trimmed; an empty one is `column3`, and a repeated one
/// gets a suffix (`name`, `name_2`) — an object cannot hold two values under one key,
/// and dropping a column silently would be worse than renaming it visibly. A table with
/// no header is keyed `column1`, `column2`, … for the same reason.
pub fn write(table: &Table, typed: bool) -> String {
    let keys = keys(table);
    let body = table.body();
    let types: Vec<ColumnType> = (0..table.width())
        .map(|c| {
            if !typed {
                return ColumnType::String;
            }
            let mut filled = body.iter().map(|row| row[c].as_str()).filter(|s| !s.is_empty()).peekable();
            if filled.peek().is_none() {
                return ColumnType::String;
            }
            let cells: Vec<&str> = filled.collect();
            if cells.iter().all(|s| is_typed_number(s)) {
                ColumnType::Number
            } else if cells.iter().all(|s| *s == "true" || *s == "false") {
                ColumnType::Bool
            } else {
                ColumnType::String
            }
        })
        .collect();

    let mut out = String::from("[");
    for (r, row) in body.iter().enumerate() {
        out.push_str(if r == 0 { "\n  {" } else { ",\n  {" });
        for (c, cell) in row.iter().enumerate() {
            out.push_str(if c == 0 { "\n    " } else { ",\n    " });
            out.push_str(&quote(&keys[c]));
            out.push_str(": ");
            if typed && cell.is_empty() {
                out.push_str("null");
            } else if types[c] == ColumnType::String {
                out.push_str(&quote(cell));
            } else {
                // A number as written, or `true` / `false` — both already valid JSON.
                out.push_str(cell);
            }
        }
        out.push_str("\n  }");
    }
    out.push_str(if body.is_empty() { "]" } else { "\n]" });
    out
}

/// The object keys for a table's columns.
fn keys(table: &Table) -> Vec<String> {
    let mut keys: Vec<String> = Vec::with_capacity(table.width());
    for c in 0..table.width() {
        let base = match table.header() {
            Some(header) if !header[c].trim().is_empty() => header[c].trim().to_owned(),
            _ => format!("column{}", c + 1),
        };
        let mut key = base.clone();
        let mut n = 2;
        while keys.contains(&key) {
            key = format!("{base}_{n}");
            n += 1;
        }
        keys.push(key);
    }
    keys
}

/// Whether a cell is a number by JSON's grammar that a JSON reader will read back
/// exactly: no leading `+`, no leading zeros, no thousands separators, at most 15
/// significant digits, and an exponent of at most three digits.
pub fn is_typed_number(cell: &str) -> bool {
    let b = cell.as_bytes();
    let mut i = 0;
    if b.first() == Some(&b'-') {
        i += 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_len = i - int_start;
    if int_len == 0 || (int_len > 1 && b[int_start] == b'0') {
        return false;
    }
    let mut digits: Vec<u8> = b[int_start..i].to_vec();
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
        digits.extend_from_slice(&b[frac_start..i]);
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start || i - exp_start > 3 {
            return false;
        }
    }
    if i != b.len() {
        return false;
    }
    let significant = digits.iter().skip_while(|d| **d == b'0').count();
    // What a reader makes of it must be the number written: `1e999` is Infinity to a
    // JavaScript reader and `1e-999` is 0, so both stay strings.
    let value: f64 = cell.parse().unwrap_or(f64::NAN);
    significant <= MAX_SIGNIFICANT_DIGITS && value.is_finite() && (value != 0.0 || significant == 0)
}

struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip_space(&mut self) {
        while self.at < self.bytes.len() && matches!(self.bytes[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    fn eat(&mut self, literal: &str) -> bool {
        if self.bytes[self.at..].starts_with(literal.as_bytes()) {
            self.at += literal.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_space();
        match *self.bytes.get(self.at)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Json::String),
            b't' => self.eat("true").then_some(Json::Bool(true)),
            b'f' => self.eat("false").then_some(Json::Bool(false)),
            b'n' => self.eat("null").then_some(Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        self.at += 1;
        let mut members = Vec::new();
        self.skip_space();
        if self.eat("}") {
            return Some(Json::Object(members));
        }
        loop {
            self.skip_space();
            if self.bytes.get(self.at) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.skip_space();
            if !self.eat(":") {
                return None;
            }
            let value = self.value(depth + 1)?;
            members.push((key, value));
            self.skip_space();
            if self.eat(",") {
                continue;
            }
            return self.eat("}").then_some(Json::Object(members));
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        self.at += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.eat("]") {
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            if self.eat(",") {
                continue;
            }
            return self.eat("]").then_some(Json::Array(items));
        }
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.at;
        let b = self.bytes;
        let mut i = start;
        if b.get(i) == Some(&b'-') {
            i += 1;
        }
        match b.get(i)? {
            b'0' => i += 1,
            b'1'..=b'9' => {
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
            _ => return None,
        }
        if b.get(i) == Some(&b'.') {
            i += 1;
            let frac = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == frac {
                return None;
            }
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(b.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let exp = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == exp {
                return None;
            }
        }
        self.at = i;
        Some(Json::Number(self.text[start..i].to_owned()))
    }

    fn string(&mut self) -> Option<String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            // Copy a run of ordinary characters in one go. `"` and `\` are ASCII, so the
            // run always ends on a character boundary.
            while self.at < self.bytes.len() && !matches!(self.bytes[self.at], b'"' | b'\\') {
                if self.bytes[self.at] < 0x20 {
                    return None;
                }
                self.at += 1;
            }
            out.push_str(&self.text[start..self.at]);
            match self.bytes.get(self.at)? {
                b'"' => {
                    self.at += 1;
                    return Some(out);
                }
                _ => {
                    self.at += 1;
                    let escape = *self.bytes.get(self.at)?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let high = self.hex4()?;
                            let c = if (0xD800..0xDC00).contains(&high) {
                                if !self.eat("\\u") {
                                    return None;
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return None;
                                }
                                char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00))?
                            } else {
                                char::from_u32(high)?
                            };
                            out.push(c);
                        }
                        _ => return None,
                    }
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let hex = self.text.get(self.at..self.at + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.at += 4;
        u32::from_str_radix(hex, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::structure::delimited;
    use proptest::prelude::*;

    fn t(rows: &[&[&str]], header: bool) -> Table {
        Table::new(
            rows.iter().map(|r| r.iter().map(|c| (*c).to_owned()).collect()).collect(),
            header,
        )
        .unwrap()
    }

    #[test]
    fn the_reader_keeps_key_order_and_number_literals() {
        let value = parse(r#"{"z": 1.50, "a": [true, null, "x\u00e9\ud83d\ude42"], "m": -0}"#).unwrap();
        assert_eq!(
            value,
            Json::Object(vec![
                ("z".into(), Json::Number("1.50".into())),
                (
                    "a".into(),
                    Json::Array(vec![Json::Bool(true), Json::Null, Json::String("xé🙂".into())])
                ),
                ("m".into(), Json::Number("-0".into())),
            ])
        );
    }

    #[test]
    fn the_reader_accepts_exactly_what_serde_json_accepts_on_a_corpus() {
        // Agreement with a reference reader, both ways, over the cases that differ
        // between strict and lenient JSON readers.
        for text in [
            "[]", "{}", "[1,2]", " [ 1 , 2 ] ", "0", "-0", "1e5", "1E+5", "1.5e-3", "\"\\u00e9\"",
            "\"\\ud83d\\ude42\"", "[01]", "[1.]", "[.5]", "[+1]", "[1,]", "{\"a\":1,}", "[NaN]",
            "\"\\x41\"", "\"tab\there\"", "[\"\\ud800\"]", "{\"a\" 1}", "[1 2]", "nul", "tru",
            "[[[[]]]]", "{\"a\":{\"b\":[1,{\"c\":null}]}}", "\"\\/\"", "", " ", "[1]x",
        ] {
            let ours = parse(text).is_some();
            let reference = serde_json::from_str::<serde_json::Value>(text).is_ok();
            assert_eq!(ours, reference, "{text:?}");
        }
    }

    #[test]
    fn the_reader_refuses_to_nest_without_bound() {
        let deep = "[".repeat(10_000) + &"]".repeat(10_000);
        assert!(parse(&deep).is_none());
    }

    #[test]
    fn an_array_of_objects_is_a_table_with_the_union_of_keys_in_first_seen_order() {
        let table = table(r#"[{"name":"Ann","age":30},{"age":41,"name":"Bob","city":"Oslo"},{"nested":{"a":[1]}}]"#).unwrap();
        assert!(table.has_header());
        assert_eq!(
            table.rows(),
            [
                vec!["name", "age", "city", "nested"],
                vec!["Ann", "30", "", ""],
                vec!["Bob", "41", "Oslo", ""],
                vec!["", "", "", "{\"a\":[1]}"],
            ]
        );
    }

    #[test]
    fn an_array_of_arrays_is_a_table_and_anything_else_is_not() {
        let table = table(r#"[["id","name"],[1,"Ann"],[2,"Bob"]]"#).unwrap();
        assert!(table.has_header());
        assert_eq!(table.rows()[1], ["1", "Ann"]);
        assert!(super::table(r#"{"a":1}"#).is_none());
        assert!(super::table(r#"[1,2,3]"#).is_none());
        assert!(super::table(r#"[{"a":1},2]"#).is_none());
        assert!(super::table(r#"[{"a":1}]"#).is_none(), "one column, one row");
    }

    #[test]
    fn a_cut_off_array_yields_its_whole_elements_and_nothing_else_does() {
        let cut = r#"[{"a":1,"b":2},{"a":3,"b":4},{"a":5,"b""#;
        assert!(super::table(cut).is_none(), "not valid JSON");
        let table = table_of_prefix(cut).unwrap();
        assert_eq!(table.rows(), [vec!["a", "b"], vec!["1", "2"], vec!["3", "4"]]);
        assert!(table_of_prefix(r#"[{"a":1,"b":2},{"a""#).is_none(), "one whole element");
        assert!(table_of_prefix("Hello, [world]").is_none());
    }

    #[test]
    fn thousands_of_distinct_keys_are_refused_quickly_rather_than_compared_pairwise() {
        // One object with 50,000 different keys: `keys.contains` made this O(K²), and every
        // row was allocated K cells wide before `Table::new` refused the width.
        let mut text = String::from("[{");
        for i in 0..50_000 {
            if i > 0 {
                text.push(',');
            }
            text.push_str(&format!("\"k{i}\":{i}"));
        }
        text.push_str("},{\"a\":1}]");
        let started = std::time::Instant::now();
        assert!(super::table(&text).is_none());
        assert!(
            started.elapsed() < std::time::Duration::from_millis(400),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn typed_json_types_a_column_only_when_every_cell_agrees() {
        let table = t(
            &[
                &["name", "qty", "price", "zip", "active", "note", "id"],
                &["Ann", "3", "1.50", "02134", "true", "", "12345678901234567890"],
                &["Bob", "-12", "2e3", "90210", "false", "x", "1"],
            ],
            true,
        );
        assert_eq!(
            write(&table, true),
            r#"[
  {
    "name": "Ann",
    "qty": 3,
    "price": 1.50,
    "zip": "02134",
    "active": true,
    "note": null,
    "id": "12345678901234567890"
  },
  {
    "name": "Bob",
    "qty": -12,
    "price": 2e3,
    "zip": "90210",
    "active": false,
    "note": "x",
    "id": "1"
  }
]"#
        );
    }

    #[test]
    fn keep_as_strings_types_nothing_and_writes_empty_as_empty() {
        let table = t(&[&["a", "b"], &["1", ""]], true);
        assert_eq!(write(&table, false), "[\n  {\n    \"a\": \"1\",\n    \"b\": \"\"\n  }\n]");
    }

    #[test]
    fn keys_are_made_unique_and_never_empty() {
        let table = t(&[&["name", "", "name", "name_2"], &["a", "b", "c", "d"]], true);
        let value = parse(&write(&table, false)).unwrap();
        let Json::Array(items) = value else { panic!() };
        let Json::Object(members) = &items[0] else { panic!() };
        let keys: Vec<&str> = members.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["name", "column2", "name_2", "name_2_2"]);
    }

    #[test]
    fn a_headerless_table_is_keyed_by_column_number() {
        let table = t(&[&["1", "2"], &["3", "4"]], false);
        let text = write(&table, true);
        assert!(text.contains("\"column1\": 1") && text.contains("\"column2\": 4"), "{text}");
    }

    #[test]
    fn a_number_a_reader_would_turn_into_infinity_or_zero_stays_a_string() {
        assert!(!is_typed_number("1e999"), "Infinity in JavaScript");
        assert!(!is_typed_number("-2E400"));
        assert!(!is_typed_number("1e-999"), "underflows to 0");
        assert!(is_typed_number("1e308"));
        assert!(is_typed_number("0e5"));
        assert!(is_typed_number("2.5e-300"));
    }

    #[test]
    fn the_number_grammar_is_json_s_and_stops_at_fifteen_digits() {
        for yes in ["0", "-0", "42", "-3.25", "1.50", "1e3", "2.5E-7", "0.000000000000001", "999999999999999"] {
            assert!(is_typed_number(yes), "{yes:?}");
        }
        for no in ["", "-", "007", "+1", "1.", ".5", "1,000", "1 000", "1e", "1e1000", "NaN", "0x1F", "1234567890123456", "12%", "$5"] {
            assert!(!is_typed_number(no), "{no:?}");
        }
    }

    fn cell() -> impl Strategy<Value = String> {
        prop_oneof![
            proptest::string::string_regex("[a-zA-Z ,\"\n名🙂]{0,6}").unwrap(),
            proptest::string::string_regex("-?(0|[1-9][0-9]{0,6})(\\.[0-9]{1,3})?").unwrap(),
            Just("true".to_owned()),
            Just("false".to_owned()),
            Just(String::new()),
            Just("007".to_owned()),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// CSV → JSON → CSV is the identity, typed or not.
        #[test]
        fn csv_to_json_to_csv_is_the_identity(
            width in 2usize..5,
            cells in proptest::collection::vec(cell(), 6..24),
            typed in any::<bool>(),
        ) {
            let header: Vec<String> = (0..width).map(|c| format!("h{c}")).collect();
            let mut rows = vec![header];
            rows.extend(cells.chunks(width).filter(|c| c.len() == width).map(<[String]>::to_vec));
            prop_assume!(rows.len() >= 2);
            let csv = delimited::write(&Table::new(rows, true).unwrap(), ',');

            let parsed = delimited::parse(&csv, ',', usize::MAX);
            let table = Table::new(parsed.records, true).unwrap();
            let json = write(&table, typed);
            let back = super::table(&json).unwrap_or_else(|| panic!("the writer's JSON reads back: {json}"));
            prop_assert_eq!(delimited::write(&back, ','), csv);
        }
    }
}
