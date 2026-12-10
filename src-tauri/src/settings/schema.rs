//! The settings schema — spec §5.3.
//!
//! Adding a preference costs one entry here plus one label string. The UI is a
//! loop over this list, which is what makes ~60 preferences tractable instead
//! of ~60 hand-built controls.

use serde::Serialize;
use serde_json::{json, Value};

/// The shape a setting's value must take, and how the UI should render it.
///
/// This is the type the validator in `store.rs` switches on: every `set()`
/// call is checked against the `SettingKind` of its key before anything is
/// written to disk, so a bad value from the UI or an IPC caller cannot ever
/// reach `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SettingKind {
    Bool,
    Int { min: i64, max: i64 },
    Enum(&'static [&'static str]),
    Text,
    Hotkey,
    StringList,
    Color,
    /// Several lines of the user's own words, up to `max_chars` characters (Unicode scalar
    /// values, as `str::chars` counts them). Drawn as a multi-line field with a live count;
    /// ↵ there is a new line. `Text` stays the one-line field it always was.
    LongText { max_chars: usize },
}

/// One entry in the settings schema: a key, its shape, its shipped default,
/// and enough metadata for the settings UI to render it without a bespoke
/// component per preference (spec §5.3).
#[derive(Debug, Clone)]
pub struct SettingDef {
    pub key: &'static str,
    pub kind: SettingKind,
    pub default: Value,
    pub section: &'static str,
    pub label: &'static str,
    pub tooltip: Option<&'static str>,
    /// Render only when this other boolean key is true. Keeps dependent
    /// controls (e.g. highlight colour) from appearing when the feature
    /// they configure is off.
    pub requires: Option<&'static str>,
}

/// M0 ships the settings the foundation itself needs, plus the handful that
/// prove each `SettingKind` renders. M1 appends the full Maccy surface and M2
/// appends the Ask surface — both are pure additions to this list.
pub fn schema() -> Vec<SettingDef> {
    vec![
        // ── General ──────────────────────────────────────────────────────
        SettingDef {
            key: "general.launchAtLogin",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "General",
            label: "Launch at login",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "general.showInStatusBar",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Show menu bar icon",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "general.showTourOnLaunch",
            // Defaults **on**, which is the only defaulting decision here that is not
            // obvious. A keyboard-first app whose entire value is chords nobody can
            // guess has to teach them once, and a menu-bar app has no window to put a
            // hint in. It is also the honest first-run order: the Tour ends by handing
            // the user to Permissions, and without Accessibility the app can copy but
            // not paste — which looks like a broken app rather than a missing switch.
            //
            // Turned off once the Tour has been shown (`surfaces::spend_tour_flag`, as it opens), so
            // it costs a returning user nothing.
            // Exposed as a setting rather than hidden state so it can be turned back
            // on: "show me that again" is a reasonable thing to want, and a hidden
            // flag would make it unreachable.
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Show the tour when Dibs starts",
            tooltip: Some(
                "Turns itself off once the tour has been shown. Switch it back on to see \
                 the keyboard shortcuts again.",
            ),
            requires: None,
        },
        // ── Hotkeys ──────────────────────────────────────────────────────
        // Keys must match `SurfaceId::hotkey_setting_key()` in contracts.rs
        // exactly — that mapping is frozen, this schema follows it.
        //
        // The defaults were Maccy's (spec §7.4): ⌘⇧C and ⌥Space. Both were given up
        // on 2026-10-21 after checking each chord against the vendors' own shortcut
        // lists. ⌘⇧C is Maccy's, so with Maccy running Dibs's claim is refused; it
        // is also Finder's Computer window, Slack's code format, VS Code's new
        // terminal, and Ask's own "file the answer as a clip". ⌥Space is Alfred's and
        // Raycast's default and ChatGPT's, and on every keyboard layout it types the
        // non-breaking space French needs before `: ; ? !`. ⌃⌘V clashes least of the
        // chords that are comfortable to press, and V is already paste: ⌘V pastes the
        // last copy, ⌃⌘V picks any of them. What it costs is Paste Special in Word,
        // PowerPoint and Excel (Excel keeps two other chords for it) and Terminal's
        // "Paste escaped text". Ask has no global chord by default: it is ⌘5 in the
        // window, and one chord is one habit. Tapping ⌘ twice (below) is the
        // comfortable way in.
        //
        // A user who set a chord keeps it — only a value never stored follows the
        // default.
        SettingDef {
            key: "hotkey.surface.clipboard",
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+Ctrl+V"),
            section: "Hotkeys",
            label: "Open clipboard history",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "hotkey.doubleTapCommand",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Hotkeys",
            label: "Tap ⌘ twice to open Dibs",
            tooltip: Some(
                "Either ⌘ key, pressed and let go twice, quickly, with nothing else in \
                 between — so ⌘C then ⌘V never counts. Needs Accessibility (Settings › \
                 Permissions). While an app protects the keyboard, as a password field \
                 does, the taps cannot be seen; the shortcut above still works there.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.surface.ask",
            kind: SettingKind::Hotkey,
            default: json!(""),
            section: "Hotkeys",
            label: "Ask AI",
            tooltip: Some(
                "Ask is ⌘5 inside Dibs. Set a shortcut here to open it directly; \
                 ⌥Space is free only if Alfred, Raycast and ChatGPT are not using it.",
            ),
            requires: Some("ai.enabled"),
        },
        // Not in the original plan sketch: `SurfaceId::Settings` also has a
        // `hotkey_setting_key()` in the frozen contract, so it needs a schema
        // entry or a settings surface would exist with no bindable hotkey.
        // Empty string means "unbound" — the Settings surface is normally
        // opened from the tray menu, not a global shortcut.
        SettingDef {
            key: "hotkey.surface.settings",
            kind: SettingKind::Hotkey,
            default: json!(""),
            section: "Hotkeys",
            label: "Open settings",
            tooltip: Some("Empty means unbound."),
            requires: None,
        },
        SettingDef {
            key: "hotkey.pin",
            kind: SettingKind::Hotkey,
            default: json!("Alt+P"),
            section: "Hotkeys",
            label: "Pin item",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "hotkey.delete",
            kind: SettingKind::Hotkey,
            default: json!("Alt+Backspace"),
            section: "Hotkeys",
            label: "Delete item",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "hotkey.ask",
            // ⌘⇧A, an **in-panel** chord. `hotkey.surface.ask` is the global one (unbound by
            // default since 0.1.5, when ⌥Space was given up — D40); this is the door from inside
            // the window, which the single-surface
            // redesign removed with Ask's tab and did not replace: "there should be a
            // shortcut/hotkey shown to 'Ask AI' directly from the main [app] Window.. right now
            // you can only get to it from the alt+space hotkey."
            //
            // Not a digit: ⌘1–⌘5 are the tabs (⌘5 is Ask itself) and ⌘6 onwards pastes the nth
            // clip, so a digit here would give the numbering two meanings.
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+Shift+A"),
            section: "Hotkeys",
            label: "Ask AI (inside the window)",
            tooltip: Some(
                "Opens Ask without leaving Dibs, and carries whatever you have typed \
                 into the question. The global shortcut that opens Ask from anywhere is \
                 \"Ask AI\" above.",
            ),
            requires: Some("ai.enabled"),
        },
        SettingDef {
            key: "hotkey.secret",
            // ⌥S, and S is safe: the five dead keys on the US layout are ⌥E ⌥I ⌥U ⌥N and
            // ⌥`, and ⌥S produces ß directly — the same reason ⌥P works and ⌥N did not.
            // The panel matches on `event.code`, so the ß never reaches the field.
            kind: SettingKind::Hotkey,
            default: json!("Alt+S"),
            section: "Hotkeys",
            label: "Hide the selected item's contents",
            tooltip: Some(
                "Marks a clip secret: the list and the preview show its name instead of \
                 its contents, it stops matching searches by content, and no action — \
                 including Ask AI — will read it. Press again to unhide. The clip still \
                 pastes normally, and marking it also keeps it from being evicted. This \
                 hides it on screen; it is not encryption on disk.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.togglePreview",
            // **Not ⌃Space.** That was the default and the user reported it dead, and it
            // is: on a stock macOS install ⌃Space is "Select the previous input source",
            // claimed by the system before any application sees it. A default that the
            // OS eats is indistinguishable from a feature that does not exist.
            //
            // ⌘Y instead, which is Quick Look's chord in Finder — the same gesture for
            // the same idea, "show me this without opening it". Unclaimed in the panel.
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+Y"),
            section: "Hotkeys",
            label: "Toggle preview",
            tooltip: Some(
                "⌃Space is not offered as a default because macOS claims it for \
                 switching input sources.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.rename",
            // **Not ⌥N, and this is the reported bug rather than a preference.**
            //
            // ⌥N on the US macOS layout is a **dead key** — the tilde. macOS routes it
            // to the input method to await the character it will combine with, and the
            // webview may never receive a `keydown` for it at all. So "the shortcut on
            // Clips to Name something does not work" was not a wiring fault: the key
            // press was being consumed a layer below anything JavaScript can observe.
            //
            // The five dead keys on that layout are ⌥E ⌥I ⌥U ⌥N and ⌥`. ⌥P is *not* one
            // — it produces π directly — which is why pinning worked and naming did not,
            // and why the difference looked arbitrary.
            //
            // ⌥R (®) is a direct character, and R is the letter of the verb. It costs R
            // as a pin alias exactly as `hotkey.pin` costs P; rebinding returns the
            // letter, because the panel checks configured chords before scanning aliases.
            kind: SettingKind::Hotkey,
            default: json!("Alt+R"),
            section: "Hotkeys",
            label: "Name the selected item",
            tooltip: Some(
                "Gives a clip a name, so a saved token reads \"Prod deploy token\" \
                 rather than its contents. Naming also keeps it from being evicted. \
                 Avoid ⌥E, ⌥I, ⌥U, ⌥N and ⌥` — macOS treats those as dead keys and an \
                 app never sees them.",
            ),
            requires: None,
        },
        // ── ⌘K and stacks (spec §9) ──────────────────────────────────────
        //
        // All four are in-panel accelerators, not global shortcuts. That is the
        // same argument §9 makes for not grabbing ⌘V: a chord the whole OS routes
        // to Dibs fails in ways users blame on the OS. ⌘K in particular already
        // belongs to Slack, VS Code and every browser.
        SettingDef {
            key: "hotkey.actions",
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+K"),
            section: "Hotkeys",
            label: "Open the action panel",
            tooltip: Some(
                "Works inside a Dibs panel, not system-wide — ⌘K is already \
                 taken by most applications.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.stack.mark",
            kind: SettingKind::Hotkey,
            default: json!("Tab"),
            section: "Hotkeys",
            label: "Mark item for the stack",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "hotkey.stack.pasteNext",
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+Shift+V"),
            section: "Hotkeys",
            label: "Paste the next stack item",
            tooltip: Some(
                "Deliberately not ⌘V: intercepting the system paste key \
                 application-wide fails in ways users blame on the OS.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.stack.join",
            kind: SettingKind::Hotkey,
            default: json!("Alt+CmdOrCtrl+V"),
            section: "Hotkeys",
            label: "Paste the stack joined",
            tooltip: None,
            requires: None,
        },
        // ── Storage ──────────────────────────────────────────────────────
        SettingDef {
            key: "clipboard.historySize",
            // Spec §15.5.1: Maccy's #1 complaint (#310, 52 👍 per
            // `20-competition/maccy.rows.tsv`) is the 999 cap, which exists
            // because NSMenu cannot render more. SQLite + FTS5 + a virtualized
            // list has no such ceiling, so the range is 0..=1_000_000 with 0
            // meaning unlimited — and 0 is the default. It was 999, so that a
            // switching user's first launch matched Maccy, which shipped the one
            // limit that user most wanted gone. Unlimited is affordable now and
            // was not before: the panel-open list and a default-order search are
            // read off an index (migration 8), the panel asks for 200 rows a
            // keystroke rather than 5,000 (`useClips.PAGE`) — 1.5 ms and 8.0 ms at
            // 1,000,000 clips, debug (`examples/depth_probe.rs`) — and
            // `clipboard.maxTotalBytes` bounds the history by what it occupies on
            // disk. An install that never set this follows the new default; one
            // that did keeps its number (`settings/store.rs`).
            kind: SettingKind::Int {
                min: 0,
                max: 1_000_000,
            },
            default: json!(0),
            section: "Storage",
            label: "Number of items to keep",
            tooltip: Some(
                "0 means unlimited. Pinned items, and items on a board, are never evicted. \
                 Maximum total size still applies. Items removed to stay under this are \
                 removed on this Mac only; your other Macs keep theirs.",
            ),
            requires: None,
        },
        SettingDef {
            key: "clipboard.maxTotalBytes",
            // Spec §15.5.2: Maccy's #2 complaint (40 👍) is unbounded growth —
            // users report 10 GB databases. Evict on bytes as well as count.
            // Measured against about what the history occupies on disk
            // (`clips::total_bytes`: the sum of the live clips' costs, `store::cost`
            // — files exactly, database pages by a calibrated estimate). It counted
            // the flavours alone until 6a51157 measured that admitting ~14x its
            // value for an all-text history, then the pages in use, which are not
            // additive (round 3), so the tooltip says "about", what is counted — and
            // what is not: notes and AI conversations, so writing one can never
            // evict a clip.
            kind: SettingKind::Int {
                min: 0,
                max: 1_099_511_627_776,
            },
            default: json!(2_147_483_648i64),
            section: "Storage",
            label: "Maximum total size",
            // One tooltip in three parts. The first sentences say what is measured (above), how
            // far the disk can run past it — the search index between merges, measured by the
            // verifier at 1.5–2.2x the charge for text- and token-heavy histories at the merge
            // peak (`store::cost`'s header) — and what is not: notes and chats; sync's encrypted copy
            // in `sync_content` (D12: an eviction cannot free it in the same pass — its rows are
            // named with the Nest's key, which the store does not hold — and with sync off it never
            // shrinks, so counting it would evict clips to pay for it; what the budgets evict is
            // forgotten from it at the next round instead, `SyncService::forget_evicted`); and the
            // delete window (DIBS-M55), whose
            // clips' costs leave the total (`clips::total_bytes`) so that a delete never evicts
            // a live clip — the disk holds them beyond the budget until
            // `clipboard.keepDeletedForDays` erases them. Then DIBS-079 criterion 9's sentence,
            // kept whole. Then that a removal frees what it was counted at — costs
            // add, so lowering the budget by a megabyte removes a megabyte of clips, not
            // several (the verifier measured several under the page model). The last two are
            // TKT-057: a copy that cannot fit even with every unpinned item gone — counted with
            // its search index and preview (`capture::limits::copy_overhead`) — is trimmed or
            // refused up front (`capture/limits.rs::plan`) rather than stored and then deleted by
            // its own eviction pass. "New", because a copy of something already in the history
            // needs no room and is bumped, never refused (`capture/pipeline.rs` step 7b).
            tooltip: Some(
                "About everything the clipboard history occupies on disk: its image files \
                 exactly, and an estimate of each clip's share of the database — its text, \
                 search index, preview and thumbnail. A history of mostly text can occupy up \
                 to about half as much again while its search index catches up, and more if \
                 it is mostly random tokens. Notes and conversations are not \
                 counted, nor is sync's encrypted copy of what your Macs share, though what \
                 this removes goes from that copy too. Deleted items you can still put back are not counted either, and \
                 are erased when their days run out. Once this is exceeded, the oldest items \
                 are removed — never a pinned item or one on a board. 0 means unlimited. Each \
                 item removed frees what it was counted at, so lowering this removes about the \
                 difference. A new copy that would not fit beside your pinned items and the \
                 items on your boards, its search index included, even with every other item \
                 removed gives up its largest clipboard types until \
                 it fits, never its plain text, and is not recorded if it still cannot. \
                 Dibs says so either way. Items removed to stay under this are removed on \
                 this Mac only; your other Macs keep theirs.",
            ),
            requires: None,
        },
        SettingDef {
            key: "clipboard.purgeAfterDays",
            // Spec §15.5.3 (#368, #1464): time-based purge. Pinned items are
            // exempt regardless of age.
            kind: SettingKind::Int { min: 0, max: 3650 },
            default: json!(0),
            section: "Storage",
            label: "Remove items older than (days)",
            tooltip: Some(
                "0 keeps items forever. Pinned items, and items on a board, are exempt. With \
                 sync on, items removed for their age are removed on your other Macs too.",
            ),
            requires: None,
        },
        SettingDef {
            key: "clipboard.concealedTypeExceptions",
            // Spec §15.5.5 / Maccy #1173: Firefox marks everything copied from
            // a private window as ConcealedType, making the privacy rule
            // unusable for that user. Empty by default; the UI states the
            // risk of adding an app here.
            kind: SettingKind::StringList,
            default: json!([]),
            section: "Privacy",
            label: "Capture concealed content from these apps anyway",
            tooltip: Some(
                "Bundle identifiers. Only the standard concealed-copy marker is excepted for an app listed here; transient, generated, vendor and Apple-sensitive markers stay refused. Accepted copies are kept on this Mac only and never sync. Password managers stay refused while Never capture from password managers is on. Add apps only when you understand the risk.",
            ),
            requires: None,
        },
        SettingDef {
            key: "privacy.excludeFromScreenCapture",
            // Spec §15.5.6 / Maccy #1126, #1017: keep the panel out of screen
            // capture. On by default because it fits the privacy identity and
            // costs nothing.
            //
            // The copy is deliberately narrower than it was. It read "Hide
            // window from screen recording and sharing" with `tooltip: None`,
            // so that label was the only sentence a user ever read about this
            // control — and the panel's sharing type cannot keep the "sharing"
            // half. Apple documents the `.none` value this asks for
            // (`platform/macos/panel.rs:335`, applied at `:340`) as "a legacy
            // constant that macOS no longer uses… Don't use this value to hide
            // or omit content from being captured"; WebRTC — Zoom, Meet, Teams
            // — bypasses it outright, and it is nondeterministic under
            // ScreenCaptureKit. A user who read "sharing" and then shared their
            // screen to a call had been told the opposite of what happens.
            // §1.7: a setting that lies is worse than a setting that is absent.
            //
            // The constant is named by citation and not by symbol, here and in
            // the tests below, on purpose: `DIBS-114` criterion 5 greps
            // `src-tauri/src/` for the two AppKit sharing-type identifiers and
            // asserts every hit is inside `platform/macos/`, exactly four of
            // them. That grep cannot tell a call from a comment, so spelling
            // either identifier out here — however helpfully — turns a lint the
            // architecture depends on red.
            //
            // Narrowed rather than removed — the other answer §1.7 allows —
            // because the screenshot path is real protection, it fails closed
            // (`unwrap_or(true)`, `surfaces/mod.rs:198`), and it covers every
            // surface rather than the clipboard panel alone. The limit is in
            // the label and not only in the tooltip because a tooltip behind a
            // disclosure is the same mistake in a smaller font; the tooltip is
            // also marked a warning in `src/surfaces/settings/schema.ts` so it
            // is on screen without a hover.
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Privacy",
            label: "Hide the window from screenshots, not from a shared screen",
            tooltip: Some(
                "Blocks screencapture and legacy CoreGraphics — the path an \
                 ordinary screenshot takes. It does not block Zoom, Meet, \
                 Teams, QuickTime or ScreenCaptureKit, so a shared screen or a \
                 modern screen recording can still show this window. On a \
                 display mirrored over AirPlay, Sidecar or DisplayLink, the \
                 exclusion can hide the window from you as well.",
            ),
            requires: None,
        },
        SettingDef {
            key: "behavior.numericShortcutsEnabled",
            // Spec §15.5.9 / Maccy #1392, #787: ⌘1–⌘9 collides with chords
            // already used by other apps, so it must be disableable.
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Behavior",
            label: "Select items with ⌘1–⌘9",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "behavior.keepOpenAfterPaste",
            // Spec §15.5.10 / Maccy #1001: lets users paste repeatedly without
            // reopening the panel each time.
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Behavior",
            label: "Keep window open after pasting",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "clipboard.sortBy",
            kind: SettingKind::Enum(&["lastCopiedAt", "firstCopiedAt", "numberOfCopies"]),
            default: json!("firstCopiedAt"),
            section: "Storage",
            label: "Sort by",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "clipboard.enabledPasteboardTypes",
            // Spec §7.4: the shipped flavor list matches the user's existing
            // Maccy configuration exactly, so first launch is a non-event.
            kind: SettingKind::StringList,
            default: json!([
                "public.utf8-plain-text",
                "public.html",
                "public.png",
                "public.heic",
                "public.rtf",
                "public.tiff",
                "public.file-url",
                "public.jpeg",
                // The one deliberate deviation from Maccy's list. GIFs get
                // copied — from Slack, from a browser — and Dibs can now both
                // store and thumbnail them, so omitting the UTI would mean
                // dropping a clip the user watched themselves copy.
                //
                // `com.microsoft.bmp` is *not* here even though it decodes:
                // essentially nothing on macOS puts a BMP on the pasteboard, and
                // adding a UTI shifts `classify()`'s ranking, which is a real
                // cost for a format nobody will hit.
                "com.compuserve.gif"
            ]),
            section: "Storage",
            label: "Clipboard types to capture",
            tooltip: None,
            requires: None,
        },
        // ── Search ───────────────────────────────────────────────────────
        SettingDef {
            key: "clipboard.searchMode",
            kind: SettingKind::Enum(&["exact", "fuzzy", "regex", "mixed"]),
            default: json!("fuzzy"),
            section: "Search",
            label: "Search mode",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.highlightMatches",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Search",
            label: "Highlight matches",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.highlightColor",
            kind: SettingKind::Color,
            default: json!("#1E40AF"),
            section: "Search",
            label: "Highlight colour",
            tooltip: None,
            requires: Some("appearance.highlightMatches"),
        },
        // ── Appearance ───────────────────────────────────────────────────
        SettingDef {
            key: "appearance.popupAt",
            kind: SettingKind::Enum(&[
                "cursor",
                "screenCenter",
                "windowCenter",
                "menuBarIcon",
                "lastPosition",
            ]),
            // At the cursor, which is Maccy's default and the user's explicit ask:
            // "the default window location should be where the mouse cursor is, like
            // Maccy". It is also the right default on its own merits — the panel appears
            // where the eye already is, and on a multi-monitor desk the cursor is the
            // only reliable statement of which screen you are looking at.
            //
            // Whatever this is set to, the panel is clamped fully inside the screen's
            // visible frame before it is shown (`platform::geometry::clamp_into`).
            default: json!("cursor"),
            section: "Appearance",
            label: "Show window at",
            tooltip: Some(
                "Wherever it opens, Dibs keeps the whole window on screen — clear of \
                 the menu bar, the notch and the Dock.",
            ),
            requires: None,
        },
        SettingDef {
            key: "appearance.textSize",
            // "the font overall should probably be bigger, and customizable as well.
            // right now it looks great, but probably too small for most users."
            //
            // 13px was chosen for density — twenty clips on screen beats six (§15.4) — and
            // that reasoning is sound and was still the wrong default. 13px is *small*
            // even at 20/20, and a clipboard manager is read at a glance under time
            // pressure; a user who has to lean in has lost the speed the density bought.
            // macOS's own list rows are 13pt but they are read in a full-screen window at
            // arm's length, not in a 450pt overlay.
            //
            // 15 is the new default: one step up from the system list size, still dense
            // enough for ~17 rows in the shipped height, and the size AppKit itself uses
            // for a "regular" control label.
            //
            // The **row height follows it** rather than being a second setting, because
            // two independent numbers is how you get 20px text in a 36px row. One dial,
            // and the derivation lives in `textMetrics` so the CSS and the virtual list
            // cannot disagree about it.
            kind: SettingKind::Int { min: 11, max: 22 },
            default: json!(15),
            section: "Appearance",
            label: "Text size",
            tooltip: Some(
                "Row height follows the text size, so the list stays readable rather than \
                 cramped. 15 is one step up from the system list size.",
            ),
            requires: None,
        },
        SettingDef {
            key: "appearance.previewWidth",
            kind: SettingKind::Int { min: 200, max: 1000 },
            default: json!(400),
            section: "Appearance",
            label: "Preview width",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.previewAutoOpen",
            kind: SettingKind::Bool,
            // **On**, against §7.4's original "ships on ⌃Space, so: off".
            //
            // Changed on direct user feedback — "when i hover over an item, i
            // should see a preview of it to the side, same as maccy" and "no
            // preview when selected". A preview nobody knows to press ⌃Space for
            // is a preview that does not exist. The reason it defaulted off was
            // that at a 450 px window the pane costs 300 px of list (§15.4,
            // Maccy #310) — so this flips *together with* widening the clipboard
            // window in tauri.conf.json, not on its own.
            default: json!(true),
            section: "Appearance",
            label: "Show the preview automatically",
            // Not "⌃Space": that was the old `hotkey.togglePreview` default and macOS ate
            // it. Naming no chord at all beats naming the wrong one — the chord is on the
            // row of hints at the bottom of the panel, where it is always current.
            tooltip: Some("Otherwise the preview shortcut opens it for the selected item."),
            requires: None,
        },
        SettingDef {
            key: "appearance.pinnedSectionMaxRows",
            // Maccy #307: a long pinned list otherwise eats the whole panel and
            // the recent clips you came for are below the fold.
            kind: SettingKind::Int { min: 1, max: 50 },
            default: json!(6),
            section: "Appearance",
            label: "Pinned rows before scrolling",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.showSearch",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Appearance",
            label: "Show the search field",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.showTitle",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Appearance",
            label: "Show the title above the search field",
            tooltip: None,
            requires: None,
        },
        // The tab strip, off: the field's chip says which scope is showing, ⌘1–⌘5 switch it, and
        // `@notes`, `>` and the rest reach it from the keyboard (`prefix.ts`, design G8). Kept as
        // a switch for whoever wants to see every scope at once.
        SettingDef {
            key: "ui.showTabs",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Appearance",
            label: "Show the tab strip above the search field",
            tooltip: Some("The field shows which scope you are in either way; ⌘1–⌘5 switch it."),
            requires: None,
        },
        SettingDef {
            key: "appearance.highlightStyle",
            kind: SettingKind::Enum(&["bold", "italic", "underline", "color"]),
            default: json!("bold"),
            section: "Appearance",
            label: "Highlight matches with",
            tooltip: None,
            requires: Some("appearance.highlightMatches"),
        },
        SettingDef {
            key: "appearance.showSpecialSymbols",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Appearance",
            label: "Show ⏎ and ⇥ in the list",
            tooltip: Some("Otherwise a multi-line clip looks like a single line."),
            requires: None,
        },
        SettingDef {
            key: "appearance.showApplicationIcons",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Appearance",
            label: "Show application icons",
            tooltip: None,
            requires: None,
        },
        SettingDef {
            key: "appearance.showFooter",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Appearance",
            label: "Show footer",
            tooltip: None,
            requires: None,
        },
        // ── Behavior ─────────────────────────────────────────────────────
        SettingDef {
            key: "behavior.pasteAutomatically",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Behavior",
            label: "Paste automatically",
            tooltip: Some("When off, selecting an item only copies it to the clipboard."),
            requires: None,
        },
        SettingDef {
            key: "stacks.joinSeparator",
            // Text rather than a variant list because the useful separators are
            // unbounded (", ", " | ", a blank line). Escapes are interpreted on
            // read, since a text field cannot hold a literal newline — the stored
            // default is the two characters `\` and `n`.
            kind: SettingKind::Text,
            default: json!("\\n"),
            section: "Behavior",
            label: "Join stack items with",
            tooltip: Some("Escapes are interpreted: \\n is a newline, \\t a tab."),
            requires: None,
        },
        // ── Launcher ─────────────────────────────────────────────────────
        SettingDef {
            key: "launcher.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Launch applications from the field",
            tooltip: Some(
                "Type to launch an installed application. Dibs asks the system to \
                 open it.",
            ),
            requires: None,
        },
        SettingDef {
            key: "launcher.searchPaths",
            kind: SettingKind::StringList,
            // Mirrors `actions::apps::default_search_paths` — the two CoreServices
            // entries are Finder and twelve utilities (DIBS-010), and the parent
            // directory is left out because it is a hundred agents deep.
            default: json!([
                "/Applications",
                "/System/Applications",
                "/System/Library/CoreServices/Applications",
                "/System/Library/CoreServices/Finder.app",
                "~/Applications"
            ]),
            section: "General",
            label: "Look for applications in",
            tooltip: Some(
                "Bundles up to three directories deep. Empty means the defaults.",
            ),
            requires: Some("launcher.enabled"),
        },
        // ── Ask / AI (P2) ────────────────────────────────────────────────
        // Only the provider and model live here. API keys never do — they go to
        // the Keychain via `crate::secrets`, are never written to settings.json,
        // and are never handed to a webview (spec §8.3).
        //
        // The master switch, and **off by default**. Ask is the only part of Dibs that
        // sends anything you copied anywhere, so this key is what turns "nothing you copy
        // leaves the machine" from a sentence about intent into a property: while it is
        // false `ai::build` constructs no provider, so no AI request can be made
        // (`no_provider_can_be_built_while_ai_is_off`), and `AiService` reads no stored key
        // (`with_ai_off_no_keychain_item_is_read_and_no_key_can_be_changed`). The claim is
        // scoped to that on purpose: it is about your content and your keys, not a promise
        // that the process never opens a socket. The
        // chord, the tray item, the `ai.*` verbs and the rest of this section follow it,
        // because a control for a feature that is off is a control that does nothing
        // (AGENTS.md §1.1). First in the section so it is the first thing read; the
        // rows below are `requires`'d on it and appear when it is switched on.
        SettingDef {
            key: "ai.enabled",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Ask",
            label: "Turn on Ask AI",
            tooltip: Some(
                "While this is off, no AI provider is contacted and no API key is read. On, \
                 each question goes to the provider you \
                 choose, with your own API key from the Keychain, together with the earlier \
                 messages of the conversation, today's date, your time zone and your locale, \
                 your About me if you wrote one, anything you attach, and — only if you turn on \
                 look-ups in Settings › Ask — what Ask finds in your clips and notes. With Apple's on-device \
                 model as the provider, all of that stays on this Mac; where that model can \
                 answer, Dibs turns this on by itself once, unless you have switched it off.",
            ),
            requires: None,
        },
        SettingDef {
            key: "ai.defaultProvider",
            // `apple` appended last (`ai::ProviderId::ALL`'s order). Dibs chooses it by itself
            // when it turns Ask on where Apple's on-device model can answer (`ai::on_device`),
            // and only while this has never been set.
            kind: SettingKind::Enum(&["anthropic", "openai", "gemini", "compatible", "bedrock", "apple"]),
            default: json!("anthropic"),
            section: "Ask",
            label: "Default provider",
            tooltip: Some(
                "`compatible` targets any OpenAI-compatible endpoint — Ollama, \
                 LM Studio, Groq, OpenRouter. `bedrock` is Amazon Bedrock, signed in with \
                 an AWS profile or a Bedrock API key. `apple` is Apple's on-device model: no \
                 key, and nothing you ask leaves this Mac.",
            ),
            requires: Some("ai.enabled"),
        },
        // Ships empty, meaning "Dibs picks": the Ask surface chooses a recommended model
        // from the list the provider itself returns (`resolveChoice` in
        // `src/surfaces/ask/models.ts`) and sends it by name. A named default was a guess
        // about one provider's catalogue — `claude-opus-5` meant nothing to Gemini, and a
        // retirement upstream made it a 404. Drawn by Settings › Ask's provider list rather
        // than as a text field, as a choice among the chosen provider's own models.
        SettingDef {
            key: "ai.defaultModel",
            kind: SettingKind::Text,
            default: json!(""),
            section: "Ask",
            label: "Default model",
            tooltip: Some(
                "Empty means Dibs picks a recommended model from the ones the provider lists.",
            ),
            requires: Some("ai.enabled"),
        },
        SettingDef {
            key: "ai.compatibleBaseUrl",
            kind: SettingKind::Text,
            default: json!("http://localhost:11434/v1"),
            section: "Ask",
            label: "OpenAI-compatible base URL",
            tooltip: Some("Used when the provider is OpenAI-compatible. Defaults to a local Ollama."),
            requires: Some("ai.enabled"),
        },
        SettingDef {
            key: "ai.attachSelectionAutomatically",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Ask",
            label: "Offer the current selection as context",
            tooltip: Some(
                "Text selected in the frontmost app is offered as a removable chip, shown above \
                 the question before you send it. Off, the chip still appears but starts \
                 detached, so the selection goes only if you attach it.",
            ),
            requires: Some("ai.enabled"),
        },
        SettingDef {
            key: "ai.keepConversationHistory",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Ask",
            label: "Keep conversation history",
            tooltip: Some(
                "On, each question and its answer are kept on this Mac, never synced, so ⌘Y in Ask \
                 can find and resume them. Whatever you attached is kept with its question, until \
                 you hide that clip. Off, nothing new is kept; conversations already kept stay \
                 until you delete them from ⌘Y or choose Erase everything now in the Clear sheet. \
                 On as shipped.",
            ),
            requires: Some("ai.enabled"),
        },
        // Off by default, because a model's thinking is not streamed: nothing reaches the
        // panel until it ends, and a Gemini Flash model left at its own default made the
        // user report "the responses are extremely slow". Off asks for brief thinking
        // (`ai::gemini::thinking_ladder`); on sends nothing and leaves it to the model.
        // Read per ask by `ai::think_harder`.
        SettingDef {
            key: "ai.thinkHarder",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Ask",
            label: "Let the model think longer (slower answers)",
            tooltip: Some(
                "Off, Google Gemini is asked to think only briefly and OpenAI models use their \
                 own default, so answers start sooner. On, Gemini thinks as long as it likes and \
                 OpenAI models are asked for medium reasoning: the first word comes later and \
                 more output tokens are billed. Other providers are unaffected.",
            ),
            requires: Some("ai.enabled"),
        },
        // ── Shell integration (P1 stream C) ──────────────────────────────
        SettingDef {
            key: "clipboard.ignoredApps",
            kind: SettingKind::StringList,
            default: json!([]),
            section: "Privacy",
            label: "Never capture from these applications",
            tooltip: Some(
                "Bundle identifiers, e.g. com.apple.Terminal. With sync on, this list and \
                 the allowlist switch below go to your other Macs together and replace their lists, \
                 unless you take them out of Settings › Sync › Settings that sync.",
            ),
            requires: None,
        },
        SettingDef {
            key: "clipboard.ignoredAppsInverted",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Privacy",
            label: "Treat the list as an allowlist instead",
            tooltip: Some(
                "When on, ONLY the listed applications are captured — Maccy's \
                 'ignore all apps except listed' behaviour.",
            ),
            requires: None,
        },
        SettingDef {
            key: "clipboard.clearHistoryOnQuit",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Privacy",
            label: "Clear history when Dibs quits",
            // What the quit's erase removes and keeps is said by the constant that decides it
            // (`CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS`; owner ruling 3 is Erase everything's
            // alone), so the flip stays one line. Neither quoted nor listed here: either is a second
            // copy of the sentence, and a copy went stale once already (REREVIEW N6).
            tooltip: Some(crate::store::boards::CLEAR_ON_QUIT_TOOLTIP),
            requires: None,
        },
        SettingDef {
            key: "clipboard.ignoredRegexps",
            kind: SettingKind::StringList,
            default: json!([]),
            section: "Privacy",
            label: "Never capture text matching these patterns",
            tooltip: Some(
                "Stays on this Mac unless you add it to Settings › Sync › Settings that sync: a \
                 pattern often holds the very secret it keeps out of the history.",
            ),
            requires: None,
        },
        // The capture switch — TKT-004, DIBS-051 open question 1, DIBS-M19.
        //
        // **One key, not two.** TKT-004's Notes call a remembered pause and a
        // standing "capture off" preference different promises, on the premise
        // that the pause ends with the session — which is the very thing this
        // entry ends. Once the pause survives a quit the two are the same
        // observable state ("record nothing until I say otherwise"), and two
        // controls over one state are two controls that can disagree. The
        // tray's `Pause capturing` item and this checkbox move the same key.
        //
        // **`true` means paused**, matching the tray's own wording, so no code
        // path negates the value on the way in or out. `clipboard.enabled`
        // (the name DIBS-051 criteria 2 and 9 use for the other candidate
        // shape) would invert that and would name the module rather than the
        // behaviour it governs.
        //
        // **Read on the capture path, never cached**, which is the shape
        // `clipboard.ignoredApps` and `clipboard.ignoredAppsInverted` already
        // use (`capture/filter.rs`): the Privacy pane takes effect on the next
        // poll rather than at the next launch. §1.1 — a stored value nothing
        // reads until a restart is the hotkey field's bug, not a feature.
        //
        // **Appended, so it renders last in Privacy.** DIBS-051 criterion 8
        // pins the order of the six controls already there, so a master switch
        // cannot be moved to the top of the pane without amending that
        // criterion first; the position is reported as a product question
        // rather than decided here.
        SettingDef {
            key: "clipboard.capturePaused",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Privacy",
            label: "Pause capturing, and stay paused after a restart",
            tooltip: Some(
                "Nothing new is recorded while this is on, and everything already in \
                 the history is kept. This is the same pause as Pause capturing in the \
                 menu bar — both move this one setting. Anything copied while paused is \
                 still not recorded when capture resumes.",
            ),
            requires: None,
        },
        // The per-type ceiling — roadmap step 7, with TKT-057 (`capture/limits.rs`).
        //
        // Per *type* and per *kind*: one copy carries several encodings of the same thing,
        // nine are enabled by default, and nothing bounded any of them — `capture_once` read
        // every one with no length check. Plain text is exempt, because DIBS-065 ships "a copy
        // of any size is kept in full" and the plain text is what a paste reproduces.
        //
        // **256 MiB is a decision, PROPOSED, not a measurement.** It is the smallest power of
        // two that still keeps a full 6K screenshot (6016×3384, this machine's display, the
        // number `thumbnail::MAX_SOURCE_PIXELS` was raised to) as uncompressed 16-bit TIFF,
        // and it is an eighth of the 2 GiB default budget. Both relationships are asserted in
        // `capture::limits`'s tests, so editing this literal past either fails the build. No
        // real pasteboard was measured: the size of a screenshot's TIFF on this machine is the
        // number that should replace the reasoning.
        //
        // Appended rather than placed beside `clipboard.maxTotalBytes`, because this file is
        // serialised across streams. It renders under the same Storage heading.
        SettingDef {
            key: "clipboard.maxFlavorBytes",
            kind: SettingKind::Int {
                min: 0,
                max: 1_099_511_627_776,
            },
            default: json!(268_435_456i64),
            section: "Storage",
            label: "Maximum size of one clipboard type",
            tooltip: Some(
                "A copy can carry the same content as several clipboard types, such as PNG \
                 and TIFF. A type larger than this is not kept and the copy keeps its other \
                 types; if none is left, the copy is not recorded and Dibs says so. Plain \
                 text is never cut or dropped by this limit. 0 means no limit.",
            ),
            requires: None,
        },
        // The one network request Dibs makes on its own — `updates/mod.rs`.
        //
        // **Default on**, and that is a product decision rather than an obvious one: the
        // point of the updater is that a fix reaches a tester without a reinstall, and a
        // switch that starts off reaches nobody. What keeps it honest is that it is a
        // switch at all (the nearest competitor's daily currency fetch is not — research
        // §16 row 12, "if Dibs fetches anything, gate it and say so") and that the
        // tooltip states the request exactly: what is sent is fixed by the endpoint in
        // `tauri.conf.json`, which carries no template variables, and by the plugin's own
        // headers. Read on every scheduler tick, so turning it off stops the next check
        // without a relaunch. A manual "Check for updates" in About still works with it
        // off, because pressing it is the consent.
        //
        // Section General, not a new "Updates" pane: one control does not earn a pane, and
        // the status line and the button live in About, where a version already is.
        SettingDef {
            key: "updates.checkAutomatically",
            kind: SettingKind::Bool,
            // One home for the default (`updates::AUTO_CHECK_DEFAULT`), because whether this
            // starts on is still being put to the user.
            default: json!(crate::updates::AUTO_CHECK_DEFAULT),
            section: "General",
            label: "Check for updates automatically",
            tooltip: Some(
                "Shortly after Dibs starts, and then once a day while it runs, it \
                 downloads one small file (latest.json) from Dibs's releases page on \
                 GitHub to see whether a newer version exists — asking once more, the same \
                 way, if the answer was not that file, and two hours later instead if it \
                 could not get one. Nothing about you, this Mac or your clipboard is \
                 sent, not even which version you have; GitHub sees an IP address, as \
                 with any download. Nothing is installed until you choose Restart to \
                 update. A development build (one built from source) never checks on its \
                 own, whatever this switch says.",
            ),
            requires: None,
        },
        // DIBS-M55: how long a deleted or cleared clip can be put back with ⌘Z. Read by
        // `store::trash::keep_days`, which the hourly purge and the undo toast share.
        //
        // **`min: 1`, never `min: 0`, and the floor is the point.** `zeroMeansUnlimited`
        // (`src/surfaces/settings/schema.ts`) is structural — any int whose `min` is 0
        // is drawn with the word for "unlimited" at zero, because on the three
        // neighbouring `clipboard.*` ints zero means forever. Here forever would mean
        // the bytes of a deleted clip are never released: Maccy's `Clear` leaving the
        // rows behind (DL-07, PV-43), rebuilt on purpose. With a floor of one day there
        // is no value of this setting that turns erasure off. `max` is
        // `clipboard.purgeAfterDays`' ceiling, so the two day-valued settings share one.
        //
        // Appended rather than placed beside `clipboard.purgeAfterDays`: this file is
        // shared by parallel streams and is append-only. It renders last in Storage.
        SettingDef {
            key: "clipboard.keepDeletedForDays",
            kind: SettingKind::Int { min: 1, max: 3650 },
            default: json!(7),
            section: "Storage",
            label: "Keep deleted items recoverable for (days)",
            tooltip: Some(
                "A deleted or cleared item can be put back with ⌘Z until then, and is \
                 erased from disk after. Hidden items, and items removed because the \
                 history is full, are erased at once. With sync on, this number goes to \
                 your other Macs.",
            ),
            requires: None,
        },
        // Amazon Bedrock (`ai/bedrock.rs`), asked for as "use keys or local profiles or
        // something". Both ship as the AWS CLI's own defaults — the profile `aws` uses when none
        // is named, and the profile's own Region — so a Mac where `aws` already works needs
        // nothing typed. Drawn in Bedrock's row of Settings › Ask (`AiProviders.tsx`), not as
        // rows of their own, because they mean nothing apart from it.
        //
        // The tooltip carries the privacy promise, not only the README: `~/.aws/credentials`
        // holds the user's AWS secrets, and what Dibs does with that file belongs where the
        // field that points at it is. `ai::service::tests::with_ai_off_nothing_under_aws_is_read`,
        // `listing_the_providers_for_ask_reads_nothing_under_aws_while_bedrock_is_not_in_use` and
        // `bedrock_not_in_use_is_never_asked_and_its_profile_never_signed_in_with` hold it.
        SettingDef {
            key: "ai.bedrockProfile",
            kind: SettingKind::Text,
            default: json!("default"),
            section: "Ask",
            label: "AWS profile",
            tooltip: Some(
                "The profile Amazon Bedrock signs in with, by the name the AWS CLI's --profile \
                 uses: access keys, credential_process, aws sso login and role_arn all work. \
                 Dibs reads \
                 ~/.aws/config and ~/.aws/credentials only while Amazon Bedrock is the provider \
                 you use or this page is open — here, to show whether the profile exists — and \
                 signs in with it only once Amazon Bedrock is the provider you use. A Bedrock API \
                 key, if you add one, is used instead.",
            ),
            requires: Some("ai.enabled"),
        },
        SettingDef {
            key: "ai.bedrockRegion",
            kind: SettingKind::Text,
            default: json!(""),
            section: "Ask",
            label: "AWS Region",
            tooltip: Some(
                "Where Amazon Bedrock is called, such as us-east-1. Empty means the profile's \
                 own region in ~/.aws/config, else us-east-1. Each Region lists its own models.",
            ),
            requires: Some("ai.enabled"),
        },
        // ── Answers in the field (`answers/`) ───────────────────────────
        //
        // Off by default, which is the design's call (2026-10-27): currency and weather are the
        // only answers that need the network, and nothing leaves the Mac without the user's say.
        // While it is off, a currency or weather query shows a row that offers to turn it on.
        // The tooltip names both hosts and exactly what each is sent, because "live answers"
        // alone would be a switch whose cost the user cannot see.
        SettingDef {
            key: "answers.live",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Search",
            label: "Live answers: currency and weather",
            tooltip: Some(
                "Off, every answer in the search field is worked out on this Mac. On, Dibs \
                 fetches two things, and never what you type: the day's exchange-rate table \
                 from Frankfurter (api.frankfurter.dev), at most once a day, and the forecast \
                 for a city you ask about from Open-Meteo (api.open-meteo.com), sent as that \
                 city's coordinates rounded to about a kilometre, at most every 15 minutes per \
                 city. City names come from a list built into Dibs, so no place is looked up \
                 online.",
            ),
            requires: None,
        },
        // ── Ask that knows you (next, G3) ────────────────────────────────
        //
        // Sent with every question, verbatim and only when written: the system prompt states
        // facts the Mac knows (date, zone, locale) and nothing inferred about the user, so this
        // is the one place a person says who they are. `ai::system_prompt::build` fences it;
        // `settings::store` refuses one over `ABOUT_ME_MAX_CHARS`.
        SettingDef {
            key: "ai.aboutMe",
            // Several lines, counted against what Ask sends with each question.
            kind: SettingKind::LongText { max_chars: crate::ai::system_prompt::ABOUT_ME_MAX_CHARS },
            default: json!(""),
            section: "Ask",
            label: "About me",
            tooltip: Some(
                "Anything Ask should know about you — your work, where you are, how you like \
                 answers. Sent word for word with every question, up to 2,000 characters. \
                 Today's date, your time zone and your locale go with every question whether \
                 or not you write anything here; leave this empty to send nothing more.",
            ),
            requires: Some("ai.enabled"),
        },
        // Off by default: what a look-up finds is sent to the provider, and that is the user's
        // to allow ("nothing leaves the Mac without your say"). Ask offers it once, inline, when
        // a question needs it (`ai.offerLookups`). Read per question by `ai::tools_enabled`.
        // Writes always wait for a click, whatever this says. The offline calculators are not
        // behind it (`ipc::commands::question_tools`): they reveal nothing but the question.
        SettingDef {
            key: "ai.tools",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Ask",
            label: "Let Ask look things up in your clips and notes",
            tooltip: Some(
                "Off by default. On, Ask may search your clipboard history and your Dibs notes to \
                 answer — by words, and by meaning while that is on — and what it finds is sent to \
                 your provider with your question; each look-up is shown in the answer with the \
                 exact text that was sent. Hidden clips are never searched. Anything that changes \
                 something — a note, your vault, the clipboard, an app — waits for your OK every \
                 time. Whether this is on or off, Ask can work out sums, conversions, times and \
                 dates on this Mac (exchange rates only with live answers on); those send nothing \
                 but your question.",
            ),
            requires: Some("ai.enabled"),
        },
        // The one-time card's own switch: "Not now" turns it off, and it is a preference rather
        // than a hidden flag so the offer can be had back.
        SettingDef {
            key: "ai.offerLookups",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Ask",
            label: "Offer to turn on look-ups when a question needs them",
            tooltip: Some(
                "While look-ups are off, a question about something you copied or wrote shows a \
                 card offering to turn them on. Not now turns this off.",
            ),
            requires: Some("ai.enabled"),
        },
        // ── Recall (`recall/`, `next`'s G5) ─────────────────────────────────
        //
        // All three on by default — the design's call: each is local, and each runs under the
        // capture gate or on what the gate already let in. None of them sends anything anywhere,
        // and the tooltips say what each keeps, because a setting is where that belongs.
        SettingDef {
            key: "recall.sourceUrls",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Privacy",
            label: "Remember the page each copy came from",
            tooltip: Some(
                "When Chrome, Edge, Brave, Arc or Safari say which web page a copy came from, \
                 Dibs keeps its address with the clip, so ⌘O can reopen the page at the copied \
                 text. Never for a copy marked concealed — a password manager's, or a private \
                 window's that marks them — nor an ignored app's, and never sent anywhere; \
                 sign-in details and anything after # are removed. Chrome's Incognito windows and \
                 Safari's Private Browsing do not mark their copies, so Dibs cannot tell them \
                 apart and keeps their pages too: ignore the browser, or turn this off. Firefox \
                 does not say which page a copy came from. Turning this off deletes the pages \
                 already kept.",
            ),
            requires: None,
        },
        SettingDef {
            key: "recall.semantic",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Search",
            label: "Find clips by meaning",
            tooltip: Some(
                "Search also finds clips that mean what you typed without using its words, \
                 using the Mac's own language model in the background. Nothing is sent \
                 anywhere. Hidden clips are never included. Turning this off deletes what it \
                 learned.",
            ),
            requires: None,
        },
        SettingDef {
            key: "recall.ocr",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Search",
            label: "Search the text in images",
            tooltip: Some(
                "Reads the words in screenshots and other copied images on this Mac, in the \
                 background, so search finds them. Hidden images are never read. Turning this \
                 off deletes the words it read.",
            ),
            requires: None,
        },
        SettingDef {
            key: "hotkey.openSource",
            // ⌘O: "open", and nothing in the panel had it — the field is an <input>, where ⌘O
            // does nothing. In-panel only, like `hotkey.actions`: ⌘O is every app's Open… and
            // must never be taken machine-wide.
            kind: SettingKind::Hotkey,
            default: json!("CmdOrCtrl+O"),
            section: "Hotkeys",
            label: "Open where I copied this",
            tooltip: Some(
                "Opens the web page the selected clip was copied from, scrolled to the copied \
                 text. Only for clips copied from Chrome, Edge, Brave, Arc or Safari.",
            ),
            requires: Some("recall.sourceUrls"),
        },
        // ── Paste as structure (next design, G6) ─────────────────────────
        //
        // ⌥↵, an **in-panel** chord beside its two siblings: ↵ pastes, ⌘⇧↵ pastes without
        // formatting, ⌥↵ pastes as something else — ⌥ being macOS's "the alternative" key,
        // as in a menu. Free in every keymap the panel has: the list claims ↵ with no
        // modifier and ⌘⇧↵, and the field is one line, so ⌥↵ has no editing meaning there.
        // Not ⌘↵, which the next design gives to "ask from any row" (G2).
        SettingDef {
            key: "hotkey.pasteAs",
            kind: SettingKind::Hotkey,
            default: json!("Alt+Enter"),
            section: "Hotkeys",
            label: "Paste a table as…",
            tooltip: Some(
                "On a clip that holds a table — from a spreadsheet, a CSV, a Markdown answer, a \
                 terminal — shows it converted to Markdown, CSV, TSV, JSON or aligned columns, \
                 and ↵ pastes the one you pick.",
            ),
            requires: None,
        },
        // ── Obsidian (`src/vault/`) ──────────────────────────────────────
        // On by default, because the owner asked for the vault in the field and it is found
        // without being configured; the tooltip says what that costs — a copy of the vault's
        // text in Dibs's own folder — because a search index is a copy, and a user should
        // read that before the first launch makes one, not after.
        SettingDef {
            key: "vault.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Obsidian",
            label: "Find and add to your Obsidian vault",
            tooltip: Some(
                "Dibs keeps a search index of your vault in its caches folder (vault-index.db, \
                 readable only by your account, left out of Time Machine) so notes appear as you \
                 type. Obsidian's excluded files, .obsidian, .trash, Syncthing's folders and notes \
                 over 1 MB are never read, and nothing in the index leaves this Mac. Ask receives \
                 a note's text only after you explicitly attach or choose that note, and sends it \
                 only with that question; a note marked private (dibs: private, or #private) is \
                 never sent. Dibs writes to the vault only when you ask it to. “Erase everything \
                 now” and clearing the history on quit delete the index; turning this off deletes \
                 it too.",
            ),
            requires: None,
        },
        SettingDef {
            key: "vault.path",
            kind: SettingKind::Text,
            default: json!(""),
            section: "Obsidian",
            label: "Vault folder",
            tooltip: Some("Empty uses the vault Obsidian opened most recently."),
            requires: Some("vault.enabled"),
        },
        SettingDef {
            key: "vault.notesAsFiles",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Obsidian",
            label: "Copy Dibs notes into the vault",
            tooltip: Some(
                "Lets “Copy notes to the vault” write each Dibs note to <title>.md in the \
                 vault's “Dibs” folder, exactly as you wrote it. Your notes stay in Dibs too; \
                 nothing is moved or deleted.",
            ),
            requires: Some("vault.enabled"),
        },
        // ── Shell commands from the field (`shell/`, `next`'s G7) ──────────
        //
        // **Off by default, and the switch says what turning it on means.** A command runs with
        // Dibs's privacy grants — macOS attributes a child process's access to files, the
        // camera or the screen to the app that started it — so a user who has given Dibs
        // Accessibility or Full Disk Access is giving it to `!` too. That sentence is in the
        // tooltip (drawn as a warning, `src/surfaces/settings/schema.ts`'s `WARNING_KEYS`) and in
        // the dialog that turns it on from the field. Read by `shell::enabled`.
        SettingDef {
            key: "shell.enabled",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Shell",
            label: "Run shell commands from the field with !",
            tooltip: Some(
                "Type ! then a command and press ↵. Commands run as you, in your login \
                 shell's environment, with Dibs's privacy permissions — anything you have \
                 allowed Dibs (Accessibility, Full Disk Access, files and folders), a \
                 command can use too. Dibs never types a password: commands that need one, \
                 or a terminal, open in your terminal app instead. Their history is kept in \
                 commands.db beside your clips, as plain text readable only by you, with \
                 secrets taken out; it is never synced, and Erase everything erases it.",
            ),
            requires: None,
        },
        // `-i`: the rc files run for every command, which is what makes an alias from `.zshrc`
        // work, and what makes each command start slower. Off by default for that cost. Read by
        // `shell::Shell::start`.
        SettingDef {
            key: "shell.loadAliases",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Shell",
            label: "Load my aliases and functions (slower)",
            tooltip: Some(
                "Runs each command in an interactive shell, so the aliases and functions in \
                 your .zshrc work. Every command then starts as slowly as a new terminal tab.",
            ),
            requires: Some("shell.enabled"),
        },
        // 120 s: long enough for a build or an `npm install`, short enough that a command that
        // hangs on something nobody can see does not run all afternoon. "Keep running" on a
        // running command extends it by this much again. Read by `shell::timeout`.
        SettingDef {
            key: "shell.timeoutSecs",
            kind: SettingKind::Int { min: 5, max: 3600 },
            default: json!(120),
            section: "Shell",
            label: "Stop a command after (seconds)",
            tooltip: Some(
                "A command still running then is stopped (⌃C, then harder). Choose Keep \
                 running on it to give it as long again.",
            ),
            requires: Some("shell.enabled"),
        },
        // Opt-in, because it reads files another program owns. Read-only — Atuin's database is
        // opened `mode=ro` — and never copied: suggestions are read when the `!` scope asks and
        // dropped after (`shell::history`). Read by `shell::Shell::suggestions`.
        SettingDef {
            key: "shell.importHistory",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Shell",
            label: "Suggest commands from my terminal history",
            tooltip: Some(
                "Reads Atuin's history and your shell's history file (zsh or bash) to suggest \
                 commands as you type after !. Read only; nothing is copied into Dibs, and \
                 secrets are hidden from the suggestions.",
            ),
            requires: Some("shell.enabled"),
        },
        // ── Shortcuts ────────────────────────────────────────────────────
        //
        // On by default: listing runs Apple's own `/usr/bin/shortcuts` and nothing leaves the Mac,
        // and nothing runs until the user presses ↵ on a shortcut they named. Off, nothing is
        // listed, offered or run (`shortcuts::enabled`, read at every entry point).
        SettingDef {
            key: "shortcuts.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Shortcuts",
            label: "Find and run my Shortcuts from the field",
            tooltip: Some(
                "Type the start of a shortcut's name and press ↵ to run it; type its whole name and \
                 then some text to give it that text. Its output shows in the field, where ↵ pastes \
                 it. On a clip, → lists your shortcuts as actions. A shortcut runs as it would from \
                 the Shortcuts app, with the permissions you gave it there.",
            ),
            requires: None,
        },
        // ── Calendar & Reminders ─────────────────────────────────────────
        //
        // On by default for the rows; nothing is read until ↵, and macOS asks before the first
        // read (`agenda::enabled`).
        SettingDef {
            key: "agenda.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Calendar & Reminders",
            label: "Answer \"next meeting\", \"agenda\" and \"remind me…\" from the field",
            tooltip: Some(
                "Calendar and Reminders are read, and reminders added, only when you press ↵ on \
                 one of these rows — and macOS asks for your permission the first time. A new \
                 reminder can be taken back with ⌘Z for 30 seconds.",
            ),
            requires: None,
        },
        // Off by default: a read per settled keystroke is the calendar daemon's time, and the row
        // already says what ↵ will read. Never asks and never writes (`agenda::Agenda::peek`).
        SettingDef {
            key: "agenda.readAsYouType",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Calendar & Reminders",
            label: "Show my agenda as I type, without pressing ↵",
            tooltip: Some(
                "Once you have allowed Calendar, typing \"agenda\" or \"next meeting\" shows \
                 what is on before you press ↵. Reminders are still added only on ↵.",
            ),
            requires: Some("agenda.enabled"),
        },
        // The Selection row's own switch (0.3.0 fix stream FX-A): the frontmost app's selection
        // is another application's content, read over Accessibility at every summon while Ask is
        // on. `ai.attachSelectionAutomatically` is not this switch — off, its chip "still
        // appears" — so a user who wants Ask without that read had only Ask's own switch.
        // Read by `ai::selection::read`, which also reads nothing while capture is paused. Not
        // by a saved command's `{selection}` (`ai::selection::for_a_command`), which is the user's
        // own act and keeps every refusal but this switch — so "Off" says Ask (S-PRIV fix round 5).
        SettingDef {
            key: "ai.readSelection",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Ask",
            label: "Read what is selected in the app in front when Dibs opens",
            tooltip: Some(
                "Offered as the Selection row and as Ask's chip, and sent only if you ask about \
                 it. Never read from a password field, an app Dibs ignores, or while capture \
                 is paused. Off, Ask never reads another app's selection. A shell command's \
                 {selection} still can, with the same refusals.",
            ),
            requires: Some("ai.enabled"),
        },
        // ── Sync across your Macs (`sync/`, 0.4.0) ───────────────────────
        //
        // **On by default** — the owner's decision of 2026-10-28 — through iCloud Drive, with any
        // folder as an option. Everything is encrypted on the Mac before it is written, with a key
        // only the owner's Macs hold. Hidden clips never leave the Mac. Settings › Sync's own row
        // (`src/surfaces/sync/SyncSettingsRow.tsx`) carries what is not a preference: the devices,
        // the recovery code, joining, "Erase synced data".
        SettingDef {
            key: "sync.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Sync",
            label: "Sync across your Macs",
            // The owner's ruling 1 (2026-10-29) and upgrade-sync-ux #19: on is "ready", and a clip
            // hidden after it synced was already sent. Either Mac's code joins the two (this Mac
            // sends once it joins another's sync too), the backup switch below sends alone, and on
            // macOS 13 sync stays off (providers.md R7) — said, so "until another joins it with this
            // Mac's code" is not the only way out of ready (stream ff2-copy).
            tooltip: Some(
                "Ready on every Mac with macOS 14 or later: nothing from your history leaves this \
                 Mac until it syncs with another of your Macs — one Mac's recovery code typed under \
                 Join on the other, in Settings › Sync — or you keep an encrypted copy in the sync \
                 folder (below). Then your history, pins, names, notes, boards, snippets and chosen \
                 settings sync, encrypted on this Mac before they are written. A clip or snippet \
                 hidden before it syncs never leaves this Mac; one hidden after it synced shows only \
                 its name on your other Macs from then on.",
            ),
            requires: None,
        },
        SettingDef {
            key: "sync.folder",
            kind: SettingKind::Text,
            default: json!(""),
            section: "Sync",
            label: "Sync folder",
            // Not "any folder works": `providers::refusal` refuses some, and says why (FX-P).
            tooltip: Some(
                "Empty for iCloud Drive's “Dibs Sync” folder. A folder your Macs share works too — \
                 in Dropbox, Google Drive, OneDrive, Syncthing or on a network drive — and Dibs \
                 says why if it cannot use one.",
            ),
            requires: Some("sync.enabled"),
        },
        SettingDef {
            key: "sync.maxBlobBytes",
            kind: SettingKind::Int { min: 0, max: 256 * 1024 * 1024 },
            default: json!(10 * 1024 * 1024),
            section: "Sync",
            label: "Largest clip content to sync (bytes)",
            // Nothing says where: the other Mac's store keeps only the flavours that arrived
            // (`StoreHistory::upsert_clip`), so a too-large one is simply not there (stream ff2-copy).
            // Every type of a clip, not images alone: `local::content_of` holds back any flavour
            // over it (ui-sync-polish).
            tooltip: Some(
                "Any type of a clip bigger than this — an image, a long text, a file's contents — \
                 stays on the Mac it was copied on; the other Macs show the clip without it.",
            ),
            requires: Some("sync.enabled"),
        },
        SettingDef {
            key: "sync.excludeApps",
            kind: SettingKind::StringList,
            default: json!([]),
            section: "Sync",
            label: "Never sync clips from these apps",
            tooltip: Some("Bundle ids, such as com.apple.Terminal. Their clips stay on this Mac."),
            requires: Some("sync.enabled"),
        },
        SettingDef {
            key: "sync.settings",
            kind: SettingKind::StringList,
            default: json!(crate::sync::local::DEFAULT_SYNCED_SETTINGS),
            section: "Sync",
            label: "Settings that sync",
            tooltip: Some(
                "How Dibs looks and behaves. Hotkeys, Ask and AI, the shell, Calendar and \
                 Reminders, Shortcuts, folders and paths, launch at login, the capture pause and \
                 sync's own settings never sync, even if listed: they belong to one Mac. The ignored \
                 apps and the switch that makes them an allowlist sync together.",
            ),
            requires: Some("sync.enabled"),
        },
        // ── Boards and snippets (`boards/`, `snippets/`, 0.4.0, stream BS) ──
        //
        // No switch for either: nothing runs until the user makes a board or a snippet. The two
        // patterns are TR35 (`snippets::tr35`) — Apple's, Raycast's and Alfred's pattern language
        // — so a user's existing patterns work. An invalid one can be saved (`Text` has no per-key
        // validator) and is reported where it bites: the paste is refused, naming this setting.
        SettingDef {
            key: "hotkey.addToBoard",
            // Unbound, the coordinator's ruling on design question 6: ⌥ and a letter would take
            // that letter from every clip whose name is it (`rowChords.ts`'s precedence rule), and
            // → or ⌘K, "bo", ↵ already reach "Add to board…" from any clip. In-panel only.
            kind: SettingKind::Hotkey,
            default: json!(""),
            section: "Hotkeys",
            label: "Add to board…",
            tooltip: Some(
                "On a clip: choose a board to put it on. Unset by default — → or ⌘K and “board” \
                 reach it from any clip.",
            ),
            requires: None,
        },
        SettingDef {
            key: "snippets.dateFormat",
            kind: SettingKind::Text,
            default: json!("yyyy-MM-dd"),
            section: "Snippets",
            label: "Date format for {date}",
            tooltip: Some(
                "A Unicode date pattern, as in Raycast and Alfred: yyyy-MM-dd, d MMMM yyyy, \
                 MM/dd/yyyy, EEEE. A snippet can name its own: {date:d MMM}.",
            ),
            requires: None,
        },
        SettingDef {
            key: "snippets.timeFormat",
            kind: SettingKind::Text,
            default: json!(""),
            section: "Snippets",
            label: "Time format for {time}",
            tooltip: Some(
                "Empty follows this Mac's 12- or 24-hour clock. Or a pattern: HH:mm, h:mm a.",
            ),
            requires: None,
        },
        // ── Sync's backup switch (0.4.0, fix stream FX-S2; the owner's ruling 1 of 2026-10-29) ──
        //
        // "Ready, uploads once a second Mac joins": with this off, nothing from the history leaves
        // the Mac until another of the user's Macs joins its Nest with the recovery code. On is the
        // user's explicit "keep a copy in the folder with one Mac": the key is made then
        // (`SyncService::prepared`) and the history is published as it is with two Macs.
        SettingDef {
            key: "sync.backup",
            kind: SettingKind::Bool,
            default: json!(false),
            section: "Sync",
            label: "Keep an encrypted copy in the sync folder, even with one Mac",
            tooltip: Some(
                "Off, nothing from your history leaves this Mac until it syncs with another of \
                 your Macs. On, this Mac's history is encrypted and kept in the sync folder, so a \
                 Mac you set up later gets it by typing this Mac's recovery code. Turning it off \
                 asks whether to remove that copy; kept, it stays in the folder, and what you \
                 delete, hide or erase here is removed from it too.",
            ),
            requires: Some("sync.enabled"),
        },
        // ── System Settings from the field (`settings_panes/`, 0.4.0, stream FX-SS) ──
        //
        // On by default (design §11, question 9): the panes are read from macOS's own files on this
        // Mac, nothing asks for a permission, nothing leaves the Mac, and ↵ only opens System
        // Settings. Off, nothing is read, offered or opened (`settings_panes::enabled`). Beside
        // `launcher.enabled` in General, appended here because this list is append-only.
        SettingDef {
            key: "launcher.systemSettings",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Show System Settings in results",
            tooltip: Some(
                "Type 'display' or 'wi-fi' to open that page of System Settings. Read from macOS \
                 itself on this Mac; nothing leaves it.",
            ),
            requires: None,
        },
        // Stickies (fx-st): show or hide every sticky from anywhere. Unbound, like every chord
        // Dibs adds after the first: a global chord takes the key from every other app.
        // Registered by `stickies::commands::rebind_hotkey`, not `rebind_surface` — it opens no
        // surface — and does what the menu bar item says: a new sticky when there are none.
        SettingDef {
            key: "hotkey.stickies.toggle",
            kind: SettingKind::Hotkey,
            default: json!(""),
            section: "Hotkeys",
            label: "Show or hide stickies",
            tooltip: Some(
                "From any app. With no stickies yet, it makes a new one — the same as the \
                 stickies item in the menu bar.",
            ),
            // Drawn, and registered, only while Stickies are on (`stickies::commands::configured_chord`).
            requires: Some("stickies.enabled"),
        },
        // Spec 0.5.0 §6 item 2 (the owner, 2026-11-03): copies from password managers are refused
        // by default, marked or not — Apple's Passwords app puts no marker on what it copies
        // (FB16674754). A switch over a code table (`capture::secrecy`), not a default for
        // `clipboard.ignoredApps`: that list is replaced by a user's own, inverted by the allowlist
        // switch and overwritten by another Mac's. Syncs only when chosen, so another Mac cannot
        // turn it off here. Appended, so it renders last in Privacy, below the pane's statement.
        SettingDef {
            key: "clipboard.ignorePasswordManagers",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "Privacy",
            label: "Never capture from password managers",
            tooltip: Some(
                "Copies from Passwords, Keychain Access and the other password managers named at \
                 the top of Settings › Privacy are refused, marked or not, whatever the lists here \
                 say. Off, Dibs records them like any copy, and they still never sync.",
            ),
            requires: None,
        },
        // `/` and `~` typed first in the field (`files/`), as a choice (spec 0.5.0 §6 item 5): the
        // first-run card offers it beside the launcher, Ask and Stickies. On as shipped, so an
        // upgrader who never stored it keeps them. Off, `routeField` reads both as text and
        // `files_search` refuses (`ipc::commands::refuse_unless_files_on`), so nothing lists a
        // folder or asks Spotlight.
        SettingDef {
            key: "files.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Find files with / and ~",
            tooltip: Some(
                "Typed first in the field, / and ~ list folders and files by path and ask \
                 Spotlight for a name, in rows above your clips. Off, / and ~ are searched for \
                 like any other character.",
            ),
            requires: None,
        },
        // Stickies (fx-st), as a choice (spec 0.5.0 §6 item 5), on as shipped. Off, every door that
        // makes a new sticky goes — the menu bar item, `>` New sticky, ⌥⌘S, Make a sticky, the
        // chord (`stickies::commands::refuse_unless_on`, the choke point) — and the stickies
        // already open stay until closed: off means "make no new one", not "take mine away".
        SettingDef {
            key: "stickies.enabled",
            kind: SettingKind::Bool,
            default: json!(true),
            section: "General",
            label: "Keep notes on screen as stickies",
            tooltip: Some(
                "A sticky is a Dibs note in a small window of its own, floating over your apps. \
                 Off, nothing in Dibs makes a new one: the menu bar item, New sticky, ⌥⌘S and \
                 Make a sticky go away. Stickies already open stay until you close them.",
            ),
            requires: None,
        },
    ]
}

/// Cached schema. `SCHEMA[i]` is stable for the process lifetime, so callers
/// can index or search it repeatedly without rebuilding the `Vec` — the
/// schema is read on every `get`/`set` call, so rebuilding it each time would
/// make settings access allocate constantly.
pub static SCHEMA: std::sync::LazyLock<Vec<SettingDef>> = std::sync::LazyLock::new(schema);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_concealed_exception_says_exactly_which_marker_it_relaxes() {
        // The filter excepts only Firefox's broad use of the standard marker. Copy that says every
        // concealed item is accepted would invite users to rely on a bypass privacy deliberately
        // keeps narrow (R8G-7).
        let def = schema()
            .into_iter()
            .find(|d| d.key == "clipboard.concealedTypeExceptions")
            .expect("the exception setting");
        let tip = def.tooltip.expect("the privacy risk must be visible");
        assert!(tip.contains("Only the standard concealed-copy marker is excepted"), "{tip}");
        for still_refused in ["transient", "generated", "vendor", "Apple-sensitive"] {
            assert!(tip.contains(still_refused), "the tooltip omits {still_refused}: {tip}");
        }
        assert!(tip.contains("never sync"), "{tip}");
    }

    /// Chords macOS acts on before the app can, so no binding on one works cleanly.
    ///
    /// Two different mechanisms, neither fixable from inside the app, which is why they
    /// belong in one list:
    ///
    /// - **Dead keys.** ⌥E, ⌥I, ⌥U, ⌥N and ⌥-backtick begin a composition on the US
    ///   layout. WebKit hands the press to the input method before the page sees it, so the
    ///   accent is already marked text in the field when the `keydown` arrives, and
    ///   cancelling that keydown does not remove it (`EventHandler::internalKeyEvent`:
    ///   *"preventing default handling of keydown and keypress events has no effect on IM
    ///   input"*). A binding on one can fire, but it always leaves the accent behind.
    /// - **System shortcuts.** ⌃Space is "Select the previous input source" on a stock
    ///   install, claimed before any application is offered it.
    ///
    /// `hotkey.rename` shipped as `Alt+N` and `hotkey.togglePreview` as `Ctrl+Space`, and
    /// both were reported as simply not working. ⌃Space was consumed a layer below anything
    /// the app can observe; ⌥N reached the webview already marked as a composition, which a
    /// blanket `isComposing` guard then dropped, leaving only the `˜`. The difference looked
    /// arbitrary from outside, because ⌥P (π, not a dead key) worked fine beside ⌥N.
    ///
    /// A user may still *choose* any of these; the recorder is theirs. What must not
    /// happen again is shipping one as a **default**, where it presents as a missing
    /// feature rather than as a rebindable preference.
    const UNUSABLE_DEFAULTS: &[&str] =
        &["Alt+E", "Alt+I", "Alt+U", "Alt+N", "Alt+Backquote", "Ctrl+Space"];

    /// Files is on as shipped — an upgrader who never stored the key keeps `/` and `~` (spec 0.5.0
    /// §3: nothing may appear to vanish) — and its tooltip says what off does, since the first-run
    /// card shows it beside the switch.
    #[test]
    fn files_enabled_ships_on_and_says_what_off_means() {
        let def = schema().into_iter().find(|d| d.key == "files.enabled").expect("files.enabled is in the schema");
        assert!(matches!(def.kind, SettingKind::Bool));
        assert_eq!(def.default, json!(true));
        assert_eq!(def.section, "General");
        let tip = def.tooltip.expect("a switch says what off means");
        assert!(tip.contains('/') && tip.contains('~') && tip.contains("Off,"), "{tip}");
    }

    /// Stickies are on as shipped, like every first-run switch (spec 0.5.0 §3), and the tooltip
    /// says what off does — including that the stickies already open stay.
    #[test]
    fn stickies_enabled_ships_on() {
        let def = schema().into_iter().find(|d| d.key == "stickies.enabled").expect("stickies.enabled is in the schema");
        assert!(matches!(def.kind, SettingKind::Bool));
        assert_eq!(def.default, json!(true));
        assert_eq!(def.section, "General");
        let tip = def.tooltip.expect("a switch says what off means");
        assert!(tip.contains("Off,") && tip.contains("already open stay"), "{tip}");
    }

    /// The stickies' chord is drawn only while there are stickies to show or make: a recorder for a
    /// chord that does nothing is a control that does nothing (AGENTS.md §1.1), and
    /// `stickies::commands::configured_chord` binds none while the switch is off.
    #[test]
    fn the_stickies_chord_waits_for_the_stickies_switch() {
        let def = schema().into_iter().find(|d| d.key == "hotkey.stickies.toggle").expect("the chord");
        assert_eq!(def.requires, Some("stickies.enabled"));
    }

    /// The launcher's switch is offered on the first-run card, so its label must say where apps
    /// appear now: in the field (All, ⌘3 and ⌘K) — "Show applications in the ⌘K panel" was false
    /// before 0.5.0 and is the first thing a new user reads about it.
    #[test]
    fn the_launcher_switch_says_where_apps_appear() {
        let def = schema().into_iter().find(|d| d.key == "launcher.enabled").expect("launcher.enabled");
        assert!(!def.label.contains("⌘K panel") && !def.label.contains("panel"), "{}", def.label);
        assert!(def.label.contains("field"), "{}", def.label);
    }

    #[test]
    fn no_shipped_hotkey_default_is_a_chord_macos_eats() {
        for def in schema() {
            if !matches!(def.kind, SettingKind::Hotkey) {
                continue;
            }
            let Some(accel) = def.default.as_str() else {
                continue;
            };
            // Empty is "unbound on purpose" — `hotkey.surface.settings` ships that way.
            if accel.is_empty() {
                continue;
            }
            assert!(
                !UNUSABLE_DEFAULTS
                    .iter()
                    .any(|bad| bad.eq_ignore_ascii_case(accel)),
                "`{}` ships `{accel}` as its default, and macOS consumes that chord \
                 before Dibs sees it — the shortcut would silently do nothing. See \
                 UNUSABLE_DEFAULTS.",
                def.key
            );
        }
    }

    /// upgrade-sync-ux #12 and #19, the owner's ruling 1: the settings sync changes say what is
    /// true of them now — ready before a second Mac, a clip hidden after it synced already sent,
    /// eviction for room this Mac's alone, eviction for age everywhere, the patterns kept here.
    #[test]
    fn the_settings_sync_changes_say_what_sync_does_with_them() {
        let says = |key: &str| schema().into_iter().find(|d| d.key == key).and_then(|d| d.tooltip).unwrap_or_default();
        // Either way round (the re-check's #21): "until another of your Macs joins it" contradicted
        // the Join advice, which has this Mac join another's sync.
        assert!(says("sync.enabled").contains("nothing from your history leaves this Mac until it syncs with another of your Macs"));
        assert!(says("sync.enabled").contains("one hidden after it synced shows only its name"));
        for key in ["clipboard.historySize", "clipboard.maxTotalBytes"] {
            assert!(says(key).contains("removed on this Mac only"), "{key}");
        }
        assert!(says("clipboard.purgeAfterDays").contains("removed on your other Macs too"));
        assert!(says("clipboard.ignoredRegexps").starts_with("Stays on this Mac"));
        assert!(says("clipboard.ignoredApps").contains("go to your other Macs together"));
        assert!(says("clipboard.keepDeletedForDays").contains("goes to your other Macs"));
        assert!(says("sync.backup").contains("nothing from your history leaves this Mac until it syncs with another of your Macs"));
        // The orchestrator's ruling 6: off asks about the copy, and a kept copy still hears removals.
        assert!(says("sync.backup").contains("asks whether to remove that copy"));
        assert!(says("sync.backup").contains("what you delete, hide or erase here is removed from it too"));
        assert!(!says("sync.backup").contains("joins it"));
        // Stream ff2-copy: either Mac's code joins them, the backup sends alone, macOS 13 has none of
        // it; a synced list replaces the other Macs' own; a too-large image is not said to be
        // anywhere; launch at login is one of `local::NEVER_SYNCED`.
        assert!(says("sync.enabled").contains("macOS 14 or later"));
        assert!(says("sync.enabled").contains("or you keep an encrypted copy in the sync folder"));
        assert!(!says("sync.enabled").contains("joins it with this Mac's recovery code"));
        assert!(says("clipboard.ignoredApps").contains("together and replace their lists"));
        assert!(!says("sync.maxBlobBytes").contains("say where"));
        assert!(!says("sync.folder").contains("Any folder"));
        assert!(crate::sync::local::never_synced("general.launchAtLogin") && says("sync.settings").contains("launch at login"));
    }

    #[test]
    fn no_label_or_tooltip_carries_a_run_of_spaces() {
        // A string continued onto the next line without its `\` keeps the next line's
        // indentation, and the Settings pane draws it as a gap in the sentence.
        for def in schema() {
            for text in [def.label].into_iter().chain(def.tooltip) {
                assert!(!text.contains("   "), "`{}` reads {text:?}", def.key);
            }
        }
    }

    #[test]
    fn every_global_hotkey_default_carries_a_modifier() {
        // A bare *global* chord fires while the user types in other applications, which is
        // the collision `behavior.numericShortcutsEnabled` exists to escape (#1392).
        //
        // Scoped to `hotkey.surface.*`, because only those are registered with
        // `GlobalShortcut`. The in-panel accelerators are a different bargain entirely:
        // `hotkey.stack.mark` ships as bare `Tab` deliberately, and can, because the panel
        // has key focus while it is open and the chord reaches nothing else.
        for def in schema() {
            if !matches!(def.kind, SettingKind::Hotkey) || !def.key.starts_with("hotkey.surface.") {
                continue;
            }
            let accel = def.default.as_str().unwrap_or_default();
            if accel.is_empty() {
                continue;
            }
            assert!(
                accel.contains('+'),
                "`{}` is a global shortcut and ships `{accel}`, which has no modifier — \
                 it would fire while the user types in other applications",
                def.key
            );
        }
    }

    /// The setting whose mechanism is the panel's AppKit sharing type
    /// (`platform/macos/panel.rs:328-340`), by key.
    ///
    /// Both tests below look it up and **pass if it is gone**. That is not laxity: the
    /// finding in `00-meta/decisions.md` ("a finding that outranks D9") names two
    /// acceptable answers — soften the copy, or remove the control — and a test that
    /// pinned either wording would become an obstacle to the other fix rather than a
    /// guard on this one. §1.7 is the rule both answers serve.
    const CAPTURE_EXCLUSION: &str = "privacy.excludeFromScreenCapture";

    /// The entry, or `None` when the control has been removed.
    fn capture_exclusion() -> Option<SettingDef> {
        schema().into_iter().find(|def| def.key == CAPTURE_EXCLUSION)
    }

    #[test]
    fn the_capture_exclusion_label_does_not_promise_more_than_the_api_delivers() {
        let Some(def) = capture_exclusion() else {
            return;
        };

        // Label *and* tooltip, as one string: the word is equally wrong in either, and
        // splitting the assertion would let the promise move from one to the other and
        // still pass. The call at `platform/macos/panel.rs:340` blocks `screencapture`
        // and legacy CoreGraphics; WebRTC bypasses it, so the screen share a user is
        // actually in is the one case it does not cover.
        let copy = format!("{} {}", def.label, def.tooltip.unwrap_or(""));
        assert!(
            !copy.contains("sharing"),
            "`{CAPTURE_EXCLUSION}` reads {copy:?}. The `.none` sharing type does not stop \
             a WebRTC screen share — Zoom, Meet, Teams — so a user who reads \"sharing\" \
             here and then shares their screen to a call has been told the opposite of \
             what happens (`00-meta/decisions.md`; AGENTS.md §1.7)."
        );
    }

    /// Cases the flag does not cover, any one of which makes the limit concrete.
    ///
    /// The first five are the copy `00-meta/decisions.md` sanctions verbatim; the last
    /// three are the ways the same fact can be said without naming a product, so this
    /// list does not force one sentence.
    const UNCOVERED_CASES: &[&str] = &[
        "Zoom",
        "Meet",
        "Teams",
        "QuickTime",
        "ScreenCaptureKit",
        "video call",
        "WebRTC",
        "conferencing",
    ];

    #[test]
    fn the_capture_exclusion_tooltip_names_a_case_the_flag_does_not_cover() {
        let Some(def) = capture_exclusion() else {
            return;
        };

        // `tooltip: None` is what made this a setting that lies: with no tooltip the
        // label was the *only* sentence the user ever read about the control, so there
        // was nowhere the limit was stated at all.
        let tooltip = def.tooltip.unwrap_or_else(|| {
            panic!(
                "`{CAPTURE_EXCLUSION}` has no tooltip, so the only sentence a user reads \
                 about it is its label — which is how this control came to promise a \
                 screen share it cannot keep out"
            )
        });

        assert!(
            tooltip.contains("screen recording"),
            "`{CAPTURE_EXCLUSION}`'s tooltip is {tooltip:?} and never says \"screen \
             recording\" — the words the user came looking for"
        );
        assert!(
            UNCOVERED_CASES.iter().any(|case| tooltip.contains(case)),
            "`{CAPTURE_EXCLUSION}`'s tooltip is {tooltip:?}. It has to name at least one \
             case the flag does not cover — one of {UNCOVERED_CASES:?} — because a \
             tooltip that only restates the promise is the defect in a longer form."
        );
    }

    /// The rename to Dibs (0.5.0) kept the vault's folder name, because the notes already
    /// copied there are mapped by path (`tests/identity.rs`). A mechanical rename of the prose
    /// then made this tooltip name a folder after the new name, one the copy never writes to — a user
    /// looking for their notes in the vault looked in a folder that does not exist.
    #[test]
    fn the_vault_copy_tooltip_names_the_folder_the_notes_are_copied_to() {
        let def = schema().into_iter().find(|d| d.key == "vault.notesAsFiles").expect("vault.notesAsFiles");
        let tooltip = def.tooltip.expect("a tooltip");
        let folder = crate::vault::notes_files::FOLDER;
        assert!(tooltip.contains(&format!("“{folder}” folder")), "{tooltip:?} does not name the “{folder}” folder");
    }

    /// The tooltip names iCloud Drive's folder by its constant, so it cannot name a folder sync no
    /// longer makes. 0.5.0's tooltip also said why the folder kept the app's earlier name; 0.5.1
    /// gave the folder Dibs's own name before anyone had synced, so that sentence would now explain
    /// a name the folder does not have — a setting that lies (AGENTS.md §1.7) — and it is gone.
    #[test]
    fn the_sync_folder_tooltip_names_the_icloud_folder_and_explains_no_old_name() {
        let def = schema().into_iter().find(|d| d.key == "sync.folder").expect("sync.folder");
        let tooltip = def.tooltip.expect("a tooltip");
        let folder = crate::sync::service::ICLOUD_FOLDER_NAME;
        assert!(tooltip.contains(&format!("iCloud Drive's “{folder}” folder")), "{tooltip:?} does not name “{folder}”");
        assert!(!tooltip.contains("renamed"), "{tooltip:?} still explains a name the folder no longer has");
    }
}
