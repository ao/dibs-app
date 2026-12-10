//! The one shape every detector produces and every writer consumes.
//!
//! A grid of strings and a flag saying whether its first row names the columns. Nothing
//! typed lives here: a cell is the text the user copied, and deciding that `42` is a
//! number is the JSON writer's business (and only when it is unambiguous), never the
//! parser's. A parser that "helpfully" turned `007` into `7` would lose data the user can
//! see.

/// The most columns a table may have. A row wider than this is not a table anyone
/// copied on purpose — it is a minified file whose delimiter happens to repeat.
pub const MAX_COLUMNS: usize = 512;

/// The most cells a table may hold, all rows together. The input bound
/// ([`super::MAX_INPUT_BYTES`]) is what keeps work linear; this keeps a pathological
/// input — a megabyte of commas — from allocating a million empty strings.
pub const MAX_CELLS: usize = 1_000_000;

/// A rectangular grid of cells.
///
/// Rectangular is an invariant, not a hope: [`Table::new`] pads a short row with empty
/// cells, so every writer can index `rows[r][c]` for every `c < width` without a check,
/// and a CSV with one short row converts to a Markdown table with the same number of
/// pipes on every line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    rows: Vec<Vec<String>>,
    header: bool,
}

impl Table {
    /// A table from ragged rows, or `None` when there is not enough to call a table.
    ///
    /// "Enough" is at least two rows and at least two columns. One row is a line, and one
    /// column is a list; both are things the user copied, but neither is something a
    /// Markdown table or a JSON array of objects says better than the text already did.
    ///
    /// Trailing columns that are empty in every row are dropped. They come from a
    /// trailing delimiter (`a,b,\n`), from Excel copying one cell past the data, and from
    /// a psql border — and an empty column at the right of a converted table is a
    /// mistake the user would have to delete by hand.
    pub fn new(mut rows: Vec<Vec<String>>, header: bool) -> Option<Table> {
        let mut width = rows.iter().map(Vec::len).max().unwrap_or(0);
        while width > 0 && rows.iter().all(|row| row.get(width - 1).is_none_or(|c| c.is_empty())) {
            width -= 1;
        }
        if rows.len() < 2 || !(2..=MAX_COLUMNS).contains(&width) {
            return None;
        }
        if rows.len().saturating_mul(width) > MAX_CELLS {
            return None;
        }
        for row in &mut rows {
            row.truncate(width);
            row.resize(width, String::new());
        }
        Some(Table { rows, header })
    }

    /// Every row, the header (when there is one) first.
    pub fn rows(&self) -> &[Vec<String>] {
        &self.rows
    }

    /// The number of columns. Every row has exactly this many cells.
    pub fn width(&self) -> usize {
        self.rows.first().map_or(0, Vec::len)
    }

    /// The number of rows, the header included.
    pub fn height(&self) -> usize {
        self.rows.len()
    }

    /// Whether the first row names the columns.
    pub fn has_header(&self) -> bool {
        self.header
    }

    /// The header row, when there is one.
    pub fn header(&self) -> Option<&[String]> {
        if self.header {
            self.rows.first().map(Vec::as_slice)
        } else {
            None
        }
    }

    /// The rows that hold data: everything after the header, or every row when there is
    /// no header.
    pub fn body(&self) -> &[Vec<String>] {
        if self.header {
            &self.rows[1..]
        } else {
            &self.rows
        }
    }

    /// The number of data rows — what a preview says ("12 rows"), because a header is not
    /// a row of anything.
    pub fn body_len(&self) -> usize {
        self.body().len()
    }

    /// The fraction of cells that hold something. Detectors use it: a "table" whose cells
    /// are mostly empty is usually a coincidence of spaces rather than a table.
    pub fn density(&self) -> f32 {
        let cells = self.height() * self.width();
        if cells == 0 {
            return 0.0;
        }
        let filled = self
            .rows
            .iter()
            .flatten()
            .filter(|cell| !cell.trim().is_empty())
            .count();
        filled as f32 / cells as f32
    }
}

/// Whether a parser should treat the first row as a header, when its format does not say.
///
/// CSV, TSV, aligned text and a picture never say (HTML's `<th>`, Markdown's delimiter row, a
/// psql border and a SHOUTING first line do, and their readers ask those first). The answer
/// is the one Python's `csv.Sniffer.has_header` gives, by **contrast**: for each column whose
/// data rows agree on a kind — a number, a quantity like `4.0K` or `2d`, a date or time like
/// `2026-10-01` or `10:00`, or text of one length — the first row's cell votes "header" when
/// it is of another kind and "data" when it is of the same. So `Name | Age` over `Ann | 30`
/// is a header, and `12 | Cargo.toml` over `340 | README.md` (`wc -l *`) is a record.
///
/// A tie — no column says either way — is a header unless the first row is plainly data
/// (every filled cell a number, quantity or date): a spreadsheet range usually starts with
/// its column names, and `Name | City` over `Ann | Oslo` has nothing else to go on.
pub fn first_row_is_header(rows: &[Vec<String>]) -> bool {
    let Some(first) = rows.first() else {
        return false;
    };
    let votes = header_votes(rows);
    if votes != 0 {
        return votes > 0;
    }
    let filled: Vec<&str> = first.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    !(!filled.is_empty() && filled.iter().all(|c| is_data_cell(c)))
}

/// The contrast votes [`first_row_is_header`] decides on: positive for a header, negative for
/// a first row of data, zero when no column says either way — which is what an `ls` grid of
/// names looks like.
pub fn header_votes(rows: &[Vec<String>]) -> i32 {
    let Some(first) = rows.first() else {
        return 0;
    };
    // Per column: not yet seen, one kind so far, or disagreeing rows (no vote).
    #[derive(Clone, Copy, PartialEq)]
    enum Seen {
        Nothing,
        One(Kind),
        Mixed,
    }
    let mut seen = vec![Seen::Nothing; first.len()];
    for row in rows.iter().skip(1).take(20) {
        for (c, cell) in row.iter().enumerate().take(first.len()) {
            if cell.trim().is_empty() {
                continue;
            }
            let k = kind(cell);
            seen[c] = match seen[c] {
                Seen::Nothing => Seen::One(k),
                Seen::One(prev) if prev == k => Seen::One(k),
                _ => Seen::Mixed,
            };
        }
    }
    let mut votes = 0i32;
    for (c, column) in seen.iter().enumerate() {
        let (Seen::One(k), header) = (column, first[c].trim()) else {
            continue;
        };
        if header.is_empty() {
            continue;
        }
        votes += if kind(header) == *k { -1 } else { 1 };
    }
    votes
}

/// A number, a quantity or a date — a cell that is data whatever row it is in.
pub fn is_data_cell(cell: &str) -> bool {
    !matches!(kind(cell), Kind::Text(_))
}

/// What a cell holds, for the header contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    /// A number with a unit: `4.0K`, `460Gi`, `2d`, `14m`, `01 Oct`.
    Quantity,
    /// Digit groups with separators: `2026-10-01`, `10:00`, `0:00.05`, `1/1`.
    Temporal,
    /// Anything else, by its length in characters — as `csv.Sniffer` compares.
    Text(usize),
}

fn kind(cell: &str) -> Kind {
    let cell = cell.trim();
    if looks_numeric(cell) {
        return Kind::Number;
    }
    if is_quantity(cell) {
        return Kind::Quantity;
    }
    if is_temporal(cell) {
        return Kind::Temporal;
    }
    Kind::Text(cell.chars().count())
}

/// `4.0K`, `12K`, `1.2M`, `460Gi`, `2d`, `14m`, `-3h`: digits, an optional fraction and space,
/// then a unit of one to three letters.
fn is_quantity(cell: &str) -> bool {
    let body = cell.strip_prefix(['-', '+']).unwrap_or(cell);
    let digits = body.chars().take_while(|c| c.is_ascii_digit() || *c == '.').count();
    if digits == 0 || !body.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let unit = body[digits..].trim_start();
    (1..=3).contains(&unit.chars().count()) && unit.chars().all(|c| c.is_ascii_alphabetic())
}

/// `2026-10-01`, `27/10/2026`, `10:00`, `0:00.05`, `1/1`: two to four groups of up to four
/// digits, joined by `-`, `/`, `.` or `:`.
fn is_temporal(cell: &str) -> bool {
    let groups: Vec<&str> = cell.split(['-', '/', '.', ':']).collect();
    (2..=4).contains(&groups.len())
        && groups
            .iter()
            .all(|g| (1..=4).contains(&g.len()) && g.chars().all(|c| c.is_ascii_digit()))
}

/// A number as people write one in a table: `42`, `-3.5`, `1,234.50`, `12%`, `$9.99`,
/// `€ 12`. Looser than the JSON writer's grammar on purpose — this decides only whether a
/// cell is "data-shaped", never what value it has.
pub fn looks_numeric(cell: &str) -> bool {
    let cell = cell.trim();
    let cell = cell
        .strip_prefix(['$', '€', '£', '¥'])
        .map(str::trim_start)
        .unwrap_or(cell);
    let cell = cell.strip_suffix('%').unwrap_or(cell);
    let cell = cell.strip_prefix(['-', '+', '−']).unwrap_or(cell);
    let mut digits = 0usize;
    for c in cell.chars() {
        match c {
            '0'..='9' => digits += 1,
            ',' | '.' | '_' | '\u{a0}' | ' ' => {}
            _ => return false,
        }
    }
    digits > 0
        && cell.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && cell.ends_with(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(cells: &[&[&str]]) -> Vec<Vec<String>> {
        cells
            .iter()
            .map(|row| row.iter().map(|c| (*c).to_owned()).collect())
            .collect()
    }

    #[test]
    fn a_ragged_table_is_padded_to_a_rectangle() {
        let table = Table::new(rows(&[&["a", "b", "c"], &["1"], &["2", "3"]]), true).unwrap();
        assert_eq!(table.width(), 3);
        assert!(table.rows().iter().all(|row| row.len() == 3));
        assert_eq!(table.rows()[1], ["1", "", ""]);
    }

    #[test]
    fn one_row_or_one_column_is_not_a_table() {
        assert!(Table::new(rows(&[&["a", "b"]]), true).is_none(), "one row is a line");
        assert!(Table::new(rows(&[&["a"], &["b"], &["c"]]), true).is_none(), "one column is a list");
        assert!(Table::new(Vec::new(), true).is_none());
    }

    #[test]
    fn a_trailing_column_empty_in_every_row_is_dropped() {
        // `a,b,` — a trailing delimiter, or Excel copying one cell past the data.
        let table = Table::new(rows(&[&["a", "b", ""], &["1", "2", ""]]), true).unwrap();
        assert_eq!(table.width(), 2);
        // But one that is empty in only some rows is data.
        let table = Table::new(rows(&[&["a", "b", ""], &["1", "2", "x"]]), true).unwrap();
        assert_eq!(table.width(), 3);
    }

    #[test]
    fn a_trailing_empty_column_that_leaves_one_column_is_not_a_table() {
        assert!(Table::new(rows(&[&["a", ""], &["b", ""]]), true).is_none());
    }

    #[test]
    fn too_many_columns_or_cells_is_refused_rather_than_allocated() {
        let wide = vec![vec!["x".to_owned(); MAX_COLUMNS + 1]; 2];
        assert!(Table::new(wide, false).is_none());
    }

    #[test]
    fn the_header_and_the_body_split_where_the_flag_says() {
        let table = Table::new(rows(&[&["name", "age"], &["Ann", "30"]]), true).unwrap();
        assert_eq!(table.header().unwrap(), ["name", "age"]);
        assert_eq!(table.body_len(), 1);
        let table = Table::new(rows(&[&["1", "2"], &["3", "4"]]), false).unwrap();
        assert!(table.header().is_none());
        assert_eq!(table.body_len(), 2);
    }

    #[test]
    fn a_first_row_of_numbers_is_data_and_anything_else_is_a_header() {
        assert!(first_row_is_header(&rows(&[&["Name", "Age"], &["Ann", "30"]])));
        assert!(!first_row_is_header(&rows(&[&["1", "2.5"], &["3", "4"]])));
        assert!(!first_row_is_header(&rows(&[&["$1,200", ""], &["3", "4"]])));
        // One word among numbers is enough to be a header row ("Q1", "2026").
        assert!(first_row_is_header(&rows(&[&["Region", "2026"], &["EU", "4"]])));
    }

    #[test]
    fn terminal_listings_without_a_header_keep_their_first_record_as_data() {
        // `wc -l *`, `du -sh *`, `ls -l` with no `total` line: the first row is a record like
        // every other, and calling it a header loses it from JSON and puts it in bold.
        let wc = rows(&[&["12", "Cargo.toml"], &["340", "README.md"], &["352", "total"]]);
        assert!(!first_row_is_header(&wc), "wc -l");
        let du = rows(&[&["4.0K", "Cargo.toml"], &["12K", "README.md"], &["1.2M", "src"]]);
        assert!(!first_row_is_header(&du), "du -sh");
        let ls = rows(&[
            &["-rw-r--r--", "1", "ao", "staff", "1234", "Oct", "27", "10:00", "Cargo.toml"],
            &["drwxr-xr-x", "12", "ao", "staff", "384", "Oct", "26", "09:00", "src"],
            &["-rw-r--r--", "1", "ao", "staff", "20480", "Oct", "25", "18:30", "README.md"],
        ]);
        assert!(!first_row_is_header(&ls), "ls -l");
        let statement = rows(&[&["2026-10-01", "Coffee", "-4.50"], &["2026-10-03", "Rent", "-1500.00"]]);
        assert!(!first_row_is_header(&statement), "a statement without a header row");
    }

    #[test]
    fn a_header_is_found_by_its_contrast_with_the_rows_under_it() {
        assert!(first_row_is_header(&rows(&[&["Name", "Age"], &["Ann", "30"], &["Bob", "41"]])));
        assert!(first_row_is_header(&rows(&[&["Size", "File"], &["4.0K", "a.txt"], &["12K", "b.txt"]])));
        assert!(first_row_is_header(&rows(&[&["Date", "Amount"], &["2026-10-01", "-4.50"]])));
        // No contrast either way: a header, as spreadsheet ranges usually start with one.
        assert!(first_row_is_header(&rows(&[&["Name", "City"], &["Ann", "Oslo"]])));
    }

    #[test]
    fn numeric_looking_cells_are_the_ones_a_spreadsheet_would_right_align() {
        for yes in ["42", "-3.5", "1,234.50", "12%", "$9.99", "€ 12", "0.5", "1 000", ".5", "−7"] {
            assert!(looks_numeric(yes), "{yes:?}");
        }
        for no in ["", "abc", "v1.2", "1.2.3a", "12px", "N/A", "-", "%", "$", "2026-10-27x", "1e"] {
            assert!(!looks_numeric(no), "{no:?}");
        }
    }

    #[test]
    fn density_counts_filled_cells() {
        let table = Table::new(rows(&[&["a", ""], &["", "d"]]), false).unwrap();
        assert!((table.density() - 0.5).abs() < f32::EPSILON);
    }
}
