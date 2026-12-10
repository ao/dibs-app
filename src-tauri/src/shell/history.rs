//! Suggestions from the user's terminal history — opt-in (`shell.importHistory`), read-only, and
//! never copied into Dibs.
//!
//! Two sources, both read when the `!` scope asks and dropped after:
//!
//! - **Atuin**'s `history.db` (`$ATUIN_DATA_DIR` or `~/.local/share/atuin`), opened read-only —
//!   `mode=ro`, and `immutable` when Atuin's own `-wal`/`-shm` are not there to read alongside.
//!   Dibs never writes to it, so it can never be the reason Atuin's database is damaged.
//! - **`$HISTFILE`** (else `~/.zsh_history`, then `~/.bash_history`): zsh's extended format
//!   `: 1700000000:0;command`, continuation lines ending in `\`, and **metafied** bytes — zsh
//!   writes a byte of 0x83 or more as `0x83, byte ^ 0x20`, so a UTF-8 command read as-is would come
//!   back as mojibake. Only the last [`TAIL_BYTES`] of the file are read.
//!
//! Every suggestion is passed through the secrets filter before it goes anywhere, and a
//! suggestion whose text lost a secret is marked so the UI offers ⌘E rather than ↵: the redacted
//! text is not the command the user ran.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::secrets;

/// How much of the end of a history file is read.
pub const TAIL_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellSuggestion {
    pub command: String,
    /// `atuin` or `histfile`.
    pub source: String,
    /// Seconds since the epoch, when the source records it.
    #[ts(type = "number | null")]
    pub at: Option<i64>,
    pub cwd: Option<String>,
    pub exit: Option<i32>,
    /// A secret was taken out of the text, so ↵ would not run what the user ran.
    pub redacted: bool,
}

/// Undo zsh's metafication: `0x83, b` is `b ^ 0x20`.
pub fn unmetafy(bytes: &[u8]) -> Vec<u8> {
    const META: u8 = 0x83;
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == META && i + 1 < bytes.len() {
            out.push(bytes[i + 1] ^ 0x20);
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// The commands in a history file's text, oldest first, with their times when the format has them.
/// Handles zsh's extended format and plain bash lines, and joins `\`-continued lines.
pub fn parse_histfile(text: &str) -> Vec<(String, Option<i64>)> {
    let mut out: Vec<(String, Option<i64>)> = Vec::new();
    let mut pending: Option<(String, Option<i64>)> = None;
    for line in text.lines() {
        if let Some((command, _)) = pending.as_mut() {
            // A continuation of the previous command.
            command.push('\n');
            if let Some(stripped) = line.strip_suffix('\\') {
                command.push_str(stripped);
                continue;
            }
            command.push_str(line);
            out.push(pending.take().unwrap_or_default());
            continue;
        }
        if line.starts_with('#') && line[1..].chars().all(|c| c.is_ascii_digit()) && line.len() > 1 {
            // bash's HISTTIMEFORMAT comment line.
            continue;
        }
        let (command, at) = match line.strip_prefix(": ").and_then(|rest| rest.split_once(';')) {
            Some((meta, command)) => {
                let at = meta.split(':').next().and_then(|t| t.trim().parse::<i64>().ok());
                (command, at)
            }
            None => (line, None),
        };
        if let Some(stripped) = command.strip_suffix('\\') {
            pending = Some((stripped.to_owned(), at));
            continue;
        }
        if !command.trim().is_empty() {
            out.push((command.to_owned(), at));
        }
    }
    if let Some(last) = pending {
        out.push(last);
    }
    out
}

/// The newest distinct commands containing `query` (case-insensitive), newest first, secrets
/// already out — matched on the redacted text, so a query cannot find a command by its token.
fn newest_matching(commands: Vec<(String, Option<i64>)>, query: &str, limit: usize) -> Vec<(secrets::Redacted, Option<i64>)> {
    let query = query.to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (command, at) in commands.into_iter().rev() {
        let redacted = secrets::redact(command.trim());
        if redacted.text.is_empty() || !redacted.text.to_lowercase().contains(&query) || !seen.insert(redacted.text.clone()) {
            continue;
        }
        out.push((redacted, at));
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Where the history file is: `$HISTFILE` from the login environment, else zsh's, else bash's.
pub fn histfile_path(histfile: Option<&Path>, home: &Path) -> Option<PathBuf> {
    if let Some(p) = histfile.filter(|p| p.is_file()) {
        return Some(p.to_path_buf());
    }
    [".zsh_history", ".bash_history"].iter().map(|f| home.join(f)).find(|p| p.is_file())
}

/// The last [`TAIL_BYTES`] of a file, from the first whole line in them.
fn read_tail(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    if start > 0 {
        let first_newline = bytes.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
        bytes.drain(..first_newline);
    }
    Some(bytes)
}

pub fn from_histfile(path: &Path, query: &str, limit: usize) -> Vec<ShellSuggestion> {
    let Some(bytes) = read_tail(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&unmetafy(&bytes)).into_owned();
    newest_matching(parse_histfile(&text), query, limit)
        .into_iter()
        .map(|(redacted, at)| ShellSuggestion {
            command: redacted.text.clone(),
            source: "histfile".into(),
            at,
            cwd: None,
            exit: None,
            redacted: redacted.any(),
        })
        .collect()
}

/// Atuin's database, if there is one.
pub fn atuin_path(data_dir: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let dir = data_dir.map(Path::to_path_buf).unwrap_or_else(|| home.join(".local/share/atuin"));
    let db = dir.join("history.db");
    db.is_file().then_some(db)
}

pub fn from_atuin(path: &Path, query: &str, limit: usize) -> Vec<ShellSuggestion> {
    use rusqlite::{Connection, OpenFlags};
    // `immutable` only when there is no WAL to read: with Atuin running, `mode=ro` reads its WAL
    // as of now; without it, `immutable` opens a file whose -shm cannot be created read-only.
    let wal = path.with_extension("db-wal");
    let uri = format!(
        "file:{}?mode=ro{}",
        path.to_string_lossy().replace('?', "%3f").replace('#', "%23"),
        if wal.exists() { "" } else { "&immutable=1" }
    );
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(uri, flags) else {
        return Vec::new();
    };
    let pattern = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let sql = "SELECT command, max(timestamp), cwd, exit FROM history
               WHERE deleted_at IS NULL AND command LIKE ?1 ESCAPE '\\'
               GROUP BY command ORDER BY max(timestamp) DESC LIMIT ?2";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let rows = stmt.query_map(rusqlite::params![pattern, limit as i64], |row| {
        let ns: Option<i64> = row.get(1)?;
        Ok((row.get::<_, String>(0)?, ns.map(|n| n / 1_000_000_000), row.get::<_, Option<String>>(2)?, row.get::<_, Option<i64>>(3)?))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    let query = query.to_lowercase();
    rows.flatten()
        .filter_map(|(command, at, cwd, exit)| {
            let redacted = secrets::redact(&command);
            // Matched again on the redacted text: the SQL matched the raw command, and a query
            // must not find a command by the token in it.
            redacted.text.to_lowercase().contains(&query).then(|| ShellSuggestion {
                command: redacted.text.clone(),
                source: "atuin".into(),
                at,
                cwd,
                exit: exit.and_then(|e| i32::try_from(e).ok()),
                redacted: redacted.any(),
            })
        })
        .collect()
}

/// Both sources, Atuin first (it knows more), duplicates dropped.
pub fn suggestions(atuin: Option<&Path>, histfile: Option<&Path>, query: &str, limit: usize) -> Vec<ShellSuggestion> {
    let mut out = Vec::new();
    if let Some(p) = atuin {
        out.extend(from_atuin(p, query, limit));
    }
    if let Some(p) = histfile {
        let have: HashSet<String> = out.iter().map(|s| s.command.clone()).collect();
        out.extend(from_histfile(p, query, limit).into_iter().filter(|s| !have.contains(&s.command)));
    }
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zsh_extended_history_gives_commands_and_times() {
        let text = ": 1700000000:0;git status\n: 1700000100:3;cargo build\n";
        assert_eq!(
            parse_histfile(text),
            vec![("git status".to_owned(), Some(1_700_000_000)), ("cargo build".to_owned(), Some(1_700_000_100))]
        );
    }

    #[test]
    fn a_continued_command_is_one_command() {
        let text = ": 1700000000:0;for f in *; do\\\necho $f\\\ndone\n: 1700000001:0;ls\n";
        let parsed = parse_histfile(text);
        assert_eq!(parsed[0].0, "for f in *; do\necho $f\ndone");
        assert_eq!(parsed[1].0, "ls");
    }

    #[test]
    fn plain_bash_history_and_its_timestamp_comments() {
        let text = "#1700000000\nls -la\nmake test\n";
        assert_eq!(parse_histfile(text).iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), ["ls -la", "make test"]);
    }

    #[test]
    fn metafied_bytes_come_back_as_the_characters_typed() {
        // "café" as zsh writes it: é is C3 A9, and both are ≥ 0x83, so each is Meta + (b ^ 0x20).
        let written = [b'c', b'a', b'f', 0x83, 0xC3 ^ 0x20, 0x83, 0xA9 ^ 0x20];
        assert_eq!(String::from_utf8(unmetafy(&written)).unwrap(), "café");
        assert_eq!(unmetafy(b"plain"), b"plain");
    }

    #[test]
    fn suggestions_are_the_newest_distinct_matches_with_secrets_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".zsh_history");
        std::fs::write(
            &file,
            ": 1:0;git status\n: 2:0;git push\n: 3:0;git status\n: 4:0;export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789\n",
        )
        .unwrap();
        let got = from_histfile(&file, "git ", 10);
        assert_eq!(got.iter().map(|s| s.command.as_str()).collect::<Vec<_>>(), ["git status", "git push"]);
        let tokens = from_histfile(&file, "TOKEN", 10);
        assert_eq!(tokens.len(), 1);
        assert!(tokens[0].redacted);
        assert!(!tokens[0].command.contains("ghp_"));
        // A query cannot find a command by the secret in it.
        assert!(from_histfile(&file, "ghp_abc", 10).is_empty());
    }

    #[test]
    fn atuins_database_is_read_without_being_written() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("history.db");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE history (id TEXT PRIMARY KEY, timestamp INTEGER NOT NULL, duration INTEGER,
                   exit INTEGER, command TEXT, cwd TEXT, session TEXT, hostname TEXT, deleted_at INTEGER);
                 INSERT INTO history VALUES ('a', 1700000000000000000, 1, 0, 'kubectl get pods', '/srv', 's', 'h', NULL);
                 INSERT INTO history VALUES ('b', 1700000001000000000, 1, 1, 'kubectl logs web', '/srv', 's', 'h', NULL);
                 INSERT INTO history VALUES ('c', 1700000002000000000, 1, 0, 'kubectl delete pod x', '/srv', 's', 'h', 1);",
            )
            .unwrap();
        }
        let before = std::fs::read(&db).unwrap();
        let got = from_atuin(&db, "kubectl", 10);
        assert_eq!(got.iter().map(|s| s.command.as_str()).collect::<Vec<_>>(), ["kubectl logs web", "kubectl get pods"]);
        assert_eq!(got[0].exit, Some(1));
        assert_eq!(got[0].at, Some(1_700_000_001));
        assert_eq!(std::fs::read(&db).unwrap(), before, "Atuin's database changed");
        assert!(!dir.path().join("history.db-wal").exists());
    }

    #[test]
    fn no_history_anywhere_is_no_suggestions_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(atuin_path(None, dir.path()).is_none());
        assert!(histfile_path(None, dir.path()).is_none());
        assert!(suggestions(None, None, "x", 5).is_empty());
    }
}
