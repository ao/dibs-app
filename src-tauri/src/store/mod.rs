//! The clipboard database: one SQLite connection, guarded by a mutex,
//! opened with the pragmas the rest of M1 assumes are already on.
//!
//! Rust owns all state (spec's global constraint) — this is where the
//! clipboard half of that state lives. Everything above this module talks to
//! SQLite only through `Store`, never by opening its own `Connection`, so the
//! pragmas below apply to every read and write in the app. The one other
//! connection is inside this module and writes nothing: the daily check's,
//! read-only, so that a long `integrity_check` never holds the store's mutex
//! (`integrity`).

pub mod census;
pub mod conversations;
pub mod cost;
pub mod clips;
pub mod integrity;
pub mod latch;
pub mod migrations;
pub mod normalize;
pub mod notes;
pub mod reclaim;
pub mod recovery;
pub mod search;
pub mod trash;
pub mod transfer;
/// Boards and snippets (0.4.0, stream BS): migration 10's second half.
pub mod boards;
pub mod snippets;

/// The history's file in the data folder: `dibs.db`, beside it SQLite's `-wal` and `-shm` and
/// everything named after it (the copies taken before a migration, a history moved aside as
/// damaged). Every path to it is built from this, so the launch, sync and the alerts cannot name
/// two files. 0.5.1's first launch gives 0.5.0's history this name in place, before anything opens
/// it (`bridge_0_5_0::before_open`).
pub const HISTORY_FILE: &str = "dibs.db";

use rusqlite::Connection;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use thiserror::Error;

type SecrecyListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Failure modes callers actually need to branch on. Everything else from
/// `rusqlite` is wrapped as-is (`#[from]`) rather than re-described, because
/// re-describing a SQLite error loses the detail needed to debug it.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Converted by hand rather than `#[from]`, below.
    #[error(transparent)]
    Sqlite(rusqlite::Error),
    /// The row became hidden before a destructive delete whose caller had shown no warning.
    #[error("hidden clip deletion requires explicit confirmation")]
    HiddenDeleteConfirmationRequired,
    /// Distinguished from a bare `Sqlite` error so a failed migration can
    /// report which version it was trying to reach — critical for a bug
    /// report, since the same underlying SQLite error means something
    /// different at version 1 than at version 4.
    #[error("migration failed at version {version}: {source}")]
    Migration { version: u32, source: rusqlite::Error },
    /// A blob on disk could not be read or written.
    ///
    /// Large flavours live in files rather than in SQLite
    /// (`INLINE_BLOB_MAX_BYTES`), so the filesystem is part of this module's
    /// storage, not an implementation detail of one caller. Kept distinct from
    /// `Sqlite` because "the database is fine, the blob is gone" is a different
    /// problem with a different fix, and because a reader must be able to tell
    /// "this clip has no text" from "I could not read this clip's text" — folding
    /// the second into `Ok(None)` turns a disk fault into a silently empty
    /// answer.
    #[error("blob io failed: {0}")]
    Io(#[from] std::io::Error),
    /// `PRAGMA quick_check` said the file's pages contradict themselves.
    ///
    /// Its own variant rather than a `Sqlite` error because it is a verdict we
    /// reached, not one SQLite handed us: a damaged page only reports itself when a
    /// query happens to touch it, so a database that *opens* is not yet a database
    /// that can be trusted (`recovery::verify_integrity`). `report` carries
    /// SQLite's own lines — "Tree 2 page 21: btreeInitPage() returns error code 11"
    /// — because that is what a hand recovery starts from.
    #[error("integrity check failed for {path}: {report}")]
    IntegrityCheckFailed { path: PathBuf, report: String },
    /// The database could not be opened and the cause was **not** corruption, so
    /// the file has been left exactly where it is.
    ///
    /// Distinguished from a bare `Sqlite` error because the whole point of
    /// [`recovery::classify`] is that `SQLITE_BUSY`, a read-only volume, a full
    /// disk and a missing directory have different remedies — and because none of
    /// them may ever reach the quarantine path. Carries the classification so a
    /// caller does not have to re-derive it from the message.
    #[error("{path} is unavailable ({cause}): {source} — {}", .cause.remedy())]
    Unavailable {
        path: PathBuf,
        cause: recovery::FailureCause,
        #[source]
        source: Box<StoreError>,
    },
    /// Corruption was found but the damaged file could not be moved aside.
    ///
    /// Fatal on purpose, and the one place this module refuses to "keep going": a
    /// fresh database created next to a file we failed to move — or next to its
    /// orphaned `-wal` — is how a rename failure becomes data loss.
    #[error("could not move the damaged database at {path} aside: {source}")]
    QuarantineFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The database's `PRAGMA user_version` is past the last migration this build has — a
    /// newer version of Dibs has opened it.
    ///
    /// Refused, never opened: the runner used to skip every migration at or below the
    /// file's version and carry on, so an older build wrote rows into a schema it did not
    /// know, and the newer one, which believes its own migrations ran, then read a file that
    /// no longer matched them. The ways an older build meets a newer file are all ordinary:
    /// the update waiter bringing the previous version back when an update does not start,
    /// `install.sh` with an older `DIBS_VERSION`, a Homebrew tap that lags the release, and
    /// every worktree or development build, which share the installed one's data folder
    /// (`data_dir`). Dormant until a release ships migration 10, and silent from then on — so
    /// it is refused now.
    ///
    /// `backup` is the copy of the history from before that upgrade that this build can open
    /// (`migrations::usable_backup`), when there is one: the way back the alert names.
    #[error(
        "the database is at schema version {found} and this build of Dibs knows only up to \
         {supported}: a newer version of Dibs has opened it, and it has been left untouched"
    )]
    NewerSchema { found: u32, supported: u32, backup: Option<PathBuf> },
    /// A requested clip erase removed its primary rows, but a durable derived copy could not be
    /// removed. This is deliberately an error after partial progress: claiming complete success
    /// would leave pasteable private output behind with no way for the user to know.
    #[error("erase incomplete: command output derived from erased clips remains in commands.db: {0}")]
    DerivedEraseIncomplete(String),
    /// An eviction pass failed after it had already removed clips (`clips::evict`).
    ///
    /// Each budget's phase commits on its own, so a later phase's failure came after earlier
    /// deletions were final — and returning only the error threw their ids away: no
    /// `clip:removed`, rows still on screen whose files were gone, and no trim notice.
    /// `done` is what the pass did, for the caller to announce.
    #[error("eviction stopped after removing {} clips: {source}", .done.removed_ids.len())]
    EvictionInterrupted {
        done: Box<clips::EvictionReport>,
        #[source]
        source: Box<StoreError>,
    },
}

/// By hand rather than `#[from]`, for one line: every SQLite error a store function returns with
/// `?` passes through here, which makes this the one place a `SQLITE_CORRUPT` met while Dibs
/// runs is noticed whichever query met it (`integrity::notice`) — and the next launch repairs it.
impl From<rusqlite::Error> for StoreError {
    fn from(source: rusqlite::Error) -> Self {
        integrity::notice(&source);
        Self::Sqlite(source)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// How long a statement waits for another process's lock before giving up.
///
/// Five seconds is long enough to outlast any lock a well-behaved writer holds and
/// short enough that a genuinely stuck database still reports itself at launch
/// instead of hanging. It also makes the `SQLITE_BUSY` that *does* reach
/// [`recovery::classify`] meaningful: it means a lock held for five seconds, not a
/// race lost by a microsecond.
const BUSY_TIMEOUT_MS: u64 = 5_000;

/// A single SQLite connection behind a mutex, not a pool.
///
/// SQLite serializes writers regardless, and the capture pipeline (200ms
/// poller) and the UI's query paths are both low-volume enough that a mutex
/// never becomes the bottleneck — WAL mode is what actually buys concurrency
/// here, by letting readers proceed without waiting on an in-progress write.
pub struct Store {
    conn: Mutex<Connection>,
    /// Set only when [`recovery::open_or_recover`] had to move a damaged file
    /// aside to produce this store, so the surface can say so.
    ///
    /// Carried on the `Store` rather than returned beside it because the news and
    /// the thing it is news about have the same lifetime, and because it means
    /// `lib.rs` needs no extra wiring to keep it: one call site, and the IPC
    /// command reads it back off the state everything already holds.
    recovery: Option<recovery::DatabaseRecovery>,
    /// Held for the whole of one eviction pass, so the capture's pass and the
    /// drain's (`clips::run_drain`) never compute over the same rows at once.
    eviction: Mutex<()>,
    /// The byte budget's running notice, for the banner that says what it removed —
    /// kept here so a trim made while no window was open is still there to read.
    trims: clips::TrimLedger,
    /// How the background eviction (`clips::run_drain`) is woken and stopped.
    drain: clips::DrainSignal,
    /// Held for the whole of one change to the delete window — a delete or a Clear, a ⌘Z, the
    /// purge, an erase (`store::trash`). Those run in chunks that release the connection
    /// between them, so the panel's reads and the captures go on during a Clear of a long
    /// history; this is what keeps two of them from interleaving, so a ⌘Z pressed mid-Clear
    /// waits for the Clear and then puts back all of it.
    window: Mutex<()>,
    /// Held by a capture from its first blob file written until the row that names them has
    /// committed, and by an erase of everything while it removes the files no row names
    /// (`clips::forget_unnamed_blobs`). Between those two moments a capture's files are named by
    /// nothing, so an erase that looked then took the files of a copy whose row landed a moment
    /// later: a clip on the list that could not paste.
    blobs: Mutex<()>,
    /// The directory the database lives in — `None` for an in-memory store — for the files a
    /// store keeps beside it: `store::trash`'s marker that an erase on quit is under way.
    dir: Option<PathBuf>,
    /// The database file itself, `None` in memory — whose name the copies taken before a
    /// migration are named after (`migrations::back_up_before_migrating`).
    path: Option<PathBuf>,
    /// How many clips the launch erased to finish a quit's erase that was cut short, until the
    /// panel has said so once (`store::trash::finish_pending_forget`).
    finished_forget: Mutex<Option<u64>>,
    /// How many clips the launch cleared to finish a Clear that was cut short, until the panel
    /// has said so once (`store::trash::finish_pending_clear`).
    finished_clear: Mutex<Option<u64>>,
    /// Damage found while this store is open, and what its daily check runs by (`integrity`):
    /// when the connection was last taken, and the stand-aside `scrub` asks of a check in flight.
    watch: Arc<integrity::Watch>,
    /// One process-local observer for a clip becoming hidden or newly uncertain. It runs only
    /// after the store connection is released, so provider sends can take that same lock safely.
    secrecy_listener: Mutex<Option<SecrecyListener>>,
}

/// [`Store::conn`]'s guard: the connection, locked — and, while it is held, the store a
/// `SQLITE_CORRUPT` this thread meets is reported against (`integrity::notice`).
pub struct Conn<'a> {
    guard: MutexGuard<'a, Connection>,
    /// The store this thread held before, put back when this guard drops.
    previous: Option<Arc<integrity::Watch>>,
}

impl Deref for Conn<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.guard
    }
}

impl DerefMut for Conn<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.guard
    }
}

impl Drop for Conn<'_> {
    fn drop(&mut self) {
        crate::self_write::debug_store_released();
        integrity::hold(self.previous.take());
    }
}

impl Store {
    /// Opens (creating if absent) the on-disk database at `path`, **verifies it**,
    /// and brings it fully up to date. This is the only entry point M1's capture
    /// pipeline and every query path use for the real, persisted database.
    ///
    /// Returns an error on a database that is damaged or unavailable; callers on
    /// the startup path want [`recovery::open_or_recover`], which turns the
    /// damaged case into a working store plus something to tell the user.
    pub fn open(path: &Path) -> Result<Self> {
        // Created 0600 here rather than by SQLite, which would make it 0644 — and the
        // `-wal` and `-shm` SQLite creates later take this file's mode, so this one call
        // is what makes all three owner-only (`private_files` says why that is the
        // mechanism). A failure is deliberately dropped: whatever stopped the create —
        // a missing or read-only directory — stops SQLite's open too, and SQLite's
        // result code is the one `recovery::classify` knows how to read.
        let _ = crate::private_files::create_file(path);
        // Before anything writes: `journal_mode=WAL` below is what turns a copy put back by hand
        // into a history like any other, and the blob files the history it replaced names must be
        // kept out of the orphan sweep from this launch on (`clips::RESTORED_MARKER`).
        let put_back = migrations::is_a_copy_put_back(path);
        let conn = Connection::open(path)?;
        // The order here is the whole point: the timeout (which writes nothing),
        // then the read-only integrity check, and only then the pragmas that
        // *change* the file. A file we are about to declare damaged must not have
        // been written to first — `journal_mode=WAL` rewrites the header and
        // creates a `-wal`, and doing that to a suspect file before reading it is
        // how a recovery attempt gets harder rather than easier.
        Self::set_busy_timeout(&conn)?;
        recovery::verify_integrity(&conn, path)?;
        // Before the first pragma that writes, for the same reason as the check above: a file
        // a newer version of Dibs owns must reach the user's alert exactly as it was
        // (`StoreError::NewerSchema`). `run_migrations` refuses it too; this is the earlier,
        // read-only half.
        migrations::refuse_newer(&conn, migrations::LATEST_VERSION).map_err(|e| match e {
            StoreError::NewerSchema { found, supported, .. } => StoreError::NewerSchema {
                found,
                supported,
                backup: migrations::usable_backup(path, supported),
            },
            other => other,
        })?;
        Self::apply_pragmas(&conn)?;
        // A copy before any migration runs, so an older build this one falls back to can be
        // given its history back (`migrations::back_up_before_migrating`).
        migrations::back_up_before_migrating(&conn, path)?;
        let mut store = Self::finish(conn)?;
        store.dir = path.parent().map(Path::to_path_buf);
        store.path = Some(path.to_path_buf());
        if let (true, Some(dir)) = (put_back, store.dir.as_deref()) {
            clips::mark_restored(dir);
        }
        // Open: from here on, damage a query meets is this history's, marked for the next launch.
        store.watch.arm(path);
        Ok(store)
    }

    /// An ephemeral, in-process database for tests. Shares `apply_pragmas` and
    /// `finish` with `open` so a test is exercising the exact same pragmas and
    /// migrations as production, not a hand-trimmed lookalike. It skips only
    /// `verify_integrity`, which asks a question about a file that does not exist.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::apply_pragmas(&conn)?;
        Self::finish(conn)
    }

    /// How the app survived an unopenable database, if it had to. `None` on every
    /// ordinary launch.
    pub fn recovery(&self) -> Option<&recovery::DatabaseRecovery> {
        self.recovery.as_ref()
    }

    /// Damage found while this store has been open — by the daily check or by a query — which the
    /// next launch repairs (`integrity`). `None` in every ordinary session.
    pub fn damage(&self) -> Option<integrity::DatabaseDamage> {
        self.watch.damage()
    }

    /// Whether this store's rows are the record of the blob files beside it, so that a file
    /// none of them names is an orphan (`clips::sweep_blobs`).
    ///
    /// `false` for a store in memory — a test's, or one standing in for a history that could
    /// not be opened — and for one that replaced a database [`recovery`] moved aside: its rows
    /// are empty, and the quarantined history is what names the files. A sweep that trusted
    /// either deleted every image and long text the user had. Derived from what the store
    /// already knows (where it lives, and whether it is a replacement) rather than set by the
    /// open path, so every way of opening one answers it without having to remember to.
    pub fn sweepable(&self) -> bool {
        self.dir.is_some() && self.recovery.is_none()
    }

    /// What the byte budget has removed since the user last dismissed the notice.
    pub fn trims(&self) -> &clips::TrimLedger {
        &self.trims
    }

    /// One eviction pass at a time; see the field.
    pub(crate) fn eviction_lock(&self) -> MutexGuard<'_, ()> {
        self.eviction.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The eviction lock if no pass holds it — the capture's, which gives way.
    pub(crate) fn try_eviction_lock(&self) -> Option<MutexGuard<'_, ()>> {
        match self.eviction.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Where the database lives, for the files kept beside it; `None` in memory.
    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// The database file; `None` in memory.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// See the field: written by the launch that finished an erase, taken by the panel.
    pub(crate) fn finished_forget(&self) -> MutexGuard<'_, Option<u64>> {
        self.finished_forget.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// See the field: written by the launch that finished a Clear, taken by the panel.
    pub(crate) fn finished_clear(&self) -> MutexGuard<'_, Option<u64>> {
        self.finished_clear.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// One change to the delete window at a time; see the field.
    pub(crate) fn window_lock(&self) -> MutexGuard<'_, ()> {
        self.window.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A capture's blob files and the row that names them, as one step; see the field.
    pub(crate) fn blob_lock(&self) -> MutexGuard<'_, ()> {
        self.blobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn drain_signal(&self) -> &clips::DrainSignal {
        &self.drain
    }

    /// Stop the background eviction (`clips::run_drain`): it finishes the pass it is
    /// in — at most `clips::EVICT_MAX_PER_PASS` deletes, one transaction — returns, and
    /// starts no other. Idempotent; a capture after it still runs its own pass.
    ///
    /// **Both ways this process stops owning the history call it:** the handover's
    /// stop-capture path, when another copy of Dibs takes the database over
    /// (`instance::finish_handover`), and `RunEvent::Exit` (`lib.rs::on_exit`). Otherwise
    /// the drain could begin a pass of deletes after capture has stopped — in a process
    /// that has handed the file to another, or is on its way out.
    /// `tests/architecture.rs::both_ways_this_process_stops_owning_the_history_stop_the_drain`
    /// holds both calls.
    pub fn stop_drain(&self) {
        self.drain.stop();
    }

    /// Tell the background eviction there may be work it was not woken for: a budget
    /// changed in Settings. A capture wakes it on its own (`clips::evict`).
    pub fn wake_drain(&self) {
        self.drain.wake();
    }

    /// Wait for another process's lock instead of failing on it.
    ///
    /// Its own step because it is the one pragma that must be in place before
    /// anything else touches the file — including the integrity check — and because
    /// it writes nothing, so it is safe on a database we have not yet trusted.
    ///
    /// Without it, another process holding the database for a few milliseconds — a
    /// `sqlite3` session, a backup tool, a second copy of Dibs during an upgrade —
    /// turns into an immediate `SQLITE_BUSY`, which on the startup path means an app
    /// that does not launch. Tinycast ships no `busy_timeout` on either of its
    /// connections and its own import path sets 5000ms while naming the risk
    /// (`docs/research/2026-09-17-tinycast-codebase.md` §16.2 #5).
    fn set_busy_timeout(conn: &Connection) -> Result<()> {
        conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))?;
        Ok(())
    }

    fn apply_pragmas(conn: &Connection) -> Result<()> {
        Self::set_busy_timeout(conn)?;
        // WAL: the 200ms capture poller writes while the UI's search and list
        // queries read, and WAL is what lets those readers proceed without
        // blocking on the writer (spec §7.1).
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // Off by default in SQLite for historical reasons. Required for the
        // clip_flavors `ON DELETE CASCADE` to actually fire — without this,
        // deleting a clip silently orphans its flavor rows instead of
        // cleaning them up.
        conn.pragma_update(None, "foreign_keys", true)?;
        // NORMAL under WAL syncs the WAL only at a checkpoint, never at a commit. What
        // that buys and costs, exactly (sqlite.org/pragma.html#pragma_synchronous):
        // every committed transaction survives Dibs crashing or being killed, because
        // a commit has reached the OS; a kernel panic or power loss can roll back every
        // transaction since the last checkpoint — the newest clips, not merely the
        // newest one — while the file stays consistent. An acceptable trade for a
        // clipboard history: making each capture power-loss durable on macOS would take
        // FULL *and* `fullfsync`, an `F_FULLFSYNC` (~3 ms measured here) per copy.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // "Stays consistent" leans on the checkpoint's syncs actually reaching the
        // disk, and on macOS SQLite issues a plain `fsync` for them unless this is on —
        // which hands the pages to the drive without making the drive write them, in
        // order or at all (sqlite.org/howtocorrupt.html §3.1). Apple's own SQLite ships
        // with it on (`/usr/bin/sqlite3` reports `checkpoint_fullfsync` = 1); the one
        // rusqlite bundles does not. It costs up to three `F_FULLFSYNC`s per checkpoint
        // — the WAL before its pages are copied back, the database after, and the WAL
        // header when the next write restarts the log (sqlite3.c 3.50.2 :68137, :68191,
        // :69976) — and a checkpoint runs once per ~1000 pages of WAL, the default
        // `wal_autocheckpoint`, which nothing here changes. Not per write, but not on a
        // thread of its own either: the commit that crosses the threshold runs it, on
        // whichever thread made that commit, and every write shares this one connection —
        // the capture poller, and just as readily a synchronous IPC command such as
        // `toggle_pin`, which Tauri runs on the main thread. That commit
        // pays ~8 ms (three ~2.7 ms flushes) once per ~1000 pages.
        conn.pragma_update(None, "checkpoint_fullfsync", true)?;
        // DIBS-M55: an erased clip's bytes are overwritten, not just unlinked from the
        // b-tree. Without it the text of a clip the user erased stayed in `dibs.db`,
        // readable with `strings`, after "Erase everything now" said it was gone.
        // **ON, not FAST**: FAST zeroes deleted cells only where that costs no extra
        // I/O and leaves freelist pages as they were, and erasing a history frees whole
        // pages — which is precisely the case FAST leaves readable.
        conn.pragma_update(None, "secure_delete", true)?;
        Ok(())
    }

    fn finish(conn: Connection) -> Result<Self> {
        let store = Self {
            conn: Mutex::new(conn),
            recovery: None,
            eviction: Mutex::new(()),
            trims: clips::TrimLedger::default(),
            drain: clips::DrainSignal::default(),
            window: Mutex::new(()),
            blobs: Mutex::new(()),
            dir: None,
            path: None,
            finished_forget: Mutex::new(None),
            finished_clear: Mutex::new(None),
            watch: Arc::new(integrity::Watch::default()),
            secrecy_listener: Mutex::new(None),
        };
        // The search index's half of `secure_delete` (DIBS-M55) — FTS5's own
        // `secure-delete`, which removes a deleted row's terms when the row goes rather
        // than leaving them in the old segment behind a tombstone — is a persistent option
        // of the index, and migration 8 sets it. s-undo set it here on every open too;
        // once 8 existed that was a second home for one fact, and a write on every launch.
        migrations::run_migrations(&store.conn())?;
        Ok(store)
    }

    /// Fold the write-ahead log into the database and empty it — the last step of every
    /// erasure that tells the user the bytes are gone (`store::trash`).
    ///
    /// `secure_delete` overwrites what an erase freed, but under WAL the frames that still
    /// hold the old pages stay in `dibs.db-wal` until a checkpoint, and an ordinary
    /// checkpoint copies them back without shrinking the file. `TRUNCATE` copies the
    /// overwritten pages in and leaves the log at zero bytes. A checkpoint that could not
    /// finish is SQLite's `SQLITE_BUSY` and is returned as such, because the sentence the
    /// user was about to read would otherwise be false.
    ///
    /// A daily check reading on its own connection would hold the log open, and the checkpoint
    /// waits for readers only as long as the busy timeout — so a check in flight is asked to
    /// stand aside first, under this lock, which is the one it reads its starting point under
    /// (`integrity::check`).
    pub fn scrub(&self) -> Result<()> {
        let conn = self.conn();
        self.watch.yield_now();
        let (busy, _log, _done): (i64, i64, i64) = conn.query_row(
            "PRAGMA wal_checkpoint(TRUNCATE)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if busy != 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                Some("the write-ahead log could not be emptied after an erase".into()),
            )));
        }
        Ok(())
    }

    /// Install the one observer for secrecy transitions. The app's `AiService` uses it to cancel
    /// requests whose send gate registered this clip; replacing it is useful only in isolated tests.
    pub fn set_secrecy_listener(&self, listener: SecrecyListener) {
        *self.secrecy_listener.lock().expect("secrecy listener mutex poisoned") = Some(listener);
    }

    /// Announce a committed secrecy transition without holding the database connection.
    pub(crate) fn secrecy_changed(&self, id: &str) {
        let listener = self
            .secrecy_listener
            .lock()
            .expect("secrecy listener mutex poisoned")
            .clone();
        if let Some(listener) = listener {
            listener(id);
        }
    }

    /// The single connection, locked for the duration of the guard.
    ///
    /// Panics on a poisoned mutex rather than propagating the poison,
    /// because a panicked holder means some prior query left the connection
    /// in a state nobody has audited — surfacing that immediately beats
    /// quietly limping on with a maybe-corrupt handle.
    ///
    /// Taking it is also what "the history is in use" means to the daily check, which waits for
    /// it to have been left alone a while (`integrity::IDLE_FOR`); and, while it is held, a
    /// `SQLITE_CORRUPT` any statement on it returns is this store's (`integrity::notice`).
    pub fn conn(&self) -> Conn<'_> {
        crate::self_write::debug_before_store_conn();
        let guard = self.conn.lock().expect("store mutex poisoned");
        crate::self_write::debug_store_acquired();
        self.watch.touch();
        let previous = integrity::hold(Some(self.watch.clone()));
        Conn { guard, previous }
    }

    /// Whether a panic while the connection was held has poisoned it, so that [`Self::conn`] now
    /// panics too: asked by a loop that goes on past one panicking item (`import::run::import`),
    /// which would otherwise panic again at every item after it.
    pub fn is_poisoned(&self) -> bool {
        self.conn.is_poisoned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pragmas are the contract the rest of the module assumes, and one of them
    /// is new: without `busy_timeout`, a lock held by another process for a
    /// millisecond becomes an immediate `SQLITE_BUSY` — which on the startup path is
    /// an app that does not launch (§16.2 #5).
    #[test]
    fn every_connection_waits_for_a_lock_instead_of_failing_immediately() {
        let store = Store::open_in_memory().unwrap();
        let timeout: i64 =
            store.conn().query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(timeout, BUSY_TIMEOUT_MS as i64);
    }

    /// An ordinary store has no bad news to carry. Asserted because the banner is
    /// conditional on exactly this: a `Some` here would put a "your history was
    /// damaged" message in front of every user on every launch.
    #[test]
    fn a_store_that_opened_cleanly_reports_no_recovery() {
        assert!(Store::open_in_memory().unwrap().recovery().is_none());
    }

    /// The database and both files SQLite keeps beside it are owner-only, with no
    /// chmod anywhere on the path: `Store::open` creates `dibs.db` 0600, and
    /// SQLite gives `-wal` and `-shm` the database's own mode when it creates them
    /// (`findCreateFileMode` and `unixOpenSharedMemory` in the bundled sqlite3.c).
    /// Measured on the user's disk before this: all three 0644, the `-wal` at 4 MB
    /// the largest of them.
    #[cfg(unix)]
    #[test]
    fn a_new_database_and_the_files_sqlite_creates_beside_it_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let dir = tempfile::tempdir().unwrap();
        crate::private_files::assert_the_default_would_be_loose(dir.path());

        let db = dir.path().join("dibs.db");
        let store = Store::open(&db).unwrap();
        store.conn().execute_batch("CREATE TABLE probe(x); INSERT INTO probe VALUES (1);").unwrap();

        for path in [db.clone(), dir.path().join("dibs.db-wal"), dir.path().join("dibs.db-shm")] {
            assert!(path.exists(), "{} was never created, so this proves nothing", path.display());
            assert_eq!(mode(&path), 0o600, "{}", path.display());
        }
    }

    /// `synchronous = NORMAL` under WAL syncs only at a checkpoint, and SQLite on
    /// macOS issues a plain `fsync` there unless told otherwise — which hands the
    /// pages to the drive without making the drive write them. Apple's own SQLite
    /// ships with this pragma on (`sqlite3 :memory: 'pragma checkpoint_fullfsync'`
    /// prints 1 from `/usr/bin/sqlite3`); the bundled one rusqlite compiles does not.
    #[test]
    fn a_checkpoint_flushes_to_stable_storage_as_apples_own_sqlite_does() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let on: i64 = store
            .conn()
            .query_row("PRAGMA checkpoint_fullfsync", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on, 1);
    }

    #[test]
    fn the_page_cache_has_a_ceiling_so_memory_does_not_follow_the_history() {
        // `examples/depth_probe.rs` measured peak RSS 10-11 MiB above baseline at
        // 100,000 clips and at 1,000,000 — memory that does not grow with the
        // history, which is what lets the history default to unlimited. It is flat
        // structurally, not luckily: `apply_pragmas` sets neither `cache_size` nor
        // `mmap_size`, so SQLite's default page cache bounds the resident pages
        // whatever the file holds, and nothing is memory-mapped. A pragma raising
        // either would make memory follow the history, and no timing test would see
        // it. So the ceiling is pinned, on the on-disk store the app opens.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let conn = store.conn();
        let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
        let page: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();

        // Negative is KiB, positive is pages — SQLite's own convention.
        let cache_bytes = if cache < 0 { -cache * 1024 } else { cache * page };
        assert!(
            cache_bytes <= 2_048_000,
            "the page cache may hold {cache_bytes} bytes, past SQLite's 2,000 KiB default"
        );
        assert_eq!(mmap, 0, "the database is memory-mapped, so resident pages follow the file");
    }
}
