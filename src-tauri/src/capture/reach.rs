//! **The routes no concealed marker reaches**, and what Dibs does about each one — the honest
//! half of the privacy gate, shipped in the app so Settings › Privacy can say it (DIBS-M84).
//!
//! `tests/privacy.rs`'s MUST_BE_DROPPED proves the marker rule works where it applies. This table
//! is the other half, and it exists because a refusal list whose reach nobody states reads as a
//! guarantee it is not. The clearest statement of that cost in the whole competitive register is a
//! maintainer refusing per-app exclusion outright rather than shipping a list whose reach he could
//! not state: *"the risk of a user believing that FlyCut won't observe from a certain app when
//! actually it does ... is just unacceptable"* (`PV-16`).
//!
//! Four of the six rows — every one Dibs records — share one root cause: **the frontmost
//! application is not the application that wrote to the pasteboard** (`PL-18`), and no key in this
//! product or in any rival reaches it. That is why they are recorded, stated and measured rather
//! than fixed. The release-blocking suite (`tests/privacy.rs`) runs every row through the real
//! pipeline and asserts what [`Unreached::reach`] says, so the pane cannot state a reach the code
//! does not have.
//!
//! The `why` strings are evidence for a reader of the code, about 3 KB in the binary, which
//! DIBS-M84's open question 1 names and accepts. [`Unreached::says`] is what the pane shows.

use crate::capture::classify::UTI_TEXT;

/// What happens to a route today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Captured. The row **is** the gap, and `tests/privacy.rs` measures it rather than leaving a
    /// reader to assume the refusal list covers it.
    Captured,
    /// Refused — but by the flavor allowlist at step 4, not by any marker. Worth a row because a
    /// reader who found the route missing from this table would conclude that a marker reached
    /// it, and none does.
    RefusedByTheFlavourAllowlist,
    /// Refused — by the password-manager rule (`capture::secrecy`, the gate's step 3a), from the
    /// bundle id alone, with no marker. On by default since 0.5.0; with the switch off, the route
    /// is captured, and sync keeps it on this Mac.
    RefusedByThePasswordManagerRule,
}

/// One route no entry of `CONCEALED_UTIS` reaches.
#[derive(Debug, Clone, Copy)]
pub struct Unreached {
    /// Stable, for the pane and the generated page.
    pub id: &'static str,
    /// The route.
    pub route: &'static str,
    /// The application the platform reports as frontmost.
    pub app: &'static str,
    pub bundle_id: &'static str,
    /// The flavor set that actually arrives. No entry of `CONCEALED_UTIS` is in any of them; that
    /// is this table's defining property and it is asserted.
    pub types: &'static [&'static str],
    /// What happens today.
    pub reach: Reach,
    /// The evidence, by complaint-register row id — a route nobody reported would be a route we
    /// invented, and an honesty table that invented one would be worse than no table.
    pub why: &'static str,
    /// The pane's sentence: what happens to a password on this route, in plain words, naming no
    /// third-party product (DIBS-M84 criterion 6).
    pub says: &'static str,
}

pub const NO_MARKER_REACHES: &[Unreached] = &[
    Unreached {
        id: "passwords-window",
        route: "the Passwords app's own window",
        app: "Apple Passwords / Keychain Access",
        bundle_id: "com.apple.Passwords",
        types: &[UTI_TEXT],
        reach: Reach::RefusedByThePasswordManagerRule,
        why: "deliberately the EASIER case — frontmost is Passwords and the \
              attribution is right — and before 0.5.0 it was captured, because \
              FB16674754 (open, macOS 15.2) means there is no marker to key \
              on: \"the only thing on the pasteboard is a \
              public.utf8-plain-text item\" (PL-17, SP-07). Since 0.5.0 the \
              password-manager rule refuses this route by bundle id, with no \
              marker. That costs the usernames and notes a user copies from the \
              window on purpose — the owner's decision of 2026-11-03 accepted \
              that, and Settings › Privacy states it. With Never capture from \
              password managers off, the copy is captured and never syncs",
        says: "A copy from the Passwords app's own window: refused while Never capture from password \
              managers is on.",
    },
    Unreached {
        id: "passwords-popover",
        route: "Passwords' menu-bar popover and AutoFill",
        app: "Safari — the site being signed in to is in front",
        bundle_id: "com.apple.Safari",
        types: &[UTI_TEXT],
        reach: Reach::Captured,
        why: "the copy is attributed to whatever the user was logging in to, \
              not to Passwords, so neither the password-manager rule nor a \
              user-authored denylist entry sees it — \"it's now in your maccy \
              history with the firefox icon\", and the maintainer's answer is \
              that detecting the popup is impossible (PV-06, PV-07, PL-18). \
              Nothing is done here, and that is the finding",
        says: "A password copied from the menu-bar icon of Passwords or from AutoFill: macOS reports \
              the app you were signing in to.",
    },
    Unreached {
        id: "browser-extension",
        route: "browser extension",
        app: "Safari — a password manager's extension popup does the copying",
        bundle_id: "com.apple.Safari",
        types: &[UTI_TEXT],
        reach: Reach::Captured,
        why: "the extension copies while the BROWSER is frontmost and puts no \
              vendor marker on the board, so neither a marker rule nor an app \
              rule sees it: \"passwords I copy from the Safari extension's \
              popup using the 'copy' button appear in my Alfred clipboard \
              history\" (PV-09); Raycast documents the exclusion and \
              Bitwarden's extension copies land anyway (PV-10); and Paste's \
              vendor concedes it outright — \"some password-manager browser \
              extensions copy in a way Paste can't detect\" (PV-12)",
        says: "A password copied by a password manager's browser extension: the browser is the app in \
              front, and the extension marks nothing.",
    },
    Unreached {
        id: "dictation",
        route: "programmatic dictation write",
        app: "Notes — a dictation tool writes the transcript while Notes is frontmost",
        bundle_id: "com.apple.Notes",
        types: &[UTI_TEXT],
        reach: Reach::Captured,
        why: "\"per-app ignore lists in those tools cannot filter this out, \
              because pasteboard changes are attributed to the frontmost \
              application\" (PV-17), and the transcript shows up as a new \
              clipboard entry in both Alfred and Maccy (PV-18). The user did \
              not copy anything",
        says: "Text a dictation tool puts on the clipboard: macOS reports the app you were typing in.",
    },
    Unreached {
        id: "read-aloud",
        route: "read-aloud selection (Spoken Content)",
        app: "TextEdit — macOS copies the selection the user asked it to speak",
        bundle_id: "com.apple.TextEdit",
        types: &[UTI_TEXT],
        reach: Reach::Captured,
        why: "\"every text i select for reading is automatically copied to the \
              clipboard\" (PV-23). An accessibility feature becomes a capture \
              channel, and no exclusion list in any rival has a key for it",
        says: "Text macOS copies to read aloud, from whichever app it was in.",
    },
    Unreached {
        id: "generated-type",
        route: "a pasteboard type whose identifier is generated at runtime",
        app: "Preview",
        bundle_id: "com.apple.Preview",
        types: &["dyn.<a generated identifier>"],
        reach: Reach::RefusedByTheFlavourAllowlist,
        why: "no marker names this route either, so it belongs in this table — \
              but clipboard.enabledPasteboardTypes is an ALLOWLIST of nine \
              flavors, so an unknown one is refused as NoEnabledType before a \
              byte is read. Maccy's users have to exclude the whole \
              application instead, which also drops its ordinary copies \
              (PV-21). The literal above is a placeholder and says so: the \
              identifier is generated per copy, and nothing asserted here \
              depends on the string — any flavor outside the allowlist is \
              refused",
        says: "A copy whose only type is one Dibs does not record: refused before it is read.",
    },
];
