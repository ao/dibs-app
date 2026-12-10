//! Tables out of HTML: the `public.html` flavour Excel, Numbers, Google Sheets and every
//! browser put beside the plain text when a table is copied, and HTML source copied as
//! text.
//!
//! ## Why a tokenizer and not a parser
//!
//! The job is narrow — find `<table>`, `<tr>`, `<td>`/`<th>` and the text between them —
//! and the input is hostile in the ordinary way clipboard content is: Excel's HTML is
//! full of conditional comments (`<![if !supportMisalignedColumns]>`) and `mso-` styles,
//! a web page copy carries scripts and styles, and anything can be truncated. A
//! single-pass scanner over the bytes handles all of that in linear time with no
//! recursion, no DOM and no allocation beyond the cells it keeps.
//!
//! It is also **safe by construction**: nothing here executes, fetches or resolves
//! anything. `<script>`, `<style>`, `<template>` and their kin are skipped *with their
//! contents*, so script source never becomes cell text; an `<img>` is not loaded; a URL
//! is not followed; entities decode to characters and nothing else. The output is a grid
//! of plain strings, the same as from a CSV.
//!
//! html5ever (already in the build through Tauri) was the alternative. It is the right
//! tool for rendering a page and the wrong one here: it builds a tree of the whole
//! document to answer a question about one table, and its tree-construction rules move
//! misplaced table content *out* of the table (foster parenting), which is correct for a
//! browser and loses cells for this.

use super::table::{first_row_is_header, Table, MAX_CELLS, MAX_COLUMNS};

/// HTML larger than this is not parsed. A spreadsheet range of 10,000 cells is about
/// 1 MiB of Excel HTML; past this the plain-text flavour, which the clip always has,
/// carries the same table for a fraction of the work.
pub const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;

/// The most a `colspan` or `rowspan` may repeat a cell. A real merged header spans a few
/// columns; `colspan=100000` is an attack on the allocator.
const MAX_SPAN: usize = 64;

/// How deep tables may nest before inner ones are read as text of the cell they sit in.
const MAX_DEPTH: usize = 16;

/// Elements whose contents are not text — skipped, contents and all.
const SKIPPED: &[&str] = &[
    "script", "style", "template", "title", "textarea", "noscript", "caption", "svg", "math",
    "object", "iframe", "select",
];

/// The largest **data** table in `html`, and how sure the reader is that it is one.
///
/// A web page is full of tables that are not data: Gmail lays out an email with them, Hacker
/// News its story list, and template source holds `<td>{user.name}</td>`. So a table counts
/// only when its rows agree on their width (colspans included), it holds no other table, it
/// is not `role="presentation"`, most of its cells are filled, its cells are values rather
/// than paragraphs, and few of them are template expressions. Clean ones score 0.95, sparser
/// ones 0.8; anything else is not offered at all — the plain text the clip also has may
/// still be.
pub fn best_table(html: &str) -> Option<(Table, f32)> {
    if html.len() > MAX_HTML_BYTES {
        return None;
    }
    let mut scanner = Scanner::new(html.len());
    scanner.run(html);
    let (rows, th, score) = scanner.best?;
    let header = th || first_row_is_header(&rows);
    Table::new(rows, header).map(|table| (table, score))
}

/// [`best_table`] without its score.
pub fn largest_table(html: &str) -> Option<Table> {
    best_table(html).map(|(table, _)| table)
}

/// How a finished table scores as data, or `None` when it is layout.
fn data_score(rows: &[Vec<String>], nested: bool, presentation: bool) -> Option<f32> {
    if nested || presentation {
        return None;
    }
    // Rows agree on their width: all of them under ten rows, nine in ten past that.
    let mut widths: Vec<(usize, usize)> = Vec::new();
    for row in rows {
        match widths.iter_mut().find(|(w, _)| *w == row.len()) {
            Some((_, n)) => *n += 1,
            None => widths.push((row.len(), 1)),
        }
    }
    let agreeing = widths.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let needed = if rows.len() < 10 { rows.len() } else { rows.len() * 9 / 10 };
    if agreeing < needed {
        return None;
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let filled: Vec<&str> = rows.iter().flatten().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    if filled.is_empty() {
        return None;
    }
    let density = filled.len() as f32 / (rows.len() * width) as f32;
    let average = filled.iter().map(|c| c.chars().count()).sum::<usize>() / filled.len();
    let templates = filled.iter().filter(|c| is_template(c)).count();
    if density < 0.6 || average > 120 || templates * 5 > filled.len() {
        return None;
    }
    Some(if density >= 0.75 { 0.95 } else { 0.8 })
}

/// A cell that is a template expression rather than a value: `{user.name}`, `{{ name }}`,
/// `<%= x %>`, `${x}`.
fn is_template(cell: &str) -> bool {
    (cell.starts_with('{') && cell.ends_with('}'))
        || cell.contains("{{")
        || cell.contains("<%")
        || cell.contains("${")
}

/// Whether `text` holds a `<table` tag at all — the cheap gate before a parse.
pub fn mentions_table(text: &str) -> bool {
    text.as_bytes()
        .windows(6)
        .any(|w| w[0] == b'<' && w[1..].eq_ignore_ascii_case(b"table"))
}

/// The most text one cell keeps. A cell is a value; past this it is a page in a cell.
const MAX_CELL_BYTES: usize = 64 * 1024;

/// A table under construction.
#[derive(Default)]
struct Building {
    rows: Vec<Vec<String>>,
    row: Option<Vec<String>>,
    cell: Option<String>,
    /// The open cell's `colspan` and `rowspan`.
    span: (usize, usize),
    /// Every cell of the first row so far was a `<th>`, or the row was in `<thead>`.
    first_row_header: Option<bool>,
    row_is_header: bool,
    in_thead: bool,
    /// Per column, how many more rows a `rowspan` above still covers.
    pending: Vec<usize>,
    /// Cells materialised, fills included — bounded by `MAX_CELLS`.
    cells: usize,
    /// A row grew past `MAX_COLUMNS`, or the cells past `MAX_CELLS`: this is not a table
    /// anyone copied, and nothing more of it is kept.
    abandoned: bool,
    /// Another table finished inside one of this one's cells: this is layout.
    nested: bool,
    /// `role="presentation"`: the author's own word that this is layout.
    presentation: bool,
    /// What this table materialised — every `String` pushed into a row, fills included, and
    /// every byte of text appended to a cell. What the bounds below are measured by.
    made_cells: usize,
    made_bytes: usize,
}

impl Building {
    /// Push one cell, or abandon the table when that would pass a bound.
    fn push(&mut self, cell: String) {
        if self.abandoned {
            return;
        }
        let Some(row) = self.row.as_mut() else {
            return;
        };
        if row.len() >= MAX_COLUMNS || self.cells >= MAX_CELLS {
            self.abandoned = true;
            self.row = None;
            self.rows = Vec::new();
            self.pending = Vec::new();
            return;
        }
        row.push(cell);
        self.cells += 1;
        self.made_cells += 1;
    }

    /// The columns a rowspan above still covers, from where this row has got to.
    fn fill_pending(&mut self) {
        loop {
            let at = match self.row.as_ref() {
                Some(row) if row.len() < self.pending.len() && self.pending[row.len()] > 0 => row.len(),
                _ => return,
            };
            self.pending[at] -= 1;
            self.push(String::new());
            if self.abandoned {
                return;
            }
        }
    }

    fn open_row(&mut self) {
        self.close_row();
        if !self.abandoned {
            self.row = Some(Vec::new());
            self.row_is_header = self.in_thead;
        }
    }

    fn close_row(&mut self) {
        self.close_cell();
        if self.row.is_none() {
            return;
        }
        self.fill_pending();
        let Some(row) = self.row.take() else {
            return;
        };
        if row.is_empty() {
            return;
        }
        if self.rows.is_empty() {
            self.first_row_header = Some(self.row_is_header);
        }
        self.rows.push(row);
    }

    fn open_cell(&mut self, th: bool, colspan: usize, rowspan: usize) {
        self.close_cell();
        if self.abandoned {
            return;
        }
        if self.row.is_none() {
            self.open_row();
        }
        self.fill_pending();
        let Some(row) = self.row.as_ref() else {
            return;
        };
        if !th && !self.in_thead {
            self.row_is_header = false;
        } else if row.is_empty() {
            self.row_is_header = true;
        }
        self.cell = Some(String::new());
        self.span = (colspan, rowspan);
    }

    fn close_cell(&mut self) {
        let Some(text) = self.cell.take() else {
            return;
        };
        if self.row.is_none() {
            return;
        }
        let (colspan, rowspan) = self.span;
        let start = self.row.as_ref().map_or(0, Vec::len);
        self.push(tidy(&text));
        for _ in 1..colspan {
            self.push(String::new());
        }
        if rowspan > 1 && !self.abandoned {
            let to = (start + colspan).min(MAX_COLUMNS);
            if self.pending.len() < to {
                self.pending.resize(to, 0);
            }
            for slot in &mut self.pending[start.min(to)..to] {
                *slot = rowspan - 1;
            }
        }
    }

    /// Append to the open cell, within the cell's own bound and the scan's text budget.
    fn push_text(&mut self, text: &str, budget: &mut usize) {
        let Some(cell) = self.cell.as_mut() else {
            return;
        };
        let room = MAX_CELL_BYTES.saturating_sub(cell.len()).min(*budget);
        let mut take = text.len().min(room);
        while !text.is_char_boundary(take) {
            take -= 1;
        }
        cell.push_str(&text[..take]);
        *budget -= take;
        self.made_bytes += take;
    }

    fn break_line(&mut self) {
        if let Some(cell) = self.cell.as_mut() {
            if !cell.is_empty() && !cell.ends_with('\n') && cell.len() < MAX_CELL_BYTES {
                cell.push('\n');
            }
        }
    }

    /// The table's text, flattened, for the cell of a table it is nested in — no longer
    /// than `limit` bytes.
    fn flattened(&self, limit: usize) -> String {
        let mut out = String::new();
        for row in &self.rows {
            for cell in row.iter().filter(|c| !c.is_empty()) {
                if out.len() + cell.len() + 1 > limit {
                    return out;
                }
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(cell);
            }
        }
        out
    }
}

struct Scanner {
    stack: Vec<Building>,
    /// `<table>`s opened past `MAX_DEPTH`, whose structure is ignored until they close —
    /// their text still reads into the cell they sit in.
    ignored: usize,
    /// Bytes of text the scan may still append to cells. Twice the input: every byte of
    /// text can be read once into its own cell and once more into a parent's flattened
    /// copy, and no more.
    budget: usize,
    /// The largest finished data table so far, with whether its first row was a header row
    /// and its score. One, not a list: a page of ten thousand small tables keeps one.
    best: Option<(Vec<Vec<String>>, bool, f32)>,
    stats: Stats,
}

/// What one scan cost, for the tests that hold its bounds. Counted in every build — it is a
/// few additions — and read only by tests.
#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Stats {
    /// Strings pushed into rows, fills included.
    pub cells: usize,
    /// Bytes of text appended to cells, flattened nested tables included.
    pub text_bytes: usize,
    /// The deepest the table stack went.
    pub depth: usize,
    /// Tables kept for the choice of the largest.
    pub tables_kept: usize,
}

/// Scan `html` and report what it cost.
#[cfg(test)]
pub(crate) fn scan_stats(html: &str) -> Stats {
    let mut scanner = Scanner::new(html.len());
    scanner.run(html);
    Stats {
        tables_kept: usize::from(scanner.best.is_some()),
        ..scanner.stats
    }
}

impl Scanner {
    fn new(input: usize) -> Scanner {
        Scanner {
            stack: Vec::new(),
            ignored: 0,
            budget: input.saturating_mul(2),
            best: None,
            stats: Stats::default(),
        }
    }

    fn run(&mut self, html: &str) {
        let bytes = html.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let Some(lt) = memchr(b'<', &bytes[at..]).map(|i| at + i) else {
                self.text(&html[at..]);
                break;
            };
            if lt > at {
                self.text(&html[at..lt]);
            }
            at = self.tag(html, lt);
        }
        while let Some(table) = self.stack.pop() {
            self.finish(table);
        }
    }

    fn text(&mut self, raw: &str) {
        if self.budget == 0 {
            return;
        }
        let Scanner { stack, budget, .. } = self;
        if let Some(table) = stack.last_mut() {
            if table.cell.is_some() {
                table.push_text(&collapse(&decode_entities(raw)), budget);
            }
        }
    }

    /// Handle the markup starting at `lt` (a `<`), returning where scanning resumes.
    fn tag(&mut self, html: &str, lt: usize) -> usize {
        let bytes = html.as_bytes();
        let rest = &bytes[lt..];
        if rest.starts_with(b"<!--") {
            return find(bytes, lt + 4, b"-->").map_or(bytes.len(), |i| i + 3);
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            return memchr(b'>', &bytes[lt..]).map_or(bytes.len(), |i| lt + i + 1);
        }
        let closing = rest.get(1) == Some(&b'/');
        let name_start = lt + 1 + usize::from(closing);
        let name_end = bytes[name_start..]
            .iter()
            .position(|b| !b.is_ascii_alphanumeric())
            .map_or(bytes.len(), |i| name_start + i);
        if name_end == name_start {
            // `<` that opens nothing: `a < b`, `<3`. Text.
            self.text("<");
            return lt + 1;
        }
        let end = tag_end(bytes, name_end);
        let name = html[name_start..name_end].to_ascii_lowercase();
        // Up to the `>`, or to the end of the input when the tag never closes — which can
        // be mid-character, so only the `>` (ASCII, a boundary) is ever cut off.
        let attrs_end = if bytes.get(end.wrapping_sub(1)) == Some(&b'>') && end > name_end {
            end - 1
        } else {
            end
        };
        let attrs = &html[name_end..attrs_end];

        if !closing && SKIPPED.contains(&name.as_str()) {
            let close = format!("</{name}");
            return find_ignore_case(bytes, end, close.as_bytes())
                .map_or(bytes.len(), |i| tag_end(bytes, i + close.len()));
        }

        // Past the depth bound, an inner table's structure is ignored and its text reads
        // into the cell it sits in, as a line of its own.
        if self.ignored > 0 || (name == "table" && !closing && self.stack.len() >= MAX_DEPTH) {
            match (name.as_str(), closing) {
                ("table", false) => self.ignored += 1,
                ("table", true) => self.ignored -= 1,
                ("tr" | "td" | "th" | "br" | "p" | "div", _) if !self.stack.is_empty() => self.top().break_line(),
                _ => {}
            }
            return end;
        }

        let stack = &mut self.stack;
        match (name.as_str(), closing) {
            ("table", false) => {
                stack.push(Building {
                    presentation: attrs.to_ascii_lowercase().contains("presentation"),
                    ..Building::default()
                });
                self.stats.depth = self.stats.depth.max(stack.len());
            }
            ("table", true) => {
                if let Some(table) = stack.pop() {
                    self.finish(table);
                }
            }
            (_, _) if stack.is_empty() => {}
            ("tr", false) => stack.last_mut().expect("non-empty").open_row(),
            ("tr", true) => stack.last_mut().expect("non-empty").close_row(),
            ("td" | "th", false) => {
                let colspan = attr_number(attrs, "colspan").unwrap_or(1).clamp(1, MAX_SPAN);
                let rowspan = attr_number(attrs, "rowspan").unwrap_or(1).clamp(1, MAX_SPAN);
                stack.last_mut().expect("non-empty").open_cell(name == "th", colspan, rowspan);
            }
            ("td" | "th", true) => stack.last_mut().expect("non-empty").close_cell(),
            ("thead", false) => stack.last_mut().expect("non-empty").in_thead = true,
            ("thead", true) | ("tbody" | "tfoot", false) => {
                let top = stack.last_mut().expect("non-empty");
                top.close_row();
                top.in_thead = false;
            }
            ("br", _) => stack.last_mut().expect("non-empty").break_line(),
            ("p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6", _) => {
                stack.last_mut().expect("non-empty").break_line()
            }
            _ => {}
        }
        end
    }

    fn top(&mut self) -> &mut Building {
        self.stack.last_mut().expect("checked non-empty by the caller")
    }

    fn finish(&mut self, mut table: Building) {
        table.close_row();
        self.stats.cells += table.made_cells;
        self.stats.text_bytes += table.made_bytes;
        if table.abandoned {
            return;
        }
        let header = table.first_row_header.unwrap_or(false);
        let Scanner { stack, budget, .. } = self;
        if let Some(parent) = stack.last_mut() {
            parent.nested = true;
            if parent.cell.is_some() && *budget > 0 {
                let flattened = table.flattened((*budget).min(MAX_CELL_BYTES));
                if !flattened.is_empty() {
                    parent.break_line();
                    parent.push_text(&flattened, budget);
                }
            }
        }
        // Rows with nothing in them at the end are layout, not data: Excel closes its
        // fragment with a hidden zero-height row of empty cells.
        let mut rows = table.rows;
        while rows.last().is_some_and(|row| row.iter().all(String::is_empty)) {
            rows.pop();
        }
        // Fewer than two rows is never the answer, and layout is not data; neither is kept.
        if rows.len() < 2 {
            return;
        }
        let Some(score) = data_score(&rows, table.nested, table.presentation) else {
            return;
        };
        let size = |rows: &[Vec<String>]| rows.len() * rows.iter().map(Vec::len).max().unwrap_or(0);
        if self.best.as_ref().is_none_or(|(best, ..)| size(&rows) > size(best)) {
            self.best = Some((rows, header, score));
        }
    }
}

/// Where the tag whose name ends at `from` closes: after the first `>` that is not inside a
/// quoted attribute value.
///
/// A quote opens a value only straight after `=` (spaces allowed), as HTML has it; anywhere
/// else it is a character. `<td title=it's>` used to open a "quote" at the apostrophe and read
/// the rest of the document as one attribute.
fn tag_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'>' => return i + 1,
            b'=' => {
                i += 1;
                while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                    i += 1;
                }
                match bytes.get(i) {
                    Some(&quote @ (b'"' | b'\'')) => match memchr(quote, &bytes[i + 1..]) {
                        Some(at) => i += at + 2,
                        None => return bytes.len(),
                    },
                    _ => {
                        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                            i += 1;
                        }
                    }
                }
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn memchr(needle: u8, haystack: &[u8]) -> Option<usize> {
    haystack.iter().position(|&b| b == needle)
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
}

fn find_ignore_case(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|i| from + i)
}

/// A numeric attribute — `colspan="2"`, `colspan=2`, `COLSPAN = '2'`.
fn attr_number(attrs: &str, name: &str) -> Option<usize> {
    let lower = attrs.to_ascii_lowercase();
    let mut search = 0;
    while let Some(found) = lower[search..].find(name) {
        let at = search + found;
        search = at + name.len();
        // A whole attribute name, not the tail of `data-colspan`.
        let before = lower[..at].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        let rest = lower[search..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start().trim_start_matches(['"', '\'']);
        let digits: String = rest.chars().take_while(char::is_ascii_digit).take(6).collect();
        return digits.parse().ok();
    }
    None
}

/// HTML whitespace collapsed to single spaces, as a browser renders text.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_ascii_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// A finished cell: non-breaking spaces as spaces, each line trimmed, and the whole
/// trimmed — so `&nbsp;` padding Excel adds to an empty cell leaves it empty.
fn tidy(cell: &str) -> String {
    let cell = cell.replace('\u{a0}', " ");
    cell.split('\n')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Named entities worth knowing in a table. Anything else is left as written — an
/// unknown `&name;` is more honest as itself than as a guess.
const ENTITIES: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{a0}'),
    ("copy", '©'), ("reg", '®'), ("trade", '™'), ("hellip", '…'), ("mdash", '—'),
    ("ndash", '–'), ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'),
    ("euro", '€'), ("pound", '£'), ("yen", '¥'), ("cent", '¢'), ("deg", '°'), ("times", '×'),
    ("divide", '÷'), ("plusmn", '±'), ("middot", '·'), ("bull", '•'), ("laquo", '«'),
    ("raquo", '»'), ("frac12", '½'), ("frac14", '¼'), ("frac34", '¾'), ("sect", '§'),
    ("para", '¶'), ("micro", 'µ'), ("minus", '−'), ("le", '≤'), ("ge", '≥'), ("ne", '≠'),
    ("thinsp", '\u{2009}'), ("ensp", '\u{2002}'), ("emsp", '\u{2003}'), ("zwnj", '\u{200c}'),
    ("zwj", '\u{200d}'), ("shy", '\u{ad}'),
];

/// One entity, from what lies between `&` and `;` — `amp`, `#233`, `#x1F642`: `None` when it
/// is not an entity (and stays as written), `Some(None)` when it is a control character, which
/// is dropped, and `Some(Some(c))` otherwise.
///
/// Dropped, the C0 and C1 controls but a tab and a line feed: `&#27;` is the escape that
/// starts a terminal sequence, and a cell is pasted somewhere — a cell can hold a tab or a
/// line break as text, and nothing else in those ranges.
pub fn decode_entity(name: &str) -> Option<Option<char>> {
    let c = if let Some(num) = name.strip_prefix('#') {
        let value = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => num.parse::<u32>().ok(),
        }?;
        // A code point that is not a character — a surrogate, past U+10FFFF, or NUL —
        // decodes to U+FFFD, as the HTML standard has it.
        char::from_u32(value).filter(|c| *c != '\0').unwrap_or('\u{fffd}')
    } else {
        ENTITIES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)?
    };
    Some((!c.is_control() || c == '\t' || c == '\n').then_some(c))
}

/// `&amp;`, `&#233;`, `&#x1F642;` and the named entities above, decoded.
pub fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp + 1..];
        let semi = tail.char_indices().take(32).find(|(_, c)| *c == ';').map(|(i, _)| i);
        match semi.and_then(|semi| decode_entity(&tail[..semi]).map(|c| (c, semi))) {
            Some((c, semi)) => {
                out.extend(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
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
    fn a_plain_table_reads_with_th_as_its_header() {
        let html = "<table><tr><th>Name</th><th>Age</th></tr><tr><td>Ann</td><td>30</td></tr></table>";
        let table = largest_table(html).unwrap();
        assert!(table.has_header());
        assert_eq!(cells(&table), [["Name", "Age"], ["Ann", "30"]]);
    }

    #[test]
    fn excel_html_with_conditional_comments_styles_and_nbsp_reads_cleanly() {
        // The shape of what Excel for Mac puts on the pasteboard, trimmed.
        let html = r##"<html xmlns:o="urn:schemas-microsoft-com:office:office">
<head><meta charset=utf-8><style>
<!--table {mso-displayed-decimal-separator:"\.";}
td {mso-number-format:General;}
-->
</style></head><body link="#0563C1">
<table border=0 cellpadding=0 cellspacing=0 width=200 style='border-collapse:collapse'>
<!--StartFragment-->
 <col width=100 span=2>
 <tr height=20>
  <td height=20 class=xl65 width=100>Region</td>
  <td class=xl65 width=100>Sales</td>
 </tr>
 <tr height=20>
  <td height=20>North&nbsp;&amp;&nbsp;East</td>
  <td align=right x:num>1204.5</td>
 </tr>
 <tr height=20>
  <td height=20>South</td>
  <td>&nbsp;</td>
 </tr>
 <![if supportMisalignedColumns]>
 <tr height=0 style='display:none'><td width=100 style='width:75pt'></td></tr>
 <![endif]>
<!--EndFragment-->
</table></body></html>"##;
        let table = largest_table(html).unwrap();
        assert_eq!(
            cells(&table),
            [["Region", "Sales"], ["North & East", "1204.5"], ["South", ""]],
            "and the hidden empty row Excel ends with is not a row"
        );
    }

    #[test]
    fn google_sheets_html_with_a_line_break_in_a_cell_keeps_it() {
        let html = "<google-sheets-html-origin><style type=\"text/css\"><!--td {border: 1px solid #cccccc;}--></style><table xmlns=\"http://www.w3.org/1999/xhtml\" cellspacing=\"0\" cellpadding=\"0\" dir=\"ltr\" border=\"1\"><colgroup><col width=\"100\"/><col width=\"100\"/></colgroup><tbody><tr style=\"height:21px;\"><td style=\"overflow:hidden;\">Item</td><td>Notes</td></tr><tr><td>Widget</td><td>first<br/>second</td></tr></tbody></table>";
        let table = largest_table(html).unwrap();
        assert_eq!(cells(&table), [["Item", "Notes"], ["Widget", "first\nsecond"]]);
    }

    #[test]
    fn scripts_and_styles_never_become_cell_text() {
        let html = "<table><tr><td>a<script>document.write('<td>evil</td>')</script></td><td>b<style>td{}</style></td></tr><tr><td>1</td><td>2</td></tr></table>";
        let table = largest_table(html).unwrap();
        assert_eq!(cells(&table), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn colspan_and_rowspan_keep_the_grid_rectangular() {
        let html = "<table><tr><th colspan=2>Name</th><th>Age</th></tr>\
                    <tr><td rowspan=\"2\">Ann</td><td>Lee</td><td>30</td></tr>\
                    <tr><td>Kim</td><td>31</td></tr></table>";
        let table = largest_table(html).unwrap();
        assert_eq!(cells(&table), [["Name", "", "Age"], ["Ann", "Lee", "30"], ["", "Kim", "31"]]);
    }

    #[test]
    fn omitted_end_tags_are_tolerated_as_html_allows() {
        let html = "<table><tr><td>a<td>b<tr><td>1<td>2</table>";
        assert_eq!(cells(&largest_table(html).unwrap()), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn the_largest_data_table_wins_and_one_holding_another_table_is_layout() {
        let html = "<table><tr><td>x</td><td>y</td></tr><tr><td>1</td><td>2</td></tr></table>\
                    <table><tr><td>a</td><td>b</td><td>c</td></tr><tr><td>1</td><td><table><tr><td>in</td><td>ner</td></tr></table></td><td>3</td></tr><tr><td>4</td><td>5</td><td>6</td></tr></table>";
        let table = largest_table(html).unwrap();
        assert_eq!(cells(&table), [["x", "y"], ["1", "2"]]);
        let three = "<table><tr><td>a</td><td>b</td><td>c</td></tr><tr><td>1</td><td>2</td><td>3</td></tr></table>";
        assert_eq!(largest_table(&format!("{html}{three}")).unwrap().width(), 3, "the largest of the data tables");
    }

    #[test]
    fn template_source_and_rows_of_different_widths_are_not_data() {
        let jsx = "<table><tr><td>{user.name}</td><td>{user.age}</td></tr><tr><td>{user.city}</td><td>{user.zip}</td></tr></table>";
        assert_eq!(largest_table(jsx), None);
        let banner = "<table><tr><td colspan=\"3\">Header banner</td></tr><tr><td>Nav</td><td>Main</td></tr></table>";
        assert_eq!(largest_table(banner), None);
        let clean = "<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>";
        assert_eq!(best_table(clean).map(|(_, score)| score), Some(0.95));
    }

    #[test]
    fn entities_decode_and_unknown_ones_stay_as_written() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &#233; &#x1F642; &bogus; & x"), "a & b <c> é 🙂 &bogus; & x");
        assert_eq!(decode_entities("&#0; &#xD800; &#x110000;"), "\u{fffd} \u{fffd} \u{fffd}");
    }

    #[test]
    fn no_table_one_row_or_a_truncated_document_is_handled_without_panicking() {
        assert!(largest_table("<p>no table here</p>").is_none());
        assert!(largest_table("<table><tr><td>a</td><td>b</td></tr></table>").is_none());
        assert!(largest_table("<table><tr><td>a</td><td>b</td></tr><tr><td>1</td><td>2").is_some());
        for broken in ["<", "<table", "<td colspan=\"", "<!--", "<script>", "<table><tr><td>&#", "<a href='>"] {
            let _ = largest_table(broken);
        }
    }

    #[test]
    fn control_characters_decoded_from_entities_are_dropped() {
        // `&#1;` and friends would put invisible bytes into a cell and then into a paste.
        assert_eq!(decode_entities("a&#1;b&#x1B;c&#127;d&#x85;e"), "abcde");
        // A tab and a line break are text a cell can hold.
        assert_eq!(decode_entities("a&#9;b&#10;c"), "a\tb\nc");
    }

    #[test]
    fn an_apostrophe_in_an_unquoted_attribute_value_does_not_swallow_the_table() {
        let html = "<table><tr><td title=it's>Ann</td><td>30</td></tr><tr><td class=x>Bob</td><td>41</td></tr></table>";
        assert_eq!(cells(&largest_table(html).unwrap()), [["Ann", "30"], ["Bob", "41"]]);
        // Quotes still group a quoted value that holds a `>`.
        let html = "<table><tr><td title=\"a > b\">Ann</td><td>30</td></tr><tr><td>Bob</td><td>41</td></tr></table>";
        assert_eq!(cells(&largest_table(html).unwrap()), [["Ann", "30"], ["Bob", "41"]]);
    }

    #[test]
    fn attribute_numbers_read_in_every_spelling_and_not_from_lookalikes() {
        assert_eq!(attr_number(" colspan=\"3\"", "colspan"), Some(3));
        assert_eq!(attr_number(" COLSPAN = '2' class=x", "colspan"), Some(2));
        assert_eq!(attr_number(" data-colspan=9 colspan=4", "colspan"), Some(4));
        assert_eq!(attr_number(" class=x", "colspan"), None);
    }

    #[test]
    fn a_huge_span_is_capped() {
        let html = "<table><tr><td colspan=100000>a</td><td>b</td></tr><tr><td colspan=100000>1</td><td>2</td></tr></table>";
        // Each row is the capped span plus one cell, and nothing more is made.
        assert_eq!(scan_stats(html).cells, 2 * (MAX_SPAN + 1));
        // And a table that is almost all span is not data.
        assert_eq!(largest_table(html), None);
    }

    #[test]
    fn nesting_is_capped_and_flattened_text_stays_linear_in_the_input() {
        // Every level used to copy all of its children's text into its own cell, and keep
        // every table: about 4·N² bytes for N levels.
        let bomb = "<table><td>a<td>b".repeat(2_000);
        let stats = scan_stats(&bomb);
        assert!(stats.depth <= MAX_DEPTH, "nested {} deep", stats.depth);
        assert!(
            stats.text_bytes <= 4 * bomb.len(),
            "{} bytes of cell text for {} of input",
            stats.text_bytes,
            bomb.len()
        );
        assert!(stats.tables_kept <= 1, "{} tables kept", stats.tables_kept);
    }

    #[test]
    fn a_rowspan_colspan_bomb_stops_at_the_column_bound_and_counts_its_fill_cells() {
        let mut bomb = String::from("<table><tr>");
        bomb.push_str(&"<td rowspan=64 colspan=64>x</td>".repeat(100));
        bomb.push_str("</tr>");
        bomb.push_str(&"<tr><td>y</td></tr>".repeat(63));
        bomb.push_str("</table>");
        let stats = scan_stats(&bomb);
        assert!(stats.cells <= 64 * crate::actions::structure::table::MAX_COLUMNS, "{} cells made", stats.cells);
        assert!(largest_table(&bomb).is_none(), "wider than any table can be");
    }

    #[test]
    fn megabyte_bombs_parse_in_bounded_time_cells_and_text() {
        let nested = "<table><td>a<td>b".repeat(1024 * 1024 / 17);
        let mut spans = String::from("<table><tr>");
        spans.push_str(&"<td rowspan=64 colspan=64>x".repeat(30_000));
        spans.push_str(&"<tr><td>y".repeat(63));
        let siblings = "<table><tr><td>a<td>b<tr><td>c<td>d</table>".repeat(25_000);
        for (name, bomb) in [("nested", &nested), ("spans", &spans), ("siblings", &siblings)] {
            let started = std::time::Instant::now();
            let _ = largest_table(bomb);
            let elapsed = started.elapsed();
            assert!(elapsed < std::time::Duration::from_secs(5), "{name}: {elapsed:?}");
            let stats = scan_stats(bomb);
            assert!(stats.text_bytes <= 2 * bomb.len(), "{name}: {} bytes of text", stats.text_bytes);
            assert!(stats.cells <= MAX_CELLS, "{name}: {} cells", stats.cells);
            assert!(stats.tables_kept <= 1, "{name}: {} tables kept", stats.tables_kept);
        }
    }

    #[test]
    fn a_table_nested_past_the_bound_still_reads_as_text_of_its_cell() {
        let mut html = String::new();
        for _ in 0..MAX_DEPTH {
            html.push_str("<table><tr><td>");
        }
        html.push_str("<table><tr><td>deep</td><td>er</td></tr></table>");
        for _ in 0..MAX_DEPTH {
            html.push_str("</td><td>side</td></tr><tr><td>1</td><td>2</td></tr></table>");
        }
        let table = largest_table(&html).unwrap();
        assert!(table.rows()[0][0].contains("deep"), "{:?}", table.rows()[0]);
    }

    /// The shape of Hacker News's front page: a layout table holding the story list, whose rows
    /// alternate a title row and a subtext row with empty cells under a colspan.
    const HACKER_NEWS: &str = r#"<table id="hnmain" border="0" cellpadding="0" cellspacing="0" width="85%"><tr><td><table border="0" cellpadding="0" cellspacing="0" class="itemlist">
<tr class="athing"><td align="right" class="title"><span class="rank">1.</span></td><td class="votelinks"><a id="up_1"><div class="votearrow" title="upvote"></div></a></td><td class="title"><a href="https://example.com">Show HN: A thing I made</a> (example.com)</td></tr>
<tr><td colspan="2"></td><td class="subtext">120 points by pg 2 hours ago | hide | 45 comments</td></tr>
<tr class="spacer" style="height:5px"></tr>
<tr class="athing"><td align="right" class="title"><span class="rank">2.</span></td><td class="votelinks"><a id="up_2"><div class="votearrow" title="upvote"></div></a></td><td class="title"><a href="https://example.org">Ask HN: How do you name things?</a></td></tr>
<tr><td colspan="2"></td><td class="subtext">88 points by dang 3 hours ago | hide | 102 comments</td></tr>
<tr class="spacer" style="height:5px"></tr>
<tr class="athing"><td align="right" class="title"><span class="rank">3.</span></td><td class="votelinks"><a id="up_3"><div class="votearrow" title="upvote"></div></a></td><td class="title"><a href="https://example.net">A long read about tables</a></td></tr>
<tr><td colspan="2"></td><td class="subtext">54 points by tptacek 5 hours ago | hide | 31 comments</td></tr>
</table></td></tr></table>"#;

    /// The shape of a marketing email in Gmail: a presentation table around a two-column
    /// layout of a logo, a link and paragraphs.
    const EMAIL: &str = r##"<table role="presentation" width="100%" cellpadding="0" cellspacing="0"><tr><td align="center"><table width="600" cellpadding="0" cellspacing="0">
<tr><td><img src="logo.png" alt="Shop"></td><td align="right"><a href="#">View in your browser</a></td></tr>
<tr><td colspan="2"><p>Hi Ann, your order has shipped and is on its way to you. You can follow it with the link below at any time, and we will email you again when it arrives.</p></td></tr>
<tr><td colspan="2"><p>Thanks for shopping with us. If anything is not right with your order, reply to this email and our team will sort it out for you as quickly as we can.</p></td></tr>
</table></td></tr></table>"##;

    #[test]
    fn layout_tables_are_not_data_tables() {
        assert_eq!(largest_table(HACKER_NEWS), None, "Hacker News's story list");
        assert_eq!(largest_table(EMAIL), None, "a marketing email");
    }

    #[test]
    fn mentions_table_is_a_cheap_case_blind_gate() {
        assert!(mentions_table("<p>x</p><TABLE>"));
        assert!(!mentions_table("a table of contents"));
    }
}
