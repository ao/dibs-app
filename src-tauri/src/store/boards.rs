//! Boards: clips the user put together under a name (design `2026-10-29-boards-and-snippets-design.md` §3).
//!
//! ## What a board is
//!
//! A row in `boards` and a set of **references** in `board_clips`, keyed by the clip's `hash` —
//! never a copy of a clip. A clip is content-addressed (`clips.hash UNIQUE`), so the same bytes
//! on two boards are one clip, and a re-copy that dedupes into it is still on both (DIBS-M80).
//!
//! **By hash, not by id**, for sync: a clip copied on two Macs keeps a different `id` on each
//! (`sync/apply.rs`), and a membership can arrive before its clip does. So `board_clips` has no
//! foreign key to `clips`; every read joins on `hash` through its unique index, and a membership
//! whose clip is not here is simply not shown until it is. Two triggers (migration 10) do what a
//! foreign key's cascade would: an erased clip leaves its boards, and a re-keyed one takes its
//! memberships with it.
//!
//! ## What being on a board does
//!
//! **It keeps the clip**, as a pin does, and it is not a pin (design §3.2): every eviction
//! statement in `clips.rs` and `trash.rs` asks [`on_a_board!`] as well as `pinned = 0`. A board in
//! its undo window still keeps its clips, so ⌘Z brings it back whole (DIBS-M82).
//!
//! ## The one write path
//!
//! Every write to either table is in this file (DIBS-M78 criterion 10's lint, in spirit): the
//! limits — 64 boards, 1,000 clips a board, a 64-character name unique by its fold — are checked
//! here and nowhere else.

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::normalize::{fold as one_fold, Accents};
use super::{clips, trash, Result, Store, StoreError};
use crate::boards::order;
use crate::contracts::Clip;

/// Migration 10's boards half, verbatim — the text `store/migrations.rs` appends after the sync
/// half. `a_store_at_the_latest_version_holds_every_board_and_snippet_table` holds the two to one
/// another on a migrated store, as `sync::persist::SYNC_SCHEMA` is held for the sync half.
pub const SCHEMA: &str = r#"
CREATE TABLE boards (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    fold       TEXT NOT NULL,
    position   TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    meta_json  TEXT NOT NULL DEFAULT '{}'
);
CREATE UNIQUE INDEX idx_boards_fold    ON boards(fold) WHERE deleted_at IS NULL;
CREATE INDEX        idx_boards_order   ON boards(position, id) WHERE deleted_at IS NULL;
CREATE INDEX        idx_boards_deleted ON boards(deleted_at) WHERE deleted_at IS NOT NULL;
CREATE TABLE board_clips (
    board_id  TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
    clip_hash TEXT NOT NULL,
    position  TEXT NOT NULL,
    added_at  TEXT NOT NULL,
    PRIMARY KEY (board_id, clip_hash)
) WITHOUT ROWID;
CREATE INDEX idx_board_clips_hash  ON board_clips(clip_hash);
CREATE INDEX idx_board_clips_order ON board_clips(board_id, position, clip_hash);
CREATE TABLE board_census (
    id   INTEGER PRIMARY KEY CHECK (id = 1),
    rows INTEGER NOT NULL,
    cost INTEGER NOT NULL
);
INSERT INTO board_census (id, rows, cost) VALUES (1, 0, 0);
CREATE TRIGGER board_clips_follow_erasure AFTER DELETE ON clips BEGIN
    UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
     WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
       AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
    DELETE FROM board_clips WHERE clip_hash = old.hash;
END;
CREATE TRIGGER board_clips_follow_rekey AFTER UPDATE OF hash ON clips
WHEN old.hash <> new.hash BEGIN
    UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
     WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
       AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
    UPDATE board_census SET rows = rows + 1, cost = cost + new.cost
     WHERE id = 1 AND new.pinned = 0 AND new.deleted_at IS NULL
       AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
    INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at)
        SELECT board_id, new.hash, position, added_at FROM board_clips WHERE clip_hash = old.hash;
    DELETE FROM board_clips WHERE clip_hash = old.hash;
END;
CREATE TRIGGER board_census_clip_added AFTER INSERT ON clips
WHEN new.pinned = 0 AND new.deleted_at IS NULL
 AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash) BEGIN
    UPDATE board_census SET rows = rows + 1, cost = cost + new.cost WHERE id = 1;
END;
CREATE TRIGGER board_census_clip_changed AFTER UPDATE OF pinned, deleted_at, cost ON clips
WHEN old.hash = new.hash BEGIN
    UPDATE board_census
       SET rows = rows - (old.pinned = 0 AND old.deleted_at IS NULL) + (new.pinned = 0 AND new.deleted_at IS NULL),
           cost = cost - (old.pinned = 0 AND old.deleted_at IS NULL) * old.cost
                       + (new.pinned = 0 AND new.deleted_at IS NULL) * new.cost
     WHERE id = 1 AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
END;
CREATE TRIGGER board_census_member_added AFTER INSERT ON board_clips
WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id) BEGIN
    UPDATE board_census
       SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
     WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
END;
CREATE TRIGGER board_census_member_removed AFTER DELETE ON board_clips
WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash) BEGIN
    UPDATE board_census
       SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
     WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
END;
CREATE TRIGGER board_census_member_rehashed AFTER UPDATE OF clip_hash ON board_clips
WHEN old.clip_hash <> new.clip_hash BEGIN
    UPDATE board_census
       SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
     WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash)
       AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    UPDATE board_census
       SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
     WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id)
       AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
END;
"#;

/// The most boards Dibs keeps. The 65th is refused and nothing is evicted to make room
/// (DIBS-M78 criterion 8): a ceiling that makes room by deleting loses what the user built.
pub const MAX_BOARDS: usize = 64;
/// The most clips one board holds. With [`MAX_BOARDS`] this bounds what every capture adds up for
/// the byte budget (design §3.2): kept clips are read per capture, as pins are.
pub const MAX_CLIPS_PER_BOARD: usize = 1_000;
/// A board's name is a clip's name in length (`clips::NAME_MAX_CHARS`): truncated, not refused.
pub const NAME_MAX_CHARS: usize = clips::NAME_MAX_CHARS;

/// **Erase everything erases the boards and the snippets too; notes are kept** — the owner's
/// ruling 3 of 2026-10-29, which reversed the coordinator's first answer to design question 2
/// ("keep them, as notes are"): "everything" means everything the panel holds but the notes. This
/// constant is the whole of the decision: `true` makes [`forget_with_history`] keep the live
/// boards' names and the live snippets again. The sheet's sentence
/// (`src/surfaces/clipboard/boards/eraseCopy.ts`) mirrors it, and
/// `the_erase_copy_says_what_the_erase_does` holds the two together.
pub const ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS: bool = false;

/// **"Clear history when Dibs quits" erases the history, and keeps the boards' names and the
/// snippets** — owner ruling 3 is Erase everything's alone (the coordinator, 2026-10-30). The quit
/// empties every board, as it always has: its clips are the history. But a board's name and a
/// snippet are the user's own writing, as a note is, and a setting that only promised to forget
/// the clipboard must not take them on every quit. `false` makes the quit's erase
/// ([`forget_with_history_on_quit`], `trash::forget_on_quit`) take them as Erase everything does.
pub const CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS: bool = true;

/// The tooltip of "Clear history when Dibs quits" (`trash::forget_on_quit`): what it takes and
/// what it keeps, from [`CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS`], so flipping that constant
/// changes this sentence too. It begins with sync's ruling 8, that the quit's erase is this Mac's
/// alone (`tests/sync_scope.rs`'s `clear_history_on_quit_says_it_erases_this_mac_only`) — and
/// what this Mac already sent stays in the sync folder, which only "Erase synced data" empties.
pub const CLEAR_ON_QUIT_TOOLTIP: &str = if CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS {
    "Erases this Mac's history only: with sync on, your other Macs keep theirs, and a clip changed \
     on one of them comes back here. Anything this Mac has already sent stays in the sync folder \
     until you choose Erase synced data. Pinned clips and every clip on a board are removed too. \
     Board names and snippets are kept, as notes and Ask conversations are."
} else {
    "Erases this Mac's history only: with sync on, your other Macs keep theirs, and a clip changed \
     on one of them comes back here. Anything this Mac has already sent stays in the sync folder \
     until you choose Erase synced data. Pinned clips, every clip on a board, the boards themselves \
     and your snippets are removed too. Notes and Ask conversations are kept."
};

/// "This row's clip is on a board" — `table` is the alias the clip row has in the statement.
///
/// The second half of every eviction predicate (design §3.2), as a macro so each statement stays a
/// `const` string and the predicate is written once. Membership of a board in its undo window
/// counts: ⌘Z must bring a board back with its clips (DIBS-M82).
macro_rules! on_a_board {
    ($table:literal) => {
        concat!("EXISTS (SELECT 1 FROM board_clips b WHERE b.clip_hash = ", $table, ".hash)")
    };
}
pub(crate) use on_a_board;

/// A board as the list draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct BoardSummary {
    pub id: String,
    pub name: String,
    /// The clips on it that are in the history now — not ones in the delete window, and not a
    /// membership whose clip has not arrived from another Mac yet.
    pub clip_count: u32,
    /// Its first clip's `preview_text`, on one line. A hidden clip's is its name (`set_secret`),
    /// so a board led by one never draws its contents.
    pub first_preview: Option<String>,
    pub updated_at: String,
}

/// A board named in a clip's preview pane and in "Remove from board…".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct BoardRef {
    pub id: String,
    pub name: String,
}

/// What "Add to board…" did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct BoardAddOutcome {
    pub board: BoardSummary,
    pub added: u32,
    /// Already on it: left where they were, with their first `added_at` (DIBS-M78 criterion 5).
    pub already: u32,
    /// Not added because the board is full.
    pub refused: u32,
    /// Gone from the history before they could be added.
    pub missing: u32,
}

/// A clip taken off a board, as ⌘Z puts it back: where it was, exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct RemovedMember {
    pub board_id: String,
    pub clip_hash: String,
    pub position: String,
    pub added_at: String,
}

/// A board just deleted, for its toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DeletedBoard {
    pub id: String,
    pub name: String,
    pub clip_count: u32,
}

/// Up or down one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum Direction {
    Up,
    Down,
}

/// Why a board write was refused. Each message is the sentence the panel shows.
#[derive(Debug, thiserror::Error)]
pub enum BoardError {
    #[error("A board needs a name")]
    EmptyName,
    #[error("There is already a board called {0}")]
    Taken(String),
    #[error("Dibs keeps at most {MAX_BOARDS} boards — delete one to make another")]
    TooMany,
    #[error("{0} holds at most {MAX_CLIPS_PER_BOARD} clips")]
    Full(String),
    #[error("That board is gone")]
    NoBoard,
    #[error("That clip is gone")]
    NoClip,
    #[error("Nothing to put back")]
    NothingToUndo,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for BoardError {
    fn from(e: rusqlite::Error) -> Self {
        BoardError::Store(StoreError::from(e))
    }
}

pub type BoardResult<T> = std::result::Result<T, BoardError>;

/// SQLite's clock, as `notes` uses it: one clock for every row.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// The name as kept: trimmed, cut to at most [`NAME_MAX_CHARS`] characters — between graphemes, so
/// a family emoji or a flag at the cut goes whole rather than in halves. `None` for a blank one.
pub fn clean_name(name: &str) -> Option<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut kept = String::new();
    let mut chars = 0;
    for grapheme in trimmed.graphemes(true) {
        let n = grapheme.chars().count();
        if chars + n > NAME_MAX_CHARS {
            break;
        }
        kept.push_str(grapheme);
        chars += n;
    }
    Some(kept.trim_end().to_owned())
}

/// A name's identity: the app's one fold with accents kept, inner whitespace made single. `Acme`,
/// `acme` and `ACME  ` are one board; `Café` and `Cafe` are two.
pub fn fold_name(name: &str) -> String {
    let single: Vec<&str> = name.split_whitespace().collect();
    one_fold(&single.join(" "), Accents::Keep)
}

fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// The live board holding `fold`, other than `except`.
fn holder(tx: &Transaction<'_>, fold: &str, except: Option<&str>) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT name FROM boards WHERE fold = ?1 AND deleted_at IS NULL AND id IS NOT ?2",
            params![fold, except],
            |r| r.get(0),
        )
        .optional()?)
}

fn live_board_count(tx: &Transaction<'_>) -> Result<usize> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM boards WHERE deleted_at IS NULL", [], |r| r.get(0))?;
    Ok(n.max(0) as usize)
}

/// The board list's keys, in order — live boards only.
fn board_keys(tx: &Transaction<'_>) -> Result<Vec<(String, String)>> {
    let mut stmt = tx.prepare("SELECT id, position FROM boards WHERE deleted_at IS NULL ORDER BY position, id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Fresh, evenly spread keys for the live board list, in its current order: what a move does when
/// no key fits between its new neighbours (`order::place`).
fn respread_boards(tx: &Transaction<'_>) -> Result<Vec<(String, String)>> {
    let ids: Vec<String> = board_keys(tx)?.into_iter().map(|(id, _)| id).collect();
    let keys = order::spread(ids.len());
    let mut stmt = tx.prepare("UPDATE boards SET position = ?2 WHERE id = ?1")?;
    for (id, key) in ids.iter().zip(&keys) {
        stmt.execute(params![id, key])?;
    }
    Ok(ids.into_iter().zip(keys).collect())
}

fn summary(tx: &rusqlite::Connection, id: &str) -> Result<Option<BoardSummary>> {
    Ok(tx
        .query_row(&format!("{SUMMARY_SQL} WHERE bo.id = ?1 AND bo.deleted_at IS NULL"), [id], summary_row)
        .optional()?)
}

/// A board, its live clip count, and its first live clip's preview.
const SUMMARY_SQL: &str = "SELECT bo.id, bo.name, bo.updated_at,
        (SELECT COUNT(*) FROM board_clips m JOIN clips c ON c.hash = m.clip_hash
          WHERE m.board_id = bo.id AND c.deleted_at IS NULL),
        (SELECT c.preview_text FROM board_clips m JOIN clips c ON c.hash = m.clip_hash
          WHERE m.board_id = bo.id AND c.deleted_at IS NULL
          ORDER BY m.position, m.clip_hash LIMIT 1)
   FROM boards bo";

fn summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BoardSummary> {
    let preview: Option<String> = r.get(4)?;
    Ok(BoardSummary {
        id: r.get(0)?,
        name: r.get(1)?,
        updated_at: r.get(2)?,
        clip_count: r.get::<_, i64>(3)?.clamp(0, i64::from(u32::MAX)) as u32,
        first_preview: preview.map(|p| one_line(&p)).filter(|p| !p.is_empty()),
    })
}

/// A preview on one line, at most 120 characters.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect()
}

/// Make a board. It goes at the end of the list.
pub fn create(store: &Store, name: &str) -> BoardResult<BoardSummary> {
    let name = clean_name(name).ok_or(BoardError::EmptyName)?;
    let fold = fold_name(&name);
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    if let Some(existing) = holder(&tx, &fold, None)? {
        return Err(BoardError::Taken(existing));
    }
    if live_board_count(&tx)? >= MAX_BOARDS {
        return Err(BoardError::TooMany);
    }
    let mut keys = board_keys(&tx)?;
    let position = match order::place(keys.last().map(|(_, k)| k.as_str()), None) {
        Some(key) => key,
        None => {
            keys = respread_boards(&tx)?;
            order::place(keys.last().map(|(_, k)| k.as_str()), None).unwrap_or_else(|| order::spread(keys.len() + 1).pop().unwrap_or_default())
        }
    };
    let id = new_id();
    tx.execute(
        &format!(
            "INSERT INTO boards (id, name, fold, position, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})"
        ),
        params![id, name, fold, position],
    )?;
    let made = summary(&tx, &id)?.ok_or(BoardError::NoBoard)?;
    tx.commit()?;
    Ok(made)
}

/// Rename a board. A name another live board holds is refused, naming it.
pub fn rename(store: &Store, id: &str, name: &str) -> BoardResult<BoardSummary> {
    let name = clean_name(name).ok_or(BoardError::EmptyName)?;
    let fold = fold_name(&name);
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    if let Some(existing) = holder(&tx, &fold, Some(id))? {
        return Err(BoardError::Taken(existing));
    }
    let changed = tx.execute(
        &format!("UPDATE boards SET name = ?2, fold = ?3, updated_at = {NOW} WHERE id = ?1 AND deleted_at IS NULL"),
        params![id, name, fold],
    )?;
    if changed == 0 {
        return Err(BoardError::NoBoard);
    }
    let renamed = summary(&tx, id)?.ok_or(BoardError::NoBoard)?;
    tx.commit()?;
    Ok(renamed)
}

/// Every live board, in the user's order.
pub fn list(store: &Store) -> Result<Vec<BoardSummary>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(&format!("{SUMMARY_SQL} WHERE bo.deleted_at IS NULL ORDER BY bo.position, bo.id"))?;
    let rows = stmt.query_map([], summary_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The key for the item at `index` of `keys` once it has moved one place `direction`, or `None`
/// at the end of the list. `Some(None)` is a move that needs the list spread first.
fn moved_key(keys: &[String], index: usize, direction: Direction) -> Option<Option<String>> {
    let (below, above) = match direction {
        Direction::Up if index == 0 => return None,
        Direction::Up => (index.checked_sub(2).map(|i| keys[i].as_str()), Some(keys[index - 1].as_str())),
        Direction::Down if index + 1 >= keys.len() => return None,
        Direction::Down => (Some(keys[index + 1].as_str()), keys.get(index + 2).map(String::as_str)),
    };
    Some(order::place(below, above))
}

/// What a board move did, so its caller tells sync of what changed and no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardMove {
    /// Nothing: it was already at that end of the list.
    AtTheEnd,
    /// The board has a new key; no other board changed.
    Moved,
    /// No key fitted between its new neighbours, so **every** board was given a fresh one first.
    Respread,
}

/// Move a board one place up or down. `false` at the end of the list.
pub fn move_board(store: &Store, id: &str, direction: Direction) -> BoardResult<bool> {
    Ok(move_board_reporting(store, id, direction)? != BoardMove::AtTheEnd)
}

/// [`move_board`], saying whether it moved the one board or gave the whole list fresh keys.
pub fn move_board_reporting(store: &Store, id: &str, direction: Direction) -> BoardResult<BoardMove> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let mut list = board_keys(&tx)?;
    let index = list.iter().position(|(b, _)| b == id).ok_or(BoardError::NoBoard)?;
    let keys: Vec<String> = list.iter().map(|(_, k)| k.clone()).collect();
    let (key, moved) = match moved_key(&keys, index, direction) {
        None => return Ok(BoardMove::AtTheEnd),
        Some(Some(key)) => (key, BoardMove::Moved),
        Some(None) => {
            list = respread_boards(&tx)?;
            let keys: Vec<String> = list.iter().map(|(_, k)| k.clone()).collect();
            (moved_key(&keys, index, direction).flatten().ok_or(BoardError::NoBoard)?, BoardMove::Respread)
        }
    };
    tx.execute(&format!("UPDATE boards SET position = ?2, updated_at = {NOW} WHERE id = ?1"), params![id, key])?;
    tx.commit()?;
    Ok(moved)
}

/// Delete a board, and **no clip** (DIBS-M82). It waits in the undo window for
/// `clipboard.keepDeletedForDays`, keeping its clips safe from eviction, and ⌘Z brings it back
/// whole ([`undo_delete`]).
pub fn delete(store: &Store, id: &str, now: SystemTime) -> BoardResult<DeletedBoard> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let board = summary(&tx, id)?.ok_or(BoardError::NoBoard)?;
    tx.execute(
        &format!("UPDATE boards SET deleted_at = ?2, updated_at = {NOW} WHERE id = ?1 AND deleted_at IS NULL"),
        params![id, trash::stamp(now)],
    )?;
    tx.commit()?;
    Ok(DeletedBoard { id: board.id, name: board.name, clip_count: board.clip_count })
}

/// `name`, or `name (2)`, `name (3)` … — the first a live board does not hold. For a board coming
/// back into a list that has since gained its name (⌘Z, or sync's collision rule, design §5.2).
fn free_name(tx: &Transaction<'_>, name: &str, except: Option<&str>) -> Result<String> {
    if holder(tx, &fold_name(name), except)?.is_none() {
        return Ok(name.to_owned());
    }
    for n in 2.. {
        let suffix = format!(" ({n})");
        let room = NAME_MAX_CHARS.saturating_sub(suffix.chars().count());
        let base: String = name.chars().take(room).collect();
        let candidate = format!("{}{suffix}", base.trim_end());
        if holder(tx, &fold_name(&candidate), except)?.is_none() {
            return Ok(candidate);
        }
    }
    unreachable!("an unbounded range ends only by returning")
}

/// ⌘Z in the boards list: the newest deleted board, back where it was with every clip it had.
pub fn undo_delete(store: &Store) -> BoardResult<BoardSummary> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let (id, name): (String, String) = tx
        .query_row(
            "SELECT id, name FROM boards WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC, id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(BoardError::NothingToUndo)?;
    if live_board_count(&tx)? >= MAX_BOARDS {
        return Err(BoardError::TooMany);
    }
    let name = free_name(&tx, &name, Some(&id))?;
    tx.execute(
        &format!("UPDATE boards SET deleted_at = NULL, name = ?2, fold = ?3, updated_at = {NOW} WHERE id = ?1"),
        params![id, name, fold_name(&name)],
    )?;
    let back = summary(&tx, &id)?.ok_or(BoardError::NoBoard)?;
    tx.commit()?;
    Ok(back)
}

/// The boards the user deleted that are still in the undo window, by id: a delete sync may not
/// have heard of — made while it was off — and the reconcile tells (`sync::service`). One an erase
/// took has no row at all.
pub fn held_ids(store: &Store) -> Result<HashSet<String>> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT id FROM boards WHERE deleted_at IS NOT NULL")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

/// Erase the boards whose undo window ended before `cutoff` (a `trash::stamp`). Their memberships
/// go by the cascade, and their clips become evictable like any other. The delete window's purge
/// calls this (`trash::purge_trash_at`).
pub fn purge_deleted(store: &Store, cutoff: &str) -> Result<usize> {
    Ok(store
        .conn()
        .execute("DELETE FROM boards WHERE deleted_at IS NOT NULL AND deleted_at < ?1", [cutoff])?)
}

fn board_name(tx: &rusqlite::Connection, id: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row("SELECT name FROM boards WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
        .optional()?)
}

/// A board's clips that are in the history now, in its order, flavours read — as `search` hands
/// a page of the history to the panel.
///
/// **Three statements, whatever the board holds**: the board, its clips, and every one of their
/// flavours in one read, in the order each clip's copy brought them (`clips::load_flavors`'s
/// order). One flavour read per clip was 1,001 statements for a full board, on the panel's every
/// open of it (bug hunt 040 #20).
pub fn clips(store: &Store, board_id: &str) -> BoardResult<Vec<Clip>> {
    let conn = store.conn();
    if board_name(&conn, board_id)?.is_none() {
        return Err(BoardError::NoBoard);
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM board_clips m JOIN clips c ON c.hash = m.clip_hash
          WHERE m.board_id = ?1 AND c.deleted_at IS NULL
          ORDER BY m.position, m.clip_hash LIMIT ?2",
        clips::CLIP_COLUMNS
    ))?;
    let rows = stmt.query_map(params![board_id, MAX_CLIPS_PER_BOARD as i64], clips::row_to_clip)?;
    let mut out = rows.collect::<rusqlite::Result<Vec<Clip>>>()?;
    if out.is_empty() {
        return Ok(out);
    }
    let mut flavours: HashMap<String, Vec<crate::contracts::ClipFlavor>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT f.clip_id, f.uti, f.byte_size, f.inline_blob IS NOT NULL
           FROM board_clips m JOIN clips c ON c.hash = m.clip_hash JOIN clip_flavors f ON f.clip_id = c.id
          WHERE m.board_id = ?1 AND c.deleted_at IS NULL
          ORDER BY f.rowid",
    )?;
    let rows = stmt.query_map([board_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            crate::contracts::ClipFlavor {
                uti: r.get(1)?,
                byte_size: r.get::<_, i64>(2)?.max(0) as u64,
                inline: r.get::<_, i64>(3)? != 0,
            },
        ))
    })?;
    for row in rows {
        // A row that cannot be read leaves its clip's flavours short, as `load_flavors`'s
        // `unwrap_or_default` did: the clip is still drawn, by its preview.
        let Ok((id, flavour)) = row else { continue };
        flavours.entry(id).or_default().push(flavour);
    }
    for clip in &mut out {
        clip.flavors = flavours.remove(&clip.id).unwrap_or_default();
    }
    Ok(out)
}

/// Every membership of a board, in order, `(hash, position)` — dangling ones included.
fn member_keys(tx: &rusqlite::Connection, board_id: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = tx.prepare("SELECT clip_hash, position FROM board_clips WHERE board_id = ?1 ORDER BY position, clip_hash")?;
    let rows = stmt.query_map([board_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn respread_members(tx: &Transaction<'_>, board_id: &str) -> Result<Vec<(String, String)>> {
    let hashes: Vec<String> = member_keys(tx, board_id)?.into_iter().map(|(h, _)| h).collect();
    let keys = order::spread(hashes.len());
    let mut stmt = tx.prepare("UPDATE board_clips SET position = ?3 WHERE board_id = ?1 AND clip_hash = ?2")?;
    for (hash, key) in hashes.iter().zip(&keys) {
        stmt.execute(params![board_id, hash, key])?;
    }
    Ok(hashes.into_iter().zip(keys).collect())
}

fn live_hash(tx: &rusqlite::Connection, clip_id: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row("SELECT hash FROM clips WHERE id = ?1 AND deleted_at IS NULL", [clip_id], |r| r.get(0))
        .optional()?)
}

/// Put clips on a board, at the top, in the order given — one transaction, so all of them or none
/// of them. A clip already on it stays where it is with its first `added_at`; past
/// [`MAX_CLIPS_PER_BOARD`] the rest are refused and counted, never made room for.
pub fn add(store: &Store, board_id: &str, clip_ids: &[String]) -> BoardResult<BoardAddOutcome> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let name = board_name(&tx, board_id)?.ok_or(BoardError::NoBoard)?;
    let mut members = member_keys(&tx, board_id)?;
    let present: HashSet<String> = members.iter().map(|(h, _)| h.clone()).collect();
    let (mut already, mut missing, mut refused) = (0u32, 0u32, 0u32);
    let mut fresh: Vec<String> = Vec::new();
    for id in clip_ids {
        match live_hash(&tx, id)? {
            None => missing += 1,
            Some(hash) if present.contains(&hash) || fresh.contains(&hash) => already += 1,
            Some(hash) => {
                if members.len() + fresh.len() >= MAX_CLIPS_PER_BOARD {
                    refused += 1;
                } else {
                    fresh.push(hash);
                }
            }
        }
    }
    if refused > 0 && fresh.is_empty() && already == 0 {
        return Err(BoardError::Full(name));
    }
    // Last given first, each placed above the one before: the first given ends on top.
    for hash in fresh.iter().rev() {
        let top = members.first().map(|(_, k)| k.clone());
        let key = match order::place(None, top.as_deref()) {
            Some(key) => key,
            None => {
                members = respread_members(&tx, board_id)?;
                order::place(None, members.first().map(|(_, k)| k.as_str())).ok_or(BoardError::NoBoard)?
            }
        };
        tx.execute(
            &format!("INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, ?3, {NOW})"),
            params![board_id, hash, key],
        )?;
        members.insert(0, (hash.clone(), key));
    }
    if !fresh.is_empty() {
        tx.execute(&format!("UPDATE boards SET updated_at = {NOW} WHERE id = ?1"), [board_id])?;
    }
    let board = summary(&tx, board_id)?.ok_or(BoardError::NoBoard)?;
    tx.commit()?;
    Ok(BoardAddOutcome { board, added: fresh.len() as u32, already, refused, missing })
}

/// Take a clip off a board — the clip stays in the history. `None` when it was not on it.
pub fn remove(store: &Store, board_id: &str, clip_id: &str) -> BoardResult<Option<RemovedMember>> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let Some(hash) = tx.query_row("SELECT hash FROM clips WHERE id = ?1", [clip_id], |r| r.get::<_, String>(0)).optional()? else {
        return Err(BoardError::NoClip);
    };
    let removed = tx
        .query_row(
            "DELETE FROM board_clips WHERE board_id = ?1 AND clip_hash = ?2 RETURNING position, added_at",
            params![board_id, hash],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if removed.is_some() {
        tx.execute(&format!("UPDATE boards SET updated_at = {NOW} WHERE id = ?1"), [board_id])?;
    }
    tx.commit()?;
    Ok(removed.map(|(position, added_at)| RemovedMember { board_id: board_id.to_owned(), clip_hash: hash, position, added_at }))
}

/// ⌘Z inside a board: the clip just taken off, back where it was. Refused when the board is gone
/// or full, or when the clip has been erased since — off the board it was evictable, and a
/// membership put back for it would wait for the next copy of the same text and put *that* on the
/// board, kept from eviction, which nobody asked for (design §5.2: a re-copy after an erasure is
/// not on the board, as a re-copy is not pinned). A position that is no longer a valid key goes to
/// the top.
pub fn restore_member(store: &Store, member: &RemovedMember) -> BoardResult<BoardSummary> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let name = board_name(&tx, &member.board_id)?.ok_or(BoardError::NoBoard)?;
    let here: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM clips WHERE hash = ?1)", [&member.clip_hash], |r| r.get(0))?;
    if !here {
        return Err(BoardError::NoClip);
    }
    let members = member_keys(&tx, &member.board_id)?;
    if !members.iter().any(|(h, _)| *h == member.clip_hash) {
        if members.len() >= MAX_CLIPS_PER_BOARD {
            return Err(BoardError::Full(name));
        }
        let taken = members.iter().any(|(_, k)| *k == member.position);
        let position = if order::is_valid(&member.position) && !taken {
            member.position.clone()
        } else {
            order::place(None, members.first().map(|(_, k)| k.as_str())).unwrap_or_else(|| member.position.clone())
        };
        tx.execute(
            "INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, ?3, ?4)",
            params![member.board_id, member.clip_hash, position, member.added_at],
        )?;
        tx.execute(&format!("UPDATE boards SET updated_at = {NOW} WHERE id = ?1"), [&member.board_id])?;
    }
    let board = summary(&tx, &member.board_id)?.ok_or(BoardError::NoBoard)?;
    tx.commit()?;
    Ok(board)
}

/// Move a clip one place up or down among the board's clips the user can see. `false` at an end.
pub fn move_clip(store: &Store, board_id: &str, clip_id: &str, direction: Direction) -> BoardResult<bool> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    board_name(&tx, board_id)?.ok_or(BoardError::NoBoard)?;
    let hash = live_hash(&tx, clip_id)?.ok_or(BoardError::NoClip)?;
    let visible = |tx: &rusqlite::Connection| -> Result<Vec<(String, String)>> {
        let mut stmt = tx.prepare(
            "SELECT m.clip_hash, m.position FROM board_clips m JOIN clips c ON c.hash = m.clip_hash
              WHERE m.board_id = ?1 AND c.deleted_at IS NULL ORDER BY m.position, m.clip_hash",
        )?;
        let rows = stmt.query_map([board_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    };
    let list = visible(&tx)?;
    let index = list.iter().position(|(h, _)| *h == hash).ok_or(BoardError::NoClip)?;
    let keys: Vec<String> = list.iter().map(|(_, k)| k.clone()).collect();
    let key = match moved_key(&keys, index, direction) {
        None => return Ok(false),
        Some(Some(key)) => key,
        Some(None) => {
            respread_members(&tx, board_id)?;
            let keys: Vec<String> = visible(&tx)?.into_iter().map(|(_, k)| k).collect();
            moved_key(&keys, index, direction).flatten().ok_or(BoardError::NoClip)?
        }
    };
    tx.execute("UPDATE board_clips SET position = ?3 WHERE board_id = ?1 AND clip_hash = ?2", params![board_id, hash, key])?;
    tx.execute(&format!("UPDATE boards SET updated_at = {NOW} WHERE id = ?1"), [board_id])?;
    tx.commit()?;
    Ok(true)
}

/// The live boards a clip is on, in board order — the preview pane's line and "Remove from board…".
pub fn boards_for_clip(store: &Store, clip_id: &str) -> Result<Vec<BoardRef>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT bo.id, bo.name FROM clips c
           JOIN board_clips m ON m.clip_hash = c.hash
           JOIN boards bo ON bo.id = m.board_id AND bo.deleted_at IS NULL
          WHERE c.id = ?1 ORDER BY bo.position, bo.id",
    )?;
    let rows = stmt.query_map([clip_id], |r| Ok(BoardRef { id: r.get(0)?, name: r.get(1)? }))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The id of every clip on a live board: what "Remove from board…" is offered for, without I/O on
/// the palette's path (`boards::index`).
///
/// **Ids, not hashes**, though a membership is keyed by hash: a clip keeps its id through a re-key
/// (a screenshot's caption re-hashes it, and its memberships follow it), and an erased clip's id
/// is never given to another (uuidv7) — so Erase everything, the delete window's purge and a
/// re-key, which move memberships without a board command, cannot leave the set naming a clip
/// that is not on a board, or missing one that is. The same text copied again after an erase has
/// the old hash and a new id.
pub fn boarded_clip_ids(store: &Store) -> Result<HashSet<String>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT DISTINCT c.id FROM board_clips m
           JOIN boards bo ON bo.id = m.board_id AND bo.deleted_at IS NULL
           JOIN clips c ON c.hash = m.clip_hash",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

/// Erase everything's half here (`trash::forget_everything`), in one transaction:
///
/// - every membership — the trigger has already taken those of erased clips, and this takes the
///   ones whose clip never arrived;
/// - **every board and snippet waiting in its undo window**, whatever the constant says: the sheet
///   promises that what is kept for ⌘Z is erased, and a deleted snippet's body is exactly that;
/// - and, only if [`ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS`] is `false`, the live boards and
///   snippets too.
pub(crate) fn forget_with_history(store: &Store) -> Result<()> {
    forget(store, true, ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS)
}

/// "Clear history when Dibs quits"'s half (`trash::forget_on_quit`): [`forget_with_history`]'s,
/// but the live boards and snippets are [`CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS`]'s to keep.
pub(crate) fn forget_with_history_on_quit(store: &Store) -> Result<()> {
    forget(store, true, CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS)
}

/// The quit's erase again, finishing one that was cut short (`trash::finish_pending_forget`), which
/// erases only the clips that were in the history at the quit: their memberships went with them
/// (the trigger), and a clip copied since keeps its place on a board as it keeps its row.
/// Everything else is [`forget_with_history_on_quit`]'s.
pub(crate) fn forget_with_history_up_to_the_quit(store: &Store) -> Result<()> {
    forget(store, false, CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS)
}

fn forget(store: &Store, every_membership: bool, keep_live: bool) -> Result<()> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    if every_membership {
        tx.execute("DELETE FROM board_clips", [])?;
    } else {
        // A membership whose clip is not here — synced in before a clip that never arrived — goes
        // as it does with Erase everything: it names a history the erase took.
        tx.execute("DELETE FROM board_clips WHERE NOT EXISTS (SELECT 1 FROM clips c WHERE c.hash = board_clips.clip_hash)", [])?;
    }
    tx.execute("DELETE FROM boards WHERE deleted_at IS NOT NULL", [])?;
    tx.execute("DELETE FROM snippets WHERE deleted_at IS NOT NULL", [])?;
    if !keep_live {
        tx.execute("DELETE FROM boards", [])?;
        tx.execute("DELETE FROM snippets", [])?;
    }
    tx.commit()?;
    Ok(())
}

// ─── Sync's executors (phase 2) ──────────────────────────────────────────────
//
// Written and tested now, against the store alone, so that phase 2 only wires them (design §5.3).
// The planner (`sync/apply.rs`, S3's) decides *what*; these only write it.

/// A board as another Mac left it: its name (already suffixed by the planner if two live boards
/// fold to one, design §5.2), its key, and its members `(hash, key)` — with the members stamped at
/// or below a clip's tombstone already left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedBoard {
    pub id: String,
    pub name: String,
    pub position: String,
    pub members: Vec<(String, String)>,
}

/// Write a board as sync resolved it: the row, live, and its members replaced by `members` —
/// **except** this Mac's memberships of hidden clips, which never left this Mac (design §3.3) and
/// so are in no other Mac's view of the board, and any hash in `local_only` (a clip the Nest never
/// had — an excluded app's). Members may name clips not here yet; they show when the clip arrives.
pub fn apply_synced(store: &Store, board: &SyncedBoard, local_only: &HashSet<String>) -> Result<()> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let name = clean_name(&board.name).unwrap_or_else(|| "Board".to_owned());
    let name = free_name(&tx, &name, Some(&board.id))?;
    let position = if order::is_valid(&board.position) { board.position.clone() } else { order::spread(1).remove(0) };
    tx.execute(
        &format!(
            "INSERT INTO boards (id, name, fold, position, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, fold = excluded.fold, position = excluded.position,
                                            deleted_at = NULL, updated_at = {NOW}"
        ),
        params![board.id, name, fold_name(&name), position],
    )?;
    let kept_here: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT clip_hash FROM board_clips WHERE board_id = ?1")?;
        let rows = stmt.query_map([&board.id], |r| r.get::<_, String>(0))?;
        let mut keep = HashSet::new();
        for hash in rows {
            let hash = hash?;
            let hidden: bool = tx
                .query_row("SELECT meta_json FROM clips WHERE hash = ?1", [&hash], |r| r.get::<_, String>(0))
                .optional()?
                .is_some_and(|meta| !clips::may_index_contents(&meta));
            if hidden || local_only.contains(&hash) {
                keep.insert(hash);
            }
        }
        keep
    };
    let wanted: HashMap<&str, &str> = board.members.iter().map(|(h, k)| (h.as_str(), k.as_str())).collect();
    let existing: Vec<String> = member_keys(&tx, &board.id)?.into_iter().map(|(h, _)| h).collect();
    for hash in &existing {
        if !wanted.contains_key(hash.as_str()) && !kept_here.contains(hash) {
            tx.execute("DELETE FROM board_clips WHERE board_id = ?1 AND clip_hash = ?2", params![board.id, hash])?;
        }
    }
    for (hash, key) in board.members.iter().take(MAX_CLIPS_PER_BOARD) {
        let key = if order::is_valid(key) { key.clone() } else { continue };
        tx.execute(
            &format!(
                "INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, ?3, {NOW})
                 ON CONFLICT(board_id, clip_hash) DO UPDATE SET position = excluded.position"
            ),
            params![board.id, hash, key],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// A live board as sync publishes it: its name, its key and every membership `(hash, key)`, clips
/// not arrived yet included — `None` for a board that is not live. What a board's hook reports.
pub fn synced_view(store: &Store, id: &str) -> Result<Option<SyncedBoard>> {
    let conn = store.conn();
    let row: Option<(String, String)> = conn
        .query_row("SELECT name, position FROM boards WHERE id = ?1 AND deleted_at IS NULL", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((name, position)) = row else { return Ok(None) };
    let members = member_keys(&conn, id)?;
    Ok(Some(SyncedBoard { id: id.to_owned(), name, position, members }))
}

/// A board another Mac deleted: into this Mac's undo window, so ⌘Z here can still bring it back.
pub fn apply_synced_removal(store: &Store, id: &str, now: SystemTime) -> Result<()> {
    store.conn().execute(
        &format!("UPDATE boards SET deleted_at = ?2, updated_at = {NOW} WHERE id = ?1 AND deleted_at IS NULL"),
        params![id, trash::stamp(now)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};

    pub(crate) fn text_clip(store: &Store, hash: &str, text: &str, at: &str) -> Clip {
        clips::insert(
            store,
            &NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: hash.to_owned(),
                preview_text: text.to_owned(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: at.to_owned(),
            },
        )
        .unwrap()
    }

    fn names(store: &Store) -> Vec<String> {
        list(store).unwrap().into_iter().map(|b| b.name).collect()
    }

    fn board_texts(store: &Store, id: &str) -> Vec<String> {
        clips(store, id).unwrap().into_iter().map(|c| c.preview_text).collect()
    }

    /// Migration 10's boards and snippets half is these two constants, verbatim: every table,
    /// index and trigger they make is in a migrated store, with the same text.
    #[test]
    fn a_store_at_the_latest_version_holds_every_board_and_snippet_table() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        let objects = |conn: &rusqlite::Connection| -> Vec<(String, String, String)> {
            let mut stmt = conn
                .prepare(
                    "SELECT type, name, sql FROM sqlite_master
                      WHERE sql IS NOT NULL AND (name LIKE 'board%' OR name LIKE 'idx_board%'
                                                 OR name LIKE 'snippet%' OR name LIKE 'idx_snippet%')
                      ORDER BY name",
                )
                .unwrap();
            // Whitespace made single: `migrations.rs` indents its SQL one level deeper than these
            // constants, and `sqlite_master` keeps a statement's text as written.
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .map(|(t, n, sql): (String, String, String)| (t, n, sql.split_whitespace().collect::<Vec<_>>().join(" ")))
                .collect()
        };
        let fresh = rusqlite::Connection::open_in_memory().unwrap();
        // The triggers name `clips`, so it has to exist for them to be made.
        fresh
            .execute_batch(
                "CREATE TABLE clips (id TEXT PRIMARY KEY, hash TEXT NOT NULL UNIQUE, meta_json TEXT,
                                     pinned INTEGER, deleted_at TEXT, cost INTEGER);",
            )
            .unwrap();
        fresh.execute_batch(SCHEMA).unwrap();
        fresh.execute_batch(super::super::snippets::SCHEMA).unwrap();
        let want = objects(&fresh);
        assert_eq!(want.iter().filter(|(t, ..)| t == "table").count(), 4, "boards, board_clips, board_census, snippets");
        assert_eq!(want.iter().filter(|(t, ..)| t == "trigger").count(), 7, "the erasure and re-key, and the census's five");
        assert_eq!(objects(&conn), want, "migration 10 and store::boards::SCHEMA / store::snippets::SCHEMA disagree");
    }

    #[test]
    fn a_board_is_made_named_once_and_listed_in_order() {
        let s = Store::open_in_memory().unwrap();
        create(&s, "Acme").unwrap();
        create(&s, "  Recipes  ").unwrap();
        assert_eq!(names(&s), ["Acme", "Recipes"], "a new board goes at the end, trimmed");
        assert!(matches!(create(&s, "acme "), Err(BoardError::Taken(n)) if n == "Acme"), "the fold is the identity");
        assert!(matches!(create(&s, "ＡＣＭＥ"), Err(BoardError::Taken(_))), "full-width is the same name");
        assert!(create(&s, "Acmé").is_ok(), "an accent makes another name");
        assert!(matches!(create(&s, "   "), Err(BoardError::EmptyName)));
        let long = create(&s, &"x".repeat(80)).unwrap();
        assert_eq!(long.name.chars().count(), NAME_MAX_CHARS, "truncated, not refused");
    }

    #[test]
    fn a_unicode_board_keeps_its_name_clip_order_and_undoable_lifecycle() {
        let s = Store::open_in_memory().unwrap();
        let board = create(&s, "  مشاريع 👩‍👩‍👧‍👦  ").unwrap();
        let clips_in_order = [
            text_clip(&s, "unicode-1", "café cafe\u{301}", "2026-10-29T10:00:00Z"),
            text_clip(&s, "unicode-2", "مرحبا 🏳️‍🌈", "2026-10-29T10:00:01Z"),
        ];
        let ids: Vec<String> = clips_in_order.iter().map(|clip| clip.id.clone()).collect();
        add(&s, &board.id, &ids).unwrap();

        assert_eq!(names(&s), ["مشاريع 👩‍👩‍👧‍👦"]);
        assert_eq!(board_texts(&s, &board.id), ["café cafe\u{301}", "مرحبا 🏳️‍🌈"]);
        assert_eq!(rename(&s, &board.id, "日本語 🧲").unwrap().name, "日本語 🧲");

        let deleted = delete(&s, &board.id, SystemTime::now()).unwrap();
        assert_eq!(deleted.clip_count, 2);
        let restored = undo_delete(&s).unwrap();
        assert_eq!(restored.name, "日本語 🧲");
        assert_eq!(board_texts(&s, &restored.id), ["café cafe\u{301}", "مرحبا 🏳️‍🌈"]);
    }

    #[test]
    fn the_sixty_fifth_board_is_refused_and_nothing_is_made_room_for() {
        let s = Store::open_in_memory().unwrap();
        for i in 0..MAX_BOARDS {
            create(&s, &format!("b{i}")).unwrap();
        }
        assert!(matches!(create(&s, "one more"), Err(BoardError::TooMany)));
        assert_eq!(list(&s).unwrap().len(), MAX_BOARDS, "no board was deleted to make room");
    }

    #[test]
    fn renaming_keeps_the_name_unique_and_may_change_its_own_case() {
        let s = Store::open_in_memory().unwrap();
        let a = create(&s, "Acme").unwrap();
        create(&s, "Beta").unwrap();
        assert!(matches!(rename(&s, &a.id, "beta"), Err(BoardError::Taken(n)) if n == "Beta"));
        assert_eq!(rename(&s, &a.id, "ACME").unwrap().name, "ACME");
    }

    #[test]
    fn boards_move_up_and_down_and_stop_at_the_ends() {
        let s = Store::open_in_memory().unwrap();
        let ids: Vec<String> = ["a", "b", "c"].iter().map(|n| create(&s, n).unwrap().id).collect();
        assert!(move_board(&s, &ids[2], Direction::Up).unwrap());
        assert_eq!(names(&s), ["a", "c", "b"]);
        assert!(move_board(&s, &ids[2], Direction::Up).unwrap());
        assert_eq!(names(&s), ["c", "a", "b"]);
        assert!(!move_board(&s, &ids[2], Direction::Up).unwrap(), "already first");
        assert!(move_board(&s, &ids[0], Direction::Down).unwrap());
        assert_eq!(names(&s), ["c", "b", "a"]);
        assert!(!move_board(&s, &ids[0], Direction::Down).unwrap(), "already last");
    }

    /// Two hundred moves back and forth across one gap is where keys grow; the list respreads
    /// itself and the order the user made is what stays.
    #[test]
    fn many_moves_keep_the_order_and_never_need_the_user_to_notice_a_respread() {
        let s = Store::open_in_memory().unwrap();
        let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|n| create(&s, n).unwrap().id).collect();
        for _ in 0..400 {
            move_board(&s, &ids[1], Direction::Down).unwrap();
            move_board(&s, &ids[1], Direction::Up).unwrap();
        }
        assert_eq!(names(&s), ["a", "b", "c", "d"]);
        let longest: usize = s.conn().query_row("SELECT MAX(length(position)) FROM boards", [], |r| r.get::<_, i64>(0)).unwrap() as usize;
        assert!(longest <= order::MAX_KEY_LEN);
    }

    #[test]
    fn a_clip_can_be_on_two_boards_and_adding_it_again_changes_nothing() {
        let s = Store::open_in_memory().unwrap();
        let c = text_clip(&s, "h1", "the address", "2026-10-29T10:00:00Z");
        let (acme, beta) = (create(&s, "Acme").unwrap(), create(&s, "Beta").unwrap());
        assert_eq!(add(&s, &acme.id, std::slice::from_ref(&c.id)).unwrap().added, 1);
        assert_eq!(add(&s, &beta.id, std::slice::from_ref(&c.id)).unwrap().added, 1);
        let first: String = s.conn().query_row("SELECT added_at FROM board_clips WHERE board_id = ?1", [&acme.id], |r| r.get(0)).unwrap();
        let again = add(&s, &acme.id, std::slice::from_ref(&c.id)).unwrap();
        assert_eq!((again.added, again.already), (0, 1));
        let after: String = s.conn().query_row("SELECT added_at FROM board_clips WHERE board_id = ?1", [&acme.id], |r| r.get(0)).unwrap();
        assert_eq!(first, after, "the first added_at is kept");
        let on: Vec<String> = boards_for_clip(&s, &c.id).unwrap().into_iter().map(|b| b.name).collect();
        assert_eq!(on, ["Acme", "Beta"]);
    }

    #[test]
    fn added_clips_go_on_top_in_the_order_given() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let ids: Vec<String> = (0..4).map(|i| text_clip(&s, &format!("h{i}"), &format!("clip {i}"), "2026-10-29T10:00:00Z").id).collect();
        add(&s, &b.id, &ids[..1]).unwrap();
        add(&s, &b.id, &ids[1..]).unwrap();
        assert_eq!(board_texts(&s, &b.id), ["clip 1", "clip 2", "clip 3", "clip 0"]);
    }

    #[test]
    fn a_full_board_refuses_the_rest_and_counts_them() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        {
            let conn = s.conn();
            let keys = order::spread(MAX_CLIPS_PER_BOARD);
            for (i, key) in keys.iter().enumerate().take(MAX_CLIPS_PER_BOARD - 1) {
                conn.execute(
                    "INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, ?3, 'x')",
                    params![b.id, format!("dangling{i}"), key],
                )
                .unwrap();
            }
        }
        let ids: Vec<String> = (0..3).map(|i| text_clip(&s, &format!("h{i}"), "t", "2026-10-29T10:00:00Z").id).collect();
        let out = add(&s, &b.id, &ids).unwrap();
        assert_eq!((out.added, out.refused), (1, 2));
        assert!(matches!(add(&s, &b.id, &ids[1..2]), Err(BoardError::Full(n)) if n == "Acme"));
    }

    #[test]
    fn moving_a_clip_reorders_the_board_and_remove_then_restore_puts_it_back_in_place() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let ids: Vec<String> = (0..3).map(|i| text_clip(&s, &format!("h{i}"), &format!("c{i}"), "2026-10-29T10:00:00Z").id).collect();
        add(&s, &b.id, &ids).unwrap();
        assert_eq!(board_texts(&s, &b.id), ["c0", "c1", "c2"]);
        assert!(move_clip(&s, &b.id, &ids[0], Direction::Down).unwrap());
        assert_eq!(board_texts(&s, &b.id), ["c1", "c0", "c2"]);
        assert!(!move_clip(&s, &b.id, &ids[2], Direction::Down).unwrap());
        let removed = remove(&s, &b.id, &ids[0]).unwrap().unwrap();
        assert_eq!(board_texts(&s, &b.id), ["c1", "c2"]);
        assert!(clips::get(&s, &ids[0]).unwrap().is_some(), "taking a clip off a board leaves it in the history");
        restore_member(&s, &removed).unwrap();
        assert_eq!(board_texts(&s, &b.id), ["c1", "c0", "c2"], "back where it was");
        assert_eq!(remove(&s, &b.id, &ids[0]).unwrap().map(|m| m.clip_hash), Some("h0".to_owned()));
        assert_eq!(remove(&s, &b.id, &ids[0]).unwrap(), None, "not on it any more");
    }

    /// Taken off a board, a clip is evictable; erased before ⌘Z, it is not put back as a membership
    /// with nothing behind it — which would have put the next copy of the same text on the board.
    #[test]
    fn a_clip_erased_after_it_was_taken_off_is_not_put_back_as_a_ghost() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let c = text_clip(&s, "h", "the text", "2026-10-29T10:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        let removed = remove(&s, &b.id, &c.id).unwrap().unwrap();
        clips::delete_ids(&s, std::slice::from_ref(&c.id)).unwrap();
        assert!(matches!(restore_member(&s, &removed), Err(BoardError::NoClip)));
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a membership was put back for a clip that is gone");
        text_clip(&s, "h", "the text", "2026-10-29T11:00:00Z");
        assert!(board_texts(&s, &b.id).is_empty(), "a later copy of the same text joined the board on its own");

        // A clip in the delete window is still there, so ⌘Z puts its membership back as before.
        let d = text_clip(&s, "w", "waiting", "2026-10-29T12:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&d.id)).unwrap();
        let removed = remove(&s, &b.id, &d.id).unwrap().unwrap();
        clips::delete(&s, &d.id).unwrap();
        assert!(restore_member(&s, &removed).is_ok());
    }

    #[test]
    fn deleting_a_board_deletes_no_clip_and_undo_brings_it_back_whole() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let ids: Vec<String> = (0..2).map(|i| text_clip(&s, &format!("h{i}"), &format!("c{i}"), "2026-10-29T10:00:00Z").id).collect();
        add(&s, &b.id, &ids).unwrap();
        let gone = delete(&s, &b.id, SystemTime::now()).unwrap();
        assert_eq!((gone.name.as_str(), gone.clip_count), ("Acme", 2));
        assert!(names(&s).is_empty());
        assert!(ids.iter().all(|id| clips::get(&s, id).unwrap().is_some()), "no clip went with it");
        create(&s, "acme").unwrap();
        let back = undo_delete(&s).unwrap();
        assert_eq!((back.name.as_str(), back.clip_count), ("Acme (2)", 2), "back whole, beside the new Acme");
        assert!(matches!(undo_delete(&s), Err(BoardError::NothingToUndo)));
    }

    #[test]
    fn a_deleted_board_is_purged_only_after_its_window() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let c = text_clip(&s, "h", "t", "2026-10-29T10:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        let then = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        delete(&s, &b.id, then).unwrap();
        assert_eq!(purge_deleted(&s, &trash::stamp(then)).unwrap(), 0, "still inside its window");
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        assert_eq!(purge_deleted(&s, &trash::stamp(then + std::time::Duration::from_secs(1))).unwrap(), 1);
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "its memberships went by the cascade");
        assert!(clips::get(&s, &c.id).unwrap().is_some());
    }

    /// The delete window's own purge is what ends a deleted board's or snippet's window.
    #[test]
    fn the_delete_windows_purge_erases_boards_and_snippets_whose_window_is_over() {
        let s = Store::open_in_memory().unwrap();
        let then = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let b = create(&s, "Acme").unwrap();
        delete(&s, &b.id, then).unwrap();
        let sig = super::super::snippets::create(&s, "sig", "x").unwrap();
        super::super::snippets::delete(&s, &sig.id, then).unwrap();
        trash::purge_trash_at(&s, 7, then + std::time::Duration::from_secs(6 * 86_400)).unwrap();
        assert!(undo_delete(&s).is_ok(), "six days in, still in its seven-day window");
        delete(&s, &b.id, then).unwrap();
        trash::purge_trash_at(&s, 7, then + std::time::Duration::from_secs(8 * 86_400)).unwrap();
        let left: i64 = s.conn().query_row("SELECT (SELECT COUNT(*) FROM boards) + (SELECT COUNT(*) FROM snippets)", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "past the window, both are erased");
    }

    #[test]
    fn an_erased_clip_leaves_every_board_and_a_rekeyed_one_takes_its_place_with_it() {
        let s = Store::open_in_memory().unwrap();
        let (a, b) = (create(&s, "A").unwrap(), create(&s, "B").unwrap());
        let c = text_clip(&s, "old", "t", "2026-10-29T10:00:00Z");
        add(&s, &a.id, std::slice::from_ref(&c.id)).unwrap();
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        s.conn().execute("UPDATE clips SET hash = 'new' WHERE id = ?1", [&c.id]).unwrap();
        let hashes: Vec<String> = {
            let conn = s.conn();
            let mut stmt = conn.prepare("SELECT DISTINCT clip_hash FROM board_clips").unwrap();
            stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(hashes, ["new"]);
        assert_eq!(board_texts(&s, &a.id), ["t"]);
        clips::delete_ids(&s, std::slice::from_ref(&c.id)).unwrap();
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "an erasure, whoever made it, takes the clip off its boards");
    }

    #[test]
    fn a_clip_in_the_delete_window_is_off_the_board_until_undo_puts_it_back() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let c = text_clip(&s, "h", "t", "2026-10-29T10:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        clips::delete(&s, &c.id).unwrap();
        assert!(board_texts(&s, &b.id).is_empty());
        assert_eq!(list(&s).unwrap()[0].clip_count, 0);
        trash::undo(&s, 7, &clips::EvictionPolicy::UNLIMITED, SystemTime::now()).unwrap();
        assert_eq!(board_texts(&s, &b.id), ["t"], "the membership waited with the clip");
    }

    /// Census row C3: a board led by a hidden clip draws its name, never its contents.
    #[test]
    fn a_board_led_by_a_hidden_clip_shows_its_name() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Keys").unwrap();
        let c = text_clip(&s, "h", "hunter2-the-token", "2026-10-29T10:00:00Z");
        clips::set_label(&s, &c.id, Some("prod token")).unwrap();
        clips::set_secret(&s, &c.id, true).unwrap();
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        let summary = &list(&s).unwrap()[0];
        assert_eq!(summary.first_preview.as_deref(), Some("prod token"));
        let drawn = format!("{:?}", (list(&s).unwrap(), clips(&s, &b.id).unwrap().iter().map(|c| c.preview_text.clone()).collect::<Vec<_>>()));
        assert!(!drawn.contains("hunter2"), "{drawn}");
    }

    #[test]
    fn erase_everything_empties_every_board_whatever_it_does_to_their_names() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let c = text_clip(&s, "h", "t", "2026-10-29T10:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        s.conn()
            .execute("INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, 'never-arrived', 'a5', 'x')", [&b.id])
            .unwrap();
        trash::forget_everything(&s).unwrap();
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a membership whose clip never arrived went too");
        assert_eq!(names(&s), if ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS { vec!["Acme".to_owned()] } else { vec![] });
    }

    /// Owner ruling 3 (2026-10-29): Erase everything takes the boards — names and all — and the
    /// snippets, hidden ones included; the notes stay, as they always have.
    #[test]
    fn erase_everything_erases_board_names_and_snippets_and_keeps_the_notes() {
        use super::super::{notes, snippets};
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let c = text_clip(&s, "h", "t", "2026-10-29T10:00:00Z");
        add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        snippets::create(&s, "sig", "Best, Sam").unwrap();
        let pw = snippets::create(&s, "pw", "hunter2").unwrap();
        snippets::set_secret(&s, &pw.id, true).unwrap();
        notes::create(&s).unwrap();
        let notes_before = notes::list(&s, "", 100).unwrap().len();

        trash::forget_everything(&s).unwrap();

        assert!(names(&s).is_empty(), "a board's name outlived Erase everything");
        assert!(snippets::list(&s).unwrap().is_empty(), "a snippet outlived Erase everything");
        let rows: i64 = s.conn().query_row("SELECT (SELECT COUNT(*) FROM boards) + (SELECT COUNT(*) FROM snippets)", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a board or snippet row is still on disk");
        assert_eq!(notes::list(&s, "", 100).unwrap().len(), notes_before, "the notes are kept");
    }

    /// How many statements `f` prepares on `s` — SELECTs, by SQLite's authorizer, which is asked
    /// once for each statement as it is prepared: a count of round trips to the store, the same on
    /// every machine.
    pub(crate) fn selects_prepared<T>(s: &Store, f: impl FnOnce() -> T) -> (T, u64) {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        let n = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&n);
        s.conn().authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Select) {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            Authorization::Allow
        }));
        let out = f();
        s.conn().authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        (out, n.load(Ordering::Relaxed))
    }

    /// Bug hunt 040 #20: a board's clips came with one flavour read per clip — 1,001 statements for
    /// a full board, on every open and on every `clip:updated` while it was open. Now a full board
    /// costs what an empty one does.
    #[test]
    fn a_full_boards_clips_are_read_in_as_many_statements_as_an_empty_boards() {
        let s = Store::open_in_memory().unwrap();
        let empty = create(&s, "Empty").unwrap();
        let full = create(&s, "Full").unwrap();
        let ids: Vec<String> = (0..MAX_CLIPS_PER_BOARD)
            .map(|i| text_clip(&s, &format!("h{i}"), &format!("clip {i}"), &format!("2026-10-29T10:{:02}:{:02}Z", (i / 60) % 60, i % 60)).id)
            .collect();
        add(&s, &full.id, &ids).unwrap();
        let (none, for_empty) = selects_prepared(&s, || clips(&s, &empty.id).unwrap());
        let (all, for_full) = selects_prepared(&s, || clips(&s, &full.id).unwrap());
        assert_eq!((none.len(), all.len()), (0, MAX_CLIPS_PER_BOARD));
        assert!(all.iter().all(|c| c.flavors.len() == 1 && c.flavors[0].uti == "public.utf8-plain-text"), "every clip's flavours came with it");
        // The one statement more is the flavours' single read, which an empty board skips.
        assert!(for_full <= for_empty + 1, "a board of {} clips took {for_full} statements, an empty one {for_empty}", all.len());
    }

    /// Bug hunt 040 #6: a move says whether it gave every board a fresh key, so sync is told of the
    /// one board that moved — and of all of them only when they all changed.
    #[test]
    fn a_move_says_whether_it_respread_the_list() {
        let s = Store::open_in_memory().unwrap();
        let ids: Vec<String> = ["A", "B", "C"].iter().map(|n| create(&s, n).unwrap().id).collect();
        assert_eq!(move_board_reporting(&s, &ids[0], Direction::Up).unwrap(), BoardMove::AtTheEnd);
        assert_eq!(move_board_reporting(&s, &ids[0], Direction::Down).unwrap(), BoardMove::Moved);
        // Two neighbours with one key leave no room between them (design §5.3's "equal keys").
        s.conn().execute("UPDATE boards SET position = 'V'", []).unwrap();
        assert_eq!(move_board_reporting(&s, &ids[2], Direction::Up).unwrap(), BoardMove::Respread);
        let keys: HashSet<String> = s.conn().prepare("SELECT position FROM boards").unwrap().query_map([], |r| r.get(0)).unwrap().map(|k| k.unwrap()).collect();
        assert_eq!(keys.len(), 3, "the respread gave every board its own key");
    }

    /// Bug hunt 040 (nit): a name cut at 64 characters is cut between graphemes — never through a
    /// family emoji's joiners or a flag's two halves, which drew a lone person or a letter in a box.
    #[test]
    fn a_long_name_is_cut_between_graphemes() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"; // 5 chars, one grapheme
        let flag = "\u{1F1EF}\u{1F1F5}"; // 2 chars, one grapheme
        let at_62 = "a".repeat(62);
        assert_eq!(clean_name(&format!("{at_62}{family}")).unwrap(), at_62, "the family does not fit, and goes whole");
        assert_eq!(clean_name(&format!("{at_62}{flag}x")).unwrap(), format!("{at_62}{flag}"), "the flag fits, whole");
        assert_eq!(clean_name(&format!("{}{flag}", "a".repeat(63))).unwrap(), "a".repeat(63), "half a flag is no flag");
        assert_eq!(clean_name(&"é".repeat(70)).unwrap().chars().count(), NAME_MAX_CHARS, "a plain name is still cut at 64");
    }

    /// The decision is one constant; the sheet's sentence must say what it says.
    #[test]
    fn the_erase_copy_says_what_the_erase_does() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let copy = std::fs::read_to_string(root.join("src/surfaces/clipboard/boards/eraseCopy.ts")).unwrap();
        let mirrored = format!("ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS = {ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS};");
        assert!(copy.contains(&mirrored), "eraseCopy.ts must declare `{mirrored}`");
    }

    /// The sheet says Erase everything takes what is kept for ⌘Z, and that holds whatever question 2
    /// decides about the live boards and snippets: one deleted into its undo window is erased with
    /// the history, not left for a ⌘Z to bring back after the erase.
    #[test]
    fn erase_everything_also_erases_the_boards_and_snippets_waiting_for_undo() {
        use super::super::snippets;
        let s = Store::open_in_memory().unwrap();
        create(&s, "Kept").unwrap();
        let gone = create(&s, "Gone").unwrap();
        delete(&s, &gone.id, SystemTime::now()).unwrap();
        snippets::create(&s, "sig", "Best").unwrap();
        let old = snippets::create(&s, "old", "the text").unwrap();
        snippets::delete(&s, &old.id, SystemTime::now()).unwrap();

        trash::forget_everything(&s).unwrap();

        let waiting: i64 = s
            .conn()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM boards WHERE deleted_at IS NOT NULL)
                      + (SELECT COUNT(*) FROM snippets WHERE deleted_at IS NOT NULL)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(waiting, 0, "a deleted board or snippet outlived Erase everything in its undo window");
        assert!(matches!(undo_delete(&s), Err(BoardError::NothingToUndo)));
        assert!(matches!(snippets::undo_delete(&s), Err(snippets::SnippetError::NothingToUndo)));
        let live = usize::from(ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS);
        assert_eq!(list(&s).unwrap().len(), live, "the live board is the constant's to keep");
        assert_eq!(snippets::list(&s).unwrap().len(), live, "the live snippet is the constant's to keep");
    }

    /// "Clear history when Dibs quits" says what its erase takes and keeps — from its own
    /// constant, so the flip stays one line.
    #[test]
    fn the_quit_clear_tooltip_says_what_the_erase_keeps() {
        let def = crate::settings::schema::schema()
            .into_iter()
            .find(|d| d.key == "clipboard.clearHistoryOnQuit")
            .unwrap();
        assert_eq!(def.tooltip, Some(CLEAR_ON_QUIT_TOOLTIP), "the tooltip does not say what quitting erases");
        assert!(CLEAR_ON_QUIT_TOOLTIP.contains("every clip on a board"));
        assert_eq!(CLEAR_ON_QUIT_TOOLTIP.contains("Board names and snippets are kept"), CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS);
    }

    /// Owner ruling 3 is Erase everything's alone: the clear-on-quit tooltip says the quit keeps the
    /// boards' names and the snippets — and that what this Mac has already sent stays in the sync
    /// folder until "Erase synced data", which a quit never touches (sync's ruling 8).
    #[test]
    fn the_quit_clear_tooltip_says_it_keeps_names_and_snippets_and_what_sync_still_holds() {
        let def = crate::settings::schema::schema()
            .into_iter()
            .find(|d| d.key == "clipboard.clearHistoryOnQuit")
            .unwrap();
        let said = def.tooltip.unwrap_or_default();
        assert!(said.contains("Board names and snippets are kept"), "{said}");
        assert!(said.contains("sync folder") && said.contains("Erase synced data"), "{said}");
        assert!(said.contains("every clip on a board"), "{said}");
    }

    mod eviction {
        use super::*;
        use crate::store::clips::{evict_at, EvictionPolicy};
        use proptest::prelude::*;
        use std::time::Duration;

        /// 2026-10-29T00:00:00Z.
        const NOW_SECS: u64 = 1_793_232_000;

        fn day_stamp(days_ago: u64, second: u64) -> String {
            clips::iso8601(SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECS - days_ago * 86_400 + second))
        }

        /// Run passes until one removes nothing, as the drain does.
        fn evict_to_rest(s: &Store, policy: &EvictionPolicy) {
            let now = SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECS + 3_600);
            for _ in 0..200 {
                if evict_at(s, policy, now).unwrap().is_empty() {
                    return;
                }
            }
            panic!("eviction never came to rest");
        }

        fn live(s: &Store) -> Vec<(String, String, bool, bool, i64)> {
            let conn = s.conn();
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT c.id, c.last_copied_at, c.pinned, {}, c.cost FROM clips c WHERE c.deleted_at IS NULL",
                    on_a_board!("c")
                ))
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, i64>(3)? != 0, r.get(4)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(96))]

            /// Design §3.2, the property the one-predicate-in-many-places risk is held by: under any
            /// of the three budgets, alone or together, **no clip on a board is ever evicted**, and
            /// among the clips that may be, eviction takes the oldest and stops when the budget is
            /// met — so being on a board costs the history nothing but the board's own clips.
            #[test]
            fn no_budget_ever_takes_a_clip_on_a_board(
                clips_spec in proptest::collection::vec((0u64..30, 1usize..400, any::<bool>(), 0u8..4), 1..40),
                max_items in 0u64..12,
                byte_share in 0u64..4,
                purge_after_days in 0u32..20,
            ) {
                let s = Store::open_in_memory().unwrap();
                let boards: Vec<String> = ["A", "B", "C"].iter().map(|n| create(&s, n).unwrap().id).collect();
                for (i, (days_ago, len, pinned, board)) in clips_spec.iter().enumerate() {
                    let c = text_clip(&s, &format!("h{i}"), &"x".repeat(*len), &day_stamp(*days_ago, i as u64));
                    if *pinned {
                        clips::set_pinned(&s, &c.id, true).unwrap();
                    }
                    if let Some(board) = boards.get(usize::from(*board)) {
                        add(&s, board, std::slice::from_ref(&c.id)).unwrap();
                    }
                }
                let before = live(&s);
                let total: i64 = before.iter().map(|c| c.4).sum();
                let policy = EvictionPolicy {
                    max_items,
                    // Off, or a share of the history's cost small enough to make eviction work.
                    max_total_bytes: if byte_share == 0 { 0 } else { (total as u64 * byte_share / 5).max(1) },
                    purge_after_days,
                };
                evict_to_rest(&s, &policy);
                let after = live(&s);
                let kept_ids: HashSet<&String> = after.iter().map(|c| &c.0).collect();

                // 1. Every clip on a board, and every pin, is still here.
                for c in &before {
                    if c.2 || c.3 {
                        prop_assert!(kept_ids.contains(&c.0), "a {} clip was evicted", if c.3 { "boarded" } else { "pinned" });
                    }
                }
                // 2. Among the evictable, eviction took the oldest: nothing taken is newer than
                //    anything left.
                let evictable = |c: &&(String, String, bool, bool, i64)| !c.2 && !c.3;
                let taken: Vec<_> = before.iter().filter(evictable).filter(|c| !kept_ids.contains(&c.0)).collect();
                let left: Vec<_> = after.iter().filter(evictable).collect();
                for t in &taken {
                    for l in &left {
                        prop_assert!((t.1.as_str(), t.0.as_str()) <= (l.1.as_str(), l.0.as_str()), "a newer clip went before an older one");
                    }
                }
                // 3. And it stopped when each budget was met, or when nothing evictable was left.
                if max_items > 0 {
                    prop_assert!(left.len() as u64 <= max_items);
                }
                if policy.max_total_bytes > 0 && !left.is_empty() {
                    let now_total: i64 = after.iter().map(|c| c.4).sum();
                    prop_assert!(now_total as u64 <= policy.max_total_bytes, "over the byte budget with clips it could take");
                }
                if purge_after_days > 0 {
                    let cutoff = day_stamp(u64::from(purge_after_days), 3_600);
                    prop_assert!(left.iter().all(|c| c.1 >= cutoff), "an evictable clip older than the age budget is left");
                }
            }
        }

        /// The same history, its board clips put on boards or pinned instead — what is left after
        /// eviction comes to rest, by hash.
        fn kept_after_eviction(
            clips_spec: &[(u64, usize, bool, u8)],
            boards_as_pins: bool,
            byte_share: u64,
            max_items: u64,
            purge_after_days: u32,
        ) -> Vec<String> {
            let s = Store::open_in_memory().unwrap();
            let boards: Vec<String> = ["A", "B", "C"].iter().map(|n| create(&s, n).unwrap().id).collect();
            for (i, (days_ago, len, pinned, board)) in clips_spec.iter().enumerate() {
                let c = text_clip(&s, &format!("h{i}"), &"x".repeat(*len), &day_stamp(*days_ago, i as u64));
                if *pinned {
                    clips::set_pinned(&s, &c.id, true).unwrap();
                }
                if let Some(board) = boards.get(usize::from(*board)) {
                    if boards_as_pins {
                        clips::set_pinned(&s, &c.id, true).unwrap();
                    } else {
                        add(&s, board, std::slice::from_ref(&c.id)).unwrap();
                    }
                }
            }
            let total: i64 = s.conn().query_row("SELECT COALESCE(SUM(cost), 0) FROM clips", [], |r| r.get(0)).unwrap();
            let policy = EvictionPolicy {
                max_items,
                max_total_bytes: if byte_share == 0 { 0 } else { (total as u64 * byte_share / 5).max(1) },
                purge_after_days,
            };
            evict_to_rest(&s, &policy);
            let conn = s.conn();
            let mut stmt = conn.prepare("SELECT hash FROM clips WHERE deleted_at IS NULL ORDER BY hash").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect()
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(96))]

            /// Design §3.2's other half, as an oracle: **to every budget, being on a board is being
            /// pinned.** The same history evicted twice — its board clips on boards, then pinned
            /// instead with no boards — keeps exactly the same clips. The property above bounds
            /// what eviction takes from above; this one also catches it taking more than it must:
            /// a count that forgot to leave the boards' clips out evicts loose clips the budget
            /// never needed gone, and every clip on a board still survives it.
            #[test]
            fn a_board_keeps_a_clip_exactly_as_a_pin_does(
                clips_spec in proptest::collection::vec((0u64..30, 1usize..400, any::<bool>(), 0u8..4), 1..40),
                max_items in 0u64..12,
                byte_share in 0u64..4,
                purge_after_days in 0u32..20,
            ) {
                let on_boards = kept_after_eviction(&clips_spec, false, byte_share, max_items, purge_after_days);
                let pinned = kept_after_eviction(&clips_spec, true, byte_share, max_items, purge_after_days);
                prop_assert_eq!(on_boards, pinned);
            }
        }

        /// What capture subtracts from the byte budget is what no eviction can free: pins and
        /// boards together, each clip once however many boards it is on.
        #[test]
        fn the_room_a_copy_has_leaves_out_the_pins_and_the_board_clips_once_each() {
            let s = Store::open_in_memory().unwrap();
            let (a, b) = (create(&s, "A").unwrap(), create(&s, "B").unwrap());
            let pin = text_clip(&s, "p", &"p".repeat(100), "2026-10-29T10:00:00Z");
            clips::set_pinned(&s, &pin.id, true).unwrap();
            let on_two = text_clip(&s, "two", &"t".repeat(200), "2026-10-29T10:00:01Z");
            add(&s, &a.id, std::slice::from_ref(&on_two.id)).unwrap();
            add(&s, &b.id, std::slice::from_ref(&on_two.id)).unwrap();
            let pinned_and_on_one = text_clip(&s, "both", &"b".repeat(50), "2026-10-29T10:00:02Z");
            clips::set_pinned(&s, &pinned_and_on_one.id, true).unwrap();
            add(&s, &a.id, std::slice::from_ref(&pinned_and_on_one.id)).unwrap();
            text_clip(&s, "loose", &"l".repeat(300), "2026-10-29T10:00:03Z");
            let cost = |hash: &str| -> u64 { s.conn().query_row("SELECT cost FROM clips WHERE hash = ?1", [hash], |r| r.get::<_, i64>(0)).unwrap() as u64 };
            assert_eq!(clips::pinned_bytes(&s).unwrap(), cost("p") + cost("two") + cost("both"));
        }

        /// An eviction pass over a history whose oldest thousand clips are on a board — the worst
        /// place for them, since every walk passes over them first — against the same history with
        /// those thousand pinned instead. The boards' share of the count and of the kept bytes is
        /// the census, one row; what is left is one probe of `idx_board_clips_hash` for each board
        /// clip a walk passes over, which a pin, in the other half of `idx_clips_pinned_last_copied`,
        /// never costs. Measured at 1.51× (79,541 steps against 52,541). Going lower needs the walks
        /// to skip board clips by index — a column on `clips` and an index rebuilt over the whole
        /// history in the migration — which this does not buy; the bound holds it where it is.
        #[test]
        fn an_eviction_pass_costs_about_what_it_costs_with_pins() {
            let pass = |on_a_board: bool| -> (usize, u64) {
                let s = Store::open_in_memory().unwrap();
                let ids: Vec<String> = (0..3_000)
                    .map(|i| text_clip(&s, &format!("h{i}"), &format!("clip number {i}"), &day_stamp(2, i as u64)).id)
                    .collect();
                let kept = &ids[..1_000];
                if on_a_board {
                    let b = create(&s, "Kept").unwrap();
                    add(&s, &b.id, kept).unwrap();
                } else {
                    for id in kept {
                        clips::set_pinned(&s, id, true).unwrap();
                    }
                }
                let total: i64 = s.conn().query_row("SELECT SUM(cost) FROM clips", [], |r| r.get(0)).unwrap();
                let policy = EvictionPolicy { max_items: 1_800, max_total_bytes: (total as u64) * 3 / 5, purge_after_days: 0 };
                let now = SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECS + 3_600);
                let (report, steps) = steps(&s, || evict_at(&s, &policy, now).unwrap());
                (report.removed_ids.len(), steps)
            };
            let ((pinned_took, pins), (boarded_took, boards)) = (pass(false), pass(true));
            eprintln!("an eviction pass: {pins} steps taking {pinned_took} with the kept clips pinned, {boards} taking {boarded_took} on a board");
            assert_eq!(pinned_took, boarded_took, "a board keeps a clip as a pin does");
            assert!(boards * 10 <= pins * 16, "an eviction pass took {boards} steps with a board and {pins} with pins");
        }

        /// What `board_census` must always hold, read the slow way: the live unpinned clips on any
        /// board, each once, and their cost — the reads it replaced, kept as its oracle.
        fn census_by_reading(s: &Store) -> (u64, u64) {
            s.conn()
                .query_row(
                    "SELECT COUNT(*), COALESCE(SUM(c.cost), 0)
                       FROM (SELECT DISTINCT clip_hash FROM board_clips) m CROSS JOIN clips c ON c.hash = m.clip_hash
                      WHERE c.pinned = 0 AND c.deleted_at IS NULL",
                    [],
                    |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
                )
                .unwrap()
        }

        /// Every write that can move the census, from the store's own doors where it has one.
        #[derive(Debug, Clone)]
        enum Op {
            Copy(u8),
            Add(u8, u8),
            Remove(u8, u8),
            Pin(u8, bool),
            Delete(u8),
            Undo,
            Erase(u8),
            Rekey(u8, u8),
            Cost(u8, u16),
            DeleteBoard(u8),
            UndoBoard,
            PurgeBoard(u8),
            Dangling(u8, u8),
            Evict,
            ForgetAll,
        }

        fn op() -> impl Strategy<Value = Op> {
            let clip = 0u8..6;
            let board = 0u8..3;
            prop_oneof![
                4 => clip.clone().prop_map(Op::Copy),
                4 => (clip.clone(), board.clone()).prop_map(|(c, b)| Op::Add(c, b)),
                2 => (clip.clone(), board.clone()).prop_map(|(c, b)| Op::Remove(c, b)),
                2 => (clip.clone(), any::<bool>()).prop_map(|(c, on)| Op::Pin(c, on)),
                2 => clip.clone().prop_map(Op::Delete),
                1 => Just(Op::Undo),
                1 => clip.clone().prop_map(Op::Erase),
                1 => (clip.clone(), clip.clone()).prop_map(|(c, to)| Op::Rekey(c, to)),
                1 => (clip.clone(), 1u16..5_000).prop_map(|(c, cost)| Op::Cost(c, cost)),
                1 => board.clone().prop_map(Op::DeleteBoard),
                1 => Just(Op::UndoBoard),
                1 => board.clone().prop_map(Op::PurgeBoard),
                1 => (clip.clone(), board).prop_map(|(c, b)| Op::Dangling(c, b)),
                1 => Just(Op::Evict),
                1 => Just(Op::ForgetAll),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(128))]

            /// The census is never a number the boards do not bear out, whatever order the writes
            /// come in — a membership before its clip, a clip re-keyed onto a waiting membership, a
            /// board purged under its clips, a pin set on a board clip and taken off again.
            #[test]
            fn the_board_census_is_always_what_the_boards_hold(ops in proptest::collection::vec(op(), 1..48)) {
                let s = Store::open_in_memory().unwrap();
                let boards: Vec<String> = ["A", "B", "C"].iter().map(|n| create(&s, n).unwrap().id).collect();
                let hash = |c: u8| format!("h{c}");
                let id_of = |s: &Store, c: u8| -> Option<String> {
                    s.conn().query_row("SELECT id FROM clips WHERE hash = ?1", [hash(c)], |r| r.get(0)).optional().unwrap()
                };
                let mut second = 0u64;
                for op in &ops {
                    second += 1;
                    match *op {
                        Op::Copy(c) => {
                            if id_of(&s, c).is_none() {
                                text_clip(&s, &hash(c), &format!("clip {c}"), &day_stamp(1, second));
                            }
                        }
                        Op::Add(c, b) => {
                            if let Some(id) = id_of(&s, c) {
                                let _ = add(&s, &boards[usize::from(b)], &[id]);
                            }
                        }
                        Op::Remove(c, b) => {
                            if let Some(id) = id_of(&s, c) {
                                let _ = remove(&s, &boards[usize::from(b)], &id);
                            }
                        }
                        Op::Pin(c, on) => {
                            if let Some(id) = id_of(&s, c) {
                                let _ = clips::set_pinned(&s, &id, on);
                            }
                        }
                        Op::Delete(c) => {
                            if let Some(id) = id_of(&s, c) {
                                let _ = clips::delete(&s, &id);
                            }
                        }
                        Op::Undo => {
                            let _ = trash::undo(&s, 7, &EvictionPolicy::UNLIMITED, SystemTime::now());
                        }
                        Op::Erase(c) => {
                            if let Some(id) = id_of(&s, c) {
                                clips::delete_ids(&s, &[id]).unwrap();
                            }
                        }
                        Op::Rekey(c, to) => {
                            s.conn()
                                .execute(
                                    "UPDATE clips SET hash = ?2 WHERE hash = ?1 AND NOT EXISTS (SELECT 1 FROM clips WHERE hash = ?2)",
                                    params![hash(c), hash(to)],
                                )
                                .unwrap();
                        }
                        Op::Cost(c, cost) => {
                            s.conn().execute("UPDATE clips SET cost = ?2 WHERE hash = ?1", params![hash(c), i64::from(cost)]).unwrap();
                        }
                        Op::DeleteBoard(b) => {
                            let _ = delete(&s, &boards[usize::from(b)], SystemTime::now());
                        }
                        Op::UndoBoard => {
                            let _ = undo_delete(&s);
                        }
                        Op::PurgeBoard(b) => {
                            s.conn().execute("DELETE FROM boards WHERE id = ?1", [&boards[usize::from(b)]]).unwrap();
                        }
                        Op::Dangling(c, b) => {
                            let _ = s.conn().execute(
                                "INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, ?2, 'a0', 'x')",
                                params![boards[usize::from(b)], hash(c)],
                            );
                        }
                        Op::Evict => evict_to_rest(&s, &EvictionPolicy { max_items: 2, max_total_bytes: 0, purge_after_days: 0 }),
                        Op::ForgetAll => {
                            trash::forget_everything(&s).unwrap();
                        }
                    }
                    prop_assert_eq!(clips::boarded_unpinned_on(&s.conn()).unwrap(), census_by_reading(&s), "after {:?}", op);
                }
            }
        }

        #[test]
        fn clear_unpinned_keeps_the_clips_on_boards_and_clear_everything_takes_them_with_their_boards_for_undo() {
            let s = Store::open_in_memory().unwrap();
            let b = create(&s, "Acme").unwrap();
            let on = text_clip(&s, "on", "on a board", "2026-10-29T10:00:00Z");
            text_clip(&s, "off", "loose", "2026-10-29T10:00:01Z");
            add(&s, &b.id, std::slice::from_ref(&on.id)).unwrap();
            clips::clear(&s, true).unwrap();
            let texts: Vec<String> = live(&s).into_iter().map(|c| c.0).collect();
            assert_eq!(texts, std::slice::from_ref(&on.id), "Clear unpinned kept the board's clip and only it");
            clips::clear(&s, false).unwrap();
            assert!(live(&s).is_empty());
            trash::undo(&s, 7, &EvictionPolicy::UNLIMITED, SystemTime::now()).unwrap();
            assert_eq!(board_texts(&s, &b.id), ["on a board"], "⌘Z put it back on its board");
        }

        /// A ⌘Z judges whether a batch fits as eviction will: a clip on a board goes back like a
        /// pin, outside the count, rather than being refused for a place it does not need.
        #[test]
        fn undo_puts_a_board_clip_back_whatever_the_count_budget_says() {
            let s = Store::open_in_memory().unwrap();
            let b = create(&s, "Acme").unwrap();
            let on = text_clip(&s, "on", "kept", "2026-10-29T09:00:00Z");
            add(&s, &b.id, std::slice::from_ref(&on.id)).unwrap();
            clips::delete(&s, &on.id).unwrap();
            for i in 0..3 {
                text_clip(&s, &format!("n{i}"), "newer", &format!("2026-10-29T10:00:0{i}Z"));
            }
            let policy = EvictionPolicy { max_items: 3, max_total_bytes: 0, purge_after_days: 0 };
            trash::undo(&s, 7, &policy, SystemTime::now()).unwrap();
            assert!(clips::get(&s, &on.id).unwrap().is_some(), "refused as though it needed a place in the count");
            evict_to_rest(&s, &policy);
            assert!(clips::get(&s, &on.id).unwrap().is_some());
            assert_eq!(live(&s).len(), 4);
        }

        /// The lint that keeps the predicate from being forgotten at the next site: every statement
        /// that spares pins — `pinned = 0`, and the other ways SQL says it (`NOT pinned`,
        /// `pinned <> 1`, `pinned IS 0`) — asks about boards beside it, through [`on_a_board!`] or
        /// by reading `board_clips` itself. In **every** file of `store/`, `capture/` and `sync/`,
        /// not only the two that have such statements today: the next eviction site is as likely
        /// to be a new file as a new line, and `NOT pinned` read as "no statement here" before.
        /// The search is the one reader that spares pins for an order rather than for eviction.
        /// What counts is the statement's own lines, never a comment beside it: every site's doc
        /// comment names `on_a_board!`, which passed a statement whose predicate was gone.
        #[test]
        fn every_statement_that_spares_pins_spares_boards_too() {
            const NOT_EVICTION: &[&str] = &["src/store/search.rs"];
            let spares = regex::Regex::new(r"(?i)\bpinned\s*(=|==|\bIS\b)\s*0\b|\bNOT\s+(\w+\.)?pinned\b|\bpinned\s*(<>|!=)\s*1\b").unwrap();
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        rust_files(&path, out);
                    } else if path.extension().is_some_and(|e| e == "rs") {
                        out.push(path);
                    }
                }
            }
            let mut files = Vec::new();
            for dir in ["src/store", "src/capture", "src/sync"] {
                rust_files(&root.join(dir), &mut files);
            }
            let mut found_in: Vec<String> = Vec::new();
            for path in files {
                let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if NOT_EVICTION.contains(&file.as_str()) {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                // Up to the test module — not the first `#[cfg(test)]`, which in `clips.rs` is a
                // test-only method 300 lines above the age and count budgets' statements, so the
                // lint never read either of them.
                let code = source.find("\n#[cfg(test)]\nmod ").map_or(source.as_str(), |at| &source[..at]);
                let lines: Vec<&str> = code.lines().collect();
                for (i, line) in lines.iter().enumerate() {
                    let trimmed = line.trim_start();
                    if !spares.is_match(line) || trimmed.starts_with("//") || trimmed.starts_with("--") {
                        continue;
                    }
                    found_in.push(format!("{file}:{}", i + 1));
                    // The statement's own lines: a doc comment two lines up that names
                    // `on_a_board!` — every site has one — is not the statement asking it.
                    let near = lines[i.saturating_sub(3)..(i + 4).min(lines.len())]
                        .iter()
                        .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("--"))
                        .copied()
                        .collect::<Vec<_>>()
                        .join("\n");
                    assert!(
                        near.contains("on_a_board!") || near.contains("board_clips"),
                        "{file}:{}: a statement spares pins and not boards:\n{near}",
                        i + 1
                    );
                }
            }
            // The age, count and byte walks in `clips.rs` — the kept-clip reads are `board_census`
            // now, whose triggers are in `migrations.rs` and `store::boards::SCHEMA`; Clear and the
            // two restore-fit reads in `trash.rs`. Fewer is a lint that stopped reading.
            for (file, at_least) in [("src/store/clips.rs", 3), ("src/store/migrations.rs", 6), ("src/store/trash.rs", 3)] {
                let n = found_in.iter().filter(|at| at.starts_with(&format!("{file}:"))).count();
                assert!(n >= at_least, "{file}: {n} statements checked, not the {at_least} there are, so this proves less than it says: {found_in:?}");
            }
        }

        /// SQLite's VM steps while `f` runs on `s`: a count, the same on every machine, rather than
        /// a clock.
        pub(crate) fn steps<T>(s: &Store, f: impl FnOnce() -> T) -> (T, u64) {
            use std::sync::atomic::{AtomicU64, Ordering};
            use std::sync::Arc;
            let steps = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&steps);
            s.conn().progress_handler(
                1,
                Some(move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            );
            let out = f();
            s.conn().progress_handler(0, None::<fn() -> bool>);
            (out, steps.load(Ordering::Relaxed))
        }

        /// SQLite's VM steps to erase `ids` (`clips::delete_ids`, Erase everything's row half).
        fn erase_steps(s: &Store, ids: &[String]) -> u64 {
            steps(s, || clips::delete_ids(s, ids).unwrap()).1
        }

        /// Capture asks what no eviction can free on every copy (`clips::pinned_bytes`, through
        /// `capture::limits`), and the count budget asks how many clips it may take. At the cap —
        /// 64 boards of 1,000 clips — both cost what they cost with no boards at all: the boards'
        /// part is a census the writes keep, not a read of every membership on every copy.
        #[test]
        fn the_kept_bytes_and_count_cost_the_same_at_the_boards_cap_as_with_none() {
            let s = Store::open_in_memory().unwrap();
            let ids: Vec<String> = (0..MAX_CLIPS_PER_BOARD)
                .map(|i| text_clip(&s, &format!("h{i}"), &format!("clip number {i}"), &day_stamp(1, i as u64)).id)
                .collect();
            let (none, bytes_before) = steps(&s, || clips::pinned_bytes(&s).unwrap());
            let (all, count_before) = steps(&s, || clips::live_unpinned_on(&s.conn()).unwrap());
            assert_eq!((none, all), (0, MAX_CLIPS_PER_BOARD as u64));
            for n in 0..MAX_BOARDS {
                let b = create(&s, &format!("Board {n}")).unwrap();
                assert_eq!(add(&s, &b.id, &ids).unwrap().added as usize, MAX_CLIPS_PER_BOARD);
            }
            let members: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
            assert_eq!(members as usize, MAX_BOARDS * MAX_CLIPS_PER_BOARD);
            let total: i64 = s.conn().query_row("SELECT SUM(cost) FROM clips", [], |r| r.get(0)).unwrap();

            let (kept, bytes_after) = steps(&s, || clips::pinned_bytes(&s).unwrap());
            let (left, count_after) = steps(&s, || clips::live_unpinned_on(&s.conn()).unwrap());
            assert_eq!(kept, total as u64, "every clip is on a board, so all of it is kept");
            assert_eq!(left, 0, "and none of it is the count budget's to take");
            assert!(
                bytes_after <= bytes_before + 32 && count_after <= count_before + 32,
                "at {members} memberships the kept bytes took {bytes_after} steps (with none, {bytes_before}) \
                 and the count {count_after} (with none, {count_before})"
            );
        }

        /// Design §9's bound: erasing a history with a thousand clips on boards costs at most 1.5×
        /// erasing the same history as 0.3.0 had it — no boards, and no erasure trigger running once
        /// a row. The trigger's `DELETE` is one probe of `idx_board_clips_hash` a clip.
        #[test]
        fn erasing_a_history_with_board_clips_costs_at_most_half_as_much_again() {
            const CLIPS: usize = 3_000;
            let history = |boarded: usize, trigger: bool| -> u64 {
                let s = Store::open_in_memory().unwrap();
                if !trigger {
                    s.conn().execute_batch("DROP TRIGGER board_clips_follow_erasure;").unwrap();
                }
                let ids: Vec<String> = (0..CLIPS)
                    .map(|i| text_clip(&s, &format!("h{i}"), &format!("clip number {i}"), &day_stamp(1, i as u64)).id)
                    .collect();
                for (n, chunk) in ids[..boarded].chunks(MAX_CLIPS_PER_BOARD / 2).enumerate() {
                    let b = create(&s, &format!("Board {n}")).unwrap();
                    add(&s, &b.id, chunk).unwrap();
                }
                let steps = erase_steps(&s, &ids);
                let left: i64 = s.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
                assert_eq!(left, 0, "the erase took every membership with its clip");
                steps
            };
            let as_0_3_0 = history(0, false);
            let with_boards = history(1_000, true);
            assert!(as_0_3_0 > 0);
            eprintln!("erasing {CLIPS} clips: {as_0_3_0} VM steps as 0.3.0, {with_boards} with 1,000 on boards");
            assert!(
                with_boards * 2 <= as_0_3_0 * 3,
                "erasing {CLIPS} clips, 1,000 on boards, took {with_boards} steps; without boards or the trigger, {as_0_3_0}"
            );
        }
    }

    #[test]
    fn a_synced_board_replaces_its_members_but_keeps_what_never_left_this_mac() {
        let s = Store::open_in_memory().unwrap();
        let b = create(&s, "Acme").unwrap();
        let open = text_clip(&s, "open", "o", "2026-10-29T10:00:00Z");
        let hidden = text_clip(&s, "hidden", "secret text", "2026-10-29T10:00:01Z");
        let excluded = text_clip(&s, "excluded", "x", "2026-10-29T10:00:02Z");
        clips::set_secret(&s, &hidden.id, true).unwrap();
        add(&s, &b.id, &[open.id.clone(), hidden.id.clone(), excluded.id.clone()]).unwrap();
        let synced = SyncedBoard {
            id: b.id.clone(),
            name: "Acme Corp".into(),
            position: "a0".into(),
            members: vec![("not-here-yet".into(), "a1".into())],
        };
        apply_synced(&s, &synced, &HashSet::from(["excluded".to_owned()])).unwrap();
        let mut held: Vec<String> = {
            let conn = s.conn();
            let mut stmt = conn.prepare("SELECT clip_hash FROM board_clips WHERE board_id = ?1").unwrap();
            stmt.query_map([&b.id], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        held.sort();
        assert_eq!(held, ["excluded", "hidden", "not-here-yet"], "the open clip went; the two that never left stayed");
        assert_eq!(names(&s), ["Acme Corp"]);
        let new = text_clip(&s, "not-here-yet", "arrived", "2026-10-29T10:00:03Z");
        assert!(board_texts(&s, &b.id).contains(&"arrived".to_owned()), "a member shows once its clip arrives");
        let _ = new;
        apply_synced_removal(&s, &b.id, SystemTime::now()).unwrap();
        assert!(names(&s).is_empty());
        assert_eq!(undo_delete(&s).unwrap().name, "Acme Corp", "a deletion from another Mac can be undone here");
    }
}
