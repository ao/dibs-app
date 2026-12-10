//! CSV and TSV: one RFC 4180 reader and writer, parameterised by the delimiter.
//!
//! TSV is CSV with a tab, and that is not a simplification. Excel, Numbers and Google
//! Sheets all put a range on the pasteboard as tab-separated text, and all three quote a
//! cell that holds a tab, a newline or a quote exactly as RFC 4180 quotes a CSV field —
//! so a multi-line cell copied from Excel is `"line one\nline two"` inside the TSV, and a
//! reader that split on `\n` first would cut that row in half.
//!
//! Hand-written rather than the `csv` crate. The parsing is fifty lines of state machine;
//! what this module needs that the crate does not give is the *evidence* — how many
//! records, whether any field was quoted, whether a quote was left open — because that
//! is what detection scores on, and because a CSV parser that silently accepts an
//! unterminated quote is exactly how prose with an inch mark (`a 5" screen`) becomes a
//! one-row table.

use super::table::Table;

/// What a parse found, beyond the records themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub records: Vec<Vec<String>>,
    /// Some field was enclosed in quotes. Strong evidence of a real export: prose does
    /// not quote its commas.
    pub quoted: bool,
    /// The input ended inside a quoted field. A file that does this is not CSV — or is
    /// CSV cut off mid-field, which is what a 4 KiB preview can be.
    pub unterminated: bool,
    /// Parsing stopped at the record limit, so `records` is a prefix.
    pub truncated: bool,
}

/// Read `text` as delimiter-separated records.
///
/// RFC 4180, plus the leniencies real exports need and nothing else:
///
/// - `\r\n` and `\n` both end a record (and a lone `\r` is kept as data).
/// - A last record without a final newline counts.
/// - An empty line is skipped rather than read as a record of one empty field. Excel's
///   blank *row* is `\t\t` — a record of empty fields, kept — whereas an empty line is
///   nothing at all.
/// - A quote that appears inside an unquoted field is a literal (`5" screen`).
/// - After a closing quote, anything before the next delimiter is appended rather than
///   refused (`"a"b` reads `ab`). RFC 4180 calls that invalid; refusing it would fail a
///   whole paste over one cell.
///
/// `max_records` bounds the work for detection, which samples; conversion passes
/// `usize::MAX` and relies on the input bound instead.
pub fn parse(text: &str, delimiter: char, max_records: usize) -> Parsed {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted_any = false;
    // The state of the field being read.
    let mut in_quotes = false;
    // The field began with a quote and that quote has closed.
    let mut after_close = false;
    // Whether anything at all — a character, a delimiter, a quote — has been read for
    // the current record. Distinguishes an empty line from a record of one empty field.
    let mut record_started = false;

    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                    after_close = true;
                }
            } else {
                field.push(c);
            }
            continue;
        }

        if c == delimiter {
            record.push(std::mem::take(&mut field));
            after_close = false;
            record_started = true;
            continue;
        }

        if c == '\n' || (c == '\r' && chars.peek() == Some(&'\n')) {
            if c == '\r' {
                chars.next();
            }
            if record_started || !field.is_empty() {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
                if records.len() >= max_records {
                    return Parsed {
                        records,
                        quoted: quoted_any,
                        unterminated: false,
                        truncated: chars.peek().is_some(),
                    };
                }
            }
            after_close = false;
            record_started = false;
            continue;
        }

        if c == '"' && field.is_empty() && !after_close {
            in_quotes = true;
            quoted_any = true;
            record_started = true;
            continue;
        }

        field.push(c);
        record_started = true;
    }

    let unterminated = in_quotes;
    if record_started || !field.is_empty() {
        record.push(field);
        records.push(record);
    }
    Parsed {
        records,
        quoted: quoted_any,
        unterminated,
        truncated: false,
    }
}

/// Write a table as delimiter-separated text: one record per line, `\n` between them,
/// no trailing newline.
///
/// A cell that starts with `=`, `+`, `-` or `@` is written as it is, not prefixed with `'` the
/// way "CSV injection" advice says: these are the user's own cells going to a place the user
/// chose, a prefix would change `-4.50` and `=SUM(A1:A3)` into something they never copied,
/// and a spreadsheet that runs a formula on paste does so for the same text typed by hand.
///
/// `\n` rather than RFC 4180's `\r\n`, because this text is pasted into a Mac app or a
/// file rather than sent over the wire, and every reader accepts both. No trailing newline
/// because a paste that ends with one leaves the cursor on an empty line below the table.
pub fn write(table: &Table, delimiter: char) -> String {
    let mut out = String::new();
    for (r, row) in table.rows().iter().enumerate() {
        if r > 0 {
            out.push('\n');
        }
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                out.push(delimiter);
            }
            push_field(&mut out, cell, delimiter);
        }
    }
    out
}

/// One field, quoted only when it has to be: when it holds the delimiter, a quote, or a
/// line break. Quoting more than that is legal and makes the paste harder to read.
fn push_field(out: &mut String, cell: &str, delimiter: char) {
    let needs_quotes = cell.contains(delimiter) || cell.contains(['"', '\n', '\r']);
    if !needs_quotes {
        out.push_str(cell);
        return;
    }
    out.push('"');
    for c in cell.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn records(text: &str, delimiter: char) -> Vec<Vec<String>> {
        parse(text, delimiter, usize::MAX).records
    }

    #[test]
    fn plain_records_split_on_the_delimiter_and_the_newline() {
        assert_eq!(records("a,b\n1,2", ','), [["a", "b"], ["1", "2"]]);
        assert_eq!(records("a;b\r\n1;2\r\n", ';'), [["a", "b"], ["1", "2"]]);
        assert_eq!(records("a\tb\n1\t2\n", '\t'), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn a_quoted_field_keeps_its_delimiters_quotes_and_newlines() {
        let parsed = parse("name,note\n\"Smith, J\",\"said \"\"hi\"\"\nthen left\"", ',', usize::MAX);
        assert!(parsed.quoted);
        assert!(!parsed.unterminated);
        assert_eq!(
            parsed.records,
            [vec!["name", "note"], vec!["Smith, J", "said \"hi\"\nthen left"]]
        );
    }

    #[test]
    fn excel_quotes_a_multi_line_cell_inside_tsv_and_the_row_stays_whole() {
        // What Excel puts on the pasteboard for a cell containing ⌥↵.
        let tsv = "Item\tNotes\nWidget\t\"first line\nsecond line\"\nGadget\tok";
        assert_eq!(
            records(tsv, '\t'),
            [
                vec!["Item", "Notes"],
                vec!["Widget", "first line\nsecond line"],
                vec!["Gadget", "ok"]
            ]
        );
    }

    #[test]
    fn an_empty_line_is_skipped_but_a_row_of_empty_fields_is_kept() {
        assert_eq!(records("a,b\n\n1,2", ','), [["a", "b"], ["1", "2"]]);
        assert_eq!(records("a\tb\n\t\n1\t2", '\t'), [["a", "b"], ["", ""], ["1", "2"]]);
    }

    #[test]
    fn a_quote_inside_an_unquoted_field_is_a_literal() {
        assert_eq!(records("size,desc\n5\" screen,ok", ','), [["size", "desc"], ["5\" screen", "ok"]]);
    }

    #[test]
    fn an_unterminated_quote_is_reported_rather_than_swallowed() {
        let parsed = parse("a,\"b\n1,2", ',', usize::MAX);
        assert!(parsed.unterminated);
    }

    #[test]
    fn text_after_a_closing_quote_is_kept() {
        assert_eq!(records("\"a\"b,c\nd,e", ','), [["ab", "c"], ["d", "e"]]);
    }

    #[test]
    fn the_record_limit_stops_early_and_says_so() {
        let parsed = parse("a\n b\nc\nd", ',', 2);
        assert_eq!(parsed.records.len(), 2);
        assert!(parsed.truncated);
        let parsed = parse("a\nb", ',', 2);
        assert!(!parsed.truncated, "exactly at the limit with nothing after is not truncated");
    }

    #[test]
    fn unicode_fields_survive_untouched() {
        assert_eq!(records("名前,年齢\n山田,30\n🙂,é", ','), [["名前", "年齢"], ["山田", "30"], ["🙂", "é"]]);
    }

    #[test]
    fn the_writer_quotes_only_what_must_be_quoted() {
        let table = Table::new(
            vec![
                vec!["plain".into(), "has,comma".into()],
                vec!["has \"quote\"".into(), "two\nlines".into()],
            ],
            true,
        )
        .unwrap();
        assert_eq!(
            write(&table, ','),
            "plain,\"has,comma\"\n\"has \"\"quote\"\"\",\"two\nlines\""
        );
        // A comma is only special to CSV.
        assert_eq!(
            write(&table, '\t'),
            "plain\thas,comma\n\"has \"\"quote\"\"\"\t\"two\nlines\""
        );
    }

    fn cell() -> impl Strategy<Value = String> {
        // Everything that is hard: every delimiter, quotes, a newline, a tab, and
        // multi-byte text. An empty cell too.
        proptest::string::string_regex("[a-z0-9 ,;\"\t\n名🙂é]{0,8}").unwrap()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// Whatever the writer produces, the reader reads back to the same cells.
        #[test]
        fn write_then_parse_is_the_identity(
            width in 2usize..5,
            cells in proptest::collection::vec(cell(), 4..20),
            delimiter in prop_oneof![Just(','), Just(';'), Just('\t')],
        ) {
            let rows: Vec<Vec<String>> = cells
                .chunks(width)
                .filter(|chunk| chunk.len() == width)
                .map(<[String]>::to_vec)
                .collect();
            // A table needs two rows, and a last column that is empty everywhere is
            // dropped by design; keep the generated table clear of both edge cases.
            prop_assume!(rows.len() >= 2);
            prop_assume!(rows.iter().any(|row| !row[width - 1].is_empty()));
            let table = Table::new(rows.clone(), true).unwrap();
            let text = write(&table, delimiter);
            let back = parse(&text, delimiter, usize::MAX);
            prop_assert!(!back.unterminated);
            prop_assert_eq!(back.records, rows);
        }
    }
}
