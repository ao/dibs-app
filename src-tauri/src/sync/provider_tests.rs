//! Sync through every provider, as the service runs it (stream FX-P2, and the findings of the
//! providers re-check, which are not published): the picker's choices on a fresh Mac, joining a
//! Mac that syncs through another provider, a Mac whose key it did not make, a folder that is away.
//! A child of `service`, so it reads the service's own state.

// What follows is test code only (the module is declared `#[cfg(test)]`); the attribute says so to
// the censuses that read sync's source (`tests/sync_scope.rs`), which stop at the first one.
#[cfg(test)]
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;
use crate::sync::backend::fake::MemorySyncSecrets;

struct NoDialog;
impl crate::platform::FolderDialog for NoDialog {
    fn ask(&self, _: &str) -> crate::platform::Result<Option<PathBuf>> {
        Ok(None)
    }
}

/// macOS's folder window, in which the user chooses this folder.
struct Chooses(PathBuf);
impl crate::platform::FolderDialog for Chooses {
    fn ask(&self, _: &str) -> crate::platform::Result<Option<PathBuf>> {
        Ok(Some(self.0.clone()))
    }
}

/// A Keychain that reads, and refuses every write (the re-check's probe).
struct RefusesStore(MemorySyncSecrets);
impl crate::sync::SyncSecrets for RefusesStore {
    fn load_key(&self) -> Result<Option<NestKey>, crate::sync::SyncError> {
        self.0.load_key()
    }
    fn store_key(&self, _: &NestKey) -> Result<crate::sync::KeyStorage, crate::sync::SyncError> {
        Err(crate::sync::SyncError::SecretStore("the Keychain refused the write (-25293)".into()))
    }
    fn delete_key(&self) -> Result<(), crate::sync::SyncError> {
        self.0.delete_key()
    }
}

/// A Mac in `home`, whose iCloud Drive is where macOS puts it, so the home folder — and with it
/// `~/Library/CloudStorage` — is the test's.
fn deps(home: &Path, secrets: Arc<MemorySyncSecrets>, hw: &str) -> (Deps, Arc<Store>) {
    let support = home.join(format!("support-{hw}"));
    std::fs::create_dir_all(&support).expect("support");
    let db_path = support.join("dibs.db");
    let store = Arc::new(Store::open(&db_path).expect("a store"));
    let icloud = home.join(ICLOUD_DRIVE_IN_HOME);
    std::fs::create_dir_all(&icloud).expect("an iCloud Drive");
    let deps = Deps {
        store: store.clone(),
        settings: Arc::new(Settings::load(&support)),
        secrets,
        host: Arc::new(crate::sync::backend::fake::FakeHostIdentity::new(hw)),
        icloud: Arc::new(PlainFolder),
        icloud_root: Some(icloud),
        db_path,
        blob_root: support.clone(),
        guards: FolderGuards { app_support_dir: Some(support.clone()), settings_dir: Some(support) },
        device_name: hw.to_owned(),
        app_version: "0.4.0".to_owned(),
        folder_dialog: Some(Arc::new(NoDialog)),
        clock: Arc::new(|| std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_793_318_400)),
        computer_name: None,
    };
    (deps, store)
}

/// Each provider's own folder, as its app makes it in `~/Library/CloudStorage`.
fn providers(home: &Path, names: &[&str]) -> PathBuf {
    let storage = home.join("Library/CloudStorage");
    for name in names {
        std::fs::create_dir_all(storage.join(name)).expect("a provider's folder");
    }
    storage
}

/// Every path under `home` but the Macs' own support folders: what a check or a choice made.
fn census(home: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with("support-") {
                continue;
            }
            out.push(path.clone());
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                walk(&path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(home, &mut out);
    out.sort();
    out
}

/// Finding #1 (HIGH): on a fresh Mac no provider holds a `Dibs Sync` yet, and the picker offers
/// `<provider>/Dibs Sync` for each. Every one passes its check and can be chosen — and neither
/// the checks nor the choice make anything: the folder is made when sync is set up there.
#[test]
fn on_a_fresh_mac_every_choice_passes_its_check_and_is_chosen_without_making_anything() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps, _store) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    providers(home.path(), &["Dropbox", "GoogleDrive-me@example.com/My Drive", "Box-Box"]);
    let a = SyncService::new(deps);
    a.start();
    let choices = a.folder_choices();
    assert_eq!(choices.len(), 4, "iCloud Drive, Box, Dropbox and Google Drive: {choices:?}");
    let before = census(home.path());
    for choice in &choices {
        let checked = a.check_folder(&choice.path).unwrap_or_else(|why| panic!("{} was refused: {why}", choice.path));
        assert!(checked.sentences[0].starts_with("Dibs will make a folder “Dibs Sync” in"), "{:?}", checked.sentences);
    }
    assert_eq!(census(home.path()), before, "checking made something in the folders");
    for choice in &choices {
        let view = a.set_folder(Some(&choice.path)).unwrap_or_else(|why| panic!("{} could not be chosen: {why}", choice.path));
        if choice.is_default {
            assert!(view.folder_is_i_cloud, "{view:?}");
        } else {
            assert_eq!(a.folder().0.as_deref(), Some(Path::new(&choice.path)), "{view:?}");
        }
    }
    assert_eq!(census(home.path()), before, "choosing a folder made something in it before sync was set up");
    // Set up there: the folder is made then, by the Mac that starts the synced copy.
    a.recovery_code().expect("sets sync up in the chosen folder");
    let chosen = a.folder().0.expect("a folder");
    assert!(chosen.is_dir(), "{chosen:?} was not made when sync was set up there");
}

/// Finding #1: a refusal says what is wrong in words, never "cannot be a Nest".
#[test]
fn a_folder_that_is_not_there_is_refused_in_words() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps, _store) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps);
    let gone = home.path().join("Gone/Elsewhere");
    let why = a.check_folder(&gone.to_string_lossy()).expect_err("a folder that is not there");
    assert!(!why.contains("Nest"), "{why}");
    assert!(why.contains("can't be the sync folder: that folder does not exist"), "{why}");
    let why = a.set_folder(Some(&gone.to_string_lossy())).expect_err("a folder that is not there");
    assert!(!why.contains("Nest"), "{why}");
}

/// The hunt's unverified gap, verified: on macOS 13 the Settings "Sync folder" field and Choose
/// folder… reach `checked_folder`, which had no macOS 14 check — sync then said it needs macOS 14
/// with a folder chosen for it, and before #1 a Dibs Sync was made there. Now each says why, and
/// makes nothing; the default (empty) is still accepted, so the field can be cleared.
#[test]
fn on_macos_13_choosing_a_folder_says_sync_needs_macos_14_and_makes_nothing() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps, _store) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps).with_os_major(13);
    let dropbox = home.path().join("Dropbox");
    std::fs::create_dir_all(&dropbox).expect("dirs");
    std::fs::write(dropbox.join("taxes.pdf"), b"the user's own").expect("a file");
    let before = census(home.path());
    let typed = serde_json::Value::String(dropbox.to_string_lossy().into_owned());
    let why = a.checked_folder_value(&typed).expect_err("the Settings field on macOS 13");
    assert!(why.starts_with("Sync needs macOS 14 or later"), "{why}");
    let why = a.set_folder(Some(&dropbox.to_string_lossy())).expect_err("Choose folder… on macOS 13");
    assert!(why.starts_with("Sync needs macOS 14 or later"), "{why}");
    assert_eq!(census(home.path()), before, "a folder was made on macOS 13");
    assert_eq!(a.checked_folder_value(&serde_json::Value::String(String::new())).expect("the default"), serde_json::Value::String(String::new()));
}

/// Finding #7 (MED): a Mac whose Keychain holds a key it did not make — iCloud Keychain brought it
/// from the Mac that set sync up — joins that Mac's synced copy. It makes neither the folder nor
/// its `devices/` before the provider brings them (made, iCloud would keep both: "Dibs Sync 2"),
/// with the backup switch on too, and it says it is waiting.
#[test]
fn a_mac_given_a_key_it_did_not_make_waits_for_the_folder_and_never_makes_it() {
    let elsewhere = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(elsewhere.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    let code = a.recovery_code().expect("A sets sync up");
    let key = NestKey::from_recovery_code(&RecoveryCode::parse(&code).expect("a code"));
    // B, on another Mac whose iCloud Drive has not brought A's folder yet.
    let home = tempfile::tempdir().expect("scratch");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(key)), "HW-B");
    deps_b.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("the backup switch");
    let folder = deps_b.icloud_root.clone().expect("iCloud Drive").join(ICLOUD_FOLDER_NAME);
    let b = SyncService::new(deps_b);
    b.start();
    let view = b.round("2026-10-30T10:00:00Z");
    assert!(!folder.exists(), "a Mac that did not make the key made the sync folder: {view:?}");
    assert_eq!(view.notice_kind, Some(NoticeKind::Downloading), "{view:?}");
    // The folder arrives, with no Mac's folder in it yet: B still makes no `devices/`.
    std::fs::create_dir_all(&folder).expect("iCloud brings it");
    b.start();
    b.round("2026-10-30T10:01:00Z");
    assert!(!folder.join(keys::DEVICES_FOLDER).exists(), "a Mac that did not make the key made devices/");
}

fn settle(macs: &[&SyncService]) {
    for t in 0..4 {
        for (n, m) in macs.iter().enumerate() {
            m.round(&format!("2026-10-30T11:{t:02}:{n:02}Z"));
        }
    }
}

/// Finding #2 (HIGH): A syncs through Dropbox; B, on the default iCloud Drive folder, types A's code.
/// It was told "iCloud may still be bringing the folder" for ever. Now the code is looked for in
/// every cloud folder this Mac has, the one it opens is named, and joining through it lands there.
#[test]
fn a_code_from_a_mac_on_dropbox_is_found_in_dropbox_and_joined_there() {
    let home = tempfile::tempdir().expect("scratch");
    let storage = providers(home.path(), &["Dropbox"]);
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    let dropbox = storage.join("Dropbox").join(ICLOUD_FOLDER_NAME);
    a.set_folder(Some(&dropbox.to_string_lossy())).expect("A chooses Dropbox");
    let code = a.recovery_code().expect("A sets sync up there");
    a.round("2026-10-30T10:00:00Z");
    let (mut deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    // B has chosen Dropbox in macOS's folder window before: only such folders are looked in (P7).
    deps_b.folder_dialog = Some(Arc::new(Chooses(storage.join("Dropbox"))));
    let b = SyncService::new(deps_b);
    b.start();
    b.choose_folder(None).expect("the window");
    let offer = b.join(&code).expect_err("not in B's iCloud Drive");
    assert!(offer.contains("your other Mac syncs through Dropbox") && offer.contains("choose Join through Dropbox"), "{offer}");
    assert!(b.folder().1, "an offer changed nothing yet");
    let view = b.join_through(&code).expect("joins through Dropbox");
    assert_eq!(b.folder().0.as_deref(), Some(dropbox.as_path()), "{view:?}");
    settle(&[&a, &b]);
    assert_eq!(b.view().devices.len(), 2, "{:?}", b.view());
    // The code screen names where the other Mac must look (`SyncStatusView::provider`).
    assert_eq!(a.view().provider.map(|p| p.kind), Some(crate::sync::providers::ProviderKind::Dropbox));
}

/// Finding #2: a Mac that chooses its Dropbox before Dropbox has brought the other Mac's folder
/// makes no Dibs Sync of its own there (Google Drive would keep two), and is told what it waits for.
#[test]
fn a_mac_that_chooses_a_provider_before_it_brings_the_folder_makes_nothing_and_is_told_to_wait() {
    let home = tempfile::tempdir().expect("scratch");
    let storage = providers(home.path(), &["Dropbox"]);
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    let folder = storage.join("Dropbox").join(ICLOUD_FOLDER_NAME);
    b.set_folder(Some(&folder.to_string_lossy())).expect("chosen");
    let other = NestKey::generate().expect("random");
    let why = b.join(&other.expose_recovery_code().expose()).expect_err("nothing there yet");
    assert!(!folder.exists(), "the joining Mac made the folder");
    assert!(why.contains("Dropbox hasn't brought"), "{why}");
}

/// Finding #14 (LOW): a folder set up by a test build of 0.4.0 — its registries in a root `meta/`,
/// its images in a root `blobs/`, neither of which this version reads — met silence. One notice
/// says so, and what to do.
#[test]
fn a_folder_a_test_build_set_up_says_so_once() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.recovery_code().expect("set up");
    a.round("2026-10-30T10:00:00Z");
    assert_ne!(a.view().notice_kind, Some(NoticeKind::TestBuild), "{:?}", a.view());
    let folder = a.folder().0.expect("a folder");
    std::fs::create_dir_all(folder.join("meta/devices")).expect("a test build's registries");
    a.start();
    let view = a.round("2026-10-30T10:01:00Z");
    assert_eq!(view.notice_kind, Some(NoticeKind::TestBuild), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains("a test build of Dibs")), "{view:?}");
}

/// A Mac that joined `key`'s synced copy — its Keychain holds the key, which it did not make — in
/// `home`, sync on.
fn joined_mac(home: &Path, key: &NestKey) -> SyncService {
    let (deps, _store) = deps(home, Arc::new(MemorySyncSecrets::holding(key.clone())), "HW-B");
    // Found when Settings › Sync was opened (`SyncService::check_key`): set up, so a start reads the
    // key (the final round's L3) — a key this Mac did not make.
    std::fs::write(deps.db_path.with_file_name(NESTS_FILE), br#"{"set_up":true}"#).expect("set up");
    SyncService::new(deps)
}

/// Finding #11 (LOW-MED): a joined Mac whose folder is on a drive or a share that is not connected
/// was told for ever that the folder was still on its way. It is told to reconnect it.
#[test]
fn a_joined_mac_whose_drive_is_not_connected_is_told_to_reconnect_it() {
    let home = tempfile::tempdir().expect("scratch");
    let b = joined_mac(home.path(), &NestKey::generate().expect("random"));
    let away = format!("/Volumes/Dibs-test-{}/Dibs Sync", std::process::id());
    b.deps.settings.set(FOLDER_KEY, serde_json::json!(away)).expect("the folder");
    b.start();
    let view = b.round("2026-10-30T10:00:00Z");
    assert_eq!(view.notice_kind, Some(NoticeKind::FolderAway), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains(&format!("“Dibs-test-{}”", std::process::id())) && n.contains("Reconnect")), "{view:?}");
}

/// Finding #11: a joined Mac whose folder never comes — the Mac that made it gone, the provider
/// never signed in there — is offered, after many rounds, to start the synced copy here; doing so
/// makes the folder, and syncs.
#[test]
fn a_joined_mac_whose_folder_never_comes_is_offered_to_start_it_here() {
    let home = tempfile::tempdir().expect("scratch");
    let b = joined_mac(home.path(), &NestKey::generate().expect("random"));
    let folder = b.folder().0.expect("iCloud Drive's");
    b.start();
    let mut view = b.round("2026-10-30T10:00:00Z");
    assert_eq!(view.notice_kind, Some(NoticeKind::Downloading), "the premise: waiting for it: {view:?}");
    for n in 0..FOLDER_WAIT_ROUNDS {
        view = b.round(&format!("2026-10-30T10:{:02}:00Z", n % 60));
    }
    assert_eq!(view.notice_kind, Some(NoticeKind::FolderNeverArrived), "{view:?}");
    assert!(!folder.exists(), "the folder was made before the user chose to");
    let view = b.start_here().expect("starts the synced copy here");
    assert!(folder.is_dir(), "starting here made no folder: {view:?}");
    assert_ne!(view.notice_kind, Some(NoticeKind::FolderNeverArrived), "{view:?}");
}


// ---------------------------------------------------------------------------------------------
// The final sync re-check's P items (its findings are not published)
// ---------------------------------------------------------------------------------------------

/// A on Dropbox, its code shown; the Dropbox folder and A's code.
fn a_on_dropbox(home: &Path, inside: &str) -> (SyncService, String, PathBuf, PathBuf) {
    let storage = providers(home, &["Dropbox"]);
    let chosen = storage.join("Dropbox").join(inside);
    if inside != ICLOUD_FOLDER_NAME {
        std::fs::create_dir_all(&chosen).expect("a folder of the user's in Dropbox");
    }
    let (deps_a, _store_a) = deps(home, Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.set_folder(Some(&chosen.to_string_lossy())).expect("A chooses it");
    let code = a.recovery_code().expect("A sets sync up there");
    a.round("2026-10-30T10:00:00Z");
    (a, code, storage.join("Dropbox"), chosen)
}

/// P1 (re-check #2, MED-HIGH): a key iCloud Keychain brought from a Mac that syncs through
/// Dropbox. B never typed a code and stays on its default folder; after the wait it offered "Start a
/// new synced copy here", which made a second copy under the same key. Where B may look (a
/// folder it chose in macOS's window before), the key's copy is found and offered by name, and
/// Start-here never is; following it lands B in A's copy.
#[test]
fn a_key_from_icloud_keychain_whose_mac_syncs_through_dropbox_is_followed_there_never_split() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _code, dropbox, chosen) = a_on_dropbox(home.path(), ICLOUD_FOLDER_NAME);
    let key = a.deps.secrets.load_key().expect("reads").expect("a key");
    let (mut deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(key)), "HW-B");
    deps_b.folder_dialog = Some(Arc::new(Chooses(dropbox.clone())));
    std::fs::write(deps_b.db_path.with_file_name(NESTS_FILE), br#"{"set_up":true}"#).expect("set up");
    let b = SyncService::new(deps_b);
    b.choose_folder(None).expect("B has used Dropbox through the window");
    b.start();
    let mut view = b.view();
    for t in 0..(FOLDER_WAIT_ROUNDS + 3) {
        view = b.round(&format!("2026-10-30T10:{:02}:{:02}Z", t / 60 + 1, t % 60));
    }
    assert_eq!(view.notice_kind, Some(NoticeKind::KeyOpensElsewhere), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains("Dropbox") && n.ends_with("choose Sync through Dropbox.")), "{view:?}");
    let icloud_nest = b.deps.icloud_root.clone().expect("iCloud Drive").join(ICLOUD_FOLDER_NAME);
    assert!(!icloud_nest.exists(), "a second copy was begun");
    b.follow_key(None).expect("follows the key to Dropbox");
    assert_eq!(b.folder().0.as_deref(), Some(chosen.as_path()));
    settle(&[&a, &b]);
    assert_eq!(b.view().devices.len(), 2, "{:?}", b.view());
    assert_eq!(a.view().devices.len(), 2, "{:?}", a.view());
}

/// P1, P7: where B has never used Dropbox, it is not looked in — reading a File Provider's folder
/// can make macOS ask, once per provider — so after the wait the notice says to find the folder,
/// and the folder chosen in macOS's window is followed.
#[test]
fn a_key_whose_copy_is_in_a_provider_this_mac_never_used_is_found_through_the_window() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _code, dropbox, chosen) = a_on_dropbox(home.path(), ICLOUD_FOLDER_NAME);
    let key = a.deps.secrets.load_key().expect("reads").expect("a key");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(key)), "HW-B");
    std::fs::write(deps_b.db_path.with_file_name(NESTS_FILE), br#"{"set_up":true}"#).expect("set up");
    let b = SyncService::new(deps_b);
    b.start();
    let mut view = b.view();
    for t in 0..(FOLDER_WAIT_ROUNDS + 1) {
        view = b.round(&format!("2026-10-30T10:{:02}:{:02}Z", t / 60 + 1, t % 60));
    }
    assert_eq!(view.notice_kind, Some(NoticeKind::FolderNeverArrived), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains("choose Find it…")), "{view:?}");
    b.follow_key(Some(&dropbox.to_string_lossy())).expect("the folder chosen in the window");
    assert_eq!(b.folder().0.as_deref(), Some(chosen.as_path()));
}

/// P2 (re-check #4): a synced copy that is not `<provider>/Dibs Sync` — here Dropbox › Work — is
/// found where the user points macOS's window, for a join as for a key iCloud Keychain brought.
#[test]
fn a_code_whose_copy_is_in_a_folder_of_the_users_is_joined_where_the_window_points() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, code, _dropbox, work) = a_on_dropbox(home.path(), "Work");
    assert_eq!(a.folder().0.as_deref(), Some(work.as_path()), "the premise: an empty folder is used as it is");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.start();
    let why = b.join(&code).expect_err("nothing here");
    assert!(why.contains("choose Find it…"), "{why}");
    b.join_in_folder(&code, &work.to_string_lossy()).expect("joins where the window pointed");
    assert_eq!(b.folder().0.as_deref(), Some(work.as_path()));
    settle(&[&a, &b]);
    assert_eq!(b.view().devices.len(), 2, "{:?}", b.view());
}

/// P3 (re-check #5): Join through <provider> moved the folder before it stored the key, so a
/// Keychain that refused the key left this Mac's own sync in a folder it no longer synced. The key
/// goes first: refused, nothing has changed.
#[test]
fn join_through_a_keychain_that_refuses_the_key_changes_nothing() {
    let home = tempfile::tempdir().expect("scratch");
    let (_a, code, dropbox, _chosen) = a_on_dropbox(home.path(), ICLOUD_FOLDER_NAME);
    let (mut deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let own = NestKey::generate().expect("random");
    deps_b.secrets = Arc::new(RefusesStore(MemorySyncSecrets::holding(own.clone())));
    deps_b.folder_dialog = Some(Arc::new(Chooses(dropbox)));
    std::fs::write(deps_b.db_path.with_file_name(NESTS_FILE), format!("{{\"set_up\":true,\"made\":[\"{}\"]}}", own.key_id().to_hex())).expect("set up");
    let b = SyncService::new(deps_b);
    b.choose_folder(None).expect("B has used Dropbox through the window");
    b.start();
    b.round("2026-10-30T10:00:01Z");
    let before = b.folder();
    let why = b.join_through(&code).expect_err("the Keychain refuses");
    assert!(why.contains("Keychain") || why.contains("-25293"), "{why}");
    assert_eq!(b.folder(), before, "the folder moved though the key was refused");
    assert_eq!(b.deps.secrets.load_key().ok().flatten().map(|k| k.key_id()), Some(own.key_id()));
}

/// P8 (re-check #20): a key made while "made" could not be noted left a Mac that could never
/// publish. Now nothing is set up, and it says so.
#[test]
fn a_key_whose_making_cannot_be_noted_is_not_kept_and_it_is_said() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets = Arc::new(MemorySyncSecrets::new());
    let (deps_a, _store_a) = deps(home.path(), secrets.clone(), "HW-A");
    // sync-nests.json cannot be written: its temporary's name is taken by a folder.
    std::fs::create_dir_all(deps_a.db_path.with_file_name(format!("{NESTS_FILE}.tmp"))).expect("in the way");
    let a = SyncService::new(deps_a);
    a.start();
    let why = a.recovery_code().expect_err("cannot note the key");
    assert!(why.contains("could not note"), "{why}");
    assert!(secrets.load_key().expect("reads").is_none(), "a key was kept that this Mac cannot say it made");
}

/// P9 (re-check #21): a provider's own folder holding the user's settings.json is not the sync
/// folder — the Dibs Sync made in it is — so the choice is not refused.
#[test]
fn a_provider_folder_holding_a_settings_json_of_the_users_can_hold_the_sync_folder() {
    let home = tempfile::tempdir().expect("scratch");
    let storage = providers(home.path(), &["Dropbox"]);
    std::fs::write(storage.join("Dropbox/settings.json"), b"{}").expect("a user's file");
    let (deps_a, _s) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    let choice = storage.join("Dropbox").join(ICLOUD_FOLDER_NAME);
    a.check_folder(&choice.to_string_lossy()).expect("Dropbox's Dibs Sync");
    a.set_folder(Some(&storage.join("Dropbox").to_string_lossy())).expect("Dropbox itself, by Choose folder…");
}

/// P10 (re-check #22): "a window opens on Dropbox's folder" is said only of the choices the picker
/// opens it for — never of a folder Other folder… already chose in that window.
#[test]
fn the_window_sentence_is_said_only_where_the_picker_opens_the_window() {
    let home = tempfile::tempdir().expect("scratch");
    let storage = providers(home.path(), &["Dropbox"]);
    std::fs::create_dir_all(storage.join("Dropbox/Work")).expect("a folder");
    let (deps_a, _s) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    let says = |path: PathBuf| a.check_folder(&path.to_string_lossy()).expect("checks").sentences.iter().any(|s| s.contains("a window opens"));
    assert!(says(storage.join("Dropbox").join(ICLOUD_FOLDER_NAME)));
    assert!(!says(storage.join("Dropbox/Work")));
}

/// P11 (re-check #23): Directory Services failing once — the account then read as `uid=<n>` —
/// never moves this Mac to a new device id.
#[test]
fn an_account_id_read_once_holds_when_a_later_read_fails() {
    use std::sync::atomic::{AtomicUsize, Ordering as O};
    struct Flaky(AtomicUsize);
    impl crate::sync::HostIdentity for Flaky {
        fn hardware_id(&self) -> Result<String, crate::sync::SyncError> {
            Ok("HW-F".into())
        }
        fn account_id(&self) -> String {
            if self.0.fetch_add(1, O::SeqCst) == 0 { "guid=0A1B2C3D-0000-4000-8000-000000000001".into() } else { "uid=501".into() }
        }
    }
    let home = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let guid = "guid=0A1B2C3D-0000-4000-8000-000000000001";
    let (mut deps_a, _s) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-F");
    deps_a.host = Arc::new(Flaky(AtomicUsize::new(0)));
    let first = SyncService::new(deps_a).device_for(&key).expect("an id");
    assert_eq!(first, derive_device_id_for("HW-F", guid, &key));
    // Relaunched, and Directory Services does not answer this time.
    let (mut deps_b, _s) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-F");
    deps_b.host = Arc::new(Flaky(AtomicUsize::new(1)));
    assert_eq!(SyncService::new(deps_b).device_for(&key).expect("an id"), first, "the device id flipped");
}

/// P12 (re-check #24): a joined Mac whose folder is there but whose `devices/` never comes — the Mac
/// that made it gone before it wrote anything — gets the same never-came notice, not NotPublished
/// for ever.
#[test]
fn a_joined_mac_whose_folder_has_no_devices_folder_is_offered_to_start_it_here() {
    let home = tempfile::tempdir().expect("scratch");
    let b = joined_mac(home.path(), &NestKey::generate().expect("random"));
    let folder = b.folder().0.expect("iCloud Drive's");
    std::fs::create_dir_all(&folder).expect("the folder, empty");
    b.start();
    let mut view = b.view();
    for n in 0..=FOLDER_WAIT_ROUNDS {
        view = b.round(&format!("2026-10-30T10:{:02}:00Z", n % 60));
    }
    assert_eq!(view.notice_kind, Some(NoticeKind::FolderNeverArrived), "{view:?}");
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::NotPublished { .. })), "{view:?}");
}
