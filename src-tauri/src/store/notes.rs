//! QuickNotes — text the user *wrote*, rather than text they copied.
//!
//! ## Why this is not a `clips` row
//!
//! A clip is **immutable and content-addressed by its hash**. That is what makes
//! dedupe a `UNIQUE` index (spec §7.1 step 5) and what makes the M4 sync merge
//! nearly free — union by hash, with no write conflict to resolve (§16.2). A note
//! is edited, so its content changes under a stable identity. There is no way to
//! put mutable rows in `clips` without either breaking that invariant or rehashing
//! on every keystroke, which changes a row's identity as the user types.
//!
//! Eviction is the second reason. Every budget in `clips` spares only pinned rows,
//! so a note there would have to be permanently pinned to be safe — expressing
//! "never delete this" through a flag that also means "sort to the top". Notes are
//! never evicted, and that is a property of this table rather than of a column
//! someone could clear.
//!
//! ## What it shares with clips, on purpose
//!
//! The `⌥<letter>` alias space, so ⌥T reaches the thing you called T whether you
//! wrote it or copied it. And the action registry: an action operates on text, and a
//! note is text, so every one of the 23 transforms already applies to a note without
//! knowing notes exist.

use super::{Result, Store};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How much of a note's body a list row carries.
///
/// A note can be arbitrarily long and the list shows one line of it, so sending the
/// whole body for every row would be bytes the UI immediately discards — the same
/// argument as `Clip::preview_text`. The editor fetches the full body by id.
const PREVIEW_CHARS: usize = 200;

/// A note as a list row renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct NoteSummary {
    pub id: String,
    /// May be empty: a note is usable the moment you start typing, and demanding a
    /// title first is the friction QuickNotes exists to remove.
    pub title: String,
    /// First [`PREVIEW_CHARS`] characters of the body, for the row's second line.
    pub preview: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned: bool,
    pub pin_alias: Option<String>,
}

/// A note with its full body, for the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned: bool,
    pub pin_alias: Option<String>,
}

/// A time-sortable id, matching `clips::new_id`. uuidv7 embeds a millisecond
/// timestamp, so `ORDER BY id` agrees with creation order.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Timestamps come from SQLite, not from Rust — the convention `conversations`
/// established and documents. One clock for every row, so two writes cannot
/// disagree about "now" because they crossed a process boundary in between.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// The `updated_at` a write sets: now — or, when the clock has not moved past the last write (two
/// writes inside one millisecond, or a clock set back), a millisecond after it. So every write
/// changes it, which is what makes it the token a guarded save compares ([`update_if_unchanged`]):
/// a write that left it as it was would be a change the guard could not see. A value the date
/// functions cannot read falls back to now rather than to `NULL`, which the column refuses.
const NEXT: &str = "CASE WHEN strftime('%Y-%m-%dT%H:%M:%fZ','now') > updated_at \
     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') \
     ELSE COALESCE(strftime('%Y-%m-%dT%H:%M:%fZ', julianday(updated_at) + 1.0 / 86400000.0), \
                   strftime('%Y-%m-%dT%H:%M:%fZ','now')) END";

/// What a guarded save did ([`update_if_unchanged`]). On the wire as `{"outcome": …}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum Saved {
    /// Written. The note as stored now — its `updated_at` is the next save's `base`.
    Written { note: Note },
    /// Gone: deleted while the editor had it open.
    Gone,
    /// **Not** written: someone else wrote the note after the copy the editor started from — the
    /// main notes view, a sticky, Ask, or another Mac through sync. The note as it is now, so the
    /// editor can say so and let the user choose; neither edit is dropped silently.
    Changed { note: Note },
}

/// The first `PREVIEW_CHARS` characters, on a single line.
///
/// Counted in **chars**, not bytes: `chars().take()` cannot split a character, so
/// there is no boundary arithmetic to get wrong and no panic to guard against.
/// Newlines collapse to spaces because a row is one line and a raw `\n` would
/// otherwise render as nothing, making a multi-line note look empty.
fn preview_of(body: &str) -> String {
    let flattened: String = body
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    flattened.trim().chars().take(PREVIEW_CHARS).collect()
}

/// Create an empty note and return it.
///
/// Empty on purpose. QuickNotes is for the thought you have *now*, so the flow is
/// "press the key, start typing" — not "press the key, name it, then type". The
/// title and body arrive through [`update`] as the user writes.
pub fn create(store: &Store) -> Result<Note> {
    let id = new_id();

    store.conn().execute(
        &format!(
            "INSERT INTO notes (id, title, body, created_at, updated_at)
             VALUES (?1, '', '', {NOW}, {NOW})"
        ),
        params![id],
    )?;

    // Read back rather than constructing the return value, so the timestamps the
    // caller sees are the ones SQLite actually stored. Building them in Rust would
    // be a second opinion about the same instant.
    get(store, &id)?.ok_or(super::StoreError::Sqlite(
        rusqlite::Error::QueryReturnedNoRows,
    ))
}

/// A note with words already in it, in one write — "Make a note" from a clip
/// (`stickies::from_clip`): an empty note followed by an update would leave an empty note
/// behind if the second write failed.
pub fn create_with(store: &Store, title: &str, body: &str) -> Result<Note> {
    let id = new_id();
    store.conn().execute(
        &format!(
            "INSERT INTO notes (id, title, body, created_at, updated_at)
             VALUES (?1, ?2, ?3, {NOW}, {NOW})"
        ),
        params![id, title.trim(), body],
    )?;
    get(store, &id)?.ok_or(super::StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
}

/// Add `text` to the end of a note's body, in **one statement**: the join and the write together,
/// so nothing written between a read and a write is overwritten (Ask's "append to a note", the
/// re-check of st040 #12 — it read the note, joined in Rust and wrote the whole body back, a
/// last-writer write over a sticky's save). The joiner is a blank line, or a line break when the
/// body ends in one, or nothing when it ends in two or is empty. `Ok(None)` for a note that is gone.
pub fn append(store: &Store, id: &str, text: &str) -> Result<Option<Note>> {
    store
        .conn()
        .query_row(
            &format!(
                "UPDATE notes SET body = body ||
                        CASE WHEN body = '' OR substr(body, -2) = char(10) || char(10) THEN ''
                             WHEN substr(body, -1) = char(10) THEN char(10)
                             ELSE char(10) || char(10) END || ?2,
                    updated_at = {NEXT}
                  WHERE id = ?1
              RETURNING id, title, body, created_at, updated_at, pinned, pin_alias"
            ),
            params![id, text],
            row_to_note,
        )
        .optional()
        .map_err(Into::into)
}

/// What a guarded delete did ([`delete_if_unchanged`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removed {
    Deleted,
    /// Already gone.
    Gone,
    /// **Not** deleted: written since `base`. The note as it is now.
    Changed(Note),
}

/// Delete a note **only if nobody has written it since `base`** (its `updated_at` then) — the
/// Undo of "Make a note" (`stickies::from_clip`), which must take back the note it made and never
/// words typed into it since: those are the user's, and an Undo that deleted them would be a
/// destructive verb that did not ask.
pub fn delete_if_unchanged(store: &Store, id: &str, base: &str) -> Result<Removed> {
    let changed = store
        .conn()
        .execute("DELETE FROM notes WHERE id = ?1 AND updated_at = ?2", params![id, base])?;
    if changed > 0 {
        return Ok(Removed::Deleted);
    }
    Ok(match get(store, id)? {
        None => Removed::Gone,
        Some(now) => Removed::Changed(now),
    })
}

/// Overwrite a note's title and body, returning it as stored.
///
/// `updated_at` moves on every write, because recency is how the list is ordered
/// and the note you just touched is the one you want to see first.
///
/// `Ok(None)` for an id that is gone — the same contract as `clips::get`. A note
/// deleted in one surface while another still has it open is ordinary, not a
/// failure anyone needs to handle.
pub fn update(store: &Store, id: &str, title: &str, body: &str) -> Result<Option<Note>> {
    let changed = store.conn().execute(
        &format!("UPDATE notes SET title = ?2, body = ?3, updated_at = {NEXT} WHERE id = ?1"),
        params![id, title.trim(), body],
    )?;

    if changed == 0 {
        return Ok(None);
    }
    get(store, id)
}

/// Overwrite a note's title and body **only if nobody has written it since `base`** — the
/// `updated_at` of the copy the editor started from. A compare-and-set, so two editors of one note
/// (the main notes view and a sticky, Ask's append, another Mac's edit arriving through sync)
/// cannot overwrite each other's words without either knowing: the later save is refused with the
/// note as it is now ([`Saved::Changed`]), and the editor says so.
///
/// One statement for the check and the write (`RETURNING`), so nothing can land between them. A
/// refusal where the note already holds exactly this text is no conflict — nothing would be lost
/// either way — and is answered as written.
pub fn update_if_unchanged(store: &Store, id: &str, title: &str, body: &str, base: &str) -> Result<Saved> {
    let title = title.trim();
    let written = store
        .conn()
        .query_row(
            &format!(
                "UPDATE notes SET title = ?2, body = ?3, updated_at = {NEXT}
                  WHERE id = ?1 AND updated_at = ?4
              RETURNING id, title, body, created_at, updated_at, pinned, pin_alias"
            ),
            params![id, title, body, base],
            row_to_note,
        )
        .optional()?;
    if let Some(note) = written {
        return Ok(Saved::Written { note });
    }
    Ok(match get(store, id)? {
        None => Saved::Gone,
        Some(now) if now.title == title && now.body == body => Saved::Written { note: now },
        Some(now) => Saved::Changed { note: now },
    })
}

fn row_to_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        title: row.get(1)?,
        body: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        pinned: row.get::<_, i64>(5)? != 0,
        pin_alias: row.get(6)?,
    })
}

/// One note with its full body.
pub fn get(store: &Store, id: &str) -> Result<Option<Note>> {
    let conn = store.conn();
    conn.query_row(
        "SELECT id, title, body, created_at, updated_at, pinned, pin_alias
           FROM notes WHERE id = ?1",
        [id],
        row_to_note,
    )
    .optional()
    .map_err(Into::into)
}

fn escape_like(text: &str) -> String {
    // Search text is data. Without escaping these three LIKE metacharacters, a
    // title containing `%` or `_` could enter a stronger relevance tier merely
    // because the user typed punctuation that FTS treats literally.
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Notes for the list, pinned first. Unfiltered lists then use edit recency;
/// searches rank title matches and FTS relevance before recency.
///
/// An empty `query` lists everything; a non-empty one goes through FTS5 over title
/// *and* body, so a note is findable by something you wrote in the middle of it.
///
/// One statement per branch rather than a parameterised `WHERE`, because the empty
/// case must not pay for a join against the FTS index just to list twenty rows.
pub fn list(store: &Store, query: &str, limit: u32) -> Result<Vec<NoteSummary>> {
    let conn = store.conn();
    let trimmed = query.trim();

    let mut rows: Vec<NoteSummary> = if trimmed.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT id, title, body, created_at, updated_at, pinned, pin_alias
               FROM notes
              ORDER BY pinned DESC, updated_at DESC, id DESC
              LIMIT ?1",
        )?;
        let mapped = stmt.query_map([limit as i64], row_to_summary)?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        // The query is quoted so FTS5 treats it as a phrase rather than as syntax:
        // a user typing `AND` or `*` is searching for those characters, not writing
        // a match expression, and an unquoted one would be a parse error surfaced as
        // "your search is invalid".
        let phrase = format!("\"{}\"", trimmed.replace('"', "\"\""));
        let title_prefix = format!("{}%", escape_like(trimmed));
        let title_phrase = format!("%{}%", escape_like(trimmed));
        let mut stmt = conn.prepare(
            "SELECT n.id, n.title, n.body, n.created_at, n.updated_at, n.pinned, n.pin_alias
               FROM notes_fts f
               JOIN notes n ON n.rowid = f.rowid
              WHERE notes_fts MATCH ?1
              ORDER BY n.pinned DESC,
                       CASE
                         WHEN n.title = ?2 COLLATE NOCASE THEN 0
                         WHEN n.title COLLATE NOCASE LIKE ?3 ESCAPE '\\' THEN 1
                         WHEN n.title COLLATE NOCASE LIKE ?4 ESCAPE '\\' THEN 2
                         ELSE 3
                       END,
                       bm25(notes_fts, 8.0, 1.0) ASC,
                       n.updated_at DESC,
                       n.id DESC
              LIMIT ?5",
        )?;
        let mapped = stmt.query_map(
            params![phrase, trimmed, title_prefix, title_phrase, limit as i64],
            row_to_summary,
        )?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };

    rows.shrink_to_fit();
    Ok(rows)
}

fn row_to_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<NoteSummary> {
    let body: String = row.get(2)?;
    Ok(NoteSummary {
        id: row.get(0)?,
        title: row.get(1)?,
        preview: preview_of(&body),
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        pinned: row.get::<_, i64>(5)? != 0,
        pin_alias: row.get(6)?,
    })
}

/// Delete a note. `Ok(false)` when it was already gone.
///
/// No blobs to unlink and no tombstone: a note is text in one row, and the FTS
/// index is maintained by the delete trigger.
pub fn delete(store: &Store, id: &str) -> Result<bool> {
    let changed = store
        .conn()
        .execute("DELETE FROM notes WHERE id = ?1", [id])?;
    Ok(changed > 0)
}

/// Pin or unpin a note. Pinning only affects order here — notes are never evicted,
/// so unlike a clip there is nothing to protect them from.
pub fn set_pinned(store: &Store, id: &str, pinned: bool) -> Result<Option<Note>> {
    let changed = store.conn().execute(
        "UPDATE notes SET pinned = ?2 WHERE id = ?1",
        params![id, i64::from(pinned)],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    get(store, id)
}

/// How many notes exist. For the About panel and for tests.
pub fn count(store: &Store) -> Result<u32> {
    let conn = store.conn();
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM notes", [], |row| row.get(0))?;
    Ok(n.max(0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    fn store() -> Store {
        Store::open_in_memory().expect("in-memory store")
    }

    /// Force a note's `updated_at` to a known value.
    ///
    /// The same helper `conversations` needs, for the same reason: `strftime`'s
    /// finest resolution is a millisecond, and two notes written in one test land
    /// inside one. Asserting order against the wall clock would be asserting how
    /// fast the machine is; setting the values makes the test about the ordering
    /// rule instead.
    fn backdate(store: &Store, id: &str, when: &str) {
        let affected = store
            .conn()
            .execute(
                "UPDATE notes SET updated_at = ?2 WHERE id = ?1",
                params![id, when],
            )
            .unwrap();
        assert_eq!(affected, 1, "backdating must have found the row");
    }

    #[test]
    fn a_new_note_is_empty_and_immediately_usable() {
        // The whole point of QuickNotes: the key press should not be followed by a
        // dialog asking what to call it.
        let s = store();
        let note = create(&s).unwrap();

        assert_eq!(note.title, "");
        assert_eq!(note.body, "");
        assert!(!note.pinned);
        assert_eq!(note.created_at, note.updated_at);
        assert_eq!(count(&s).unwrap(), 1);
    }

    #[test]
    fn writing_a_note_moves_it_to_the_front() {
        // Recency ordering is the feature: the note you just touched is the one you
        // came back for. Asserted through `list` rather than by reading the column,
        // because the ordering is what a user actually experiences.
        let s = store();
        let first = create(&s).unwrap();
        let second = create(&s).unwrap();

        // Both were created inside one millisecond, so give them an order to
        // start from — otherwise the assertion below could pass on a tie.
        backdate(&s, &first.id, "2026-09-01T09:00:00.000Z");
        backdate(&s, &second.id, "2026-09-01T10:00:00.000Z");
        assert_eq!(
            list(&s, "", 10).unwrap()[0].id,
            second.id,
            "before the edit, the later note leads"
        );

        update(&s, &first.id, "First", "body one").unwrap();

        let listed = list(&s, "", 10).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, first.id, "the edited note should lead");
        assert_eq!(listed[1].id, second.id);
    }

    #[test]
    fn a_note_is_findable_by_text_from_the_middle_of_its_body() {
        // Not just the title, and not just a prefix. FTS over both columns is what
        // makes a note a searchable thing rather than a file you have to remember
        // the name of.
        let s = store();
        let note = create(&s).unwrap();
        update(
            &s,
            &note.id,
            "Deploy runbook",
            "step one: drain the queue\nstep two: rotate the token\nstep three: verify",
        )
        .unwrap();

        assert_eq!(list(&s, "rotate", 10).unwrap().len(), 1);
        assert_eq!(list(&s, "Deploy", 10).unwrap().len(), 1);
        assert_eq!(list(&s, "nonexistent", 10).unwrap().len(), 0);
    }

    #[test]
    fn an_exact_note_title_ranks_above_a_newer_body_only_match() {
        // A recently edited body mention used to hide the note whose title was the
        // search itself, because search results inherited the ordinary recency order.
        let s = store();
        let exact = create_with(&s, "Quarterly Roadmap", "owners and dates").unwrap();
        let body_only = create_with(
            &s,
            "Meeting notes",
            "quarterly roadmap quarterly roadmap quarterly roadmap quarterly roadmap",
        )
        .unwrap();
        backdate(&s, &exact.id, "2026-09-01T09:00:00.000Z");
        backdate(&s, &body_only.id, "2026-09-01T10:00:00.000Z");

        let listed = list(&s, "Quarterly roadmap", 10).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, exact.id, "the exact title should lead");
        assert_eq!(listed[1].id, body_only.id);
    }

    #[test]
    fn a_unicode_title_is_still_the_exact_match_across_case_and_normalisation() {
        // SQLite NOCASE only folds ASCII. The ranking tier must use the same Unicode folding as
        // search, or an exact accented title can be demoted beneath a newer body-only mention.
        let s = store();
        let exact = create_with(&s, "Café résumé", "owners").unwrap();
        let body_only = create_with(
            &s,
            "Meeting",
            "café résumé café résumé café résumé café résumé café résumé",
        )
        .unwrap();
        backdate(&s, &exact.id, "2026-09-01T09:00:00.000Z");
        backdate(&s, &body_only.id, "2026-09-01T10:00:00.000Z");

        for query in ["CAFÉ RÉSUMÉ", "CAFE\u{301} RE\u{301}SUME\u{301}"] {
            let listed = list(&s, query, 10).unwrap();
            assert_eq!(listed.len(), 2, "{query:?}");
            assert_eq!(listed[0].id, exact.id, "{query:?}: the exact Unicode title should lead");
        }
    }

    #[test]
    fn a_title_prefix_leads_a_title_phrase_and_a_body_match() {
        // Title tiers are explicit because BM25 alone can promote repeated body
        // text above the short title that most directly names what was searched.
        let s = store();
        let prefix = create_with(&s, "Roadmap for Q4", "owners").unwrap();
        let title_phrase = create_with(&s, "Quarterly roadmap", "dates").unwrap();
        let body_only = create_with(&s, "Meeting", "roadmap roadmap roadmap roadmap").unwrap();
        backdate(&s, &prefix.id, "2026-09-01T08:00:00.000Z");
        backdate(&s, &title_phrase.id, "2026-09-01T09:00:00.000Z");
        backdate(&s, &body_only.id, "2026-09-01T10:00:00.000Z");

        let ids: Vec<_> = list(&s, "roadmap", 10)
            .unwrap()
            .into_iter()
            .map(|note| note.id)
            .collect();
        assert_eq!(ids, vec![prefix.id, title_phrase.id, body_only.id]);
    }

    #[test]
    fn an_edited_note_stops_being_findable_by_text_it_no_longer_contains() {
        // The reason `notes_fts_update` deletes before inserting. A bare UPDATE
        // against an external-content FTS5 table leaves the old terms indexed, so
        // the note stays findable by words the user removed — which for a note that
        // used to hold a password is a real leak, not an inconvenience.
        let s = store();
        let note = create(&s).unwrap();
        update(&s, &note.id, "Scratch", "hunter2 was here").unwrap();
        assert_eq!(list(&s, "hunter2", 10).unwrap().len(), 1);

        update(&s, &note.id, "Scratch", "nothing sensitive now").unwrap();

        assert_eq!(
            list(&s, "hunter2", 10).unwrap().len(),
            0,
            "removed text must not remain searchable"
        );
        assert_eq!(list(&s, "sensitive", 10).unwrap().len(), 1);
    }

    #[test]
    fn a_deleted_note_leaves_nothing_in_the_index() {
        let s = store();
        let note = create(&s).unwrap();
        update(&s, &note.id, "Temporary", "delete me").unwrap();

        assert!(delete(&s, &note.id).unwrap());
        assert!(!delete(&s, &note.id).unwrap(), "deleting twice is not an error");
        assert_eq!(list(&s, "delete", 10).unwrap().len(), 0);
        assert_eq!(count(&s).unwrap(), 0);
    }

    #[test]
    fn a_search_for_fts_syntax_matches_literally() {
        // A user typing `AND` or `*` is searching for those characters. Unquoted,
        // FTS5 would read them as an expression and the user would get a parse
        // error presented as "your search is invalid".
        let s = store();
        let note = create(&s).unwrap();
        update(&s, &note.id, "Operators", "use AND sparingly").unwrap();

        assert_eq!(list(&s, "AND", 10).unwrap().len(), 1);
        // Would be a syntax error unquoted; must simply match nothing.
        assert_eq!(list(&s, "*", 10).unwrap().len(), 0);
        assert_eq!(list(&s, "\"", 10).unwrap().len(), 0);
    }

    #[test]
    fn a_preview_is_one_line_and_bounded() {
        let s = store();
        let note = create(&s).unwrap();
        let long = "x".repeat(PREVIEW_CHARS * 3);
        update(&s, &note.id, "Long", &format!("first\nsecond\n{long}")).unwrap();

        let row = &list(&s, "", 10).unwrap()[0];
        assert!(!row.preview.contains('\n'), "a row is one line");
        assert_eq!(row.preview.chars().count(), PREVIEW_CHARS);
        assert!(row.preview.starts_with("first second"));
    }

    #[test]
    fn a_multibyte_body_is_truncated_without_panicking() {
        // `chars().take()` cannot split a character. Asserted because the byte-based
        // version of this function would panic on exactly this input.
        let s = store();
        let note = create(&s).unwrap();
        update(&s, &note.id, "Emoji", &"🧲".repeat(PREVIEW_CHARS * 2)).unwrap();

        let row = &list(&s, "", 10).unwrap()[0];
        assert_eq!(row.preview.chars().count(), PREVIEW_CHARS);
    }

    #[test]
    fn pinned_notes_lead_regardless_of_when_they_were_touched() {
        let s = store();
        let old = create(&s).unwrap();
        update(&s, &old.id, "Old but pinned", "keep").unwrap();
        let fresh = create(&s).unwrap();
        update(&s, &fresh.id, "Just written", "new").unwrap();

        set_pinned(&s, &old.id, true).unwrap();

        let listed = list(&s, "", 10).unwrap();
        assert_eq!(listed[0].id, old.id);
        assert!(listed[0].pinned);
    }

    #[test]
    fn updating_a_note_that_is_gone_is_not_an_error() {
        // Two surfaces can hold the same note; one deleting it while the other saves
        // is ordinary. `None` rather than `Err` so the caller does not have to treat
        // a race as a failure.
        let s = store();
        assert!(update(&s, "no-such-id", "t", "b").unwrap().is_none());
        assert!(get(&s, "no-such-id").unwrap().is_none());
        assert!(set_pinned(&s, "no-such-id", true).unwrap().is_none());
    }

    // ── Guarded saves (st040: a sticky and the notes view, Ask, or sync) ──

    /// The lost edit the stickies re-check found: two editors of one note, each saving the whole
    /// note, and the later save silently undid the earlier one's words. A save from a copy older
    /// than what is stored is refused, with what is stored, and writes nothing.
    #[test]
    fn a_save_from_an_older_copy_is_refused_with_the_note_as_it_is_now() {
        let s = store();
        let note = create(&s).unwrap();
        backdate(&s, &note.id, "2026-10-30T09:00:00.000Z");
        let mine = update_if_unchanged(&s, &note.id, "Groceries", "milk", "2026-10-30T09:00:00.000Z").unwrap();
        let Saved::Written { note: mine } = mine else { panic!("the current copy writes: {mine:?}") };
        // Someone else, from the copy as opened, writes over it: refused.
        let theirs = update_if_unchanged(&s, &note.id, "Groceries", "eggs", "2026-10-30T09:00:00.000Z").unwrap();
        assert_eq!(theirs, Saved::Changed { note: mine.clone() }, "refused, with what is stored");
        assert_eq!(get(&s, &note.id).unwrap().unwrap().body, "milk", "nothing was written");
        // From what is stored now, it writes.
        let again = update_if_unchanged(&s, &note.id, "Groceries", "milk, eggs", &mine.updated_at).unwrap();
        assert!(matches!(again, Saved::Written { ref note } if note.body == "milk, eggs"), "{again:?}");
    }

    #[test]
    fn a_guarded_save_of_a_deleted_note_is_gone_and_writes_nothing() {
        let s = store();
        let note = create(&s).unwrap();
        assert!(delete(&s, &note.id).unwrap());
        assert_eq!(update_if_unchanged(&s, &note.id, "t", "b", &note.updated_at).unwrap(), Saved::Gone);
        assert_eq!(count(&s).unwrap(), 0, "not saved back into existence");
    }

    /// Two editors that typed the same thing lose nothing either way: not a conflict.
    #[test]
    fn a_refused_save_of_exactly_what_is_stored_is_answered_as_written() {
        let s = store();
        let note = create(&s).unwrap();
        update(&s, &note.id, "Groceries", "milk").unwrap();
        let same = update_if_unchanged(&s, &note.id, " Groceries ", "milk", &note.updated_at).unwrap();
        assert!(matches!(same, Saved::Written { ref note } if note.body == "milk"), "{same:?}");
    }

    /// The token must move on every write, or a write inside the same millisecond as the last — or
    /// after the clock was set back — would be a change the guard cannot see. A stored time ahead
    /// of the clock stands in for both, without reading the clock.
    #[test]
    fn every_write_moves_updated_at_even_when_the_clock_has_not() {
        let s = store();
        let note = create(&s).unwrap();
        backdate(&s, &note.id, "2999-01-01T00:00:00.000Z");
        let first = update(&s, &note.id, "a", "one").unwrap().unwrap();
        assert_eq!(first.updated_at, "2999-01-01T00:00:00.001Z");
        let second = update_if_unchanged(&s, &note.id, "a", "two", &first.updated_at).unwrap();
        let Saved::Written { note: second } = second else { panic!("{second:?}") };
        assert_eq!(second.updated_at, "2999-01-01T00:00:00.002Z");
        // And the copy from before the second write is now stale.
        assert!(matches!(update_if_unchanged(&s, &note.id, "a", "three", &first.updated_at).unwrap(), Saved::Changed { .. }));
    }

    #[test]
    fn a_guarded_save_is_found_by_its_new_words_and_not_its_old() {
        let s = store();
        let note = create(&s).unwrap();
        let first = update(&s, &note.id, "Scratch", "hunter2").unwrap().unwrap();
        update_if_unchanged(&s, &note.id, "Scratch", "nothing now", &first.updated_at).unwrap();
        assert_eq!(list(&s, "hunter2", 10).unwrap().len(), 0);
        assert_eq!(list(&s, "nothing", 10).unwrap().len(), 1);
    }

    /// The re-check of st040 (#12): Ask's append is one statement — what a sticky saved a moment
    /// before is kept, and the joiner is the one the body's end calls for.
    #[test]
    fn an_append_keeps_what_was_saved_before_it_and_joins_as_the_body_ends() {
        let s = store();
        let note = create_with(&s, "List", "milk").unwrap();
        update(&s, &note.id, "List", "milk\neggs").unwrap();
        assert_eq!(append(&s, &note.id, "bread").unwrap().unwrap().body, "milk\neggs\n\nbread");
        // Ending in one line break, one more makes the blank line between them.
        update(&s, &note.id, "List", "a\n").unwrap();
        assert_eq!(append(&s, &note.id, "b").unwrap().unwrap().body, "a\n\nb");
        update(&s, &note.id, "List", "a\n\n").unwrap();
        assert_eq!(append(&s, &note.id, "b").unwrap().unwrap().body, "a\n\nb");
        update(&s, &note.id, "List", "").unwrap();
        assert_eq!(append(&s, &note.id, "b").unwrap().unwrap().body, "b");
        assert!(append(&s, "no-such-note", "x").unwrap().is_none());
    }

    #[test]
    fn a_note_made_with_words_has_them_and_is_found_by_them() {
        let s = store();
        let note = create_with(&s, "  Groceries ", "milk\neggs").unwrap();
        assert_eq!((note.title.as_str(), note.body.as_str()), ("Groceries", "milk\neggs"));
        assert_eq!(list(&s, "eggs", 10).unwrap().len(), 1);
    }

    /// Undo of "Make a note" takes back the note it made — and never words typed into it since.
    #[test]
    fn a_guarded_delete_leaves_a_note_written_since() {
        let s = store();
        let made = create_with(&s, "t", "from the clip").unwrap();
        backdate(&s, &made.id, "2026-10-30T09:00:00.000Z");
        update(&s, &made.id, "t", "from the clip, and my own words").unwrap();
        let kept = delete_if_unchanged(&s, &made.id, "2026-10-30T09:00:00.000Z").unwrap();
        assert!(matches!(kept, Removed::Changed(ref note) if note.body.ends_with("my own words")), "{kept:?}");
        assert_eq!(count(&s).unwrap(), 1, "kept");
        let now = get(&s, &made.id).unwrap().unwrap();
        assert_eq!(delete_if_unchanged(&s, &made.id, &now.updated_at).unwrap(), Removed::Deleted);
        assert_eq!(delete_if_unchanged(&s, &made.id, &now.updated_at).unwrap(), Removed::Gone);
    }

    #[test]
    fn a_title_is_trimmed_but_a_body_is_not() {
        // Whitespace in a title is always accidental. Whitespace in a body is
        // content — indentation in a pasted snippet, a trailing newline someone
        // relies on — so trimming it would silently edit the user's text.
        let s = store();
        let note = create(&s).unwrap();
        let stored = update(&s, &note.id, "  Spaced  ", "  indented\n\n").unwrap().unwrap();

        assert_eq!(stored.title, "Spaced");
        assert_eq!(stored.body, "  indented\n\n");
    }
}
