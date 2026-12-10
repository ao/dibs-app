//! Every touch of the disk the file rows make, through one door, counted.
//!
//! The field asks for rows on every keystroke, and three of the bugs this module exists to stop
//! were costs nobody could see: a 12-byte read of every entry listed (which, on a OneDrive or
//! iCloud placeholder, is a download), a `stat` of every match before the list was cut to twelve,
//! and an `open` of a FIFO that never returns. A test cannot see a `std::fs` call, so the calls go
//! through here, and each one is counted **per thread** — the thread a test runs on, or the
//! blocking thread one search runs on — so the claims are counts ("listing a folder of 100 000
//! opens nothing and stats at most twelve") rather than timings, which are the flaky kind.
//!
//! The counters are always on: a thread-local `Cell` increment beside a system call is nothing,
//! and having them in the shipped build is what lets `tests/chaos_files.rs` hold the same bounds
//! from outside the crate.

use std::cell::{Cell, RefCell};
use std::fs::{File, Metadata, ReadDir};
use std::io;
use std::path::{Path, PathBuf};

/// What one thread has asked of the disk since its last [`reset`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// `stat` and `lstat`.
    pub stats: usize,
    /// Folders listed.
    pub read_dirs: usize,
    /// Entries read out of those listings.
    pub entries: usize,
    /// Files opened to read their bytes.
    pub opens: usize,
    /// Extended attributes read.
    pub xattrs: usize,
}

thread_local! {
    static COUNTS: Cell<Counts> = const { Cell::new(Counts { stats: 0, read_dirs: 0, entries: 0, opens: 0, xattrs: 0 }) };
}

thread_local! {
    /// The paths asked about since [`watch`], when a test is watching.
    static WATCHED: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
}

/// Start recording, on this thread, every path the disk is asked about — for a claim about
/// *which* paths a search touched, not only how many: a `stat` under a network volume can wait on
/// its server, so "none under `/Volumes/<x>`" is the bound there, and a count cannot say it.
pub fn watch() {
    WATCHED.with(|w| *w.borrow_mut() = Some(Vec::new()));
}

/// The paths recorded since [`watch`], and the recording stopped.
pub fn watched() -> Vec<PathBuf> {
    WATCHED.with(|w| w.borrow_mut().take().unwrap_or_default())
}

fn note(path: &Path) {
    WATCHED.with(|w| {
        if let Some(paths) = w.borrow_mut().as_mut() {
            paths.push(path.to_path_buf());
        }
    });
}

fn bump(change: impl FnOnce(&mut Counts)) {
    COUNTS.with(|cell| {
        let mut counts = cell.get();
        change(&mut counts);
        cell.set(counts);
    });
}

/// This thread's counts, and zero them.
pub fn reset() -> Counts {
    COUNTS.with(|cell| cell.replace(Counts::default()))
}

/// This thread's counts so far.
pub fn counts() -> Counts {
    COUNTS.with(Cell::get)
}

/// `stat`, following a symlink.
pub fn metadata(path: &Path) -> io::Result<Metadata> {
    bump(|c| c.stats += 1);
    note(path);
    std::fs::metadata(path)
}

/// `lstat`: the entry itself, a symlink as a symlink.
pub fn symlink_metadata(path: &Path) -> io::Result<Metadata> {
    bump(|c| c.stats += 1);
    note(path);
    std::fs::symlink_metadata(path)
}

/// `realpath`. Counted as a stat: it is one per component, but it is one call the caller chose.
pub fn canonicalize(path: &Path) -> io::Result<std::path::PathBuf> {
    bump(|c| c.stats += 1);
    note(path);
    std::fs::canonicalize(path)
}

/// `readlink`: where a link points, as it says it. Counted as a stat.
pub fn read_link(path: &Path) -> io::Result<PathBuf> {
    bump(|c| c.stats += 1);
    note(path);
    std::fs::read_link(path)
}

/// A folder's entries, at most `cap` of them. The listing is lazy, so stopping at the cap stops
/// the reading: a folder of a million files costs `cap` entries, not a million.
pub fn read_dir(path: &Path) -> io::Result<Entries> {
    bump(|c| c.read_dirs += 1);
    note(path);
    Ok(Entries { inner: std::fs::read_dir(path)? })
}

/// [`read_dir`]'s iterator, counting what it yields.
pub struct Entries {
    inner: ReadDir,
}

impl Iterator for Entries {
    type Item = io::Result<std::fs::DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let next = self.inner.next();
        if next.is_some() {
            bump(|c| c.entries += 1);
        }
        next
    }
}

/// Open a **regular file** to read, without ever blocking in `open`.
///
/// [`crate::fs_anchor::CheckedFile`] resolves an intentional link once, then re-verifies the
/// canonical parent and the checked file identity through the shared descriptor walker.
pub fn open_regular(path: &Path) -> io::Result<File> {
    let canonical = canonicalize(path)?;
    let metadata = metadata(&canonical)?;
    let checked = checked_regular(canonical, &metadata)?;
    open_checked_regular(&checked)
}

pub(super) fn checked_regular(
    path: PathBuf,
    metadata: &Metadata,
) -> io::Result<crate::fs_anchor::CheckedFile> {
    crate::fs_anchor::CheckedFile::from_canonical(path, metadata)
}

pub(super) fn open_checked_regular(checked: &crate::fs_anchor::CheckedFile) -> io::Result<File> {
    bump(|c| c.opens += 1);
    note(checked.canonical());
    checked.open()
}

/// Count one extended-attribute read (the call itself is the caller's: it is a `libc` call).
pub fn note_xattr() {
    bump(|c| c.xattrs += 1);
}

/// One entry a walk read without [`read_dir`] (`walkdir`, in `ops`): counted as [`Entries`]
/// counts one, so a claim about how far a walk went can be held.
pub fn note_entry(path: &Path) {
    bump(|c| c.entries += 1);
    note(path);
}
