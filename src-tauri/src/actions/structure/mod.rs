//! Paste as structure — design `2026-10-27-dibs-next-design.md`, G6.
//!
//! A table copied as text — from Excel, Numbers or Sheets (TSV), an export (CSV), a
//! Markdown answer, psql or mysql, a terminal (`ps`, `kubectl get`), a web page (the
//! `public.html` flavour) or a JSON array — converts to a Markdown table, CSV, TSV, JSON
//! or fixed-width text. A table in a picture does too, through a text recogniser.
//! Deterministic first: the user's own AI provider is asked only for what no reader here
//! can settle, only when AI is on, and its answer is used only if it parses as a table
//! whose values are in the clip.
//!
//! | File | Holds |
//! |---|---|
//! | `table.rs` | The [`Table`] every reader produces and every writer consumes. |
//! | `delimited.rs` · `markdown.rs` · `aligned.rs` · `html.rs` · `json.rs` | One format each: a reader, and (but for HTML) a writer. Pure functions. |
//! | `detect.rs` | Which reader, scored — and the NEVER/ALWAYS corpora that hold it to account. |
//! | `image.rs` | Rows and columns rebuilt from a recogniser's line boxes; the [`TextRecognizer`] seam. |
//! | `ai.rs` | The fallback: the prompt, and the check an answer must pass. |
//! | `verbs.rs` | The → panel verbs over all of the above. |
//!
//! Nothing here touches the database, the clipboard or the network. The verbs are handed
//! readers for a clip's HTML and image, and an asker for the model, by whoever builds the
//! registry — the same bargain `actions::save` makes.

pub mod ai;
pub mod aligned;
pub mod delimited;
pub mod detect;
pub mod html;
pub mod image;
pub mod json;
pub mod markdown;
pub mod table;
pub mod verbs;
mod width;

pub use detect::{Detection, Source};
pub use image::{FakeRecognizer, RecognizedLine, TextRecognizer};
pub use table::Table;
pub use verbs::{all, Deps, HtmlReader};

use super::ActionError;

/// The largest text this converts. Past it the clip is a database dump rather than a
/// table someone means to paste, and every conversion below is linear but not free.
pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// What a table can be converted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Markdown,
    Csv,
    Tsv,
    /// An array of objects, numbers and booleans typed where unambiguous.
    Json,
    /// The same, every value a string.
    JsonStrings,
    /// Fixed-width columns of spaces.
    Aligned,
}

impl Format {
    /// Every format, in the order the "Paste as…" preview offers them.
    pub const ALL: [Format; 6] = [
        Format::Markdown,
        Format::Csv,
        Format::Tsv,
        Format::Json,
        Format::JsonStrings,
        Format::Aligned,
    ];

    /// The wire name: `structure_preview`'s argument, and the suffix of a view name.
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Markdown => "markdown",
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::JsonStrings => "jsonStrings",
            Format::Aligned => "aligned",
        }
    }

    pub fn from_wire(name: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|f| f.as_str() == name)
    }

    /// The noun in a verb's title: "Copy as {label}".
    pub fn label(self) -> &'static str {
        match self {
            Format::Markdown => "Markdown table",
            Format::Csv => "CSV",
            Format::Tsv => "TSV",
            Format::Json => "JSON",
            Format::JsonStrings => "JSON, all values as text",
            Format::Aligned => "aligned columns",
        }
    }
}

/// Write `table` as `format`.
pub fn convert(table: &Table, format: Format) -> String {
    match format {
        Format::Markdown => markdown::write(table),
        Format::Csv => delimited::write(table, ','),
        Format::Tsv => delimited::write(table, '\t'),
        Format::Json => json::write(table, true),
        Format::JsonStrings => json::write(table, false),
        Format::Aligned => aligned::write(table),
    }
}

/// The table in a clip, from its full text and — when it has one — its HTML flavour.
///
/// The HTML wins when it holds a data table at least as wide as the one in the text. It is
/// the better record of the same table: a browser's plain text of a table with a line
/// break in a cell splits that row in two, where the HTML keeps it in its `<td>`. The
/// text wins otherwise — a page whose HTML holds only a small layout table, beside text
/// that is the real TSV.
///
/// Errors say what is wrong with the clip and never quote it.
pub fn table_for(text: &str, html: Option<&str>) -> Result<Detection, ActionError> {
    if text.len() > MAX_INPUT_BYTES {
        return Err(ActionError::Input(format!(
            "This clip is too large to convert — over {} MB.",
            MAX_INPUT_BYTES / (1024 * 1024)
        )));
    }
    // Scored by its shape (`html::best_table`): Gmail's and Hacker News's layout tables are
    // refused there, and the text then speaks for the clip.
    let from_html = html
        .filter(|h| html::mentions_table(h))
        .and_then(html::best_table)
        .map(|(table, confidence)| Detection {
            table,
            source: Source::Html,
            confidence,
        });
    let from_text = detect::detect(text, false).and_then(|d| {
        // Detection judged a sample; the conversion reads it all.
        if text.len() > detect::SAMPLE_BYTES {
            let table = detect::parse_as(text, d.source)?;
            Some(Detection { table, ..d })
        } else {
            Some(d)
        }
    });
    match (from_html, from_text) {
        (Some(h), Some(t)) if h.table.width() >= t.table.width() => Ok(h),
        (_, Some(t)) => Ok(t),
        (Some(h), None) => Ok(h),
        (None, None) => Err(ActionError::Input("No table found in this clip.".to_owned())),
    }
}

/// How many rows a preview converts. Enough to see the shape; the paste converts all.
pub const PREVIEW_ROWS: usize = 200;

/// How much converted text a preview carries.
pub const PREVIEW_MAX_BYTES: usize = 16 * 1024;

/// What the "Paste as…" preview shows: the start of the converted text and what it is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub format: &'static str,
    pub text: String,
    /// The text is the start of the conversion, not all of it.
    pub truncated: bool,
    /// Data rows — the header is not counted.
    pub rows: usize,
    pub columns: usize,
    pub header: bool,
    /// Which reader found the table (`detect::Source::as_str`).
    pub source: &'static str,
}

/// The preview of `detection` as `format`.
pub fn preview(detection: &Detection, format: Format) -> Preview {
    let table = &detection.table;
    let keep = PREVIEW_ROWS + usize::from(table.has_header());
    let mut truncated = table.height() > keep;
    let text = if truncated {
        let head = Table::new(table.rows()[..keep].to_vec(), table.has_header())
            .expect("a prefix of a table of two or more rows is a table");
        convert(&head, format)
    } else {
        convert(table, format)
    };
    let text = if text.len() > PREVIEW_MAX_BYTES {
        truncated = true;
        let mut end = PREVIEW_MAX_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let end = text[..end].rfind('\n').unwrap_or(end);
        text[..end].to_owned()
    } else {
        text
    };
    Preview {
        format: format.as_str(),
        text,
        truncated,
        rows: table.body_len(),
        columns: table.width(),
        header: table.has_header(),
        source: detection.source.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = "Name\tQty\tPrice\nTea\t3\t4.50\nCoffee\t12\t3.20";

    #[test]
    fn one_table_converts_to_every_format() {
        let d = table_for(SHEET, None).unwrap();
        assert_eq!(
            convert(&d.table, Format::Markdown),
            "| Name   | Qty | Price |\n| ------ | --: | ----: |\n| Tea    |   3 |  4.50 |\n| Coffee |  12 |  3.20 |"
        );
        assert_eq!(convert(&d.table, Format::Csv), "Name,Qty,Price\nTea,3,4.50\nCoffee,12,3.20");
        assert_eq!(convert(&d.table, Format::Tsv), SHEET);
        assert!(convert(&d.table, Format::Json).contains("\"Qty\": 12"));
        assert!(convert(&d.table, Format::JsonStrings).contains("\"Qty\": \"12\""));
        assert_eq!(convert(&d.table, Format::Aligned), "Name    Qty  Price\nTea       3   4.50\nCoffee   12   3.20");
    }

    #[test]
    fn every_format_round_trips_through_its_own_reader() {
        let d = table_for(SHEET, None).unwrap();
        for format in [Format::Markdown, Format::Csv, Format::Tsv, Format::Json, Format::JsonStrings, Format::Aligned] {
            let text = convert(&d.table, format);
            let back = table_for(&text, None).unwrap_or_else(|e| panic!("{format:?}: {e}\n{text}"));
            assert_eq!(back.table.rows(), d.table.rows(), "{format:?}\n{text}");
        }
    }

    #[test]
    fn wire_names_are_stable_and_parse_back() {
        let names: Vec<&str> = Format::ALL.iter().map(|f| f.as_str()).collect();
        assert_eq!(names, ["markdown", "csv", "tsv", "json", "jsonStrings", "aligned"]);
        for f in Format::ALL {
            assert_eq!(Format::from_wire(f.as_str()), Some(f));
        }
        assert_eq!(Format::from_wire("xml"), None);
    }

    #[test]
    fn the_html_flavour_wins_when_it_holds_the_same_table_better() {
        // Chrome's plain text of a table whose cell has a line break: the row splits.
        let text = "Item\tNotes\nWidget\tfirst\nsecond\nGadget\tok";
        let html = "<table><tr><td>Item</td><td>Notes</td></tr><tr><td>Widget</td><td>first<br>second</td></tr><tr><td>Gadget</td><td>ok</td></tr></table>";
        let d = table_for(text, Some(html)).unwrap();
        assert_eq!(d.source, Source::Html);
        assert_eq!(d.table.rows()[1], ["Widget", "first\nsecond"]);
    }

    #[test]
    fn the_text_wins_over_html_with_a_narrower_table() {
        let html = "<table><tr><td>a</td><td>b</td></tr><tr><td>1</td><td>2</td></tr></table>";
        let d = table_for(SHEET, Some(html)).unwrap();
        assert_eq!(d.source, Source::Tsv);
        let d = table_for(SHEET, Some("<p>no table</p>")).unwrap();
        assert_eq!(d.source, Source::Tsv);
    }

    #[test]
    fn html_alone_is_enough_when_the_text_is_no_table() {
        let html = "<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>";
        assert_eq!(table_for("a b 1 2", Some(html)).unwrap().source, Source::Html);
    }

    #[test]
    fn no_table_and_too_large_are_errors_that_do_not_quote_the_clip() {
        let err = table_for("my password is hunter2", None).unwrap_err();
        assert!(!err.to_string().contains("hunter2"));
        let huge = "a\tb\n".repeat(MAX_INPUT_BYTES / 4 + 1);
        let err = table_for(&huge, None).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
    }

    #[test]
    fn a_long_table_previews_its_start_and_says_how_many_rows_there_are() {
        let mut csv = String::from("id,name\n");
        for i in 0..5_000 {
            csv.push_str(&format!("{i},name {i}\n"));
        }
        let d = table_for(&csv, None).unwrap();
        let p = preview(&d, Format::Markdown);
        assert!(p.truncated);
        assert_eq!((p.rows, p.columns, p.header, p.source), (5_000, 2, true, "csv"));
        assert!(p.text.len() <= PREVIEW_MAX_BYTES);
        assert!(p.text.lines().count() <= PREVIEW_ROWS + 2);
        let small = preview(&table_for(SHEET, None).unwrap(), Format::Csv);
        assert!(!small.truncated);
        assert_eq!(small.text, "Name,Qty,Price\nTea,3,4.50\nCoffee,12,3.20");
    }

    #[test]
    fn the_preview_serialises_in_the_shape_the_panel_reads() {
        let p = preview(&table_for(SHEET, None).unwrap(), Format::Tsv);
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "format": "tsv",
                "text": SHEET,
                "truncated": false,
                "rows": 2,
                "columns": 3,
                "header": true,
                "source": "tsv",
            })
        );
    }
}
