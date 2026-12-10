//! The daily deep check of the history, and what Dibs does with damage it meets while it runs.
//!
//! ## Why there is a second check
//!
//! The launch asks `PRAGMA quick_check` whether the file is sound (`recovery::verify_integrity`),
//! and `quick_check` does not cross-check what an index holds against the rows it indexes.
//! `scripts/chaos.sh` found damage that lives in exactly that half (damage seed
//! `1793038715297511817`, 2026-10-26): 1,318 bytes of garbage over part of a page, which left a row
//! missing from both `idx_clips_pinned_*` indexes and a census that no longer added up, and one
//! flipped bit, which left a row missing from `sqlite_autoindex_clip_flavors_1` and a broken
//! foreign key. Both opened as sound, took the next copy, and ran on until a query met the damage
//! — at an arbitrary keystroke, with the launch's recovery path long behind it.
//!
//! So the launch keeps `quick_check` (decided 2026-10-26), and this module runs
//! `PRAGMA integrity_check` **once a day, while Dibs is idle** ([`run_daily`]). Anything a query
//! is answered `SQLITE_CORRUPT` while the app runs counts as the same finding ([`notice`]).
//!
//! ## How it stays out of capture's way
//!
//! - **Its own connection, read-only** — never [`Store::conn`], whose mutex every copy and every
//!   keystroke in the panel waits on. `integrity_check` is one statement, and SQLite cannot pause
//!   one and resume it later, so on the store's connection it would hold that mutex for all of it:
//!   seconds, on a large history. Under WAL a reader and the writer never wait for each other, so
//!   captures commit throughout; and the check reads one snapshot, so a copy landing mid-check
//!   cannot look like damage.
//! - **The one thing a reader holds up** is a checkpoint that has to empty the log, and Dibs
//!   runs one: `Store::scrub`'s `TRUNCATE`, the last step of every erase, which waits for readers
//!   for `BUSY_TIMEOUT_MS` and then fails — and with it the sentence telling the user the bytes are
//!   gone. So `scrub` asks the check to stand aside ([`Watch::yield_now`]) under the store's mutex,
//!   the check reads where it started under the same mutex (microseconds, and the only time it
//!   takes it), and its progress handler gives up within one interval. It is tried again at the
//!   next idle moment. `scrub_is_never_held_up_by_a_check_in_flight` holds this.
//! - **Paced**: it rests twice as long as it works ([`PACE`]), and on macOS its thread runs in the
//!   background band, whose CPU and I/O the system throttles.
//! - **Idle**: it starts only after [`IDLE_FOR`] in which nothing took the store's connection — no
//!   copy, no panel, no eviction.
//!
//! The cost, measured on the EC2 builder (2026-10-26, histories filled through `clips::insert`):
//! 2.1 s of work for 247 MiB, 6.5 s at this pace; 9.3 s for 1.06 GiB, 27 s paced. A copy every
//! 20 ms through the paced check took 0.39 ms at the median, 2.5 ms at p99 and 33 ms at worst —
//! no slower than with no check running (worst 159 ms, an ordinary checkpoint). A `scrub` started
//! mid-check finished in 23 ms, the check standing aside. None of it is on a path anyone waits on.
//!
//! ## What happens when something finds damage
//!
//! Nothing is moved while Dibs runs. The file is open, capture is writing to it, and a rename
//! under a live connection sends every later copy into the file that was moved aside. Instead a
//! marker is written beside the database ([`MARKER_SUFFIX`]), the hub says so
//! (`database:damaged`, [`DatabaseDamage`]), and the **next launch** moves the file aside by the
//! path a failed `quick_check` takes (`recovery::open_or_recover`), with the marker in the set it
//! moves — before anything has opened the file, with one copy of Dibs per login, and after any
//! predecessor has exited (a handover waits for its pid to be gone, `instance.rs`). The marker is
//! the verdict rather than a request for another check: a check at launch is what the decision
//! above keeps off the launch path.

use super::{census, clips, Store};
use crate::private_files::{self, Flush};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ts_rs::TS;

/// The marker beside a database a check found damaged: `dibs.db` → `dibs.db-damaged`.
///
/// Named after its database, and appended the way SQLite names its own sidecars, so that the
/// quarantine moves it in the same all-or-nothing set as the `-wal` (`recovery::SIDECARS`): a
/// marker left behind would move the *replacement* aside at the launch after, and the one moved
/// with its file says, to whoever opens that folder, why the file is there.
pub const MARKER_SUFFIX: &str = "-damaged";

/// When the daily check last ran to a verdict, beside the database: the Unix second on the first
/// line, then the time and the verdict for a person reading it. Kept so a relaunch does not
/// check again a history checked an hour ago.
pub const CHECKED: &str = "integrity-checked";

/// How often the history is checked.
pub const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// How long nothing must have taken the store's connection before a check starts. Five minutes is
/// a gap most days have many of, and longer than the panel is usually left open between keys.
pub const IDLE_FOR: Duration = Duration::from_secs(5 * 60);

/// How often the loop wakes to ask whether a check is due — and to announce damage a query met.
const TICK: Duration = Duration::from_secs(60);

/// How many of SQLite's steps between calls of the progress handler — virtual-machine opcodes
/// while the indexes are compared with their rows, pages while the b-trees are walked
/// (`checkProgress` in sqlite3.c, which `integrity_check`'s single long opcode calls). A thousand
/// pages is about 4 MB, tens of milliseconds: the longest a stand-aside can wait.
const PROGRESS_STEPS: i32 = 1000;

/// How many complaints a check keeps, as `recovery`'s launch check does.
const MAX_COMPLAINTS: u32 = 4;

/// How hard a check works: it rests after each `slice` of work, for `rest(worked)`.
#[derive(Clone, Copy)]
pub struct Pace {
    pub slice: Duration,
    pub rest: fn(Duration) -> Duration,
}

/// Twice as long resting as working — the drain's ratio (`clips::run_drain`), for the same
/// reason: work that nobody is waiting for should leave the machine to the person using it.
pub const PACE: Pace = Pace { slice: Duration::from_millis(25), rest: |worked| worked * 2 };

/// When the loop checks: every `every`, after `idle_for` without use, waking every `tick`.
#[derive(Clone, Copy)]
pub struct Schedule {
    pub every: Duration,
    pub idle_for: Duration,
    pub tick: Duration,
    pub pace: Pace,
}

/// The schedule the app runs.
pub const DAILY: Schedule = Schedule { every: EVERY, idle_for: IDLE_FOR, tick: TICK, pace: PACE };

/// Damage found while Dibs was running, which the next launch repairs by moving the file aside.
///
/// Carried to the hub as its banner, like `recovery::DatabaseRecovery` — that one says a launch
/// moved a file aside, this one says the next will, so the user hears it from Dibs before they
/// find an empty history. Read with `database_damage`, and sent as `database:damaged` when it is
/// found with the panel open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DatabaseDamage {
    /// What found it and SQLite's own words: the check's complaints, or a query's error.
    pub reason: String,
}

/// What one check concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// `integrity_check` answered `ok`.
    Sound,
    /// It complained, or SQLite answered `SQLITE_CORRUPT` or `SQLITE_NOTADB`: the marker is set.
    Damaged(String),
    /// A writer needed the log to itself (`Store::scrub`), or the loop was stopped. Not a verdict;
    /// the check runs again at the next idle moment.
    Interrupted,
    /// The check could not run — no file (a history in memory), a folder gone, an I/O error, a
    /// lock that outlasted the timeout. Nothing is concluded from it, and nothing is marked.
    Unavailable(String),
}

/// What a store knows about damage found while it is open, and the signals its daily check needs.
/// One per [`Store`], shared with the thread that runs the check.
pub(crate) struct Watch {
    /// Where the marker goes, set once the store is open (`Store::open`). Until then — and for
    /// ever, for a store in memory — damage met is the open's to report and `recovery`'s to act
    /// on, and must never leave a marker beside the replacement a recovery is about to create.
    marker: OnceLock<PathBuf>,
    /// The history itself, set with `marker`: what [`Self::schema_is_not_dibs`] reads.
    db: OnceLock<PathBuf>,
    /// Whether this history's schema is the one Dibs writes at its version — unknown, being
    /// looked at, Dibs's, or not — asked once a session, by the first plain error a query meets.
    schema: AtomicU8,
    /// The damage found this session, once its marker is on disk.
    found: Mutex<Option<DatabaseDamage>>,
    /// Whether the loop has sent `found` to the hub.
    announced: AtomicBool,
    /// A marker that could not be written has been logged; the next finding tries again quietly.
    unwritten: AtomicBool,
    /// Bumped by a writer that needs the log to itself ([`Self::yield_now`]).
    yields: AtomicU64,
    /// The loop is to end.
    stopped: AtomicBool,
    /// A check's statement is running — the progress handler has been called.
    checking: AtomicBool,
    /// Wakes a resting check or a sleeping loop for a stand-aside or a stop.
    wake: (Mutex<()>, Condvar),
    /// The clock [`Self::last_used`] counts on.
    born: Instant,
    /// Milliseconds after `born` that the store's connection was last taken ([`Store::conn`]).
    last_used: AtomicU64,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            marker: OnceLock::new(),
            db: OnceLock::new(),
            schema: AtomicU8::new(SCHEMA_UNKNOWN),
            found: Mutex::new(None),
            announced: AtomicBool::new(false),
            unwritten: AtomicBool::new(false),
            yields: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            checking: AtomicBool::new(false),
            wake: (Mutex::new(()), Condvar::new()),
            born: Instant::now(),
            last_used: AtomicU64::new(0),
        }
    }
}

impl Watch {
    /// From now on, damage found is this database's, and its marker goes beside it.
    pub(super) fn arm(&self, db: &Path) {
        let _ = self.marker.set(marker_path(db));
        let _ = self.db.set(db.to_path_buf());
    }

    /// Whether this history's schema is not the one Dibs writes at its version
    /// (`recovery::schema_contradicts`) — looked at once a session, because nothing in Dibs
    /// changes a schema once the history is open. `false` while another thread is looking, and on
    /// the look's own errors, whose conversion comes back through [`notice`]: the state is taken
    /// before the look, so that re-entry answers at once instead of looking again.
    fn schema_is_not_dibs(&self) -> bool {
        match self.schema.compare_exchange(SCHEMA_UNKNOWN, SCHEMA_LOOKING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {
                let foreign = self.db.get().is_some_and(|db| super::recovery::schema_contradicts(db));
                self.schema.store(if foreign { SCHEMA_FOREIGN } else { SCHEMA_OWN }, Ordering::SeqCst);
                foreign
            }
            Err(state) => state == SCHEMA_FOREIGN,
        }
    }

    /// The store's connection was taken: the history is in use, and not idle.
    pub(super) fn touch(&self) {
        self.last_used.store(self.born.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// How long since anything took the store's connection.
    pub(crate) fn idle_for(&self) -> Duration {
        let now = self.born.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.last_used.load(Ordering::Relaxed)))
    }

    /// The damage found this session, if any has been.
    pub(super) fn damage(&self) -> Option<DatabaseDamage> {
        self.found_slot().clone()
    }

    /// Ask a check in flight to give up, because a writer needs the log to itself. Called by
    /// `Store::scrub` holding the store's mutex, which is what a check reads its starting point
    /// under: so a check either began after this, or will see it.
    pub(super) fn yield_now(&self) {
        self.yields.fetch_add(1, Ordering::SeqCst);
        self.notify();
    }

    /// Whether a reader's statement has begun (its progress handler has been called) — for the
    /// tests that act while a check is in flight.
    #[cfg(test)]
    pub(crate) fn is_checking(&self) -> bool {
        self.checking.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify();
    }

    /// Damage was found: write the marker, then hold the finding for the hub. The first finding
    /// is the one kept; the marker it wrote is all the next launch needs.
    fn found(&self, reason: String) {
        let mut found = self.found_slot();
        if found.is_some() {
            return;
        }
        let Some(marker) = self.marker.get() else {
            tracing::debug!(
                "damage met with no marker to write — an open under way, which reports it itself, \
                 or a history in memory: {reason}"
            );
            return;
        };
        let now = SystemTime::now();
        let body = format!("{}\n{reason}\n", clips::iso8601(now));
        match private_files::replace(marker, body.as_bytes(), Flush::No) {
            Ok(_) => {
                tracing::error!(
                    "the history is damaged ({reason}); it will be moved aside, and kept, the next \
                     time Dibs starts — {}",
                    marker.display()
                );
                *found = Some(DatabaseDamage { reason });
            }
            // Not held for the hub: its banner promises a repair the next launch would not make.
            Err(e) if !self.unwritten.swap(true, Ordering::SeqCst) => tracing::error!(
                "the history is damaged ({reason}), and the marker that would repair it at the next \
                 launch could not be written to {}: {e}",
                marker.display()
            ),
            Err(_) => {}
        }
    }

    /// The finding, the first time it is asked for — for the loop to send to the hub once.
    fn unannounced(&self) -> Option<DatabaseDamage> {
        let found = self.damage()?;
        (!self.announced.swap(true, Ordering::SeqCst)).then_some(found)
    }

    fn found_slot(&self) -> MutexGuard<'_, Option<DatabaseDamage>> {
        self.found.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn must_yield(&self, seen: u64) -> bool {
        self.stopped.load(Ordering::SeqCst) || self.yields.load(Ordering::SeqCst) != seen
    }

    /// Rest for `rest`, or less if asked to yield or stop meanwhile; `false` if so asked.
    fn rest(&self, rest: Duration, seen: u64) -> bool {
        let until = Instant::now() + rest;
        let mut held = self.wake_lock();
        loop {
            if self.must_yield(seen) {
                return false;
            }
            let now = Instant::now();
            if now >= until {
                return true;
            }
            held = self.wake.1.wait_timeout(held, until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Sleep for `tick`, or less if stopped; `false` if stopped. A stand-aside wakes it too, and
    /// it goes back to sleep: only a stop ends the loop.
    fn sleep(&self, tick: Duration) -> bool {
        let until = Instant::now() + tick;
        let mut held = self.wake_lock();
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= until {
                return true;
            }
            held = self.wake.1.wait_timeout(held, until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    fn notify(&self) {
        // Taken and released before the notify, so a waiter between its check and its wait
        // cannot sleep through this (`clips::DrainSignal::stop` does the same).
        drop(self.wake_lock());
        self.wake.1.notify_all();
    }

    fn wake_lock(&self) -> MutexGuard<'_, ()> {
        self.wake.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// `dibs.db` → `dibs.db-damaged`.
pub fn marker_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(MARKER_SUFFIX);
    PathBuf::from(name)
}

/// What the marker beside `db` says, if there is one — for the launch (`recovery`). A marker that
/// is there and cannot be read is still a marker: its being there is the verdict.
pub(super) fn read_marker(db: &Path) -> Option<String> {
    match std::fs::read_to_string(marker_path(db)) {
        // The first line is when; the rest is what was found.
        Ok(text) => Some(match text.split_once('\n') {
            Some((_, found)) if !found.trim().is_empty() => found.trim().to_owned(),
            _ => "damage found while Dibs was running".to_owned(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(format!("damage found while Dibs was running (its marker could not be read: {e})")),
    }
}

// ── A query that meets the damage ───────────────────────────────────────────────────────────────

thread_local! {
    /// The store whose connection this thread holds — set by [`Store::conn`] and put back when its
    /// guard drops — so an error converted while it is held is that store's.
    static HOLDING: RefCell<Option<Arc<Watch>>> = const { RefCell::new(None) };
}

/// Make `to` the store this thread holds, as far as [`notice`] is concerned; returns the one it
/// held before, for the guard to put back when it drops.
pub(super) fn hold(to: Option<Arc<Watch>>) -> Option<Arc<Watch>> {
    HOLDING.try_with(|held| held.replace(to)).ok().flatten()
}

/// Every `rusqlite::Error` a store function turns into a `StoreError` passes through here
/// (`StoreError::from`). One that says the file is damaged, met while this thread holds a store's
/// connection, is that store's finding — whichever query met it, the capture's, the panel's, the
/// drain's. Classified by result code, never by message, like the launch (`recovery::classify`).
///
/// So is a plain `SQLITE_ERROR` met on a schema that is not the one Dibs writes at its version —
/// damage to the schema's text that still parses, as the launch reads it (`recovery::second_look`):
/// a flipped byte in a trigger's body names a table that is not there, the file opens and checks
/// as sound, and every copy that fires the trigger fails. A plain error on Dibs's own schema is
/// Dibs's SQL, and marks nothing. The schema is looked at once a session, on the first plain
/// error.
///
/// A conversion after the guard has dropped is missed. Damage stays where it is, so the next query
/// to meet it — or tomorrow's check — has it. And damage met while a store is being opened marks
/// nothing: its watch is armed only once the open succeeds (`Store::open`), because every error an
/// open meets reaches `recovery`, which moves the file aside itself and must not leave a marker
/// beside the replacement it creates.
pub(super) fn notice(err: &rusqlite::Error) {
    let corrupt = super::recovery::is_corruption(err);
    if !corrupt && !super::recovery::is_plain(err) {
        return;
    }
    let Some(watch) = HOLDING.try_with(|held| held.borrow().clone()).ok().flatten() else {
        return;
    };
    if corrupt {
        watch.found(format!("a query: {err}"));
    } else if watch.schema_is_not_dibs() {
        watch.found(format!("a query: {err}{ON_A_SCHEMA_NOT_DIBS}"));
    }
}

/// How a finding [`notice`] made on the schema's verdict, not on SQLite's code, ends — in its marker
/// too. The launch reads it back (`recovery::open_or_recover`): that verdict is the one an earlier
/// build can have reached wrongly, on a schema a pre-release build wrote that it did not know
/// (`migrations::PRERELEASE_10`), and a build that knows the schema withdraws it rather than move a
/// sound history aside.
pub(super) const ON_A_SCHEMA_NOT_DIBS: &str = " — and the schema it met is not one Dibs wrote";

/// Whether `found`, a marker's finding ([`read_marker`]), is the schema's verdict. Only in these
/// words: 0.3.0 to 0.4.1 wrote it under the name before 0.5.1, and the first launch of 0.5.0, which
/// read those words too, consumed every such marker (`recovery::open_or_recover` withdraws, acts
/// on or removes each one it finds). So no history this build opens can still carry one but a
/// 0.4.1 history that never met 0.5.0, and that upgrade path is gone (the 0.5.1 design, decision 2).
pub(super) fn is_the_schema_verdict(found: &str) -> bool {
    found.trim_end().ends_with(ON_A_SCHEMA_NOT_DIBS)
}

const SCHEMA_UNKNOWN: u8 = 0;
const SCHEMA_LOOKING: u8 = 1;
const SCHEMA_OWN: u8 = 2;
const SCHEMA_FOREIGN: u8 = 3;

// ── The check ──────────────────────────────────────────────────────────────────────────────────

/// Check the history now, at [`PACE`]. What the daily loop runs; the tests call it directly.
pub fn check(store: &Store) -> Verdict {
    check_paced(store, PACE)
}

/// [`check`] at `pace`.
pub fn check_paced(store: &Store, pace: Pace) -> Verdict {
    let watch = store.watch.clone();
    let conn = match paced_reader(store, pace) {
        None => return Verdict::Unavailable("a history in memory has no file to check".into()),
        Some(Err(e)) => return verdict_of_failure(&watch, e),
        Some(Ok(conn)) => conn,
    };
    let lines = super::recovery::complaints(&conn, &format!("integrity_check({MAX_COMPLAINTS})"));
    // Closed before the verdict is acted on, so the snapshot it read is let go first.
    drop(conn);
    watch.checking.store(false, Ordering::SeqCst);

    match lines {
        Ok(lines) if lines.is_empty() => Verdict::Sound,
        Ok(lines) => {
            let reason = format!("the daily integrity check: {}", lines.join("; "));
            watch.found(reason.clone());
            Verdict::Damaged(reason)
        }
        Err(e) => verdict_of_failure(&watch, e),
    }
}

/// The history's file on a read-only connection of its own, whose statements work at `pace` and
/// give up as soon as a writer needs the log to itself ([`Watch::yield_now`]) — what the daily
/// check reads on, and the census check ([`check_census_paced`]). `None` for a history in memory,
/// which has no file to open.
fn paced_reader(store: &Store, pace: Pace) -> Option<rusqlite::Result<Connection>> {
    let path = store.path()?;
    let watch = store.watch.clone();
    // Where this read starts, taken under the store's mutex — which `Store::scrub` holds while it
    // asks a reader to stand aside and empties the log — so a scrub is either wholly before this
    // or is seen by the handler below. Taken directly, not by `Store::conn`: a check is not use of
    // the history, and must not keep it from being idle.
    let seen = {
        let _held = store.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        watch.yields.load(Ordering::SeqCst)
    };
    let conn = match open_read_only(path) {
        Ok(conn) => conn,
        Err(e) => return Some(Err(e)),
    };
    let handler = watch;
    let mut since = Instant::now();
    conn.progress_handler(
        PROGRESS_STEPS,
        Some(move || {
            handler.checking.store(true, Ordering::SeqCst);
            if handler.must_yield(seen) {
                return true;
            }
            let worked = since.elapsed();
            if worked >= pace.slice {
                if !handler.rest((pace.rest)(worked), seen) {
                    return true;
                }
                since = Instant::now();
            }
            false
        }),
    );
    Some(Ok(conn))
}

// ── The censuses ───────────────────────────────────────────────────────────────────────────────

/// What a look at the two censuses came to (`store::census`, which says why there is one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CensusCheck {
    /// Each census says what its tables count. Nothing was written.
    Agrees,
    /// These had drifted, and were rebuilt from their tables; each was logged.
    Rebuilt(Vec<census::Drift>),
    /// A writer needed the log to itself (`Store::scrub`), or the loop was stopped: the look runs
    /// again at the loop's next tick.
    Interrupted,
    /// It could not look — a history in memory, an I/O error, a lock that outlasted the timeout, a
    /// damaged page (marked as any query's is: [`notice`]'s rule). Nothing was concluded.
    Unavailable(String),
}

/// Look at the censuses now, at [`PACE`]. What the daily loop runs at launch; the tests call it.
pub fn check_census(store: &Store) -> CensusCheck {
    check_census_paced(store, PACE)
}

/// [`check_census`] at `pace`: both censuses and their counts read in one snapshot on a paced
/// reader of their own, and only a census that drifted written — rebuilt on the store's connection,
/// in one transaction, and logged with its numbers (never a clip's content: there is none in them).
pub fn check_census_paced(store: &Store, pace: Pace) -> CensusCheck {
    let watch = store.watch.clone();
    let conn = match paced_reader(store, pace) {
        None => return CensusCheck::Unavailable("a history in memory has no file to read beside".into()),
        Some(Err(e)) => return census_failure(&watch, e),
        Some(Ok(conn)) => conn,
    };
    let drift = census::drifted(&conn);
    drop(conn);
    watch.checking.store(false, Ordering::SeqCst);
    let drift = match drift {
        Ok(drift) if drift.is_empty() => return CensusCheck::Agrees,
        Ok(drift) => drift,
        Err(e) => return census_failure(&watch, e),
    };
    if let Err(e) = census::rebuild(&store.conn(), &drift) {
        return CensusCheck::Unavailable(format!("a census had drifted and could not be rebuilt: {e}"));
    }
    for d in &drift {
        tracing::warn!(
            "{} had drifted from what it counts ({}: it held {}, the tables count {:?}); rebuilt from the tables",
            d.census,
            d.columns,
            d.kept.as_ref().map_or_else(|| "no row".to_owned(), |kept| format!("{kept:?}")),
            d.counted,
        );
    }
    CensusCheck::Rebuilt(drift)
}

/// An error from the census reader, read as the daily check reads one: a stand-aside, or nothing
/// concluded (a damaged page is marked on the way, by [`verdict_of_failure`]).
fn census_failure(watch: &Watch, e: rusqlite::Error) -> CensusCheck {
    match verdict_of_failure(watch, e) {
        Verdict::Interrupted => CensusCheck::Interrupted,
        other => CensusCheck::Unavailable(format!("{other:?}")),
    }
}

/// The history's file, for reading only, waiting out a lock as the store's own connection does.
/// Also the launch's second look at a file that would not open (`recovery`), which must not write.
pub(super) fn open_read_only(path: &Path) -> rusqlite::Result<Connection> {
    // `SQLITE_OPEN_READ_ONLY` without `CREATE`: a file that is not there is an error, never a new
    // empty database beside a folder someone deleted.
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(Duration::from_millis(super::BUSY_TIMEOUT_MS))?;
    Ok(conn)
}

fn verdict_of_failure(watch: &Watch, e: rusqlite::Error) -> Verdict {
    match &e {
        rusqlite::Error::SqliteFailure(ffi, _) if ffi.code == ErrorCode::OperationInterrupted => Verdict::Interrupted,
        _ if super::recovery::is_corruption(&e) => {
            let reason = format!("the daily integrity check: {e}");
            watch.found(reason.clone());
            Verdict::Damaged(reason)
        }
        _ => Verdict::Unavailable(e.to_string()),
    }
}

// ── Once a day ─────────────────────────────────────────────────────────────────────────────────

/// Whether a check is due, `every` after the `last` one.
///
/// A clock that has gone back past `last` makes one due at once rather than one `every` after the
/// clock catches up: a clock set a year back would otherwise put the next check a year away.
pub(crate) fn due(last: Option<SystemTime>, now: SystemTime, every: Duration) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last).map_or(true, |since| since >= every),
    }
}

/// When the last check beside `store` came to a verdict, from [`CHECKED`].
fn last_checked(store: &Store) -> Option<SystemTime> {
    let text = std::fs::read_to_string(store.dir()?.join(CHECKED)).ok()?;
    let secs: u64 = text.lines().next()?.trim().parse().ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

fn record_checked(store: &Store, at: SystemTime, verdict: &Verdict) {
    let Some(dir) = store.dir() else { return };
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let said = match verdict {
        Verdict::Sound => "sound".to_owned(),
        Verdict::Damaged(reason) => format!("damaged: {reason}"),
        Verdict::Interrupted => "interrupted".to_owned(),
        Verdict::Unavailable(e) => format!("could not check: {e}"),
    };
    let body = format!("{secs}\n{} {said}\n", clips::iso8601(at));
    // Not fatal: the loop remembers the time in memory too, so a folder that refuses this write
    // costs one check per launch, not one a minute.
    if let Err(e) = private_files::replace(&dir.join(CHECKED), body.as_bytes(), Flush::No) {
        tracing::debug!("could not record the integrity check's time: {e}");
    }
}

/// The daily check's loop, until the store's [`Watch`] is stopped (never, in the app: the process
/// ends around it). `announce` is told, once, of damage found — by a check here, or by a query
/// anywhere ([`notice`]), which this loop's tick is what carries to the hub.
pub fn run_daily(store: &Store, schedule: Schedule, announce: &dyn Fn(&DatabaseDamage)) {
    let watch = store.watch.clone();
    let mut last = last_checked(store);
    // The censuses (`store::census`): looked at as the loop starts — at launch, without waiting for
    // the history to be idle, because eviction reads them on the first copy — and again after every
    // daily check that finds the file sound. A history in memory has none worth the look.
    let mut census_due = store.path().is_some();
    loop {
        if let Some(found) = watch.unannounced() {
            announce(&found);
        }
        if census_due && watch.damage().is_none() {
            match check_census_paced(store, schedule.pace) {
                CensusCheck::Interrupted => tracing::info!("the census check stood aside for a write; it runs again at the next tick"),
                outcome => {
                    census_due = false;
                    if let CensusCheck::Unavailable(e) = outcome {
                        tracing::warn!("the census check could not run: {e}");
                    }
                }
            }
        }
        let now = SystemTime::now();
        // Once damage is marked there is nothing left for a check to decide before the launch
        // that moves the file aside.
        if watch.damage().is_none() && due(last, now, schedule.every) && watch.idle_for() >= schedule.idle_for {
            let started = Instant::now();
            match check_paced(store, schedule.pace) {
                Verdict::Interrupted => {
                    tracing::info!("the integrity check stood aside for a write; it runs at the next idle moment");
                }
                verdict => {
                    last = Some(now);
                    record_checked(store, now, &verdict);
                    census_due |= verdict == Verdict::Sound;
                    match &verdict {
                        Verdict::Sound => tracing::info!("the history is sound (integrity check, {:?})", started.elapsed()),
                        Verdict::Unavailable(e) => tracing::warn!("the integrity check could not run: {e}"),
                        // Logged where the marker was written.
                        _ => {}
                    }
                }
            }
            continue;
        }
        if !watch.sleep(schedule.tick) {
            return;
        }
    }
}

/// Start the daily check on a thread of its own — background priority on macOS — with
/// `announce` sending damage to the hub.
pub fn spawn(
    store: Arc<Store>,
    announce: impl Fn(&DatabaseDamage) + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("dibs-integrity".into()).spawn(move || {
        into_the_background();
        run_daily(&store, DAILY, &announce);
    })
}

/// The calling thread, into macOS's background band: lower CPU priority, and disk I/O the system
/// throttles behind everyone else's — the check reads the whole file, and a user's other apps
/// should not wait on that. Elsewhere — the Linux builder, which runs the tests — nothing: the
/// pace alone keeps it quiet, and Dibs ships for macOS only.
fn into_the_background() {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `setpriority` takes no pointers; `PRIO_DARWIN_THREAD` with `who` 0 changes only
        // the calling thread (setpriority(2)).
        let rc = unsafe { libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG) };
        if rc != 0 {
            tracing::debug!(
                "the integrity check could not move to the background band: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::recovery;
    use std::fs;
    use std::sync::mpsc;
    use tempfile::TempDir;

    /// A history with `n` clips whose two copy times differ, so an index on one is not an index on
    /// the other — through `store.conn()`, so every trigger runs.
    fn history(db: &Path, n: usize) -> Store {
        let store = Store::open(db).unwrap();
        {
            let conn = store.conn();
            for i in 0..n {
                conn.execute(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
                     VALUES (?1, 'text', ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        format!("{i:05}"),
                        format!("hash-{i}"),
                        format!("clip number {i}, with words enough to fill a few pages"),
                        format!("2026-09-{:02}T10:00:00Z", 1 + i % 28),
                        format!("2026-10-{:02}T10:00:00Z", 28 - i % 28),
                    ],
                )
                .unwrap();
            }
        }
        store
    }

    /// An index out of step with its rows — the class of damage `quick_check` cannot see, and the
    /// two files `scripts/chaos.sh` found were. Made with SQL rather than with bytes, because the
    /// bytes a real one needs depend on where pages fall (`tests/chaos_store.rs` carries the two
    /// real ones): build `idx_clips_pinned_last_copied` temporarily over `first_copied_at`, then
    /// put its declared SQL back without rebuilding its b-tree. The final catalogue is exactly
    /// Dibs's, so the launch schema check has no reason to move it; only the daily index check can
    /// see that the stored keys contradict that catalogue.
    fn put_an_index_out_of_step(db: &Path) {
        {
            let conn = Connection::open(db).unwrap();
            let version: i64 = conn.pragma_query_value(None, "schema_version", |row| row.get(0)).unwrap();
            conn.execute_batch(
                "PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET sql = replace(sql, 'last_copied_at', 'first_copied_at')
                  WHERE name = 'idx_clips_pinned_last_copied';
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
            conn.pragma_update(None, "schema_version", version + 1).unwrap();
        }
        {
            let conn = Connection::open(db).unwrap();
            conn.execute_batch("REINDEX idx_clips_pinned_last_copied").unwrap();
            let version: i64 = conn.pragma_query_value(None, "schema_version", |row| row.get(0)).unwrap();
            conn.execute_batch(
                "PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET sql = replace(sql, 'first_copied_at', 'last_copied_at')
                  WHERE name = 'idx_clips_pinned_last_copied';
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
            conn.pragma_update(None, "schema_version", version + 1).unwrap();
        }
        let conn = Connection::open(db).unwrap();
        let changed: String = conn
            .query_row("SELECT sql FROM sqlite_schema WHERE name = 'idx_clips_pinned_last_copied'", [], |r| r.get(0))
            .unwrap();
        assert!(changed.contains("last_copied_at"), "the schema was not restored: {changed}");
    }

    /// The databases moved aside — not the sidecars and markers moved with them.
    fn quarantines(dir: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let name = p.to_string_lossy();
                name.contains(".corrupt-") && !["-wal", "-shm", "-journal", MARKER_SUFFIX].iter().any(|s| name.ends_with(s))
            })
            .collect();
        found.sort();
        found
    }

    /// The decision this module exists for, end to end: a history the launch check passes and the
    /// daily check does not is marked while it runs — nothing moved — and the next launch moves it
    /// aside, marker and all, and starts on one that the launch after leaves alone. Before, it ran
    /// on until a query met the damage.
    #[test]
    fn damage_the_launch_check_cannot_see_is_marked_by_the_daily_check_and_repaired_at_the_next_launch() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        drop(history(&db, 300));
        put_an_index_out_of_step(&db);

        // The premise: the launch is blind to it.
        let store = recovery::open_or_recover(&db).unwrap();
        assert!(store.recovery().is_none(), "the launch check caught it, so this tests nothing");

        let verdict = check(&store);
        assert!(
            matches!(&verdict, Verdict::Damaged(r) if r.contains("idx_clips_pinned_last_copied")),
            "{verdict:?}"
        );
        assert!(marker_path(&db).exists(), "no marker, so the next launch will not repair it");
        assert!(quarantines(dir.path()).is_empty(), "a running history was moved aside");
        assert!(store.damage().is_some_and(|d| d.reason.contains("missing from index")));
        drop(store);

        let repaired = recovery::open_or_recover(&db).unwrap();
        let recovery = repaired.recovery().expect("the marker must move the file aside").clone();
        assert!(recovery.reason.contains("idx_clips_pinned_last_copied"), "{}", recovery.reason);
        let moved = PathBuf::from(&recovery.quarantined_path);
        assert!(moved.exists());
        assert!(marker_path(&moved).exists(), "the marker belongs with the file it is about");
        assert!(!marker_path(&db).exists(), "a marker left behind would move the replacement aside");
        assert_eq!(check(&repaired), Verdict::Sound);
        drop(repaired);

        let after = recovery::open_or_recover(&db).unwrap();
        assert!(after.recovery().is_none(), "the launch after the repair moved something again");
        assert_eq!(quarantines(dir.path()).len(), 1);
    }

    /// The other half of the promise: a sound history is never marked — a false verdict here is a
    /// whole history moved aside at the next launch.
    #[test]
    fn a_sound_history_is_never_marked() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = history(&db, 300);

        assert_eq!(check(&store), Verdict::Sound);
        assert!(!marker_path(&db).exists());
        assert!(store.damage().is_none());
        drop(store);
        assert!(recovery::open_or_recover(&db).unwrap().recovery().is_none());
    }

    /// A page damaged under a running history, met by an ordinary query: the error that query gets
    /// is the finding, whichever query it is — here the item count every capture reads.
    #[test]
    fn a_query_that_meets_damage_while_running_marks_the_history() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = history(&db, 400);
        // Every page in the file and none in the log, so the bytes damaged below are the ones read.
        store.scrub().unwrap();
        let (page, page_size): (i64, i64) = store
            .conn()
            .query_row(
                "SELECT rootpage, (SELECT page_size FROM pragma_page_size) FROM sqlite_schema WHERE name = 'clip_census'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = fs::OpenOptions::new().write(true).open(&db).unwrap();
            f.seek(SeekFrom::Start(((page - 1) * page_size) as u64)).unwrap();
            f.write_all(&vec![0xA5; page_size as usize]).unwrap();
        }
        // So the page is read from the file rather than from memory.
        store.conn().release_memory().unwrap();

        let err = clips::count(&store).expect_err("the census page is garbage");
        assert!(recovery::classify(&err).is_corruption(), "{err}");
        assert!(marker_path(&db).exists(), "a query met damage and nothing marked it");
        assert!(store.damage().is_some_and(|d| d.reason.starts_with("a query:")));
        assert!(quarantines(dir.path()).is_empty(), "a running history was moved aside");
        drop(store);

        let repaired = recovery::open_or_recover(&db).unwrap();
        assert!(repaired.recovery().is_some(), "the next launch did not repair it");
    }

    /// The lock design, held: a check in flight — resting, its snapshot open — must not hold up the
    /// checkpoint an erase ends with. Without the stand-aside the erase's `scrub` waits out the
    /// busy timeout and fails, and the user is told their erased clips may still be on disk.
    #[test]
    fn scrub_is_never_held_up_by_a_check_in_flight() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let store = Arc::new(history(&db, 1_000));
        // Something in the log for the checkpoint to empty.
        store.conn().execute("UPDATE clips SET copy_count = copy_count + 1", []).unwrap();

        let (tx, rx) = mpsc::channel();
        let checking = {
            let store = store.clone();
            std::thread::spawn(move || {
                let resting = Pace { slice: Duration::ZERO, rest: |_| Duration::from_secs(60) };
                tx.send(check_paced(&store, resting)).unwrap();
            })
        };
        let waited = Instant::now();
        while !store.watch.checking.load(Ordering::SeqCst) {
            assert!(waited.elapsed() < Duration::from_secs(20), "the check never started");
            std::thread::sleep(Duration::from_millis(5));
        }

        let scrubbing = Instant::now();
        store.scrub().expect("the checkpoint waited for the check and gave up");
        assert!(scrubbing.elapsed() < Duration::from_secs(2), "{:?}", scrubbing.elapsed());
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Verdict::Interrupted);
        checking.join().unwrap();
        assert!(!marker_path(&db).exists(), "standing aside is not damage");
    }

    /// A check never takes the store's connection the way use does, so it cannot keep the history
    /// from being idle — and it holds the store's mutex only to read where it starts.
    #[test]
    fn a_check_is_not_use_of_the_history() {
        let dir = TempDir::new().unwrap();
        let store = history(&dir.path().join("dibs.db"), 50);
        std::thread::sleep(Duration::from_millis(30));
        let idle = store.watch.idle_for();
        assert_eq!(check(&store), Verdict::Sound);
        assert!(store.watch.idle_for() >= idle, "the check counted as use");
        let _ = store.conn();
        assert!(store.watch.idle_for() < Duration::from_millis(30), "use did not count");
    }

    /// The loop: it waits for idle, checks once, says so once, and does not check again inside its
    /// interval — and a history in use is never checked.
    #[test]
    fn the_loop_checks_only_when_idle_and_announces_damage_once() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        drop(history(&db, 300));
        put_an_index_out_of_step(&db);
        let store = Arc::new(recovery::open_or_recover(&db).unwrap());

        // Never idle long enough: never checked.
        let busy = Schedule { every: Duration::ZERO, idle_for: Duration::from_secs(3600), tick: Duration::from_millis(5), pace: PACE };
        let looping = {
            let store = store.clone();
            std::thread::spawn(move || run_daily(&store, busy, &|_| panic!("a history in use was checked")))
        };
        std::thread::sleep(Duration::from_millis(100));
        store.watch.stop();
        looping.join().unwrap();
        assert!(!dir.path().join(CHECKED).exists() && !marker_path(&db).exists());

        store.watch.stopped.store(false, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let idle = Schedule { every: EVERY, idle_for: Duration::ZERO, tick: Duration::from_millis(5), pace: PACE };
        let looping = {
            let store = store.clone();
            std::thread::spawn(move || run_daily(&store, idle, &|found| tx.send(found.clone()).unwrap()))
        };
        let found = rx.recv_timeout(Duration::from_secs(30)).expect("the damage was never announced");
        assert!(found.reason.contains("missing from index"), "{}", found.reason);
        std::thread::sleep(Duration::from_millis(100));
        store.watch.stop();
        looping.join().unwrap();
        assert!(rx.try_recv().is_err(), "announced twice");
        assert!(last_checked(&store).is_some(), "the time of the check was not kept");
    }

    #[test]
    fn a_check_is_due_a_day_after_the_last_and_at_once_when_the_clock_went_back() {
        let at = |s: u64| UNIX_EPOCH + Duration::from_secs(1_800_000_000 + s);
        assert!(due(None, at(0), EVERY), "never checked");
        assert!(!due(Some(at(0)), at(3600), EVERY));
        assert!(due(Some(at(0)), at(EVERY.as_secs()), EVERY));
        assert!(due(Some(at(EVERY.as_secs())), at(0), EVERY), "a clock set back would wait for it");
    }

    /// The marker is the launch's to read, and its being there is what counts.
    #[test]
    fn a_marker_says_what_was_found_and_counts_even_when_it_does_not() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        assert_eq!(read_marker(&db), None);
        fs::write(marker_path(&db), "2026-10-26T12:00:00Z\na query: database disk image is malformed\n").unwrap();
        assert_eq!(read_marker(&db).as_deref(), Some("a query: database disk image is malformed"));
        fs::write(marker_path(&db), "").unwrap();
        assert!(read_marker(&db).is_some());
    }
}
