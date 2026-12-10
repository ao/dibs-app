//! What a re-copy does to the app a clip says it came from.
//!
//! A clip's source was written once, by the first copy, and never again: copy a sentence in
//! Safari, copy it again in Notes, and its row still said Safari. Spec §7.1 step 5 — "bump
//! `copyCount` and `lastCopiedAt`, reorder, do not insert" — is silent on the source, and
//! `bump_copy` followed it to the letter. So the row's app is now the app it was last copied
//! in, which is what a user reading "from Notes" under a clip they just copied in Notes expects.
//!
//! **Except where it would publish what the user kept here.** A Deduped capture is told to sync
//! like an insert, and sync refuses a clip by its *stored* source: a password manager's
//! (`capture::secrecy`) and an app in `sync.excludeApps` alike, the one rule
//! `sync::local::source_kept_here` holds. A rule that always took the new app would let one
//! re-copy in Notes publish a password a 0.4-era history recorded from 1Password, or a clip first
//! copied from an app the user keeps out of sync — the two things sync promises not to send. So a
//! clip from an app kept here keeps that app when it is copied again in one that is not, and stays
//! on this Mac.
//!
//! **And a password manager's clip keeps its app unless the new one is a password manager too**
//! (review CR-1). The two halves of "kept here" are not one rule: the password managers are a
//! table that Ask reads as well (`secrecy::clip_is_uncertain`) and the user cannot edit, while
//! `sync.excludeApps` is a list only sync and the note verbs read, which the user can. A 1Password
//! clip copied again in Terminal, kept out of sync, would otherwise have named Terminal: Ask would
//! read the password at once, and sync publish it once Terminal left the list. So Ask and the
//! note verbs, which read the same stored source, keep refusing such a clip with it.
//!
//! The opposite direction is safe and is taken: a re-copy *from* such an app names it, and from
//! then on sync refuses the clip's copies — its copies only: a pin, a rename, a hide or a delete
//! of it is still told to the other Macs, which already have it (`sync::local::admit` admits those
//! for any clip the Nest has heard of).
//!
//! The source is a per-Mac fact and is not synced (the design's merge table, "Source app — Not
//! merged"), so this decides this Mac's row and nothing else.

use crate::contracts::ClipSource;
use crate::sync::local::{source_kept_here, Policy};

/// What a re-copy does to a clip's source: `Some` is the source to store, `None` keeps the one
/// stored.
///
/// - the copy names no app, or an app without a bundle identifier → `None`. Rare on macOS: the
///   capture names the frontmost app (`NSWorkspace.frontmostApplication`), which is known for
///   nearly every copy — a background process's copy and one that arrived by Universal Clipboard
///   included, so those are named after whichever app was in front, and a re-copy of a clip by
///   either renames its row to that app. What names none is a copy made with no app in front;
/// - the same bundle id, ignoring ASCII case, and the same name or none → `None` (macOS can
///   report an app without its name, which is no reason to forget it); the same id under a new
///   name → `Some`, because the app renamed itself and the row should say what it is now;
/// - the stored app is a password manager (`capture::secrecy::password_manager`) and the new
///   one is not → `None`, even for an app in `sync.excludeApps`: only the table keeps the clip from
///   Ask, and only the list can be emptied (the module's second reason);
/// - the stored app keeps its clips on this Mac and the new one does not — a password manager,
///   or an app in `sync.excludeApps` (`sync::local::source_kept_here`, asked of `sync`) → `None`:
///   the clip stays here (the module's reason);
/// - otherwise → `Some(copied)`.
///
/// `sync` is the sync gate's policy; only its `exclude_apps` is read.
pub fn recopied_source(stored: &ClipSource, copied: &ClipSource, sync: &Policy) -> Option<ClipSource> {
    let new_id = copied.bundle_id.as_deref()?;
    let old_id = stored.bundle_id.as_deref();
    let same_name = copied.app_name.is_none() || stored.app_name == copied.app_name;
    if old_id.is_some_and(|old| old.eq_ignore_ascii_case(new_id)) && same_name {
        return None;
    }
    let manager = |id: &str| crate::capture::secrecy::password_manager(id).is_some();
    if old_id.is_some_and(manager) && !manager(new_id) {
        return None;
    }
    let kept_here = |id: &str| source_kept_here(sync, id);
    if old_id.is_some_and(kept_here) && !kept_here(new_id) {
        return None;
    }
    Some(copied.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(bundle_id: &str, name: &str) -> ClipSource {
        ClipSource { bundle_id: Some(bundle_id.into()), app_name: Some(name.into()) }
    }

    const NOWHERE: ClipSource = ClipSource { bundle_id: None, app_name: None };

    /// The sync gate's policy with these apps in `sync.excludeApps`.
    fn kept(ids: &[&str]) -> Policy {
        Policy { exclude_apps: ids.iter().map(|id| (*id).to_owned()).collect(), ..Default::default() }
    }

    #[test]
    fn a_recopy_from_another_app_takes_its_name() {
        // The defect: copied in Safari, copied again in Notes, and the row still said Safari.
        let notes = app("com.apple.Notes", "Notes");
        assert_eq!(recopied_source(&app("com.apple.Safari", "Safari"), &notes, &kept(&[])), Some(notes));
    }

    #[test]
    fn a_recopy_with_no_app_keeps_the_one_it_had() {
        // Review focus 4. A copy made with no app in front, or by one macOS reports without a
        // bundle identifier, names no app; "from nowhere" is not a correction of "from Safari".
        // (A background process's copy and a Universal Clipboard arrival do not land here on
        // macOS: the frontmost app is known for them, and they are named after it — review I2.)
        assert_eq!(recopied_source(&app("com.apple.Safari", "Safari"), &NOWHERE, &kept(&[])), None);
        let name_only = ClipSource { bundle_id: None, app_name: Some("helper".into()) };
        assert_eq!(recopied_source(&app("com.apple.Safari", "Safari"), &name_only, &kept(&[])), None);
    }

    #[test]
    fn the_same_app_again_changes_nothing() {
        // Nothing to write — and `bump_copy` stays the one-column update it was for the commonest
        // re-copy there is. Matched ignoring case, as every bundle-id list here is.
        let safari = app("com.apple.Safari", "Safari");
        assert_eq!(recopied_source(&safari, &safari, &kept(&[])), None);
        assert_eq!(recopied_source(&safari, &app("com.apple.safari", "Safari"), &kept(&[])), None);
    }

    #[test]
    fn the_same_app_reported_without_its_name_keeps_the_name() {
        // Review M5. macOS can report the frontmost app with no `localizedName`; the bundle id says
        // it is the app the row already names, so the row keeps "Safari" rather than losing it.
        // The other way round is a name learnt, and is taken.
        let safari = app("com.apple.Safari", "Safari");
        let nameless = ClipSource { bundle_id: Some("com.apple.Safari".into()), app_name: None };
        assert_eq!(recopied_source(&safari, &nameless, &kept(&[])), None);
        assert_eq!(recopied_source(&nameless, &safari, &kept(&[])), Some(safari));
    }

    #[test]
    fn an_app_that_renamed_itself_is_named_as_it_is_now() {
        // An update renamed the app: the bundle id stayed and the name did not, as this app's own
        // rename did.
        let now = app("com.example.writer", "Writer Pro");
        assert_eq!(recopied_source(&app("com.example.writer", "Writer"), &now, &kept(&[])), Some(now));
    }

    #[test]
    fn a_clip_from_an_app_kept_out_of_sync_keeps_that_app() {
        // The publish path in the module doc: re-copied from Safari, a vault clip that took
        // Safari's name would be admitted by sync on its next round.
        let vault = app("com.work.vault", "Vault");
        let list = kept(&["com.work.vault"]);
        assert_eq!(recopied_source(&vault, &app("com.apple.Safari", "Safari"), &list), None);
    }

    #[test]
    fn a_password_managers_clip_keeps_that_app() {
        // Review C1. Sync keeps a password manager's clip here by its stored source as surely as
        // an excluded app's (`sync::local::source_kept_here`), with nothing in `sync.excludeApps`:
        // a re-copy in Notes that took Notes' name would publish it.
        let notes = app("com.apple.Notes", "Notes");
        for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
            let stored = app(manager.bundle_id, manager.name);
            assert_eq!(recopied_source(&stored, &notes, &kept(&[])), None, "{}", manager.name);
        }
    }

    #[test]
    fn a_password_managers_clip_recopied_in_an_app_kept_out_of_sync_keeps_the_password_manager() {
        // Review CR-1. Both halves of "kept here" keep a clip off the Nest, but they are not one
        // rule: the password managers are a table Ask reads too (`secrecy::clip_is_uncertain`) and
        // the user cannot edit, and `sync.excludeApps` is a list only sync and the note verbs read,
        // which the user can. Moved to Terminal, a 1Password clip was Ask's to read at once, and
        // sync's to publish once Terminal left the list.
        let terminal = app("com.apple.Terminal", "Terminal");
        let list = kept(&["com.apple.Terminal"]);
        for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
            let stored = app(manager.bundle_id, manager.name);
            assert_eq!(recopied_source(&stored, &terminal, &list), None, "{}", manager.name);
        }
    }

    #[test]
    fn a_password_managers_clip_recopied_in_another_password_manager_names_it() {
        // Both are in the table, so every reader goes on refusing the clip, whichever it names.
        let bitwarden = app("com.bitwarden.desktop", "Bitwarden");
        let stored = app("com.1password.1password", "1Password");
        assert_eq!(recopied_source(&stored, &bitwarden, &kept(&[])), Some(bitwarden.clone()));
        assert_eq!(recopied_source(&stored, &bitwarden, &kept(&["com.1password.1password"])), Some(bitwarden));
    }

    #[test]
    fn a_clip_from_an_app_kept_out_of_sync_recopied_in_a_password_manager_names_it() {
        // The stronger keeping is taken: from now on Ask refuses the clip as well as sync. Only with
        // "Never capture from password managers" off: on, as it is by default, the gate refuses the
        // password manager's copy before the dedupe is reached, and the row keeps the app it had.
        let passwords = app("com.apple.Passwords", "Passwords");
        let list = kept(&["com.apple.Terminal"]);
        assert_eq!(recopied_source(&app("com.apple.Terminal", "Terminal"), &passwords, &list), Some(passwords));
    }

    #[test]
    fn a_recopy_from_a_password_manager_names_it() {
        // The safe direction, as for an excluded app: the row says the password manager, and from
        // now on sync, Ask and the note verbs refuse the clip by it. Only with "Never capture from
        // password managers" off (review MN-4): on, as it is by default, the gate refuses that copy
        // before the dedupe is reached, and the row keeps the app it had.
        let passwords = app("com.apple.Passwords", "Passwords");
        assert_eq!(recopied_source(&app("com.apple.Safari", "Safari"), &passwords, &kept(&[])), Some(passwords));
    }

    #[test]
    fn a_recopy_from_an_app_kept_out_of_sync_names_it() {
        // The safe direction: the row says the vault, and from now on sync refuses the clip.
        let vault = app("com.work.vault", "Vault");
        let list = kept(&["com.work.vault"]);
        assert_eq!(recopied_source(&app("com.apple.Safari", "Safari"), &vault, &list), Some(vault));
    }

    #[test]
    fn a_clip_moving_between_two_apps_kept_out_of_sync_names_the_newer() {
        // Both are in `sync.excludeApps` and neither is a password manager, so sync goes on
        // refusing the clip whichever it names, and Ask never refused it. (A password manager's
        // clip does not move to an excluded app: review CR-1, above.)
        let other = app("com.work.notes", "Work Notes");
        let list = kept(&["com.work.vault", "com.work.notes"]);
        assert_eq!(recopied_source(&app("com.work.vault", "Vault"), &other, &list), Some(other));
    }

    #[test]
    fn the_list_is_matched_as_capture_matches_it() {
        // Hand-typed: a case typo or a blank line must not let the clip out. A blank entry
        // matches nothing — not even a clip with no app.
        let vault = app("com.work.vault", "Vault");
        let safari = app("com.apple.Safari", "Safari");
        assert_eq!(recopied_source(&vault, &safari, &kept(&["  COM.Work.Vault "])), None);
        assert_eq!(recopied_source(&vault, &safari, &kept(&["", "   "])), Some(safari));
    }
}
