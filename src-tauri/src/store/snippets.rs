//! Snippets: text the user wrote to paste by name, `;name` in the field (design §4).
//!
//! Its own table, for the reason notes have one: a snippet is edited under a stable identity, and a
//! clip is immutable and content-addressed. Not a note either — a snippet has a unique name, can be
//! hidden, and is reached only by `;` (design §2.2).
//!
//! ## Hidden snippets
//!
//! `secret` is a hidden clip's flag for a snippet (design §4.6): the row, the editor, the preview
//! and the search never carry its body — every read here that would hand the body to a surface
//! checks it first — and pasting it still works. **Not encryption at rest**, exactly as
//! `clips::set_secret` says of a clip: the body is in `dibs.db` in the clear.

use std::time::SystemTime;

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{clips, trash, Result, Store, StoreError};
use crate::snippets::names::{self, NameProblem};
use crate::snippets::template;

/// Migration 10's snippets half, verbatim (see `store::boards::SCHEMA`).
pub const SCHEMA: &str = r#"
CREATE TABLE snippets (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    fold       TEXT NOT NULL,
    body       TEXT NOT NULL DEFAULT '',
    secret     INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    used_at    TEXT,
    use_count  INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT,
    meta_json  TEXT NOT NULL DEFAULT '{}'
);
CREATE UNIQUE INDEX idx_snippets_fold    ON snippets(fold) WHERE deleted_at IS NULL;
CREATE INDEX        idx_snippets_deleted ON snippets(deleted_at) WHERE deleted_at IS NOT NULL;
"#;

/// The most snippets Dibs keeps: `;` filters all of them on every keystroke, in memory.
pub const MAX_SNIPPETS: usize = 1_000;
/// The longest body, in characters — counted as the body reads with its escapes gone
/// ([`body_chars`]), so a clip's text made into a snippet is never refused for the backslashes
/// "New snippet from clip…" adds to keep its braces as text (bug hunt 040 #21).
pub const MAX_BODY_CHARS: usize = 65_536;
/// How much of a body a row carries for its second line and for `;`'s fuzzy match.
pub const PREVIEW_CHARS: usize = 120;

/// One question a snippet asks, for the input sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetInput {
    pub label: String,
    pub default: Option<String>,
}

/// A snippet as `;` lists it. A hidden one's `preview` is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetSummary {
    pub id: String,
    pub name: String,
    /// The body's first [`PREVIEW_CHARS`] characters on one line, placeholders as written — `""`
    /// for a hidden snippet.
    pub preview: String,
    pub secret: bool,
    /// Its questions, in order. A hidden snippet's labels are shown: a label is the question, not
    /// the secret.
    pub inputs: Vec<SnippetInput>,
    /// A problem stops it from being pasted until it is fixed.
    pub blocked: bool,
    pub used_at: Option<String>,
    pub use_count: u32,
}

/// A snippet for the editor. A hidden one has no `body`: the editor says "⌥S shows it".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub body: Option<String>,
    pub secret: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// A snippet just deleted, for its toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DeletedSnippet {
    pub id: String,
    pub name: String,
    /// Hidden ones are erased at once and cannot be undone (design §4.3).
    pub undoable: bool,
}

/// Why a snippet write was refused. Each message is the sentence the editor shows.
#[derive(Debug, thiserror::Error)]
pub enum SnippetError {
    #[error(transparent)]
    Name(#[from] NameProblem),
    #[error("Taken by ;{0}")]
    Taken(String),
    #[error("Dibs keeps at most {MAX_SNIPPETS} snippets")]
    TooMany,
    #[error("A snippet is at most {MAX_BODY_CHARS} characters")]
    TooLong,
    #[error("That snippet is gone")]
    NotFound,
    #[error("Nothing to put back")]
    NothingToUndo,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for SnippetError {
    fn from(e: rusqlite::Error) -> Self {
        SnippetError::Store(StoreError::from(e))
    }
}

pub type SnippetResult<T> = std::result::Result<T, SnippetError>;

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn holder(tx: &rusqlite::Connection, fold: &str, except: Option<&str>) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT name FROM snippets WHERE fold = ?1 AND deleted_at IS NULL AND id IS NOT ?2",
            params![fold, except],
            |r| r.get(0),
        )
        .optional()?)
}

/// A body's length against [`MAX_BODY_CHARS`]: its characters with the escapes gone
/// (`template::unescaped`) — the backslashes that keep a brace as text are not the user's text.
pub fn body_chars(body: &str) -> usize {
    template::unescaped(body).chars().count()
}

fn check_body(body: &str) -> SnippetResult<()> {
    if body_chars(body) > MAX_BODY_CHARS {
        return Err(SnippetError::TooLong);
    }
    Ok(())
}

/// The row's second line: what the snippet pastes, so a body made from a clip (`\{date}`, kept
/// as text) reads as the clip did (`{date}`) — the escapes gone, a placeholder as written.
fn preview_of(body: &str) -> String {
    template::unescaped(body).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(PREVIEW_CHARS).collect()
}

fn row_to_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<SnippetSummary> {
    let body: String = r.get(2)?;
    let secret = r.get::<_, i64>(3)? != 0;
    let parsed = template::parse(&body);
    Ok(SnippetSummary {
        id: r.get(0)?,
        name: r.get(1)?,
        preview: if secret { String::new() } else { preview_of(&body) },
        secret,
        // A hidden snippet's questions go by label alone: a default is the body's own text
        // (`{input:PIN=4821}`), and the sheet would draw it in the field. Left empty there, the
        // question pastes its default (`snippets::commands::expanded`).
        inputs: parsed
            .inputs()
            .into_iter()
            .map(|i| SnippetInput { label: i.label, default: if secret { None } else { i.default } })
            .collect(),
        blocked: parsed.blocked(),
        used_at: r.get(4)?,
        use_count: r.get::<_, i64>(5)?.clamp(0, i64::from(u32::MAX)) as u32,
    })
}

fn row_to_snippet(r: &rusqlite::Row<'_>) -> rusqlite::Result<Snippet> {
    let secret = r.get::<_, i64>(3)? != 0;
    let body: String = r.get(2)?;
    Ok(Snippet {
        id: r.get(0)?,
        name: r.get(1)?,
        body: (!secret).then_some(body),
        secret,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

/// Every live snippet: the most used on this Mac first, then by name — `;` alone's order.
pub fn list(store: &Store) -> Result<Vec<SnippetSummary>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT id, name, body, secret, used_at, use_count FROM snippets WHERE deleted_at IS NULL
          ORDER BY use_count DESC, used_at DESC, fold, id",
    )?;
    let rows = stmt.query_map([], row_to_summary)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One snippet for the editor — a hidden one without its body.
pub fn get(store: &Store, id: &str) -> Result<Option<Snippet>> {
    Ok(store
        .conn()
        .query_row(
            "SELECT id, name, body, secret, created_at, updated_at FROM snippets WHERE id = ?1 AND deleted_at IS NULL",
            [id],
            row_to_snippet,
        )
        .optional()?)
}

/// What pasting needs and only pasting gets: the body and whether it is hidden. Never sent to a
/// surface — `snippets::commands` expands it in Rust.
pub(crate) fn body_for_paste(store: &Store, id: &str) -> Result<Option<(String, bool)>> {
    Ok(store
        .conn()
        .query_row(
            "SELECT body, secret FROM snippets WHERE id = ?1 AND deleted_at IS NULL",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0)),
        )
        .optional()?)
}

/// Whether clip `clip_id`'s stored metadata can be read and says it is shown —
/// [`clips::may_index_contents`] on the column as stored, which `clips::get` reads as `{}` when it
/// is damaged, and so as shown. "New snippet from clip…" asks this before it reads the clip's text.
pub fn metadata_says_shown(store: &Store, clip_id: &str) -> Result<bool> {
    let meta: Option<String> = store
        .conn()
        .query_row("SELECT meta_json FROM clips WHERE id = ?1", [clip_id], |r| r.get(0))
        .optional()?;
    Ok(meta.is_some_and(|m| clips::may_index_contents(&m)))
}

/// Make a snippet. The name must be valid and free.
pub fn create(store: &Store, name: &str, body: &str) -> SnippetResult<Snippet> {
    let name = names::validate(name)?;
    check_body(body)?;
    let fold = names::fold(&name);
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    if let Some(existing) = holder(&tx, &fold, None)? {
        return Err(SnippetError::Taken(existing));
    }
    let count: i64 = tx.query_row("SELECT COUNT(*) FROM snippets WHERE deleted_at IS NULL", [], |r| r.get(0))?;
    if count as usize >= MAX_SNIPPETS {
        return Err(SnippetError::TooMany);
    }
    let id = new_id();
    tx.execute(
        &format!("INSERT INTO snippets (id, name, fold, body, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})"),
        params![id, name, fold, body],
    )?;
    tx.commit()?;
    drop(guard);
    get(store, &id)?.ok_or(SnippetError::NotFound)
}

/// Make a snippet from a suggestion of a name — "New snippet from clip…": `suggested` if it is a
/// valid name nobody holds, else the first free one made from it (`sig-2`), else `snippet`. The
/// user renames it in the editor that opens on it.
pub fn create_from_suggestion(store: &Store, suggested: &str, body: &str) -> SnippetResult<Snippet> {
    check_body(body)?;
    let base = names::validate(suggested).unwrap_or_else(|_| "snippet".to_owned());
    let id = new_id();
    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM snippets WHERE deleted_at IS NULL", [], |r| r.get(0))?;
        if count as usize >= MAX_SNIPPETS {
            return Err(SnippetError::TooMany);
        }
        let name = free_name(&tx, &base, None)?;
        tx.execute(
            &format!("INSERT INTO snippets (id, name, fold, body, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})"),
            params![id, name, names::fold(&name), body],
        )?;
        tx.commit()?;
    }
    get(store, &id)?.ok_or(SnippetError::NotFound)
}

/// Change a snippet's name, its body, or both. A hidden snippet's body cannot be changed here:
/// the editor never had it (`get`).
pub fn update(store: &Store, id: &str, name: Option<&str>, body: Option<&str>) -> SnippetResult<Snippet> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let secret: bool = tx
        .query_row("SELECT secret FROM snippets WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get::<_, i64>(0))
        .optional()?
        .map(|s| s != 0)
        .ok_or(SnippetError::NotFound)?;
    if let Some(name) = name {
        let name = names::validate(name)?;
        let fold = names::fold(&name);
        if let Some(existing) = holder(&tx, &fold, Some(id))? {
            return Err(SnippetError::Taken(existing));
        }
        tx.execute(&format!("UPDATE snippets SET name = ?2, fold = ?3, updated_at = {NOW} WHERE id = ?1"), params![id, name, fold])?;
    }
    if let Some(body) = body.filter(|_| !secret) {
        check_body(body)?;
        tx.execute(&format!("UPDATE snippets SET body = ?2, updated_at = {NOW} WHERE id = ?1"), params![id, body])?;
    }
    tx.commit()?;
    drop(guard);
    get(store, id)?.ok_or(SnippetError::NotFound)
}

/// Hide a snippet, or show it again.
pub fn set_secret(store: &Store, id: &str, secret: bool) -> SnippetResult<Snippet> {
    let changed = store.conn().execute(
        &format!("UPDATE snippets SET secret = ?2, updated_at = {NOW} WHERE id = ?1 AND deleted_at IS NULL"),
        params![id, i64::from(secret)],
    )?;
    if changed == 0 {
        return Err(SnippetError::NotFound);
    }
    get(store, id)?.ok_or(SnippetError::NotFound)
}

/// Delete a snippet: into the undo window — or, **hidden, erased at once**, as a hidden clip is
/// (`trash`): hiding it was the user saying its text should stop being shown, and a window would
/// keep it.
pub fn delete(store: &Store, id: &str, now: SystemTime) -> SnippetResult<DeletedSnippet> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let (name, secret): (String, bool) = tx
        .query_row("SELECT name, secret FROM snippets WHERE id = ?1 AND deleted_at IS NULL", [id], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? != 0))
        })
        .optional()?
        .ok_or(SnippetError::NotFound)?;
    if secret {
        tx.execute("DELETE FROM snippets WHERE id = ?1", [id])?;
    } else {
        tx.execute(
            &format!("UPDATE snippets SET deleted_at = ?2, updated_at = {NOW} WHERE id = ?1"),
            params![id, trash::stamp(now)],
        )?;
    }
    tx.commit()?;
    Ok(DeletedSnippet { id: id.to_owned(), name, undoable: !secret })
}

/// `name`, or `name-2`, `name-3` … — the first no live snippet holds (⌘Z into a clash, and sync's
/// collision rule, design §5.2).
fn free_name(tx: &Transaction<'_>, name: &str, except: Option<&str>) -> Result<String> {
    if holder(tx, &names::fold(name), except)?.is_none() {
        return Ok(name.to_owned());
    }
    for n in 2.. {
        let suffix = format!("-{n}");
        let room = names::MAX_NAME_CHARS.saturating_sub(suffix.len());
        let candidate = format!("{}{suffix}", name.chars().take(room).collect::<String>());
        if holder(tx, &names::fold(&candidate), except)?.is_none() {
            return Ok(candidate);
        }
    }
    unreachable!("an unbounded range ends only by returning")
}

/// ⌘Z in `;`: the newest deleted snippet, back as it was.
pub fn undo_delete(store: &Store) -> SnippetResult<Snippet> {
    let id = {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let (id, name): (String, String) = tx
            .query_row(
                "SELECT id, name FROM snippets WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC, id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(SnippetError::NothingToUndo)?;
        // The cap holds here as at `create`, as boards' own ⌘Z holds theirs: a snippet made while
        // another waited in the window would otherwise make the thousand and first.
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM snippets WHERE deleted_at IS NULL", [], |r| r.get(0))?;
        if count as usize >= MAX_SNIPPETS {
            return Err(SnippetError::TooMany);
        }
        let name = free_name(&tx, &name, Some(&id))?;
        tx.execute(
            &format!("UPDATE snippets SET deleted_at = NULL, name = ?2, fold = ?3, updated_at = {NOW} WHERE id = ?1"),
            params![id, name, names::fold(&name)],
        )?;
        tx.commit()?;
        id
    };
    get(store, &id)?.ok_or(SnippetError::NotFound)
}

/// The snippets the user deleted that are still in the undo window, by id: as
/// `boards::held_ids` is for boards.
pub fn held_ids(store: &Store) -> Result<std::collections::HashSet<String>> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT id FROM snippets WHERE deleted_at IS NOT NULL")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?)
}

/// Erase the snippets whose undo window ended before `cutoff`. From the delete window's purge.
pub fn purge_deleted(store: &Store, cutoff: &str) -> Result<usize> {
    Ok(store
        .conn()
        .execute("DELETE FROM snippets WHERE deleted_at IS NOT NULL AND deleted_at < ?1", [cutoff])?)
}

/// A paste happened: this Mac's frecency for `;` alone. Never synced (design §5.4).
pub fn mark_used(store: &Store, id: &str) -> Result<()> {
    store.conn().execute(
        &format!("UPDATE snippets SET used_at = {NOW}, use_count = use_count + 1 WHERE id = ?1"),
        [id],
    )?;
    Ok(())
}

/// `{clipboard:back}`'s clip: the text of the `back`-th newest live **text** clip that is **not
/// hidden**, by `last_copied_at` with pins among them (design §4.4) — `None` when there are not
/// that many. Census row C2: the hidden check is `may_index_contents`, which also refuses a clip
/// whose metadata cannot be read — "I cannot tell" must not resolve to "paste its text".
///
/// Read as two index ranges, one per value of `pinned`, merged: `idx_clips_pinned_last_copied`
/// leads with `pinned`, so a single `ORDER BY last_copied_at` over both would sort the history.
///
/// **Only the part of the merge both sides vouch for is read.** A side cut off at its page may
/// have newer rows unread than the other side's older ones, so a clip older than a cut side's
/// last row is not known to be the N-th newest until that side is read further. Reading past it
/// pasted an old pin for `{clipboard}` when a page of pictures hid a newer text clip, and found
/// nothing at all when the newest page of the history was all pictures or hidden clips.
///
/// **And never more than [`CLIPBOARD_SCAN_ROWS`] rows of each side.** The preview reads this on
/// every keystroke in the editor and the `;` list, on the main thread (`snippet_preview` is
/// synchronous): a history of screenshots with no text clip in it used to be read whole to be sure.
/// Past the bound the answer is that there is no such text clip among the newest — what
/// `{clipboard}` says with no text clip at all.
pub fn clipboard_text(store: &Store, back: u8) -> Result<Option<String>> {
    let found = ClipboardClips::newest(store, usize::from(back) + 1)?;
    match found.ids.get(usize::from(back)) {
        Some(id) => clips::plain_text(store, id),
        None => Ok(None),
    }
}

/// The most rows of each side of the recency index one `{clipboard}` lookup reads: a thousand clips
/// in all, of which the hundred `{clipboard:99}` reaches back to are text and not hidden in any
/// history people keep.
pub const CLIPBOARD_SCAN_ROWS: usize = 512;

/// The clips one expansion's `{clipboard:N}`s read, looked up once: the newest text clips that
/// are not hidden, newest first ([`clipboard_text`] says how they are found). Their text is read
/// when it is pasted, by [`ClipboardClips::text`] — and a clip erased, deleted or hidden between
/// the lookup and the read is refused, rather than replaced by the next one or read anyway.
#[derive(Debug, Default)]
pub struct ClipboardClips {
    ids: Vec<String>,
}

impl ClipboardClips {
    /// Up to `want` of the newest text clips, in a bounded read.
    pub fn newest(store: &Store, want: usize) -> Result<Self> {
        if want == 0 {
            return Ok(Self::default());
        }
        // Enough rows from each side to be sure of `want` text clips, hidden ones and images
        // aside, without reading the history: a page, then four times as much while a page was
        // not enough — up to the bound.
        let mut take = (want * 4).clamp(32, CLIPBOARD_SCAN_ROWS);
        loop {
            let Newest { candidates, horizon } = newest_candidates(store, take)?;
            let usable: Vec<&Candidate> = candidates
                .iter()
                .take_while(|c| horizon.as_ref().is_none_or(|h| (&c.at, &c.id) >= (&h.0, &h.1)))
                .filter(|c| clips::may_index_contents(&c.meta) && carries_text(&c.kind))
                .collect();
            if usable.len() >= want || horizon.is_none() || take >= CLIPBOARD_SCAN_ROWS {
                return Ok(Self { ids: usable.into_iter().take(want).map(|c| c.id.clone()).collect() });
            }
            take = take.saturating_mul(4).min(CLIPBOARD_SCAN_ROWS);
        }
    }

    /// How many were found.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The source id at `back`, for a writer that must keep the same clip's provenance through
    /// expansion and the eventual pasteboard write.
    pub(crate) fn id(&self, back: u8) -> Option<&str> {
        self.ids.get(usize::from(back)).map(String::as_str)
    }

    /// The text of the clip `back` from the newest: `Ok(None)` past the ones found, and refused
    /// when that clip has been erased, deleted into the window, or hidden since it was looked up.
    pub fn text(&self, store: &Store, back: u8) -> std::result::Result<Option<String>, String> {
        let Some(id) = self.ids.get(usize::from(back)) else { return Ok(None) };
        let text = clips::plain_text(store, id).map_err(|e| e.to_string())?;
        // Whether it is still shown, asked AFTER the read: what is returned is then the text of a
        // clip that is live and not hidden at the moment it is used. The lookup left hidden clips
        // out, but a hide between it and here — ⌥S on the main thread while `snippet_paste` runs on
        // a worker, or sync applying another Mac's — was read, pasted, and drawn by the preview
        // (census row C2). `a_clipboard_clip_hidden_between_the_lookup_and_the_read_is_refused`.
        let shown = store
            .conn()
            .query_row("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|e| e.to_string())?
            .map(|meta| clips::may_index_contents(&meta));
        match (text, shown) {
            (Some(text), Some(true)) => Ok(Some(text)),
            (_, Some(false)) => Err("that clip has been hidden".to_owned()),
            _ => Err("that clip is gone".to_owned()),
        }
    }
}

/// One clip [`newest_candidates`] read: enough to judge it, and its place in the order.
struct Candidate {
    id: String,
    kind: String,
    meta: String,
    at: String,
}

fn carries_text(kind: &str) -> bool {
    crate::contracts::ClipKind::from_str_opt(kind).is_some_and(crate::actions::carries_text)
}

/// What [`newest_candidates`] read.
struct Newest {
    /// The `take` newest live clips of each side of `pinned`, merged newest first.
    candidates: Vec<Candidate>,
    /// The newest of the last rows of the sides that filled their page, `(at, id)`. Everything at
    /// or above it is in its true place; below it, a side may have unread rows that belong in
    /// between. `None` when neither side was cut off, so the merge is the whole history.
    horizon: Option<(String, String)>,
}

/// The `take` newest live clips of each side of `pinned`, merged, and how far the merge holds.
fn newest_candidates(store: &Store, take: usize) -> Result<Newest> {
    let conn = store.conn();
    let mut out: Vec<Candidate> = Vec::new();
    let mut horizon: Option<(String, String)> = None;
    for pinned in [0, 1] {
        let mut stmt = conn.prepare_cached(NEWEST_SIDE_SQL)?;
        let rows = stmt.query_map(params![pinned, i64::try_from(take).unwrap_or(i64::MAX)], |r| {
            Ok(Candidate { id: r.get(0)?, kind: r.get(1)?, meta: r.get(2)?, at: r.get(3)? })
        })?;
        let side: Vec<Candidate> = rows.collect::<rusqlite::Result<_>>()?;
        if side.len() >= take {
            // `None` is below every edge, so this keeps the newer of the two sides' edges.
            horizon = horizon.max(side.last().map(|last| (last.at.clone(), last.id.clone())));
        }
        out.extend(side);
    }
    out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
    Ok(Newest { candidates: out, horizon })
}

/// One side of [`newest_candidates`]: an index range of `idx_clips_pinned_last_copied`.
const NEWEST_SIDE_SQL: &str = "SELECT id, kind, meta_json, last_copied_at FROM clips
          WHERE pinned = ?1 AND deleted_at IS NULL
          ORDER BY last_copied_at DESC, id DESC LIMIT ?2";

// ─── Sync's executors (phase 2) ──────────────────────────────────────────────

/// A snippet as sync resolved it. `name` already suffixed by the planner if two live snippets fold
/// to one (design §5.2).
#[derive(Clone, PartialEq, Eq)]
pub struct SyncedSnippet {
    pub id: String,
    pub name: String,
    pub body: String,
    pub secret: bool,
}

impl std::fmt::Debug for SyncedSnippet {
    /// A body is the user's writing: its length, never its text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncedSnippet")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("body", &format_args!("<{} chars>", self.body.chars().count()))
            .field("secret", &self.secret)
            .finish()
    }
}

/// Write a snippet as another Mac left it. **A snippet hidden here stays hidden and keeps its own
/// body**: it never left this Mac, so another Mac's view of it is older than this one (design §5.4).
/// A name that is not valid here (a newer build's rules) is replaced by one that is.
pub fn apply_synced(store: &Store, snippet: &SyncedSnippet) -> Result<()> {
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let hidden_here: bool = tx
        .query_row("SELECT secret FROM snippets WHERE id = ?1", [&snippet.id], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some_and(|s| s != 0);
    let name = names::validate(&snippet.name).unwrap_or_else(|_| "snippet".to_owned());
    let name = free_name(&tx, &name, Some(&snippet.id))?;
    // Cut only past the cap as `check_body` counts it: a body at the cap whose escapes take it
    // past 65,536 raw characters is whole, as it is on the Mac that wrote it.
    let body: String = if body_chars(&snippet.body) <= MAX_BODY_CHARS {
        snippet.body.clone()
    } else {
        snippet.body.chars().take(MAX_BODY_CHARS).collect()
    };
    if hidden_here {
        tx.execute(
            &format!("UPDATE snippets SET name = ?2, fold = ?3, deleted_at = NULL, updated_at = {NOW} WHERE id = ?1"),
            params![snippet.id, name, names::fold(&name)],
        )?;
    } else {
        tx.execute(
            &format!(
                "INSERT INTO snippets (id, name, fold, body, secret, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, {NOW}, {NOW})
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, fold = excluded.fold, body = excluded.body,
                                                secret = excluded.secret, deleted_at = NULL, updated_at = {NOW}"
            ),
            params![snippet.id, name, names::fold(&name), body, i64::from(snippet.secret)],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// A snippet another Mac deleted: into this Mac's undo window — or, **hidden here, erased at once**,
/// as [`delete`] erases one: the other Mac saw it before it was hidden, and its removal must not be
/// the door that puts a hidden snippet's body into a window a hidden one never waits in.
pub fn apply_synced_removal(store: &Store, id: &str, now: SystemTime) -> Result<()> {
    let conn = store.conn();
    conn.execute("DELETE FROM snippets WHERE id = ?1 AND deleted_at IS NULL AND secret <> 0", [id])?;
    conn.execute(
        &format!("UPDATE snippets SET deleted_at = ?2, updated_at = {NOW} WHERE id = ?1 AND deleted_at IS NULL"),
        params![id, trash::stamp(now)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};

    fn clip(store: &Store, hash: &str, kind: ClipKind, text: &str, at: &str) -> crate::contracts::Clip {
        clips::insert(
            store,
            &NewClip {
                id: clips::new_id(),
                kind,
                hash: hash.to_owned(),
                preview_text: text.to_owned(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: if kind == ClipKind::Image { "public.png".into() } else { "public.utf8-plain-text".into() },
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: at.to_owned(),
            },
        )
        .unwrap()
    }

    /// Re-check of #21's escape: the `;` list shows what a snippet pastes — `\\{date}` pastes
    /// `{date}`, so the row says `{date}`; a live placeholder is shown as written.
    #[test]
    fn the_list_shows_what_a_snippet_pastes_not_its_escapes() {
        let s = Store::open_in_memory().unwrap();
        let made = create(&s, "code", "const \\{date} = props; \\\\{time} {date}").unwrap();
        let row = list(&s).unwrap().into_iter().find(|x| x.id == made.id).unwrap();
        assert_eq!(row.preview, "const {date} = props; \\{time} {date}");
    }

    /// Re-check of #21's escape: the cap counts the body with its escapes gone, so the backslashes
    /// "New snippet from clip…" adds never make a body too long — on any of the store's doors.
    #[test]
    fn the_cap_never_counts_an_escape() {
        let s = Store::open_in_memory().unwrap();
        let mut text = "x".repeat(MAX_BODY_CHARS - 6);
        text.push_str("{date}");
        let escaped = crate::snippets::template::escape(&text);
        assert!(escaped.chars().count() > MAX_BODY_CHARS, "the premise: the escape lengthened it");
        let at_cap = create(&s, "atcap", &escaped).expect("a body that pastes at the cap is not too long");
        update(&s, &at_cap.id, None, Some(&escaped)).expect("and the editor can save it back");
        assert!(matches!(create(&s, "over", &format!("{escaped}y")), Err(SnippetError::TooLong)));
        apply_synced(&s, &SyncedSnippet { id: new_id(), name: "synced".into(), body: escaped.clone(), secret: false }).unwrap();
        let synced = list(&s).unwrap().into_iter().find(|x| x.name == "synced").unwrap();
        assert_eq!(get(&s, &synced.id).unwrap().unwrap().body.as_deref(), Some(escaped.as_str()), "sync cut a body at the cap short");
    }

    #[test]
    fn a_snippet_is_made_under_a_valid_free_name() {
        let s = Store::open_in_memory().unwrap();
        let sig = create(&s, "sig", "Best, Sam").unwrap();
        assert_eq!((sig.name.as_str(), sig.body.as_deref()), ("sig", Some("Best, Sam")));
        assert!(matches!(create(&s, "SIG", "x"), Err(SnippetError::Taken(n)) if n == "sig"));
        assert!(matches!(create(&s, "my sig", "x"), Err(SnippetError::Name(NameProblem::Space))));
        assert!(matches!(create(&s, "long", &"x".repeat(MAX_BODY_CHARS + 1)), Err(SnippetError::TooLong)));
        let renamed = update(&s, &sig.id, Some("signature"), None).unwrap();
        assert_eq!(renamed.name, "signature");
        assert!(create(&s, "sig", "the name is free again").is_ok());
    }

    #[test]
    fn a_snippets_unicode_body_survives_edit_delete_and_undo() {
        let s = Store::open_in_memory().unwrap();
        let made = create(&s, "greeting", "café cafe\u{301} مرحبا 👩‍👩‍👧‍👦").unwrap();
        let edited = "日本語 🏳️‍🌈\r\nsecond line";
        update(&s, &made.id, None, Some(edited)).unwrap();
        assert_eq!(body_for_paste(&s, &made.id).unwrap(), Some((edited.to_owned(), false)));
        assert!(list(&s).unwrap()[0].preview.contains("日本語"));

        let deleted = delete(&s, &made.id, SystemTime::now()).unwrap();
        assert!(deleted.undoable);
        let restored = undo_delete(&s).unwrap();
        assert_eq!(restored.name, "greeting");
        assert_eq!(body_for_paste(&s, &restored.id).unwrap(), Some((edited.to_owned(), false)));
    }

    #[test]
    fn a_suggested_name_that_is_taken_or_invalid_becomes_a_free_one() {
        let s = Store::open_in_memory().unwrap();
        create(&s, "prod", "x").unwrap();
        assert_eq!(create_from_suggestion(&s, "prod", "y").unwrap().name, "prod-2");
        assert_eq!(create_from_suggestion(&s, "not a name!", "z").unwrap().name, "snippet");
        assert_eq!(create_from_suggestion(&s, "", "z").unwrap().name, "snippet-2");
    }

    #[test]
    fn the_thousand_and_first_snippet_is_refused() {
        let s = Store::open_in_memory().unwrap();
        {
            let conn = s.conn();
            for i in 0..MAX_SNIPPETS {
                conn.execute(
                    "INSERT INTO snippets (id, name, fold, body, created_at, updated_at) VALUES (?1, ?2, ?2, '', 'x', 'x')",
                    params![format!("id{i}"), format!("s{i}")],
                )
                .unwrap();
            }
        }
        assert!(matches!(create(&s, "one-more", ""), Err(SnippetError::TooMany)));
    }

    /// ⌘Z is held to the cap too: one deleted, one made in its place, and the undo would be the
    /// thousand and first.
    #[test]
    fn undoing_a_delete_is_refused_at_the_cap() {
        let s = Store::open_in_memory().unwrap();
        {
            let conn = s.conn();
            for i in 0..MAX_SNIPPETS {
                conn.execute(
                    "INSERT INTO snippets (id, name, fold, body, created_at, updated_at) VALUES (?1, ?2, ?2, '', 'x', 'x')",
                    params![format!("id{i}"), format!("s{i}")],
                )
                .unwrap();
            }
        }
        delete(&s, "id0", SystemTime::now()).unwrap();
        create(&s, "in-its-place", "").unwrap();
        assert!(matches!(undo_delete(&s), Err(SnippetError::TooMany)));
        assert_eq!(list(&s).unwrap().len(), MAX_SNIPPETS);
    }

    /// Census rows S1 and S2: a hidden snippet's body is in no row and in no editor.
    #[test]
    fn a_hidden_snippets_body_reaches_no_list_and_no_editor() {
        let s = Store::open_in_memory().unwrap();
        let pw = create(&s, "pw", "hunter2 {input:Site}").unwrap();
        set_secret(&s, &pw.id, true).unwrap();
        let row = list(&s).unwrap().pop().unwrap();
        assert_eq!((row.preview.as_str(), row.secret), ("", true));
        assert_eq!(row.inputs, vec![SnippetInput { label: "Site".into(), default: None }], "a label is not the secret");
        assert_eq!(get(&s, &pw.id).unwrap().unwrap().body, None);
        assert!(!format!("{:?}", (list(&s).unwrap(), get(&s, &pw.id).unwrap())).contains("hunter2"));
        // Its body cannot be overwritten from an editor that never had it.
        update(&s, &pw.id, None, Some("replaced")).unwrap();
        assert_eq!(body_for_paste(&s, &pw.id).unwrap(), Some(("hunter2 {input:Site}".to_owned(), true)));
        set_secret(&s, &pw.id, false).unwrap();
        assert_eq!(get(&s, &pw.id).unwrap().unwrap().body.as_deref(), Some("hunter2 {input:Site}"));
    }

    /// Census row S1, its questions: a hidden snippet's are listed by label alone. A default is the
    /// body's own text, and the input sheet drew it in the field it prefilled.
    #[test]
    fn a_hidden_snippets_defaults_stay_with_its_body() {
        let s = Store::open_in_memory().unwrap();
        let pin = create(&s, "pin", "PIN: {input:Card=4821}").unwrap();
        set_secret(&s, &pin.id, true).unwrap();
        let row = list(&s).unwrap().pop().unwrap();
        assert_eq!(row.inputs, vec![SnippetInput { label: "Card".into(), default: None }]);
        assert!(!format!("{:?}", list(&s).unwrap()).contains("4821"));
        set_secret(&s, &pin.id, false).unwrap();
        assert_eq!(list(&s).unwrap()[0].inputs[0].default.as_deref(), Some("4821"), "the control: shown, it has its default");
    }

    #[test]
    fn deleting_waits_in_the_window_and_a_hidden_snippet_is_erased_at_once() {
        let s = Store::open_in_memory().unwrap();
        let sig = create(&s, "sig", "Best").unwrap();
        let pw = create(&s, "pw", "hunter2").unwrap();
        set_secret(&s, &pw.id, true).unwrap();
        assert!(delete(&s, &sig.id, SystemTime::now()).unwrap().undoable);
        assert!(!delete(&s, &pw.id, SystemTime::now()).unwrap().undoable);
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM snippets WHERE body LIKE '%hunter2%'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a hidden snippet's row is gone, not held");
        assert!(list(&s).unwrap().is_empty());
        create(&s, "SIG", "another").unwrap();
        assert_eq!(undo_delete(&s).unwrap().name, "sig-2", "back beside the snippet that took its name");
        assert!(matches!(undo_delete(&s), Err(SnippetError::NothingToUndo)));
    }

    #[test]
    fn a_deleted_snippet_is_purged_only_after_its_window() {
        let s = Store::open_in_memory().unwrap();
        let sig = create(&s, "sig", "Best").unwrap();
        let then = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        delete(&s, &sig.id, then).unwrap();
        assert_eq!(purge_deleted(&s, &trash::stamp(then)).unwrap(), 0);
        assert_eq!(purge_deleted(&s, &trash::stamp(then + std::time::Duration::from_millis(1))).unwrap(), 1);
    }

    #[test]
    fn the_most_used_snippet_is_listed_first() {
        let s = Store::open_in_memory().unwrap();
        let a = create(&s, "a", "").unwrap();
        let b = create(&s, "b", "").unwrap();
        mark_used(&s, &b.id).unwrap();
        mark_used(&s, &b.id).unwrap();
        mark_used(&s, &a.id).unwrap();
        let order: Vec<String> = list(&s).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(order, ["b", "a"]);
    }

    /// Census row C2: `{clipboard}` is the newest text clip, pins among them, and never a hidden
    /// one or a picture.
    #[test]
    fn the_clipboard_placeholder_skips_hidden_clips() {
        let s = Store::open_in_memory().unwrap();
        clip(&s, "h1", ClipKind::Text, "oldest", "2026-10-29T10:00:00Z");
        let pin = clip(&s, "h2", ClipKind::Text, "pinned one", "2026-10-29T10:00:01Z");
        clips::set_pinned(&s, &pin.id, true).unwrap();
        clip(&s, "h3", ClipKind::Image, "a picture", "2026-10-29T10:00:02Z");
        let hidden = clip(&s, "h4", ClipKind::Text, "hunter2", "2026-10-29T10:00:03Z");
        clips::set_secret(&s, &hidden.id, true).unwrap();
        clip(&s, "h5", ClipKind::Text, "newest", "2026-10-29T10:00:04Z");
        assert_eq!(clipboard_text(&s, 0).unwrap().as_deref(), Some("newest"));
        assert_eq!(clipboard_text(&s, 1).unwrap().as_deref(), Some("pinned one"), "the hidden clip and the image are passed over");
        assert_eq!(clipboard_text(&s, 2).unwrap().as_deref(), Some("oldest"));
        assert_eq!(clipboard_text(&s, 3).unwrap(), None);
        // A clip whose metadata cannot be read is treated as hidden.
        s.conn().execute("UPDATE clips SET meta_json = '{not json' WHERE hash = 'h5'", []).unwrap();
        assert_eq!(clipboard_text(&s, 0).unwrap().as_deref(), Some("pinned one"));
    }

    /// `{clipboard}` is the newest text clip however many pictures and hidden clips are newer than
    /// it — and a pin is never taken for it while a newer clip waits past the first page of the
    /// other side of the index. Both went wrong when the merge was read past what it could vouch
    /// for: no text clip at all behind forty screenshots, and an old pin pasted in its place.
    #[test]
    fn the_clipboard_placeholder_reads_past_a_page_of_pictures_and_never_skips_a_newer_clip() {
        let s = Store::open_in_memory().unwrap();
        clip(&s, "t", ClipKind::Text, "the text", "2026-10-29T09:00:00Z");
        for i in 0..40 {
            clip(&s, &format!("i{i}"), ClipKind::Image, "a screenshot", &format!("2026-10-29T10:{i:02}:00Z"));
        }
        assert_eq!(clipboard_text(&s, 0).unwrap().as_deref(), Some("the text"), "forty pictures hid the only text clip");

        let pin = clip(&s, "p", ClipKind::Text, "an old pin", "2026-10-28T09:00:00Z");
        clips::set_pinned(&s, &pin.id, true).unwrap();
        assert_eq!(clipboard_text(&s, 0).unwrap().as_deref(), Some("the text"), "an older pin was taken for the newest text clip");
        assert_eq!(clipboard_text(&s, 1).unwrap().as_deref(), Some("an old pin"));
        assert_eq!(clipboard_text(&s, 2).unwrap(), None);

        // The same on the other side: a page of hidden clips (hiding pins one) over a named pin.
        let s = Store::open_in_memory().unwrap();
        let named = clip(&s, "n", ClipKind::Text, "the named pin", "2026-10-29T08:00:00Z");
        clips::set_pinned(&s, &named.id, true).unwrap();
        for i in 0..40 {
            let hidden = clip(&s, &format!("s{i}"), ClipKind::Text, "hunter2", &format!("2026-10-29T10:{i:02}:00Z"));
            clips::set_secret(&s, &hidden.id, true).unwrap();
        }
        clip(&s, "o", ClipKind::Text, "older and unpinned", "2026-10-29T07:00:00Z");
        assert_eq!(clipboard_text(&s, 0).unwrap().as_deref(), Some("the named pin"));
        assert_eq!(clipboard_text(&s, 1).unwrap().as_deref(), Some("older and unpinned"));
    }

    /// SQLite's VM steps while `f` runs: a count, the same on every machine, not a clock.
    fn steps<T>(s: &Store, f: impl FnOnce() -> T) -> (T, u64) {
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

    /// The preview reads `{clipboard}` on every keystroke in the editor and the `;` list, on the
    /// main thread (`snippet_preview` is synchronous). However few of the history's clips carry
    /// text, it reads a bounded part of it: a history of screenshots five times as long costs it
    /// the same — and finds nothing, rather than reading every row to be sure.
    #[test]
    fn the_clipboard_placeholder_reads_a_bounded_part_of_a_history_with_no_text() {
        let history = |n: usize| {
            let s = Store::open_in_memory().unwrap();
            for i in 0..n {
                let at = clips::iso8601(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_793_232_000 + i as u64));
                clip(&s, &format!("i{i}"), ClipKind::Image, "a screenshot", &at);
            }
            s
        };
        let (short, long) = (history(1_000), history(5_000));
        for back in [0u8, 99] {
            let (found_short, read_short) = steps(&short, || clipboard_text(&short, back).unwrap());
            let (found_long, read_long) = steps(&long, || clipboard_text(&long, back).unwrap());
            assert_eq!((found_short, found_long), (None, None));
            assert!(
                read_long * 10 <= read_short * 11,
                "{{clipboard:{back}}} took {read_long} steps over 5,000 screenshots and {read_short} over 1,000: it reads the history"
            );
        }
    }

    /// Census row C2 across the gap between the lookup and the read: an expansion looks its
    /// `{clipboard:N}`s up once and reads each as it is pasted, so a clip hidden in between — ⌥S on
    /// the main thread while `snippet_paste` runs on a worker, or sync applying another Mac's hide —
    /// was read anyway, pasted, and drawn by the preview in the webview. Refused, as an erased one
    /// is; and the clip that is newest now is the next lookup's.
    #[test]
    fn a_clipboard_clip_hidden_between_the_lookup_and_the_read_is_refused() {
        let s = Store::open_in_memory().unwrap();
        clip(&s, "h1", ClipKind::Text, "the older clip", "2026-10-29T10:00:00Z");
        let newest = clip(&s, "h2", ClipKind::Text, "hunter2", "2026-10-29T10:00:01Z");
        let found = ClipboardClips::newest(&s, 1).unwrap();
        assert_eq!(found.len(), 1);

        clips::set_secret(&s, &newest.id, true).unwrap();
        let read = found.text(&s, 0);
        assert!(!format!("{read:?}").contains("hunter2"), "a clip hidden since the lookup was read: {read:?}");
        assert!(read.is_err(), "a hidden clip is refused, not passed over for another: {read:?}");
        let again = ClipboardClips::newest(&s, 1).unwrap();
        assert_eq!(again.text(&s, 0).unwrap().as_deref(), Some("the older clip"));
    }

    /// `recovery::second_look` judges a plain error by whether the file's schema is, byte for byte,
    /// the one the migrations write at its version; a "no" moves the history aside. Boards, snippets
    /// and `board_census` are rows and triggers, never schema written at run time: a v10 history in
    /// full use — clips on boards hidden, re-keyed and erased, boards deleted and purged, snippets
    /// hidden and deleted, both Clears, Erase everything — is still Dibs's own, so a plain error
    /// met on it moves nothing.
    #[test]
    fn a_history_using_boards_and_snippets_is_still_the_schema_dibs_writes() {
        use crate::store::{boards, recovery};
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("dibs.db");
        {
            let s = Store::open(&db).unwrap();
            let a = boards::create(&s, "Acme").unwrap();
            let b = boards::create(&s, "Later").unwrap();
            let ids: Vec<String> = (0..4)
                .map(|i| clip(&s, &format!("h{i}"), ClipKind::Text, &format!("clip {i}"), &format!("2026-10-29T10:00:0{i}Z")).id)
                .collect();
            boards::add(&s, &a.id, &ids).unwrap();
            boards::add(&s, &b.id, &ids[..2]).unwrap();
            clips::set_secret(&s, &ids[1], true).unwrap();
            s.conn().execute("UPDATE clips SET hash = 'rekeyed' WHERE id = ?1", [&ids[2]]).unwrap();
            clips::delete(&s, &ids[3]).unwrap();
            boards::delete(&s, &b.id, SystemTime::now()).unwrap();
            trash::purge_trash_at(&s, 0, SystemTime::now() + std::time::Duration::from_secs(86_400)).unwrap();
            let pw = create(&s, "pw", "hunter2 {clipboard}").unwrap();
            set_secret(&s, &pw.id, true).unwrap();
            let sig = create(&s, "sig", "Best").unwrap();
            delete(&s, &sig.id, SystemTime::now()).unwrap();
            ClipboardClips::newest(&s, 2).unwrap();
            clips::clear(&s, true).unwrap();
            clips::clear(&s, false).unwrap();
            trash::forget_everything(&s).unwrap();
        }
        assert!(!recovery::schema_contradicts(&db), "a history Dibs wrote, boards and snippets in use, was judged damaged");
        drop(recovery::open_or_recover(&db).unwrap());
    }

    /// Two index ranges, never a sort of the history.
    #[test]
    fn the_clipboard_read_walks_the_recency_index() {
        let s = Store::open_in_memory().unwrap();
        let conn = s.conn();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {NEWEST_SIDE_SQL}")).unwrap();
        let plan: Vec<String> = stmt.query_map(params![0, 10], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect();
        assert!(plan.iter().any(|step| step.contains("idx_clips_pinned_last_copied")), "{plan:?}");
        // A tie on the second is ordered by id as it is read ("LAST TERM"); the history is never sorted.
        assert!(!plan.iter().any(|step| step.contains("TEMP B-TREE FOR ORDER BY")), "{plan:?}");
    }

    #[test]
    fn a_synced_snippet_never_overwrites_one_hidden_here() {
        let s = Store::open_in_memory().unwrap();
        let pw = create(&s, "pw", "the local secret").unwrap();
        set_secret(&s, &pw.id, true).unwrap();
        apply_synced(&s, &SyncedSnippet { id: pw.id.clone(), name: "pw".into(), body: "an older body".into(), secret: false }).unwrap();
        assert_eq!(body_for_paste(&s, &pw.id).unwrap(), Some(("the local secret".to_owned(), true)));
        apply_synced(&s, &SyncedSnippet { id: "remote".into(), name: "PW".into(), body: "remote".into(), secret: false }).unwrap();
        let names: Vec<String> = list(&s).unwrap().into_iter().map(|r| r.name).collect();
        assert!(names.iter().any(|n| n.eq_ignore_ascii_case("pw-2")), "a name clash is suffixed, not merged: {names:?}");
        apply_synced_removal(&s, "remote", SystemTime::now()).unwrap();
        assert_eq!(list(&s).unwrap().len(), 1);
        assert!(!format!("{:?}", SyncedSnippet { id: "x".into(), name: "n".into(), body: "hunter2".into(), secret: true }).contains("hunter2"));
    }

    /// A removal from another Mac (which saw the snippet before it was hidden here) erases a hidden
    /// snippet as ⌥⌫ does — never into the undo window, which holds no hidden snippet's body.
    #[test]
    fn a_synced_removal_of_a_snippet_hidden_here_erases_it() {
        let s = Store::open_in_memory().unwrap();
        let pw = create(&s, "pw", "hunter2").unwrap();
        set_secret(&s, &pw.id, true).unwrap();
        apply_synced_removal(&s, &pw.id, SystemTime::now()).unwrap();
        let rows: i64 = s.conn().query_row("SELECT COUNT(*) FROM snippets WHERE body LIKE '%hunter2%'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a hidden snippet's body waits in the undo window");
        assert!(matches!(undo_delete(&s), Err(SnippetError::NothingToUndo)));
        // The control: a shown one goes into the window, and ⌘Z brings it back.
        let sig = create(&s, "sig", "Best").unwrap();
        apply_synced_removal(&s, &sig.id, SystemTime::now()).unwrap();
        assert_eq!(undo_delete(&s).unwrap().name, "sig");
    }
}
