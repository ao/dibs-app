//! Sync's lifecycle as the app runs it (stream FX-S1, 0.4.0): when it publishes at all, what a start
//! may drop, what a hook queues while sync cannot run, what turning it off and on again sends, how
//! a large history is seeded, what an undo, a Clear and a retention purge tell the other Macs, and
//! what the status view costs. A child of `service`, so it reads the service's own state.

// What follows is test code only (the module is declared `#[cfg(test)]`); the attribute says so to
// the censuses that read sync's source (`tests/sync_scope.rs`), which stop at the first one.
#[cfg(test)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use super::*;
use crate::sync::backend::fake::{FakeCloud, MemorySyncSecrets};
use crate::sync::SyncError;
use crate::sync::devices::derive_device_id;

struct NoDialog;
impl crate::platform::FolderDialog for NoDialog {
    fn ask(&self, _: &str) -> crate::platform::Result<Option<PathBuf>> {
        Ok(None)
    }
}

/// A host whose hardware id is read through the test: counted, and — on the `hold_on`th read —
/// held until the test lets it go, which holds a start in the middle.
struct Host {
    calls: AtomicUsize,
    hold_on: usize,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Host {
    fn counting() -> Arc<Self> {
        Arc::new(Self { calls: AtomicUsize::new(0), hold_on: 0, entered: Mutex::new(None), release: Mutex::new(None) })
    }

    /// Held on the first read; returns the host, "it is held" and "let it go".
    fn held() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let host = Arc::new(Self {
            calls: AtomicUsize::new(0),
            hold_on: 1,
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        (host, entered_rx, release_tx)
    }
}

impl crate::sync::HostIdentity for Host {
    fn hardware_id(&self) -> Result<String, SyncError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.hold_on {
            if let Some(tx) = lock(&self.entered).take() {
                let _ = tx.send(());
            }
            if let Some(rx) = lock(&self.release).take() {
                let _ = rx.recv();
            }
        }
        Ok("HW-A".to_owned())
    }
}

/// A Keychain that already holds a key: a Mac set up before (the key is made lazily otherwise —
/// "Show recovery code", the backup switch, a join).
fn keyed() -> Arc<MemorySyncSecrets> {
    Arc::new(MemorySyncSecrets::holding(NestKey::generate().expect("random")))
}

fn support(home: &Path, hw: &str) -> PathBuf {
    let support = home.join(format!("support-{hw}"));
    std::fs::create_dir_all(&support).expect("support");
    support
}

fn deps(home: &Path, secrets: Arc<MemorySyncSecrets>, hw: &str) -> (Deps, Arc<Store>) {
    let support = support(home, hw);
    let db_path = support.join("dibs.db");
    // A Keychain that holds a key is a Mac set up before: a launch reads the Keychain only then
    // (`SyncService::ever_set_up`, the final round's L3) — and it made that key, not a Mac iCloud
    // Keychain gave it to, which joins (the providers re-check's #7).
    if let Ok(Some(key)) = secrets.load_key() {
        let nests = format!("{{\"set_up\":true,\"made\":[\"{}\"]}}", key.key_id().to_hex());
        std::fs::write(support.join(NESTS_FILE), nests).expect("the set-up mark");
    }
    let store = Arc::new(Store::open(&db_path).expect("a store"));
    let icloud = home.join("CloudDocs");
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

fn insert(store: &Store, hash: &str, text: &str, at: &str) -> String {
    let id = clips::new_id();
    clips::insert(
        store,
        &clips::NewClip {
            id: id.clone(),
            kind: crate::contracts::ClipKind::Text,
            hash: hash.into(),
            preview_text: text.into(),
            source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
            meta: serde_json::json!({}),
            flavors: vec![clips::NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()) }],
            copied_at: at.into(),
        },
    )
    .expect("inserts");
    id
}

fn capture(store: &Store, hash: &str, text: &str) -> String {
    insert(store, hash, text, "2026-10-28T09:00:00Z")
}

/// A copy, told to sync as the poller tells it.
fn copied(mac: &SyncService, store: &Store, id: &str) {
    mac.record(captured(store, &clips::get(store, id).expect("reads").expect("a row")).expect("a clip"));
}

fn settle(macs: &[&SyncService]) {
    for t in 0..4 {
        for (n, m) in macs.iter().enumerate() {
            m.round(&format!("2026-10-28T11:{t:02}:{n:02}Z"));
        }
    }
}

/// Two Macs in one Nest: A started it, B joined with A's code.
fn pair(home: &Path) -> (SyncService, Arc<Store>, SyncService, Arc<Store>) {
    let (deps_a, store_a) = deps(home, Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("2026-10-28T10:00:00Z");
    let (deps_b, store_b) = deps(home, Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b]);
    (a, store_a, b, store_b)
}

fn shown(store: &Store, hash: &str) -> Option<crate::contracts::Clip> {
    clips::find_by_hash(store, hash).expect("reads")
}

fn files_named(dir: &Path, prefix: &str) -> usize {
    let mut n = 0;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            n += files_named(&path, prefix);
        } else if path.file_name().is_some_and(|f| f.to_string_lossy().starts_with(prefix)) {
            n += 1;
        }
    }
    n
}

// ---------------------------------------------------------------------------------------------
// Owner ruling 1: nothing leaves a Mac until a second Mac joins
// ---------------------------------------------------------------------------------------------

/// The owner's ruling of 2026-10-29: sync is ready by default, and NOTHING is uploaded — no
/// segment, no blob, no seed — until a second Mac joins this Nest. When one does, the first Mac
/// starts publishing its history.
#[test]
fn a_mac_alone_uploads_nothing_until_a_second_mac_joins() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    capture(&store_a, "sha-alone", "never leaves a Mac on its own");
    let a = SyncService::new(deps_a);
    a.start();
    let id = capture(&store_a, "sha-later", "copied after the start");
    copied(&a, &store_a, &id);
    for t in 0..3 {
        a.round(&format!("t{t}"));
    }
    let folder = a.folder().0.expect("a folder");
    assert_eq!(files_named(&folder.join("devices"), "log-"), 0, "a Mac alone uploaded its history");
    assert_eq!(files_named(&folder, "blob"), 0, "a Mac alone uploaded a blob");

    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&b, &a, &b]);
    assert!(shown(&store_b, "sha-alone").is_some(), "the first Mac's history did not follow the join");
    assert!(shown(&store_b, "sha-later").is_some());
}

// ---------------------------------------------------------------------------------------------
// Upgrade #3: what a start, a failed start and sync off may drop
// ---------------------------------------------------------------------------------------------

/// Upgrade #3(a): a change made while a start is under way — here a relaunch, held in the middle of
/// its start — is queued, not dropped. A hide then takes back the copy queued before the relaunch,
/// so the hidden clip's text never reaches the other Mac.
#[test]
fn a_hide_during_a_start_never_publishes_the_clips_text() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = Arc::new(MemorySyncSecrets::new());
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b]);
    // Copied and queued, and Dibs quits before the round that would publish it.
    let id = capture(&store_a, "sha-secret", "sk-live-HIDDEN-DURING-START");
    copied(&a, &store_a, &id);
    drop(a);

    let (mut deps_a, store_a) = deps(home.path(), secrets_a, "HW-A");
    let (host, entered, release) = Host::held();
    deps_a.host = host;
    let a = Arc::new(SyncService::new(deps_a));
    let starting = {
        let a = a.clone();
        std::thread::spawn(move || a.start())
    };
    entered.recv().expect("the start reached the engine");
    // The user hides it while the start is still under way.
    let hidden_row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &hidden_row));
    release.send(()).expect("lets the start go on");
    starting.join().expect("the start finished");
    settle(&[&a, &b]);
    match shown(&store_b, "sha-secret") {
        None => {}
        Some(there) => {
            assert!(clips::is_secret(&there), "the hidden clip is shown on the other Mac");
            assert_ne!(clips::plain_text(&store_b, &there.id).expect("reads").as_deref(), Some("sk-live-HIDDEN-DURING-START"), "its text reached the other Mac");
        }
    }
}

/// Upgrade #3(b): a start that could not run — the chosen folder's drive is not connected — tries
/// again at the next round, and sync resumes when the folder is back, without a relaunch.
#[test]
fn a_start_that_found_its_folder_missing_tries_again_and_resumes() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    let settings = deps_a.settings.clone();
    let chosen = home.path().join("Drive").join("Dibs Sync");
    settings.set(FOLDER_KEY, serde_json::json!(chosen.to_string_lossy())).expect("set");
    let a = SyncService::new(deps_a);
    a.start();
    assert_eq!(a.view().state, SyncState::Problem, "{:?}", a.view());
    std::fs::create_dir_all(&chosen).expect("the drive is back");
    let view = a.round("t1");
    assert_ne!(view.state, SyncState::Problem, "sync did not resume when the folder came back: {view:?}");
    assert!(lock(&a.inner).running.is_some(), "sync is not running");
}

/// Upgrade #3(c): sync turned off, then edits, then on again — the delete, the hide and the pin
/// made while it was off reach the other Mac. Turning it on reconciles with the history.
#[test]
fn turning_sync_off_and_on_again_sends_what_changed_meanwhile() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    for (hash, text) in [("sha-del", "deleted while off"), ("sha-hide", "hidden while off"), ("sha-pin", "pinned while off")] {
        capture(&store_a, hash, text);
    }
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b, &a]);
    for hash in ["sha-del", "sha-hide", "sha-pin"] {
        assert!(shown(&store_b, hash).is_some(), "the premise: {hash} synced");
    }

    a.set_enabled(false).expect("off");
    let row = |hash: &str| shown(&store_a, hash).expect("a row");
    let del = row("sha-del");
    clips::delete(&store_a, &del.id).expect("deleted");
    a.record(LocalChange::Deleted { hash: "sha-del".into(), at: "t1".into() });
    let hide = clips::set_secret(&store_a, &row("sha-hide").id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &hide));
    let pin = row("sha-pin");
    clips::set_pinned(&store_a, &pin.id, true).expect("pins");
    a.record(pinned(&clips::get(&store_a, &pin.id).expect("reads").expect("a row")));

    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a]);
    assert!(shown(&store_b, "sha-del").is_none(), "a delete made with sync off never reached the other Mac");
    assert!(shown(&store_b, "sha-hide").is_some_and(|c| clips::is_secret(&c)), "a hide made with sync off never reached the other Mac");
    assert!(shown(&store_b, "sha-pin").is_some_and(|c| c.pinned), "a pin made with sync off never reached the other Mac");
}

// ---------------------------------------------------------------------------------------------
// Upgrade #6: the seed
// ---------------------------------------------------------------------------------------------

/// Upgrade #6: a seed that cannot be saved — here the sync database refuses the write, as a full
/// disk does — is a Problem, never "Synced" over a Nest that holds none of the history; and it is
/// done once it can be.
#[test]
fn a_seed_that_cannot_be_saved_is_a_problem_and_is_done_once_it_can() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    capture(&store_b, "sha-b", "the joining Mac's history");
    store_b
        .conn()
        .execute_batch("CREATE TRIGGER full BEFORE INSERT ON sync_intents BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;")
        .expect("a full disk, for the queue");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    let view = b.round("t1");
    let view = if view.state == SyncState::Problem { view } else { b.round("t2") };
    assert_eq!(view.state, SyncState::Problem, "a seed that was not saved says Synced: {view:?}");
    store_b.conn().execute_batch("DROP TRIGGER full;").expect("space again");
    settle(&[&b, &a, &b, &a]);
    assert!(shown(&a.deps.store, "sha-b").is_some(), "the seed was never done once it could be");
    assert_eq!(b.view().state, SyncState::Synced, "{:?}", b.view());
}

/// Upgrade #6: a large history is seeded a page at a time — no one transaction holds the whole of
/// it, so the store's own writes go on between pages — and all of it arrives.
#[test]
fn a_large_seed_is_queued_a_page_at_a_time_and_all_of_it_arrives() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let db_b = deps_b.db_path.clone();
    let total = 2 * SEED_PAGE + 1;
    for n in 0..total {
        capture(&store_b, &format!("sha-{n:05}"), &format!("clip number {n}"));
    }
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    let queued = |path: &Path| -> i64 {
        rusqlite::Connection::open(path).expect("db").query_row("SELECT COUNT(*) FROM sync_intents", [], |r| r.get(0)).expect("counts")
    };
    assert!(queued(&db_b) as usize <= SEED_PAGE, "the join queued {} changes at once", queued(&db_b));
    for t in 0..8 {
        b.round(&format!("b{t}"));
        // The store's own write, which waits for nobody: between two pages there is room for it.
        let writer = rusqlite::Connection::open(&db_b).expect("db");
        writer.busy_timeout(std::time::Duration::ZERO).expect("no wait");
        writer.execute_batch("BEGIN IMMEDIATE; COMMIT;").expect("a seed page held the database between rounds");
        a.round(&format!("a{t}"));
    }
    settle(&[&b, &a]);
    let arrived: i64 = store_a.conn().query_row("SELECT COUNT(*) FROM clips WHERE hash LIKE 'sha-0%'", [], |r| r.get(0)).expect("counts");
    assert_eq!(arrived as usize, total, "not all of the seed arrived");
}

// ---------------------------------------------------------------------------------------------
// Upgrades #7 and #17: a Clear, and its undo
// ---------------------------------------------------------------------------------------------

fn three_hundred(mac: &SyncService, store: &Store) {
    for n in 0..300 {
        let id = capture(store, &format!("sha-c{n:03}"), &format!("cleared clip {n}"));
        copied(mac, store, &id);
    }
}

fn count_like(store: &Store, pattern: &str) -> i64 {
    store
        .conn()
        .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL AND hash LIKE ?1", [pattern], |r| r.get(0))
        .expect("counts")
}

/// Upgrade #7: a Clear of more than a page (`trash::UNDO_PAGE`), put back with ⌘Z, is put back on
/// the other Mac too: every clip the undo restored is told, not only the page the panel draws.
#[test]
fn a_clear_of_more_than_a_page_put_back_with_undo_reaches_the_other_mac() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    three_hundred(&a, &store_a);
    settle(&[&a, &b, &a, &b]);
    assert_eq!(count_like(&store_b, "sha-c%"), 300, "the premise: synced");

    let hashes = live_hashes(&store_a);
    let report = clips::clear(&store_a, false).expect("clears");
    a.record_deletes(report.removed_ids().filter_map(|id| hashes.get(id).cloned()).collect(), "t1");
    settle(&[&a, &b]);
    assert_eq!(count_like(&store_b, "sha-c%"), 0, "the premise: the Clear reached the other Mac");

    let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
    let undone = crate::store::trash::undo(&store_a, crate::store::trash::keep_days(&a.deps.settings), &policy, std::time::SystemTime::now())
        .expect("undoes");
    assert_eq!(undone.restored_count, 300);
    for change in undone_changes(&store_a, &undone) {
        a.record(change);
    }
    settle(&[&a, &b, &a, &b]);
    assert_eq!(count_like(&store_b, "sha-c%"), 300, "⌘Z of a Clear of more than a page did not reach the other Mac");
}

/// Upgrade #17: a Clear's deletes are queued in a bounded number of transactions — not one commit
/// per clip, which a long history's Clear made a hundred thousand of.
#[test]
fn a_clear_queues_its_deletes_in_a_bounded_number_of_commits() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, _store_b) = pair(home.path());
    three_hundred(&a, &store_a);
    settle(&[&a, &b]);
    let hashes = live_hashes(&store_a);
    let report = clips::clear(&store_a, false).expect("clears");
    let commits = Arc::new(AtomicUsize::new(0));
    {
        let counter = commits.clone();
        let intake = lock(&a.intake);
        let door = intake.as_ref().expect("the queue's door is open");
        door.conn.commit_hook(Some(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            false
        }));
    }
    a.record_deletes(report.removed_ids().filter_map(|id| hashes.get(id).cloned()).collect(), "t1");
    let n = commits.load(Ordering::SeqCst);
    assert!(n <= 2, "a Clear of 300 clips took {n} commits to queue");
}

// ---------------------------------------------------------------------------------------------
// Upgrades #10, #14, #15, #16, #22 and the nits
// ---------------------------------------------------------------------------------------------

/// Upgrade #10: an unreadable `settings.json` — the safe mode — fails sync CLOSED: the defaults
/// it stands on would sync to iCloud with no exclusions, so nothing is written there.
#[test]
fn an_unreadable_settings_file_starts_no_sync() {
    let home = tempfile::tempdir().expect("scratch");
    let dir = support(home.path(), "HW-A");
    std::fs::write(dir.join("settings.json"), b"{ this is not json").expect("a damaged settings file");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(NestKey::generate().expect("random"))), "HW-A");
    assert!(deps_a.settings.unreadable().is_some(), "the premise: the settings are in safe mode");
    capture(&store_a, "sha-1", "a clip");
    let icloud = deps_a.icloud_root.clone().expect("a root");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    assert!(!icloud.join(ICLOUD_FOLDER_NAME).exists(), "sync wrote into iCloud Drive from settings it could not read");
    assert_eq!(a.view().state, SyncState::Off, "{:?}", a.view());
}

/// Upgrade #14: a folder the user chose inside iCloud Drive is read with iCloud's provider — its
/// placeholders asked for, its writes coordinated — not as a plain folder.
#[test]
fn a_chosen_folder_inside_icloud_drive_is_read_as_icloud() {
    let home = tempfile::tempdir().expect("scratch");
    let (mut deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    let cloud = Arc::new(FakeCloud::new());
    deps_a.icloud = cloud.clone();
    let chosen = deps_a.icloud_root.clone().expect("a root").join("Shared").join("Dibs");
    std::fs::create_dir_all(&chosen).expect("the chosen folder");
    deps_a.settings.set(FOLDER_KEY, serde_json::json!(chosen.to_string_lossy())).expect("set");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    assert!(!cloud.coordinated().is_empty(), "a folder inside iCloud Drive was written as a plain folder");
}

/// Upgrade #15: the status view — asked for after every round and by every `sync_status` call —
/// reads nothing in proportion to the history.
#[test]
fn the_status_view_costs_the_same_at_any_size_of_history() {
    let steps_at = |n: usize| -> usize {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
        for i in 0..n {
            let id = capture(&store_a, &format!("sha-{i:05}"), &format!("clip {i}"));
            if i % 10 == 0 {
                clips::set_secret(&store_a, &id, true).expect("hides");
            }
        }
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        assert!(lock(&a.inner).running.is_some(), "the premise: sync runs");
        let steps = Arc::new(AtomicUsize::new(0));
        {
            let counter = steps.clone();
            store_a.conn().progress_handler(1, Some(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                false
            }));
        }
        let _ = a.view();
        store_a.conn().progress_handler(0, None::<fn() -> bool>);
        steps.load(Ordering::SeqCst)
    };
    let (small, large) = (steps_at(300), steps_at(1200));
    assert!(large <= small + 50, "the status view read {small} steps at 300 clips and {large} at 1,200");
}

/// Upgrade #22: "Clear history when Dibs quits" leaves its mark for the next start BEFORE it waits
/// for a round in flight — a kill during the wait must not leave sync's copy of the history here.
#[test]
fn clearing_on_quit_leaves_its_mark_before_it_waits_for_a_round() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let db = deps_a.db_path.clone();
    capture(&store_a, "sha-1", "one");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let marked = || -> bool {
        let conn = rusqlite::Connection::open(&db).expect("db");
        conn.query_row("SELECT value FROM sync_state WHERE key = ?1", [crate::sync::engine::FORGET_HERE_PENDING], |r| r.get::<_, String>(0))
            .is_ok_and(|v| v == "1")
    };
    let mut seen_while_waiting = false;
    {
        // A round in flight holds the engine for the whole wait.
        let _round = lock(&a.inner);
        a.forget_here_waiting(2, &mut || seen_while_waiting |= marked());
    }
    assert!(seen_while_waiting, "the quit waited for a round before it marked the forgetting for the next start");
}

/// A nit: "Pause syncing" survives a relaunch, rather than resuming without being asked.
#[test]
fn a_pause_outlives_a_relaunch() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets = keyed();
    let (deps_a, _store) = deps(home.path(), secrets.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    a.pause(true);
    drop(a);
    let (deps_a, _store) = deps(home.path(), secrets, "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    let view = a.round("t2");
    assert_eq!(view.paused, Some(PauseReason::User), "the pause was forgotten at the relaunch: {view:?}");
}

/// A nit: a second start with nothing changed — "Choose folder…" sets the folder and then asks for a
/// start, which the setting's own arm had already asked for — does not open sync again.
#[test]
fn a_second_start_with_nothing_changed_opens_nothing_again() {
    let home = tempfile::tempdir().expect("scratch");
    let (mut deps_a, _store) = deps(home.path(), keyed(), "HW-A");
    let host = Host::counting();
    deps_a.host = host.clone();
    let a = SyncService::new(deps_a);
    a.start();
    // The setting's arm asked for one, and the sync thread runs it at its next round.
    a.request_start();
    a.round("t1");
    assert_eq!(host.calls.load(Ordering::SeqCst), 1, "the second start opened the engine again");
}

// ---------------------------------------------------------------------------------------------
// The s4 re-check's suspected (a), (b), (h), and the retention ruling
// ---------------------------------------------------------------------------------------------

/// Recheck (a): a board at its cap here — 1,000 members from the other Mac, and one hidden clip of
/// this Mac's own, so the last member is left off here — loses nothing on the other Mac when it is
/// edited here: the member the cap left off is kept as the Nest has it, never taken off.
#[test]
fn a_board_cut_at_its_cap_here_loses_nothing_elsewhere_when_it_is_edited() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let board = boards::create(&store_a, "Acme").expect("a board");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    let h = capture(&store_a, "sha-hidden", "kept on this Mac");
    copied(&a, &store_a, &h);
    settle(&[&a, &b]);
    let hidden_row = clips::set_secret(&store_a, &h, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &hidden_row));
    boards::add(&store_a, &board.id, std::slice::from_ref(&h)).expect("added");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    let ids: Vec<String> = (0..boards::MAX_CLIPS_PER_BOARD).map(|n| capture(&store_b, &format!("sha-m{n:04}"), &format!("member {n}"))).collect();
    for id in &ids {
        copied(&b, &store_b, id);
    }
    boards::add(&store_b, &board.id, &ids).expect("added");
    b.record(board_changed(&store_b, &board.id).expect("reads"));
    settle(&[&b, &a, &b]);
    assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), boards::MAX_CLIPS_PER_BOARD, "the premise: the other Mac's board is full");
    boards::rename(&store_a, &board.id, "Acme Ltd").expect("renamed");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    settle(&[&a, &b]);
    assert_eq!(boards::list(&store_b).expect("lists").iter().find(|x| x.id == board.id).map(|x| x.name.clone()).as_deref(), Some("Acme Ltd"));
    assert_eq!(
        boards::clips(&store_b, &board.id).expect("reads").len(),
        boards::MAX_CLIPS_PER_BOARD,
        "a board edited here took off the other Mac the member this Mac's cap left off"
    );
}

/// Recheck (b): a board from another Mac that waits here — for a name another board here still
/// holds — is not a failure: the footer never says "Sync problem" for it.
#[test]
fn a_board_waiting_for_a_name_here_is_not_a_sync_problem() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let first = boards::create(&store_a, "Acme").expect("A's board");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let second = boards::create(&store_b, "Acme").expect("B's board, made later");
    assert!(first.id < second.id, "the premise: ids are made in order");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    for t in 0..6 {
        let view = b.round(&format!("b{t}"));
        assert!(
            !view.problems.iter().any(|p| matches!(p, Problem::ApplyFailed { .. })),
            "a board waiting for its name is reported as a failure: {view:?}"
        );
        assert_ne!(view.state, SyncState::Problem, "a wait made the footer say Sync problem: {view:?}");
        a.round(&format!("a{t}"));
    }
    let name_of = |store: &Store, id: &str| boards::list(store).expect("lists").into_iter().find(|x| x.id == id).map(|x| x.name);
    assert_eq!(name_of(&store_b, &first.id).as_deref(), Some("Acme"));
    assert_eq!(name_of(&store_b, &second.id).as_deref(), Some("Acme (2)"));
}

/// Recheck (h), ruled: follow the design (§5.2). A clip deleted while on a board and then copied
/// again here comes back to the history — and onto no board, here or on the other Mac: "a re-copy
/// after a delete is not on the board". Only ⌘Z puts it back on its boards.
#[test]
fn a_clip_copied_again_after_its_delete_is_on_no_board_anywhere() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-1", "kept on a board");
    copied(&a, &store_a, &id);
    let board = boards::create(&store_a, "Acme").expect("a board");
    boards::add(&store_a, &board.id, std::slice::from_ref(&id)).expect("added");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    settle(&[&a, &b]);
    assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1, "the premise: on the board there");
    clips::delete(&store_a, &id).expect("deleted");
    a.record(LocalChange::Deleted { hash: "sha-1".into(), at: "2026-10-28T12:00:00Z".into() });
    settle(&[&a, &b]);
    let again = crate::store::trash::revive(&store_a, "sha-1", "2026-10-28T13:00:00Z", 7, std::time::SystemTime::now())
        .expect("revives")
        .expect("the held row comes back");
    a.record(captured(&store_a, &again).expect("a clip"));
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-1").is_some(), "the re-copy did not reach the other Mac");
    assert!(boards::clips(&store_b, &board.id).expect("reads").is_empty(), "a re-copy after a delete is on the board on the other Mac");
    assert!(
        boards::synced_view(&store_a, &board.id).expect("reads").expect("live").members.is_empty(),
        "a re-copy after a delete is on the board here"
    );
}

/// The orchestrator's ruling: a clip `clipboard.purgeAfterDays` removes here — the privacy
/// retention — is deleted on the other Macs too; one the size budgets evict stays there.
#[test]
fn a_clip_the_retention_removes_here_is_deleted_elsewhere_and_one_a_size_budget_evicts_is_not() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    for (hash, text, at) in [
        ("sha-old", "copied long ago", "2026-10-01T09:00:00Z"),
        ("sha-mid", "copied last week", "2026-10-25T09:00:00Z"),
        ("sha-new", "copied today", "2026-10-29T09:00:00Z"),
    ] {
        let id = insert(&store_a, hash, text, at);
        copied(&a, &store_a, &id);
    }
    settle(&[&a, &b, &a]);
    for hash in ["sha-old", "sha-mid", "sha-new"] {
        assert!(shown(&store_b, hash).is_some(), "the premise: {hash} synced");
    }
    let now = (a.deps.clock)();
    a.deps.settings.set("clipboard.purgeAfterDays", serde_json::json!(14)).expect("set");
    let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
    let report = clips::evict_at(&store_a, &policy, now).expect("evicts");
    assert_eq!(report.by_age, 1, "the premise: the retention removed the old clip");
    a.note_evicted();
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-old").is_none(), "the retention's removal did not reach the other Mac");

    a.deps.settings.set("clipboard.purgeAfterDays", serde_json::json!(0)).expect("set");
    a.deps.settings.set("clipboard.historySize", serde_json::json!(1)).expect("set");
    let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
    let report = clips::evict_at(&store_a, &policy, now).expect("evicts");
    assert_eq!(report.by_count, 1, "the premise: the count budget evicted one");
    a.note_evicted();
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-mid").is_some(), "a size eviction here deleted the clip on the other Mac");
}

// ---------------------------------------------------------------------------------------------
// Handed over by FX-S2's re-check
// ---------------------------------------------------------------------------------------------

/// Item 1: with the backup on, a Mac alone publishes — `publishing.allowed` says so, with the
/// backup as why, and its history reaches the folder. Off again, alone, it says it does not.
#[test]
fn with_the_backup_on_a_mac_alone_publishes_and_says_why() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    let settings = deps_a.settings.clone();
    capture(&store_a, "sha-backup", "kept by the backup");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let view = a.view();
    assert_eq!((view.publishing.allowed, view.publishing.reason), (false, PublishingReason::OneMac), "{view:?}");
    let folder = a.folder().0.expect("a folder");
    assert_eq!(files_named(&folder.join("devices"), "log-"), 0, "the premise: nothing uploaded alone");

    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    a.request_start();
    for t in ["t2", "t3", "t4"] {
        a.round(t);
    }
    let view = a.view();
    assert_eq!((view.publishing.allowed, view.publishing.reason), (true, PublishingReason::Backup), "{view:?}");
    assert!(files_named(&folder.join("devices"), "log-") > 0, "the backup uploaded nothing");
    assert_eq!(view.state, SyncState::Synced, "{view:?}");
}

/// A long history, written straight into the store: `n` clips, each with its text, each copied a
/// second after the one before — as a history is, so a page of it in copy order reads its own rows
/// and no more.
fn long_history(store: &Store, n: usize) {
    let template = capture(store, "sha-template", "one clip of a long history");
    let conn = store.conn();
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(clips)")
        .expect("reads")
        .query_map([], |r| r.get::<_, String>(1))
        .expect("reads")
        .map(|c| c.expect("a column"))
        .collect();
    let picked: Vec<String> = columns
        .iter()
        .map(|c| match c.as_str() {
            "id" => "printf('bulk-%06d', seq.n)".to_owned(),
            "hash" => "printf('sha-bulk-%06d', seq.n)".to_owned(),
            "last_copied_at" => {
                "printf('2026-10-%02dT%02d:%02d:%02d.000Z', 1 + seq.n / 86400, (seq.n / 3600) % 24, (seq.n / 60) % 60, seq.n % 60)".to_owned()
            }
            other => format!("clips.{other}"),
        })
        .collect();
    let seq = format!("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < {n})");
    conn.execute(
        &format!("{seq} INSERT INTO clips ({}) SELECT {} FROM seq, clips WHERE clips.id = ?1", columns.join(", "), picked.join(", ")),
        [&template],
    )
    .expect("writes the history");
    conn.execute(
        &format!(
            "{seq} INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size)
             SELECT printf('bulk-%06d', seq.n), uti, inline_blob, byte_size FROM seq, clip_flavors WHERE clip_id = ?1"
        ),
        [&template],
    )
    .expect("writes the flavours");
}

/// What a store's connection runs, counted: SQLite's virtual-machine steps, through the progress
/// handler — the store's reads of the history, which a seed of the whole of it would multiply.
fn count_steps(store: &Store) -> Arc<AtomicUsize> {
    let steps = Arc::new(AtomicUsize::new(0));
    let counter = steps.clone();
    store.conn().progress_handler(
        1,
        Some(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            false
        }),
    );
    steps
}

/// Item 3: "Show recovery code" on a Mac with no key and a long history made the key, then seeded
/// the whole history holding the service's lock — 21 s at 10,000 clips, 27 s at 50,000 — and the
/// status waited on it. Now the code comes after at most one round that queues at most a page of
/// the history: alone, nothing is seeded (ruling 1); with the backup on, a page a round on the sync
/// thread. BOUNDED IN COUNTS, never in time (COMMON.md rule 4; the 1 s bound this test had failed
/// once on a loaded Mac, and twice on the EC2 pool's older tree — the final round's L16): at 2,000
/// clips and at 10,000, the start, the code and a round queue at most two pages, and what they read
/// on the store's connection grows with the history less than half as fast as ONE count of the
/// hidden clips would there — which they no longer make there at all (the final round's L6: the
/// count is on a connection of its own). And the status, asked from another thread while a round
/// holds the engine, answers at once with the view composed last: it reads nothing of the store
/// and waits for no lock the round holds (a barrier, not a clock: the holder lets go only after the
/// answer, or after a minute, and then says it waited).
#[test]
fn show_recovery_code_with_a_long_history_is_bounded_and_never_blocks_the_status() {
    // (what the start, the code and a round read of the store; what one count of the hidden clips
    // on the store's connection reads; how many changes are left queued)
    let measure = |clips: usize, backup: bool| -> (usize, usize, i64) {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let db = deps_a.db_path.clone();
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(backup)).expect("set");
        long_history(&store_a, clips);
        let steps = count_steps(&store_a);
        let _ = hidden_count_on(&store_a.conn());
        let one_count = steps.swap(0, Ordering::SeqCst);
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("a code");
        a.round("t1");
        let read = steps.load(Ordering::SeqCst);
        store_a.conn().progress_handler(0, None::<fn() -> bool>);
        let queued: i64 = rusqlite::Connection::open(&db)
            .expect("db")
            .query_row("SELECT (SELECT COUNT(*) FROM sync_intents) + (SELECT COUNT(*) FROM sync_outbox)", [], |r| r.get(0))
            .expect("counts");
        (read, one_count, queued)
    };
    for backup in [false, true] {
        let (small, small_count, small_queued) = measure(2_000, backup);
        let (large, large_count, large_queued) = measure(10_000, backup);
        for (clips, queued) in [(2_000, small_queued), (10_000, large_queued)] {
            assert!(queued <= 2 * SEED_PAGE as i64 + 2, "backup {backup}: the code queued {queued} changes of a {clips}-clip history at once");
        }
        let grown = large.saturating_sub(small);
        let counts_grown = large_count.saturating_sub(small_count);
        assert!(counts_grown > 0, "the premise: a count of the hidden clips reads more of a longer history");
        // Alone, nothing in proportion to the history is read on the store's connection. With the
        // backup on, the reconcile's first page orders the live clips to find itself — no index
        // holds them by time alone, so that is one reading of the history (`reconcile_page`) — and
        // nothing more: a count of the hidden clips there as well would be a second.
        let bound = if backup { counts_grown + counts_grown / 2 } else { counts_grown / 2 };
        assert!(
            grown <= bound,
            "backup {backup}: the start, the code and a round read {small} steps of a 2,000-clip history and {large} of a \
             10,000-clip one on the store's connection — {grown} more, where one count of the hidden clips there reads \
             {counts_grown} more"
        );
    }

    // While a round holds the engine, the status is what was composed last, and costs nothing.
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    long_history(&store_a, 2_000);
    let a = SyncService::new(deps_a);
    a.start();
    let composed = a.round("t1");
    let steps = count_steps(&store_a);
    let (held_tx, held_rx) = mpsc::channel::<()>();
    let (answered_tx, answered_rx) = mpsc::channel::<()>();
    let held_by = &a;
    let (asked, waited) = std::thread::scope(|s| {
        let round = s.spawn(move || {
            let _round = lock(&held_by.inner);
            held_tx.send(()).expect("held");
            // Let go once the status has answered — or, if it waits for this lock, after a minute,
            // and say so.
            answered_rx.recv_timeout(std::time::Duration::from_secs(60)).is_err()
        });
        held_rx.recv().expect("the round holds the engine");
        let asked = a.view();
        let _ = answered_tx.send(());
        (asked, round.join().expect("the round"))
    });
    store_a.conn().progress_handler(0, None::<fn() -> bool>);
    assert!(!waited, "the status waited for the round that held the engine");
    assert_eq!(asked, composed, "the status asked during a round is not the view composed last");
    assert_eq!(steps.load(Ordering::SeqCst), 0, "the status read the history while a round held the engine");
}

/// Item 5: "A Mac was lost…" with an erase the other Macs were never told of standing. The erase
/// goes into the new synced copy FIRST, so the Mac that remains, joining it with the erased clip,
/// erases its own copy and seeds none of it back — neither to the Mac that erased nor to itself.
/// A clip copied there since the erase stays.
#[test]
fn a_lost_mac_carries_an_unsent_erase_into_the_new_copy_first() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let settings_a = deps_a.settings.clone();
    capture(&store_a, "sha-erased", "erased on Studio, told to nobody");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("code")).expect("joins");
    settle(&[&b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_some(), "the premise: synced");

    // The erase, while the folder's drive is unplugged and the Keychain refuses: not sent.
    settings_a.set(FOLDER_KEY, serde_json::json!(home.path().join("Unplugged/Dibs Sync").to_string_lossy())).expect("set");
    secrets_a.refuse_reads(true);
    a.start();
    crate::store::trash::forget_everything(&store_a).expect("erases");
    a.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "Studio".into() });
    assert!(a.view().problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "the premise: the erase was not sent");
    secrets_a.refuse_reads(false);
    settings_a.set(FOLDER_KEY, serde_json::json!("")).expect("set");
    a.start();
    // A clip the remaining Mac copies after the erase: a copy after it, which stays.
    let later = insert(&store_b, "sha-later", "copied on Air after the erase", "2026-10-28T13:00:00Z");
    copied(&b, &store_b, &later);

    // A Mac was lost: a new copy, and the remaining Mac joins it.
    a.lost_mac("2026-10-28T14:00:00Z").expect("starts again");
    b.round("t2");
    b.join(&a.recovery_code().expect("the new code")).expect("joins the new copy");
    settle(&[&b, &a, &b, &a]);
    assert!(shown(&store_a, "sha-erased").is_none(), "the remaining Mac brought the erased clip back to the Mac that erased it");
    assert!(shown(&store_b, "sha-erased").is_none(), "the remaining Mac kept the erased clip");
    assert!(shown(&store_a, "sha-later").is_some(), "a copy made after the erase did not reach the new copy");
    assert!(!a.view().problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "{:?}", a.view());
}

// ---------------------------------------------------------------------------------------------
// The re-check of FX-S1 (rc-s1): what it tried to break
// ---------------------------------------------------------------------------------------------

/// Every sync file in `folder` that opens under `key`, by its key in the folder: what anyone holding
/// the recovery code could read there.
fn opened(folder: &Path, key: &NestKey) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if let (Ok(rel), Ok(bytes)) = (path.strip_prefix(root), std::fs::read(&path)) {
                out.push((rel.to_string_lossy().replace('\\', "/"), bytes));
            }
        }
    }
    let mut files = Vec::new();
    walk(folder, folder, &mut files);
    files.into_iter().filter_map(|(object, bytes)| crypto::open(key, &object, &bytes).ok().map(|plain| (object, plain))).collect()
}

/// Whether `plain` holds `text`, as it is or as hex (an inline flavour travels as hex).
fn carries(plain: &[u8], text: &str) -> bool {
    let has = |needle: &[u8]| plain.windows(needle.len()).any(|w| w == needle);
    has(text.as_bytes()) || has(hex::encode(text).as_bytes())
}

/// Upgrade #10, re-checked: safe mode queues nothing (sync does not run), so what the user hides
/// meanwhile is told by the reconcile of the next start that runs, as one after sync was off is.
/// Without it, a clip hidden in safe mode stays shown on the other Mac for good.
#[test]
fn a_clip_hidden_in_safe_mode_is_hidden_on_the_other_mac_once_the_settings_are_read_again() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = Arc::new(MemorySyncSecrets::new());
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let id = capture(&store_a, "sha-safe", "hidden while the settings could not be read");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b, &a]);
    assert!(shown(&store_b, "sha-safe").is_some_and(|c| !clips::is_secret(&c)), "the premise: shown on the other Mac");
    drop(a);

    // A launch that cannot read settings.json: safe mode. The user hides the clip.
    let settings_file = support(home.path(), "HW-A").join("settings.json");
    std::fs::write(&settings_file, b"{ this is not json").expect("a damaged settings file");
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    assert!(deps_a.settings.unreadable().is_some(), "the premise: safe mode");
    let a = SyncService::new(deps_a);
    a.start();
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    a.round("t1");
    drop(a);

    // The user puts a readable settings file back; the next launch reads it, sync on.
    std::fs::write(&settings_file, b"{}").expect("readable settings");
    let (deps_a, _store_a) = deps(home.path(), secrets_a, "HW-A");
    assert!(deps_a.settings.unreadable().is_none(), "the premise: read again");
    let a = SyncService::new(deps_a);
    a.start();
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-safe").is_some_and(|c| clips::is_secret(&c)), "a clip hidden in safe mode is still shown on the other Mac");
}

/// Security #2 and upgrade #3(c), together: a copy queued, then sync turned off before a round
/// stamped it, then the clip hidden — off, the hide is not queued. The reconcile that turning sync
/// on runs seeds the clip hidden, and must take back the copy still queued from before: the text of
/// a clip hidden before it ever synced never reaches the folder.
#[test]
fn a_clip_hidden_while_sync_was_off_never_leaves_with_the_copy_queued_before() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-queued", "sk-live-QUEUED-BEFORE-OFF");
    copied(&a, &store_a, &id);
    a.set_enabled(false).expect("off");
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    let key = a.deps.secrets.load_key().expect("reads").expect("a key");
    let folder = a.folder().0.expect("a folder");
    let files = opened(&folder, &key);
    assert!(!files.is_empty(), "the premise: the folder holds sync files");
    for (object, plain) in files {
        assert!(!carries(&plain, "sk-live-QUEUED-BEFORE-OFF"), "{object} carries the text of a clip hidden while sync was off");
    }
    if let Some(there) = shown(&store_b, "sha-queued") {
        assert!(clips::is_secret(&there), "the other Mac shows a clip hidden here");
    }
}

/// F5-1: a clip hidden here before it ever synced — so its hide, its name and its letter were told
/// to nobody — and then copied on the other Mac too (by hand, or by Universal Clipboard, which puts
/// this Mac's copy on the other Mac's pasteboard). The other Mac's record lands on this Mac's row:
/// it stays hidden here, pinned, named and lettered as it was, and its hide is told now that the
/// Nest knows the clip, so the other Mac's copy is hidden too. Before, the record showed it here —
/// its text back in the list and the search index, where Ask's look-ups read — and took off its
/// pin, name and letter, so eviction could delete it.
#[test]
fn a_clip_hidden_here_before_it_synced_stays_hidden_when_the_other_mac_copies_the_same_text() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-token", "sk-live-HIDDEN-ON-A");
    copied(&a, &store_a, &id);
    let named = clips::set_label(&store_a, &id, Some("prod key")).expect("names").expect("a row");
    a.record(renamed(&named));
    let lettered = clips::set_alias(&store_a, &id, Some("k")).expect("letters").expect("a row");
    a.record(aliased(&lettered));
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-token").is_none(), "the premise: a clip hidden before it synced never left");

    let theirs = capture(&store_b, "sha-token", "sk-live-HIDDEN-ON-A");
    copied(&b, &store_b, &theirs);
    settle(&[&a, &b]);
    let here = shown(&store_a, "sha-token").expect("still here");
    assert!(clips::is_secret(&here), "the other Mac's copy showed a clip hidden here");
    assert!(!here.preview_text.contains("sk-live"), "the list draws the hidden clip's text");
    assert!(here.pinned, "the clip hidden here was unpinned, so eviction can delete it");
    assert_eq!(here.meta.get(clips::META_LABEL_KEY).and_then(serde_json::Value::as_str), Some("prod key"), "its name went");
    assert_eq!(here.pin_alias.as_deref(), Some("k"), "its letter went");
    let there = shown(&store_b, "sha-token").expect("the other Mac's own copy");
    assert!(clips::is_secret(&there), "the hide made here never reached the other Mac");
    assert_ne!(there.meta.get(clips::META_LABEL_KEY).and_then(serde_json::Value::as_str), Some("prod key"), "the name given here left");
    assert_ne!(there.pin_alias.as_deref(), Some("k"), "the letter given here left");
}

/// F5-1's other half: a clip hidden here and told, then shown again on the other Mac — after the
/// hide this Mac applied — is shown here too, as a snippet is. What keeps a hide made here is a
/// hide this Mac never applied, never one the Nest has since undone.
#[test]
fn a_clip_shown_again_on_the_other_mac_after_its_hide_is_shown_here_too() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-shown", "hidden, then shown again");
    copied(&a, &store_a, &id);
    settle(&[&a, &b]);
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    settle(&[&a, &b]);
    let there = shown(&store_b, "sha-shown").expect("there");
    assert!(clips::is_secret(&there), "the premise: hidden on the other Mac");
    let row = clips::set_secret(&store_b, &there.id, false).expect("shows").expect("a row");
    b.record(hidden(&store_b, &row));
    settle(&[&a, &b]);
    let here = shown(&store_a, "sha-shown").expect("here");
    assert!(!clips::is_secret(&here), "shown again on the other Mac, still hidden here");
    assert_eq!(here.preview_text, "hidden, then shown again");
    assert!(shown(&store_b, "sha-shown").is_some_and(|c| !clips::is_secret(&c)), "the show on the other Mac was undone");
}

/// A row an import added, as `capture::pipeline`'s import records it: its meta names the batch
/// "Undo this import" finds it by, and its dates are the other app's.
fn imported_row(store: &Store, hash: &str, text: &str, batch: &str) -> String {
    let id = clips::new_id();
    clips::insert(
        store,
        &clips::NewClip {
            id: id.clone(),
            kind: crate::contracts::ClipKind::Text,
            hash: hash.into(),
            preview_text: text.into(),
            source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
            meta: serde_json::json!({ "imported": { "from": "maccy", "batch": batch } }),
            flavors: vec![clips::NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()) }],
            copied_at: "2026-09-01T09:00:00Z".into(),
        },
    )
    .expect("inserts");
    id
}

/// F5-2: an import is an old history, never a copy made now. A clip the other Mac deleted — or
/// erased with Erase everything — and since gone from this Mac's delete window too, which S-IMP's
/// rule (d) alone would keep out, comes back here with an import of Maccy's history: it must not
/// come back on the other Mac. Told as a copy, it was stamped above the tombstone and shown there
/// again; told as a plain seed it would be too, since this Mac applied that delete.
#[test]
fn an_imported_clip_the_other_mac_deleted_or_erased_stays_gone_there() {
    for erase in [false, true] {
        let home = tempfile::tempdir().expect("scratch");
        let (a, store_a, b, store_b) = pair(home.path());
        let id = capture(&store_b, "sha-gone", "sk-live-DELETED-ON-B");
        copied(&b, &store_b, &id);
        settle(&[&a, &b]);
        assert!(shown(&store_a, "sha-gone").is_some(), "the premise: it reached this Mac");
        if erase {
            crate::store::trash::forget_everything(&store_b).expect("erases");
            b.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "HW-B".into() });
        } else {
            clips::delete(&store_b, &id).expect("deleted");
            b.record(LocalChange::Deleted { hash: "sha-gone".into(), at: "2026-10-28T12:00:00Z".into() });
        }
        settle(&[&a, &b]);
        assert!(shown(&store_a, "sha-gone").is_none(), "the premise: gone here too");
        crate::store::trash::erase_window(&store_a).expect("past the delete window");

        let imported = imported_row(&store_a, "sha-gone", "sk-live-DELETED-ON-B", "batch-1");
        a.record_imported(&[imported]);
        settle(&[&a, &b]);
        let what = if erase { "erased" } else { "deleted" };
        assert!(shown(&store_a, "sha-gone").is_some(), "the premise: imported here");
        assert!(shown(&store_b, "sha-gone").is_none(), "an import here brought back on the other Mac a clip it {what}");
    }
}

/// F5-2's mirror: "Undo this import" takes off the other Mac only what the import brought it. A
/// clip the other Mac copied itself, and this Mac had let go (evicted, which tells nothing), comes
/// back with the import; undone, it stays on the other Mac. So does one the import brought that the
/// other Mac then copied again — its row there took the import's id, so only its count of copies
/// says it is the other Mac's too. A clip only the import brought goes from both, and one imported
/// and undone before any round never reaches the other Mac at all.
#[test]
fn undoing_an_import_deletes_on_the_other_mac_only_what_the_import_brought_it() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let theirs = capture(&store_b, "sha-theirs", "copied on the other Mac");
    copied(&b, &store_b, &theirs);
    settle(&[&a, &b]);
    assert!(shown(&store_a, "sha-theirs").is_some(), "the premise: it reached this Mac");
    crate::store::trash::erase_now(&store_a, "sha-theirs").expect("evicted here, told to nobody");

    let batch = "batch-undo";
    let rows = [
        imported_row(&store_a, "sha-theirs", "copied on the other Mac", batch),
        imported_row(&store_a, "sha-only-import", "only in Maccy", batch),
        imported_row(&store_a, "sha-copied-again", "imported, then copied on the other Mac", batch),
    ];
    a.record_imported(&rows);
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-only-import").is_some(), "the premise: the import reached the other Mac");
    let again = shown(&store_b, "sha-copied-again").expect("the premise: the import reached the other Mac");
    assert_eq!(again.id, rows[2], "the premise: the other Mac's row took the import's id");
    copied(&b, &store_b, &again.id);
    settle(&[&a, &b]);
    let late = imported_row(&store_a, "sha-never-sent", "imported and undone at once", batch);
    a.record_imported(std::slice::from_ref(&late));

    let (discarded, _) = crate::store::transfer::undo_import(&store_a, batch, std::time::SystemTime::now()).expect("undoes");
    let ids: Vec<String> = discarded.removed_ids().cloned().collect();
    assert_eq!(ids.len(), 4, "the premise: the undo took the four rows");
    a.record_import_undone(rows_of(&store_a, &ids), "2026-10-28T12:30:00Z");
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-theirs").is_some(), "undoing an import here deleted the other Mac's own copy");
    assert!(shown(&store_b, "sha-copied-again").is_some(), "undoing an import here deleted a clip the other Mac copied since");
    assert!(shown(&store_b, "sha-only-import").is_none(), "undoing an import left what it brought on the other Mac");
    assert!(shown(&store_b, "sha-never-sent").is_none(), "a clip imported and undone before a round reached the other Mac");
    for hash in ["sha-theirs", "sha-only-import", "sha-copied-again", "sha-never-sent"] {
        assert!(shown(&store_a, hash).is_none(), "{hash} came back here");
    }
}

/// Upgrade #3(c), with a delete: a copy queued, sync turned off before a round stamped it, then the
/// clip deleted. The reconcile that turning sync on runs must take back the copy still queued:
/// otherwise it is published after the delete and the other Mac shows a clip deleted here.
#[test]
fn a_clip_deleted_while_sync_was_off_never_reaches_the_other_mac_with_the_copy_queued_before() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-gone", "deleted while sync was off");
    copied(&a, &store_a, &id);
    a.set_enabled(false).expect("off");
    clips::delete(&store_a, &id).expect("deleted");
    a.record(LocalChange::Deleted { hash: "sha-gone".into(), at: "2026-10-28T12:00:00Z".into() });
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-gone").is_none(), "a clip deleted while sync was off reached the other Mac");
    assert!(shown(&store_a, "sha-gone").is_none(), "a clip deleted while sync was off came back here");
}

/// Upgrade #6, a stop half-way: the reconcile's cursor is saved with each page, so a quit between
/// pages resumes where it stopped — the next launch reads on from the last page saved, not from the
/// start of the history — and all of it arrives.
#[test]
fn a_seed_stopped_half_way_resumes_where_it_stopped() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let secrets_b = Arc::new(MemorySyncSecrets::new());
    let (deps_b, store_b) = deps(home.path(), secrets_b.clone(), "HW-B");
    long_history(&store_b, 3 * SEED_PAGE);
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    b.round("b0");
    let cursor = |b: &SyncService| b.stored_state(RECONCILE).and_then(|s| serde_json::from_str::<Reconcile>(&s).ok());
    let stopped = cursor(&b).expect("the premise: the seed is under way");
    assert_eq!(stopped.phase, Phase::Clips, "the premise: stopped among the clips");
    let (after_at, _) = stopped.after.clone().expect("the premise: a page was saved");
    let done: i64 = store_b
        .conn()
        .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL AND last_copied_at <= ?1", [&after_at], |r| r.get(0))
        .expect("counts");
    assert!(done >= SEED_PAGE as i64, "the premise: at least a page was done, {done}");
    drop(b);

    // Quit between pages; the next launch.
    let (deps_b, _store_b) = deps(home.path(), secrets_b, "HW-B");
    let b = SyncService::new(deps_b);
    b.start();
    assert_eq!(cursor(&b), Some(stopped), "the next start began the seed again instead of resuming it");
    for t in 0..8 {
        b.round(&format!("b{}", t + 1));
        a.round(&format!("a{t}"));
    }
    settle(&[&b, &a]);
    let arrived: i64 = store_a.conn().query_row("SELECT COUNT(*) FROM clips WHERE hash LIKE 'sha-bulk-%'", [], |r| r.get(0)).expect("counts");
    assert_eq!(arrived as usize, 3 * SEED_PAGE, "not all of the seed arrived");
}

/// The orchestrator's ruling 6, from rc-s1's evidence (b31ffe85, ignored until the final round's L1):
/// with `sync.backup` on, a Mac alone put its history in the folder. Turned off again, the Mac is
/// alone — but its copy is still there, so what it erases is still told there, and a Mac that joins
/// later never shows a clip erased here since. Before, it told the folder nothing, and the Erase
/// sheet said "nothing from your history has left it: the erase is this Mac's alone".
#[test]
fn evidence_a_clip_erased_after_the_backup_was_turned_off_reaches_a_mac_that_joins_later() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    capture(&store_a, "sha-backed-up", "kept by the backup, erased after it was turned off");
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2", "t3"] {
        a.round(t);
    }
    let folder = a.folder().0.expect("a folder");
    assert!(files_named(&folder.join("devices"), "log-") > 0, "the premise: the backup is in the folder");
    settings.set(BACKUP_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    a.round("t4");
    assert!(!a.view().publishing.allowed, "the premise: alone, the backup off");
    crate::store::trash::forget_everything(&store_a).expect("erases");
    a.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "Studio".into() });
    a.round("t5");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&b, &a, &b, &a]);
    assert!(shown(&store_b, "sha-backed-up").is_none(), "a clip erased here after the backup was turned off is shown on a Mac that joined later");
}

/// Upgrade #3(c), boards and snippets: one made — its change queued — and deleted before a round
/// stamped it, with sync turned off in between. The reconcile that turning sync on runs must take
/// back what is still queued for it: published, it puts a board or a snippet deleted here on the
/// other Mac, and back on this one.
#[test]
fn a_board_and_a_snippet_deleted_while_sync_was_off_never_reach_the_other_mac_from_the_queue() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let board = boards::create(&store_a, "Deleted while off").expect("a board");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    let snippet = snippets::create(&store_a, "gone", "deleted while sync was off").expect("a snippet");
    a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
    a.set_enabled(false).expect("off");
    boards::delete(&store_a, &board.id, std::time::SystemTime::now()).expect("deleted");
    snippets::delete(&store_a, &snippet.id, std::time::SystemTime::now()).expect("deleted");
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    for (store, mac) in [(&store_b, "the other Mac"), (&store_a, "this Mac")] {
        assert!(!boards::list(store).expect("lists").iter().any(|x| x.id == board.id), "a board deleted while sync was off is on {mac}");
        assert!(snippets::get(store, &snippet.id).expect("reads").is_none(), "a snippet deleted while sync was off is on {mac}");
    }
}

/// Owner ruling 1, after "A Mac was lost…": the new synced copy has this Mac alone in it, so from the
/// moment the old copy is retired this Mac does not listen as if another Mac were in the new one —
/// not even while the new copy cannot start yet (here another Nest's file is in the folder). Before,
/// it went on queueing every copy for the new copy, where the carried erase's round, which publishes
/// alone, would take them out with it.
#[test]
fn after_a_mac_was_lost_this_mac_is_alone_in_the_new_copy_even_before_it_starts() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _b, _store_b) = pair(home.path());
    assert!(a.listening(), "the premise: two Macs, so this one publishes");
    // A plausible registry of another key — exactly as long as its header says — which the new
    // copy's start stops at.
    let folder = a.folder().0.expect("a folder");
    let other = NestKey::generate().expect("random");
    let planted = folder.join(keys::registry_key(&derive_device_id("HW-PLANTED", &other)));
    let mut bytes = crypto::MAGIC.to_vec();
    bytes.extend_from_slice(&other.key_id().0);
    bytes.resize(crypto::HEADER_BYTES - 8, 7);
    bytes.extend_from_slice(&136u64.to_le_bytes());
    let whole = crypto::declared_sealed_len(&bytes).expect("a header that declares a length");
    bytes.resize(whole as usize, 9);
    std::fs::create_dir_all(planted.parent().expect("in its device folder")).expect("mkdir");
    std::fs::write(&planted, bytes).expect("planted");
    let stopped = owners_of(&folder, &PlainFolder, None, &BTreeSet::new()).expect("reads owners");
    assert!(stopped.others.contains(&other.key_id()), "the premise: the planted registry is another synced copy's, plausibly");
    a.lost_mac("2026-10-28T14:00:00Z").expect("starts again");
    assert_eq!(a.view().notice_kind, Some(NoticeKind::AnotherMac), "the premise: the new copy's start stopped: {:?}", a.view());
    assert!(!a.listening(), "alone in the new synced copy, this Mac listens as if another Mac were in it: {:?}", a.view());
}

/// Security #6 under a long history: a seed waits while another Mac's later file is still in
/// iCloud — it may hold the delete of a clip this history still has — and the wait is bounded by
/// how many rounds the file is asked for (`engine::Config::download_polls`). A round that leaves the
/// seed waiting must not ask for the next one at once: the loop then ran rounds back to back — the
/// reconcile's pages and the waiting seed each asking for more — and the file's asks were used up
/// in seconds, so the seed was stamped above a delete still on its way.
#[test]
fn a_seed_that_waits_for_another_macs_late_file_does_not_run_the_rounds_back_to_back() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = Arc::new(MemorySyncSecrets::new());
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t0");
    let cloud = Arc::new(FakeCloud::new());
    let (mut deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    deps_b.icloud = cloud.clone();
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b, &a, &b]);

    // A's next file, which iCloud has not brought to B.
    let id = capture(&store_a, "sha-late", "in a file the other Mac has not downloaded");
    copied(&a, &store_a, &id);
    a.round("t1");
    let key = secrets_a.load_key().expect("reads").expect("a key");
    let a_dir = a.folder().0.expect("a folder").join(keys::device_prefix(&derive_device_id("HW-A", &key)));
    let latest = std::fs::read_dir(&a_dir)
        .expect("A's files")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("log-")))
        .max()
        .expect("A's latest file");
    cloud.evict(&latest, u32::MAX);

    // B seeds more than a page of clips the Nest never had (a history from before, a reseed).
    long_history(&store_b, SEED_PAGE + 1);
    b.mark_reconcile();
    *lock(&b.nudge.0) = false;
    b.round("t2");
    let stamped = lock(&b.inner).running.as_ref().map(|r| r.engine.lattice().hashes.contains_key("sha-bulk-000001"));
    assert_eq!(stamped, Some(false), "the premise: the seed waits for the other Mac's file");
    assert!(!*lock(&b.nudge.0), "a round that left the seed waiting for another Mac's file asked for the next round at once");
}

/// Upgrade #7 with re-check h: ⌘Z of a Clear puts each clip back on the boards that kept its
/// membership, and tells each such board ONCE. It was told once for every clip of it that came
/// back, each time read whole again — a full board's ⌘Z read a thousand boards' worth. Bounded as a
/// ratio: four times the clips back on one board cost about four times as much, not sixteen.
#[test]
fn an_undo_of_a_clear_tells_each_board_once_however_many_of_its_clips_came_back() {
    let steps_for = |n: usize| -> usize {
        let home = tempfile::tempdir().expect("scratch");
        let (a, store_a, b, _store_b) = pair(home.path());
        let board = boards::create(&store_a, "Acme").expect("a board");
        let ids: Vec<String> = (0..n).map(|i| capture(&store_a, &format!("sha-b{i:04}"), &format!("on the board, {i}"))).collect();
        for id in &ids {
            copied(&a, &store_a, id);
        }
        boards::add(&store_a, &board.id, &ids).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        settle(&[&a, &b]);
        let hashes = live_hashes(&store_a);
        let report = clips::clear(&store_a, false).expect("clears");
        a.record_deletes(report.removed_ids().filter_map(|id| hashes.get(id).cloned()).collect(), "t1");
        settle(&[&a, &b]);
        let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
        let undone = crate::store::trash::undo(&store_a, crate::store::trash::keep_days(&a.deps.settings), &policy, std::time::SystemTime::now())
            .expect("undoes");
        assert_eq!(undone.restored_count, n, "the premise: the undo put every clip back");
        let changes = undone_changes(&store_a, &undone);
        let steps = count_steps(&store_a);
        a.record_restored(changes);
        store_a.conn().progress_handler(0, None::<fn() -> bool>);
        steps.load(Ordering::SeqCst)
    };
    let (small, large) = (steps_for(100), steps_for(400));
    assert!(large <= 6 * small, "telling the undo read {small} steps of the store for a board of 100 clips put back, and {large} for one of 400");
}

// ---------------------------------------------------------------------------------------------
// The final round (ff2-life): the sync lifecycle and the service, L1–L15
// ---------------------------------------------------------------------------------------------

/// A Keychain whose reads are counted: how often a start, a round or a verb asked it.
struct CountingSecrets {
    inner: Arc<MemorySyncSecrets>,
    loads: AtomicUsize,
}

impl CountingSecrets {
    fn over(inner: Arc<MemorySyncSecrets>) -> Arc<Self> {
        Arc::new(Self { inner, loads: AtomicUsize::new(0) })
    }

    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }
}

impl SyncSecrets for CountingSecrets {
    fn load_key(&self) -> Result<Option<NestKey>, SyncError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.inner.load_key()
    }
    fn store_key(&self, key: &NestKey) -> Result<crate::sync::KeyStorage, SyncError> {
        self.inner.store_key(key)
    }
    fn delete_key(&self) -> Result<(), SyncError> {
        self.inner.delete_key()
    }
}

/// A wall clock a test moves, in seconds from 2026-10-28.
fn movable_clock() -> (Arc<std::sync::atomic::AtomicU64>, Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>) {
    let at = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let read = at.clone();
    let clock = Arc::new(move || std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_793_318_400 + read.load(Ordering::SeqCst)));
    (at, clock)
}

/// Hard-deletes a clip as an eviction does — no row held for ⌘Z, so no reconcile can tell it — and
/// tells sync the user's delete, as the delete hook does.
fn deleted_for_good(mac: &SyncService, store: &Store, hash: &str) {
    store.conn().execute("DELETE FROM clips WHERE hash = ?1", [hash]).expect("deletes");
    mac.record_deletes(vec![hash.to_owned()], "2026-10-28T12:30:00Z");
}

/// L1, the orchestrator's ruling 6: a Mac alone whose backup put its history in the folder, the
/// backup then turned off, keeps telling the folder what it REMOVES — a delete, a hide — and
/// nothing new: a clip copied after the backup was turned off, even one queued just before, never
/// reaches the folder, while a Mac that joins later never shows what was deleted or hidden here.
#[test]
fn with_the_backup_turned_off_removals_still_reach_the_folder_and_nothing_new_does() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets.clone(), "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    let gone = capture(&store_a, "sha-gone", "backed up, deleted for good after the backup was turned off");
    let hid = capture(&store_a, "sha-hid", "sk-live-BACKED-UP-THEN-HIDDEN");
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2", "t3"] {
        a.round(t);
    }
    let _ = gone;
    let folder = a.folder().0.expect("a folder");
    let key = secrets.load_key().expect("reads").expect("a key");
    assert!(opened(&folder, &key).iter().any(|(_, p)| carries(p, "sk-live-BACKED-UP-THEN-HIDDEN")), "the premise: backed up");
    // Copied just before the backup is turned off: queued, not yet sent.
    let early = capture(&store_a, "sha-early", "QUEUED-BEFORE-THE-BACKUP-WENT-OFF");
    copied(&a, &store_a, &early);
    settings.set(BACKUP_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    a.round("t4");
    let view = a.view();
    assert!(!view.publishing.allowed && view.publishing.copy_in_folder, "the premise: alone, the copy kept: {view:?}");
    // After: one copied, one deleted for good, one hidden.
    let late = capture(&store_a, "sha-late", "COPIED-AFTER-THE-BACKUP-WENT-OFF");
    copied(&a, &store_a, &late);
    deleted_for_good(&a, &store_a, "sha-gone");
    let row = clips::set_secret(&store_a, &hid, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    for t in ["t5", "t6"] {
        a.round(t);
    }
    let sent = opened(&folder, &key);
    for text in ["QUEUED-BEFORE-THE-BACKUP-WENT-OFF", "COPIED-AFTER-THE-BACKUP-WENT-OFF"] {
        assert!(!sent.iter().any(|(_, p)| carries(p, text)), "{text} reached the folder with the backup off and no other Mac");
    }
    // A Mac that joins later: what was removed here is removed there.
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&b, &a, &b, &a]);
    assert!(shown(&store_b, "sha-gone").is_none(), "a clip deleted here after the backup was turned off is shown on a Mac that joined later");
    assert!(shown(&store_b, "sha-hid").is_none_or(|c| clips::is_secret(&c)), "a clip hidden here after the backup was turned off is shown on a Mac that joined later");
}

/// L1, ruling 6's sheet: "Remove the copy" retires the backup's copy in the folder — its files, and
/// the key that unlocks them — and leaves sync on and Ready, the history untouched. The old code
/// opens nothing any more; nothing of the history is left to read in the folder.
#[test]
fn removing_the_backups_copy_leaves_sync_ready_and_nothing_to_read_in_the_folder() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets.clone(), "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    capture(&store_a, "sha-kept", "in the backup, then removed from the folder");
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2"] {
        a.round(t);
    }
    let folder = a.folder().0.expect("a folder");
    let old_code = a.recovery_code().expect("the code");
    let old = secrets.load_key().expect("reads").expect("a key");
    settings.set(BACKUP_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    a.round("t3");
    let view = a.remove_copy("2026-10-28T13:00:00Z").expect("removes the copy");
    assert!(view.enabled && view.notice_kind == Some(NoticeKind::Ready) && view.has_key == Some(false), "{view:?}");
    assert!(!view.publishing.copy_in_folder, "{view:?}");
    assert_eq!(files_named(&folder.join("devices"), "log-"), 0, "the backup's segments are still in the folder");
    assert!(opened(&folder, &old).iter().all(|(_, p)| !carries(p, "in the backup, then removed")), "the history can still be read in the folder");
    assert!(shown(&store_a, "sha-kept").is_some(), "removing the copy took the history here");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    assert!(b.join(&old_code).is_err(), "the removed copy's code still opens something");
}

/// L1: the copy is refused where another Mac syncs with this one — it is theirs too.
#[test]
fn removing_the_copy_is_refused_where_another_mac_syncs() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _b, _store_b) = pair(home.path());
    let refused = a.remove_copy("t9").expect_err("refused");
    assert!(refused.contains("Erase synced data"), "{refused}");
}

/// L2: a Keychain that refuses the key — a locked one asks the user for its password each time it
/// is read — is not read every round: after a minute, then two, four…; "Sync now" asks at once.
/// Counted, on the process's clock (moved on by the test), never the wall clock: one set back an
/// hour does not make the wait an hour longer (the re-check's #26, L10).
#[test]
fn a_keychain_that_refuses_is_asked_again_after_a_wait_not_every_round() {
    let home = tempfile::tempdir().expect("scratch");
    let inner = keyed();
    let counting = CountingSecrets::over(inner.clone());
    let (mut deps_a, _store_a) = deps(home.path(), inner.clone(), "HW-A");
    deps_a.secrets = counting.clone();
    let (wall, clock) = movable_clock();
    deps_a.clock = clock;
    let a = SyncService::new(deps_a);
    inner.refuse_reads(true);
    a.start();
    let first = counting.loads();
    assert!(first >= 1, "the premise: the start asked the Keychain");
    let view = a.view();
    assert_eq!(view.notice_kind, Some(NoticeKind::Keychain), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains("again in a minute") && n.contains("Try again")), "{view:?}");
    for t in 0..6 {
        a.round(&format!("r{t}"));
    }
    assert_eq!(counting.loads(), first, "rounds within the wait asked the Keychain again");
    // The wall clock jumps an hour on: no matter.
    wall.store(3_600, Ordering::SeqCst);
    a.round("r5b");
    assert_eq!(counting.loads(), first, "the wall clock moving on ended the wait");
    a.skew_secs.store(61, Ordering::SeqCst);
    a.round("r6");
    let second = counting.loads();
    assert!(second > first, "the wait passed and the Keychain was not asked again");
    assert!(a.view().notice.as_deref().is_some_and(|n| n.contains("in 2 minutes")), "{:?}", a.view());
    a.round("r7");
    assert_eq!(counting.loads(), second, "a round within the second wait asked again");
    inner.refuse_reads(false);
    let view = a.sync_now("r8");
    assert!(counting.loads() > second, "Sync now did not ask the Keychain at once");
    assert_ne!(view.notice_kind, Some(NoticeKind::Keychain), "{view:?}");
}

/// L3: a Mac that has never set sync up — an upgrader — asks neither the Keychain (a locked login
/// keychain asks the user for its password) nor iCloud Drive (whose first look may ask too, and a
/// "no" there read as "iCloud Drive is off") at a launch: Ready, until the user sets sync up. Then,
/// and at every launch after, it does.
#[test]
fn a_mac_that_never_set_sync_up_asks_neither_the_keychain_nor_icloud_drive_at_launch() {
    let home = tempfile::tempdir().expect("scratch");
    let inner = Arc::new(MemorySyncSecrets::new());
    let counting = CountingSecrets::over(inner.clone());
    let (mut deps_a, _store_a) = deps(home.path(), inner.clone(), "HW-A");
    deps_a.secrets = counting.clone();
    // No iCloud Drive at all: a look would say "iCloud Drive is off".
    let no_icloud = home.path().join("no-such-CloudDocs");
    deps_a.icloud_root = Some(no_icloud.clone());
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2"] {
        a.round(t);
    }
    assert_eq!(counting.loads(), 0, "a launch of a Mac that never set sync up read the Keychain");
    let view = a.view();
    assert_eq!(view.notice_kind, Some(NoticeKind::Ready), "a Mac that never set sync up looked at iCloud Drive: {view:?}");
    assert_eq!(view.has_key, Some(false), "{view:?}");
    // Set up (here through a chosen folder), and launched again: now it reads the Keychain.
    let chosen = home.path().join("Shared");
    std::fs::create_dir_all(&chosen).expect("a folder");
    a.set_folder(Some(&chosen.to_string_lossy())).expect("a folder");
    a.recovery_code().expect("sets up");
    drop(a);
    let (mut deps_a, _store_a) = deps(home.path(), inner.clone(), "HW-A");
    let again = CountingSecrets::over(inner);
    deps_a.secrets = again.clone();
    deps_a.icloud_root = Some(no_icloud);
    let a = SyncService::new(deps_a);
    a.start();
    assert!(again.loads() >= 1, "a launch after sync was set up did not read the Keychain");
    assert_eq!(a.view().has_key, Some(true), "{:?}", a.view());
}

/// L4: "A Mac was lost…" with an unsent erase, whose new copy refuses it: what the erase names was
/// read from the old copy, which is retired by then. Kept sealed — across a relaunch too — "Try
/// again" carries the same erase into the new copy, and the Mac that joins it erases its own copy
/// and seeds none of it back. It used to keep only a time, and "Try again" on a Mac alone told
/// nobody: the remaining Mac joined with the erased clip and seeded it back to every Mac.
#[test]
fn a_carried_erase_the_new_copy_refused_is_carried_by_try_again() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let settings_a = deps_a.settings.clone();
    let db_a = deps_a.db_path.clone();
    capture(&store_a, "sha-erased", "erased on Studio, told to nobody");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("code")).expect("joins");
    settle(&[&b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_some(), "the premise: synced");
    // An erase the other Macs were not told of (the Keychain refused, the drive unplugged).
    settings_a.set(FOLDER_KEY, serde_json::json!(home.path().join("Unplugged/Dibs Sync").to_string_lossy())).expect("set");
    secrets_a.refuse_reads(true);
    a.start();
    crate::store::trash::forget_everything(&store_a).expect("erases");
    a.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "Studio".into() });
    secrets_a.refuse_reads(false);
    settings_a.set(FOLDER_KEY, serde_json::json!("")).expect("set");
    a.start();
    // The new copy's queue refuses the carried erase.
    let refuse = rusqlite::Connection::open(&db_a).expect("db");
    refuse
        .execute_batch("CREATE TRIGGER test_refuses BEFORE INSERT ON sync_intents BEGIN SELECT RAISE(ABORT, 'refused for the test'); END;")
        .expect("a trigger");
    a.lost_mac("2026-10-28T14:00:00Z").expect("starts again");
    assert!(a.view().problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "the premise: the carried erase was not queued");
    refuse.execute_batch("DROP TRIGGER test_refuses;").expect("drops");
    // A relaunch: the scope is still there.
    drop(a);
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    let view = a.retry_erase().expect("sent");
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "{view:?}");
    a.round("t2");
    a.round("t3");
    b.round("t4");
    b.join(&a.recovery_code().expect("the new code")).expect("joins the new copy");
    settle(&[&b, &a, &b, &a]);
    assert!(shown(&store_b, "sha-erased").is_none(), "the remaining Mac kept the erased clip");
    assert!(shown(&store_a, "sha-erased").is_none(), "the remaining Mac seeded the erased clip back");
}

/// L5: "Try again" on an unsent erase queues what was copied since again — a page at a time, never
/// the whole history in memory at once.
#[test]
fn try_again_queues_the_history_again_a_page_at_a_time() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, _b, _store_b) = pair(home.path());
    long_history(&store_a, 1_200);
    // An erase the other Macs were not told of, now that they can be: "Try again".
    a.set_unsent_erase(Some(UnsentErase { at: "2026-10-28T12:00:00Z".into(), device_name: "Studio".into(), why: "the test".into(), carried: None, key: None }));
    a.largest_batch.store(0, Ordering::SeqCst);
    let view = a.retry_erase().expect("sent");
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "the premise: told: {view:?}");
    let largest = a.largest_batch.load(Ordering::SeqCst);
    assert!(largest > 0, "the premise: the history was queued again");
    assert!(largest <= SEED_PAGE, "Try again held {largest} changes of a 1,200-clip history at once");
}

/// L6: a launch's count of the hidden clips reads the whole history — never under the store's lock,
/// which every copy waits on. A start of a Mac that syncs finishes while another thread holds that
/// lock (a barrier: the holder lets go once the start has finished, or after a minute and says so).
#[test]
fn a_start_never_waits_for_the_stores_lock() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    long_history(&store_a, 500);
    let a = SyncService::new(deps_a);
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let starting = &a;
    let waited = std::thread::scope(|s| {
        let guard = store_a.conn();
        let start = s.spawn(move || {
            starting.start();
            let _ = done_tx.send(());
        });
        let waited = done_rx.recv_timeout(std::time::Duration::from_secs(60)).is_err();
        drop(guard);
        start.join().expect("the start");
        waited
    });
    assert!(!waited, "a start waited for the store's lock");
    assert!(a.running.load(Ordering::SeqCst), "the premise: sync runs");
}

/// L6: on a Mac alone (sync set up, waiting for a second Mac) a hide is not told — but it is one
/// hidden clip more that Settings › Sync says stays here. The count went stale: the hook returned
/// before anything marked it.
#[test]
fn a_hide_on_a_mac_alone_is_counted_by_the_next_round() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    let id = capture(&store_a, "sha-alone-hidden", "hidden on a Mac alone");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    assert!(!a.view().publishing.allowed && a.running.load(Ordering::SeqCst), "the premise: alone, running: {:?}", a.view());
    assert_eq!(a.view().kept_here.get("hidden"), None);
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.tell_with(|| Some(hidden(&store_a, &row)));
    let view = a.round("t2");
    assert_eq!(view.kept_here.get("hidden"), Some(&1), "{view:?}");
}

/// L7: every sync command answers the clipboard panel only — the Ask window has the same
/// capabilities and must not ask for the recovery code, erase or move the synced copy.
#[test]
fn the_sync_commands_answer_only_the_clipboard_panel() {
    assert!(super::super::commands::require_panel("clipboard").is_ok());
    for other in ["ask", "settings", "", "clipboard2"] {
        assert!(super::super::commands::require_panel(other).is_err(), "{other}");
    }
}

/// L8: in the safe mode — settings.json unreadable — sync says why it is off, the switch says off
/// (for the session, and in the new file a change starts), and no verb acts on the default folder in
/// place of the one the user chose.
#[test]
fn in_the_safe_mode_sync_says_so_and_its_verbs_wait() {
    let home = tempfile::tempdir().expect("scratch");
    let dir = support(home.path(), "HW-A");
    std::fs::write(dir.join("settings.json"), b"{ this is not json").expect("a damaged settings file");
    let (deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    let settings = deps_a.settings.clone();
    let a = SyncService::new(deps_a);
    a.start();
    let view = a.round("t1");
    assert_eq!(view.notice_kind, Some(NoticeKind::SafeMode), "{view:?}");
    assert!(view.notice.as_deref().is_some_and(|n| n.contains("sync is off until they are fixed")), "{view:?}");
    assert_eq!(settings.get_bool(ENABLED_KEY), Some(false), "the switch says on while sync is off");
    for refused in [
        a.recovery_code().err(),
        a.join("XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX").err(),
        a.erase_synced_data("t2").err(),
        a.lost_mac("t2").err(),
        a.start_here().err(),
        a.set_folder(None).err(),
        a.remove_copy("t2").err(),
    ] {
        let refused = refused.expect("a verb ran in the safe mode");
        assert!(refused.contains("doesn't know which sync folder you chose"), "{refused}");
    }
    assert!(a.folder_choices().is_empty());
}

/// L9: before a join, Settings › Sync says about how much of this Mac's history it sends: every live
/// clip's flavours that sync — not a hidden clip's, nor an image over `sync.maxBlobBytes`.
#[test]
fn the_size_a_join_sends_counts_what_syncs() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    deps_a.settings.set(MAX_BLOB_KEY, serde_json::json!(1_000)).expect("set");
    capture(&store_a, "sha-1", "twelve bytes");
    capture(&store_a, "sha-2", "ten bytes!");
    let hidden_id = capture(&store_a, "sha-3", "hidden, not counted");
    clips::set_secret(&store_a, &hidden_id, true).expect("hides");
    let big = "x".repeat(5_000);
    capture(&store_a, "sha-4", &big);
    let a = SyncService::new(deps_a);
    assert_eq!(a.upload_size().expect("a size"), 12 + 10);
}

/// L9: a provider that stops taking this Mac's files — a full iCloud storage plan — is said as a
/// problem, in its words, never "Synced".
#[test]
fn a_provider_that_refuses_the_upload_is_a_problem() {
    #[derive(Debug)]
    struct Full;
    impl super::super::backend::local_folder::FolderProvider for Full {
        fn upload_state(&self, _path: &Path) -> super::super::backend::local_folder::UploadState {
            super::super::backend::local_folder::UploadState::Refused("Your iCloud storage is full".into())
        }
    }
    let home = tempfile::tempdir().expect("scratch");
    let (mut deps_a, store_a) = deps(home.path(), keyed(), "HW-A");
    deps_a.icloud = Arc::new(Full);
    deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    capture(&store_a, "sha-1", "one");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let view = a.round("t2");
    assert!(view.problems.iter().any(|p| matches!(p, Problem::NotUploading { why } if why.contains("storage is full"))), "{view:?}");
    assert_eq!(view.state, SyncState::Problem, "{view:?}");
}

/// L10 and the re-check's #13: Settings' switch — `set_setting` stores `sync.enabled` and asks for
/// a start, which the next round runs — is the path `set_enabled` takes too. Turning sync off that
/// way KEEPS an erase the other Macs were not told of: they were promised it, and the banner's
/// remedy invites an off and on, which used to drop it without a word while the other Mac kept the
/// clip. Off, Try again says to turn sync on; on again, the start sends it.
#[test]
fn turning_sync_off_keeps_an_unsent_erase_and_turning_it_on_sends_it() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    capture(&store_a, "sha-erased", "erased while the other Macs could not be told");
    let id = clips::find_by_hash(&store_a, "sha-erased").expect("reads").expect("row").id;
    copied(&a, &store_a, &id);
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_some(), "the premise: synced");
    crate::store::trash::forget_everything(&store_a).expect("erases");
    let key = a.stored_state("key_id");
    a.set_unsent_erase(Some(UnsentErase { at: "2026-10-28T12:00:00Z".into(), device_name: "HW-A".into(), why: "the test".into(), carried: None, key }));
    assert_eq!(a.view().state, SyncState::Problem, "the premise: said");
    // What `ipc::commands::set_setting` does, and the round after it.
    a.deps.settings.set(ENABLED_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    let view = a.round("t2");
    assert!(view.problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "turning sync off dropped the unsent erase: {view:?}");
    let off = a.retry_erase().expect_err("Try again with sync off sent nothing and said nothing");
    assert!(off.contains("Turn it on"), "{off}");
    a.deps.settings.set(ENABLED_KEY, serde_json::json!(true)).expect("set");
    a.request_start();
    let view = a.round("t3");
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::EraseNotSent { .. })), "turning sync on did not send it: {view:?}");
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_none(), "the other Mac kept the erased clip");
}

/// L11: "Another copy of Dibs also set up sync in this folder…" goes once the two sync — here
/// the other Mac joins this one — rather than standing until the next launch.
#[test]
fn the_also_here_notice_goes_once_the_two_macs_sync() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    let code_a = a.recovery_code().expect("A's copy");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.start();
    b.start_here().expect("B's copy, beside A's");
    // A's next launch sees B's copy beside its own.
    a.start();
    let view = a.round("t1");
    assert!(
        matches!(view.notice_kind, Some(NoticeKind::AlsoHereGiveCode | NoticeKind::AlsoHereJoinIt)),
        "the premise: A says another copy of Dibs set up here: {view:?}"
    );
    b.join(&code_a).expect("B joins A");
    b.round("t2");
    let view = a.round("t3");
    assert!(!matches!(view.notice_kind, Some(NoticeKind::AlsoHereGiveCode | NoticeKind::AlsoHereJoinIt)), "{view:?}");
    assert_eq!(view.devices.len(), 2, "{view:?}");
}

/// L12: after a join the status says who this Mac syncs with — never "Ready… until another Mac
/// joins" until the next round.
#[test]
fn after_a_join_the_status_says_who_this_mac_syncs_with() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    let code = a.recovery_code().expect("A's copy");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.start();
    let view = b.join(&code).expect("joins");
    assert!(view.publishing.allowed && view.notice_kind != Some(NoticeKind::Ready), "{view:?}");
    assert!(view.devices.iter().any(|d| !d.this_mac), "{view:?}");
}

/// L12: a Mac stopped by another's "A Mac was lost…" says which Mac, and that its new code is the
/// one to type here — the banner's words — rather than stopping without a word.
#[test]
fn a_mac_stopped_by_a_lost_mac_says_which_mac_and_what_to_type() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, b, _store_b) = pair(home.path());
    a.lost_mac("2026-10-28T14:00:00Z").expect("starts again");
    let view = b.round("t9");
    assert!(view.problems.contains(&Problem::Retired), "{view:?}");
    assert_eq!(view.retirement, Some(RetirementView { by: "HW-A".into(), lost: true }), "{view:?}");
}

/// L13: a folder tidied by hand — every file of a Mac taken away — has this Mac wait, sending
/// nothing, for that Mac's files: the status names it, rather than "Syncing…" for half an hour.
#[test]
fn a_folder_tidied_by_hand_says_whose_files_it_waits_for() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, b, _store_b) = pair(home.path());
    let folder = a.folder().0.expect("a folder");
    let b_device = lock(&b.inner).running.as_ref().map(|r| r.engine.config().device.to_string()).expect("B runs");
    drop(b);
    std::fs::remove_dir_all(folder.join("devices").join(&b_device)).expect("tidied by hand");
    let view = a.round("t9");
    assert_eq!(view.waiting_for, vec!["HW-B".to_owned()], "{view:?}");
    assert_eq!(view.state, SyncState::Syncing, "{view:?}");
}

/// L14: an evicting copy — every copy past the budget — does not ask for a round, which reads the
/// whole folder; the next round looks at the retention's removals.
#[test]
fn an_evicting_copy_does_not_ask_for_a_round() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _b, _store_b) = pair(home.path());
    *lock(&a.nudge.0) = false;
    for _ in 0..50 {
        a.note_evicted();
    }
    assert!(!*lock(&a.nudge.0), "an evicting copy asked for a round");
    assert!(a.evicted.load(Ordering::SeqCst), "the eviction was not noted for the next round");
}

/// L14: quitting never waits for a round in flight: one look, and the forgetting "Clear history when
/// Dibs quits" asks for is left, marked, for the next start.
#[test]
fn a_quit_never_waits_for_a_round_in_flight() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    let db = deps_a.db_path.clone();
    let a = SyncService::new(deps_a);
    a.start();
    let mut waits = 0;
    {
        let _round = lock(&a.inner);
        a.forget_here_waiting(QUIT_ATTEMPTS, &mut || waits += 1);
    }
    assert_eq!(waits, 0, "the quit waited {waits} times for a round");
    let marked: String = rusqlite::Connection::open(&db)
        .expect("db")
        .query_row("SELECT value FROM sync_state WHERE key = ?1", [crate::sync::engine::FORGET_HERE_PENDING], |r| r.get(0))
        .expect("the mark");
    assert_eq!(marked, "1", "the forgetting was not left for the next start");
}

/// L15: moving to another folder while other Macs sync with this one asks first — typed into the
/// setting too — and once confirmed, the Macs that stay say this one left rather than list it as
/// "last synced" for ever; the Mac that moved is alone in the new folder and sends nothing there
/// until one of them joins it (ruling 1).
#[test]
fn moving_folder_while_other_macs_sync_asks_first_and_the_others_say_it_left() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, _store_b) = pair(home.path());
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    let path = elsewhere.to_string_lossy().into_owned();
    assert_eq!(a.set_folder(Some(&path)).expect_err("asks first"), MOVE_ASKS_FIRST);
    assert_eq!(a.checked_folder_value(&serde_json::json!(path)).expect_err("asks first"), MOVE_ASKS_FIRST);
    let view = a.move_folder(Some(&path), true).expect("moves");
    assert!(!view.publishing.allowed, "the Mac that moved publishes alone in the new folder: {view:?}");
    let id = capture(&store_a, "sha-moved", "copied after the move");
    copied(&a, &store_a, &id);
    a.round("t9");
    assert_eq!(files_named(&elsewhere, "log-"), 0, "the Mac that moved uploaded into a folder no other Mac reads");
    let view = b.round("t10");
    assert!(view.problems.iter().any(|p| matches!(p, Problem::LeftFolder { name, .. } if name == "HW-A")), "{view:?}");
    assert!(!view.devices.iter().any(|d| d.name == "HW-A"), "the Mac that left is still listed: {view:?}");
    assert_eq!(view.state, SyncState::Problem, "{view:?}");
    let device = view.problems.iter().find_map(|p| match p {
        Problem::LeftFolder { device, .. } => Some(device.clone()),
        _ => None,
    });
    let view = b.dismiss_left(&device.expect("the Mac that left"));
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::LeftFolder { .. })), "{view:?}");
    assert!(!b.round("t11").problems.iter().any(|p| matches!(p, Problem::LeftFolder { .. })), "said again after OK");
}

/// L15: a Mac that moved away and comes back to the folder is followed again — listed, and what it
/// copies there read by the Macs that stayed — and its leaving is no longer said.
#[test]
fn a_mac_that_moved_away_and_came_back_syncs_again() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    a.move_folder(Some(&elsewhere.to_string_lossy()), true).expect("moves");
    a.round("t1");
    assert!(b.round("t2").problems.iter().any(|p| matches!(p, Problem::LeftFolder { .. })), "the premise: its leaving is said");
    // Back, alone where it is, so nothing to confirm.
    a.move_folder(None, false).expect("moves back");
    let id = capture(&store_a, "sha-back", "copied once back in the folder");
    copied(&a, &store_a, &id);
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-back").is_some(), "what the Mac copied once back did not reach the Mac that stayed");
    let view = b.view();
    assert!(view.devices.iter().any(|d| d.name == "HW-A"), "the Mac that came back is not listed: {view:?}");
    assert!(!view.problems.iter().any(|p| matches!(p, Problem::LeftFolder { .. })), "{view:?}");
}


/// What A's own Problem::EraseNotSent says, if it stands.
fn unsent_why(view: &SyncStatusView) -> Option<String> {
    view.problems.iter().find_map(|p| match p {
        Problem::EraseNotSent { why } => Some(why.clone()),
        _ => None,
    })
}

/// L18 (the UI re-check's #4): Erase everything after a launch whose Keychain refused the key. With
/// no key read, whether this Mac publishes is not known — it was taken for "alone", so nothing was
/// queued, nothing said, and the other Mac kept the clip for good, though the Erase sheet had said
/// it would erase too. Now it is an erase not sent, said with the Keychain's reason, and sent once
/// the Keychain gives the key up.
#[test]
fn an_erase_after_a_launch_whose_keychain_refused_is_said_and_sent_later() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    capture(&store_a, "sha-erased", "erased after a launch the Keychain refused");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("code")).expect("joins");
    settle(&[&b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_some(), "the premise: synced");
    drop(a);
    // A relaunch whose Keychain refuses the key.
    secrets_a.refuse_reads(true);
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    crate::store::trash::forget_everything(&store_a).expect("erases");
    a.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "HW-A".into() });
    let view = a.view();
    let why = unsent_why(&view).expect("an erase the other Macs were not told of was not said");
    assert!(why.contains("Keychain"), "{why}");
    assert_eq!(view.state, SyncState::Problem, "{view:?}");
    // The Keychain gives it up: Try again sends it, and the other Mac erases.
    secrets_a.refuse_reads(false);
    a.retry_erase().expect("sent");
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_none(), "the other Mac kept the erased clip");
}

/// L17 and L19 (the UI re-check's #3, #7): Try again with the Keychain still refusing, after a
/// relaunch. The start failed, the erase was taken for this Mac's alone and dropped — the banner
/// went, and the other Mac kept the clip. Now it stays, and Try again answers why it is still not
/// sent; once the Keychain gives the key up, it is sent.
#[test]
fn try_again_with_the_keychain_still_refusing_keeps_the_unsent_erase_and_says_so() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    capture(&store_a, "sha-erased", "erased while the Keychain refused");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("code")).expect("joins");
    settle(&[&b, &a, &b]);
    // The erase, not sent: the Keychain refuses.
    secrets_a.refuse_reads(true);
    a.start();
    crate::store::trash::forget_everything(&store_a).expect("erases");
    a.record(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00Z".into(), device_name: "HW-A".into() });
    assert!(unsent_why(&a.view()).is_some(), "the premise: not sent");
    drop(a);
    // A relaunch, the Keychain still refusing: said, and Try again keeps it and says why.
    let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    assert_eq!(a.view().state, SyncState::Problem, "{:?}", a.view());
    let refused = a.retry_erase().expect_err("Try again said nothing while the erase was still not sent");
    assert!(refused.starts_with("Still not sent: ") && refused.contains("Keychain"), "{refused}");
    assert!(unsent_why(&a.view()).is_some(), "Try again with the Keychain still refusing dropped the unsent erase");
    a.round("t2");
    assert!(shown(&store_b, "sha-erased").is_some(), "the premise: the other Mac was not told yet");
    // The Keychain gives it up: sent.
    secrets_a.refuse_reads(false);
    a.retry_erase().expect("sent");
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-erased").is_none(), "the other Mac kept the erased clip");
}

// ---------------------------------------------------------------------------------------------
// The final sync re-check (ff2-life2): its probes, as failing tests
// ---------------------------------------------------------------------------------------------

/// A Mac alone whose backup put two clips in the folder, the backup turned off since: removals mode.
fn backed_up_then_off(home: &Path, secrets: Arc<MemorySyncSecrets>) -> (SyncService, Arc<Store>, Arc<Settings>) {
    let (deps_a, store_a) = deps(home, secrets, "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    capture(&store_a, "sha-hid", "SECRET-HIDDEN-WHILE-SYNC-COULD-NOT-HEAR");
    capture(&store_a, "sha-gone", "DELETED-WHILE-SYNC-COULD-NOT-HEAR");
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2", "t3"] {
        a.round(t);
    }
    settings.set(BACKUP_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    a.round("t4");
    let v = a.view();
    assert!(!v.publishing.allowed && v.publishing.copy_in_folder, "the premise: removals mode {v:?}");
    (a, store_a, settings)
}

/// One clip hidden and one deleted (held for ⌘Z), each told through the hooks as the app tells it.
fn hide_and_delete(a: &SyncService, store_a: &Store) {
    let id = clips::find_by_hash(store_a, "sha-hid").expect("reads").expect("row").id;
    let row = clips::set_secret(store_a, &id, true).expect("hides").expect("a row");
    a.tell_with(|| Some(hidden(store_a, &row)));
    store_a.conn().execute("UPDATE clips SET deleted_at = '2026-10-28T12:30:00Z' WHERE hash = 'sha-gone'", []).expect("deletes");
    a.tell_with(|| Some(LocalChange::Deleted { hash: "sha-gone".into(), at: "2026-10-28T12:30:00Z".into() }));
}

/// A Mac that joins later, as its own join's round left it — before the first Mac's next round.
fn joiner_after_its_join(home: &Path, a: &SyncService) -> Arc<Store> {
    let (deps_b, store_b) = deps(home, Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    store_b
}

fn shows_neither(store_b: &Store, when: &str) {
    assert!(shown(store_b, "sha-hid").is_none_or(|c| clips::is_secret(&c)), "{when}: a Mac that joined later shows the hidden clip");
    assert!(shown(store_b, "sha-gone").is_none(), "{when}: a Mac that joined later shows the deleted clip");
}

/// #1 (HIGH, L1): alone with its copy in the folder, a hide and a delete made while sync was OFF
/// reach that copy when it is on again — removals mode reconciles its removals. It never did: a
/// Mac that joined read the backup's copy and showed the hidden clip's text and the deleted clip
/// until the first Mac's next round.
#[test]
fn removals_made_while_sync_was_off_reach_the_copy_before_a_mac_joins() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, _s) = backed_up_then_off(home.path(), keyed());
    a.set_enabled(false).expect("off");
    hide_and_delete(&a, &store_a);
    a.set_enabled(true).expect("on");
    for t in ["t5", "t6", "t7"] {
        a.round(t);
    }
    let store_b = joiner_after_its_join(home.path(), &a);
    shows_neither(&store_b, "after its join");
}

/// #1 (L1), the other way it happened: a launch whose Keychain refused the key. The removals are
/// heard as removals (its copy in the folder is read without the key) and reconciled once the key
/// can be read.
#[test]
fn removals_made_while_the_keychain_refused_reach_the_copy_before_a_mac_joins() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets = keyed();
    let (a, store_a, _s) = backed_up_then_off(home.path(), secrets.clone());
    drop(a);
    drop(store_a);
    let (deps_a, store_a) = deps(home.path(), secrets.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    secrets.refuse_reads(true);
    a.start();
    assert!(a.hears_removals(), "the premise: its copy in the folder, read without the key");
    hide_and_delete(&a, &store_a);
    secrets.refuse_reads(false);
    a.sync_now("t5");
    for t in ["t6", "t7"] {
        a.round(t);
    }
    let store_b = joiner_after_its_join(home.path(), &a);
    shows_neither(&store_b, "after its join");
}

/// #3 (MED-HIGH, L2): a move while this Mac's copy is in the folder — alone — asks first, typed
/// into the setting too. "Remove it and move" retires the old copy: the old code opens nothing
/// there. Without the question the copy stayed behind, deaf to every removal, and a Mac that later
/// joined there got the hidden clip's text and the deleted clip.
#[test]
fn a_move_while_the_copy_is_in_the_folder_asks_and_can_remove_it() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _s) = backed_up_then_off(home.path(), keyed());
    let old_code = a.recovery_code().expect("the code");
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    let path = elsewhere.to_string_lossy().into_owned();
    assert_eq!(a.set_folder(Some(&path)).expect_err("asks first"), COPY_MOVE_ASKS_FIRST);
    assert_eq!(a.checked_folder_value(&serde_json::json!(path)).expect_err("asks first"), COPY_MOVE_ASKS_FIRST);
    a.move_folder_with(Some(&path), true, true).expect("removes the copy and moves");
    let view = a.view();
    assert!(!view.publishing.copy_in_folder && view.has_key == Some(false), "{view:?}");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    assert!(b.join(&old_code).is_err(), "the copy left behind still opens for a join");
}

/// #3 (L2): "Keep it and move" keeps the old copy, as asked.
#[test]
fn a_move_that_keeps_the_copy_leaves_it() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _s) = backed_up_then_off(home.path(), keyed());
    let old = a.folder().0.expect("a folder");
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    a.move_folder_with(Some(&elsewhere.to_string_lossy()), true, false).expect("moves");
    assert!(files_named(&old.join("devices"), "log-") > 0, "the copy kept was removed");
    assert_eq!(a.folder().0.as_deref(), Some(elsewhere.as_path()));
}

/// #11 (L3): a folder every Mac of a copy moved away from opens nothing for a join, and says where
/// they went. Their entries say they left; they were counted as there, so a Mac joined a folder
/// nobody reads and never heard of a delete made since.
#[test]
fn a_folder_every_mac_left_does_not_open_for_a_join() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, b, _store_b) = pair(home.path());
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    a.move_folder(Some(&elsewhere.to_string_lossy()), true).expect("A moves");
    b.move_folder(Some(&elsewhere.to_string_lossy()), true).expect("B moves");
    settle(&[&a, &b]);
    let (deps_c, _store_c) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-C");
    let c = SyncService::new(deps_c);
    let refused = c.join(&a.recovery_code().expect("the code")).expect_err("joined a folder every Mac had left");
    assert!(refused.contains("has left this folder"), "{refused}");
}

/// #12 (L4): "Remove the copy" asks the folder, not memory: a Mac that joined a moment ago — before
/// this Mac's next round saw it — makes it refuse, and that Mac goes on syncing. Remove is the
/// default answer, so it retired the copy the other Mac had just joined.
#[test]
fn removing_the_copy_is_refused_once_a_mac_has_joined_unseen() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, _store_a, _s) = backed_up_then_off(home.path(), keyed());
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    let refused = a.remove_copy("2026-10-28T13:00:00Z").expect_err("retired a copy another Mac had joined");
    assert!(refused.contains("has just joined"), "{refused}");
    let vb = b.round("2026-10-28T13:01:00Z");
    assert!(vb.enabled && !vb.problems.contains(&Problem::Retired), "{vb:?}");
}

/// #17 (L6): what the backup had stamped and not yet sent — the folder refused this Mac's writes for
/// a while — does not leave with its text once the backup is off. It leaves as a stub, and a Mac
/// that joins later gets the clip whole, from the reconcile that seeds it again.
#[test]
fn what_the_backup_stamped_and_had_not_sent_leaves_as_a_stub() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("scratch");
    let secrets = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets.clone(), "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    capture(&store_a, "sha-first", "FIRST-BACKED-UP");
    let a = SyncService::new(deps_a);
    a.start();
    for t in ["t1", "t2", "t3"] {
        a.round(t);
    }
    let folder = a.folder().0.expect("a folder");
    let key = secrets.load_key().expect("reads").expect("a key");
    let own = std::fs::read_dir(folder.join("devices")).expect("devices").flatten().next().expect("its own folder").path();
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let early = capture(&store_a, "sha-stamped", "STAMPED-WHILE-THE-BACKUP-WAS-ON");
    copied(&a, &store_a, &early);
    a.round("t4");
    settings.set(BACKUP_KEY, serde_json::json!(false)).expect("set");
    a.request_start();
    a.round("t5");
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    for t in ["t6", "t7", "t8"] {
        a.round(t);
    }
    assert!(
        !opened(&folder, &key).iter().any(|(_, p)| carries(p, "STAMPED-WHILE-THE-BACKUP-WAS-ON")),
        "what the backup had stamped left with its text after the backup was turned off"
    );
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b, &a, &b, &a, &b]);
    let there = shown(&store_b, "sha-stamped").expect("the Mac that joined does not have the clip");
    assert_eq!(clips::plain_text(&store_b, &there.id).expect("reads").as_deref(), Some("STAMPED-WHILE-THE-BACKUP-WAS-ON"), "it arrived without its text");
}

/// #19 (L8): leaving the safe mode keeps the chosen folder. The new settings file a change in the
/// safe mode starts held no folder, and the Mac came back alone in iCloud Drive's default.
#[test]
fn the_safe_mode_keeps_the_chosen_folder_for_the_next_launch() {
    let home = tempfile::tempdir().expect("scratch");
    let chosen = home.path().join("Chosen");
    std::fs::create_dir_all(&chosen).expect("a folder");
    let (deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    let a = SyncService::new(deps_a);
    a.set_folder(Some(&chosen.to_string_lossy())).expect("a folder");
    a.round("t1");
    let stored = a.deps.settings.get_str(FOLDER_KEY).expect("stored");
    drop(a);
    let dir = support(home.path(), "HW-A");
    std::fs::write(dir.join("settings.json"), b"{ this is not json").expect("a damaged settings file");
    let (deps_a, _store_a) = deps(home.path(), keyed(), "HW-A");
    let settings = deps_a.settings.clone();
    let a = SyncService::new(deps_a);
    a.start();
    assert_eq!(settings.get_str(FOLDER_KEY).as_deref(), Some(stored.as_str()), "the safe mode forgot the chosen folder");
    // A change in the safe mode starts a new file: it holds the folder for the next launch.
    settings.set("appearance.showTitle", serde_json::json!(false)).ok();
    drop(a);
    let reread = Settings::load(&dir);
    assert!(reread.unreadable().is_none(), "the premise: the change started a readable file");
    assert_eq!(reread.get_str(FOLDER_KEY).as_deref(), Some(stored.as_str()), "the next launch forgot the chosen folder");
}

/// #26 (L9): a move asks first before the first round of a launch has read who syncs here, and
/// after a launch whose Keychain refused — what the database says without the key is enough.
#[test]
fn a_move_asks_first_before_a_start_has_read_who_syncs_here() {
    let home = tempfile::tempdir().expect("scratch");
    let secrets_a = keyed();
    let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    a.round("t1");
    let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    settle(&[&a, &b]);
    drop(a);
    drop(store_a);
    let elsewhere = home.path().join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder");
    let path = elsewhere.to_string_lossy().into_owned();
    // A relaunch, before its first start.
    let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
    let a = SyncService::new(deps_a);
    assert_eq!(a.set_folder(Some(&path)).expect_err("moved without asking"), MOVE_ASKS_FIRST);
    // And after a start the Keychain refused.
    secrets_a.refuse_reads(true);
    a.start();
    assert_eq!(a.set_folder(Some(&path)).expect_err("moved without asking"), MOVE_ASKS_FIRST);
}
