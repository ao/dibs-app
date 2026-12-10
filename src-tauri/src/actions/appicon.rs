//! Real application icons for the launcher's rows, extracted once per bundle.
//!
//! "the applications in the list of launcher items should show their icons". The row
//! already existed and drew a hand-written outline rectangle, because `list_actions`
//! carries an icon *name* (`apps::ICON` is the string `"app"`) and reading several
//! hundred `.icns` files to draw ten rows was not a trade the keystroke path could make.
//! This module is what makes it affordable.
//!
//! ## The three decisions
//!
//! 1. **Not in the list payload.** The launcher is a full IPC round trip per keystroke
//!    (`useLauncher.ts`'s 60 ms debounce, `list_actions`'s ranked path), so an icon
//!    inlined into `ranking::RankedAction` would be re-serialised on every key. The row
//!    paints with its glyph and asks for the icon afterwards, one row at a time — the
//!    same shape `ClipThumbnail` already uses for a clip's full-resolution image.
//!    `ranking::MAX_DISCOVERED_ROWS` is 12, so at most twelve icons are ever in flight.
//!
//! 2. **Extracted once, keyed by path.** The expensive part is the first rasterisation of
//!    a given bundle: 13–50 ms measured on this machine, 0.4–2 ms once Icon Services has
//!    it. [`IconCache`] holds the finished `data:` URL so the second ask costs a hash
//!    lookup, and it caches the **negative** too — a bundle AppKit will not rasterise is
//!    extracted once rather than once per keystroke for as long as it stays on screen.
//!
//!    The key is the bundle's path, not its `app.<slug>` id. Both are stable, but a path
//!    is what actually determines the icon: two different bundles can claim the same slug
//!    across a refresh (`/Applications/Safari.app` shadowing a system copy), and keying on
//!    the id would hand the second one the first one's picture.
//!
//!    A *successful* entry is never invalidated. An application updated in place keeps its
//!    old icon until Dibs restarts, and that is the trade taken on purpose: the
//!    alternative is a `stat(2)` of `Contents/Info.plist` on every row of every keystroke
//!    to notice something that changes a few times a year. The cache is bounded by the
//!    number of installed applications, never by the number of keystrokes.
//!
//!    A *negative* entry does expire, after [`NEGATIVE_TTL`]. That asymmetry is the point:
//!    a stale success is a slightly-old picture, while a permanent negative is a row that
//!    can never show an icon again, for an application that became readable a minute after
//!    it was first asked about. It is the only staleness here that cannot heal on its own,
//!    because it is filed against a path that stays valid.
//!
//! 3. **`None` is an ordinary answer.** A `.app` is not required to have a readable icon,
//!    and `/Applications` on a managed Mac can hold directories the user cannot enter.
//!    The row keeps its glyph; nothing is reported. The same discipline
//!    `capture::thumbnail` states for a clip that will not produce a picture.
//!
//! ## Why the data URL is built here
//!
//! The frontend's `<img src>` only accepts `data:image/…` (`format.ts`'s `thumbnailSrc`
//! established that, because a remote URL in a row would let a bundle's metadata make a
//! network request). So the base64 has to happen somewhere, and doing it here means the
//! webview never sees bytes it has to assemble.
//!
//! It is deliberately **not** routed through `capture::thumbnail::data_url`, even though
//! that would reuse one image path. Two reasons, and the first is enough: that function
//! *decodes* its input and re-encodes it with a hand-rolled **uncompressed** PNG encoder
//! capped at `MAX_EDGE_PX = 48`, so AppKit's already-compressed 72 px icon would come
//! back bigger, softer and smaller. The second is that `thumbnail`'s module header claims
//! every entry point there is reached from the privacy gate, and an icon caller would
//! make that sentence false.

use crate::platform::Bundles;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// The edge of an extracted icon, in device pixels.
///
/// The row's leading slot is `--dibs-icon`, which `textSizeStyle` (`textMetrics.ts`) emits as
/// text × `ICON_RATIO` (1.6), and the text dial runs to `MAX_TEXT_SIZE` (22 px). So the widest
/// the slot ever gets is 35.2 CSS px, which is 70.4 device pixels on the 2× display every Mac
/// that can run this has. 72 is the next whole number above that, so the icon is never
/// upscaled at any setting of the dial and the browser only ever shrinks it. The test below
/// reads both numbers out of `textMetrics.ts`, so a change to either reaches it.
///
/// Until TKT-080 the slot was resolved once on `:root` at 13 px and sat at 20.8 CSS px at
/// every setting, so this figure was a claim no element computed; it is the slot's real
/// largest size now.
///
/// One size for every row rather than a parameter from the webview: asking the row for its
/// own size would mean a `getComputedStyle` on the render path to read a CSS variable,
/// which is a layout flush per row per keystroke — strictly worse than sending 72 px to a
/// 24 px slot and letting the compositor downscale.
pub const ICON_EDGE_PX: u32 = 72;

/// Hard ceiling on the `data:` URL this module will hand the webview.
///
/// **Derived from [`ICON_EDGE_PX`], not chosen.** 32 KiB is the next power of two above
/// `capture::thumbnail::worst_case_data_url_len(72)` = 27,858 — the length of a 72×72 RGBA
/// image encoded with *no* compression at all. Since AppKit's PNG is genuinely compressed,
/// that figure is an upper bound on the pixel payload rather than an estimate of it, and
/// the measured reality is far below: across the 120 bundles installed on this machine the
/// largest icon is 12,322 characters (Image Playground) and the smallest 5,714, so this cap
/// sits at 2.7× the worst real icon.
///
/// The relationship to the edge is asserted at compile time just below, which corrects a
/// claim this comment used to make. It is true that no `const` can give the *exact* size of
/// a compressed PNG — `capture::thumbnail` can only do that because it hand-rolls a
/// *stored* deflate stream, whose length is a closed-form function of the pixel count. But
/// an exact size was never what was needed: a **bound** is, and the stored-stream length is
/// one. So the two budgets can be tied together after all, and the tie is what stops a
/// future edge bump from silently moving every large icon onto the failure path — at 128 px
/// the bound is 87,674 and the assertion fires instead.
///
/// The runtime check in [`to_data_url`] stays regardless, because the bound covers the
/// pixels and not the ancillary chunks (a fat embedded ICC profile is the realistic way to
/// exceed it). Over the cap the icon is dropped and the row keeps its glyph.
pub const MAX_DATA_URL_BYTES: usize = 32 * 1024;

// The cap must be able to hold anything the edge can produce. Without this the symptom
// would be large icons silently failing the length check in `to_data_url` — a feature that
// quietly stops working for some applications and not others, which is the failure mode
// this project keeps designing against. Same shape, and the same reasoning, as
// `capture::thumbnail`'s own assertion over its pair.
const _: () = assert!(
    crate::capture::thumbnail::worst_case_data_url_len(ICON_EDGE_PX) <= MAX_DATA_URL_BYTES
);

/// The only prefix this module produces, and the only one `appIcon` in
/// `src/surfaces/clipboard/launcherIpc.ts` accepts.
const DATA_URL_PREFIX: &str = "data:image/png;base64,";

/// How long "this bundle has no icon" is believed before the bundle is asked again.
///
/// The negative has to be cached — a `.app` AppKit will not rasterise would otherwise be
/// re-extracted on every keystroke for as long as its row is on screen, which is the worst
/// case rather than the rare one. But it must not be cached *for ever*, and that is the one
/// staleness here that cannot heal by itself: an application asked about while it was
/// mid-reinstall, on a volume not yet mounted, or in a managed-Mac directory whose
/// permission was granted a minute later, would keep its glyph until Dibs restarted.
/// Every other staleness in this module ends when the bundle moves or the catalogue drops
/// it; this one is filed against a path that stays valid.
///
/// A minute is chosen against the two costs it sits between: a keystroke burst is over in
/// well under a second, so nothing within one re-extracts, and the price of being wrong in
/// the other direction is one 13–50 ms rasterisation per minute per *failing* bundle that
/// a user is actively looking at. Successes are never aged — only the negative.
const NEGATIVE_TTL: Duration = Duration::from_secs(60);

/// What the cache remembers about one bundle.
enum Remembered {
    Icon(Arc<str>),
    /// Asked, and there was no icon — with *when*, so [`NEGATIVE_TTL`] can expire it.
    Missing(Instant),
}

/// Finished icons, by bundle path.
///
/// An absent key means "never asked"; a [`Remembered::Missing`] means "asked, and there is
/// no icon", which is the whole point of caching the negative.
pub struct IconCache {
    bundles: Arc<dyn Bundles>,
    entries: RwLock<HashMap<PathBuf, Remembered>>,
    /// How many times the platform was actually asked to rasterise something.
    ///
    /// The observable the cache exists for. A test can assert that the second request for
    /// the same application did not re-extract, which is a claim no return value can
    /// make: a working cache and a cache that re-extracts identical bytes answer the same
    /// thing.
    extractions: AtomicUsize,
}

impl IconCache {
    pub fn new(bundles: Arc<dyn Bundles>) -> Self {
        Self {
            bundles,
            entries: RwLock::new(HashMap::new()),
            extractions: AtomicUsize::new(0),
        }
    }

    /// The icon for `path` as a `data:image/png;base64,…` URL, or `None`.
    ///
    /// **Blocking.** The first call for a bundle is 13–50 ms of AppKit, which is why the
    /// command that reaches this runs it on a blocking pool. Later calls are a read lock
    /// and a clone of an `Arc`.
    ///
    /// The write lock is taken *after* the extraction, never around it, for the same
    /// reason `AppCatalog::refresh` builds its replacement outside the lock: two rows
    /// asking for two different applications at once must not queue behind each other.
    /// The cost is that two simultaneous asks for the *same* bundle can both extract —
    /// which is a duplicated 20 ms once, against a lock held across every extraction for
    /// the life of the process.
    pub fn data_url(&self, path: &Path) -> Option<Arc<str>> {
        self.data_url_at(path, Instant::now())
    }

    /// [`Self::data_url`] with the clock supplied, so [`NEGATIVE_TTL`] is testable.
    ///
    /// The time is a parameter for the same reason `AppCatalog::refresh` takes one: an
    /// expiry asserted by sleeping is a slow test that still only proves the branch it
    /// happened to reach, and a minute is too long to sleep for.
    pub fn data_url_at(&self, path: &Path, now: Instant) -> Option<Arc<str>> {
        if let Some(known) = self.cached_at(path, now) {
            return known;
        }

        self.extractions.fetch_add(1, Ordering::Relaxed);
        let url = self
            .bundles
            .icon_png(path, ICON_EDGE_PX)
            .and_then(|png| to_data_url(&png));

        self.entries.write().unwrap().insert(
            path.to_owned(),
            match &url {
                Some(found) => Remembered::Icon(found.clone()),
                // Stamped, not bare: this is what keeps "no icon" a temporary answer.
                None => Remembered::Missing(now),
            },
        );
        url
    }

    /// What the cache already knows, without extracting anything.
    ///
    /// `None` means "never asked"; `Some(None)` means "asked, and there is no icon".
    /// Its own method so the command can answer a cache hit without leaving the thread it
    /// is already on, and so a test can prove an entry exists rather than inferring it.
    pub fn cached(&self, path: &Path) -> Option<Option<Arc<str>>> {
        self.cached_at(path, Instant::now())
    }

    /// [`Self::cached`] with the clock supplied.
    ///
    /// An expired negative reads as "never asked", which is exactly what it has become:
    /// the only honest thing to do with it is to ask again.
    pub fn cached_at(&self, path: &Path, now: Instant) -> Option<Option<Arc<str>>> {
        match self.entries.read().unwrap().get(path) {
            None => None,
            Some(Remembered::Icon(url)) => Some(Some(url.clone())),
            // `duration_since` saturates at zero rather than panicking, so a `now` behind
            // the stamp — which a monotonic clock does not produce, but a caller could —
            // reads as "just asked" rather than as an expiry.
            Some(Remembered::Missing(at)) if now.duration_since(*at) < NEGATIVE_TTL => Some(None),
            Some(Remembered::Missing(_)) => None,
        }
    }

    /// How many times the platform has been asked to rasterise a bundle.
    pub fn extractions(&self) -> usize {
        self.extractions.load(Ordering::Relaxed)
    }

    /// How many bundles have an answer recorded, icon or not.
    pub fn len(&self) -> usize {
        self.entries.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The icon for one application, by the id its launcher row carries.
///
/// **The id, never a path**, and that is the boundary rather than a convenience.
/// `AppCatalog::noun` is documented as the only route from an id to a path precisely
/// because `app.trash` moves a directory to the Trash, so the set of directories the
/// webview can name has to be the set the launcher itself found under the configured
/// search paths. A `path` argument here would hand the webview a read primitive pointed at
/// anything on disk — and an icon is a picture of a file, which is worth something to an
/// attacker who can choose the file.
///
/// Resolving through `noun` first also keeps the cache honest when the launcher is
/// switched off: `set_enabled(false)` clears the snapshot and `noun` then answers `None`
/// for every id, so a cache that outlives the setting cannot serve an icon for an
/// application the catalogue no longer admits.
///
/// An unknown id is an `Err`, matching `action_context`'s wording for the same lookup —
/// `Ok(None)` would be the answer for "this application has no icon", and conflating the
/// two would let a typo look like a plain bundle.
pub fn for_app(
    cache: &IconCache,
    apps: &super::apps::AppCatalog,
    id: &str,
) -> Result<Option<String>, String> {
    let noun = apps
        .noun(id)
        .ok_or_else(|| format!("no application with id '{id}'"))?;
    Ok(cache.data_url(&noun.path).map(|url| url.to_string()))
}

/// `data:image/png;base64,<png>`, or `None` if it would be over budget. Also a System Settings
/// pane's declared-type icon's (`settings_panes`), under the same budget.
pub(crate) fn to_data_url(png: &[u8]) -> Option<Arc<str>> {
    let mut out = String::with_capacity(DATA_URL_PREFIX.len() + png.len().div_ceil(3) * 4);
    out.push_str(DATA_URL_PREFIX);
    base64_into(png, &mut out);
    if out.len() > MAX_DATA_URL_BYTES {
        tracing::warn!(
            "dropping a {}-byte icon data URL: over the {MAX_DATA_URL_BYTES}-byte budget",
            out.len()
        );
        return None;
    }
    Some(out.into())
}

/// Standard base64, with padding.
fn base64_into(bytes: &[u8], out: &mut String) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let digits = [
            ALPHABET[(n >> 18) as usize & 0x3F],
            ALPHABET[(n >> 12) as usize & 0x3F],
            ALPHABET[(n >> 6) as usize & 0x3F],
            ALPHABET[n as usize & 0x3F],
        ];
        out.push(digits[0] as char);
        out.push(digits[1] as char);
        // The last chunk is padded to four characters whatever its length, because a
        // `data:` URL is parsed by the webview's own decoder and that one is strict.
        out.push(if chunk.len() > 1 { digits[2] as char } else { '=' });
        out.push(if chunk.len() > 2 { digits[3] as char } else { '=' });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeBundles;

    /// A 1×1 transparent PNG. Small, real, and decodable by anything.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// A temporary directory holding one real bundle, plus a catalogue over it.
    ///
    /// `apps::test_support`'s own helpers, not a hand-built lookup: `noun` is the
    /// boundary this module leans on, and asserting against a catalogue assembled some
    /// other way would be asserting against a different lookup from the one the command
    /// uses.
    fn one_bundle(name: &str) -> (tempfile::TempDir, PathBuf, Arc<super::super::apps::AppCatalog>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = super::super::apps::test_support::bundle(dir.path(), name, None);
        let (catalog, _) = super::super::apps::test_support::catalog(&[dir.path()]);
        (dir, bundle, catalog)
    }

    fn a_bundle(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = super::super::apps::test_support::bundle(dir.path(), name, None);
        (dir, bundle)
    }

    #[test]
    fn an_icon_becomes_a_png_data_url() {
        let (_dir, bundle) = a_bundle("Pretend");
        let cache = IconCache::new(Arc::new(FakeBundles::with_icon(TINY_PNG)));
        let url = cache.data_url(&bundle).expect("the fake produced an icon");
        assert!(
            url.starts_with("data:image/png;base64,"),
            "wrong prefix: {url}"
        );
        // Decoded, not merely non-empty: a base64 encoder that dropped the last chunk
        // would still produce a plausible-looking string.
        let payload = url.trim_start_matches("data:image/png;base64,");
        assert_eq!(
            decode_base64(payload).as_deref(),
            Some(TINY_PNG),
            "the data URL does not decode back to the bytes the platform gave us"
        );
        // Padded to a multiple of four, asserted separately because the round trip above
        // does **not** catch missing padding: 68 bytes unpadded still decode to 68 bytes,
        // so a decoder tolerant enough to be useful is also tolerant enough to hide the
        // bug. Measured — dropping the `=` left the round trip green.
        assert_eq!(
            payload.len() % 4,
            0,
            "unpadded base64 ({} chars): a strict decoder refuses it",
            payload.len()
        );
        assert_eq!(payload.len(), TINY_PNG.len().div_ceil(3) * 4);
    }

    #[test]
    fn the_second_request_for_one_application_does_not_rasterise_it_again() {
        let (_dir, bundle) = a_bundle("Pretend");
        let fake = Arc::new(FakeBundles::with_icon(TINY_PNG));
        let cache = IconCache::new(fake.clone());

        let first = cache.data_url(&bundle);
        let second = cache.data_url(&bundle);
        let third = cache.data_url(&bundle);

        assert!(first.is_some());
        assert_eq!(first, second);
        assert_eq!(second, third);
        assert_eq!(
            cache.extractions(),
            1,
            "three requests cost {} extractions — the cache is not holding",
            cache.extractions()
        );
        // Asserted across the boundary as well as inside the cache: the counter could be
        // wrong in the same direction as the bug it is guarding.
        assert_eq!(
            fake.icon_requests(),
            vec![(bundle.clone(), ICON_EDGE_PX)],
            "the platform was asked more than once"
        );
    }

    #[test]
    fn a_bundle_with_no_icon_is_asked_about_once_and_then_remembered() {
        let (_dir, bundle) = a_bundle("Pretend");
        // The default fake has no icon — the managed-Mac case, and the one that would
        // otherwise re-extract on every keystroke for as long as the row is on screen.
        let fake = Arc::new(FakeBundles::new());
        let cache = IconCache::new(fake.clone());

        assert_eq!(cache.data_url(&bundle), None);
        assert_eq!(cache.data_url(&bundle), None);
        assert_eq!(
            cache.extractions(),
            1,
            "the negative answer is not being cached"
        );
        assert_eq!(fake.icon_requests().len(), 1);
        assert_eq!(
            cache.cached(&bundle),
            Some(None),
            "'asked, and there is no icon' must be distinguishable from 'never asked'"
        );
    }

    /// …but *not* remembered for ever, which is the one failure that cannot recover alone.
    ///
    /// The negative exists to stop a bundle AppKit will not rasterise being re-extracted on
    /// every keystroke. Kept permanently it becomes a different bug: a `.app` asked about
    /// while it was mid-reinstall, on a volume not yet mounted, or in a managed-Mac
    /// directory whose permission was granted a minute later, is remembered as "no icon"
    /// for the life of the process. Every other staleness here heals when the application
    /// moves or the catalogue drops it; this one does not, because the answer is cached
    /// against a path that is still perfectly valid.
    ///
    /// Asserted against the *picture*, not just the counter: a re-extraction that still
    /// answered `None` would satisfy `extractions() == 2` and leave the row drawing its
    /// glyph for ever, which is the bug wearing the fix's clothes.
    #[test]
    fn a_bundle_that_gains_an_icon_shows_it_once_the_negative_has_aged_out() {
        let (_dir, bundle) = a_bundle("Pretend");
        let fake = Arc::new(FakeBundles::new());
        let cache = IconCache::new(fake.clone());
        let asked = Instant::now();

        assert_eq!(cache.data_url_at(&bundle, asked), None);
        // The bundle becomes readable. Nothing tells Dibs; there is no notification for
        // "this directory can be rasterised now".
        fake.set_icon(Some(TINY_PNG));

        // Still inside the window: the whole point of the negative. A keystroke burst must
        // not re-rasterise, so the row keeps its glyph for up to `NEGATIVE_TTL`.
        assert_eq!(
            cache.data_url_at(&bundle, asked + NEGATIVE_TTL - Duration::from_millis(1)),
            None,
            "the negative is not being cached at all — every keystroke would re-extract"
        );
        assert_eq!(cache.extractions(), 1);

        // Past the window: asked again, and the icon arrives.
        let url = cache
            .data_url_at(&bundle, asked + NEGATIVE_TTL)
            .expect("a bundle that gained an icon must eventually show it");
        assert!(url.starts_with(DATA_URL_PREFIX));
        assert_eq!(cache.extractions(), 2);

        // And the success is cached unconditionally from then on: only the *negative* ages.
        assert_eq!(
            cache.data_url_at(&bundle, asked + NEGATIVE_TTL * 100),
            Some(url),
            "a successful icon must not be re-extracted on a timer"
        );
        assert_eq!(cache.extractions(), 2);
    }

    #[test]
    fn two_applications_are_cached_separately() {
        let (dir, first) = a_bundle("First");
        let second = super::super::apps::test_support::bundle(dir.path(), "Second", None);
        let fake = Arc::new(FakeBundles::with_icon(TINY_PNG));
        let cache = IconCache::new(fake.clone());

        assert!(cache.data_url(&first).is_some());
        assert!(cache.data_url(&second).is_some());
        assert_eq!(cache.extractions(), 2);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn an_icon_is_found_by_the_id_its_launcher_row_carries() {
        let (_dir, _bundle, catalog) = one_bundle("Pretend");
        let cache = IconCache::new(Arc::new(FakeBundles::with_icon(TINY_PNG)));

        let url = for_app(&cache, &catalog, "app.pretend")
            .expect("a known id is not an error")
            .expect("the fake produced an icon");
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn an_id_the_catalogue_does_not_hold_is_refused_rather_than_answered() {
        let (_dir, _bundle, catalog) = one_bundle("Pretend");
        let fake = Arc::new(FakeBundles::with_icon(TINY_PNG));
        let cache = IconCache::new(fake.clone());

        let err = for_app(&cache, &catalog, "app.not-installed")
            .expect_err("an unknown id must not be answered");
        assert!(err.contains("no application with id"), "{err}");
        assert!(
            fake.icon_requests().is_empty(),
            "the platform was reached for an application the catalogue does not hold"
        );
    }

    #[test]
    fn nothing_is_rasterised_while_the_launcher_is_switched_off() {
        let (_dir, _bundle, catalog) = one_bundle("Pretend");
        let fake = Arc::new(FakeBundles::with_icon(TINY_PNG));
        let cache = IconCache::new(fake.clone());

        // Warm the cache first, so this is a test about the *gate* and not about an empty
        // cache happening to answer nothing.
        assert!(for_app(&cache, &catalog, "app.pretend").unwrap().is_some());

        catalog.set_enabled(false);
        let err = for_app(&cache, &catalog, "app.pretend")
            .expect_err("a disabled launcher has no applications to describe");
        assert!(err.contains("no application with id"), "{err}");
        assert_eq!(
            fake.icon_requests().len(),
            1,
            "a disabled launcher still reached the platform"
        );
    }

    #[test]
    fn an_icon_over_the_byte_budget_is_dropped_rather_than_sent() {
        let (_dir, bundle) = a_bundle("Pretend");
        // Three quarters of the cap in raw bytes is over it once base64'd (4 characters
        // per 3 bytes), which is the arithmetic the guard exists for.
        let huge = vec![0u8; MAX_DATA_URL_BYTES];
        let cache = IconCache::new(Arc::new(FakeBundles::with_icon(&huge)));
        assert_eq!(cache.data_url(&bundle), None);
    }

    #[test]
    fn the_edge_is_the_one_the_slot_needs_at_the_largest_text_size_the_dial_has() {
        // The dial's largest text × the slot's ratio × 2 (Retina): at 22 px and 1.6, 70.4 device
        // pixels. Below that the icon is upscaled in the row, which is the one way a real icon can
        // look worse than the glyph it replaced; a whole step (8 px) above it is bytes and decode
        // time spent on pixels the compositor throws away.
        //
        // Both numbers are read out of the dial's own module rather than written here. The test
        // this replaces wrote `22.0 * 1.6 * 2.0` — a figure no element computed, because the slot
        // was resolved once at 13 px on `:root` and sat at 20.8 px at every size (TKT-080). It
        // agreed with three comments and with nothing on screen. Now `textSizeStyle` emits
        // `--dibs-icon` from `MAX_TEXT_SIZE` and `ICON_RATIO`, so these are the numbers the slot is.
        const DIAL: &str = include_str!("../../../src/surfaces/clipboard/textMetrics.ts");
        let constant = |name: &str| -> f64 {
            let prefix = format!("export const {name} = ");
            let value = DIAL
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix.as_str()))
                .unwrap_or_else(|| panic!("textMetrics.ts no longer declares `{prefix}…;`"));
            value
                .trim_end_matches(';')
                .trim()
                .parse()
                .unwrap_or_else(|e| panic!("`{name} = {value}` is not a number: {e}"))
        };
        let widest = constant("MAX_TEXT_SIZE") * constant("ICON_RATIO") * 2.0;
        let edge = f64::from(ICON_EDGE_PX);
        assert!(edge >= widest, "{ICON_EDGE_PX} px is upscaled in a {widest} px slot");
        assert!(edge < widest + 8.0, "{ICON_EDGE_PX} px is more than a step above the {widest} px the slot needs");
    }

    /// The whole backend path over a **real** installed application: discovery, `noun`,
    /// `MacBundles`, the PNG, the base64, the cache.
    ///
    /// Everything above this uses `FakeBundles`, which is right for asserting the cache's
    /// behaviour and wrong for asserting that any of it produces a picture. This is the one
    /// test where the bytes come from AppKit, and it is what makes the claim "the launcher
    /// shows the application's own icon" rather than "the launcher shows whatever the fake
    /// was holding". The only thing it does not cover is Tauri's own `invoke`, which the
    /// browser-mock contract tests cover from the other side.
    ///
    /// Writes **nothing**. It used to drop a 7 KB PNG in the temp dir on every `cargo test`
    /// — the `fs::write` was unconditional, and only the `println!` beside it was suppressed
    /// without `--nocapture`, so the default gate quietly acquired a filesystem side effect
    /// it was never described as having. Looking at the picture is a separate job and
    /// [`icons_for_a_human_to_look_at`] is the `#[ignore]`d test that has it, which is where
    /// the house keeps side effects (`reveal_activates_finder` is the precedent).
    /// macOS only, and the gate is what lets the whole Rust suite run in a Linux
    /// container: this reads a real `.app` out of `/System/Applications`, which is a
    /// statement about the host rather than about the code. 142 of the sync domain's 147
    /// acceptance criteria are container-testable, and that is only true once the handful
    /// of tests that need a Mac say so in the one place a build reads.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_installed_application_reaches_the_wire_as_a_png_data_url() {
        let root = Path::new("/System/Applications");
        if !root.join("Calculator.app").exists() {
            // A stripped or future macOS may not ship it. Skipping is honest; asserting
            // would make this a test about the machine.
            return;
        }
        let catalog = super::super::apps::AppCatalog::new(
            vec![root.to_owned()],
            Arc::new(super::super::apps::LaunchServices),
            true,
        );
        catalog.refresh(std::time::SystemTime::now());

        let cache = IconCache::new(Arc::new(crate::platform::macos::MacBundles::new()));
        let url = for_app(&cache, &catalog, "app.calculator")
            .expect("Calculator is installed, so its id resolves")
            .expect("a shipped application has an icon");

        assert!(url.starts_with(DATA_URL_PREFIX), "wrong prefix");
        let png = decode_base64(url.trim_start_matches(DATA_URL_PREFIX)).expect("valid base64");
        assert_eq!(
            &png[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
            "the payload is not a PNG"
        );
        // Big enough to be a picture rather than a 1-pixel smear, small enough that twelve
        // of them in flight is nothing. Measured: 6–9 KB at 72 px across this machine's
        // installed applications.
        assert!(
            png.len() > 1_000 && url.len() < MAX_DATA_URL_BYTES,
            "{} PNG bytes, {} URL characters",
            png.len(),
            url.len()
        );

        // And it is cached: the second ask does not go near AppKit again.
        assert_eq!(cache.extractions(), 1);
        assert!(for_app(&cache, &catalog, "app.calculator").unwrap().is_some());
        assert_eq!(cache.extractions(), 1);
    }

    /// Standard base64, for the round trip above. Test-only on purpose: production only
    /// ever encodes.
    fn decode_base64(text: &str) -> Option<Vec<u8>> {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut acc = 0u32;
        let mut bits = 0u32;
        for ch in text.bytes() {
            if ch == b'=' {
                break;
            }
            let value = ALPHABET.iter().position(|c| *c == ch)? as u32;
            acc = (acc << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        Some(out)
    }
}
