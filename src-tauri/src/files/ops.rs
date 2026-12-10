//! The file verbs that change the disk, and the one rule they share: **nothing is overwritten,
//! and nothing is deleted.**
//!
//! - **A name that is taken is never written over.** A copy, a duplicate, a zip or a new folder
//!   takes the next free name the way Finder does (`Q3 copy.pdf`, `Q3 copy 2.pdf`, `untitled
//!   folder 2`), claimed atomically: `create_new` for a file, `mkdir` for a folder, a rename that
//!   refuses an existing target (`renamex_np(RENAME_EXCL)` on the Mac, `renameat2
//!   (RENAME_NOREPLACE)` on Linux). A rename onto a taken name is refused and says so.
//! - **A move between disks is a copy and then the Trash** — the source goes to the Trash, never
//!   `unlink`, so it is recoverable — and a move within a disk is one rename.
//! - Trashing is `Bundles::trash` (`NSFileManager trashItemAtURL:`), asked first, elsewhere
//!   (`commands.rs`).
//!
//! Each takes a path the noun check has already accepted ([`super::guard`]).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::system::Runner;

/// How many free names are tried before giving up — Finder stops long before.
const MAX_TRIES: usize = 1000;

/// `Q3.pdf` → (`Q3`, `.pdf`); a folder or a dot-file has no extension — but a package does, as
/// Finder reads it: `Deck.key` → (`Deck`, `.key`), so its copy is `Deck copy.key` and still a deck.
fn split_name(name: &str, is_dir: bool) -> (String, String) {
    if is_dir && !super::is_package(Path::new(name)) {
        return (name.to_owned(), String::new());
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_owned(), name[i..].to_owned()),
        _ => (name.to_owned(), String::new()),
    }
}

/// The free names to try in `dir` for `base`: `base` itself, then `stem 2.ext`, `stem 3.ext`…
/// With `suffix` (" copy"), the first is `stem copy.ext`, then `stem copy 2.ext`.
pub fn candidates<'a>(dir: &'a Path, name: &str, is_dir: bool, suffix: &str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = split_name(name, is_dir);
    let suffix = suffix.to_owned();
    (1..=MAX_TRIES).map(move |n| {
        if n == 1 {
            dir.join(format!("{stem}{suffix}{ext}"))
        } else {
            dir.join(format!("{stem}{suffix} {n}{ext}"))
        }
    })
}

fn taken() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "every name was taken")
}

/// Rename `from` to `to`, refusing if `to` exists — atomically, by the kernel.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
    let b = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
    #[cfg(target_os = "macos")]
    // SAFETY: two NUL-terminated paths that outlive the call; `RENAME_EXCL` is `renamex_np`'s
    // documented flag for "fail if the target exists".
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    // SAFETY: two NUL-terminated paths that outlive the call, both relative to the working
    // directory; `RENAME_NOREPLACE` fails if the target exists.
    let rc = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    // exFAT, FAT and some SMB shares have no exclusive rename (`ENOTSUP`, `EINVAL`): check, then
    // rename. The window between the two is the user's own folder and the user's own keystroke.
    if matches!(err.raw_os_error(), Some(libc::ENOTSUP) | Some(libc::EINVAL)) {
        if std::fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "taken"));
        }
        return std::fs::rename(from, to);
    }
    Err(err)
}

/// Copy one regular file to `to`, which must not exist, keeping what Finder keeps — on the Mac
/// `copyfile(3)` with `COPYFILE_ALL | COPYFILE_EXCL` (extended attributes, tags, ACLs, dates;
/// refused if `to` exists); elsewhere the bytes and the mode.
fn copy_file_new(from: &Path, to: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        const COPYFILE_ALL: u32 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
        extern "C" {
            fn fcopyfile(from: libc::c_int, to: libc::c_int, state: *mut libc::c_void, flags: u32) -> libc::c_int;
        }
        let _ = meta;
        // Descriptors, not paths: the source through the door that opens only a regular file and
        // never blocks (a FIFO swapped in after the caller's `stat` is refused, not waited on), and
        // the target created new — so nothing is written over, as `COPYFILE_EXCL` would promise.
        let src = super::disk::open_regular(from)?;
        let dst = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
        // SAFETY: two open descriptors that outlive the call; a null state is "no state".
        let rc = unsafe { fcopyfile(src.as_raw_fd(), dst.as_raw_fd(), std::ptr::null_mut(), COPYFILE_ALL) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        drop(dst);
        // The file this made, half written, and nothing else.
        let _ = std::fs::remove_file(to);
        Err(err)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut src = super::disk::open_regular(from)?;
        let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
        io::copy(&mut src, &mut dst)?;
        dst.set_permissions(meta.permissions())?;
        Ok(())
    }
}

/// Copy a file or a folder (recursively, symlinks as symlinks) to `to`, which must not exist:
/// every file is created with `create_new` and every folder with `mkdir`, so nothing is written
/// over even if `to` appears mid-copy.
pub fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from)?;
        return std::os::unix::fs::symlink(target, to);
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        return copy_contents(from, to);
    }
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file or a folder"));
    }
    copy_file_new(from, to, &meta)
}

/// The entries of the folder `from` into the folder `to`, made already and empty, each with
/// [`copy_new`]; then `to` given what Finder keeps of a folder — on the Mac its tags, extended
/// attributes, ACL, mode and dates (`copyfile(3)`, `COPYFILE_METADATA`, after the contents, which
/// would move the dates again), elsewhere its mode. A folder moved between disks used to arrive
/// with its mode alone (a nit of the 0.3.0 hunt's).
fn copy_contents(from: &Path, to: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_new(&entry.path(), &to.join(entry.file_name()))?;
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        /// `COPYFILE_ACL | COPYFILE_STAT | COPYFILE_XATTR`: everything but the data.
        const COPYFILE_METADATA: u32 = (1 << 0) | (1 << 1) | (1 << 2);
        extern "C" {
            fn copyfile(from: *const libc::c_char, to: *const libc::c_char, state: *mut libc::c_void, flags: u32) -> libc::c_int;
        }
        let a = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
        let b = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
        // SAFETY: two NUL-terminated paths that outlive the call; a null state is "no state".
        if unsafe { copyfile(a.as_ptr(), b.as_ptr(), std::ptr::null_mut(), COPYFILE_METADATA) } == 0 {
            return Ok(());
        }
        // A disk that takes none of it (some SMB shares) still takes the mode.
    }
    std::fs::set_permissions(to, std::fs::symlink_metadata(from)?.permissions())
}

/// How far [`reads_placeholders`] looks into a folder: entries, and levels.
const PLACEHOLDER_SCAN_ENTRIES: usize = 200_000;
const PLACEHOLDER_SCAN_DEPTH: usize = 64;

/// Whether copying `path` would read a placeholder — it is one, or a folder holding one — and so
/// download it. Metadata only (a `stat` never downloads); never following a link; stepping around
/// Dibs's own folders.
///
/// A scan cut short — past [`PLACEHOLDER_SCAN_ENTRIES`] entries or [`PLACEHOLDER_SCAN_DEPTH`]
/// levels — answers "yes" only where placeholders can be: a cloud folder, or Desktop and
/// Documents, which iCloud can hold. A big local folder (a repository and its `node_modules`, a
/// photo library) cut short is not a cloud one, and asking "download it?" about it would be false.
pub fn reads_placeholders(path: &Path, own: &[PathBuf], home: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if meta.is_file() {
        return crate::vault::scan::is_dataless(&meta);
    }
    if !meta.is_dir() {
        return false;
    }
    let mut seen = 0usize;
    let mut cut_short = false;
    let mut it = walkdir::WalkDir::new(path).follow_links(false).min_depth(1).max_depth(PLACEHOLDER_SCAN_DEPTH).into_iter();
    while let Some(entry) = it.next() {
        let Ok(entry) = entry else { continue };
        super::disk::note_entry(entry.path());
        seen += 1;
        if seen > PLACEHOLDER_SCAN_ENTRIES {
            cut_short = true;
            break;
        }
        if own.iter().any(|o| entry.path().starts_with(o)) {
            if entry.file_type().is_dir() {
                it.skip_current_dir();
            }
            continue;
        }
        if entry.file_type().is_dir() && entry.depth() == PLACEHOLDER_SCAN_DEPTH {
            cut_short = true;
        }
        if entry.file_type().is_file() && entry.metadata().is_ok_and(|m| crate::vault::scan::is_dataless(&m)) {
            return true;
        }
    }
    cut_short && may_hold_placeholders(path, home)
}

/// Where placeholders can be: a cloud folder, or Desktop and Documents (iCloud's "Desktop &
/// Documents Folders") and what is in them — each where it really is, so a link to one is one, and
/// `~/documents/`, which the disk takes for Documents, is Documents. Quick Look's early exit stands
/// on this: judged by the name alone, a deck in Documents reached through a link was never looked
/// into, and Quick Look downloaded it. By name, then one `realpath` (and home's own only for a
/// real path through a `Desktop` or `Documents` outside home as given): never a listing.
pub fn may_hold_placeholders(path: &Path, home: &Path) -> bool {
    let in_desktop_or_documents = |p: &Path, home: &Path| p.starts_with(home.join("Desktop")) || p.starts_with(home.join("Documents"));
    if in_desktop_or_documents(path, home) || super::cloud::cloud_of(path, home).is_some() {
        return true;
    }
    let Ok(real) = super::disk::canonicalize(path) else { return false };
    // Home behind a link (moved to another disk; a test's temporary folder): its real path, asked
    // only when this one could be in its Desktop or Documents — not for every app of `/Applications`
    // Quick Look passes over.
    let maybe_under_real_home = || real.components().any(|c| c.as_os_str() == "Desktop" || c.as_os_str() == "Documents") && !real.starts_with(home);
    in_desktop_or_documents(&real, home)
        || super::cloud::cloud_of_resolved(&real, home).is_some()
        || (maybe_under_real_home() && super::disk::canonicalize(home).is_ok_and(|home| in_desktop_or_documents(&real, &home)))
}

/// Claim the first free name for a copy of `from` in `dir`, and copy it there. Returns where.
///
/// Only the name itself being taken moves on to the next one. A folder's name is claimed first
/// (`mkdir`), so a clash *inside* the copy — `README` and `readme` from a case-sensitive disk,
/// onto one that is not — is that copy failing: what it made is cleared, and it says why, rather
/// than being taken for the name and tried again under `Folder 2` … `Folder 1000`.
pub fn copy_to_free_name(from: &Path, dir: &Path, suffix: &str) -> io::Result<PathBuf> {
    copy_to_free_name_with(from, dir, suffix, &copy_contents)
}

/// [`copy_to_free_name`], with what fills a folder once its name is claimed — `copy_contents`, or
/// a test's.
fn copy_to_free_name_with(from: &Path, dir: &Path, suffix: &str, fill: &dyn Fn(&Path, &Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| io::Error::other("no name"))?;
    let meta = std::fs::symlink_metadata(from)?;
    let folder = meta.is_dir();
    for to in candidates(dir, &name, folder, suffix) {
        if !folder {
            // A file or a link: made new in one call, so `AlreadyExists` is the name and no other.
            match copy_new(from, &to) {
                Ok(()) => return Ok(to),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        match std::fs::create_dir(&to) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
        return match fill(from, &to) {
            Ok(()) => Ok(to),
            Err(e) => {
                // The folder this made, half filled, is ours to clear.
                let _ = std::fs::remove_dir_all(&to);
                Err(if e.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::other("two names in it differ only in case, and the folder it is going to cannot tell them apart")
                } else {
                    e
                })
            }
        };
    }
    Err(taken())
}

/// *Duplicate*: `Q3 copy.pdf` beside it.
pub fn duplicate(path: &Path) -> io::Result<PathBuf> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    copy_to_free_name(path, dir, " copy")
}

/// *New folder*: `untitled folder` (then `untitled folder 2`…) in `dir`.
pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    for to in candidates(dir, "untitled folder", true, "") {
        match std::fs::create_dir(&to) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(taken())
}

/// What a move or a copy did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub to: PathBuf,
    /// The name it has there differs from its own: the original was taken.
    pub renamed: bool,
    /// A move between disks: copied, and the original put in the Trash.
    pub trashed_original: bool,
    /// A move between disks whose original the Trash would not take (a read-only disk): copied,
    /// and the original left where it was — both kept, never one lost.
    pub kept_original: bool,
}

/// *Copy to…*: into `dir`, under its own name or the next free one. Never into itself: a copy of
/// a folder into the folder would copy its own copy until the name was too long.
pub fn copy_into(path: &Path, dir: &Path) -> io::Result<Placed> {
    if std::fs::canonicalize(dir)?.starts_with(std::fs::canonicalize(path)?) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a folder cannot go inside itself"));
    }
    let to = copy_to_free_name(path, dir, "")?;
    Ok(Placed { renamed: to.file_name() != path.file_name(), to, trashed_original: false, kept_original: false })
}

/// *Move to…*: into `dir` — a rename on one disk; between disks a copy, then the original to the
/// Trash through `trash` (never deleted).
pub fn move_into(path: &Path, dir: &Path, trash: &dyn Fn(&Path) -> Result<(), String>) -> io::Result<Placed> {
    use std::os::unix::fs::MetadataExt;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| io::Error::other("no name"))?;
    let real_dir = std::fs::canonicalize(dir)?;
    let real_src = std::fs::canonicalize(path)?;
    if real_dir.starts_with(&real_src) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a folder cannot go inside itself"));
    }
    let src_meta = std::fs::symlink_metadata(path)?;
    // Already there: nothing to move, and no `Q3 2.pdf` beside `Q3.pdf`.
    let real_parent = path.parent().and_then(|p| std::fs::canonicalize(p).ok());
    if real_parent.as_deref() == Some(real_dir.as_path()) {
        return Ok(Placed { to: path.to_path_buf(), renamed: false, trashed_original: false, kept_original: false });
    }
    let same_disk = std::fs::metadata(dir)?.dev() == src_meta.dev();
    if !same_disk {
        return move_across(path, dir, trash);
    }
    for to in candidates(dir, &name, src_meta.is_dir(), "") {
        match rename_no_replace(path, &to) {
            Ok(()) => return Ok(Placed { renamed: to.file_name() != path.file_name(), to, trashed_original: false, kept_original: false }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(taken())
}

/// A move between disks: a copy, then the original to the Trash. When the Trash will not take it
/// — the disk is read-only — the copy stays: it is the user's data, made, and an error would
/// leave them a copy they were told was not made, and a second try a `… 2.app` beside it.
fn move_across(path: &Path, dir: &Path, trash: &dyn Fn(&Path) -> Result<(), String>) -> io::Result<Placed> {
    let placed = copy_into(path, dir)?;
    match trash(path) {
        Ok(()) => Ok(Placed { trashed_original: true, ..placed }),
        Err(e) => {
            tracing::info!("files: copied across disks, and the original stays where it was: {e}");
            Ok(Placed { kept_original: true, ..placed })
        }
    }
}

/// *Rename*: to `name` in the same folder. A taken name is refused, never written over — except
/// the file's own name in another case (`q3.pdf` → `Q3.pdf`), which on a case-insensitive disk
/// is the same entry.
pub fn rename(path: &Path, name: &str) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    let to = dir.join(name);
    if to == path {
        return Ok(to);
    }
    if let (Ok(a), Ok(b)) = (std::fs::symlink_metadata(path), std::fs::symlink_metadata(&to)) {
        if a.dev() == b.dev() && a.ino() == b.ino() {
            // The same entry: only the case differs.
            std::fs::rename(path, &to)?;
            return Ok(to);
        }
    }
    rename_no_replace(path, &to)?;
    Ok(to)
}

/// *Compress*: `Q3.pdf.zip` (or `Q3.pdf 2.zip`) beside it, named and made as Finder makes one —
/// the whole name and `.zip`, by `ditto -c -k --sequesterRsrc --keepParent`. The name is claimed
/// first (`create_new`), so `ditto` writes a file this made and no other.
pub fn zip(path: &Path, runner: &dyn Runner) -> io::Result<PathBuf> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| io::Error::other("no name"))?;
    for to in candidates(dir, &format!("{name}.zip"), false, "") {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(_) => {
                let args: Vec<OsString> = vec![
                    "-c".into(),
                    "-k".into(),
                    "--sequesterRsrc".into(),
                    "--keepParent".into(),
                    path.as_os_str().to_owned(),
                    to.as_os_str().to_owned(),
                ];
                return match runner.run("/usr/bin/ditto", &args) {
                    Ok(()) => Ok(to),
                    Err(e) => {
                        // The empty file this claimed, and nothing else.
                        let _ = std::fs::remove_file(&to);
                        Err(io::Error::other(e))
                    }
                };
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(taken())
}

/// *Eject*: a volume under `/Volumes`, by `diskutil` — never the start-up disk, which appears
/// there as a link to `/`.
pub fn eject(volume: &Path, volumes_dir: &Path, runner: &dyn Runner) -> Result<(), String> {
    if volume.parent() != Some(volumes_dir) {
        return Err("Only a disk in /Volumes can be ejected.".into());
    }
    if std::fs::symlink_metadata(volume).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("That is the disk your Mac starts up from, and it is not ejected.".into());
    }
    runner.run("/usr/sbin/diskutil", &["eject".into(), volume.as_os_str().to_owned()])
}

/// *Open in Terminal*: a new window of the user's terminal in `folder` (a file's folder for a
/// file) — `open -b <terminal> <folder>`, which every one of the three opens a window at. No
/// AppleScript, so no Automation prompt.
pub fn terminal_argv(folder: &Path, terminal: crate::shell::terminal::ShellTerminal) -> Vec<OsString> {
    match terminal {
        crate::shell::terminal::ShellTerminal::Ghostty => vec![
            "-nb".into(),
            terminal.bundle().into(),
            "--args".into(),
            format!("--working-directory={}", folder.to_string_lossy()).into(),
        ],
        _ => vec!["-b".into(), terminal.bundle().into(), folder.as_os_str().to_owned()],
    }
}

/// *Open in editor* / *Open with*: `open -b <bundle> <path>` or `open -a <app> <path>`.
pub fn open_with_argv(path: &Path, app: &OpenWith<'_>) -> Vec<OsString> {
    let (flag, value): (&str, OsString) = match app {
        OpenWith::Bundle(id) => ("-b", (*id).into()),
        OpenWith::App(path) => ("-a", path.as_os_str().to_owned()),
        OpenWith::TextEditor => return vec!["-t".into(), path.as_os_str().to_owned()],
    };
    vec![flag.into(), value, path.as_os_str().to_owned()]
}

pub enum OpenWith<'a> {
    Bundle(&'a str),
    App(&'a Path),
    /// The user's default text editor (`open -t`).
    TextEditor,
}

// ─── Get info and the folder summary ──────────────────────────────────────────

/// `1.2 MB` — decimal, as Finder counts.
pub fn human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["bytes", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} {}", if bytes == 1 { "byte" } else { "bytes" });
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// What a bounded walk of a folder found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walked {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    /// Files whose bytes are in the cloud.
    pub placeholders: u64,
    /// Extensions by count, lower case.
    pub kinds: Vec<(String, u64)>,
    pub largest: Option<(PathBuf, u64)>,
    pub newest: Option<(PathBuf, std::time::SystemTime)>,
    /// The walk stopped at its limit: there is more.
    pub partial: bool,
    /// Folders stepped around because they are fenced ([`super::fence`]): Desktop, Documents,
    /// Downloads, a disk, a cloud, apps' data — read only when the user goes into one.
    pub skipped: u64,
}

/// The most entries a summary looks at, and how deep.
pub const SUMMARY_MAX_ENTRIES: usize = 20_000;
pub const SUMMARY_MAX_DEPTH: usize = 8;

/// Walk `folder` — no symlink followed, at most [`SUMMARY_MAX_ENTRIES`] entries and
/// [`SUMMARY_MAX_DEPTH`] deep, stepping around Dibs's own folders (`own`) and every folder the
/// fence stands at (counted in [`Walked::skipped`]) — so Get info on Home asks for no privacy
/// prompt and enumerates no cloud — and, in a cloud (where it really is: a link to one too),
/// staying in the folder itself (a walk of a OneDrive tree is a provider enumerating it). Reads
/// metadata only — never a file's bytes.
pub fn walk(folder: &Path, own: &[PathBuf], fence: &super::fence::Fence) -> Walked {
    let depth = if super::cloud::cloud_of_target(folder, fence.home()).is_some() { 1 } else { SUMMARY_MAX_DEPTH };
    walk_with_depth(folder, own, fence, depth)
}

fn walk_with_depth(folder: &Path, own: &[PathBuf], fence: &super::fence::Fence, depth: usize) -> Walked {
    use std::collections::HashMap;
    let mut out = Walked::default();
    let mut kinds: HashMap<String, u64> = HashMap::new();
    let mut seen = 0usize;
    // Where the walk really is, once, so a folder in it is judged where it really is too (the
    // walk follows no link below its start, so the rest of each path is as listed).
    let real_root = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut it = walkdir::WalkDir::new(folder).follow_links(false).min_depth(1).max_depth(depth).into_iter();
    while let Some(entry) = it.next() {
        let Ok(entry) = entry else { continue };
        seen += 1;
        if seen > SUMMARY_MAX_ENTRIES {
            out.partial = true;
            break;
        }
        let path = entry.path();
        if own.iter().any(|o| path.starts_with(o)) {
            if entry.file_type().is_dir() {
                it.skip_current_dir();
            }
            continue;
        }
        let ft = entry.file_type();
        if ft.is_dir() {
            let real = path.strip_prefix(folder).map(|rest| real_root.join(rest)).unwrap_or_else(|_| path.to_path_buf());
            if fence.stands_at(path) || fence.stands_at(&real) {
                out.skipped += 1;
                it.skip_current_dir();
                continue;
            }
            out.folders += 1;
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        out.files += 1;
        let Ok(meta) = entry.metadata() else { continue };
        let len = meta.len();
        out.bytes += len;
        if crate::vault::scan::is_dataless(&meta) {
            out.placeholders += 1;
        }
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_else(|| "no extension".into());
        *kinds.entry(ext).or_default() += 1;
        if out.largest.as_ref().is_none_or(|(_, b)| len > *b) {
            out.largest = Some((path.to_path_buf(), len));
        }
        if let Ok(modified) = meta.modified() {
            if out.newest.as_ref().is_none_or(|(_, t)| modified > *t) {
                out.newest = Some((path.to_path_buf(), modified));
            }
        }
    }
    let mut kinds: Vec<(String, u64)> = kinds.into_iter().collect();
    kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out.kinds = kinds;
    out
}

/// How a walk's [`Walked::skipped`] reads: "skipped 3 folders Dibs reads only when you go into
/// them".
fn skipped(n: u64) -> String {
    format!("skipped {n} {} Dibs reads only when you go into {}", if n == 1 { "folder" } else { "folders" }, if n == 1 { "it" } else { "them" })
}

/// *Summarise folder*, offline: what is in it, in a few lines.
pub fn summary(folder: &Path, own: &[PathBuf], fence: &super::fence::Fence) -> String {
    let w = walk(folder, own, fence);
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.to_string_lossy().into_owned());
    let mut lines = vec![format!(
        "{name} — {} {} in {} {}, {}{}",
        w.files,
        if w.files == 1 { "file" } else { "files" },
        w.folders,
        if w.folders == 1 { "folder" } else { "folders" },
        human_size(w.bytes),
        if w.partial { " (at least — it is large, and the count stopped)" } else { "" },
    )];
    if !w.kinds.is_empty() {
        let top: Vec<String> = w.kinds.iter().take(5).map(|(k, n)| format!("{k} {n}")).collect();
        lines.push(format!("Mostly: {}", top.join(", ")));
    }
    if let Some((path, bytes)) = &w.largest {
        lines.push(format!("Largest: {} ({})", rel(path, folder), human_size(*bytes)));
    }
    if let Some((path, _)) = &w.newest {
        lines.push(format!("Newest: {}", rel(path, folder)));
    }
    if w.placeholders > 0 {
        lines.push(format!("{} not on this Mac (in the cloud)", w.placeholders));
    }
    if w.skipped > 0 {
        let line = skipped(w.skipped);
        lines.push(format!(
            "{}{} — Desktop, Documents, Downloads, disks, clouds and apps' data are not counted from above.",
            line[..1].to_uppercase(),
            &line[1..]
        ));
    }
    lines.join("\n")
}

fn rel(path: &Path, base: &Path) -> String {
    path.strip_prefix(base).unwrap_or(path).to_string_lossy().into_owned()
}

/// *Get info*: kind, size, where, dates, and whether it is in the cloud — one stat (and a bounded
/// walk for a folder's size, which says how many folders it stepped around).
pub fn info(path: &Path, own: &[PathBuf], fence: &super::fence::Fence) -> io::Result<String> {
    let home = fence.home();
    let link = std::fs::symlink_metadata(path)?;
    let meta = std::fs::metadata(path).unwrap_or_else(|_| link.clone());
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut parts = vec![name];
    if meta.is_dir() && super::is_package(path) {
        // A package is a document: its kind and its size, as Finder says them.
        let w = walk(path, own, fence);
        let kind = path.extension().map(|e| e.to_string_lossy().to_ascii_uppercase()).unwrap_or_else(|| "package".into());
        parts.push(format!("{kind} · {}{}", human_size(w.bytes), if w.partial { "+" } else { "" }));
    } else if meta.is_dir() {
        let w = walk(path, own, fence);
        parts.push(format!(
            "folder · {} items, {}{}",
            w.files + w.folders,
            human_size(w.bytes),
            if w.partial { "+" } else { "" }
        ));
        if w.skipped > 0 {
            parts.push(skipped(w.skipped));
        }
    } else {
        let kind = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_uppercase()).unwrap_or_else(|| "file".into());
        parts.push(format!("{kind} · {}", human_size(meta.len())));
    }
    if link.file_type().is_symlink() {
        if let Ok(target) = std::fs::read_link(path) {
            parts.push(format!("alias to {}", super::display(&target, home)));
        }
    }
    if let Some(cloud) = super::cloud::cloud_of_entry(path, home) {
        parts.push(if crate::vault::scan::is_dataless(&meta) {
            format!("in {} — not on this Mac", cloud.friendly())
        } else {
            format!("in {}", cloud.friendly())
        });
    }
    if let Some(parent) = path.parent() {
        parts.push(format!("in {}", super::friendly(parent, home)));
    }
    if let Ok(modified) = meta.modified() {
        if let Ok(age) = std::time::SystemTime::now().duration_since(modified) {
            parts.push(format!("modified {}", ago(age.as_secs())));
        }
    }
    Ok(parts.join(" · "))
}

fn ago(secs: u64) -> String {
    match secs {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::fence::{Fence, VOLUMES};
    use crate::files::system::FakeRunner;

    fn fence(home: &Path) -> Fence<'_> {
        Fence::new(home, Path::new(VOLUMES))
    }

    #[test]
    fn a_taken_name_is_never_written_over_and_the_next_free_one_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Q3.pdf");
        std::fs::write(&file, "original").unwrap();
        let first = duplicate(&file).unwrap();
        let second = duplicate(&file).unwrap();
        assert_eq!(first.file_name().unwrap(), "Q3 copy.pdf");
        assert_eq!(second.file_name().unwrap(), "Q3 copy 2.pdf");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "original");

        let folder = dir.path().join("Clients");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "a").unwrap();
        let copy = duplicate(&folder).unwrap();
        assert_eq!(copy.file_name().unwrap(), "Clients copy");
        assert_eq!(std::fs::read_to_string(copy.join("a.txt")).unwrap(), "a");

        assert_eq!(new_folder(dir.path()).unwrap().file_name().unwrap(), "untitled folder");
        assert_eq!(new_folder(dir.path()).unwrap().file_name().unwrap(), "untitled folder 2");
    }

    #[test]
    fn a_move_or_copy_into_a_folder_with_that_name_keeps_both() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("Q3.pdf"), "mine").unwrap();
        std::fs::write(b.join("Q3.pdf"), "theirs").unwrap();

        let copied = copy_into(&a.join("Q3.pdf"), &b).unwrap();
        assert_eq!(copied.to, b.join("Q3 2.pdf"));
        assert!(copied.renamed);
        assert_eq!(std::fs::read_to_string(b.join("Q3.pdf")).unwrap(), "theirs", "written over");

        let no_trash = |_: &Path| -> Result<(), String> { panic!("a move on one disk trashed something") };
        let moved = move_into(&a.join("Q3.pdf"), &b, &no_trash).unwrap();
        assert_eq!(moved.to, b.join("Q3 3.pdf"));
        assert!(!a.join("Q3.pdf").exists());
        assert_eq!(std::fs::read_to_string(b.join("Q3.pdf")).unwrap(), "theirs");

        // Not into itself.
        assert!(move_into(&a, &a, &no_trash).is_err());
    }

    #[test]
    fn a_folder_is_never_copied_into_itself_and_a_move_to_where_it_is_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Clients");
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        assert_eq!(copy_into(&folder, &folder).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(copy_into(&folder, &folder.join("inner")).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        std::fs::write(folder.join("a.txt"), "a").unwrap();
        let no_trash = |_: &Path| -> Result<(), String> { panic!("trashed") };
        let placed = move_into(&folder.join("a.txt"), &folder, &no_trash).unwrap();
        assert_eq!(placed.to, folder.join("a.txt"));
        assert!(!folder.join("a 2.txt").exists());
        // Nothing here is in the cloud, so a copy reads no placeholder.
        assert!(!reads_placeholders(&folder, &[], dir.path()));
    }

    /// The re-check's N1: a scan cut short used to answer "it is in the cloud" for any big folder.
    #[test]
    fn a_big_local_folder_cut_short_is_not_taken_for_a_cloud_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        // Deeper than the scan looks: cut short by depth.
        let mut deep = home.join("src/repo");
        for i in 0..(PLACEHOLDER_SCAN_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        assert!(!reads_placeholders(&home.join("src/repo"), &[], &home), "a local folder was taken for a cloud one");
        // The same shape where iCloud can hold files is asked about.
        let mut docs = home.join("Documents/repo");
        for i in 0..(PLACEHOLDER_SCAN_DEPTH + 2) {
            docs = docs.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&docs).unwrap();
        assert!(reads_placeholders(&home.join("Documents/repo"), &[], &home));
    }

    #[test]
    fn a_rename_onto_a_taken_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b").unwrap();
        let err = rename(&dir.path().join("a.txt"), "b.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(dir.path().join("b.txt")).unwrap(), "b");
        assert_eq!(rename(&dir.path().join("a.txt"), "c.txt").unwrap(), dir.path().join("c.txt"));
    }

    #[test]
    fn a_zip_claims_its_name_first_and_ditto_is_given_it_as_an_argument() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("$(rm -rf ~)");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(dir.path().join("$(rm -rf ~).zip"), "someone else's").unwrap();
        let runner = FakeRunner::default();
        let to = zip(&folder, &runner).unwrap();
        assert_eq!(to.file_name().unwrap(), "$(rm -rf ~) 2.zip");
        let ran = runner.ran();
        assert_eq!(ran[0].0, "/usr/bin/ditto");
        assert_eq!(ran[0].1.last().unwrap(), to.as_os_str());
        assert_eq!(std::fs::read_to_string(dir.path().join("$(rm -rf ~).zip")).unwrap(), "someone else's");

        // A failed ditto leaves no empty zip behind.
        let failing = FakeRunner { fail: Some("/usr/bin/ditto".into()), ..FakeRunner::default() };
        assert!(zip(&folder, &failing).is_err());
        assert!(!dir.path().join("$(rm -rf ~) 3.zip").exists());
    }

    #[test]
    fn only_a_volume_can_be_ejected() {
        let runner = FakeRunner::default();
        assert!(eject(Path::new("/Users/me"), Path::new("/Volumes"), &runner).is_err());
        assert!(eject(Path::new("/Volumes/Backup/sub"), Path::new("/Volumes"), &runner).is_err());
        eject(Path::new("/Volumes/Backup"), Path::new("/Volumes"), &runner).unwrap();
        assert_eq!(runner.ran()[0].0, "/usr/sbin/diskutil");
    }

    #[test]
    fn a_summary_steps_around_dibs_folders_and_says_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("dibs.db"), vec![0u8; 5000]).unwrap();
        std::fs::create_dir_all(home.join("Library/Docs")).unwrap();
        std::fs::write(home.join("Library/Docs/a.pdf"), "pdf").unwrap();
        std::fs::write(home.join("Library/Docs/b.pdf"), "pdfpdf").unwrap();
        let w = walk(&home.join("Library"), std::slice::from_ref(&own), &fence(home));
        assert_eq!(w.files, 2, "{w:?}");
        assert_eq!(w.bytes, 9);
        assert_eq!(w.kinds, [("pdf".to_owned(), 2)]);
        let text = summary(&home.join("Library"), &[own], &fence(home));
        assert!(text.starts_with("Library — 2 files"), "{text}");
        assert!(!text.contains("dibs.db"), "{text}");
    }

    #[test]
    fn terminal_and_editor_are_fixed_programs_with_the_path_as_an_argument() {
        use crate::shell::terminal::ShellTerminal;
        let folder = Path::new("/Users/me/my folder; rm -rf ~");
        assert_eq!(
            terminal_argv(folder, ShellTerminal::Terminal),
            ["-b", "com.apple.Terminal", "/Users/me/my folder; rm -rf ~"].map(OsString::from)
        );
        assert_eq!(open_with_argv(folder, &OpenWith::TextEditor), ["-t", "/Users/me/my folder; rm -rf ~"].map(OsString::from));
        assert_eq!(human_size(999), "999 bytes");
        assert_eq!(human_size(1_250_000), "1.2 MB");
    }

    fn home_in(dir: &tempfile::TempDir) -> PathBuf {
        std::fs::canonicalize(dir.path()).unwrap()
    }

    fn write_all(home: &Path, files: &[&str]) {
        for f in files {
            let path = home.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
    }

    /// The 0.3.0 hunt's 1: a cloud was judged by the path as given, so `~/Dropbox` — a link to
    /// `~/Library/CloudStorage/Dropbox`, as Dropbox makes it — was walked eight levels deep, said
    /// nothing of the cloud in Get info, and a copy cut short there was not asked about.
    #[test]
    fn a_link_into_a_cloud_is_walked_scanned_and_described_as_the_cloud_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        let dropbox = home.join("Library/CloudStorage/Dropbox");
        write_all(&home, &["Library/CloudStorage/Dropbox/a/b/deep.txt"]);
        std::os::unix::fs::symlink(&dropbox, home.join("Dropbox")).unwrap();
        let w = walk(&home.join("Dropbox"), &[], &fence(&home));
        assert_eq!((w.files, w.folders), (0, 1), "a cloud is looked at one level deep: {w:?}");
        let about = info(&home.join("Dropbox/a/b/deep.txt"), &[], &fence(&home)).unwrap();
        assert!(about.contains("in Dropbox"), "{about}");
        let mut deep = dropbox.join("repo");
        for i in 0..(PLACEHOLDER_SCAN_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        assert!(reads_placeholders(&home.join("Dropbox/repo"), &[], &home), "a cloud folder cut short is asked about");
    }

    /// The hunt's 3: Get info and Summarise on Home, `~/Library` or `~/Library/CloudStorage`
    /// walked eight levels into every cloud (a provider enumerating it), every app's container
    /// (macOS 14's "access data from other apps"), iCloud, and Desktop, Documents and Downloads —
    /// a privacy prompt each. From above, a walk steps around them, and says how many.
    #[test]
    fn a_walk_from_above_steps_around_private_folders_clouds_and_apps_data_and_says_how_many() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        write_all(
            &home,
            &[
                "Library/CloudStorage/OneDrive-x/a/b/deep.txt",
                "Library/Containers/com.apple.Notes/Data/f.txt",
                "Library/Group Containers/group.com.apple.notes/g.txt",
                "Library/Mobile Documents/com~apple~CloudDocs/n.txt",
                "Desktop/d.txt",
                "Documents/e.txt",
                "Downloads/g.txt",
                "src/k.txt",
            ],
        );
        let w = walk(&home, &[], &fence(&home));
        assert_eq!(w.files, 1, "{w:?}");
        assert_eq!(walk(&home.join("Library"), &[], &fence(&home)).files, 0);
        assert_eq!(walk(&home.join("Library/CloudStorage"), &[], &fence(&home)).files, 0);
        // Asked of one of them, it is the user's own choice, and looked in.
        assert_eq!(walk(&home.join("Documents"), &[], &fence(&home)).files, 1);
        let about = info(&home, &[], &fence(&home)).unwrap();
        assert!(about.contains("skipped 7 folders"), "{about}");
    }

    /// The re-check of the hunt's 3: a walk from Home or `~/Library` read Contacts' and Calendars'
    /// data (a privacy prompt each), Mail, Messages and Safari (Full Disk Access) and the Photos
    /// library. Stepped around and counted, as Desktop is; the folders beside them still walked.
    #[test]
    fn a_walk_from_above_steps_around_the_data_a_privacy_setting_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(&dir);
        write_all(
            &home,
            &[
                "Library/Application Support/AddressBook/Sources/a.abcddb",
                "Library/Calendars/Calendar Cache",
                "Library/Mail/V10/MailData/Envelope Index",
                "Library/Messages/chat.db",
                "Library/Safari/History.db",
                "Library/Cookies/Cookies.binarycookies",
                "Pictures/Photos Library.photoslibrary/database/Photos.sqlite",
                "Library/Application Support/Code/settings.json",
                "Pictures/holiday.jpg",
            ],
        );
        let w = walk(&home, &[], &fence(&home));
        assert_eq!((w.files, w.skipped), (2, 7), "{w:?}");
        assert_eq!(walk(&home.join("Library"), &[], &fence(&home)).files, 1);
    }

    /// The hunt's 6: a folder from a case-sensitive disk holding `README` and `readme`, copied to
    /// a case-insensitive one, clashes *inside* the copy — and the clash was taken for the name
    /// being taken: `Folder`, `Folder 2` … `Folder 1000`, each a half copy left behind.
    #[test]
    fn a_clash_inside_a_folder_being_copied_is_not_taken_for_its_name_being_taken() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("Folder");
        let into = dir.path().join("into");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        let calls = std::cell::Cell::new(0);
        let clash = |_: &Path, _: &Path| -> io::Result<()> {
            calls.set(calls.get() + 1);
            Err(io::Error::new(io::ErrorKind::AlreadyExists, "README and readme"))
        };
        assert!(copy_to_free_name_with(&from, &into, "", &clash).is_err());
        assert_eq!(calls.get(), 1, "tried again under another name");
        assert!(std::fs::read_dir(&into).unwrap().next().is_none(), "a half copy was left behind");
    }

    /// The hunt's 7: a move off a read-only disk image copies, then cannot put the original in the
    /// Trash — and said it had failed, though the copy was made; trying again made `… 2.app`.
    #[test]
    fn a_move_between_disks_whose_original_will_not_go_to_the_trash_keeps_both() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("Q3.pdf"), "mine").unwrap();
        let refuse = |_: &Path| -> Result<(), String> { Err("the disk is read-only".into()) };
        let placed = move_across(&a.join("Q3.pdf"), &b, &refuse).expect("the copy is the user's data, and it is there");
        assert!(!placed.trashed_original);
        assert_eq!(std::fs::read_to_string(b.join("Q3.pdf")).unwrap(), "mine");
        assert!(a.join("Q3.pdf").exists());
    }

    /// The hunt's 8: a package's extension was never split, so a duplicate of `Deck.key` was
    /// `Deck.key copy` — a folder Keynote no longer opens. Finder's names, and a folder with a dot
    /// in its name (`v1.2`) is still not split.
    #[test]
    fn a_package_is_named_as_finder_names_it_and_a_folder_with_a_dot_is_not_split() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        for d in ["Deck.key/Data", "Notes.rtfd", "v1.2", "other"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join("Q3.pdf"), "%PDF").unwrap();
        assert_eq!(duplicate(&dir.path().join("Deck.key")).unwrap().file_name().unwrap(), "Deck copy.key");
        assert_eq!(duplicate(&dir.path().join("v1.2")).unwrap().file_name().unwrap(), "v1.2 copy");
        copy_into(&dir.path().join("Notes.rtfd"), &other).unwrap();
        assert_eq!(copy_into(&dir.path().join("Notes.rtfd"), &other).unwrap().to.file_name().unwrap(), "Notes 2.rtfd");
        // Compress keeps the whole name, as Finder's does.
        let runner = FakeRunner::default();
        assert_eq!(zip(&dir.path().join("Q3.pdf"), &runner).unwrap().file_name().unwrap(), "Q3.pdf.zip");
        assert_eq!(zip(&dir.path().join("Deck.key"), &runner).unwrap().file_name().unwrap(), "Deck.key.zip");
    }

    /// A nit of the hunt's: `/Volumes/Macintosh HD` is the start-up disk, a link to `/`; Eject
    /// would ask `diskutil` to eject the disk Dibs runs from.
    #[test]
    fn the_start_up_disk_is_never_ejected() {
        let dir = tempfile::tempdir().unwrap();
        let volumes = dir.path().join("Volumes");
        std::fs::create_dir_all(&volumes).unwrap();
        std::os::unix::fs::symlink("/", volumes.join("Macintosh HD")).unwrap();
        let runner = FakeRunner::default();
        assert!(eject(&volumes.join("Macintosh HD"), &volumes, &runner).is_err());
        assert!(runner.ran().is_empty(), "{:?}", runner.ran());
    }

    /// A disk image of the kind `hdiutil` makes, attached out of sight under `at`, and detached when
    /// dropped — for the two clashes a temporary folder on the start-up disk cannot have.
    #[cfg(target_os = "macos")]
    struct Image {
        mount: PathBuf,
    }

    #[cfg(target_os = "macos")]
    impl Image {
        fn new(at: &Path, fs: &str, read_only: bool, fill: impl FnOnce(&Path)) -> Image {
            let hdiutil = |args: &[&std::ffi::OsStr]| {
                let out = std::process::Command::new("/usr/bin/hdiutil").args(args).output().unwrap();
                assert!(out.status.success(), "hdiutil {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            };
            let os = std::ffi::OsStr::new;
            let image = at.join("disk.dmg");
            let mount = at.join("mounted");
            std::fs::create_dir_all(&mount).unwrap();
            hdiutil(&[os("create"), os("-quiet"), os("-size"), os("16m"), os("-fs"), os(fs), os("-volname"), os("DibsTest"), image.as_os_str()]);
            let attach = |read_only: bool| {
                let mut args = vec![os("attach"), os("-quiet"), os("-nobrowse")];
                if read_only {
                    args.push(os("-readonly"));
                }
                args.extend([os("-mountpoint"), mount.as_os_str(), image.as_os_str()]);
                hdiutil(&args);
            };
            attach(false);
            fill(&mount);
            if read_only {
                hdiutil(&[os("detach"), os("-quiet"), mount.as_os_str()]);
                attach(true);
            }
            Image { mount }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Image {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(&self.mount).output();
        }
    }

    /// The hunt's 6 on a real disk: `README` and `readme` on a case-sensitive volume, copied to the
    /// start-up disk, which is not. One refusal, and nothing left behind.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "makes and attaches a disk image with hdiutil"]
    fn a_folder_from_a_case_sensitive_disk_that_clashes_is_refused_once_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let image = Image::new(dir.path(), "Case-sensitive APFS", false, |disk| {
            std::fs::create_dir_all(disk.join("Folder")).unwrap();
            std::fs::write(disk.join("Folder/README"), "upper").unwrap();
            std::fs::write(disk.join("Folder/readme"), "lower").unwrap();
        });
        let into = dir.path().join("into");
        std::fs::create_dir_all(&into).unwrap();
        assert!(copy_into(&image.mount.join("Folder"), &into).is_err());
        let left: Vec<_> = std::fs::read_dir(&into).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "left behind: {left:?}");
    }

    /// The hunt's 7 on a real disk: a move off a read-only disk image copies, and the original —
    /// which no Trash can take from a read-only disk — stays, with the copy kept.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "makes and attaches a disk image with hdiutil"]
    fn a_move_off_a_read_only_disk_keeps_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let image = Image::new(dir.path(), "APFS", true, |disk| std::fs::write(disk.join("Q3.pdf"), "mine").unwrap());
        let into = dir.path().join("into");
        std::fs::create_dir_all(&into).unwrap();
        // The Trash's own refusal on a read-only disk, as `remove_file` meets it.
        let trash = |p: &Path| std::fs::remove_file(p).map_err(|e| e.to_string());
        let placed = move_into(&image.mount.join("Q3.pdf"), &into, &trash).expect("the copy is kept");
        assert!(!placed.trashed_original);
        assert_eq!(std::fs::read_to_string(into.join("Q3.pdf")).unwrap(), "mine");
        assert!(image.mount.join("Q3.pdf").exists());
    }

    /// A nit of the hunt's: a folder copied — or moved between disks, which is a copy — arrived with
    /// its mode alone, its tags, other extended attributes and dates lost. Finder keeps them.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copied_folder_keeps_its_tags_and_its_dates() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Clients");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "a").unwrap();
        let c = std::ffi::CString::new(folder.as_os_str().as_bytes()).unwrap();
        let tag = b"red";
        // SAFETY: NUL-terminated names and a buffer of the length passed.
        assert_eq!(unsafe { libc::setxattr(c.as_ptr(), c"com.ataiva.dibs.test-tag".as_ptr(), tag.as_ptr().cast(), tag.len(), 0, 0) }, 0);
        let long_ago = [libc::timeval { tv_sec: 1_000_000_000, tv_usec: 0 }, libc::timeval { tv_sec: 1_000_000_000, tv_usec: 0 }];
        // SAFETY: a NUL-terminated path and two `timeval`s, as `utimes` takes.
        assert_eq!(unsafe { libc::utimes(c.as_ptr(), long_ago.as_ptr()) }, 0);
        let into = dir.path().join("into");
        std::fs::create_dir_all(&into).unwrap();
        let copy = copy_into(&folder, &into).unwrap().to;
        let c = std::ffi::CString::new(copy.as_os_str().as_bytes()).unwrap();
        let mut got = [0u8; 8];
        // SAFETY: as above, into a buffer of the length passed.
        let read = unsafe { libc::getxattr(c.as_ptr(), c"com.ataiva.dibs.test-tag".as_ptr(), got.as_mut_ptr().cast(), got.len(), 0, 0) };
        assert_eq!(&got[..read.max(0) as usize], tag, "the tag was lost");
        assert_eq!(std::fs::metadata(&copy).unwrap().mtime(), 1_000_000_000, "the date was lost");
        assert_eq!(std::fs::read_to_string(copy.join("a.txt")).unwrap(), "a");
    }
}
