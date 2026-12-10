//! What the chaos suites (`tests/chaos_*.rs`) share: a seeded random source, the knobs
//! `scripts/chaos.sh` turns, and the audit every damaged-and-reopened database must pass.
//!
//! Each suite declares `mod chaos;`, so this file is compiled once per suite and anything a
//! suite does not call would warn — hence the module-wide `dead_code` allowance.
#![allow(dead_code)]

use dibs_lib::store::Store;
use std::path::{Path, PathBuf};

/// A small, seeded generator, so a failure found at random can be replayed exactly.
///
/// Not a dependency: a chaos test needs "different every run, reproducible on request", and
/// that is a multiply and an add. The seed is printed by [`Rng::from_env`], and
/// `DIBS_CHAOS_SEED=<n>` replays it.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    /// `DIBS_CHAOS_SEED` when set, otherwise the clock — and either way the seed is printed,
    /// because a chaos failure that cannot be replayed is a rumour.
    pub fn from_env(label: &str) -> Self {
        let seed = std::env::var("DIBS_CHAOS_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1)
            });
        eprintln!("[chaos] {label}: DIBS_CHAOS_SEED={seed}");
        Self::new(seed)
    }

    pub fn next(&mut self) -> u64 {
        // Knuth's MMIX constants, then an xorshift so the low bits are not the weak ones.
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let x = self.0;
        x ^ (x >> 33)
    }

    /// Uniform in `lo..hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo).max(1)
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// How many rounds a suite runs: `default` in the ordinary `cargo test`, more under
/// `scripts/chaos.sh`, which sets the variable.
pub fn rounds(var: &str, default: usize) -> usize {
    std::env::var(var).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// The small filesystem the disk-full tests fill, from `DIBS_CHAOS_TINY` — on the EC2
/// builder a 16 MB tmpfs at `/mnt/tiny`. `None` skips them with a line saying so, which is
/// why they are also `#[ignore]`d: a test that silently passes because its disk was large
/// would be the worst kind.
pub fn tiny_dir(test: &str) -> Option<PathBuf> {
    let Some(root) = std::env::var_os("DIBS_CHAOS_TINY").map(PathBuf::from) else {
        eprintln!("[chaos] {test}: DIBS_CHAOS_TINY is unset; skipped (scripts/chaos.sh sets it)");
        return None;
    };
    let dir = root.join(format!("dibs-chaos-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the tiny filesystem must be writable");
    Some(dir)
}

/// Everything that must be true of a history after anything at all has happened to it, as a
/// list of the ways it is not — empty when the database is sound.
///
/// Read with plain SQL rather than through `store::` functions, because the point is to
/// check the store's own bookkeeping from outside it: the b-trees, the search index both ways
/// round, the census the eviction budgets are computed from, and every file a row names.
pub fn audit(store: &Store) -> Vec<String> {
    let conn = store.conn();
    let mut problems = Vec::new();

    let lines: Vec<String> = conn
        .prepare("PRAGMA integrity_check")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .unwrap_or_else(|e| vec![format!("integrity_check could not run: {e}")]);
    if lines != ["ok"] {
        problems.push(format!("integrity_check: {}", lines.join("; ")));
    }

    let fk: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
        .unwrap_or(-1);
    if fk != 0 {
        problems.push(format!("{fk} rows break a foreign key"));
    }

    // FTS5's own verdict on its index, which neither pragma above looks inside.
    if let Err(e) = conn.execute("INSERT INTO clip_search(clip_search) VALUES('integrity-check')", []) {
        problems.push(format!("the search index fails its own integrity-check: {e}"));
    }

    // The backfill walks `rowid` downward from its cursor (`store::search::backfill_step`), and
    // every insert indexes itself, so every row at or above the cursor — all of them, once it
    // is done — must have its entry.
    let unindexed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clips c
              WHERE c.rowid >= COALESCE((SELECT CASE WHEN done = 1 THEN -9223372036854775807 ELSE next_rowid END
                                           FROM clip_search_backfill WHERE id = 1), -9223372036854775807)
                AND NOT EXISTS (SELECT 1 FROM clip_search s WHERE s.rowid = c.rowid)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(-1);
    if unindexed != 0 {
        problems.push(format!("{unindexed} clips the backfill has passed have no search entry"));
    }
    let stray: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clip_search s WHERE NOT EXISTS (SELECT 1 FROM clips c WHERE c.rowid = s.rowid)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(-1);
    if stray != 0 {
        problems.push(format!("{stray} search entries name no clip"));
    }

    let census: (i64, i64, i64, i64) = conn
        .query_row("SELECT rows, held, live_cost, held_cost FROM clip_census WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap_or((-1, -1, -1, -1));
    let counted: (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT COUNT(*),
                    COUNT(deleted_at),
                    COALESCE(SUM(CASE WHEN deleted_at IS NULL THEN cost END), 0),
                    COALESCE(SUM(CASE WHEN deleted_at IS NOT NULL THEN cost END), 0)
               FROM clips",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((-2, -2, -2, -2));
    if census != counted {
        problems.push(format!("the census says {census:?} and the table holds {counted:?}"));
    }

    let files: Vec<(String, i64)> = conn
        .prepare("SELECT file_path, byte_size FROM clip_flavors WHERE file_path IS NOT NULL")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default();
    for (path, size) in files {
        match std::fs::metadata(&path) {
            Ok(m) if m.len() as i64 == size => {}
            Ok(m) => problems.push(format!("{path} is {} bytes and its row says {size}", m.len())),
            Err(e) => problems.push(format!("a row names {path}, which is gone: {e}")),
        }
    }
    problems
}

/// The ids of every clip row, live or held.
pub fn ids(store: &Store) -> std::collections::BTreeSet<String> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT id FROM clips").unwrap();
    let ids = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    ids
}

/// Every regular file under `dir`, for the "nothing leaked" checks.
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(t) if t.is_file() => out.push(path),
                _ => {}
            }
        }
    }
    out
}
