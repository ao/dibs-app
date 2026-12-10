//! In-memory platform implementations for tests.
//!
//! No native calls, so these run in CI on any OS and need no permissions. This
//! is what makes the capture pipeline — including its privacy guarantee —
//! testable rather than merely hoped-for.

use super::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread::ThreadId;

/// Linux CI's exact stand-in for macOS's dataless-file thread policy. A test can make the next
/// read fail with `EDEADLK`, which is what `setiopolicy_np` produces when a File Provider evicts the
/// opened file after the final descriptor check.
#[derive(Debug, Default)]
pub struct FakeDatalessFilePolicy {
    reads: AtomicUsize,
    fail_next: AtomicBool,
    active: Mutex<HashSet<ThreadId>>,
}

impl FakeDatalessFilePolicy {
    pub fn fail_next_read(&self) {
        self.fail_next.store(true, Ordering::SeqCst);
    }

    pub fn read_count(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    pub fn active_on_current_thread(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&std::thread::current().id())
    }
}

impl DatalessFilePolicy for FakeDatalessFilePolicy {
    fn read_to_end(
        &self,
        reader: &mut dyn std::io::Read,
        bytes: &mut Vec<u8>,
    ) -> std::io::Result<usize> {
        struct Scope<'a> {
            active: &'a Mutex<HashSet<ThreadId>>,
            thread: ThreadId,
            was_active: bool,
        }
        impl Drop for Scope<'_> {
            fn drop(&mut self) {
                if !self.was_active {
                    self.active.lock().unwrap_or_else(|error| error.into_inner()).remove(&self.thread);
                }
            }
        }

        self.reads.fetch_add(1, Ordering::SeqCst);
        let thread = std::thread::current().id();
        let was_active = !self.active.lock().unwrap_or_else(|error| error.into_inner()).insert(thread);
        let _scope = Scope { active: &self.active, thread, was_active };
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(std::io::Error::from_raw_os_error(libc::EDEADLK));
        }
        reader.read_to_end(bytes)
    }
}

pub struct FakeClipboard {
    contents: Mutex<Vec<(String, Vec<u8>)>>,
    change_count: AtomicU64,
    read_calls: AtomicUsize,
    /// Bytes actually handed out by `read_at_most` — what a caller received,
    /// as opposed to what it asked about.
    bytes_handed_out: AtomicU64,
    /// `tiff_from_png`'s answers: the TIFF "AppKit" makes of each PNG a test declared.
    rebuilds: Mutex<Vec<(Vec<u8>, Vec<u8>)>>,
    rebuild_calls: AtomicUsize,
    /// The profile each `tiff_from_png` was handed, in order.
    rebuild_profiles: Mutex<Vec<Option<Vec<u8>>>>,
    /// The file URLs of the pasteboard's items after the first ([`Self::set_files`]). The
    /// flavours above are the first item's, as `dataForType:` reads them.
    more_file_urls: Mutex<Vec<String>>,
    /// The next platform write fails before changing the fake pasteboard.
    fail_next_write: AtomicBool,
}

impl FakeClipboard {
    pub fn new() -> Self {
        // The real app has one pasteboard counter. Tests create many fake boards in parallel while
        // the own-write provenance registry is process-wide and keyed by that counter, so each fake
        // gets a disjoint epoch. A shared starting value let one test consume another board's exact
        // registration and made privacy tests depend on scheduler order.
        static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
        let epoch = NEXT_EPOCH.fetch_add(1_u64 << 32, Ordering::SeqCst);
        Self {
            contents: Mutex::new(Vec::new()),
            change_count: AtomicU64::new(epoch),
            read_calls: AtomicUsize::new(0),
            bytes_handed_out: AtomicU64::new(0),
            rebuilds: Mutex::new(Vec::new()),
            rebuild_calls: AtomicUsize::new(0),
            rebuild_profiles: Mutex::new(Vec::new()),
            more_file_urls: Mutex::new(Vec::new()),
            fail_next_write: AtomicBool::new(false),
        }
    }

    /// Declare the TIFF AppKit would make of `png`. A PNG nobody declared is refused, the way
    /// AppKit refuses bytes it cannot read — so this fake never rebuilds a TIFF for a copy
    /// production would have kept whole (`AGENTS.md` §1.5's corollary). What AppKit really
    /// writes is asserted against AppKit itself, on macOS, in `capture::rebuild`'s tests.
    /// Declaring a PNG again replaces its TIFF — AppKit after a macOS update, for a test.
    pub fn rebuilds_tiff(&self, png: &[u8], tiff: &[u8]) {
        let mut rebuilds = self.rebuilds.lock().unwrap();
        rebuilds.retain(|(from, _)| from != png);
        rebuilds.push((png.to_vec(), tiff.to_vec()));
    }

    /// How many times `tiff_from_png` has been asked — the observable for "a re-copy is not
    /// checked again" and "a plain paste rebuilds nothing".
    pub fn rebuild_count(&self) -> usize {
        self.rebuild_calls.load(Ordering::SeqCst)
    }

    /// The profile each rebuild was asked to carry — the observable for "the PNG's own profile,
    /// not the one AppKit would pick", which the fake cannot otherwise see.
    pub fn rebuild_profiles(&self) -> Vec<Option<Vec<u8>>> {
        self.rebuild_profiles.lock().unwrap().clone()
    }

    /// Seed the clipboard directly, bypassing `write`, so a test can construct
    /// arbitrary flavor sets — including concealed ones a real app would set.
    pub fn set_contents(&self, flavors: &[(&str, Vec<u8>)]) {
        *self.contents.lock().unwrap() = flavors
            .iter()
            .map(|(u, b)| ((*u).to_string(), b.clone()))
            .collect();
        self.more_file_urls.lock().unwrap().clear();
        self.change_count.fetch_add(1, Ordering::SeqCst);
    }

    /// Model another process changing the pasteboard count during a native write while the
    /// prepared Dibs item is what the final publication leaves visible.
    pub fn race_write_count(&self) {
        self.change_count.fetch_add(1, Ordering::SeqCst);
    }

    /// Seed a copy of files the way Finder makes one: an item per file, each with its
    /// `public.file-url`, and the files' *names* — not their paths — as the plain text.
    ///
    /// The flavours a reader sees ([`Clipboard::types`], [`Clipboard::read_at_most`]) are
    /// the first item's, because `dataForType:` reads the first item that has a type;
    /// [`Clipboard::file_urls`] reads every item.
    pub fn set_files(&self, urls: &[&str], names: &str) {
        let first = urls.first().map(|url| url.as_bytes().to_vec()).unwrap_or_default();
        self.set_contents(&[
            ("public.file-url", first),
            ("public.utf8-plain-text", names.as_bytes().to_vec()),
        ]);
        *self.more_file_urls.lock().unwrap() = urls.iter().skip(1).map(|url| (*url).to_owned()).collect();
    }

    /// Convenience for the common case.
    pub fn set_text(&self, text: &str) {
        self.set_contents(&[("public.utf8-plain-text", text.as_bytes().to_vec())]);
    }

    /// Seed a flavor set that a password manager would produce, so the privacy
    /// gate can be tested without installing one.
    ///
    /// The marker is **read from [`CONCEALED_UTIS`] rather than spelled here**, so
    /// the refusal list has exactly one declaration. It used to be the literal
    /// `"org.nspasteboard.ConcealedType"`, which made this file a second source of
    /// truth for the list `platform/mod.rs` owns — and left `DIBS-M09`'s
    /// single-declaration criterion asserted by nothing outside `#[cfg(test)]`.
    ///
    /// `[0]` and not a named marker because **which** entry this is does not matter:
    /// every entry in that array drops a clip, so any one of them produces the shape
    /// this fake exists to produce. What matters is that it comes from the array. Do
    /// not read a meaning into the index — `each_concealed_uti_independently_drops_a_clip`
    /// iterates the array, so entries are appended and never reordered, and if that
    /// ever changes this call still yields a valid concealed marker.
    pub fn set_concealed(&self, text: &str) {
        self.set_contents(&[
            ("public.utf8-plain-text", text.as_bytes().to_vec()),
            (CONCEALED_UTIS[0], Vec::new()),
        ]);
    }

    pub fn fail_next_write(&self) {
        self.fail_next_write.store(true, Ordering::SeqCst);
    }

    /// How many times `read_at_most` has been called. The privacy tests assert this is
    /// zero after inspecting types — proving no bytes were touched.
    pub fn read_call_count(&self) -> usize {
        self.read_calls.load(Ordering::SeqCst)
    }

    pub fn reset_read_count(&self) {
        self.read_calls.store(0, Ordering::SeqCst);
    }

    /// How many bytes callers have been given. The capture pipeline's size limits are only
    /// a bound on memory if an over-limit flavor is never handed over, and this is the
    /// observable that distinguishes "measured and refused" from "copied and discarded".
    pub fn bytes_handed_out(&self) -> u64 {
        self.bytes_handed_out.load(Ordering::SeqCst)
    }
}

impl Default for FakeClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for FakeClipboard {
    fn change_count(&self) -> u64 {
        self.change_count.load(Ordering::SeqCst)
    }

    fn types(&self) -> Vec<String> {
        self.contents
            .lock()
            .unwrap()
            .iter()
            .map(|(u, _)| u.clone())
            .collect()
    }

    /// Measures before cloning, the way the macOS implementation measures the `NSData`
    /// before `to_vec` — and counts as a read, because it is one.
    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        let contents = self.contents.lock().unwrap();
        let Some((_, bytes)) = contents.iter().find(|(u, _)| u == uti) else {
            return FlavorRead::Absent;
        };
        let len = bytes.len() as u64;
        if !FlavorRead::fits(len, max_bytes) {
            return FlavorRead::TooLarge { bytes: len };
        }
        self.bytes_handed_out.fetch_add(len, Ordering::SeqCst);
        FlavorRead::Bytes(bytes.clone())
    }

    fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> Result<()> {
        self.replace_contents_counted(flavors).map(|_| ())
    }

    /// One change per write, reported from inside the lock that makes it, so the count is the
    /// write's own. Refuses an empty write, as the macOS implementation does — a fake that
    /// "wrote" nothing would let a test clear the clipboard production never would (§1.5).
    fn replace_contents_counted(
        &self,
        flavors: &[(String, Vec<u8>)],
    ) -> Result<std::ops::RangeInclusive<u64>> {
        if flavors.is_empty() {
            return Err(PlatformError::Failed("write called with no flavors".into()));
        }
        if self.fail_next_write.swap(false, Ordering::SeqCst) {
            return Err(PlatformError::Failed("simulated clipboard write failure".into()));
        }
        let mut contents = self.contents.lock().unwrap();
        *contents = flavors.to_vec();
        let count = self.change_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(count..=count)
    }

    /// Every item's URL, with the macOS implementation's bounds and refusals — at most
    /// [`MAX_FILE_URLS`], stopping where the running total passes `max_bytes`, and leaving
    /// out one that is not a `file:` URL — so a test cannot list a path production would not
    /// (`AGENTS.md` §1.5). Counts as a read, because it is one.
    fn file_urls(&self, max_bytes: u64) -> FileUrls {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        let contents = self.contents.lock().unwrap();
        let Some((_, first)) = contents.iter().find(|(u, _)| u == "public.file-url") else {
            return FileUrls::default();
        };
        let more = self.more_file_urls.lock().unwrap();
        let every: Vec<String> = std::iter::once(String::from_utf8_lossy(first).trim().to_owned())
            .chain(more.iter().cloned())
            .collect();
        let (mut urls, mut total) = (Vec::new(), 0u64);
        for url in every.iter().take(MAX_FILE_URLS) {
            total = total.saturating_add(url.len() as u64);
            if !FlavorRead::fits(total, max_bytes) {
                break;
            }
            if url.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:")) {
                urls.push(url.clone());
            }
        }
        let handed: u64 = urls.iter().map(|url| url.len() as u64).sum();
        self.bytes_handed_out.fetch_add(handed, Ordering::SeqCst);
        FileUrls { urls, items: every.len() }
    }

    fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> Result<Vec<u8>> {
        self.rebuild_calls.fetch_add(1, Ordering::SeqCst);
        self.rebuild_profiles.lock().unwrap().push(profile.map(<[u8]>::to_vec));
        self.rebuilds
            .lock()
            .unwrap()
            .iter()
            .find(|(from, _)| from == png)
            .map(|(_, tiff)| tiff.clone())
            .ok_or_else(|| PlatformError::Failed("no TIFF was declared for this PNG".into()))
    }
}

pub struct FakePaster {
    calls: Mutex<Vec<PasteMode>>,
    permitted: bool,
    /// The keyboard layout this paster is pretending to be under, and the key that layout
    /// puts `v` on.
    ///
    /// `None` is a layout with no `v` anywhere — `com.apple.keylayout.Turkmen` is the real
    /// one, and macOS ships it. Modelled here because §1.5's corollary cuts both ways: a
    /// fake that always resolved cleanly would make §1.1's refusal path unreachable in
    /// tests, which is precisely how a refusal that only reaches the log gets shipped.
    layout: String,
    keycode: Option<u16>,
    /// Whether the system has shielded the keyboard — `IsSecureEventInputEnabled` on the
    /// real paster. Pastes go ahead regardless, as the real paster's do; this is here so a
    /// test can prove that.
    secure_input: bool,
}

impl FakePaster {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            permitted: true,
            layout: "U.S.".to_owned(),
            keycode: Some(9),
            secure_input: false,
        }
    }

    /// A paster whose permission has not been granted, for testing the degraded
    /// copy-only path.
    pub fn denied() -> Self {
        Self {
            permitted: false,
            ..Self::new()
        }
    }

    /// A paster under a named layout that puts `v` on `keycode` — `("Dvorak", 47)` being the
    /// case the hardcoded 9 got wrong.
    pub fn on_layout(layout: &str, keycode: u16) -> Self {
        Self {
            layout: layout.to_owned(),
            keycode: Some(keycode),
            ..Self::new()
        }
    }

    /// A paster under a layout with no `v` on any key, where paste-back cannot work at all.
    pub fn on_layout_with_no_v(layout: &str) -> Self {
        Self {
            layout: layout.to_owned(),
            keycode: None,
            ..Self::new()
        }
    }

    /// The same paster with the permission withheld.
    ///
    /// A modifier rather than a fifth constructor, because the case it exists for is the
    /// *combination*: a machine can be denied Accessibility **and** sitting on a layout with
    /// no `v`, and a caller that reports paste-readiness has to prove the two facts do not
    /// shadow each other. Without this, that state is unreachable from a test.
    pub fn with_permission_denied(mut self) -> Self {
        self.permitted = false;
        self
    }

    /// The same paster with the system's keyboard shield on.
    ///
    /// A modifier and not a sixth constructor, for the reason
    /// [`Self::with_permission_denied`] gives directly above and which applies with one more
    /// fact in it: a machine can be denied Accessibility **and** sitting in secure input
    /// **and** on a layout with no `v`, and a caller reporting paste-readiness has to prove
    /// none of the three shadows the others. Composed — `FakePaster::new().with_secure_input()
    /// .with_permission_denied()` — rather than enumerated.
    pub fn with_secure_input(mut self) -> Self {
        self.secure_input = true;
        self
    }

    /// Whether the system has shielded the keyboard. Mirrors
    /// `platform::macos::paster::MacPaster::secure_input_enabled`.
    pub fn secure_input_enabled(&self) -> bool {
        self.secure_input
    }

    pub fn calls(&self) -> Vec<PasteMode> {
        self.calls.lock().unwrap().clone()
    }
}

impl Default for FakePaster {
    fn default() -> Self {
        Self::new()
    }
}

impl Paster for FakePaster {
    fn paste(&self) -> Result<()> {
        if !self.permitted {
            return Err(PlatformError::AccessibilityDenied);
        }
        // Grant first, layout second — the order `MacPaster::post_command_v` uses. Secure
        // keyboard entry refuses nothing, there or here.
        //
        // Resolved, and refused, *before* recording — in the same order `MacPaster` does it.
        // A fake that accepted a paste the real one cannot perform would let a test assert
        // paste-back works on a layout where it does not (§1.5).
        self.paste_key()?;
        self.calls.lock().unwrap().push(PasteMode::Formatted);
        Ok(())
    }

    fn paste_plain(&self) -> Result<()> {
        if !self.permitted {
            return Err(PlatformError::AccessibilityDenied);
        }
        self.paste_key()?;
        self.calls.lock().unwrap().push(PasteMode::Plain);
        Ok(())
    }

    fn is_permitted(&self) -> bool {
        self.permitted
    }

    fn paste_key(&self) -> Result<PasteKey> {
        match self.keycode {
            Some(keycode) => Ok(PasteKey {
                keycode,
                layout: self.layout.clone(),
            }),
            None => Err(PlatformError::PasteKeyUnavailable(self.layout.clone())),
        }
    }

    /// Nobody's hands on this keyboard. A test of the wait for a held ⇧ or ⌃ uses a paster of
    /// its own that lets go after a few looks (`ipc::commands`' tests).
    fn held_modifiers(&self) -> HeldModifiers {
        HeldModifiers::default()
    }
}

pub struct FakeFocusedApp {
    pub app: Mutex<Option<AppInfo>>,
    process_id: AtomicI32,
    pub selection: Mutex<Option<String>>,
    /// How many times [`FocusedApp::selected_text`] was asked. A selection is another
    /// application's content read over Accessibility, so "not read" has to be a count —
    /// asserting only on what the caller returned passes for read-then-discard too.
    selection_reads: std::sync::atomic::AtomicUsize,
}

impl FakeFocusedApp {
    pub fn new() -> Self {
        Self {
            app: Mutex::new(None),
            process_id: AtomicI32::new(0),
            selection: Mutex::new(None),
            selection_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn with_app(bundle_id: &str, name: &str) -> Self {
        Self {
            app: Mutex::new(Some(AppInfo {
                bundle_id: Some(bundle_id.into()),
                name: Some(name.into()),
            })),
            process_id: AtomicI32::new(1),
            selection: Mutex::new(None),
            selection_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Simulate the user switching apps mid-test — which is what makes source
    /// attribution and the app denylist worth testing at all.
    pub fn set_frontmost(&self, bundle_id: &str, name: &str) {
        *self.app.lock().unwrap() = Some(AppInfo {
            bundle_id: Some(bundle_id.into()),
            name: Some(name.into()),
        });
    }

    /// Set both the frontmost application and its process identity. Paste tests use this to
    /// model two copies of one app, which a bundle-id comparison cannot distinguish.
    pub fn set_frontmost_process(&self, process_id: i32, bundle_id: &str, name: &str) {
        self.set_frontmost(bundle_id, name);
        self.process_id.store(process_id, Ordering::SeqCst);
    }

    pub fn set_selection(&self, text: Option<&str>) {
        *self.selection.lock().unwrap() = text.map(str::to_owned);
    }

    /// How many times the selection has been read. See the field.
    pub fn selection_reads(&self) -> usize {
        self.selection_reads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for FakeFocusedApp {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusedApp for FakeFocusedApp {
    fn frontmost(&self) -> Option<AppInfo> {
        self.app.lock().unwrap().clone()
    }

    fn frontmost_process_id(&self) -> Option<i32> {
        match self.process_id.load(Ordering::SeqCst) {
            0 => None,
            process_id => Some(process_id),
        }
    }

    fn selected_text(&self) -> Option<String> {
        self.selection_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.selection.lock().unwrap().clone()
    }
}

pub struct FakeHotkeys {
    registered: Mutex<Vec<(String, String)>>,
}

impl FakeHotkeys {
    pub fn new() -> Self {
        Self {
            registered: Mutex::new(Vec::new()),
        }
    }

    pub fn registered(&self) -> Vec<(String, String)> {
        self.registered.lock().unwrap().clone()
    }
}

impl Default for FakeHotkeys {
    fn default() -> Self {
        Self::new()
    }
}

impl Hotkeys for FakeHotkeys {
    fn register(&self, id: &str, accelerator: &str) -> Result<()> {
        let mut r = self.registered.lock().unwrap();
        // Mirror the OS: a second claim on the same accelerator fails. Without
        // this, the registry's conflict handling would never be exercised.
        if r.iter().any(|(_, a)| a == accelerator) {
            return Err(PlatformError::HotkeyTaken(accelerator.into()));
        }
        r.push((id.into(), accelerator.into()));
        Ok(())
    }

    fn unregister(&self, id: &str) {
        self.registered.lock().unwrap().retain(|(i, _)| i != id);
    }
}

pub struct FakePanel {
    visible: Mutex<bool>,
    /// Whether the panel holds the keyboard. `show` takes it and `hide` gives it up, as the
    /// macOS panel does (`show_and_make_key`, `orderOut:`); `show_without_key` does not take it,
    /// and [`FakePanel::lose_key`] is the user clicking into another application.
    key: Mutex<bool>,
    /// Off the Space the user is looking at. A show brings it there, as `MacPanel::show`'s Space
    /// repair means to; [`FakePanel::leave_the_active_space`] is a repair that did not land.
    away: Mutex<bool>,
    shown_at: Mutex<Vec<PanelPosition>>,
    excluded_from_capture: Mutex<bool>,
}

impl FakePanel {
    pub fn new() -> Self {
        Self {
            visible: Mutex::new(false),
            key: Mutex::new(false),
            away: Mutex::new(false),
            shown_at: Mutex::new(Vec::new()),
            excluded_from_capture: Mutex::new(false),
        }
    }

    pub fn shown_at(&self) -> Vec<PanelPosition> {
        self.shown_at.lock().unwrap().clone()
    }

    /// What clicking into another application does: the panel stays on screen and the other
    /// application's window takes the keyboard.
    pub fn lose_key(&self) {
        *self.key.lock().unwrap() = false;
    }

    /// What a Space repair that does not land leaves: on screen somewhere, holding the keyboard,
    /// on a Space the user is not looking at.
    pub fn leave_the_active_space(&self) {
        *self.away.lock().unwrap() = true;
    }

    pub fn is_excluded_from_capture(&self) -> bool {
        *self.excluded_from_capture.lock().unwrap()
    }
}

impl Default for FakePanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Panel for FakePanel {
    fn show(&self, at: PanelPosition) {
        *self.visible.lock().unwrap() = true;
        *self.key.lock().unwrap() = true;
        *self.away.lock().unwrap() = false;
        self.shown_at.lock().unwrap().push(at);
    }

    fn hide(&self) {
        *self.visible.lock().unwrap() = false;
        *self.key.lock().unwrap() = false;
    }

    fn is_visible(&self) -> bool {
        *self.visible.lock().unwrap()
    }

    fn is_in_use(&self) -> bool {
        self.is_visible() && self.has_keyboard() && !*self.away.lock().unwrap()
    }

    fn has_keyboard(&self) -> bool {
        *self.key.lock().unwrap()
    }

    fn set_excluded_from_capture(&self, excluded: bool) {
        *self.excluded_from_capture.lock().unwrap() = excluded;
    }

    fn is_key(&self) -> bool {
        *self.key.lock().unwrap()
    }

    /// On screen without the keyboard — and on the active Space, as `MacPanel::show_without_key`'s
    /// Space repair means to put it; [`FakePanel::leave_the_active_space`] is one that did not land.
    fn show_without_key(&self) {
        *self.visible.lock().unwrap() = true;
        *self.away.lock().unwrap() = false;
    }

    /// Only a panel on screen can be key, as with a real window.
    fn make_key(&self) {
        let visible = *self.visible.lock().unwrap();
        *self.key.lock().unwrap() = visible;
    }
}

/// A bundle inspector that records instead of acting.
///
/// The recording is the whole point: `app.trash` is a destructive verb, and the property
/// worth asserting is not what it returns but **that it was never called** on a path the
/// user did not confirm. A fake that only returned `Ok(())` could not tell those apart.
pub struct FakeBundles {
    revealed: Mutex<Vec<PathBuf>>,
    missing_paths: Mutex<Vec<PathBuf>>,
    trashed: Mutex<Vec<PathBuf>>,
    opened_paths: Mutex<Vec<PathBuf>>,
    opened_urls: Mutex<Vec<String>>,
    version: Mutex<Option<String>>,
    /// When set, `reveal` and `trash` fail with it — `/Applications` is frequently
    /// read-only, and a verb whose failure path is untested is a verb that reports
    /// success while nothing happened.
    fails_with: Mutex<Option<String>>,
    /// The PNG `icon_png` answers with. `None` is the default *and* the interesting
    /// case: a bundle AppKit will not rasterise is ordinary, and a double that always
    /// produced an icon could not exercise the row's fallback.
    icon: Mutex<Option<Vec<u8>>>,
    /// Every `icon_png` call, in order.
    ///
    /// Recorded for the same reason `trashed` is, pointed at a different property: the
    /// thing worth asserting about icons is **how many times** a bundle was rasterised,
    /// because the whole design is that it happens once per application rather than once
    /// per keystroke. Only a recording fake can tell "the cache answered" from "the
    /// extraction ran again and returned the same bytes".
    icon_requests: Mutex<Vec<(PathBuf, u32)>>,
}

impl FakeBundles {
    pub fn new() -> Self {
        Self {
            revealed: Mutex::new(Vec::new()),
            missing_paths: Mutex::new(Vec::new()),
            trashed: Mutex::new(Vec::new()),
            opened_paths: Mutex::new(Vec::new()),
            opened_urls: Mutex::new(Vec::new()),
            version: Mutex::new(None),
            fails_with: Mutex::new(None),
            icon: Mutex::new(None),
            icon_requests: Mutex::new(Vec::new()),
        }
    }

    pub fn with_version(version: &str) -> Self {
        let fake = Self::new();
        *fake.version.lock().unwrap() = Some(version.to_owned());
        fake
    }

    /// A bundle inspector whose icons rasterise to `png`.
    pub fn with_icon(png: &[u8]) -> Self {
        let fake = Self::new();
        *fake.icon.lock().unwrap() = Some(png.to_vec());
        fake
    }

    /// Change what `icon_png` answers, after construction.
    ///
    /// For the case the cache's own tests cannot otherwise reach: a bundle that has **no**
    /// readable icon and later gains one — a reinstall finishing, a network volume
    /// mounting, a managed-Mac permission being granted. The negative answer is cached, so
    /// "does the row eventually show the picture" is a question about the cache's
    /// *forgetting*, and it cannot be asked of a fake whose answer is fixed at
    /// construction.
    pub fn set_icon(&self, png: Option<&[u8]>) {
        *self.icon.lock().unwrap() = png.map(<[u8]>::to_vec);
    }

    /// Every `(path, edge)` `icon_png` was asked for, in order.
    pub fn icon_requests(&self) -> Vec<(PathBuf, u32)> {
        self.icon_requests.lock().unwrap().clone()
    }

    pub fn failing(reason: &str) -> Self {
        let fake = Self::new();
        *fake.fails_with.lock().unwrap() = Some(reason.to_owned());
        fake
    }

    pub fn revealed(&self) -> Vec<PathBuf> {
        self.revealed.lock().unwrap().clone()
    }

    /// Declare paths absent while every other fake path remains present.
    pub fn set_missing_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        *self.missing_paths.lock().unwrap() = paths.into_iter().collect();
    }

    pub fn trashed(&self) -> Vec<PathBuf> {
        self.trashed.lock().unwrap().clone()
    }

    pub fn opened_paths(&self) -> Vec<PathBuf> {
        self.opened_paths.lock().unwrap().clone()
    }

    pub fn opened_urls(&self) -> Vec<String> {
        self.opened_urls.lock().unwrap().clone()
    }

    fn refuse(&self) -> Result<()> {
        match self.fails_with.lock().unwrap().clone() {
            Some(reason) => Err(PlatformError::Failed(reason)),
            None => Ok(()),
        }
    }
}

impl Default for FakeBundles {
    fn default() -> Self {
        Self::new()
    }
}

impl Bundles for FakeBundles {
    fn path_exists(&self, path: &Path) -> bool {
        !self.missing_paths.lock().unwrap().contains(&path.to_path_buf())
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        self.refuse()?;
        self.revealed.lock().unwrap().push(path.to_owned());
        Ok(())
    }

    fn version(&self, _path: &Path) -> Option<String> {
        self.version.lock().unwrap().clone()
    }

    fn open_path(&self, path: &Path) -> Result<()> {
        self.refuse()?;
        self.opened_paths.lock().unwrap().push(path.to_owned());
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<()> {
        // The allowlist is duplicated here on purpose. It is a *security* rule, and a fake that
        // accepted `javascript:` would let a test assert that a verb "works" on a scheme the
        // real implementation refuses — the one kind of divergence a test double must not have.
        const ALLOWED: &[&str] = &["http://", "https://", "mailto:"];
        // URI schemes are ASCII case-insensitive. Compare only the fixed prefix without
        // lowercasing the rest of the untrusted URL or broadening the allowlist.
        if !ALLOWED.iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
        }) {
            return Err(PlatformError::Failed(
                "only http, https and mailto links can be opened".to_owned(),
            ));
        }
        self.refuse()?;
        self.opened_urls.lock().unwrap().push(url.to_owned());
        Ok(())
    }

    fn trash(&self, path: &Path) -> Result<()> {
        // Refused *before* recording: a failed trash must not look like a performed one.
        self.refuse()?;
        self.trashed.lock().unwrap().push(path.to_owned());
        Ok(())
    }

    fn icon_png(&self, path: &Path, edge: u32) -> Option<Vec<u8>> {
        // Recorded first, so a request that answers `None` is still a request. The cache
        // test's whole claim is about the *count*, and a fake that only recorded its
        // successes would let a re-extraction that keeps failing look like a cache hit.
        self.icon_requests
            .lock()
            .unwrap()
            .push((path.to_owned(), edge));
        // A double must not accept what production refuses: `MacBundles::icon_png`
        // returns `None` for a zero edge because there is no bitmap to draw into, so this
        // does too. `fails_with` is deliberately *not* consulted — its doc above scopes it
        // to `reveal` and `trash`, and widening it here would silently make that sentence
        // false for every existing caller.
        if edge == 0 {
            return None;
        }
        self.icon.lock().unwrap().clone()
    }
}

/// A save dialog that answers with a path chosen in advance, and records what it was asked.
///
/// The recording is the assertion for a hidden clip: the property worth holding is that the
/// dialog **never opened**, which a double that only returned `Ok(None)` could not show.
pub struct FakeSaveDialog {
    answer: Option<PathBuf>,
    asked: Mutex<Vec<String>>,
}

impl FakeSaveDialog {
    /// The user picks `path`.
    pub fn choosing(path: impl Into<PathBuf>) -> Self {
        Self {
            answer: Some(path.into()),
            asked: Mutex::new(Vec::new()),
        }
    }

    /// The user presses Cancel.
    pub fn cancelled() -> Self {
        Self {
            answer: None,
            asked: Mutex::new(Vec::new()),
        }
    }

    /// Every name the dialog was opened with, in order.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl SaveDialog for FakeSaveDialog {
    fn ask(&self, suggested_name: &str) -> Result<Option<PathBuf>> {
        self.asked.lock().unwrap().push(suggested_name.to_owned());
        Ok(self.answer.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::FlavorRead;
    use std::sync::Arc;

    struct PolicyProbe {
        policy: Arc<FakeDatalessFilePolicy>,
        active_while_reading: Arc<AtomicBool>,
        fail: bool,
    }

    impl std::io::Read for PolicyProbe {
        fn read(&mut self, _bytes: &mut [u8]) -> std::io::Result<usize> {
            self.active_while_reading.store(self.policy.active_on_current_thread(), Ordering::SeqCst);
            let policy = self.policy.clone();
            assert!(
                !std::thread::spawn(move || policy.active_on_current_thread()).join().unwrap(),
                "one sync read changed another thread's materialisation policy"
            );
            if self.fail {
                Err(std::io::Error::other("read failed"))
            } else {
                Ok(0)
            }
        }
    }

    #[test]
    fn no_materialisation_is_scoped_to_one_read_on_one_thread() {
        for fail in [false, true] {
            let policy = Arc::new(FakeDatalessFilePolicy::default());
            let active = Arc::new(AtomicBool::new(false));
            let mut reader = PolicyProbe { policy: policy.clone(), active_while_reading: active.clone(), fail };
            let _ = policy.read_to_end(&mut reader, &mut Vec::new());

            assert!(active.load(Ordering::SeqCst), "the read ran without the no-materialisation scope");
            assert!(!policy.active_on_current_thread(), "the read left no-materialisation active after it returned");
        }
    }

    #[test]
    fn a_bounded_read_over_its_limit_reports_the_length_and_hands_back_no_bytes() {
        // What the capture pipeline relies on to never copy an over-limit type into Rust: the
        // answer carries how long it was, and nothing it could store.
        let cb = FakeClipboard::new();
        cb.set_contents(&[("public.tiff", vec![1u8; 11])]);

        assert_eq!(cb.read_at_most("public.tiff", 10), FlavorRead::TooLarge { bytes: 11 });
        assert_eq!(cb.read_at_most("public.tiff", 11), FlavorRead::Bytes(vec![1u8; 11]));
        assert_eq!(cb.read_at_most("public.png", 10), FlavorRead::Absent);
    }

    #[test]
    fn a_bounded_read_is_still_a_read() {
        // `tests/privacy.rs` proves the gate by `read_call_count() == 0`. The pipeline reads
        // only through `read_at_most`, so if it stopped being counted every privacy assertion
        // would pass because nothing was *measured*, not because nothing was read.
        let cb = FakeClipboard::new();
        cb.set_contents(&[("public.tiff", vec![1u8; 11])]);

        let _ = cb.read_at_most("public.tiff", 10);
        let _ = cb.read_at_most("public.tiff", 100);

        assert_eq!(cb.read_call_count(), 2);
    }

    #[test]
    fn fake_clipboard_reports_types_without_reading_data() {
        let cb = FakeClipboard::new();
        cb.set_contents(&[
            ("public.utf8-plain-text", b"hello".to_vec()),
            ("public.html", b"<p>hello</p>".to_vec()),
        ]);

        let types = cb.types();

        assert_eq!(types, vec!["public.utf8-plain-text", "public.html"]);
        // The privacy guarantee (spec §7.1 steps 1-2): asking what is on the
        // clipboard must never read the bytes.
        assert_eq!(cb.read_call_count(), 0, "types() must not read data");
    }

    #[test]
    fn concealed_helper_produces_a_flavor_set_the_gate_should_reject() {
        let cb = FakeClipboard::new();
        cb.set_concealed("hunter2");

        let types = cb.types();

        assert!(types.iter().any(|t| CONCEALED_UTIS.contains(&t.as_str())));
        assert_eq!(cb.read_call_count(), 0);
    }

    #[test]
    fn fake_clipboard_bumps_change_count_on_write() {
        let cb = FakeClipboard::new();
        let before = cb.change_count();

        cb.replace_contents(&[("public.utf8-plain-text".into(), b"new".to_vec())])
            .unwrap();

        assert_eq!(cb.change_count(), before + 1);
        assert_eq!(
            cb.read_at_most("public.utf8-plain-text", u64::MAX),
            FlavorRead::Bytes(b"new".to_vec())
        );
    }

    #[test]
    fn fake_clipboard_returns_none_for_an_absent_flavor() {
        let cb = FakeClipboard::new();
        cb.set_text("hi");
        assert_eq!(cb.read_at_most("public.rtf", u64::MAX), FlavorRead::Absent);
    }

    #[test]
    fn fake_paster_records_paste_mode() {
        let p = FakePaster::new();
        p.paste().unwrap();
        p.paste_plain().unwrap();
        assert_eq!(p.calls(), vec![PasteMode::Formatted, PasteMode::Plain]);
    }

    #[test]
    fn denied_paster_errors_rather_than_silently_doing_nothing() {
        let p = FakePaster::denied();
        assert!(matches!(
            p.paste(),
            Err(PlatformError::AccessibilityDenied)
        ));
        assert!(!p.is_permitted());
        assert!(p.calls().is_empty(), "a denied paste must not be recorded");
    }

    #[test]
    fn the_fake_paster_reports_the_key_its_layout_puts_v_on() {
        // The keycode is a property of the layout, not a constant, and the fake has to model
        // that or no test above it can tell the two apart: `Dvorak` puts `v` on 47, which is
        // the case the shipped `const KEY_V: u16 = 9` got wrong.
        assert_eq!(FakePaster::new().paste_key().unwrap().keycode, 9);

        let dvorak = FakePaster::on_layout("Dvorak", 47).paste_key().unwrap();

        assert_eq!(dvorak.keycode, 47);
        assert_eq!(dvorak.layout, "Dvorak");
    }

    #[test]
    fn a_layout_with_no_v_refuses_by_name_and_records_no_paste() {
        // §1.1 through the double: on a layout where no key types `v` — Turkmen ships with
        // macOS and has none — paste-back cannot work, so the fake must refuse and name the
        // layout rather than record a paste that did not happen. A fake that always resolved
        // would leave this path untested on every machine without that layout installed.
        let p = FakePaster::on_layout_with_no_v("Turkmen");

        let err = p.paste().unwrap_err();

        assert!(matches!(err, PlatformError::PasteKeyUnavailable(_)));
        assert!(err.to_string().contains("Turkmen"), "unhelpful message: {err}");
        assert!(p.calls().is_empty(), "a refused paste must not be recorded");
        assert!(
            p.is_permitted(),
            "the permission is granted — this failure is the layout, and conflating the two \
             would send the user to System Settings for nothing"
        );
        assert!(p.paste_plain().is_err(), "plain paste presses the same key");
    }

    /// `DIBS-089`, reversed 2026-10-26: secure keyboard entry hides keystrokes from observers
    /// and does not stop a synthetic ⌘V, so paste-back goes ahead under it.
    #[test]
    fn a_paster_under_secure_input_still_pastes() {
        let p = FakePaster::new().with_secure_input();

        p.paste().unwrap();
        p.paste_plain().unwrap();

        assert_eq!(p.calls(), vec![PasteMode::Formatted, PasteMode::Plain]);
    }

    /// `DIBS-089` criterion 4 — the control the three negative criteria are worthless without.
    ///
    /// **Not** the whole of criterion 4: its *Given* is a `FakeFocusedApp` frontmost on
    /// `com.apple.TextEdit` and its *When* is `paste_clip`, which no test in this repository
    /// can call — it takes `State<'_, AppState>`. What is asserted here is the paster half, at
    /// the layer `DIBS-089`'s own table puts this test in. The `paste_clip` half is reported.
    #[test]
    fn an_ordinary_target_with_the_grant_present_still_gets_its_keystroke() {
        let p = FakePaster::new();

        assert!(p.is_permitted(), "the default fake has the grant");
        assert!(!p.secure_input_enabled(), "the default fake is not shielded");

        p.paste().unwrap();

        assert_eq!(
            p.calls(),
            vec![PasteMode::Formatted],
            "a refusal that refused everything would satisfy every negative criterion above"
        );
    }

    #[test]
    fn fake_hotkeys_rejects_a_duplicate_accelerator() {
        let h = FakeHotkeys::new();
        h.register("surface.clipboard", "CmdOrCtrl+Shift+C").unwrap();

        let err = h.register("surface.ask", "CmdOrCtrl+Shift+C").unwrap_err();

        assert!(matches!(err, PlatformError::HotkeyTaken(_)));
        assert_eq!(h.registered().len(), 1);
    }

    #[test]
    fn fake_hotkeys_unregisters_by_id() {
        let h = FakeHotkeys::new();
        h.register("surface.clipboard", "CmdOrCtrl+Shift+C").unwrap();
        h.register("surface.ask", "Alt+Space").unwrap();

        h.unregister("surface.clipboard");

        assert_eq!(
            h.registered(),
            vec![("surface.ask".to_string(), "Alt+Space".to_string())]
        );
    }

    #[test]
    fn fake_panel_tracks_visibility_and_position() {
        let p = FakePanel::new();
        assert!(!p.is_visible());

        p.show(PanelPosition::AtCursor);
        assert!(p.is_visible());
        assert!(p.is_in_use(), "a show takes the keyboard, as MacPanel's does");
        assert_eq!(p.shown_at(), vec![PanelPosition::AtCursor]);

        p.lose_key();
        assert!(p.is_visible() && !p.is_in_use());

        p.hide();
        assert!(!p.is_visible());
        assert!(!p.is_in_use());
    }

    #[test]
    fn fake_focused_app_reflects_a_mid_test_app_switch() {
        let f = FakeFocusedApp::with_app("com.apple.Safari", "Safari");
        assert_eq!(
            f.frontmost().unwrap().bundle_id.as_deref(),
            Some("com.apple.Safari")
        );

        f.set_frontmost("com.microsoft.VSCode", "Code");

        assert_eq!(
            f.frontmost().unwrap().bundle_id.as_deref(),
            Some("com.microsoft.VSCode")
        );
    }
}
