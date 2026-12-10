//! `NSPasteboard` access.
//!
//! The one invariant that matters here: [`MacClipboard::types`] never reads
//! clipboard data. See the doc comment on it.
//!
//! ## Every call drains its own autorelease pool
//!
//! Capture runs on tokio worker threads, which never exit and have no
//! autorelease pool of their own, so anything a call here autoreleases would live
//! for the rest of the session. objc2 0.6.4 returns `method_family = none` results
//! through `Retained::retain_autoreleased` (`src/__macro_helpers/retain_semantics.rs:745`),
//! which by its own documentation "can **sometimes** avoid putting the object into
//! the autorelease pool" (`src/rc/retained.rs:441-443`) — so `dataForType:`'s
//! `NSData` sometimes lands in a pool that is never popped. The verifier measured
//! it on a uniquely named pasteboard: six 64 MB reads with no pool grew the process
//! footprint from 130 to 450 MB, and the same reads with a pool per read stayed
//! flat. A "measured, then dropped" 300 MB TIFF was resident for the session.
//!
//! So each method below runs inside [`autoreleasepool`] and copies what it returns
//! into Rust-owned values before the pool drains. `tests/architecture.rs` holds the
//! shape: a method here whose AppKit calls are not inside its pool fails the build.
//!
//! Only the data read was measured to leak. The verifier also ran 100,000
//! `changeCount` and `frontmostApplication` calls on a thread with no pool and the
//! footprint stayed flat, so the pools in `MacClipboard::change_count` and
//! `MacFocusedApp::frontmost` are defensive: they cost a push and a pop, and they keep
//! one rule for every call rather than a list of which ones happen to be safe today.

use crate::platform::{Clipboard, FileUrls, FlavorRead, PlatformError, Result, MAX_FILE_URLS};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};

pub struct MacClipboard;

impl MacClipboard {
    pub fn new() -> Self {
        Self
    }

    fn pasteboard() -> Retained<NSPasteboard> {
        NSPasteboard::generalPasteboard()
    }
}

impl Default for MacClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for MacClipboard {
    fn change_count(&self) -> u64 {
        // `changeCount` is monotonic for the life of the pasteboard server and
        // is the only cheap way to detect a change — macOS has no push
        // notification for clipboard writes. Polled five times a second. The pool
        // is defensive: 100,000 of these with no pool measured flat (module docs),
        // and it keeps the rule the reads need from depending on that staying true.
        autoreleasepool(|_| Self::pasteboard().changeCount().max(0) as u64)
    }

    /// Reads only the pasteboard's *type list*. Never touches data.
    ///
    /// This is load-bearing rather than merely tidy: the capture pipeline calls
    /// this first and drops concealed content before a single byte is read
    /// (spec §7.1). Adding a data read here would silently defeat the product's
    /// privacy guarantee while leaving every test green.
    fn types(&self) -> Vec<String> {
        autoreleasepool(|_| match Self::pasteboard().types() {
            Some(types) => types.iter().map(|t| t.to_string()).collect(),
            None => Vec::new(),
        })
    }

    /// The length is read off the `NSData` **before** `to_vec`, so a flavor the pipeline is
    /// going to drop is never copied into the Rust heap. The transfer from the pasteboard
    /// server has already happened by then — `dataForType:` is the only way to learn the
    /// length, and for promised data it is also what makes the source app produce the bytes —
    /// so this spares the second copy of an over-limit flavor, not the first. The first is
    /// freed when this call's pool drains (module docs), not at the end of the session.
    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
        autoreleasepool(|_| {
            let ns_type = NSString::from_str(uti);
            let Some(data) = Self::pasteboard().dataForType(&ns_type) else {
                return FlavorRead::Absent;
            };
            let len = data.len() as u64;
            if !FlavorRead::fits(len, max_bytes) {
                return FlavorRead::TooLarge { bytes: len };
            }
            FlavorRead::Bytes(data.to_vec())
        })
    }

    fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> Result<()> {
        autoreleasepool(|_| Self::write_in_pool(flavors)).map(|_| ())
    }

    /// The counts for the atomic write: `clearContents`'s return and `changeCount` immediately
    /// after `writeObjects:` publishes the one prepared item. The latter must be exactly one above
    /// the former or `self_write` registers the resulting state as refused.
    fn replace_contents_counted(
        &self,
        flavors: &[(String, Vec<u8>)],
    ) -> Result<std::ops::RangeInclusive<u64>> {
        autoreleasepool(|_| Self::write_in_pool(flavors))
    }

    /// The items' `public.file-url`s, read item by item: `dataForType:` on the pasteboard reads
    /// only the first item that has the type, which made a copy of three files a copy of one.
    ///
    /// At most [`MAX_FILE_URLS`] items are read, and reading stops once the URLs' bytes pass
    /// `max_bytes`: a copy of 50,000 files would otherwise be 50,000 reads on the capture
    /// thread, past the type's ceiling. Each read has its pool, so an item's `NSData` and its
    /// `NSURL`s are freed before the next; the count of items is the array's own.
    fn file_urls(&self, max_bytes: u64) -> FileUrls {
        autoreleasepool(|_| {
            let ns_type = NSString::from_str("public.file-url");
            let Some(items) = Self::pasteboard().pasteboardItems() else {
                return FileUrls::default();
            };
            let (mut urls, mut total, mut full) = (Vec::new(), 0u64, false);
            for item in items.iter().take(MAX_FILE_URLS) {
                autoreleasepool(|_| {
                    let Some(data) = item.dataForType(&ns_type) else {
                        return;
                    };
                    total = total.saturating_add(data.len() as u64);
                    if !FlavorRead::fits(total, max_bytes) {
                        full = true;
                        return;
                    }
                    let text = String::from_utf8_lossy(&data.to_vec()).trim().to_owned();
                    urls.extend(path_url(&text));
                });
                if full {
                    break;
                }
            }
            FileUrls { urls, items: items.count() }
        })
    }

    /// In a pool of its own like every method here: `TIFFRepresentation`'s `NSData` is
    /// autoreleased, this runs on the capture thread for a screenshot's whole TIFF, and the
    /// pool is the difference between that TIFF freed now and resident for the session.
    fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> Result<Vec<u8>> {
        autoreleasepool(|_| super::image::tiff_from_png(png, profile))
    }
}

/// A pasteboard item's file URL as a path URL, or `None` for one that will not parse or names
/// no file. Finder can put a file *reference* URL on the pasteboard (`file:///.file/id=…`, a
/// volume and an inode rather than a path); `filePathURL` is Foundation's own way from one to
/// the other, and a path URL comes back as itself. The fake refuses what this refuses.
///
/// Called inside the caller's autorelease pool: the `NSURL`s it makes are autoreleased.
fn path_url(text: &str) -> Option<String> {
    let url = NSURL::URLWithString(&NSString::from_str(text))?;
    if !url.isFileURL() {
        return None;
    }
    let path_url = url.filePathURL().unwrap_or(url);
    Some(path_url.absoluteString()?.to_string())
}

impl MacClipboard {
    /// Both writes' body. **Inside the caller's autorelease pool** — `replace_contents` and
    /// `replace_contents_counted` each open one around this, which is the shape
    /// `tests/architecture.rs` holds them to.
    ///
    /// All bytes and types are put on one `NSPasteboardItem` before the system pasteboard changes.
    /// `clearContents` followed by one `writeObjects:` therefore cannot leave one Dibs write's
    /// bytes under another write's declaration (R12A-1). The final count must be exactly the one
    /// change after Dibs cleared the board; any other count is registered as refused by
    /// `self_write` rather than associated with this write's provenance.
    fn write_in_pool(flavors: &[(String, Vec<u8>)]) -> Result<std::ops::RangeInclusive<u64>> {
        if flavors.is_empty() {
            return Err(PlatformError::Failed("write called with no flavors".into()));
        }

        let item = NSPasteboardItem::new();
        for (uti, bytes) in flavors {
            let ns_type = NSString::from_str(uti);
            let data = NSData::with_bytes(bytes);
            if !item.setData_forType(&data, &ns_type) {
                return Err(PlatformError::Failed(format!(
                    "macOS would not prepare the clip's {uti} data, so the clipboard was not changed"
                )));
            }
        }

        let pb = Self::pasteboard();
        let cleared = pb.clearContents().max(0) as u64;
        let object: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*item);
        let objects = NSArray::from_slice(&[object]);
        if !pb.writeObjects(&objects) {
            let now = pb.changeCount().max(0) as u64;
            return Err(PlatformError::PartlyWritten {
                counts: cleared..=now,
                why: "macOS cleared the clipboard but would not publish the prepared item, so nothing was pasted"
                    .into(),
            });
        }

        let written = pb.changeCount().max(0) as u64;
        super::super::classify_clipboard_write_counts(cleared, written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole of one type, as the old unbounded `read` returned it.
    fn read_all(cb: &MacClipboard, uti: &str) -> Option<Vec<u8>> {
        match cb.read_at_most(uti, u64::MAX) {
            FlavorRead::Bytes(bytes) => Some(bytes),
            FlavorRead::Absent | FlavorRead::TooLarge { .. } => None,
        }
    }

    // These touch the real system clipboard, so they are ignored by default.
    // CI uses FakeClipboard instead.
    //
    // Run them with:
    //     cargo test platform -- --ignored --test-threads=1
    //
    // `--test-threads=1` is required, not optional: there is exactly one system
    // pasteboard, so concurrent tests overwrite each other's fixtures and fail
    // intermittently. Verified — running them in parallel silently drops tests.

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn round_trips_plain_text() {
        let cb = MacClipboard::new();
        cb.replace_contents(&[(
            "public.utf8-plain-text".into(),
            b"dibs-test".to_vec(),
        )])
        .unwrap();

        assert!(cb.types().iter().any(|t| t == "public.utf8-plain-text"));
        assert_eq!(read_all(&cb, "public.utf8-plain-text").unwrap(), b"dibs-test");
    }

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn round_trips_multiple_flavors_preserving_both() {
        // The whole point of modelling flavors as a list: RTF must survive
        // alongside plain text so pasting into Pages keeps formatting.
        let cb = MacClipboard::new();
        let rtf = br"{\rtf1\ansi Hello \b bold\b0 .}".to_vec();
        cb.replace_contents(&[
            ("public.utf8-plain-text".into(), b"Hello bold.".to_vec()),
            ("public.rtf".into(), rtf.clone()),
        ])
        .unwrap();

        assert_eq!(read_all(&cb, "public.rtf").unwrap(), rtf);
        assert_eq!(read_all(&cb, "public.utf8-plain-text").unwrap(), b"Hello bold.");
    }

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn change_count_increases_after_write() {
        let cb = MacClipboard::new();
        let before = cb.change_count();
        cb.replace_contents(&[("public.utf8-plain-text".into(), b"bump".to_vec())])
            .unwrap();
        assert!(cb.change_count() > before);
    }

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn read_of_an_absent_flavor_returns_none() {
        let cb = MacClipboard::new();
        cb.replace_contents(&[("public.utf8-plain-text".into(), b"only text".to_vec())])
            .unwrap();
        assert_eq!(read_all(&cb, "public.tiff"), None);
    }

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn own_write_provenance_uses_appkits_final_count() {
        let _writes = crate::self_write::serialise_tests();
        let store = crate::store::Store::open_in_memory().unwrap();
        let clipboard = MacClipboard::new();
        crate::self_write::write(
            &store,
            &clipboard,
            &[(
                crate::capture::classify::UTI_TEXT.to_owned(),
                b"registered on AppKit's final count".to_vec(),
            )],
            crate::self_write::WriteProvenance::default(),
        )
        .unwrap();
        let count = clipboard.change_count();
        let types = clipboard.types();

        assert!(types.iter().any(|uti| uti == crate::self_write::OWN_WRITE_UTI));
        assert_eq!(
            crate::self_write::capture_decision(&clipboard, count, &types),
            crate::self_write::OwnWriteDecision::Refuse,
            "the registration did not suppress AppKit's final count"
        );
    }

    #[test]
    #[ignore = "touches the real system clipboard"]
    fn hidden_source_provenance_adds_the_standard_concealed_type() {
        let _writes = crate::self_write::serialise_tests();
        let store = crate::store::Store::open_in_memory().unwrap();
        let source = crate::ai::tools::retrieval::tests::add_clip(
            &store,
            "Account PIN 4242",
            "Notes",
            "2026-11-18T10:00:00.000Z",
        );
        crate::store::clips::set_secret(&store, &source.id, true).unwrap();
        let clipboard = MacClipboard::new();

        crate::self_write::write(
            &store,
            &clipboard,
            &[(crate::capture::classify::UTI_TEXT.to_owned(), b"4242".to_vec())],
            crate::self_write::WriteProvenance::from_clips(std::slice::from_ref(&source.id)),
        )
        .unwrap();

        let types = clipboard.types();
        assert!(types.iter().any(|uti| uti == crate::self_write::OWN_WRITE_UTI));
        assert!(
            types
                .iter()
                .any(|uti| uti == crate::platform::CONCEALED_UTIS[0]),
            "declared hidden ancestry was ordinary on the real pasteboard"
        );
    }

    #[test]
    fn write_with_no_flavors_is_rejected() {
        // Guards against clearing the user's clipboard by accident.
        let cb = MacClipboard::new();
        assert!(cb.replace_contents(&[]).is_err());
    }
}
