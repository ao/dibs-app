//! Settings › Storage's "Reclaim": the rule `capture::rebuild` applies to every new copy — a TIFF
//! the PNG beside it rebuilds exactly is not stored — applied, when the user asks, to the clips
//! stored before it.
//!
//! The user's decision of 2026-10-15: offered in Settings, never automatic, and asking first
//! (`AGENTS.md` §1.2 — `ReclaimRow.tsx` asks; this is the verb). On their own history it is the
//! difference between 1,712 MiB of images and about 76.
//!
//! ## What it touches
//!
//! | Clip | | Why |
//! |---|---|---|
//! | live, with a PNG and a TIFF and no verdict yet | checked | the whole point |
//! | pinned or named | checked | it pastes as before, so nothing the user said "keep" about changes |
//! | hidden | checked | it pastes as before; it is **counted and never sized** in what Settings shows, since a size is a fact about the content (`DIBS-111`) |
//! | in the delete window | **skipped** | the census keeps a held clip's file bytes (`held_files`, migration 9), moved only as a clip enters or leaves the window, so a file taken from a held clip would leave it counting bytes that are gone; ⌘Z brings the clip back as it was deleted, and the window erases it in days |
//! | refused by this check before ([`CHECK_VERSION`]) | skipped, and counted as kept | it would be refused again; it is offered again when the check changes — as every clip refused under check 1 is under 2 |
//!
//! ## In what order
//!
//! One clip at a time, so the store's lock is never held across one: its rows are read under the
//! lock and let go; the check runs with no lock held — AppKit and two decodes, 48 ms for a Retina
//! screenshot in a debug build — and then one short transaction re-reads the rows it is about to
//! change and gives the clip up for this run if anything moved (deleted, evicted, its flavours
//! changed). That transaction runs under the **eviction lock** (`Store::eviction_lock`), so no
//! eviction pass — the drain's or a capture's — can measure the history before a TIFF goes and
//! delete after: a pass that had counted the TIFF would evict a clip it no longer needed to.
//!
//! **The cost moves with it.** The same transaction re-costs the clip from what it now stores
//! (`store::cost::refresh`, the formula `clips::insert` stores and `COST_SQL` spells), so the
//! census's live total — the byte budget's — moves by exactly the new cost less the old: the TIFF's
//! file and row out, the longer metadata in. `trash`'s every-write census test runs a reclaim.
//!
//! **No window lock, and why none is needed.** `Store::window_lock` keeps two changes to the delete
//! window from interleaving across the chunks a Clear or a ⌘Z releases the connection between. A
//! reclaim changes no held clip — its transaction re-reads that the clip is live, and a clip a
//! Clear has just held is left as it was deleted — so it has nothing in the window to interleave
//! with. And a ⌘Z holds the eviction lock across its whole restore, which this transaction waits
//! for, so no reclaim lands inside one. It takes the eviction lock alone, never the window's, so it
//! cannot deadlock against the order a ⌘Z takes them in (window, then eviction).
//!
//! The TIFF's row goes in that transaction, with `secure_delete` on, and its file after the commit
//! — the order `clips::erase` uses for every erasure, so a crash between the two leaves a file no
//! row names, which `clips::sweep_at_launch` removes, and never a row naming a file that is
//! gone. A clip whose TIFF is not the PNG's rebuild keeps both, is counted, and is marked
//! (`meta.rebuildRefused`) so the row stops offering it. Run twice, the second run finds nothing.

use super::{Result, Store};
use crate::capture::rebuild::{self, Reasons, CHECK_VERSION, KEY_REBUILT, KEY_REFUSED, UTI_PNG, UTI_TIFF};
use crate::platform::Clipboard;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use ts_rs::TS;

/// Settings › Storage's count: screenshots stored twice, what reclaiming them could give back, and
/// what an earlier check already kept.
///
/// **Hidden clips are counted and never sized** (`DIBS-111`: a size is a fact about the content).
/// They are reclaimed like any other — each pastes as before — but their TIFFs' bytes are in no
/// number here, or a history with one hidden screenshot would print its size in Settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct StoredTwice {
    /// Visible clips storing a PNG and a TIFF that no check has ruled on.
    pub clips: u32,
    /// Their TIFFs' bytes — "up to", since a TIFF the check refuses stays.
    #[ts(type = "number")]
    pub bytes: u64,
    /// Hidden clips of the same kind, which a reclaim checks too.
    pub hidden: u32,
    /// Visible clips this check already ruled on and kept both, because their TIFF is not the
    /// PNG's rebuild — still stored twice, and not offered again until the check changes.
    pub kept: u32,
    #[ts(type = "number")]
    pub kept_bytes: u64,
}

/// What one reclaim did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Reclaimed {
    /// Visible clips that now store the PNG alone.
    pub clips: u32,
    /// Their TIFF bytes that left the disk — hidden clips' are in no number ([`StoredTwice`]).
    #[ts(type = "number")]
    pub bytes: u64,
    /// Hidden clips that now store the PNG alone.
    pub hidden: u32,
    /// Visible clips kept as they were, because their TIFF is not the PNG's rebuild.
    pub kept: u32,
    /// Clips left alone because a flavour or the clip's metadata could not be read, or because the
    /// clip changed while it was being checked — counted, never sized.
    pub skipped: u32,
}

/// [`Reclaimed`], and which clips changed, for the caller's `clip:updated`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub reclaimed: Reclaimed,
    pub ids: Vec<String>,
}

/// A live clip that stores both a PNG and a TIFF.
struct Pair {
    id: String,
    tiff_bytes: u64,
    hidden: bool,
    /// Ruled on by this check already, and kept.
    kept: bool,
    /// Its metadata parses. One whose does not is never checked, never sized and never rewritten
    /// — the bytes that do not parse may be its hidden flag and its name.
    readable: bool,
}

/// Every live clip storing a PNG and a TIFF, with what is known of it.
fn pairs(store: &Store) -> Result<Vec<Pair>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT c.id, t.byte_size, c.meta_json
           FROM clip_flavors t JOIN clips c ON c.id = t.clip_id
          WHERE t.uti = ?1 AND c.deleted_at IS NULL
            AND EXISTS (SELECT 1 FROM clip_flavors p WHERE p.clip_id = c.id AND p.uti = ?2)
          ORDER BY c.id",
    )?;
    let rows = stmt.query_map(params![UTI_TIFF, UTI_PNG], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, bytes, raw) = row?;
        // In Rust rather than `json_extract`, which fails the whole statement on one row's
        // malformed `meta_json`; such a row reads as `{}` everywhere else (`row_to_clip`).
        let parsed = serde_json::from_str::<Value>(&raw).ok().filter(Value::is_object);
        let readable = parsed.is_some();
        let meta = parsed.unwrap_or_default();
        let kept = meta
            .get(KEY_REFUSED)
            .and_then(|refused| refused.get("check"))
            .and_then(Value::as_u64)
            .is_some_and(|check| check >= u64::from(CHECK_VERSION));
        // A rebuilt entry beside a stored TIFF is no state this module or capture writes; it is
        // left alone rather than guessed at.
        if meta.get(KEY_REBUILT).is_none() {
            out.push(Pair {
                id,
                tiff_bytes: bytes.max(0) as u64,
                // Read as the index reads it: metadata that does not parse counts as hidden,
                // because "I cannot tell" must not print a size (`clips::may_index_contents`).
                hidden: !super::clips::may_index_contents(&raw),
                kept,
                readable,
            });
        }
    }
    Ok(out)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The count Settings shows before the user is asked.
pub fn stored_twice(store: &Store) -> Result<StoredTwice> {
    let pairs = pairs(store)?;
    // A clip whose metadata does not parse is in no number: it is never checked, so offering it
    // would be a button that does nothing for it, and its size is not ours to show.
    let unchecked = || pairs.iter().filter(|p| p.readable && !p.kept);
    let kept = || pairs.iter().filter(|p| p.readable && p.kept && !p.hidden);
    Ok(StoredTwice {
        clips: count(unchecked().filter(|p| !p.hidden).count()),
        bytes: unchecked().filter(|p| !p.hidden).map(|p| p.tiff_bytes).sum(),
        hidden: count(unchecked().filter(|p| p.hidden).count()),
        kept: count(kept().count()),
        kept_bytes: kept().map(|p| p.tiff_bytes).sum(),
    })
}

/// Check every candidate and keep each one's PNG alone where its TIFF is the PNG's rebuild.
pub fn reclaim(store: &Store, clipboard: &dyn Clipboard) -> Result<Report> {
    let mut report = Report::default();
    for pair in pairs(store)?.into_iter().filter(|p| !p.kept) {
        let done = &mut report.reclaimed;
        if !pair.readable {
            // Could not be checked, said as a count and nothing more.
            done.skipped += 1;
            continue;
        }
        let one = reclaim_one(store, clipboard, &pair.id)?;
        match (&one, pair.hidden) {
            (One::Reclaimed(_), true) => done.hidden += 1,
            (One::Reclaimed(bytes), false) => {
                done.clips += 1;
                done.bytes += bytes;
            }
            (One::Kept, false) => done.kept += 1,
            (One::Skipped, false) => done.skipped += 1,
            // A hidden clip kept or skipped is said nowhere: its verdict is on the clip.
            (One::Kept | One::Skipped, true) => {}
        }
        if !matches!(one, One::Skipped) {
            report.ids.push(pair.id);
        }
    }
    Ok(report)
}

enum One {
    Reclaimed(u64),
    Kept,
    Skipped,
}

/// One flavour row as it was read, to be found unchanged before anything is written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    rowid: i64,
    uti: String,
    path: Option<String>,
    size: i64,
}

/// A flavour row and its inline bytes, if it keeps them in the row.
type Stored = (Row, Option<Vec<u8>>);

fn rows_of(conn: &rusqlite::Connection, id: &str) -> Result<Option<Vec<Stored>>> {
    let live: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clips WHERE id = ?1 AND deleted_at IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    if !live {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT rowid, uti, file_path, byte_size, inline_blob FROM clip_flavors
          WHERE clip_id = ?1 ORDER BY rowid",
    )?;
    let rows = stmt.query_map([id], |r| {
        Ok((
            Row { rowid: r.get(0)?, uti: r.get(1)?, path: r.get(2)?, size: r.get(3)? },
            r.get::<_, Option<Vec<u8>>>(4)?,
        ))
    })?;
    Ok(Some(rows.collect::<rusqlite::Result<_>>()?))
}

fn bytes_of(inline: Option<Vec<u8>>, path: Option<&str>) -> Option<Vec<u8>> {
    match (inline, path) {
        (Some(bytes), _) => Some(bytes),
        (None, Some(path)) => std::fs::read(path).ok(),
        (None, None) => None,
    }
}

fn reclaim_one(store: &Store, clipboard: &dyn Clipboard, id: &str) -> Result<One> {
    // Read, and let the lock go.
    let Some(rows) = rows_of(&store.conn(), id)? else {
        return Ok(One::Skipped);
    };
    let at = rows.iter().position(|(row, _)| row.uti == UTI_TIFF);
    let png = rows.iter().find(|(row, _)| row.uti == UTI_PNG).cloned();
    let (Some(at), Some((png_row, png_inline))) = (at, png) else {
        return Ok(One::Skipped);
    };
    let (tiff_row, tiff_inline) = rows[at].clone();
    drop(rows);

    // Check, with nothing held.
    let (Some(png), Some(tiff)) = (
        bytes_of(png_inline, png_row.path.as_deref()),
        bytes_of(tiff_inline, tiff_row.path.as_deref()),
    ) else {
        tracing::warn!("clip {id}: a screenshot's PNG or TIFF could not be read, so it was not reclaimed");
        return Ok(One::Skipped);
    };
    let verdict = rebuild::check(&png, &tiff, clipboard);
    drop((png, tiff));

    // Write, if nothing moved, where no eviction pass can straddle it.
    let _no_eviction_pass = store.eviction_lock();
    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let now = rows_of(&tx, id)?.map(|rows| rows.into_iter().map(|(row, _)| row).collect::<Vec<_>>());
        let unchanged = now.as_ref().is_some_and(|rows| {
            rows.get(at) == Some(&tiff_row) && rows.contains(&png_row)
        });
        if !unchanged {
            return Ok(One::Skipped);
        }
        let meta: Option<String> = tx
            .query_row("SELECT meta_json FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        // Never written back unless it parses as the object it should be: metadata that does not
        // parse may hold the hidden flag and the clip's name, and a rewrite from `{}` unhid the
        // clip and forgot its name (the verifier's probe, 2026-10-15; `DIBS-111`, §1.6). `pairs`
        // already skips such a clip; this is for one whose metadata broke since.
        let Some(mut meta) = meta
            .and_then(|m| serde_json::from_str::<Value>(&m).ok())
            .filter(Value::is_object)
        else {
            return Ok(One::Skipped);
        };
        let (key, value) = match &verdict {
            Ok(accepted) => (
                KEY_REBUILT,
                serde_json::to_value([rebuild::rebuilt_entry(at, tiff_row.size.max(0) as u64, accepted)]),
            ),
            Err(reasons) => (KEY_REFUSED, serde_json::to_value(rebuild::refused_entry(reasons))),
        };
        // And never a TIFF deleted without the entry that says how to rebuild it.
        let (Some(map), Ok(value)) = (meta.as_object_mut(), value) else {
            return Ok(One::Skipped);
        };
        map.insert(key.into(), value);
        tx.execute(
            "UPDATE clips SET meta_json = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, meta.to_string()],
        )?;
        if verdict.is_ok() {
            tx.execute(
                "DELETE FROM clip_flavors WHERE clip_id = ?1 AND uti = ?2",
                params![id, UTI_TIFF],
            )?;
        }
        // Re-costed in the same transaction, the way every write that changes what a clip
        // stores is (`store::cost::refresh`): without its TIFF and with its longer metadata. The
        // census's live total moves by exactly the new cost less the old (migration 9's
        // `clip_census_update`), so the budget gives back what the TIFF cost and no more.
        super::cost::refresh(&tx, id)?;
        tx.commit()?;
    }

    if let Err(reasons) = verdict {
        tracing::info!("clip {id}: a screenshot's TIFF is kept beside its PNG: {}", Reasons(&reasons));
        return Ok(One::Kept);
    }
    if let Some(path) = &tiff_row.path {
        unlink_blob(Path::new(path));
    }
    Ok(One::Reclaimed(tiff_row.size.max(0) as u64))
}

/// A blob file's erasure, as `clips::erase` does it after its rows are gone: already gone is
/// success, anything else is logged and left to the orphan sweep, and the clip's directory goes
/// with its last file.
fn unlink_blob(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("could not unlink blob {}: {e}", path.display()),
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Mark or clear a clip's rebuilt flavour as stale — the paste's one write to a stored clip
/// (`capture::rebuild::paste_flavors`) — leaving the rest of its metadata as it is; `true` when
/// it wrote. Re-costed in the same transaction, since the metadata is part of the cost, under the
/// eviction lock for the reason [`reclaim`] takes it. Metadata that does not parse as an object is
/// never rewritten, for the reason this module's reclaim never rewrites it either.
pub fn set_stale(store: &Store, id: &str, uti: &str, stale: bool) -> Result<bool> {
    let _no_eviction_pass = store.eviction_lock();
    let mut guard = store.conn();
    let tx = guard.transaction()?;
    let meta: Option<String> = tx
        .query_row(
            "SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(mut meta) = meta
        .and_then(|m| serde_json::from_str::<Value>(&m).ok())
        .filter(Value::is_object)
    else {
        return Ok(false);
    };
    let mut flavors = rebuild::rebuilt_flavors(&meta);
    for flavor in flavors.iter_mut().filter(|f| f.uti == uti) {
        flavor.stale = stale;
    }
    let (Some(map), Ok(list)) = (meta.as_object_mut(), serde_json::to_value(flavors)) else {
        return Ok(false);
    };
    map.insert(KEY_REBUILT.into(), list);
    let written = tx.execute(
        "UPDATE clips SET meta_json = ?2 WHERE id = ?1 AND deleted_at IS NULL",
        params![id, meta.to_string()],
    )?;
    super::cost::refresh(&tx, id)?;
    tx.commit()?;
    Ok(written > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::rebuild::fixtures::{png, samples, tiff, tiff_of, Spec};
    use crate::capture::rebuild::{paste_flavors, rebuilt_flavors};
    use crate::contracts::{ClipKind, ClipSource};
    use crate::platform::fake::FakeClipboard;
    use crate::platform::FlavorRead;
    use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
    use serde_json::json;

    struct History {
        store: Store,
        dir: tempfile::TempDir,
        clipboard: FakeClipboard,
    }

    impl History {
        fn new() -> Self {
            Self {
                store: Store::open_in_memory().unwrap(),
                dir: tempfile::tempdir().unwrap(),
                clipboard: FakeClipboard::new(),
            }
        }

        /// A screenshot stored the way every one was before `capture::rebuild`: its TIFF first,
        /// then its PNG, each a file, and nothing in `meta` about either.
        fn old_way(&self, png: &[u8], tiff: &[u8]) -> String {
            let id = clips::new_id();
            let dir = clips::blob_dir_for(self.dir.path(), &id);
            std::fs::create_dir_all(&dir).unwrap();
            let mut flavors = Vec::new();
            for (index, (uti, bytes)) in [(UTI_TIFF, tiff), (UTI_PNG, png)].into_iter().enumerate() {
                let path = dir.join(format!("{index}-{}.bin", uti.replace('.', "-")));
                std::fs::write(&path, bytes).unwrap();
                flavors.push(NewFlavor {
                    uti: uti.into(),
                    bytes: FlavorBytes::OnDisk { path, byte_size: bytes.len() as u64 },
                });
            }
            clips::insert(
                &self.store,
                &NewClip {
                    id: id.clone(),
                    kind: ClipKind::Image,
                    hash: {
                        use sha2::Digest;
                        hex::encode(sha2::Sha256::digest(png))
                    },
                    preview_text: "TIFF image".into(),
                    source: ClipSource { bundle_id: None, app_name: None },
                    meta: json!({ "format": UTI_TIFF }),
                    flavors,
                    copied_at: clips::now_iso8601(),
                },
            )
            .unwrap();
            id
        }

        fn reclaim(&self) -> Reclaimed {
            reclaim(&self.store, &self.clipboard).unwrap().reclaimed
        }

        fn utis(&self, id: &str) -> Vec<String> {
            paste_flavors(&self.store, &self.clipboard, id, false)
                .unwrap()
                .flavors
                .into_iter()
                .map(|(uti, _)| uti)
                .collect()
        }
    }

    fn cost_of(h: &History, id: &str) -> u64 {
        h.store
            .conn()
            .query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get::<_, i64>(0))
            .unwrap() as u64
    }

    /// The cost recomputed from what the clip stores now (`store::cost::COST_SQL`).
    fn formula_of(h: &History, id: &str) -> u64 {
        h.store
            .conn()
            .query_row(
                &format!("SELECT {} FROM clips WHERE id = ?1", crate::store::cost::COST_SQL),
                [id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap() as u64
    }

    fn pair() -> (Vec<u8>, Vec<u8>) {
        pair_of(&Spec::screenshot())
    }

    fn pair_of(spec: &Spec) -> (Vec<u8>, Vec<u8>) {
        (png(spec), tiff(spec))
    }

    #[test]
    fn reclaiming_a_screenshot_stored_the_old_way_frees_its_tiff_and_it_pastes_as_before() {
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        let before = paste_flavors(&h.store, &h.clipboard, &id, false).unwrap().flavors;
        let total = clips::total_bytes(&h.store).unwrap();
        let cost_before = cost_of(&h, &id);
        let stored_both = clips::get(&h.store, &id).unwrap().unwrap();
        assert_eq!(
            stored_twice(&h.store).unwrap(),
            StoredTwice { clips: 1, bytes: tiff.len() as u64, ..StoredTwice::default() }
        );

        let done = h.reclaim();

        assert_eq!(done, Reclaimed { clips: 1, bytes: tiff.len() as u64, ..Reclaimed::default() });
        let after = clips::get(&h.store, &id).unwrap().unwrap();
        assert_eq!(after.flavors.iter().map(|f| f.uti.as_str()).collect::<Vec<_>>(), [UTI_PNG]);
        assert_eq!(rebuilt_flavors(&after.meta)[0].at, 0);
        assert_eq!(after.meta["format"], UTI_TIFF, "the rest of meta is untouched");
        // Re-costed from what it now stores, in the transaction that dropped the TIFF, and the
        // budget's total moved by exactly the new cost less the old.
        let cost_after = cost_of(&h, &id);
        assert_eq!(cost_after, formula_of(&h, &id), "the stored cost is not what the clip stores");
        assert_eq!(clips::total_bytes(&h.store).unwrap(), total - cost_before + cost_after);
        assert_eq!(
            cost_before - cost_after,
            crate::store::cost::flavor(tiff.len() as u64, true)
                - (after.meta.to_string().len() - stored_both.meta.to_string().len()) as u64,
            "the budget did not give back the TIFF's charge, less the entry that replaced it"
        );
        let dir = clips::blob_dir_for(h.dir.path(), &id);
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "the TIFF's file is still on disk: {left:?}");
        assert_eq!(paste_flavors(&h.store, &h.clipboard, &id, false).unwrap().flavors, before, "it pastes otherwise");
        assert_eq!(stored_twice(&h.store).unwrap(), StoredTwice::default());
        assert_eq!(stored_both.flavors.len(), 2);
    }

    #[test]
    fn reclaiming_twice_does_nothing_the_second_time() {
        let h = History::new();
        let (png, tiff) = pair();
        h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        h.reclaim();
        let asked = h.clipboard.rebuild_count();

        assert_eq!(h.reclaim(), Reclaimed::default());
        assert_eq!(h.clipboard.rebuild_count(), asked, "a reclaimed clip was checked again");
    }

    #[test]
    fn a_screenshot_whose_tiff_differs_is_kept_counted_and_not_offered_again() {
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        let spec = Spec::screenshot();
        let mut off = samples(&spec);
        off[10] ^= 1;
        h.clipboard.rebuilds_tiff(&png, &tiff_of(&spec, &off));

        assert_eq!(h.reclaim(), Reclaimed { kept: 1, ..Reclaimed::default() });

        let clip = clips::get(&h.store, &id).unwrap().unwrap();
        assert_eq!(clip.flavors.len(), 2);
        assert_eq!(clip.meta[KEY_REFUSED]["reasons"], json!(["pixels"]));
        assert_eq!(h.utis(&id), [UTI_TIFF, UTI_PNG]);
        // Still stored twice, and said so as kept rather than as nothing (the verifier's finding 3).
        assert_eq!(
            stored_twice(&h.store).unwrap(),
            StoredTwice { kept: 1, kept_bytes: tiff.len() as u64, ..StoredTwice::default() },
            "offered again, or not counted at all"
        );
        let asked = h.clipboard.rebuild_count();
        assert_eq!(h.reclaim(), Reclaimed::default());
        assert_eq!(h.clipboard.rebuild_count(), asked);
    }

    #[test]
    fn a_screenshot_in_the_delete_window_is_left_as_it_was_deleted() {
        // Skipped, and the census still agrees with the table: the window's bytes are what
        // Settings' "Deleted items" names and what erasing it gives back.
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        clips::delete(&h.store, &id).unwrap();
        let held = crate::store::trash::held(&h.store, "").unwrap();

        assert_eq!(stored_twice(&h.store).unwrap(), StoredTwice::default());
        assert_eq!(h.reclaim(), Reclaimed::default());

        assert_eq!(crate::store::trash::held(&h.store, "").unwrap(), held);
        let files = std::fs::read_dir(clips::blob_dir_for(h.dir.path(), &id)).unwrap().count();
        assert_eq!(files, 2);
    }

    #[test]
    fn a_hidden_or_pinned_screenshot_is_reclaimed_like_any_other() {
        let h = History::new();
        let (png, tiff) = pair();
        let hidden = h.old_way(&png, &tiff);
        clips::set_secret(&h.store, &hidden, true).unwrap();
        let (png2, tiff2) = pair_of(&Spec { width: 210, ..Spec::screenshot() });
        let pinned = h.old_way(&png2, &tiff2);
        clips::set_pinned(&h.store, &pinned, true).unwrap();
        h.clipboard.rebuilds_tiff(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png2, &tiff2);

        assert_eq!(stored_twice(&h.store).unwrap().hidden, 1);
        let done = h.reclaim();
        assert_eq!((done.clips, done.hidden), (1, 1));
        assert_eq!(done.bytes, tiff2.len() as u64, "a hidden clip's TIFF is in the sum Settings shows");
        assert_eq!(h.utis(&hidden), [UTI_TIFF, UTI_PNG]);
        assert_eq!(h.utis(&pinned), [UTI_TIFF, UTI_PNG]);
    }

    #[test]
    fn a_screenshot_whose_tiff_cannot_be_read_is_left_alone() {
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        let dir = clips::blob_dir_for(h.dir.path(), &id);
        std::fs::remove_file(dir.join("0-public-tiff.bin")).unwrap();

        assert_eq!(h.reclaim(), Reclaimed { skipped: 1, ..Reclaimed::default() });
        assert_eq!(clips::get(&h.store, &id).unwrap().unwrap().flavors.len(), 2);
    }

    /// The fake board, which deletes the clip while AppKit is "rebuilding" — a user's ⌥⌫, or an
    /// eviction, landing in the one window a reclaim holds no lock across.
    struct DeletedMidCheck<'a> {
        board: &'a FakeClipboard,
        store: &'a Store,
        id: &'a str,
    }

    impl Clipboard for DeletedMidCheck<'_> {
        fn change_count(&self) -> u64 {
            self.board.change_count()
        }
        fn types(&self) -> Vec<String> {
            self.board.types()
        }
        fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
            self.board.read_at_most(uti, max_bytes)
        }
        fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> crate::platform::Result<()> {
            self.board.replace_contents(flavors)
        }
        fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> crate::platform::Result<Vec<u8>> {
            clips::delete(self.store, self.id).unwrap();
            self.board.tiff_from_png(png, profile)
        }
    }

    #[test]
    fn a_screenshot_deleted_while_it_is_checked_is_left_as_it_was_deleted() {
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        let board = DeletedMidCheck { board: &h.clipboard, store: &h.store, id: &id };

        let done = reclaim(&h.store, &board).unwrap().reclaimed;

        assert_eq!(done, Reclaimed { skipped: 1, ..Reclaimed::default() });
        let rows: i64 = h
            .store
            .conn()
            .query_row("SELECT COUNT(*) FROM clip_flavors WHERE clip_id = ?1", [&id], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2, "a held clip lost a flavour");
        assert_eq!(std::fs::read_dir(clips::blob_dir_for(h.dir.path(), &id)).unwrap().count(), 2);
    }

    #[test]
    fn a_hidden_screenshot_is_counted_in_settings_and_never_sized() {
        // `DIBS-111`: a size is a fact about the content. With one hidden screenshot stored twice,
        // "up to X" printed its size.
        let h = History::new();
        let (png, tiff) = pair();
        let hidden = h.old_way(&png, &tiff);
        clips::set_secret(&h.store, &hidden, true).unwrap();

        assert_eq!(stored_twice(&h.store).unwrap(), StoredTwice { hidden: 1, ..StoredTwice::default() });
    }

    #[test]
    fn a_screenshot_refused_by_the_first_check_is_offered_to_the_second() {
        // Check 2 accepts what check 1 refused for its profile or its Exif comment — most
        // screenshots — so a refusal stamped 1 is not a verdict any more.
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.store
            .conn()
            .execute(
                "UPDATE clips SET meta_json = json_set(meta_json, '$.rebuildRefused',
                     json('{\"uti\":\"public.tiff\",\"reason\":\"directories\",\"check\":1}'))
                  WHERE id = ?1",
                [&id],
            )
            .unwrap();
        h.clipboard.rebuilds_tiff(&png, &tiff);

        assert_eq!(stored_twice(&h.store).unwrap().clips, 1);
        assert_eq!(h.reclaim().clips, 1);
    }

    /// The verifier's probe, exactly: a hidden, named clip whose metadata is cut off mid-object.
    const BROKEN_META: &str = r#"{"secret": true, "label": "bank statement", "thumb"#;

    fn meta_json(h: &History, id: &str) -> String {
        h.store
            .conn()
            .query_row("SELECT meta_json FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_screenshot_whose_metadata_does_not_parse_is_never_checked_sized_or_rewritten() {
        // Reclaim fell back to `{}` and wrote it back: the clip was no longer hidden and its name
        // was gone (§1.6, `DIBS-111`). It is now counted as one that could not be checked, and its
        // bytes are in no number.
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.store
            .conn()
            .execute("UPDATE clips SET meta_json = ?2 WHERE id = ?1", [&id, BROKEN_META])
            .unwrap();
        h.clipboard.rebuilds_tiff(&png, &tiff);

        assert_eq!(stored_twice(&h.store).unwrap(), StoredTwice::default());
        assert_eq!(h.reclaim(), Reclaimed { skipped: 1, ..Reclaimed::default() });

        assert_eq!(meta_json(&h, &id), BROKEN_META, "the metadata was rewritten");
        assert_eq!(h.utis(&id), [UTI_TIFF, UTI_PNG]);
        assert_eq!(h.clipboard.rebuild_count(), 0, "it was checked");
    }

    /// The fake board, which breaks the clip's metadata while AppKit is "rebuilding".
    struct BreaksMetaMidCheck<'a> {
        board: &'a FakeClipboard,
        store: &'a Store,
        id: &'a str,
    }

    impl Clipboard for BreaksMetaMidCheck<'_> {
        fn change_count(&self) -> u64 {
            self.board.change_count()
        }
        fn types(&self) -> Vec<String> {
            self.board.types()
        }
        fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
            self.board.read_at_most(uti, max_bytes)
        }
        fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> crate::platform::Result<()> {
            self.board.replace_contents(flavors)
        }
        fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> crate::platform::Result<Vec<u8>> {
            self.store
                .conn()
                .execute("UPDATE clips SET meta_json = ?2 WHERE id = ?1", [self.id, BROKEN_META])
                .unwrap();
            self.board.tiff_from_png(png, profile)
        }
    }

    #[test]
    fn metadata_that_breaks_while_a_screenshot_is_checked_is_not_rewritten_and_its_tiff_stays() {
        let h = History::new();
        let (png, tiff) = pair();
        let id = h.old_way(&png, &tiff);
        h.clipboard.rebuilds_tiff(&png, &tiff);
        let board = BreaksMetaMidCheck { board: &h.clipboard, store: &h.store, id: &id };

        let done = reclaim(&h.store, &board).unwrap().reclaimed;

        assert_eq!(done, Reclaimed { skipped: 1, ..Reclaimed::default() });
        assert_eq!(meta_json(&h, &id), BROKEN_META);
        assert_eq!(h.utis(&id), [UTI_TIFF, UTI_PNG], "the TIFF went with no entry to rebuild it");
    }
}
