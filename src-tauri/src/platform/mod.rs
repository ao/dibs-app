//! Platform abstraction — spec §5.4.
//!
//! Every native call in Dibs goes through one of these traits. Two payoffs,
//! and the second matters more day to day:
//!
//! 1. Linux support later is an implementation behind a trait, not a rewrite.
//! 2. The capture pipeline is fully testable in CI against [`fake`], with zero
//!    native calls and no macOS permissions.
//!
//! INVARIANT: no `objc2` or `core_graphics` import may appear outside
//! `platform/macos/`. `tests/architecture.rs` enforces this.

pub mod fake;
pub mod geometry;
/// A native confirmation in front of the panel, and the keyboard handed back after: the steps,
/// tested here; `macos/alert.rs` is the AppKit host.
pub mod in_front;

#[cfg(target_os = "macos")]
pub mod macos;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    /// The user has not granted Accessibility. Surfaced to the UI as a visible
    /// banner and a degraded copy-only mode — never a silent no-op (spec §10).
    #[error("accessibility permission not granted")]
    AccessibilityDenied,

    /// Another application already owns this accelerator. Shown in settings so
    /// the user can rebind; never fatal at launch.
    #[error("hotkey `{0}` could not be registered (already in use?)")]
    HotkeyTaken(String),

    #[error("platform call failed: {0}")]
    Failed(String),

    /// No key on the active keyboard layout types `v`, so there is no ⌘V to synthesise.
    ///
    /// Carries the layout's *localised* name, because that is the only part the user can act
    /// on: `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no
    /// `v`, so paste-back genuinely cannot work there. Naming it is the whole message — "paste
    /// failed" would send the user looking for a permission they have already granted (§1.1).
    ///
    /// Never a fallback to the QWERTY keycode. That posts ⌘ plus whatever key that position
    /// holds, which is a chord the user never pressed arriving in their document — worse than
    /// refusing, because it goes *somewhere*.
    #[error(
        "no key on the {0} keyboard layout types \"v\", so Dibs cannot press ⌘V for you — \
         the clip is on the clipboard; paste it from the app's Edit menu"
    )]
    PasteKeyUnavailable(String),

    /// A clipboard write that failed part-way while the pasteboard was still Dibs's.
    ///
    /// `counts` are the changes it made, and they are certainly Dibs's own — nothing else
    /// wrote in between — so `self_write` marks them rather than let capture record half a paste
    /// as a copy. The clipboard holds part of the clip; `why` is what the user reads.
    #[error("{why}")]
    PartlyWritten {
        counts: std::ops::RangeInclusive<u64>,
        why: String,
    },

    /// Another process changed the one system pasteboard between AppKit's clear and publish calls.
    /// The prepared Dibs item may be present, but the state cannot be attributed to this write.
    #[error("Another app copied at the same moment; check your clipboard.")]
    ClipboardChangedDuringWrite {
        counts: std::ops::RangeInclusive<u64>,
    },
}

pub type Result<T> = std::result::Result<T, PlatformError>;

/// Classify the counts around one native clear-and-publish sequence. AppKit has no atomic
/// compare-and-swap, so any count other than the single increment produced by Dibs means another
/// process wrote during the sequence and the final clipboard cannot be attributed to this write.
pub fn classify_clipboard_write_counts(
    cleared: u64,
    written: u64,
) -> Result<std::ops::RangeInclusive<u64>> {
    let counts = cleared..=written;
    if written == cleared.saturating_add(1) {
        Ok(counts)
    } else {
        Err(PlatformError::ClipboardChangedDuringWrite { counts })
    }
}

/// The sync reader's thread policy for dataless File Provider files. A read only goes through this
/// seam after the path and opened descriptor have both passed their placeholder checks. macOS
/// disables automatic materialisation on the current thread immediately before the read, so an
/// eviction in that last interval fails with `EDEADLK` instead of downloading bytes unasked.
pub trait DatalessFilePolicy: Send + Sync + std::fmt::Debug {
    fn read_to_end(
        &self,
        reader: &mut dyn std::io::Read,
        bytes: &mut Vec<u8>,
    ) -> std::io::Result<usize>;
}

/// Platforms without dataless File Provider files. Production macOS never uses this implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct PortableDatalessFilePolicy;

impl DatalessFilePolicy for PortableDatalessFilePolicy {
    fn read_to_end(
        &self,
        reader: &mut dyn std::io::Read,
        bytes: &mut Vec<u8>,
    ) -> std::io::Result<usize> {
        reader.read_to_end(bytes)
    }
}

/// Pasteboard types that mean "do not record this". Reading these UTIs from the
/// *type list* — before touching any data — is the product's core privacy
/// guarantee (spec §7.1).
///
/// `ConcealedType` is what password managers set. `TransientType` and
/// `AutoGeneratedType` are set by tools that put things on the clipboard as a
/// side effect and do not intend them to be kept. Those three are the
/// `nspasteboard.org` convention, and they stay first and in this order because
/// `tests/privacy.rs` iterates this array and asserts the partition.
///
/// The rest are **legacy per-vendor markers**, here because a manager that never
/// moved to the convention is exactly the case a marker rule has to cover. They
/// are the five Maccy ships by default in `ignoredPasteboardTypes`, each exact
/// string read at source (Maccy's README and `Defaults.Keys+Names.swift`; four of
/// them on `nspasteboard.org` too) rather than spelled from memory — the same
/// argument the settings keys in `capture/filter.rs` carry applies to a pasteboard
/// type: one misspelled is a privacy rule that silently does nothing. 1Password's
/// pre-convention type and Peter Maurer's transient type (TextExpander, Butler)
/// came first. TypeIt4Me's, KeeWeb's and Typinator's (`Pasteboard generator type`,
/// a bare pre-UTI string with spaces in it) followed once DIBS-056's amendment of
/// 2026-10-05 replaced its "exactly five" with a floor of eight: the five had been
/// a procedural number, not an evidential one. Appended, never reordered, for the
/// reason the three above keep their order.
///
/// `com.apple.is-sensitive` is Apple's own instruction not to retain a copy. It
/// was absent here until the Dibs release audit found that a readable text flavor
/// beside it passed the gate. It stays after the older entries because this list
/// is append-only evidence, not a taxonomy.
///
/// What the user cannot do is add a type of their own. Maccy's list is editable;
/// that is a setting, which is a feature with its own schema entry (`AGENTS.md`
/// §1.7), not a fix.
///
/// **What no entry here reaches, and adding one cannot fix it.** Apple's own
/// Passwords app puts nothing but `public.utf8-plain-text` on the pasteboard —
/// FB16674754, open against macOS 15.2 — and the copy can come from its menu-bar
/// popover, where the frontmost application is whatever the user was logging in
/// to. So neither this array nor an application denylist reaches it.
/// `tests/privacy.rs` asserts that Dibs *captures* that clip rather than
/// leaving the next reader to assume the list covers it.
pub const CONCEALED_UTIS: &[&str] = &[
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "org.nspasteboard.AutoGeneratedType",
    "com.agilebits.onepassword",
    "de.petermaurer.TransientPasteboardType",
    "com.typeit4me.clipping",
    "net.antelle.keeweb",
    "Pasteboard generator type",
    "com.apple.is-sensitive",
];

/// Read and write the system clipboard.
pub trait Clipboard: Send + Sync {
    /// Monotonic counter the OS increments on every clipboard change. Cheap
    /// enough to poll; the capture loop calls this five times a second.
    fn change_count(&self) -> u64;

    /// The UTIs currently on the clipboard.
    ///
    /// MUST NOT read any clipboard *data*. The capture pipeline calls this
    /// first and drops concealed content before a single byte is read. An
    /// implementation that reads data to answer this is a security defect, not
    /// a performance one.
    fn types(&self) -> Vec<String>;

    /// One flavor's bytes, but only if there are at most `max_bytes` of them. The one data
    /// read: pass `u64::MAX` for the whole of it.
    ///
    /// There is no way on macOS to learn a flavor's size without fetching it (see
    /// `capture::limits`), so this cannot spare the pasteboard transfer. What it spares is
    /// the copy into Rust, and everything downstream of that, for a flavor the capture
    /// pipeline is going to drop anyway — so an implementation measures **before** it
    /// copies, and decides with [`FlavorRead::fits`].
    ///
    /// There used to be an unbounded `read` beside it. Once capture moved to this, nothing in
    /// production called it, and an unbounded read left on the trait is the call the next
    /// feature would reach for and so bypass the ceiling (`AGENTS.md` §1.8).
    ///
    /// A data read, so it is subject to the rule `types` exists for: never before the type
    /// list has been checked.
    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead;

    /// Replace the clipboard with these flavors. Order matters: the first is
    /// treated as primary by most applications.
    ///
    /// The macOS implementation prepares every flavor on one pasteboard item before clearing the
    /// old contents, then publishes that item with one `writeObjects:` call. A failure while
    /// preparing therefore leaves the old clipboard untouched; a failure after the clear leaves
    /// an empty board and is reported with the count that `self_write` registers as refused. Dibs
    /// never reads the old flavors in order to restore them, because doing so could pull a password
    /// into this process before its type-list gate (§1.3).
    fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> Result<()>;

    /// [`Self::replace_contents`], and the `changeCount`s the write itself produced, first to last.
    ///
    /// Dibs's provenance registry keys the final count in this range after the platform has
    /// finished writing every flavor. The intermediate counts exist only so a partial failure can
    /// still be registered as refused. No caller reads `changeCount` after the write, because that
    /// could already name another application's copy.
    ///
    /// The default reads the count either side of [`Self::replace_contents`], which is exact only when
    /// nothing else writes in between — true of a test double, and the reason the macOS
    /// implementation overrides it with the numbers AppKit returns.
    fn replace_contents_counted(
        &self,
        flavors: &[(String, Vec<u8>)],
    ) -> Result<std::ops::RangeInclusive<u64>> {
        let before = self.change_count();
        self.replace_contents(flavors)?;
        Ok(before.saturating_add(1)..=self.change_count())
    }

    /// The TIFF AppKit makes of this PNG: an `NSBitmapImageRep` read from the PNG's bytes, tagged
    /// with `profile` when there is one, and its `TIFFRepresentation`, which writes the profile
    /// and the resolution out — so the picture pastes in the same colours at the same size.
    ///
    /// `profile` is the PNG's own `iCCP` profile, and the tag is not redundant: since macOS 26
    /// ImageIO writes a `cICP` chunk beside `iCCP`, AppKit's PNG reader prefers `cICP`, and a
    /// screenshot tagged with the display's own profile came back carrying the system's Display P3
    /// instead (the verifier, 2026-10-15: a 4,064-byte display profile became 536 bytes).
    ///
    /// Neither a read nor a write of the pasteboard; it touches neither. It is on this trait
    /// because a pasteboard is the only place these bytes go: a screenshot's TIFF is not stored
    /// when this rebuilds it exactly, and paste puts the rebuild in the slot the copy's own TIFF
    /// had (`capture::rebuild`). The check at capture and the paste must make the TIFF the same
    /// way or the check proves nothing, and this is the one way both make it.
    ///
    /// `Err` when AppKit will not read the bytes as an image, or the profile as one.
    fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> Result<Vec<u8>>;

    /// The file URLs of the pasteboard's items, in item order, each as a path URL
    /// (`file:///Users/…`) — what a copy of several files in Finder is — at most
    /// [`MAX_FILE_URLS`] of them, and no more than `max_bytes` of URL in all; and how many
    /// items there are. An item whose URL is not one, or names no file, is left out.
    ///
    /// [`Self::read_at_most`] cannot answer this: one flavour is one item's, and on macOS
    /// `dataForType:` reads the first item that has it, so a copy of three files was one.
    /// The capture pipeline keeps that first item's flavour as what pastes, and lists the
    /// paths from this (`meta.filePaths`, with `fileCount` from `items`), because the plain
    /// text Finder puts beside the URLs is the files' *names*, and a name is not a path
    /// Reveal in Finder can open.
    ///
    /// Bounded both ways because a copy can be of 50,000 files: one read per item, on the
    /// capture thread, and every path in `meta`, which goes to the webview with every list.
    /// `max_bytes` is the type's own ceiling (`clipboard.maxFlavorBytes`), so a copy of many
    /// files is held to what one flavour of the type may be.
    ///
    /// A data read, under the rule [`Self::types`] exists for: the pipeline asks only once
    /// the gate has cleared `public.file-url`. The default is the one item
    /// [`Self::read_at_most`] reads, for a pasteboard that has only one.
    fn file_urls(&self, max_bytes: u64) -> FileUrls {
        match self.read_at_most("public.file-url", max_bytes) {
            FlavorRead::Bytes(bytes) => {
                let urls: Vec<String> = String::from_utf8_lossy(&bytes)
                    .lines()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .take(MAX_FILE_URLS)
                    .map(str::to_owned)
                    .collect();
                FileUrls { items: urls.len(), urls }
            }
            FlavorRead::Absent | FlavorRead::TooLarge { .. } => FileUrls::default(),
        }
    }
}

/// Register global hotkeys. Ids are surface-scoped, e.g. `surface.clipboard`.
pub trait Hotkeys: Send + Sync {
    fn register(&self, id: &str, accelerator: &str) -> Result<()>;
    fn unregister(&self, id: &str);
}

/// Where a panel should appear. Mirrors Maccy's `popupAt` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPosition {
    AtCursor,
    ScreenCenter,
    WindowCenter,
    MenuBarIcon,
    LastPosition,
}

/// A non-activating overlay window: it takes key input without deactivating the
/// application the user was in. That property is the precondition for
/// paste-back, and it is why the runtime spike gates the project.
pub trait Panel: Send + Sync {
    fn show(&self, at: PanelPosition);
    fn hide(&self);
    fn is_visible(&self) -> bool;

    /// Whether the user is using the panel: on screen, on the Space they are looking at, and
    /// with Dibs holding the keyboard — the panel or a window it opened (the save dialog, the
    /// colour picker). Requiring the panel itself to be key made the chord, with either of those
    /// open, re-show the panel instead of closing it (re-check, 2026-10-26).
    ///
    /// Not the same as [`Self::is_visible`], and treating the two as one was a bug. The panel
    /// does not hide when the user clicks into another application, so it can be on screen while
    /// someone else's window takes the typing — or, after a display is unplugged, nowhere the
    /// user can see. The chord read all of those as "open, so close it": the first press hid the
    /// panel the user was reaching for, and only a second brought it back; Settings… opened its
    /// pane in a panel that could not be typed into (review, 2026-10-26). `Surfaces` closes only
    /// a panel in use and shows any other.
    fn is_in_use(&self) -> bool;

    /// Whether one of Dibs's windows holds the keyboard, wherever the panel is.
    ///
    /// For the one state between "in use" and "not": visible and holding the keyboard, but not
    /// where the user is looking — a show whose Space repair did not land. Showing it again is a
    /// retry, so the chord could never close it; `Surfaces::toggle` closes it on a second press.
    fn has_keyboard(&self) -> bool;

    /// Exclude the window from screen recordings and sharing.
    ///
    /// Answers a real Maccy request (#1126, #1017): a clipboard history is
    /// exactly the window you do not want visible when you share your screen.
    /// Default-on in Dibs.
    fn set_excluded_from_capture(&self, excluded: bool);

    /// Whether this panel has the keyboard — is the key window — now.
    ///
    /// A synthetic ⌘V goes to the key window, and while the panel is up *it* is the key window
    /// ([`Self::show`] makes it so, or it could not be typed in). So a paste waits for this to be
    /// false before it presses anything (`ipc::commands::paste_clip`); pressing first typed the
    /// clip into Dibs's own search field.
    fn is_key(&self) -> bool;

    /// Put the panel back on screen where it was, **without** taking the keyboard.
    ///
    /// For "keep open after paste": the panel steps aside so the ⌘V reaches the app the user was
    /// in, and comes back without becoming key — becoming key at once could take the ⌘V back
    /// before that app has read it. [`Self::make_key`] gives it the keyboard back a moment later.
    fn show_without_key(&self);

    /// Take the keyboard again, where the panel already is — without activating Dibs, which
    /// would make it the frontmost app and the next paste's target.
    fn make_key(&self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMode {
    Formatted,
    Plain,
}

/// The physical key a synthetic ⌘V has to press, and the layout that decided it.
///
/// Exists because the keycode is **not** a constant. A `CGKeyCode` is physical, which is
/// exactly why the character it types is the active layout's decision: `v` is keycode 9 on
/// ABC, U.S., AZERTY, QWERTZ and Colemak, 47 on Dvorak, 43 on Dvorak-Right and 8 on Turkish.
/// `platform::macos::keylayout` derives it by asking the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteKey {
    /// The virtual keycode that types `v` under the layout in force **now**.
    pub keycode: u16,
    /// What the menu bar calls that layout, so a message can name it.
    pub layout: String,
}

/// Paste into whichever application had focus before the panel appeared.
pub trait Paster: Send + Sync {
    fn paste(&self) -> Result<()>;

    /// Delivers the keystroke only. Writing a plain-text-only flavor set to the
    /// clipboard first is the caller's job.
    fn paste_plain(&self) -> Result<()>;

    /// Whether the OS has granted the permission `paste` requires. Checked
    /// before every paste so a revoked grant produces an error rather than a
    /// keystroke that goes nowhere.
    fn is_permitted(&self) -> bool;

    /// Which key a paste will press, and under which layout.
    ///
    /// Separate from [`Self::paste`] for the same reason [`Self::is_permitted`] is: the two
    /// reasons paste-back cannot work are both facts about the machine that the user is
    /// entitled to *before* pressing ↵, and a caller that can only find out by pasting has
    /// to paste to find out. `Err(PlatformError::PasteKeyUnavailable)` is the layout that
    /// has no `v` at all.
    fn paste_key(&self) -> Result<PasteKey>;

    /// Which of the keys that would change a synthetic ⌘V the user is still holding.
    ///
    /// A paste is often chosen with a modifier down (⇧↵, ⌘⇧↵) and pressed a few milliseconds
    /// later, and a key still held reaches the app with the synthetic ⌘V: ⇧⌘V is "Paste and Match
    /// Style" in most apps, and ⌃⌘V is Dibs's own default hotkey. So a paste waits, briefly,
    /// for these to come up (`ipc::commands::press_step`).
    fn held_modifiers(&self) -> HeldModifiers;
}

/// [`Paster::held_modifiers`]' answer.
///
/// ⌘ is not in it: the keystroke carries ⌘ anyway, so a ⌘ still down changes nothing. Nor are
/// Caps Lock — a state, not a key held — and fn, which changes nothing about a letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeldModifiers {
    /// ⌃ — kept apart because ⌃⌘V is the chord that opens Dibs: a ⌃ that rides on the ⌘V
    /// reopens the panel instead of pasting.
    pub control: bool,
    /// ⇧ or ⌥.
    pub shift_or_option: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub bundle_id: Option<String>,
    pub name: Option<String>,
}

/// Inspect and act on an application bundle on disk.
///
/// The three native calls behind the launcher's app verbs — "for the applications in
/// the list that appear, it would be great to have Actions for them as well.. you could
/// 'open in Finder', 'Delete them', 'view their filesize'".
///
/// Deliberately **not** including the size. A bundle's size is a directory walk that
/// `std::fs` does perfectly well on any platform, so it lives in
/// `actions::appverbs::bundle_size` where it is testable in CI against a temporary
/// directory. Only the three things that genuinely need AppKit are here.
pub trait Bundles: Send + Sync {
    /// Whether a captured directory entry is still present. Finder can reveal folders and a
    /// symlink whose target has gone, so inspect the entry itself rather than following it with
    /// `Path::exists`.
    fn path_exists(&self, path: &std::path::Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    /// Show the bundle in Finder, selected, the way Finder's own Reveal does.
    fn reveal(&self, path: &std::path::Path) -> Result<()>;

    /// `CFBundleShortVersionString` — the version a user would recognise.
    ///
    /// `None` is ordinary: a bundle may omit the key, and this reads the plist through
    /// AppKit precisely so a *binary* plist answers too (which is why
    /// `apps::display_name`'s XML-only sniffing is not reused here).
    fn version(&self, path: &std::path::Path) -> Option<String>;

    /// Hand a path to whatever application owns it, the way a double-click would.
    ///
    /// "how do i access files/folders, go to links, go to urls, all that sort of thing?" — the
    /// answer was *you cannot*: `file.open`, `file.reveal` and `file.quickLook` were all in
    /// `builtin::DEFERRED`, so a `File` clip had no verbs and could only be pasted.
    ///
    /// Takes a `Path`, not a URL string, and that is the boundary: the caller cannot smuggle
    /// a `javascript:` or `x-apple.systempreferences:` scheme through a type that can only
    /// hold a filesystem location. URLs go through [`Self::open_url`], which allowlists.
    fn open_path(&self, path: &std::path::Path) -> Result<()>;

    /// Open an `http`, `https` or `mailto` link in the user's browser.
    ///
    /// **Allowlisted, and the allowlist is the whole point.** A clip's text is arbitrary user
    /// data that arrived from another application, so a scheme this does not recognise is
    /// refused rather than handed to Launch Services — `x-apple.systempreferences:` reaches
    /// every pane on the machine, and the `PrivacyPane` enum exists precisely so the webview
    /// can never name one. This is the same rule for clip content.
    fn open_url(&self, url: &str) -> Result<()>;

    /// Move the bundle to the user's Trash.
    ///
    /// The Trash, never `remove_dir_all`. Deleting an application outright is
    /// unrecoverable without a re-download and, for anything bought outside the App
    /// Store, possibly without a licence key; the Trash is the same gesture Finder
    /// makes and the user can put it back. An error here is expected and must be
    /// surfaced — `/Applications` is often not writable by the logged-in user.
    fn trash(&self, path: &std::path::Path) -> Result<()>;

    /// The bundle's own icon as PNG bytes, `edge` × `edge` device pixels, or `None`.
    ///
    /// **Never on a render or keystroke path.** A launcher row has to paint before any
    /// icon exists, and the launcher re-ranks on every keystroke, so the one caller
    /// (`actions::appicon::IconCache`) runs this off the UI thread and caches the answer
    /// per bundle. Measured on this machine: 13–50 ms the first time a bundle is asked
    /// for, 0.4–2 ms once Icon Services has it. Neither belongs between a key and a list.
    ///
    /// `None` is an ordinary answer, not a failure — the same discipline
    /// [`Self::version`] uses, and the reason this is not a `Result`: a bundle whose icon
    /// will not rasterise leaves the row's fallback glyph in place, and there is nothing
    /// a user could do about it if we told them.
    ///
    /// **The existence check belongs in the implementation, because AppKit will not do
    /// it.** `-[NSWorkspace iconForFile:]` is typed to return an image rather than an
    /// optional, and for a path that is not there it answers a generic icon rather than
    /// nothing. Without the check, a bundle deleted since the catalogue last walked would
    /// paint that generic mark in the row — a plausible-looking wrong answer, which is the
    /// same trap [`Self::reveal`] records above.
    ///
    /// A path that *does* exist but is not a usable bundle is a different case and is
    /// deliberately **not** filtered. Measured, at 72 px: an empty `Foo.app` directory and
    /// one with a `Contents` but no readable plist both rasterise to the same 5,795-byte
    /// image — the generic *application* icon, distinct from the generic document icon a
    /// plain file gets (4,397 bytes) and from a folder's (1,863). That is exactly what
    /// Finder and Spotlight show for the same bundle, so answering it is agreeing with the
    /// rest of the machine; suppressing it in favour of Dibs's own outline glyph would
    /// make this the only surface on the Mac that disagrees.
    ///
    /// `edge` is a parameter rather than a constant because the leading slot is
    /// `calc(var(--dibs-text) * 1.6)` and the text size is a user dial, so the pixel count
    /// is the caller's decision — and a test can ask for one pixel.
    fn icon_png(&self, path: &std::path::Path, edge: u32) -> Option<Vec<u8>>;
}

/// The system's own save dialog — "when we go into the actions of an image, we should be
/// able to 'save as' the image to somewhere".
///
/// Asks for a location and nothing else; writing the file is the caller's, in portable Rust
/// where a test can watch it. **The user picking the location is the consent** for the
/// write, as it is in every Mac application, and the dialog itself asks before replacing a
/// file that is already there.
pub trait SaveDialog: Send + Sync {
    /// Show the dialog with `suggested_name` in its name field and wait for the user.
    ///
    /// `Ok(None)` is the user cancelling — ordinary, not a failure. **Blocks the calling
    /// thread** until they answer, for as long as they take, so it must never be called on
    /// the main thread (the dialog runs there) or on an async executor's own thread.
    fn ask(&self, suggested_name: &str) -> Result<Option<std::path::PathBuf>>;
}

/// The system's folder chooser — Settings › Obsidian's "Choose folder…" (`vault::commands`).
///
/// Asks for a folder and nothing else; whether it is a vault is the caller's to check, in
/// portable Rust. `Ok(None)` is the user cancelling. **Blocks the calling thread** until they
/// answer, so like [`SaveDialog::ask`] it must never be called on the main thread or on an
/// async executor's own thread; and it shares the save dialog's one-at-a-time rule — a second
/// request, of either kind, is refused while one is open.
pub trait FolderDialog: Send + Sync {
    fn ask(&self, message: &str) -> Result<Option<std::path::PathBuf>>;

    /// [`Self::ask`], opened on `start` when it is a folder, its button saying `prompt`: Settings ›
    /// Sync's chooser, which opens on a cloud service's own folder — choosing it in the system's
    /// window is how macOS lets Dibs use that service's files (sync's providers.md R35).
    fn ask_from(&self, message: &str, prompt: &str, start: Option<&std::path::Path>) -> Result<Option<std::path::PathBuf>> {
        let _ = (prompt, start);
        self.ask(message)
    }
}

// ─── The machine itself ──────────────────────────────────────────────────────

/// Light or dark, as the OS reports it.
///
/// Two variants and no `Unknown`: [`SystemControls::appearance`] returns an `Option`, so
/// "the OS did not say" is a `None` at the one call site that has to handle it rather than
/// a third variant every `match` carries forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    /// The other one.
    ///
    /// So a toggle verb reads `set_appearance(current.toggled())` and the *decision* lives
    /// in `actions::system` where a test can watch it — not inside a native `toggle_dark_mode`
    /// where nothing can.
    pub fn toggled(self) -> Self {
        match self {
            Appearance::Light => Appearance::Dark,
            Appearance::Dark => Appearance::Light,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// Machine-wide switches: power, sound, appearance, disks, radios.
///
/// ## Why one trait rather than five
///
/// `Power`, `Sound`, `Appearance`, `Disks`, `Radios` would be tidier on paper and worse in
/// practice: there is exactly one implementation (`macos::MacSystemControls`) and exactly
/// one fake, so splitting would multiply the fakes and the `Arc`s in `AppState` without
/// making a single verb more testable.
///
/// ## Readers return `Option`, setters return `Result`, and nothing here toggles
///
/// Every toggle in `actions::system` is read → decide → set, and the deciding half is a
/// pure `if` in the verb table. A `toggle_muted()` on this trait would move that decision
/// into native code, where the only way to test "⌘K → Mute on a muted Mac unmutes it" is
/// to have a Mac with the speaker on. `None` from a reader is ordinary rather than an
/// error: a Mac with no output device has no volume, and the verb's job is then to say so
/// rather than to guess.
pub trait SystemControls: Send + Sync {
    // ── Power ───────────────────────────────────────────────────────────────

    /// Show the login window without ending the session.
    fn lock_screen(&self) -> Result<()>;

    /// Sleep the whole machine.
    fn sleep_system(&self) -> Result<()>;

    /// Sleep the displays only, leaving everything running.
    fn sleep_displays(&self) -> Result<()>;

    fn restart(&self) -> Result<()>;
    fn shut_down(&self) -> Result<()>;
    fn log_out(&self) -> Result<()>;

    // ── Appearance and attention ────────────────────────────────────────────

    /// Whether the system is in dark mode, or `None` if the OS did not say.
    fn appearance(&self) -> Option<Appearance>;

    fn set_appearance(&self, appearance: Appearance) -> Result<()>;

    /// Flip Do Not Disturb / Focus.
    ///
    /// The one switch here that cannot be *read*, so it cannot follow the read-decide-set
    /// shape the rest of this trait uses — see the implementation for why (macOS 12
    /// replaced Do Not Disturb with Focus and exposes no state at all).
    fn toggle_do_not_disturb(&self) -> Result<()>;

    /// Whether Finder is drawing icons on the desktop, or `None` if it did not say.
    fn desktop_icons_visible(&self) -> Option<bool>;

    fn set_desktop_icons_visible(&self, visible: bool) -> Result<()>;

    // ── Sound ───────────────────────────────────────────────────────────────

    /// The default output device's volume, `0.0..=1.0`.
    fn output_volume(&self) -> Option<f64>;

    /// Set the default output device's volume. Values outside `0.0..=1.0` are clamped by
    /// the implementation, because CoreAudio accepts them and then behaves oddly.
    fn set_output_volume(&self, level: f64) -> Result<()>;

    fn is_muted(&self) -> Option<bool>;
    fn set_muted(&self, muted: bool) -> Result<()>;

    // ── Disks and radios ────────────────────────────────────────────────────

    /// Empty the Trash, returning how many top-level items were removed.
    ///
    /// The count is returned rather than discarded so the verb's toast can be specific.
    /// "Emptied the Trash" is indistinguishable from a no-op on an already-empty Trash,
    /// and this is a destructive verb — the user is entitled to know whether it did
    /// anything.
    fn empty_trash(&self) -> Result<usize>;

    /// Eject every removable volume, returning the names of the ones that went.
    fn eject_all_disks(&self) -> Result<Vec<String>>;

    fn bluetooth_power(&self) -> Option<bool>;
    fn set_bluetooth_power(&self, on: bool) -> Result<()>;

    // ── Capture ─────────────────────────────────────────────────────────────

    /// Start an interactive region screenshot.
    ///
    /// Returns as soon as the selector is on screen; the picture arrives whenever the user
    /// finishes dragging, which is why no path or image comes back through here.
    fn screenshot_region(&self) -> Result<()>;
}

/// One window, and the screens it could be moved to.
///
/// **Everything here is in logical points, top-left origin** — [`geometry`]'s space. That
/// is also the Accessibility API's own space, so the AX numbers need no conversion; it is
/// `NSScreen` that disagrees, and the flip from its bottom-left origin happens in
/// `macos::windows` next to the call that supplies the primary screen's height. See
/// [`geometry`]'s module docs: the flip lives in one place, beside the `NSScreen` call.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSnapshot {
    /// Where the window is now. The input to the cycling logic — pressing *Left Half*
    /// twice narrows the window to a third, and the only way to know it is the second
    /// press is to look at where the window already is.
    pub frame: geometry::Rect,

    /// The **visible** frame of the display the window is on: menu bar, notch and Dock
    /// already subtracted. Every frame a window verb computes is a fraction of this.
    pub screen: geometry::Rect,

    /// Every display's visible frame, in the order the OS reports them. What *Next
    /// Display* walks.
    pub screens: Vec<geometry::Rect>,

    /// The window's application, for a message. `None` is ordinary.
    pub app: Option<String>,
}

/// Move the frontmost window.
///
/// Deliberately three methods and no verbs: "left half" is arithmetic over a visible
/// frame, and arithmetic that lives next to an `AXUIElementSetAttributeValue` call cannot
/// be tested — the same argument [`geometry`] makes for the panel's own placement. The
/// slots, the cycling and the clamping are all in `actions::system`.
pub trait Windows: Send + Sync {
    /// Whether the OS has granted the permission moving another app's window requires
    /// (Accessibility).
    ///
    /// Never cached: the user can revoke it in System Settings while Dibs runs. Checked
    /// before every placement, because `AXUIElementSetAttributeValue` answers
    /// `kAXErrorAPIDisabled` when the grant is absent — and a verb that mapped that to
    /// `Ok(())` would be the silent no-op this codebase has shipped twice.
    fn is_permitted(&self) -> bool;

    /// The focused window of the frontmost application, and the screens around it.
    ///
    /// `Err(PlatformError::AccessibilityDenied)` when the grant is missing, so the verb can
    /// name the permission rather than reporting "no window".
    fn focused(&self) -> Result<WindowSnapshot>;

    /// Place the focused window, and report the frame it **actually** got.
    ///
    /// The return value is not a courtesy. An application may refuse a size — Calculator
    /// has a minimum width, a terminal quantises to whole character cells — and a window
    /// that came back wider than the right half it was asked for now hangs off the edge of
    /// the display. The caller compares and re-places; see `actions::system::fit_actual`.
    fn place(&self, frame: geometry::Rect) -> Result<geometry::Rect>;
}

/// Inspect the frontmost application.
pub trait FocusedApp: Send + Sync {
    /// Used for clip source attribution and for the app allow/deny lists.
    /// `None` on platforms that cannot report it — Wayland, notably.
    fn frontmost(&self) -> Option<AppInfo>;

    /// The process that will receive a synthetic paste if the panel lets go of the keyboard.
    ///
    /// Kept separate from [`Self::frontmost`] because process identity is needed only for the
    /// paste safety check and must not leak into clip provenance or a wire type. Platforms that
    /// cannot report it return `None`; paste-back then refuses rather than guessing.
    fn frontmost_process_id(&self) -> Option<i32> {
        None
    }

    /// Text currently selected in the frontmost app.
    ///
    /// `None` is ordinary, not an error: many applications (Terminal, plenty of
    /// Electron apps) do not expose the Accessibility attribute at all, and the
    /// permission may simply not be granted.
    fn selected_text(&self) -> Option<String>;

    /// The frontmost application's selection — the Selection row's read (`ai::selection`), which
    /// is another app's content going to a model — decided before anything is read: `refuse` is
    /// asked about the app first, and a secure text field is refused next. The text comes from
    /// **that app's own** focused element, so it is the text of the app `refuse` was asked about
    /// (not whatever window holds the keyboard — Dibs's own panel, while it is up).
    ///
    /// The default asks [`Self::frontmost`] and reads [`Self::selected_text`], which is right for
    /// a platform that cannot tell a secure field apart; macOS overrides it. An app that cannot be
    /// named is asked about as one with no bundle id and no name.
    fn focused_selection(&self, refuse: &dyn Fn(&AppInfo) -> bool) -> FocusedSelection {
        let app = self.frontmost().unwrap_or(AppInfo { bundle_id: None, name: None });
        if refuse(&app) {
            return FocusedSelection::Refused(app);
        }
        FocusedSelection::Text { text: self.selected_text(), app }
    }
}

/// What [`FocusedApp::focused_selection`] found, decided before any text was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusedSelection {
    /// `refuse` said no to this app: nothing was read.
    Refused(AppInfo),
    /// A secure text field has the focus, or secure keyboard entry is on: nothing was read.
    Secure,
    /// The selected text — `None` when there is none to read — and the app it was read from.
    Text { text: Option<String>, app: AppInfo },
}

/// One flavor's bytes, or why there are none — [`Clipboard::read_at_most`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlavorRead {
    /// Not on the pasteboard.
    Absent,
    Bytes(Vec<u8>),
    /// On the pasteboard and longer than the caller would accept. Only the length came
    /// back, which is all the caller needs to say what it did not keep.
    TooLarge { bytes: u64 },
}

impl FlavorRead {
    /// The one boundary rule, shared by the macOS implementation and the fake so the fake
    /// cannot accept a length production refuses (`AGENTS.md` §1.5). Inclusive: a limit
    /// is a maximum, so a flavor of exactly that size is within it.
    pub fn fits(len: u64, max_bytes: u64) -> bool {
        len <= max_bytes
    }
}

/// The most file URLs [`Clipboard::file_urls`] reads from one copy: 1,000. Reveal in Finder
/// opens the first, and the preview lists them; a thousand is past what either shows, and a
/// copy of 50,000 files would otherwise be 50,000 reads on the capture thread.
pub const MAX_FILE_URLS: usize = 1_000;

/// [`Clipboard::file_urls`]'s answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileUrls {
    /// The path URLs read, at most [`MAX_FILE_URLS`].
    pub urls: Vec<String>,
    /// How many items the pasteboard holds — for a copy of files in Finder, how many files,
    /// which can be more than `urls` lists.
    pub items: usize,
}
