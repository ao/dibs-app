//! Which physical key types `v` under the keyboard layout the user is *actually* using.
//!
//! ## The defect this replaces
//!
//! `paster.rs` posted `const KEY_V: u16 = 9` as the ⌘V behind **every** paste-back in the
//! product, under a comment asserting that a `CGKeyCode` is physical and therefore correct
//! "on Dvorak, AZERTY and Colemak alike". Half of that is true and the conclusion is
//! backwards: the keycode is physical, which is precisely why the *character* it produces
//! is the layout's decision. Asked what types `v`, macOS answers keycode 9 on ABC, U.S.,
//! AZERTY, QWERTZ, Colemak and Cyrillic — and **47 on Dvorak, 43 on Dvorak-Right, 8 on
//! Turkish and Turkish-Standard**. On Dvorak, ⌘ plus keycode 9 is ⌘K.
//!
//! TextExpander has shipped a preference for this hazard for years and names the
//! consequence in its own help: turning its modern keyboard handling off "also prevents
//! TextExpander from detecting the correct 'V' key (for sending Command+V to Paste in
//! snippet expansions) when using, for example, the Dvorak keyboard layout."
//!
//! ## The mechanism
//!
//! `TISCopyCurrentKeyboardLayoutInputSource` → `kTISPropertyUnicodeKeyLayoutData` →
//! `UCKeyTranslate`, once per physical keycode, asking each key what it types; the answers
//! are a reverse map and `v`'s entry is the key to press. Nothing here consults a table of
//! layout names, because a table of known layouts is the same assumption one level up and
//! the next custom layout defeats it. None of these calls is deprecated (§0):
//! `TextInputSources.h` and `UnicodeUtilities.h` carry availability, not deprecation, and
//! the deprecated route is the one this does **not** take — `KLGetCurrentKeyboardLayout`
//! and `KeyTranslate`.
//!
//! Four decisions worth the words.
//!
//! **Asked with ⌘ held** (`modifierKeyState` = `cmdKey >> 8`), not unmodified, because a
//! layout may answer differently with the modifier down and the event we post has it down.
//! `com.apple.keylayout.DVORAK-QWERTYCMD` exists in order to *be* QWERTY while ⌘ is held:
//! it reports `v` at 47 unmodified and at **9** with ⌘, so the unmodified question would
//! send ⌘. instead of paste on the one layout whose entire purpose is this. The same
//! question is also what makes non-Latin layouts work at all — Russian, Hebrew and Greek
//! produce no `v` from any key unmodified, and all three answer keycode 9 with ⌘ held,
//! because the layout data itself carries a Latin map for command chords.
//!
//! **A refusal rather than a guess.** `com.apple.keylayout.Turkmen` ships with macOS and has
//! no `v` on any key in either state — the Turkmen alphabet has no `v`. There is no keycode
//! that can paste there, so [`LayoutCache::resolve`] fails with the layout's name and
//! `paster.rs` hands that to the user (§1.1). Falling back to 9 would post ⌘ plus whatever
//! key 9 is on that layout, which is a chord the user never asked for arriving in their
//! document: worse than refusing, because it goes *somewhere*.
//!
//! **No ASCII-capable fallback, deliberately.**
//! `TISCopyCurrentASCIICapableKeyboardLayoutInputSource` is the documented remedy for a
//! source with no `uchr` data, and the reason it is not called here is that
//! `TISCopyCurrentKeyboardLayoutInputSource` has already done that job: "if the
//! currently-selected keyboard input source is an input method or mode, the
//! TISInputSourceRef refers to the keyboard layout being used by that input method or mode"
//! (`TextInputSources.h`). Of the 318 input sources installed on a stock macOS 26, every
//! one lacking `uchr` data is an input method — Kotoeri, SCIM, Hangul — never a layout. A
//! second path today would be a branch no test can reach; if a *layout* with no `uchr` data
//! is ever observed, that call is the fix.
//!
//! **One thread at a time**, because HIToolbox `abort()`s the process when two ask at once —
//! see [`TEXT_INPUT_SERVICES`], which is the single most surprising thing in this file and
//! was found by the test binary dying rather than failing.

use crate::platform::{PasteKey, PlatformError, Result};
use core_foundation::base::{CFRelease, TCFType};
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::string::{CFString, CFStringRef};
use std::collections::BTreeMap;
use std::ffi::{c_ulong, c_void};
use std::ops::RangeInclusive;
use std::sync::Mutex;

/// Every virtual keycode a Mac keyboard can report.
///
/// macOS virtual keycodes are 7-bit — `CGKeyCode` is 16 bits wide, but the `uchr` key maps
/// are defined over `0x00..=0x7F` and nothing above that is a key. Walking the whole range
/// rather than a curated list is the point: a custom layout is free to put `v` anywhere,
/// including on a keypad key, and a curated list would be the table this module exists to
/// avoid.
pub const CANDIDATE_KEYCODES: RangeInclusive<u16> = 0..=127;

/// `cmdKey` (`0x0100`) shifted into the high-byte form `UCKeyTranslate` wants.
///
/// See the module header: this is the whole difference between working and not working on
/// DVORAK-QWERTYCMD, Russian and Hebrew.
const CMD_KEY_STATE: u32 = 0x0100 >> 8;

/// `kUCKeyActionDown` — we are asking about a key being pressed, which is the event we post.
const KEY_ACTION_DOWN: u16 = 0;

/// `kUCKeyTranslateNoDeadKeysMask`. Without it, walking the keyboard would leave a dead-key
/// state behind in the layout and the *user's* next keystroke would compose against it.
const NO_DEAD_KEYS: u32 = 1;

// ─── The pure decision ───────────────────────────────────────────────────────

/// Build character → keycode by asking one layout what each of its physical keys types.
///
/// Pure over `typed`, so the searching half is testable against layouts nobody has
/// installed — §2's "put the decisions in a pure module". The effectful half is
/// [`TisLayouts`], which supplies `typed` from `UCKeyTranslate`.
///
/// Lowest keycode wins where two keys produce the same character (a keypad `1` and the
/// number row's `1`), so the answer is deterministic rather than iteration-order luck.
pub fn reverse_map(mut typed: impl FnMut(u16) -> Option<char>) -> BTreeMap<char, u16> {
    let mut map = BTreeMap::new();
    for keycode in CANDIDATE_KEYCODES {
        if let Some(character) = typed(keycode) {
            map.entry(character).or_insert(keycode);
        }
    }
    map
}

/// One keyboard layout, as far as this module cares: what it is called and where its
/// characters live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// `com.apple.keylayout.Dvorak` — stable and unlocalised, so it can key the cache.
    pub id: String,
    /// "Dvorak" — what the menu bar calls it, so a refusal can name what the user sees.
    /// Falls back to the id, because a message with no name in it is a message the user
    /// cannot act on.
    pub name: String,
    /// Character → the keycode that types it with ⌘ held.
    pub keys: BTreeMap<char, u16>,
}

impl Layout {
    pub fn keycode_for(&self, character: char) -> Option<u16> {
        self.keys.get(&character).copied()
    }
}

/// Where layouts come from.
///
/// Two questions rather than one, and the split is what makes the cache honest: asking
/// *which* layout is in force is a handful of framework calls, while asking what its keys
/// type is a 128-step `UCKeyTranslate` walk. The cache re-asks the cheap one on every paste
/// and rebuilds only when the answer moves.
pub trait LayoutSource: Send + Sync {
    /// Everything the reverse map depends on, as one comparable token.
    ///
    /// The active layout's id **and** the keyboard type, because attaching an ISO or JIS
    /// keyboard re-indexes the layout's key maps without changing which layout is selected.
    fn fingerprint(&self) -> Result<String>;

    /// The active layout, walked.
    fn read(&self) -> Result<Layout>;
}

/// The resolved keycode, remembered until the layout moves under us.
///
/// A cache with an explicit staleness check rather than a one-shot `OnceLock`: **a user who
/// switches layout mid-session must not keep the old keycode.** That is the whole reason
/// this type exists, and `kTISNotifySelectedKeyboardInputSourceChanged` is the notification
/// that would announce it. This does not observe that notification, because doing so needs a
/// pumped run loop — which means it cannot be exercised by any test, and a correctness
/// mechanism no test can reach is how the original defect survived. Re-reading the
/// fingerprint is synchronous, costs two framework calls on a path that runs at human speed,
/// and is right in a unit test and in `tauri dev` alike.
pub struct LayoutCache<S: LayoutSource> {
    source: S,
    /// The fingerprint the layout was read under, beside the layout itself.
    cached: Mutex<Option<(String, Layout)>>,
}

impl<S: LayoutSource> LayoutCache<S> {
    pub fn new(source: S) -> Self {
        Self {
            source,
            cached: Mutex::new(None),
        }
    }

    /// Which key to press to type `character` under the layout in force **now**.
    ///
    /// `Err(PlatformError::PasteKeyUnavailable)` when the layout has no such key: there is
    /// no keystroke that would do what the caller asked, and saying so is the only honest
    /// answer (§1.1).
    pub fn resolve(&self, character: char) -> Result<PasteKey> {
        let fingerprint = self.source.fingerprint()?;

        let mut cached = self.cached.lock().unwrap();
        if cached
            .as_ref()
            .is_none_or(|(seen, _)| *seen != fingerprint)
        {
            *cached = Some((fingerprint, self.source.read()?));
        }
        let (_, layout) = cached.as_ref().expect("just populated");

        match layout.keycode_for(character) {
            Some(keycode) => Ok(PasteKey {
                keycode,
                layout: layout.name.clone(),
            }),
            None => Err(PlatformError::PasteKeyUnavailable(layout.name.clone())),
        }
    }

    /// Which layout is currently remembered, or `None` before the first resolve. Test-only:
    /// "whose map is in there?" is otherwise invisible from the outside, and that invisibility
    /// is what would let a stale map ship.
    #[cfg(test)]
    fn cached_layout_id(&self) -> Option<String> {
        self.cached
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, layout)| layout.id.clone())
    }
}

// ─── Text Input Services ─────────────────────────────────────────────────────

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: CFStringRef) -> *mut c_void;
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyLocalizedName: CFStringRef;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;

    /// The `keyboardType` argument `UCKeyTranslate` wants.
    ///
    /// Not deprecated — `Events.h` gives it availability from 10.0 and no deprecation — and
    /// it is the input Apple's own documentation names for this call. CoreGraphics states
    /// the same fact through `CGEventSourceGetKeyboardType`, but that needs a raw
    /// `CGEventSourceRef`, which the `core-graphics` crate only hands out through the
    /// `foreign-types` trait; taking a dependency to read a byte we can read directly is the
    /// worse trade.
    fn LMGetKbdType() -> u8;
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn UCKeyTranslate(
        keyLayoutPtr: *const u8,
        virtualKeyCode: u16,
        keyAction: u16,
        modifierKeyState: u32,
        keyboardType: u32,
        keyTranslateOptions: u32,
        deadKeyState: *mut u32,
        maxStringLength: c_ulong,
        actualStringLength: *mut c_ulong,
        unicodeString: *mut u16,
    ) -> i32;
}

/// Serialises every call into Text Input Services.
///
/// **HIToolbox aborts the process when two threads ask it for the current input source at
/// once.** Not an error return, not an exception: `abort()`, from
/// `islGetInputSourceListWithAdditions`, reached through
/// `TISCopyCurrentKeyboardLayoutInputSource`. Met here first as this crate's test binary
/// dying with SIGABRT while every individual test passed, then reproduced on macOS 26.6 by a
/// dependency-free thirty-line program: two threads, five hundred calls each, signal 6. A
/// warm-up call on the main thread first does not help, and the same walk from one thread
/// survives two thousand rounds.
///
/// Paste-back runs on whichever thread the IPC command arrives on, and an aborted process is
/// not a failure mode a clipboard manager may have — the user loses the app mid-gesture. So
/// every TIS call in Dibs goes through here. The lock is uncontended in practice: it is
/// held for two framework calls on a path that runs at the speed of a keystroke.
static TEXT_INPUT_SERVICES: Mutex<()> = Mutex::new(());

/// Run `f` with the input source of the active keyboard layout, one thread at a time — and, in
/// the app, **on the main thread only**.
///
/// The second rule is macOS 26's: asked off the main thread while its input-source list refreshes
/// (after a layout switch, say), HIToolbox traps — `islGetInputSourceListWithAdditions` →
/// `dispatch_assert_queue_fail`, SIGTRAP — reported against other apps doing exactly this
/// (entune #27, deskflow #10136, mechvibes-dx #95). No test sees it, because nothing refreshes
/// the list in a test; it surfaced when `paste_clip` moved off the main thread and was moved back
/// (the verifier, 2026-10-15). So off the main thread this refuses, by name, rather than ask —
/// a refused paste the toast explains, where the trap is the app gone mid-gesture. Not in this
/// crate's own tests, whose threads are never the main one and whose list never refreshes: the
/// stress test below asks from four of them on purpose.
fn with_current_source<T>(f: impl FnOnce(&InputSource) -> Result<T>) -> Result<T> {
    #[cfg(not(test))]
    if objc2_foundation::MainThreadMarker::new().is_none() {
        return Err(PlatformError::Failed(
            "Dibs asked macOS for the keyboard layout off the main thread, which macOS can stop \
             the app for, so it pressed nothing — the clip is on the clipboard; press ⌘V"
                .to_owned(),
        ));
    }
    // Poisoning is ignored deliberately: this lock guards *Apple's* global state, not an
    // invariant of ours, so a panic somewhere else must not turn every later paste into an
    // error.
    let _serialised = TEXT_INPUT_SERVICES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let source = InputSource::current()?;
    f(&source)
}

/// The real layout source: whatever the user has selected, right now.
pub struct TisLayouts;

impl LayoutSource for TisLayouts {
    fn fingerprint(&self) -> Result<String> {
        with_current_source(|source| Ok(format!("{}/kbd{}", source.id()?, keyboard_type())))
    }

    fn read(&self) -> Result<Layout> {
        with_current_source(|source| {
            let id = source.id()?;
            let name = source
                .string(unsafe { kTISPropertyLocalizedName })
                .unwrap_or_else(|| id.clone());

            let data = source.key_layout_data().ok_or_else(|| {
                PlatformError::Failed(format!(
                    "the {name} keyboard layout publishes no Unicode key layout data, so the \
                     key that types \"v\" cannot be found"
                ))
            })?;

            let keyboard_type = keyboard_type();
            let bytes = data.bytes();
            let keys =
                reverse_map(|keycode| unsafe { character_for(bytes, keyboard_type, keycode) });

            Ok(Layout { id, name, keys })
        })
    }
}

/// Owns the reference `TISCopyCurrentKeyboardLayoutInputSource` hands back.
///
/// The `Copy` in the name is the Core Foundation ownership rule: it arrives at +1 and this
/// process owns it. A guard rather than a `CFRelease` at the end of each function, because
/// every one of those functions has an early return in it. Verified rather than assumed:
/// two thousand copy-and-release rounds on one thread leak nothing and abort nothing, which
/// is how the concurrency abort above was told apart from an over-release.
struct InputSource(*mut c_void);

impl InputSource {
    /// Only through [`with_current_source`], which holds the TIS lock.
    fn current() -> Result<Self> {
        // SAFETY: takes no arguments, and the returned reference is ours to release.
        let raw = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
        if raw.is_null() {
            return Err(PlatformError::Failed(
                "macOS reports no active keyboard layout".to_owned(),
            ));
        }
        Ok(Self(raw))
    }

    /// `com.apple.keylayout.Dvorak`. An input source with no id is not a layout we can
    /// reason about, so it is an error rather than a `None` the caller has to invent a
    /// cache key for.
    fn id(&self) -> Result<String> {
        self.string(unsafe { kTISPropertyInputSourceID })
            .ok_or_else(|| {
                PlatformError::Failed("the active keyboard layout reports no id".to_owned())
            })
    }

    /// A string property of this input source, or `None` if it carries none.
    fn string(&self, key: CFStringRef) -> Option<String> {
        // SAFETY: `TISGetInputSourceProperty` follows the Get rule — the value belongs to
        // the input source, which outlives this call — so the wrapper retains it and
        // releases its own reference on drop.
        unsafe {
            let value = TISGetInputSourceProperty(self.0, key) as CFStringRef;
            (!value.is_null()).then(|| CFString::wrap_under_get_rule(value).to_string())
        }
    }

    /// The `uchr` data, or `None` for a source that has none.
    ///
    /// `TextInputSources.h`: the value is NULL "if the input source is not a keyboard
    /// layout, or is a keyboard layout for which only 'KCHR' data is available".
    fn key_layout_data(&self) -> Option<CFData> {
        // SAFETY: as `string` — Get rule, retained by the wrapper.
        unsafe {
            let value = TISGetInputSourceProperty(self.0, kTISPropertyUnicodeKeyLayoutData)
                as CFDataRef;
            (!value.is_null()).then(|| CFData::wrap_under_get_rule(value))
        }
    }
}

impl Drop for InputSource {
    fn drop(&mut self) {
        // SAFETY: the reference arrived at +1 from `TISCopy…` and nothing else released it.
        unsafe { CFRelease(self.0 as *const c_void) }
    }
}

/// This machine's keyboard type, as `UCKeyTranslate` indexes key maps by.
fn keyboard_type() -> u32 {
    // SAFETY: reads one byte of process-global state and cannot fail.
    u32::from(unsafe { LMGetKbdType() })
}

/// What one physical key types under this layout, **with ⌘ held**.
///
/// # Safety
///
/// `key_layout` must be the `uchr` data of a real keyboard layout, obtained from
/// `kTISPropertyUnicodeKeyLayoutData`. `UCKeyTranslate` parses it as a `UCKeyboardLayout`
/// and trusts its internal offsets.
unsafe fn character_for(key_layout: &[u8], keyboard_type: u32, keycode: u16) -> Option<char> {
    let mut dead_key_state: u32 = 0;
    let mut buffer = [0u16; 4];
    let mut length: c_ulong = 0;

    let status = UCKeyTranslate(
        key_layout.as_ptr(),
        keycode,
        KEY_ACTION_DOWN,
        CMD_KEY_STATE,
        keyboard_type,
        NO_DEAD_KEYS,
        &mut dead_key_state,
        buffer.len() as c_ulong,
        &mut length,
        buffer.as_mut_ptr(),
    );

    // A key that types nothing — every modifier, the function row, the eject key — is the
    // ordinary case, not an error: 107 of the 128 candidates produce text on a U.S. layout.
    if status != 0 || length == 0 {
        return None;
    }

    // Clamped rather than trusted. `UCKeyTranslate` promises not to exceed the buffer, and
    // a slice panic on the paste path would be a crash where a dropped keystroke belongs.
    let length = (length as usize).min(buffer.len());
    String::from_utf16_lossy(&buffer[..length]).chars().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A layout that exists only in this file, described by where it puts characters.
    ///
    /// Deliberately not a copy of any real `uchr` blob: what needs testing is the search and
    /// the cache, and a test that had to install Dvorak to run would run nowhere.
    struct ScriptedSource {
        /// What `fingerprint` answers, changeable mid-test — that *is* the layout switch.
        fingerprint: Mutex<String>,
        /// keycode → character, per layout id.
        layouts: Vec<(String, Vec<(u16, char)>)>,
        /// How many times the walk ran, so "did the cache rebuild?" is observable.
        reads: AtomicUsize,
    }

    impl ScriptedSource {
        fn new(layouts: &[(&str, &[(u16, char)])]) -> Self {
            let layouts: Vec<(String, Vec<(u16, char)>)> = layouts
                .iter()
                .map(|(name, keys)| ((*name).to_owned(), keys.to_vec()))
                .collect();
            Self {
                fingerprint: Mutex::new(layouts[0].0.clone()),
                layouts,
                reads: AtomicUsize::new(0),
            }
        }

        /// The user picks another layout from the menu bar.
        fn select(&self, name: &str) {
            *self.fingerprint.lock().unwrap() = name.to_owned();
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl LayoutSource for ScriptedSource {
        fn fingerprint(&self) -> Result<String> {
            Ok(self.fingerprint.lock().unwrap().clone())
        }

        fn read(&self) -> Result<Layout> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let wanted = self.fingerprint.lock().unwrap().clone();
            let (id, keys) = self
                .layouts
                .iter()
                .find(|(name, _)| *name == wanted)
                .expect("test asked for a layout it did not script");
            let table: Vec<(u16, char)> = keys.clone();
            Ok(Layout {
                id: id.clone(),
                name: id.clone(),
                keys: reverse_map(|keycode| {
                    table.iter().find(|(k, _)| *k == keycode).map(|(_, c)| *c)
                }),
            })
        }
    }

    /// QWERTY, US, ABC, AZERTY, QWERTZ and Colemak all agree on this one.
    const QWERTY: &[(u16, char)] = &[(6, 'z'), (7, 'x'), (8, 'c'), (9, 'v'), (11, 'b')];
    /// Dvorak, from the real `uchr` data: `v` is on the key QWERTY calls `.`.
    const DVORAK: &[(u16, char)] = &[(9, 'k'), (43, 'w'), (47, 'v'), (8, 'j')];
    /// Turkmen, ditto: the alphabet has no `v`, so no key produces one.
    const TURKMEN: &[(u16, char)] = &[(9, 'ý'), (8, 'ç'), (47, '.')];

    #[test]
    fn the_key_that_types_v_is_derived_from_the_layout_rather_than_a_constant() {
        // The original defect exactly: `const KEY_V: u16 = 9` was posted on every layout,
        // so ⌘V was ⌘K for every Dvorak user in the product's only primary verb. Asserts a
        // *relationship* — same question, two layouts, two answers — because asserting `9`
        // on QWERTY is a test a hardcoded constant passes.
        let qwerty = reverse_map(|k| QWERTY.iter().find(|(c, _)| *c == k).map(|(_, ch)| *ch));
        let dvorak = reverse_map(|k| DVORAK.iter().find(|(c, _)| *c == k).map(|(_, ch)| *ch));

        assert_eq!(qwerty.get(&'v'), Some(&9));
        assert_eq!(dvorak.get(&'v'), Some(&47));
        assert_ne!(
            qwerty.get(&'v'),
            dvorak.get(&'v'),
            "the same character must resolve to different keys on different layouts"
        );
    }

    #[test]
    fn a_layout_with_no_v_resolves_to_nothing_rather_than_to_keycode_nine() {
        // Turkmen is real and ships with macOS. The tempting fallback — "no answer, use 9" —
        // would post ⌘ plus whatever key 9 is there (`ý`), which is a chord the user never
        // pressed arriving in their document.
        let turkmen = reverse_map(|k| TURKMEN.iter().find(|(c, _)| *c == k).map(|(_, ch)| *ch));

        assert_eq!(turkmen.get(&'v'), None);
        assert_eq!(turkmen.get(&'ý'), Some(&9), "keycode 9 is a real key there");
    }

    #[test]
    fn two_keys_that_type_the_same_character_resolve_to_the_lower_keycode() {
        // Keypad `1` and the number row's `1` both type `1`. Without a stated winner the
        // answer would depend on iteration order, and a paste-back that changes key between
        // runs is the kind of bug that gets closed as "cannot reproduce".
        let map = reverse_map(|k| match k {
            18 => Some('1'),
            83 => Some('1'),
            _ => None,
        });

        assert_eq!(map.get(&'1'), Some(&18));
    }

    #[test]
    fn the_resolved_key_is_the_one_the_active_layout_names() {
        // The cache's happy path, and the wiring between the two halves: a layout whose
        // scripted table says 47 must produce a `PasteKey` of 47, carrying the layout's name
        // so a caller can say which layout it came from.
        let cache = LayoutCache::new(ScriptedSource::new(&[("Dvorak", DVORAK)]));

        let key = cache.resolve('v').expect("Dvorak has a v");

        assert_eq!(key.keycode, 47);
        assert_eq!(key.layout, "Dvorak");
    }

    #[test]
    fn a_layout_with_no_v_is_refused_by_name_rather_than_answered() {
        // §1.1: this error message is what reaches the toast, so the test asserts the text
        // names the layout. "Paste failed" alone tells the user nothing they can act on —
        // the whole point of carrying the name this far.
        let cache = LayoutCache::new(ScriptedSource::new(&[("Turkmen", TURKMEN)]));

        let err = cache.resolve('v').expect_err("Turkmen has no v");

        assert!(matches!(err, PlatformError::PasteKeyUnavailable(_)));
        assert!(
            err.to_string().contains("Turkmen"),
            "the refusal must name the layout that defeated it: {err}"
        );
    }

    #[test]
    fn the_cached_map_is_rebuilt_when_the_user_switches_layout() {
        // A user who switches layout mid-session must not keep the old keycode. Caching the
        // walk in a `OnceLock` would pass every other test in this file and paste ⌘K into
        // the first Dvorak document after a switch.
        let source = ScriptedSource::new(&[("U.S.", QWERTY), ("Dvorak", DVORAK)]);
        let cache = LayoutCache::new(source);

        assert_eq!(cache.resolve('v').unwrap().keycode, 9);
        assert_eq!(cache.resolve('v').unwrap().keycode, 9);
        assert_eq!(cache.source.reads(), 1, "the walk must be cached, not repeated");
        assert_eq!(cache.cached_layout_id().as_deref(), Some("U.S."));

        cache.source.select("Dvorak");

        assert_eq!(cache.resolve('v').unwrap().keycode, 47);
        assert_eq!(cache.source.reads(), 2, "a layout change must rebuild the map");
        assert_eq!(cache.cached_layout_id().as_deref(), Some("Dvorak"));
    }

    #[test]
    fn a_layout_that_cannot_be_read_fails_rather_than_returning_an_empty_map() {
        // An empty map would resolve to `None` and read as "this layout has no v", which is
        // a different fact with a different remedy. Distinguishing them is why `read`
        // returns a `Result` instead of a `Layout` with nothing in it.
        struct Unreadable;
        impl LayoutSource for Unreadable {
            fn fingerprint(&self) -> Result<String> {
                Ok("broken".to_owned())
            }
            fn read(&self) -> Result<Layout> {
                Err(PlatformError::Failed("no uchr data".to_owned()))
            }
        }

        let err = LayoutCache::new(Unreadable).resolve('v').unwrap_err();

        assert!(matches!(err, PlatformError::Failed(_)));
    }

    #[test]
    fn the_active_layout_answers_and_the_key_it_names_really_types_v() {
        // The live query, asserted as a round trip so it holds on any machine: whatever
        // keycode this layout puts `v` on, asking that key again must answer `v`. That
        // catches the things a scripted layout cannot — a wrong `modifierKeyState`, a
        // mis-declared `UniCharCount` width, an unretained `CFData` — while staying true on
        // a Dvorak Mac, where the same assertion holds with a different number.
        let layout = match TisLayouts.read() {
            Ok(layout) => layout,
            // Honest rather than green: a layout with no `uchr` data is a real state, and
            // this test's claim is about the query, not about the machine's layout.
            Err(e) => {
                eprintln!("no readable active layout on this machine: {e}");
                return;
            }
        };

        assert!(
            !layout.keys.is_empty(),
            "the {} layout produced no characters at all",
            layout.name
        );

        if let Some(keycode) = layout.keycode_for('v') {
            let again = with_current_source(|source| {
                let data = source
                    .key_layout_data()
                    .ok_or_else(|| PlatformError::Failed("no uchr data".to_owned()))?;
                Ok(unsafe { character_for(data.bytes(), keyboard_type(), keycode) })
            })
            .expect("the layout read a moment ago is still readable");

            assert_eq!(again, Some('v'), "keycode {keycode} does not type v after all");
        } else {
            // Turkmen and friends. The claim then is that the refusal is what happens.
            assert!(matches!(
                LayoutCache::new(TisLayouts).resolve('v'),
                Err(PlatformError::PasteKeyUnavailable(_))
            ));
        }
    }

    #[test]
    fn the_active_layout_can_be_asked_from_several_threads_at_once() {
        // Not a hypothetical: without `TEXT_INPUT_SERVICES` this **aborts the process**, and
        // it did. This crate's test binary died with signal 6 while every test in it passed
        // when run alone, because HIToolbox calls `abort()` in
        // `islGetInputSourceListWithAdditions` when two threads ask for the current input
        // source at the same time. A dead process cannot report a failure, which is why this
        // is a stress loop with no assertion in the body: surviving *is* the claim.
        //
        // In the app every TIS call is on the main thread (`with_current_source` refuses any
        // other), so this concurrency can no longer happen there; the lock stays as the second
        // line, and this keeps it honest. It was a real path once: paste-back resolved the layout
        // on whichever thread the IPC command arrived on.
        let threads: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    for _ in 0..50 {
                        // A fresh cache each round, so every iteration really does hit TIS
                        // rather than answering from a map built by the previous one.
                        let _ = LayoutCache::new(TisLayouts).resolve('v');
                    }
                })
            })
            .collect();

        for thread in threads {
            thread.join().expect("a thread asking for the layout panicked");
        }
    }

    /// Asserts the **machine's** selected input source, which no assertion can make true.
    /// Run it on purpose on a Mac set to a QWERTY-family layout:
    /// `cargo test -- --ignored the_us_family_layouts_put_v_on_keycode_nine`
    ///
    /// Kept rather than deleted because it is the only check that the derived number agrees
    /// with the constant this module replaced — i.e. that the fix did not change behaviour
    /// for the layout almost everyone uses, which is the regression a live Mac can see and
    /// CI cannot.
    #[test]
    #[ignore = "asserts this machine's active input source is a QWERTY-family layout; run explicitly"]
    fn the_us_family_layouts_put_v_on_keycode_nine() {
        let layout = TisLayouts.read().expect("a readable active layout");
        assert_eq!(
            layout.keycode_for('v'),
            Some(9),
            "{} does not put v on 9 — is this machine on Dvorak?",
            layout.name
        );
    }
}
