//! Columns made of spaces: what `ps`, `kubectl get`, `docker ps`, `df` and `ls -l` print,
//! and what this module writes back as "fixed-width aligned" text.
//!
//! ## Reading: a gutter is a column of spaces in every line
//!
//! The reader is the one `pandas.read_fwf` uses to infer its column specs: lay the lines
//! on a grid of display columns (so `山田` takes four), mark a position as a *gutter* when
//! it is blank in every line, and the runs of non-gutter between the gutters are the
//! columns. It finds a column whatever its alignment — `ps` right-aligns `PID` and
//! left-aligns `TTY`, and both are runs of non-space bounded by all-space.
//!
//! Two refinements, each from a real output:
//!
//! - **A header word that shares a run is split off.** `ps`'s `TIME` is right-aligned
//!   over `0:00.05` and `CMD` is left-aligned after it, so no position is blank in every
//!   line between them and the gutter rule sees one column. When a run's header holds `k`
//!   words and every data line has at least `k` words in that run, the run is split into
//!   `k` columns, the last taking the rest — so `CMD`'s `/usr/bin/foo --flag` stays whole.
//!   `df`'s `Mounted on` is two header words over one-word data, and stays one column.
//! - **A run that starts past the end of the first line is part of the cell before.**
//!   Positions past the end of a short line count as blank, which is what lets a
//!   left-aligned last column vary in length — but it also means one long command line
//!   with spaces in it has "gutters" no other line contradicts. Nothing in the header is
//!   over them, so they are folded back into the last column.
//! - **One gutter must be two spaces wide.** Two lines of prose with words of matching
//!   length share single-space gutters by accident ("the cat sat" / "the dog ran"). Every
//!   tool that prints a table separates at least one pair of columns by two or more
//!   spaces; prose essentially never does in every line at once.

use super::table::{first_row_is_header, looks_numeric, Table};
use super::width::{display_width, pad_end, pad_start};

/// A line wider than this is not terminal output anyone aligned by eye, and the grid
/// below is `lines × width` bytes.
const MAX_LINE_COLUMNS: usize = 2_000;

/// The most text read as aligned columns. The grid keeps every character with its column
/// (16 bytes each), so this bounds it near 32 MB; the longest `ps aux` is a few hundred KB.
pub const MAX_ALIGNED_BYTES: usize = 2 * 1024 * 1024;

/// What the reader found, with the evidence detection scores.
#[derive(Debug, Clone, PartialEq)]
pub struct AlignedTable {
    pub table: Table,
    /// The widest gutter between two columns, in display columns.
    pub widest_gutter: usize,
    /// Every header cell is upper case: `NAME  READY  STATUS`. The house style of
    /// kubectl, docker and ps, and strong evidence the first line is a header.
    pub shouting_header: bool,
    /// Every row has exactly one filled cell — a column of words that happens to align.
    pub one_cell_rows: bool,
    /// Some column holds the same lone operator in every row (`=`, `:`, `=>`): aligned
    /// assignments, which are code rather than data.
    pub operator_column: bool,
}

/// One line on the grid: each character with the display column it starts at.
struct GridLine {
    glyphs: Vec<(usize, char)>,
    /// Occupied display columns: `true` where the line has a non-space.
    filled: Vec<bool>,
}

impl GridLine {
    fn new(line: &str) -> Option<GridLine> {
        let mut glyphs = Vec::new();
        let mut filled = Vec::new();
        let mut col = 0usize;
        let mut buf = [0u8; 4];
        for c in line.chars() {
            let width = display_width(c.encode_utf8(&mut buf));
            glyphs.push((col, c));
            if c == ' ' {
                filled.push(false);
                col += 1;
            } else if width == 0 {
                // A combining mark belongs to the character before it, which already
                // occupies its column.
            } else {
                filled.extend(std::iter::repeat_n(true, width));
                col += width;
            }
            if col > MAX_LINE_COLUMNS {
                return None;
            }
        }
        Some(GridLine { glyphs, filled })
    }

    fn is_filled(&self, col: usize) -> bool {
        self.filled.get(col).copied().unwrap_or(false)
    }

    /// The text that starts in display columns `[start, end)`, trimmed.
    ///
    /// The glyphs are in column order, so the span is found by binary search: walking the
    /// whole line for every cell made 500 columns of 1,000 lines a billion steps.
    fn text(&self, start: usize, end: usize) -> String {
        let from = self.glyphs.partition_point(|(col, _)| *col < start);
        let to = self.glyphs.partition_point(|(col, _)| *col < end);
        let s: String = self.glyphs[from..to].iter().map(|(_, c)| *c).collect();
        s.trim().to_owned()
    }
}

/// Read `text` as space-aligned columns.
pub fn parse(text: &str) -> Option<AlignedTable> {
    // Tabs are TSV's: a tab means nothing on this grid without a tab stop, and guessing
    // one would line up nothing the user saw.
    if text.contains('\t') || text.len() > MAX_ALIGNED_BYTES {
        return None;
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let first = lines.iter().position(|l| !l.is_empty())?;
    let last = lines.iter().rposition(|l| !l.is_empty())?;
    let lines = &lines[first..=last];
    if lines.len() < 2 || lines.iter().any(|l| l.is_empty()) {
        return None;
    }
    let grid: Vec<GridLine> = lines.iter().map(|l| GridLine::new(l)).collect::<Option<_>>()?;
    let width = grid.iter().map(|g| g.filled.len()).max().unwrap_or(0);

    // The runs of columns that some line fills, between gutters every line leaves blank.
    let gutter: Vec<bool> = (0..width).map(|col| grid.iter().all(|g| !g.is_filled(col))).collect();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut gutters: Vec<usize> = Vec::new();
    let mut col = 0;
    while col < width {
        if gutter[col] {
            let start = col;
            while col < width && gutter[col] {
                col += 1;
            }
            // Leading indentation shared by every line is not a gutter between columns.
            if !spans.is_empty() && col < width {
                gutters.push(col - start);
            }
            continue;
        }
        let start = col;
        while col < width && !gutter[col] {
            col += 1;
        }
        spans.push((start, col));
    }
    // A run that starts past the end of the first line is the inside of a long last
    // cell — `ps`'s command line, with its own spaces — and not a column of its own: no
    // header names it. Fold it into the run before.
    let first_end = grid[0].filled.len();
    let mut columns: Vec<(usize, usize)> = Vec::new();
    let mut separators: Vec<usize> = Vec::new();
    for (i, &(start, end)) in spans.iter().enumerate() {
        match columns.last_mut() {
            Some(last) if start >= first_end => last.1 = end,
            _ => {
                if i > 0 {
                    separators.push(gutters[i - 1]);
                }
                columns.push((start, end));
            }
        }
    }
    let spans = columns;
    if spans.len() < 2 {
        return None;
    }
    let widest_gutter = separators.iter().copied().max().unwrap_or(0);
    if widest_gutter < 2 {
        return None;
    }

    // Each span, split by the header's words where every data line has as many.
    let mut rows: Vec<Vec<String>> = vec![Vec::new(); grid.len()];
    for &(start, end) in &spans {
        let cells: Vec<String> = grid.iter().map(|g| g.text(start, end)).collect();
        let header_words: Vec<&str> = cells[0].split_whitespace().collect();
        let k = header_words.len();
        let splits = k >= 2
            && cells[1..]
                .iter()
                .all(|cell| cell.split_whitespace().count() >= k);
        for (row, cell) in rows.iter_mut().zip(&cells) {
            if splits {
                let mut words = cell.split_whitespace();
                for _ in 0..k - 1 {
                    row.push(words.next().unwrap_or_default().to_owned());
                }
                row.push(words.collect::<Vec<_>>().join(" "));
            } else {
                row.push(cell.clone());
            }
        }
    }

    // Upper case, and a script that has case: CJK has no lower case, so "no lower case" alone
    // would call every Japanese first line a SHOUTING header.
    let shouting_header = rows[0].iter().all(|cell| {
        !cell.is_empty()
            && cell.chars().any(char::is_uppercase)
            && !cell.chars().any(char::is_lowercase)
    });
    let one_cell_rows = rows
        .iter()
        .all(|row| row.iter().filter(|cell| !cell.is_empty()).count() <= 1);
    let operator_column = (0..rows[0].len()).any(|c| {
        let first = rows[0][c].as_str();
        matches!(first, "=" | ":" | "=>" | "->" | ":=" | "|" | "-" | "+" | "*")
            && rows.iter().all(|row| row[c] == first)
    });
    // `NAME  READY  STATUS` says it is a header in the house style of kubectl, docker and ps;
    // otherwise the contrast with the rows below decides.
    let header = shouting_header || first_row_is_header(&rows);
    let table = Table::new(rows, header)?;
    Some(AlignedTable {
        table,
        widest_gutter,
        shouting_header,
        one_cell_rows,
        operator_column,
    })
}

/// The gap between two columns of written output.
const GAP: usize = 2;

/// Write a table as fixed-width aligned text, the way `column -t` would: columns padded
/// by display width and separated by two spaces, numbers right-aligned, no trailing
/// spaces. A line break inside a cell becomes a space, because a fixed-width row is one
/// line by definition.
pub fn write(table: &Table) -> String {
    let rows: Vec<Vec<String>> = table
        .rows()
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect()
        })
        .collect();
    let width = table.width();
    let body_start = usize::from(table.has_header());
    let numeric: Vec<bool> = (0..width)
        .map(|c| {
            let mut cells = rows[body_start..].iter().map(|r| r[c].as_str()).filter(|s| !s.is_empty());
            let first = cells.next();
            first.is_some_and(looks_numeric) && cells.all(looks_numeric)
        })
        .collect();
    let widths: Vec<usize> = (0..width)
        .map(|c| rows.iter().map(|r| display_width(&r[c])).max().unwrap_or(0))
        .collect();

    let mut out = String::new();
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            out.push('\n');
        }
        let mut line = String::new();
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                line.extend(std::iter::repeat_n(' ', GAP));
            }
            // A header cell over a right-aligned column is right-aligned with it, as
            // `ps` does with `PID`.
            if numeric[c] {
                pad_start(&mut line, cell, widths[c]);
            } else {
                pad_end(&mut line, cell, widths[c]);
            }
        }
        out.push_str(line.trim_end());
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
    fn kubectl_get_pods_reads_as_its_five_columns() {
        let text = "NAME                     READY   STATUS    RESTARTS   AGE\n\
                    web-7d4b9c8f6d-abcde     1/1     Running   0          2d\n\
                    worker-5f6g7h-xyz12      0/1     Pending   3          14m\n";
        let found = parse(text).unwrap();
        assert!(found.shouting_header);
        assert!(found.table.has_header());
        assert_eq!(
            cells(&found.table),
            [
                ["NAME", "READY", "STATUS", "RESTARTS", "AGE"],
                ["web-7d4b9c8f6d-abcde", "1/1", "Running", "0", "2d"],
                ["worker-5f6g7h-xyz12", "0/1", "Pending", "3", "14m"],
            ]
        );
    }

    #[test]
    fn ps_splits_time_from_cmd_and_keeps_the_command_whole() {
        let text = "  PID TTY           TIME CMD\n\
                    \x20 812 ttys000    0:00.05 -zsh\n\
                    91234 ttys001    1:02.33 /usr/bin/python3 -m http.server 8000\n";
        let found = parse(text).unwrap();
        assert_eq!(
            cells(&found.table),
            [
                ["PID", "TTY", "TIME", "CMD"],
                ["812", "ttys000", "0:00.05", "-zsh"],
                ["91234", "ttys001", "1:02.33", "/usr/bin/python3 -m http.server 8000"],
            ]
        );
    }

    #[test]
    fn df_keeps_a_two_word_header_over_one_word_data_as_one_column() {
        let text = "Filesystem     Size   Used  Avail Capacity  Mounted on\n\
                    /dev/disk3s1  460Gi   10Gi  300Gi     4%    /\n\
                    /dev/disk3s5  460Gi  140Gi  300Gi    32%    /System/Volumes/Data\n";
        let found = parse(text).unwrap();
        let header = &cells(&found.table)[0];
        assert_eq!(header.last(), Some(&"Mounted on"));
        assert_eq!(cells(&found.table)[2].last(), Some(&"/System/Volumes/Data"));
    }

    #[test]
    fn wide_characters_line_up_by_display_column() {
        let text = "名前      都市\n山田      東京\nAnn       London\n";
        let found = parse(text).unwrap();
        assert_eq!(cells(&found.table), [["名前", "都市"], ["山田", "東京"], ["Ann", "London"]]);
    }

    #[test]
    fn prose_with_coincidentally_aligned_words_is_not_a_table() {
        assert!(parse("the cat sat on the mat\nthe dog ran to the van").is_none());
    }

    #[test]
    fn one_line_tabs_and_blank_lines_are_not_aligned_tables() {
        assert!(parse("NAME   READY").is_none());
        assert!(parse("a\tb\nc\td").is_none());
        assert!(parse("NAME   READY\n\nweb    1/1").is_none());
    }

    #[test]
    fn a_text_past_the_bound_is_not_laid_on_the_grid() {
        let row = "web-7d4b9c8f6d-abcde     1/1     Running   0          2d\n";
        let huge = format!("NAME   READY\n{}", row.repeat(MAX_ALIGNED_BYTES / row.len() + 1));
        assert!(parse(&huge).is_none());
    }

    #[test]
    fn many_columns_on_many_lines_read_in_bounded_time() {
        // 500 columns × 1,000 lines: each cell's text used to be found by walking the whole
        // line, so this was a billion steps — quadratic in the columns. A wall-clock bound
        // failed on slow cores (684 ms against 400 on a Mac's efficiency cores, under
        // background QoS), so this compares 500 columns with 125: the old walk is about 16×
        // the time. Today's parser is not linear either — measured on a Mac, doubling the
        // columns costs 2.6–3.3× (about n^1.5), so 4× the columns is about 9× — so the bound
        // is 12×, between the two. Best of five each, against scheduling noise.
        let table = |cols: usize| format!("{}\n", "ab  ".repeat(cols).trim_end()).repeat(1_000);
        let (small, large) = (table(125), table(500));
        assert!(large.len() < MAX_ALIGNED_BYTES);
        let best = |text: &str| {
            (0..5)
                .map(|_| {
                    let started = std::time::Instant::now();
                    let width = parse(text).unwrap().table.width();
                    (width, started.elapsed())
                })
                .min_by_key(|run| run.1)
                .unwrap()
        };
        let ((small_width, small_took), (large_width, large_took)) = (best(&small), best(&large));
        assert_eq!((small_width, large_width), (125, 500));
        let ratio = large_took.as_secs_f64() / small_took.as_secs_f64().max(1e-6);
        assert!(ratio < 12.0, "4× the columns took {ratio:.1}× as long ({small_took:?}, then {large_took:?})");
    }

    #[test]
    fn aligned_assignments_are_flagged_as_code() {
        let found = parse("let a    = 1;\nlet bb   = 2;\nlet ccc  = 3;").unwrap();
        assert!(found.operator_column);
    }

    #[test]
    fn the_writer_pads_by_width_right_aligns_numbers_and_trims_line_ends() {
        let table = Table::new(
            vec![
                vec!["Name".into(), "Qty".into(), "Note".into()],
                vec!["山田".into(), "3".into(), "".into()],
                vec!["Ann".into(), "120".into(), "two\nlines".into()],
            ],
            true,
        )
        .unwrap();
        assert_eq!(
            write(&table),
            "Name  Qty  Note\n山田    3\nAnn   120  two lines"
        );
    }

    #[test]
    fn what_the_writer_writes_the_reader_reads_back() {
        let table = Table::new(
            vec![
                vec!["NAME".into(), "READY".into(), "STATUS".into()],
                vec!["web".into(), "1/1".into(), "Running".into()],
                vec!["名前".into(), "0/1".into(), "Crash Loop".into()],
            ],
            true,
        )
        .unwrap();
        let back = parse(&write(&table)).unwrap();
        assert_eq!(back.table, table);
    }
}
