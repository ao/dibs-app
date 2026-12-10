//! Paste as structure (`actions::structure`): every table reader over whatever a clip holds — its
//! text, and an HTML flavour beside it — then every writer over whatever they read.
//!
//! The readers take another application's bytes on a ⌥↵ or a → panel (and `list_actions` asks
//! `applies_to` on every selection), so the re-check's quadratic nesting and the rowspan bomb are
//! the shape of what this is for.
//!
//! Properties:
//! - it never panics and always returns promptly (the fuzzer's timeout and RSS limit are the
//!   bound);
//! - it is a function: the same clip reads as the same table, and each conversion is the same;
//! - a preview stays within `PREVIEW_MAX_BYTES` and never claims more rows or columns than the
//!   table has.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::structure::{convert, preview, table_for, Format, PREVIEW_MAX_BYTES};

const FORMATS: [Format; 6] = [
    Format::Markdown,
    Format::Csv,
    Format::Tsv,
    Format::Json,
    Format::JsonStrings,
    Format::Aligned,
];

fuzz_target!(|data: &[u8]| {
    // The first byte says where the text ends and an HTML flavour begins; 0 is no HTML.
    let Some((&split, rest)) = data.split_first() else { return };
    let at = (usize::from(split) * rest.len() / 255).min(rest.len());
    let (text, html) = rest.split_at(at);
    let text = String::from_utf8_lossy(text);
    let html = String::from_utf8_lossy(html);
    let html = (split != 0 && !html.is_empty()).then_some(html.as_ref());

    let found = table_for(&text, html);
    assert_eq!(found.is_ok(), table_for(&text, html).is_ok(), "two readings of one clip");
    let Ok(found) = found else { return };
    for format in FORMATS {
        let out = convert(&found.table, format);
        assert_eq!(convert(&found.table, format), out, "{format:?} converted twice, two ways");
        let shown = preview(&found, format);
        assert!(shown.text.len() <= PREVIEW_MAX_BYTES, "{format:?}: a {} byte preview", shown.text.len());
        assert!(shown.columns <= found.table.width() && shown.rows <= found.table.height(), "{shown:?}");
    }
});
