//! The privacy gate — spec §7.1 steps 2–4, and the reason this stream exists.
//!
//! [`should_capture`] answers "may this clipboard change be recorded at all?"
//! from the **type list and the frontmost application only**. It never receives
//! clip data, and that is a deliberate property of its signature rather than a
//! convention: there is no parameter through which a password could arrive, so
//! no future edit can accidentally make the gate depend on content it should
//! have refused to read.
//!
//! The ordering below (concealed → password managers → app lists → enabled types)
//! is the spec's, and it is a security property, not a style preference. Getting it wrong is
//! precisely how a clipboard manager ends up with a password vault in its
//! database.
//!
//! [`passes_content_filters`] is the one filter that *must* see text, because
//! `clipboard.ignoredRegexps` matches against it. It therefore runs at step 7,
//! after the bytes have already been read — which is safe only because
//! everything at steps 2–4 has already agreed that reading them was allowed.

use crate::capture::secrecy::{password_manager, KEY_IGNORE_PASSWORD_MANAGERS};
use crate::platform::{AppInfo, CONCEALED_UTIS};
use crate::settings::Settings;
use std::fmt;

/// Settings keys this module reads. Named constants rather than inline literals
/// so a typo is a compile error in one place instead of a silently-disabled
/// privacy rule — a misspelled key makes `Settings::get` return `None`, and a
/// `None` denylist denies nothing.
/// Bundle ids allowed to bypass the concealed-type rule (spec §15.5.5). The one
/// setting in the product that can turn the privacy guarantee off, which is why
/// its default is asserted by a test.
pub const KEY_CONCEALED_EXCEPTIONS: &str = "clipboard.concealedTypeExceptions";
/// The one marker the app exception can bypass. Transient, generated, vendor and platform
/// sensitivity markers describe the item itself and remain absolute whatever app is frontmost.
const EXCEPTABLE_CONCEALED_UTI: &str = "org.nspasteboard.ConcealedType";
/// Bundle ids never captured from — or, with [`KEY_IGNORED_APPS_INVERTED`], the
/// only ones ever captured from.
pub const KEY_IGNORED_APPS: &str = "clipboard.ignoredApps";
/// Flips [`KEY_IGNORED_APPS`] from a denylist to an allowlist, which is Maccy's
/// "ignore all apps except listed" mode.
pub const KEY_IGNORED_APPS_INVERTED: &str = "clipboard.ignoredAppsInverted";

/// The ignored apps and whether they are an allowlist, read TOGETHER (`Settings::get_many`): a
/// list read before a change and its switch read after it is a list with the other polarity —
/// exactly the apps the user meant never to record. Capture's step 3 and the selection read
/// (`ai::selection::app_refused`) both read the pair here.
pub fn ignored_apps(settings: &Settings) -> (Vec<String>, bool) {
    let [apps, inverted]: [Option<serde_json::Value>; 2] = settings
        .get_many(&[KEY_IGNORED_APPS, KEY_IGNORED_APPS_INVERTED])
        .try_into()
        .unwrap_or([None, None]);
    let apps = apps
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()))
        .unwrap_or_default();
    (apps, inverted.and_then(|v| v.as_bool()).unwrap_or(false))
}
/// Patterns whose matching text is never stored. Applied at step 7, because
/// matching requires the text.
pub const KEY_IGNORED_REGEXPS: &str = "clipboard.ignoredRegexps";
/// The flavors the user wants captured. Anything else on the pasteboard is never
/// read, not merely discarded after reading.
pub const KEY_ENABLED_TYPES: &str = "clipboard.enabledPasteboardTypes";

/// Why a clipboard change was not recorded.
///
/// Carried as data rather than collapsed into a bool so the log line names the
/// rule that fired. "Dibs ignored my copy" is otherwise unanswerable without
/// a debugger, and users do report it (they have a denylist entry they forgot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectReason {
    /// A password manager (or Firefox's private browsing) marked the content
    /// as not-for-recording. Spec §7.1 step 2.
    ConcealedType { uti: String },
    /// The source app is on `clipboard.ignoredApps`.
    AppDenied { bundle_id: String },
    /// `clipboard.ignoredAppsInverted` is on and the source app is not listed.
    /// `bundle_id` is `None` when the platform could not report the app at all,
    /// which in allowlist mode is itself a rejection: an unidentifiable app
    /// cannot be on an allowlist.
    AppNotAllowed { bundle_id: Option<String> },
    /// Nothing on the pasteboard is in `clipboard.enabledPasteboardTypes`.
    /// Ordinary, not exceptional — most apps put private, app-specific UTIs on
    /// the pasteboard alongside the public ones.
    NoEnabledType,
    /// The text matched a `clipboard.ignoredRegexps` pattern (step 7).
    ContentPattern { pattern: String },
    /// The text is a Dibs sync recovery code (step 7): the key to the user's synced history,
    /// never kept in it (`sync::keys::is_recovery_code_text`).
    RecoveryCode,
    /// The source app is a password manager (`capture::secrecy::PASSWORD_MANAGERS`) and
    /// `clipboard.ignorePasswordManagers` is on (step 3a). Marked or not: Apple's Passwords app
    /// puts no marker on what it copies (FB16674754).
    PasswordManager { bundle_id: String },
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The UTI is safe to log; the content it described is not, and is
            // never read in the first place.
            RejectReason::ConcealedType { uti } => write!(f, "concealed pasteboard type {uti}"),
            RejectReason::AppDenied { bundle_id } => {
                write!(f, "{bundle_id} is on the ignored-apps list")
            }
            RejectReason::AppNotAllowed { bundle_id } => match bundle_id {
                Some(b) => write!(f, "{b} is not on the allowlist"),
                None => write!(f, "the frontmost app could not be identified"),
            },
            RejectReason::NoEnabledType => {
                write!(f, "no enabled pasteboard type present")
            }
            // The pattern is the user's own setting. The text it matched is
            // deliberately absent: it is exactly the thing they asked never to
            // be recorded.
            RejectReason::ContentPattern { pattern } => {
                write!(f, "text matched ignored pattern /{pattern}/")
            }
            // Never the code itself.
            RejectReason::RecoveryCode => f.write_str("the text is a sync recovery code"),
            RejectReason::PasswordManager { bundle_id } => write!(f, "{bundle_id} is a password manager"),
        }
    }
}

/// The gate's verdict.
///
/// `Capture` carries the UTIs the pipeline is permitted to read — so the
/// permission and the read list are the same value, and there is no way to read
/// a flavor the gate did not clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureDecision {
    /// Read these, in this order (the pasteboard's own ordering, filtered).
    Capture { utis: Vec<String> },
    Reject(RejectReason),
}

impl CaptureDecision {
    pub fn is_rejected(&self) -> bool {
        matches!(self, CaptureDecision::Reject(_))
    }

    /// The cleared UTIs, or empty for a rejection — so a caller that forgets to
    /// check `is_rejected` reads nothing rather than everything.
    pub fn utis(&self) -> &[String] {
        match self {
            CaptureDecision::Capture { utis } => utis,
            CaptureDecision::Reject(_) => &[],
        }
    }

    pub fn reason(&self) -> Option<&RejectReason> {
        match self {
            CaptureDecision::Reject(r) => Some(r),
            CaptureDecision::Capture { .. } => None,
        }
    }
}

/// The step-7 verdict. Separate from [`CaptureDecision`] because it answers a
/// different question at a different point in the pipeline, and conflating them
/// would let a caller satisfy the content check with a type-list check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentDecision {
    Accept,
    Reject(RejectReason),
}

impl ContentDecision {
    pub fn is_rejected(&self) -> bool {
        matches!(self, ContentDecision::Reject(_))
    }

    pub fn reason(&self) -> Option<&RejectReason> {
        match self {
            ContentDecision::Reject(r) => Some(r),
            ContentDecision::Accept => None,
        }
    }
}

/// Bundle identifiers are compared case-insensitively.
///
/// These lists are typed by hand in a settings field, and the failure modes are
/// asymmetric: a case typo that silently disables a *denylist* records a
/// password, while one that silently disables an *exception* merely means a
/// Firefox private-window copy is not recorded. Case-insensitive comparison
/// makes both lists match more readily, which is the safe direction for the one
/// that matters.
fn list_contains(list: &[String], bundle_id: &str) -> bool {
    list.iter().any(|entry| {
        let entry = entry.trim();
        !entry.is_empty() && entry.eq_ignore_ascii_case(bundle_id)
    })
}

/// Decide whether a clipboard change may be recorded — spec §7.1 steps 2–4.
///
/// Takes the type list and the source app; **never** clip data. Call this
/// before `Clipboard::read_at_most`, and read only [`CaptureDecision::utis`].
///
/// `frontmost_app` is `None` when the platform cannot report it (Wayland, or a
/// process with no bundle identifier). That is not an error, but it does mean
/// the app-scoped rules fail closed: an unidentifiable app cannot claim a
/// concealed-type exception, and cannot be on an allowlist.
pub fn should_capture(
    types: &[String],
    frontmost_app: Option<&AppInfo>,
    settings: &Settings,
) -> CaptureDecision {
    let bundle_id = frontmost_app.and_then(|a| a.bundle_id.as_deref());

    // ── Step 2: concealed types ──────────────────────────────────────────
    // First, and before anything that could read data. `CONCEALED_UTIS` covers
    // ConcealedType (what password managers set), plus TransientType and
    // AutoGeneratedType (set by tools that put things on the pasteboard as a
    // side effect and do not intend them kept), plus the legacy per-vendor
    // markers of managers and text expanders that predate the convention.
    // Compared case-insensitively. Pasteboard type strings are identifiers and
    // every implementation of the convention spells them exactly as documented —
    // but the cost of being lenient is nothing, and the cost of an app that
    // spelled one differently is a recorded password.
    if let Some(uti) = types.iter().find(|t| {
        CONCEALED_UTIS
            .iter()
            .any(|concealed| concealed.eq_ignore_ascii_case(t))
    }) {
        // Spec §15.5.5 / Maccy #1173: Firefox marks *everything* copied from a
        // private window with ConcealedType, which makes that one convention unusable for that
        // user. The exception applies only to that marker. AutoGeneratedType, TransientType and
        // vendor/platform sensitivity markers describe the item itself and are never excepted
        // merely because Firefox remains frontmost behind Dibs's non-activating panel.
        let exceptable = uti.eq_ignore_ascii_case(EXCEPTABLE_CONCEALED_UTI);
        let exceptions = settings
            .get_string_list(KEY_CONCEALED_EXCEPTIONS)
            .unwrap_or_default();
        let excepted = exceptable && bundle_id.is_some_and(|b| list_contains(&exceptions, b));

        if !excepted {
            return CaptureDecision::Reject(RejectReason::ConcealedType { uti: uti.clone() });
        }
    }

    // ── Step 3a: password managers ───────────────────────────────────────
    // After step 2, so a marked copy is still refused as concealed; BEFORE the user's lists, and
    // that order is the point: an allowlist (`clipboard.ignoredAppsInverted`) cannot invert this
    // rule, a user's own list cannot replace it, and a list synced from another Mac cannot
    // overwrite it — the three reasons it is not a default for `clipboard.ignoredApps`
    // (`capture::secrecy`). Apple's Passwords app marks nothing it copies (FB16674754), so without
    // this its passwords were recorded, and synced.
    if settings.get_bool(KEY_IGNORE_PASSWORD_MANAGERS).unwrap_or(true) {
        if let Some(manager) = bundle_id.and_then(password_manager) {
            return CaptureDecision::Reject(RejectReason::PasswordManager {
                bundle_id: manager.bundle_id.to_owned(),
            });
        }
    }

    // ── Step 3: source application ───────────────────────────────────────
    let (ignored, inverted) = ignored_apps(settings);
    let listed = bundle_id.is_some_and(|b| list_contains(&ignored, b));

    if inverted {
        // Maccy's "ignore all apps except listed" mode.
        if !listed {
            return CaptureDecision::Reject(RejectReason::AppNotAllowed {
                bundle_id: bundle_id.map(str::to_owned),
            });
        }
    } else if listed {
        return CaptureDecision::Reject(RejectReason::AppDenied {
            // `listed` is only true when `bundle_id` is `Some`.
            bundle_id: bundle_id.unwrap_or_default().to_owned(),
        });
    }

    // ── Step 4: enabled flavors ──────────────────────────────────────────
    // Intersect in *pasteboard* order rather than settings order: the order an
    // app declares its types in is its own richness ranking, and it is the
    // order a native paste target would see.
    let enabled = settings
        .get_string_list(KEY_ENABLED_TYPES)
        .unwrap_or_default();
    let utis: Vec<String> = types
        .iter()
        .filter(|t| enabled.iter().any(|e| e == *t))
        .cloned()
        .collect();

    if utis.is_empty() {
        return CaptureDecision::Reject(RejectReason::NoEnabledType);
    }

    CaptureDecision::Capture { utis }
}

/// The warning for an entry of `clipboard.ignoredRegexps` that does not compile, by its 1-based
/// position in the list the Settings pane shows.
///
/// It takes no pattern, so it cannot print one: a pattern written to keep one password out of
/// the history may be that password, and `regex::Error`'s `Display` reprints the pattern whole
/// into a log that is kept on disk for weeks (AGENTS.md §1.4).
pub(crate) fn unparseable_pattern_warning(position: usize) -> String {
    format!("ignoring clipboard.ignoredRegexps entry {position}: it is not a valid regular expression")
}

/// Apply `clipboard.ignoredRegexps` — spec §7.1 step 7.
///
/// Separate from [`should_capture`] because it is the one filter that cannot be
/// answered from the type list: it matches the text, so it necessarily runs
/// after the read. Keeping it in its own function is what lets the gate above
/// stay data-free.
///
/// An unparseable pattern is skipped with a warning rather than rejecting the
/// clip or aborting capture. Both alternatives are worse: a typo in one pattern
/// would otherwise either silently stop all capture, or silently stop all
/// *filtering* — and the user's other patterns are still valid.
pub fn passes_content_filters(text: &str, settings: &Settings) -> ContentDecision {
    // First, and whatever the settings say: Dibs's own recovery code is the key to the synced
    // history, and a history that kept it would publish it into the Nest it opens (sync-security #9).
    if crate::sync::keys::is_recovery_code_text(text) {
        return ContentDecision::Reject(RejectReason::RecoveryCode);
    }
    let patterns = settings
        .get_string_list(KEY_IGNORED_REGEXPS)
        .unwrap_or_default();

    for (index, pattern) in patterns.into_iter().enumerate() {
        if pattern.trim().is_empty() {
            continue;
        }
        // Compiled per call rather than cached: this runs once per *clipboard
        // change*, not per poll, so the cost is bounded by how fast a human can
        // copy, and a cache would have to be invalidated on every settings
        // change to stay correct.
        match regex::Regex::new(&pattern) {
            Ok(re) => {
                if re.is_match(text) {
                    return ContentDecision::Reject(RejectReason::ContentPattern { pattern });
                }
            }
            // By position, and without `regex::Error`: its Display reprints the whole pattern,
            // and a pattern written to keep one password out of the history may be that
            // password — which this line would then keep on disk in the log (AGENTS.md §1.4).
            Err(_) => {
                tracing::warn!("{}", unparseable_pattern_warning(index + 1));
            }
        }
    }

    ContentDecision::Accept
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A `Settings` on a throwaway directory. The `TempDir` is returned so the
    /// caller keeps it alive — dropping it deletes the settings file mid-test.
    fn settings(pairs: &[(&str, serde_json::Value)]) -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        for (key, value) in pairs {
            s.set(key, value.clone()).expect("test set a real key");
        }
        (dir, s)
    }

    fn utis(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn app(bundle_id: &str) -> AppInfo {
        AppInfo {
            bundle_id: Some(bundle_id.into()),
            name: Some(bundle_id.rsplit('.').next().unwrap_or(bundle_id).into()),
        }
    }

    const TEXT: &str = "public.utf8-plain-text";

    #[test]
    fn plain_text_from_an_unlisted_app_is_captured() {
        let (_d, s) = settings(&[]);

        let decision = should_capture(&utis(&[TEXT]), Some(&app("com.apple.Safari")), &s);

        assert_eq!(decision.utis(), [TEXT.to_string()]);
    }

    #[test]
    fn every_concealed_uti_is_rejected() {
        // The whole product's privacy promise, one assertion per UTI. Every one
        // matters: password managers set ConcealedType, but scripts and tools set
        // TransientType and AutoGeneratedType and equally do not want a record, and
        // the vendor markers are what managers older than the convention set.
        let (_d, s) = settings(&[]);

        for concealed in CONCEALED_UTIS {
            let decision = should_capture(
                &utis(&[TEXT, concealed]),
                Some(&app("com.example.vault")),
                &s,
            );

            assert_eq!(
                decision.reason(),
                Some(&RejectReason::ConcealedType {
                    uti: (*concealed).to_string()
                }),
                "{concealed} was not rejected"
            );
            assert!(decision.utis().is_empty(), "a rejection clears nothing to read");
        }
    }

    #[test]
    fn a_concealed_type_alone_with_no_readable_flavor_is_still_rejected_as_concealed() {
        // Order matters: this flavor set would also fail the enabled-types check
        // at step 4. If the reason comes back as NoEnabledType, the steps have
        // been reordered and the privacy rule is no longer first.
        let (_d, s) = settings(&[]);

        let decision = should_capture(
            &utis(&["org.nspasteboard.ConcealedType"]),
            Some(&app("com.example.vault")),
            &s,
        );

        assert!(matches!(
            decision.reason(),
            Some(RejectReason::ConcealedType { .. })
        ));
    }

    #[test]
    fn concealed_content_is_rejected_even_when_the_app_is_unknown() {
        // Fail closed: no bundle id means no exception can apply.
        let (_d, s) = settings(&[(
            KEY_CONCEALED_EXCEPTIONS,
            json!(["org.mozilla.firefox"]),
        )]);

        let decision = should_capture(&utis(&[TEXT, CONCEALED_UTIS[0]]), None, &s);

        assert!(decision.is_rejected());
    }

    #[test]
    fn a_listed_app_bypasses_the_concealed_rule() {
        // Spec §15.5.5 / Maccy #1173. Firefox marks every private-window copy
        // concealed, so without this the rule is all-or-nothing for that user.
        let (_d, s) = settings(&[(
            KEY_CONCEALED_EXCEPTIONS,
            json!(["org.mozilla.firefox"]),
        )]);

        let decision = should_capture(
            &utis(&[TEXT, CONCEALED_UTIS[0]]),
            Some(&app("org.mozilla.firefox")),
            &s,
        );

        assert_eq!(decision.utis(), [TEXT.to_string()]);
    }

    #[test]
    fn an_exception_for_one_app_does_not_cover_another() {
        let (_d, s) = settings(&[(
            KEY_CONCEALED_EXCEPTIONS,
            json!(["org.mozilla.firefox"]),
        )]);

        let decision = should_capture(
            &utis(&[TEXT, CONCEALED_UTIS[0]]),
            Some(&app("com.1password.1password")),
            &s,
        );

        assert!(decision.is_rejected());
    }

    #[test]
    fn the_concealed_exception_list_is_empty_by_default() {
        // The shipped default has to be "filter everything". A non-empty
        // default would ship a privacy hole to every user who never opens
        // settings.
        let (_d, s) = settings(&[]);

        assert_eq!(
            s.get_string_list(KEY_CONCEALED_EXCEPTIONS),
            Some(Vec::new())
        );
    }

    #[test]
    fn bundle_ids_are_matched_case_insensitively() {
        // Users type these by hand. A case typo that silently disables a
        // denylist is the failure mode worth designing against.
        let (_d, s) = settings(&[(KEY_IGNORED_APPS, json!(["com.Apple.Safari"]))]);

        let decision = should_capture(&utis(&[TEXT]), Some(&app("com.apple.safari")), &s);

        assert!(matches!(
            decision.reason(),
            Some(RejectReason::AppDenied { .. })
        ));
    }

    #[test]
    fn a_denylisted_app_is_rejected() {
        // An app only the user's list names. Until 0.5.0 this was 1Password 7; the password-manager
        // rule (step 3a) now refuses that before the list is read, so it no longer proves the list.
        let (_d, s) = settings(&[(KEY_IGNORED_APPS, json!(["com.work.vpn"]))]);

        let decision = should_capture(&utis(&[TEXT]), Some(&app("com.work.vpn")), &s);

        assert_eq!(
            decision.reason(),
            Some(&RejectReason::AppDenied {
                bundle_id: "com.work.vpn".into()
            })
        );
    }

    #[test]
    fn inverting_the_list_turns_it_into_an_allowlist() {
        // Maccy's "ignore all apps except listed" mode.
        let (_d, s) = settings(&[
            (KEY_IGNORED_APPS, json!(["com.apple.Safari"])),
            (KEY_IGNORED_APPS_INVERTED, json!(true)),
        ]);

        let allowed = should_capture(&utis(&[TEXT]), Some(&app("com.apple.Safari")), &s);
        let denied = should_capture(&utis(&[TEXT]), Some(&app("com.microsoft.VSCode")), &s);

        assert_eq!(allowed.utis(), [TEXT.to_string()]);
        assert_eq!(
            denied.reason(),
            Some(&RejectReason::AppNotAllowed {
                bundle_id: Some("com.microsoft.VSCode".into())
            })
        );
    }

    #[test]
    fn allowlist_mode_rejects_an_unidentifiable_app() {
        // An app with no bundle id cannot be on an allowlist, so allowlist mode
        // must reject it rather than treating "unknown" as "not listed, so fine".
        let (_d, s) = settings(&[
            (KEY_IGNORED_APPS, json!(["com.apple.Safari"])),
            (KEY_IGNORED_APPS_INVERTED, json!(true)),
        ]);

        let decision = should_capture(&utis(&[TEXT]), None, &s);

        assert_eq!(
            decision.reason(),
            Some(&RejectReason::AppNotAllowed { bundle_id: None })
        );
    }

    #[test]
    fn an_unidentifiable_app_is_still_captured_in_denylist_mode() {
        // Symmetric to the test above: in the default (denylist) mode, an
        // unknown app matches nothing, so there is nothing to reject. Dropping
        // these would silently lose every copy from a process without a bundle
        // id — plenty of CLI tools.
        let (_d, s) = settings(&[(KEY_IGNORED_APPS, json!(["com.apple.Safari"]))]);

        let decision = should_capture(&utis(&[TEXT]), None, &s);

        assert_eq!(decision.utis(), [TEXT.to_string()]);
    }

    const PASSWORDS: &str = "com.apple.Passwords";

    #[test]
    fn a_password_manager_is_refused_without_any_marker_by_default() {
        // FB16674754: a password copied from Apple's Passwords app arrives as plain text and nothing
        // else, so the concealed-type rule never sees it. Until 0.5.0 it was recorded — and synced.
        let (_d, s) = settings(&[]);

        let decision = should_capture(&utis(&[TEXT]), Some(&app(PASSWORDS)), &s);

        assert_eq!(
            decision.reason(),
            Some(&RejectReason::PasswordManager { bundle_id: PASSWORDS.into() })
        );
        assert!(decision.utis().is_empty(), "a refusal clears nothing to read");
    }

    #[test]
    fn the_password_manager_rule_holds_whatever_the_ignore_lists_say() {
        // The reason this is a rule and not a default for `clipboard.ignoredApps`: a user's own list
        // (or one synced from a 0.4.1 Mac) replaces a default, and the allowlist switch inverts it.
        // Each of these is refused as a password manager — never as "not on the allowlist", which
        // would mean the allowlist had decided, and a list with Passwords on it would let it in.
        let cases = [
            ("a list of the user's own", json!(["com.work.vpn"]), false),
            ("the allowlist switch on, with nothing listed", json!([]), true),
            ("the allowlist switch on, with Passwords listed", json!([PASSWORDS]), true),
        ];
        for (case, list, inverted) in cases {
            let (_d, s) = settings(&[(KEY_IGNORED_APPS, list), (KEY_IGNORED_APPS_INVERTED, json!(inverted))]);

            let decision = should_capture(&utis(&[TEXT]), Some(&app(PASSWORDS)), &s);

            assert_eq!(
                decision.reason(),
                Some(&RejectReason::PasswordManager { bundle_id: PASSWORDS.into() }),
                "{case}"
            );
        }
    }

    #[test]
    fn turning_the_switch_off_lets_a_password_managers_copy_through_the_gate() {
        // Off is the user's choice to keep the usernames and notes they copy from the window on
        // purpose. The copy is recorded — and sync's own rule still keeps it on this Mac
        // (`sync::local::admit`).
        let (_d, s) = settings(&[(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false))]);

        let decision = should_capture(&utis(&[TEXT]), Some(&app(PASSWORDS)), &s);

        assert_eq!(decision, CaptureDecision::Capture { utis: utis(&[TEXT]) });
    }

    #[test]
    fn a_marked_copy_from_a_password_manager_is_still_refused_as_concealed() {
        // Step 2 still runs first: the marker is the stronger statement, and a reordering that let
        // the app rule answer first would hide a regression in the marker rule behind this one.
        let (_d, s) = settings(&[]);

        let decision = should_capture(&utis(&[CONCEALED_UTIS[0], TEXT]), Some(&app("com.1password.1password")), &s);

        assert_eq!(
            decision.reason(),
            Some(&RejectReason::ConcealedType { uti: CONCEALED_UTIS[0].to_string() })
        );
    }

    #[test]
    fn only_enabled_pasteboard_types_are_cleared_for_reading() {
        let (_d, s) = settings(&[(KEY_ENABLED_TYPES, json!([TEXT, "public.png"]))]);

        let decision = should_capture(
            &utis(&["com.apple.pasteboard.promised-file-url", TEXT, "public.rtf"]),
            Some(&app("com.apple.Finder")),
            &s,
        );

        // rtf is not enabled here, and the private promised-file UTI never is.
        assert_eq!(decision.utis(), [TEXT.to_string()]);
    }

    #[test]
    fn cleared_types_keep_the_pasteboards_own_ordering() {
        // The order an app declares its types in is its richness ranking. The
        // pipeline picks a primary flavor from its own preference list, but the
        // gate must not silently reorder what it hands back.
        let (_d, s) = settings(&[(KEY_ENABLED_TYPES, json!([TEXT, "public.rtf", "public.html"]))]);

        let decision = should_capture(
            &utis(&["public.rtf", "public.html", TEXT]),
            Some(&app("com.apple.TextEdit")),
            &s,
        );

        assert_eq!(
            decision.utis(),
            ["public.rtf".to_string(), "public.html".into(), TEXT.into()]
        );
    }

    #[test]
    fn a_pasteboard_with_no_enabled_type_is_rejected() {
        let (_d, s) = settings(&[]);

        let decision = should_capture(
            &utis(&["com.adobe.pdf", "com.apple.private.something"]),
            Some(&app("com.adobe.Acrobat")),
            &s,
        );

        assert_eq!(decision.reason(), Some(&RejectReason::NoEnabledType));
    }

    #[test]
    fn an_empty_pasteboard_is_rejected_rather_than_captured_as_nothing() {
        let (_d, s) = settings(&[]);

        assert_eq!(
            should_capture(&[], Some(&app("com.apple.Finder")), &s).reason(),
            Some(&RejectReason::NoEnabledType)
        );
    }

    #[test]
    fn the_shipped_defaults_capture_the_flavors_spec_7_4_lists() {
        // First launch must behave like the user's existing Maccy install
        // (spec §7.4), so the shipped default list is asserted rather than
        // assumed.
        let (_d, s) = settings(&[]);

        for uti in [
            "public.utf8-plain-text",
            "public.html",
            "public.png",
            "public.heic",
            "public.rtf",
            "public.tiff",
            "public.file-url",
            "public.jpeg",
        ] {
            let decision = should_capture(&utis(&[uti]), Some(&app("com.apple.Notes")), &s);
            assert_eq!(decision.utis(), [uti.to_string()], "{uti} was not captured");
        }
    }

    #[test]
    fn content_filters_pass_when_no_patterns_are_configured() {
        let (_d, s) = settings(&[]);

        assert_eq!(
            passes_content_filters("a perfectly ordinary clipboard string", &s),
            ContentDecision::Accept
        );
    }

    #[test]
    fn a_matching_regexp_rejects_the_text() {
        let (_d, s) = settings(&[(KEY_IGNORED_REGEXPS, json!([r"^sk-[A-Za-z0-9]{4,}$"]))]);

        let decision = passes_content_filters("sk-abcd1234", &s);

        assert_eq!(
            decision.reason(),
            Some(&RejectReason::ContentPattern {
                pattern: r"^sk-[A-Za-z0-9]{4,}$".into()
            })
        );
    }

    /// sync-security #9: Dibs's own recovery code — copied from Settings, typed out and copied,
    /// with dashes or spaces — is never recorded, with no pattern set; a near miss (one character
    /// changed, so its checksum fails) and a sentence holding a code are ordinary text.
    #[test]
    fn a_sync_recovery_code_is_never_recorded() {
        let (_d, s) = settings(&[]);
        let code = crate::sync::crypto::NestKey::generate().expect("a key").expose_recovery_code().expose();
        for copied in [code.clone(), format!("  {}\n", code.to_lowercase()), code.replace('-', " ")] {
            assert_eq!(passes_content_filters(&copied, &s).reason(), Some(&RejectReason::RecoveryCode), "recorded: a code");
        }
        let last = code.chars().last().expect("a character");
        let near = format!("{}{}", &code[..code.len() - 1], if last == '0' { '1' } else { '0' });
        let near_is_code = crate::sync::crypto::RecoveryCode::parse(&near).is_ok();
        assert_eq!(passes_content_filters(&near, &s).is_rejected(), near_is_code, "a near miss");
        assert!(!passes_content_filters(&format!("my code is {code}"), &s).is_rejected());
        assert!(!RejectReason::RecoveryCode.to_string().contains(&code));
    }

    /// The FX-S2 re-check: a code written out with roomier separators — " - " between the groups,
    /// a group to a paragraph — is still the whole copy and still the code `RecoveryCode::parse`
    /// accepts, so it is never recorded either.
    #[test]
    fn a_sync_recovery_code_written_out_with_wider_separators_is_never_recorded() {
        let (_d, s) = settings(&[]);
        let code = crate::sync::crypto::NestKey::generate().expect("a key").expose_recovery_code().expose();
        for copied in [code.replace('-', " - "), code.replace('-', "\r\n\r\n"), format!("\n\n{}\n\n", code.replace('-', " -\t"))] {
            assert!(crate::sync::crypto::RecoveryCode::parse(&copied).is_ok(), "the premise: a join accepts it");
            assert_eq!(passes_content_filters(&copied, &s).reason(), Some(&RejectReason::RecoveryCode), "recorded: {copied:?}");
        }
    }

    #[test]
    fn a_non_matching_regexp_leaves_the_text_alone() {
        let (_d, s) = settings(&[(KEY_IGNORED_REGEXPS, json!([r"^sk-[A-Za-z0-9]{4,}$"]))]);

        assert!(!passes_content_filters("an ordinary sentence", &s).is_rejected());
    }

    #[test]
    fn an_unparseable_pattern_is_skipped_and_the_others_still_apply() {
        // A typo in one pattern must not disable filtering wholesale, and must
        // not reject everything either.
        let (_d, s) = settings(&[(
            KEY_IGNORED_REGEXPS,
            json!(["([unclosed", "secret"]),
        )]);

        assert!(passes_content_filters("a secret value", &s).is_rejected());
        assert!(!passes_content_filters("nothing to see", &s).is_rejected());
    }

    /// The text, on its own: the entry's position, and nothing that came from the entry.
    #[test]
    fn an_unparseable_patterns_warning_names_its_position_and_nothing_else() {
        assert_eq!(
            unparseable_pattern_warning(2),
            "ignoring clipboard.ignoredRegexps entry 2: it is not a valid regular expression"
        );
    }

    /// Someone who wants one password never recorded may type that password in as the
    /// pattern — and a password is just the kind of string that is not a valid regex, since
    /// `(` and `[` are common in them. The warning for an unparseable entry printed regex's
    /// error, which reprints the whole pattern, and since diagnostics.rs that warning is kept
    /// on disk for weeks in `~/Library/Logs/Dibs/dibs.log` (AGENTS.md §1.4). It names the
    /// entry by its position in the list instead.
    ///
    /// The one test that the line is emitted, and emitted as that text, captured through
    /// `diagnostics::test_logs` — before which this test was flaky in a full suite (that module
    /// says why: `an_unparseable_pattern_is_skipped_…` reaches the same warning on another
    /// thread).
    #[test]
    fn an_unparseable_pattern_is_named_by_position_and_never_quoted_in_the_log() {
        let (_d, s) = settings(&[(KEY_IGNORED_REGEXPS, json!(["secret", "(hunter2"]))]);

        let (_, text) = crate::diagnostics::test_logs::capture(tracing::Level::WARN, || {
            passes_content_filters("an ordinary sentence", &s)
        });

        assert!(text.contains(&unparseable_pattern_warning(2)), "{text:?}");
        assert!(!text.contains("hunter2"), "the pattern reached the log: {text:?}");
    }

    #[test]
    fn an_empty_pattern_entry_is_ignored_rather_than_matching_everything() {
        // An empty regex matches every string. A blank row left in the settings
        // list would otherwise silently stop all capture.
        let (_d, s) = settings(&[(KEY_IGNORED_REGEXPS, json!(["", "   "]))]);

        assert!(!passes_content_filters("anything at all", &s).is_rejected());
    }

    #[test]
    fn the_reject_reason_never_names_the_matched_text() {
        // The rejected text is exactly what the user asked never to be
        // recorded, so it must not reach a log line either.
        let reason = RejectReason::ContentPattern {
            pattern: "hunter".into(),
        };

        let rendered = reason.to_string();

        assert!(rendered.contains("hunter"), "the pattern is the user's own");
        assert!(!rendered.contains("hunter2"));
    }
}
