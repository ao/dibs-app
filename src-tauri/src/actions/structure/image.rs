//! A table out of a picture of one: rows and columns rebuilt from where a text
//! recogniser found each line.
//!
//! ## The recogniser is someone else's
//!
//! Apple Vision does the reading, on the Mac — `platform::macos::vision_text::MacTextRecognizer`,
//! over the same request as recall's OCR (`platform::macos::vision`) — and it is macOS-only code
//! no Linux builder compiles. This module owns only the geometry, behind [`TextRecognizer`]:
//! image bytes in, lines with bounding boxes out. [`FakeRecognizer`] plays back fixtures, which is how every rule
//! below is tested without a Mac or an image.
//!
//! ## From boxes to a grid
//!
//! 1. **Rows by height.** Sort by vertical centre; a box whose centre is within half a
//!    line height of the current row's joins it. Half a line tolerates the skew of a
//!    photo taken a degree or two off square, and is less than the gap between two rows
//!    of any table typeset to be read.
//! 2. **Columns by the gaps nobody crosses.** Over every row with two or more boxes,
//!    count how many rows cover each horizontal position. A column boundary is a run of
//!    positions almost no row covers, at least ~two-thirds of a line height wide (wider
//!    than the space between two words). "Almost" — up to 15% of rows — so one box the
//!    recogniser merged across two cells does not erase the boundary for every row.
//! 3. **A box across a boundary is split by its words.** Vision sometimes reads
//!    `1/1   Running` as one line. Each word is placed at its share of the box's width
//!    and goes to the column under it.
//! 4. **A wrapped cell is one cell.** A row much closer to the one above than rows
//!    usually are — and within a line and a half of it — filling fewer than half the
//!    columns, is the second line of a cell in the row above and is merged into it.
//! 5. **A title is not a row.** A leading or trailing row whose only box spans several
//!    columns, or is far wider than the column it sits in, is the heading or footer
//!    around the table, not part of it.
//!
//! The result is scored like every other detector: density (a real table is mostly
//! filled), rows, and the recogniser's own confidence — and refused when its cells read
//! like sentences, which is what two columns of prose in a screenshot would otherwise be.

use super::table::{first_row_is_header, looks_numeric, Table};
use crate::platform::geometry::Rect;

/// One line of text a recogniser found in an image, and where.
///
/// **`bounds` is in the image's pixels, top-left origin, y growing downward**, like
/// `platform::geometry`. Pixels, not any unit: the rebuild compares *horizontal* gaps with
/// the *vertical* line height (a column gap is wider than ~0.6 of a line), so both axes must
/// be measured in one unit. Vision reports rectangles normalised to 0…1 per axis with a
/// bottom-left origin — on a 1000×200 screenshot, 0.1 across is 100 px and 0.1 up is 20 px —
/// and the recogniser converts them with [`from_normalized`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecognizedLine {
    pub text: String,
    pub bounds: Rect,
    /// The recogniser's confidence in the text, 0…1.
    pub confidence: f32,
}

/// Reads the text in an image, with each line's place in it.
///
/// Not `recall::ocr::Recognizer`, which answers the text alone for search and has no use for
/// where a line sat; a table is nothing *but* where lines sat. The macOS implementation is
/// `platform::macos::vision_text::MacTextRecognizer`, beside recall's `MacRecognizer`. `png` is
/// the encoded image the preview pane shows — a PNG for a screenshot — and any format the
/// platform decoder reads is accepted.
pub trait TextRecognizer: Send + Sync {
    fn recognize(&self, png: &[u8]) -> crate::platform::Result<Vec<RecognizedLine>>;
}

/// A rectangle from Vision — normalised to 0…1 and with its origin at the image's
/// bottom-left — in the pixels of a `width` × `height` image, top-left origin.
///
/// `VNImageRectForNormalizedRect` and a flip: x and the width scale by the image's width, the
/// height by its height, and the top edge is `1 − y − h` of the way down.
pub fn from_normalized(x: f64, y: f64, w: f64, h: f64, width: u32, height: u32) -> Rect {
    let (width, height) = (f64::from(width), f64::from(height));
    Rect::new(x * width, (1.0 - y - h) * height, w * width, h * height)
}

/// An encoded image's size in pixels, read from its header without decoding it — what
/// [`from_normalized`] needs, since Vision's rectangles carry no size of their own.
pub fn image_pixel_size(bytes: &[u8]) -> Option<(u32, u32)> {
    ::image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// A recogniser that returns the same lines for any image: the fixtures' playback.
#[derive(Debug, Clone, Default)]
pub struct FakeRecognizer {
    pub lines: Vec<RecognizedLine>,
}

impl TextRecognizer for FakeRecognizer {
    fn recognize(&self, _png: &[u8]) -> crate::platform::Result<Vec<RecognizedLine>> {
        Ok(self.lines.clone())
    }
}

/// A table rebuilt from an image, and how sure the rebuild is.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageTable {
    pub table: Table,
    pub confidence: f32,
}

/// Recognised lines past this are not one table someone screenshotted; the grid is
/// quadratic in nothing, but a bound keeps a pathological recogniser answer cheap.
const MAX_LINES: usize = 5_000;

/// Rebuild a table from recognised lines, or `None` when they do not form one.
pub fn reconstruct(lines: &[RecognizedLine]) -> Option<ImageTable> {
    let boxes: Vec<&RecognizedLine> = lines
        .iter()
        .take(MAX_LINES)
        .filter(|l| {
            !l.text.trim().is_empty()
                && l.bounds.width.is_finite()
                && l.bounds.height.is_finite()
                && l.bounds.x.is_finite()
                && l.bounds.y.is_finite()
                && l.bounds.width > 0.0
                && l.bounds.height > 0.0
        })
        .collect();
    if boxes.len() < 4 {
        return None;
    }
    let h = median(boxes.iter().map(|b| b.bounds.height).collect());

    // 1. Rows.
    let mut sorted = boxes.clone();
    sorted.sort_by(|a, b| centre_y(a).total_cmp(&centre_y(b)));
    let mut rows: Vec<Vec<&RecognizedLine>> = Vec::new();
    let mut row_centre = f64::NAN;
    for b in sorted {
        let cy = centre_y(b);
        match rows.last_mut() {
            Some(row) if (cy - row_centre).abs() <= 0.5 * h => {
                row.push(b);
                row_centre = row.iter().map(|b| centre_y(b)).sum::<f64>() / row.len() as f64;
            }
            _ => {
                rows.push(vec![b]);
                row_centre = cy;
            }
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
    }

    // 2. Columns, from the rows with more than one box.
    let bands = column_bands(&rows, h)?;

    // 3. Cells.
    let mut grid: Vec<GridRow> = rows
        .iter()
        .map(|row| place(row, &bands))
        .collect();

    // 5. Titles and footers: a lone box that does not fit the columns, at either end.
    while grid.first().is_some_and(|r| r.lone_outsider) {
        grid.remove(0);
    }
    while grid.last().is_some_and(|r| r.lone_outsider) {
        grid.pop();
    }

    // 4. Wrapped cells.
    let pitches: Vec<f64> = grid.windows(2).map(|w| w[1].centre - w[0].centre).collect();
    if !pitches.is_empty() {
        let pitch = median(pitches);
        let mut merged: Vec<GridRow> = Vec::with_capacity(grid.len());
        for row in grid {
            let filled = row.cells.iter().filter(|c| !c.is_empty()).count();
            match merged.last_mut() {
                Some(prev)
                    if row.centre - prev.last_centre < 0.75 * pitch
                        && row.centre - prev.last_centre < 1.6 * h
                        && filled * 2 < bands.len() =>
                {
                    for (cell, more) in prev.cells.iter_mut().zip(row.cells) {
                        if more.is_empty() {
                            continue;
                        }
                        if !cell.is_empty() {
                            cell.push(' ');
                        }
                        cell.push_str(&more);
                    }
                    prev.last_centre = row.centre;
                }
                _ => merged.push(row),
            }
        }
        grid = merged;
    }

    let confidence_sum: f32 = boxes.iter().map(|b| b.confidence.clamp(0.0, 1.0)).sum();
    let mean_confidence = confidence_sum / boxes.len() as f32;
    let cells: Vec<Vec<String>> = grid.into_iter().map(|r| r.cells).collect();
    let header = first_row_is_header(&cells);
    let table = Table::new(cells, header)?;
    let confidence = score(&table, mean_confidence)?;
    Some(ImageTable { table, confidence })
}

/// One row of the rebuilt grid.
struct GridRow {
    cells: Vec<String>,
    /// The row's vertical centre, and that of the last line merged into it.
    centre: f64,
    last_centre: f64,
    /// The row is one box that spans more than one column, or is far wider than the
    /// column it sits in — a title or a footer line.
    lone_outsider: bool,
}

fn centre_y(b: &RecognizedLine) -> f64 {
    b.bounds.y + b.bounds.height / 2.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The horizontal extent of each column, left to right.
fn column_bands(rows: &[Vec<&RecognizedLine>], h: f64) -> Option<Vec<(f64, f64)>> {
    let multi: Vec<&Vec<&RecognizedLine>> = rows.iter().filter(|r| r.len() >= 2).collect();
    if multi.len() < 2 {
        return None;
    }
    let left = multi.iter().flat_map(|r| r.iter()).map(|b| b.bounds.x).fold(f64::INFINITY, f64::min);
    let right = multi.iter().flat_map(|r| r.iter()).map(|b| b.bounds.right()).fold(f64::NEG_INFINITY, f64::max);
    // Bins of a tenth of a line height, but never more than 4,000 of them.
    let span = right - left;
    let bin = (h * 0.1).max(span / 4_000.0);
    let n = (span / bin).ceil() as usize + 1;
    let mut coverage = vec![0usize; n];
    for row in &multi {
        let mut covered = vec![false; n];
        for b in row.iter() {
            let from = ((b.bounds.x - left) / bin).floor() as usize;
            let to = (((b.bounds.right() - left) / bin).ceil() as usize).min(n);
            for slot in &mut covered[from.min(n)..to] {
                *slot = true;
            }
        }
        for (count, hit) in coverage.iter_mut().zip(covered) {
            *count += usize::from(hit);
        }
    }
    let tolerance = (multi.len() as f64 * 0.15).floor() as usize;
    let min_gap = ((h * 0.6) / bin).ceil() as usize;

    let mut bands = Vec::new();
    let mut i = 0;
    let mut band_start: Option<usize> = None;
    while i < n {
        if coverage[i] > tolerance {
            band_start.get_or_insert(i);
            i += 1;
            continue;
        }
        let gap_start = i;
        while i < n && coverage[i] <= tolerance {
            i += 1;
        }
        if let Some(start) = band_start {
            if i - gap_start >= min_gap || i == n {
                bands.push((left + start as f64 * bin, left + gap_start as f64 * bin));
                band_start = None;
            }
        }
    }
    if let Some(start) = band_start {
        bands.push((left + start as f64 * bin, right));
    }
    (bands.len() >= 2).then_some(bands)
}

/// One recognised row's boxes, placed into the columns.
fn place(row: &[&RecognizedLine], bands: &[(f64, f64)]) -> GridRow {
    let mut cells = vec![String::new(); bands.len()];
    let overlap = |b: &RecognizedLine, (l, r): (f64, f64)| (b.bounds.right().min(r) - b.bounds.x.max(l)).max(0.0);
    let mut outsider = false;
    for b in row {
        let spanned: Vec<usize> = (0..bands.len())
            .filter(|&c| overlap(b, bands[c]) > 0.25 * b.bounds.width.min(bands[c].1 - bands[c].0))
            .collect();
        if spanned.len() <= 1 {
            let c = spanned.first().copied().unwrap_or_else(|| nearest(bands, b.bounds.x + b.bounds.width / 2.0));
            push_word(&mut cells[c], b.text.trim());
            // Much wider than the column it landed in: a heading or a footer line.
            outsider |= b.bounds.width > 1.2 * (bands[c].1 - bands[c].0);
            continue;
        }
        outsider = true;
        // Split by words, each placed at its share of the box's width.
        let text = b.text.trim();
        let total = text.chars().count().max(1) as f64;
        for (start, word) in word_spans(text) {
            let before = text[..start].chars().count() as f64;
            let centre = before + word.chars().count() as f64 / 2.0;
            let x = b.bounds.x + b.bounds.width * (centre / total);
            push_word(&mut cells[nearest(bands, x)], word);
        }
    }
    let centre = row.iter().map(|b| centre_y(b)).sum::<f64>() / row.len() as f64;
    GridRow {
        cells,
        centre,
        last_centre: centre,
        lone_outsider: row.len() == 1 && outsider,
    }
}

/// The words of `text` with their byte offsets.
fn word_spans(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_whitespace()
        .map(move |word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

fn push_word(cell: &mut String, word: &str) {
    if !cell.is_empty() {
        cell.push(' ');
    }
    cell.push_str(word);
}

/// The column containing `x`, or the nearest one.
fn nearest(bands: &[(f64, f64)], x: f64) -> usize {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (c, &(l, r)) in bands.iter().enumerate() {
        let distance = if x < l { l - x } else if x > r { x - r } else { 0.0 };
        if distance < best_distance {
            best = c;
            best_distance = distance;
        }
    }
    best
}

/// How sure a rebuilt grid is, or `None` when it is not a table.
fn score(table: &Table, mean_confidence: f32) -> Option<f32> {
    let density = table.density();
    if density < 0.6 {
        return None;
    }
    // Cells that read like sentences are prose laid out in columns.
    let filled: Vec<&String> = table.rows().iter().flatten().filter(|c| !c.is_empty()).collect();
    let words: usize = filled.iter().map(|c| c.split_whitespace().count()).sum();
    if words as f32 / filled.len().max(1) as f32 > 5.0 {
        return None;
    }
    let mut confidence = 0.5;
    confidence += if density >= 0.9 {
        0.3
    } else if density >= 0.75 {
        0.2
    } else {
        0.1
    };
    if table.height() >= 3 {
        confidence += 0.1;
    }
    let numeric_column = (0..table.width()).any(|c| {
        let body: Vec<&str> = table.body().iter().map(|r| r[c].as_str()).filter(|s| !s.is_empty()).collect();
        !body.is_empty() && body.iter().all(|s| looks_numeric(s))
    });
    if numeric_column {
        confidence += 0.05;
    }
    if mean_confidence < 0.5 {
        confidence -= 0.2;
    }
    Some(f32::min(confidence, 0.95))
}

#[cfg(test)]
pub mod fixtures {
    //! Recogniser output for real layouts, in pixels, top-left origin, as Vision reports
    //! them once flipped: one box per contiguous run of text, ~8 px per character at a
    //! 16 px line height.

    use super::*;

    /// A box of `text` with its left edge at `x`.
    pub fn at(text: &str, x: f64, y: f64) -> RecognizedLine {
        RecognizedLine {
            text: text.to_owned(),
            bounds: Rect::new(x, y, 8.0 * text.chars().count() as f64, 16.0),
            confidence: 0.95,
        }
    }

    /// A box of `text` with its right edge at `right` — a right-aligned number.
    pub fn right(text: &str, right: f64, y: f64) -> RecognizedLine {
        let w = 8.0 * text.chars().count() as f64;
        RecognizedLine {
            text: text.to_owned(),
            bounds: Rect::new(right - w, y, w, 16.0),
            confidence: 0.95,
        }
    }

    /// A screenshot of a Numbers sheet: four columns, numbers right-aligned.
    pub fn spreadsheet() -> Vec<RecognizedLine> {
        let rows = [
            ("Name", "Region", "Units", "Revenue"),
            ("Ann Lee", "North", "12", "1,204.50"),
            ("Bob Kim", "South", "7", "880.00"),
            ("Chloé Martin", "East", "140", "15,320.75"),
            ("山田 太郎", "West", "3", "99.90"),
            ("Dee", "North", "45", "4,050.00"),
        ];
        let mut lines = Vec::new();
        for (i, (a, b, c, d)) in rows.iter().enumerate() {
            let y = 20.0 + 30.0 * i as f64;
            lines.push(at(a, 10.0, y));
            lines.push(at(b, 200.0, y));
            lines.push(right(c, 420.0, y));
            lines.push(right(d, 560.0, y));
        }
        lines
    }

    /// A bank statement: a title above, a footer below, multi-word descriptions.
    pub fn statement() -> Vec<RecognizedLine> {
        let mut lines = vec![at("Statement for October 2026 — Current Account", 10.0, 0.0)];
        let rows = [
            ("Date", "Description", "Amount", "Balance"),
            ("01 Oct", "Opening balance", "", "2,000.00"),
            ("03 Oct", "Coffee at Blue Bottle", "-4.50", "1,995.50"),
            ("15 Oct", "Salary ACME Corp", "3,200.00", "5,195.50"),
            ("28 Oct", "Rent", "-1,500.00", "3,695.50"),
        ];
        for (i, (a, b, c, d)) in rows.iter().enumerate() {
            let y = 50.0 + 28.0 * i as f64;
            lines.push(at(a, 10.0, y));
            lines.push(at(b, 110.0, y));
            if !c.is_empty() {
                lines.push(right(c, 520.0, y));
            }
            lines.push(right(d, 640.0, y));
        }
        lines.push(at("Page 1 of 2 · Thank you for banking with us", 120.0, 220.0));
        lines
    }

    /// A terminal screenshot of `kubectl get pods`, where the recogniser read two cells
    /// of one row as one line — the gap between `1/1` and `Running` is no wider than a
    /// few spaces.
    pub fn kubectl_merged() -> Vec<RecognizedLine> {
        let mut lines = vec![
            at("NAME", 10.0, 10.0),
            at("READY", 200.0, 10.0),
            at("STATUS", 264.0, 10.0),
            at("AGE", 400.0, 10.0),
        ];
        let rows = [
            ("web-7d4b9c8f6d-abcde", "1/1", "Running", "2d"),
            ("worker-5f6g7h-xyz12", "0/1", "Pending", "14m"),
            ("cron-28391-qq", "0/1", "Completed", "3h"),
            ("api-6c5d4e-r2d2", "2/2", "Running", "9d"),
            ("db-0", "1/1", "Running", "41d"),
            ("cache-7f8e9d-c3po", "1/1", "Running", "9d"),
        ];
        for (i, (a, b, c, d)) in rows.iter().enumerate() {
            let y = 34.0 + 24.0 * i as f64;
            lines.push(at(a, 10.0, y));
            if i == 0 {
                lines.push(at(&format!("{b}     {c}"), 200.0, y));
            } else {
                lines.push(at(b, 200.0, y));
                lines.push(at(c, 264.0, y));
            }
            lines.push(at(d, 400.0, y));
        }
        lines
    }

    /// An invoice whose description cell wraps onto a second line.
    pub fn invoice_wrapped() -> Vec<RecognizedLine> {
        vec![
            at("Item", 10.0, 10.0),
            at("Description", 100.0, 10.0),
            at("Qty", 400.0, 10.0),
            right("Price", 520.0, 10.0),
            at("A-100", 10.0, 50.0),
            at("Walnut desk, oiled", 100.0, 50.0),
            at("1", 400.0, 50.0),
            right("420.00", 520.0, 50.0),
            // The wrap: 18 px below its row, where rows are 40 px apart.
            at("finish, 140 cm", 100.0, 68.0),
            at("B-220", 10.0, 90.0),
            at("Lamp", 100.0, 90.0),
            at("2", 400.0, 90.0),
            right("35.00", 520.0, 90.0),
            at("C-310", 10.0, 130.0),
            at("Chair", 100.0, 130.0),
            at("4", 400.0, 130.0),
            right("60.00", 520.0, 130.0),
        ]
    }

    /// The spreadsheet photographed a degree or so off square: each column is 3 px lower
    /// than the one to its left.
    pub fn skewed() -> Vec<RecognizedLine> {
        spreadsheet()
            .into_iter()
            .map(|mut l| {
                l.bounds.y += l.bounds.x / 200.0 * 3.0;
                l
            })
            .collect()
    }

    /// A screenshot of a paragraph: one wide line after another.
    pub fn paragraph() -> Vec<RecognizedLine> {
        [
            "The quick brown fox jumps over the lazy dog, and then",
            "it keeps running through the field until the sun sets",
            "behind the hills where nobody has been for a long time",
            "and the story ends there, as all good stories should.",
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| at(t, 10.0, 10.0 + 22.0 * i as f64))
        .collect()
    }

    /// A window's chrome: a menu bar and a few scattered buttons.
    pub fn scattered_ui() -> Vec<RecognizedLine> {
        vec![
            at("File", 10.0, 5.0),
            at("Edit", 60.0, 5.0),
            at("View", 110.0, 5.0),
            at("Untitled document", 300.0, 200.0),
            at("Cancel", 400.0, 500.0),
            at("OK", 480.0, 500.0),
        ]
    }

    /// Two columns of prose, as a magazine screenshot reads.
    pub fn two_column_prose() -> Vec<RecognizedLine> {
        let left = [
            "Rivers carry the mountains down to the sea",
            "one grain at a time over many thousands",
            "of years without anyone noticing it at all",
        ];
        let right = [
            "and the sea gives some of it back again as",
            "sand on beaches where children build towers",
            "that the next tide takes away before night",
        ];
        let mut lines = Vec::new();
        for i in 0..3 {
            let y = 10.0 + 22.0 * i as f64;
            lines.push(at(left[i], 10.0, y));
            lines.push(at(right[i], 400.0, y));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    fn cells(table: &Table) -> Vec<Vec<&str>> {
        table
            .rows()
            .iter()
            .map(|row| row.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn a_spreadsheet_screenshot_rebuilds_cell_for_cell() {
        let found = reconstruct(&spreadsheet()).unwrap();
        assert!(found.confidence >= 0.9, "{}", found.confidence);
        assert!(found.table.has_header());
        assert_eq!(
            cells(&found.table),
            [
                ["Name", "Region", "Units", "Revenue"],
                ["Ann Lee", "North", "12", "1,204.50"],
                ["Bob Kim", "South", "7", "880.00"],
                ["Chloé Martin", "East", "140", "15,320.75"],
                ["山田 太郎", "West", "3", "99.90"],
                ["Dee", "North", "45", "4,050.00"],
            ]
        );
    }

    #[test]
    fn a_statement_loses_its_title_and_footer_and_keeps_an_empty_amount_empty() {
        let found = reconstruct(&statement()).unwrap();
        assert_eq!(
            cells(&found.table),
            [
                ["Date", "Description", "Amount", "Balance"],
                ["01 Oct", "Opening balance", "", "2,000.00"],
                ["03 Oct", "Coffee at Blue Bottle", "-4.50", "1,995.50"],
                ["15 Oct", "Salary ACME Corp", "3,200.00", "5,195.50"],
                ["28 Oct", "Rent", "-1,500.00", "3,695.50"],
            ]
        );
    }

    #[test]
    fn a_line_the_recogniser_merged_across_two_columns_is_split_by_its_words() {
        let found = reconstruct(&kubectl_merged()).unwrap();
        assert_eq!(
            cells(&found.table),
            [
                ["NAME", "READY", "STATUS", "AGE"],
                ["web-7d4b9c8f6d-abcde", "1/1", "Running", "2d"],
                ["worker-5f6g7h-xyz12", "0/1", "Pending", "14m"],
                ["cron-28391-qq", "0/1", "Completed", "3h"],
                ["api-6c5d4e-r2d2", "2/2", "Running", "9d"],
                ["db-0", "1/1", "Running", "41d"],
                ["cache-7f8e9d-c3po", "1/1", "Running", "9d"],
            ]
        );
    }

    #[test]
    fn a_wrapped_cell_is_joined_into_the_row_above() {
        let found = reconstruct(&invoice_wrapped()).unwrap();
        assert_eq!(
            cells(&found.table),
            [
                ["Item", "Description", "Qty", "Price"],
                ["A-100", "Walnut desk, oiled finish, 140 cm", "1", "420.00"],
                ["B-220", "Lamp", "2", "35.00"],
                ["C-310", "Chair", "4", "60.00"],
            ]
        );
    }

    #[test]
    fn a_photo_a_little_off_square_still_lines_up() {
        let found = reconstruct(&skewed()).unwrap();
        assert_eq!(found.table, reconstruct(&spreadsheet()).unwrap().table);
    }

    #[test]
    fn prose_scattered_labels_and_too_little_are_never_a_table() {
        assert_eq!(reconstruct(&paragraph()), None, "a paragraph");
        assert_eq!(reconstruct(&scattered_ui()), None, "a window's chrome");
        assert_eq!(reconstruct(&two_column_prose()), None, "two columns of prose");
        assert_eq!(reconstruct(&[]), None);
        assert_eq!(reconstruct(&[at("one line", 0.0, 0.0)]), None);
        assert_eq!(reconstruct(&spreadsheet()[..3]), None, "three boxes");
    }

    #[test]
    fn nonsense_geometry_is_ignored_rather_than_trusted() {
        let mut lines = spreadsheet();
        lines.push(RecognizedLine {
            text: "ghost".into(),
            bounds: Rect::new(f64::NAN, 0.0, 10.0, 10.0),
            confidence: 1.0,
        });
        lines.push(RecognizedLine {
            text: "flat".into(),
            bounds: Rect::new(10.0, 10.0, 0.0, 0.0),
            confidence: 1.0,
        });
        assert_eq!(reconstruct(&lines).unwrap().table, reconstruct(&spreadsheet()).unwrap().table);
    }

    #[test]
    fn a_doubtful_recogniser_lowers_the_score() {
        let sure = reconstruct(&spreadsheet()).unwrap().confidence;
        let doubtful: Vec<RecognizedLine> = spreadsheet()
            .into_iter()
            .map(|mut l| {
                l.confidence = 0.3;
                l
            })
            .collect();
        assert!(reconstruct(&doubtful).unwrap().confidence < sure);
    }

    fn close(a: Rect, b: Rect) -> bool {
        [(a.x, b.x), (a.y, b.y), (a.width, b.width), (a.height, b.height)]
            .iter()
            .all(|(p, q)| (p - q).abs() < 1e-9)
    }

    #[test]
    fn vision_s_normalised_bottom_left_rects_become_top_left_pixels() {
        // The top-left quarter of a 400×200 image, as Vision reports it.
        assert!(close(from_normalized(0.0, 0.5, 0.5, 0.5, 400, 200), Rect::new(0.0, 0.0, 200.0, 100.0)));
        // A strip along the bottom.
        assert!(close(from_normalized(0.25, 0.0, 0.5, 0.1, 1000, 500), Rect::new(250.0, 450.0, 500.0, 50.0)));
        // The whole image.
        assert!(close(from_normalized(0.0, 0.0, 1.0, 1.0, 640, 480), Rect::new(0.0, 0.0, 640.0, 480.0)));
    }

    #[test]
    fn fixtures_through_vision_s_coordinates_and_back_rebuild_the_same_table() {
        // What the macOS recogniser does to every observation: normalise (as Vision reports),
        // then `from_normalized` with the image's pixel size.
        let (width, height) = (600u32, 220u32);
        let through: Vec<RecognizedLine> = spreadsheet()
            .into_iter()
            .map(|mut l| {
                let b = l.bounds;
                let (nx, nw) = (b.x / f64::from(width), b.width / f64::from(width));
                let (nh, ny) = (b.height / f64::from(height), 1.0 - (b.y + b.height) / f64::from(height));
                l.bounds = from_normalized(nx, ny, nw, nh, width, height);
                l
            })
            .collect();
        assert_eq!(reconstruct(&through).unwrap().table, reconstruct(&spreadsheet()).unwrap().table);
    }

    #[test]
    fn the_pixel_size_of_an_image_is_read_from_its_header() {
        let mut png = std::io::Cursor::new(Vec::new());
        ::image::RgbaImage::new(3, 2).write_to(&mut png, ::image::ImageFormat::Png).unwrap();
        assert_eq!(image_pixel_size(png.get_ref()), Some((3, 2)));
        assert_eq!(image_pixel_size(b"not an image"), None);
    }

    #[test]
    fn the_fake_recogniser_plays_its_lines_back() {
        let fake = FakeRecognizer { lines: spreadsheet() };
        assert_eq!(fake.recognize(b"\x89PNG").unwrap(), spreadsheet());
    }
}
