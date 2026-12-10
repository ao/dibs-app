//! Surviving a database Dibs cannot open — without ever deleting one.
//!
//! ## The two ways to get this wrong
//!
//! `lib.rs` used to call `Store::open(...)?` inside Tauri's `setup`, which made an
//! unopenable database **an app that does not launch**, with no message anyone can
//! act on. That is Maccy's `fatalError` bug, and refusing to start is one of the
//! complaints Dibs exists to answer (spec §15). A clipboard manager that will not
//! launch is worse than one that has lost its history.
//!
//! The opposite mistake is worse, and the nearest competitor makes it: Tinycast's
//! `ClipboardStore.open()` `DELETE`s the database, its `-wal` and its `-shm` on
//! **any** open failure, unable to tell corruption from `SQLITE_BUSY`, a full disk,
//! or a failed statement preparation — so a future column rename silently wipes
//! every user's history (`docs/research/2026-09-17-tinycast-codebase.md` §16.2 #3).
//!
//! Neither. This module:
//!
//! 1. **classifies** the failure from SQLite's own result code
//!    ([`classify`]) — never from the message text, which is not API;
//! 2. **quarantines** (renames, never unlinks) only for the codes that mean the
//!    bytes themselves are damaged, taking `-wal`, `-shm` and `-journal` with it —
//!    and for the marker a running copy of Dibs leaves when its daily check, or a query,
//!    found such damage after the launch had passed the file (`integrity`);
//! 3. **reopens empty** so the app starts;
//! 4. hands the quarantined path to the UI on [`Store::recovery`], because the
//!    person who lost their history has to be told where it went.
//!
//! Everything else — busy, read-only, full, missing directory — is an error with a
//! remedy attached and **not one byte moved**, and `startup::refuse` puts that remedy in an
//! alert rather than leaving it to the log. Spec §10 asks for exactly this row:
//! *"DB corruption → back up, rebuild, preserve blobs on disk."*
//!
//! ## Why a false positive cannot cost the user their history
//!
//! Three independent reasons, in order of how much work they do:
//!
//! - **Nothing is ever deleted.** A quarantine is a `rename` within the same
//!   directory, so it is atomic, cannot half-copy, and the bytes are all still
//!   there. The worst a wrong verdict costs is a manual rename back.
//! - **Only two result codes and one verdict quarantine.** `SQLITE_CORRUPT`,
//!   `SQLITE_NOTADB` and a failed `PRAGMA quick_check` — at launch, or, through the
//!   marker, found while the previous session ran: a failed `integrity_check`, or one
//!   of those two codes answered to a query (`integrity`). Every other code — and
//!   every error that is not a `SqliteFailure` at all — falls through to
//!   [`FailureCause::Other`], which never moves anything. The disaster Tinycast's
//!   audit predicts is a renamed column, which is `SQLITE_ERROR` ("no such column")
//!   and therefore cannot reach the quarantine path, at launch or as a marker;
//!   `a_migration_that_fails_on_a_healthy_file_never_quarantines` pins it. One plain
//!   error at launch does move a file: one from a file whose schema is not the one
//!   Dibs writes at the version its header claims, compared byte for byte with the
//!   migrations' own. That comparison runs before an ordinary open because a missing
//!   privacy trigger is valid SQLite and otherwise keeps hidden terms searchable without
//!   producing an error. It also runs as [`second_look`] after a plain failure. A
//!   migration's failure on a history at the version before it is a failure on Dibs's
//!   own schema, so the renamed column still moves nothing; and so is one on a schema a
//!   pre-release build wrote at 10 with an earlier text of that migration
//!   (`migrations::PRERELEASE_10`).
//! - **An empty or absent file is never quarantined.** A zero-length file is a
//!   *valid* empty SQLite database, and there is nothing in it to preserve.

use super::{clips, integrity, migrations, Result, Store, StoreError};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use ts_rs::TS;

/// Above this size, launch skips the deep check.
///
/// `quick_check` is O(file size) — measured on this machine, an index-heavy 175 MiB
/// database takes 0.51s (and `integrity_check` 2.4s for the same file), while a
/// default-shaped install of a few MiB takes single-digit milliseconds. 64 MiB caps
/// the launch cost at roughly 200ms for the rare user who has turned the history
/// budget up, and costs the ordinary one nothing worth measuring.
///
/// The skip is logged with the size, because a 10 GB clipboard database is a
/// reported reality for this class of app (spec §15.1 #2) and "your database was
/// too big to check" is a fact a bug report needs. Those are deep-checked where every
/// history is: by the daily `integrity_check` on a thread of its own, off the path to
/// the first window (`integrity`).
pub const DEEP_CHECK_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// How many `quick_check` complaints to keep. The first few name the damaged pages;
/// a corrupt database can otherwise produce thousands of lines, and this string ends
/// up in a log and in a UI banner.
const MAX_CHECK_ERRORS: u32 = 4;

/// The infix of a quarantined file, so `ls` in the config directory sorts every
/// casualty together and a support answer can name the pattern rather than a path.
const QUARANTINE_INFIX: &str = ".corrupt-";

/// Whether a quarantined database is in `dir`: a history whose rows may name the blob files
/// beside it that the store opened in its place does not. The orphan sweep does nothing beside
/// one (`clips::sweep_blobs`) — at the launch that moved it aside and at every launch after,
/// until the user has dealt with it. `true` when the directory cannot be read, because then
/// there is no showing that none is there.
pub(crate) fn quarantine_beside(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(QUARANTINE_INFIX)),
        Err(_) => true,
    }
}

/// Remove every quarantined set beside `db` — each history moved aside and everything that went
/// with it (`-wal`, `-shm`, `-journal`, the damage marker) — for an erase of everything
/// (`trash::forget_everything`, and the launch that finishes one), the one door that deletes what
/// this module only ever renames. Returns how many files went. Logged, never fatal.
///
/// "Erase everything now" and "Clear history when Dibs quits" promise the bytes are gone, and a
/// quarantined history is the user's history: the banner told them where it went, so it is theirs
/// to erase, and an erase that left it kept every clip in it on disk for good. Only names this
/// module gives (`<db>.corrupt-…`), and only files.
pub(crate) fn forget_quarantined(db: &Path) -> usize {
    let (Some(dir), Some(name)) = (db.parent(), db.file_name()) else {
        return 0;
    };
    let prefix = format!("{}{QUARANTINE_INFIX}", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&prefix)
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => {
                removed += 1;
                tracing::info!("removed {}, part of a history moved aside", entry.path().display());
            }
            Err(e) => tracing::warn!("could not remove {}: {e}", entry.path().display()),
        }
    }
    removed
}

/// The quarantine a launch made, as the banner should name it: `None` once the file is gone — an
/// erase of everything took it (`forget_quarantined`) — because "kept the damaged file at…" would
/// then point at nothing.
pub fn still_kept(recovery: Option<&DatabaseRecovery>) -> Option<DatabaseRecovery> {
    recovery
        .filter(|recovery| Path::new(&recovery.quarantined_path).exists())
        .cloned()
}

/// The files kept beside a database, in the order they matter: SQLite's three, then
/// the marker a running copy of Dibs leaves on one it found damaged.
///
/// `-journal` is here and not merely for tidiness: a *hot* rollback journal left
/// next to a freshly created `dibs.db` is one that SQLite will try to replay into
/// it on the next open. Moving it with its database is what stops one corrupt file
/// from reaching into its replacement. The marker is here for the same reason: left
/// beside the replacement, it would have the next launch move *that* aside too.
const SIDECARS: [&str; 4] = ["-wal", "-shm", "-journal", integrity::MARKER_SUFFIX];

/// How many same-second names to try before giving up. Two quarantines in one second
/// is not hypothetical: a database that fails, is moved aside, and whose replacement
/// fails again lands here within the same second.
const MAX_NAME_ATTEMPTS: u32 = 100;

/// Why a database could not be opened — and therefore what to do about it.
///
/// The distinction is the whole point. Tinycast's open path collapses all of these
/// into "delete it and start again"; collapsing them the other way, into "refuse to
/// launch", is the bug this module was written to remove. Only [`Self::Corrupt`]
/// justifies touching the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCause {
    /// The bytes contradict themselves: `SQLITE_CORRUPT`, `SQLITE_NOTADB`, a
    /// `PRAGMA quick_check` that came back with complaints, or a plain error from a
    /// schema that is not the one its header's version says Dibs wrote. **The only cause that
    /// moves a file** — with the marker a running copy of Dibs left on finding the same
    /// (`integrity`), which reaches the move without a cause of its own.
    Corrupt,
    /// `SQLITE_BUSY` / `SQLITE_LOCKED` — someone else holds the database, and it
    /// survived [`super::BUSY_TIMEOUT_MS`] of waiting. The data is fine.
    Busy,
    /// `SQLITE_READONLY` / `SQLITE_PERM` — the file or its directory refuses
    /// writes. The data is fine, and writing is what we cannot do.
    ReadOnly,
    /// `SQLITE_FULL` — no space to write. The data is fine and about to be needed.
    DiskFull,
    /// `SQLITE_CANTOPEN` — a missing or unreadable parent directory, or a file
    /// handle SQLite could not obtain. There may be no database here at all.
    CannotOpen,
    /// `SQLITE_IOERR` — the filesystem itself failed. Explicitly *not* corruption:
    /// a short read or a failed `fsync` is a statement about the device, not about
    /// the file's contents, and a flaky disk must not cost anyone their history.
    Io,
    /// Anything else, including every `rusqlite::Error` that is not a
    /// `SqliteFailure`: a prepare that failed on our own SQL, a type conversion, a
    /// misuse. **The default, and it never quarantines** — which is what makes the
    /// renamed-column disaster impossible here.
    Other,
    /// A newer version of Dibs has migrated the file past what this build knows
    /// ([`StoreError::NewerSchema`]). The data is fine — for the build that wrote it.
    NewerSchema,
}

impl FailureCause {
    /// The one question the recovery path asks.
    pub fn is_corruption(self) -> bool {
        matches!(self, Self::Corrupt)
    }

    /// What the user or the developer reading the log should do about it.
    ///
    /// Attached to the cause rather than written at each call site so that the log
    /// line, the `StoreError` message and any future UI all say the same thing —
    /// and so that adding a cause forces someone to answer "and then what?".
    pub fn remedy(self) -> &'static str {
        match self {
            Self::Corrupt => {
                "the file will be moved aside and Dibs will start with an empty history"
            }
            Self::Busy => {
                "another process is holding the database (a second copy of Dibs, or a \
                 sqlite3 session); quit it and relaunch"
            }
            // Not a folder by name: the alert names the file itself (`startup`), which is the one
            // place that is right whatever the folder holding it is called.
            Self::ReadOnly => {
                "the database or its folder is read-only; check the permissions on the folder \
                 that holds it"
            }
            Self::DiskFull => "the disk is full; free some space and relaunch",
            Self::CannotOpen => {
                "the folder holding the database is missing or unreadable; check that it is \
                 there and that you can open it"
            }
            Self::Io => {
                "the filesystem reported an I/O error; the data is intact as far as \
                 SQLite can tell, so check the disk rather than the database"
            }
            Self::Other => {
                "unexpected — the database has been left untouched; please report the \
                 error above"
            }
            Self::NewerSchema => {
                "a newer version of Dibs has already upgraded this history, so this older \
                 copy has left it untouched; install the latest version and open that"
            }
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Corrupt => "corrupt",
            Self::Busy => "busy",
            Self::ReadOnly => "read-only",
            Self::DiskFull => "disk full",
            Self::CannotOpen => "cannot open",
            Self::Io => "io error",
            Self::Other => "unclassified",
            Self::NewerSchema => "from a newer version of Dibs",
        }
    }
}

impl std::fmt::Display for FailureCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A damaged database that was moved aside so the app could start.
///
/// Carried to the webview and rendered as a banner, following `HotkeyConflict`
/// exactly: a Rust struct, an `#[ts(export)]` derive, one command, one banner. Same
/// reason, too — the log is not a place a user looks, and "my history is gone" is a
/// far more alarming silence than a dead hotkey.
///
/// `quarantinedPath` is the field that earns this struct: without it the user has a
/// vague loss, and with it they have a file, a `sqlite3 .recover` and a chance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DatabaseRecovery {
    /// Absolute path of the quarantined file. Named in the banner verbatim, so it
    /// can be pasted into a terminal or revealed in the Finder.
    pub quarantined_path: String,
    /// Its size in bytes. The difference between "there is nothing to recover" and
    /// "there are 400 MB of my clipboard in there" is worth one number.
    ///
    /// Typed `number` rather than left to ts-rs's default `bigint` for `u64`,
    /// because serde puts a JSON number on the wire and `bigint` would be a type the
    /// value never has — the banner would have to launder it through `Number()` to
    /// divide by 1024. No file this can describe comes near 2^53.
    #[ts(type = "number")]
    pub bytes: u64,
    /// SQLite's own words, or `quick_check`'s. Never a generic "database error":
    /// the user is deciding whether to attempt a recovery, and the developer
    /// reading their screenshot is deciding whether we have a bug.
    pub reason: String,
}

/// Open the real database, and if it is damaged, move it aside and start fresh.
///
/// The startup entry point, and the only function here that writes anything. On every ordinary
/// launch this checks the small schema catalogue before `Store::open`: SQLite considers a missing
/// trigger valid, while Dibs would expose hidden search terms without that trigger. The expected
/// catalogue comes from the migrations themselves, so this adds no second schema definition.
pub fn open_or_recover(path: &Path) -> Result<Store> {
    open_or_recover_at(path, SystemTime::now())
}

/// `open_or_recover` with the clock supplied, so a test can put two quarantines in
/// the same second on purpose. Same convention as `actions::frecency` and
/// `actions::ranking`, which take `now` for the same reason.
fn open_or_recover_at(path: &Path, now: SystemTime) -> Result<Store> {
    // The previous session found damage this launch's own check cannot see — an index out of
    // step with its rows — or a query met some. Acted on before `Store::open`, which would pass
    // the file and then write to it (`journal_mode`, the migrations' copy) before anything read
    // the marker. No second opinion is asked for on the bytes: the one that could give it is the
    // slow check the launch path is kept free of (`integrity`). On the schema, below, one is.
    if let Some(found) = integrity::read_marker(path) {
        let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        // One verdict a marker carries is not about the bytes but about the schema — a plain error
        // a query met, on a schema the build that met it did not know as Dibs's — and that is
        // the one an earlier build can have reached wrongly: an r040 build on a history a
        // pre-release build had left at 10 with an earlier text of it (`migrations::PRERELEASE_10`).
        // Where this build knows the schema as one Dibs wrote, the marker's one claim is false:
        // withdrawn, and the history opened (and repaired) instead of moved aside.
        if bytes > 0 && integrity::is_the_schema_verdict(&found) && schema_verdict(path) == Schema::Dibs {
            tracing::warn!(
                "withdrew the damage marker beside {}: it says the schema is not one Dibs wrote ({found}), \
                 and it is — an earlier build's verdict on a schema it did not know",
                path.display()
            );
            if let Err(e) = fs::remove_file(integrity::marker_path(path)) {
                tracing::warn!("could not remove the withdrawn marker beside {}: {e}", path.display());
            }
        } else if bytes > 0 {
            let reason = format!("found while Dibs was running — {found}");
            tracing::error!(
                "database at {} was found damaged while Dibs last ran ({bytes} bytes): {found} — \
                 moving it aside",
                path.display()
            );
            return move_aside_and_start_empty(path, now, bytes, reason);
        } else {
            // The file it was about is gone, or empty, which is nothing to move: a marker with no
            // history is only a marker, and left there it would move aside the next one.
            tracing::warn!("removed a damage marker beside {}, which holds no history", path.display());
            let _ = fs::remove_file(integrity::marker_path(path));
        }
    }

    // `quick_check` proves SQLite's b-trees agree with themselves, not that the schema still has
    // the trigger that scrubs a clip's search terms when it becomes hidden. Compare sqlite_master
    // with the schema these append-only migrations actually wrote before `Store::open` trusts it.
    // Only an exact contradiction is acted on here; busy, unreadable, newer, absent and empty files
    // continue into the existing result-code path, which is what keeps availability failures from
    // moving a sound history.
    let bytes = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if bytes > 0 && schema_verdict(path) == Schema::NotDibs {
        let reason = "the schema catalogue is not one Dibs wrote; a table, index or trigger is missing or changed".to_string();
        tracing::error!(
            "database at {} has a contradictory schema ({bytes} bytes): {reason} — moving it aside",
            path.display()
        );
        return move_aside_and_start_empty(path, now, bytes, reason);
    }

    let failure = match Store::open(path) {
        Ok(store) => return Ok(store),
        Err(failure) => failure,
    };

    let first = classify(&failure);
    let cause = cause_of(first, path);
    let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    // Two gates, either of which leaves the file untouched. The second is not
    // paranoia about the first: a zero-length file *is* a valid empty SQLite
    // database, so a corruption verdict on one would be self-contradictory, and
    // renaming it would produce a stream of empty `.corrupt-` files that look like
    // lost history and are not.
    if !cause.is_corruption() || bytes == 0 {
        tracing::error!(
            "database at {} is unavailable ({cause}, {bytes} bytes): {failure} — {}",
            path.display(),
            cause.remedy()
        );
        return Err(StoreError::Unavailable {
            path: path.to_path_buf(),
            cause,
            source: Box::new(failure),
        });
    }

    let mut reason = failure.to_string();
    if first != cause {
        reason.push_str(" — and the schema it holds is not one Dibs wrote");
    }
    tracing::error!(
        "database at {} is damaged ({bytes} bytes): {reason} — moving it aside",
        path.display()
    );
    move_aside_and_start_empty(path, now, bytes, reason)
}

/// Move the damaged database at `path` aside and open an empty one in its place, carrying
/// what happened for the banner. Both routes to a quarantine end here.
fn move_aside_and_start_empty(path: &Path, now: SystemTime, bytes: u64, reason: String) -> Result<Store> {
    let quarantined = quarantine(path, now).map_err(|source| StoreError::QuarantineFailed {
        path: path.to_path_buf(),
        source,
    })?;

    // One attempt, deliberately. If the *replacement* also fails — the shape a bug
    // in one of our own migrations would take — this returns that error rather than
    // quarantining again, so a deterministic failure produces one file per launch
    // instead of a directory full of them, and says so loudly.
    let mut store = Store::open(path)?;
    store.recovery = Some(DatabaseRecovery {
        quarantined_path: quarantined.display().to_string(),
        bytes,
        reason,
    });

    tracing::warn!(
        "started with an empty history; the damaged database is at {}",
        quarantined.display()
    );
    Ok(store)
}

/// Which kind of problem a `StoreError` from the open path describes.
///
/// Reads `SqliteFailure(ffi::Error { code, extended_code }, _)` rather than the
/// message, because the message is prose that SQLite may reword between versions
/// while the result codes are a documented, stable API — and because a string match
/// on "malformed" is exactly the kind of test that starts deleting databases when
/// someone changes a word.
pub fn classify(err: &StoreError) -> FailureCause {
    match err {
        StoreError::IntegrityCheckFailed { .. } => FailureCause::Corrupt,
        StoreError::Sqlite(e) => classify_sqlite(e),
        // Classified by code like any other, and *not* excused for being a
        // migration: a migration that hits `SQLITE_CORRUPT` has found real damage.
        // What protects the renamed-column case is the code, not the phase — that
        // failure is `SQLITE_ERROR`, which lands in `Other`.
        StoreError::Migration { source, .. } => classify_sqlite(source),
        // The blob directory, not the database. Never corruption of the file.
        StoreError::Io(_) => FailureCause::Io,
        // Already classified once. Re-deriving would be the only way this function
        // could disagree with itself.
        StoreError::Unavailable { cause, .. } => *cause,
        StoreError::QuarantineFailed { .. } => FailureCause::Other,
        // A caller omitted consent for an irreversible hidden-row delete. This is a control-flow
        // refusal, not evidence about the database file.
        StoreError::HiddenDeleteConfirmationRequired => FailureCause::Other,
        // A verdict about the file's owner, not its bytes: never corruption, never moved.
        StoreError::NewerSchema { .. } => FailureCause::NewerSchema,
        // A sidecar failure after the primary erase says nothing about dibs.db's bytes.
        StoreError::DerivedEraseIncomplete(_) => FailureCause::Other,
        // What stopped the pass, which is what the pass's removals have no bearing on.
        StoreError::EvictionInterrupted { source, .. } => classify(source),
    }
}

/// Whether SQLite's answer says the file's bytes are damaged — the codes that move a file at
/// launch, asked of an error met while running (`integrity::notice`).
pub(super) fn is_corruption(err: &rusqlite::Error) -> bool {
    classify_sqlite(err).is_corruption()
}

fn classify_sqlite(err: &rusqlite::Error) -> FailureCause {
    let rusqlite::Error::SqliteFailure(ffi, _) = err else {
        // Not something the engine reported about the file: a conversion failure, a
        // misuse, a nul byte in a query. Nothing here is evidence about the bytes
        // on disk, so nothing here may move them.
        return FailureCause::Other;
    };

    match ffi.code {
        // `NotADatabase` is the header check failing — the state a file written over
        // by another program lands in. It is also, in theory, what a database from a
        // *future* SQLite file format would report; the file is preserved either
        // way, which is why that possibility does not argue for a weaker rule.
        ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => FailureCause::Corrupt,
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => FailureCause::Busy,
        ErrorCode::ReadOnly | ErrorCode::PermissionDenied => FailureCause::ReadOnly,
        ErrorCode::DiskFull => FailureCause::DiskFull,
        ErrorCode::CannotOpen => FailureCause::CannotOpen,
        ErrorCode::SystemIoFailure => FailureCause::Io,
        _ => FailureCause::Other,
    }
}

/// Whether SQLite answered a plain `SQLITE_ERROR` — the code a bug in Dibs's SQL and damage to the
/// schema's text share, which a query met while running has looked into (`integrity::notice`).
pub(super) fn is_plain(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(ffi, _) => ffi.extended_code & 0xff == rusqlite::ffi::SQLITE_ERROR,
        // A prepare's `SQLITE_ERROR` with the place in the SQL it stopped at.
        rusqlite::Error::SqlInputError { .. } => true,
        _ => false,
    }
}

/// Whether the history at `path` holds a schema that is not the one Dibs writes at its version,
/// or one that cannot be read for damage — [`second_look`]'s verdict, for a store that is open.
pub(super) fn schema_contradicts(path: &Path) -> bool {
    second_look(path).is_corruption()
}

/// The verdict the launch acts on: the code's ([`classify`]), and for a plain error, which says
/// nothing about the bytes by its code, what the file says about itself ([`second_look`]).
fn cause_of(first: FailureCause, path: &Path) -> FailureCause {
    match first {
        FailureCause::Other => second_look(path),
        cause => cause,
    }
}

/// A second look at a file whose open failed with a plain error: is the schema in it one Dibs
/// wrote?
///
/// `SQLITE_ERROR` is what a bug in Dibs's own SQL answers — a migration naming a renamed column —
/// and so it never moves a file by its code. It is also what damage to the schema's *text* answers
/// when the damage leaves it parseable: one flipped byte made `notes_fts`'s `content_rowid` into
/// `conpent_rowid`, and FTS5 refused the table as an option it does not know (the release gate's
/// chaos run for 0.3.0, 2026-10-29), so a damaged history stopped the launch instead of being moved
/// aside. The code cannot tell the two apart. The file can: its header's `user_version` is Dibs's
/// claim about the schema beside it, and the migrations are append-only, so every history at
/// version N holds exactly what the first N migrations make — or, at 10, what one of the earlier
/// texts pre-release builds stamped 10 made (`migrations::PRERELEASE_10`). The comparison is
/// therefore exact — the file's `sqlite_master` rows (type, name, table and SQL, byte for byte; never
/// `rootpage`, which is only where a b-tree happens to live) against a scratch database in memory
/// migrated to that version by the migrations themselves, and at 10 against one for each earlier
/// text.
///
/// - **The same as one of those**: Dibs wrote every word of it, so the error is about its own
///   SQL or about something other than the schema — [`FailureCause::Other`], and nothing moves. The
///   renamed column's case, which fails on a schema that is Dibs's own at the version before;
///   and a repair of a pre-release build's 10 that could not finish.
/// - **Different from all of them**: the file contradicts itself, which is what
///   [`FailureCause::Corrupt`] means.
/// - **Past [`migrations::LATEST_VERSION`]**: a newer version's claim, which this build cannot check —
///   [`FailureCause::NewerSchema`], as `Store::open` would have said had the error not come first.
/// - **0, or no number Dibs writes**: no claim. Every SQLite file starts at 0 and Dibs
///   never leaves a schema there, so what such a file holds is not its text, damaged or otherwise —
///   [`FailureCause::Other`].
///
/// Read-only, and only on this failure path: an ordinary launch never pays for it, and this one
/// pays a read of the schema and a migration in memory (three at 10). A file whose schema cannot even
/// be read is judged by the code of that read, so only `SQLITE_CORRUPT` or `SQLITE_NOTADB` can move
/// it. The read goes through SQLite's locks, like the daily check's (`integrity::open_read_only`), so
/// on a WAL-mode file it leaves an empty `-wal` and `-shm` beside it, which a read-only connection
/// cannot remove: moved with the file if it is moved, and taken up by the next open if it is not.
fn second_look(path: &Path) -> FailureCause {
    match schema_verdict(path) {
        Schema::Dibs | Schema::NoClaim => FailureCause::Other,
        Schema::NotDibs => FailureCause::Corrupt,
        Schema::Newer => FailureCause::NewerSchema,
        Schema::Unread(cause) => cause,
    }
}

/// What a history's schema says about who wrote it ([`schema_verdict`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schema {
    /// What Dibs writes at the history's version, or at 10 what a pre-release build wrote there.
    Dibs,
    /// Not what any build wrote at that version.
    NotDibs,
    /// A version past this build's, which it cannot judge.
    Newer,
    /// Version 0, or not a version at all: no claim to judge.
    NoClaim,
    /// The schema could not be read, or this build could not make its own to compare with: judged
    /// by the code of that failure — [`FailureCause::Corrupt`] only for the codes that say so.
    Unread(FailureCause),
}

/// [`second_look`]'s reading of the file at `path`, and the marker's (`open_or_recover`).
fn schema_verdict(path: &Path) -> Schema {
    let read = integrity::open_read_only(path).and_then(|conn| {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok((version, schema_of(&conn)?))
    });
    let (version, found) = match read {
        Ok(read) => read,
        Err(e) if classify_sqlite(&e).is_corruption() => return Schema::Unread(FailureCause::Corrupt),
        Err(_) => return Schema::Unread(FailureCause::Other),
    };
    let version = match u32::try_from(version) {
        Ok(v) if v > migrations::LATEST_VERSION => return Schema::Newer,
        Ok(v) if v > 0 => v,
        _ => return Schema::NoClaim,
    };
    let expected = match schema_dibs_writes(version) {
        Ok(expected) => expected.unwrap_or_default(),
        // The scratch database failing is a fact about this build, not about the file.
        Err(e) => {
            tracing::warn!("could not build the schema Dibs writes at version {version}: {e}");
            return Schema::Unread(FailureCause::Other);
        }
    };
    if found == expected {
        return Schema::Dibs;
    }
    for (commit, text) in migrations::earlier_texts(version) {
        match schema_a_pre_release_build_wrote(version, text) {
            Ok(earlier) if earlier == found => {
                tracing::info!(
                    "the schema of {} is the one a pre-release build ({commit}) wrote at version {version}",
                    path.display()
                );
                return Schema::Dibs;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("could not build the schema {commit} wrote at version {version}: {e}");
                return Schema::Unread(FailureCause::Other);
            }
        }
    }
    let names = |of: &[SchemaRow], not_in: &[SchemaRow]| -> String {
        of.iter()
            .filter(|row| !not_in.contains(row))
            .map(|row| String::from_utf8_lossy(&row[1].1).into_owned())
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::error!(
        "the schema of {} is not the one Dibs writes at version {version}: not Dibs's [{}]; \
         missing [{}]",
        path.display(),
        names(&found, &expected),
        names(&expected, &found)
    );
    Schema::NotDibs
}

/// One `sqlite_master` row as the comparison sees it: type, name, table and SQL, each as SQLite's
/// storage class and raw bytes — not as `String`, because damage is exactly what makes text that is
/// not UTF-8, and a read that failed on it would leave the file judged by nothing.
type SchemaRow = [(u8, Vec<u8>); 4];

/// Every row of `sqlite_master`, sorted, so two schemas compare as sets.
fn schema_of(conn: &Connection) -> rusqlite::Result<Vec<SchemaRow>> {
    fn cell(value: ValueRef<'_>) -> (u8, Vec<u8>) {
        match value {
            ValueRef::Null => (0, Vec::new()),
            ValueRef::Integer(i) => (1, i.to_be_bytes().to_vec()),
            ValueRef::Real(f) => (2, f.to_bits().to_be_bytes().to_vec()),
            ValueRef::Text(t) => (3, t.to_vec()),
            ValueRef::Blob(b) => (4, b.to_vec()),
        }
    }
    let mut stmt = conn.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master")?;
    let mut rows = stmt
        .query_map([], |r| {
            Ok([cell(r.get_ref(0)?), cell(r.get_ref(1)?), cell(r.get_ref(2)?), cell(r.get_ref(3)?)])
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.sort();
    Ok(rows)
}

/// The schema Dibs writes at `version`: a database in memory, migrated that far by the
/// migrations themselves (`migrations::migrate_to`). `None` for a version no migration ends at.
fn schema_dibs_writes(version: u32) -> Result<Option<Vec<SchemaRow>>> {
    let conn = Connection::open_in_memory()?;
    if !migrations::migrate_to(&conn, version)? {
        return Ok(None);
    }
    Ok(Some(schema_of(&conn)?))
}

/// The schema a pre-release build that ran `text` as migration `version` left: a database in memory,
/// migrated so (`migrations::migrate_to_as`).
fn schema_a_pre_release_build_wrote(version: u32, text: &str) -> Result<Vec<SchemaRow>> {
    let conn = Connection::open_in_memory()?;
    migrations::migrate_to_as(&conn, version, text)?;
    Ok(schema_of(&conn)?)
}

/// Ask SQLite whether the file it just opened actually holds a sound database.
///
/// **`quick_check`, not `integrity_check`.** The two differ in one thing: whether
/// index contents are cross-checked against table rows. That check is the expensive
/// half — measured on this machine, a 175 MiB database with four indexes and an FTS5
/// table takes 0.51s under `quick_check` and 2.43s under `integrity_check`, ~4.8×
/// for the part the launch can leave to later. `quick_check` answers "will a query hit
/// a page that is not what it claims to be": it still walks every page and validates
/// every b-tree header and every cell's ordering, and in SQLite 3.50 both pragmas run
/// FTS5's own check of `clip_search`, whose `xIntegrity` ignores the quick flag.
///
/// That last part has closed most of the gap the figure above measured. Re-measured on
/// the EC2 builder on 2026-10-26, against histories filled through `clips::insert`:
/// `quick_check` 1.9 s against `integrity_check` 2.1 s at 247 MiB, 8.3 s against 9.3 s
/// at 1.06 GiB. The launch keeps `quick_check` by decision; whether `integrity_check`
/// under [`DEEP_CHECK_MAX_BYTES`] is now cheap enough for the launch wants the same
/// measurement on a Mac.
///
/// What it cannot see is an index out of step with its rows, and that is not only a
/// trigger bug: damage makes it too. `scripts/chaos.sh` found two such files — garbage
/// over part of a page, and one flipped bit — that this check passes and that ran on
/// as sound. They are the daily check's: `integrity_check` once a day while Dibs is
/// idle, whose finding the next launch acts on through its marker (`integrity`,
/// [`open_or_recover`]).
///
/// **On every launch, not only when something already looks wrong**, for databases
/// under [`DEEP_CHECK_MAX_BYTES`] — because "looks wrong" is not observable at open
/// time. Two of the three damage shapes announce themselves without help (measured:
/// garbage over the header and a mid-page truncation both fail at the first prepare,
/// with `SQLITE_NOTADB` and `SQLITE_CORRUPT`), so for those this pragma is merely
/// where the error happens to surface. The third is the reason it runs: garbage
/// written over a page *in the middle* opens cleanly and answers
/// `PRAGMA journal_mode` and `PRAGMA user_version` correctly, and would otherwise
/// only report itself when a query happened to touch that page — which for a
/// clipboard manager means at an arbitrary keystroke, hours later, with the app
/// already running and no recovery path available.
/// `page_damage_that_only_a_deep_check_can_see_is_quarantined` is that file, and it
/// asserts the cheap tier's blindness so that deleting this check fails a test
/// rather than quietly widening the window.
pub(super) fn verify_integrity(conn: &Connection, path: &Path) -> Result<()> {
    let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if bytes > DEEP_CHECK_MAX_BYTES {
        tracing::info!(
            "skipped the integrity check: {} is {bytes} bytes, over the {DEEP_CHECK_MAX_BYTES} \
             budget for the launch path",
            path.display()
        );
        return Ok(());
    }

    match complaints(conn, &format!("quick_check({MAX_CHECK_ERRORS})")) {
        Ok(complaints) if complaints.is_empty() => Ok(()),
        Ok(complaints) => Err(StoreError::IntegrityCheckFailed {
            path: path.to_path_buf(),
            report: complaints.join("; "),
        }),
        // The check itself failing is the same verdict by a different route: damage
        // bad enough that SQLite gave up mid-walk still reports `SQLITE_CORRUPT`, so
        // `classify` reaches the same answer from the code.
        Err(e) => Err(StoreError::Sqlite(e)),
    }
}

/// `PRAGMA <check>` — `quick_check(N)` here, `integrity_check(N)` for the daily check —
/// as a list of complaints. Empty means sound.
///
/// The `(N)` argument caps the walk at that many problems ([`MAX_CHECK_ERRORS`] here),
/// which also keeps a badly damaged file from spending seconds enumerating every
/// broken page before we throw the verdict away.
pub(super) fn complaints(conn: &Connection, check: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA {check}"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;

    let mut complaints = Vec::new();
    for row in rows {
        let line = row?;
        // The one row a sound database produces. Compared literally because this is
        // the pragma's documented output, not a message: the *error* strings are
        // prose, the "ok" is the API.
        if line != "ok" {
            complaints.push(line);
        }
    }
    Ok(complaints)
}

/// Move a damaged database, and everything SQLite keeps beside it, out of the way.
///
/// All within one directory, so every rename is atomic and none of them can
/// half-copy a large file. Nothing is unlinked: the user's history may be
/// recoverable by hand or by `sqlite3 <file> .recover`, and that is not our call to
/// make. Returns the new path of the database itself.
fn quarantine(db: &Path, now: SystemTime) -> io::Result<PathBuf> {
    quarantine_to(db, &free_target(db, now)?)
}

/// The rename half, split out so a test can aim it at a target whose sidecar slot is
/// already occupied and prove the rollback below actually rolls back.
fn quarantine_to(db: &Path, target: &Path) -> io::Result<PathBuf> {
    fs::rename(db, target)?;

    let mut moved: Vec<(PathBuf, PathBuf)> = vec![(target.to_path_buf(), db.to_path_buf())];
    for suffix in SIDECARS {
        let from = sidecar(db, suffix);
        if !from.exists() {
            continue;
        }
        let to = sidecar(target, suffix);
        match fs::rename(&from, &to) {
            Ok(()) => moved.push((to, from)),
            Err(e) => {
                // Put everything back rather than leave a `-wal` orphaned beside a
                // database we are about to recreate: SQLite would replay that WAL
                // into the new file on the next open, which is how a failed rename
                // becomes corruption of the *replacement*. All-or-nothing is worth
                // more here than getting most of the way.
                for (from, to) in moved.iter().rev() {
                    if let Err(e) = fs::rename(from, to) {
                        tracing::error!(
                            "could not roll {} back to {}: {e}",
                            from.display(),
                            to.display()
                        );
                    }
                }
                return Err(e);
            }
        }
    }

    Ok(target.to_path_buf())
}

/// `dibs.db.corrupt-2026-09-17T12:34:56Z`, or the first same-second variant whose
/// name and whose three sidecar names are all free.
///
/// Timestamped and predictable so that a support answer can describe it without
/// knowing the machine, and RFC 3339 so `ls` sorts the casualties in the order they
/// happened. The stamp comes from `clips::iso8601`, the formatter the rest of the
/// store already uses, rather than a second date implementation.
///
/// The whole set has to be free, not just the database's name: the `-wal` of an
/// earlier quarantine must not be clobbered by this one, and keeping the sidecar
/// suffix *relative to the new base* is what lets `sqlite3` find the WAL again when
/// the user tries to recover the file.
fn free_target(db: &Path, now: SystemTime) -> io::Result<PathBuf> {
    let dir = db.parent().unwrap_or_else(|| Path::new("."));
    let base = db.file_name().unwrap_or(db.as_os_str()).to_string_lossy();
    let stamp = clips::iso8601(now);

    for attempt in 1..=MAX_NAME_ATTEMPTS {
        // The bare stamp first, then `-2`, `-3`: the common case reads as a date and
        // the collision case still sorts beside it.
        let candidate = if attempt == 1 {
            dir.join(format!("{base}{QUARANTINE_INFIX}{stamp}"))
        } else {
            dir.join(format!("{base}{QUARANTINE_INFIX}{stamp}-{attempt}"))
        };
        if !taken(&candidate) {
            return Ok(candidate);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("no free quarantine name for {} after {MAX_NAME_ATTEMPTS} tries", db.display()),
    ))
}

fn taken(candidate: &Path) -> bool {
    candidate.exists() || SIDECARS.iter().any(|s| sidecar(candidate, s).exists())
}

/// `dibs.db` + `-wal` → `dibs.db-wal`. An append to the file *name*, not a new
/// extension: that is SQLite's own convention, and getting it wrong would leave the
/// sidecars behind.
fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::migrations::{self, LATEST_VERSION};
    use std::time::Duration;
    use tempfile::TempDir;

    /// A real database, with real migrations, holding one findable row.
    fn seed(path: &Path, preview: &str) {
        let store = Store::open(path).expect("the seed database must open");
        store
            .conn()
            .execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
                 VALUES ('01', 'text', 'h1', ?1, '2026-09-17T10:00:00Z', '2026-09-17T10:00:00Z')",
                [preview],
            )
            .expect("the seed row must insert");
        // Dropped, so WAL is checkpointed into the file we are about to damage.
        drop(store);
    }

    fn previews(store: &Store) -> Vec<String> {
        store
            .conn()
            .prepare("SELECT preview_text FROM clips")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// Overwrite `len` bytes at `offset` with something that is not SQLite.
    fn smash(path: &Path, offset: u64, len: usize) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.seek(SeekFrom::Start(offset)).unwrap();
        f.write_all(&vec![0xA5; len]).unwrap();
    }

    fn quarantines(dir: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(QUARANTINE_INFIX))
            .collect();
        found.sort();
        found
    }

    /// The databases moved aside, without the sidecars and markers that went with them.
    fn quarantined_databases(dir: &Path) -> Vec<PathBuf> {
        quarantines(dir)
            .into_iter()
            .filter(|p| !SIDECARS.iter().any(|s| p.to_string_lossy().ends_with(s)))
            .collect()
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// SQLite's default page size, and the unit the damage tests aim at.
    const PAGE_BYTES: u64 = 4096;

    /// The ordinary launch, and the one that must never regress: recovery machinery
    /// that touches a healthy database is a worse bug than the crash it replaced.
    #[test]
    fn a_valid_database_is_opened_in_place_and_its_rows_survive() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "the quick brown fox");
        let before = fs::read(&db).unwrap();

        let store = open_or_recover(&db).unwrap();

        assert_eq!(previews(&store), vec!["the quick brown fox".to_string()]);
        assert!(store.recovery().is_none(), "a sound database must report no recovery");
        assert!(quarantines(dir.path()).is_empty(), "nothing may be moved aside");
        drop(store);
        assert_eq!(fs::read(&db).unwrap().len(), before.len(), "the file must stay in place");
    }

    /// A missing privacy trigger is valid SQLite but not a schema Dibs ever wrote. Letting it open
    /// would make a later hidden clip keep its old search terms, so the launch must classify the
    /// schema contradiction before any user data is trusted.
    #[test]
    fn a_current_history_missing_its_privacy_trigger_is_quarantined_not_silently_opened() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "history worth keeping");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("DROP TRIGGER clip_search_secret; PRAGMA wal_checkpoint(TRUNCATE);")
                .unwrap();
        }
        let altered = fs::read(&db).unwrap();

        let store = open_or_recover_at(&db, at(1_800_000_001)).unwrap();

        let recovery = store.recovery().expect("the schema Dibs never wrote was silently trusted");
        assert!(previews(&store).is_empty(), "the replacement starts empty");
        let kept = PathBuf::from(&recovery.quarantined_path);
        assert_eq!(fs::read(&kept).unwrap(), altered, "quarantine changed the history it kept");
        assert_eq!(quarantined_databases(dir.path()), vec![kept]);
    }

    /// A seeded bounded mutation set covers each kind of schema object Dibs depends on. SQLite
    /// accepts every DROP and still reports a structurally sound database, so only the catalogue
    /// comparison distinguishes these files from histories Dibs actually wrote.
    #[test]
    fn a_missing_table_index_or_trigger_never_opens_as_a_complete_history() {
        for (name, statement) in [
            ("table", "DROP TABLE clip_census"),
            ("index", "DROP INDEX idx_clip_flavors_on_disk"),
            ("privacy trigger", "DROP TRIGGER clip_search_secret"),
            ("census trigger", "DROP TRIGGER clip_census_update"),
            ("board trigger", "DROP TRIGGER board_census_member_removed"),
        ] {
            let dir = TempDir::new().unwrap();
            let db = dir.path().join("dibs.db");
            seed(&db, "history worth keeping");
            {
                let conn = Connection::open(&db).unwrap();
                conn.execute_batch(statement).unwrap_or_else(|error| panic!("{name}: {error}"));
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
            }
            let altered = fs::read(&db).unwrap();

            let store = open_or_recover_at(&db, at(1_800_000_010)).unwrap();

            let recovery = store.recovery().unwrap_or_else(|| panic!("missing {name} was trusted"));
            let kept = PathBuf::from(&recovery.quarantined_path);
            assert_eq!(fs::read(&kept).unwrap(), altered, "{name}: quarantine changed the file");
            assert!(previews(&store).is_empty(), "{name}: replacement is not empty");
        }
    }

    /// A file overwritten at byte 0 is what another program's write, or a truncated
    /// copy, actually looks like: SQLite answers `SQLITE_NOTADB` at the first
    /// pragma. Before this, that error reached `setup`'s `?` and the app did not
    /// launch at all.
    #[test]
    fn a_database_whose_header_is_garbage_is_quarantined_and_the_app_still_gets_a_store() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "history worth keeping");
        smash(&db, 0, 64);
        let damaged = fs::read(&db).unwrap();

        let store = open_or_recover_at(&db, at(1_800_000_000)).unwrap();

        // 1. The app got a working store, at the current schema version.
        assert_eq!(migrations::current_version(&store.conn()).unwrap(), LATEST_VERSION);
        assert!(previews(&store).is_empty(), "the replacement starts empty");
        store
            .conn()
            .execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
                 VALUES ('02', 'text', 'h2', 'after', '2026-09-17T11:00:00Z', '2026-09-17T11:00:00Z')",
                [],
            )
            .expect("the replacement must be writable");

        // 2. The damaged file is still on disk, byte for byte, under a name that
        //    says what it is and when it happened.
        let recovery = store.recovery().expect("a quarantine must be reported");
        let quarantined = PathBuf::from(&recovery.quarantined_path);
        assert_eq!(
            quarantined.file_name().unwrap().to_string_lossy(),
            "dibs.db.corrupt-2027-01-15T08:00:00Z"
        );
        assert_eq!(fs::read(&quarantined).unwrap(), damaged, "not one byte may be lost");
        assert_eq!(recovery.bytes, damaged.len() as u64);
        assert!(!recovery.reason.is_empty(), "the banner has to say what happened");
    }

    /// Truncation mid-page — the shape a full disk or an interrupted copy leaves.
    ///
    /// The cut is half way in, so every page after it is gone. It used to take
    /// 1,000 bytes off the end, which `quick_check` stopped catching when migration
    /// 10 added sync's tables (measured on EC2, 2026-10-28): the last page became an
    /// empty table's, and an empty b-tree page keeps its header at the front and
    /// nothing in the tail a cut zeroes. A cut through pages that hold data is the
    /// corruption this test is about.
    #[test]
    fn a_database_truncated_mid_page_is_quarantined_rather_than_trusted() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "half a database");
        let full = fs::metadata(&db).unwrap().len();
        assert!(full > 8192, "the seed must be more than two pages, was {full}");
        let page: u64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("PRAGMA page_size", [], |r| r.get(0))
            .unwrap();
        let cut = full / 2 / page * page + page / 2;
        fs::OpenOptions::new()
            .write(true)
            .open(&db)
            .unwrap()
            .set_len(cut)
            .unwrap();

        let store = open_or_recover_at(&db, at(1_800_000_000)).unwrap();

        assert!(store.recovery().is_some(), "a truncated file is corruption");
        assert_eq!(quarantines(dir.path()).len(), 1);
        assert_eq!(migrations::current_version(&store.conn()).unwrap(), LATEST_VERSION);
    }

    /// The case that justifies running `quick_check` on every launch: garbage over a
    /// page in the middle leaves a file that opens, answers `PRAGMA journal_mode`
    /// and `PRAGMA user_version` correctly, and would otherwise report itself at an
    /// arbitrary keystroke hours later.
    #[test]
    fn page_damage_that_only_a_deep_check_can_see_is_quarantined() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        // Enough rows to spill past page 1, so the damage lands on a real b-tree
        // page rather than on the schema.
        let store = Store::open(&db).unwrap();
        {
            let conn = store.conn();
            for i in 0..400 {
                conn.execute(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
                     VALUES (?1, 'text', ?2, ?3, '2026-09-17T10:00:00Z', '2026-09-17T10:00:00Z')",
                    rusqlite::params![
                        format!("{i:04}"),
                        format!("hash-{i}"),
                        format!("clip number {i} with enough text to fill some pages")
                    ],
                )
                .unwrap();
            }
        }
        drop(store);

        // Page 2 — the first b-tree root after the schema, so this is certainly a
        // page in use rather than a free one, while page 1 (the header and
        // `sqlite_schema`, which is all the pragmas below read) is left intact.
        let size = fs::metadata(&db).unwrap().len();
        assert!(size > 4 * PAGE_BYTES, "the fixture must have pages to spare, was {size}");
        smash(&db, PAGE_BYTES, PAGE_BYTES as usize);

        // The cheap tier is genuinely blind to this: prove it, so that deleting the
        // deep check would fail this test rather than quietly widen the window.
        let bare = Connection::open(&db).unwrap();
        assert!(
            bare.pragma_update(None, "journal_mode", "WAL").is_ok()
                && migrations::current_version(&bare).unwrap() == LATEST_VERSION,
            "if the pragmas start catching this, this test is testing the wrong file"
        );
        drop(bare);

        let store = open_or_recover_at(&db, at(1_800_000_000)).unwrap();

        let recovery = store.recovery().expect("quick_check must catch this");
        assert!(
            recovery.reason.contains("integrity check") || recovery.reason.contains("malformed"),
            "the reason must say what the check found, got {:?}",
            recovery.reason
        );
        assert!(previews(&store).is_empty());
    }

    /// A zero-length file is a *valid* empty SQLite database — the state a crashed
    /// first run leaves behind. Quarantining it would produce a directory full of
    /// empty `.corrupt-` files that look like lost history and contain nothing.
    #[test]
    fn a_zero_length_database_file_is_initialised_rather_than_quarantined() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        fs::write(&db, b"").unwrap();

        let store = open_or_recover(&db).unwrap();

        assert!(store.recovery().is_none());
        assert!(quarantines(dir.path()).is_empty());
        assert_eq!(migrations::current_version(&store.conn()).unwrap(), LATEST_VERSION);
    }

    /// `SQLITE_BUSY` is a statement about another process, not about the bytes.
    /// Tinycast's open path cannot tell the two apart and deletes the database for
    /// both (§16.2 #3); this test is the line between us and that.
    #[test]
    fn a_locked_database_is_reported_busy_and_never_quarantined() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "someone else is writing");

        // A rollback-journal connection holding the write lock. Deliberately not
        // WAL: our open path has to *convert* the journal mode, which needs a lock
        // it cannot get, which is how a real second instance blocks a launch.
        let blocker = Connection::open(&db).unwrap();
        blocker.pragma_update(None, "journal_mode", "DELETE").unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE; CREATE TABLE lock_holder(x);").unwrap();

        // Waits out `BUSY_TIMEOUT_MS` first — this test is slow on purpose, because
        // the timeout is what makes a *transient* lock invisible to the user.
        let err = open_or_recover(&db).err().expect("a locked database cannot be opened");

        match &err {
            StoreError::Unavailable { cause, .. } => {
                assert!(!cause.is_corruption(), "busy is not corruption, got {cause}");
                assert_eq!(*cause, FailureCause::Busy, "got {cause}: {err}");
            }
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert!(quarantines(dir.path()).is_empty(), "a busy database must not be moved");

        // And the history is still there once the other process lets go. Asserted by
        // reading the row rather than by comparing bytes, because the blocker's own
        // journal-mode change legitimately rewrites the header — a byte comparison
        // here would fail for a reason that has nothing to do with this module.
        drop(blocker);
        let reopened = open_or_recover(&db).expect("the lock is gone, the data is not");
        assert_eq!(previews(&reopened), vec!["someone else is writing".to_string()]);
        assert!(reopened.recovery().is_none());
    }

    /// A read-only volume, or a config directory whose permissions have been
    /// tightened. The failure must be loud: a silent empty store would mean every
    /// clip the user copies from then on is dropped, with the app claiming to work.
    #[cfg(unix)]
    #[test]
    fn a_read_only_directory_produces_an_error_rather_than_a_silent_empty_store() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "still mine");
        let before = fs::read(&db).unwrap();

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let result = open_or_recover(&db);
        // Restored before the assertions so a failure does not also leak the
        // directory: `TempDir::drop` cannot unlink out of a directory it may not
        // write to.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let err = result.err().expect("a read-only directory cannot host a database");
        match &err {
            StoreError::Unavailable { cause, .. } => assert!(
                matches!(cause, FailureCause::ReadOnly | FailureCause::CannotOpen),
                "expected a permissions cause, got {cause}: {err}"
            ),
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert_eq!(fs::read(&db).unwrap(), before, "the database must be untouched");
        assert!(quarantines(dir.path()).is_empty());
    }

    /// A missing parent directory is `SQLITE_CANTOPEN` — there may be no database
    /// here at all, so there is certainly nothing to quarantine. Reported rather
    /// than created: `lib.rs` owns the config directory, and a store that silently
    /// conjures directories would hide a wrong path rather than name it.
    #[test]
    fn a_missing_parent_directory_is_reported_and_never_quarantines() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("not-created-yet").join("dibs.db");

        let err = open_or_recover(&db).err().expect("there is no directory to open in");

        match &err {
            StoreError::Unavailable { cause, .. } => {
                assert_eq!(*cause, FailureCause::CannotOpen, "got {cause}: {err}")
            }
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert!(quarantines(dir.path()).is_empty());
    }

    /// The disaster Tinycast's audit predicts, run against our code: a schema the
    /// migrations cannot apply to. `SQLITE_ERROR` ("no such column") must produce a
    /// loud failure with the user's rows exactly where they were — never a
    /// quarantine, and never the `DELETE` Tinycast would do here.
    #[test]
    fn a_migration_that_fails_on_a_healthy_file_never_quarantines() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");

        // A structurally sound database at version 0 whose `clips` table does not
        // have the columns migration 1 indexes — the state a renamed column leaves.
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE clips (id TEXT PRIMARY KEY, renamed_at TEXT);
             INSERT INTO clips VALUES ('01', '2026-09-17T10:00:00Z');",
        )
        .unwrap();
        drop(conn);

        let err = open_or_recover(&db).err().expect("the migration cannot apply");

        match &err {
            StoreError::Unavailable { cause, .. } => assert_eq!(
                *cause,
                FailureCause::Other,
                "a migration failure is not corruption, got {cause}: {err}"
            ),
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert!(quarantines(dir.path()).is_empty(), "nothing may be moved aside");

        // And the row is still readable — which is the claim that matters, and a
        // stronger one than byte equality: `journal_mode=WAL` legitimately rewrites
        // two header bytes on the way in, and asserting on those would fail for a
        // reason that has nothing to do with the user's data.
        let reopened = Connection::open(&db).unwrap();
        let surviving: String = reopened
            .query_row("SELECT renamed_at FROM clips WHERE id = '01'", [], |r| r.get(0))
            .expect("the user's row must still be there");
        assert_eq!(surviving, "2026-09-17T10:00:00Z");
    }

    /// `notes_fts`'s schema text, as migration 3 writes it and `sqlite_master` keeps it.
    const NOTES_FTS_OPTION: &[u8] = b"content_rowid = 'rowid'";

    /// Overwrite the one place `NOTES_FTS_OPTION` is in the file with `with`, of the same length,
    /// so every page stays where it was: damage to the schema's text and nothing else.
    fn damage_the_schema_text(db: &Path, with: &[u8]) {
        replace_in_the_file(db, NOTES_FTS_OPTION, with);
    }

    /// Overwrite the one place `text` is in the file with `with`, of the same length.
    fn replace_in_the_file(db: &Path, text: &[u8], with: &[u8]) {
        assert_eq!(with.len(), text.len());
        let mut bytes = fs::read(db).unwrap();
        let at: Vec<usize> =
            bytes.windows(text.len()).enumerate().filter(|(_, w)| *w == text).map(|(i, _)| i).collect();
        assert_eq!(at.len(), 1, "{:?} must be in the file once, in the schema", String::from_utf8_lossy(text));
        bytes[at[0]..at[0] + with.len()].copy_from_slice(with);
        fs::write(db, bytes).unwrap();
    }

    /// The release gate's chaos run for 0.3.0 found this file (2026-10-29): one flipped byte made
    /// `notes_fts`'s `content_rowid` into `conpent_rowid`. The schema still parses, so SQLite does
    /// not call it corrupt — FTS5 refuses the table at the launch's `quick_check` with a plain
    /// `SQLITE_ERROR`, the code a bug in Dibs's own SQL answers, which moves nothing. So a damaged
    /// history stopped the launch with "unexpected — please report". Dibs never wrote that text:
    /// it is damage, moved aside once like any other, and the next launch is an ordinary one.
    #[test]
    fn schema_text_dibs_never_wrote_is_damage_and_is_moved_aside_once() {
        for (what, with) in [
            ("the byte the gate found", &b"conpent_rowid = 'rowid'"[..]),
            // A flipped high bit: text that is not UTF-8, which a comparison of strings could not read.
            ("a byte that is not UTF-8", &b"cont\xe5nt_rowid = 'rowid'"[..]),
        ] {
            let dir = TempDir::new().unwrap();
            let db = dir.path().join("dibs.db");
            seed(&db, "a history behind a damaged schema");
            damage_the_schema_text(&db, with);
            let damaged = fs::read(&db).unwrap();

            // The premise: a plain error, which by its code alone is not damage.
            let err = Store::open(&db).err().unwrap_or_else(|| panic!("{what}: the damaged schema opened"));
            assert_eq!(classify(&err), FailureCause::Other, "{what}: {err}");

            let store = open_or_recover_at(&db, at(1_800_000_000))
                .unwrap_or_else(|e| panic!("{what}: the launch refused a damaged schema: {e}"));
            let recovery = store.recovery().unwrap_or_else(|| panic!("{what}: nothing was moved aside"));
            assert_eq!(fs::read(&recovery.quarantined_path).unwrap(), damaged, "{what}: not one byte may be lost");
            assert!(recovery.reason.contains("schema"), "{what}: the banner says why: {}", recovery.reason);
            assert!(previews(&store).is_empty(), "{what}: the replacement starts empty");
            assert_eq!(migrations::current_version(&store.conn()).unwrap(), LATEST_VERSION);
            drop(store);

            let again = open_or_recover(&db).unwrap_or_else(|e| panic!("{what}: the next launch failed: {e}"));
            assert!(again.recovery().is_none(), "{what}: a second launch moved its history aside");
            assert_eq!(quarantined_databases(dir.path()).len(), 1, "{what}: {:?}", quarantines(dir.path()));
        }
    }

    /// The other half of the rule: a plain error from a file whose schema is Dibs's own, word for
    /// word, still moves nothing. The error here comes from a row, not the schema — FTS5's
    /// configuration, set to a format version FTS5 does not know — so the launch meets the same
    /// `SQLITE_ERROR` as the case above, and only the schema's verdict tells the two apart.
    #[test]
    fn a_plain_error_from_a_schema_dibs_wrote_moves_nothing() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "still here");
        let conn = Connection::open(&db).unwrap();
        conn.execute("UPDATE notes_fts_config SET v = 99 WHERE k = 'version'", []).unwrap();
        drop(conn);
        let before = fs::read(&db).unwrap();

        // The premise: the same kind of failure as the damaged schema's.
        let err = Store::open(&db).err().expect("FTS5 refuses a configuration version it does not know");
        assert_eq!(classify(&err), FailureCause::Other, "{err}");

        let err = open_or_recover(&db).err().expect("the launch must refuse it, not move it");
        match &err {
            StoreError::Unavailable { cause, .. } => assert_eq!(*cause, FailureCause::Other, "{err}"),
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert!(quarantines(dir.path()).is_empty(), "nothing may be moved aside");
        assert_eq!(fs::read(&db).unwrap(), before, "a refused file was written to");
        let reopened = Connection::open(&db).unwrap();
        let kept: String = reopened.query_row("SELECT preview_text FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, "still here");
    }

    /// The running-session half of the rule: if the schema changes after the launch has already
    /// trusted it, a trigger's body is not read until it fires. `rows` becomes `rowz` in
    /// `clip_census_insert`, so the next copy fails with a plain "no such column". The query marks
    /// that schema contradiction, and the next launch moves it aside. A launch that starts after
    /// the mutation catches it before a query now; `a_current_history_missing_its_privacy_trigger…`
    /// owns that half. The same error on Dibs's own schema is Dibs's SQL and marks nothing.
    #[test]
    fn a_plain_error_a_query_meets_on_a_schema_dibs_never_wrote_is_marked_for_the_next_launch() {
        const INSERT: &str = "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
             VALUES ('02', 'text', 'h2', 'after', '2026-09-17T11:00:00Z', '2026-09-17T11:00:00Z')";

        // Dibs's own schema: a plain error marks nothing.
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "a sound history");
        let store = open_or_recover(&db).unwrap();
        {
            let conn = store.conn();
            let err = StoreError::from(conn.execute("UPDATE clips SET no_such_column = 1", []).unwrap_err());
            assert!(matches!(classify(&err), FailureCause::Other), "{err}");
        }
        assert!(store.damage().is_none(), "a plain error on Dibs's own schema is not damage");
        assert!(!integrity::marker_path(&db).exists());
        drop(store);
        assert!(open_or_recover(&db).unwrap().recovery().is_none());

        // A trigger's body damaged.
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "a history behind a damaged trigger");
        let store = open_or_recover(&db).unwrap();
        assert!(store.recovery().is_none(), "the sound history did not open");
        {
            let conn = store.conn();
            let version: i64 = conn.pragma_query_value(None, "schema_version", |row| row.get(0)).unwrap();
            conn.execute_batch(
                "PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET sql = replace(sql, 'SET rows = rows + 1,', 'SET rows = rowz + 1,')
                  WHERE name = 'clip_census_insert';
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
            conn.pragma_update(None, "schema_version", version + 1).unwrap();
            let err = StoreError::from(conn.execute(INSERT, []).expect_err("the trigger names a column that is not there"));
            assert!(matches!(classify(&err), FailureCause::Other), "the premise: a plain error, {err}");
        }
        let found = store.damage().expect("a plain error on a schema Dibs never wrote is damage");
        assert!(found.reason.contains("schema"), "{}", found.reason);
        assert!(integrity::marker_path(&db).exists(), "the next launch needs the marker");
        drop(store);

        let next = open_or_recover(&db).unwrap();
        assert!(next.recovery().is_some(), "the next launch moves it aside");
        next.conn().execute(INSERT, []).expect("the replacement takes a copy");
        drop(next);
        assert!(open_or_recover(&db).unwrap().recovery().is_none(), "once, not every launch");
        assert_eq!(quarantined_databases(dir.path()).len(), 1, "{:?}", quarantines(dir.path()));
    }

    /// The schema's verdict on every history Dibs can have written — each version, on disk, as
    /// the migrations leave it — is "Dibs's own", so a plain error from any of them moves nothing:
    /// the renamed column's case, at whichever version the next migration fails. And the ways a file
    /// can contradict that are damage, or, past this build, a newer version's.
    #[test]
    fn a_plain_error_is_damage_only_when_the_schema_is_not_the_one_dibs_writes_at_its_version() {
        let dir = TempDir::new().unwrap();
        let mut made = 0;
        let mut at_version = |v: u32| {
            made += 1;
            let db = dir.path().join(format!("{made}-v{v}.db"));
            let conn = Connection::open(&db).unwrap();
            assert!(migrations::migrate_to(&conn, v).unwrap(), "version {v} is one a migration ends at");
            assert_eq!(migrations::current_version(&conn).unwrap(), v);
            (db, conn)
        };

        for v in 1..=LATEST_VERSION {
            let (db, conn) = at_version(v);
            drop(conn);
            assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Other, "Dibs's own schema at version {v}");
            // And that history brought up to date by the real runner, as every upgrade brings one:
            // the schema an upgrade leaves is the one a new history gets.
            drop(Store::open(&db).unwrap());
            assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Other, "a history upgraded from version {v}");
        }

        // One object's text changed.
        let (db, conn) = at_version(LATEST_VERSION);
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master SET sql = replace(sql, 'content_rowid', 'conpent_rowid') WHERE name = 'notes_fts';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "a changed text");

        // An object Dibs never makes, or one it makes gone.
        let (db, conn) = at_version(LATEST_VERSION);
        conn.execute_batch("CREATE INDEX not_dibs ON clips(kind);").unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "an extra index");
        let (db, conn) = at_version(LATEST_VERSION);
        conn.execute_batch("DROP INDEX idx_clips_deleted_at;").unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "a missing index");

        // The header's version out of step with the schema it describes: 9, which every release
        // before 0.4.0 left, under this build's schema. Not `LATEST_VERSION - 1`: 11 adds nothing to
        // the schema 10's final text makes (it is that text again, for histories a pre-release build
        // left at 10 with less of it — `migrations.rs`), so 10 under it is a schema Dibs wrote; and
        // 13 rewrites rows, not the schema, so 12 under 13's is one too.
        let (db, conn) = at_version(LATEST_VERSION);
        conn.pragma_update(None, "user_version", 9).unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "a version behind its schema");

        // Past this build: a newer version's schema, which this one cannot judge and never moves.
        let (db, conn) = at_version(LATEST_VERSION);
        conn.pragma_update(None, "user_version", LATEST_VERSION + 1).unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::NewerSchema);

        // Version 0 is every SQLite file's, and no claim that Dibs wrote what is in it.
        let (db, conn) = at_version(LATEST_VERSION);
        conn.pragma_update(None, "user_version", 0).unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Other, "version 0");

        // Only a plain error gets the second look: every other verdict is the code's.
        for cause in [FailureCause::Busy, FailureCause::ReadOnly, FailureCause::Io, FailureCause::NewerSchema] {
            assert_eq!(cause_of(cause, &db), cause);
        }
    }

    /// `path` as a pre-release build that ran `text` as migration 10 left it — 1–9 as they shipped,
    /// `text`, `user_version = 10` — in WAL, holding one clip.
    fn left_at_10(path: &Path, text: &str) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        assert!(migrations::migrate_to(&conn, 9).unwrap());
        conn.execute_batch(text).unwrap();
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
             VALUES ('01', 'text', 'h1', 'kept', '2026-10-28T10:00:00Z', '2026-10-28T10:00:00Z')",
            [],
        )
        .unwrap();
        conn
    }

    /// Migration 10 had three texts before 0.4.0 shipped, and pre-release builds left each on Macs at
    /// `user_version = 10` (`migrations::PRERELEASE_10`). Every one is a schema Dibs wrote, so a plain
    /// error from one — a repair that cannot finish — moves nothing. Text at 10 that no build wrote is
    /// still damage: an object none made, one changed, and one text's tables with another's census.
    #[test]
    fn every_schema_a_pre_release_build_left_at_10_is_dibs_and_no_other_text_there_is() {
        let dir = TempDir::new().unwrap();
        let mut made = 0;
        let mut at_10_as = |text: &str| {
            made += 1;
            let db = dir.path().join(format!("{made}.db"));
            let conn = left_at_10(&db, text);
            (db, conn)
        };

        for (commit, text) in migrations::PRERELEASE_10 {
            let (db, conn) = at_10_as(text);
            drop(conn);
            assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Other, "{commit}'s schema at 10");
            // And brought up to date by this build: Dibs's own at the latest version.
            drop(Store::open(&db).unwrap());
            assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Other, "repaired from {commit}'s");
        }

        let (sync_only, boards_without_census) = (migrations::PRERELEASE_10[0].1, migrations::PRERELEASE_10[1].1);
        let (db, conn) = at_10_as(boards_without_census);
        conn.execute_batch("CREATE INDEX not_dibs ON clips(kind);").unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "an index no build made");

        let (db, conn) = at_10_as(sync_only);
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master SET sql = replace(sql, 'sealed  BLOB NOT NULL', 'sealed  BLOB')
              WHERE name = 'sync_outbox';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "a sync table's text changed");

        let (db, conn) = at_10_as(boards_without_census);
        conn.execute_batch("CREATE TABLE board_census (id INTEGER PRIMARY KEY CHECK (id = 1), rows INTEGER NOT NULL, cost INTEGER NOT NULL);")
            .unwrap();
        drop(conn);
        assert_eq!(cause_of(FailureCause::Other, &db), FailureCause::Corrupt, "half of one text, half of another");
    }

    /// The marker an earlier build left beside a history a pre-release build had left at 10: the
    /// first copy met no `board_census` — a plain error, on a schema that build did not know — and it
    /// marked the history as damaged, to be moved aside at the next launch. That launch is this build's,
    /// which knows the schema as one Dibs wrote: the marker's one claim is false, so it is withdrawn,
    /// and the history opened and repaired. The same marker beside a schema no build wrote, and a marker
    /// for any other damage, are still acted on.
    ///
    /// In this build's words only. r040 wrote the same verdict under the name before 0.5.1, and the
    /// first launch of 0.5.0 consumed every marker it left (`integrity::is_the_schema_verdict` says
    /// why), so recognising those words went with the upgrade path from 0.4.1 (the 0.5.1 design,
    /// decision 2). What this still catches is a withdrawal that stops recognising its own words.
    #[test]
    fn a_marker_saying_a_schema_this_build_knows_was_not_dibs_is_withdrawn_and_the_history_kept() {
        let reason = format!("a query: no such table: board_census{}", integrity::ON_A_SCHEMA_NOT_DIBS);
        let marked = |dir: &Path, text: &str, extra: &str, reason: &str| -> PathBuf {
            let db = dir.join("dibs.db");
            left_at_10(&db, text).execute_batch(extra).unwrap();
            fs::write(integrity::marker_path(&db), format!("2026-10-29T18:00:00Z\n{reason}\n")).unwrap();
            db
        };

        for (commit, text) in migrations::PRERELEASE_10 {
            let dir = TempDir::new().unwrap();
            let db = marked(dir.path(), text, "", &reason);
            let store = open_or_recover(&db).unwrap();
            assert!(store.recovery().is_none(), "{commit}: moved aside on a verdict this build does not share");
            assert!(quarantines(dir.path()).is_empty(), "{commit}: {:?}", quarantines(dir.path()));
            assert!(!integrity::marker_path(&db).exists(), "{commit}: left to move it aside at the next launch");
            assert_eq!(previews(&store), ["kept"], "{commit}");
            assert_eq!(migrations::current_version(&store.conn()).unwrap(), LATEST_VERSION, "{commit}: repaired");
            drop(store);
            let next = open_or_recover(&db).unwrap();
            assert!(next.recovery().is_none(), "{commit}: the next launch moved it aside");
        }

        // Beside a schema no build wrote, the same marker is still the verdict.
        let dir = TempDir::new().unwrap();
        let db = marked(dir.path(), migrations::PRERELEASE_10[0].1, "CREATE INDEX not_dibs ON clips(kind);", &reason);
        assert!(open_or_recover(&db).unwrap().recovery().is_some(), "a schema no build wrote, marked, was kept");

        // And a marker for damage the daily check found is acted on, whatever the schema.
        let dir = TempDir::new().unwrap();
        let checked = "the daily check: *** in database main ***\nTree 12 page 3 cell 0: invalid page number 9999";
        let db = marked(dir.path(), migrations::PRERELEASE_10[1].1, "", checked);
        assert!(open_or_recover(&db).unwrap().recovery().is_some(), "a marker for damage the check found was ignored");
    }

    /// A history a newer version of Dibs has migrated, opened by this older build — the update waiter's
    /// fallback, an older `DIBS_VERSION`, a lagging tap, a worktree build sharing the data
    /// directory. `apply` used to skip every migration "already applied" and open it for
    /// writing. Now it is refused before any pragma writes, with a cause of its own that never
    /// reaches the quarantine path, and the file is left byte for byte as the newer build left it.
    #[test]
    fn a_database_from_a_newer_dibs_is_refused_and_left_byte_for_byte_as_it_was() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "copied under the newer build");
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", LATEST_VERSION + 1).unwrap();
        drop(conn);
        let before = fs::read(&db).unwrap();

        let err = open_or_recover(&db).err().expect("an older build must not open a newer schema");

        match &err {
            StoreError::Unavailable { cause, source, .. } => {
                assert_eq!(*cause, FailureCause::NewerSchema, "{err}");
                assert!(
                    matches!(**source, StoreError::NewerSchema { found, supported, .. }
                        if found == LATEST_VERSION + 1 && supported == LATEST_VERSION),
                    "{source}"
                );
            }
            other => panic!("expected an Unavailable error, got {other}"),
        }
        assert!(err.to_string().contains("newer"), "the message says why: {err}");
        assert!(quarantines(dir.path()).is_empty(), "a newer schema is not damage");
        assert_eq!(fs::read(&db).unwrap(), before, "the file was written to");
        let reopened = Connection::open(&db).unwrap();
        assert_eq!(migrations::current_version(&reopened).unwrap(), LATEST_VERSION + 1);
        let rows: i64 = reopened.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the newer build's history is all still there");
    }

    /// The second-resolution stamp is not unique, and the case is real: a corrupt
    /// database whose replacement is also corrupt lands here inside one second.
    /// Colliding would mean the first quarantine is overwritten — a delete by
    /// another name, in the module whose whole promise is that it never deletes.
    #[test]
    fn two_quarantines_in_the_same_second_do_not_collide() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let frozen = at(1_800_000_000);

        seed(&db, "first loss");
        smash(&db, 0, 64);
        let first = open_or_recover_at(&db, frozen).unwrap();
        let first_path = first.recovery().unwrap().quarantined_path.clone();
        drop(first);

        smash(&db, 0, 64);
        let second = open_or_recover_at(&db, frozen).unwrap();
        let second_path = second.recovery().unwrap().quarantined_path.clone();

        assert_ne!(first_path, second_path);
        assert!(second_path.ends_with("-2"), "the collision suffix must sort beside it: {second_path}");
        assert_eq!(quarantines(dir.path()).len(), 2, "both files must still exist");
    }

    /// `-wal` holds committed transactions and `-journal` holds pages waiting to be
    /// rolled back. Leaving either beside a *new* database is how one corrupt file
    /// reaches into its replacement, and leaving them behind at all would strand the
    /// data `sqlite3 .recover` needs.
    #[test]
    fn the_wal_shm_and_journal_files_move_with_the_database_they_belong_to() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        fs::write(&db, b"main").unwrap();
        for (suffix, body) in [("-wal", b"wal!"), ("-shm", b"shm!"), ("-journal", b"jrn!")] {
            fs::write(sidecar(&db, suffix), body).unwrap();
        }

        let target = quarantine(&db, at(1_800_000_000)).unwrap();

        assert_eq!(target.file_name().unwrap(), "dibs.db.corrupt-2027-01-15T08:00:00Z");
        assert_eq!(fs::read(&target).unwrap(), b"main");
        for (suffix, body) in [("-wal", b"wal!"), ("-shm", b"shm!"), ("-journal", b"jrn!")] {
            let moved = sidecar(&target, suffix);
            assert_eq!(fs::read(&moved).unwrap(), body, "{suffix} must move with its database");
            assert!(!sidecar(&db, suffix).exists(), "{suffix} must not be left behind");
        }
        assert!(!db.exists());
    }

    /// If any part of the move fails, none of it may stand. A database left without
    /// its `-wal`, or a `-wal` left without its database, is worse than either file
    /// staying put.
    #[test]
    fn a_quarantine_that_cannot_move_every_file_puts_them_all_back() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        fs::write(&db, b"main").unwrap();
        fs::write(sidecar(&db, "-wal"), b"wal!").unwrap();

        // A non-empty directory where the `-wal` has to land. `rename` of a file
        // onto a directory cannot succeed, which is the failure this exercises.
        let target = dir.path().join("occupied");
        fs::create_dir(sidecar(&target, "-wal")).unwrap();
        fs::write(sidecar(&target, "-wal").join("in the way"), b"x").unwrap();

        let err = quarantine_to(&db, &target).expect_err("the sidecar cannot be moved");

        assert!(err.raw_os_error().is_some(), "expected an OS error, got {err}");
        assert_eq!(fs::read(&db).unwrap(), b"main", "the database must be back");
        assert_eq!(fs::read(sidecar(&db, "-wal")).unwrap(), b"wal!", "and so must its wal");
        assert!(!target.exists(), "and nothing may be left at the target");
    }

    /// The classifier is the whole safety argument, so every code it acts on is
    /// pinned by name. Built from `ffi::Error` rather than by provoking SQLite,
    /// because the point is the mapping, not the provocation — and because a
    /// message-text match would pass this test and still be wrong.
    #[test]
    fn every_result_code_maps_to_the_cause_that_decides_its_fate() {
        use rusqlite::ffi;

        let cause_of = |code: std::os::raw::c_int| {
            classify(&StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                ffi::Error::new(code),
                Some("prose that must not be matched on".into()),
            )))
        };

        // The only two codes that move a file.
        assert_eq!(cause_of(ffi::SQLITE_CORRUPT), FailureCause::Corrupt);
        assert_eq!(cause_of(ffi::SQLITE_NOTADB), FailureCause::Corrupt);

        // Everything Tinycast's open path treats identically to corruption.
        assert_eq!(cause_of(ffi::SQLITE_BUSY), FailureCause::Busy);
        assert_eq!(cause_of(ffi::SQLITE_LOCKED), FailureCause::Busy);
        assert_eq!(cause_of(ffi::SQLITE_READONLY), FailureCause::ReadOnly);
        assert_eq!(cause_of(ffi::SQLITE_PERM), FailureCause::ReadOnly);
        assert_eq!(cause_of(ffi::SQLITE_FULL), FailureCause::DiskFull);
        assert_eq!(cause_of(ffi::SQLITE_CANTOPEN), FailureCause::CannotOpen);
        assert_eq!(cause_of(ffi::SQLITE_IOERR), FailureCause::Io);
        // A short read is a truncated *read*, not a damaged file: the device
        // failed, and a flaky disk must not cost anyone their history.
        assert_eq!(cause_of(ffi::SQLITE_IOERR_SHORT_READ), FailureCause::Io);
        // "no such column" — the renamed-column disaster, which must land in the
        // bucket that never moves a file.
        assert_eq!(cause_of(ffi::SQLITE_ERROR), FailureCause::Other);
        assert_eq!(cause_of(ffi::SQLITE_CONSTRAINT), FailureCause::Other);

        for cause in [FailureCause::Corrupt, FailureCause::Busy, FailureCause::Other] {
            assert!(!cause.remedy().is_empty(), "{cause} needs an answer to 'and then what?'");
        }
    }

    /// An error that never reached SQLite says nothing about the bytes on disk, so
    /// it may not be evidence for moving them.
    #[test]
    fn an_error_that_is_not_a_sqlite_failure_is_never_corruption() {
        assert_eq!(
            classify(&StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows)),
            FailureCause::Other
        );
        assert_eq!(
            classify(&StoreError::Io(io::Error::new(io::ErrorKind::NotFound, "blob gone"))),
            FailureCause::Io
        );
        // Reached only through the deep check, and it is the one verdict of our own
        // that counts as corruption.
        assert_eq!(
            classify(&StoreError::IntegrityCheckFailed {
                path: PathBuf::from("dibs.db"),
                report: "Tree 2 page 21: btreeInitPage() returns error code 11".into(),
            }),
            FailureCause::Corrupt
        );
    }

    /// A migration failure is classified by SQLite's code like any other, so real
    /// damage found during a migration is still damage — the protection for the
    /// renamed column is the code, not an exemption for the phase.
    #[test]
    fn a_migration_error_is_classified_by_its_code_and_not_by_being_a_migration() {
        use rusqlite::ffi;

        let migration = |code: std::os::raw::c_int| {
            classify(&StoreError::Migration {
                version: 5,
                source: rusqlite::Error::SqliteFailure(ffi::Error::new(code), None),
            })
        };

        assert_eq!(migration(ffi::SQLITE_ERROR), FailureCause::Other);
        assert_eq!(migration(ffi::SQLITE_CORRUPT), FailureCause::Corrupt);
    }

    /// A marker whose database is gone — deleted by hand between two launches — or empty
    /// describes no history. Acting on it would move nothing and say "your history could not
    /// be read"; leaving it would move aside the history the launch is about to create.
    #[test]
    fn a_damage_marker_beside_no_history_is_removed_and_nothing_is_moved() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let marker = integrity::marker_path(&db);
        fs::write(&marker, "2026-10-26T12:00:00Z\nthe daily integrity check: row 1 missing\n").unwrap();

        let store = open_or_recover(&db).unwrap();

        assert!(store.recovery().is_none(), "there was no history to move aside");
        assert!(quarantines(dir.path()).is_empty());
        assert!(!marker.exists(), "the next launch would move the new history aside");
        drop(store);
        assert!(open_or_recover(&db).unwrap().recovery().is_none());
    }

    /// The size gate has to be a skip, not a failure: the user with the 10 GB
    /// database is the one who can least afford to be locked out of it.
    #[test]
    fn a_database_over_the_deep_check_budget_is_opened_without_being_checked() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        seed(&db, "too big to check");

        let conn = Connection::open(&db).unwrap();
        // Cheaper than writing 64 MiB: ask the question the gate asks, with the
        // answer forced. `verify_integrity` reads the size off the path, so a
        // sparse file of the right length is a faithful stand-in.
        let padded = dir.path().join("padded.db");
        fs::copy(&db, &padded).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&padded)
            .unwrap()
            .set_len(DEEP_CHECK_MAX_BYTES + 1)
            .unwrap();
        assert!(
            verify_integrity(&conn, &padded).is_ok(),
            "over the budget, the check must be skipped rather than run or failed"
        );
        // And under it, the same connection is checked for real.
        assert!(verify_integrity(&conn, &db).is_ok());
    }
}
