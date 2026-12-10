//! `places.db` — the folders you go to, so `~` can offer them: a zoxide-style frecency
//! sidecar beside `dibs.db`, and the places you pinned.
//!
//! **It is a map of where you have been**, so it is treated as history is:
//!
//! - 0600 from the moment it exists (`private_files::create_file`), no journal file ever (the
//!   journal in memory, temporary tables in memory, `secure_delete` on), as `commands.db` is —
//!   so the database file is the only place a path is written, and an erase frees nothing an
//!   undelete could read.
//! - **Erase everything takes it** ([`erase_with_history`], called from
//!   `store::trash::forget_what_outlives_the_rows`): in place when it is open, as files when not.
//! - It records folders only, never a file: a folder the user went into (→) or opened in Finder
//!   (↵), and nothing Dibs listed on its own.
//!
//! **It may not work, and nothing else depends on it.** A full disk, a damaged file or a
//! read-only folder costs the "often" rows and nothing more: every write is best effort and
//! logged, never an error the field shows, and a database that will not open is moved aside and
//! begun again. `tests/chaos_files.rs` fills the disk under it.
//!
//! Frecency, as zoxide counts it: each visit adds one, and a score is the count weighted by how
//! long ago the last one was — ×4 within the hour, ×2 within the day, ×½ within the week, ×¼
//! after. Past [`MAX_ROWS`] the lowest-scoring are forgotten.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use rusqlite::{params, Connection, OptionalExtension};

pub const FILE_NAME: &str = "places.db";
/// More folders than anyone revisits.
pub const MAX_ROWS: i64 = 1000;
/// A path longer than this is not one to keep.
const MAX_PATH_BYTES: usize = 4096;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS places (
    path TEXT PRIMARY KEY NOT NULL,
    visits INTEGER NOT NULL DEFAULT 0,
    last_visit INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    name TEXT
) WITHOUT ROWID;";

/// Why a write did not happen. Never shown to the user — logged, and the field goes on.
#[derive(Debug, thiserror::Error)]
pub enum PlacesError {
    #[error("places.db: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("places.db: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, PlacesError>;

/// One remembered folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Remembered {
    pub path: PathBuf,
    pub visits: i64,
    pub last_visit: i64,
    pub pinned: bool,
    pub name: Option<String>,
    pub score: f64,
}

/// The open sidecar.
pub struct PlacesDb {
    conn: Mutex<Connection>,
    dir: Option<PathBuf>,
}

/// Every sidecar open in this process, by folder — so an erase empties the one in use rather
/// than deleting a file out from under its connection.
static LIVE: Mutex<Vec<(PathBuf, Weak<PlacesDb>)>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// zoxide's weighting of a count by its age, in seconds.
pub fn frecency(visits: i64, last_visit: i64, now: i64) -> f64 {
    let age = (now - last_visit).max(0);
    let weight = match age {
        a if a < 3600 => 4.0,
        a if a < 86_400 => 2.0,
        a if a < 7 * 86_400 => 0.5,
        _ => 0.25,
    };
    visits as f64 * weight
}

fn key(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    (path.is_absolute() && text.len() <= MAX_PATH_BYTES && !text.contains('\0')).then(|| text.to_owned())
}

impl PlacesDb {
    /// Open — or create, 0600 — `places.db` in `dir`. One that will not open is moved aside as
    /// `places.db.damaged-<time>` and begun again; one that still will not is an error, and the
    /// caller goes on without it.
    pub fn open(dir: &Path) -> Result<Arc<Self>> {
        let path = dir.join(FILE_NAME);
        let db = match Self::open_at(&path) {
            Err(PlacesError::Sqlite(e)) if path.exists() => {
                let aside = dir.join(format!("{FILE_NAME}.damaged-{}", now_secs()));
                tracing::warn!("places.db would not open ({e}); moved aside");
                std::fs::rename(&path, &aside).map_err(|io| PlacesError::Invalid(io.to_string()))?;
                Self::open_at(&path)?
            }
            other => other?,
        };
        let db = Arc::new(Self { conn: Mutex::new(db), dir: Some(dir.to_path_buf()) });
        let mut live = lock(&LIVE);
        live.retain(|(_, weak)| weak.strong_count() > 0);
        live.push((dir.to_path_buf(), Arc::downgrade(&db)));
        Ok(db)
    }

    /// In memory, for tests.
    pub fn open_in_memory() -> Result<Arc<Self>> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(&conn)?;
        Ok(Arc::new(Self { conn: Mutex::new(conn), dir: None }))
    }

    fn open_at(path: &Path) -> Result<Connection> {
        let _ = crate::private_files::create_file(path);
        let conn = Connection::open(path)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
        Self::prepare(&conn)?;
        Ok(conn)
    }

    fn prepare(conn: &Connection) -> Result<()> {
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.pragma_update(None, "secure_delete", true)?;
        // No journal file, ever — `commands.db`'s reasoning (`shell::store`): a journal is a
        // second file holding copies of the pages, here paths.
        conn.pragma_update(None, "journal_mode", "MEMORY")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.execute_batch(SCHEMA)?;
        Ok(())
    }

    /// For `tests/chaos_files.rs`: cap the file at `pages` pages, which is what a full disk looks
    /// like to SQLite (`SQLITE_FULL`) without filling one.
    pub fn limit_pages(&self, pages: u32) -> Result<()> {
        let conn = lock(&self.conn);
        conn.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))?;
        Ok(())
    }

    /// The user went to `folder` (→ into it, or ↵ to open it in Finder).
    pub fn visit(&self, folder: &Path, now: i64) -> Result<()> {
        let Some(path) = key(folder) else {
            return Err(PlacesError::Invalid("not a path to keep".into()));
        };
        let conn = lock(&self.conn);
        conn.execute(
            "INSERT INTO places (path, visits, last_visit) VALUES (?1, 1, ?2)
             ON CONFLICT(path) DO UPDATE SET visits = visits + 1, last_visit = ?2",
            params![path, now],
        )?;
        Self::prune(&conn, now)?;
        Ok(())
    }

    /// Pin `folder` as a place (with the name the row showed), or unpin it.
    pub fn pin(&self, folder: &Path, name: Option<&str>, pinned: bool, now: i64) -> Result<()> {
        let Some(path) = key(folder) else {
            return Err(PlacesError::Invalid("not a path to keep".into()));
        };
        let conn = lock(&self.conn);
        conn.execute(
            "INSERT INTO places (path, visits, last_visit, pinned, name) VALUES (?1, 0, ?2, ?3, ?4)
             ON CONFLICT(path) DO UPDATE SET pinned = ?3, name = COALESCE(?4, name)",
            params![path, now, i64::from(pinned), name],
        )?;
        Ok(())
    }

    /// The pinned places, in the order they were pinned.
    pub fn pinned(&self) -> Result<Vec<Remembered>> {
        self.query("WHERE pinned = 1 ORDER BY last_visit ASC", 0)
    }

    /// The folders gone to most, by frecency, at most `limit`.
    pub fn frequent(&self, limit: usize, now: i64) -> Result<Vec<Remembered>> {
        let mut all = self.query("WHERE visits > 0", now)?;
        all.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
        all.truncate(limit);
        Ok(all)
    }

    fn query(&self, clause: &str, now: i64) -> Result<Vec<Remembered>> {
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare(&format!("SELECT path, visits, last_visit, pinned, name FROM places {clause}"))?;
        let rows = stmt.query_map([], |r| {
            let (visits, last): (i64, i64) = (r.get(1)?, r.get(2)?);
            Ok(Remembered {
                path: PathBuf::from(r.get::<_, String>(0)?),
                visits,
                last_visit: last,
                pinned: r.get::<_, i64>(3)? != 0,
                name: r.get(4)?,
                score: frecency(visits, last, now),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Forget the lowest-scoring unpinned folders past [`MAX_ROWS`].
    fn prune(conn: &Connection, now: i64) -> Result<()> {
        let count: i64 = conn.query_row("SELECT count(*) FROM places WHERE pinned = 0", [], |r| r.get(0))?;
        if count <= MAX_ROWS {
            return Ok(());
        }
        let mut stmt = conn.prepare("SELECT path, visits, last_visit FROM places WHERE pinned = 0")?;
        let mut rows: Vec<(String, f64)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, frecency(r.get(1)?, r.get(2)?, now))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        let excess = usize::try_from(count - MAX_ROWS).unwrap_or(0);
        for (path, _) in rows.into_iter().take(excess) {
            conn.execute("DELETE FROM places WHERE path = ?1", params![path])?;
        }
        Ok(())
    }

    /// Whether `folder` is pinned.
    pub fn is_pinned(&self, folder: &Path) -> bool {
        let Some(path) = key(folder) else { return false };
        let conn = lock(&self.conn);
        conn.query_row("SELECT pinned FROM places WHERE path = ?1", params![path], |r| r.get::<_, i64>(0))
            .optional()
            .ok()
            .flatten()
            .is_some_and(|p| p != 0)
    }

    /// Empty it, in place — the erase of everything, while it is open.
    pub fn erase(&self) -> Result<()> {
        let conn = lock(&self.conn);
        conn.execute("DELETE FROM places", [])?;
        // `secure_delete` zeroed the freed pages; VACUUM gives them back to the disk.
        conn.execute_batch("VACUUM")?;
        Ok(())
    }

    /// The folder it lives in, if it is on disk.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
}

/// The erase of everything (`store::trash::forget_what_outlives_the_rows`): `places.db` in `dir`
/// is emptied where it is open, and its files removed where it is not — damaged copies too.
pub fn erase_with_history(dir: &Path) {
    let open: Vec<Arc<PlacesDb>> = {
        let live = lock(&LIVE);
        live.iter().filter(|(d, _)| d == dir).filter_map(|(_, weak)| weak.upgrade()).collect()
    };
    for db in &open {
        if let Err(e) = db.erase() {
            tracing::error!("places.db was not emptied with the history: {e}");
        }
    }
    // The files go whether or not one is open — all but the open database itself, which was just
    // emptied in place: a damaged copy moved aside earlier in this process holds paths too.
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = (name == FILE_NAME && open.is_empty())
            || name.strip_prefix(FILE_NAME).is_some_and(|rest| {
                rest.starts_with(".damaged-") || matches!(rest, "-journal" | "-wal" | "-shm")
            });
        if ours {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                tracing::error!("places.db was not removed with the history: {e}");
            }
        }
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_visited_often_and_lately_ranks_first() {
        let db = PlacesDb::open_in_memory().unwrap();
        let now = 1_000_000;
        for _ in 0..3 {
            db.visit(Path::new("/Users/me/old"), now - 30 * 86_400).unwrap();
        }
        db.visit(Path::new("/Users/me/new"), now - 60).unwrap();
        let got: Vec<PathBuf> = db.frequent(10, now).unwrap().into_iter().map(|r| r.path).collect();
        // 1 visit × 4 (this hour) beats 3 × ¼ (a month ago).
        assert_eq!(got, [PathBuf::from("/Users/me/new"), PathBuf::from("/Users/me/old")]);
    }

    #[test]
    fn a_pinned_place_is_kept_and_a_relative_path_is_not() {
        let db = PlacesDb::open_in_memory().unwrap();
        db.pin(Path::new("/Users/me/Clients"), Some("Clients"), true, 5).unwrap();
        assert!(db.is_pinned(Path::new("/Users/me/Clients")));
        assert_eq!(db.pinned().unwrap()[0].name.as_deref(), Some("Clients"));
        db.pin(Path::new("/Users/me/Clients"), None, false, 6).unwrap();
        assert!(!db.is_pinned(Path::new("/Users/me/Clients")));
        assert!(db.visit(Path::new("relative"), 1).is_err());
    }

    #[test]
    fn past_the_limit_the_least_used_are_forgotten_and_pins_never() {
        let db = PlacesDb::open_in_memory().unwrap();
        db.pin(Path::new("/pinned"), None, true, 0).unwrap();
        for i in 0..(MAX_ROWS + 5) {
            db.visit(Path::new(&format!("/f/{i:05}")), i).unwrap();
        }
        let conn = lock(&db.conn);
        let unpinned: i64 = conn.query_row("SELECT count(*) FROM places WHERE pinned = 0", [], |r| r.get(0)).unwrap();
        assert_eq!(unpinned, MAX_ROWS);
        let pinned: i64 = conn.query_row("SELECT count(*) FROM places WHERE pinned = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(pinned, 1);
    }

    #[test]
    fn the_erase_of_everything_empties_an_open_sidecar_and_removes_a_closed_one() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = PlacesDb::open(dir.path()).unwrap();
            db.visit(Path::new("/Users/me/Clients"), 1).unwrap();
            // A copy moved aside while this one is open goes with the erase too.
            std::fs::write(dir.path().join("places.db.damaged-3"), "/Users/me/Clients").unwrap();
            erase_with_history(dir.path());
            assert!(db.frequent(10, 2).unwrap().is_empty(), "an open places.db kept its rows");
            assert!(!dir.path().join("places.db.damaged-3").exists(), "a damaged copy outlived the erase");
            assert!(dir.path().join(FILE_NAME).exists(), "the open database is emptied in place, not deleted");
        }
        // Closed now: the file goes, and a damaged copy with it.
        std::fs::write(dir.path().join("places.db.damaged-7"), "x").unwrap();
        assert!(dir.path().join(FILE_NAME).exists());
        erase_with_history(dir.path());
        assert!(!dir.path().join(FILE_NAME).exists());
        assert!(!dir.path().join("places.db.damaged-7").exists());
    }

    #[test]
    fn it_is_owner_only_from_the_moment_it_exists() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let _db = PlacesDb::open(dir.path()).unwrap();
        let mode = std::fs::metadata(dir.path().join(FILE_NAME)).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }

    #[test]
    fn a_damaged_file_is_moved_aside_and_begun_again() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), b"this is not a database at all, not even close").unwrap();
        let db = PlacesDb::open(dir.path()).unwrap();
        db.visit(Path::new("/x"), 1).unwrap();
        let aside = std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("damaged")).count();
        assert_eq!(aside, 1);
    }
}
