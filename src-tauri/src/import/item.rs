//! What a reader of another clipboard manager's history yields, before anything is written.
//!
//! Every reader (`maccy`, `clipy`, `flycut`) turns its own rows into these, and `run` takes them to
//! the capture pipeline through a [`Snapshot`](super::snapshot::Snapshot). Nothing here knows any
//! one source's format.

use crate::platform::AppInfo;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::time::SystemTime;
use ts_rs::TS;

/// The clipboard managers Dibs imports from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ImportSource {
    Maccy,
    Clipy,
    Flycut,
}

impl ImportSource {
    pub const ALL: [ImportSource; 3] = [ImportSource::Maccy, ImportSource::Clipy, ImportSource::Flycut];

    /// What `meta.imported.from` says, and the wire name.
    pub fn key(self) -> &'static str {
        match self {
            ImportSource::Maccy => "maccy",
            ImportSource::Clipy => "clipy",
            ImportSource::Flycut => "flycut",
        }
    }

    /// The app's own name, as Settings shows it.
    pub fn name(self) -> &'static str {
        match self {
            ImportSource::Maccy => "Maccy",
            ImportSource::Clipy => "Clipy",
            ImportSource::Flycut => "Flycut",
        }
    }
}

/// One flavour of an item as the source stored it: its type, its length, and its bytes — `None`
/// when they were not read, because the type was not cleared by the gate or is past its ceiling.
pub struct SourceFlavor {
    pub uti: String,
    pub len: u64,
    pub bytes: Option<Vec<u8>>,
}

/// One item of another app's history.
pub struct SourceItem {
    /// In the order the source kept them, which is the order a pasteboard would list them.
    pub flavors: Vec<SourceFlavor>,
    /// Types the source recorded with no data behind them — Clipy keeps
    /// `org.nspasteboard.ConcealedType` this way. Listed after the flavours, so the gate sees them.
    pub declared: Vec<String>,
    /// `file://` URLs, one per file, when the item was a copy of several files.
    pub files: Vec<String>,
    pub app: Option<AppInfo>,
    pub first_copied: SystemTime,
    pub last_copied: SystemTime,
    pub copies: u32,
    pub pinned: bool,
    /// Maccy's pin key: the ⌥ letter the pin answers to.
    pub pin_letter: Option<char>,
}

impl SourceItem {
    /// The type list a pasteboard holding this item would give: the flavours' types, then the
    /// declared ones, each once. What the gate decides on — by the reader before it reads a byte,
    /// and by the pipeline again — so both see the same list.
    pub fn types(&self) -> Vec<String> {
        let mut types: Vec<String> = Vec::with_capacity(self.flavors.len() + self.declared.len());
        for uti in self.flavors.iter().map(|f| &f.uti).chain(self.declared.iter()) {
            if !types.contains(uti) {
                types.push(uti.clone());
            }
        }
        types
    }
}

/// A snippet another app kept (Clipy's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSnippet {
    pub title: String,
    pub body: String,
}

/// Why a reader yields no item for a row. Counted, never described — what the row held is the
/// other app's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// A row the reader could not make an item of: a time that is not a number, say.
    Row,
    /// A text longer than [`MAX_IMPORT_TEXT_BYTES`], refused before it was read.
    TooLarge,
}

/// The most plain text an import reads of one item: 64 MiB. Capture reads the pasteboard's text
/// whole (DIBS-065), because what is on the pasteboard is what the user copied; a file is only what
/// some app wrote, and a damaged or hostile one could make one row the whole of memory. Far past any
/// text a person copies.
pub const MAX_IMPORT_TEXT_BYTES: u64 = 64 * 1024 * 1024;

pub type ReadItem = Result<SourceItem, Unreadable>;

/// Which of an item's types a reader may read, and at most how many bytes of each: asked with the
/// item's type list ([`SourceItem::types`]) and its app's bundle id **before a byte is read**.
/// `import::run::cleared` answers it with the capture gate itself, so a password Clipy kept marked
/// as concealed is never read out of Clipy's file, as one on the pasteboard is never read (spec §7.1,
/// §1.3). One it kept unmarked is not caught: Apple's Passwords marks nothing, the gate refuses its
/// copies by their app, and Clipy records no app (`bundle_id` is `None`), so it is read and brought
/// like any text — as is a copy from an app on `clipboard.ignoredApps` (findings F6-1, F3-1).
pub type Cleared<'a> = dyn Fn(&[String], Option<&str>) -> Vec<(String, u64)> + 'a;

/// Whether a reader reads a flavour of `len` bytes that the gate cleared with `bound`: within it,
/// yes; past it, no — the pipeline measures it and refuses or sheds it, as it does a copy's. Except
/// plain text, which the pipeline reads whole and never measures (DIBS-065): past its bound the item
/// is refused here, unread, as [`Unreadable::TooLarge`].
pub fn read_within(uti: &str, len: u64, bound: u64) -> Result<bool, Unreadable> {
    if crate::platform::FlavorRead::fits(len, bound) {
        Ok(true)
    } else if uti == crate::capture::classify::UTI_TEXT {
        Err(Unreadable::TooLarge)
    } else {
        Ok(false)
    }
}

/// Which of an item's file-URL rows, `(row, length)` in order, a reader reads: each measured before
/// it is read, and no more than `bound` bytes of them all together — the gate's bound for
/// `public.file-url`, which is also what the pipeline lists of them (`Clipboard::file_urls`). Every
/// one used to be read whole, past that bound, and the rows are the other app's to have written: a
/// damaged or hostile database could make one item the whole of memory (finding F3-8). The first
/// that does not fit ends the list, as `Snapshot::file_urls` ends it.
pub fn file_rows_within(rows: Vec<(i64, u64)>, bound: u64) -> Vec<i64> {
    let mut left = bound;
    rows.into_iter()
        .map_while(|(row, len)| {
            let fits = len <= left;
            left = left.saturating_sub(len);
            fits.then_some(row)
        })
        .collect()
}

/// The pasteboard type names from before macOS 10.6, and what they are now. Old Maccy and Clipy
/// histories carry them, and the gate, the enabled-types list and the classifier all speak UTIs.
const LEGACY_TYPES: &[(&str, &str)] = &[
    ("NSStringPboardType", "public.utf8-plain-text"),
    ("NSRTFPboardType", "public.rtf"),
    ("NeXT Rich Text Format v1.0 pasteboard type", "public.rtf"),
    ("NSHTMLPboardType", "public.html"),
    ("Apple HTML pasteboard type", "public.html"),
    ("NSTIFFPboardType", "public.tiff"),
    ("NeXT TIFF v4.0 pasteboard type", "public.tiff"),
    ("Apple PNG pasteboard type", "public.png"),
    ("NSPDFPboardType", "com.adobe.pdf"),
    ("Apple PDF pasteboard type", "com.adobe.pdf"),
    ("NSURLPboardType", "public.url"),
    ("Apple URL pasteboard type", "public.url"),
];

/// `raw` as a modern UTI: itself unless it is one of [`LEGACY_TYPES`].
pub fn modern_uti(raw: &str) -> Cow<'_, str> {
    match LEGACY_TYPES.iter().find(|(old, _)| *old == raw) {
        Some((_, new)) => Cow::Borrowed(new),
        None => Cow::Borrowed(raw),
    }
}

/// The legacy name for a copy of files: a property list of paths, which a reader turns into
/// [`SourceItem::files`].
pub const LEGACY_FILENAMES: &str = "NSFilenamesPboardType";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_rows_are_read_only_within_the_bound_of_them_all() {
        // Finding F3-8: every file-URL row was read whole, though only the first was measured.
        assert_eq!(file_rows_within(vec![(1, 10), (2, 10), (3, 10)], 30), [1, 2, 3]);
        assert_eq!(file_rows_within(vec![(1, 10), (2, 10), (3, 10)], 25), [1, 2], "the third would pass the bound");
        assert_eq!(file_rows_within(vec![(1, 4_000_000_000), (2, 10)], 1_000), Vec::<i64>::new(), "one row past it is never read");
        assert_eq!(file_rows_within(vec![(1, 10)], u64::MAX), [1], "\"no limit\" reads them");
    }

    #[test]
    fn legacy_type_names_are_read_as_their_modern_utis() {
        // An old history's text was `NSStringPboardType`, which no gate or enabled-types list
        // names: kept as it was, every one of those items was "a kind Dibs is set not to record".
        for (old, new) in [
            ("NSStringPboardType", "public.utf8-plain-text"),
            ("NSRTFPboardType", "public.rtf"),
            ("NSHTMLPboardType", "public.html"),
            ("NSTIFFPboardType", "public.tiff"),
            ("NSPDFPboardType", "com.adobe.pdf"),
            ("Apple URL pasteboard type", "public.url"),
        ] {
            assert_eq!(modern_uti(old), new, "{old}");
        }
        assert_eq!(modern_uti("public.png"), "public.png", "a modern name is itself");
    }

    #[test]
    fn the_type_list_is_the_flavours_then_the_declared_types_each_once() {
        let item = SourceItem {
            flavors: vec![
                SourceFlavor { uti: "public.utf8-plain-text".into(), len: 1, bytes: None },
                SourceFlavor { uti: "public.html".into(), len: 1, bytes: None },
            ],
            declared: vec!["org.nspasteboard.ConcealedType".into(), "public.html".into()],
            files: vec![],
            app: None,
            first_copied: SystemTime::UNIX_EPOCH,
            last_copied: SystemTime::UNIX_EPOCH,
            copies: 1,
            pinned: false,
            pin_letter: None,
        };

        assert_eq!(
            item.types(),
            ["public.utf8-plain-text", "public.html", "org.nspasteboard.ConcealedType"]
        );
    }
}
