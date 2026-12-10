//! Is this text a table, and what kind? — a score per reader, and the best one wins.
//!
//! ## The failure that matters
//!
//! `actions/calc.rs` makes the case for calculators and it holds here with a twist. A
//! table detector that misses costs the user a verb they would have liked; one that fires
//! on prose puts five "Paste as …" rows at the top of the → panel for an email, and
//! teaches the user that the panel's first rows are noise. So, as there, `None` is the
//! default, every reader has gates that refuse cheaply, and the evidence is a committed
//! pair of corpora — [`tests::NEVER_A_TABLE`] (prose, code, logs, lists, single lines)
//! and [`tests::ALWAYS_A_TABLE`] (what Excel, Sheets, Numbers, psql, kubectl, ps, df and
//! a Markdown answer actually put on the pasteboard), each with the shape it must read
//! as.
//!
//! ## The gates
//!
//! - **Two lines, two columns.** One line is a sentence however many commas it has. JSON
//!   and HTML are the exception, because their rows are explicit (`[{…},{…}]` on one line
//!   is still two records).
//! - **Every row agrees on the column count.** Exactly for fewer than five rows, nine in
//!   ten beyond.
//! - **Code is refused** — a cell with unbalanced brackets (`foo(a, b)` split at the
//!   comma), lines ending in `;` `{` `}`, a column of `=`.
//! - **Prose is refused** — cells that read as sentences, a comma that splits a number
//!   (`1,000 dollars`, the `,123` of a log timestamp), and a single space after every
//!   comma counts against.
//!
//! What passes is scored; [`OFFER`] is the line above which the verbs are offered.

use super::aligned;
use super::delimited::{self, Parsed};
use super::html;
use super::json;
use super::markdown::{self, PipeKind};
use super::table::{first_row_is_header, header_votes, is_data_cell, looks_numeric, Table};

/// The score above which a table is offered.
pub const OFFER: f32 = 0.6;

/// [`OFFER`] in the whole points every reader scores in. Scores are sums of whole points and
/// compared as integers, so no reading sits on a floating-point knife edge at the threshold
/// (`0.55 + 0.15 + 0.05 − 0.15` is not quite `0.6`).
const OFFER_POINTS: i32 = 60;

/// Points to a confidence, and whether that is offered.
fn confidence(points: i32) -> f32 {
    points as f32 / 100.0
}

/// Whether a confidence clears [`OFFER`] — the one comparison every caller makes, so the
/// palette, the preview and the image verb cannot disagree at the threshold.
pub fn offered(confidence: f32) -> bool {
    (confidence * 100.0).round() as i32 >= OFFER_POINTS
}

/// The score above which "Ask AI to structure this" is offered *instead*, when nothing
/// reached [`OFFER`]: there is structure here that parsing could not settle.
pub const MAYBE: f32 = 0.3;

/// How much of a long text detection reads. Enough rows to judge consistency; the
/// conversion reads it all.
pub const SAMPLE_BYTES: usize = 64 * 1024;

/// How many records a delimited sample is read to.
const SAMPLE_RECORDS: usize = 2_000;

/// Where a table came from — which reader found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Tsv,
    Csv,
    /// CSV with `;` — what Excel writes where the decimal separator is a comma.
    Semicolon,
    /// A GitHub-flavoured Markdown table.
    Markdown,
    /// Pipes with borders: psql, mysql, a box drawing — or framed rows.
    Pipe,
    /// Columns of spaces: terminal output.
    Aligned,
    Html,
    Json,
    /// Rebuilt from an image by `image::reconstruct`.
    Image,
}

impl Source {
    /// The name on the wire and in the preview ("from tab-separated text").
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Tsv => "tsv",
            Source::Csv => "csv",
            Source::Semicolon => "semicolon",
            Source::Markdown => "markdown",
            Source::Pipe => "pipe",
            Source::Aligned => "aligned",
            Source::Html => "html",
            Source::Json => "json",
            Source::Image => "image",
        }
    }
}

/// A table, where it came from, and how sure the reader is.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub table: Table,
    pub source: Source,
    pub confidence: f32,
}

/// The best table in `text` scoring at least [`OFFER`], or `None`.
///
/// `partial` says the text is the start of something longer — a clip's 4 KiB preview —
/// so its last line may be cut mid-row and is not held against it.
pub fn detect(text: &str, partial: bool) -> Option<Detection> {
    best(text, partial).filter(|d| offered(d.confidence))
}

/// The best-scoring reading of `text` at any score, or `None` when no reader could make
/// a table of it at all.
pub fn best(text: &str, partial: bool) -> Option<Detection> {
    let (sample, partial) = sample(text, partial);
    if sample.trim().is_empty() {
        return None;
    }
    let mut found: Vec<Detection> = Vec::new();
    let lines = sample.lines().filter(|l| !l.trim().is_empty()).count();

    // Explicit rows first: these may be one line.
    // HTML source as text: only a real data table — `html::best_table` refuses layout,
    // template source (`{user.name}`) and rows that disagree on their width — and a little
    // less sure of it than of the HTML flavour a browser wrote.
    if html::mentions_table(sample) {
        if let Some((table, score)) = html::best_table(sample) {
            found.push(Detection { table, source: Source::Html, confidence: score - 0.05 });
        }
    }
    if sample.trim_start().starts_with('[') {
        let table = if partial {
            json::table_of_prefix(sample)
        } else {
            json::table(sample)
        };
        if let Some(table) = table {
            found.push(Detection { table, source: Source::Json, confidence: 0.9 });
        }
    }

    if lines >= 2 {
        // A cut-off last line would be held against the reader's consistency.
        let body = if partial { drop_last_line(sample) } else { sample };
        if body.contains('\t') {
            found.extend(tsv(body));
        }
        if body.contains(',') {
            found.extend(csv(body, ',', Source::Csv));
        }
        if body.contains(';') {
            found.extend(csv(body, ';', Source::Semicolon));
        }
        if body.contains(['|', '│', '┃', '║']) {
            found.extend(pipes(body));
        }
        if body.contains("  ") {
            found.extend(spaces(body));
        }
    }

    // Highest score; on a tie, the reader listed first above, which is the more
    // explicit format.
    let mut best: Option<Detection> = None;
    for d in found {
        if best.as_ref().is_none_or(|b| d.confidence > b.confidence) {
            best = Some(d);
        }
    }
    best
}

/// How strongly `text` suggests a table that no reader could settle — the input to
/// offering "Ask AI to structure this". Zero for prose and code.
pub fn hint(text: &str, partial: bool) -> f32 {
    let best = best(text, partial).map_or(0.0, |d| d.confidence);
    best.max(repeated_separator(text))
}

/// Read `text` in full as `source` — the conversion half, after detection chose.
pub fn parse_as(text: &str, source: Source) -> Option<Table> {
    match source {
        Source::Tsv => tsv_records(text, usize::MAX).and_then(|p| table_of(p.records)),
        Source::Csv | Source::Semicolon => {
            let d = if source == Source::Csv { ',' } else { ';' };
            let (parsed, _) = csv_records(text, d, usize::MAX)?;
            table_of(parsed.records)
        }
        Source::Markdown | Source::Pipe => markdown::parse(text).map(|p| p.table),
        Source::Aligned => aligned::parse(text).map(|a| a.table),
        Source::Html => html::largest_table(text),
        Source::Json => json::table(text),
        Source::Image => None,
    }
}

/// The first [`SAMPLE_BYTES`] of `text`, cut at a line, and whether it is partial.
fn sample(text: &str, partial: bool) -> (&str, bool) {
    if text.len() <= SAMPLE_BYTES {
        return (text, partial);
    }
    let mut end = SAMPLE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = text[..end].rfind('\n').unwrap_or(end);
    (&text[..cut], true)
}

fn drop_last_line(text: &str) -> &str {
    let trimmed = text.trim_end_matches(['\n', '\r']);
    match trimmed.rfind('\n') {
        Some(at) => &trimmed[..at],
        None => trimmed,
    }
}

fn table_of(records: Vec<Vec<String>>) -> Option<Table> {
    let header = first_row_is_header(&records);
    Table::new(records, header)
}

/// The records' column count that most of them have, and the share that have it.
fn consistency(records: &[Vec<String>]) -> (usize, f32) {
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for r in records {
        match counts.iter_mut().find(|(n, _)| *n == r.len()) {
            Some((_, seen)) => *seen += 1,
            None => counts.push((r.len(), 1)),
        }
    }
    let (mode, seen) = counts.into_iter().max_by_key(|(n, seen)| (*seen, *n)).unwrap_or((0, 0));
    (mode, seen as f32 / records.len().max(1) as f32)
}

/// Enough rows, enough columns, and rows that agree.
fn agrees(records: &[Vec<String>]) -> bool {
    let (mode, share) = consistency(records);
    let needed = if records.len() < 5 { 1.0 } else { 0.9 };
    records.len() >= 2 && mode >= 2 && share >= needed
}

/// Columns with something in them. A first column that is empty in every row is a
/// leading delimiter — tab-indented code — rather than data.
fn content_columns(table: &Table) -> usize {
    (0..table.width())
        .filter(|&c| table.rows().iter().any(|row| !row[c].trim().is_empty()))
        .count()
}

fn has_numeric_column(table: &Table) -> bool {
    (0..table.width()).any(|c| {
        let mut cells = table.body().iter().map(|r| r[c].trim()).filter(|s| !s.is_empty());
        let first = cells.next();
        first.is_some_and(looks_numeric) && cells.all(looks_numeric)
    })
}

/// TSV, reading quotes as Excel writes them — or, when a quote is left open, reading
/// them as literal text, which is what a stray `"` in a tab-separated note is.
fn tsv_records(text: &str, max: usize) -> Option<Parsed> {
    let parsed = delimited::parse(text, '\t', max);
    if !parsed.unterminated {
        return Some(parsed);
    }
    let records: Vec<Vec<String>> = text
        .lines()
        .filter(|l| !l.is_empty())
        .take(max)
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect();
    Some(Parsed {
        records,
        quoted: false,
        unterminated: false,
        truncated: false,
    })
}

fn tsv(text: &str) -> Option<Detection> {
    let parsed = tsv_records(text, SAMPLE_RECORDS)?;
    if !agrees(&parsed.records) {
        return None;
    }
    let rows = parsed.records.len();
    let table = table_of(parsed.records)?;
    if content_columns(&table) < 2 {
        return None;
    }
    let mut points = 85;
    if rows >= 3 {
        points += 10;
    }
    if parsed.quoted {
        points += 5;
    }
    if table.density() < 0.5 {
        points -= 30;
    }
    Some(Detection { table, source: Source::Tsv, confidence: confidence(points.min(98)) })
}

/// CSV records, or `None` when a quote is left open — prose with an inch mark, or a
/// fragment. When most fields after the first start with a space and nothing is quoted
/// (`Apples, 3`), the spaces are the writer's habit rather than data, and every field is
/// trimmed; the flag says so, because detection holds it against prose.
fn csv_records(text: &str, delimiter: char, max: usize) -> Option<(Parsed, bool)> {
    let mut parsed = delimited::parse(text, delimiter, max);
    if parsed.unterminated {
        return None;
    }
    let later: Vec<&String> = parsed.records.iter().flat_map(|r| r.iter().skip(1)).collect();
    let spaced_count = later.iter().filter(|c| c.starts_with(' ')).count();
    let spaced = !parsed.quoted && !later.is_empty() && spaced_count * 2 > later.len();
    if spaced {
        for cell in parsed.records.iter_mut().flatten() {
            *cell = cell.trim().to_owned();
        }
    }
    Some((parsed, spaced))
}

fn csv(text: &str, delimiter: char, source: Source) -> Option<Detection> {
    let (parsed, leading_spaces) = csv_records(text, delimiter, SAMPLE_RECORDS)?;
    if !agrees(&parsed.records) {
        return None;
    }
    let records = &parsed.records;
    if looks_like_code(text, records) || looks_like_prose(records) {
        return None;
    }
    if delimiter == ',' && splits_numbers(records) {
        return None;
    }
    let rows = records.len();
    let (columns, _) = consistency(records);
    let table = table_of(parsed.records.clone())?;
    if content_columns(&table) < 2 {
        return None;
    }

    let mut points = 55;
    if rows >= 3 {
        points += 15;
    }
    if rows >= 5 {
        points += 10;
    }
    if parsed.quoted {
        points += 15;
    }
    if has_numeric_column(&table) {
        points += 10;
    }
    if columns >= 3 {
        points += 5;
    }
    if leading_spaces {
        points -= 15;
    }
    if source == Source::Semicolon {
        points -= 5;
    }
    // A comma and a space is how prose lists things too ("Paris, France"). When that is the
    // only shape the text has, it must clear the threshold by a margin, not graze it.
    if leading_spaces && points < OFFER_POINTS + 10 {
        return None;
    }
    Some(Detection { table, source, confidence: confidence(points.min(95)) })
}

/// Code split on its own punctuation: `foo(a, b)` cut at the comma leaves a `(` with no
/// `)`, and statements end in `;`, `{` or `}`.
fn looks_like_code(text: &str, records: &[Vec<String>]) -> bool {
    let unbalanced = records
        .iter()
        .filter(|r| {
            r.iter().any(|cell| {
                let count = |c: char| cell.chars().filter(|x| *x == c).count();
                count('(') != count(')') || count('[') != count(']') || count('{') != count('}')
            })
        })
        .count();
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let statement_ends = lines
        .iter()
        .filter(|l| l.ends_with(';') || l.ends_with('{') || l.ends_with('}'))
        .count();
    unbalanced * 5 > records.len() || statement_ends * 10 > lines.len() * 3
}

/// Cells that read as sentences: six words or more, or three or more ending in a full
/// stop, question mark or exclamation mark.
fn looks_like_prose(records: &[Vec<String>]) -> bool {
    let cells: Vec<&str> = records.iter().flatten().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    let prose = cells
        .iter()
        .filter(|c| {
            let words = c.split_whitespace().count();
            words >= 6 || (words >= 3 && c.ends_with(['.', '?', '!']))
        })
        .count();
    prose * 4 > cells.len()
}

/// A comma inside a number rather than between fields: `1,000 dollars`, or a log line's
/// `10:00:01,123 INFO` — a cell ending in a digit, then one that starts with exactly
/// three digits and goes on as something other than a number.
fn splits_numbers(records: &[Vec<String>]) -> bool {
    let split = records
        .iter()
        .filter(|r| {
            r.windows(2).any(|pair| {
                let (before, after) = (pair[0].as_str(), pair[1].as_str());
                let digits = after.chars().take_while(char::is_ascii_digit).count();
                before.ends_with(|c: char| c.is_ascii_digit())
                    && digits == 3
                    && after.len() > 3
                    && !looks_numeric(after)
            })
        })
        .count();
    split * 10 > records.len() * 3
}

fn pipes(text: &str) -> Option<Detection> {
    let found = markdown::parse(text)?;
    let rows = found.table.height();
    let (source, confidence) = match (found.kind, found.whole, found.consistent) {
        (PipeKind::Gfm, true, true) => (Source::Markdown, 0.97),
        (PipeKind::Gfm, true, false) => (Source::Markdown, 0.9),
        (PipeKind::Gfm, false, _) => (Source::Markdown, 0.8),
        (PipeKind::Bordered, _, true) => (Source::Pipe, 0.9),
        (PipeKind::Bordered, _, false) => (Source::Pipe, 0.6),
        (PipeKind::Framed, _, true) if rows >= 3 => (Source::Pipe, 0.75),
        (PipeKind::Framed, _, true) => (Source::Pipe, 0.55),
        (PipeKind::Framed, _, false) => (Source::Pipe, 0.4),
    };
    Some(Detection { table: found.table, source, confidence })
}

fn spaces(text: &str) -> Option<Detection> {
    let found = aligned::parse(text)?;
    if found.operator_column || found.one_cell_rows {
        return None;
    }
    let table = found.table;
    let filled: Vec<&String> = table.rows().iter().flatten().filter(|c| !c.is_empty()).collect();
    let words: usize = filled.iter().map(|c| c.split_whitespace().count()).sum();
    if words as f32 / filled.len().max(1) as f32 > 4.0 {
        return None;
    }
    if aligned_code(text, &table) || name_grid(&table, found.shouting_header) {
        return None;
    }
    let rows = table.height();
    let mut points = 55;
    if rows >= 3 {
        points += 10;
    }
    if rows >= 5 {
        points += 10;
    }
    if found.widest_gutter >= 3 {
        points += 10;
    }
    if found.shouting_header {
        points += 10;
    }
    if has_numeric_column(&table) {
        points += 5;
    }
    if table.density() < 0.7 {
        points -= 20;
    }
    Some(Detection { table, source: Source::Aligned, confidence: confidence(points.min(92)) })
}

/// Code that lines up: statements ending in `;` `{` `}`, a column of comments (`//`, `/*`,
/// `#`, `--`), or the same word down the whole first column, header line included — `import`,
/// `let`, `SELECT`'s siblings — which a column of data never is.
fn aligned_code(text: &str, table: &Table) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let statement_ends = lines
        .iter()
        .filter(|l| l.ends_with(';') || l.ends_with('{') || l.ends_with('}'))
        .count();
    if statement_ends * 10 > lines.len() * 3 {
        return true;
    }
    let comment = |c: &str| {
        c.starts_with("//") || c.starts_with("/*") || c == "#" || c.starts_with("# ") || c == "--" || c.starts_with("-- ")
    };
    for c in 0..table.width() {
        let filled: Vec<&str> = table.rows().iter().map(|r| r[c].trim()).filter(|s| !s.is_empty()).collect();
        if !filled.is_empty() && filled.iter().filter(|s| comment(s)).count() * 2 >= filled.len() {
            return true;
        }
    }
    let first: Vec<&str> = table.rows().iter().map(|r| r[0].trim()).collect();
    first.len() >= 2 && !first[0].is_empty() && first.iter().all(|c| *c == first[0])
}

/// `ls` in columns: three or more columns of single words with no header to say what they
/// are — not SHOUTING, no column of numbers, sizes or dates, and a first row that does not
/// stand out from the rest. A grid of names, laid out to fit a terminal's width.
fn name_grid(table: &Table, shouting_header: bool) -> bool {
    if shouting_header || table.width() < 3 {
        return false;
    }
    let single_words = table
        .rows()
        .iter()
        .flatten()
        .all(|cell| cell.split_whitespace().count() <= 1);
    let data_column = (0..table.width()).any(|c| {
        let mut cells = table.rows().iter().skip(1).map(|r| r[c].trim()).filter(|s| !s.is_empty());
        let first = cells.next();
        first.is_some_and(is_data_cell) && cells.all(is_data_cell)
    });
    single_words && !data_column && header_votes(table.rows()) <= 0
}

/// Lines that share a separator a reader has no rule for — `Ann - 30 - Oslo`,
/// `Name: Ann` — the same number of times in nearly every line. Structure, but not one
/// any format settles.
fn repeated_separator(text: &str) -> f32 {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(200).collect();
    if lines.len() < 3 {
        return 0.0;
    }
    for separator in [" - ", " – ", " — ", ": ", " / ", " · ", " | ", " = ", " -> "] {
        let counts: Vec<usize> = lines.iter().map(|l| l.matches(separator).count()).collect();
        let (mode, share) = {
            let as_rows: Vec<Vec<String>> = counts.iter().map(|n| vec![String::new(); *n]).collect();
            consistency(&as_rows)
        };
        if mode >= 1 && share >= 0.8 {
            return 0.4;
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text that must never be offered as a table. Each is something people copy all
    /// day; most are refused by two or three gates at once.
    pub(super) static NEVER_A_TABLE: &[&str] = &[
        // Nothing, and single lines in every format.
        "",
        "   \n\t\n",
        "hello",
        "a,b,c",
        "a,b,c,d,e,f",
        "Name\tAge",
        "| a | b |",
        "NAME   READY   STATUS",
        "Just shipped v2, it's great, try it!",
        "Hello\tworld",
        // Prose.
        "Hello, world.\nHow are you, today?",
        "Well, I think so, but then again, who knows.\nMaybe, maybe not, said the cat.",
        "I paid 1,000 dollars\nand then 2,000 more",
        "Yes, I agree, totally.\nNo, I disagree, completely.",
        "Hello, world\nGoodbye, world\nSee you, world",
        "Roses are red,\nViolets are blue,\nSugar is sweet,\nAnd so are you.",
        "a 5\" screen, nice\nthe 7\" one, better",
        "TODO: fix this, then that\nNOTE: remember, always",
        "First; second; third.\nFourth; fifth; sixth.",
        "This is one.  This is two.\nAnd three.  And four.",
        "the cat sat on the mat\nthe dog ran to the van",
        "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod.\nUt enim ad minim veniam, quis nostrud exercitation ullamco laboris.\nDuis aute irure dolor in reprehenderit, in voluptate velit esse.",
        "Jane Doe\n1 Infinite Loop\nCupertino, CA 95014",
        "Best regards,\nAnn Lee\nSenior Engineer, Platform",
        "Ann: are we on for 3pm?\nBob: yes, see you then\nAnn: great",
        "From: Ann <ann@example.com>\nTo: Bob <bob@example.com>\nSubject: Hi, Bob",
        "Name: Ann\nAge: 30\nCity: Oslo",
        "Use a | b to pipe\nand c | d too",
        // Lists.
        "- apples\n- pears\n- plums",
        "1. Buy milk\n2. Call Bob\n3. Send invoice",
        "1\n2\n3\n4",
        "https://example.com/a?x=1,2\nhttps://example.com/b",
        "C:\\Users\\Ann\\file.txt\nC:\\Temp\\x.log",
        "+1 (555) 123-4567\n+44 20 7946 0958",
        "\"a, b\"\n\"c, d\"",
        // Logs.
        "2026-10-27 10:00:01,123 INFO Started server\n2026-10-27 10:00:02,456 INFO Listening on 8080\n2026-10-27 10:00:03,789 WARN Slow start",
        "6a1a42b docs: the next design\n0b9bbba release: 0.1.10 — the stability round\ne0673e0 test: keep the seed",
        "Traceback (most recent call last):\n  File \"x.py\", line 1, in <module>\n    foo()\nNameError: name 'foo' is not defined",
        // Code.
        "function add(a, b) {\n  return a + b;\n}",
        "foo(a, b);\nbar(c, d);\nbaz(e, f);",
        "let v = vec![1, 2, 3];\nlet w = vec![4, 5, 6];",
        "def f(x, y):\n    return x, y\n\nprint(f(1, 2))",
        "if (a, b) {\n  x, y = 1, 2\n}",
        "let a    = 1;\nlet bb   = 2;\nlet ccc  = 3;",
        "const a   = 1\nconst bcd = 2\nconst ef  = 3",
        "SELECT id, name, email\nFROM users\nWHERE id = 1;",
        "INSERT INTO t (a, b) VALUES (1, 2);\nINSERT INTO t (a, b) VALUES (3, 4);",
        "body { margin: 0; padding: 0; }\nh1 { font-size: 2em; }",
        "\tif x {\n\t\treturn y\n\t}",
        "\tfoo()\n\tbar()\n\tbaz()",
        "build:\n\tcargo build\ntest:\n\tcargo test",
        "func main() {\n\tfmt.Println(\"hi\")\n}",
        "cat app.log | grep ERROR\nps aux | grep node\nls -la | wc -l",
        "key=value\nfoo=bar",
        "[package]\nname = \"dibs\"\nversion = \"0.1.10\"",
        "name: dibs\nversion: 0.1.10\ndependencies:\n  - tauri\n  - serde",
        "--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n-old line\n+new line",
        "```\nls | grep x\n```",
        // Data that is not a table.
        "{\n  \"name\": \"Ann\",\n  \"age\": 30\n}",
        "{\"a\": 1, \"b\": 2}",
        "[1, 2, 3]",
        "[\"a\", \"b\"]",
        "[{\"a\": 1}, {\"a\": 2}]",
        "<div class=\"a\">\n  <p>Hello, world</p>\n</div>",
        "<table><tr><td>a</td><td>b</td></tr></table>",
        "| a | b |\n|---|---|",
        " count\n-------\n    42\n(1 row)",
        // Code that lines up: statements ending in `;`, a column of comments, a keyword
        // repeated down the first column.
        "foo(1);     // first call\nbar(22);    // second call\nbaz(333);   // third call",
        "alpha=1     # the first\nbeta=22     # the second\ngamma=333   # the third",
        "import   foo   from './foo'\nimport   barr  from './barr'\nimport   baz   from './baz'",
        "SELECT  id,    name\nFROM    users   u\nWHERE   u.id  = 1;",
        // `ls` in columns: a grid of names, not a table of anything.
        "Applications  Library  System  Users\nVolumes       bin      cores   dev\netc           home     opt     private",
        // Comma-and-space lists with nothing else to say they are tables, on and around the
        // threshold.
        "red, green, blue\nsmall, medium, large\nhot, warm, cold",
        "Paris, France\nLondon, UK\nBerlin, Germany\nRome, Italy\nMadrid, Spain",
        // Template source, and layout HTML, that holds a `<table>`.
        "<table>\n  <tr><td>{user.name}</td><td>{user.age}</td></tr>\n  <tr><td>{user.city}</td><td>{user.zip}</td></tr>\n</table>",
        "<table>{{#each rows}}<tr><td>{{name}}</td><td>{{age}}</td></tr>{{/each}}<tr><td>{{total}}</td><td>{{sum}}</td></tr></table>",
        "<table><tr><td colspan=\"3\">Header banner</td></tr><tr><td>Nav</td><td>Main content text here</td></tr></table>",
    ];

    /// Text that must be offered as a table, with the reader and the shape (rows
    /// including any header, columns) it must read as.
    pub(super) static ALWAYS_A_TABLE: &[(&str, Source, usize, usize)] = &[
        // What spreadsheets put on the pasteboard.
        ("Name\tAge\nAnn\t30", Source::Tsv, 2, 2),
        ("1\t2\n3\t4", Source::Tsv, 2, 2),
        ("Region\tQ1\tQ2\nNorth\t1,204.50\t980\nSouth\t880\t1,020", Source::Tsv, 3, 3),
        ("Item\tNotes\nWidget\t\"first line\nsecond line\"\nGadget\tok", Source::Tsv, 3, 2),
        ("Name\tEmail\tPhone\nAnn\t\t555-0100\nBob\tbob@example.com\t", Source::Tsv, 3, 3),
        ("名前\t都市\n山田\t東京\n鈴木\t大阪", Source::Tsv, 3, 2),
        ("a\tb\t\n1\t2\t", Source::Tsv, 2, 2),
        ("\tQ1\tQ2\nNorth\t1\t2\nSouth\t3\t4", Source::Tsv, 3, 3),
        ("Product\tPrice\tIn stock\nTea\t$4.50\tTRUE\nCoffee\t$3.20\tFALSE\nCocoa\t$5.00\tTRUE", Source::Tsv, 4, 3),
        ("Date\tDescription\tAmount\n2026-10-01\tOpening \"balance\" carried\t2000\n2026-10-03\tCoffee\t-4.5", Source::Tsv, 3, 3),
        ("k\tv\na\t1\nb\t2\nc\t3\nd\t4\ne\t5\nf\t6\ng\t7\nh\t8\ni\t9", Source::Tsv, 10, 2),
        // CSV exports.
        ("name,age\nAnn,30\nBob,41", Source::Csv, 3, 2),
        ("a,b,c\n1,2,3", Source::Csv, 2, 3),
        ("id,quote\n1,\"Hello, world\"\n2,\"Say \"\"hi\"\"\"", Source::Csv, 3, 2),
        ("id,note\n1,\"two\nlines\"\n2,plain", Source::Csv, 3, 2),
        ("id,name,email\r\n1,Ann,ann@example.com\r\n2,Bob,bob@example.com\r\n", Source::Csv, 3, 3),
        ("name, qty\nApples, 3\nPears, 5\nPlums, 7\nFigs, 2", Source::Csv, 5, 2),
        ("\"Name\",\"Age\"\n\"Ann\",\"30\"", Source::Csv, 2, 2),
        ("emoji,name\n🙂,smile\n🎉,party\n🔥,fire", Source::Csv, 4, 2),
        ("a,b,c\n1,,3\n,5,\n7,8,9", Source::Csv, 4, 3),
        ("timestamp,level,message\n2026-10-27T10:00:01Z,INFO,Started\n2026-10-27T10:00:02Z,WARN,Slow", Source::Csv, 3, 3),
        ("Name;Betrag\nMiete;1.200,50\nStrom;80,20\nWasser;30,00", Source::Semicolon, 4, 2),
        // Markdown.
        ("| Name | Age |\n|------|----:|\n| Ann  | 30  |\n| Bob  | 41  |", Source::Markdown, 3, 2),
        ("a | b\n--- | :---:\n1 | 2", Source::Markdown, 2, 2),
        ("| expr | note |\n|---|---|\n| `a \\| b` | ok |", Source::Markdown, 2, 2),
        ("Here are the totals:\n\n| Region | Total |\n|---|---|\n| EU | 4 |\n| US | 7 |\n\nAnything else?", Source::Markdown, 3, 2),
        ("| a | b |\n|---|---|\n| 1 |\n| 2 | 3 |", Source::Markdown, 3, 2),
        // Database shells.
        (" id | name  | email\n----+-------+---------------\n  1 | alice | a@example.com\n  2 | bob   | b@example.com\n(2 rows)\n", Source::Pipe, 3, 3),
        ("+----+-------+\n| id | name  |\n+----+-------+\n|  1 | alice |\n|  2 | bob   |\n+----+-------+", Source::Pipe, 3, 2),
        ("┌────┬───────┐\n│ id │ name  │\n├────┼───────┤\n│ 1  │ 山田  │\n│ 2  │ Ann   │\n└────┴───────┘", Source::Pipe, 3, 2),
        ("| a | b |\n| 1 | 2 |\n| 3 | 4 |", Source::Pipe, 3, 2),
        // Terminals.
        ("NAME                     READY   STATUS    RESTARTS   AGE\nweb-7d4b9c8f6d-abcde     1/1     Running   0          2d\nworker-5f6g7h-xyz12      0/1     Pending   3          14m", Source::Aligned, 3, 5),
        ("NAME          READY   STATUS    RESTARTS   AGE\nweb-7d4b9c8f  1/1     Running   0          2d", Source::Aligned, 2, 5),
        ("CONTAINER ID   IMAGE          COMMAND                  CREATED        STATUS        PORTS                  NAMES\n4f2a1b3c9d8e   nginx:1.27     \"/docker-entrypoint.…\"   2 hours ago    Up 2 hours    0.0.0.0:8080->80/tcp   web\n9e8d7c6b5a4f   postgres:16    \"docker-entrypoint.s…\"   3 days ago     Up 3 days     5432/tcp               db", Source::Aligned, 3, 7),
        ("  PID TTY           TIME CMD\n  812 ttys000    0:00.05 -zsh\n91234 ttys001    1:02.33 /usr/bin/python3 -m http.server", Source::Aligned, 3, 4),
        ("Filesystem     Size   Used  Avail Capacity  Mounted on\n/dev/disk3s1  460Gi   10Gi  300Gi     4%    /\n/dev/disk3s5  460Gi  140Gi  300Gi    32%    /System/Volumes/Data", Source::Aligned, 3, 6),
        ("COMMAND   PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\nnode    41022   ao   23u  IPv4 0x1234      0t0  TCP *:3000 (LISTEN)\nPython  51234   ao    4u  IPv6 0x5678      0t0  TCP *:8000 (LISTEN)", Source::Aligned, 3, 9),
        ("名前      都市\n山田      東京\nAnn       London", Source::Aligned, 3, 2),
        // Explicit rows.
        ("<table><tr><th>Name</th><th>Age</th></tr><tr><td>Ann</td><td>30</td></tr></table>", Source::Html, 2, 2),
        ("<table>\n  <thead><tr><th>a</th><th>b</th></tr></thead>\n  <tbody>\n    <tr><td>1</td><td>2</td></tr>\n    <tr><td>3</td><td>4</td></tr>\n  </tbody>\n</table>", Source::Html, 3, 2),
        ("[{\"name\":\"Ann\",\"age\":30},{\"name\":\"Bob\",\"age\":41}]", Source::Json, 3, 2),
        ("[\n  {\n    \"id\": 1,\n    \"title\": \"Buy milk\"\n  },\n  {\n    \"id\": 2,\n    \"title\": \"Call Bob\"\n  }\n]", Source::Json, 3, 2),
        ("[[\"id\",\"name\"],[1,\"Ann\"],[2,\"Bob\"]]", Source::Json, 3, 2),
    ];

    #[test]
    fn every_string_in_the_negative_corpus_is_not_a_table() {
        for text in NEVER_A_TABLE {
            if let Some(d) = detect(text, false) {
                panic!("{text:?} was offered as a {:?} table ({}): {:?}", d.source, d.confidence, d.table.rows());
            }
        }
    }

    #[test]
    fn every_string_in_the_positive_corpus_reads_as_its_source_and_shape() {
        for (text, source, rows, columns) in ALWAYS_A_TABLE {
            let d = detect(text, false).unwrap_or_else(|| {
                panic!("{text:?} was not offered (best: {:?})", best(text, false).map(|b| (b.source, b.confidence)))
            });
            assert_eq!(d.source, *source, "{text:?}");
            assert_eq!((d.table.height(), d.table.width()), (*rows, *columns), "{text:?}: {:?}", d.table.rows());
            // And the conversion half reads the same table.
            assert_eq!(parse_as(text, d.source).as_ref(), Some(&d.table), "{text:?}");
        }
    }

    #[test]
    fn both_corpora_are_large_enough_to_be_corpora() {
        assert!(NEVER_A_TABLE.len() >= 60, "{} negative examples", NEVER_A_TABLE.len());
        assert!(ALWAYS_A_TABLE.len() >= 40, "{} positive examples", ALWAYS_A_TABLE.len());
    }

    #[test]
    fn no_string_is_in_both_corpora_and_neither_repeats_itself() {
        let mut all: Vec<&str> = NEVER_A_TABLE.to_vec();
        all.extend(ALWAYS_A_TABLE.iter().map(|(text, ..)| *text));
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "a text appears twice");
    }

    #[test]
    fn a_preview_cut_mid_row_is_still_read_as_the_table_it_is_the_start_of() {
        // The 4 KiB preview of a long CSV ends wherever the byte count does.
        let mut csv = String::from("id,name,city\n");
        for i in 0..400 {
            csv.push_str(&format!("{i},Name {i},City {i}\n"));
        }
        let cut = &csv[..4096];
        assert!(!cut.ends_with('\n'));
        let d = detect(cut, true).unwrap();
        assert_eq!((d.source, d.table.width()), (Source::Csv, 3));

        // The same for a JSON array cut inside an element.
        let mut json = String::from("[");
        for i in 0..200 {
            json.push_str(&format!("{{\"id\":{i},\"name\":\"N{i}\"}},"));
        }
        let cut = &json[..1000];
        assert!(detect(cut, false).is_none(), "not valid JSON whole");
        assert_eq!(detect(cut, true).unwrap().source, Source::Json);
    }

    #[test]
    fn a_long_text_is_judged_on_a_sample_and_converted_whole() {
        let mut tsv = String::from("a\tb\n");
        for i in 0..50_000 {
            tsv.push_str(&format!("{i}\tvalue {i}\n"));
        }
        assert!(tsv.len() > SAMPLE_BYTES * 10);
        let d = detect(&tsv, false).unwrap();
        assert_eq!(d.source, Source::Tsv);
        assert!(d.table.height() < 50_000, "detection read a sample");
        assert_eq!(parse_as(&tsv, d.source).unwrap().height(), 50_001);
    }

    #[test]
    fn the_hint_sees_structure_no_reader_settles_and_nothing_in_prose() {
        assert!(hint("Ann - 30 - Oslo\nBob - 41 - Rome\nCy - 25 - Lima", false) >= MAYBE);
        assert!(hint("Name: Ann\nAge: 30\nCity: Oslo", false) >= MAYBE);
        assert!(detect("Ann - 30 - Oslo\nBob - 41 - Rome\nCy - 25 - Lima", false).is_none());
        for prose in [
            "Hello there.\nHow are you?\nI am fine.",
            "function add(a, b) {\n  return a + b;\n}",
            "just one line",
        ] {
            assert!(hint(prose, false) < MAYBE, "{prose:?}");
        }
    }

    #[test]
    fn listings_without_a_header_read_their_first_line_as_a_record() {
        let du = "4.0K\tCargo.toml\n 12K\tREADME.md\n1.2M\tsrc\n";
        let d = detect(du, false).unwrap();
        assert_eq!(d.source, Source::Tsv);
        assert!(!d.table.has_header(), "du -sh");
        let ls = "-rw-r--r--   1 ao  staff   1234 Oct 27 10:00 Cargo.toml\n\
                  drwxr-xr-x  12 ao  staff    384 Oct 26 09:00 src\n\
                  -rw-r--r--   1 ao  staff  20480 Oct 25 18:30 README.md\n";
        let d = detect(ls, false).unwrap();
        assert_eq!((d.source, d.table.width()), (Source::Aligned, 9));
        assert!(!d.table.has_header(), "ls -l");
        // And a SHOUTING first line is a header whatever is under it.
        let kubectl = "NAME     READY   AGE\nweb-1    1/1     2d\n";
        assert!(detect(kubectl, false).unwrap().table.has_header());
    }

    #[test]
    fn source_names_are_stable_on_the_wire() {
        let names: Vec<&str> = [
            Source::Tsv,
            Source::Csv,
            Source::Semicolon,
            Source::Markdown,
            Source::Pipe,
            Source::Aligned,
            Source::Html,
            Source::Json,
            Source::Image,
        ]
        .iter()
        .map(|s| s.as_str())
        .collect();
        assert_eq!(names, ["tsv", "csv", "semicolon", "markdown", "pipe", "aligned", "html", "json", "image"]);
    }
}
