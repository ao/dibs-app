//! Chaos for boards and snippets (design §9): what happens to them when the world misbehaves
//! underneath — a 0.3.0 history migrated, a migration that cannot finish, a write cut off half-way,
//! rows another build or a damaged file left behind.
//!
//! The promise each test holds is the store's: **a committed board or snippet is never half there,
//! and nothing on disk makes Dibs panic.** Damage is read past — clamped, skipped or repaired the
//! next time the list is written — never trusted into a crash.

use dibs_lib::contracts::{ClipKind, ClipSource};
use dibs_lib::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
use dibs_lib::store::{boards, migrations, snippets, Store};
use std::path::Path;

fn clip(store: &Store, hash: &str, text: &str) -> String {
    clips::insert(
        store,
        &NewClip {
            id: clips::new_id(),
            kind: ClipKind::Text,
            hash: hash.to_owned(),
            preview_text: text.to_owned(),
            source: ClipSource { bundle_id: None, app_name: None },
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor { uti: "public.utf8-plain-text".into(), bytes: FlavorBytes::Inline(text.as_bytes().to_vec()) }],
            copied_at: "2026-10-29T10:00:00Z".into(),
        },
    )
    .unwrap()
    .id
}

/// Every object migration 10 makes, sync's half and this stream's, dropped — and the version put
/// back to 9. What is left is a 0.3.0 history: schema 9 is schema 10 less exactly these.
fn back_to_schema_nine(db: &Path) {
    let conn = rusqlite::Connection::open(db).unwrap();
    let objects: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT type, name FROM sqlite_master
                  WHERE (name LIKE 'sync_%' OR name LIKE 'idx_sync_%' OR name LIKE 'board%' OR name LIKE 'idx_board%'
                         OR name LIKE 'snippet%' OR name LIKE 'idx_snippet%')
                    AND type IN ('table', 'trigger')",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
    };
    assert!(objects.len() >= 10, "found only {objects:?}: the schema-9 fixture would not be one");
    for (kind, name) in objects {
        conn.execute_batch(&format!("DROP {} IF EXISTS \"{name}\";", kind.to_uppercase())).unwrap();
    }
    conn.pragma_update(None, "user_version", 9).unwrap();
}

/// A 0.3.0 history with clips in it opens at 10, with its boards and snippets tables, every clip
/// where it was — and the copy taken before the migration is a whole schema-9 file.
#[test]
fn a_0_3_0_history_is_copied_aside_and_migrated_with_every_clip_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("dibs.db");
    {
        let store = Store::open(&db).unwrap();
        for i in 0..50 {
            clip(&store, &format!("h{i}"), &format!("clip number {i}"));
        }
    }
    back_to_schema_nine(&db);

    let store = Store::open(&db).unwrap();
    assert_eq!(migrations::current_version(&store.conn()).unwrap(), migrations::LATEST_VERSION);
    assert_eq!(clips::count(&store).unwrap(), 50, "no clip lost to the migration");
    let b = boards::create(&store, "Acme").unwrap();
    assert_eq!(boards::list(&store).unwrap()[0].id, b.id, "the boards tables are there and work");
    snippets::create(&store, "sig", "Best").unwrap();

    let copy = migrations::backup_path(&db, migrations::LATEST_VERSION);
    let old = rusqlite::Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(migrations::current_version(&old).unwrap(), 9);
    let in_copy: i64 = old.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
    assert_eq!(in_copy, 50);
    let boards_in_copy: i64 = old
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'boards'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(boards_in_copy, 0, "the copy is the history as it was");
}

/// Migration 10 is one transaction for both halves: one that cannot finish — here, a table already
/// in the way of the boards half — leaves the file at 9 with **no** sync table either, so the
/// previous build still opens it, and the next launch tries again.
#[test]
fn a_migration_ten_that_cannot_finish_leaves_schema_nine_whole() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("dibs.db");
    {
        let store = Store::open(&db).unwrap();
        clip(&store, "h", "kept");
    }
    back_to_schema_nine(&db);
    rusqlite::Connection::open(&db).unwrap().execute_batch("CREATE TABLE snippets (x);").unwrap();

    assert!(Store::open(&db).is_err(), "a migration that fails is an error, never a half-migrated store");
    let conn = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(migrations::current_version(&conn).unwrap(), 9);
    let sync_tables: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'sync_%' OR name = 'boards'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sync_tables, 0, "the sync half rolled back with the boards half");
    let clips: i64 = conn.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
    assert_eq!(clips, 1);

    // With the obstacle gone, the next launch finishes it.
    conn.execute_batch("DROP TABLE snippets;").unwrap();
    drop(conn);
    let store = Store::open(&db).unwrap();
    assert_eq!(migrations::current_version(&store.conn()).unwrap(), migrations::LATEST_VERSION);
}

/// Putting many clips on a board is one transaction: a write cut off half-way — a full disk, a
/// lock lost, here a trigger that fails the 250th row — leaves the board as it was, not with 249.
#[test]
fn adding_many_clips_is_all_or_nothing() {
    let store = Store::open_in_memory().unwrap();
    let b = boards::create(&store, "Acme").unwrap();
    let ids: Vec<String> = (0..500).map(|i| clip(&store, &format!("h{i}"), &format!("c{i}"))).collect();
    store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER chaos_cut BEFORE INSERT ON board_clips
             WHEN (SELECT COUNT(*) FROM board_clips) >= 249 BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
        )
        .unwrap();
    assert!(boards::add(&store, &b.id, &ids).is_err());
    let rows: i64 = store.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "a cut-off add left part of itself behind");
    store.conn().execute_batch("DROP TRIGGER chaos_cut;").unwrap();
    assert_eq!(boards::add(&store, &b.id, &ids).unwrap().added, 500, "and the next try puts them all on");
}

/// Rows no build of this one wrote — damage, or a newer build — are read past without a panic: a
/// position that is not an order key, a name far over the limit, a membership whose board is gone,
/// a snippet whose body is not a template anyone could parse. Moving and adding still work, and the
/// list gives the damaged keys fresh ones the first time it is written.
#[test]
fn damaged_rows_are_read_past_and_repaired_by_the_next_write() {
    let store = Store::open_in_memory().unwrap();
    let a = boards::create(&store, "A").unwrap();
    let ids: Vec<String> = (0..3).map(|i| clip(&store, &format!("h{i}"), &format!("c{i}"))).collect();
    boards::add(&store, &a.id, &ids).unwrap();
    {
        let conn = store.conn();
        conn.execute("UPDATE board_clips SET position = 'not a key!'", []).unwrap();
        conn.execute(
            "INSERT INTO boards (id, name, fold, position, created_at, updated_at) VALUES ('long', ?1, 'long', '', 'x', 'x')",
            [&"n".repeat(10_000)],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES ('gone', 'h0', 'a0', 'x')",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute(
            "INSERT INTO snippets (id, name, fold, body, created_at, updated_at) VALUES ('s', 'odd', 'odd', ?1, 'x', 'x')",
            [&"{date:{{{{\\\\\\{clipboard:999999}".repeat(500)],
        )
        .unwrap();
    }

    let list = boards::list(&store).unwrap();
    assert_eq!(list.len(), 2, "both boards are listed, the damaged one too");
    assert_eq!(boards::clips(&store, &a.id).unwrap().len(), 3);
    assert!(boards::move_clip(&store, &a.id, &ids[0], boards::Direction::Down).is_ok(), "a move over damaged keys respreads them");
    // The board with no position at all sorts first, and moves down past A like any other.
    assert_eq!(boards::list(&store).unwrap()[0].id, "long");
    assert!(boards::move_board(&store, "long", boards::Direction::Down).unwrap());
    assert_eq!(boards::list(&store).unwrap()[0].id, a.id);
    let moved: Vec<String> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT position FROM board_clips WHERE board_id = ?1").unwrap();
        stmt.query_map([&a.id], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert!(moved.iter().all(|k| dibs_lib::boards::order::is_valid(k)), "the board's keys were repaired: {moved:?}");
    let more = clip(&store, "h9", "c9");
    assert_eq!(boards::add(&store, &a.id, &[more]).unwrap().added, 1);
    let on = boards::boards_for_clip(&store, &ids[0]).unwrap();
    assert_eq!(on.len(), 1, "a membership of a board that does not exist names no board: {on:?}");

    let odd = snippets::list(&store).unwrap().into_iter().find(|s| s.name == "odd").unwrap();
    assert!(odd.preview.chars().count() <= snippets::PREVIEW_CHARS);
    assert!(snippets::get(&store, "s").unwrap().is_some());
}

// ─── A snippet's paste, when the world moves under it ─────────────────────────────────────────

use dibs_lib::platform::{Clipboard, FlavorRead, PlatformError};
use dibs_lib::snippets::commands::{copy_into, preview_at, SnippetAnswer};
use dibs_lib::snippets::expand::Formats;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// A pasteboard another application takes half-way through a write: the first flavour lands, and
/// the write fails as `PlatformError::PartlyWritten`, with the counts it did make.
#[derive(Default)]
struct TakenMidWrite {
    count: AtomicU64,
    holds: Mutex<Vec<(String, Vec<u8>)>>,
}

impl Clipboard for TakenMidWrite {
    fn change_count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }
    fn types(&self) -> Vec<String> {
        let mut types: Vec<String> = self
            .holds
            .lock()
            .unwrap()
            .iter()
            .map(|(uti, _)| uti.clone())
            .collect();
        if !types.is_empty() && !types.iter().any(|uti| uti == dibs_lib::self_write::OWN_WRITE_UTI) {
            types.push(dibs_lib::self_write::OWN_WRITE_UTI.to_owned());
        }
        types
    }
    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
        match self.holds.lock().unwrap().iter().find(|(u, _)| u == uti) {
            Some((_, bytes)) if bytes.len() as u64 > max_bytes => FlavorRead::TooLarge { bytes: bytes.len() as u64 },
            Some((_, bytes)) => FlavorRead::Bytes(bytes.clone()),
            None => FlavorRead::Absent,
        }
    }
    fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> dibs_lib::platform::Result<()> {
        self.replace_contents_counted(flavors).map(|_| ())
    }
    fn replace_contents_counted(&self, flavors: &[(String, Vec<u8>)]) -> dibs_lib::platform::Result<std::ops::RangeInclusive<u64>> {
        let first = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        *self.holds.lock().unwrap() = flavors.iter().take(1).cloned().collect();
        let last = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        Err(PlatformError::PartlyWritten { counts: first..=last, why: "another application took the pasteboard".into() })
    }
    fn tiff_from_png(&self, _png: &[u8], _profile: Option<&[u8]>) -> dibs_lib::platform::Result<Vec<u8>> {
        Err(PlatformError::Failed("no images here".into()))
    }
}

fn at(text: &str) -> jiff::Zoned {
    text.parse().unwrap()
}

/// Design §9: a pasteboard write that fails mid-paste **says so, records nothing and moves no
/// frecency**. The half it left is marked as Dibs's own writing, so the poller does not make a
/// clip of it, and the snippet's use count is where it was.
#[test]
fn a_snippet_whose_write_fails_half_way_says_so_records_nothing_and_counts_no_use() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let sig = snippets::create(&store, "sig", "Best,\nSam").unwrap();
    let board = TakenMidWrite::default();

    let said = copy_into(&store, &board, Formats::default(), &sig.id, vec![], at("2026-10-29T10:00:00[UTC]"), false).unwrap_err();
    assert!(said.contains("could not be put on the clipboard") && said.contains("another application"), "{said}");
    let used = snippets::list(&store).unwrap().into_iter().find(|s| s.id == sig.id).unwrap();
    assert_eq!((used.use_count, used.used_at), (0, None), "a paste that failed moved the snippet's frecency");

    // The private marker is present but its exact registration says AppKit only wrote a fragment,
    // so capture refuses before treating that fragment as the user's copy.
    let settings = dibs_lib::settings::Settings::load(dir.path());
    assert!(
        dibs_lib::capture::capture_once(
            &board,
            &dibs_lib::platform::fake::FakeFocusedApp::new(),
            &store,
            &settings,
            dir.path(),
        )
        .unwrap()
        .is_none(),
        "the half-written paste was recorded as a copy"
    );
    assert_eq!(clips::count(&store).unwrap(), 0);
}

/// Design §9: a `{clipboard}` clip erased between the lookup and the read is refused — "that clip
/// is gone" — never replaced by the next one, which the preview never showed.
#[test]
fn a_clipboard_clip_erased_between_the_lookup_and_the_read_is_refused() {
    let store = Store::open_in_memory().unwrap();
    clip(&store, "older", "the older clip");
    let newest = clip(&store, "newest", "the newest clip");
    let found = snippets::ClipboardClips::newest(&store, 1).unwrap();
    assert_eq!(found.text(&store, 0).unwrap().as_deref(), Some("the newest clip"));

    clips::delete(&store, &newest).unwrap();
    assert_eq!(found.text(&store, 0), Err("that clip is gone".to_owned()));
    // Looked up again, it is the clip that is newest now.
    let again = snippets::ClipboardClips::newest(&store, 1).unwrap();
    assert_eq!(again.text(&store, 0).unwrap().as_deref(), Some("the older clip"));
}

/// Design §9: the clock goes past midnight while an input sheet is open. The sheet's preview said
/// the 29th; the paste, expanded again when it is made, says the 30th — the webview sends the
/// answers, never the text a preview showed.
#[test]
fn a_paste_after_midnight_says_the_new_day_whatever_the_open_sheet_showed() {
    let store = Store::open_in_memory().unwrap();
    let today = snippets::create(&store, "today", "{date} for {input:Name}").unwrap();
    let answers = || vec![SnippetAnswer { label: "Name".into(), value: "Sam".into() }];
    let before = preview_at(&store, Formats::default(), &today.id, answers(), at("2026-10-29T23:59:59[Asia/Dubai]"), false);
    assert_eq!(before.text.as_deref(), Some("2026-10-29 for Sam"));

    let board = dibs_lib::platform::fake::FakeClipboard::new();
    copy_into(&store, &board, Formats::default(), &today.id, answers(), at("2026-10-30T00:00:01[Asia/Dubai]"), false).unwrap();
    let pasted = match board.read_at_most("public.utf8-plain-text", 1 << 20) {
        FlavorRead::Bytes(bytes) => String::from_utf8(bytes).unwrap(),
        _ => panic!("nothing was written"),
    };
    assert_eq!(pasted, "2026-10-30 for Sam");
}
