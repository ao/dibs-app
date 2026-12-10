//! Dibs's files are readable and writable by the user who owns them, and by no one else.
//!
//! Everything Dibs keeps lives in one directory, the bundle id's (`data_dir::current`) —
//! `~/Library/Application Support/com.ataiva.dibs`: `dibs.db` and the `-wal` and `-shm`
//! SQLite keeps beside it, `settings.json` (which holds `clipboard.ignoredApps`, the user's
//! own list of apps they do not trust Dibs with, and the `ai.*` keys),
//! `window-state.json`, any `dibs.db.corrupt-*` that `store::recovery` moved aside, and
//! `blobs/`, where every clipboard flavour of 64 KiB or more is a file of its own. Until
//! this module they were created with the process default, and measured on the user's
//! disk at 0644 and 0755 (roadmap step 4).
//!
//! One thing lives outside it: the diagnostic log, `~/Library/Logs/Dibs/` (see
//! `diagnostics`), where Console looks for a user's logs. It holds no clip text, but its
//! folder and files are made here too, 0700 and 0600, so the rule has no exception.
//!
//! ## What 0600 buys, stated exactly
//!
//! `~/Library` is already `drwx------`, so another account on this Mac cannot reach any of
//! these files today: the parent stops it before a file's own mode is consulted. And no
//! mode stops a process running as the user — the owner bits are that process's bits, and
//! it could `chmod` the file anyway. What App Sandbox or TCC would stop, they stop
//! regardless of mode.
//!
//! What a file's own mode adds is that it **travels with the file**. A copy that keeps each
//! file's mode but not `~/Library`'s — a zip attached to a support request, `cp -p` or
//! `rsync -a` onto an external or shared volume, a folder dropped into a cloud-sync
//! directory, which sits under a home directory other accounts can traverse — is
//! owner-only at 0600 and readable by every account on that machine at 0644. It is also
//! what still holds if an ancestor's mode is ever loosened. Defence in depth, then, and
//! described as such: in place, no other account could read any of it before this module
//! either. (A home directory is `drwxr-x---` with group `staff`, which every local account
//! is in, so a folder directly under it is reachable; `~/Library` is not.)
//!
//! ## Created private, not chmod'd afterwards
//!
//! `open(2)` with `O_CREAT` and mode 0600 is one call, so there is no instant at which the
//! file exists with a looser mode. Writing the file and then `chmod`-ing it leaves a window
//! in which the bytes are there and the mode is not yet. The umask can only remove bits, so
//! it can make these stricter and never looser.
//!
//! SQLite creates `-wal` and `-shm` itself, and gives each **the database file's mode**:
//! `findCreateFileMode` stats the database for a `-wal` or `-journal`,
//! `unixOpenSharedMemory` `fstat`s it for the `-shm`, and `robust_open` applies that mode
//! exactly, ignoring the umask (`sqlite3.c` 3.50.2 in `libsqlite3-sys` 0.35.0, at :45010,
//! :43541 and :39545). So creating `dibs.db` 0600 — [`create_file`], called by
//! `Store::open` — is the whole mechanism for all three, and
//! `a_new_database_and_the_files_sqlite_creates_beside_it_are_owner_only` proves it against
//! a real database.
//!
//! ## Existing installs
//!
//! [`tighten_at_launch`] runs at every launch, before the database is opened, so a sidecar
//! SQLite creates afterwards inherits the tightened mode; it finishes `blobs/` on a thread
//! of its own. It only ever removes group and other bits, never follows a symlink, and
//! never fails a launch.
//!
//! Unix-only, like every target this crate builds for (macOS, and Linux in CI).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Read and write for the owner; nothing for the group or anyone else.
pub const FILE_MODE: u32 = 0o600;
/// The same, plus the search bit a directory needs to be entered.
pub const DIR_MODE: u32 = 0o700;
/// The bits [`tighten`] removes. Everything else about a mode is left as it was.
const GROUP_AND_OTHER: u32 = 0o077;

/// Create `dir` and every missing parent, each one 0700.
///
/// Every level, not only the last: `blobs/` and `blobs/<clip id>/` come out of one call,
/// and each is a listing of what the user copied.
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(DIR_MODE).create(dir)
}

/// Create an empty file at `path`, 0600, if — and only if — nothing is there yet.
///
/// For the database, which SQLite then opens: an empty file is a valid empty database.
///
/// `create_new` rather than `create`, and the reason is not tidiness. Opening and closing
/// *any* descriptor on a SQLite file drops every POSIX advisory lock this process holds on
/// it, SQLite's own included — the documented way to corrupt a database from inside the
/// process that has it open (sqlite.org/howtocorrupt.html §2.2). `create_new` never opens a
/// file that exists; `O_EXCL` also refuses a symlink in the way.
pub fn create_file(path: &Path) -> io::Result<()> {
    match OpenOptions::new().write(true).create_new(true).mode(FILE_MODE).open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// Write `bytes` to `path`, replacing anything there, as a file that is 0600 before its
/// first byte is written.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    open_private(path)?.write_all(bytes)
}

/// How far [`replace`] goes to make its write last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    /// Nothing beyond the rename. Survives Dibs crashing or being killed at any point;
    /// a kernel panic or power loss can leave the newest write missing, or the file empty,
    /// because nothing orders the bytes onto the disk before the name.
    No,
    /// Survives power loss: once [`replace`] returns `Ok`, the new file is what the next
    /// boot finds, and at every moment before that the old one is — on a filesystem that
    /// implements `F_FULLFSYNC`, which `fcntl(2)` lists as APFS, HFS+, FAT and UDF. On one
    /// that refuses it the write degrades to [`Flush::No`] and says so once in the log,
    /// rather than fail every write on that Mac; any other flush failure is still an
    /// error (see [`flush_refused`]).
    ///
    /// Two flushes, and both are `File::sync_all`, which Rust implements on Apple targets as
    /// `fcntl(F_FULLFSYNC)` rather than `fsync`. The distinction is the whole point: macOS's
    /// `fsync(2)` moves the data to the drive and not onto its media — its own man page
    /// says the drive "may not physically write the data to the platters for quite some
    /// time and it may be written in an out-of-order sequence". Measured on this machine:
    /// `sync_all` 2.7 ms median against 0.05 ms for a bare `fsync` — the difference is the
    /// drive-cache flush `fsync` skips. That `sync_all` is the full one is pinned by
    /// `a_real_filesystem_that_refuses_the_full_flush_does_not_fail_the_write`: on devfs,
    /// where a plain `fsync` succeeds, it fails. The first flush puts the bytes on media
    /// before any name can point at them; the second, on the directory, puts the rename
    /// there (`a_power_loss_safe_write_flushes_its_bytes_before_the_rename_and_the_rename_after`).
    ///
    /// The cost, for a settings-sized write on this machine's APFS SSD (200 runs,
    /// 2026-10-14): 6.3 ms median and 11.2 ms p99, against 0.25 ms for the rename alone;
    /// sixty back to back, 496 ms. A 2026-10-13 run measured 6.0 and 13.7 at worst. Paid on
    /// whatever thread writes — the main one, for a setting — so no caller may write per
    /// frame (`settings/store.rs::persist` says how each control avoids it).
    ToStableStorage,
}

/// What [`replace`] did, when it did not fail. An `Err` from `replace` means nothing
/// changed: `path` names what it named before.
#[derive(Debug)]
pub enum Replaced {
    /// `path` holds the new bytes, as durable as the [`Flush`] asked for.
    Done,
    /// `path` holds the new bytes — every reader sees them, and so does every later
    /// launch short of a power loss — but the flush that makes the *rename* survive a
    /// power loss failed, or the directory could not be opened for it. A power loss can
    /// still bring back the old file; never a torn one, because the bytes were flushed
    /// before the rename. Only [`Flush::ToStableStorage`] can end here.
    NotFlushed(io::Error),
}

/// Replace `path` with `bytes` by writing a sibling `.tmp` and renaming it into place, so
/// a reader — including the next launch — sees the old file or the new one and never a
/// partial one. How durable the result is is `flush`'s to say.
///
/// The rename is the commit point, and the result says which side of it a failure fell
/// on: before it, `Err`, and nothing changed; after it, [`Replaced::NotFlushed`], and the
/// new file is in place.
pub fn replace(path: &Path, bytes: &[u8], flush: Flush) -> io::Result<Replaced> {
    replace_with(path, bytes, flush, &mut |file| file.sync_all())
}

/// [`replace`], with the flush passed in. The seam exists because the half of
/// [`Flush::ToStableStorage`] that matters most — the bytes reach the media *before* the
/// rename can — is an ordering, and no check of the finished file's mode or content can
/// see an ordering.
fn replace_with(
    path: &Path,
    bytes: &[u8],
    flush: Flush,
    sync: &mut dyn FnMut(&File) -> io::Result<()>,
) -> io::Result<Replaced> {
    let tmp = sibling_tmp(path);
    let written = write_tmp(&tmp, bytes, flush, sync, path).and_then(|()| fs::rename(&tmp, path));
    if let Err(e) = written {
        // A write that did not reach the rename leaves nothing behind. Most often it is a
        // full disk, and a half-written `settings.json.tmp` would go on holding the space the
        // user is trying to free — measured on a full tmpfs (`tests/chaos_store.rs`).
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if flush == Flush::ToStableStorage {
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        let flushed = File::open(dir).and_then(|dir| refusal_is_not_failure(sync(&dir), path));
        if let Err(e) = flushed {
            return Ok(Replaced::NotFlushed(e));
        }
    }
    Ok(Replaced::Done)
}

/// [`replace_with`]'s first half: the new bytes in `tmp`, flushed when `flush` says so.
fn write_tmp(
    tmp: &Path,
    bytes: &[u8],
    flush: Flush,
    sync: &mut dyn FnMut(&File) -> io::Result<()>,
    path: &Path,
) -> io::Result<()> {
    let mut file = open_private(tmp)?;
    file.write_all(bytes)?;
    if flush == Flush::ToStableStorage {
        refusal_is_not_failure(sync(&file), path)?;
    }
    Ok(())
}

/// A flush's result, except that a filesystem refusing `F_FULLFSYNC` is logged — once per
/// launch — rather than returned. See [`flush_refused`].
fn refusal_is_not_failure(result: io::Result<()>, what: &Path) -> io::Result<()> {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    match result {
        Err(e) if flush_refused(&e) => {
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    "{} is on a filesystem that refuses F_FULLFSYNC ({e}); its writes \
                     survive a crash but not a power loss",
                    what.display()
                );
            }
            Ok(())
        }
        other => other,
    }
}

/// Whether a failed flush is the filesystem declining `F_FULLFSYNC`, rather than the disk
/// failing to take the bytes.
///
/// `fcntl(2)`: `F_FULLFSYNC` "is currently implemented on HFS, MS-DOS (FAT), Universal Disk
/// Format (UDF) and APFS file systems". A filesystem that does not implement it refuses the
/// request. The refusals recognised here are the errnos `intro(2)` defines as an operation
/// that does not apply to the object: `ENODEV` ("Operation not supported by device" — what
/// devfs actually answers, pinned by
/// `a_real_filesystem_that_refuses_the_full_flush_does_not_fail_the_write`), `ENOTSUP` ("not
/// supported for the type of object referenced"; 45 on Apple, which std leaves
/// uncategorised), `ENOTTY` ("Inappropriate ioctl for device") and `EINVAL`, which is also
/// what Linux's `fsync` says of a file that cannot be synced; plus std's own `Unsupported`.
/// Only `ENODEV` has been observed; the rest are what the errno definitions predict.
///
/// SQLite treats *every* `F_FULLFSYNC` failure as a refusal (`full_fsync` in sqlite3.c:
/// "failure indicates that FULLFSYNC isn't supported for this file system") because it then
/// falls back to a plain `fsync`, whose failure it does report. Std has no plain `fsync` on
/// Apple targets, so the fallback here is the rename alone — what every write here had
/// before the flush existed — and the list is of refusals rather than of disk errors on
/// purpose: `EIO`, `ENOSPC` and any errno nobody anticipated reach the settings pane
/// instead of quietly weakening the guarantee — as a failed write when the file's own
/// flush fails, and as [`Replaced::NotFlushed`], saved but unconfirmed, when the
/// directory's does.
fn flush_refused(e: &io::Error) -> bool {
    const ENODEV: i32 = 19;
    const ENOTTY: i32 = 25;
    #[cfg(target_vendor = "apple")]
    const ENOTSUP: i32 = 45;
    #[cfg(target_vendor = "apple")]
    let enotsup = e.raw_os_error() == Some(ENOTSUP);
    #[cfg(not(target_vendor = "apple"))]
    let enotsup = false;
    enotsup
        || matches!(e.raw_os_error(), Some(ENODEV | ENOTTY))
        || matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput)
}

/// `settings.json` → `settings.json.tmp`. Appended to the name, so the temp file of
/// every file this module replaces sorts beside it and is recognisably its own.
fn sibling_tmp(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Open `path` for writing, truncated, as a file that is 0600 before anything is written.
fn open_private(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(FILE_MODE)
        .open(path)?;
    // `mode` applies only when `open(2)` creates the file. One already there — a
    // `settings.json.tmp` left by a crash under an older build, at 0644 — keeps its mode,
    // which the rename would then carry onto `settings.json`. So state it on the
    // descriptor: after the truncate, before the first byte, and through the descriptor
    // rather than the path, which a rename could redirect.
    file.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
    Ok(file)
}

/// What a [`tighten`] pass did. Never an error: the pass itself cannot fail a launch.
#[derive(Debug, Default)]
pub struct Tightened {
    /// Entries whose group and other bits were removed.
    pub changed: usize,
    /// Entries that could not be read or changed, and why.
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// Make an existing install owner-only: `app_dir` itself, every file directly in it, and
/// every directory beneath it with everything inside. Synchronous, start to finish; at
/// launch, [`tighten_at_launch`] splits the same work in two.
///
/// Whatever is in the directory, not a list of the names Dibs writes. It is Dibs's own
/// folder (`data_dir`); a list would be one more thing to update with every new
/// file, and the one name nobody added would be the one that stayed 0644.
///
/// The rules, each with its reason:
///
/// - **Only removes group and other bits** (`mode & !0o077`). A file the user made 0400
///   stays 0400. A tightening that could add a bit is not a tightening.
/// - **Never follows a symlink.** `set_permissions` follows links, so a link inside this
///   directory would let the pass change a file that is not Dibs's. A link here is
///   skipped, as `clips::collect_files` skips one in the blob tree. The type comes from
///   `lstat`; a process that swaps an entry for a link between that `lstat` and the
///   `chmod` must already be able to write this directory — that is, run as this user —
///   and could `chmod` the target itself.
/// - **A directory below `app_dir` is made private last, after everything in it**, and a
///   directory that is already private is not walked. Together those make every launch
///   after the first one free: a private directory is one whose pass finished — anything
///   under it that could not be changed left it loose, to be retried — and everything
///   created inside it since was created private. The blob tree is why this matters: one
///   directory per large clip, and a first pass over 30,007 entries measured 9.3 s of
///   `lstat` and `chmod` (on a loaded machine; ~38 µs and ~124 µs each) against 0.4 ms
///   for the pass after it.
/// - **An entry that vanishes mid-pass is not a failure.** The tree pass runs while
///   capture is live and eviction deletes blob directories; what is gone has nothing left
///   to protect, and counting it would leave `blobs/` loose and re-walked at every launch.
/// - **`app_dir`'s own entries are visited every launch.** They are a dozen `lstat`s, and
///   they are what an older build run against the same folder rewrites at 0644.
/// - **`app_dir` itself is taken as given**, followed if it is a link: a user who moved the
///   folder to another disk and linked it back has told Dibs where its files live, and
///   SQLite and every write here follow the same link.
///
/// The one gap that leaves, named: an older build creating a new `blobs/<id>/` inside an
/// already-private `blobs/` writes it 0755, and this pass will not revisit it. Its contents
/// are still unreachable through the 0700 `blobs/`, in place and in any copy that keeps the
/// tree.
pub fn tighten(app_dir: &Path) -> Tightened {
    let (mut report, trees) = tighten_top_level(app_dir);
    for (dir, mode) in trees {
        tighten_tree(&dir, mode, &mut report);
    }
    report
}

/// [`tighten`], at launch, in two halves — and never an error. A mode Dibs could not
/// tighten costs defence in depth, since `~/Library` is still 0700; a launch that failed
/// over it would cost the user their clipboard.
///
/// The files directly in `app_dir`, and `app_dir` itself, are done before this returns:
/// they are what SQLite and the settings store open next, SQLite copies the database's
/// mode onto any `-wal` or `-shm` it creates, and once `app_dir` is 0700 everything beneath
/// it is unreachable to another account from that moment. The directory trees — `blobs/` —
/// are finished on a thread of their own, because `setup` runs before the first window and
/// a first pass over a large blob tree is seconds. Returns that thread, or `None` when
/// there was nothing left to walk; `lib.rs` lets it run detached.
pub fn tighten_at_launch(app_dir: &Path) -> Option<std::thread::JoinHandle<()>> {
    let (report, trees) = tighten_top_level(app_dir);
    log_pass(app_dir, &report);
    if trees.is_empty() {
        return None;
    }
    let dir = app_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("private-files".into())
        .spawn(move || {
            let mut report = Tightened::default();
            for (tree, mode) in trees {
                tighten_tree(&tree, mode, &mut report);
            }
            log_pass(&dir, &report);
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            tracing::warn!("could not start the pass that makes blobs/ private: {e}");
            None
        }
    }
}

fn log_pass(app_dir: &Path, report: &Tightened) {
    if report.changed > 0 {
        tracing::info!(
            "made {} entries in {} readable by this user only",
            report.changed,
            app_dir.display()
        );
    }
    for (path, e) in &report.failed {
        tracing::warn!("could not make {} private to this user: {e}", path.display());
    }
}

/// Every file directly in `app_dir`, then `app_dir` itself. Returns the directories in it
/// that still need walking, with their modes; a private one is already done.
fn tighten_top_level(app_dir: &Path) -> (Tightened, Vec<(PathBuf, u32)>) {
    let mut report = Tightened::default();
    let mut trees = Vec::new();
    let entries = match fs::read_dir(app_dir) {
        Ok(entries) => entries,
        // Not filtered for `NotFound`, unlike every entry below it: `lib.rs` has just
        // created this directory, so its absence is news.
        Err(e) => {
            report.failed.push((app_dir.to_path_buf(), e));
            return (report, trees);
        }
    };
    for entry in entries {
        match entry {
            Ok(entry) => match classify(&entry, &mut report) {
                Some(Entry::Dir(mode)) if mode & GROUP_AND_OTHER != 0 => {
                    trees.push((entry.path(), mode));
                }
                Some(Entry::File(mode)) => tighten_one(&entry.path(), mode, &mut report),
                _ => {}
            },
            Err(e) => record(&mut report, app_dir, e),
        }
    }
    match fs::metadata(app_dir) {
        Ok(meta) => tighten_one(app_dir, meta.permissions().mode(), &mut report),
        Err(e) => report.failed.push((app_dir.to_path_buf(), e)),
    }
    (report, trees)
}

enum Entry {
    File(u32),
    Dir(u32),
}

/// What `entry` is, from `lstat` — `DirEntry::metadata` on Unix describes a link, not its
/// target. `None` for a link, for anything that is neither a file nor a directory, and for
/// an entry that could not be read.
fn classify(entry: &fs::DirEntry, report: &mut Tightened) -> Option<Entry> {
    let path = entry.path();
    let meta = match entry.metadata() {
        Ok(meta) => meta,
        Err(e) => {
            record(report, &path, e);
            return None;
        }
    };
    let kind = meta.file_type();
    let mode = meta.permissions().mode();
    if kind.is_symlink() {
        tracing::warn!("left a symlink in the app directory alone: {}", path.display());
        None
    } else if kind.is_dir() {
        Some(Entry::Dir(mode))
    } else if kind.is_file() {
        Some(Entry::File(mode))
    } else {
        None
    }
}

fn tighten_tree(dir: &Path, mode: u32, report: &mut Tightened) {
    // Already private means already done. See `tighten` for why that holds.
    if mode & GROUP_AND_OTHER == 0 {
        return;
    }
    let failures_before = report.failed.len();
    match fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => match classify(&entry, report) {
                        Some(Entry::Dir(mode)) => tighten_tree(&entry.path(), mode, report),
                        Some(Entry::File(mode)) => tighten_one(&entry.path(), mode, report),
                        None => {}
                    },
                    Err(e) => record(report, dir, e),
                }
            }
        }
        Err(e) => record(report, dir, e),
    }
    // Last, and only if everything beneath it was done: a private directory is the
    // record that its pass finished.
    if report.failed.len() == failures_before {
        tighten_one(dir, mode, report);
    }
}

fn tighten_one(path: &Path, mode: u32, report: &mut Tightened) {
    let current = mode & 0o7777;
    let private = current & !GROUP_AND_OTHER;
    if private == current {
        return;
    }
    match fs::set_permissions(path, fs::Permissions::from_mode(private)) {
        Ok(()) => report.changed += 1,
        Err(e) => record(report, path, e),
    }
}

/// A failure, unless the entry is simply gone. See `tighten` for why a vanished entry is
/// not one.
fn record(report: &mut Tightened, path: &Path, e: io::Error) {
    if e.kind() != io::ErrorKind::NotFound {
        report.failed.push((path.to_path_buf(), e));
    }
}

/// The positive control every test of a created file's mode leans on, in this module and
/// in each module whose writes go through it. Such a test proves something only if the
/// process default would have produced a looser file: under a `umask` of 077 a plain
/// `fs::write` is already 0600, and every mode assertion passes with the fix reverted —
/// measured, for the blob, settings and window-state tests, before they called this. Fail
/// loudly instead.
#[cfg(test)]
pub(crate) fn assert_the_default_would_be_loose(dir: &Path) {
    let probe = dir.join("control");
    fs::write(&probe, b"x").unwrap();
    let default = fs::symlink_metadata(&probe).unwrap().permissions().mode() & 0o777;
    fs::remove_file(&probe).unwrap();
    assert_ne!(
        default & GROUP_AND_OTHER,
        0,
        "this process's umask already makes new files owner-only ({default:o}), so a mode \
         test cannot tell the fix from its absence"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use tempfile::TempDir;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A plausible existing install, at the modes measured on the user's own disk
    /// (roadmap step 4): every file 0644, every directory 0755.
    fn a_legacy_install() -> (TempDir, PathBuf) {
        let root = TempDir::new().unwrap();
        let app = root.path().join("com.ataiva.dibs");
        fs::create_dir(&app).unwrap();
        set_mode(&app, 0o755);
        for name in [
            "dibs.db",
            "dibs.db-wal",
            "dibs.db-shm",
            "settings.json",
            "settings.json.tmp",
            "window-state.json",
            "dibs.db.corrupt-2026-09-17T12:34:56Z",
            "dibs.db.corrupt-2026-09-17T12:34:56Z-wal",
        ] {
            fs::write(app.join(name), b"bytes").unwrap();
            set_mode(&app.join(name), 0o644);
        }
        let clip = app.join("blobs").join("01J9ZK3Q");
        fs::create_dir_all(&clip).unwrap();
        set_mode(&app.join("blobs"), 0o755);
        set_mode(&clip, 0o755);
        fs::write(clip.join("0-public-png.bin"), b"\x89PNG").unwrap();
        set_mode(&clip.join("0-public-png.bin"), 0o644);
        (root, app)
    }

    fn every_entry(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                every_entry(&path, out);
            }
            out.push(path);
        }
    }

    // ── created private ──────────────────────────────────────────────────

    /// The blob path. A copied screenshot is a file the moment it is written, and
    /// before this it was 0644 like everything else the process creates.
    #[test]
    fn a_file_dibs_writes_is_owner_only_from_the_moment_it_exists() {
        let dir = TempDir::new().unwrap();
        assert_the_default_would_be_loose(dir.path());
        let path = dir.path().join("0-public-png.bin");

        write(&path, b"\x89PNG").unwrap();

        assert_eq!(mode(&path), FILE_MODE);
        assert_eq!(fs::read(&path).unwrap(), b"\x89PNG");
    }

    /// `mode` on `OpenOptions` only applies when `open(2)` creates the file. A
    /// `settings.json.tmp` left at 0644 by a crash under an older build would
    /// otherwise carry its loose mode straight through the rename into
    /// `settings.json`.
    #[test]
    fn a_loose_file_left_by_an_older_build_is_owner_only_once_rewritten() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"old").unwrap();
        set_mode(&path, 0o644);
        fs::write(sibling_tmp(&path), b"stale").unwrap();
        set_mode(&sibling_tmp(&path), 0o644);

        replace(&path, b"{}", Flush::ToStableStorage).unwrap();

        assert_eq!(mode(&path), FILE_MODE);
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        assert!(!sibling_tmp(&path).exists(), "the temporary file is the renamed one");
    }

    /// `blobs/` and `blobs/<clip id>/` are created by one `create_dir_all`, and
    /// both are listings of what the user copied — so every level it creates is
    /// 0700, not only the last.
    #[test]
    fn every_directory_dibs_creates_is_owner_only_at_every_level() {
        let dir = TempDir::new().unwrap();
        assert_the_default_would_be_loose(dir.path());
        let deep = dir.path().join("blobs").join("01J9ZK3Q");

        create_dir_all(&deep).unwrap();

        assert_eq!(mode(&dir.path().join("blobs")), DIR_MODE);
        assert_eq!(mode(&deep), DIR_MODE);
    }

    /// SQLite gives `-wal` and `-shm` the database file's mode, so the database
    /// file is the one this module has to create. And it must never open one that
    /// already exists: closing any descriptor on a database drops every POSIX lock
    /// this process holds on it, including SQLite's own.
    #[test]
    fn a_database_file_is_created_owner_only_and_an_existing_one_is_left_alone() {
        let dir = TempDir::new().unwrap();
        assert_the_default_would_be_loose(dir.path());
        let fresh = dir.path().join("dibs.db");
        create_file(&fresh).unwrap();
        assert_eq!(mode(&fresh), FILE_MODE);
        assert_eq!(fs::metadata(&fresh).unwrap().len(), 0, "an empty file is an empty database");

        let existing = dir.path().join("existing.db");
        fs::write(&existing, b"SQLite format 3\0").unwrap();
        set_mode(&existing, 0o644);
        create_file(&existing).unwrap();
        assert_eq!(fs::read(&existing).unwrap(), b"SQLite format 3\0");
        assert_eq!(mode(&existing), 0o644, "tightening is `tighten`'s job, not the opener's");
    }

    /// Why `create_file` is `create_new` and not `create`, made observable. A
    /// connection here holds a write lock; if `create_file` opened and closed a
    /// descriptor on the same file, the kernel would drop that lock (POSIX locks
    /// belong to the process, and any `close` releases them — howtocorrupt.html
    /// §2.2), and a second process could write over a transaction still in flight.
    /// That second process is `/usr/bin/sqlite3`, because a lock this process drops
    /// is invisible to any connection inside it: SQLite shares lock state between
    /// its own connections in memory.
    #[cfg(target_os = "macos")]
    #[test]
    fn creating_the_database_file_never_drops_a_lock_another_process_must_respect() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        let holder = rusqlite::Connection::open(&db).unwrap();
        holder.execute_batch("CREATE TABLE t(x); BEGIN IMMEDIATE; INSERT INTO t VALUES (1);").unwrap();

        create_file(&db).unwrap();

        let other = std::process::Command::new("/usr/bin/sqlite3")
            .arg(&db)
            .arg("BEGIN IMMEDIATE; INSERT INTO t VALUES (2); COMMIT;")
            .output()
            .expect("/usr/bin/sqlite3 ships with macOS");
        let said = String::from_utf8_lossy(&other.stderr);
        assert!(
            !other.status.success() && said.contains("locked"),
            "another process took the write lock this one still holds: {said}"
        );
        holder.execute_batch("COMMIT;").unwrap();
    }

    /// `F_FULLFSYNC` exists on APFS, HFS+, FAT and UDF (`fcntl(2)`), and a filesystem
    /// without it refuses the request. Treating that refusal as a failed write would
    /// make every settings change fail on that Mac, where before the flush existed it
    /// worked. A disk that fails the flush is a different statement, and still an
    /// error — and so is anything this list did not anticipate.
    #[test]
    fn a_filesystem_that_cannot_flush_is_not_a_failed_write_but_a_failing_disk_is() {
        let os = io::Error::from_raw_os_error;
        assert!(flush_refused(&os(19)), "ENODEV: what devfs actually answers");
        #[cfg(target_vendor = "apple")]
        assert!(flush_refused(&os(45)), "ENOTSUP, which std leaves uncategorised");
        assert!(flush_refused(&os(25)), "ENOTTY: an ioctl the filesystem does not know");
        assert!(flush_refused(&os(22)), "EINVAL");
        assert!(flush_refused(&io::Error::from(io::ErrorKind::Unsupported)));

        assert!(!flush_refused(&os(5)), "EIO is the disk, and the user must hear about it");
        assert!(!flush_refused(&os(28)), "ENOSPC");
        assert!(!flush_refused(&io::Error::from(io::ErrorKind::PermissionDenied)));
    }

    /// The whole of the power-loss claim is an ordering. Without the first flush, a
    /// rename can reach the disk before the bytes it names, and the next boot finds
    /// an empty `settings.json` — which `Settings::load` reads as "every setting at
    /// its default", emptying `clipboard.ignoredApps`. Without the second, the rename
    /// itself may not be there. Neither is visible in the finished file, so the
    /// flush is observed as it happens: what it was given, and what the name held.
    #[test]
    fn a_power_loss_safe_write_flushes_its_bytes_before_the_rename_and_the_rename_after() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"old").unwrap();
        let mut seen: Vec<(bool, u64, Vec<u8>)> = Vec::new();

        replace_with(&path, b"new!", Flush::ToStableStorage, &mut |file| {
            let meta = file.metadata()?;
            seen.push((meta.is_dir(), meta.len(), fs::read(&path)?));
            Ok(())
        })
        .unwrap();

        assert_eq!(seen.len(), 2, "one flush for the bytes, one for the name: {seen:?}");
        let (is_dir, len, held) = &seen[0];
        assert!(!is_dir && *len == 4, "first the file holding the new bytes: {seen:?}");
        assert_eq!(held, b"old", "flushed while the name still pointed at the old file");
        let (is_dir, _, held) = &seen[1];
        assert!(is_dir, "then the directory, which is where a rename is recorded");
        assert_eq!(held, b"new!", "after the rename, not before it");
        assert_eq!(fs::read(&path).unwrap(), b"new!");
    }

    /// `window-state.json` is written on every focus loss and asks for crash safety
    /// only. A flush costs two `F_FULLFSYNC`s, ~6 ms; it must not be paid by a write
    /// that did not ask for it.
    #[test]
    fn a_write_that_asks_only_for_crash_safety_pays_for_no_flush() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("window-state.json");
        let mut flushes = 0;

        replace_with(&path, b"{}", Flush::No, &mut |_| {
            flushes += 1;
            Ok(())
        })
        .unwrap();

        assert_eq!(flushes, 0);
        assert_eq!(fs::read(&path).unwrap(), b"{}");
    }

    /// What a flush failure does to the file, by kind. A refusal still gets the write
    /// — crash-safe, as before the flush existed. A disk that could not take the bytes
    /// must not have the name pointed at them: the old file stays, and the error
    /// reaches the caller, which for a setting is the settings pane.
    #[test]
    fn a_refused_flush_still_writes_but_a_failed_one_leaves_the_old_file_and_says_so() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"old").unwrap();
        let enodev = || io::Error::from_raw_os_error(19);
        let eio = || io::Error::from_raw_os_error(5);

        replace_with(&path, b"new", Flush::ToStableStorage, &mut |_| Err(enodev())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");

        let failed =
            replace_with(&path, b"newer", Flush::ToStableStorage, &mut |_| Err(eio())).unwrap_err();
        assert_eq!(failed.raw_os_error(), Some(5));
        assert_eq!(fs::read(&path).unwrap(), b"new", "the name moved onto bytes the disk refused");
    }

    /// The rename is the commit point. Once it has happened the new file is what every
    /// reader and every later launch sees, so a failure after it — the directory's flush
    /// — is not a failed write, and reporting it as one would be false: the caller would
    /// treat a value that is on disk as one that is not.
    #[test]
    fn a_flush_that_fails_after_the_rename_reports_the_file_replaced_and_not_flushed() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"old").unwrap();
        let mut flushes = 0;

        let replaced = replace_with(&path, b"new", Flush::ToStableStorage, &mut |_| {
            flushes += 1;
            if flushes == 2 { Err(io::Error::from_raw_os_error(5)) } else { Ok(()) }
        })
        .expect("the file was replaced, so this is not an error");

        assert!(
            matches!(&replaced, Replaced::NotFlushed(e) if e.raw_os_error() == Some(5)),
            "{replaced:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    /// The same, from the real filesystem rather than the seam: a directory its owner
    /// can write and enter but not read (0300) takes the temp file and the rename, and
    /// then cannot be opened for its flush.
    #[test]
    fn a_directory_that_cannot_be_opened_for_its_flush_still_has_the_new_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"old").unwrap();
        set_mode(dir.path(), 0o300);

        let replaced = replace(&path, b"new", Flush::ToStableStorage);
        set_mode(dir.path(), 0o700);

        assert!(
            matches!(&replaced, Ok(Replaced::NotFlushed(e)) if e.kind() == io::ErrorKind::PermissionDenied),
            "{replaced:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    /// Two premises of `Flush::ToStableStorage`, checked against the real kernel rather
    /// than a constructed errno. First, that `File::sync_all` is `F_FULLFSYNC` on macOS
    /// and not `fsync`: a plain `fsync` of `/dev/null` succeeds (`os.fsync` in Python,
    /// measured), so only `F_FULLFSYNC` can fail there. Second, what a filesystem that
    /// does not implement it actually says — devfs answers `ENODEV`, "Operation not
    /// supported by device" — and that this module reads that as a refusal rather than
    /// a failed write, or a home folder on such a filesystem could never save a setting.
    #[test]
    fn a_real_filesystem_that_refuses_the_full_flush_does_not_fail_the_write() {
        let null = OpenOptions::new().write(true).open("/dev/null").unwrap();

        #[cfg(target_os = "macos")]
        {
            let refused = null.sync_all().expect_err("sync_all is F_FULLFSYNC, which devfs refuses");
            assert_eq!(refused.raw_os_error(), Some(19), "ENODEV: {refused}");
        }
        assert!(refusal_is_not_failure(null.sync_all(), Path::new("/dev/null")).is_ok());
    }

    // ── existing installs ────────────────────────────────────────────────

    /// The user's real disk today: six files at 0644 and `blobs/` at 0755. Every
    /// one of them, and every quarantined database and leftover `.tmp` beside
    /// them, comes out owner-only.
    #[test]
    fn an_existing_install_is_tightened_to_owner_only_everywhere() {
        let (_root, app) = a_legacy_install();

        let report = tighten(&app);

        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let mut entries = Vec::new();
        every_entry(&app, &mut entries);
        assert_eq!(entries.len(), 11, "the fixture: eight files, two dirs, one blob");
        for path in &entries {
            let want = if path.is_dir() { DIR_MODE } else { FILE_MODE };
            assert_eq!(mode(path), want, "{}", path.display());
        }
        assert_eq!(mode(&app), DIR_MODE);
        assert_eq!(report.changed, 12, "every entry plus the app directory itself");
    }

    /// Run at every launch, so it must be a no-op the second time — and it only
    /// ever removes group and other bits, so a file the user made read-only stays
    /// read-only rather than gaining a write bit.
    #[test]
    fn tightening_twice_changes_nothing_and_never_adds_a_permission() {
        let (_root, app) = a_legacy_install();
        set_mode(&app.join("window-state.json"), 0o444);

        let first = tighten(&app);
        let second = tighten(&app);

        assert!(first.changed > 0);
        assert_eq!(second.changed, 0, "the second launch had nothing left to do");
        assert!(second.failed.is_empty());
        assert_eq!(mode(&app.join("window-state.json")), 0o400);
    }

    /// The one way a chmod pass could reach outside the app-data directory: a
    /// symlink inside it. `set_permissions` follows links, so a link at
    /// `blobs/x -> ~/Documents/taxes.pdf` would change a file that is not Dibs's.
    /// Same rule as `clips::collect_files`: a link here is not ours, so skip it.
    #[test]
    fn tightening_never_follows_a_symlink_out_of_the_app_directory() {
        let (root, app) = a_legacy_install();
        let outside = root.path().join("not-dibs.txt");
        fs::write(&outside, b"someone else's").unwrap();
        set_mode(&outside, 0o644);
        let outside_dir = root.path().join("not-dibs-dir");
        fs::create_dir(&outside_dir).unwrap();
        set_mode(&outside_dir, 0o755);
        symlink(&outside, app.join("settings.json.link")).unwrap();
        symlink(&outside, app.join("blobs").join("01J9ZK3Q").join("1-link.bin")).unwrap();
        symlink(&outside_dir, app.join("blobs").join("linked-dir")).unwrap();

        let report = tighten(&app);

        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(mode(&outside), 0o644, "a file outside the app directory was changed");
        assert_eq!(mode(&outside_dir), 0o755, "a directory outside the app directory was changed");
        assert_eq!(mode(&app.join("settings.json")), FILE_MODE, "and the real files still were");
    }

    /// A failure must never stop a launch, must say where it happened, and must not
    /// stop the rest of the pass. `blobs/` is made private only after everything
    /// under it is, so a pass that could not finish is retried by the next launch
    /// rather than marked done.
    ///
    /// The fixture is a directory its owner cannot list (0o055 — loose, so the pass
    /// must walk it, and unreadable to the owner, whose bits are the only ones that
    /// apply to the owner). The real-world shape is an entry some other uid owns.
    #[test]
    fn a_failure_is_reported_and_the_rest_of_the_install_is_still_tightened() {
        let (_root, app) = a_legacy_install();
        let locked = app.join("blobs").join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("0-public-png.bin"), b"x").unwrap();
        set_mode(&locked, 0o055);

        let report = tighten(&app);
        // Loose again but listable, as a fixed install would be: the retry below has to
        // walk it, and TempDir has to be able to clean it up.
        set_mode(&locked, 0o755);

        assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
        assert!(report.failed[0].0.starts_with(&locked), "{:?}", report.failed);
        assert_eq!(mode(&app.join("dibs.db")), FILE_MODE);
        assert_eq!(mode(&app.join("blobs").join("01J9ZK3Q").join("0-public-png.bin")), FILE_MODE);
        assert_eq!(mode(&app.join("blobs")), 0o755, "an unfinished blobs/ must be retried");

        let retried = tighten(&app);
        assert!(retried.failed.is_empty(), "{:?}", retried.failed);
        assert_eq!(mode(&locked.join("0-public-png.bin")), FILE_MODE);
        assert_eq!(mode(&app.join("blobs")), DIR_MODE);
    }

    /// The launch pass splits in two, because a first pass over a large blob tree is
    /// seconds of `chmod` (measured: 30,007 entries in 9.3 s) and `setup` runs before
    /// the first window. What SQLite and the settings store are about to open — the
    /// files directly in the directory, and the directory itself, whose 0700 then
    /// covers everything beneath it — is done before this returns; the trees are
    /// finished on a thread of their own.
    #[test]
    fn the_launch_pass_finishes_the_top_level_before_returning_and_the_trees_after() {
        let (_root, app) = a_legacy_install();

        let background = tighten_at_launch(&app).expect("blobs/ is loose, so there is a tree to walk");
        for name in ["dibs.db", "dibs.db-wal", "dibs.db-shm", "settings.json"] {
            assert_eq!(mode(&app.join(name)), FILE_MODE, "{name} was not done before returning");
        }
        assert_eq!(mode(&app), DIR_MODE);

        background.join().unwrap();
        assert_eq!(mode(&app.join("blobs").join("01J9ZK3Q").join("0-public-png.bin")), FILE_MODE);
        assert_eq!(mode(&app.join("blobs")), DIR_MODE);
        assert!(tighten_at_launch(&app).is_none(), "a finished install spawns nothing");
    }

    /// The tree pass runs while capture is live, and eviction deletes a clip's blob
    /// directory whenever the history is over budget. An entry that is gone has
    /// nothing left to protect; counting it as a failure would leave `blobs/` loose
    /// and re-walk the whole tree at every launch for no reason.
    #[test]
    fn an_entry_that_vanishes_mid_pass_is_not_a_failure() {
        let root = TempDir::new().unwrap();
        let mut report = Tightened::default();

        tighten_one(&root.path().join("evicted.bin"), 0o100644, &mut report);
        tighten_tree(&root.path().join("evicted"), 0o040755, &mut report);

        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.changed, 0);
    }

    /// `lib.rs` creates the directory first, so this is a directory removed out from
    /// under a running launch — reported, and nothing else.
    #[test]
    fn tightening_a_directory_that_is_not_there_reports_it_and_does_not_panic() {
        let root = TempDir::new().unwrap();
        let report = tighten(&root.path().join("absent"));
        assert_eq!(report.changed, 0);
        assert_eq!(report.failed.len(), 1);
    }
}
