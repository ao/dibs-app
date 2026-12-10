//! Bring another clipboard manager's history into Dibs: Maccy, Clipy (1.3 and later) and Flycut
//! (spec 0.5.0 §6.4) — the switching path from Maccy's base.
//!
//! **Each item goes through the capture pipeline** (`capture::record_import`), as the pasteboard it
//! would have been (`snapshot`), copied from the app the source names. So the privacy gate, the
//! type list, the per-type ceiling, the ignore patterns, the dedupe identity, thumbnails and
//! metadata are a copy's own by construction, not by a second implementation that drifts. What an
//! import does differently is only what it must never do to the history already here: it never
//! evicts, bumps, revives, re-keys or unhides anything, and it stamps the other app's own times.
//!
//! - `item`: what a reader yields. `snapshot`: an item as a pasteboard. `plan`: the count and age
//!   budgets, applied to what comes in. `run`: one import, and its report.
//!
//! **Where each source keeps its history** (read from their sources, 2026-11-04):
//!
//! | | Maccy 1.x–2.8 | Clipy 1.3–1.4.1 | Flycut 1.9.x |
//! |---|---|---|---|
//! | File | `~/Library/Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy/Storage.sqlite` | `~/Library/Application Support/com.clipy-app.Clipy/sqlite.db` | `~/Library/Preferences/com.generalarcade.flycut.plist` (App Store build: inside its container) |
//! | Format | Core Data SQLite, WAL | GRDB SQLite, `STRICT`, WAL | `NSUserDefaults` plist, key `store` |
//! | Time | seconds since 2001-01-01 UTC | unix seconds | unix seconds, absent when 0 |
//! | App | bundle id | none | name and bundle URL |
//! | Pins | `ZPIN`, one letter | none | `favoritesList` |
//! | Passwords | never kept | **kept by default**, marked `org.nspasteboard.ConcealedType` | skipped by default |
//! | Snippets | none | folders of snippets | none |
//! | Written | at once | at once | **on quit**, by default |
//!
//! Clipy 1.2 and older kept a Realm file of archived Swift objects, which Dibs cannot read; Clipy
//! 1.3 moves it into `sqlite.db` the first time it opens, so the row says to update Clipy.
//!
//! **Nothing in the source changes.** SQLite sources are opened read-only, `query_only` and with
//! `trusted_schema` off, inside one read transaction — and `immutable` when the app is not running
//! (no `-wal`, `-shm` or `-journal` beside the file), so not even those are made in its folder. **Nothing inside `~/Library/Containers/` is
//! opened or listed before the user clicks Import**: since macOS 14 reading another developer's
//! container asks the user, and a refusal becomes a "Choose Maccy's folder…" button, since a folder
//! the user picks in an open panel is one macOS lets Dibs read.

pub mod clipy;
pub mod commands;
pub mod flycut;
pub mod item;
pub mod maccy;
pub mod plan;
pub mod run;
pub mod snapshot;
pub mod sources;

pub use item::{ImportSource, ReadItem, SourceFlavor, SourceItem, SourceSnippet, Unreadable};
pub use run::{import, ImportReport, Imports, TransferProgress};

use std::path::{Path, PathBuf};

/// Why an import could not start, or stopped. Each has its own sentence on screen
/// (`transferCopy.ts`'s `failure`), keyed by [`ImportError::kind`]; none carries the source's
/// content, and only `NotPermitted` a path — the folder to choose, which is the source's own.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("no history where this app keeps it")]
    NotFound,
    /// macOS refused the read (`EPERM`): another developer's container, without the user's say-so.
    #[error("macOS did not let Dibs read the history")]
    NotPermitted { folder: PathBuf },
    #[error("the history is in a layout Dibs does not know")]
    UnknownLayout,
    /// Clipy 1.2 or older: a Realm file, which Dibs cannot read.
    #[error("Clipy's older database")]
    OldClipy,
    #[error("the history is empty")]
    Empty,
    /// A symlink where the history should be: never followed, since it can point anywhere.
    #[error("the history is a link to somewhere else")]
    Symlink,
    #[error("the history file is larger than Dibs reads")]
    TooLarge,
    #[error("Dibs is already importing or exporting")]
    Busy,
    /// Capture is paused (`tray::paused_in`) — by the user, or by the settings safe mode, which
    /// pauses it because the apps and patterns the user excluded are not known. An import records
    /// as a copy does, so it waits for the pause as the poller does (finding F4-2).
    #[error("capture is paused")]
    Paused,
    /// Anything else the file system or SQLite said, for the log. Its text is never shown.
    #[error("{0}")]
    Io(String),
}

impl ImportError {
    /// The key the panel's sentence is chosen by.
    pub fn kind(&self) -> &'static str {
        match self {
            ImportError::NotFound => "notFound",
            ImportError::NotPermitted { .. } => "notPermitted",
            ImportError::UnknownLayout => "unknownLayout",
            ImportError::OldClipy => "oldClipy",
            ImportError::Empty => "empty",
            ImportError::Symlink => "symlink",
            ImportError::TooLarge => "tooLarge",
            ImportError::Busy => "busy",
            ImportError::Paused => "paused",
            ImportError::Io(_) => "io",
        }
    }

    /// An I/O error reading `path`, as what the user can do about it.
    pub fn reading(path: &Path, e: &std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => ImportError::NotFound,
            std::io::ErrorKind::PermissionDenied => ImportError::NotPermitted {
                folder: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            },
            _ => ImportError::Io(e.to_string()),
        }
    }
}

impl From<rusqlite::Error> for ImportError {
    /// A file SQLite will not read as a database, or whose tables are not the ones expected, is a
    /// layout Dibs does not know; anything else is for the log.
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::NotADatabase) | Some(rusqlite::ErrorCode::DatabaseCorrupt) => ImportError::UnknownLayout,
            Some(rusqlite::ErrorCode::PermissionDenied) => ImportError::Io(e.to_string()),
            _ => match e {
                rusqlite::Error::SqliteFailure(_, Some(ref message)) if message.starts_with("no such") => {
                    ImportError::UnknownLayout
                }
                _ => ImportError::Io(e.to_string()),
            },
        }
    }
}

/// The checks every source file gets before it is opened: it is there, it is a regular file and not
/// a link (`symlink_metadata`, so a link is seen and never followed), it is at most `cap` bytes, and
/// this process may read it — opened once with `O_NOFOLLOW`, so a refusal from macOS is a
/// [`ImportError::NotPermitted`] and not SQLite's vaguer "unable to open".
pub fn check_source_file(path: &Path, cap: Option<u64>) -> Result<std::fs::File, ImportError> {
    check_source_file_with(path, cap, &|| {})
}

/// [`check_source_file`] with the stat/open seam exposed to the hostile-tree tests.
fn check_source_file_with(
    path: &Path,
    cap: Option<u64>,
    after_stat: &dyn Fn(),
) -> Result<std::fs::File, ImportError> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| ImportError::reading(path, &e))?;
    if meta.file_type().is_symlink() {
        return Err(ImportError::Symlink);
    }
    if !meta.is_file() {
        return Err(ImportError::NotFound);
    }
    if cap.is_some_and(|cap| meta.len() > cap) {
        return Err(ImportError::TooLarge);
    }
    after_stat();
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK makes a FIFO raced in after the stat return immediately; O_NOFOLLOW refuses
        // a final symlink. The descriptor's fstat below is the verdict, not the earlier path stat.
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = open.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return ImportError::Symlink;
        }
        ImportError::reading(path, &e)
    })?;
    let opened = file.metadata().map_err(|e| ImportError::reading(path, &e))?;
    if !opened.is_file() {
        return Err(ImportError::NotFound);
    }
    if cap.is_some_and(|cap| opened.len() > cap) {
        return Err(ImportError::TooLarge);
    }
    Ok(file)
}

/// A SQLite source, opened so that nothing in it changes: read-only, `query_only`, with the
/// schema's own SQL (triggers, views, generated columns) not trusted, and inside one read
/// transaction, so every row comes from one consistent moment even while the other app writes —
/// a WAL's uncheckpointed rows included.
///
/// **And nothing beside it is made.** A read-only connection to a WAL database whose app closed it
/// cleanly — no `-wal`, no `-shm` — creates both in the app's folder, and cannot checkpoint them
/// away (SQLite's `wal.html`, "Read-Only Databases"): a write into Maccy's container that stays,
/// and an open that fails outright where the folder may be read but not written (review I5). So
/// with neither there, nor a `-journal`, the app is not writing it and it is opened `immutable`,
/// which takes no lock and makes no file; otherwise as the running app's database it is.
pub fn open_source_db(path: &Path) -> Result<rusqlite::Connection, ImportError> {
    use rusqlite::OpenFlags;
    drop(check_source_file(path, None)?);
    // SQLite has no open-from-descriptor API. Reopening keeps active WAL rows, but it means the
    // path can select another regular SQLite file after validation. The rejected private-snapshot
    // alternative and its WAL trade-off remain an owner release decision in the fix5 report;
    // there is no dormant callback in this production path pretending the gap is covered.
    let beside = |suffix: &str| {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        std::fs::symlink_metadata(PathBuf::from(side)).is_ok()
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = if beside("-wal") || beside("-shm") || beside("-journal") {
        rusqlite::Connection::open_with_flags(path, flags)?
    } else {
        rusqlite::Connection::open_with_flags(immutable_uri(path), flags | OpenFlags::SQLITE_OPEN_URI)?
    };
    conn.execute_batch("PRAGMA query_only = 1; PRAGMA trusted_schema = 0; BEGIN;")?;
    // The read starts at the first statement, which fixes the snapshot every later one sees.
    conn.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |r| r.get::<_, i64>(0))?;
    Ok(conn)
}

/// `file:<path>?mode=ro&immutable=1`, the path's bytes escaped as a URI's: everything but the
/// unreserved characters and `/`, so a `?`, `#` or `%` in a folder's name is the name and not the
/// query.
fn immutable_uri(path: &Path) -> String {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().into_owned().into_bytes();
    format!("file:{}?mode=ro&immutable=1", percent_path(&bytes))
}

/// A path's bytes as the path of a URI: every byte outside the unreserved set and `/` escaped.
pub(crate) fn percent_path(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The columns `table` has, or `UnknownLayout` when it has none of them (it is not there).
pub fn columns(conn: &rusqlite::Connection, table: &str) -> Result<Vec<String>, ImportError> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names: Vec<String> = stmt.query_map([table], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    if names.is_empty() {
        return Err(ImportError::UnknownLayout);
    }
    Ok(names)
}

/// Every one of `required` is among `have`, or the layout is not one Dibs knows.
pub fn require(have: &[String], required: &[&str]) -> Result<(), ImportError> {
    if required.iter().all(|c| have.iter().any(|h| h == c)) {
        Ok(())
    } else {
        Err(ImportError::UnknownLayout)
    }
}

#[cfg(test)]
mod hostile_input_tests {
    use super::*;
    use crate::import::item::Unreadable;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    fn fifo(path: &Path) {
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the CString is terminated and points to a path inside the test's temporary dir.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }

    #[test]
    fn every_reader_refuses_symlinks_and_fifos_without_opening_them() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::write(&real, b"not opened through a link").unwrap();

        let maccy_link = dir.path().join("maccy-link");
        std::os::unix::fs::symlink(&real, &maccy_link).unwrap();
        assert_eq!(maccy::open(&maccy_link).err(), Some(ImportError::Symlink));
        let clipy_link = dir.path().join("clipy-link");
        std::fs::create_dir(&clipy_link).unwrap();
        std::os::unix::fs::symlink(&real, clipy_link.join("sqlite.db")).unwrap();
        assert_eq!(clipy::open(&clipy_link).err(), Some(ImportError::Symlink));
        let flycut_link = dir.path().join("flycut-link");
        std::os::unix::fs::symlink(&real, &flycut_link).unwrap();
        assert_eq!(flycut::open(&flycut_link).err(), Some(ImportError::Symlink));

        let maccy_fifo = dir.path().join("maccy-fifo");
        fifo(&maccy_fifo);
        assert_eq!(maccy::open(&maccy_fifo).err(), Some(ImportError::NotFound));
        let clipy_fifo = dir.path().join("clipy-fifo");
        std::fs::create_dir(&clipy_fifo).unwrap();
        fifo(&clipy_fifo.join("sqlite.db"));
        assert_eq!(clipy::open(&clipy_fifo).err(), Some(ImportError::NotFound));
        let flycut_fifo = dir.path().join("flycut-fifo");
        fifo(&flycut_fifo);
        assert_eq!(flycut::open(&flycut_fifo).err(), Some(ImportError::NotFound));
    }

    #[test]
    fn a_source_swapped_after_stat_for_a_symlink_or_fifo_is_refused_by_the_open() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"outside bytes").unwrap();

        let linked = dir.path().join("linked");
        std::fs::write(&linked, b"checked").unwrap();
        let link_swap = || {
            std::fs::remove_file(&linked).unwrap();
            std::os::unix::fs::symlink(&outside, &linked).unwrap();
        };
        assert_eq!(
            check_source_file_with(&linked, Some(64), &link_swap).err(),
            Some(ImportError::Symlink)
        );

        let piped = dir.path().join("piped");
        std::fs::write(&piped, b"checked").unwrap();
        let fifo_swap = || {
            std::fs::remove_file(&piped).unwrap();
            fifo(&piped);
        };
        assert_eq!(
            check_source_file_with(&piped, Some(64), &fifo_swap).err(),
            Some(ImportError::NotFound),
            "a FIFO raced in after stat must return rather than wait for a writer"
        );
    }

    #[test]
    fn a_source_that_grows_after_its_size_check_is_refused_from_the_open_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grows");
        std::fs::write(&path, b"small").unwrap();
        let grow = || std::fs::write(&path, vec![b'x'; 65]).unwrap();

        assert_eq!(
            check_source_file_with(&path, Some(64), &grow).err(),
            Some(ImportError::TooLarge)
        );
    }

    #[test]
    fn malformed_and_invalid_utf8_source_files_are_layout_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in [b"not sqlite".as_slice(), &[0xff, 0xfe, 0xfd]] {
            let maccy_path = dir.path().join(format!("maccy-{}", bytes.len()));
            std::fs::write(&maccy_path, bytes).unwrap();
            assert_eq!(maccy::open(&maccy_path).err(), Some(ImportError::UnknownLayout));

            let clipy_dir = dir.path().join(format!("clipy-{}", bytes.len()));
            std::fs::create_dir(&clipy_dir).unwrap();
            std::fs::write(clipy_dir.join("sqlite.db"), bytes).unwrap();
            assert_eq!(clipy::open(&clipy_dir).err(), Some(ImportError::UnknownLayout));

            let flycut_path = dir.path().join(format!("flycut-{}", bytes.len()));
            std::fs::write(&flycut_path, bytes).unwrap();
            assert_eq!(flycut::open(&flycut_path).err(), Some(ImportError::UnknownLayout));
        }
    }

    #[test]
    fn invalid_utf8_in_sqlite_text_columns_marks_only_that_row_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let maccy_path = dir.path().join("Storage.sqlite");
        let conn = maccy::fixture::create(&maccy_path, maccy::fixture::ITEMS);
        maccy::fixture::item(
            &conn,
            1,
            1.0,
            2.0,
            1,
            None,
            None,
            &[("public.utf8-plain-text", b"fine")],
        );
        conn.execute(
            "INSERT INTO ZHISTORYITEM
                 (Z_PK, ZNUMBEROFCOPIES, ZFIRSTCOPIEDAT, ZLASTCOPIEDAT)
             VALUES (2, 1, 1.0, 2.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ZHISTORYITEMCONTENT (ZITEM, ZTYPE, ZVALUE)
             VALUES (2, CAST(X'FF' AS TEXT), X'78')",
            [],
        )
        .unwrap();
        drop(conn);
        let maccy = maccy::open(&maccy_path).unwrap();
        let clear = |types: &[String], _: Option<&str>| {
            types.iter().map(|uti| (uti.clone(), u64::MAX)).collect()
        };
        let rows: Vec<_> = maccy.items(&clear).unwrap().collect();
        assert_eq!(rows.iter().filter(|row| row.is_ok()).count(), 1);
        assert_eq!(rows.iter().filter(|row| matches!(row, Err(Unreadable::Row))).count(), 1);

        let clipy_dir = dir.path().join("Clipy");
        std::fs::create_dir(&clipy_dir).unwrap();
        let conn = clipy::fixture::create(
            &clipy_dir.join("sqlite.db"),
            &[clipy::fixture::V1, clipy::fixture::V2, clipy::fixture::V3, clipy::fixture::V4],
        );
        clipy::fixture::history(
            &conn,
            "good",
            r#"["public.utf8-plain-text"]"#,
            2,
            &[("public.utf8-plain-text", b"fine")],
        );
        conn.execute(
            r#"INSERT INTO "pasteboardHistories" ("id", "pasteboardTypes", "updateAt")
               VALUES ('bad', CAST(X'FF' AS TEXT), 3)"#,
            [],
        )
        .unwrap();
        drop(conn);
        let clipy = clipy::open(&clipy_dir).unwrap();
        let rows: Vec<_> = clipy.items(&clear).unwrap().collect();
        assert_eq!(rows.iter().filter(|row| row.is_ok()).count(), 1);
        assert_eq!(rows.iter().filter(|row| matches!(row, Err(Unreadable::Row))).count(), 1);
    }
}
