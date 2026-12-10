//! The censuses' self-check: migration 9's `clip_census` and migration 10's `board_census`, read
//! against the tables they count once a launch — and again after every daily integrity check that
//! finds the file sound — and rebuilt from those tables, with a log line, when they have drifted.
//!
//! ## Why
//!
//! Both are aggregates kept by triggers, in the transaction of every write that moves them, so
//! Dibs's own writes cannot move one away from its table:
//! `trash::tests::the_census_the_budget_reads_is_the_table_after_every_kind_of_write` and
//! `boards::tests::the_board_census_is_always_what_the_boards_hold` hold that. What can is
//! everything else: a trigger a later migration gets wrong, a history edited by a tool that dropped
//! or bypassed the triggers, and damage — `scripts/chaos.sh`'s seed `1793038715297511817` left "a
//! census that no longer added up" (`integrity`'s header). Nothing looked before this, and what
//! reads them is eviction: the count budget is the census's live rows less the pins and the boarded
//! (`clips::live_unpinned_on`) and the byte budget is its `live_cost` (`clips::total_bytes`), so a
//! census counted high evicts clips the budget had room for, and one counted low lets the history
//! grow past its budget for good. "A cached count that drifts from the table is how an eviction
//! loop ends up either never running or never stopping" (`clips::count`).
//!
//! ## How it stays off the capture path
//!
//! It reads the way the daily check does (`integrity::check_census_paced`): on a read-only
//! connection of its own, never the store's, whose mutex every copy waits on; at the daily check's
//! pace, standing aside for `Store::scrub`; on that check's background thread. Each census and its
//! count are read in **one snapshot**, and in one snapshot they agree exactly whenever the triggers
//! did their job — a write moves both in one transaction — so a difference is drift, never a copy
//! landing in between. Only a census that drifted is written: rebuilt in one transaction on the
//! store's connection, from its tables as they are then, so a copy committed meanwhile is counted
//! once whichever side of the rebuild it lands on.
//!
//! The launch's run is at once rather than at the next idle moment: eviction reads both on the
//! first copy after the launch.
//!
//! ## What it costs at the caps
//!
//! `the_check_costs_at_the_caps` (ignored; a measurement) at 1,000,000 clips — `clipboard.historySize`'s
//! maximum — a tenth of them in the delete window, and 64 boards of 1,000 distinct clips
//! (`boards::MAX_BOARDS`, `boards::MAX_CLIPS_PER_BOARD`): a 442 MiB file. On the EC2 builder
//! (c7i.8xlarge, the test profile, 2026-10-29), with the file in the page cache:
//!
//! | | |
//! |---|---|
//! | the reading, unpaced, on its own connection | 214 ms and about 14.9 million SQLite steps, both censuses together |
//! | the whole check at the daily check's pace (it rests twice as long as it works) | 613 ms, none of it on the store's connection |
//! | a rebuild of both, on the store's connection — only when one drifted | 211 ms, the one wait a copy can meet |
//!
//! A history read from a cold disk adds the time to read its `clips` pages, once, in the background.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// One census: its table, its columns after `id`, and the same numbers counted from the tables it
/// stands for — the reads it replaced.
struct Census {
    table: &'static str,
    columns: &'static str,
    counted: &'static str,
}

const CENSUSES: [Census; 2] = [
    Census {
        table: "clip_census",
        columns: "rows, held, live_cost, held_cost",
        // `COUNT(deleted_at)` counts the rows in the delete window. One pass of the table: no
        // index holds `cost`.
        counted: "SELECT COUNT(*), COUNT(deleted_at),
                         COALESCE(SUM(CASE WHEN deleted_at IS NULL THEN cost END), 0),
                         COALESCE(SUM(CASE WHEN deleted_at IS NULL THEN NULL ELSE cost END), 0)
                    FROM clips",
    },
    Census {
        table: "board_census",
        columns: "rows, cost",
        // The live unpinned clips on any board, each once (`clips::boarded_unpinned_on`): one
        // probe of `clips`' hash index per distinct member, so bounded by the boards' caps rather
        // than by the history.
        counted: "SELECT COUNT(*), COALESCE(SUM(c.cost), 0)
                    FROM (SELECT DISTINCT clip_hash FROM board_clips) m CROSS JOIN clips c ON c.hash = m.clip_hash
                   WHERE c.pinned = 0 AND c.deleted_at IS NULL",
    },
];

impl Census {
    fn width(&self) -> usize {
        self.columns.split(',').count()
    }

    fn kept_sql(&self) -> String {
        format!("SELECT {} FROM {} WHERE id = 1", self.columns, self.table)
    }

    /// The row put back whole — `OR REPLACE`, so a row that was deleted comes back too.
    fn rebuild_sql(&self) -> String {
        format!("INSERT OR REPLACE INTO {} (id, {}) SELECT 1, * FROM ({})", self.table, self.columns, self.counted)
    }

    fn read(&self, conn: &Connection, sql: &str) -> rusqlite::Result<Option<Vec<i64>>> {
        let width = self.width();
        conn.query_row(sql, [], |r| (0..width).map(|i| r.get::<_, i64>(i)).collect::<rusqlite::Result<Vec<_>>>())
            .optional()
    }
}

/// A census that does not say what its tables count: the numbers its row held (`None` when the row
/// was gone) and the tables' own, each in the order of `columns`. Numbers only, so a log line can
/// carry it: no clip's content is in either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    pub census: &'static str,
    pub columns: &'static str,
    pub kept: Option<Vec<i64>>,
    pub counted: Vec<i64>,
}

/// Each census against its tables, in one snapshot of `conn`; empty when both agree.
pub(super) fn drifted(conn: &Connection) -> rusqlite::Result<Vec<Drift>> {
    // A deferred transaction: its snapshot is taken by the first read and held for the rest, so
    // every census is compared with its tables as one commit left them. Read only; rolled back.
    let tx = conn.unchecked_transaction()?;
    let mut drift = Vec::new();
    for census in &CENSUSES {
        let kept = census.read(&tx, &census.kept_sql())?;
        let counted = census.read(&tx, census.counted)?.unwrap_or_default();
        if kept.as_ref() != Some(&counted) {
            drift.push(Drift { census: census.table, columns: census.columns, kept, counted });
        }
    }
    Ok(drift)
}

/// Rebuild every census in `drift` from its tables, in one transaction on `conn` (the store's).
pub(super) fn rebuild(conn: &Connection, drift: &[Drift]) -> rusqlite::Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for d in drift {
        if let Some(census) = CENSUSES.iter().find(|c| c.table == d.census) {
            tx.execute(&census.rebuild_sql(), [])?;
        }
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::integrity::{self, CensusCheck, Pace, Schedule};
    use crate::store::{boards, clips, Store};
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    /// `n` clips through the store's connection, so every trigger runs: each with a cost of its
    /// own, every fifth in the delete window, every seventh pinned.
    fn history(db: &Path, n: usize) -> Store {
        let store = Store::open(db).unwrap();
        {
            let conn = store.conn();
            for i in 0..n {
                conn.execute(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, pinned, deleted_at, cost)
                     VALUES (?1, 'text', ?2, ?3, ?4, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        format!("c{i}"),
                        format!("h{i}"),
                        format!("clip number {i}"),
                        format!("2026-10-{:02}T10:00:00Z", 1 + i % 28),
                        (i % 7 == 0) as i64,
                        (i % 5 == 0).then(|| "2026-10-29T10:00:00Z".to_owned()),
                        600 + i as i64 * 13,
                    ],
                )
                .unwrap();
            }
        }
        store
    }

    /// Two boards over the history's first twelve clips, sharing four of them — so a clip on both
    /// is counted once — with pinned and deleted clips among them, which the census leaves out.
    fn boards_over(store: &Store) {
        let a = boards::create(store, "A").unwrap();
        let b = boards::create(store, "B").unwrap();
        let ids = |r: std::ops::Range<usize>| -> Vec<String> { r.map(|i| format!("c{i}")).collect() };
        boards::add(store, &a.id, &ids(0..8)).unwrap();
        boards::add(store, &b.id, &ids(4..12)).unwrap();
        // And one of them deleted into the window after it was put on a board.
        store.conn().execute("UPDATE clips SET deleted_at = '2026-10-29T10:00:00Z' WHERE id = 'c3'", []).unwrap();
    }

    /// What each census row holds, and what its tables count, on the store's own connection.
    fn kept_and_counted(store: &Store) -> Vec<(Option<Vec<i64>>, Vec<i64>)> {
        let conn = store.conn();
        CENSUSES
            .iter()
            .map(|c| (c.read(&conn, &c.kept_sql()).unwrap(), c.read(&conn, c.counted).unwrap().unwrap()))
            .collect()
    }

    fn agrees(store: &Store) -> bool {
        kept_and_counted(store).iter().all(|(kept, counted)| kept.as_ref() == Some(counted))
    }

    fn drifted_tables(outcome: &CensusCheck) -> Vec<&'static str> {
        match outcome {
            CensusCheck::Rebuilt(drift) => drift.iter().map(|d| d.census).collect(),
            other => panic!("expected a rebuild, got {other:?}"),
        }
    }

    /// The census eviction counts against, drifted by hand — the triggers do not run for a write
    /// to the census itself — is rebuilt from the clips, and the count budget's number is the
    /// history's again. Without the check it stayed wrong for good: every later write moves it by
    /// the right amount from the wrong place.
    #[test]
    fn a_clip_census_that_drifted_is_rebuilt_from_the_clips_it_counts() {
        let dir = TempDir::new().unwrap();
        let store = history(&dir.path().join("dibs.db"), 60);
        boards_over(&store);
        let live = clips::count(&store).unwrap();
        let bytes = clips::total_bytes(&store).unwrap();
        store
            .conn()
            .execute_batch("UPDATE clip_census SET rows = rows + 7, held = 0, live_cost = live_cost - 1000")
            .unwrap();
        assert_ne!(clips::count(&store).unwrap(), live, "the drift did not take, so this tests nothing");

        let outcome = integrity::check_census(&store);
        assert_eq!(drifted_tables(&outcome), vec!["clip_census"], "only the census that drifted is rebuilt");
        let CensusCheck::Rebuilt(drift) = &outcome else { unreachable!() };
        assert_eq!(drift[0].kept.as_ref().map(|k| k[0]), Some(60 + 7), "the log says what it held");
        assert_eq!(drift[0].counted[0], 60, "and what the clips count");
        assert!(agrees(&store));
        assert_eq!(clips::count(&store).unwrap(), live);
        assert_eq!(clips::total_bytes(&store).unwrap(), bytes);
    }

    /// The census of the clips boards keep — what capture subtracts from the room it has on every
    /// copy — drifted, and rebuilt from the memberships: each clip once, pinned and deleted left out.
    #[test]
    fn a_board_census_that_drifted_is_rebuilt_from_the_boards() {
        let dir = TempDir::new().unwrap();
        let store = history(&dir.path().join("dibs.db"), 60);
        boards_over(&store);
        let boarded = clips::boarded_unpinned_on(&store.conn()).unwrap();
        assert!(boarded.0 > 0 && boarded.0 < 12, "the fixture keeps no clip out, so this tests less: {boarded:?}");
        store.conn().execute_batch("UPDATE board_census SET rows = rows + 3, cost = 0").unwrap();

        let outcome = integrity::check_census(&store);
        assert_eq!(drifted_tables(&outcome), vec!["board_census"]);
        assert!(agrees(&store));
        assert_eq!(clips::boarded_unpinned_on(&store.conn()).unwrap(), boarded);
    }

    /// A census row that is gone fails every read of it — `clips::count` on every copy — so it is
    /// put back, not only corrected.
    #[test]
    fn a_census_row_that_is_gone_is_put_back() {
        let dir = TempDir::new().unwrap();
        let store = history(&dir.path().join("dibs.db"), 30);
        boards_over(&store);
        let live = clips::count(&store).unwrap();
        store.conn().execute_batch("DELETE FROM clip_census; DELETE FROM board_census;").unwrap();
        assert!(clips::count(&store).is_err(), "the premise: a capture cannot count the history");

        let outcome = integrity::check_census(&store);
        assert_eq!(drifted_tables(&outcome), vec!["clip_census", "board_census"]);
        let CensusCheck::Rebuilt(drift) = &outcome else { unreachable!() };
        assert!(drift.iter().all(|d| d.kept.is_none()));
        assert!(agrees(&store));
        assert_eq!(clips::count(&store).unwrap(), live);
    }

    /// The other half: censuses that agree are read and never written — the check takes nothing the
    /// history's writers wait on, and changes nothing a sync or a backup would see.
    #[test]
    fn a_census_that_agrees_is_read_and_never_written() {
        let dir = TempDir::new().unwrap();
        let store = history(&dir.path().join("dibs.db"), 30);
        boards_over(&store);
        let before = store.conn().total_changes();
        std::thread::sleep(Duration::from_millis(30));
        let idle = store.watch.idle_for();

        assert_eq!(integrity::check_census(&store), CensusCheck::Agrees);
        assert!(store.watch.idle_for() >= idle, "the check took the store's connection");
        assert_eq!(store.conn().total_changes(), before, "a census that agreed was written");
    }

    /// Off the capture path: a check in flight — resting, its snapshot open — does not hold up a
    /// copy, which commits while the check is still out; and it stands aside for the checkpoint an
    /// erase ends with, as the daily check does. A check on the store's own connection would hold
    /// the copy until it finished.
    #[test]
    fn a_copy_commits_while_a_census_check_is_reading() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = Arc::new(history(&db, 2_000));
        boards_over(&store);

        let (tx, rx) = mpsc::channel();
        let checking = {
            let store = store.clone();
            std::thread::spawn(move || {
                let resting = Pace { slice: Duration::ZERO, rest: |_| Duration::from_secs(60) };
                tx.send(integrity::check_census_paced(&store, resting)).unwrap();
            })
        };
        let waited = Instant::now();
        while !store.watch.is_checking() {
            assert!(waited.elapsed() < Duration::from_secs(20), "the check never started");
            std::thread::sleep(Duration::from_millis(5));
        }

        store
            .conn()
            .execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, cost)
                 VALUES ('new', 'text', 'new-hash', 'a copy', '2026-10-29T11:00:00Z', '2026-10-29T11:00:00Z', 700)",
                [],
            )
            .expect("a copy failed while the census check read");
        assert!(rx.try_recv().is_err(), "the copy waited for the check to finish");

        store.scrub().expect("the checkpoint waited for the census check and gave up");
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), CensusCheck::Interrupted);
        checking.join().unwrap();
        assert!(agrees(&store), "the copy is in the census");
        assert!(store.damage().is_none(), "standing aside is not damage");
    }

    /// The launch: the daily loop looks at the censuses as soon as it starts, before the history has
    /// been idle — eviction reads them on the first copy — and the daily check's own idle wait does
    /// not hold it.
    #[test]
    fn the_launch_rebuilds_a_drifted_census_before_the_history_is_ever_idle() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = Arc::new(history(&db, 60));
        boards_over(&store);
        store.conn().execute_batch("UPDATE clip_census SET rows = rows + 40; UPDATE board_census SET cost = 1;").unwrap();

        let busy = Schedule { every: Duration::ZERO, idle_for: Duration::from_secs(3600), tick: Duration::from_millis(5), pace: integrity::PACE };
        let looping = {
            let store = store.clone();
            std::thread::spawn(move || integrity::run_daily(&store, busy, &|_| panic!("nothing is damaged")))
        };
        let waited = Instant::now();
        while !agrees(&store) {
            assert!(waited.elapsed() < Duration::from_secs(30), "the launch never rebuilt the census");
            std::thread::sleep(Duration::from_millis(5));
        }
        store.watch.stop();
        looping.join().unwrap();
        assert!(!dir.path().join(integrity::CHECKED).exists(), "the daily check ran on a history in use");
    }

    /// The cost at the caps: 1,000,000 clips (`clipboard.historySize`'s maximum), a tenth in the
    /// delete window, and 64 boards of 1,000 distinct clips. Prints the reading's work and wall time
    /// unpaced and at the daily check's pace, and the rebuild's — the one part that holds the store's
    /// connection — for the record; asserts only that the check is right at that size.
    ///
    /// `cargo test --lib store::census::tests::the_check_costs_at_the_caps -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement at the caps: builds a 1,000,000-clip history (about a minute)"]
    fn the_check_costs_at_the_caps() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = Store::open(&db).unwrap();
        let filled = Instant::now();
        {
            let mut guard = store.conn();
            let tx = guard.transaction().unwrap();
            {
                let mut insert = tx
                    .prepare(
                        "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, pinned, deleted_at, cost)
                         VALUES (?1, 'text', ?2, ?3, ?4, ?4, ?5, ?6, ?7)",
                    )
                    .unwrap();
                for i in 0..1_000_000usize {
                    insert
                        .execute(rusqlite::params![
                            format!("{i:08}"),
                            format!("{i:064x}"),
                            format!("clip number {i}: a line of copied text about the length most copies are, give or take"),
                            format!("2026-{:02}-{:02}T10:00:00Z", 1 + i % 12, 1 + i % 28),
                            (i % 101 == 0) as i64,
                            (i % 10 == 0).then(|| "2026-10-29T10:00:00Z".to_owned()),
                            600 + (i % 5_000) as i64,
                        ])
                        .unwrap();
                }
                for b in 0..boards::MAX_BOARDS {
                    tx.execute(
                        "INSERT INTO boards (id, name, fold, position, created_at, updated_at) VALUES (?1, ?1, ?1, ?1, '2026', '2026')",
                        [format!("b{b:02}")],
                    )
                    .unwrap();
                    for m in 0..boards::MAX_CLIPS_PER_BOARD {
                        let clip = b * boards::MAX_CLIPS_PER_BOARD + m;
                        tx.execute(
                            "INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, ?3, '2026')",
                            rusqlite::params![format!("b{b:02}"), format!("{clip:064x}"), format!("{m:05}")],
                        )
                        .unwrap();
                    }
                }
            }
            tx.commit().unwrap();
        }
        store.scrub().unwrap();
        let size = std::fs::metadata(&db).unwrap().len();
        eprintln!("census at the caps: filled 1,000,000 clips and 64 x 1,000 board clips in {:?}, {} MiB", filled.elapsed(), size >> 20);

        // The reading alone, unpaced, on a read-only connection as the check reads: its work.
        for pass in ["cold", "warm"] {
            let conn = integrity::open_read_only(&db).unwrap();
            let steps = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let counter = steps.clone();
            conn.progress_handler(1_000, Some(move || {
                counter.fetch_add(1_000, Ordering::Relaxed);
                false
            }));
            let t = Instant::now();
            let drift = drifted(&conn).unwrap();
            eprintln!(
                "census at the caps: the reading ({pass} connection): {:?}, about {} SQLite steps, drift {drift:?}",
                t.elapsed(),
                steps.load(Ordering::Relaxed)
            );
            assert!(drift.is_empty());
        }
        let t = Instant::now();
        assert_eq!(integrity::check_census(&store), CensusCheck::Agrees);
        eprintln!("census at the caps: the whole check at the daily pace: {:?}", t.elapsed());

        // The rebuild: the one part on the store's connection, which a copy waits for.
        store.conn().execute_batch("UPDATE clip_census SET rows = 0; UPDATE board_census SET rows = 0;").unwrap();
        let drift = drifted(&integrity::open_read_only(&db).unwrap()).unwrap();
        assert_eq!(drift.len(), 2);
        let t = Instant::now();
        rebuild(&store.conn(), &drift).unwrap();
        eprintln!("census at the caps: rebuilding both on the store's connection: {:?}", t.elapsed());
        assert!(agrees(&store));
        let counts = kept_and_counted(&store);
        eprintln!("census at the caps: {:?}", counts);
        assert_eq!(counts[0].1[0], 1_000_000);
        assert_eq!(counts[1].1[0] as usize, boards::MAX_BOARDS * boards::MAX_CLIPS_PER_BOARD - (0..64_000).filter(|i| i % 101 == 0 || i % 10 == 0).count());
    }
}
