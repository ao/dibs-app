//! The bridge from 0.5.0: the one place 0.5.1's code may name the identifiers it moves from.
//!
//! 0.5.1 takes the last earlier name out of Dibs's identity — the bundle id `dev.magpie.app`
//! becomes `com.ataiva.dibs`, and the Keychain service and the history's file name go with it — and
//! each one-time move has to name what it moves from. Every such name lives in this file, with
//! everything else 0.5.1 needs one for, so that 0.5.2 deletes one file and the name check
//! (`scripts/check-name.mjs`) then refuses every name it held. Scattered through the tree, an old
//! name left behind by the deletion would read as deliberate, and stay
//! (`docs/superpowers/specs/2026-12-08-dibs-0-5-1-one-name-design.md`, "The bridge").
//!
//! ## A 0.5.0 still running
//!
//! 0.5.0 and 0.5.1 open the same history in the same folder, but to the single-instance plugin they
//! are two apps: its socket is named after the bundle id (`instance::socket_path`), so a 0.5.1
//! started while 0.5.0 runs is not handed over to it. Both would run, both would capture, both
//! would write the history — and 0.5.1's launch renames what 0.5.0 still has open.
//!
//! So before it renames anything, a launch looks for a 0.5.0 among this user's processes: one whose
//! bundle's `Info.plist` says [`OLD_BUNDLE_ID`]. Not its name or its path, which 0.5.0 and 0.5.1
//! share (`/Applications/Dibs.app`). If there is one, the launch puts up a notice that says how to
//! quit it, and goes on as soon as it has quit ([`wait_out_old_copies`]); one still running after
//! [`PATIENCE`] stops the launch with an alert that says nothing was changed
//! ([`still_running_alert`]). A launch with no 0.5.0 running shows nothing, and costs one listing
//! of the processes.
//!
//! ## The history's new name
//!
//! 0.5.0's history is [`OLD_HISTORY`]; 0.5.1's is `dibs.db` (`store::HISTORY_FILE`). The launch
//! renames it in place, with everything SQLite and Dibs name after it — the `-wal` and `-shm`, the
//! copies taken before a migration, a history moved aside as damaged — before anything opens a
//! file in the folder ([`before_open`]). `rename(2)` keeps the file's device, inode and birth time,
//! so Find by meaning's vectors, bound to those (`recall::history_identity`), stay bound to it.
//!
//! Each way the rename could lose a write, and what is done about it:
//! - **A 0.5.0 with the history open** would go on writing files no longer called what it opened.
//!   So nothing is renamed while one runs, as above — and while anything else has the history
//!   open, which SQLite itself says ([`checkpoint`] is refused its lock): a 0.5.0 whose bundle was
//!   replaced in place now says the new id, and the scan cannot see it.
//! - **A log still holding committed writes**, from a 0.5.0 killed or crashed: SQLite reads a log
//!   only by its database's name, so it is folded into the file first ([`checkpoint`]), and if it
//!   cannot be, it is renamed with it.
//! - **A rename cut short**: the history itself is renamed last, so a launch that finds
//!   [`OLD_HISTORY`] finishes what the last one began — and opens nothing to do so, because an open
//!   of a history whose log is already `dibs.db-wal` would make it a second, empty one.
//!
//! ## The Keychain's new names
//!
//! 0.5.0 saved the API keys under the service `dev.magpie.app` and the sync key under
//! `dev.magpie.app.sync`; 0.5.1 reads them under the bundle id's, `secrets::SERVICE` and
//! `sync::KEYCHAIN_SERVICE` ([`OLD_KEYCHAIN`]). Next, after the history's rename, the launch moves
//! each key ([`move_keychain`]): read, written under the new name, read back and compared, and only
//! then deleted from the old. A lost key is the failure this exists to prevent, so each way the
//! move could lose one is met before it can:
//! - **macOS will not give the key up** (the user chose Deny, or the keychain is locked): nothing is
//!   written or deleted, the key stays under the old name, and the launch says so on screen and
//!   asks again at the next ([`keychain_alert`]).
//! - **The copy is not the key**: it is deleted, the original kept, and that is said too.
//! - **A move cut short** after its copy was checked leaves the key under both names. The check is
//!   recorded ([`KEYCHAIN_MOVED`], names only) before the original is deleted, so the next launch
//!   removes the original without reading it again, which would be a second prompt.
//! - **A key under both names with no such record** — a bad copy that could not be taken away, or
//!   a key saved under the new name since — is never taken for a copy: the two are read and
//!   compared. The same key, and the original goes; a different one, or one that will not be read,
//!   and the original is kept and said (`Outcome::KeptBeside`).
//!
//! macOS asks once per key, because the item's access list names 0.5.0's certificate. Only a folder
//! 0.5.0 used ([`USED_BY_0_5_0`]) makes the move due, so a launch with no 0.5.0 behind it — a new
//! install, the release's smoke launch — asks the Keychain nothing.
//!
//! ## The links' old scheme
//!
//! 0.5.0 wrote its links to a clip, a note and an attached file in [`OLD_LINK_SCHEME`]; 0.5.1
//! writes `crate::links`'s. The history's migration 13 rewrites the stored ones, in the same
//! transaction as every other migration (`store::migrations`) — but never a clip's own text, which
//! is the clip's identity. So a 0.5.0 answer kept as a clip still cites in the old scheme, and the
//! provider gate, which refuses a request carrying a hidden clip's text, still reads those links
//! ([`clips_cited_in_0_5_0_links`], from `ai::provider::CompletionRequest::clip_references`).
//! Nothing else does: the web view draws an old link as text, and the hide's sweep and a turn's
//! sources read only the new one.
//!
//! **Before 0.5.2 deletes this file, that reader must be replaced** — say, by a table of the clips
//! each clip's text cites, filled by a migration — or the gate regresses: attaching a 0.5.0 answer
//! kept as a clip would send the text of the hidden clip it quotes.
//!
//! ## The vault's old private key
//!
//! A vault note marked private with the frontmatter key 0.4.1 documented ([`OLD_PRIVATE_LINE`]),
//! which 0.5.0 still read beside `dibs`, is still private (`vault::privacy::is_private`). The note
//! is the user's own file, in their own vault, which no launch rewrites; reading only `dibs` would
//! send each such note to an AI provider with nothing on screen to say so (AGENTS.md §1.4).
//!
//! **Before 0.5.2 deletes this file, that key must move somewhere that stays**, or the same
//! regression ships with the deletion.

use crate::{instance, startup};
use std::fmt::Debug;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The bundle id 0.5.0 shipped under, as every release before it did.
pub const OLD_BUNDLE_ID: &str = "dev.magpie.app";

/// CFBundleIdentifier of the bundle at `app` (XML or binary Info.plist), via the `plist` crate.
///
/// The launcher's reader (`actions::apps::bundle_identifier`): a bounded read of a regular file,
/// and `None` for an `Info.plist` that is a link, oversized, unreadable or names no id. This runs on
/// the bundle of every process of this user's that is in one, and a second reader would be a second
/// set of rules for the same untrusted file.
pub fn bundle_identifier(app: &Path) -> Option<String> {
    crate::actions::apps::bundle_identifier(app)
}

/// Every (pid, executable) of this user's processes. macOS: libc `proc_listallpids` + `proc_pidpath`;
/// Linux: `/proc/<pid>/exe`. Canonical paths.
///
/// This user's only: another account's 0.5.0 (fast user switching) writes its own history, and a
/// launch that waited on it would wait out the whole [`PATIENCE`] and then refuse for nothing. On
/// the Mac, a process is kept when `instance::process_owner` says it is running and its user is
/// this one. A process that cannot be read — gone, a zombie, or an executable whose path no longer
/// resolves — is skipped.
#[cfg(target_os = "macos")]
pub fn running_processes() -> Vec<(u32, PathBuf)> {
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    all_pids()
        .into_iter()
        .filter(|&pid| instance::process_owner(pid) == Some(me))
        .filter_map(|pid| Some((pid, std::fs::canonicalize(executable_of(pid)?).ok()?)))
        .collect()
}

/// [`running_processes`] where `/proc` says it: each numbered directory this user owns, and the
/// executable its `exe` link names. A zombie's link reads as nothing, so it is skipped.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn running_processes() -> Vec<(u32, PathBuf)> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            if entry.metadata().ok()?.uid() != me {
                return None;
            }
            Some((pid, std::fs::canonicalize(entry.path().join("exe")).ok()?))
        })
        .collect()
}

/// Every pid on the Mac: `proc_listallpids` once with no buffer for the count, then into one with
/// room for the processes started in between.
#[cfg(target_os = "macos")]
fn all_pids() -> Vec<u32> {
    // SAFETY: a null buffer of no bytes asks for the count, and nothing is written.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids: Vec<libc::c_int> = vec![0; count as usize + 64];
    let Ok(bytes) = libc::c_int::try_from(pids.len() * std::mem::size_of::<libc::c_int>()) else {
        return Vec::new();
    };
    // SAFETY: `pids` is `bytes` long, and the call writes at most `bytes`.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Vec::new();
    }
    pids.truncate(got as usize);
    pids.into_iter().filter_map(|pid| u32::try_from(pid).ok()).filter(|&pid| pid > 0).collect()
}

/// The path of `pid`'s executable, as the kernel has it (`proc_pidpath`), or `None`.
#[cfg(target_os = "macos")]
fn executable_of(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is `PROC_PIDPATHINFO_MAXSIZE` bytes, the most `proc_pidpath` writes.
    let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if len <= 0 {
        return None;
    }
    path.truncate(len as usize);
    Some(PathBuf::from(std::ffi::OsString::from_vec(path)))
}

/// The pids among `processes` whose bundle (`instance::bundle_of`) says `OLD_BUNDLE_ID`, less this
/// process's own.
///
/// The bundle's own id, read through `bundle_id_of`, and nothing else: 0.5.0 and 0.5.1 have the
/// same name and, installed, the same path. And never this process: a build that still carried the
/// old id would otherwise find itself, wait out the whole [`PATIENCE`] on every launch, and refuse.
pub fn old_copies(processes: &[(u32, PathBuf)], bundle_id_of: impl Fn(&Path) -> Option<String>) -> Vec<u32> {
    let me = std::process::id();
    processes
        .iter()
        .filter(|(pid, exe)| {
            *pid != me
                && instance::bundle_of(exe).and_then(|bundle| bundle_id_of(&bundle)).as_deref() == Some(OLD_BUNDLE_ID)
        })
        .map(|&(pid, _)| pid)
        .collect()
}

/// `old_copies(&running_processes(), bundle_identifier)`, which leaves this process out.
pub fn old_copies_now() -> Vec<u32> {
    old_copies(&running_processes(), bundle_identifier)
}

/// How often a launch looks again for a running 0.5.0, and how long it waits before it stops.
#[derive(Clone, Copy)]
pub struct Patience {
    pub recheck: Duration,
    pub give_up_after: Duration,
}

/// Twice a second, so the launch goes on within half a second of 0.5.0's quit, for a listing that
/// costs milliseconds. Five minutes: time to read the notice, find 0.5.0's icon in the menu bar
/// and quit it, with room to spare; a copy still running after that is not being quit, and the
/// launch says so rather than waiting on with nobody watching.
pub const PATIENCE: Patience = Patience { recheck: Duration::from_millis(500), give_up_after: Duration::from_secs(300) };

// The notice closes itself after `GIVE_UP_AFTER_SECS`; one that closed first would leave the rest
// of the wait looking like a launch that did nothing (AGENTS.md §1.1).
const _: () = assert!(PATIENCE.give_up_after.as_secs() <= startup::GIVE_UP_AFTER_SECS as u64);

/// Ok once `find` returns nothing; Err(the last found) after `give_up_after`. Puts
/// `waiting_notice()` up through `startup::with_notice` only if the first `find` is non-empty.
///
/// What `find` returns is the pids of the running 0.5.0s ([`old_copies_now`]), or, for the launch's
/// rename, each `Holder` of the history; the wait logs them, and says only "still running".
pub fn wait_out_old_copies<T: Debug>(find: impl Fn() -> Vec<T>, patience: Patience) -> Result<(), Vec<T>> {
    wait_out_noticed(find, patience, |wait| startup::with_notice(&waiting_notice(), wait))
}

/// The wait for 0.5.0 to quit, handed to what puts the notice up around it.
type Waiting<'a, T> = &'a mut dyn FnMut() -> Result<(), Vec<T>>;

/// [`wait_out_old_copies`] with the notice given, as `startup::noticed_if_upgrading` has it, so a
/// test can count the notices and never puts a real one on screen. `noticed` runs the wait it is
/// handed; it is called at most once, and only when the first `find` found a 0.5.0.
fn wait_out_noticed<T: Debug>(
    find: impl Fn() -> Vec<T>,
    patience: Patience,
    noticed: impl FnOnce(Waiting<'_, T>) -> Result<(), Vec<T>>,
) -> Result<(), Vec<T>> {
    let started = Instant::now();
    let first = find();
    if first.is_empty() {
        return Ok(());
    }
    tracing::warn!(found = ?first, "Dibs 0.5.0 is still running: waiting for it to quit");
    noticed(&mut || loop {
        std::thread::sleep(patience.recheck);
        let now = find();
        if now.is_empty() {
            return Ok(());
        }
        if started.elapsed() >= patience.give_up_after {
            tracing::warn!(found = ?now, "Dibs 0.5.0 is still running after {:?}", patience.give_up_after);
            return Err(now);
        }
    })
}

/// What a launch shows while a 0.5.0 runs: which copy, and the one thing to do about it.
pub fn waiting_notice() -> startup::Alert {
    startup::Alert {
        title: STILL_RUNNING.into(),
        message: "Quit it from its icon in the menu bar (Quit Dibs). This copy goes on as soon as it has quit.".into(),
        reveal: None,
    }
}

/// What a launch says when the 0.5.0 it waited on never quit: for the person, so it says that
/// nothing of theirs was touched, and no pids. It is only built here: the caller logs, as
/// `startup::refuse` does, and the wait has already logged the pids it gave up on.
pub fn still_running_alert() -> startup::Alert {
    startup::Alert {
        title: STILL_RUNNING.into(),
        message: "This copy of Dibs cannot start while it runs: both would write your history. Quit it from its \
                  icon in the menu bar (Quit Dibs), then open Dibs again. Nothing was changed."
            .into(),
        reveal: None,
    }
}

/// The title of the notice and of the alert that ends it.
const STILL_RUNNING: &str = "Dibs 0.5.0 is still running";

// ── The history's new name ─────────────────────────────────────────────────────────────────────

/// The history's file name in 0.5.0, as in every release before it.
pub const OLD_HISTORY: &str = "magpie.db";

/// What the launch does with the history in its folder, decided from the folder's names alone
/// ([`plan_rename`]).
#[derive(Debug, PartialEq, Eq)]
pub enum RenamePlan {
    /// No [`OLD_HISTORY`]: a new install's folder, or one renamed already.
    Nothing,
    /// (from, to) file names; every sidecar, backup and quarantine first, `magpie.db` last.
    Rename(Vec<(String, String)>),
    /// `magpie.db` and `dibs.db` are both there: 0.5.0 ran again after 0.5.1. Rename nothing.
    BesideOld,
    /// A `dibs.db…` target is already taken (two logs for one history). Open nothing.
    Refuse(String),
}

/// The plan for a folder holding `names`.
///
/// The history's files are [`OLD_HISTORY`] and every name that is it followed by `-` or `.`:
/// SQLite's `-wal`, `-shm` and `-journal`, the damage marker (`-damaged`), the copies taken before
/// a migration (`.pre-v<N>`, and the `.partial` one a killed migration leaves), the histories moved
/// aside as damaged (`.corrupt-…`, each with its own sidecars). Each becomes `dibs.db` with the same
/// ending, and nothing else is touched. A file of the old history's with no [`OLD_HISTORY`] beside
/// it is left alone: a log renamed onto `dibs.db` from beside another file would be replayed into
/// a history that is not its own.
///
/// [`OLD_HISTORY`] last, because its rename is the commit: before it, the next launch still finds
/// it and finishes; after it, there is nothing left to do. Sorted, so every launch makes the same
/// plan from the same folder.
pub fn plan_rename(names: &[String]) -> RenamePlan {
    let new = crate::store::HISTORY_FILE;
    if !names.iter().any(|name| name == OLD_HISTORY) {
        return RenamePlan::Nothing;
    }
    if names.iter().any(|name| name == new) {
        return RenamePlan::BesideOld;
    }
    let mut renames: Vec<(String, String)> = names
        .iter()
        .filter_map(|name| {
            let ending = name.strip_prefix(OLD_HISTORY)?;
            (ending.starts_with('-') || ending.starts_with('.')).then(|| (name.clone(), format!("{new}{ending}")))
        })
        .collect();
    renames.sort();
    if let Some((_, taken)) = renames.iter().find(|(_, to)| names.contains(to)) {
        return RenamePlan::Refuse(taken.clone());
    }
    renames.push((OLD_HISTORY.to_owned(), new.to_owned()));
    RenamePlan::Rename(renames)
}

/// `PRAGMA wal_checkpoint(TRUNCATE)` on a plain rusqlite connection (no Store, no migration), then
/// close: the log beside `db` folded into it, under SQLite's exclusive lock on the file — which is
/// also the check that nothing else has the history open.
///
/// `locking_mode = EXCLUSIVE`, set before the first read: a history in WAL mode opened so takes the
/// file's exclusive lock, and every other connection to it holds a shared one for as long as it is
/// open (it is how SQLite's last connection knows it is the last, in `sqlite3WalClose`). So a
/// refusal is another process with the history open, and comes before anything is written
/// (`is_held`); and while the lock is held, nothing else can open the history. A connection in
/// that mode keeps the log's index in its own memory, not in the `-shm`: it trusts no `-shm` a crash
/// left and leaves it unread, for the next connection to find no other process on and start
/// afresh. Its close removes the log it has folded in, as the last connection's close does.
///
/// Given no log, SQLite would make one, so [`before_open`] calls this only where there is one.
pub fn checkpoint(db: &Path) -> rusqlite::Result<()> {
    use rusqlite::{ffi, Connection, OpenFlags};
    // Never `SQLITE_OPEN_CREATE`: a history gone since the listing is not begun again, empty.
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    // Refused at once: the launch's wait asks again, with its notice up (`PATIENCE`).
    conn.busy_timeout(Duration::ZERO)?;
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    // The first read, which takes the lock or is refused it.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get::<_, i64>(0))?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err(rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_BUSY),
            Some("the log could not be folded in whole".into()),
        ));
    }
    conn.close().map_err(|(_, e)| e)
}

/// Whether SQLite's refusal says something else has the history open: busy or locked, or a lock it
/// could not take, or a locking protocol it could not follow. Never read as "nothing has it": the
/// rename would then be made under whatever does.
fn is_held(e: &rusqlite::Error) -> bool {
    use rusqlite::{ffi, ErrorCode};
    let rusqlite::Error::SqliteFailure(failure, _) = e else {
        return false;
    };
    matches!(failure.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::FileLockingProtocolFailed)
        || [ffi::SQLITE_IOERR_LOCK, ffi::SQLITE_IOERR_RDLOCK, ffi::SQLITE_IOERR_CHECKRESERVEDLOCK]
            .contains(&failure.extended_code)
}

/// What has the history open, so that renaming it now could lose a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    /// A 0.5.0, found by its bundle id ([`old_copies`]).
    OldCopy(u32),
    /// A connection SQLite says has it open that the scan did not find: most likely a 0.5.0 whose
    /// bundle was replaced in place, which now says the new id.
    Unseen,
}

/// The holders of the history in `dir`: the 0.5.0s `find_old_copies` finds, and failing those, a
/// refusal of the fold of its log ([`checkpoint`]) — a holder the scan cannot see.
///
/// Only where the log is there: a 0.5.0 has its history open in WAL mode, which keeps a log beside
/// it for as long as it is open, and an open of a history without one would make one. A fold that
/// fails for any other reason is logged, and the log is renamed with its history.
fn holders(dir: &Path, find_old_copies: &impl Fn() -> Vec<u32>) -> Vec<Holder> {
    let running: Vec<Holder> = find_old_copies().into_iter().map(Holder::OldCopy).collect();
    if !running.is_empty() {
        return running;
    }
    let log = dir.join(format!("{OLD_HISTORY}-wal"));
    if log.symlink_metadata().is_err() {
        return Vec::new();
    }
    match checkpoint(&dir.join(OLD_HISTORY)) {
        Ok(()) => Vec::new(),
        Err(e) if is_held(&e) => vec![Holder::Unseen],
        Err(e) => {
            tracing::warn!("could not fold {} into its history ({e}); it is renamed with it", log.display());
            Vec::new()
        }
    }
}

/// The renaming half alone: each pair with `files::ops::rename_no_replace`, in order, then the
/// folder fsynced. Never over a file: a name taken since the plan was made fails its rename, and the
/// error names the pair.
///
/// The folder is flushed before the last rename too, the history's own: a power cut may then leave
/// the history's other files renamed without it, which the next launch finishes, but never the
/// history renamed without its log, which no launch could tell from a history that had none.
pub fn apply_renames(dir: &Path, renames: &[(String, String)]) -> io::Result<usize> {
    let rename = |(from, to): &(String, String)| {
        crate::files::ops::rename_no_replace(&dir.join(from), &dir.join(to))
            .map_err(|e| io::Error::new(e.kind(), format!("could not rename {from} to {to}: {e}")))
    };
    let Some((last, before_it)) = renames.split_last() else {
        return Ok(0);
    };
    for pair in before_it {
        rename(pair)?;
    }
    if !before_it.is_empty() {
        flush_folder(dir);
    }
    rename(last)?;
    flush_folder(dir);
    Ok(renames.len())
}

/// `fsync` of `dir`, so the renames in it reach the disk. Logged, never fatal: the renames are made
/// either way, and the next launch finishes what a power cut undid.
fn flush_folder(dir: &Path) {
    if let Err(e) = std::fs::File::open(dir).and_then(|folder| folder.sync_all()) {
        tracing::warn!("could not flush {} after renaming the history in it: {e}", dir.display());
    }
}

/// What [`before_open`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    /// There was no 0.5.0 history to rename.
    Nothing,
    /// The history is `dibs.db` now: this many files were renamed.
    Renamed { files: usize },
    /// `dibs.db` opens, and beside it, unread, is the history at this path, which 0.5.0 began after
    /// 0.5.1 had renamed its own ([`beside_old_alert`]).
    BesideOld(PathBuf),
}

/// Before anything opens a file in `dir`: 0.5.0's history becomes `dibs.db`, as the module docs
/// say, once nothing has it open — `find_old_copies` (`old_copies_now`) finds no 0.5.0, and SQLite
/// lets the fold of its log take the file ([`checkpoint`]). The wait is [`wait_out_old_copies`]'s,
/// with its notice, and one it gives up is [`still_running_alert`].
///
/// A folder with nothing to rename returns at once: a new install's, and every launch's after the
/// one that renamed, lists no processes, waits for nothing and opens nothing. `Err` is for
/// `startup::refuse`, and nothing has been opened: the folder could not be read, a name the rename
/// needs is taken, a 0.5.0 never quit, or a rename failed, which the next launch finishes.
pub fn before_open(
    dir: &Path,
    find_old_copies: impl Fn() -> Vec<u32>,
    patience: Patience,
) -> Result<Opened, startup::Alert> {
    open_after(dir, find_old_copies, |holding| wait_out_old_copies(holding, patience))
}

/// [`before_open`] with the wait given, so a test can wait with no notice on screen.
fn open_after(
    dir: &Path,
    find_old_copies: impl Fn() -> Vec<u32>,
    wait: impl FnOnce(&dyn Fn() -> Vec<Holder>) -> Result<(), Vec<Holder>>,
) -> Result<Opened, startup::Alert> {
    let plan = plan_rename(&names_in(dir)?);
    if !matches!(plan, RenamePlan::Rename(_)) {
        return carry_out(dir, plan);
    }
    // The wait has logged what it gave up on; the alert, for the person, names no pids.
    wait(&|| holders(dir, &find_old_copies)).map_err(|_| still_running_alert())?;
    // Listed again, because what is there has changed: a 0.5.0 that quit took its log and `-shm`
    // with it, and the fold took the log.
    carry_out(dir, plan_rename(&names_in(dir)?))
}

/// `plan`, carried out in `dir`.
fn carry_out(dir: &Path, plan: RenamePlan) -> Result<Opened, startup::Alert> {
    match plan {
        RenamePlan::Nothing => Ok(Opened::Nothing),
        RenamePlan::BesideOld => Ok(Opened::BesideOld(dir.join(OLD_HISTORY))),
        RenamePlan::Refuse(taken) => Err(taken_alert(dir, &taken)),
        RenamePlan::Rename(renames) => {
            let files = apply_renames(dir, &renames).map_err(|e| rename_failed_alert(dir, &e))?;
            tracing::info!("the history in {} is {} now: {files} files renamed", dir.display(), crate::store::HISTORY_FILE);
            Ok(Opened::Renamed { files })
        }
    }
}

/// The names in `dir`. One that is not UTF-8 is not the history's, every one of whose names is.
fn names_in(dir: &Path) -> Result<Vec<String>, startup::Alert> {
    std::fs::read_dir(dir)
        .and_then(|entries| entries.map(|entry| entry.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>())
        .map(|names| names.into_iter().filter_map(|name| name.into_string().ok()).collect())
        .map_err(|e| unreadable_alert(dir, &e))
}

/// What a launch says when `dibs.db` is there beside a history 0.5.0 began after it: which one it
/// opened, which it did not, and that nothing was deleted. The button shows the other.
pub fn beside_old_alert(old: &Path) -> startup::Alert {
    let new = crate::store::HISTORY_FILE;
    startup::Alert {
        title: "Two histories in Dibs's folder".into(),
        message: format!(
            "Dibs opened {new}, its history. Beside it is {OLD_HISTORY}, a history Dibs 0.5.0 began after \
             this Mac moved to 0.5.1; Dibs does not show it. Nothing was deleted."
        ),
        reveal: Some(old.to_path_buf()),
    }
}

/// What a launch says when a file of 0.5.0's history would be renamed onto one of `dibs.db`'s that
/// is there already, `taken`. Which of the two holds the history's last writes cannot be told from
/// here, so nothing is opened or changed, and the button shows the one to move.
fn taken_alert(dir: &Path, taken: &str) -> startup::Alert {
    let ending = taken.strip_prefix(crate::store::HISTORY_FILE).unwrap_or_default();
    let old = format!("{OLD_HISTORY}{ending}");
    startup::Alert {
        title: "Dibs can't start".into(),
        message: format!(
            "Dibs's folder holds {OLD_HISTORY}, its history from Dibs 0.5.0, and {old} beside it — and \
             {taken}, the name {old} is to take, is there already. That is two files for one history, \
             and Dibs cannot tell which holds its last clips, so it opened nothing and changed nothing. \
             To open the history as Dibs 0.5.0 last saw it, move {taken} out of the folder and keep it, \
             then open Dibs again."
        ),
        reveal: Some(dir.join(taken)),
    }
}

/// What a launch says when a rename of the history failed half-way: nothing opened, nothing lost,
/// and the next launch finishes.
fn rename_failed_alert(dir: &Path, e: &io::Error) -> startup::Alert {
    startup::Alert {
        title: "Dibs can't start".into(),
        message: format!(
            "Dibs renames its history {} before it opens it, and in {} it {e}, so it opened nothing. \
             Every file of the history is there, some still named {OLD_HISTORY}, and the next launch \
             finishes the rename. Check that you own the folder and can write to it, then open Dibs again.",
            crate::store::HISTORY_FILE,
            dir.display()
        ),
        reveal: Some(dir.to_path_buf()),
    }
}

/// What a launch says when it could not list its folder, and so cannot tell whether 0.5.0's history
/// is there to rename.
fn unreadable_alert(dir: &Path, e: &io::Error) -> startup::Alert {
    startup::Alert {
        title: "Dibs can't start".into(),
        message: format!(
            "Dibs could not read its folder at {} ({e}), so it cannot tell whether its history there still \
             has the name Dibs 0.5.0 gave it, {OLD_HISTORY}. It opened nothing and changed nothing. Check \
             that you own the folder and can read it, then open Dibs again.",
            dir.display()
        ),
        reveal: Some(dir.to_path_buf()),
    }
}

// ── The Keychain's new names ───────────────────────────────────────────────────────────────────

/// (old service, new service). The sync key lives in the login keychain on every build Dibs ships:
/// the synchronizable branch needs `keychain-access-groups`, which a self-signed build cannot have.
pub const OLD_KEYCHAIN: [(&str, &str); 2] =
    [("dev.magpie.app", crate::secrets::SERVICE), ("dev.magpie.app.sync", crate::sync::KEYCHAIN_SERVICE)];

/// The marker 0.5.0 wrote in every folder it used. Its presence is what makes a move due: the
/// release's smoke launch runs under a scratch HOME, has none, and so never puts a prompt up.
pub const USED_BY_0_5_0: &str = ".migrated";

/// In the data folder, while a key is under both names: one `<old service> <account>` line for
/// each copy read back equal to its original, and never a value.
pub const KEYCHAIN_MOVED: &str = ".keychain-moved";

/// The Keychain, as far as the move needs it. `MacKeychain` on the Mac; a fake in the tests.
pub trait OldKeychain {
    /// Attributes only, never a prompt.
    fn accounts(&self, service: &str) -> Result<Vec<String>, String>;
    fn holds(&self, service: &str, account: &str) -> Result<bool, String>;
    /// The one read macOS asks about, for an item whose access list names the old certificate.
    fn read(&self, service: &str, account: &str) -> Result<Option<crate::secrets::ApiKey>, String>;
    fn write(&self, service: &str, account: &str, secret: &crate::secrets::ApiKey) -> Result<(), String>;
    /// By attributes: never read first, as keyring's `delete_credential` does (a second prompt).
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
}

/// What became of one saved key. No variant carries key material: each reason is the Keychain's
/// own message or a sentence of Dibs's about where the key is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Under the new name, checked, and gone from the old.
    Moved,
    /// Under the new name already, and shown to be the same key — by the record of a check made
    /// by a launch cut short ([`KEYCHAIN_MOVED`]), with no read, or by reading and comparing the
    /// two: the original is removed.
    OldDropped,
    /// Under the new name and checked, and still under the old, which would not go (why). Logged
    /// only: the key works, and the next launch removes the original with no prompt.
    MovedOldKept(String),
    /// Still under the old name only, for this reason. Said on screen ([`keychain_alert`]), and
    /// tried again at the next launch.
    Left(String),
    /// Under both names, and not shown to be the same key (why): a different key under the new
    /// name, or one of the two would not be read. The original is kept — never deleted for a key
    /// that may not be it — said on screen, and compared again at the next launch.
    KeptBeside(String),
}

/// One saved key, by the old service it was found under, and what became of it. `account` is empty
/// for a service that could not be listed, whose keys, if any, are all [`Outcome::Left`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedItem {
    pub service: &'static str,
    pub account: String,
    pub outcome: Outcome,
}

/// At the first launch of 0.5.1 after a 0.5.0 (`dir` holds [`USED_BY_0_5_0`]), every saved key
/// under [`OLD_KEYCHAIN`]'s old names is read, written under the new one, read back and compared,
/// and only then deleted from the old: a key that was lost could not be got back, and a key left
/// behind can be moved again. Anywhere else, nothing is asked of `keychain` at all.
pub fn move_keychain(dir: &Path, keychain: &dyn OldKeychain) -> Vec<MovedItem> {
    if !dir.join(USED_BY_0_5_0).is_file() {
        return Vec::new();
    }
    move_services(&OLD_KEYCHAIN, keychain, &mut Verified::in_folder(dir))
}

/// [`KEYCHAIN_MOVED`], in memory: the `(old service, account)` of each key whose copy under the
/// new name was read back equal to it, while the original is still there to delete.
///
/// It is what lets a launch cut short be finished with no prompt, and nothing else does: a key
/// under both names may be a copy that failed its check and could not be taken away, or one saved
/// under the new name since, and deleting the original for either loses the key. A line goes in
/// before the original is deleted, and out once it is gone, so a later 0.5.0 that saves a key
/// under the old name again finds no stale line to drop it by.
struct Verified {
    path: PathBuf,
    entries: std::collections::BTreeSet<(String, String)>,
}

impl Verified {
    /// The record in `dir`. One that is absent or will not read records nothing: each key it would
    /// have named is then read and compared, a prompt rather than a loss.
    fn in_folder(dir: &Path) -> Self {
        let path = dir.join(KEYCHAIN_MOVED);
        let entries = match std::fs::read_to_string(&path) {
            Ok(text) => text
                .lines()
                .filter_map(|line| line.split_once(' '))
                .map(|(service, account)| (service.to_owned(), account.to_owned()))
                .collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
            Err(e) => {
                tracing::warn!("could not read {} ({e}); every key under both names is compared", path.display());
                Default::default()
            }
        };
        Self { path, entries }
    }

    fn holds(&self, service: &str, account: &str) -> bool {
        self.entries.contains(&(service.to_owned(), account.to_owned()))
    }

    /// Records a checked copy. Not an account with a line break in it, which would write a second
    /// line, and so could name another key as checked: that one is compared at the next launch.
    fn add(&mut self, service: &str, account: &str) {
        if service.contains(char::is_control) || account.contains(char::is_control) {
            return;
        }
        if self.entries.insert((service.to_owned(), account.to_owned())) {
            self.save();
        }
    }

    fn remove(&mut self, service: &str, account: &str) {
        if self.entries.remove(&(service.to_owned(), account.to_owned())) {
            self.save();
        }
    }

    /// Replaces the file whole (a sibling temporary, renamed into place, 0600), or removes it once
    /// it records nothing. A failure is logged: a key it should have named is compared at the next
    /// launch instead.
    fn save(&self) {
        let saved = if self.entries.is_empty() {
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        } else {
            let text: String = self.entries.iter().map(|(service, account)| format!("{service} {account}\n")).collect();
            crate::private_files::replace(&self.path, text.as_bytes(), crate::private_files::Flush::ToStableStorage).map(|_| ())
        };
        if let Err(e) = saved {
            tracing::warn!("could not update {} ({e}); the next launch compares the keys it should name", self.path.display());
        }
    }
}

/// The move itself, for each `(old, new)` in `services`, every account in turn; each outcome is
/// logged as it is reached. Once every key has moved, each later launch lists the old services,
/// finds nothing, and asks nothing more.
fn move_services(
    services: &[(&'static str, &'static str)],
    keychain: &dyn OldKeychain,
    verified: &mut Verified,
) -> Vec<MovedItem> {
    let mut moved = Vec::new();
    for &(old, new) in services {
        let accounts = match keychain.accounts(old) {
            Ok(accounts) => accounts,
            Err(e) => {
                let why = format!("macOS did not let Dibs list the keys under {old}: {e}");
                tracing::warn!("{why}; they stay there, and the next launch tries again");
                moved.push(MovedItem { service: old, account: String::new(), outcome: Outcome::Left(why) });
                continue;
            }
        };
        // An empty account is the Keychain's "any": a read under it could return another item, and
        // a delete could take every one. `Secrets` never makes one (keyring refuses it), so none is
        // Dibs's to move.
        for account in accounts.into_iter().filter(|account| !account.is_empty()) {
            let Some(outcome) = move_one(keychain, old, new, &account, verified) else { continue };
            match &outcome {
                Outcome::Moved => tracing::info!("the saved key for {account} moved from {old} to {new}"),
                Outcome::OldDropped => tracing::info!("the saved key for {account} was under {new} already; removed from {old}"),
                Outcome::MovedOldKept(why) => {
                    tracing::warn!("the saved key for {account} moved to {new}, and is still under {old} until the next launch: {why}")
                }
                Outcome::Left(why) => tracing::warn!("the saved key for {account} stays under {old}: {why}"),
                Outcome::KeptBeside(why) => {
                    tracing::warn!("the saved key for {account} is kept under {old}, beside the one under {new}: {why}")
                }
            }
            moved.push(MovedItem { service: old, account, outcome });
        }
    }
    moved
}

/// One key from `old` to `new`, or `None` for one gone since the listing.
fn move_one(keychain: &dyn OldKeychain, old: &str, new: &str, account: &str, verified: &mut Verified) -> Option<Outcome> {
    match keychain.holds(new, account) {
        Ok(true) => return under_both(keychain, old, new, account, verified),
        Ok(false) => {}
        Err(e) => return Some(Outcome::Left(format!("macOS would not say whether it is under {new} already: {e}"))),
    }
    let original = match keychain.read(old, account) {
        Ok(Some(original)) => original,
        Ok(None) => return None,
        Err(e) => return Some(Outcome::Left(format!("macOS did not let Dibs read it: {e}"))),
    };
    // Anything left under `new` that is not a checked copy, the next launch would take for a move
    // cut short, and delete the original for it; so whatever the copy's failure, it is taken away.
    let failed = |why: String| {
        Some(Outcome::Left(match keychain.delete(new, account) {
            Ok(()) => why,
            Err(e) => format!("{why}; and what was written under {new} could not be taken away: {e}"),
        }))
    };
    if let Err(e) = keychain.write(new, account, &original) {
        return failed(format!("macOS did not let Dibs save it under {new}: {e}"));
    }
    match keychain.read(new, account) {
        Ok(Some(copy)) if copy.expose() == original.expose() => {}
        Ok(Some(_)) => return failed(format!("the copy under {new} did not read back the same")),
        Ok(None) => return failed(format!("the copy under {new} was not there when read back")),
        Err(e) => return failed(format!("the copy under {new} could not be read back: {e}")),
    }
    // Before the original goes: a launch cut short between the two finishes with no prompt.
    verified.add(old, account);
    Some(drop_old(keychain, old, account, Outcome::Moved, verified))
}

/// A key under both names. The original goes unread only when [`KEYCHAIN_MOVED`] records its copy
/// as checked — a launch cut short after the check. Otherwise the two are read and compared, one
/// prompt: the same key, and the original goes; a different one, or one that will not be read,
/// and the original is kept. `None` for an original gone since the listing.
fn under_both(keychain: &dyn OldKeychain, old: &str, new: &str, account: &str, verified: &mut Verified) -> Option<Outcome> {
    if verified.holds(old, account) {
        return Some(drop_old(keychain, old, account, Outcome::OldDropped, verified));
    }
    let original = match keychain.read(old, account) {
        Ok(Some(original)) => original,
        Ok(None) => return None,
        Err(e) => {
            return Some(Outcome::KeptBeside(format!("macOS did not let Dibs read it to compare it with the one under {new}: {e}")))
        }
    };
    Some(match keychain.read(new, account) {
        Ok(Some(copy)) if copy.expose() == original.expose() => {
            verified.add(old, account);
            drop_old(keychain, old, account, Outcome::OldDropped, verified)
        }
        Ok(Some(_)) => Outcome::KeptBeside(format!("the key under {new} is a different one")),
        // Gone since `holds`: nothing is under the new name now, and the next launch moves it.
        Ok(None) => Outcome::Left(format!("the key under {new} was gone when Dibs read it")),
        Err(e) => Outcome::KeptBeside(format!("the key under {new} could not be read to compare: {e}")),
    })
}

/// The original under `old` deleted, and its line out of the record: `done`, or
/// [`Outcome::MovedOldKept`] if it would not go, when the line stays for the next launch.
fn drop_old(keychain: &dyn OldKeychain, old: &str, account: &str, done: Outcome, verified: &mut Verified) -> Outcome {
    match keychain.delete(old, account) {
        Ok(()) => {
            verified.remove(old, account);
            done
        }
        Err(e) => Outcome::MovedOldKept(format!("macOS did not let Dibs remove it from {old}: {e}")),
    }
}

/// What a launch says when a saved key could not be moved: which key, that it is safe where it was,
/// that the next launch asks again, and what does or does not work until then. Only for
/// [`Outcome::Left`] and [`Outcome::KeptBeside`]; every other outcome leaves one key, under the new
/// name, that works. Built from names alone, so it can quote no key.
pub fn keychain_alert(items: &[MovedItem]) -> Option<startup::Alert> {
    let said: Vec<String> = items
        .iter()
        .filter_map(|item| match item.outcome {
            Outcome::Left(_) => Some(left_behind(item)),
            Outcome::KeptBeside(_) => Some(kept_beside(item)),
            Outcome::Moved | Outcome::OldDropped | Outcome::MovedOldKept(_) => None,
        })
        .collect();
    if said.is_empty() {
        return None;
    }
    Some(startup::Alert { title: "Some saved keys were not moved".into(), message: said.join(" "), reveal: None })
}

/// The sentences for one key kept under its old name beside another under the new: the one in use
/// is the new one, and only the user can say whether the old is still wanted.
fn kept_beside(item: &MovedItem) -> String {
    let old = item.service;
    let new = OLD_KEYCHAIN.iter().find(|(from, _)| *from == old).map_or("its new name", |(_, to)| *to);
    let (which, uses) = if old == OLD_KEYCHAIN[1].0 {
        ("Your sync key".to_owned(), "Sync on this Mac uses")
    } else {
        (format!("The API key for {}", item.account), "Ask uses")
    };
    format!(
        "{which} is still in the Keychain under its old name, {old}, beside a key under {new} that Dibs could not \
         show to be the same one, so Dibs kept the old one rather than delete it. {uses} the one under {new}. \
         Dibs checks again the next time it starts; if you no longer need the old one, delete it in Keychain Access."
    )
}

/// The sentences for one key left under its old name.
fn left_behind(item: &MovedItem) -> String {
    let old = item.service;
    let again = "and Dibs asks again the next time it starts.";
    if old == OLD_KEYCHAIN[1].0 {
        let which = if item.account.is_empty() { "Your sync key, if this Mac has one," } else { "Your sync key" };
        format!(
            "{which} is still in the Keychain under its old name, {old}, {again} Until then, sync on this Mac \
             acts as if it had no key, so leave Settings › Sync as it is."
        )
    } else if item.account.is_empty() {
        format!(
            "The API keys Dibs saved, if any, are still in the Keychain under their old name, {old}, {again} \
             Until then, Ask asks for a key."
        )
    } else {
        format!(
            "The API key for {} is still in the Keychain under its old name, {old}, {again} Until then, Ask with \
             it asks for the key.",
            item.account
        )
    }
}

/// The login keychain, through the calls keyring 3.6.3 makes, so that what the move writes is the
/// item `Secrets` reads: the same keychain (`SecKeychain::default_for_domain(User)`), the same
/// class, service and account, and the same access list, which trusts the app that wrote it.
#[cfg(target_os = "macos")]
pub struct MacKeychain {
    keychains: Vec<security_framework::os::macos::keychain::SecKeychain>,
}

#[cfg(target_os = "macos")]
impl MacKeychain {
    /// The login keychain, as keyring opens it.
    pub fn login() -> Result<Self, String> {
        use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
        SecKeychain::default_for_domain(SecPreferencesDomain::User).map(Self::of).map_err(|e| e.to_string())
    }

    /// Any one keychain: a test's own, made for the test.
    pub fn of(keychain: security_framework::os::macos::keychain::SecKeychain) -> Self {
        Self { keychains: vec![keychain] }
    }

    /// The query for one service's generic passwords, or one account's, in these keychains alone.
    fn query(&self, service: &str, account: Option<&str>) -> Result<security_framework::item::ItemSearchOptions, String> {
        use security_framework::item::{ItemClass, ItemSearchOptions};
        refuse_any(service, account)?;
        let mut query = ItemSearchOptions::new();
        query.keychains(&self.keychains).class(ItemClass::generic_password()).service(service);
        if let Some(account) = account {
            query.account(account);
        }
        Ok(query)
    }
}

/// An empty service or account is the Keychain's "any" (keyring refuses one for that reason), so a
/// call given one could find, read or delete another item than the one it names.
#[cfg(target_os = "macos")]
fn refuse_any(service: &str, account: Option<&str>) -> Result<(), String> {
    if service.is_empty() || account.is_some_and(str::is_empty) {
        return Err("an empty service or account matches every item".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
impl OldKeychain for MacKeychain {
    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        use security_framework::item::Limit;
        let found = self.query(service, None)?.load_attributes(true).load_data(false).limit(Limit::All).search();
        match found {
            Ok(items) => {
                let mut accounts: Vec<String> =
                    items.iter().filter_map(|item| item.simplify_dict()?.remove("acct")).collect();
                accounts.sort();
                accounts.dedup();
                Ok(accounts)
            }
            Err(e) if e.code() == crate::secrets::ERR_SEC_ITEM_NOT_FOUND => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn holds(&self, service: &str, account: &str) -> Result<bool, String> {
        refuse_any(service, Some(account))?;
        crate::secrets::item_is_in(&self.keychains, service, account).map_err(|e| e.to_string())
    }

    fn read(&self, service: &str, account: &str) -> Result<Option<crate::secrets::ApiKey>, String> {
        use security_framework::os::macos::passwords::find_generic_password;
        refuse_any(service, Some(account))?;
        match find_generic_password(Some(&self.keychains), service, account) {
            Ok((password, _)) => String::from_utf8(password.to_vec())
                .map(|key| Some(crate::secrets::ApiKey::new(key)))
                .map_err(|_| "the item is not text, so it is not a key Dibs saved".to_owned()),
            Err(e) if e.code() == crate::secrets::ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, service: &str, account: &str, secret: &crate::secrets::ApiKey) -> Result<(), String> {
        refuse_any(service, Some(account))?;
        let keychain = self.keychains.first().ok_or("no keychain to write to")?;
        keychain.set_generic_password(service, account, secret.expose().as_bytes()).map_err(|e| e.to_string())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        match self.query(service, Some(account))?.delete() {
            Ok(()) => Ok(()),
            Err(e) if e.code() == crate::secrets::ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

// ── The links' old scheme ──────────────────────────────────────────────────────────────────────

/// The scheme 0.5.0's links were in, before `crate::links`'s. Migration 13 rewrote every stored
/// link Dibs made (`store::migrations`, whose shipped text spells it), but not a clip's own text,
/// so the provider gate still reads the clip links in it ([`clips_cited_in_0_5_0_links`]) until
/// this file is deleted. Every other reader reads only the new scheme, and draws an old link as
/// text. Tests build an old link from this too, so that no literal of it stands outside this file
/// and the migration.
pub const OLD_LINK_SCHEME: &str = "magpie://";

/// The clips `texts` cite in 0.5.0's clip links, by `sync::derived::cited_clips`'s grammar: the
/// provider gate's second reading (`ai::provider::CompletionRequest::clip_references`), so that a
/// 0.5.0 answer kept as a clip, quoting a clip hidden since, is refused at the boundary as an
/// answer of 0.5.1's would be (AGENTS.md §1.4). Scoped to that gate alone; see the module's
/// "The links' old scheme" for what replaces it in 0.5.2.
pub fn clips_cited_in_0_5_0_links<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    crate::sync::derived::cited_clips_after(&format!("{OLD_LINK_SCHEME}clip/"), texts)
}

// ── The vault's old private key ────────────────────────────────────────────────────────────────

/// The frontmatter line, with the key before `dibs`, that marks a vault note private: the key 0.4.1
/// documented and 0.5.0 still read. Held as the whole line in the form `vault::privacy` compares it
/// in — the key lower-cased, then `: private` — and not as the bare key, because every literal of
/// this file is cut from the strings the bundle check reads (`scripts/check-name.mjs`,
/// `allowedLiterals`): a bare name cut from every string would blind that check to every stray of
/// it. Its tests build a note marked with it from this, so no literal of it stands outside this
/// file. See the module's "The vault's old private key" for what 0.5.2 owes it.
pub const OLD_PRIVATE_LINE: &str = "magpie: private";

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A bundle reader that knows one bundle, and says `id` for it.
    fn one_bundle(bundle: &'static str, id: &'static str) -> impl Fn(&Path) -> Option<String> {
        move |asked: &Path| (asked == Path::new(bundle)).then(|| id.to_string())
    }

    /// A `find` that gives `answers` in turn, then nothing, counting its calls in `calls`.
    fn answering<'a>(answers: &'a [Vec<u32>], calls: &'a Cell<usize>) -> impl Fn() -> Vec<u32> + 'a {
        move || {
            let answer = answers.get(calls.get()).cloned().unwrap_or_default();
            calls.set(calls.get() + 1);
            answer
        }
    }

    /// The notice, left off the screen: the wait runs, and no alert starts.
    fn quietly<T>(wait: Waiting<'_, T>) -> Result<(), Vec<T>> {
        wait()
    }

    /// [`before_open`], with `noticed` in place of the notice on screen.
    fn open_noticed(
        dir: &Path,
        find_old_copies: impl Fn() -> Vec<u32>,
        patience: Patience,
        noticed: impl FnOnce(Waiting<'_, Holder>) -> Result<(), Vec<Holder>>,
    ) -> Result<Opened, startup::Alert> {
        open_after(dir, find_old_copies, |holding| wait_out_noticed(holding, patience, noticed))
    }

    #[test]
    fn a_copy_of_0_5_0_is_one_whose_bundle_says_the_old_id() {
        // Catches a guard that goes by anything but the bundle's own id. 0.5.0 and 0.5.1 are both
        // `/Applications/Dibs.app/Contents/MacOS/Dibs`: one that went by the path would take
        // 0.5.1 — itself — for 0.5.0 and wait on it; one that asked about the executable rather
        // than its bundle would find no `Info.plist` and never see 0.5.0 at all.
        let dibs = Path::new("/Applications/Dibs.app/Contents/MacOS/Dibs");
        let running = [(10, dibs.to_path_buf())];
        assert_eq!(old_copies(&running, one_bundle("/Applications/Dibs.app", OLD_BUNDLE_ID)), vec![10]);
        assert_eq!(
            old_copies(&running, one_bundle("/Applications/Dibs.app", "com.ataiva.dibs")),
            Vec::<u32>::new(),
            "0.5.1 is not 0.5.0, at the same path"
        );

        // A bare executable has no bundle to ask — even of a reader that says the old id of
        // anything it is given.
        let anything_is_old = |_: &Path| Some(OLD_BUNDLE_ID.to_string());
        assert_eq!(
            old_copies(&[(11, "/usr/local/bin/Dibs".into())], anything_is_old),
            Vec::<u32>::new(),
            "an executable outside a bundle is not a copy of 0.5.0"
        );

        let safari = [(12, PathBuf::from("/Applications/Safari.app/Contents/MacOS/Safari"))];
        assert_eq!(
            old_copies(&safari, one_bundle("/Applications/Safari.app", "com.apple.Safari")),
            Vec::<u32>::new(),
            "another app is not a copy of 0.5.0"
        );
    }

    #[test]
    fn a_launch_never_waits_on_itself_even_from_a_bundle_that_says_the_old_id() {
        // Catches a guard that counts this process among the copies it waits for. A build that
        // still carried `dev.magpie.app` would find itself on every launch, wait out the whole
        // patience and refuse: that Dibs would never start.
        let dibs = PathBuf::from("/Applications/Dibs.app/Contents/MacOS/Dibs");
        let running = [(std::process::id(), dibs.clone()), (10, dibs)];
        assert_eq!(old_copies(&running, one_bundle("/Applications/Dibs.app", OLD_BUNDLE_ID)), vec![10]);
    }

    #[test]
    fn the_launch_waits_while_0_5_0_runs_and_goes_on_once_it_has_quit() {
        // Catches a guard that refuses at the first sight of 0.5.0 — the user, told to quit it, is
        // doing so — and one that stops looking before it has gone, or goes on looking after.
        let answers = [vec![10], vec![10], vec![]];
        let calls = Cell::new(0);
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_secs(60) };
        assert_eq!(wait_out_noticed(answering(&answers, &calls), patience, quietly), Ok(()));
        assert_eq!(calls.get(), 3, "0.5.0 was looked for until it had quit, and no longer");
    }

    #[test]
    fn the_notice_goes_up_once_and_only_when_0_5_0_is_running() {
        // Catches a notice put up before the first look — on every launch, over a 0.5.0 that is not
        // there, which is every launch but the first after the update — and one put up again at
        // each recheck. Counted through the seam, so no real alert starts.
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_secs(60) };
        let shown = Cell::new(0);
        let none = wait_out_noticed(Vec::<u32>::new, patience, |wait| {
            shown.set(shown.get() + 1);
            wait()
        });
        assert_eq!(none, Ok(()));
        assert_eq!(shown.get(), 0, "a launch with no 0.5.0 running put a notice up");

        let answers = [vec![10], vec![10], vec![]];
        let calls = Cell::new(0);
        let waited = wait_out_noticed(answering(&answers, &calls), patience, |wait| {
            shown.set(shown.get() + 1);
            wait()
        });
        assert_eq!(waited, Ok(()));
        assert_eq!(shown.get(), 1, "a launch that waited on 0.5.0 put its notice up once");
    }

    #[test]
    fn a_0_5_0_that_never_quits_stops_the_launch_and_says_how_to_quit_it() {
        // Catches a launch that waits for ever on a 0.5.0 that will not quit (the menu-bar app the
        // user cannot see is the one being waited on), one that gives up before its patience is
        // spent, and an alert that leaves the user without the way out or the assurance.
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_millis(30) };
        let started = Instant::now();
        assert_eq!(wait_out_noticed(|| vec![10], patience, quietly), Err(vec![10]));
        assert!(started.elapsed() >= patience.give_up_after, "it gave up before its patience was spent");

        let alert = still_running_alert();
        assert!(alert.message.contains("Quit Dibs"), "{}", alert.message);
        assert!(alert.message.contains("Nothing was changed"), "{}", alert.message);
        assert_eq!(alert.title, waiting_notice().title, "the alert is the notice's end, under the notice's name");
    }

    /// This process, with its executable's canonical path, is in [`running_processes`].
    fn this_process_is_listed() {
        let me = (std::process::id(), std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap());
        let all = running_processes();
        assert!(all.contains(&me), "{me:?} is not among the {} processes listed", all.len());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn this_process_is_among_the_running_processes() {
        // Catches a listing that comes back empty or with paths that are not canonical — either
        // way, no 0.5.0 would ever be found and the guard would wave every launch through. The
        // Linux half (`/proc/<pid>/exe`).
        this_process_is_listed();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_finds_this_process_among_the_running_processes() {
        // The same claim, through `proc_listallpids` and `proc_pidpath`. A name of its own puts it
        // in the release gate's macOS-only list (the Mac's `--list` less the Linux record), so the
        // macOS half runs before a release rather than first at the owner's install (pre-flight
        // F14).
        this_process_is_listed();
    }

    // ── The history's new name ──────────────────────────────────────────────────────────────────

    const NEW: &str = crate::store::HISTORY_FILE;

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Every file in `dir`, by name, with its bytes: what "left as it was" is checked against.
    fn contents(dir: &Path) -> Vec<(String, Vec<u8>)> {
        names(dir).into_iter().map(|name| (name.clone(), std::fs::read(dir.join(&name)).unwrap())).collect()
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// The rows of the table the crash tests write.
    fn rows(db: &Path) -> i64 {
        rusqlite::Connection::open(db).unwrap().query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap()
    }

    /// A `find` for a test that must never wait.
    fn no_wait() -> Vec<u32> {
        panic!("the launch looked for a running 0.5.0 where there was nothing to rename")
    }

    /// In `dir`, the history a 0.5.0 killed or crashed leaves: 50 rows committed to `magpie.db-wal`
    /// and none yet in `magpie.db`, copied while the connection that wrote them was still open.
    fn crashed_into(dir: &Path) {
        let live = tempfile::tempdir().unwrap();
        let conn = rusqlite::Connection::open(live.path().join(OLD_HISTORY)).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
        for i in 0..50 {
            conn.execute("INSERT INTO t VALUES (?1)", [i]).unwrap();
        }
        for f in ["magpie.db", "magpie.db-wal", "magpie.db-shm"] {
            std::fs::copy(live.path().join(f), dir.join(f)).unwrap();
        }
        assert!(std::fs::metadata(dir.join("magpie.db-wal")).unwrap().len() > 0, "the premise: the writes are in the log");
        // And only there: the file alone does not even hold the table.
        let alone = tempfile::tempdir().unwrap();
        std::fs::copy(dir.join(OLD_HISTORY), alone.path().join(OLD_HISTORY)).unwrap();
        let tables: i64 = rusqlite::Connection::open(alone.path().join(OLD_HISTORY))
            .unwrap()
            .query_row("SELECT count(*) FROM sqlite_master WHERE name = 't'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tables, 0, "the premise: the file alone holds none of the writes");
    }

    /// A history with 50 rows and no log, as a 0.5.0 that quit cleanly leaves it.
    fn closed_into(dir: &Path) {
        let conn = rusqlite::Connection::open(dir.join(OLD_HISTORY)).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
        for i in 0..50 {
            conn.execute("INSERT INTO t VALUES (?1)", [i]).unwrap();
        }
        drop(conn);
        assert_eq!(names(dir), [OLD_HISTORY], "the premise: a clean close leaves the file alone");
    }

    #[test]
    fn a_0_5_0_history_is_renamed_whole_with_its_logs_backups_and_quarantines() {
        // Catches a rename that leaves part of the history under the old name — a log whose writes
        // the renamed file never sees, a copy taken before a migration that the way back and "Erase
        // everything" no longer find, a damaged history moved aside that its banner can no longer
        // name — and one that takes what is not the history's. And the history goes last: a launch
        // cut short then leaves `magpie.db`, which the next launch finds and finishes.
        let folder = strings(&[
            "magpie.db",
            "magpie.db-wal",
            "magpie.db-shm",
            "magpie.db.pre-v12",
            "magpie.db.corrupt-20261101",
            "semantic.db",
            "settings.json",
            ".migrated",
        ]);
        let RenamePlan::Rename(renames) = plan_rename(&folder) else {
            panic!("a 0.5.0 history is not renamed: {:?}", plan_rename(&folder));
        };
        assert_eq!(renames.last(), Some(&(OLD_HISTORY.to_owned(), NEW.to_owned())), "the history is renamed last");
        let mut renamed: Vec<&str> = renames.iter().map(|(from, _)| from.as_str()).collect();
        renamed.sort_unstable();
        assert_eq!(
            renamed,
            ["magpie.db", "magpie.db-shm", "magpie.db-wal", "magpie.db.corrupt-20261101", "magpie.db.pre-v12"],
            "every file of the history, and only those"
        );
        for (from, to) in &renames {
            assert_eq!(to.strip_prefix(NEW), from.strip_prefix(OLD_HISTORY), "{from} keeps what follows the name: {to}");
        }
    }

    #[test]
    fn a_history_whose_log_still_holds_its_last_writes_opens_as_dibs_db_with_every_one() {
        // A 0.5.0 killed or crashed leaves committed transactions in magpie.db-wal, not yet in the
        // file: renaming one without the other loses them (the plan's Review Focus 2).
        let dir = tempfile::tempdir().unwrap();
        crashed_into(dir.path());
        before_open(dir.path(), Vec::new, PATIENCE).unwrap();
        assert_eq!(rows(&dir.path().join(NEW)), 50);
        assert!(names(dir.path()).iter().all(|n| !n.starts_with(OLD_HISTORY)), "{:?}", names(dir.path()));
    }

    #[test]
    fn a_log_that_cannot_be_folded_in_is_renamed_with_its_history() {
        // Catches a launch whose fold of the log failed and that renamed the file alone: SQLite
        // reads a log only by its database's name, so the writes in a `magpie.db-wal` left behind
        // are in no history Dibs opens. The renaming half on its own, as after a failed fold.
        let dir = tempfile::tempdir().unwrap();
        crashed_into(dir.path());
        let RenamePlan::Rename(renames) = plan_rename(&names(dir.path())) else {
            panic!("a crashed history is not renamed");
        };
        assert_eq!(apply_renames(dir.path(), &renames).unwrap(), 3);
        assert_eq!(names(dir.path()), ["dibs.db", "dibs.db-shm", "dibs.db-wal"]);
        assert!(std::fs::metadata(dir.path().join("dibs.db-wal")).unwrap().len() > 0, "the log went whole");
        assert_eq!(rows(&dir.path().join(NEW)), 50, "the renamed file and its renamed log hold every write");
    }

    #[test]
    fn a_rename_cut_short_is_finished_at_the_next_launch_before_anything_opens() {
        // Catches a launch that finds the log already renamed and opens `magpie.db` anyway — to fold
        // a log that is not beside it, which makes an empty `magpie.db-wal`, a second log for one
        // history — or that leaves the file under the old name with its log under the new one. The
        // rename was cut short just before the history itself, the last of its steps.
        let dir = tempfile::tempdir().unwrap();
        crashed_into(dir.path());
        for suffix in ["-shm", "-wal"] {
            std::fs::rename(dir.path().join(format!("{OLD_HISTORY}{suffix}")), dir.path().join(format!("{NEW}{suffix}"))).unwrap();
        }
        assert_eq!(plan_rename(&names(dir.path())), RenamePlan::Rename(vec![(OLD_HISTORY.to_owned(), NEW.to_owned())]));
        assert_eq!(before_open(dir.path(), Vec::new, PATIENCE), Ok(Opened::Renamed { files: 1 }));
        assert_eq!(names(dir.path()), ["dibs.db", "dibs.db-shm", "dibs.db-wal"]);
        assert_eq!(rows(&dir.path().join(NEW)), 50);
    }

    #[test]
    fn a_history_0_5_0_began_beside_dibs_db_is_left_alone_and_said() {
        // Catches a launch that renames over `dibs.db`, or puts one history's files beside the
        // other's under its name, when a 0.5.0 run after 0.5.1 has begun a `magpie.db` of its own;
        // and one that opens `dibs.db` and says nothing of the other, whose clips the user would
        // then look for in vain.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(NEW), b"0.5.1's history").unwrap();
        std::fs::write(dir.path().join(OLD_HISTORY), b"the history 0.5.0 began later").unwrap();
        std::fs::write(dir.path().join("magpie.db-wal"), b"its log").unwrap();
        let before = contents(dir.path());
        assert_eq!(plan_rename(&names(dir.path())), RenamePlan::BesideOld);
        let old = dir.path().join(OLD_HISTORY);
        assert_eq!(before_open(dir.path(), no_wait, PATIENCE), Ok(Opened::BesideOld(old.clone())));
        assert_eq!(contents(dir.path()), before, "neither history was touched");

        let alert = beside_old_alert(&old);
        assert_eq!(alert.title, "Two histories in Dibs's folder");
        assert!(alert.message.contains("Nothing was deleted"), "{}", alert.message);
        assert_eq!(alert.reveal, Some(old), "the button shows the history Dibs does not");
    }

    #[test]
    fn two_logs_for_one_history_stop_the_launch_and_nothing_is_opened() {
        // Catches a launch that picks one of two logs — renaming over the one already renamed, or
        // opening the history with either — when only one of them can hold its last writes: what
        // the other holds would be lost without a word. It stops, names both, and touches neither.
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [("magpie.db", &b"history"[..]), ("magpie.db-wal", b"a log"), ("dibs.db-wal", b"another log")] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let before = contents(dir.path());
        assert_eq!(plan_rename(&names(dir.path())), RenamePlan::Refuse("dibs.db-wal".into()));
        let alert = before_open(dir.path(), no_wait, PATIENCE).expect_err("two logs for one history opened");
        assert_eq!(contents(dir.path()), before, "a file was touched");
        assert!(alert.message.contains("magpie.db-wal") && alert.message.contains("dibs.db-wal"), "{}", alert.message);
        assert!(alert.message.contains("opened nothing"), "{}", alert.message);
        assert_eq!(alert.reveal, Some(dir.path().join("dibs.db-wal")));
    }

    #[test]
    fn the_renamed_history_keeps_find_by_meanings_vectors_bound_to_it() {
        // Catches a rename that makes the history a new file to Find by meaning: its vectors are
        // bound to the history's device, inode and birth time (`recall::history_identity`), and a
        // sidecar bound to another history is wiped and built again from every clip. `rename(2)`
        // keeps all three, so `semantic.db` needs no rebinding — the spec's "rebound as data_dir.rs
        // already does", true by construction.
        let dir = tempfile::tempdir().unwrap();
        closed_into(dir.path());
        let before = crate::recall::history_identity(&dir.path().join(OLD_HISTORY)).unwrap();
        let sidecar = crate::recall::semantic_db_path(dir.path());
        crate::recall::semantic::SemanticIndex::open(&sidecar).unwrap().bind_to_history(&before).unwrap();

        assert_eq!(before_open(dir.path(), Vec::new, PATIENCE), Ok(Opened::Renamed { files: 1 }));
        let after = crate::recall::history_identity(&dir.path().join(NEW)).unwrap();
        assert_eq!(after, before);
        let wiped = crate::recall::semantic::SemanticIndex::open(&sidecar).unwrap().bind_to_history(&after).unwrap();
        assert!(!wiped, "the vectors were taken for another history's");
    }

    #[test]
    fn the_copy_taken_before_an_earlier_migration_is_still_found_among_the_backups() {
        // Catches a rename that leaves `magpie.db.pre-v12` behind: `migrations::backups` finds the
        // copies by the history's own name, so the way back an alert offers after a failed update
        // (`startup::for_database`) would name none, and "Erase everything" would leave it on disk.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(OLD_HISTORY), b"history").unwrap();
        std::fs::write(dir.path().join("magpie.db.pre-v12"), b"the copy before v12").unwrap();
        before_open(dir.path(), Vec::new, PATIENCE).unwrap();
        assert_eq!(
            crate::store::migrations::backups(&dir.path().join(NEW)),
            vec![(12, dir.path().join("dibs.db.pre-v12"))]
        );
    }

    #[test]
    fn a_folder_0_5_0_never_wrote_is_neither_waited_on_nor_renamed() {
        // Catches a launch that looks for a running 0.5.0 — or opens anything — on a new install's
        // folder, or on every launch after the one that renamed: the listing of the processes, and
        // any notice, are for a history that is still to be renamed.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(before_open(dir.path(), no_wait, PATIENCE), Ok(Opened::Nothing));
        assert!(names(dir.path()).is_empty());

        std::fs::write(dir.path().join(NEW), b"0.5.1's history").unwrap();
        assert_eq!(before_open(dir.path(), no_wait, PATIENCE), Ok(Opened::Nothing), "a history renamed already");
    }

    #[test]
    fn the_launch_renames_only_after_0_5_0_has_quit() {
        // Catches a rename made while 0.5.0 still has the history open — it would go on writing to
        // files no longer called what it opened — and a launch that never renames once it has quit
        // (the plan's Review Focus 1). Through the seam, so no notice reaches the screen.
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_secs(60) };
        let dir = tempfile::tempdir().unwrap();
        closed_into(dir.path());
        let calls = Cell::new(0);
        let find = || {
            assert!(!dir.path().join(NEW).exists(), "renamed while 0.5.0 was running");
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                vec![501]
            } else {
                vec![]
            }
        };
        assert_eq!(open_noticed(dir.path(), find, patience, quietly), Ok(Opened::Renamed { files: 1 }));
        assert_eq!(calls.get(), 2, "0.5.0 was looked for until it had quit, and no longer");
        assert_eq!(rows(&dir.path().join(NEW)), 50);

        let dir = tempfile::tempdir().unwrap();
        closed_into(dir.path());
        let before = contents(dir.path());
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_millis(30) };
        assert_eq!(open_noticed(dir.path(), || vec![501], patience, quietly), Err(still_running_alert()));
        assert_eq!(contents(dir.path()), before, "a 0.5.0 that never quit had its history renamed");
    }

    #[test]
    fn a_history_another_process_has_open_is_waited_on_like_a_running_0_5_0_and_never_renamed() {
        // Catches a launch that trusts the process scan alone: a 0.5.0 whose bundle was replaced in
        // place now says the new id and is not found by it, yet still has the history open and
        // writes it. SQLite knows: every connection to a history in WAL mode holds a shared lock on
        // it for as long as it is open, so the exclusive lock the fold takes is refused. Refused is
        // "someone has it open" — never "safe to rename" — with the same notice and the same alert
        // as a 0.5.0 the scan found. A second connection here stands for that 0.5.0.
        let dir = tempfile::tempdir().unwrap();
        let holder = rusqlite::Connection::open(dir.path().join(OLD_HISTORY)).unwrap();
        holder.pragma_update(None, "journal_mode", "wal").unwrap();
        holder.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1)").unwrap();
        assert!(dir.path().join("magpie.db-wal").exists(), "the premise: an open history has its log");
        let before = contents(dir.path());
        let shown = Cell::new(0);
        let patience = Patience { recheck: Duration::from_millis(1), give_up_after: Duration::from_millis(30) };
        let refused = open_noticed(dir.path(), Vec::new, patience, |wait| {
            shown.set(shown.get() + 1);
            wait()
        });
        assert_eq!(refused, Err(still_running_alert()));
        assert_eq!(shown.get(), 1, "the wait for a history held open put no notice up");
        assert_eq!(contents(dir.path()), before, "a history another process had open was touched");
        drop(holder);
    }

    #[test]
    fn a_history_held_open_is_renamed_once_whatever_held_it_has_let_go() {
        // Catches a launch that gives up at the first refusal — the 0.5.0 holding it is being quit —
        // and one that renames a log the holder's close has already folded in and removed.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(OLD_HISTORY);
        let (opened, open) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.pragma_update(None, "journal_mode", "wal").unwrap();
            conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
            for i in 0..50 {
                conn.execute("INSERT INTO t VALUES (?1)", [i]).unwrap();
            }
            opened.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(200));
        });
        open.recv().unwrap();
        let shown = Cell::new(0);
        let patience = Patience { recheck: Duration::from_millis(5), give_up_after: Duration::from_secs(60) };
        let renamed = open_noticed(dir.path(), Vec::new, patience, |wait| {
            shown.set(shown.get() + 1);
            wait()
        });
        holder.join().unwrap();
        assert!(matches!(renamed, Ok(Opened::Renamed { .. })), "{renamed:?}");
        assert_eq!(shown.get(), 1, "the launch did not wait for the holder");
        assert_eq!(rows(&dir.path().join(NEW)), 50);
        assert!(names(dir.path()).iter().all(|n| !n.starts_with(OLD_HISTORY)), "{:?}", names(dir.path()));
    }

    // ── The Keychain's new names ────────────────────────────────────────────────────────────────

    use crate::secrets::ApiKey;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    const OLD_AI: &str = OLD_KEYCHAIN[0].0;
    const NEW_AI: &str = OLD_KEYCHAIN[0].1;
    const OLD_SYNC: &str = OLD_KEYCHAIN[1].0;
    const NEW_SYNC: &str = OLD_KEYCHAIN[1].1;
    /// Shaped like no provider's key and no recovery code, as `secrets.rs`'s fixture is, so that no
    /// secret scanner takes a test for a leak.
    const GEMINI: &str = "DIBS-FIXTURE-gemini-not-a-real-key-0123";
    const NEST: &str = "DIBS-FIXTURE-nest-not-a-real-code-4567";
    /// Another key for the same provider: one typed into Settings since, under the new name.
    const OTHER: &str = "DIBS-FIXTURE-gemini-typed-since-8901";

    /// A Keychain in memory, `(service, account)` to value, that counts every call it is asked and
    /// the reads of each service, and refuses what it is told to: listing a service, reading one,
    /// deleting from one, or any write — or it garbles what it writes.
    ///
    /// What it refuses unasked is what `MacKeychain` refuses (AGENTS.md §1.5): an empty service or
    /// account, which the Keychain takes for "any". And a write over an item that is there reads it
    /// first, as `set_generic_password` does, so it counts as a read of that service.
    #[derive(Default)]
    struct FakeKeychain {
        items: RefCell<BTreeMap<(String, String), String>>,
        calls: Cell<usize>,
        reads: RefCell<BTreeMap<String, usize>>,
        refuse_listing: Option<&'static str>,
        refuse_reads: Option<&'static str>,
        refuse_deletes: Option<&'static str>,
        refuse_writes: bool,
        garble_writes: bool,
    }

    impl FakeKeychain {
        fn holding(items: &[(&str, &str, &str)]) -> Self {
            let keychain = Self::default();
            for (service, account, value) in items {
                keychain.items.borrow_mut().insert(((*service).to_owned(), (*account).to_owned()), (*value).to_owned());
            }
            keychain
        }

        /// What 0.5.0 leaves on the owner's Mac, and a sync key beside it.
        fn as_0_5_0_left_it() -> Self {
            Self::holding(&[(OLD_AI, "gemini", GEMINI), (OLD_SYNC, "nest-secret", NEST)])
        }

        fn value(&self, service: &str, account: &str) -> Option<String> {
            self.items.borrow().get(&(service.to_owned(), account.to_owned())).cloned()
        }

        fn under(&self, service: &str) -> Vec<String> {
            self.items.borrow().keys().filter(|(s, _)| s == service).map(|(_, account)| account.clone()).collect()
        }

        fn reads_of(&self, service: &str) -> usize {
            self.reads.borrow().get(service).copied().unwrap_or(0)
        }

        /// One more call, refused as `MacKeychain` refuses an empty name.
        fn called(&self, service: &str, account: Option<&str>) -> Result<(), String> {
            self.calls.set(self.calls.get() + 1);
            if service.is_empty() || account.is_some_and(str::is_empty) {
                return Err("an empty name matches every item".into());
            }
            Ok(())
        }
    }

    impl OldKeychain for FakeKeychain {
        fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
            self.called(service, None)?;
            if self.refuse_listing == Some(service) {
                return Err("the keychain is locked (a fake that will not list it)".into());
            }
            Ok(self.under(service))
        }

        fn holds(&self, service: &str, account: &str) -> Result<bool, String> {
            self.called(service, Some(account))?;
            Ok(self.value(service, account).is_some())
        }

        fn read(&self, service: &str, account: &str) -> Result<Option<ApiKey>, String> {
            self.called(service, Some(account))?;
            *self.reads.borrow_mut().entry(service.to_owned()).or_default() += 1;
            if self.refuse_reads == Some(service) {
                return Err("the user chose Deny (a fake that refuses the read)".into());
            }
            Ok(self.value(service, account).map(ApiKey::new))
        }

        fn write(&self, service: &str, account: &str, secret: &ApiKey) -> Result<(), String> {
            self.called(service, Some(account))?;
            if self.value(service, account).is_some() {
                self.read(service, account)?;
            }
            if self.refuse_writes {
                return Err("the keychain is read-only (a fake that refuses the write)".into());
            }
            let written = if self.garble_writes { format!("{}-garbled", secret.expose()) } else { secret.expose().to_owned() };
            self.items.borrow_mut().insert((service.to_owned(), account.to_owned()), written);
            Ok(())
        }

        fn delete(&self, service: &str, account: &str) -> Result<(), String> {
            self.called(service, Some(account))?;
            if self.refuse_deletes == Some(service) {
                return Err("the item is in use (a fake that refuses the delete)".into());
            }
            self.items.borrow_mut().remove(&(service.to_owned(), account.to_owned()));
            Ok(())
        }
    }

    /// A data folder 0.5.0 used: it holds [`USED_BY_0_5_0`].
    fn used_by_0_5_0() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USED_BY_0_5_0), "{}\n").unwrap();
        dir
    }

    fn item(service: &'static str, account: &str, outcome: Outcome) -> MovedItem {
        MovedItem { service, account: account.to_owned(), outcome }
    }

    #[test]
    fn every_key_under_the_old_names_is_moved_checked_and_then_removed() {
        // Catches a move that leaves a key under the old name (`Secrets` and the sync key's reader
        // then find none, and the user's keys look lost), one that copies without reading the copy
        // back, and one that reads the original more than once: each read of an item whose access
        // list names the old certificate is a macOS prompt, and the design promises one.
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain::as_0_5_0_left_it();
        let moved = move_keychain(dir.path(), &keychain);
        assert_eq!(moved, vec![item(OLD_AI, "gemini", Outcome::Moved), item(OLD_SYNC, "nest-secret", Outcome::Moved)]);
        assert_eq!(keychain.value(NEW_AI, "gemini").as_deref(), Some(GEMINI));
        assert_eq!(keychain.value(NEW_SYNC, "nest-secret").as_deref(), Some(NEST));
        assert!(keychain.under(OLD_AI).is_empty() && keychain.under(OLD_SYNC).is_empty(), "the originals were kept");
        assert_eq!((keychain.reads_of(OLD_AI), keychain.reads_of(OLD_SYNC)), (1, 1), "each original read once");
        assert_eq!(keychain.reads_of(NEW_AI), 1, "the copy was not read back");
        assert_eq!(keychain_alert(&moved), None, "a move that worked put an alert up");
    }

    #[test]
    fn a_key_macos_would_not_let_dibs_read_stays_where_it_was_and_is_said() {
        // The plan's Review Focus 3. Catches a move that, refused the read (the user chose Deny, or
        // the keychain is locked), deletes the original anyway or leaves an empty item under the new
        // name — either is a lost key — and one that says so only in the log, where the person whose
        // Ask has stopped working never looks (AGENTS.md §1.1).
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain { refuse_reads: Some(OLD_AI), ..FakeKeychain::as_0_5_0_left_it() };
        let moved = move_keychain(dir.path(), &keychain);
        assert!(matches!(&moved[0], MovedItem { service: OLD_AI, account, outcome: Outcome::Left(_) } if account == "gemini"), "{moved:?}");
        assert_eq!(keychain.value(OLD_AI, "gemini").as_deref(), Some(GEMINI), "the original was not kept");
        assert!(keychain.under(NEW_AI).is_empty(), "something was written under the new name");

        let alert = keychain_alert(&moved).expect("a key left behind put no alert up");
        assert_eq!(alert.title, "Some saved keys were not moved");
        for needle in ["gemini", OLD_AI, "the next time it starts"] {
            assert!(alert.message.contains(needle), "{needle:?} is not in {:?}", alert.message);
        }
    }

    /// The record a launch leaves once it has checked a copy, read as the file holds it.
    fn record(dir: &Path) -> Option<String> {
        std::fs::read_to_string(dir.join(KEYCHAIN_MOVED)).ok()
    }

    #[test]
    fn a_move_cut_short_after_a_verified_copy_finishes_without_reading_the_original() {
        // The plan's Review Focus 3. A launch that copied a key and read it back equal records so
        // before it removes the original; one that quit in between leaves the key under both names,
        // with the record. Catches a launch that reads the original again to finish — a second
        // prompt, for a copy already checked — and one that never removes it. (Its premise was
        // once "under both names" alone: the controller's ruling of 2026-12-09 lets only a
        // recorded check stand for a read, because a copy that failed its check and could not be
        // taken away is under both names too.)
        let dir = used_by_0_5_0();
        std::fs::write(dir.path().join(KEYCHAIN_MOVED), format!("{OLD_AI} gemini\n")).unwrap();
        let keychain = FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", GEMINI)]);
        assert_eq!(move_keychain(dir.path(), &keychain), vec![item(OLD_AI, "gemini", Outcome::OldDropped)]);
        assert_eq!(keychain.reads_of(OLD_AI), 0, "the original was read again");
        assert_eq!(keychain.value(OLD_AI, "gemini"), None, "the original was not removed");
        assert_eq!(keychain.value(NEW_AI, "gemini").as_deref(), Some(GEMINI));
    }

    #[test]
    fn a_failed_copy_whose_removal_also_fails_keeps_the_original_at_the_next_launch() {
        // Catches the one way the move lost a key: a copy that did not read back the same, which
        // could not be taken away either, left a key under the new name — and the next launch,
        // taking any key there for a move cut short, deleted the original unread. The original
        // is the only good copy; nothing but a recorded check may stand for reading it.
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain {
            garble_writes: true,
            refuse_deletes: Some(NEW_AI),
            ..FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI)])
        };
        let first = move_keychain(dir.path(), &keychain);
        assert!(matches!(&first[..], [MovedItem { outcome: Outcome::Left(_), .. }]), "{first:?}");
        assert!(keychain.value(NEW_AI, "gemini").is_some(), "the premise: the bad copy could not be taken away");

        let next = move_keychain(dir.path(), &keychain);
        assert_eq!(keychain.value(OLD_AI, "gemini").as_deref(), Some(GEMINI), "the original was lost: {next:?}");
        assert!(!matches!(&next[..], [MovedItem { outcome: Outcome::OldDropped, .. }]), "{next:?}");
        assert!(keychain_alert(&next).is_some(), "a key kept beside a bad copy put no alert up");
    }

    #[test]
    fn a_key_under_the_new_name_with_no_record_is_compared_and_a_different_one_keeps_the_original() {
        // Catches a launch that takes a key under the new name for the original's copy without
        // knowing it is: a key saved under the new name since (one typed into Settings while the
        // original was left behind, or a sync key made afresh), or a bad copy a crash left. Read
        // and compared — one prompt — the same key lets the original go; a different one keeps it,
        // and the user is told, because only they know which of the two they want.
        let dir = used_by_0_5_0();
        let same = FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", GEMINI)]);
        assert_eq!(move_keychain(dir.path(), &same), vec![item(OLD_AI, "gemini", Outcome::OldDropped)]);
        assert_eq!(same.reads_of(OLD_AI), 1, "the original was not compared");
        assert_eq!(same.value(OLD_AI, "gemini"), None, "the same key was left under the old name");

        let different = FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", OTHER)]);
        let moved = move_keychain(dir.path(), &different);
        assert_eq!(different.reads_of(OLD_AI), 1, "the original was not compared");
        assert_eq!(different.value(OLD_AI, "gemini").as_deref(), Some(GEMINI), "a different key's original was deleted");
        assert_eq!(different.value(NEW_AI, "gemini").as_deref(), Some(OTHER), "the key under the new name was touched");
        let alert = keychain_alert(&moved).expect("an original kept beside another key put no alert up");
        for needle in ["gemini", OLD_AI, NEW_AI] {
            assert!(alert.message.contains(needle), "{needle:?} is not in {:?}", alert.message);
        }
    }

    #[test]
    fn a_compare_whose_read_is_refused_keeps_the_original() {
        // Catches a launch that, asked to compare a key under both names with no record, takes a
        // refused read — the user chose Deny, or the keychain is locked — for "the same": it would
        // delete the original on the strength of a comparison it never made, and the key under the
        // new name may be a bad copy. Either read refused, the original stays, nothing is recorded
        // as checked, and the user is told.
        for refused in [OLD_AI, NEW_AI] {
            let dir = used_by_0_5_0();
            let keychain = FakeKeychain {
                refuse_reads: Some(refused),
                ..FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", GEMINI)])
            };
            let moved = move_keychain(dir.path(), &keychain);
            assert!(
                matches!(&moved[..], [MovedItem { outcome: Outcome::KeptBeside(_), .. }]),
                "reads of {refused} refused: {moved:?}"
            );
            assert_eq!(keychain.value(OLD_AI, "gemini").as_deref(), Some(GEMINI), "reads of {refused} refused: the original was deleted");
            assert_eq!(keychain.value(NEW_AI, "gemini").as_deref(), Some(GEMINI), "reads of {refused} refused: the new key was touched");
            assert_eq!(record(dir.path()), None, "reads of {refused} refused: a comparison never made was recorded");
            assert!(keychain_alert(&moved).is_some(), "reads of {refused} refused: a key kept beside another put no alert up");
        }
    }

    #[test]
    fn the_record_of_verified_copies_never_holds_a_key() {
        // The record is a plain file in the data folder, outside the Keychain (AGENTS.md §1.4).
        // Catches one that keeps a value — the check that writes it has both the original and the
        // copy in hand — and one that names anything but the service and the account. Left on
        // disk by a launch whose originals would not go, so it is there to read.
        // The API key's original would not go; the sync key's did, and its line went with it.
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain { refuse_deletes: Some(OLD_AI), ..FakeKeychain::as_0_5_0_left_it() };
        let moved = move_keychain(dir.path(), &keychain);
        assert!(
            matches!(&moved[..], [MovedItem { outcome: Outcome::MovedOldKept(_), .. }, MovedItem { outcome: Outcome::Moved, .. }]),
            "{moved:?}"
        );
        let written = record(dir.path()).expect("no record of the checked copy");
        assert_eq!(written, format!("{OLD_AI} gemini\n"), "the record holds more than the service and the account");
        for value in [GEMINI, NEST] {
            assert!(!written.contains(value), "a key is in the record: {written:?}");
        }
        let mut left: Vec<String> = names(dir.path());
        left.retain(|name| name != USED_BY_0_5_0);
        assert_eq!(left, [KEYCHAIN_MOVED], "the record's write left something behind");
    }

    #[test]
    fn a_copy_that_does_not_read_back_the_same_is_taken_away_and_the_original_kept() {
        // Catches a move that trusts the write: a copy that is not the key, left under the new name,
        // is what the next launch would take for a move cut short — and it would then delete the
        // original, the one good copy.
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain { garble_writes: true, ..FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI)]) };
        let moved = move_keychain(dir.path(), &keychain);
        assert!(matches!(&moved[..], [MovedItem { outcome: Outcome::Left(_), .. }]), "{moved:?}");
        assert!(keychain.under(NEW_AI).is_empty(), "the bad copy was left under the new name");
        assert_eq!(keychain.value(OLD_AI, "gemini").as_deref(), Some(GEMINI), "the original was not kept");
        assert!(keychain_alert(&moved).is_some(), "a key left behind put no alert up");
    }

    #[test]
    fn a_folder_0_5_0_never_used_moves_nothing_and_asks_the_keychain_nothing() {
        // Catches a move made on a launch 0.5.0 never preceded — the release's smoke launch, under a
        // scratch HOME, is one — which would then ask the login keychain about the old names and,
        // finding the owner's key there, put a prompt up in the middle of a release.
        let dir = tempfile::tempdir().unwrap();
        let keychain = FakeKeychain::as_0_5_0_left_it();
        assert_eq!(move_keychain(dir.path(), &keychain), Vec::new());
        assert_eq!(keychain.calls.get(), 0, "the keychain was asked something");
        assert_eq!(keychain.value(OLD_AI, "gemini").as_deref(), Some(GEMINI));
        assert_eq!(record(dir.path()), None, "a record was written in a folder 0.5.0 never used");
    }

    #[test]
    fn a_key_moved_whose_original_would_not_go_is_not_said_and_goes_at_the_next_launch() {
        // Catches an alert for a key that works — the copy is checked and in place, and only the
        // original is still there — and a next launch that does not finish the move, or finishes
        // it by reading the original again.
        let dir = used_by_0_5_0();
        let keychain = FakeKeychain { refuse_deletes: Some(OLD_AI), ..FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI)]) };
        let moved = move_keychain(dir.path(), &keychain);
        assert!(matches!(&moved[..], [MovedItem { outcome: Outcome::MovedOldKept(_), .. }]), "{moved:?}");
        assert_eq!(keychain_alert(&moved), None, "a key that works put an alert up");
        assert_eq!(keychain.value(NEW_AI, "gemini").as_deref(), Some(GEMINI));

        let next = FakeKeychain { refuse_deletes: None, ..keychain };
        let reads = next.reads_of(OLD_AI);
        assert_eq!(move_keychain(dir.path(), &next), vec![item(OLD_AI, "gemini", Outcome::OldDropped)]);
        assert_eq!(next.reads_of(OLD_AI), reads, "the next launch read the original again");
        assert!(next.under(OLD_AI).is_empty(), "the next launch left the original");
    }

    #[test]
    fn no_alert_ever_quotes_a_key() {
        // An alert reaches the screen and, through `startup::warn`, the log; the outcomes are logged
        // as the move goes. Catches a reason or a sentence that carries the value it is about — the
        // likeliest place is the check of the copy, which has both in hand. Every outcome is made,
        // so a new one cannot slip past.
        let scenarios = [
            FakeKeychain::as_0_5_0_left_it(),
            FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", GEMINI)]),
            FakeKeychain { refuse_deletes: Some(OLD_AI), ..FakeKeychain::as_0_5_0_left_it() },
            FakeKeychain { refuse_reads: Some(OLD_SYNC), ..FakeKeychain::as_0_5_0_left_it() },
            FakeKeychain { refuse_writes: true, ..FakeKeychain::as_0_5_0_left_it() },
            FakeKeychain { garble_writes: true, ..FakeKeychain::as_0_5_0_left_it() },
            FakeKeychain { refuse_listing: Some(OLD_AI), ..FakeKeychain::as_0_5_0_left_it() },
            FakeKeychain::holding(&[(OLD_AI, "gemini", GEMINI), (NEW_AI, "gemini", OTHER)]),
        ];
        let quotes_no_key = |what: &str| {
            for value in [GEMINI, NEST, OTHER] {
                assert!(!what.contains(value), "a key is quoted in {what:?}");
            }
        };
        let mut every = Vec::new();
        for keychain in &scenarios {
            // A folder each, so no scenario's record of a checked copy reaches the next.
            let dir = used_by_0_5_0();
            let moved = move_keychain(dir.path(), keychain);
            quotes_no_key(&format!("{moved:?}"));
            if let Some(alert) = keychain_alert(&moved) {
                quotes_no_key(&alert.title);
                quotes_no_key(&alert.message);
            }
            every.extend(moved);
        }
        let kinds: BTreeSet<&str> = every
            .iter()
            .map(|item| match item.outcome {
                Outcome::Moved => "Moved",
                Outcome::OldDropped => "OldDropped",
                Outcome::MovedOldKept(_) => "MovedOldKept",
                Outcome::Left(_) => "Left",
                Outcome::KeptBeside(_) => "KeptBeside",
            })
            .collect();
        assert_eq!(
            kinds,
            BTreeSet::from(["KeptBeside", "Left", "Moved", "MovedOldKept", "OldDropped"]),
            "an outcome was never made"
        );
        let alert = keychain_alert(&every).expect("keys left behind put no alert up");
        quotes_no_key(&alert.title);
        quotes_no_key(&alert.message);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_keychain_moves_an_item_between_services_in_a_scratch_keychain() {
        // Catches a `MacKeychain` that does not do what the fake does: an empty listing taken for an
        // error, a missing item read as one, a delete that reads first or leaves the item, a copy
        // under the new name that a read cannot find. Not `#[ignore]`d, unlike `secrets.rs`'s test
        // of `item_is_in`: every item here is made by this process, so its access list trusts this
        // process and no read puts a prompt up. On a keychain of its own, so the login keychain is
        // never touched; the release gate's Mac step runs it.
        use security_framework::os::macos::keychain::CreateOptions;
        use std::process::Command;
        const OLD: &str = "test.dibs.bridge.old";
        const NEW: &str = "test.dibs.bridge.new";
        /// Out of the search list, if it was put there, and off the disk.
        struct Gone(PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/security").arg("delete-keychain").arg(&self.0).status();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dibs-bridge.keychain-db");
        let scratch = CreateOptions::new().password("dibs-bridge-test").create(&path).unwrap();
        let _gone = Gone(path);
        let keychain = MacKeychain::of(scratch);
        let key = ApiKey::new(GEMINI);

        assert_eq!(keychain.accounts(OLD), Ok(Vec::new()), "an empty service is not an error");
        assert_eq!(keychain.read(OLD, "gemini"), Ok(None), "a missing item is not an error");
        keychain.write(OLD, "gemini", &key).unwrap();
        assert_eq!(keychain.accounts(OLD), Ok(vec!["gemini".to_owned()]));
        assert_eq!(keychain.holds(OLD, "gemini"), Ok(true));
        assert_eq!(keychain.holds(NEW, "gemini"), Ok(false));
        assert_eq!(keychain.read(OLD, "gemini"), Ok(Some(key.clone())));

        let moved = move_services(&[(OLD, NEW)], &keychain, &mut Verified::in_folder(dir.path()));
        assert_eq!(moved, vec![item(OLD, "gemini", Outcome::Moved)]);
        assert_eq!(keychain.holds(OLD, "gemini"), Ok(false), "the original is still there");
        assert_eq!(keychain.accounts(OLD), Ok(Vec::new()));
        assert_eq!(keychain.read(NEW, "gemini"), Ok(Some(key)), "the copy is not what was moved");
        assert_eq!(keychain.delete(OLD, "gemini"), Ok(()), "deleting what is gone is not an error");
    }
}
