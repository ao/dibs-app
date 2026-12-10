//! The Selection row: what is selected in the frontmost app, read **once** when the panel opens
//! with Ask on, and offered as a row that ⌘↵ asks about or attaches.
//!
//! It is another application's content read over Accessibility, so it passes the same kind of
//! gates a copy does before capture (spec §7.1's order: decide from what is known *before*
//! reading, then read):
//!
//! 1. **Ask AI is on, the Selection row's own switch is on, and capture is not paused** — the
//!    selection exists only to go to a model, and a read made while Ask is off is a read for
//!    nobody; [`READ_SELECTION_KEY`] lets Ask stay on without this read at every summon; and a
//!    user who paused capture asked Dibs to stop taking what is on the screen.
//! 2. **The app is not Dibs, not a password manager, and not one the user excluded** — a
//!    password manager (`capture::secrecy`) whatever any switch or list says; then
//!    `clipboard.ignoredApps`, or not on it when `clipboard.ignoredAppsInverted` makes it an
//!    allowlist (an app that cannot be identified is not on an allowlist). Decided from the app
//!    alone; nothing is read.
//! 3. **The focused element is not a secure text field**, and secure keyboard entry is off —
//!    decided by the platform before `AXSelectedText` is read (`FocusedApp::focused_selection`).
//! 4. **The text does not look like a credential** — the vault's patterns (`vault::privacy`) and
//!    the user's own `clipboard.ignoredRegexps`, the list capture uses for the same thing.
//! 5. **At most [`MAX_SELECTION_BYTES`]**, cut at a character boundary and marked.
//!
//! Read once per opening ([`SelectionCache`]): the panel asks when it is shown, every surface that
//! asks again during that opening gets the same answer, and the answer is dropped when the panel
//! hides (`lib.rs`'s hide listener) — a selection outlives nothing it was read for.
//!
//! A saved command's `{selection}` is read here too ([`for_a_command`]): gates 1's pause, 2 and 3,
//! each refusal a sentence, and not Ask's switches — the command is the user's own act.

use crate::platform::{AppInfo, FocusedApp, FocusedSelection};
use crate::settings::Settings;
use serde::Serialize;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

/// The Selection row's own switch, apart from Ask's (`settings::schema`): on by default, and off
/// means the frontmost app's selection is never read at all.
pub const READ_SELECTION_KEY: &str = "ai.readSelection";

/// The most of a selection Ask is offered: 32 KiB, a long article. More is a document, and
/// Accessibility hands the whole of it over in one read.
pub const MAX_SELECTION_BYTES: usize = 32 * 1024;

/// What `ask_selection` answers: exactly what may be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskSelection {
    pub text: String,
    /// Characters in `text`.
    pub chars: usize,
    /// `text` is less than what was selected.
    pub truncated: bool,
    /// The app it was selected in — the row says "Selected in Safari".
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
}

/// Why nothing is offered. Never shown as an error — no selection is ordinary — but logged by
/// kind, so "why is there no Selection row" has an answer, and never with the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    AskOff,
    /// `ai.readSelection` is off: the user asked Dibs never to read another app's selection.
    SwitchedOff,
    /// Capture is paused (`clipboard.capturePaused`): nothing of another app's is read meanwhile.
    CapturePaused,
    /// Dibs itself is in front.
    Ours,
    /// `clipboard.ignoredApps` (or its allowlist).
    IgnoredApp,
    SecureField,
    Nothing,
    LooksLikeASecret,
}

/// Read the selection behind every gate. `own_bundle` is Dibs's bundle identifier.
pub fn read(focused: &dyn FocusedApp, settings: &Settings, own_bundle: &str) -> Result<AskSelection, Refusal> {
    if !super::enabled(settings) {
        return Err(Refusal::AskOff);
    }
    if !settings.get_bool(READ_SELECTION_KEY).unwrap_or(true) {
        return Err(Refusal::SwitchedOff);
    }
    if crate::tray::paused_in(settings) {
        return Err(Refusal::CapturePaused);
    }
    let ours = |app: &AppInfo| app.bundle_id.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(own_bundle));
    // Asked by the platform before it reads, about the very app it then reads from.
    let refuse = |app: &AppInfo| ours(app) || app_refused(Some(app), settings);
    let (text, app) = match focused.focused_selection(&refuse) {
        FocusedSelection::Refused(app) if ours(&app) => return Err(Refusal::Ours),
        FocusedSelection::Refused(_) => return Err(Refusal::IgnoredApp),
        FocusedSelection::Secure => return Err(Refusal::SecureField),
        FocusedSelection::Text { text: None, .. } => return Err(Refusal::Nothing),
        FocusedSelection::Text { text: Some(text), app } => (text, app),
    };
    if text.trim().is_empty() {
        return Err(Refusal::Nothing);
    }
    let user = settings
        .get_string_list(crate::capture::filter::KEY_IGNORED_REGEXPS)
        .unwrap_or_default();
    if crate::vault::privacy::Secrets::new(&user).found_in(&text) {
        return Err(Refusal::LooksLikeASecret);
    }
    let (text, truncated) = cap(&text);
    Ok(AskSelection {
        chars: text.chars().count(),
        text,
        truncated,
        app_name: app.name.clone(),
        bundle_id: app.bundle_id.clone(),
    })
}

/// Whether `app` is one the user keeps out of Dibs — `capture::filter`'s step 3, the same keys
/// and the same rules: case-insensitive, and an allowlist refuses an app it cannot name.
pub fn app_refused(app: Option<&AppInfo>, settings: &Settings) -> bool {
    // A password manager first, before the list is read and whatever "Never capture from password
    // managers" says: that switch lets their copies be kept on this Mac, and a selection goes to a
    // model. So no list, allowlist or switch lets one be read (`capture::secrecy`).
    if app.and_then(|a| a.bundle_id.as_deref()).and_then(crate::capture::secrecy::password_manager).is_some() {
        return true;
    }
    // Read together, never one write apart (`capture::filter::ignored_apps`).
    let (listed, inverted) = crate::capture::filter::ignored_apps(settings);
    let on_the_list = app
        .and_then(|a| a.bundle_id.as_deref())
        .is_some_and(|bundle| listed.iter().any(|entry| !entry.trim().is_empty() && entry.trim().eq_ignore_ascii_case(bundle)));
    if inverted {
        !on_the_list
    } else {
        on_the_list
    }
}

/// Why a saved command's `{selection}` is not filled ([`for_a_command`]), said in the field. The
/// browser harness says the same (`src/ipc/mockShell.ts`).
pub const COMMAND_WHILE_PAUSED: &str = "Dibs does not read a selection while capture is paused.";
pub const COMMAND_IN_A_SECURE_FIELD: &str =
    "Dibs does not read a selection in a password field, or while secure keyboard entry is on.";
pub const COMMAND_IN_DIBS: &str = "Dibs does not read a selection in its own windows.";

/// "Dibs does not read a selection in 1Password." — by the app's name, else its bundle id.
pub fn command_refused_in(app: &AppInfo) -> String {
    let named = [app.name.as_deref(), app.bundle_id.as_deref()].into_iter().flatten().map(str::trim).find(|n| !n.is_empty()).unwrap_or("that app");
    format!("Dibs does not read a selection in {named}.")
}

/// A saved command's `{selection}` (`Shell::expand`, from `ipc::commands::shell_expand`): the
/// Selection row's own refusals, decided before anything is read (spec §7.1, AGENTS.md §1.3) —
/// capture paused, Dibs itself, a password manager or an app the user keeps out
/// ([`app_refused`]), a secure field or secure keyboard entry. Each is a sentence for the field.
/// Read from the front app's own focused element ([`FocusedApp::focused_selection`]), not
/// whatever holds the keyboard — Dibs's own panel, while the user presses ↵ in it.
///
/// Not Ask's switches (`ai.enabled`, [`READ_SELECTION_KEY`]): the command is the user's own act,
/// and what it prints reaches a model only on ⌘↵. Nor the credential patterns, Dibs's or the
/// user's `clipboard.ignoredRegexps`: a command may be for that very text. What ⌘↵ then sends is
/// redacted by `Shell::ask_context` only of the literal patterns `secrets::redact` knows — not of the
/// user's own, and not of a key the command rewrote (`| base64`) — so a selection the Selection row
/// would refuse as a secret can reach a model through a command the user runs and asks about
/// (S-PRIV REREVIEW5; ruling 1 left gate 4 out). Fix round 5: this read
/// was `FocusedApp::selected_text`, ungated, so a password manager's selection went into a command
/// and, on ⌘↵, to the provider. `Ok(None)` is nothing selected.
pub fn for_a_command(focused: &dyn FocusedApp, settings: &Settings, own_bundle: &str) -> Result<Option<String>, String> {
    if crate::tray::paused_in(settings) {
        return Err(COMMAND_WHILE_PAUSED.into());
    }
    let ours = |app: &AppInfo| app.bundle_id.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(own_bundle));
    let kept_out = |app: &AppInfo| ours(app) || app_refused(Some(app), settings);
    match focused.focused_selection(&kept_out) {
        FocusedSelection::Refused(app) if ours(&app) => Err(COMMAND_IN_DIBS.into()),
        FocusedSelection::Refused(app) => Err(command_refused_in(&app)),
        FocusedSelection::Secure => Err(COMMAND_IN_A_SECURE_FIELD.into()),
        FocusedSelection::Text { text, .. } => Ok(text.filter(|t| !t.trim().is_empty())),
    }
}

/// `text` cut to [`MAX_SELECTION_BYTES`] at a character boundary, and whether it was.
pub fn cap(text: &str) -> (String, bool) {
    if text.len() <= MAX_SELECTION_BYTES {
        return (text.to_owned(), false);
    }
    let mut end = MAX_SELECTION_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

/// The selection read for this opening of the panel.
///
/// **The lock is never held across a read.** A read is Accessibility messages to another app —
/// up to a second each — and the hide that drops the answer runs on the thread that hid the
/// panel; holding the lock across the read made a hide (and the paste behind it) wait for a busy
/// app. Instead each read is stamped with the opening it began in ([`Inner::opening`]): a hide
/// or a new opening moves the stamp on, and a read that finishes for an opening that is over is
/// handed back to its caller and never kept. Two surfaces asking in one opening read once: the
/// second waits on [`Self::done`] for the first, which is a wait on the read, not on the lock.
#[derive(Default)]
pub struct SelectionCache {
    inner: Mutex<Inner>,
    done: Condvar,
}

#[derive(Default)]
struct Inner {
    /// Which opening this is; moved on by every hide and every fresh read.
    opening: u64,
    /// Callers waiting on a read under way — for a test to know one is waiting.
    #[cfg(test)]
    waiting: usize,
    /// `Some(answer)` once read this opening — `Some(None)` when there was nothing to offer.
    answer: Option<Option<AskSelection>>,
    /// A read for this opening is under way.
    reading: bool,
}

impl SelectionCache {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// This opening's answer, reading it with `read` only if nobody has — waiting for a read
    /// already under way rather than making a second.
    pub fn get_or_read(&self, read: impl FnOnce() -> Option<AskSelection>) -> Option<AskSelection> {
        let mut inner = self.lock();
        let opening = inner.opening;
        while inner.reading && inner.opening == opening {
            #[cfg(test)]
            {
                inner.waiting += 1;
            }
            inner = self.done.wait(inner).unwrap_or_else(std::sync::PoisonError::into_inner);
            #[cfg(test)]
            {
                inner.waiting -= 1;
            }
        }
        // The opening this caller asked in ended while it waited — a hide, or a new opening's
        // fresh read. Its read would be made for an opening nobody asked in, with the panel maybe
        // hidden, and `cached` would hand it to a verb: so nothing is read for it.
        if inner.opening != opening {
            return None;
        }
        if let Some(answer) = &inner.answer {
            return answer.clone();
        }
        self.read_for(inner, read)
    }

    /// A new opening: read again now, whatever was read before. A surface asking meanwhile waits
    /// for this read, and is never handed the last opening's answer.
    pub fn refresh(&self, read: impl FnOnce() -> Option<AskSelection>) -> Option<AskSelection> {
        let mut inner = self.lock();
        inner.opening += 1;
        inner.answer = None;
        inner.reading = false;
        self.done.notify_all();
        self.read_for(inner, read)
    }

    /// Read with the lock released, and keep the answer only if the opening is still the one the
    /// read began in.
    fn read_for(&self, mut inner: MutexGuard<'_, Inner>, read: impl FnOnce() -> Option<AskSelection>) -> Option<AskSelection> {
        let opening = inner.opening;
        inner.reading = true;
        drop(inner);
        let answer = read();
        let mut inner = self.lock();
        if inner.opening == opening {
            inner.answer = Some(answer.clone());
            inner.reading = false;
            self.done.notify_all();
        }
        answer
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.lock().waiting
    }

    /// What was read this opening, without reading.
    pub fn cached(&self) -> Option<AskSelection> {
        self.lock().answer.clone().flatten()
    }

    /// The panel hid, or Ask went off: what was read is gone, and a read still under way will not
    /// be kept. Never waits on a read.
    pub fn forget(&self) {
        let mut inner = self.lock();
        inner.opening += 1;
        inner.answer = None;
        inner.reading = false;
        self.done.notify_all();
    }
}

/// The app's one cache: `ask_selection` fills it, the panel's hide empties it.
pub fn shared() -> &'static SelectionCache {
    static CACHE: OnceLock<SelectionCache> = OnceLock::new();
    CACHE.get_or_init(SelectionCache::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A focused app whose selection reads are counted: "not read" has to be a count, because
    /// read-then-discard returns the same `Err` as never reading.
    /// What the double's focused element holds.
    #[derive(Clone)]
    enum Selected {
        Secure,
        Text(Option<String>),
    }

    struct Focused {
        app: Option<AppInfo>,
        selection: Selected,
        reads: AtomicUsize,
    }

    impl Focused {
        fn new(bundle: &str, name: &str, selection: Selected) -> Self {
            Self {
                app: Some(AppInfo { bundle_id: Some(bundle.into()), name: Some(name.into()) }),
                selection,
                reads: AtomicUsize::new(0),
            }
        }

        fn text(bundle: &str, text: &str) -> Self {
            Self::new(bundle, "Safari", Selected::Text(Some(text.into())))
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl FocusedApp for Focused {
        fn frontmost(&self) -> Option<AppInfo> {
            self.app.clone()
        }

        fn selected_text(&self) -> Option<String> {
            panic!("the selection is read through focused_selection, which refuses a secure field first")
        }

        fn focused_selection(&self, refuse: &dyn Fn(&AppInfo) -> bool) -> FocusedSelection {
            let app = self.app.clone().unwrap_or(AppInfo { bundle_id: None, name: None });
            if refuse(&app) {
                return FocusedSelection::Refused(app);
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            match &self.selection {
                Selected::Secure => FocusedSelection::Secure,
                Selected::Text(text) => FocusedSelection::Text { text: text.clone(), app },
            }
        }
    }

    const OURS: &str = "com.ataiva.dibs";

    fn settings(pairs: &[(&str, serde_json::Value)]) -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set(crate::ai::ENABLED_KEY, json!(true)).unwrap();
        for (key, value) in pairs {
            settings.set(key, value.clone()).unwrap();
        }
        (dir, settings)
    }

    #[test]
    fn a_selection_is_offered_with_the_app_it_came_from() {
        let (_dir, settings) = settings(&[]);
        let focused = Focused::text("com.apple.Safari", "The quick brown fox");
        let got = read(&focused, &settings, OURS).unwrap();
        assert_eq!(got.text, "The quick brown fox");
        assert_eq!(got.chars, 19);
        assert!(!got.truncated);
        assert_eq!(got.app_name.as_deref(), Some("Safari"));
        assert_eq!(got.bundle_id.as_deref(), Some("com.apple.Safari"));
    }

    #[test]
    fn with_ask_off_nothing_is_read() {
        let (_dir, settings) = settings(&[(crate::ai::ENABLED_KEY, json!(false))]);
        let focused = Focused::text("com.apple.Safari", "text");
        assert_eq!(read(&focused, &settings, OURS), Err(Refusal::AskOff));
        assert_eq!(focused.reads(), 0);
    }

    #[test]
    fn an_ignored_app_is_refused_before_its_selection_is_read() {
        // The user's own list, so an app the password-manager rule does not know: until 0.5.0 this
        // was 1Password 7, which that rule now refuses before the list is read, and the test would
        // pass with the list ignored.
        let (_dir, settings) = settings(&[("clipboard.ignoredApps", json!(["com.work.vpn"]))]);
        let focused = Focused::text("com.Work.VPN", "hunter2");
        assert_eq!(read(&focused, &settings, OURS), Err(Refusal::IgnoredApp));
        assert_eq!(focused.reads(), 0, "decided from the app alone");
    }

    #[test]
    fn a_password_managers_selection_is_never_read_even_with_the_switch_off() {
        // A selection goes to a model. "Never capture from password managers" off is a choice to
        // keep their copies on this Mac — never one to send what is selected in one to a provider.
        // Nor does a list naming only other apps, or an allowlist naming Passwords, let it be read.
        for pairs in [
            vec![(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false))],
            vec![("clipboard.ignoredApps", json!(["com.work.vpn"]))],
            vec![
                ("clipboard.ignoredApps", json!(["com.apple.Passwords"])),
                ("clipboard.ignoredAppsInverted", json!(true)),
            ],
        ] {
            let (_dir, settings) = settings(&pairs);
            let focused = Focused::text("com.apple.passwords", "hunter2");
            assert_eq!(read(&focused, &settings, OURS), Err(Refusal::IgnoredApp), "{pairs:?}");
            assert_eq!(focused.reads(), 0, "decided from the app alone: {pairs:?}");
        }
    }

    #[test]
    fn an_allowlist_refuses_every_app_not_on_it_and_one_it_cannot_name() {
        let (_dir, settings) = settings(&[
            ("clipboard.ignoredApps", json!(["com.apple.Safari"])),
            ("clipboard.ignoredAppsInverted", json!(true)),
        ]);
        assert!(read(&Focused::text("com.apple.Safari", "ok"), &settings, OURS).is_ok());
        assert_eq!(read(&Focused::text("com.apple.Notes", "no"), &settings, OURS), Err(Refusal::IgnoredApp));
        let nameless = Focused { app: None, selection: Selected::Text(Some("x".into())), reads: AtomicUsize::new(0) };
        assert!(app_refused(None, &settings));
        assert_eq!(read(&nameless, &settings, OURS), Err(Refusal::IgnoredApp));
    }

    #[test]
    fn dibs_own_field_is_never_offered_as_a_selection() {
        let (_dir, settings) = settings(&[]);
        let focused = Focused::text(OURS, "what I typed in Dibs");
        assert_eq!(read(&focused, &settings, OURS), Err(Refusal::Ours));
        assert_eq!(focused.reads(), 0);
    }

    /// Fix round 5, ruling 1: a saved command's `{selection}` is refused where the Selection row is —
    /// a password manager, an app the user keeps out, a secure field, Dibs itself, capture paused —
    /// decided before anything is read, and said in a sentence. Ask's own switches do not gate it:
    /// with Ask off and the Selection row off, an ordinary app's selection is still the command's.
    #[test]
    fn a_commands_selection_is_refused_where_asks_is_before_anything_is_read_and_says_why() {
        let (_dir, settings) = settings(&[("clipboard.ignoredApps", json!(["com.work.vpn"]))]);
        let refused = [
            (Focused::new("com.1password.1password", "1Password", Selected::Text(Some("recovery codes".into()))), "Dibs does not read a selection in 1Password."),
            (Focused::new("com.Work.VPN", "Work VPN", Selected::Text(Some("hunter2".into()))), "Dibs does not read a selection in Work VPN."),
            (Focused::new(OURS, "Dibs", Selected::Text(Some("what I typed".into()))), COMMAND_IN_DIBS),
        ];
        for (focused, said) in &refused {
            assert_eq!(for_a_command(focused, &settings, OURS).unwrap_err(), *said);
            assert_eq!(focused.reads(), 0, "decided from the app alone: {said}");
        }
        let secure = Focused::new("com.apple.Safari", "Safari", Selected::Secure);
        assert_eq!(for_a_command(&secure, &settings, OURS).unwrap_err(), COMMAND_IN_A_SECURE_FIELD);

        let ordinary = Focused::text("com.apple.Safari", "the selected words");
        settings.set(crate::ai::ENABLED_KEY, json!(false)).unwrap();
        settings.set(READ_SELECTION_KEY, json!(false)).unwrap();
        assert_eq!(for_a_command(&ordinary, &settings, OURS), Ok(Some("the selected words".to_owned())), "the control, Ask off");

        settings.set(crate::tray::KEY_CAPTURE_PAUSED, json!(true)).unwrap();
        let paused = Focused::text("com.apple.Safari", "the selected words");
        assert_eq!(for_a_command(&paused, &settings, OURS).unwrap_err(), COMMAND_WHILE_PAUSED);
        assert_eq!(paused.reads(), 0, "nothing is read while capture is paused");
        assert_eq!(command_refused_in(&AppInfo { bundle_id: Some("com.x.y".into()), name: None }), "Dibs does not read a selection in com.x.y.");
        // The browser harness says the same words (AGENTS.md §1.5).
        let mock = include_str!("../../../src/ipc/mockPrivacy.ts");
        for said in [COMMAND_WHILE_PAUSED, COMMAND_IN_A_SECURE_FIELD, COMMAND_IN_DIBS, "`Dibs does not read a selection in ${"] {
            assert!(mock.contains(said), "mockPrivacy.ts does not say {said:?}");
        }
    }

    #[test]
    fn a_secure_field_is_refused() {
        let (_dir, settings) = settings(&[]);
        let focused = Focused::new("com.apple.Safari", "Safari", Selected::Secure);
        assert_eq!(read(&focused, &settings, OURS), Err(Refusal::SecureField));
    }

    #[test]
    fn a_selection_that_looks_like_a_credential_is_not_offered() {
        let (_dir, settings) = settings(&[]);
        for secret in [
            "AKIAABCDEFGHIJKLMNOP",
            "my password: correct-horse-battery",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            assert_eq!(read(&Focused::text("com.apple.Safari", secret), &settings, OURS), Err(Refusal::LooksLikeASecret), "{secret}");
        }
        // And the user's own patterns, as capture applies them.
        let (_dir, settings) = self::settings(&[("clipboard.ignoredRegexps", json!(["^PRJ-\\d+$"]))]);
        assert_eq!(read(&Focused::text("com.apple.Safari", "PRJ-1234"), &settings, OURS), Err(Refusal::LooksLikeASecret));
        assert!(read(&Focused::text("com.apple.Safari", "an ordinary sentence"), &settings, OURS).is_ok());
    }

    #[test]
    fn nothing_selected_is_ordinary() {
        let (_dir, settings) = settings(&[]);
        assert_eq!(read(&Focused::new("com.apple.Safari", "Safari", Selected::Text(None)), &settings, OURS), Err(Refusal::Nothing));
        assert_eq!(read(&Focused::text("com.apple.Safari", "  \n "), &settings, OURS), Err(Refusal::Nothing));
    }

    #[test]
    fn a_long_selection_is_capped_at_32_kib_on_a_character_boundary() {
        let (_dir, settings) = settings(&[]);
        let long = "é".repeat(40_000); // 80,000 bytes
        let got = read(&Focused::text("com.apple.Safari", &long), &settings, OURS).unwrap();
        assert!(got.text.len() <= MAX_SELECTION_BYTES, "{}", got.text.len());
        assert!(got.text.len() > MAX_SELECTION_BYTES - 4);
        assert!(got.truncated);
        assert_eq!(got.chars, got.text.chars().count());
        let (short, cut) = cap("short");
        assert_eq!((short.as_str(), cut), ("short", false));
    }

    #[test]
    fn a_hide_never_waits_for_a_read_and_a_read_that_outlives_its_opening_is_not_kept() {
        // The review's case: a busy app holds the read; the hide must go through at once, and
        // what the read brings back afterwards belongs to an opening that is over.
        let cache = std::sync::Arc::new(SelectionCache::default());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let reader = {
            let cache = cache.clone();
            std::thread::spawn(move || {
                cache.get_or_read(|| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Some(AskSelection { text: "late".into(), chars: 4, truncated: false, app_name: None, bundle_id: None })
                })
            })
        };
        started_rx.recv().unwrap();
        cache.forget(); // returns while the read is still blocked: it took no lock the read holds
        release_tx.send(()).unwrap();
        assert_eq!(reader.join().unwrap().map(|s| s.text).as_deref(), Some("late"), "its caller still gets it");
        assert_eq!(cache.cached(), None, "but the opening it was read for is over, so it is not kept");
    }

    /// The bug hunt's #15: a caller waiting on this opening's read woke, after a hide, into the
    /// next opening — and ran a read of its own there, with the panel hidden, which `cached()` then
    /// handed to a verb. Waiting for an opening that ends is waiting for nothing.
    #[test]
    fn a_caller_waiting_on_a_read_when_the_panel_hides_never_reads_for_the_next_opening() {
        let cache = std::sync::Arc::new(SelectionCache::default());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let first = {
            let cache = cache.clone();
            std::thread::spawn(move || {
                cache.refresh(|| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Some(AskSelection { text: "A".into(), chars: 1, truncated: false, app_name: None, bundle_id: None })
                })
            })
        };
        started_rx.recv().unwrap();
        let second_read = std::sync::Arc::new(AtomicUsize::new(0));
        let second = {
            let (cache, reads) = (cache.clone(), second_read.clone());
            std::thread::spawn(move || {
                cache.get_or_read(|| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Some(AskSelection { text: "B".into(), chars: 1, truncated: false, app_name: None, bundle_id: None })
                })
            })
        };
        // A bounded wait for the second caller to be waiting on the first's read.
        // A deadline, not a count of yields: under the whole suite's load (the container release gate,
        // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
        let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < give_up_at {
            if cache.waiting() == 1 {
                break;
            }
            std::thread::yield_now();
        }
        assert_eq!(cache.waiting(), 1, "the second caller is waiting");
        cache.forget();
        assert_eq!(second.join().unwrap(), None, "its opening is over: nothing for it");
        release_tx.send(()).unwrap();
        assert!(first.join().unwrap().is_some());
        assert_eq!(second_read.load(Ordering::SeqCst), 0, "it never read with the panel hidden");
        assert_eq!(cache.cached(), None, "and nothing is kept for an opening nobody made");
    }

    #[test]
    fn with_the_selection_switch_off_or_capture_paused_nothing_is_read() {
        for (key, value, refusal) in [
            (READ_SELECTION_KEY, json!(false), Refusal::SwitchedOff),
            (crate::tray::KEY_CAPTURE_PAUSED, json!(true), Refusal::CapturePaused),
        ] {
            let (_dir, settings) = settings(&[(key, value)]);
            let focused = Focused::text("com.apple.Safari", "the selected words");
            assert_eq!(read(&focused, &settings, OURS), Err(refusal), "{key}");
            assert_eq!(focused.reads(), 0, "{key}: decided before the read");
        }
        // Its control: on by default, and capture running, it is read.
        let (_dir, settings) = settings(&[]);
        assert!(read(&Focused::text("com.apple.Safari", "the selected words"), &settings, OURS).is_ok());
    }

    #[test]
    fn two_surfaces_asking_in_one_opening_read_once() {
        let cache = std::sync::Arc::new(SelectionCache::default());
        let reads = std::sync::Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let first = {
            let (cache, reads) = (cache.clone(), reads.clone());
            std::thread::spawn(move || {
                cache.get_or_read(|| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Some(AskSelection { text: "x".into(), chars: 1, truncated: false, app_name: None, bundle_id: None })
                })
            })
        };
        started_rx.recv().unwrap();
        let second = {
            let (cache, reads) = (cache.clone(), reads.clone());
            std::thread::spawn(move || {
                cache.get_or_read(|| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    None
                })
            })
        };
        release_tx.send(()).unwrap();
        assert!(first.join().unwrap().is_some());
        assert!(second.join().unwrap().is_some(), "the second waited for the first's answer");
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_selection_is_read_once_per_opening_and_gone_on_hide() {
        let cache = SelectionCache::default();
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            Some(AskSelection { text: "x".into(), chars: 1, truncated: false, app_name: None, bundle_id: None })
        };
        assert!(cache.get_or_read(read).is_some());
        assert!(cache.get_or_read(read).is_some());
        assert_eq!(reads.load(Ordering::SeqCst), 1, "once per opening");
        assert!(cache.cached().is_some());
        cache.forget();
        assert_eq!(cache.cached(), None, "dropped on hide");
        cache.get_or_read(read);
        assert_eq!(reads.load(Ordering::SeqCst), 2, "the next opening reads again");
        // A new opening without a hide in between — the panel brought back from behind another
        // app — reads again, once.
        cache.refresh(read);
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        cache.get_or_read(read);
        assert_eq!(reads.load(Ordering::SeqCst), 3, "and that read is the opening's");
        // Nothing to offer is remembered as nothing, not read again.
        cache.forget();
        let none = || {
            reads.fetch_add(1, Ordering::SeqCst);
            None
        };
        assert_eq!(cache.get_or_read(none), None);
        assert_eq!(cache.get_or_read(none), None);
        assert_eq!(reads.load(Ordering::SeqCst), 4);
    }
}
