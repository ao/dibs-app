//! Sync's data correctness through the service, Mac by Mac (stream ff2-data, 0.4.0's final fix
//! round): what reaches the queue when hooks race, what a reconcile tells of what was deleted while
//! sync could not hear, and what the capture path waits for.
//!
//! Each "Mac" is a [`SyncService`] over its own `dibs.db`, in one temporary iCloud Drive, as in
//! `lifecycle_tests.rs` (whose helpers these follow). Every wait is a bounded number of rounds.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

use super::*;
use crate::sync::backend::fake::MemorySyncSecrets;

struct NoDialog;
impl crate::platform::FolderDialog for NoDialog {
    fn ask(&self, _: &str) -> crate::platform::Result<Option<PathBuf>> {
        Ok(None)
    }
}

fn deps(home: &Path, secrets: Arc<MemorySyncSecrets>, hw: &str) -> (Deps, Arc<Store>) {
    let support = home.join(format!("support-{hw}"));
    std::fs::create_dir_all(&support).expect("support");
    let db_path = support.join("dibs.db");
    // A Keychain that already holds a key is a Mac that made it — not one iCloud Keychain gave it
    // to, which joins (FX-P2, the providers re-check's #7) — unless the test has said otherwise.
    let nests = support.join(NESTS_FILE);
    if let (Ok(Some(key)), false) = (secrets.load_key(), nests.exists()) {
        std::fs::write(&nests, format!("{{\"made\":[\"{}\"]}}", key.key_id().to_hex())).expect("the Mac made its key");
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

fn capture(store: &Store, hash: &str, text: &str) -> String {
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
            copied_at: "2026-10-28T09:00:00Z".into(),
        },
    )
    .expect("inserts");
    id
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

/// Every sync file in `folder` that opens under `key`: what anyone holding the recovery code could
/// read there.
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

/// Assert that no sync file in A's folder carries `text`.
fn folder_never_carries(a: &SyncService, text: &str) {
    let key = a.deps.secrets.load_key().expect("reads").expect("a key");
    let folder = a.folder().0.expect("a folder");
    let files = opened(&folder, &key);
    assert!(!files.is_empty(), "the premise: the folder holds sync files");
    for (object, plain) in files {
        assert!(!carries(&plain, text), "{object} carries “{text}”");
    }
}

/// Queue `change` through the door a held `lock(&mac.intake)` guards, as [`SyncService::record`]
/// would once it had the lock: what a hook that reached the lock first queues.
fn queue_first(door: &mut Option<Intake>, change: &LocalChange) {
    let door = door.as_mut().expect("the door is open");
    let db = SyncDb::new(&door.conn, door.at_rest.clone());
    intake::queue(&db, &door.policy, &db, change, &mut door.cache).expect("queues");
}

// ---------------------------------------------------------------------------------------------
// Final-regressions #4 and #1: hooks that reach the queue in another order than their writes
// ---------------------------------------------------------------------------------------------

/// Final-regressions #4 (D9): hide, show and hide again, quickly, with sync on. Each command writes
/// the row, then tells sync; the show's tell — its change built from the row it wrote — reached the
/// queue's lock after the second hide's, and was queued last: the clip's row, text and all, went to
/// the folder as a capture while this Mac showed it hidden. The interleaving is forced here by
/// holding the queue's lock while the second hide is written and queued.
#[test]
fn hide_show_and_hide_again_quickly_never_publishes_the_clips_text() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let a = Arc::new(a);
    // Copied and hidden at once: it never left this Mac.
    let id = capture(&store_a, "sha-hsh", "sk-live-HIDE-SHOW-HIDE");
    copied(&a, &store_a, &id);
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    a.record(hidden(&store_a, &row));
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-hsh").is_none(), "the premise: the hidden clip never reached the other Mac");

    let mut guard = lock(&a.intake);
    let (built, was_built) = mpsc::channel();
    let shower = {
        let (a, store, id) = (a.clone(), store_a.clone(), id.clone());
        std::thread::spawn(move || {
            // `set_clip_secret(false)`: the write, then the tell, whose change is built from the row.
            let row = clips::set_secret(&store, &id, false).expect("shows").expect("a row");
            let change = hidden(&store, &row);
            built.send(()).expect("says so");
            a.record(change);
        })
    };
    was_built.recv().expect("the show was written and its change built");
    // `set_clip_secret(true)` again, whose tell reaches the lock first.
    let row = clips::set_secret(&store_a, &id, true).expect("hides").expect("a row");
    queue_first(&mut guard, &hidden(&store_a, &row));
    drop(guard);
    shower.join().expect("the show was told");
    settle(&[&a, &b, &a, &b]);

    assert!(clips::is_secret(&shown(&store_a, "sha-hsh").expect("still here")), "the premise: hidden here");
    folder_never_carries(&a, "sk-live-HIDE-SHOW-HIDE");
    if let Some(there) = shown(&store_b, "sha-hsh") {
        assert!(clips::is_secret(&there), "the other Mac shows a clip hidden here");
    }
}

/// Final-regressions #4, the other way round: hide then show, and the hide's tell lands last. What
/// the Nest says is what this Mac's history says after both writes — shown — and not the order the
/// two tells reached the queue in: the other Mac hid a clip shown on this one, for good (a show is
/// never guessed by a reconcile).
#[test]
fn a_hide_whose_tell_lands_after_the_show_that_followed_it_leaves_the_clip_shown_everywhere() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let a = Arc::new(a);
    let id = capture(&store_a, "sha-shown", "shown in the end");
    copied(&a, &store_a, &id);
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-shown").is_some_and(|c| !clips::is_secret(&c)), "the premise: shown on the other Mac");

    let mut guard = lock(&a.intake);
    let (built, was_built) = mpsc::channel();
    let hider = {
        let (a, store, id) = (a.clone(), store_a.clone(), id.clone());
        std::thread::spawn(move || {
            let row = clips::set_secret(&store, &id, true).expect("hides").expect("a row");
            let change = hidden(&store, &row);
            built.send(()).expect("says so");
            a.record(change);
        })
    };
    was_built.recv().expect("the hide was written and its change built");
    let row = clips::set_secret(&store_a, &id, false).expect("shows").expect("a row");
    queue_first(&mut guard, &hidden(&store_a, &row));
    drop(guard);
    hider.join().expect("the hide was told");
    settle(&[&a, &b, &a, &b]);

    assert!(!clips::is_secret(&shown(&store_a, "sha-shown").expect("here")), "the premise: shown here");
    assert!(shown(&store_b, "sha-shown").is_some_and(|c| !clips::is_secret(&c)), "the other Mac hides a clip shown here");
}

/// Final-regressions #1's sync half (D7): a note's autosave and its delete, at once. The save's
/// tell — its note as it was saved — reached the queue after the delete's, and was published above
/// it: the note came back on every Mac, this one included.
#[test]
fn a_notes_save_whose_tell_lands_after_its_delete_never_brings_it_back() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let a = Arc::new(a);
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Budget", "first words").expect("saves").expect("a note");
    a.record(note_saved(&note));
    settle(&[&a, &b]);
    assert!(notes::get(&store_b, &note.id).expect("reads").is_some(), "the premise: the note reached the other Mac");

    let mut guard = lock(&a.intake);
    let (built, was_built) = mpsc::channel();
    let saver = {
        let (a, store, id) = (a.clone(), store_a.clone(), note.id.clone());
        std::thread::spawn(move || {
            // `update_note`: the write, then the tell of the note as written.
            let saved = notes::update(&store, &id, "Budget", "the last words, unsent").expect("saves").expect("a note");
            let change = note_saved(&saved);
            built.send(()).expect("says so");
            a.record(change);
        })
    };
    was_built.recv().expect("the save was written and its change built");
    // `delete_note`, whose tell reaches the lock first.
    assert!(notes::delete(&store_a, &note.id).expect("deletes"));
    queue_first(&mut guard, &LocalChange::NoteRemoved { id: note.id.clone() });
    drop(guard);
    saver.join().expect("the save was told");
    settle(&[&a, &b, &a, &b]);

    assert!(notes::get(&store_a, &note.id).expect("reads").is_none(), "the deleted note came back on this Mac");
    assert!(notes::get(&store_b, &note.id).expect("reads").is_none(), "the deleted note is still on the other Mac");
}

/// D7 (rc-s1): a note made — its save queued — and deleted while sync is off. The delete is not
/// queued (off, nothing is), and the reconcile that turning sync on runs must take back the save
/// still queued from before: published, the note's words went to the folder, and the note came back
/// on the other Mac and on this one.
#[test]
fn a_note_made_and_deleted_while_sync_was_off_never_leaves_this_mac() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Draft", "sk-live-NOTE-MADE-AND-DELETED").expect("saves").expect("a note");
    a.record(note_saved(&note));
    a.set_enabled(false).expect("off");
    assert!(notes::delete(&store_a, &note.id).expect("deletes"));
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    folder_never_carries(&a, "sk-live-NOTE-MADE-AND-DELETED");
    assert!(notes::get(&store_b, &note.id).expect("reads").is_none(), "a note deleted while sync was off is on the other Mac");
    assert!(notes::get(&store_a, &note.id).expect("reads").is_none(), "a note deleted while sync was off came back here");
}

// ---------------------------------------------------------------------------------------------
// Final-upgrade-firstrun #3: what the reconcile tells of what was deleted while sync was off
// ---------------------------------------------------------------------------------------------

/// Final-upgrade-firstrun #3 (D10): a note, a board and a snippet the other Mac has, deleted here
/// while sync was off. The reconcile walked only what is still here, so the deletes never reached
/// the other Mac; now each is told — the note gone from this Mac, the board and the snippet held in
/// their delete windows.
#[test]
fn a_note_a_board_and_a_snippet_deleted_while_sync_was_off_are_deleted_on_the_other_mac() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Groceries", "eggs").expect("saves").expect("a note");
    a.record(note_saved(&note));
    let board = boards::create(&store_a, "Deleted while off").expect("a board");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    let snippet = snippets::create(&store_a, "gone", "deleted while sync was off").expect("a snippet");
    a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
    settle(&[&a, &b, &a]);
    assert!(notes::get(&store_b, &note.id).expect("reads").is_some(), "the premise: the note is on the other Mac");
    assert!(boards::list(&store_b).expect("lists").iter().any(|x| x.id == board.id), "the premise: the board is on the other Mac");
    assert!(snippets::get(&store_b, &snippet.id).expect("reads").is_some(), "the premise: the snippet is on the other Mac");

    a.set_enabled(false).expect("off");
    assert!(notes::delete(&store_a, &note.id).expect("deletes"));
    boards::delete(&store_a, &board.id, std::time::SystemTime::now()).expect("deleted");
    snippets::delete(&store_a, &snippet.id, std::time::SystemTime::now()).expect("deleted");
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);

    assert!(notes::get(&store_b, &note.id).expect("reads").is_none(), "a note deleted while sync was off is still on the other Mac");
    assert!(!boards::list(&store_b).expect("lists").iter().any(|x| x.id == board.id), "a board deleted while sync was off is still on the other Mac");
    assert!(snippets::get(&store_b, &snippet.id).expect("reads").is_none(), "a snippet deleted while sync was off is still on the other Mac");
    assert!(notes::get(&store_a, &note.id).expect("reads").is_none(), "the deleted note came back here");
}

// ---------------------------------------------------------------------------------------------
// rc-s1 (D6): the capture path's tell waits for nothing
// ---------------------------------------------------------------------------------------------

/// D6: capture told sync of each copy synchronously, and the queue's write waits up to the 30 s
/// busy timeout for a long commit — capture stalled meanwhile. Now the capture path's tell notes the
/// copy in memory and returns; the sync thread queues it before the next round. Here a long commit —
/// another connection holding the database's write lock — is in progress when the copy is told.
#[test]
fn a_copy_told_during_a_long_commit_is_noted_at_once_and_reaches_the_other_mac_after() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-during-commit", "copied during a long commit");
    let commit = persist::open_connection(&a.deps.db_path).expect("a connection");
    commit.execute_batch("BEGIN IMMEDIATE").expect("holds the write lock");
    a.record_capture(&id);
    assert_eq!(lock(&a.captures).as_slice(), [(id.clone(), 1)], "the copy was not noted for the sync thread");
    commit.execute_batch("ROLLBACK").expect("the commit ends");
    settle(&[&a, &b]);
    assert!(lock(&a.captures).is_empty(), "the sync thread did not queue the copy it was told of");
    assert!(shown(&store_b, "sha-during-commit").is_some(), "the copy never reached the other Mac");
}

/// D6, "losing nothing on quit": a copy noted and not queued yet when Dibs quits is queued on the
/// way out (`on_exit` → `flush_on_exit`), so the next launch sends it.
#[test]
fn a_copy_noted_and_not_yet_queued_when_dibs_quits_reaches_the_other_mac_after_the_next_launch() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let secrets = a.deps.secrets.clone();
    let id = capture(&store_a, "sha-at-quit", "copied just before quitting");
    a.record_capture(&id);
    a.flush_captures_on_exit();
    drop(a);
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(secrets.load_key().expect("reads").expect("a key"))), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-at-quit").is_some(), "a copy told just before a quit was lost");
}

/// D6's bound: at most `CAPTURES_MAX` copies wait in memory. One told past it is not kept, and the
/// next flush asks for a reconcile, which seeds every clip new to the Nest: it still arrives.
#[test]
fn a_copy_told_past_the_bound_is_found_by_the_reconcile() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    // Copies of rows gone by the time they are queued fill the bound, and queue nothing.
    for n in 0..CAPTURES_MAX {
        a.record_capture(&format!("a-row-gone-since-{n}"));
    }
    let id = capture(&store_a, "sha-past-the-bound", "told when the bound was full");
    a.record_capture(&id);
    assert_eq!(lock(&a.captures).len(), CAPTURES_MAX, "the bound was not kept");
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-past-the-bound").is_some(), "a copy told past the bound was lost");
}

// ---------------------------------------------------------------------------------------------
// Final-upgrade-firstrun #13 (D12): what the size budgets evict leaves sync's copy too
// ---------------------------------------------------------------------------------------------

fn sync_content_rows(store: &Store) -> i64 {
    store.conn().query_row("SELECT COUNT(*) FROM sync_content", [], |r| r.get(0)).expect("counts")
}

/// D12: sync's state keeps every clip's inline content for the Nest — this Mac's and the other
/// Macs' — and when the count or byte budget evicted a clip here, nothing pruned it, so the
/// database grew past what the budget let the history keep. Now the round after an eviction
/// forgets it from sync's copy too. The other Mac keeps the clip (a size eviction is this Mac's
/// alone), and a copy made later anywhere brings it back here.
#[test]
fn a_clip_the_count_budget_evicts_here_leaves_syncs_copy_and_stays_on_the_other_mac() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let insert = |hash: &str, text: &str, at: &str| {
        let id = clips::new_id();
        clips::insert(
            &store_a,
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
    };
    for (hash, text, at) in [("sha-old", "evicted here, kept there", "2026-10-25T09:00:00Z"), ("sha-new", "kept here", "2026-10-29T09:00:00Z")] {
        let id = insert(hash, text, at);
        copied(&a, &store_a, &id);
    }
    settle(&[&a, &b, &a]);
    assert!(shown(&store_b, "sha-old").is_some(), "the premise: it synced");
    let before = sync_content_rows(&store_a);

    a.deps.settings.set("clipboard.historySize", serde_json::json!(1)).expect("set");
    let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
    let report = clips::evict_at(&store_a, &policy, (a.deps.clock)()).expect("evicts");
    assert_eq!(report.by_count, 1, "the premise: the count budget evicted one");
    a.note_evicted_clips(&report.removed_ids);
    settle(&[&a, &b]);
    assert_eq!(sync_content_rows(&store_a), before - 1, "sync kept its copy of a clip the budget evicted here");
    assert!(shown(&store_a, "sha-old").is_none(), "the evicted clip came back here");
    assert!(shown(&store_b, "sha-old").is_some(), "a size eviction here deleted the clip on the other Mac");

    // Copied again on the other Mac: a copy after the eviction, with its content.
    let there = shown(&store_b, "sha-old").expect("there");
    copied(&b, &store_b, &there.id);
    settle(&[&b, &a, &b, &a]);
    let back = shown(&store_a, "sha-old").expect("a copy made after the eviction did not come back here");
    assert_eq!(clips::plain_text(&store_a, &back.id).expect("reads").as_deref(), Some("evicted here, kept there"));
}

// ---------------------------------------------------------------------------------------------
// The final sync re-check (ff2-data2): #8, #9, #10, #25
// ---------------------------------------------------------------------------------------------

/// Re-check #8 (D14): a note too large to send keeps this Mac's words when another Mac edits it.
/// The other Mac's edit — a new title — carries the body the Nest holds, the one this Mac's unsent
/// change never replaced, and the apply wrote it over this Mac's note: the words that could not be
/// sent were lost here too. Now this Mac takes the title and keeps its words.
#[test]
fn a_note_too_large_to_send_keeps_this_macs_words_when_another_mac_renames_it() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Big", "small first").expect("saves").expect("a note");
    a.record(note_saved(&note));
    settle(&[&a, &b]);
    assert!(notes::get(&store_b, &note.id).expect("reads").is_some(), "the premise: the note synced");
    let huge = "\"\n".repeat(600_000);
    let big = notes::update(&store_a, &note.id, "Big", &huge).expect("saves").expect("a note");
    a.record(note_saved(&big));
    settle(&[&a, &b]);
    let on_b = notes::get(&store_b, &note.id).expect("reads").expect("a note");
    assert_eq!(on_b.body, "small first", "the premise: the large body was not sent");
    let renamed = notes::update(&store_b, &note.id, "Big (renamed on B)", &on_b.body).expect("saves").expect("a note");
    b.record(note_saved(&renamed));
    settle(&[&a, &b, &a, &b]);
    let here = notes::get(&store_a, &note.id).expect("reads").expect("a note");
    assert_eq!(here.body.len(), huge.len(), "this Mac's unsent words were written over by the other Mac's edit");
    assert_eq!(here.title, "Big (renamed on B)", "the other Mac's new title was not taken");
}

/// Re-check #9 (D10): a note deleted here while sync was off, and edited on the other Mac after —
/// words this Mac never saw. The removal the reconcile told was stamped above the edit, and the
/// note went from every Mac with those words. Now a delete is told only of a note the Nest still
/// holds as this Mac last applied it; edited since, the edit wins, and the note comes back here
/// whole with it (design §5.2: a removal and a later edit).
#[test]
fn a_note_deleted_while_sync_was_off_and_edited_on_the_other_mac_since_keeps_the_edit_everywhere() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Shared", "first words").expect("saves").expect("a note");
    a.record(note_saved(&note));
    settle(&[&a, &b]);
    assert!(notes::get(&store_b, &note.id).expect("reads").is_some(), "the premise: the note synced");
    a.set_enabled(false).expect("off");
    assert!(notes::delete(&store_a, &note.id).expect("deletes"));
    let edited = notes::update(&store_b, &note.id, "Shared", "words B added after A's delete").expect("saves").expect("a note");
    b.record(note_saved(&edited));
    settle(&[&b]);
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    let words = |store: &Store| notes::get(store, &note.id).expect("reads").map(|n| n.body);
    assert_eq!(words(&store_b).as_deref(), Some("words B added after A's delete"), "a delete made without seeing the other Mac's edit removed it there");
    assert_eq!(words(&store_a).as_deref(), Some("words B added after A's delete"), "the edited note did not come back here");
}

/// Re-check #10 (D6): a copy noted in memory and not queued when Dibs dies — a crash, a force-quit
/// in a long round — was lost: the relaunch had nothing to reconcile from. The first copy noted
/// leaves a mark beside `dibs.db`; the next start finds it and reconciles, which seeds the copy.
#[test]
fn a_copy_noted_and_never_queued_before_a_crash_reaches_the_other_mac_after_the_relaunch() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let secrets = a.deps.secrets.clone();
    let id = capture(&store_a, "sha-crash", "copied just before a crash");
    a.record_capture(&id);
    drop(a); // no flush: the process died
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(secrets.load_key().expect("reads").expect("a key"))), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-crash").is_some(), "a copy noted before a crash was lost");
}

/// Re-check #25 (D6's bound): copies of one clip count on it, so a burst of re-copies keeps its
/// copies and its order, and fills nothing: the bound is on clips. Before, each copy took a place,
/// and past 4096 a re-copy's order was lost to the reconcile.
#[test]
fn re_copies_of_one_clip_noted_in_a_burst_count_on_it_and_take_one_place() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let id = capture(&store_a, "sha-burst", "copied again and again");
    for _ in 0..CAPTURES_MAX + 10 {
        a.record_capture(&id);
    }
    assert_eq!(lock(&a.captures).as_slice(), [(id.clone(), (CAPTURES_MAX + 10) as u32)], "re-copies of one clip were not counted on it");
    assert!(!a.captures_lost.load(Ordering::SeqCst), "re-copies of one clip filled the bound");
    settle(&[&a, &b]);
    assert!(shown(&store_b, "sha-burst").is_some());
}

/// Re-check #25 (the quit's flush): the way out waits at most `EXIT_BUSY_TIMEOUT` for the
/// database, never the 30 s busy timeout of a commit in flight; what it could not queue keeps its
/// mark, and the next start reconciles it.
#[test]
fn a_quit_during_a_long_commit_leaves_the_copies_noted_for_the_next_start() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let secrets = a.deps.secrets.clone();
    let id = capture(&store_a, "sha-quit-in-commit", "copied as Dibs quit during a commit");
    a.record_capture(&id);
    let commit = persist::open_connection(&a.deps.db_path).expect("a connection");
    commit.execute_batch("BEGIN IMMEDIATE").expect("holds the write lock");
    a.flush_captures_on_exit();
    assert!(a.captures_pending_file().exists(), "the mark went though the copy was not queued");
    commit.execute_batch("ROLLBACK").expect("the commit ends");
    drop(a);
    let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(secrets.load_key().expect("reads").expect("a key"))), "HW-A");
    let a = SyncService::new(deps_a);
    a.start();
    settle(&[&a, &b, &a, &b]);
    assert!(shown(&store_b, "sha-quit-in-commit").is_some(), "a copy a bounded quit could not queue was lost");
}

/// Re-check #9, where the fingerprint decides: a board deleted here while sync was off, renamed on
/// the other Mac since, and this Mac at the board cap — so the round's apply cannot bring the
/// renamed board back here (it waits for room), and it is still held in this Mac's delete window
/// when the reconcile looks. Its Nest fingerprint is not what this Mac last applied: the delete is
/// not told, and the other Mac keeps the board it renamed.
#[test]
fn a_board_deleted_while_off_and_renamed_elsewhere_since_is_not_deleted_there_even_when_it_cannot_come_back_here() {
    let home = tempfile::tempdir().expect("scratch");
    let (a, store_a, b, store_b) = pair(home.path());
    let board = boards::create(&store_a, "Shared board").expect("a board");
    a.record(board_changed(&store_a, &board.id).expect("reads"));
    settle(&[&a, &b]);
    assert!(boards::list(&store_b).expect("lists").iter().any(|x| x.id == board.id), "the premise: the board synced");
    a.set_enabled(false).expect("off");
    boards::delete(&store_a, &board.id, std::time::SystemTime::now()).expect("deleted");
    for n in boards::list(&store_a).expect("lists").len()..boards::MAX_BOARDS {
        boards::create(&store_a, &format!("Made while off {n}")).expect("a board");
    }
    boards::rename(&store_b, &board.id, "Renamed on B").expect("renamed");
    b.record(board_changed(&store_b, &board.id).expect("reads"));
    settle(&[&b]);
    a.set_enabled(true).expect("on");
    settle(&[&a, &b, &a, &b]);
    let there = boards::list(&store_b).expect("lists").into_iter().find(|x| x.id == board.id);
    assert_eq!(there.map(|x| x.name).as_deref(), Some("Renamed on B"), "a delete made without seeing the rename removed the board there");
}

/// Re-check #9 meets ff2-life2's removals pass (#1): a Mac alone whose backup put a note in the
/// folder, the backup turned off since — removals mode. The note deleted while sync was off still
/// reaches that copy when sync is on again: the removals pass runs the Deletes phase too, after a
/// pull, and nobody edited the note since, so the Nest holds it as this Mac last applied it. A Mac
/// that joins later does not get the note.
#[test]
fn a_note_deleted_while_sync_was_off_on_a_mac_alone_with_its_copy_reaches_the_copy() {
    let home = tempfile::tempdir().expect("scratch");
    let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::holding(NestKey::generate().expect("random"))), "HW-A");
    let settings = deps_a.settings.clone();
    settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
    let note = notes::create(&store_a).expect("a note");
    let note = notes::update(&store_a, &note.id, "Kept in the copy", "words the backup holds").expect("saves").expect("a note");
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
    a.set_enabled(false).expect("off");
    assert!(notes::delete(&store_a, &note.id).expect("deletes"));
    a.set_enabled(true).expect("on");
    for t in ["t5", "t6", "t7"] {
        a.round(t);
    }
    let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
    let b = SyncService::new(deps_b);
    b.join(&a.recovery_code().expect("the code")).expect("joins");
    assert!(notes::get(&store_b, &note.id).expect("reads").is_none(), "a Mac that joined later has a note deleted while sync was off");
}
