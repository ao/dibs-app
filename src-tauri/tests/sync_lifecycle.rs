//! Sync's lifecycle and pipeline privacy, engine by engine (stream FX-S1, 0.4.0): what a hide does to
//! what is still waiting to leave, what the sync state keeps of a clip, what a re-seed may bring
//! back, and how long a clip waits for an erase that may be on its way.
//!
//! Each "Mac" is an `Engine` with its own database and a `FakeHistory`, over one `FakeNest`, as in
//! `tests/sync_engine.rs` (whose helpers these follow). Every wait is a bounded number of rounds.

use std::path::Path;
use std::sync::Arc;

use dibs_lib::sync::backend::fake::{FakeHistory, FakeNest, Faults};
use dibs_lib::sync::backend::Nest;
use dibs_lib::sync::crypto::{self, NestKey};
use dibs_lib::sync::devices;
use dibs_lib::sync::engine::{Admission, Config, Engine, RoundReport};
use dibs_lib::sync::keys::{self, Shape};
use dibs_lib::sync::local::{self, LocalChange, LocalClip, LocalFlavor};
use dibs_lib::sync::persist::SyncDb;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const TEXT: &str = "public.utf8-plain-text";

struct Mac {
    name: &'static str,
    engine: Engine,
    history: FakeHistory,
    tick: u32,
}

fn config_for(device: dibs_lib::sync::DeviceUuid, name: &str) -> Config {
    let mut cfg = Config::new(device, name, "0.4.0");
    cfg.stall_polls = 3;
    cfg.failure_polls = 2;
    cfg.download_polls = 3;
    cfg.registry_every = 1;
    // The waits for a missing file are rounds alone here, as they were: the time bound has tests
    // of its own, on a clock they turn (`a_vanished_mac_stops_the_round_only_after_the_time_bound`).
    cfg.missing_wait = std::time::Duration::ZERO;
    cfg
}

fn open_mac(name: &'static str, nest: Arc<dyn Nest>, key: &NestKey, conn: Connection, tune: impl FnOnce(&mut Config)) -> Mac {
    let device = devices::derive_device_id(&format!("HW-{name}"), key);
    let mut cfg = config_for(device, name);
    tune(&mut cfg);
    let engine = Engine::open(conn, Box::new(nest), key.clone(), cfg).expect("the engine opens");
    Mac { name, engine, history: FakeHistory::default(), tick: 0 }
}

fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    SyncDb::create_tables(&conn).expect("tables");
    conn
}

fn file_db(path: &Path) -> Connection {
    let fresh = !path.exists();
    let conn = Connection::open(path).expect("a database file");
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;").expect("pragmas");
    if fresh {
        SyncDb::create_tables(&conn).expect("tables");
    }
    conn
}

fn mac(name: &'static str, nest: &Arc<FakeNest>, key: &NestKey) -> Mac {
    open_mac(name, nest.clone(), key, memory_db(), |_| {})
}

impl Mac {
    fn now(&mut self) -> String {
        self.tick += 1;
        format!("2026-10-28T10:{:02}:{:02}.000Z", (self.tick / 60) % 60, self.tick % 60)
    }

    fn did(&self, change: LocalChange) -> Admission {
        self.engine.record(&change).expect("the queue is writable")
    }

    fn sync(&mut self) -> RoundReport {
        let now = self.now();
        self.engine.round(&mut self.history, &now).expect("a round does not fail outright")
    }

    fn device(&self) -> dibs_lib::sync::DeviceUuid {
        self.engine.config().device.clone()
    }
}

fn settle(macs: &mut [&mut Mac]) {
    for _ in 0..4 {
        for m in macs.iter_mut() {
            m.sync();
        }
    }
}

fn text_clip(hash: &str, id: &str, text: &str) -> LocalClip {
    LocalClip {
        hash: hash.to_owned(),
        id: id.to_owned(),
        utis: vec![TEXT.to_owned()],
        preview: text.chars().take(80).collect(),
        source_bundle_id: "com.apple.Safari".to_owned(),
        source_name: "Safari".to_owned(),
        first_copied_at: "2026-10-28T09:00:00.000Z".to_owned(),
        last_copied_at: "2026-10-28T09:00:00.000Z".to_owned(),
        pinned: false,
        pin_alias: None,
        label: None,
        secret: false,
        flavors: vec![LocalFlavor { uti: TEXT.to_owned(), size: text.len() as u64, inline_hex: Some(hex::encode(text)), path: None }],
        facts: Default::default(),
    }
}

fn copy(m: &Mac, hash: &str, text: &str) {
    assert_eq!(m.did(LocalChange::Captured { clip: text_clip(hash, &format!("{}-{hash}", m.name), text) }), Admission::Queued);
}

/// Every object in the Nest, opened with the secret: what anyone with the secret could read.
fn plaintexts(nest: &FakeNest, key: &NestKey) -> Vec<(String, Vec<u8>)> {
    nest.keys()
        .into_iter()
        .filter(|k| keys::recognise(k).is_some())
        .filter_map(|k| {
            let bytes = nest.peek(&k)?;
            crypto::open(key, &k, &bytes).ok().map(|p| (k, p))
        })
        .collect()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn log_keys(nest: &FakeNest, device: &dibs_lib::sync::DeviceUuid) -> Vec<String> {
    nest.keys().into_iter().filter(|k| matches!(keys::recognise(k), Some(Shape::Sealed { device: d, .. }) if &d == device)).collect()
}

/// Security #2: a clip copied, stamped, and waiting in the outbox because publishing is blocked (a
/// full disk), then hidden: its text never leaves the Mac — not when the disk is freed, not ever.
/// The hide rewrote what was waiting; it does not only follow it.
#[test]
fn a_clip_hidden_while_its_capture_waits_in_the_outbox_never_leaves_the_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    nest.set_faults(Faults { disk_full_after: Some(0), ..Faults::default() });
    copy(&a, "sha-hide", "sk-live-HIDE-ME-0451");
    a.sync();
    assert!(plaintexts(&nest, &key).iter().all(|(_, p)| !contains(p, "sk-live-HIDE-ME")), "the premise: nothing published while the disk is full");
    a.did(LocalChange::Hidden { hash: "sha-hide".into(), secret: true, clip: None });
    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "sk-live-HIDE-ME"), "{object} carries the hidden clip's text");
    }
    if let Some(there) = b.history.clips.get("sha-hide") {
        assert!(there.flavors.iter().all(|f| f.bytes.as_ref().is_none_or(|bytes| !contains(bytes, "sk-live-HIDE-ME"))), "the other Mac holds the text");
        assert!(!there.preview_text.contains("sk-live-HIDE-ME"), "the other Mac shows the text");
    }
}

/// Security #12: a large flavour waiting to be published — the disk holding the folder is full —
/// leaves neither its bytes nor the clip's bare content hash in `sync_state`, which is not sealed.
#[test]
fn a_blob_waiting_to_publish_leaves_no_clip_bytes_or_bare_content_hash_in_the_sync_state() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("dibs.db");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::with_faults(Faults { disk_full_after: Some(0), ..Faults::default() }));
    let mut a = open_mac("a", nest.clone(), &key, file_db(&path), |_| {});
    let text = format!("PROBE-40K-{}", "x".repeat(40 * 1024));
    copy(&a, "sha-big-40k", &text);
    a.sync();
    let reader = Connection::open(&path).expect("a second connection");
    let state: Vec<(String, String)> = {
        let mut stmt = reader.prepare("SELECT key, value FROM sync_state").expect("prepare");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).expect("query").map(|r| r.expect("row")).collect()
    };
    assert!(state.iter().any(|(k, _)| k == "pending_blobs"), "the premise: a blob waits: {:?}", state.iter().map(|(k, _)| k).collect::<Vec<_>>());
    for (k, v) in &state {
        assert!(!v.contains(&hex::encode(&text.as_bytes()[..64])), "{k} holds the clip's bytes");
        assert!(!v.contains("PROBE-40K"), "{k} holds the clip's text");
        assert!(!v.contains("sha-big-40k"), "{k} names the clip by its bare content hash");
    }
}

/// Security #12: what the apply records of a snippet — a hidden one's body is often a secret — is
/// not a bare SHA-256 of it, which a short body is a brute force away from.
#[test]
fn the_apply_bookkeeping_holds_no_bare_digest_of_a_snippets_body() {
    let dir = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let path = dir.path().join("b.db");
    let mut b = open_mac("b", nest.clone(), &key, file_db(&path), |_| {});
    a.did(LocalChange::SnippetChanged {
        id: "snippet-1".into(),
        now: Some(local::SnippetNow { name: "pin".into(), body: "4921".into(), secret: false }),
        seed: false,
    });
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.snippets.contains_key("snippet-1"), "the premise: the snippet arrived");
    // `apply::fingerprint_of`, as it stood: SHA-256 over each part's length and bytes.
    let bare = |parts: &[&str]| -> Vec<u8> {
        let mut h = Sha256::new();
        for p in parts {
            h.update((p.len() as u64).to_le_bytes());
            h.update(p.as_bytes());
        }
        h.finalize().to_vec()
    };
    let guesses = [bare(&["pin", "4921", "0"]), bare(&["pin", "4921", "1"])];
    let reader = Connection::open(&path).expect("a second connection");
    let mut stmt = reader.prepare("SELECT fingerprint FROM sync_applied").expect("prepare");
    let prints: Vec<Vec<u8>> = stmt.query_map([], |r| r.get(0)).expect("query").map(|r| r.expect("row")).collect();
    assert!(!prints.is_empty());
    for print in prints {
        for guess in &guesses {
            assert!(!print.starts_with(guess), "a bare digest of the snippet's body is in sync_applied");
        }
    }
}

/// Security #6: a Mac whose sync state starts again — a `dibs.db` restored from before sync, a
/// folder change, a join with a history of its own — seeds what it has. A clip another Mac deleted
/// is not brought back by it: the seed is judged after the pull, below the tombstone.
#[test]
fn a_reseed_never_brings_back_a_clip_deleted_on_another_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "deleted on Studio");
    copy(&b, "sha-x", "deleted on Studio");
    settle(&mut [&mut a, &mut b]);
    let at = a.now();
    a.did(LocalChange::Deleted { hash: "sha-x".into(), at });
    settle(&mut [&mut a, &mut b]);
    assert!(!a.history.clips.contains_key("sha-x"), "the premise: deleted");

    // The same Mac, its sync state gone and its history from before the delete.
    let mut b2 = mac("b", &nest, &key);
    assert!(!b2.engine.seeded().expect("reads"));
    b2.engine.seed(&[LocalChange::Seeded { clip: text_clip("sha-x", "b-sha-x", "deleted on Studio"), copies: 1, imported: false }]).expect("seeds");
    settle(&mut [&mut b2, &mut a]);
    assert!(!a.history.clips.contains_key("sha-x"), "the re-seed brought the deleted clip back on the Mac that deleted it");
    assert!(!a.engine.view().clips.contains_key("sha-x"), "the re-seed made the deleted clip live in the Nest");
}

/// The re-check of the 0.4.0 integration: a segment another Mac's registry entry counts and the
/// folder does not list yet — iCloud can bring the entry before the segment — is a file on its way
/// as much as a placeholder is (FX-T's heads). The seed waits for it as it waits for a placeholder
/// (FX-S1, security #6): stamped before the delete in it is read, and above it, the seed brought the
/// deleted clip back on every Mac.
#[test]
fn a_reseed_waits_for_a_segment_another_macs_entry_counts_and_the_folder_does_not_list_yet() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "deleted on Studio");
    copy(&b, "sha-x", "deleted on Studio");
    settle(&mut [&mut a, &mut b]);
    let at = a.now();
    a.did(LocalChange::Deleted { hash: "sha-x".into(), at });
    a.sync();
    let delete = log_keys(&nest, &a.device()).into_iter().max().expect("the delete's segment");
    // B reads the delete and stamps after it, so the stamps its database restarts above are higher.
    b.sync();
    copy(&b, "sha-z", "after the delete");
    settle(&mut [&mut a, &mut b]);
    assert!(!a.history.clips.contains_key("sha-x"), "the premise: deleted");

    // B's sync state starts again, at a moment iCloud has brought A's entry and not its segment.
    let bytes = nest.peek(&delete).expect("present");
    nest.evict(&delete);
    let mut b2 = mac("b", &nest, &key);
    b2.engine.seed(&[LocalChange::Seeded { clip: text_clip("sha-x", "b-sha-x", "deleted on Studio"), copies: 1, imported: false }]).expect("seeds");
    b2.sync();
    nest.preload(&delete, &bytes);
    settle(&mut [&mut b2, &mut a]);
    assert!(!a.history.clips.contains_key("sha-x"), "the re-seed brought the deleted clip back on the Mac that deleted it");
    assert!(!a.engine.view().clips.contains_key("sha-x"), "the re-seed made the deleted clip live in the Nest");
}

/// Recheck (f): an erase made on a THIRD Mac, whose file is a file late, after the one that brought
/// a clip copied on another: the clip waits for it, as it would for an erase by the Mac that copied
/// it — so it is never shown here whole and pasteable before the erase arrives.
#[test]
fn an_erase_from_a_third_mac_a_file_late_holds_a_clip_another_mac_copied() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&c, "sha-y", "copied on the third Mac");
    c.sync();
    b.sync();
    copy(&a, "sha-x", "erased on the third Mac a file later");
    a.sync();
    c.sync();
    c.did(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00.000Z".into(), device_name: "Third".into() });
    c.sync();
    let latest = log_keys(&nest, &c.device()).into_iter().max().expect("the third Mac's erase");
    nest.set_faults(Faults { not_downloaded: [(latest, 1)].into_iter().collect(), ..Faults::default() });
    b.sync();
    assert!(!b.history.clips.contains_key("sha-x"), "the clip was shown while the third Mac's erase was still on its way");
    b.sync();
    assert!(!b.history.clips.contains_key("sha-x"), "the erase arrived and the clip is still shown");
}

/// Recheck (g): a snippet hidden while sync was off is seeded again when it comes back on. The Nest
/// still shows it, so its hide is published — a seed of an item the Nest knows says only that.
#[test]
fn a_seed_of_a_snippet_hidden_while_sync_was_off_hides_it_on_the_other_macs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.did(LocalChange::SnippetChanged {
        id: "snippet-1".into(),
        now: Some(local::SnippetNow { name: "pw".into(), body: "hunter2".into(), secret: false }),
        seed: false,
    });
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.snippets.get("snippet-1").map(|s| s.2), Some(false), "the premise: shown there");
    a.did(LocalChange::SnippetChanged {
        id: "snippet-1".into(),
        now: Some(local::SnippetNow { name: "pw".into(), body: "hunter2".into(), secret: true }),
        seed: true,
    });
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.snippets.get("snippet-1").map(|s| s.2), Some(true), "the seed's hide never reached the other Mac");
}

/// Re-check g, its clip half: a clip hidden while sync could not hear — off, or before this Mac
/// joined — is seeded hidden. The seed tells the Nest its HIDE, where the Nest shows the clip, and
/// nothing else: one the Nest never had sends nothing at all, text least of all.
#[test]
fn a_seed_of_a_clip_hidden_while_sync_was_off_hides_it_on_the_other_macs_and_sends_no_text() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-pw", "hunter2 shown once");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.clips.get("sha-pw").map(|c| c.secret), Some(false), "the premise: shown there");
    let shown = LocalClip { secret: true, ..text_clip("sha-pw", "a-sha-pw", "hunter2 shown once") };
    let never = LocalClip { secret: true, ..text_clip("sha-new", "a-sha-new", "a secret never synced") };
    a.engine
        .seed(&[LocalChange::Seeded { clip: shown, copies: 1, imported: false }, LocalChange::Seeded { clip: never, copies: 1, imported: false }])
        .expect("seeds");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.clips.get("sha-pw").map(|c| c.secret), Some(true), "the seed's hide never reached the other Mac");
    assert!(!b.history.clips.contains_key("sha-new"), "a hidden clip the Nest never had reached the other Mac");
    assert!(
        !plaintexts(&nest, &key).iter().any(|(_, p)| contains(p, "a secret never synced")),
        "a hidden clip's text is in the Nest"
    );
}

/// Recheck (i): a clip from an app excluded from sync, whose bytes the Nest holds only as a dead
/// entry — copied and deleted elsewhere — is not named by a board it is put on here: its membership
/// would tell the Nest this Mac holds those bytes.
#[test]
fn a_board_membership_of_an_excluded_apps_clip_is_never_published_over_a_dead_entry() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.exclude_apps.insert("com.work.app".into());
    });
    let mut b = mac("b", &nest, &key);
    copy(&b, "sha-h", "the memo");
    settle(&mut [&mut a, &mut b]);
    let at = b.now();
    b.did(LocalChange::Deleted { hash: "sha-h".into(), at });
    settle(&mut [&mut a, &mut b]);
    let mut work = text_clip("sha-h", "a-sha-h", "the memo");
    work.source_bundle_id = "com.work.app".into();
    assert!(matches!(a.did(LocalChange::Captured { clip: work }), Admission::KeptHere(_)), "the premise: the excluded app's copy stays here");
    a.did(LocalChange::BoardChanged {
        id: "board-1".into(),
        now: Some(local::BoardNow {
            name: "Work".into(),
            position: "M".into(),
            members: vec![local::MemberNow { hash: "sha-h".into(), position: "a".into(), secret: false }],
        }),
        seed: false,
    });
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.boards.contains_key("board-1"), "the premise: the board itself syncs");
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, &local::member_field("sha-h")), "{object} names the excluded app's clip as a member");
    }
}

/// Upgrade #16: every connection sync opens to `dibs.db` is opened through one door
/// (`persist::open_connection`), which gives it a busy timeout, `secure_delete` and
/// `checkpoint_fullfsync` as the store's own connection has. The source is held to it.
#[test]
fn every_sync_connection_is_opened_through_the_one_door() {
    let mut found = Vec::new();
    for dir in ["src/sync", "src/sync/backend"] {
        for entry in std::fs::read_dir(dir).expect(dir) {
            let path = entry.expect("an entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("source");
            // The production half, cut where `tests/sync_scope.rs` cuts it: tests open what they like.
            let production = &source[..source.find("\n#[cfg(test)]").unwrap_or(source.len())];
            for (n, line) in production.lines().enumerate() {
                if line.contains("Connection::open(") && !line.trim_start().starts_with("//") {
                    found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
                }
            }
        }
    }
    assert_eq!(found.len(), 1, "a connection to dibs.db opened beside persist::open_connection:\n{}", found.join("\n"));
    assert!(found[0].contains("persist.rs"), "{found:?}");
    let persist = std::fs::read_to_string("src/sync/persist.rs").expect("persist.rs");
    for pragma in ["busy_timeout", "secure_delete", "checkpoint_fullfsync"] {
        assert!(persist.contains(pragma), "persist::open_connection does not set {pragma}");
    }
}

/// A history that makes one board wait, as the store's does at its cap (`store_history`).
struct Crowded {
    inner: FakeHistory,
    waits_for: String,
    waited: bool,
    attempts: usize,
}

impl dibs_lib::sync::apply::LocalHistory for Crowded {
    fn apply(&mut self, op: &dibs_lib::sync::apply::Apply) -> Result<(), String> {
        if let dibs_lib::sync::apply::Apply::UpsertBoard(board) = op {
            if board.id == self.waits_for {
                self.waited = true;
                self.attempts += 1;
                return Err("Dibs keeps at most 64 boards, so “Acme” from another Mac waits until one is deleted here".into());
            }
        }
        self.inner.apply(op)
    }

    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.inner.read_file(path)
    }

    fn take_wait(&mut self) -> bool {
        std::mem::take(&mut self.waited)
    }
}

/// Recheck (b): a board that waits here — at the cap — is said as a wait, with why, and is not a
/// failure: the footer's state is not "problem", and the wait is planned again only every few
/// rounds while nothing else changes, not the whole history every round.
#[test]
fn a_board_that_waits_here_is_a_wait_and_not_a_sync_problem() {
    use dibs_lib::sync::engine::{Problem, SyncState, WAITS_EVERY};
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), |_| {});
    let mut crowded = Crowded { inner: FakeHistory::default(), waits_for: "board-1".into(), waited: false, attempts: 0 };
    a.did(LocalChange::BoardChanged {
        id: "board-1".into(),
        now: Some(local::BoardNow { name: "Acme".into(), position: "M".into(), members: Vec::new() }),
        seed: false,
    });
    a.sync();
    let report = b.engine.round(&mut crowded, "2026-10-28T10:00:01.000Z").expect("a round");
    assert!(report.records_folded > 0, "the premise: the board arrived");
    let status = b.engine.status().clone();
    assert!(
        status.problems.iter().any(|p| matches!(p, Problem::Waiting { count: 1, why } if why.contains("at most 64 boards"))),
        "the wait is not said: {status:?}"
    );
    assert!(!status.problems.iter().any(|p| matches!(p, Problem::ApplyFailed { .. })), "a wait is reported as a failure: {status:?}");
    assert_ne!(status.state, SyncState::Problem, "a wait made the state a problem: {status:?}");
    // Idle rounds: the wait is said every round, and tried again only every WAITS_EVERY. (The
    // first round tries it twice: once in the plan, once after the rest was applied.)
    let before = crowded.attempts;
    for n in 0..WAITS_EVERY {
        b.engine.round(&mut crowded, &format!("2026-10-28T10:01:{n:02}.000Z")).expect("a round");
        assert!(b.engine.status().problems.iter().any(|p| matches!(p, Problem::Waiting { .. })), "the wait went unsaid in an idle round");
    }
    let planned = crowded.attempts - before;
    assert!(planned <= 2, "an idle Mac tried the waiting board {planned} times in {WAITS_EVERY} rounds");
}

/// The owner's ruling 3: "Erase everything" takes the boards and the snippets with the history —
/// where the store's constant says it does — and with sync on it takes them on every Mac: each is
/// removed at the erase's stamp, so the next round does not bring them back from the other Macs.
#[test]
fn erase_everything_removes_the_boards_and_snippets_on_every_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.did(LocalChange::BoardChanged {
        id: "board-1".into(),
        now: Some(local::BoardNow { name: "Acme".into(), position: "M".into(), members: Vec::new() }),
        seed: false,
    });
    a.did(LocalChange::SnippetChanged {
        id: "snippet-1".into(),
        now: Some(local::SnippetNow { name: "sig".into(), body: "Best, Sam".into(), secret: false }),
        seed: false,
    });
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.boards.contains_key("board-1") && b.history.snippets.contains_key("snippet-1"), "the premise: both synced");
    a.did(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00.000Z".into(), device_name: "Studio".into() });
    settle(&mut [&mut a, &mut b]);
    let erased = !dibs_lib::store::boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS;
    assert_eq!(!b.history.boards.contains_key("board-1"), erased, "the erase did to the other Mac's board what the store's constant does not say");
    assert_eq!(!b.history.snippets.contains_key("snippet-1"), erased, "the erase did to the other Mac's snippet what the store's constant does not say");
}

/// A folder that runs `then` once, the first time a round lists this Mac's own files — in a round
/// with something queued, that is `publish::next_segment`, after the round has read the queue and
/// before it commits what it stamped from it: where a hook on another thread can land.
struct Midway {
    inner: Arc<FakeNest>,
    own: String,
    then: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Nest for Midway {
    fn list(&self, prefix: &str) -> Result<Vec<dibs_lib::sync::backend::NestObject>, dibs_lib::sync::backend::NestError> {
        if prefix == self.own {
            if let Some(then) = self.then.lock().expect("the hook").take() {
                then();
            }
        }
        self.inner.list(prefix)
    }
    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, dibs_lib::sync::backend::NestError> {
        self.inner.get_bounded(key, at_most)
    }
    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, dibs_lib::sync::backend::NestError> {
        self.inner.get_prefix(key, n)
    }
    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<dibs_lib::sync::backend::TempKey, dibs_lib::sync::backend::NestError> {
        self.inner.put_temp(target_key, bytes)
    }
    fn link(&self, temp: &dibs_lib::sync::backend::TempKey, target_key: &str) -> Result<(), dibs_lib::sync::backend::NestError> {
        self.inner.link(temp, target_key)
    }
    fn rename(&self, temp: &dibs_lib::sync::backend::TempKey, target_key: &str) -> Result<(), dibs_lib::sync::backend::NestError> {
        self.inner.rename(temp, target_key)
    }
    fn remove(&self, key: &str) -> Result<(), dibs_lib::sync::backend::NestError> {
        self.inner.remove(key)
    }
    fn request_download(&self, key: &str) -> Result<(), dibs_lib::sync::backend::NestError> {
        self.inner.request_download(key)
    }
}

/// Security #2, its last stage: the user hides a clip while the round that stamps its copy is under
/// way — after the round read the queue, before it committed. The hide's hook, on a connection of
/// its own as the service's is (`intake`), takes the copy back from the queue and finds nothing of
/// it in the outbox yet; the round then commits the copy it had read. It must not publish its text:
/// a clip hidden before it ever synced never leaves the Mac (test plan 4.1, "within a second").
#[test]
fn a_clip_hidden_while_the_round_stamps_its_copy_never_leaves_the_mac() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("a.db");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let own = keys::device_prefix(&devices::derive_device_id("HW-a", &key));
    let midway = Arc::new(Midway { inner: nest.clone(), own, then: std::sync::Mutex::new(None) });
    let mut a = open_mac("a", midway.clone(), &key, file_db(&path), |_| {});
    let mut b = mac("b", &nest, &key);
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-race", "sk-live-HIDDEN-MID-ROUND");
    let (door_path, door_key) = (path.clone(), key.clone());
    *midway.then.lock().expect("the hook") = Some(Box::new(move || {
        let conn = Connection::open(&door_path).expect("the hook's own connection");
        let db = SyncDb::new(&conn, door_key.at_rest());
        let hide = LocalChange::Hidden { hash: "sha-race".into(), secret: true, clip: None };
        dibs_lib::sync::intake::queue(&db, &local::Policy::default(), &db, &hide, &mut dibs_lib::sync::intake::QueueCache::default())
            .expect("the hide is queued");
    }));
    a.sync();
    assert!(midway.then.lock().expect("the hook").is_none(), "the premise: the hide landed during the round");
    settle(&mut [&mut a, &mut b]);
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "sk-live-HIDDEN-MID-ROUND"), "{object} carries the text of a clip hidden while its round was stamping it");
    }
    if let Some(there) = b.history.clips.get("sha-race") {
        assert!(!there.preview_text.contains("sk-live-HIDDEN-MID-ROUND"), "the other Mac shows the text");
    }
}

/// Security #6's wait, bounded per seed as a clip's hold-back is per clip (step 7a): a Mac that goes
/// on writing while iCloud is slow always has a later file on its way, so a seed waits behind those
/// files at most `download_polls` rounds in a row and is then stamped — never held for as long as
/// the other Mac goes on writing.
#[test]
fn a_seed_waits_behind_late_files_a_bounded_number_of_rounds_however_long_another_mac_writes() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&b, "sha-0", "read before the seed");
    b.sync();
    a.sync();
    a.engine.seed(&[LocalChange::Seeded { clip: text_clip("sha-seed", "a-sha-seed", "this Mac's history from before"), copies: 1, imported: false }]).expect("seeds");
    let polls = config_for(a.device(), "a").download_polls;
    let mut waited = 0;
    for n in 1..=4 * polls {
        copy(&b, &format!("sha-{n}"), "written while iCloud is slow");
        b.sync();
        let latest = log_keys(&nest, &b.device()).into_iter().max().expect("the other Mac's latest file");
        nest.set_faults(Faults { not_downloaded: [(latest, u32::MAX)].into_iter().collect(), ..Faults::default() });
        let report = a.sync();
        if a.engine.view().clips.contains_key("sha-seed") {
            break;
        }
        assert!(report.stamping_deferred, "the premise: the seed waits behind a late file");
        waited += 1;
    }
    assert!(a.engine.view().clips.contains_key("sha-seed"), "a seed was held for as long as another Mac went on writing");
    assert!(waited <= polls, "the seed waited {waited} rounds in a row; the bound is {polls}");
}

/// Final-regressions #4, the round's half: the queue holds what a hook said when it ran, and two
/// hooks can reach it in another order than their writes — hide, show, hide quickly, and the
/// "show" built before the second hide lands after it. Its row, with the text, was published as a
/// capture. Now the round asks this Mac's history before it stamps anything that publishes a
/// clip's content (`LocalHistory::may_publish`): hidden here again since, it publishes nothing.
#[test]
fn a_show_queued_for_a_clip_hidden_here_again_since_publishes_nothing() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    let clip = text_clip("sha-shown", "a-sha-shown", "sk-live-SHOWN-THEN-HIDDEN");
    assert_eq!(a.did(LocalChange::Hidden { hash: "sha-shown".into(), secret: false, clip: Some(clip) }), Admission::Queued, "the premise: the show is queued");
    // Hidden here again before the round: the hide's own change tells the Nest nothing it never had.
    a.history.unpublishable.insert("sha-shown".into());
    settle(&mut [&mut a, &mut b]);
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(
            !contains(&plain, "sk-live-SHOWN-THEN-HIDDEN") && !contains(&plain, &hex::encode("sk-live-SHOWN-THEN-HIDDEN")),
            "{object} carries the text of a clip hidden here when the round ran"
        );
    }
    assert!(!b.history.clips.contains_key("sha-shown"), "the other Mac shows a clip hidden here");
}

/// rc-s1's seed rule (D5): a seed of a clip another Mac deleted was published when this Mac's "last
/// copied" was later than the other Mac's "deleted at" — two wall clocks. A Mac whose clock runs
/// days fast, seeding again, brought back a clip every other Mac had deleted. Now no clock is
/// compared across Macs: this Mac never applied that delete, so the tombstone wins and the row stays
/// here alone.
#[test]
fn a_reseed_dated_after_the_delete_by_a_fast_clock_never_brings_the_clip_back() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "deleted on Studio");
    copy(&b, "sha-x", "deleted on Studio");
    settle(&mut [&mut a, &mut b]);
    a.did(LocalChange::Deleted { hash: "sha-x".into(), at: "2026-10-28T12:00:00.000Z".into() });
    settle(&mut [&mut a, &mut b]);
    assert!(!a.history.clips.contains_key("sha-x"), "the premise: deleted");

    // B's sync state starts again; its row says it was last copied a week after the delete, by a
    // clock that runs fast.
    let mut b2 = mac("b", &nest, &key);
    let mut fast = text_clip("sha-x", "b-sha-x", "deleted on Studio");
    fast.last_copied_at = "2026-11-04T12:00:00.000Z".to_owned();
    b2.engine.seed(&[LocalChange::Seeded { clip: fast, copies: 1, imported: false }]).expect("seeds");
    settle(&mut [&mut b2, &mut a]);
    assert!(!a.history.clips.contains_key("sha-x"), "a seed dated after the delete by a fast clock brought the clip back");
    assert!(!a.engine.view().clips.contains_key("sha-x"), "the seed made the deleted clip live in the Nest");
}

/// D5, the other half: a Mac that APPLIED another Mac's delete of a clip, and has it live again —
/// copied again while sync was off, by a clock that runs slow — publishes it when it seeds: it is
/// a copy after the delete. Before, its "last copied", earlier than the other Mac's "deleted at",
/// kept the user's copy off every other Mac.
#[test]
fn a_seed_of_a_clip_copied_again_after_this_mac_applied_its_delete_is_published() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "deleted, then copied again");
    settle(&mut [&mut a, &mut b]);
    a.did(LocalChange::Deleted { hash: "sha-x".into(), at: "2026-10-28T12:00:00.000Z".into() });
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-x"), "the premise: B applied the delete");

    // Copied again on B while sync could not hear, by a clock an hour slow; seeded when it can.
    let mut slow = text_clip("sha-x", "b-sha-x", "deleted, then copied again");
    slow.last_copied_at = "2026-10-28T11:00:00.000Z".to_owned();
    b.engine.seed(&[LocalChange::Seeded { clip: slow, copies: 1, imported: false }]).expect("seeds");
    settle(&mut [&mut b, &mut a]);
    assert!(a.history.clips.contains_key("sha-x"), "a copy made after this Mac applied the delete stayed on it alone");
}
