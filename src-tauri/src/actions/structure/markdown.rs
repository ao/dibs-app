//! Tables drawn with pipes: GitHub-flavoured Markdown, and the bordered tables terminals
//! print (psql, mysql, sqlite's box mode, anything drawn with `│` and `─`).
//!
//! One reader for all of them because they are one idea — a cell is what lies between
//! two `|` — and differ only in their decoration: GFM's delimiter row under the header,
//! psql's `----+----`, mysql's `+----+----+`, a box drawing's `├────┼────┤`. Decoration is
//! recognised and skipped; what is left must be rows of pipes.
//!
//! **Pipes alone are not enough.** `cat log | grep error` has a pipe, and three shell
//! pipelines in a row have the same number of them. So a pipe table must be GFM (a
//! header and a valid delimiter row), or carry a border line, or put a pipe at both ends
//! of every row. A shell pipeline does none of those.

use super::table::{first_row_is_header, looks_numeric, Table};
use super::width::{display_width, pad_end, pad_start};

/// Which kind of pipe table was found — detection scores them differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeKind {
    /// A GitHub-flavoured Markdown table: a header row and a delimiter row of `---`.
    Gfm,
    /// Rows of pipes with border lines: psql, mysql, a box drawing.
    Bordered,
    /// Every row starts and ends with a pipe, and nothing else decorates it.
    Framed,
}

/// What the reader found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeTable {
    pub table: Table,
    pub kind: PipeKind,
    /// The table is the whole of the text, rather than a block found inside it.
    pub whole: bool,
    /// Every row had the same number of cells before padding.
    pub consistent: bool,
}

/// The characters a border line is drawn with.
const BORDER: &[char] = &[
    '-', '=', '+', ':', '|', ' ', '─', '━', '═', '┼', '╋', '╪', '╫', '╬', '┌', '┐', '└', '┘',
    '├', '┤', '┬', '┴', '╔', '╗', '╚', '╝', '╠', '╣', '╦', '╩', '┏', '┓', '┗', '┛', '┣', '┫',
    '┳', '┻', '╭', '╮', '╯', '╰', '╞', '╡', '╤', '╧',
];

/// The vertical strokes a box drawing uses where Markdown uses `|`.
const VERTICAL: &[char] = &['│', '┃', '║'];

/// Read `text` as a pipe table: the whole text if it is one, else the largest GFM table
/// inside it (an answer with a sentence above its table).
pub fn parse(text: &str) -> Option<PipeTable> {
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.replace(VERTICAL, "|"))
        .collect();
    let first = lines.iter().position(|l| !l.trim().is_empty())?;
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let lines = &lines[first..=last];

    if let Some(found) = parse_block(lines) {
        return Some(PipeTable { whole: true, ..found });
    }

    // A GFM table inside other text: runs of lines that hold a pipe, each tried alone.
    let mut best: Option<PipeTable> = None;
    let mut start = 0;
    while start < lines.len() {
        if !lines[start].contains('|') {
            start += 1;
            continue;
        }
        let end = (start..lines.len())
            .find(|&i| !lines[i].contains('|'))
            .unwrap_or(lines.len());
        if let Some(found) = parse_block(&lines[start..end]).filter(|t| t.kind == PipeKind::Gfm) {
            let cells = found.table.height() * found.table.width();
            if best
                .as_ref()
                .is_none_or(|b| cells > b.table.height() * b.table.width())
            {
                best = Some(PipeTable { whole: false, ..found });
            }
        }
        start = end;
    }
    best
}

/// One block of lines, all of which must belong to the table.
fn parse_block(lines: &[String]) -> Option<PipeTable> {
    let mut content: Vec<Vec<String>> = Vec::new();
    // For each content row, whether a border line came directly after it.
    let mut border_after: Vec<bool> = Vec::new();
    let mut borders = 0usize;
    let mut framed = true;
    let mut footer = false;

    for line in lines {
        let trimmed = line.trim();
        if footer {
            // Nothing but more footer after a psql "(3 rows)".
            if !is_row_count(trimmed) {
                return None;
            }
            continue;
        }
        if trimmed.is_empty() {
            return None;
        }
        if is_border(trimmed) && !(content.len() == 1 && borders == 0 && is_gfm_delimiter(trimmed)) {
            borders += 1;
            if let Some(last) = border_after.last_mut() {
                *last = true;
            }
            continue;
        }
        if is_row_count(trimmed) && !content.is_empty() {
            footer = true;
            continue;
        }
        if !trimmed.contains('|') {
            return None;
        }
        framed &= trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() > 1;
        content.push(split_cells(trimmed));
        border_after.push(false);
    }

    if content.len() < 2 {
        return None;
    }

    // GFM: the second content row is a delimiter row as wide as the header, and there
    // is no other decoration.
    let header_width = content[0].len();
    if borders == 0
        && content[1].len() == header_width
        && content[1].iter().all(|cell| is_delimiter_cell(cell))
    {
        let mut rows = content;
        rows.remove(1);
        // GFM pads a short row and ignores the excess of a long one.
        let consistent = rows.iter().all(|row| row.len() == header_width);
        for row in rows.iter_mut().skip(1) {
            row.resize(header_width, String::new());
        }
        if rows.len() < 2 {
            return None;
        }
        return Table::new(rows, true).map(|table| PipeTable {
            table,
            kind: PipeKind::Gfm,
            whole: true,
            consistent,
        });
    }

    let consistent = content.iter().all(|row| row.len() == header_width);
    let kind = if borders > 0 {
        PipeKind::Bordered
    } else if framed {
        PipeKind::Framed
    } else {
        return None;
    };
    let header = border_after[0] || first_row_is_header(&content);
    Table::new(content, header).map(|table| PipeTable {
        table,
        kind,
        whole: true,
        consistent,
    })
}

/// A line drawn entirely with border characters, with at least three strokes in it.
fn is_border(line: &str) -> bool {
    line.chars().all(|c| BORDER.contains(&c))
        && line
            .chars()
            .filter(|c| matches!(c, '-' | '=' | '─' | '━' | '═'))
            .count()
            >= 3
}

/// `|---|:--:|` — a GFM delimiter row, which [`is_border`] would also accept.
fn is_gfm_delimiter(line: &str) -> bool {
    line.contains('|') || line.contains('-') && !line.contains('+')
}

/// One cell of a GFM delimiter row: `---`, `:--`, `--:`, `:-:`.
fn is_delimiter_cell(cell: &str) -> bool {
    let inner = cell.trim();
    let inner = inner.strip_prefix(':').unwrap_or(inner);
    let inner = inner.strip_suffix(':').unwrap_or(inner);
    !inner.is_empty() && inner.chars().all(|c| c == '-')
}

/// psql's footer: `(3 rows)`, `(1 row)`.
fn is_row_count(line: &str) -> bool {
    let Some(inner) = line.strip_prefix('(').and_then(|l| l.strip_suffix(')')) else {
        return false;
    };
    let mut parts = inner.split_whitespace();
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(n), Some("rows" | "row"), None) if n.chars().all(|c| c.is_ascii_digit())
    )
}

/// The cells of one row, read as GFM reads them: split on every pipe that is not escaped,
/// drop the empty pieces outside a leading and a trailing pipe, and trim. Inside a cell a
/// backslash before ASCII punctuation is that punctuation (`\|`, `\*`, `\_`, `\<`), an entity
/// is its character (`&lt;` is `<`), and an unescaped `<br>` is a line break.
pub fn split_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    let mut cells = Vec::new();
    let mut cell = String::new();
    // Whether the last thing read was a pipe that splits — a trailing one is decoration.
    let mut ended_on_pipe = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        ended_on_pipe = false;
        if c == '\\' && chars.get(i + 1).is_some_and(char::is_ascii_punctuation) {
            cell.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '|' {
            cells.push(std::mem::take(&mut cell));
            ended_on_pipe = true;
            i += 1;
            continue;
        }
        if c == '<' {
            if let Some(len) = br_at(&chars[i..]) {
                cell.push('\n');
                i += len;
                continue;
            }
        }
        if c == '&' {
            if let Some((decoded, len)) = entity_at(&chars[i..]) {
                cell.extend(decoded);
                i += len;
                continue;
            }
        }
        cell.push(c);
        i += 1;
    }
    cells.push(cell);
    if trimmed.starts_with('|') && cells.len() > 1 {
        cells.remove(0);
    }
    if ended_on_pipe && cells.len() > 1 {
        cells.pop();
    }
    cells.into_iter().map(|cell| cell.trim().to_owned()).collect()
}

/// The length of a `<br>`, `<br/>` or `<br />` at the start of `chars`, any case.
fn br_at(chars: &[char]) -> Option<usize> {
    let head: String = chars.iter().take(6).collect::<String>().to_ascii_lowercase();
    ["<br />", "<br/>", "<br>"]
        .iter()
        .find(|tag| head.starts_with(**tag))
        .map(|tag| tag.len())
}

/// An entity at the start of `chars` — `&amp;`, `&#60;` — decoded (`None` inside for a control
/// character, which is dropped), and its length.
fn entity_at(chars: &[char]) -> Option<(Option<char>, usize)> {
    let semi = chars.iter().take(33).position(|c| *c == ';')?;
    let name: String = chars[1..semi].iter().collect();
    super::html::decode_entity(&name).map(|c| (c, semi + 1))
}

/// Whether `rest` (what follows an `&`) would be read as an entity: `#?[A-Za-z0-9]+;`.
fn entity_follows(rest: &[char]) -> bool {
    let body = rest.strip_prefix(&['#']).unwrap_or(rest);
    let name = body.iter().take_while(|c| c.is_ascii_alphanumeric()).count();
    name > 0 && body.get(name) == Some(&';')
}

/// A column wider than this is not padded: lining up a 300-character cell would put
/// hundreds of spaces into every other row of that column.
const MAX_PADDED_WIDTH: usize = 60;

/// Write a table as GitHub-flavoured Markdown.
///
/// - `|` in a cell is escaped as `\|`, and a line break becomes `<br>` — the only two
///   ways to keep a cell's content inside its cell.
/// - Columns are padded to line up (by display width, so CJK and emoji align too), up
///   to [`MAX_PADDED_WIDTH`].
/// - A column of numbers is right-aligned, in the delimiter row as well as in the text.
/// - A table without a header gets an empty one, because GFM has no table without a
///   header row and inventing column names would put words in the user's table that
///   they never wrote.
pub fn write(table: &Table) -> String {
    let width = table.width();
    let escaped: Vec<Vec<String>> = table
        .rows()
        .iter()
        .map(|row| row.iter().map(|cell| escape(cell)).collect())
        .collect();
    let header: Vec<String> = if table.has_header() {
        escaped[0].clone()
    } else {
        vec![String::new(); width]
    };
    let body = if table.has_header() {
        &escaped[1..]
    } else {
        &escaped[..]
    };

    let numeric: Vec<bool> = (0..width)
        .map(|c| {
            let mut cells = body.iter().map(|row| row[c].as_str()).filter(|s| !s.is_empty());
            let first = cells.next();
            first.is_some_and(looks_numeric) && cells.all(looks_numeric)
        })
        .collect();
    let widths: Vec<usize> = (0..width)
        .map(|c| {
            let widest = std::iter::once(&header[c])
                .chain(body.iter().map(|row| &row[c]))
                .map(|cell| display_width(cell))
                .max()
                .unwrap_or(0);
            if widest > MAX_PADDED_WIDTH {
                0
            } else {
                widest.max(3)
            }
        })
        .collect();

    let mut out = String::new();
    push_row(&mut out, &header, &widths, &vec![false; width]);
    out.push('\n');
    out.push('|');
    for c in 0..width {
        let dashes = widths[c].max(3);
        out.push(' ');
        if numeric[c] {
            out.extend(std::iter::repeat_n('-', dashes - 1));
            out.push(':');
        } else {
            out.extend(std::iter::repeat_n('-', dashes));
        }
        out.push_str(" |");
    }
    for row in body {
        out.push('\n');
        push_row(&mut out, row, &widths, &numeric);
    }
    out
}

fn push_row(out: &mut String, row: &[String], widths: &[usize], right: &[bool]) {
    out.push('|');
    for (c, cell) in row.iter().enumerate() {
        out.push(' ');
        if right[c] {
            pad_start(out, cell, widths[c]);
        } else {
            pad_end(out, cell, widths[c]);
        }
        out.push_str(" |");
    }
}

/// A cell's text, made safe to sit between two pipes on one line — and to be read as text,
/// not as Markdown or HTML, by whatever renders it.
///
/// - `|` and a line break, which would end the cell: `\|` and `<br>`.
/// - `<`, which would start an HTML tag a renderer runs — Obsidian renders `<img onerror=…>`:
///   `&lt;`. And `&` where it would start an entity, so `&lt;` written in a cell stays the four
///   characters rather than becoming `<`: `\&`.
/// - `*`, `` ` ``, `[`, `]`, `~` and a backslash, which start emphasis, code, links and
///   strikethrough: backslash-escaped.
/// - `_` only at a word boundary, where it would start emphasis (`__init__`); inside a word it
///   cannot, and `snake_case` stays readable.
fn escape(cell: &str) -> String {
    let cell = cell.trim();
    let chars: Vec<char> = cell.chars().collect();
    let mut out = String::with_capacity(cell.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '\r' => {}
            '\n' => out.push_str("<br>"),
            '<' => out.push_str("&lt;"),
            '|' | '*' | '`' | '[' | ']' | '~' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '_' => {
                let inside = i > 0
                    && chars[i - 1].is_alphanumeric()
                    && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
                if !inside {
                    out.push('\\');
                }
                out.push('_');
            }
            '&' if entity_follows(&chars[i + 1..]) => out.push_str("\\&"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(table: &Table) -> Vec<Vec<&str>> {
        table
            .rows()
            .iter()
            .map(|row| row.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn a_gfm_table_reads_with_its_header_and_without_its_delimiter_row() {
        let found = parse("| Name | Age |\n|------|----:|\n| Ann  | 30  |\n| Bob  | 41  |").unwrap();
        assert_eq!(found.kind, PipeKind::Gfm);
        assert!(found.whole && found.consistent);
        assert!(found.table.has_header());
        assert_eq!(cells(&found.table), [["Name", "Age"], ["Ann", "30"], ["Bob", "41"]]);
    }

    #[test]
    fn gfm_without_outer_pipes_is_still_gfm() {
        let found = parse("a | b\n--- | :---:\n1 | 2").unwrap();
        assert_eq!(found.kind, PipeKind::Gfm);
        assert_eq!(cells(&found.table), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn an_escaped_pipe_and_a_br_are_cell_content() {
        let found = parse("| expr | note |\n|---|---|\n| `a \\| b` | one<br>two |").unwrap();
        assert_eq!(cells(&found.table)[1], ["`a | b`", "one\ntwo"]);
    }

    #[test]
    fn a_short_gfm_row_is_padded_and_a_long_one_is_cut_as_github_does() {
        let found = parse("| a | b |\n|---|---|\n| 1 |\n| 2 | 3 | 4 |").unwrap();
        assert!(!found.consistent);
        assert_eq!(cells(&found.table), [["a", "b"], ["1", ""], ["2", "3"]]);
    }

    #[test]
    fn psql_output_reads_with_its_header_and_without_its_footer() {
        let psql = " id | name  | email\n----+-------+-------------\n  1 | alice | a@example.com\n  2 | bob   | b@example.com\n(2 rows)\n";
        let found = parse(psql).unwrap();
        assert_eq!(found.kind, PipeKind::Bordered);
        assert!(found.table.has_header());
        assert_eq!(
            cells(&found.table),
            [["id", "name", "email"], ["1", "alice", "a@example.com"], ["2", "bob", "b@example.com"]]
        );
    }

    #[test]
    fn mysql_and_box_drawn_tables_read_the_same_way() {
        let mysql = "+----+-------+\n| id | name  |\n+----+-------+\n|  1 | alice |\n|  2 | bob   |\n+----+-------+";
        let found = parse(mysql).unwrap();
        assert_eq!(found.kind, PipeKind::Bordered);
        assert!(found.table.has_header());
        assert_eq!(cells(&found.table), [["id", "name"], ["1", "alice"], ["2", "bob"]]);

        let boxed = "┌────┬───────┐\n│ id │ name  │\n├────┼───────┤\n│ 1  │ 山田  │\n└────┴───────┘";
        let found = parse(boxed).unwrap();
        assert_eq!(cells(&found.table), [["id", "name"], ["1", "山田"]]);
    }

    #[test]
    fn shell_pipelines_are_not_a_table() {
        assert!(parse("cat app.log | grep ERROR\nps aux | grep node\nls -la | wc -l").is_none());
        assert!(parse("a | b").is_none(), "one line");
    }

    #[test]
    fn a_gfm_table_inside_an_answer_is_found_and_marked_as_part_of_the_text() {
        let answer = "Here are the totals:\n\n| Region | Total |\n|---|---|\n| EU | 4 |\n| US | 7 |\n\nLet me know if you need more.";
        let found = parse(answer).unwrap();
        assert!(!found.whole);
        assert_eq!(cells(&found.table), [["Region", "Total"], ["EU", "4"], ["US", "7"]]);
    }

    #[test]
    fn a_header_and_delimiter_with_no_body_is_not_a_table() {
        assert!(parse("| a | b |\n|---|---|").is_none());
    }

    #[test]
    fn the_writer_escapes_pipes_and_line_breaks_and_right_aligns_numbers() {
        let table = Table::new(
            vec![
                vec!["Expr".into(), "Count".into()],
                vec!["a|b".into(), "3".into()],
                vec!["two\nlines".into(), "1,204".into()],
            ],
            true,
        )
        .unwrap();
        assert_eq!(
            write(&table),
            "| Expr         | Count |\n\
             | ------------ | ----: |\n\
             | a\\|b         |     3 |\n\
             | two<br>lines | 1,204 |"
        );
    }

    #[test]
    fn the_writer_lines_up_cjk_and_emoji_by_display_width() {
        let table = Table::new(
            vec![
                vec!["名前".into(), "x".into()],
                vec!["🙂".into(), "y".into()],
                vec!["Ann".into(), "z".into()],
            ],
            true,
        )
        .unwrap();
        let text = write(&table);
        let widths: Vec<usize> = text.lines().map(display_width).collect();
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "{text}\n{widths:?}");
    }

    #[test]
    fn a_table_without_a_header_gets_an_empty_one_rather_than_invented_names() {
        let table = Table::new(vec![vec!["1".into(), "2".into()], vec!["3".into(), "4".into()]], false).unwrap();
        assert_eq!(write(&table), "|     |     |\n| --: | --: |\n|   1 |   2 |\n|   3 |   4 |");
    }

    fn one_column(cells: &[&str]) -> Table {
        let mut rows = vec![vec!["text".to_owned(), "n".to_owned()]];
        for (i, c) in cells.iter().enumerate() {
            rows.push(vec![(*c).to_owned(), i.to_string()]);
        }
        Table::new(rows, true).unwrap()
    }

    #[test]
    fn markup_in_a_cell_is_written_as_text_and_reads_back_as_the_same_text() {
        let tricky = [
            "<img src=x onerror=alert(1)>",
            "&lt;img onerror=x&gt;",
            "__init__",
            "a*b*c",
            "<br>",
            "[x](javascript:alert(1))",
            "~~gone~~",
            "back\\slash \\_ here",
            "`tick`",
            "AT&T &amp; co",
        ];
        let table = one_column(&tricky);
        let written = write(&table);
        assert!(!written.contains("<img"), "raw HTML in a cell renders as HTML:\n{written}");
        assert!(written.contains("\\&lt;img onerror"), "an entity in a cell must stay text:\n{written}");
        assert!(written.contains("\\_\\_init\\_\\_"), "dunder renders as bold:\n{written}");
        assert!(written.contains("a\\*b\\*c"), "{written}");
        let back = parse(&written).unwrap().table;
        assert_eq!(back.rows(), table.rows(), "\n{written}");
    }

    #[test]
    fn an_identifier_keeps_its_underscores_unescaped() {
        let written = write(&one_column(&["snake_case_name", "foo_bar"]));
        assert!(written.contains("snake_case_name") && written.contains("foo_bar"), "{written}");
    }

    #[test]
    fn what_the_writer_writes_the_reader_reads_back() {
        let table = Table::new(
            vec![
                vec!["a|b".into(), "名前".into(), "c".into()],
                vec!["x\ny".into(), "🙂".into(), "".into()],
                vec!["\\".into(), "1".into(), "2".into()],
            ],
            true,
        )
        .unwrap();
        let back = parse(&write(&table)).unwrap();
        assert_eq!(back.table, table);
    }
}
