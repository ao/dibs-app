//! `semantic.db`: the sentence vectors of clips, notes and vault chunks, beside `dibs.db`.
//!
//! ## Why a sidecar, and why brute force
//!
//! `dibs.db`'s schema does not change on `next` (the owner goes back to 0.1.10, which refuses
//! a newer one), and a vector is derived data: lose the file and the indexer writes it again. So
//! it is its own SQLite file, opened on its own connection — the indexer's writes never wait on,
//! or hold up, the history's lock.
//!
//! At clipboard scale an index structure is not worth its code. The history's default is a
//! thousand clips and its ceiling tens of thousands; 20,000 vectors of 512 `i8`s are 10 MB, held
//! in memory once loaded, and a query is one pass of dot products over them — measured in this
//! module's tests and in the report, and far inside a keystroke.
//!
//! ## Quantised to `i8`
//!
//! Each unit vector is stored as 512 signed bytes with one scale (`max |x| / 127`), a quarter of
//! `f32`'s size. Cosine needs no scale at all — it cancels — so a query is
//! `Σ q·v / ‖v‖` over the bytes, with each `‖v‖` computed once at load.
//! `quantisation_keeps_the_nearest_neighbours` measures what it costs the ranking.
//!
//! ## What is stored, and what is not
//!
//! The vector, which model wrote it, and a `version` its writer compares (a note's
//! `updated_at`, so an edited note is embedded again). **Never the text**: the text stays in
//! `dibs.db` (or the vault), where hiding and deleting already reach it, and a second copy here
//! would be a second thing to scrub.

use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

/// The layout this build writes. A file of another version is derived data, so it is emptied
/// and rebuilt rather than migrated.
pub const SCHEMA_VERSION: &str = "1";

/// What a vector is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    Clip,
    Note,
    /// A chunk of an Obsidian note, by an id its writer chooses (`<path>#<n>`).
    Vault,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clip => "clip",
            Self::Note => "note",
            Self::Vault => "vault",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "clip" => Some(Self::Clip),
            "note" => Some(Self::Note),
            "vault" => Some(Self::Vault),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SemanticError {
    #[error("semantic index: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("semantic index: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, SemanticError>;

/// One stored vector, as the scan holds it.
struct Entry {
    kind: ItemKind,
    id: String,
    vec: Vec<i8>,
    /// `1 / ‖vec‖` over the bytes, so a score is one dot product and one multiply.
    inv_norm: f32,
}

/// What the scan holds in memory, loaded on first use and kept in step with every write.
#[derive(Default)]
struct Cache {
    entries: Vec<Entry>,
    at: HashMap<(ItemKind, String), usize>,
}

impl Cache {
    fn put(&mut self, entry: Entry) {
        let key = (entry.kind, entry.id.clone());
        match self.at.get(&key) {
            Some(&i) => self.entries[i] = entry,
            None => {
                self.at.insert(key, self.entries.len());
                self.entries.push(entry);
            }
        }
    }

    fn remove(&mut self, kind: ItemKind, id: &str) {
        if let Some(i) = self.at.remove(&(kind, id.to_owned())) {
            self.entries.swap_remove(i);
            if let Some(moved) = self.entries.get(i) {
                self.at.insert((moved.kind, moved.id.clone()), i);
            }
        }
    }
}

/// A match: what it is, and its cosine with the query.
#[derive(Debug, Clone, PartialEq)]
pub struct Nearest {
    pub kind: ItemKind,
    pub id: String,
    pub score: f32,
}

/// The vector store.
pub struct SemanticIndex {
    conn: Mutex<Connection>,
    /// The vectors in memory. Its lock is taken before the connection's wherever both are held
    /// (a first load, an erase) and never after it, so the two cannot deadlock.
    cache: Mutex<Option<Cache>>,
    /// Items to drop, asked for by a command that must not wait for the index
    /// ([`SemanticIndex::forget_soon`]): out of every answer at once, off the disk at the worker's
    /// next turn ([`SemanticIndex::flush_forgets`]).
    pending_forget: Mutex<HashSet<(ItemKind, String)>>,
    /// Runs between a first search's read of the vectors and its install of them — where a
    /// write landing in between could be lost (`a_write_during_the_first_load_is_not_lost`).
    #[cfg(test)]
    after_load: Mutex<Option<Box<dyn Fn() + Send>>>,
}

/// Quantise a unit vector: `(bytes, scale)`.
pub fn quantize(v: &[f32]) -> (Vec<i8>, f32) {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    if max == 0.0 || !max.is_finite() {
        return (vec![0; v.len()], 0.0);
    }
    let scale = max / 127.0;
    let q = v
        .iter()
        .map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    (q, scale)
}

fn inv_norm(v: &[i8]) -> f32 {
    let sq: i64 = v.iter().map(|x| i64::from(*x) * i64::from(*x)).sum();
    if sq == 0 {
        0.0
    } else {
        1.0 / (sq as f32).sqrt()
    }
}

fn to_blob(v: &[i8]) -> Vec<u8> {
    v.iter().map(|x| *x as u8).collect()
}

fn from_blob(b: &[u8]) -> Vec<i8> {
    b.iter().map(|x| *x as i8).collect()
}

impl SemanticIndex {
    /// Open (creating, owner-only) the sidecar at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        // 0600 before SQLite writes a byte, so its `-wal` and `-shm` take the same mode
        // (`private_files::create_file`, as `Store::open` does for `dibs.db`).
        crate::private_files::create_file(path)?;
        let conn = Connection::open(path)?;
        Self::with_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    fn with_connection(conn: Connection) -> Result<Self> {
        // WAL so a search reads while the indexer writes; `synchronous = NORMAL` because a
        // vector lost in a power cut is embedded again, and is worth no fsync per clip.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // What a delete frees is overwritten, as `dibs.db` does (`Store::scrub`): a vector is
        // a map of what was copied, and an erase must not leave it in free pages.
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS info (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let version: Option<String> = conn
            .query_row("SELECT value FROM info WHERE key = 'schema'", [], |r| r.get(0))
            .optional()?;
        if version.as_deref() != Some(SCHEMA_VERSION) {
            // Derived data of another layout, or a new file: start again.
            conn.execute_batch(
                "DROP TABLE IF EXISTS vectors;
                 DROP TABLE IF EXISTS refused;",
            )?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS vectors (
                kind     TEXT NOT NULL,
                item_id  TEXT NOT NULL,
                model    TEXT NOT NULL,
                version  TEXT NOT NULL,
                scale    REAL NOT NULL,
                vec      BLOB NOT NULL,
                PRIMARY KEY (kind, item_id)
             ) WITHOUT ROWID;
             -- What the embedder had nothing for, so it is not asked again until the item or the
             -- model changes.
             CREATE TABLE IF NOT EXISTS refused (
                kind     TEXT NOT NULL,
                item_id  TEXT NOT NULL,
                model    TEXT NOT NULL,
                version  TEXT NOT NULL,
                PRIMARY KEY (kind, item_id)
             ) WITHOUT ROWID;",
        )?;
        conn.execute(
            "INSERT INTO info (key, value) VALUES ('schema', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [SCHEMA_VERSION],
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            cache: Mutex::new(None),
            pending_forget: Mutex::new(HashSet::new()),
            #[cfg(test)]
            after_load: Mutex::new(None),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding it leaves the connection itself usable.
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Option<Cache>> {
        self.cache.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Store `vector` (a unit vector) for an item, replacing any it had.
    pub fn upsert(&self, kind: ItemKind, id: &str, model: &str, version: &str, vector: &[f32]) -> Result<()> {
        let (q, scale) = quantize(vector);
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO vectors (kind, item_id, model, version, scale, vec)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(kind, item_id) DO UPDATE SET
                    model = excluded.model, version = excluded.version,
                    scale = excluded.scale, vec = excluded.vec",
                params![kind.as_str(), id, model, version, f64::from(scale), to_blob(&q)],
            )?;
            conn.execute(
                "DELETE FROM refused WHERE kind = ?1 AND item_id = ?2",
                params![kind.as_str(), id],
            )?;
        }
        if let Some(cache) = self.cache().as_mut() {
            let inv = inv_norm(&q);
            cache.put(Entry { kind, id: id.to_owned(), vec: q, inv_norm: inv });
        }
        Ok(())
    }

    /// Note that the embedder had nothing for this item at this version.
    pub fn refuse(&self, kind: ItemKind, id: &str, model: &str, version: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO refused (kind, item_id, model, version) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(kind, item_id) DO UPDATE SET model = excluded.model, version = excluded.version",
            params![kind.as_str(), id, model, version],
        )?;
        Ok(())
    }

    /// Drop an item's vector.
    pub fn forget(&self, kind: ItemKind, id: &str) -> Result<()> {
        {
            let conn = self.conn();
            conn.execute("DELETE FROM vectors WHERE kind = ?1 AND item_id = ?2", params![kind.as_str(), id])?;
            conn.execute("DELETE FROM refused WHERE kind = ?1 AND item_id = ?2", params![kind.as_str(), id])?;
        }
        if let Some(cache) = self.cache().as_mut() {
            cache.remove(kind, id);
        }
        Ok(())
    }

    /// Drop every vector of `kind` whose id starts with `prefix` — a vault note's chunks
    /// (`<path>#…`) when the note changes or goes.
    pub fn forget_prefix(&self, kind: ItemKind, prefix: &str) -> Result<usize> {
        let ids: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT item_id FROM vectors WHERE kind = ?1")?;
            let rows = stmt.query_map([kind.as_str()], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter(|id| id.starts_with(prefix))
                .collect()
        };
        for id in &ids {
            self.forget(kind, id)?;
        }
        Ok(ids.len())
    }

    /// Empty the index — `recall.semantic` turned off, or the history erased.
    pub fn clear(&self) -> Result<()> {
        {
            let conn = self.conn();
            conn.execute_batch("DELETE FROM vectors; DELETE FROM refused;")?;
        }
        if let Some(cache) = self.cache().as_mut() {
            *cache = Cache::default();
        }
        Ok(())
    }

    /// Erase every vector, refusal and cursor, so that none is left in the file or its log —
    /// the sidecar's half of "Erase everything now", "Clear history when Dibs quits" and the
    /// launch that finishes one (`recall::erase_sidecar`).
    ///
    /// The deletes run under `secure_delete`, `VACUUM` rewrites the file without the free pages
    /// an older build's updates left unscrubbed, and the checkpoint empties the log that held the
    /// old pages — the same three steps `Store::scrub` takes for the history. The cache goes
    /// with them, under its own lock, so no search answers from what was erased. What stays is
    /// the layout and the history the sidecar belongs to.
    pub fn erase(&self) -> Result<()> {
        let mut cache = self.cache();
        {
            let conn = self.conn();
            conn.execute_batch(
                "DELETE FROM vectors;
                 DELETE FROM refused;
                 DELETE FROM info WHERE key NOT IN ('schema', 'history');",
            )?;
            conn.execute_batch("VACUUM;")?;
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        }
        *cache = Some(Cache::default());
        Ok(())
    }

    /// Tie the sidecar to the history it was built from, and wipe it if it was built from
    /// another. `true` when it wiped something.
    ///
    /// `identity` is the history file's (`recall::history_identity`): a history moved aside and
    /// replaced, restored from a backup or recreated is a new file, and vectors of the old one
    /// must not answer searches of the new one — nor stay on disk beside it. A sidecar that names
    /// no history (one written before this check) holding vectors is wiped too: it cannot say
    /// whose they are.
    pub fn bind_to_history(&self, identity: &str) -> Result<bool> {
        let stored: Option<String> = self
            .conn()
            .query_row("SELECT value FROM info WHERE key = 'history'", [], |r| r.get(0))
            .optional()?;
        let wipe = match stored.as_deref() {
            Some(stored) => stored != identity,
            None => {
                let n: i64 = self.conn().query_row(
                    "SELECT (SELECT COUNT(*) FROM vectors) + (SELECT COUNT(*) FROM refused)",
                    [],
                    |r| r.get(0),
                )?;
                n > 0
            }
        };
        if wipe {
            self.erase()?;
        }
        self.conn().execute(
            "INSERT INTO info (key, value) VALUES ('history', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [identity],
        )?;
        Ok(wipe)
    }

    /// The model and version an item was decided under — a vector or a refusal — or `None`.
    pub fn version_of(&self, kind: ItemKind, id: &str) -> Result<Option<(String, String)>> {
        let conn = self.conn();
        for table in ["vectors", "refused"] {
            let found: Option<(String, String)> = conn
                .query_row(
                    &format!("SELECT model, version FROM {table} WHERE kind = ?1 AND item_id = ?2"),
                    params![kind.as_str(), id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Drop an item's vector without waiting for the index: O(1), and no lock but a queue's — for a
    /// command on the main thread. The item is out of every [`SemanticIndex::nearest`] from now on,
    /// and off the disk when the worker next calls [`SemanticIndex::flush_forgets`].
    pub fn forget_soon(&self, kind: ItemKind, id: &str) {
        self.pending_forget.lock().unwrap_or_else(|p| p.into_inner()).insert((kind, id.to_owned()));
    }

    /// Drop everything [`SemanticIndex::forget_soon`] queued, one transaction per kind.
    pub fn flush_forgets(&self) -> Result<()> {
        let queued: Vec<(ItemKind, String)> =
            self.pending_forget.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
        for kind in [ItemKind::Clip, ItemKind::Note, ItemKind::Vault] {
            let ids: Vec<String> = queued.iter().filter(|(k, _)| *k == kind).map(|(_, id)| id.clone()).collect();
            self.forget_many(kind, &ids)?;
        }
        // Only what was dropped: a queue added to meanwhile keeps the newcomers.
        let mut pending = self.pending_forget.lock().unwrap_or_else(|p| p.into_inner());
        for item in &queued {
            pending.remove(item);
        }
        Ok(())
    }

    /// The connection, held — for a test that needs the index busy.
    #[cfg(test)]
    pub(crate) fn hold_for_tests(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn()
    }

    /// Drop many items' vectors and refusals in one transaction.
    pub fn forget_many(&self, kind: ItemKind, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            for id in ids {
                tx.execute("DELETE FROM vectors WHERE kind = ?1 AND item_id = ?2", params![kind.as_str(), id])?;
                tx.execute("DELETE FROM refused WHERE kind = ?1 AND item_id = ?2", params![kind.as_str(), id])?;
            }
            tx.commit()?;
        }
        if let Some(cache) = self.cache().as_mut() {
            for id in ids {
                cache.remove(kind, id);
            }
        }
        Ok(())
    }

    /// Up to `limit` ids of `kind` after `after`, in id order — the sweep's next slice.
    pub fn ids_after(&self, kind: ItemKind, after: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT item_id FROM vectors WHERE kind = ?1 AND item_id > ?2 ORDER BY item_id LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![kind.as_str(), after, limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// A value the worker keeps between launches (its cursors), or `None`.
    pub fn info(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM info WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_info(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO info (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Every item of `kind` the index has an answer for — a vector or a refusal — with the
    /// model and version it was decided under. The indexer's "what is already done".
    pub fn known(&self, kind: ItemKind) -> Result<HashMap<String, (String, String)>> {
        let conn = self.conn();
        let mut out = HashMap::new();
        for table in ["vectors", "refused"] {
            let mut stmt = conn.prepare(&format!("SELECT item_id, model, version FROM {table} WHERE kind = ?1"))?;
            let rows = stmt.query_map([kind.as_str()], |r| {
                Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            })?;
            for row in rows {
                let (id, decided) = row?;
                out.insert(id, decided);
            }
        }
        Ok(out)
    }

    /// How many vectors of `kind` there are.
    pub fn count(&self, kind: ItemKind) -> Result<u64> {
        let n: i64 = self
            .conn()
            .query_row("SELECT COUNT(*) FROM vectors WHERE kind = ?1", [kind.as_str()], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    fn load(&self) -> Result<Cache> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT kind, item_id, vec FROM vectors")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?))
        })?;
        let mut cache = Cache::default();
        for row in rows {
            let (kind, id, blob) = row?;
            let Some(kind) = ItemKind::parse(&kind) else { continue };
            let vec = from_blob(&blob);
            let inv = inv_norm(&vec);
            cache.put(Entry { kind, id, vec, inv_norm: inv });
        }
        Ok(cache)
    }

    /// The `limit` items of `kinds` nearest `query` (a unit vector), best first, each at least
    /// `min_score`, and only those `keep` accepts. One pass over every vector.
    pub fn nearest(
        &self,
        query: &[f32],
        kinds: &[ItemKind],
        limit: usize,
        min_score: f32,
        keep: &dyn Fn(ItemKind, &str) -> bool,
    ) -> Result<Vec<Nearest>> {
        let mut guard = self.cache();
        if guard.is_none() {
            // Loaded with the cache's lock held. Released for the read, a write that landed
            // between the read and the install found no cache to update, and the install then put
            // back a snapshot from before it: the write was missing until the next launch. Held,
            // the write waits for the install and then updates what it installed.
            let loaded = self.load()?;
            #[cfg(test)]
            if let Some(hook) = self.after_load.lock().unwrap().as_ref() {
                hook();
            }
            *guard = Some(loaded);
        }
        let cache = guard.as_ref().expect("loaded above");
        let pending = self.pending_forget.lock().unwrap_or_else(|p| p.into_inner());
        // The query quantised as the vectors are, so the scan is an `i8` dot product accumulated
        // in `i32` — what the compiler vectorises — rather than a float multiply per byte.
        let (q, _) = quantize(query);
        let q_inv = inv_norm(&q);
        let mut hits: Vec<Nearest> = Vec::new();
        for entry in &cache.entries {
            if !kinds.contains(&entry.kind) || entry.vec.len() != q.len() || entry.inv_norm == 0.0 {
                continue;
            }
            let dot: i32 = entry.vec.iter().zip(&q).map(|(v, w)| i32::from(*v) * i32::from(*w)).sum();
            let score = dot as f32 * q_inv * entry.inv_norm;
            if score >= min_score
                && (pending.is_empty() || !pending.contains(&(entry.kind, entry.id.clone())))
                && keep(entry.kind, &entry.id)
            {
                hits.push(Nearest { kind: entry.kind, id: entry.id.clone(), score });
            }
        }
        drop(pending);
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        hits.truncate(limit);
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::embed::{cosine, Embedder, FakeEmbedder};

    fn all(_: ItemKind, _: &str) -> bool {
        true
    }

    #[test]
    fn a_stored_vector_is_found_as_its_own_nearest_neighbour() {
        let index = SemanticIndex::open_in_memory().unwrap();
        let e = FakeEmbedder::new();
        index.upsert(ItemKind::Clip, "a", "m", "1", &e.embed("quarterly invoice from acme").unwrap()).unwrap();
        index.upsert(ItemKind::Clip, "b", "m", "1", &e.embed("pasta with basil").unwrap()).unwrap();
        let q = e.embed("the acme invoice").unwrap();
        let hits = index.nearest(&q, &[ItemKind::Clip], 10, -1.0, &all).unwrap();
        assert_eq!(hits[0].id, "a");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn writes_after_the_first_search_are_seen_by_the_next() {
        let index = SemanticIndex::open_in_memory().unwrap();
        let e = FakeEmbedder::new();
        let q = e.embed("alpha").unwrap();
        assert!(index.nearest(&q, &[ItemKind::Clip], 5, -1.0, &all).unwrap().is_empty());
        index.upsert(ItemKind::Clip, "x", "m", "1", &q).unwrap();
        assert_eq!(index.nearest(&q, &[ItemKind::Clip], 5, -1.0, &all).unwrap().len(), 1);
        index.upsert(ItemKind::Clip, "y", "m", "1", &e.embed("beta").unwrap()).unwrap();
        index.forget(ItemKind::Clip, "x").unwrap();
        let hits = index.nearest(&q, &[ItemKind::Clip], 5, -1.0, &all).unwrap();
        assert_eq!(hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["y"]);
        index.clear().unwrap();
        assert!(index.nearest(&q, &[ItemKind::Clip], 5, -1.0, &all).unwrap().is_empty());
    }

    #[test]
    fn kinds_filters_and_the_floor_narrow_the_scan() {
        let index = SemanticIndex::open_in_memory().unwrap();
        let e = FakeEmbedder::new();
        let v = e.embed("shared words here").unwrap();
        index.upsert(ItemKind::Clip, "c", "m", "1", &v).unwrap();
        index.upsert(ItemKind::Note, "n", "m", "1", &v).unwrap();
        index.upsert(ItemKind::Vault, "Daily/2026-10-27.md#0", "m", "1", &v).unwrap();
        let notes = index.nearest(&v, &[ItemKind::Note], 5, 0.0, &all).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, ItemKind::Note);
        let kept = index.nearest(&v, &[ItemKind::Clip, ItemKind::Vault], 5, 0.0, &|_, id| id != "c").unwrap();
        assert_eq!(kept.len(), 1);
        assert!(index.nearest(&v, &[ItemKind::Clip], 5, 1.01, &all).unwrap().is_empty());
        assert_eq!(index.forget_prefix(ItemKind::Vault, "Daily/2026-10-27.md#").unwrap(), 1);
        assert_eq!(index.count(ItemKind::Vault).unwrap(), 0);
    }

    #[test]
    fn known_reports_vectors_and_refusals_with_their_version() {
        let index = SemanticIndex::open_in_memory().unwrap();
        index.upsert(ItemKind::Note, "n1", "m", "2026-10-27T10:00:00Z", &[1.0, 0.0]).unwrap();
        index.refuse(ItemKind::Note, "n2", "m", "v").unwrap();
        let known = index.known(ItemKind::Note).unwrap();
        assert_eq!(known["n1"], ("m".to_owned(), "2026-10-27T10:00:00Z".to_owned()));
        assert_eq!(known["n2"], ("m".to_owned(), "v".to_owned()));
        // A vector for a refused item replaces the refusal.
        index.upsert(ItemKind::Note, "n2", "m", "w", &[0.0, 1.0]).unwrap();
        assert_eq!(index.known(ItemKind::Note).unwrap()["n2"].1, "w");
    }

    #[test]
    fn a_file_of_another_layout_is_emptied_and_rebuilt_not_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.db");
        {
            let index = SemanticIndex::open(&path).unwrap();
            index.upsert(ItemKind::Clip, "a", "m", "1", &[1.0, 0.0]).unwrap();
            index.conn().execute("UPDATE info SET value = '0' WHERE key = 'schema'", []).unwrap();
        }
        let index = SemanticIndex::open(&path).unwrap();
        assert_eq!(index.count(ItemKind::Clip).unwrap(), 0);
    }

    #[test]
    fn the_sidecar_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.db");
        let _index = SemanticIndex::open(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// The raw bytes of the sidecar and its log, for asserting what an erase left on disk.
    fn bytes_on_disk(path: &std::path::Path) -> Vec<u8> {
        let mut out = std::fs::read(path).unwrap_or_default();
        for suffix in ["-wal", "-shm"] {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            out.extend(std::fs::read(std::path::PathBuf::from(p)).unwrap_or_default());
        }
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn an_erase_leaves_no_trace_of_an_item_in_the_file_or_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.db");
        let index = SemanticIndex::open(&path).unwrap();
        let e = FakeEmbedder::new();
        for i in 0..200 {
            let v = e.embed(&format!("clip number {i}")).unwrap();
            index.upsert(ItemKind::Clip, &format!("MARKER-CLIP-7731-{i}"), "m", "1", &v).unwrap();
        }
        assert!(contains(&bytes_on_disk(&path), b"MARKER-CLIP-7731"), "the premise: the ids are on disk");
        index.erase().unwrap();
        assert_eq!(index.count(ItemKind::Clip).unwrap(), 0);
        assert!(
            !contains(&bytes_on_disk(&path), b"MARKER-CLIP-7731"),
            "an erased vector's id is still in the sidecar's free pages or its log"
        );
        // And the index is still usable afterwards.
        index.upsert(ItemKind::Clip, "after", "m", "1", &e.embed("after").unwrap()).unwrap();
        assert_eq!(index.count(ItemKind::Clip).unwrap(), 1);
    }

    #[test]
    fn a_sidecar_built_from_another_history_is_wiped_when_it_is_opened_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.db");
        {
            let index = SemanticIndex::open(&path).unwrap();
            assert!(!index.bind_to_history("history-A").unwrap(), "a new sidecar has nothing to wipe");
            index.upsert(ItemKind::Clip, "a", "m", "1", &[1.0, 0.0]).unwrap();
        }
        {
            let index = SemanticIndex::open(&path).unwrap();
            assert!(!index.bind_to_history("history-A").unwrap());
            assert_eq!(index.count(ItemKind::Clip).unwrap(), 1, "the same history keeps its vectors");
        }
        let index = SemanticIndex::open(&path).unwrap();
        assert!(index.bind_to_history("history-B").unwrap(), "another history's vectors were kept");
        assert_eq!(index.count(ItemKind::Clip).unwrap(), 0);
    }

    #[test]
    fn a_write_during_the_first_load_is_not_lost() {
        // The first search reads every vector and then installs them as the cache. A write that
        // lands between the read and the install must end up in the cache, not be overwritten
        // by a snapshot taken before it.
        let index = std::sync::Arc::new(SemanticIndex::open_in_memory().unwrap());
        index.upsert(ItemKind::Clip, "old", "m", "1", &[1.0, 0.0]).unwrap();
        let writer = index.clone();
        *index.after_load.lock().unwrap() = Some(Box::new(move || {
            let w = writer.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                w.upsert(ItemKind::Clip, "new", "m", "1", &[0.0, 1.0]).unwrap();
                let _ = tx.send(());
            });
            // Long enough for an unblocked write to finish; a write that waits for the install
            // is still waiting when this returns, and lands after it.
            let _ = rx.recv_timeout(std::time::Duration::from_millis(300));
        }));
        let _ = index.nearest(&[1.0, 0.0], &[ItemKind::Clip], 10, -1.0, &all).unwrap();
        *index.after_load.lock().unwrap() = None;
        // Give a write that was waiting on the install time to land.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let hits = index.nearest(&[0.0, 1.0], &[ItemKind::Clip], 10, 0.5, &all).unwrap();
        assert_eq!(hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["new"], "the write was lost");
    }

    #[test]
    fn quantisation_keeps_the_nearest_neighbours() {
        // 2,000 fake clips; for 50 queries, the top 10 by `i8` against the top 10 by `f32`.
        let e = FakeEmbedder::new();
        let vocab = [
            "invoice", "acme", "tracking", "number", "parcel", "flight", "dubai", "meeting", "notes",
            "rust", "tauri", "clipboard", "password", "reset", "link", "recipe", "basil", "pasta",
            "budget", "report", "quarter", "slack", "thread", "deploy", "staging", "error", "log",
        ];
        let mut seed = 42u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let texts: Vec<String> = (0..2_000)
            .map(|_| (0..6).map(|_| vocab[next() % vocab.len()]).collect::<Vec<_>>().join(" "))
            .collect();
        let index = SemanticIndex::open_in_memory().unwrap();
        let vectors: Vec<Vec<f32>> = texts.iter().map(|t| e.embed(t).unwrap()).collect();
        for (i, v) in vectors.iter().enumerate() {
            index.upsert(ItemKind::Clip, &i.to_string(), "m", "1", v).unwrap();
        }
        // Ties are common (two texts of the same six words), so a hit counts when its *exact*
        // cosine is as good as the exact tenth-best, rather than when its id is in an exact top
        // ten that a tie could have ordered either way.
        let mut good = 0usize;
        let mut worst_gap = 0f32;
        for qi in 0..50 {
            let q = e.embed(&texts[qi * 37]).unwrap();
            let exact: Vec<f32> = vectors.iter().map(|v| cosine(&q, v)).collect();
            let mut sorted = exact.clone();
            sorted.sort_by(|a, b| b.total_cmp(a));
            let tenth = sorted[9];
            let got = index.nearest(&q, &[ItemKind::Clip], 10, -1.0, &all).unwrap();
            for hit in &got {
                let real = exact[hit.id.parse::<usize>().unwrap()];
                worst_gap = worst_gap.max((hit.score - real).abs());
                if real >= tenth - 0.01 {
                    good += 1;
                }
            }
        }
        let recall = good as f64 / 500.0;
        assert!(recall >= 0.95, "recall@10 after quantisation was {recall}");
        assert!(worst_gap < 0.02, "an i8 score was {worst_gap} from its f32 cosine");
    }
}
