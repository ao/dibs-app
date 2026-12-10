//! Which copies Dibs cannot judge to be anything but a secret — the password managers, by
//! bundle identifier.
//!
//! The concealed-type rule (`capture::filter`'s step 2) is the first line, and it reaches only an
//! app that marks what it copies. Apple's own Passwords app does not: FB16674754 (open since macOS
//! 15.2) reports that "the only thing on the pasteboard is a public.utf8-plain-text item", so
//! until 0.5.0 a password copied from it was recorded, and synced. The owner's decision of
//! 2026-11-03 (spec 0.5.0 §6 item 2) is that a copy from a password manager is refused **by
//! default**, marked or not.
//!
//! **A rule over a code table, not a default for `clipboard.ignoredApps`.** That list cannot carry
//! it, three ways:
//!
//! - `clipboard.ignoredAppsInverted` turns the list into an allowlist (`filter.rs`'s step 3), so a
//!   user who flipped that switch alone would capture *only* from the password managers;
//! - settings store only overrides (`settings/store.rs`), so anyone who ever edited the list keeps
//!   their own value and never gets a new default;
//! - the list syncs as one pair (`sync::local::DEFAULT_SYNCED_SETTINGS`), so a 0.4.1 Mac's edited
//!   list replaces this Mac's, defaults and all.
//!
//! A table here has none of those problems. Its switch, [`KEY_IGNORE_PASSWORD_MANAGERS`], syncs only
//! when chosen, like `clipboard.concealedTypeExceptions`: another Mac must not weaken what this one
//! refuses.

/// One password manager, and where its bundle identifier was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordManager {
    /// The bundle identifier, as the platform reports the frontmost app.
    pub bundle_id: &'static str,
    /// The name the user knows it by — what Settings › Privacy lists.
    pub name: &'static str,
    /// Where `bundle_id` was read. A row whose id nobody read at source is a guess, and a guess here
    /// is a password manager the rule silently misses.
    pub source: &'static str,
}

/// Every password manager the rule refuses. Add a row only with a bundle identifier read at source,
/// and name that source in the row.
pub const PASSWORD_MANAGERS: &[PasswordManager] = &[
    PasswordManager {
        bundle_id: "com.apple.Passwords",
        name: "Passwords",
        source: "/System/Applications/Passwords.app's Info.plist, macOS 26.7.2 (read 2026-11-04)",
    },
    PasswordManager {
        bundle_id: "com.apple.keychainaccess",
        name: "Keychain Access",
        source: "/System/Library/CoreServices/Applications/Keychain Access.app's Info.plist, macOS 26.7.2 \
                 (read 2026-11-04)",
    },
    PasswordManager {
        bundle_id: "com.1password.1password",
        name: "1Password",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
    PasswordManager {
        bundle_id: "com.agilebits.onepassword7",
        name: "1Password 7",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
    PasswordManager {
        bundle_id: "com.bitwarden.desktop",
        name: "Bitwarden",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
    PasswordManager {
        bundle_id: "org.keepassxc.keepassxc",
        name: "KeePassXC",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
    PasswordManager {
        bundle_id: "com.lastpass.LastPass",
        name: "LastPass",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
    PasswordManager {
        bundle_id: "com.dashlane.Dashlane",
        name: "Dashlane",
        source: "tests/privacy.rs MUST_BE_DROPPED, \"the real bundle identifier\"",
    },
];

/// "Never capture from password managers" (`settings::schema`): on by default.
pub const KEY_IGNORE_PASSWORD_MANAGERS: &str = "clipboard.ignorePasswordManagers";

/// The password manager `bundle_id` names, matched as capture matches its lists (`capture::filter`'s
/// `list_contains`): trimmed, ASCII-case-insensitive. `None` for `""` and for anything not in
/// [`PASSWORD_MANAGERS`].
pub fn password_manager(bundle_id: &str) -> Option<&'static PasswordManager> {
    let bundle_id = bundle_id.trim();
    if bundle_id.is_empty() {
        return None;
    }
    PASSWORD_MANAGERS.iter().find(|m| m.bundle_id.eq_ignore_ascii_case(bundle_id))
}

/// The key in a clip's `meta` that says an app marked the copy concealed and an exception
/// (`clipboard.concealedTypeExceptions`) let it in anyway — a Firefox private window's copy. The
/// marker type itself is never stored (it is not an enabled flavour), so this is the only record.
/// Absent on every other row, and on every row captured before 0.5.0: no database format change.
pub const META_MARKED_CONCEALED: &str = "markedConcealed";

/// Why Dibs cannot judge a clip to be anything but a secret — so it is kept on this Mac only:
/// never synced, and never made a note, a sticky or a snippet, which sync would carry off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uncertain {
    /// Copied from a password manager, recorded because "Never capture from password managers" is
    /// off (or made from such a copy). `bundle_id` is the table's spelling.
    PasswordManager { bundle_id: String },
    /// An app marked the copy concealed, and an exception let it in.
    MarkedConcealed,
}

/// Whether a clip copied from `source_bundle_id`, marked or not, is one Dibs cannot judge. A
/// password manager wins over a mark: it names the app the copy came from.
///
/// **"No source app" is deliberately not uncertain.** On macOS the frontmost app is known for every
/// real copy, so the rule would add nothing at capture; what it would catch is a clip written with
/// no source — an import from another clipboard manager — which would then never sync, with no
/// reason the user could see.
pub fn uncertain(source_bundle_id: Option<&str>, marked_concealed: bool) -> Option<Uncertain> {
    if let Some(manager) = source_bundle_id.and_then(password_manager) {
        return Some(Uncertain::PasswordManager { bundle_id: manager.bundle_id.to_owned() });
    }
    marked_concealed.then_some(Uncertain::MarkedConcealed)
}

/// Whether `meta` carries [`META_MARKED_CONCEALED`] as `true`.
pub fn marked_concealed(meta: &serde_json::Value) -> bool {
    meta.get(META_MARKED_CONCEALED).and_then(serde_json::Value::as_bool) == Some(true)
}

/// Whether stored secrecy/provenance fields mean Ask may never read a clip.
///
/// Kept separate from [`clip_is_uncertain`] so command paths that need only this
/// decision can project these flags from SQLite without constructing a full clip
/// or loading its flavor metadata.
pub(crate) fn fields_are_uncertain<'a>(
    source_bundle_id: Option<&str>,
    marked_concealed: bool,
    derived_uncertain: bool,
    derived_apps: impl IntoIterator<Item = &'a str>,
) -> bool {
    uncertain(source_bundle_id, marked_concealed).is_some()
        || derived_uncertain
        || derived_apps.into_iter().any(|app| password_manager(app).is_some())
}

/// Whether Ask may never read `clip` (review I4): copied from a password manager, marked concealed
/// by its app, or made from a clip that is either (`derivedFromApps`, `derivedFromUncertain`).
pub fn clip_is_uncertain(clip: &crate::contracts::Clip) -> bool {
    fields_are_uncertain(
        clip.source.bundle_id.as_deref(),
        marked_concealed(&clip.meta),
        clip.meta.get(crate::sync::derived::META_DERIVED_UNCERTAIN) == Some(&serde_json::Value::Bool(true)),
        clip.meta
            .get(crate::sync::derived::META_DERIVED_APPS)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str),
    )
}

/// Whether a type list carries a concealed marker — compared as the gate's step 2 compares it. Once
/// the gate has cleared such a list, an exception let it in: the copy is [`Uncertain::MarkedConcealed`].
pub fn carries_concealed_marker(types: &[String]) -> bool {
    types.iter().any(|t| crate::platform::CONCEALED_UTIS.iter().any(|c| c.eq_ignore_ascii_case(t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_password_manager_is_matched_whatever_its_case_and_spacing() {
        // The platform reports the bundle id as the app declares it, and a user who types one types
        // it as they like. A rule that matched only the exact spelling would let `com.apple.passwords`
        // through — the case this whole module exists for.
        let found = password_manager(" COM.APPLE.PASSWORDS ").expect("Passwords, in another case and spaced");
        assert_eq!(found.name, "Passwords");
        assert!(password_manager("com.apple.Passwordsx").is_none(), "a prefix is not a match");
        assert!(password_manager("").is_none());
        assert!(password_manager("   ").is_none());
    }

    /// Ask's reads ask this of a stored clip (0.5.0, review I4): from a password manager, marked
    /// concealed by its app, or made from a password manager's clip. An ordinary clip, and one
    /// with no source app at all, is not.
    #[test]
    fn a_stored_clip_is_uncertain_by_its_app_its_mark_or_what_it_was_made_from() {
        let clip = |bundle: Option<&str>, meta: serde_json::Value| crate::contracts::Clip {
            id: "c".into(),
            kind: crate::contracts::ClipKind::Text,
            hash: "h".into(),
            preview_text: String::new(),
            flavors: Vec::new(),
            source: crate::contracts::ClipSource { bundle_id: bundle.map(str::to_owned), app_name: None },
            first_copied_at: String::new(),
            last_copied_at: String::new(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta,
        };
        assert!(clip_is_uncertain(&clip(Some(" com.apple.passwords"), serde_json::json!({}))));
        assert!(clip_is_uncertain(&clip(Some("org.mozilla.firefox"), serde_json::json!({ "markedConcealed": true }))));
        assert!(clip_is_uncertain(&clip(None, serde_json::json!({ "derivedFromApps": ["com.bitwarden.desktop"] }))));
        assert!(clip_is_uncertain(&clip(None, serde_json::json!({ "derivedFromUncertain": true }))), "made from a marked clip");
        assert!(!clip_is_uncertain(&clip(Some("org.mozilla.firefox"), serde_json::json!({}))), "the control");
        assert!(!clip_is_uncertain(&clip(None, serde_json::json!({}))), "no source app is not uncertain");
    }

    #[test]
    fn the_table_names_apples_two_and_every_manager_the_privacy_suite_names() {
        // Apple's two are the ones every Mac has; the rest are the managers `tests/privacy.rs`'s
        // MUST_BE_DROPPED names by their real bundle identifiers. A row lost in an edit is a manager
        // whose copies are recorded again, and nothing else would say so.
        for id in [
            "com.apple.Passwords",
            "com.apple.keychainaccess",
            "com.1password.1password",
            "com.agilebits.onepassword7",
            "com.bitwarden.desktop",
            "org.keepassxc.keepassxc",
            "com.lastpass.LastPass",
            "com.dashlane.Dashlane",
        ] {
            assert_eq!(password_manager(id).map(|m| m.bundle_id), Some(id), "{id} is not in the table");
        }
        for (i, row) in PASSWORD_MANAGERS.iter().enumerate() {
            assert!(!row.name.trim().is_empty(), "{}: no name", row.bundle_id);
            assert!(!row.source.trim().is_empty(), "{}: no source", row.bundle_id);
            assert!(
                !PASSWORD_MANAGERS[..i].iter().any(|other| other.bundle_id.eq_ignore_ascii_case(row.bundle_id)),
                "{} appears twice",
                row.bundle_id
            );
        }
    }
}
