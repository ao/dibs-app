//! The links to a clip, a note and an attached file, spelled the same on both sides of the IPC.
//!
//! Rust writes them into what Ask is handed and keeps, and reads them back for the privacy sweeps
//! (`dibs_lib::links`); the web view writes them into a question and turns an answer's into
//! citation chips (`src/surfaces/ask/links.ts`). Each side has one home for them, and this holds the
//! two homes to each other: a prefix spelled one way on one side and another on the other is a
//! citation that draws as a blocked link, or a hidden clip's link that a sweep cannot find.

use dibs_lib::links;
use std::path::Path;

/// Catches a prefix changed on one side only — the scheme moved at 0.5.1, and the web view's copy
/// is the one no Rust build would notice going stale.
#[test]
fn the_web_view_spells_every_link_as_rust_does() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/surfaces/ask/links.ts");
    let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
    for (name, prefix) in [("CLIP_LINK", links::CLIP), ("NOTE_LINK", links::NOTE), ("FILE_LINK", links::FILE)] {
        let line = format!("export const {name} = '{prefix}';");
        assert!(source.contains(&line), "links.ts does not say {line}");
    }
}
