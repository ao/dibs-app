//! Chaos for the clipboard database: what happens to a user's history when the world misbehaves
//! underneath it — the process killed mid-write, the file damaged, its `-wal` and `-shm` lost or
//! left over, the directory taken away, the disk full, a newer version's schema.
//!
//! The one promise every test here holds the store to is the product's: **a committed clip is
//! never lost, and nothing on disk makes Dibs crash or touch what it cannot read.** Damage
//! Dibs did not cause may cost the user a history — a truncated file *is* gone — but then the
//! damaged file is kept, the app starts on a new one, and it says so (`store::recovery`). Every
//! other failure — a read-only or missing folder, a full disk, a lock, a newer version's schema —
//! moves nothing and is refused with an alert that names the file and the remedy
//! (`startup::for_database`, stab-fix-updater). stab-chaos ran those launches on a history in
//! memory instead (`open_for_launch`, 86231a1); the integration of 2026-10-26 kept the refusal,
//! and the tests here that held the in-memory session were rewritten to hold the refusal.
//!
//! Fast rounds run in the ordinary `cargo test`. `scripts/chaos.sh` runs them many times over
//! (`DIBS_CHAOS_KILLS`, `DIBS_CHAOS_DAMAGE`) and adds the `#[ignore]`d disk-full tests,
//! which need the builder's 16 MB tmpfs (`DIBS_CHAOS_TINY=/mnt/tiny`). Every random choice is
//! seeded and the seed printed; `DIBS_CHAOS_SEED=<n>` replays a failure.

mod chaos;

use chaos::Rng;
use dibs_lib::capture::{capture_once, CaptureOutcome};
use dibs_lib::platform::fake::{FakeClipboard, FakeFocusedApp};
use dibs_lib::settings::Settings;
use dibs_lib::store::integrity::{self, Verdict};
use dibs_lib::store::recovery::{self, FailureCause};
use dibs_lib::store::{clips, trash, Store, StoreError};
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Set in the child process of the SIGKILL test: the directory its history lives in.
const CHILD_DIR: &str = "DIBS_CHAOS_STORE_CHILD";
/// Which round the child is, so its clips' text is unique across rounds.
const CHILD_ROUND: &str = "DIBS_CHAOS_ROUND";

fn app() -> FakeFocusedApp {
    FakeFocusedApp::with_app("com.example.chaos", "Chaos")
}

/// Capture `text` as the user copying it, through the whole pipeline.
fn copy(store: &Store, settings: &Settings, dir: &Path, text: &str) -> Option<CaptureOutcome> {
    let clipboard = FakeClipboard::new();
    clipboard.set_text(text);
    capture_once(&clipboard, &app(), store, settings, dir).expect("a capture on a sound store")
}

/// A history worth damaging: text clips and large ones whose bytes live in `blobs/`, enough of
/// them to span many pages, checkpointed into the file by the drop.
fn seed_history(dir: &Path, clips: usize) -> PathBuf {
    let db = dir.join("dibs.db");
    let store = Store::open(&db).unwrap();
    let settings = Settings::load(dir);
    for i in 0..clips {
        let text = if i % 10 == 0 {
            format!("large clip {i} ").repeat(6_000)
        } else {
            format!("clip number {i}, with enough words to fill the pages of a b-tree")
        };
        copy(&store, &settings, dir, &text);
    }
    drop(store);
    db
}

fn quarantined(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains(".corrupt-"))
        .collect();
    found.sort();
    found
}

// ── SIGKILL, mid-write, many times ─────────────────────────────────────────────────────────────

/// The child half: capture in a loop — small clips, large ones written to `blobs/`, pins, held
/// deletes, a Clear now and then, and the checkpoint an erase runs — printing each committed
/// clip's id once `capture_once` has returned it. The parent kills it with SIGKILL at a random
/// moment, so every one of those writes is somewhere a kill can land.
#[test]
#[ignore = "the child half of the SIGKILL test, which runs it as a process of its own"]
fn chaos_store_child() {
    let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) else {
        return;
    };
    let round: u64 = std::env::var(CHILD_ROUND).ok().and_then(|r| r.parse().ok()).unwrap_or(0);
    // As `lib.rs`'s setup does it, finishing a Clear the previous round's kill cut short.
    let store = recovery::open_or_recover(&dir.join("dibs.db")).expect("the child could not open");
    let _ = trash::finish_pending_forget(&store);
    let _ = trash::finish_pending_clear(&store);
    let settings = Settings::load(&dir);
    let clipboard = FakeClipboard::new();
    let focused = app();
    let mut rng = Rng::new(round);
    let mut out = std::io::stdout();
    let mut last: Option<String> = None;

    // Until the parent's SIGKILL; the bound is only there so a child whose parent died first
    // does not run for ever.
    for i in 0u64..10_000_000 {
        let text = if i % 7 == 3 {
            format!("round {round} clip {i} large ").repeat(4_000)
        } else {
            format!("round {round} clip {i} {}", rng.next())
        };
        clipboard.set_text(&text);
        if let Ok(Some(CaptureOutcome::Inserted { clip, .. })) =
            capture_once(&clipboard, &focused, &store, &settings, &dir)
        {
            // One write per line, so a kill can cut the pipe only between lines; the parent
            // also drops a final line with no newline.
            let line = format!("committed {}\n", clip.id);
            let _ = out.write_all(line.as_bytes());
            let _ = out.flush();
            last = Some(clip.id);
        }
        if let Some(id) = &last {
            match i % 29 {
                5 => {
                    let _ = clips::set_pinned(&store, id, true);
                }
                11 => {
                    let _ = clips::delete(&store, id);
                }
                17 => {
                    let _ = store.scrub();
                }
                23 if i % 3 == 0 => {
                    let _ = clips::clear(&store, true);
                }
                _ => {}
            }
        }
    }
}

/// The scenario a user meets as "Dibs was force-quit", and macOS as logout's SIGKILL: the
/// capture loop killed at random points, many times over the same history. After each kill the
/// database must open **without** recovery (a quarantine here would be a lost history), pass
/// `integrity_check`, keep its search index, census and blob files in step with its rows, and
/// hold every clip the child was told had committed.
///
/// What this cannot catch, and does not claim to: a power loss, which `synchronous = NORMAL`
/// trades away on purpose (`Store::apply_pragmas`). SIGKILL leaves the OS's page cache intact,
/// which is exactly the guarantee NORMAL makes.
#[test]
fn a_history_killed_mid_write_again_and_again_loses_no_committed_clip() {
    let kills = chaos::rounds("DIBS_CHAOS_KILLS", 8);
    let mut rng = Rng::from_env("sigkill");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("dibs.db");
    let exe = std::env::current_exe().unwrap();
    let mut committed: BTreeSet<String> = BTreeSet::new();

    for round in 0..kills {
        let mut child = Command::new(&exe)
            .args(["chaos_store_child", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
            .env(CHILD_DIR, dir.path())
            .env(CHILD_ROUND, round.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the test binary could not run itself");
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut lines = Vec::new();
            let mut stdout = std::io::BufReader::new(stdout);
            let mut line = Vec::new();
            while stdout.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                // A line the kill cut short has no newline and proves nothing.
                if line.ends_with(b"\n") {
                    lines.push(String::from_utf8_lossy(&line).trim_end().to_owned());
                }
                line.clear();
            }
            lines
        });

        let after = rng.range(5, 400);
        std::thread::sleep(Duration::from_millis(after));
        child.kill().expect("SIGKILL");
        let _ = child.wait();
        let lines = reader.join().unwrap();
        committed.extend(lines.iter().filter_map(|l| l.strip_prefix("committed ")).map(str::to_owned));

        let store = Store::open(&db).unwrap_or_else(|e| {
            panic!("round {round}: after a SIGKILL {after} ms in, the history no longer opens: {e}")
        });
        trash::finish_pending_forget(&store).unwrap();
        trash::finish_pending_clear(&store).unwrap();
        let problems = chaos::audit(&store);
        assert!(problems.is_empty(), "round {round}, killed at {after} ms: {problems:#?}");
        let present = chaos::ids(&store);
        let lost: Vec<&String> = committed.difference(&present).collect();
        assert!(lost.is_empty(), "round {round}, killed at {after} ms: committed and gone: {lost:?}");
    }

    // A harness that never got a capture in proves nothing about captures.
    assert!(
        committed.len() >= kills,
        "only {} clips committed across {kills} rounds — the child is not capturing",
        committed.len()
    );
    // Not asserted, and reported: a kill between a blob's write and its row's commit leaves
    // the file behind until the next launch's sweep moves it aside (`clips::sweep_at_launch`,
    // which this harness does not run, as the child is not a launch).
    let store = Store::open(&db).unwrap();
    let referenced: BTreeSet<PathBuf> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT file_path FROM clip_flavors WHERE file_path IS NOT NULL").unwrap();
        let paths = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|p| PathBuf::from(p.unwrap())).collect();
        paths
    };
    let orphans = chaos::files_under(&clips::blob_root(dir.path()))
        .into_iter()
        .filter(|p| !referenced.contains(p))
        .count();
    eprintln!("[chaos] sigkill: {} clips committed over {kills} kills; {orphans} orphaned blob files", committed.len());
}

// ── A damaged file ─────────────────────────────────────────────────────────────────────────────

/// One way a database file can be damaged by something other than Dibs.
#[derive(Debug, Clone)]
enum Damage {
    TruncateTo(u64),
    ZeroAll,
    Garbage { offset: u64, len: usize, seed: u64 },
    FlipBits { count: usize, seed: u64 },
    AppendGarbage(usize),
    ReplaceWith(&'static [u8]),
}

impl Damage {
    fn apply(&self, db: &Path) {
        use std::io::{Seek, SeekFrom};
        let len = std::fs::metadata(db).unwrap().len();
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(db).unwrap();
        match self {
            Damage::TruncateTo(n) => f.set_len(*n).unwrap(),
            Damage::ZeroAll => {
                f.write_all(&vec![0; len as usize]).unwrap();
            }
            Damage::Garbage { offset, len: n, seed } => {
                f.seek(SeekFrom::Start(*offset)).unwrap();
                f.write_all(&Rng::new(*seed).bytes(*n)).unwrap();
            }
            Damage::FlipBits { count, seed } => {
                let mut bytes = std::fs::read(db).unwrap();
                let mut rng = Rng::new(*seed);
                for _ in 0..*count {
                    let at = rng.range(0, bytes.len() as u64) as usize;
                    bytes[at] ^= 1 << rng.range(0, 8);
                }
                f.seek(SeekFrom::Start(0)).unwrap();
                f.write_all(&bytes).unwrap();
            }
            Damage::AppendGarbage(n) => {
                f.seek(SeekFrom::End(0)).unwrap();
                f.write_all(&vec![0xA5; *n]).unwrap();
            }
            Damage::ReplaceWith(bytes) => {
                f.set_len(0).unwrap();
                f.write_all(bytes).unwrap();
            }
        }
    }
}

/// The damage seed whose draw found the two shapes the launch check passes (`scripts/chaos.sh` at
/// `df51e27`, 2026-10-26). The ordinary `cargo test` draws its random shapes from it, so every run
/// draws the same ones.
const FOUND_DAMAGE_SEED: u64 = 1_793_038_715_297_511_817;

/// The shapes every run tries, the same each time: the hand-picked ones, the two `scripts/chaos.sh`
/// found that `quick_check` passes, the one the 0.3.0 release gate found the launch refusing, and 24 drawn from [`FOUND_DAMAGE_SEED`]. Random shapes, seeded
/// from the clock and printed, only when `DIBS_CHAOS_DAMAGE` asks for them — as `scripts/chaos.sh`
/// does, 300 of them. The ordinary run used to draw 24 from the clock, and could fail a gate on an
/// unlucky draw: a test of the draw, not of the change being gated.
fn damage_shapes(len: u64) -> Vec<Damage> {
    let draw = |rng: &mut Rng, n: usize| -> Vec<Damage> {
        (0..n)
            .map(|_| match rng.range(0, 3) {
                0 => Damage::TruncateTo(rng.range(1, len)),
                1 => Damage::Garbage {
                    offset: rng.range(0, len),
                    len: rng.range(1, 3 * 4096) as usize,
                    seed: rng.next(),
                },
                _ => Damage::FlipBits { count: rng.range(1, 64) as usize, seed: rng.next() },
            })
            .collect()
    };
    let mut shapes = vec![
        Damage::TruncateTo(0),
        Damage::TruncateTo(1),
        Damage::TruncateTo(100),
        Damage::TruncateTo(4095),
        Damage::TruncateTo(4096),
        Damage::TruncateTo(8192),
        Damage::TruncateTo(len / 2),
        Damage::TruncateTo(len - 1),
        Damage::ZeroAll,
        Damage::Garbage { offset: 0, len: 100, seed: 1 },
        Damage::Garbage { offset: 0, len: 4096, seed: 2 },
        Damage::Garbage { offset: 4096, len: 4096, seed: 3 },
        Damage::Garbage { offset: len - 4096, len: 4096, seed: 4 },
        Damage::AppendGarbage(1),
        Damage::AppendGarbage(4096 * 3 + 17),
        Damage::ReplaceWith(b"this is not a database"),
        Damage::ReplaceWith(b"SQLite format 3\0"),
        // The two that opened as sound: garbage leaving a row missing from both
        // `idx_clips_pinned_*` indexes and a census that no longer adds up, and one bit leaving a
        // row missing from `sqlite_autoindex_clip_flavors_1`. The daily check's to find.
        Damage::Garbage { offset: 1_505_988, len: 1_318, seed: 9_463_233_779_321_639_417 },
        Damage::FlipBits { count: 1, seed: 10_411_916_047_491_994_248 },
        // The release gate's draw for 0.3.0 (2026-10-29): one of these flips made `notes_fts`'s
        // `content_rowid` into `conpent_rowid`. The schema still parses, FTS5 refuses the table
        // with a plain `SQLITE_ERROR`, and the launch refused it as not damage until it compared
        // the schema with the one Dibs writes (`recovery::second_look`).
        Damage::FlipBits { count: 50, seed: 15_578_176_204_451_256_392 },
    ];
    shapes.extend(draw(&mut Rng::new(FOUND_DAMAGE_SEED), 24));
    let random = chaos::rounds("DIBS_CHAOS_DAMAGE", 0);
    if random > 0 {
        shapes.extend(draw(&mut Rng::from_env("damage"), random));
    }
    shapes
}

/// Truncated, zeroed, overwritten with garbage, bit-flipped, padded or replaced — the shapes a
/// full disk, an interrupted copy, a sync tool or another program leave. Whatever the shape, the
/// launch path (`recovery::open_or_recover`) must give the app a store or a classified error,
/// never a panic; a file it moves aside must be byte-for-byte the damaged one; the store it hands
/// back must take a copy; and the **next** launch must open that store with no second quarantine,
/// because a recovery that recurs every launch is a crash loop with extra steps.
///
/// Damage the open does not notice is a history the app runs on, so it must be found while the app
/// runs: by the daily `integrity_check` (`store::integrity`), run here at once, or by the copy, if
/// the copy met it. Either marks it, and then the next launch moves it aside — once, like any other
/// recovery. Damage found by neither is collected rather than asserted first, and so is damage
/// refused as something other than damage, which is a launch that stops with an alert telling the
/// user to fix a disk that is fine — with one exception: a header whose `user_version` the damage
/// pushed past this build's is read as a newer version's (`StoreError::NewerSchema`,
/// stab-fix-updater), which is the one thing that field can say, and is refused untouched.
///
/// Until 2026-10-26 the open's `quick_check` was the only check, and two shapes
/// ([`damage_shapes`]) ran on as sound histories with rows missing from their indexes.
#[test]
fn a_damaged_database_is_recovered_once_and_never_becomes_a_crash_loop() {
    let seed_dir = tempfile::tempdir().unwrap();
    let pristine_db = seed_history(seed_dir.path(), 300);
    let pristine = std::fs::read(&pristine_db).unwrap();
    let len = pristine.len() as u64;
    assert!(len > 64 * 4096, "the seed must span many pages, was {len}");

    // The other half of the promise, first: the history before any damage is never marked.
    {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        std::fs::write(&db, &pristine).unwrap();
        let store = recovery::open_or_recover(&db).unwrap();
        assert_eq!(integrity::check(&store), Verdict::Sound, "the undamaged history");
        assert!(store.damage().is_none() && !integrity::marker_path(&db).exists());
    }

    let shapes = damage_shapes(len);
    let (mut at_launch, mut while_running) = (0, 0);
    let mut undetected = Vec::new();
    for damage in &shapes {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        std::fs::write(&db, &pristine).unwrap();
        damage.apply(&db);
        let damaged = std::fs::read(&db).unwrap();

        let opened = std::panic::catch_unwind(|| recovery::open_or_recover(&db))
            .unwrap_or_else(|_| panic!("{damage:?}: opening the damaged file panicked"));
        match opened {
            Ok(store) => {
                let recovered = store.recovery().cloned();
                if let Some(recovery) = &recovered {
                    let moved = PathBuf::from(&recovery.quarantined_path);
                    assert_eq!(std::fs::read(&moved).unwrap(), damaged, "{damage:?}: the quarantined file is not the damaged one");
                }
                // The store the app got must take the user's next copy, whatever it holds.
                let settings = Settings::load(dir.path());
                let took = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let clipboard = FakeClipboard::new();
                    clipboard.set_text("the first copy after the damage");
                    capture_once(&clipboard, &app(), &store, &settings, dir.path()).map(|o| o.is_some())
                }));
                if recovered.is_some() {
                    at_launch += 1;
                    let problems = chaos::audit(&store);
                    assert!(matches!(took, Ok(Ok(true))), "{damage:?}: the recovered store refused a copy: {took:?}");
                    assert!(problems.is_empty(), "{damage:?}: the recovered store is unsound: {problems:?}");
                    drop(store);
                } else {
                    // Opened as sound: what the launch could not see, the daily check — or the
                    // copy, if it met the damage — must have marked, for the next launch to repair.
                    let verdict = integrity::check(&store);
                    let problems = chaos::audit(&store);
                    let marked = store.damage().is_some();
                    if !marked && (!problems.is_empty() || !matches!(took, Ok(Ok(true)))) {
                        undetected.push(format!(
                            "{damage:?}: opened as sound, and the daily check said {verdict:?}; copy {took:?}; audit {problems:?}"
                        ));
                    }
                    assert!(
                        marked || !matches!(verdict, Verdict::Damaged(_)),
                        "{damage:?}: the check found damage and nothing marked it: {verdict:?}"
                    );
                    drop(store);
                    if marked {
                        while_running += 1;
                        let repaired = recovery::open_or_recover(&db)
                            .unwrap_or_else(|e| panic!("{damage:?}: the launch after the damage was marked fails: {e}"));
                        assert!(repaired.recovery().is_some(), "{damage:?}: marked, and the next launch did not repair it");
                        let settings = Settings::load(dir.path());
                        let clipboard = FakeClipboard::new();
                        clipboard.set_text("the first copy after the repair");
                        let took = capture_once(&clipboard, &app(), &repaired, &settings, dir.path()).map(|o| o.is_some());
                        assert!(matches!(took, Ok(true)), "{damage:?}: the repaired store refused a copy: {took:?}");
                        let problems = chaos::audit(&repaired);
                        assert!(problems.is_empty(), "{damage:?}: the repaired store is unsound: {problems:?}");
                    }
                }

                // The next launch: no second quarantine, whatever the first one did.
                let before = quarantined(dir.path()).len();
                let again = recovery::open_or_recover(&db)
                    .unwrap_or_else(|e| panic!("{damage:?}: the launch after the recovery fails: {e}"));
                assert!(again.recovery().is_none(), "{damage:?}: a second launch quarantined again");
                assert_eq!(quarantined(dir.path()).len(), before, "{damage:?}");
            }
            Err(e) => {
                assert!(
                    matches!(e, StoreError::Unavailable { .. }),
                    "{damage:?}: an unclassified failure reached the launch path: {e}"
                );
                assert!(quarantined(dir.path()).is_empty(), "{damage:?}: an unavailable file was moved: {e}");
                assert_eq!(std::fs::read(&db).unwrap(), damaged, "{damage:?}: a refused file was written to");
                if recovery::classify(&e) == FailureCause::NewerSchema {
                    let found = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                        .and_then(|c| c.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0)));
                    assert!(
                        found.as_ref().is_ok_and(|v| *v > dibs_lib::store::migrations::LATEST_VERSION),
                        "{damage:?}: refused as a newer version's at version {found:?}: {e}"
                    );
                    eprintln!("[chaos] damage: {damage:?} reads as a newer version's history and is refused untouched");
                } else {
                    undetected.push(format!("{damage:?}: refused as not damage, so the launch stops: {e}"));
                }
            }
        }
    }
    eprintln!(
        "[chaos] damage: {} shapes; {at_launch} moved aside at launch, {while_running} marked while running and moved aside at the next",
        shapes.len()
    );
    assert!(undetected.is_empty(), "damage the launch path did not handle:\n{}", undetected.join("\n"));
    // Which path the two escapes take depends on the SQLite build: on Linux both pass
    // `quick_check` and are caught by the marker; on macOS (2026-10-27) `quick_check` caught one of
    // them at launch. Either is correct — what matters is the assertion above, that every shape was
    // handled by one of the two. The marker path itself is pinned by `store::integrity`'s tests.
}

// ── -wal and -shm, missing or left over ─────────────────────────────────────────────────────────

/// A history with committed transactions still in its write-ahead log, as a process killed
/// before its last connection closed leaves it: `dibs.db`, `-wal` and `-shm` copied into
/// `into`. `std::mem::forget` stands in for the kill — the connection is never closed, so
/// SQLite never checkpoints the log into the file or deletes it.
fn history_with_a_live_wal(into: &Path, clips: usize) -> BTreeSet<String> {
    let src = tempfile::tempdir().unwrap();
    let store = Store::open(&src.path().join("dibs.db")).unwrap();
    let settings = Settings::load(src.path());
    for i in 0..clips {
        copy(&store, &settings, src.path(), &format!("a clip only the write-ahead log holds, {i}"));
    }
    let ids = chaos::ids(&store);
    for suffix in ["", "-wal", "-shm"] {
        std::fs::copy(
            src.path().join(format!("dibs.db{suffix}")),
            into.join(format!("dibs.db{suffix}")),
        )
        .unwrap_or_else(|e| panic!("dibs.db{suffix} should exist beside a live connection: {e}"));
    }
    std::mem::forget(store);
    ids
}

/// The `-shm` is an index of the `-wal` that SQLite can rebuild; losing it, or finding one full
/// of garbage or from another session, must cost nothing — every clip the log holds is still
/// there, and nothing is quarantined.
#[test]
fn a_missing_or_stale_shm_costs_no_committed_clip() {
    for (what, shm) in [
        ("missing", None),
        ("zeroed", Some(vec![0u8; 32 * 1024])),
        ("garbage", Some(Rng::new(7).bytes(32 * 1024))),
        ("truncated", Some(vec![0x18u8; 100])),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let ids = history_with_a_live_wal(dir.path(), 40);
        let path = dir.path().join("dibs.db-shm");
        match shm {
            None => std::fs::remove_file(&path).unwrap(),
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
        }

        let store = recovery::open_or_recover(&dir.path().join("dibs.db"))
            .unwrap_or_else(|e| panic!("a {what} -shm stopped the launch: {e}"));
        assert!(store.recovery().is_none(), "a {what} -shm was taken for corruption");
        assert_eq!(chaos::ids(&store), ids, "a {what} -shm lost clips the log held");
        assert!(chaos::audit(&store).is_empty(), "{what}: {:?}", chaos::audit(&store));
    }
}

/// The `-wal` holds committed clips, so losing it loses them — that is SQLite's design, not a
/// fault here, and the database underneath must still open as the history it was at the last
/// checkpoint. A log that is garbage, zero-length or cut mid-frame must be read up to its last
/// good commit and no further, never taken for corruption of the file beside it.
#[test]
fn a_missing_truncated_or_garbage_wal_never_costs_the_file_beside_it() {
    for what in ["missing", "empty", "garbage", "cut mid-frame"] {
        let dir = tempfile::tempdir().unwrap();
        let ids = history_with_a_live_wal(dir.path(), 40);
        let wal = dir.path().join("dibs.db-wal");
        let _ = std::fs::remove_file(dir.path().join("dibs.db-shm"));
        match what {
            "missing" => std::fs::remove_file(&wal).unwrap(),
            "empty" => std::fs::write(&wal, b"").unwrap(),
            "garbage" => std::fs::write(&wal, Rng::new(9).bytes(64 * 1024)).unwrap(),
            _ => {
                let len = std::fs::metadata(&wal).unwrap().len();
                std::fs::OpenOptions::new().write(true).open(&wal).unwrap().set_len(len - 1000).unwrap();
            }
        }

        let store = recovery::open_or_recover(&dir.path().join("dibs.db"))
            .unwrap_or_else(|e| panic!("a {what} -wal stopped the launch: {e}"));
        assert!(store.recovery().is_none(), "a {what} -wal was taken for corruption of the database");
        let present = chaos::ids(&store);
        assert!(present.is_subset(&ids), "{what}: clips appeared from nowhere");
        if what == "cut mid-frame" {
            assert!(!present.is_empty(), "the frames before the cut were committed and are gone");
        }
        assert!(chaos::audit(&store).is_empty(), "{what}: {:?}", chaos::audit(&store));
        // And it is a working history: the next copy lands.
        let settings = Settings::load(dir.path());
        assert!(copy(&store, &settings, dir.path(), "after the log went").is_some());
    }
}

/// A `-wal` that belongs to another database — a `dibs.db` restored from a backup beside the
/// log of the one it replaced. SQLite's database file does not name its log, so it replays a
/// valid foreign one into the file; what Dibs must do with the result is never panic, give the
/// app a store or a refusal it can put in an alert, and — if the result is damage — quarantine
/// it once, with its log, and not again. Measured on stab-chaos: three times in four the result
/// was damage, quarantined once; once a consistent database, the other history, opened as sound
/// — which nothing at Dibs's level can tell from its own pages (the checklist doc records it).
#[test]
fn a_write_ahead_log_from_another_database_is_survived_once() {
    let mut outcomes = Vec::new();
    for seed in 0..4u64 {
        let dir = tempfile::tempdir().unwrap();
        history_with_a_live_wal(dir.path(), 30);
        let other = tempfile::tempdir().unwrap();
        history_with_a_live_wal(other.path(), 30 + seed as usize * 40);
        std::fs::copy(other.path().join("dibs.db-wal"), dir.path().join("dibs.db-wal")).unwrap();
        let _ = std::fs::remove_file(dir.path().join("dibs.db-shm"));
        let db = dir.path().join("dibs.db");

        let first = std::panic::catch_unwind(|| recovery::open_or_recover(&db))
            .unwrap_or_else(|_| panic!("a foreign -wal made the launch panic"));
        match &first {
            Ok(store) if store.recovery().is_some() => outcomes.push("quarantined".to_string()),
            Ok(store) => outcomes.push(format!("opened as sound; audit {:?}", chaos::audit(store))),
            Err(e) => {
                assert!(
                    matches!(e, StoreError::Unavailable { .. }),
                    "a foreign -wal reached the launch path unclassified: {e}"
                );
                outcomes.push(format!("refused: {}", recovery::classify(e)));
            }
        }
        drop(first);
        let before = quarantined(dir.path()).len();
        if let Ok(second) = recovery::open_or_recover(&db) {
            assert!(second.recovery().is_none(), "a foreign -wal was quarantined twice");
        }
        assert_eq!(quarantined(dir.path()).len(), before, "the second launch moved something aside");
    }
    eprintln!("[chaos] foreign -wal: {outcomes:?}");
}

// ── The directory, read-only or gone ────────────────────────────────────────────────────────────

/// The data folder made read-only while Dibs runs — a permissions
/// repair, a managed Mac's profile. The database file is already open, so its writes go on; what
/// fails is a new file: a large copy's blob. That copy must fail as an error (never a panic, never
/// a row naming a file that was not written), and the next small copy must still land.
#[cfg(unix)]
#[test]
fn a_data_directory_made_read_only_while_running_fails_the_copies_it_must_and_no_others() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    copy(&store, &settings, dir.path(), "before");

    let chmod = |m| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(m)).unwrap();
    chmod(0o500);
    let clipboard = FakeClipboard::new();
    clipboard.set_text(&"a copy too large to keep inline ".repeat(4_000));
    let large = capture_once(&clipboard, &app(), &store, &settings, dir.path());
    clipboard.set_text("a small copy after it");
    let small = capture_once(&clipboard, &app(), &store, &settings, dir.path());
    chmod(0o700);

    assert!(large.is_err(), "a blob that could not be written was reported as {large:?}");
    assert!(matches!(small, Ok(Some(CaptureOutcome::Inserted { .. }))), "{small:?}");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

/// The data directory deleted while Dibs runs — by hand, or by an "uninstaller" that cleans
/// Application Support. SQLite keeps writing to the unlinked file, so every copy from then on
/// lands in a history that vanishes at quit. Whoever deleted it meant it gone, so the old
/// history does not come back; what should not happen is the copies made *after* the deletion
/// going with it.
///
/// **A known gap, not fixed in this tree.** stab-chaos closed it with `Store::reattach_if_moved`
/// (86231a1: two `stat`s per capture, and a reopen that closes the old connection first, because
/// closing it after would delete the new database's `-wal` by name). The integration of
/// 2026-10-26 did not take that commit — its in-memory launch fallback and its acceptance of an
/// additive newer schema were rejected for stab-fix-updater's refusal — and the reattach went
/// with it. Kept, ignored, as the measurement of the gap and the shape of the fix: twice, once
/// with the process quitting normally and once killed before it could close the database.
#[test]
#[ignore = "known gap: copies made after the data folder is deleted under a running copy of Dibs are lost (Store::reattach_if_moved, stab-chaos 86231a1, not taken); run by scripts/chaos.sh --known"]
fn a_data_directory_deleted_while_running_does_not_take_the_copies_made_after_it() {
    for killed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("dibs");
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("dibs.db")).unwrap();
        let settings = Settings::load(&dir);
        copy(&store, &settings, &dir, "copied before the folder went");

        std::fs::remove_dir_all(&dir).unwrap();
        let after = copy_or_error(&store, &settings, &dir, "copied after the folder went");
        let later = copy_or_error(&store, &settings, &dir, "and another after that");
        if killed {
            std::mem::forget(store);
        } else {
            drop(store);
        }

        // What a relaunch finds. `lib.rs` recreates the directory before it opens the store.
        std::fs::create_dir_all(&dir).unwrap();
        let relaunched = recovery::open_or_recover(&dir.join("dibs.db")).unwrap();
        assert!(relaunched.recovery().is_none());
        let kept: Vec<String> = {
            let conn = relaunched.conn();
            let mut stmt = conn.prepare("SELECT preview_text FROM clips").unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            rows
        };
        for text in ["copied after the folder went", "and another after that"] {
            assert!(
                kept.iter().any(|t| t == text),
                "killed {killed}: {text:?} ({after}; {later}) is gone after a relaunch; kept {kept:?}"
            );
        }
        assert!(!kept.iter().any(|t| t == "copied before the folder went"), "the deleted history came back");
        assert!(chaos::audit(&relaunched).is_empty(), "{:?}", chaos::audit(&relaunched));
    }
}

fn copy_or_error(store: &Store, settings: &Settings, dir: &Path, text: &str) -> String {
    let clipboard = FakeClipboard::new();
    clipboard.set_text(text);
    match capture_once(&clipboard, &app(), store, settings, dir) {
        Ok(Some(o)) => format!("captured: {}", o.event_name()),
        Ok(None) => "not captured".into(),
        Err(e) => format!("failed: {e}"),
    }
}

// ── A newer version's history ──────────────────────────────────────────────────────────────────

/// The downgrade this product actually performs: an update's first launch runs its migration,
/// the successor fails to report in, and the handover's waiter relaunches the previous copy
/// (`instance.rs`) — which then meets a schema newer than it knows. Additive or not, it is
/// refused before anything writes (`StoreError::NewerSchema`, never quarantined), the file is
/// left byte for byte as the newer copy left it, and the alert says how to get back.
///
/// stab-chaos had the older copy use an additive newer schema as it was and refuse only one it
/// could not write, running the session on a history in memory (86231a1). The integration of
/// 2026-10-26 kept stab-fix-updater's design instead — every newer schema refused, with
/// `dibs.db.pre-v<N>` as the way back — so the additive case no longer "still takes copies":
/// it is held to the same refusal as the other, which is what this test now says.
#[test]
fn a_history_from_a_newer_dibs_is_refused_untouched_whether_or_not_its_migration_was_additive() {
    let newer = dibs_lib::store::migrations::LATEST_VERSION + 1;
    for (what, migration) in [
        (
            "additive",
            "ALTER TABLE clips ADD COLUMN colour TEXT NOT NULL DEFAULT 'none';
             CREATE TABLE IF NOT EXISTS future_things (id INTEGER PRIMARY KEY, what TEXT);
             CREATE INDEX IF NOT EXISTS idx_future ON clips(colour);",
        ),
        ("a renamed column", "ALTER TABLE clips RENAME COLUMN source_name TO source_app_name;"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = seed_history(dir.path(), 5);
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(&format!("{migration} PRAGMA user_version = {newer};")).unwrap();
        }
        let before = std::fs::read(&db).unwrap();

        let refused = recovery::open_or_recover(&db).err().unwrap_or_else(|| panic!("{what}: a newer schema was opened"));
        assert_eq!(recovery::classify(&refused), FailureCause::NewerSchema, "{what}: {refused}");
        assert!(quarantined(dir.path()).is_empty(), "{what}: a newer version's history was taken for damage");
        assert_eq!(std::fs::read(&db).unwrap(), before, "{what}: the newer copy's history was written to");
        let alert = dibs_lib::startup::for_database(&refused, None);
        assert!(alert.message.contains("a newer version of Dibs"), "{what}: {}", alert.message);
        assert!(alert.message.contains("Nothing in it was changed"), "{what}: {}", alert.message);
    }
}

/// Every cause the launch path refuses to touch — a read-only folder, a database path that is a
/// directory — used to be "Dibs quit unexpectedly", with the remedy in the log alone. Each
/// must now be a refusal whose alert names the file and what to do, with the file exactly as it
/// was (`startup::for_database`, stab-fix-updater).
///
/// stab-chaos held these to a running app on a history in memory (`open_for_launch`, 86231a1),
/// which the integration of 2026-10-26 did not take; the premise is the alert now, and the
/// promises that do not depend on the design — nothing moved, nothing written, a healthy history
/// opened as itself — are unchanged.
#[cfg(unix)]
#[test]
fn every_history_the_launch_cannot_open_is_an_alert_that_says_why_and_moves_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();

    // A read-only folder.
    let ro = dir.path().join("read-only");
    std::fs::create_dir_all(&ro).unwrap();
    let db = seed_history(&ro, 3);
    let before = std::fs::read(&db).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
    let opened = recovery::open_or_recover(&db);
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o700)).unwrap();
    let refused = opened.err().expect("a history in a read-only folder was opened for writing");
    assert!(
        matches!(recovery::classify(&refused), FailureCause::ReadOnly | FailureCause::CannotOpen),
        "{refused}"
    );
    let alert = dibs_lib::startup::for_database(&refused, None);
    assert!(alert.message.contains(&db.display().to_string()), "the alert does not name the file: {}", alert.message);
    assert!(alert.message.contains("What to do:"), "the alert has no remedy: {}", alert.message);
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert!(quarantined(&ro).is_empty());

    // A database path that is a directory.
    let odd = dir.path().join("odd");
    std::fs::create_dir_all(odd.join("dibs.db")).unwrap();
    let refused = recovery::open_or_recover(&odd.join("dibs.db")).err().expect("a directory opened as a history");
    assert!(matches!(refused, StoreError::Unavailable { .. }), "{refused}");
    assert!(dibs_lib::startup::for_database(&refused, None).message.contains("What to do:"));
    assert!(odd.join("dibs.db").is_dir(), "the directory in the way was moved");

    // A healthy history is opened as itself, with nothing to say.
    let fine = dir.path().join("fine");
    std::fs::create_dir_all(&fine).unwrap();
    let db = seed_history(&fine, 3);
    let store = recovery::open_or_recover(&db).unwrap();
    assert!(store.recovery().is_none());
    assert_eq!(chaos::ids(&store).len(), 3);
}

// ── The disk full ──────────────────────────────────────────────────────────────────────────────

/// A file that fills the filesystem it is on, removed when dropped — on a panic too, because the
/// tmpfs is shared and a filler left behind fails every disk test after it for a reason that has
/// nothing to do with the code under test (which is how the first run of this suite went).
struct Filler(PathBuf);

impl Filler {
    /// Fill the filesystem `dir` is on, leaving about `leave` bytes free.
    fn leaving(dir: &Path, leave: u64) -> Self {
        let path = dir.join("filler");
        let mut f = std::fs::File::create(&path).unwrap();
        let chunk = vec![0xEEu8; 64 * 1024];
        while f.write_all(&chunk).is_ok() {}
        // Whatever the last chunk left, byte by byte, so "full" means full.
        while f.write_all(&[0xEE]).is_ok() {}
        let len = std::fs::metadata(&path).unwrap().len();
        drop(f);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(len.saturating_sub(leave)).unwrap();
        Self(path)
    }
}

impl Drop for Filler {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The test's directory on the tiny filesystem, removed when dropped.
struct Tiny(PathBuf);

impl Tiny {
    fn new(test: &str) -> Option<Self> {
        chaos::tiny_dir(test).map(Self)
    }
}

impl std::ops::Deref for Tiny {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tiny {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Copies arriving into a history whose disk fills up: each one must be captured or fail as an
/// error — never a panic — and the history must stay sound, keep every clip it said it took, leave
/// no blob file behind that no row names, and take copies again once there is room.
#[test]
#[ignore = "fills a filesystem: needs DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn a_disk_that_fills_during_capture_keeps_every_clip_it_took_and_leaks_nothing() {
    let Some(dir) = Tiny::new("capture") else { return };
    let store = Store::open(&dir.join("dibs.db")).unwrap();
    let settings = Settings::load(&dir);
    let filler = Filler::leaving(&dir, 2 * 1024 * 1024);

    let mut took = BTreeSet::new();
    let mut failures = 0;
    for i in 0..400 {
        let text = if i % 3 == 0 {
            format!("large {i} ").repeat(20_000)
        } else {
            format!("small {i} ").repeat(50)
        };
        let clipboard = FakeClipboard::new();
        clipboard.set_text(&text);
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            capture_once(&clipboard, &app(), &store, &settings, &dir)
        })) {
            Ok(Ok(Some(CaptureOutcome::Inserted { clip, .. }))) => {
                took.insert(clip.id);
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => failures += 1,
            Err(_) => panic!("copy {i} panicked on a full disk"),
        }
    }
    assert!(failures > 0, "the disk never filled, so this proved nothing");
    let problems = chaos::audit(&store);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(took.is_subset(&chaos::ids(&store)), "a clip reported as captured is gone");

    let referenced: BTreeSet<PathBuf> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT file_path FROM clip_flavors WHERE file_path IS NOT NULL").unwrap();
        let paths = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|p| PathBuf::from(p.unwrap())).collect();
        paths
    };
    let leaked: Vec<PathBuf> = chaos::files_under(&clips::blob_root(&dir))
        .into_iter()
        .filter(|p| !referenced.contains(p))
        .collect();
    assert!(leaked.is_empty(), "a failed copy left files no row names, on a full disk: {leaked:?}");

    drop(filler);
    assert!(copy(&store, &settings, &dir, "after the disk had room again").is_some());
}

/// The first launch on a disk with almost no room — every migration still to run. Swept across
/// how much room there is, so the failure lands at a different point of the migration sequence
/// each time. A launch that cannot finish must be refused as a full disk and leave the file as a
/// database the next launch, with room, migrates to the end — never one it takes for corruption.
#[test]
#[ignore = "fills a filesystem: needs DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn a_first_launch_on_a_full_disk_is_refused_as_full_and_recovers_once_there_is_room() {
    let Some(root) = Tiny::new("migrate") else { return };
    let mut outcomes = Vec::new();
    for leave in [0u64, 4 * 1024, 16 * 1024, 40 * 1024, 80 * 1024, 160 * 1024, 320 * 1024] {
        let dir = root.join(format!("leave-{leave}"));
        std::fs::create_dir_all(&dir).unwrap();
        let filler = Filler::leaving(&root, leave);
        let db = dir.join("dibs.db");
        let first = std::panic::catch_unwind(|| recovery::open_or_recover(&db))
            .unwrap_or_else(|_| panic!("leaving {leave} bytes: the launch panicked"));
        match &first {
            Ok(store) => assert!(store.recovery().is_none(), "leaving {leave}: a full disk was taken for corruption"),
            Err(StoreError::Unavailable { cause, .. }) => assert!(
                matches!(cause, FailureCause::DiskFull | FailureCause::Io),
                "leaving {leave}: a full disk was classified {cause}"
            ),
            Err(e) => panic!("leaving {leave}: unclassified: {e}"),
        }
        outcomes.push(format!("{leave}: {}", first.as_ref().map(|_| "opened".to_string()).unwrap_or_else(|e| e.to_string())));
        drop(first);
        drop(filler);

        let second = recovery::open_or_recover(&db)
            .unwrap_or_else(|e| panic!("leaving {leave}: with room again the launch still fails: {e}"));
        assert!(second.recovery().is_none(), "leaving {leave}: the half-made file was quarantined");
        assert_eq!(
            dibs_lib::store::migrations::current_version(&second.conn()).unwrap(),
            dibs_lib::store::migrations::LATEST_VERSION
        );
        assert!(chaos::audit(&second).is_empty(), "leaving {leave}: {:?}", chaos::audit(&second));
        drop(second);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    eprintln!("[chaos] migrate: {outcomes:#?}");
}

/// A settings save on a full disk: refused as not saved (the value stays in effect for the
/// session — `settings::store`), the file on disk still the one before, and no half-written
/// temporary left holding the space the user is trying to free.
#[test]
#[ignore = "fills a filesystem: needs DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn a_settings_save_on_a_full_disk_keeps_the_old_file_and_leaves_no_temporary() {
    let Some(dir) = Tiny::new("settings") else { return };
    let settings = Settings::load(&dir);
    settings.set("clipboard.ignoredApps", serde_json::json!(["com.example.vault"])).unwrap();
    let before = std::fs::read(dir.join("settings.json")).unwrap();
    let filler = Filler::leaving(&dir, 0);

    let long: Vec<String> = (0..2_000).map(|i| format!("com.example.app{i}")).collect();
    let refused = settings.set("clipboard.ignoredApps", serde_json::json!(long));
    assert!(refused.is_err(), "a save on a full disk reported {refused:?}");
    assert_eq!(std::fs::read(dir.join("settings.json")).unwrap(), before, "the old file was damaged");
    assert!(
        !dir.join("settings.json.tmp").exists(),
        "a half-written settings.json.tmp is left holding space on the full disk"
    );
    drop(filler);
}

/// The log on a full disk: a line that cannot be written is dropped, never a panic and never a
/// stuck writer, and logging resumes when there is room.
#[test]
#[ignore = "fills a filesystem: needs DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn the_log_on_a_full_disk_drops_lines_and_resumes() {
    use dibs_lib::diagnostics::RotatingLog;
    let Some(dir) = Tiny::new("log") else { return };
    let log = RotatingLog::open(&dir, 64 * 1024, 2).unwrap();
    let filler = Filler::leaving(&dir, 0);
    let line = vec![b'x'; 200];
    let mut refused = 0;
    for _ in 0..2_000 {
        let mut w = &log;
        if w.write_all(&line).is_err() {
            refused += 1;
        }
    }
    assert!(refused > 0, "the disk never refused a line");
    drop(filler);
    let mut w = &log;
    w.write_all(b"after the disk had room\n").expect("logging did not resume");
}
