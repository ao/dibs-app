//! `commands.db`: the history of commands run from the field — a sidecar, never `dibs.db`.
//!
//! ## Why a file of its own
//!
//! `next` changes nothing in `dibs.db`'s schema (design, non-goals): the owner switches back to
//! 0.1.10, which refuses a newer schema. So the shell's history lives beside it with **its own
//! connection and its own `user_version` migrations**, and is never `ATTACH`ed — an attached
//! database's schema is one a migration of the other could touch, and one corrupt file could stop
//! the other opening. `tests::opening_the_shell_history_leaves_dibs_db_exactly_as_it_was`
//! holds that.
//!
//! ## What is kept, and what never is (safety rule 8)
//!
//! - **Runs** (`runs`): command, folder, how it ended, how long it took, the first and last 64 KB
//!   of output, and where the command came from. Secrets are taken out of the command *and* the
//!   output before the insert ([`super::secrets`]); a run whose command lost one is marked
//!   `redacted` and cannot be re-run from history (the stored text is not what ran).
//! - **Commands** (`commands`): one row per distinct command — pinned, alias, how often it ran.
//! - **Never**: a command's stdin (a piped clip stays a clip) or its arguments (`{clipboard}`'s
//!   text is `$1`, never stored); a run made with ⌥S; anything older than 30 days' output
//!   ([`ShellStore::purge`] clears it and keeps the run's line); and the output of a run given a
//!   clip that has since been hidden — on stdin, in `{clipboard}`, or through a `|` from such a
//!   run — which the hide replaces with [`HIDDEN_OUTPUT`] and keeps the run's line
//!   ([`ShellStore::hide_output`], `Shell::forget_output_given`). A run recorded before
//!   0.5.0 did not record which clip it was given, so its output stays until its 30 days are up.
//! - **The file is plaintext and 0600**, like `dibs.db` — the Settings copy says so — and it is
//!   erased by "Erase everything" and by "Clear history when Dibs quits" ([`ShellStore::erase`]).
//!   `secure_delete` is on, so an erase overwrites rather than unlinks pages.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::classify::ShellProvenance;
use super::output::{collapse_carriage_returns, first_line, head_and_tail};
use super::run::ShellExit;
use super::secrets;

pub const FILE_NAME: &str = "commands.db";

/// The newest schema this build writes. Append to [`MIGRATIONS`]; never edit a shipped one.
pub const LATEST_VERSION: u32 = 2;

/// The bytes of stdout kept per run (head and tail), and of stderr: 64 KB in all.
pub const STORED_STDOUT: usize = 48 * 1024;
pub const STORED_STDERR: usize = 16 * 1024;

/// Output older than this is erased; the run's line stays.
pub const OUTPUT_DAYS: i64 = 30;

/// Runs kept at most; the oldest go first.
pub const MAX_RUNS: i64 = 5_000;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// How often `record` purges, at most.
const PURGE_EVERY_MS: i64 = 60 * 60 * 1000;

/// What a run's output becomes once a clip it was given is hidden: this sentence as its stdout, and
/// nothing as its stderr (`conversations::HIDDEN_ANSWER`'s house style). Showing the clip again does
/// not bring the output back — the text is gone, as a hidden clip's preview is.
pub const HIDDEN_OUTPUT: &str = "This run was given a clip you have since hidden, so Dibs no longer keeps what it printed.";

/// Whether stored output is [`HIDDEN_OUTPUT`]: what a hide left of a run's.
pub fn is_hidden_output(stdout: &str, stderr: &str) -> bool {
    stdout == HIDDEN_OUTPUT && stderr.is_empty()
}

/// A run that named what it was given (`stdin_kind`'s `clip:<id>` and `run:<id>` tokens), for a hide
/// to follow forward ([`ShellStore::given_runs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GivenRun {
    pub id: String,
    /// `stdin_kind`, as stored: comma-joined tokens.
    pub stdin_kind: String,
    /// Its output is already gone: older than 30 days ([`ShellStore::purge`]).
    pub purged: bool,
    /// A previous hide already replaced the output with [`HIDDEN_OUTPUT`].
    pub hidden: bool,
}

/// The schema, one entry per version.
const MIGRATIONS: &[&str] = &[
    // 1 — runs, commands, and a trigram index over commands and their aliases.
    r#"
    CREATE TABLE runs (
        id            TEXT PRIMARY KEY,
        command       TEXT NOT NULL,
        cwd           TEXT NOT NULL,
        started_at    INTEGER NOT NULL,
        duration_ms   INTEGER NOT NULL,
        exit_code     INTEGER,
        signal        INTEGER,
        timed_out     INTEGER NOT NULL DEFAULT 0,
        killed        INTEGER NOT NULL DEFAULT 0,
        stdout        TEXT NOT NULL DEFAULT '',
        stderr        TEXT NOT NULL DEFAULT '',
        output_bytes  INTEGER NOT NULL DEFAULT 0,
        output_cut    INTEGER NOT NULL DEFAULT 0,
        output_purged INTEGER NOT NULL DEFAULT 0,
        first_line    TEXT NOT NULL DEFAULT '',
        redacted      INTEGER NOT NULL DEFAULT 0,
        provenance    TEXT NOT NULL,
        stdin_kind    TEXT,
        parent_run_id TEXT,
        thread_id     TEXT NOT NULL
    ) STRICT;
    CREATE INDEX runs_by_time ON runs(started_at DESC);
    CREATE INDEX runs_by_command ON runs(command, started_at DESC);
    CREATE INDEX runs_by_thread ON runs(thread_id, started_at);

    CREATE TABLE commands (
        command     TEXT PRIMARY KEY,
        pinned      INTEGER NOT NULL DEFAULT 0,
        alias       TEXT UNIQUE,
        run_count   INTEGER NOT NULL DEFAULT 0,
        last_run_id TEXT,
        last_run_at INTEGER NOT NULL DEFAULT 0
    ) STRICT;

    CREATE VIRTUAL TABLE commands_fts USING fts5(
        command, alias, content='', contentless_delete=1, tokenize='trigram'
    );
    CREATE TRIGGER commands_fts_insert AFTER INSERT ON commands BEGIN
        INSERT INTO commands_fts(rowid, command, alias) VALUES (new.rowid, new.command, coalesce(new.alias, ''));
    END;
    CREATE TRIGGER commands_fts_delete AFTER DELETE ON commands BEGIN
        DELETE FROM commands_fts WHERE rowid = old.rowid;
    END;
    CREATE TRIGGER commands_fts_update AFTER UPDATE OF command, alias ON commands BEGIN
        DELETE FROM commands_fts WHERE rowid = old.rowid;
        INSERT INTO commands_fts(rowid, command, alias) VALUES (new.rowid, new.command, coalesce(new.alias, ''));
    END;
    "#,
    // 2 — where each command came from, kept with it: a command pasted once is still a paste when
    // it is pinned, named, re-run or edited, so it never earns a single-↵ run by being saved.
    r#"
    ALTER TABLE commands ADD COLUMN provenance TEXT NOT NULL DEFAULT 'typed';
    UPDATE commands SET provenance = coalesce(
        (SELECT r.provenance FROM runs r WHERE r.command = commands.command
         AND r.provenance IN ('paste', 'clip', 'ai') LIMIT 1), 'typed');
    "#,
];

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("commands.db was written by a newer version of Dibs (schema {found}, this build knows {supported})")]
    Newer { found: u32, supported: u32 },
    #[error("commands.db schema {found} needs shell startup to migrate it before it can be scrubbed (current schema {supported})")]
    Older { found: u32, supported: u32 },
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// One run as it is recorded. The store redacts and bounds it; the caller hands over what ran.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub id: String,
    pub command: String,
    pub cwd: String,
    pub started_at_ms: i64,
    pub exit: ShellExit,
    pub stdout: String,
    pub stderr: String,
    /// What the command printed in all, kept or not.
    pub output_bytes: u64,
    /// The output handed over is already a cut (the runner's head and tail).
    pub output_cut: bool,
    pub provenance: ShellProvenance,
    /// What it was given, never what that said: comma-joined tokens, `clip:<id>` for a clip on stdin
    /// or in `{clipboard}` and `run:<id>` for a run whose output was piped in; `None` for nothing.
    /// Given anything Ask never reads — a clip like that piped in, the output of a run that was, or
    /// such a clip in `{clipboard}` — the first token is `privateClip` when a clip or nothing was
    /// piped in, and `privateRun` when a run's output was, whichever of them was the kept one; such a
    /// run is never asked about (`Shell::ask_context`), and the ids follow, so a hide still finds it
    /// (`Shell::forget_output_given`). Runs recorded before 0.5.0 hold `clip` or `run`, no id.
    pub stdin_kind: Option<String>,
    pub parent_run_id: Option<String>,
}

/// A run, as the history list and the preview draw it. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellRunSummary {
    pub id: String,
    pub command: String,
    pub cwd: String,
    #[ts(type = "number")]
    pub started_at: i64,
    pub exit: ShellExit,
    pub first_line: String,
    /// A secret was taken out of the command, so the stored text is not what ran.
    pub redacted: bool,
    /// The stored output is not all of it.
    pub output_cut: bool,
    /// Older than 30 days: the output has been erased.
    pub output_purged: bool,
    pub provenance: ShellProvenance,
    pub stdin_kind: Option<String>,
    pub parent_run_id: Option<String>,
    pub thread_id: String,
}

/// A run with its output and the rest of its thread. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellRunDetail {
    pub summary: ShellRunSummary,
    pub stdout: String,
    pub stderr: String,
    #[ts(type = "number")]
    pub output_bytes: u64,
    /// Every run in the same `|` chain, oldest first, this one included.
    pub thread: Vec<ShellRunSummary>,
}

/// One row of the `!` scope's list. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellHistoryEntry {
    pub command: String,
    pub pinned: bool,
    pub alias: Option<String>,
    pub run_count: u32,
    /// Where the command first came from, and never better: a paste stays a paste.
    pub provenance: ShellProvenance,
    /// `None` for a command pinned before it ever ran.
    pub last_run: Option<ShellRunSummary>,
}

/// What `record` stored, for the live run's row to update itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub redacted: bool,
    pub thread_id: String,
}

pub struct ShellStore {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    /// Bumped by every erase, under the connection's lock. A run records itself only if the epoch
    /// it started in is still the current one, so a run that ends after "Erase everything" or a
    /// quit's erase cannot write itself back — the check and the write share the lock.
    epoch: AtomicI64,
    /// When [`ShellStore::purge`] last ran. A menu-bar app stays up for weeks, so purging only
    /// at open would keep "30 days" only across restarts; `record` purges again hourly.
    last_purge: AtomicI64,
}

impl std::fmt::Debug for ShellStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellStore").field("path", &self.path).finish()
    }
}

const SUMMARY_COLUMNS: &str = "r.id, r.command, r.cwd, r.started_at, r.duration_ms, r.exit_code, r.signal, \
     r.timed_out, r.killed, r.first_line, r.redacted, r.output_cut, r.output_purged, r.provenance, \
     r.stdin_kind, r.parent_run_id, r.thread_id";

fn summary_from(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<ShellRunSummary> {
    Ok(ShellRunSummary {
        id: row.get(at)?,
        command: row.get(at + 1)?,
        cwd: row.get(at + 2)?,
        started_at: row.get(at + 3)?,
        exit: ShellExit {
            ms: row.get::<_, i64>(at + 4)?.max(0) as u64,
            code: row.get(at + 5)?,
            signal: row.get(at + 6)?,
            timed_out: row.get::<_, i64>(at + 7)? != 0,
            killed: row.get::<_, i64>(at + 8)? != 0,
        },
        first_line: row.get(at + 9)?,
        redacted: row.get::<_, i64>(at + 10)? != 0,
        output_cut: row.get::<_, i64>(at + 11)? != 0,
        output_purged: row.get::<_, i64>(at + 12)? != 0,
        provenance: ShellProvenance::parse(&row.get::<_, String>(at + 13)?),
        stdin_kind: row.get(at + 14)?,
        parent_run_id: row.get(at + 15)?,
        thread_id: row.get(at + 16)?,
    })
}

/// A user's alias for a command: short, lower-case, and nothing a field would mangle.
pub fn valid_alias(alias: &str) -> std::result::Result<String, String> {
    let alias = alias.trim().to_ascii_lowercase();
    if alias.is_empty() || alias.len() > 24 {
        return Err("an alias is 1 to 24 characters".into());
    }
    if !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("an alias is letters, digits, - and _".into());
    }
    Ok(alias)
}

impl ShellStore {
    /// Open — or create, 0600 — `commands.db` in `dir`. A file that will not open (damaged, not a
    /// database) is moved aside as `commands.db.damaged-<time>` and a new one started: never
    /// deleted here (AGENTS.md §1.6), and never the reason the shell stops working — Erase
    /// everything takes the copy, and the 30-day purge once it is that old ([`remove_damaged`]).
    /// A newer schema is left exactly as it is.
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE_NAME);
        match Self::open_at(&path) {
            Err(StoreError::Sqlite(e)) if path.exists() => {
                let aside = dir.join(format!("{FILE_NAME}.damaged-{}", now_ms()));
                tracing::error!("shell: commands.db would not open ({e}); moved aside to {}", aside.display());
                std::fs::rename(&path, &aside).map_err(|io| StoreError::Invalid(io.to_string()))?;
                Self::open_at(&path)
            }
            other => other,
        }
    }

    /// Open an existing current-schema history for a privacy scrub, with no recovery side effects.
    ///
    /// A hide must not quarantine damage, create a replacement, migrate an old schema, or purge
    /// unrelated rows. Any of those changes the user's history while trying only to remove output
    /// attributable to one clip. Normal shell startup keeps using [`Self::open`].
    pub fn open_existing_without_recovery(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE_NAME);
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let found: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found > LATEST_VERSION {
            return Err(StoreError::Newer { found, supported: LATEST_VERSION });
        }
        if found < LATEST_VERSION {
            return Err(StoreError::Older { found, supported: LATEST_VERSION });
        }
        conn.pragma_update(None, "secure_delete", true)?;
        conn.pragma_update(None, "journal_mode", "MEMORY")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(Self { conn: Mutex::new(conn), path: Some(path), epoch: AtomicI64::new(0), last_purge: AtomicI64::new(0) })
    }

    fn open_at(path: &Path) -> Result<Self> {
        let _ = crate::private_files::create_file(path);
        let conn = Connection::open(path)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
        Self::finish(conn, Some(path.to_path_buf()))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::finish(Connection::open_in_memory()?, None)
    }

    fn finish(conn: Connection, path: Option<PathBuf>) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let found: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found > LATEST_VERSION {
            // Untouched: a newer build's history must reach that build exactly as it left it.
            return Err(StoreError::Newer { found, supported: LATEST_VERSION });
        }
        conn.pragma_update(None, "secure_delete", true)?;
        // **No journal file, ever.** A rollback journal or a WAL holds copies of pages — command
        // text and output — in a file of its own, and a deleted or truncated journal leaves those
        // bytes in free disk blocks no erase can reach. With the journal in memory and temporary
        // tables (VACUUM's copy among them) in memory, `commands.db` is the only file the history
        // is ever written to, and `secure_delete` zeroes what an erase frees inside it. The cost,
        // stated: a crash in the middle of a write can damage the file — which `open` then moves
        // aside and starts again, losing a command history rather than a clip.
        conn.pragma_update(None, "journal_mode", "MEMORY")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        for (index, sql) in MIGRATIONS.iter().enumerate() {
            let version = index as u32 + 1;
            if version <= found {
                continue;
            }
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        let store = Self { conn: Mutex::new(conn), path, epoch: AtomicI64::new(0), last_purge: AtomicI64::new(0) };
        store.purge(now_ms())?;
        Ok(store)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The erase epoch a run started in — see [`ShellStore::record`].
    pub fn epoch(&self) -> i64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// The stored provenance of `command`, when it is known — the redacted text, as it is stored.
    pub fn provenance_of(&self, command: &str) -> Result<Option<ShellProvenance>> {
        let command = command_key(command);
        let conn = self.conn();
        Ok(conn
            .query_row("SELECT provenance FROM commands WHERE command = ?1", [command.text], |r| r.get::<_, String>(0))
            .optional()?
            .map(|p| ShellProvenance::parse(&p)))
    }

    /// Record a finished run: secrets out of the command and the output, the output cut to 64 KB,
    /// carriage-return redraws collapsed, and the command's row brought up to date. `None` when an
    /// erase happened since the run started (`epoch`): nothing it printed is written back.
    pub fn record(&self, run: &RunRecord, epoch: i64) -> Result<Option<Recorded>> {
        let now = now_ms();
        // A purge that fails (a busy file) is retried in an hour; it must not cost this run its entry.
        if now - self.last_purge.load(Ordering::Relaxed) >= PURGE_EVERY_MS {
            if let Err(e) = self.purge(now) {
                tracing::warn!("shell: commands.db could not be purged: {e}");
            }
        }
        let command = command_key(&run.command);
        // A command whose whole job is to print a secret (`gh auth token`, `security
        // find-generic-password -w`, `cat ~/.aws/credentials`) keeps no output at all.
        let (stdout, stderr) = if secrets::prints_secret(&run.command) {
            let gone = secrets::Redacted { text: secrets::MARK_OUTPUT.to_owned(), count: 1 };
            (gone.clone(), gone)
        } else {
            (
                secrets::redact(&collapse_carriage_returns(&run.stdout)),
                secrets::redact(&collapse_carriage_returns(&run.stderr)),
            )
        };
        let (stdout_kept, stdout_cut) = head_and_tail(&stdout.text, STORED_STDOUT);
        let (stderr_kept, stderr_cut) = head_and_tail(&stderr.text, STORED_STDERR);
        let first = first_line(if stdout_kept.trim().is_empty() { &stderr_kept } else { &stdout_kept }, 200);

        let conn = self.conn();
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return Ok(None);
        }
        let tx = conn.unchecked_transaction()?;
        let thread_id: String = match &run.parent_run_id {
            Some(parent) => tx
                .query_row("SELECT thread_id FROM runs WHERE id = ?1", [parent], |r| r.get(0))
                .optional()?
                .unwrap_or_else(|| parent.clone()),
            None => run.id.clone(),
        };
        tx.execute(
            "INSERT INTO runs (id, command, cwd, started_at, duration_ms, exit_code, signal, timed_out, killed,
                               stdout, stderr, output_bytes, output_cut, first_line, redacted, provenance,
                               stdin_kind, parent_run_id, thread_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                run.id,
                command.text,
                run.cwd,
                run.started_at_ms,
                i64::try_from(run.exit.ms).unwrap_or(i64::MAX),
                run.exit.code,
                run.exit.signal,
                run.exit.timed_out,
                run.exit.killed,
                stdout_kept,
                stderr_kept,
                i64::try_from(run.output_bytes).unwrap_or(i64::MAX),
                run.output_cut || stdout_cut || stderr_cut,
                first,
                command.any(),
                run.provenance.as_str(),
                run.stdin_kind,
                run.parent_run_id,
                thread_id,
            ],
        )?;
        // The command's provenance only ever gets worse: a foreign one sticks.
        tx.execute(
            "INSERT INTO commands (command, run_count, last_run_id, last_run_at, provenance) VALUES (?1, 1, ?2, ?3, ?4)
             ON CONFLICT(command) DO UPDATE SET run_count = run_count + 1, last_run_id = ?2, last_run_at = ?3,
               provenance = CASE WHEN provenance IN ('paste', 'clip', 'ai') THEN provenance ELSE ?4 END",
            params![command.text, run.id, run.started_at_ms, run.provenance.as_str()],
        )?;
        tx.commit()?;
        Ok(Some(Recorded { redacted: command.any(), thread_id }))
    }

    /// The `!` scope's list: pinned commands first, then the most recently run. `query` narrows by
    /// command or alias — a substring, through the trigram index once it is three characters.
    pub fn history(&self, query: &str, limit: usize) -> Result<Vec<ShellHistoryEntry>> {
        let query = query.trim();
        let conn = self.conn();
        let limit = i64::try_from(limit.clamp(1, 500)).unwrap_or(50);
        let filter = if query.is_empty() {
            "1"
        } else if query.chars().count() >= 3 {
            "c.rowid IN (SELECT rowid FROM commands_fts WHERE commands_fts MATCH ?1)"
        } else {
            "(c.command LIKE ?1 ESCAPE '\\' OR c.alias LIKE ?1 ESCAPE '\\')"
        };
        let arg = if query.chars().count() >= 3 {
            format!("\"{}\"", query.replace('"', "\"\""))
        } else {
            format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
        };
        let sql = format!(
            "SELECT c.command, c.pinned, c.alias, c.run_count, r.id IS NOT NULL, c.provenance, {SUMMARY_COLUMNS}
             FROM commands c LEFT JOIN runs r ON r.id = c.last_run_id
             WHERE {filter}
             ORDER BY c.pinned DESC, (c.alias = ?2) DESC, c.last_run_at DESC
             LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![arg, query.to_ascii_lowercase(), limit], |row| {
            let has_run: bool = row.get(4)?;
            Ok(ShellHistoryEntry {
                command: row.get(0)?,
                pinned: row.get::<_, i64>(1)? != 0,
                alias: row.get(2)?,
                run_count: row.get::<_, i64>(3)?.clamp(0, i64::from(u32::MAX)) as u32,
                provenance: ShellProvenance::parse(&row.get::<_, String>(5)?),
                last_run: if has_run { Some(summary_from(row, 6)?) } else { None },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The commands whose alias is `alias`, exactly — what `!gs` expands to.
    pub fn by_alias(&self, alias: &str) -> Result<Option<String>> {
        let conn = self.conn();
        Ok(conn
            .query_row("SELECT command FROM commands WHERE alias = ?1", [alias.trim().to_ascii_lowercase()], |r| r.get(0))
            .optional()?)
    }

    /// The last run of anything — `!!`.
    pub fn last_command(&self) -> Result<Option<ShellRunSummary>> {
        let conn = self.conn();
        let sql = format!("SELECT {SUMMARY_COLUMNS} FROM runs r ORDER BY r.started_at DESC LIMIT 1");
        Ok(conn.query_row(&sql, [], |row| summary_from(row, 0)).optional()?)
    }

    pub fn run(&self, id: &str) -> Result<Option<ShellRunDetail>> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, r.stdout, r.stderr, r.output_bytes FROM runs r WHERE r.id = ?1"
        );
        let found = conn
            .query_row(&sql, [id], |row| {
                Ok((
                    summary_from(row, 0)?,
                    row.get::<_, String>(17)?,
                    row.get::<_, String>(18)?,
                    row.get::<_, i64>(19)?,
                ))
            })
            .optional()?;
        let Some((summary, stdout, stderr, bytes)) = found else {
            return Ok(None);
        };
        let thread_sql = format!(
            "SELECT {SUMMARY_COLUMNS} FROM runs r WHERE r.thread_id = ?1 ORDER BY r.started_at, r.id LIMIT 50"
        );
        let mut stmt = conn.prepare(&thread_sql)?;
        let thread = stmt
            .query_map([&summary.thread_id], |row| summary_from(row, 0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(ShellRunDetail {
            summary,
            stdout,
            stderr,
            output_bytes: bytes.max(0) as u64,
            thread,
        }))
    }

    /// Pin or unpin a command — one that never ran included, which is how a command is saved —
    /// with where it came from, which a pin can make worse and never better.
    pub fn set_pinned(&self, command: &str, pinned: bool, provenance: ShellProvenance) -> Result<()> {
        let command = command_key(command);
        if command.text.is_empty() {
            return Err(StoreError::Invalid("there is no command to pin".into()));
        }
        let conn = self.conn();
        conn.execute(
            "INSERT INTO commands (command, pinned, provenance) VALUES (?1, ?2, ?3)
             ON CONFLICT(command) DO UPDATE SET pinned = ?2,
               provenance = CASE WHEN provenance IN ('paste', 'clip', 'ai') THEN provenance ELSE ?3 END",
            params![command.text, pinned, provenance.as_str()],
        )?;
        Ok(())
    }

    /// Name a command, which pins it — as naming a clip does — or take its name away.
    pub fn set_alias(&self, command: &str, alias: Option<&str>, provenance: ShellProvenance) -> Result<()> {
        let command = command_key(command);
        if command.text.is_empty() {
            return Err(StoreError::Invalid("there is no command to name".into()));
        }
        let alias = match alias.map(str::trim).filter(|a| !a.is_empty()) {
            Some(a) => Some(valid_alias(a).map_err(StoreError::Invalid)?),
            None => None,
        };
        let conn = self.conn();
        if let Some(alias) = &alias {
            let taken: Option<String> = conn
                .query_row(
                    "SELECT command FROM commands WHERE alias = ?1 AND command <> ?2",
                    params![alias, command.text],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(other) = taken {
                return Err(StoreError::Invalid(format!("“{alias}” already names `{other}`")));
            }
        }
        conn.execute(
            "INSERT INTO commands (command, pinned, alias, provenance) VALUES (?1, ?3, ?2, ?4)
             ON CONFLICT(command) DO UPDATE SET alias = ?2, pinned = CASE WHEN ?2 IS NULL THEN pinned ELSE 1 END,
               provenance = CASE WHEN provenance IN ('paste', 'clip', 'ai') THEN provenance ELSE ?4 END",
            params![command.text, alias, alias.is_some(), provenance.as_str()],
        )?;
        Ok(())
    }

    /// Delete a command and every run of it. Returns how many runs went.
    pub fn delete_command(&self, command: &str) -> Result<u32> {
        // Stored redacted, so asked for redacted: the text a session's block holds still has its
        // secret, and must find the row that lost it. Redacting is idempotent, so the stored text
        // finds itself too.
        let stored = command_key(command).text;
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let runs = tx.execute("DELETE FROM runs WHERE command = ?1", [&stored])?;
        tx.execute("DELETE FROM commands WHERE command = ?1", [&stored])?;
        // A contentless index records a delete as a tombstone and keeps the trigrams until its
        // segments merge; `optimize` merges them now, so a deleted command is gone from the index too.
        tx.execute("INSERT INTO commands_fts(commands_fts) VALUES ('optimize')", [])?;
        tx.commit()?;
        Ok(u32::try_from(runs).unwrap_or(u32::MAX))
    }

    /// Erase output older than [`OUTPUT_DAYS`] and runs beyond [`MAX_RUNS`].
    pub fn purge(&self, now_ms: i64) -> Result<()> {
        self.last_purge.store(now_ms, Ordering::Relaxed);
        let conn = self.conn();
        // `first_line` too: it is up to 200 characters of the output, and "erased" means erased.
        conn.execute(
            "UPDATE runs SET stdout = '', stderr = '', first_line = '', output_purged = 1
             WHERE started_at < ?1 AND output_purged = 0",
            [now_ms - OUTPUT_DAYS * DAY_MS],
        )?;
        conn.execute(
            "DELETE FROM runs WHERE id IN (
                 SELECT id FROM runs ORDER BY started_at DESC LIMIT -1 OFFSET ?1)",
            [MAX_RUNS],
        )?;
        Ok(())
    }

    /// Every run whose `stdin_kind` names what it was given by id — at most [`MAX_RUNS`] rows, ids,
    /// tokens, and output-state flags only — for a hide to follow forward from a clip.
    pub fn given_runs(&self) -> Result<Vec<GivenRun>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, stdin_kind, output_purged, stdout = ?1 AND stderr = ''
               FROM runs WHERE stdin_kind IS NOT NULL AND instr(stdin_kind, ':') > 0",
        )?;
        let rows = stmt.query_map([HIDDEN_OUTPUT], |row| {
            Ok(GivenRun {
                id: row.get(0)?,
                stdin_kind: row.get(1)?,
                purged: row.get::<_, i64>(2)? != 0,
                hidden: row.get::<_, i64>(3)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Replace what each of `ids` printed with [`HIDDEN_OUTPUT`] — `first_line` too, which is up to
    /// 200 characters of it — and keep the run's line, as [`ShellStore::purge`] does. The command
    /// stays (it never held the clip: `{clipboard}` is `$1`), and so does what it was given, by id.
    /// `secure_delete` zeroes the cells and overflow pages the old text was in, and the journal is in
    /// memory, so no other file holds it. Output already purged or already hidden is left. Returns
    /// how many runs changed.
    pub fn hide_output(&self, ids: &[&str]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let first = first_line(HIDDEN_OUTPUT, 200);
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let mut changed = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE runs SET stdout = ?2, stderr = '', first_line = ?3
                 WHERE id = ?1 AND output_purged = 0 AND NOT (stdout = ?2 AND stderr = '')",
            )?;
            for id in ids {
                changed += stmt.execute(params![id, HIDDEN_OUTPUT, first])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Everything gone — "Erase everything" and "Clear history when Dibs quits". The rows are
    /// deleted under `secure_delete`, and the file is rewritten so no free page keeps an old one.
    pub fn erase(&self) -> Result<()> {
        let conn = self.conn();
        self.epoch.fetch_add(1, Ordering::SeqCst);
        conn.execute_batch(
            "DELETE FROM runs; DELETE FROM commands;
             INSERT INTO commands_fts(commands_fts) VALUES ('delete-all');
             VACUUM;",
        )?;
        Ok(())
    }

    /// How many runs are kept — for tests and Settings.
    pub fn run_count(&self) -> Result<u64> {
        let conn = self.conn();
        Ok(conn.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))?.max(0) as u64)
    }
}

/// The copies [`ShellStore::open`] moved aside in `dir`, with the time each was moved (ms).
pub fn damaged_copies(dir: &Path) -> Vec<(PathBuf, i64)> {
    let prefix = format!("{FILE_NAME}.damaged-");
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let at = name.strip_prefix(&prefix)?.parse::<i64>().unwrap_or(0);
            Some((e.path(), at))
        })
        .collect()
}

/// Remove the moved-aside copies — all of them (`older_than: None`, Erase everything), or those
/// moved before `older_than` (the 30-day purge: what they hold is older still). A copy is plain
/// text like the history it was, so it goes when the history would. Returns how many went.
pub fn remove_damaged(dir: &Path, older_than: Option<i64>) -> usize {
    let mut gone = 0;
    for (path, at) in damaged_copies(dir) {
        if older_than.is_none_or(|cut| at < cut) {
            match std::fs::remove_file(&path) {
                Ok(()) => gone += 1,
                Err(e) => tracing::warn!("shell: {} could not be removed: {e}", path.display()),
            }
        }
    }
    gone
}

/// A command as it runs: line ends and ASCII blanks off its end, blanks off its start — what
/// `Shell::start` runs. One function for every caller, so a lookup by the text a session holds
/// finds the row `record` wrote (`str::trim` would also take a trailing U+00A0 or U+2028 off one
/// side only).
pub fn normalize_command(command: &str) -> &str {
    command.trim_end_matches(['\n', '\r', ' ', '\t']).trim_start()
}

/// The text a command is stored under: [`normalize_command`]'s, secrets out.
pub fn command_key(command: &str) -> secrets::Redacted {
    secrets::redact(normalize_command(command))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `record` in the epoch the store is in now — every test but the erase races.
    trait Rec {
        fn rec(&self, run: &RunRecord) -> Result<Recorded>;
    }
    impl Rec for ShellStore {
        fn rec(&self, run: &RunRecord) -> Result<Recorded> {
            Ok(self.record(run, self.epoch())?.expect("recorded in the current epoch"))
        }
    }

    fn record(id: &str, command: &str, at: i64) -> RunRecord {
        RunRecord {
            id: id.into(),
            command: command.into(),
            cwd: "/tmp".into(),
            started_at_ms: at,
            exit: ShellExit { code: Some(0), ms: 12, ..Default::default() },
            stdout: format!("output of {command}\n"),
            stderr: String::new(),
            output_bytes: 20,
            output_cut: false,
            provenance: ShellProvenance::Typed,
            stdin_kind: None,
            parent_run_id: None,
        }
    }

    #[test]
    fn a_recorded_run_is_listed_with_its_last_run_and_counted() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "git status", 1_000)).unwrap();
        s.rec(&record("r2", "git status", 2_000)).unwrap();
        s.rec(&record("r3", "ls", 3_000)).unwrap();
        let list = s.history("", 10).unwrap();
        assert_eq!(list.iter().map(|e| e.command.as_str()).collect::<Vec<_>>(), ["ls", "git status"]);
        let git = &list[1];
        assert_eq!(git.run_count, 2);
        assert_eq!(git.last_run.as_ref().unwrap().id, "r2");
        assert_eq!(git.last_run.as_ref().unwrap().first_line, "output of git status");
    }

    #[test]
    fn pinned_commands_come_first_and_a_pinned_command_need_never_have_run() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "ls", 1_000)).unwrap();
        s.set_pinned("brew upgrade", true, ShellProvenance::Typed).unwrap();
        s.rec(&record("r2", "pwd", 2_000)).unwrap();
        let list = s.history("", 10).unwrap();
        assert_eq!(list[0].command, "brew upgrade");
        assert!(list[0].pinned);
        assert!(list[0].last_run.is_none());
        assert_eq!(list[1].command, "pwd");
    }

    #[test]
    fn the_history_is_searched_by_substring_of_command_or_alias() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "kubectl get pods -n web", 1)).unwrap();
        s.rec(&record("r2", "git status", 2)).unwrap();
        s.set_alias("git status", Some("gs"), ShellProvenance::Typed).unwrap();
        let by_middle = s.history("get pod", 10).unwrap();
        assert_eq!(by_middle.len(), 1);
        assert_eq!(by_middle[0].command, "kubectl get pods -n web");
        let by_alias = s.history("gs", 10).unwrap();
        assert_eq!(by_alias[0].command, "git status");
        assert_eq!(s.by_alias("GS").unwrap().as_deref(), Some("git status"));
        // Wildcards in a short query are literal.
        assert!(s.history("%", 10).unwrap().is_empty());
    }

    #[test]
    fn an_alias_pins_its_command_and_one_alias_names_one_command() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "git status", 1)).unwrap();
        s.rec(&record("r2", "git stash", 2)).unwrap();
        s.set_alias("git status", Some("gs"), ShellProvenance::Typed).unwrap();
        assert!(s.history("", 10).unwrap().iter().find(|e| e.command == "git status").unwrap().pinned);
        let clash = s.set_alias("git stash", Some("gs"), ShellProvenance::Typed).unwrap_err().to_string();
        assert!(clash.contains("git status"), "{clash}");
        assert!(s.set_alias("git stash", Some("has space"), ShellProvenance::Typed).is_err());
        s.set_alias("git status", None, ShellProvenance::Typed).unwrap();
        assert_eq!(s.by_alias("gs").unwrap(), None);
    }

    #[test]
    fn secrets_are_taken_out_of_the_command_and_the_output_before_they_are_written() {
        // Safety rule 8. The test reads the database's own bytes, not the API's answer, so a
        // redaction that happened on the way *out* would not pass.
        let dir = tempfile::tempdir().unwrap();
        let s = ShellStore::open(dir.path()).unwrap();
        let mut run = record("r1", "curl -H 'Authorization: Bearer abcdef0123456789' https://x.test", 1);
        run.stdout = "token: ghp_abcdefghijklmnopqrstuvwxyz0123456789\n".into();
        let recorded = s.rec(&run).unwrap();
        assert!(recorded.redacted);
        let detail = s.run("r1").unwrap().unwrap();
        assert!(detail.summary.redacted, "a run whose command lost a secret must not be re-runnable");
        assert!(!detail.summary.command.contains("abcdef0123456789"));
        assert!(!detail.stdout.contains("ghp_"));
        drop(s);
        let bytes = std::fs::read(dir.path().join(FILE_NAME)).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert!(!raw.contains("abcdef0123456789"), "the bearer token reached the file");
        assert!(!raw.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"), "the GitHub token reached the file");
    }

    #[test]
    fn stored_output_is_cut_to_its_budget_and_says_so() {
        let s = ShellStore::open_in_memory().unwrap();
        let mut run = record("r1", "yes", 1);
        run.stdout = "y\n".repeat(200_000);
        run.output_bytes = 400_000;
        s.rec(&run).unwrap();
        let detail = s.run("r1").unwrap().unwrap();
        assert!(detail.stdout.len() <= STORED_STDOUT + 64, "{}", detail.stdout.len());
        assert!(detail.summary.output_cut);
        assert_eq!(detail.output_bytes, 400_000);
    }

    #[test]
    fn a_follow_up_joins_its_parents_thread() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "curl -s https://x.test/data.json", 1)).unwrap();
        let mut second = record("r2", "jq .items", 2);
        second.parent_run_id = Some("r1".into());
        second.stdin_kind = Some("run".into());
        s.rec(&second).unwrap();
        let mut third = record("r3", "wc -l", 3);
        third.parent_run_id = Some("r2".into());
        s.rec(&third).unwrap();
        let detail = s.run("r3").unwrap().unwrap();
        assert_eq!(detail.summary.thread_id, "r1");
        assert_eq!(detail.thread.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r1", "r2", "r3"]);
        assert_eq!(detail.thread[1].stdin_kind.as_deref(), Some("run"));
    }

    #[test]
    fn output_older_than_thirty_days_is_erased_and_the_run_stays() {
        let s = ShellStore::open_in_memory().unwrap();
        let now = 100 * DAY_MS;
        s.rec(&record("old", "ls", now - 31 * DAY_MS)).unwrap();
        s.rec(&record("new", "pwd", now - DAY_MS)).unwrap();
        s.purge(now).unwrap();
        let old = s.run("old").unwrap().unwrap();
        assert!(old.summary.output_purged);
        assert!(old.stdout.is_empty());
        assert!(old.summary.first_line.is_empty(), "the first line of an erased output survived");
        assert!(!s.run("new").unwrap().unwrap().summary.output_purged);
    }

    #[test]
    fn a_store_that_stays_open_still_purges_as_it_records() {
        // The app stays up for weeks; "30 days" must not wait for a relaunch.
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("old", "ls", now_ms() - 31 * DAY_MS)).unwrap();
        s.last_purge.store(now_ms() - PURGE_EVERY_MS - 1, Ordering::Relaxed);
        s.rec(&record("new", "pwd", now_ms())).unwrap();
        assert!(s.run("old").unwrap().unwrap().summary.output_purged);
    }

    #[test]
    fn a_run_that_ends_after_an_erase_is_not_written_back() {
        // The check and the write share the connection's lock, so there is no window between
        // "is this run's epoch current?" and the insert for an erase to land in.
        let s = ShellStore::open_in_memory().unwrap();
        let started_in = s.epoch();
        s.erase().unwrap();
        assert_eq!(s.record(&record("r1", "ls", 1), started_in).unwrap(), None);
        assert_eq!(s.run_count().unwrap(), 0);
    }

    #[test]
    fn a_pasted_command_stays_a_paste_when_pinned_named_or_run_again() {
        let s = ShellStore::open_in_memory().unwrap();
        let mut pasted = record("r1", "ls -la", 1);
        pasted.provenance = ShellProvenance::Paste;
        s.rec(&pasted).unwrap();
        s.rec(&record("r2", "ls -la", 2)).unwrap();
        s.set_pinned("ls -la", true, ShellProvenance::History).unwrap();
        s.set_alias("ls -la", Some("ll"), ShellProvenance::Typed).unwrap();
        assert_eq!(s.provenance_of("ls -la").unwrap(), Some(ShellProvenance::Paste));
        assert_eq!(s.history("ll", 5).unwrap()[0].provenance, ShellProvenance::Paste);
        // And pinning a pasted command that never ran keeps it a paste too.
        s.set_pinned("rm -rf x", true, ShellProvenance::Paste).unwrap();
        s.set_pinned("rm -rf x", true, ShellProvenance::Typed).unwrap();
        assert_eq!(s.provenance_of("rm -rf x").unwrap(), Some(ShellProvenance::Paste));
    }

    #[test]
    fn a_redacted_command_is_deleted_by_the_text_that_ran_or_by_the_text_stored() {
        let s = ShellStore::open_in_memory().unwrap();
        let secret = "export TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        s.rec(&record("r1", secret, 1)).unwrap();
        assert_eq!(s.delete_command(secret).unwrap(), 1, "the session's own text found nothing");
        s.rec(&record("r2", secret, 2)).unwrap();
        let stored = s.history("", 5).unwrap()[0].command.clone();
        assert!(stored.contains(secrets::MARK));
        assert_eq!(s.delete_command(&stored).unwrap(), 1);
        assert_eq!(s.run_count().unwrap(), 0);
    }

    #[test]
    fn a_command_that_prints_a_secret_keeps_none_of_its_output() {
        let s = ShellStore::open_in_memory().unwrap();
        let mut run = record("r1", "gh auth token", 1);
        run.stdout = "gho_notatokenformatthefilterknows\n".into();
        s.rec(&run).unwrap();
        let detail = s.run("r1").unwrap().unwrap();
        assert_eq!(detail.stdout, secrets::MARK_OUTPUT);
        assert!(!detail.summary.first_line.contains("gho_"));
    }

    #[test]
    fn a_command_is_found_by_the_text_it_ran_as_whatever_unicode_blanks_end_it() {
        let s = ShellStore::open_in_memory().unwrap();
        let mut run = record("r1", "echo hi\u{a0}", 1);
        run.provenance = ShellProvenance::Paste;
        s.rec(&run).unwrap();
        assert_eq!(s.provenance_of("echo hi\u{a0}\n").unwrap(), Some(ShellProvenance::Paste));
        s.set_pinned("echo hi\u{a0} ", true, ShellProvenance::Typed).unwrap();
        assert_eq!(s.history("", 10).unwrap().len(), 1, "the pin made a second row");
        assert_eq!(s.delete_command("echo hi\u{a0}").unwrap(), 1);
    }

    #[test]
    fn no_journal_file_is_ever_left_beside_the_history() {
        // The journal lives in memory, so `commands.db` is the only file the history touches.
        let dir = tempfile::tempdir().unwrap();
        let s = ShellStore::open(dir.path()).unwrap();
        // Not a journal deleted after each write (whose bytes stay in free blocks): none at all.
        let mode: String = s.conn().query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "memory");
        let temp: i64 = s.conn().query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
        assert_eq!(temp, 2, "VACUUM's copy must not go to a temporary file");
        let mut run = record("r1", "echo remnant-marker", 1);
        run.stdout = "remnant-marker\n".into();
        s.rec(&run).unwrap();
        s.delete_command("echo remnant-marker").unwrap();
        s.erase().unwrap();
        drop(s);
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [FILE_NAME.to_owned()], "{names:?}");
        let raw = std::fs::read(dir.path().join(FILE_NAME)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("remnant-marker"));
    }

    #[test]
    fn a_damaged_history_is_moved_aside_and_a_new_one_started() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), b"this is not a sqlite database at all, not even close").unwrap();
        let s = ShellStore::open(dir.path()).unwrap();
        s.rec(&record("r1", "ls", 1)).unwrap();
        let aside = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("commands.db.damaged-"))
            .count();
        assert_eq!(aside, 1, "the damaged file was not kept");
        // Kept until the history would go: the purge's cut-off spares a fresh copy, erase takes it.
        assert_eq!(remove_damaged(dir.path(), Some(now_ms() - OUTPUT_DAYS * DAY_MS)), 0);
        assert_eq!(remove_damaged(dir.path(), None), 1);
        assert!(damaged_copies(dir.path()).is_empty());
    }

    #[test]
    fn deleting_a_command_deletes_every_run_of_it() {
        let s = ShellStore::open_in_memory().unwrap();
        s.rec(&record("r1", "ls", 1)).unwrap();
        s.rec(&record("r2", "ls", 2)).unwrap();
        s.rec(&record("r3", "pwd", 3)).unwrap();
        assert_eq!(s.delete_command("ls").unwrap(), 2);
        assert_eq!(s.run_count().unwrap(), 1);
        assert!(s.history("ls", 10).unwrap().is_empty());
    }

    #[test]
    fn erase_leaves_nothing_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let s = ShellStore::open(dir.path()).unwrap();
        let mut run = record("r1", "echo unforgettable-marker-text", 1);
        run.stdout = "unforgettable-marker-text\n".into();
        s.rec(&run).unwrap();
        s.erase().unwrap();
        assert_eq!(s.run_count().unwrap(), 0);
        assert!(s.history("", 10).unwrap().is_empty());
        drop(s);
        let raw = std::fs::read(dir.path().join(FILE_NAME)).unwrap();
        assert!(
            !String::from_utf8_lossy(&raw).contains("unforgettable-marker-text"),
            "an erased command survived in the file's free pages"
        );
    }

    #[test]
    fn the_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let _s = ShellStore::open(dir.path()).unwrap();
        let mode = std::fs::metadata(dir.path().join(FILE_NAME)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }

    #[test]
    fn a_newer_schema_is_refused_and_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        {
            let conn = Connection::open(dir.path().join(FILE_NAME)).unwrap();
            conn.pragma_update(None, "user_version", LATEST_VERSION + 1).unwrap();
        }
        assert!(matches!(ShellStore::open(dir.path()), Err(StoreError::Newer { .. })));
        let conn = Connection::open(dir.path().join(FILE_NAME)).unwrap();
        let v: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, LATEST_VERSION + 1);
    }

    #[test]
    fn reopening_keeps_the_history_and_runs_no_migration_twice() {
        let dir = tempfile::tempdir().unwrap();
        ShellStore::open(dir.path()).unwrap().rec(&record("r1", "ls", now_ms())).unwrap();
        let again = ShellStore::open(dir.path()).unwrap();
        assert_eq!(again.run_count().unwrap(), 1);
    }

    #[test]
    fn opening_the_shell_history_leaves_dibs_db_exactly_as_it_was() {
        // `next`'s first non-goal was no change to `dibs.db`, because the owner went back to
        // 0.1.10, which refuses a newer schema. 0.4.0 moved it on purpose through migration 11;
        // migration 12 replaced the search trigger so malformed secrecy metadata fails closed
        // (R10G-9), and 0.5.1's migration 13 rewrites the stored links to the new scheme. The
        // version stays pinned so that any further move is a decision too, and the schema is
        // compared before and after the shell's store is opened, written and erased.
        assert_eq!(
            crate::store::migrations::LATEST_VERSION,
            13,
            "dibs.db's schema version moved past migration 13 — an older build would refuse the owner's history"
        );
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("dibs.db");
        let schema = |path: &Path| -> (u32, Vec<String>) {
            let conn = Connection::open(path).unwrap();
            let v = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
            let mut stmt = conn
                .prepare("SELECT coalesce(sql, name) FROM sqlite_master ORDER BY type, name")
                .unwrap();
            let sql = stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
            (v, sql)
        };
        drop(crate::store::Store::open(&history).unwrap());
        let before = schema(&history);
        assert_eq!(before.0, crate::store::migrations::LATEST_VERSION);

        let shell = ShellStore::open(dir.path()).unwrap();
        shell.rec(&record("r1", "ls", 1)).unwrap();
        shell.erase().unwrap();
        drop(shell);

        assert_eq!(schema(&history), before, "opening commands.db changed dibs.db");
        let attached: i64 = Connection::open(&history)
            .unwrap()
            .query_row("SELECT count(*) FROM pragma_database_list WHERE name <> 'main'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attached, 0);
    }

    /// Owner decision (2026-11-05): a hide replaces what a run given the clip printed with one
    /// sentence and keeps its line — command, folder, how it ended, what it was given by id — as the
    /// 30-day purge does. Read from the file's own bytes, so a copy left in a freed cell or overflow
    /// page would fail: one run's output fits its page, the other's is three pages long. Purged
    /// output is left as purged, and a second hide changes nothing.
    #[test]
    fn hidden_output_keeps_the_line_and_none_of_the_text_even_in_the_files_free_pages() {
        let dir = tempfile::tempdir().unwrap();
        let s = ShellStore::open(dir.path()).unwrap();
        let mut short = record("short", "cat", now_ms());
        short.stdout = "short-hidden-marker\n".into();
        short.stderr = "short-hidden-stderr\n".into();
        short.stdin_kind = Some("clip:ab".into());
        s.rec(&short).unwrap();
        let mut long = record("long", "base64", now_ms());
        long.stdout = "long-hidden-marker ".repeat(600);
        long.stdin_kind = Some("run:short".into());
        s.rec(&long).unwrap();
        let mut kept = record("kept", "cat", now_ms());
        kept.stdout = "kept-visible-marker\n".into();
        s.rec(&kept).unwrap();
        s.rec(&record("old", "cat", now_ms() - 31 * DAY_MS)).unwrap();
        s.purge(now_ms()).unwrap();

        assert_eq!(s.hide_output(&["short", "long", "old"]).unwrap(), 2, "purged output is not hidden again");
        for id in ["short", "long"] {
            let run = s.run(id).unwrap().unwrap();
            assert_eq!((run.stdout.as_str(), run.stderr.as_str()), (HIDDEN_OUTPUT, ""), "{id}");
            assert_eq!(run.summary.first_line, HIDDEN_OUTPUT, "{id}: the list's first line kept the output");
            assert!(is_hidden_output(&run.stdout, &run.stderr));
            assert!(!run.summary.output_purged, "{id}: hidden is not purged — the pane says which");
        }
        assert_eq!(s.run("short").unwrap().unwrap().summary.stdin_kind.as_deref(), Some("clip:ab"), "what it was given went");
        assert_eq!(s.run("long").unwrap().unwrap().summary.command, "base64");
        assert!(s.run("old").unwrap().unwrap().summary.output_purged);
        assert_eq!(s.run("kept").unwrap().unwrap().stdout, "kept-visible-marker\n", "the control");
        assert_eq!(s.hide_output(&["short", "long"]).unwrap(), 0, "hidden twice");
        assert_eq!(s.given_runs().unwrap().len(), 2, "only the runs that name what they were given");
        drop(s);

        let raw = std::fs::read(dir.path().join(FILE_NAME)).unwrap();
        let raw = String::from_utf8_lossy(&raw);
        for marker in ["short-hidden-marker", "short-hidden-stderr", "long-hidden-marker"] {
            assert!(!raw.contains(marker), "{marker} outlived the hide in the file's free pages");
        }
        assert!(raw.contains("kept-visible-marker"), "the probe reads the file");
    }

    /// The shipped history ceiling is a real fixture: pruning one overflow page may inspect the
    /// fixed 5,000-row history, but never work proportional to anything beyond that cap.
    #[test]
    fn five_thousand_shell_runs_prune_by_count_with_bounded_sqlite_work() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let store = ShellStore::open_in_memory().unwrap();
        store
            .conn()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (
                     VALUES(1) UNION ALL SELECT i + 1 FROM n WHERE i < 5100
                 )
                 INSERT INTO runs
                     (id, command, cwd, started_at, duration_ms, timed_out, killed, stdout,
                      stderr, output_bytes, output_cut, output_purged, first_line, redacted,
                      provenance, thread_id)
                 SELECT printf('run-%04d', i), 'printf x', '/', i, 1, 0, 0, '', '', 0, 0, 0,
                        '', 0, 'typed', printf('run-%04d', i)
                   FROM n;",
            )
            .unwrap();
        assert_eq!(store.run_count().unwrap(), 5_100);

        let steps = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&steps);
        store.conn().progress_handler(
            1,
            Some(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        store.purge(0).unwrap();
        store.conn().progress_handler(0, None::<fn() -> bool>);
        let steps = steps.load(Ordering::Relaxed);

        assert_eq!(store.run_count().unwrap(), MAX_RUNS as u64);
        assert!(store.run("run-0100").unwrap().is_none(), "an overflow run survived");
        assert!(store.run("run-0101").unwrap().is_some(), "the retained boundary moved");
        assert!(steps < 100_000, "pruning 100 runs at the cap took {steps} SQLite steps");
    }
}
