//! `vault-index.db` — the vault's search index, in a SQLite file of its own.
//!
//! ## Why a sidecar, and not tables in `dibs.db`
//!
//! The owner switches between this build and 0.1.10, which refuses a `dibs.db` with a schema
//! newer than its own (design, "no change to `dibs.db`'s schema on `next`"). And the index is
//! a **cache**: everything in it can be rebuilt from the vault in a second or two, so it gets
//! none of the history's care — no migrations, no recovery, no integrity check. A file whose
//! `user_version` is not [`SCHEMA_VERSION`], or that will not open, is deleted and rebuilt.
//!
//! ## What it holds
//!
//! A copy of the vault's text, which is why it is a 0600 file in Dibs's own directory, why
//! "Erase everything now" deletes it (`vault::erase_index`), and why nothing in this module
//! logs a path or a word of it.
//!
//! - `files` — one row per note: its vault-relative path, title (the file name), aliases and
//!   tags, and the `mtime`+size stamp the incremental scan compares.
//! - `search` — FTS5, `trigram remove_diacritics 1` like `clip_search`, one row per chunk
//!   (`parse.rs`). Every row carries its note's title, aliases, tags and path as well as its
//!   own heading and text, so `deploy friday` finds a note titled *Deploy* whose body says
//!   *Friday* — a query is matched against one row, and a title kept only on the first chunk
//!   would never meet a word in the third. The repetition costs one title per 1,500
//!   characters.
//!   The rowid is `file_id << 12 | ord`, so a note's chunks are one rowid range and replacing
//!   them is a range delete rather than a scan of the table.
//! - `conflicts` — the sync conflict copies `scan.rs` found, counted for the badge.
//!
//! ## Ranking
//!
//! `bm25` with the title worth ten times the body, aliases eight, tags five, the heading four
//! and the path three; then one result per note, its best chunk. A query is its words as FTS5
//! phrases (a trigram phrase is a substring match), all of which must match; words under three
//! characters cannot be answered by a trigram index and are dropped unless nothing else is
//! left, in which case titles, aliases and paths are matched with `LIKE`.

use super::parse::{ParsedNote, MAX_CHUNKS};
use super::scan::Stamp;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use ts_rs::TS;

/// Bumped whenever the tables change shape; an index at any other version is rebuilt.
pub const SCHEMA_VERSION: i64 = 2;
const ORD_BITS: i64 = 12;

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("the vault index could not be read: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("the vault index file could not be created: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, IndexError>;

/// One note a search found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct VaultHit {
    /// From the vault root, `/`-separated, with `.md`. The note's identity everywhere.
    pub path: String,
    /// The file name without `.md` — what Obsidian calls the note.
    pub title: String,
    /// The folder it is in, empty at the root.
    pub folder: String,
    /// The heading the best-matching passage sits under, when it is not the top of the note.
    pub heading: Option<String>,
    /// A line of the passage around the match, whitespace collapsed. Empty when the note
    /// matched by its name alone and has no text.
    pub snippet: String,
    // The selected vault this row came from. Local index internals leave it unset; every IPC
    // search result fills it before the row can be attached to Ask. Kept as a source comment
    // because ts-rs emits trailing whitespace before a following field's doc block.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_id: Option<super::ask::VaultId>,
    // Milliseconds since the epoch. Kept as a source comment with `vault_id` so ts-rs closes the
    // generated type on the same line instead of leaving whitespace after the optional field.
    #[ts(type = "number")]
    pub modified_ms: u64,
}

/// One change to apply.
pub enum Change<'a> {
    Upsert { rel: &'a str, stamp: Stamp, note: &'a ParsedNote },
    Remove { rel: &'a str },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub notes: u32,
    pub conflicts: u32,
}

pub struct Index {
    conn: Connection,
}

impl Index {
    /// Open (or create) the index at `path`, 0600. A file that is not a usable index of this
    /// version is deleted and started again — it is a cache.
    pub fn open(path: &Path) -> Result<Self> {
        match Self::try_open(path) {
            Ok(index) => Ok(index),
            Err(_) => {
                remove_files(path);
                Self::try_open(path)
            }
        }
    }

    fn try_open(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            if let Some(parent) = path.parent() {
                crate::private_files::create_dir_all(parent)?;
            }
            crate::private_files::create_file(path)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // `query_row` because `journal_mode` answers with the mode; WAL so a search reads while
        // a scan's batch is being written.
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // A deleted note's text is overwritten in the file, not left in a free page for anyone
        // reading the file's bytes to find.
        conn.pragma_update(None, "secure_delete", true)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            conn.execute_batch(
                "DROP TABLE IF EXISTS search;
                 DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS conflicts;
                 DROP TABLE IF EXISTS meta;",
            )?;
            conn.execute_batch(&format!(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE files (
                     id INTEGER PRIMARY KEY,
                     path TEXT NOT NULL UNIQUE,
                     title TEXT NOT NULL,
                     aliases TEXT NOT NULL,
                     tags TEXT NOT NULL,
                     mtime_ns INTEGER NOT NULL,
                     size INTEGER NOT NULL,
                     chunks INTEGER NOT NULL,
                     private INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE INDEX files_title ON files (title COLLATE NOCASE);
                 CREATE INDEX files_mtime ON files (mtime_ns);
                 CREATE TABLE conflicts (path TEXT PRIMARY KEY);
                 CREATE VIRTUAL TABLE search USING fts5(
                     title, aliases, tags, path, heading, body,
                     tokenize = 'trigram remove_diacritics 1'
                 );
                 PRAGMA user_version = {SCHEMA_VERSION};"
            ))?;
        }
        Ok(Self { conn })
    }

    /// Whether deleted content is zeroed (`PRAGMA secure_delete`).
    pub fn secure_delete(&self) -> bool {
        self.conn.query_row("PRAGMA secure_delete", [], |r| r.get::<_, i64>(0)).is_ok_and(|v| v == 1)
    }

    /// The vault this index was built from, if any.
    pub fn root(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'root'", [], |r| r.get(0))
            .optional()?)
    }

    /// Point the index at `root`. A different vault from last time empties it first: two
    /// vaults' notes in one index would answer a search with notes from the wrong one.
    pub fn set_root(&mut self, root: &str) -> Result<bool> {
        if self.root()?.as_deref() == Some(root) {
            return Ok(false);
        }
        let tx = self.conn.transaction()?;
        tx.execute_batch("DELETE FROM search; DELETE FROM files; DELETE FROM conflicts; DELETE FROM meta;")?;
        tx.execute("INSERT INTO meta (key, value) VALUES ('root', ?1)", [root])?;
        tx.commit()?;
        Ok(true)
    }

    /// Every indexed note's stamp, by path.
    pub fn stamps(&self) -> Result<HashMap<String, Stamp>> {
        let mut stmt = self.conn.prepare("SELECT path, mtime_ns, size FROM files")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, Stamp { mtime_ns: r.get(1)?, size: r.get(2)? }))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }

    /// One note's stamp, or `None` when it is not indexed — the targeted update's question,
    /// asked per path instead of loading every stamp in a 50,000-note index.
    pub fn stamp(&self, rel: &str) -> Result<Option<Stamp>> {
        Ok(self
            .conn
            .query_row("SELECT mtime_ns, size FROM files WHERE path = ?1", [rel], |r| Ok(Stamp { mtime_ns: r.get(0)?, size: r.get(1)? }))
            .optional()?)
    }

    /// The indexed notes under a folder (`dir/…`), for a folder removed or renamed away.
    pub fn paths_under(&self, dir: &str) -> Result<Vec<String>> {
        let lo = format!("{dir}/");
        let hi = format!("{dir}0"); // '0' sorts right after '/'
        let mut stmt = self.conn.prepare("SELECT path FROM files WHERE path >= ?1 AND path < ?2")?;
        let rows = stmt.query_map(params![lo, hi], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// Add and remove conflict copies one by one, and every copy under removed folders.
    pub fn update_conflicts(&mut self, add: &[String], remove: &[String], remove_under: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for c in add {
            tx.execute("INSERT OR IGNORE INTO conflicts (path) VALUES (?1)", [c])?;
        }
        for c in remove {
            tx.execute("DELETE FROM conflicts WHERE path = ?1", [c])?;
        }
        for dir in remove_under {
            tx.execute("DELETE FROM conflicts WHERE path >= ?1 AND path < ?2", params![format!("{dir}/"), format!("{dir}0")])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Apply changes in one transaction.
    pub fn apply(&mut self, changes: &[Change<'_>]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for change in changes {
            match change {
                Change::Remove { rel } => remove_in(&tx, rel)?,
                Change::Upsert { rel, stamp, note } => upsert_in(&tx, rel, *stamp, note)?,
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Replace the conflict list.
    pub fn set_conflicts(&mut self, conflicts: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM conflicts", [])?;
        {
            let mut stmt = tx.prepare("INSERT OR IGNORE INTO conflicts (path) VALUES (?1)")?;
            for c in conflicts {
                stmt.execute([c])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn counts(&self) -> Result<Counts> {
        let n = |sql: &str| -> rusqlite::Result<u32> {
            self.conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map(|v| v.max(0) as u32)
        };
        Ok(Counts { notes: n("SELECT count(*) FROM files")?, conflicts: n("SELECT count(*) FROM conflicts")? })
    }

    /// Up to `limit` conflict copies, by path.
    pub fn conflicts(&self, limit: u32) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM conflicts ORDER BY path LIMIT ?1")?;
        let rows = stmt.query_map([limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// Whether a note is indexed.
    pub fn contains(&self, rel: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT 1 FROM files WHERE path = ?1", [rel], |_| Ok(())).optional()?.is_some())
    }

    /// How many notes share this title, without case — whether `[[title]]` alone is unambiguous.
    pub fn title_count(&self, title: &str) -> Result<u32> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM files WHERE title = ?1 COLLATE NOCASE",
            [title],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u32)
    }

    /// How many writes this connection has made — a cheap "has anything changed" for the
    /// vault's passages by meaning (`vault::meaning`).
    pub fn changes(&self) -> u64 {
        self.conn.total_changes()
    }

    /// Every passage of every note not marked private, as `(<path>#<n>, <mtime_ns>:<size>)` — what
    /// recall may embed. A note's chunks share its stamp, so a note that has not changed keeps
    /// every vector it has.
    pub fn chunk_versions(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare("SELECT path, mtime_ns, size, chunks FROM files WHERE private = 0 ORDER BY path")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (path, mtime, size, chunks) = row?;
            let version = format!("{mtime}:{size}");
            for ord in 0..chunks.clamp(0, MAX_CHUNKS as i64) {
                out.push((format!("{path}#{ord}"), version.clone()));
            }
        }
        Ok(out)
    }

    /// One passage: whether its note is marked private, its heading and its text. `None` when
    /// the note or the passage is gone.
    pub fn chunk_of(&self, rel: &str, ord: i64) -> Result<Option<(bool, Option<String>, String)>> {
        let Some((id, private)) = self
            .conn
            .query_row("SELECT id, private FROM files WHERE path = ?1", [rel], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)))
            .optional()?
        else {
            return Ok(None);
        };
        if !(0..(1 << ORD_BITS)).contains(&ord) {
            return Ok(None);
        }
        Ok(self.chunk((id << ORD_BITS) | ord)?.map(|(heading, body)| (private, heading.filter(|h| !h.is_empty()), body)))
    }

    /// A note as a row of the field, at one of its passages — a match by meaning.
    pub fn hit_at(&self, rel: &str, ord: i64) -> Result<Option<VaultHit>> {
        let Some((title, mtime)) = self
            .conn
            .query_row("SELECT title, mtime_ns FROM files WHERE path = ?1", [rel], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .optional()?
        else {
            return Ok(None);
        };
        let (_, heading, body) = self.chunk_of(rel, ord)?.unwrap_or((false, None, String::new()));
        Ok(Some(VaultHit {
            folder: folder_of(rel),
            path: rel.to_owned(),
            title,
            heading,
            snippet: snippet(&body, &[]),
            vault_id: None,
            modified_ms: (mtime.max(0) / 1_000_000) as u64,
        }))
    }

    /// The paths of the notes with this title, without case, in path order — what `[[title]]`
    /// names. At most `limit`.
    pub fn paths_titled(&self, title: &str, limit: u32) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM files WHERE title = ?1 COLLATE NOCASE ORDER BY path LIMIT ?2")?;
        let rows = stmt.query_map(params![title, limit], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// The most recently modified notes — what Notes mode lists before anything is typed.
    pub fn recent(&self, limit: u32) -> Result<Vec<VaultHit>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, title, mtime_ns FROM files ORDER BY mtime_ns DESC, path LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            let path: String = r.get(0)?;
            Ok(VaultHit {
                folder: folder_of(&path),
                path,
                title: r.get(1)?,
                heading: None,
                snippet: String::new(),
                vault_id: None,
            modified_ms: (r.get::<_, i64>(2)?.max(0) / 1_000_000) as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Notes matching `query`, best first, one per note.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<VaultHit>> {
        let ranked = self.ranked(query, limit)?;
        let mut out = Vec::with_capacity(ranked.len());
        let words = Query::parse(query).words;
        for (file_id, rowid) in ranked {
            let Some((path, title, mtime)) = self
                .conn
                .query_row("SELECT path, title, mtime_ns FROM files WHERE id = ?1", [file_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                })
                .optional()?
            else {
                continue;
            };
            let (heading, body) = self.chunk(rowid)?.unwrap_or_default();
            out.push(VaultHit {
                folder: folder_of(&path),
                path,
                title,
                heading: heading.filter(|h| !h.is_empty()),
                snippet: snippet(&body, &words),
                vault_id: None,
            modified_ms: (mtime.max(0) / 1_000_000) as u64,
            });
        }
        Ok(out)
    }

    /// `(file_id, best chunk rowid)`, best first.
    fn ranked(&self, query: &str, limit: u32) -> Result<Vec<(i64, i64)>> {
        let q = Query::parse(query);
        let limit = limit.clamp(1, 500);
        let mut seen: HashMap<i64, ()> = HashMap::new();
        let mut out = Vec::new();
        if let Some(expr) = q.fts_expression() {
            // Over-fetch: several chunks of one note can lead the ranking.
            let mut stmt = self.conn.prepare_cached(
                "SELECT rowid, bm25(search, 10.0, 8.0, 5.0, 3.0, 4.0, 1.0) AS rank
                   FROM search WHERE search MATCH ?1
                  ORDER BY rank, rowid LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![expr, i64::from(limit) * 8 + 32], |r| r.get::<_, i64>(0))?;
            for rowid in rows {
                let rowid = rowid?;
                let file = rowid >> ORD_BITS;
                if seen.insert(file, ()).is_none() {
                    out.push((file, rowid));
                    if out.len() as u32 >= limit {
                        break;
                    }
                }
            }
        } else if let Some(needle) = q.like_pattern() {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id FROM files
                  WHERE title LIKE ?1 ESCAPE '\\' OR aliases LIKE ?1 ESCAPE '\\' OR path LIKE ?1 ESCAPE '\\'
                  ORDER BY (title LIKE ?2 ESCAPE '\\') DESC, mtime_ns DESC LIMIT ?3",
            )?;
            let prefix = format!("{}%", like_escape(&q.folded));
            let rows = stmt.query_map(params![needle, prefix, limit], |r| r.get::<_, i64>(0))?;
            for id in rows {
                let id = id?;
                out.push((id, id << ORD_BITS));
            }
        }
        Ok(out)
    }

    fn chunk(&self, rowid: i64) -> Result<Option<(Option<String>, String)>> {
        Ok(self
            .conn
            .query_row("SELECT heading, body FROM search WHERE rowid = ?1", [rowid], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?)
    }

    /// Every heading in a note, in order, for indexed passages and vault citations.
    pub fn headings(&self, rel: &str) -> Result<Vec<String>> {
        let Some(id) = self.file_id(rel)? else { return Ok(Vec::new()) };
        let mut stmt = self.conn.prepare(
            "SELECT heading FROM search WHERE rowid BETWEEN ?1 AND ?2 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![id << ORD_BITS, (id << ORD_BITS) | ((1 << ORD_BITS) - 1)], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out: Vec<String> = Vec::new();
        for h in rows {
            let h = h?;
            if !h.is_empty() && out.last() != Some(&h) {
                out.push(h);
            }
        }
        Ok(out)
    }

    fn file_id(&self, rel: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT id FROM files WHERE path = ?1", [rel], |r| r.get(0)).optional()?)
    }
}

fn upsert_in(tx: &rusqlite::Transaction<'_>, rel: &str, stamp: Stamp, note: &ParsedNote) -> Result<()> {
    let aliases = note.aliases.join("\n");
    let tags = note.tags.join(" ");
    let chunks = note.chunks.len().min(MAX_CHUNKS);
    let existing: Option<i64> = tx.query_row("SELECT id FROM files WHERE path = ?1", [rel], |r| r.get(0)).optional()?;
    let id = match existing {
        Some(id) => {
            tx.execute(
                "UPDATE files SET title = ?2, aliases = ?3, tags = ?4, mtime_ns = ?5, size = ?6, chunks = ?7, private = ?8 WHERE id = ?1",
                params![id, note.title, aliases, tags, stamp.mtime_ns, stamp.size, chunks as i64, note.private],
            )?;
            delete_chunks(tx, id)?;
            id
        }
        None => {
            tx.execute(
                "INSERT INTO files (path, title, aliases, tags, mtime_ns, size, chunks, private) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![rel, note.title, aliases, tags, stamp.mtime_ns, stamp.size, chunks as i64, note.private],
            )?;
            tx.last_insert_rowid()
        }
    };
    let title = crate::store::normalize::for_index(&note.title);
    let aliases = crate::store::normalize::for_index(&aliases);
    let tags = crate::store::normalize::for_index(&tags);
    let path = crate::store::normalize::for_index(rel.strip_suffix(".md").unwrap_or(rel));
    let mut stmt = tx.prepare_cached(
        "INSERT INTO search (rowid, title, aliases, tags, path, heading, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for (ord, chunk) in note.chunks.iter().take(MAX_CHUNKS).enumerate() {
        let heading = crate::store::normalize::for_index(chunk.heading.as_deref().unwrap_or(""));
        let body = crate::store::normalize::for_index(&chunk.text);
        stmt.execute(params![(id << ORD_BITS) | ord as i64, title, aliases, tags, path, heading, body])?;
    }
    Ok(())
}

fn delete_chunks(tx: &rusqlite::Transaction<'_>, id: i64) -> rusqlite::Result<usize> {
    tx.execute(
        "DELETE FROM search WHERE rowid BETWEEN ?1 AND ?2",
        params![id << ORD_BITS, (id << ORD_BITS) | ((1 << ORD_BITS) - 1)],
    )
}

fn remove_in(tx: &rusqlite::Transaction<'_>, rel: &str) -> Result<()> {
    if let Some(id) = tx.query_row("SELECT id FROM files WHERE path = ?1", [rel], |r| r.get::<_, i64>(0)).optional()? {
        delete_chunks(tx, id)?;
        tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
    }
    Ok(())
}

/// Delete an index file and SQLite's two companions. Missing files are not an error.
pub fn remove_files(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        let _ = std::fs::remove_file(std::path::PathBuf::from(p));
    }
}

fn folder_of(rel: &str) -> String {
    rel.rsplit_once('/').map(|(dir, _)| dir.to_owned()).unwrap_or_default()
}

/// A query, split for the two ways the index can answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Query {
    /// The whole query, folded the way the index was, controls and NULs removed.
    folded: String,
    /// Its words, lowercased, for the snippet.
    words: Vec<String>,
}

impl Query {
    fn parse(raw: &str) -> Self {
        // A NUL ends FTS5's C-string query mid-phrase (`store::search` learned this from a fuzz
        // target), and a control character is never something a user typed on purpose.
        let cleaned: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let folded = crate::store::normalize::for_index(cleaned.trim());
        let words = folded
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        Self { folded, words }
    }

    /// `"word" "word"` — every word a phrase, all required. `None` when no word has the three
    /// characters a trigram needs.
    fn fts_expression(&self) -> Option<String> {
        let phrases: Vec<String> = self
            .folded
            .split_whitespace()
            .filter(|w| w.chars().count() >= 3)
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        (!phrases.is_empty()).then(|| phrases.join(" "))
    }

    fn like_pattern(&self) -> Option<String> {
        (!self.folded.is_empty()).then(|| format!("%{}%", like_escape(&self.folded)))
    }
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// About 160 characters of `body` around the first of `words` it contains, on one line.
pub fn snippet(body: &str, words: &[String]) -> String {
    const BEFORE: usize = 40;
    const TOTAL: usize = 160;
    let chars: Vec<char> = body.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let at = words.iter().find_map(|w| {
        let needle: Vec<char> = w.chars().collect();
        if needle.is_empty() || needle.len() > lower.len() {
            return None;
        }
        lower.windows(needle.len()).position(|win| win == needle.as_slice())
    });
    let start = at.map(|i| i.saturating_sub(BEFORE)).unwrap_or(0);
    let end = (start + TOTAL).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut last_space = start > 0;
    for &c in &chars[start..end] {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let mut out = out.trim().to_owned();
    if end < chars.len() && !out.is_empty() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::parse::parse;

    fn stamp(n: i64) -> Stamp {
        Stamp { mtime_ns: n * 1_000_000_000, size: n }
    }

    fn put(index: &mut Index, rel: &str, text: &str, t: i64) {
        let stem = rel.rsplit('/').next().unwrap().trim_end_matches(".md");
        let note = parse(stem, text);
        index.apply(&[Change::Upsert { rel, stamp: stamp(t), note: &note }]).unwrap();
    }

    fn paths(hits: &[VaultHit]) -> Vec<&str> {
        hits.iter().map(|h| h.path.as_str()).collect()
    }

    #[test]
    fn a_title_outranks_a_mention_in_a_body() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "Mentions.md", "we talked about the roadmap at length", 1);
        put(&mut index, "Projects/Roadmap.md", "dates and owners", 2);
        let hits = index.search("roadmap", 10).unwrap();
        assert_eq!(paths(&hits), vec!["Projects/Roadmap.md", "Mentions.md"]);
        assert_eq!(hits[0].folder, "Projects");
        assert_eq!(hits[0].title, "Roadmap");
        assert!(hits[1].snippet.contains("roadmap"), "{}", hits[1].snippet);
    }

    #[test]
    fn a_word_in_the_title_and_a_word_in_the_body_meet_in_one_note() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "Deploy.md", &format!("# Steps\n{}\n# Later\nship on friday\n", "filler ".repeat(400)), 1);
        let hits = index.search("deploy friday", 10).unwrap();
        assert_eq!(paths(&hits), vec!["Deploy.md"]);
        assert_eq!(hits[0].heading.as_deref(), Some("Later"));
    }

    #[test]
    fn substrings_aliases_tags_and_accents_are_found() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "Kubernetes.md", "---\naliases: [k8s cluster]\ntags: [infra]\n---\nnotes", 1);
        put(&mut index, "Café.md", "crème brûlée recipe", 2);
        assert_eq!(paths(&index.search("bernet", 5).unwrap()), vec!["Kubernetes.md"]);
        assert_eq!(paths(&index.search("k8s clu", 5).unwrap()), vec!["Kubernetes.md"]);
        assert_eq!(paths(&index.search("infra", 5).unwrap()), vec!["Kubernetes.md"]);
        assert_eq!(paths(&index.search("creme brulee", 5).unwrap()), vec!["Café.md"]);
        assert_eq!(paths(&index.search("CAFE", 5).unwrap()), vec!["Café.md"]);
    }

    #[test]
    fn short_queries_match_names_and_hostile_queries_do_not_error() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "Q3.md", "quarter", 1);
        put(&mut index, "AI notes.md", "models", 2);
        assert_eq!(paths(&index.search("q3", 5).unwrap()), vec!["Q3.md"]);
        assert_eq!(paths(&index.search("ai", 5).unwrap()), vec!["AI notes.md"]);
        for q in ["\"", "\0abc", "AND OR NOT", "*", "a\"b\"c", "%_\\", "NEAR(x y)", "   ", "😀😀😀"] {
            index.search(q, 5).unwrap_or_else(|e| panic!("{q:?}: {e}"));
        }
        assert!(index.search("", 5).unwrap().is_empty());
    }

    #[test]
    fn replacing_a_note_replaces_all_of_its_chunks_and_removing_it_leaves_nothing() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "a.md", "# One\nalpha\n# Two\nbravo\n# Three\ncharlie\n", 1);
        put(&mut index, "b.md", "bravo too", 1);
        put(&mut index, "a.md", "delta only", 2);
        assert_eq!(paths(&index.search("bravo", 5).unwrap()), vec!["b.md"]);
        assert_eq!(paths(&index.search("delta", 5).unwrap()), vec!["a.md"]);
        index.apply(&[Change::Remove { rel: "a.md" }]).unwrap();
        assert!(index.search("delta", 5).unwrap().is_empty());
        let rows: i64 = index.conn.query_row("SELECT count(*) FROM search", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "b.md's one chunk and nothing of a.md");
        assert_eq!(index.counts().unwrap().notes, 1);
    }

    #[test]
    fn a_different_vault_empties_the_index_and_the_same_one_does_not() {
        let mut index = Index::open_in_memory().unwrap();
        assert!(index.set_root("/v1").unwrap());
        put(&mut index, "a.md", "x", 1);
        assert!(!index.set_root("/v1").unwrap());
        assert_eq!(index.counts().unwrap().notes, 1);
        assert!(index.set_root("/v2").unwrap());
        assert_eq!(index.counts().unwrap().notes, 0);
    }

    #[test]
    fn a_stale_or_damaged_file_is_rebuilt_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault-index.db");
        std::fs::write(&path, b"this is not a database at all, and SQLite will say so").unwrap();
        let mut index = Index::open(&path).unwrap();
        put(&mut index, "a.md", "kept", 1);
        drop(index);
        let index = Index::open(&path).unwrap();
        assert_eq!(index.counts().unwrap().notes, 1, "a good index is reopened as it was");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the index holds vault text and is the owner's alone");
        }
    }

    #[test]
    fn headings_recent_and_title_counts() {
        let mut index = Index::open_in_memory().unwrap();
        put(&mut index, "Daily/2026-10-26.md", "# Log\nx\n# Tasks\ny\n", 1);
        put(&mut index, "Daily/2026-10-27.md", "z", 5);
        put(&mut index, "Work/Log.md", "z", 3);
        put(&mut index, "Home/log.md", "z", 2);
        assert_eq!(index.headings("Daily/2026-10-26.md").unwrap(), vec!["Log", "Tasks"]);
        assert_eq!(paths(&index.recent(2).unwrap()), vec!["Daily/2026-10-27.md", "Work/Log.md"]);
        assert_eq!(index.title_count("log").unwrap(), 2);
        assert_eq!(index.title_count("2026-10-27").unwrap(), 1);
    }

    #[test]
    fn a_snippet_is_one_line_around_the_match() {
        let body = format!("{}\n\nthe NEEDLE is here\n{}", "a ".repeat(100), "b ".repeat(100));
        let s = snippet(&body, &["needle".into()]);
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.contains("the NEEDLE is here"));
        assert!(!s.contains('\n'));
        assert_eq!(snippet("short", &["zzz".into()]), "short");
    }
}
