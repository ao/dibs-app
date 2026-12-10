//! One item of another app's history, as a pasteboard the capture pipeline can read.
//!
//! The importer does not decide what to keep: it hands each item to `capture::record_import` as
//! the pasteboard it would have been, and the gate, the ceilings, the patterns and the dedupe are
//! capture's own. This is that pasteboard. It holds what the reader read and nothing else; it is
//! never the system pasteboard, which is only asked to rebuild a TIFF, as a copy's check asks it.

use super::item::SourceItem;
use crate::platform::{AppInfo, Clipboard, FileUrls, FlavorRead, FocusedApp, PlatformError, Result, MAX_FILE_URLS};

/// [`SourceItem`] as a [`Clipboard`].
pub struct Snapshot<'a> {
    pub item: &'a SourceItem,
    /// The real pasteboard, for [`Clipboard::tiff_from_png`] alone: step 5b judges a screenshot's
    /// TIFF by what AppKit rebuilds from its PNG, and an import is judged the same way.
    pub rebuild: &'a dyn Clipboard,
}

impl Clipboard for Snapshot<'_> {
    /// Never moves: nothing writes to a snapshot, so the pipeline's "the pasteboard changed while
    /// it was read" can never fire for an import.
    fn change_count(&self) -> u64 {
        1
    }

    fn types(&self) -> Vec<String> {
        self.item.types()
    }

    /// The bytes the reader read, when they fit `max_bytes` — the same [`FlavorRead::fits`] the
    /// macOS pasteboard decides by. A flavour the reader left unread (not cleared, or past its
    /// ceiling) is only its length.
    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
        match self.item.flavors.iter().find(|f| f.uti == uti) {
            None => FlavorRead::Absent,
            Some(flavor) => match &flavor.bytes {
                Some(bytes) if FlavorRead::fits(bytes.len() as u64, max_bytes) => FlavorRead::Bytes(bytes.clone()),
                _ => FlavorRead::TooLarge { bytes: flavor.len },
            },
        }
    }

    fn replace_contents(&self, _flavors: &[(String, Vec<u8>)]) -> Result<()> {
        Err(PlatformError::Failed("an imported item is not a pasteboard anything writes to".into()))
    }

    fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> Result<Vec<u8>> {
        self.rebuild.tiff_from_png(png, profile)
    }

    /// The item's files, held to `max_bytes` of URL and [`MAX_FILE_URLS`] of them, as the macOS
    /// pasteboard holds a copy of many files.
    fn file_urls(&self, max_bytes: u64) -> FileUrls {
        let mut left = max_bytes;
        let urls: Vec<String> = self
            .item
            .files
            .iter()
            .take(MAX_FILE_URLS)
            .take_while(|url| {
                let len = url.len() as u64;
                let fits = len <= left;
                left = left.saturating_sub(len);
                fits
            })
            .cloned()
            .collect();
        FileUrls { urls, items: self.item.files.len() }
    }
}

/// The app an imported item was copied from, as the "frontmost app" the gate's app lists ask about.
pub struct SourceApp(pub Option<AppInfo>);

impl FocusedApp for SourceApp {
    fn frontmost(&self) -> Option<AppInfo> {
        self.0.clone()
    }

    fn selected_text(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::item::SourceFlavor;
    use crate::platform::fake::FakeClipboard;
    use std::time::SystemTime;

    fn item(flavors: Vec<SourceFlavor>, declared: &[&str]) -> SourceItem {
        SourceItem {
            flavors,
            declared: declared.iter().map(|s| (*s).to_owned()).collect(),
            files: vec![],
            app: None,
            first_copied: SystemTime::UNIX_EPOCH,
            last_copied: SystemTime::UNIX_EPOCH,
            copies: 1,
            pinned: false,
            pin_letter: None,
        }
    }

    #[test]
    fn the_snapshot_reads_within_the_bound_and_only_measures_past_it() {
        // The bound is the pipeline's per-type ceiling. Past it a pasteboard hands over a length
        // and no bytes, and a snapshot must refuse what the pasteboard refuses (§1.5's corollary).
        let item = item(
            vec![
                SourceFlavor { uti: "public.png".into(), len: 10, bytes: Some(vec![7; 10]) },
                SourceFlavor { uti: "public.tiff".into(), len: 3_000_000, bytes: None },
            ],
            &[],
        );
        let rebuild = FakeClipboard::new();
        let snapshot = Snapshot { item: &item, rebuild: &rebuild };

        assert_eq!(snapshot.read_at_most("public.png", 10), FlavorRead::Bytes(vec![7; 10]));
        assert_eq!(snapshot.read_at_most("public.png", 9), FlavorRead::TooLarge { bytes: 10 });
        assert_eq!(snapshot.read_at_most("public.tiff", u64::MAX), FlavorRead::TooLarge { bytes: 3_000_000 });
        assert_eq!(snapshot.read_at_most("public.html", u64::MAX), FlavorRead::Absent);
    }

    #[test]
    fn the_snapshot_never_writes_the_pasteboard() {
        let item = item(vec![], &[]);
        let rebuild = FakeClipboard::new();
        let snapshot = Snapshot { item: &item, rebuild: &rebuild };
        let before = rebuild.change_count();

        assert!(snapshot.replace_contents(&[("public.utf8-plain-text".into(), b"x".to_vec())]).is_err());
        assert_eq!(rebuild.change_count(), before, "the real pasteboard was written");
        assert_eq!(snapshot.change_count(), 1);
    }

    #[test]
    fn the_snapshot_lists_declared_types_after_its_flavours() {
        // Clipy keeps a password's `ConcealedType` as a type with no data. Left out of the list,
        // the gate saw plain text, and the password was stored.
        let item = item(
            vec![SourceFlavor { uti: "public.utf8-plain-text".into(), len: 7, bytes: Some(b"hunter2".to_vec()) }],
            &["org.nspasteboard.ConcealedType"],
        );
        let rebuild = FakeClipboard::new();

        assert_eq!(
            Snapshot { item: &item, rebuild: &rebuild }.types(),
            ["public.utf8-plain-text", "org.nspasteboard.ConcealedType"]
        );
    }

    #[test]
    fn a_copy_of_many_files_lists_them_within_the_bound_and_counts_them_all() {
        let mut item = item(vec![], &[]);
        item.files = (0..1_500).map(|i| format!("file:///tmp/f{i}")).collect();
        let rebuild = FakeClipboard::new();
        let snapshot = Snapshot { item: &item, rebuild: &rebuild };

        let all = snapshot.file_urls(u64::MAX);
        assert_eq!(all.urls.len(), MAX_FILE_URLS);
        assert_eq!(all.items, 1_500);
        let bounded = snapshot.file_urls(30);
        assert_eq!(bounded.urls, ["file:///tmp/f0", "file:///tmp/f1"]);
    }
}
