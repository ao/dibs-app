//! The store's half of import and export (`import`, `export`): the few reads and writes they need
//! that no other caller does.
//!
//! An import is recorded in `meta_json` — `{"imported": {"from": …, "batch": …}}` on each clip and
//! snippet it added — so there is no migration and no new column: both tables already have one.

use super::{clips, trash, Result, Store};
use serde_json::Value;
use std::time::SystemTime;

/// Put back the history another app kept for an imported clip: when it was first copied, and how
/// many times. `capture::record_import` stores a clip as one copy at its last copy's time; this
/// gives it the rest. Live clips only, so a clip the user deleted meanwhile is left as it is.
/// `false` when no live clip has `id`.
pub fn restore_history(store: &Store, id: &str, first_copied_at: &str, copy_count: u32) -> Result<bool> {
    let changed = store.conn().execute(
        "UPDATE clips
            SET first_copied_at = MIN(?2, last_copied_at), copy_count = MAX(?3, 1)
          WHERE id = ?1 AND deleted_at IS NULL",
        rusqlite::params![id, first_copied_at, copy_count],
    )?;
    Ok(changed > 0)
}

/// What the count budget counts — live clips eviction may take (`clips::live_unpinned_on`).
pub fn evictable_count(store: &Store) -> Result<u64> {
    clips::live_unpinned_on(&store.conn())
}

/// Whether a live clip already answers to this ⌥ letter. An imported pin takes its letter only
/// when it is free: two clips on one letter is a chord that pastes the wrong one.
pub fn alias_taken(store: &Store, alias: &str) -> Result<bool> {
    Ok(store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM clips WHERE lower(pin_alias) = lower(?1) AND deleted_at IS NULL)",
        [alias],
        |r| r.get(0),
    )?)
}

/// Whether any snippet — live, hidden or in the delete window — has exactly this body, as stored.
/// An import brings a snippet once: the second run finds the first run's.
pub fn snippet_body_exists(store: &Store, body: &str) -> Result<bool> {
    Ok(store
        .conn()
        .query_row("SELECT EXISTS(SELECT 1 FROM snippets WHERE body = ?1)", [body], |r| r.get(0))?)
}

/// Mark a snippet as brought by an import: `meta.imported`, what Undo this import finds it by.
pub fn tag_snippet(store: &Store, id: &str, provenance: &Value) -> Result<()> {
    store.conn().execute(
        "UPDATE snippets SET meta_json = json_set(COALESCE(meta_json, '{}'), '$.imported', json(?2)) WHERE id = ?1",
        rusqlite::params![id, provenance.to_string()],
    )?;
    Ok(())
}

/// Where an export's walk of the history has got to: the last clip of the page before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportCursor {
    pub pinned: bool,
    pub last_copied_at: String,
    pub id: String,
}

impl ExportCursor {
    pub fn after(clip: &crate::contracts::Clip) -> Self {
        Self { pinned: clip.pinned, last_copied_at: clip.last_copied_at.clone(), id: clip.id.clone() }
    }
}

/// A clip as an export reads it: the clip, and its `meta_json` as stored — what decides whether it
/// may be written ([`clips::may_index_contents`]), since [`Clip::meta`](crate::contracts::Clip) reads
/// a document that does not parse as `{}`, which would say "not hidden" of a clip whose mark is lost.
pub struct ExportClip {
    pub clip: crate::contracts::Clip,
    pub meta_json: String,
}

/// A live clip's `meta_json` as it is now, or `None` once it is gone: what an export asks again
/// after it has read a clip's contents and before it writes them, since the page was read earlier
/// (finding F3-6).
pub fn live_meta_json(store: &Store, id: &str) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(store
        .conn()
        .query_row("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
        .optional()?)
}

/// One page of the live history for an export — pins first, then newest first, as the list shows
/// it — after `after`. By key, not by offset, so page 200 of a million-clip history costs what page 1
/// does, and a clip copied while the export runs is neither written twice nor shifts another off a
/// page. Hidden clips are in it: the export counts them and writes none of them. No flavours: the
/// export reads each clip's bytes itself.
pub fn export_page(store: &Store, after: Option<&ExportCursor>, limit: u32) -> Result<Vec<ExportClip>> {
    let conn = store.conn();
    let columns = clips::CLIP_COLUMNS;
    let clips = match after {
        None => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {columns} FROM clips c WHERE c.deleted_at IS NULL
                  ORDER BY c.pinned DESC, c.last_copied_at DESC, c.id DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map([limit], export_clip)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        Some(cursor) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {columns} FROM clips c WHERE c.deleted_at IS NULL
                    AND (c.pinned, c.last_copied_at, c.id) < (?1, ?2, ?3)
                  ORDER BY c.pinned DESC, c.last_copied_at DESC, c.id DESC LIMIT ?4"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![i64::from(cursor.pinned), cursor.last_copied_at, cursor.id, limit],
                export_clip,
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    Ok(clips)
}

/// `CLIP_COLUMNS`' twelfth is `meta_json`, which `row_to_clip` parses and this keeps as it is.
fn export_clip(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExportClip> {
    Ok(ExportClip { clip: clips::row_to_clip(row)?, meta_json: row.get(11)? })
}

/// `meta_json`'s `imported.batch` is `?1` — guarded by `json_valid`, so one damaged row is not an
/// error that stops the undo, only a row it does not match.
const OF_BATCH: &str = "json_valid(meta_json) AND json_extract(meta_json, '$.imported.batch') = ?1";

/// What Undo this import takes: the live clips the batch added, **less the hidden ones**. A hidden
/// clip is erased by a delete rather than held (`trash::discard`), so undoing an import would destroy
/// one the user had hidden since, past any ⌘Z; it stays.
pub fn batch_clips(store: &Store, batch: &str) -> Result<Vec<String>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT id FROM clips
          WHERE deleted_at IS NULL AND {OF_BATCH}
            AND COALESCE(json_extract(meta_json, '$.{secret}'), 0) = 0",
        secret = clips::META_SECRET_KEY
    ))?;
    let ids = stmt.query_map([batch], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// The live, unhidden snippets the batch added, for the reason [`batch_clips`] leaves hidden ones.
pub fn batch_snippets(store: &Store, batch: &str) -> Result<Vec<String>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(&format!("SELECT id FROM snippets WHERE deleted_at IS NULL AND secret = 0 AND {OF_BATCH}"))?;
    let ids = stmt.query_map([batch], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Undo an import: its clips into the delete window as **one** batch, so ⌘Z in the panel puts back
/// exactly them, and its snippets into theirs. Clips that were here before it are not in the batch,
/// and hidden ones are left. A second undo finds nothing.
pub fn undo_import(store: &Store, batch: &str, now: SystemTime) -> Result<(trash::Discarded, Vec<String>)> {
    let clips = batch_clips(store, batch)?;
    let discarded = trash::discard(store, &clips, now)?;
    let mut snippets = Vec::new();
    for id in batch_snippets(store, batch)? {
        match super::snippets::delete(store, &id, now) {
            Ok(_) => snippets.push(id),
            Err(super::snippets::SnippetError::Store(e)) => return Err(e),
            // `NotFound`, the one other refusal a delete makes: gone since it was listed.
            Err(_) => {}
        }
    }
    Ok((discarded, snippets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};
    use serde_json::json;

    fn text_clip(store: &Store, text: &str, at: &str) -> String {
        let id = clips::new_id();
        clips::insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: format!("hash-{text}"),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: at.into(),
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn restoring_history_changes_only_a_live_clip() {
        // A clip deleted between its import and this call is the user's to keep deleted; and a
        // first copy after the last is a source's error, never a row that sorts wrongly.
        let store = Store::open_in_memory().unwrap();
        let live = text_clip(&store, "live", "2024-03-01T10:00:00Z");
        let gone = text_clip(&store, "gone", "2024-03-01T10:00:00Z");
        clips::delete(&store, &gone).unwrap();

        assert!(restore_history(&store, &live, "2023-01-01T00:00:00Z", 7).unwrap());
        assert!(!restore_history(&store, &gone, "2023-01-01T00:00:00Z", 7).unwrap());

        let clip = clips::get(&store, &live).unwrap().unwrap();
        assert_eq!(clip.first_copied_at, "2023-01-01T00:00:00Z");
        assert_eq!(clip.last_copied_at, "2024-03-01T10:00:00Z");
        assert_eq!(clip.copy_count, 7);
        assert!(restore_history(&store, &live, "2025-01-01T00:00:00Z", 0).unwrap());
        let clip = clips::get(&store, &live).unwrap().unwrap();
        assert_eq!(clip.first_copied_at, "2024-03-01T10:00:00Z", "a first copy after the last");
        assert_eq!(clip.copy_count, 1, "a count of none");
    }

    #[test]
    fn an_alias_is_taken_only_by_a_live_clip_and_in_either_case() {
        let store = Store::open_in_memory().unwrap();
        let id = text_clip(&store, "j", "2024-03-01T10:00:00Z");
        clips::set_alias(&store, &id, Some("j")).unwrap();

        assert!(alias_taken(&store, "j").unwrap());
        assert!(alias_taken(&store, "J").unwrap());
        assert!(!alias_taken(&store, "k").unwrap());
        clips::delete(&store, &id).unwrap();
        assert!(!alias_taken(&store, "j").unwrap());
    }

    #[test]
    fn an_export_walks_every_live_clip_once_pins_first() {
        let store = Store::open_in_memory().unwrap();
        let mut ids = Vec::new();
        for i in 0..7 {
            ids.push(text_clip(&store, &format!("c{i}"), &format!("2024-03-0{}T10:00:00Z", i + 1)));
        }
        clips::pin_to(&store, &ids[0], true).unwrap();
        clips::delete(&store, &ids[3]).unwrap();

        let mut seen = Vec::new();
        let mut after: Option<ExportCursor> = None;
        loop {
            let page = export_page(&store, after.as_ref(), 2).unwrap();
            let Some(last) = page.last() else { break };
            after = Some(ExportCursor::after(&last.clip));
            seen.extend(page.into_iter().map(|c| c.clip.id));
        }

        let expected: Vec<String> =
            [0, 6, 5, 4, 2, 1].iter().map(|&i| ids[i].clone()).collect();
        assert_eq!(seen, expected, "pinned first, then newest first, the deleted one left out");
    }

    #[test]
    fn a_tagged_snippet_carries_its_import() {
        let store = Store::open_in_memory().unwrap();
        let snippet = crate::store::snippets::create(&store, "sig", "Best").unwrap();

        tag_snippet(&store, &snippet.id, &json!({"from": "clipy", "batch": "b1"})).unwrap();

        let meta: String = store
            .conn()
            .query_row("SELECT meta_json FROM snippets WHERE id = ?1", [&snippet.id], |r| r.get(0))
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&meta).unwrap()["imported"]["batch"], "b1");
        assert!(snippet_body_exists(&store, "Best").unwrap());
        assert!(!snippet_body_exists(&store, "Worst").unwrap());
    }
}
