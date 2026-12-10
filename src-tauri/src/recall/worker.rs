//! The background half of recall: embed what is new, drop what is gone, recognise image text —
//! in small steps, at low priority, on a thread of its own.
//!
//! ## Walking the history, never scanning it
//!
//! The history can be a million clips, and the store has one connection behind one lock that a
//! capture and a paste wait on. So no step reads the whole table: embedding and recognising each
//! walk it by rowid ([`walk`]) — a cursor above for what is new, newest first, and one below for
//! the backlog, newest first too — with every filter (kind, hidden, already read) in the SQL,
//! a page of at most [`EMBED_PER_STEP`] rows, and a window of at most [`WALK_WINDOW`] rowids per
//! query, so the lock is held for a slice of the table at a time. The cursors live in
//! `semantic.db`, so a launch carries on where the last one stopped, and an erase resets them.
//!
//! What a rowid walk cannot see is an update in place: a rename, a clip shown again, an image's
//! text arriving. Those are told to the worker ([`Recall::touch_clip`]) by the commands that make
//! them, and by the recognizer. What goes — a clip hidden, erased, evicted — is dropped by a
//! sweep that checks a slice of the vectors against the history each turn while the history is
//! changing ([`sweep_step`]), and at once when a clip is hidden (`Recall::forget_clip`).
//!
//! ## The budget
//!
//! A step embeds at most [`EMBED_PER_STEP`] items and stops early past [`STEP_TIME`]; it
//! recognises at most [`OCR_PER_STEP`] image. The vault's passages ([`vault_step`]) take a step
//! of the same size, only in a turn the clips and notes had nothing for, and only when the vault
//! changed or passages are waiting — so a launch with an unchanged vault reads its list once and
//! embeds nothing. A turn does nothing at all — not a query — when the
//! history has not changed since the last one and nothing is waiting (`total_changes`). Between
//! turns the thread sleeps [`BUSY_PAUSE`] with work waiting and [`IDLE_PAUSE`] without, at the
//! utility QoS class on macOS, so the scheduler gives the panel's threads the cores first.

use super::embed;
use super::semantic::ItemKind;
use super::Recall;
use crate::contracts::ClipKind;
use crate::settings::Settings;
use crate::store::{clips, Store};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most items embedded per step.
pub const EMBED_PER_STEP: usize = 32;
/// The most images recognised per step.
pub const OCR_PER_STEP: usize = 1;
/// A step stops taking new items past this.
pub const STEP_TIME: Duration = Duration::from_millis(250);
/// The pause between steps while there is work.
pub const BUSY_PAUSE: Duration = Duration::from_millis(250);
/// The pause when there is none.
pub const IDLE_PAUSE: Duration = Duration::from_secs(3);
/// The most rowids one query of a walk looks across, matching or not: what bounds how long it
/// holds the store's lock over a stretch of rows it skips (a run of images, for embedding).
pub const WALK_WINDOW: i64 = 4_096;
/// How many vectors a sweep checks against the history per turn.
pub const SWEEP_PER_TURN: usize = 256;

/// A pause between two of the worker's holds of the store's lock, so a capture or a paste
/// waiting for it gets it. The lock is not fair: a thread that releases it and takes it again
/// at once usually wins, and a step of thirty-two items back to back kept a waiting capture out
/// for the whole step (measured, `measure_lock_hold_at_100k`).
pub(crate) fn make_way() {
    std::thread::sleep(Duration::from_micros(300));
}

/// The clip kinds whose text means something to embed, as SQL.
const EMBED_KINDS_SQL: &str = "kind IN ('text', 'url', 'json', 'code', 'email', 'rtf', 'html')";

/// What one embedding step did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmbedProgress {
    pub embedded: usize,
    pub refused: usize,
    pub removed: usize,
    /// Whether more is waiting after this step.
    pub more: bool,
    /// Rows of the history this step read.
    pub examined: usize,
}

/// The two ends of a walk over the history, as kept in `semantic.db`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursors {
    /// Everything at or below this rowid that is new has been looked at…
    top: i64,
    /// …and the clip that was there, so a rowid reused after the newest rows went is seen.
    top_id: String,
    /// The backlog has been looked at down to here; 0 when it is done.
    bottom: i64,
}

impl Cursors {
    fn load(recall: &Recall, name: &str) -> Option<Self> {
        let raw = recall.index.info(name).ok().flatten()?;
        let mut parts = raw.splitn(3, ' ');
        let top = parts.next()?.parse().ok()?;
        let bottom = parts.next()?.parse().ok()?;
        let top_id = parts.next().unwrap_or_default().to_owned();
        Some(Self { top, top_id, bottom })
    }

    fn save(&self, recall: &Recall, name: &str) {
        let value = format!("{} {} {}", self.top, self.bottom, self.top_id);
        if let Err(e) = recall.index.set_info(name, &value) {
            tracing::warn!("recall: could not keep the {name} cursor: {e}");
        }
    }
}

fn id_at(conn: &rusqlite::Connection, rowid: i64) -> Option<String> {
    use rusqlite::OptionalExtension;
    conn.query_row("SELECT id FROM clips WHERE rowid = ?1", [rowid], |r| r.get(0)).optional().ok().flatten()
}

/// One page of a walk named `name` over the rows `filter` admits: the new rows above the top
/// cursor first, then the backlog below the bottom one, newest first, at most `limit` in all.
/// Returns the ids and whether more may be waiting.
///
/// Each query looks across at most [`WALK_WINDOW`] rowids, so a long stretch the filter skips
/// costs a few steps rather than one long hold of the store's lock.
pub(crate) fn walk(store: &Store, recall: &Recall, name: &str, filter: &str, limit: usize) -> (Vec<String>, bool) {
    let conn = store.conn();
    let newest: i64 = conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get(0)).unwrap_or(0);
    let mut c = Cursors::load(recall, name).unwrap_or_else(|| Cursors {
        // A first walk: nothing above is new yet, and the whole history is backlog.
        top: newest,
        top_id: id_at(&conn, newest).unwrap_or_default(),
        bottom: newest + 1,
    });
    // The newest rows went (an erase, a delete of the last copy): SQLite gives the next row a
    // rowid past the largest left, which may be one the top cursor already passed.
    if newest < c.top || (c.top > 0 && id_at(&conn, c.top).unwrap_or_default() != c.top_id) {
        c.top = (c.top - 1).min(newest).max(0);
        c.top_id = id_at(&conn, c.top).unwrap_or_default();
    }
    let mut ids: Vec<String> = Vec::new();
    let mut more = false;
    let page = |sql: &str, a: i64, b: i64, n: usize| -> Vec<(i64, String)> {
        conn.prepare(sql)
            .and_then(|mut stmt| {
                let rows = stmt.query_map(rusqlite::params![a, b, n as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.flatten().collect())
            })
            .unwrap_or_default()
    };
    if newest > c.top {
        let upto = newest.min(c.top + WALK_WINDOW);
        let rows = page(
            &format!("SELECT rowid, id FROM clips WHERE rowid > ?1 AND rowid <= ?2 AND {filter} ORDER BY rowid LIMIT ?3"),
            c.top,
            upto,
            limit,
        );
        let full = rows.len() >= limit;
        c.top = if full { rows.last().map_or(upto, |r| r.0) } else { upto };
        c.top_id = id_at(&conn, c.top).unwrap_or_default();
        more |= full || upto < newest;
        ids.extend(rows.into_iter().map(|(_, id)| id));
    }
    let room = limit.saturating_sub(ids.len());
    if room > 0 && c.bottom > 1 {
        let from = (c.bottom - WALK_WINDOW).max(1);
        let rows = page(
            &format!("SELECT rowid, id FROM clips WHERE rowid < ?1 AND rowid >= ?2 AND {filter} ORDER BY rowid DESC LIMIT ?3"),
            c.bottom,
            from,
            room,
        );
        let full = rows.len() >= room;
        c.bottom = if full { rows.last().map_or(from, |r| r.0) } else if from <= 1 { 0 } else { from };
        more |= c.bottom > 1;
        ids.extend(rows.into_iter().map(|(_, id)| id));
    } else if room == 0 {
        more |= c.bottom > 1;
    }
    drop(conn);
    c.save(recall, name);
    (ids, more)
}

/// The text a clip's vector is made of — its name and the head of its text, or of an image's
/// recognised text — or `None` for a clip that is gone, hidden, or has no words.
fn clip_text(store: &Store, id: &str) -> Option<String> {
    let clip = clips::get(store, id).ok().flatten()?;
    if clips::is_secret(&clip) {
        return None;
    }
    let label = clip.meta.get(clips::META_LABEL_KEY).and_then(|v| v.as_str()).map(str::to_owned);
    let text = match clip.kind {
        ClipKind::Image => super::ocr_text_for_index(&clip.meta.to_string())?,
        ClipKind::Text | ClipKind::Url | ClipKind::Json | ClipKind::Code | ClipKind::Email | ClipKind::Rtf | ClipKind::Html => {
            clips::plain_text_head(store, id).ok().flatten().unwrap_or(clip.preview_text)
        }
        _ => return None,
    };
    embed::prepare(label.as_deref(), &text)
}

/// Embed one clip if its text changed since its vector was made (its version is the text's
/// digest), drop its vector if it has no text any more.
fn embed_clip(store: &Store, recall: &Recall, model: &str, id: &str, p: &mut EmbedProgress) -> Result<(), String> {
    let Some(text) = clip_text(store, id) else {
        if recall.index.version_of(ItemKind::Clip, id).map_err(|e| e.to_string())?.is_some() {
            recall.index.forget(ItemKind::Clip, id).map_err(|e| e.to_string())?;
            p.removed += 1;
        }
        return Ok(());
    };
    let version = embed::digest(&text);
    let known = recall.index.version_of(ItemKind::Clip, id).map_err(|e| e.to_string())?;
    if known.as_ref().is_some_and(|(m, v)| m == model && *v == version) {
        return Ok(());
    }
    match recall.embedder.embed(&text) {
        // Checked again just before the write: a clip hidden while its text was being embedded
        // must not get a vector after its hide dropped the old one.
        Some(v) if still_wanted(store, id) => {
            recall.index.upsert(ItemKind::Clip, id, model, &version, &v).map_err(|e| e.to_string())?;
            p.embedded += 1;
        }
        Some(_) => {}
        None => {
            recall.index.refuse(ItemKind::Clip, id, model, &version).map_err(|e| e.to_string())?;
            p.refused += 1;
        }
    }
    Ok(())
}

/// Notes: a handful beside the history, read whole — by id and `updated_at`, their version.
fn embed_notes(store: &Store, recall: &Recall, model: &str, budget: usize, p: &mut EmbedProgress) -> Result<bool, String> {
    let notes: Vec<(String, String)> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT id, updated_at FROM notes ORDER BY updated_at DESC").map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };
    let known = recall.index.known(ItemKind::Note).map_err(|e| e.to_string())?;
    let gone: Vec<String> = known.keys().filter(|id| !notes.iter().any(|(n, _)| n == *id)).cloned().collect();
    p.removed += gone.len();
    recall.index.forget_many(ItemKind::Note, &gone).map_err(|e| e.to_string())?;
    let mut left = budget;
    for (id, updated) in notes {
        if known.get(&id).is_some_and(|(m, v)| m == model && *v == updated) {
            continue;
        }
        if left == 0 {
            return Ok(true);
        }
        left -= 1;
        p.examined += 1;
        let note = crate::store::notes::get(store, &id).ok().flatten();
        let text = note.and_then(|n| embed::prepare(Some(&n.title).filter(|t| !t.is_empty()).map(String::as_str), &n.body));
        match text.as_deref().and_then(|t| recall.embedder.embed(t)) {
            Some(v) => {
                recall.index.upsert(ItemKind::Note, &id, model, &updated, &v).map_err(|e| e.to_string())?;
                p.embedded += 1;
            }
            None => {
                recall.index.refuse(ItemKind::Note, &id, model, &updated).map_err(|e| e.to_string())?;
                p.refused += 1;
            }
        }
    }
    Ok(false)
}

/// One step: the clips told to the worker, then the next page of the walk, then the notes.
pub fn embed_step(store: &Store, recall: &Recall, max: usize) -> Result<EmbedProgress, String> {
    let mut p = EmbedProgress::default();
    if !recall.embedder.available() {
        return Ok(p);
    }
    let model = recall.embedder.model();
    // A new model's vectors are not comparable with the old one's: walk everything again.
    if recall.index.info("model").ok().flatten().as_deref() != Some(model.as_str()) {
        let _ = recall.index.set_info("clips", "");
        let _ = recall.index.set_info("model", &model);
    }
    let started = Instant::now();
    let touched = recall.take_touched_embed(max);
    let mut taken = touched.len();
    for id in &touched {
        p.examined += 1;
        embed_clip(store, recall, &model, id, &mut p)?;
        make_way();
    }
    let mut more = false;
    if taken < max {
        let (ids, walk_more) = walk(
            store,
            recall,
            "clips",
            &format!("{EMBED_KINDS_SQL} AND deleted_at IS NULL AND {}", super::NOT_HIDDEN_SQL),
            max - taken,
        );
        more |= walk_more;
        for (i, id) in ids.iter().enumerate() {
            p.examined += 1;
            taken += 1;
            embed_clip(store, recall, &model, id, &mut p)?;
            make_way();
            if started.elapsed() > STEP_TIME {
                // The walk's cursor is already past these: they go first next step, or they
                // would never be embedded.
                recall.requeue_embed(&ids[i + 1..]);
                more = true;
                break;
            }
        }
    }
    if taken < max && started.elapsed() <= STEP_TIME {
        more |= embed_notes(store, recall, &model, max - taken, &mut p)?;
    } else {
        more = true;
    }
    p.more = more || recall.has_touched();
    Ok(p)
}

/// One step of the vault's passages ([`super::VaultSource`]): drop the vectors of passages
/// that are gone — every one when the vault is off, erased or absent — then embed up to `max`
/// that are new or changed (a note's version is its mtime and size, so an untouched note costs
/// nothing at launch), within [`STEP_TIME`]. A passage the vault withholds (it looks like a
/// credential) is recorded as refused, so it is not asked for again until its note changes.
///
/// Runs on the worker's thread at its priority, and only in a turn the clips and notes left
/// idle (`turn`): the vault never takes more than the step budget the history already has.
pub fn vault_step(recall: &Recall, max: usize) -> Result<EmbedProgress, String> {
    let mut p = EmbedProgress::default();
    let Some(source) = recall.vault() else { return Ok(p) };
    let known = recall.index.known(ItemKind::Vault).map_err(|e| e.to_string())?;
    let current = match source.chunks() {
        super::VaultChunks::NotReady => {
            p.more = true;
            return Ok(p);
        }
        super::VaultChunks::Off => {
            // Off means off: no vector of a vault that is not there is kept.
            let all: Vec<String> = known.into_keys().collect();
            p.removed = all.len();
            recall.index.forget_many(ItemKind::Vault, &all).map_err(|e| e.to_string())?;
            return Ok(p);
        }
        super::VaultChunks::Ready(current) => current,
    };
    let wanted: std::collections::HashMap<&str, &str> = current.iter().map(|(id, v)| (id.as_str(), v.as_str())).collect();
    let gone: Vec<String> = known.keys().filter(|id| !wanted.contains_key(id.as_str())).cloned().collect();
    p.removed += gone.len();
    recall.index.forget_many(ItemKind::Vault, &gone).map_err(|e| e.to_string())?;
    if !recall.embedder.available() {
        return Ok(p);
    }
    let model = recall.embedder.model();
    let todo: Vec<(String, String)> = current
        .into_iter()
        .filter(|(id, version)| !known.get(id).is_some_and(|(m, v)| *m == model && v == version))
        .collect();
    let started = Instant::now();
    let batch: Vec<String> = todo.iter().take(max).map(|(id, _)| id.clone()).collect();
    let versions: std::collections::HashMap<&str, &str> = todo.iter().map(|(id, v)| (id.as_str(), v.as_str())).collect();
    let mut done = 0;
    for (id, chunk) in source.texts(&batch) {
        done += 1;
        p.examined += 1;
        let Some(version) = versions.get(id.as_str()) else { continue };
        match chunk {
            super::VaultChunk::Gone => {}
            super::VaultChunk::Withheld => {
                recall.index.refuse(ItemKind::Vault, &id, &model, version).map_err(|e| e.to_string())?;
                p.refused += 1;
            }
            super::VaultChunk::Text(text) => {
                match embed::prepare(None, &text).and_then(|t| recall.embedder.embed(&t)) {
                    Some(v) => {
                        recall.index.upsert(ItemKind::Vault, &id, &model, version, &v).map_err(|e| e.to_string())?;
                        p.embedded += 1;
                    }
                    None => {
                        recall.index.refuse(ItemKind::Vault, &id, &model, version).map_err(|e| e.to_string())?;
                        p.refused += 1;
                    }
                }
            }
        }
        if started.elapsed() > STEP_TIME {
            break;
        }
    }
    p.more = todo.len() > done;
    Ok(p)
}

fn still_wanted(store: &Store, id: &str) -> bool {
    let conn = store.conn();
    conn.query_row(
        "SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL",
        [id],
        |r| r.get::<_, String>(0),
    )
    .map(|meta| clips::may_index_contents(&meta))
    .unwrap_or(false)
}

/// One slice of the sweep: up to [`SWEEP_PER_TURN`] vectors, after `after` in id order, checked
/// against the history, and those whose clip is gone or hidden dropped in one transaction. A
/// clip in the delete window keeps its vector — ⌘Z brings it back, and `clips::get` keeps it out
/// of every answer meanwhile — until the window's purge or an erase removes its row. Returns the
/// cursor to carry on from, empty when the sweep has gone round.
pub fn sweep_step(store: &Store, recall: &Recall, after: &str) -> Result<(String, usize), String> {
    let ids = recall.index.ids_after(ItemKind::Clip, after, SWEEP_PER_TURN).map_err(|e| e.to_string())?;
    if ids.is_empty() {
        return Ok((String::new(), 0));
    }
    let present: std::collections::HashSet<String> = {
        let conn = store.conn();
        let sql = format!(
            "SELECT id FROM clips WHERE id IN ({}) AND {}",
            vec!["?"; ids.len()].join(", "),
            super::NOT_HIDDEN_SQL
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };
    let gone: Vec<String> = ids.iter().filter(|id| !present.contains(*id)).cloned().collect();
    recall.index.forget_many(ItemKind::Clip, &gone).map_err(|e| e.to_string())?;
    let next = if ids.len() < SWEEP_PER_TURN { String::new() } else { ids.last().cloned().unwrap_or_default() };
    Ok((next, gone.len()))
}

/// Whether `recall.semantic` is on.
pub fn semantic_enabled(settings: &Settings) -> bool {
    settings.get_bool(super::KEY_SEMANTIC).unwrap_or(true)
}

/// Whether `recall.ocr` is on.
pub fn ocr_enabled(settings: &Settings) -> bool {
    settings.get_bool(super::KEY_OCR).unwrap_or(true)
}

/// Give this thread the utility QoS class, so the panel's work goes first.
fn lower_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: sets the calling thread's own QoS class; no pointers, and failure only means the
    // thread keeps its default class.
    unsafe {
        let _ = libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// What the loop has learned between turns.
#[derive(Default)]
pub struct LoopState {
    seen_changes: Option<u64>,
    embed_backlog: bool,
    ocr_backlog: bool,
    cleared: bool,
    /// Where the sweep has got to, and whether the history has changed since it last went round.
    sweep_after: String,
    sweep_dirty: bool,
    /// Whether what `recall.ocr` and `recall.sourceUrls` kept has been removed since each was
    /// turned off — once per off, and once per launch while off.
    ocr_stripped: bool,
    pages_stripped: bool,
    /// How many times the recognizer's step has looked for work — the observable for "an idle
    /// turn reads nothing".
    pub ocr_looks: usize,
    /// The vault's change counter at the last look ([`super::VaultSource::changes`]), and
    /// whether passages were left waiting.
    seen_vault: Option<u64>,
    vault_backlog: bool,
    /// How many times the vault's step has looked — "an idle turn reads nothing" for the vault.
    pub vault_looks: usize,
}

/// One turn of the loop: embed (or clear, when meaning is off), sweep, then recognise. Returns
/// whether there is more to do right away. Reads nothing when nothing has changed and nothing
/// is waiting.
pub fn turn(
    store: &Store,
    recall: &Recall,
    settings: &Settings,
    state: &mut LoopState,
    updated: &dyn Fn(&crate::contracts::Clip),
) -> bool {
    let changes = store.conn().total_changes();
    let changed = state.seen_changes != Some(changes);
    state.seen_changes = Some(changes);
    if changed {
        state.sweep_dirty = true;
    }
    let touched = recall.has_touched();
    let mut busy = false;
    // What a hide asked to drop, first: before a step could embed it again.
    if let Err(e) = recall.index.flush_forgets() {
        tracing::warn!("recall: could not drop the vectors of hidden clips: {e}");
    }

    if semantic_enabled(settings) {
        if state.cleared {
            // On again after off: the erase reset the walk, so it starts over now.
            state.cleared = false;
            state.embed_backlog = true;
        }
        let mut spent = false;
        if changed || touched || state.embed_backlog {
            match embed_step(store, recall, EMBED_PER_STEP) {
                Ok(p) => {
                    state.embed_backlog = p.more;
                    spent = p.examined > 0;
                }
                Err(e) => {
                    tracing::warn!("recall: an embedding step failed: {e}");
                    state.embed_backlog = false;
                }
            }
            busy |= state.embed_backlog;
        }
        // The vault's passages: when the vault moved or some are waiting, and only in a turn the
        // history left idle, so the step budget is never spent twice in one turn.
        let vault_changes = recall.vault().map(|source| source.changes());
        if vault_changes != state.seen_vault {
            state.seen_vault = vault_changes;
            state.vault_backlog = vault_changes.is_some();
        }
        if state.vault_backlog && !state.embed_backlog && !spent {
            state.vault_looks += 1;
            match vault_step(recall, EMBED_PER_STEP) {
                Ok(p) => state.vault_backlog = p.more,
                Err(e) => {
                    tracing::warn!("recall: a vault embedding step failed: {e}");
                    state.vault_backlog = false;
                }
            }
        }
        busy |= state.vault_backlog;
        if state.sweep_dirty {
            match sweep_step(store, recall, &state.sweep_after) {
                Ok((next, _)) => {
                    // Round once with nothing changing, and the sweep rests until the next write.
                    if next.is_empty() && !changed {
                        state.sweep_dirty = false;
                    }
                    state.sweep_after = next;
                }
                Err(e) => tracing::warn!("recall: a sweep step failed: {e}"),
            }
            busy |= state.sweep_dirty;
        }
    } else if !state.cleared {
        // Off means off: the vectors go, not merely the searching — the vault's with them.
        if let Err(e) = recall.index.erase() {
            tracing::warn!("recall: could not clear the vectors: {e}");
        }
        state.cleared = true;
        // On again, the vault is looked at afresh.
        state.seen_vault = None;
    }

    // Off deletes what each kept: the words read in images (and the vectors made of them; the
    // walk starts over when it is turned on again), and the pages copies came from.
    if ocr_enabled(settings) {
        state.ocr_stripped = false;
    } else if !state.ocr_stripped {
        match clips::strip_meta_key(store, super::META_OCR_TEXT, true) {
            Ok(ids) => {
                for id in &ids {
                    recall.index.forget_soon(ItemKind::Clip, id);
                }
                let _ = recall.index.set_info("images", "");
                state.ocr_stripped = true;
            }
            Err(e) => tracing::warn!("recall: could not remove the image text with recall.ocr off: {e}"),
        }
    }
    if super::source::enabled(settings) {
        state.pages_stripped = false;
    } else if !state.pages_stripped {
        match clips::strip_meta_key(store, super::META_SOURCE_URL, false) {
            Ok(_) => state.pages_stripped = true,
            Err(e) => tracing::warn!("recall: could not remove the pages with recall.sourceUrls off: {e}"),
        }
    }

    if ocr_enabled(settings) && (changed || touched || state.ocr_backlog) {
        state.ocr_looks += 1;
        match super::ocr::ocr_step(store, recall, OCR_PER_STEP, updated) {
            Ok(p) => state.ocr_backlog = p.more,
            Err(e) => {
                tracing::warn!("recall: a recognition step failed: {e}");
                state.ocr_backlog = false;
            }
        }
        busy |= state.ocr_backlog;
    }
    busy
}

/// Start the background thread. It runs for the life of the process.
pub fn spawn(
    store: Arc<Store>,
    recall: Arc<Recall>,
    settings: Arc<Settings>,
    updated: Arc<dyn Fn(&crate::contracts::Clip) + Send + Sync>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("dibs-recall".into()).spawn(move || {
        lower_priority();
        // First: a clip hidden by a build that does not know recall's keys still has them.
        match clips::scrub_hidden_recall_meta(&store) {
            Ok(0) => {}
            Ok(n) => tracing::info!("recall: removed the page and image text from {n} hidden clips"),
            Err(e) => tracing::warn!("recall: could not scrub hidden clips' pages and image text: {e}"),
        }
        let mut state = LoopState::default();
        loop {
            // A panic in one step (a hostile image in the recognizer, say) costs that step, not
            // recall for the rest of the session — the poller's rule (`Cargo.toml`, `panic`).
            let busy = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                turn(&store, &recall, &settings, &mut state, updated.as_ref())
            }))
            .unwrap_or_else(|_| {
                tracing::error!("recall: a background step panicked; carrying on");
                false
            });
            std::thread::sleep(if busy { BUSY_PAUSE } else { IDLE_PAUSE });
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ClipSource;
    use crate::recall::embed::FakeEmbedder;
    use crate::recall::ocr::{FakeRecognizer, NoRecognizer};
    use crate::recall::semantic::SemanticIndex;
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};

    fn recall() -> Recall {
        Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(FakeEmbedder::new()), Arc::new(NoRecognizer))
    }

    fn add(store: &Store, kind: ClipKind, text: &str) -> String {
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind,
                hash: format!("h-{id}"),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: Some("Notes".into()) },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn words_are_embedded_and_what_has_none_is_refused_once() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        add(&store, ClipKind::Text, "meeting notes for thursday");
        add(&store, ClipKind::Number, "42");
        add(&store, ClipKind::Code, "fn main() {}");
        add(&store, ClipKind::Text, ")))");
        let p = embed_step(&store, &r, 10).unwrap();
        assert_eq!((p.embedded, p.more), (2, false), "{p:?}");
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 2);
        // Nothing to do the second time, and nothing read: the walk has passed them all.
        assert_eq!(embed_step(&store, &r, 10).unwrap(), EmbedProgress::default());
    }

    /// A vault for the worker: passages by id, a version each, the ones withheld, and a switch.
    #[derive(Default)]
    struct FakeVault {
        state: std::sync::Mutex<FakeVaultState>,
        asked: std::sync::Mutex<Vec<Vec<String>>>,
    }

    #[derive(Default)]
    struct FakeVaultState {
        off: bool,
        ready: bool,
        changes: u64,
        chunks: Vec<(String, String, Option<String>)>,
    }

    impl FakeVault {
        fn with(chunks: &[(&str, &str, Option<&str>)]) -> Arc<Self> {
            let v = Self::default();
            {
                let mut st = v.state.lock().unwrap();
                st.ready = true;
                st.chunks = chunks.iter().map(|(id, ver, t)| ((*id).to_owned(), (*ver).to_owned(), t.map(str::to_owned))).collect();
            }
            Arc::new(v)
        }

        fn edit(&self, f: impl FnOnce(&mut FakeVaultState)) {
            let mut st = self.state.lock().unwrap();
            f(&mut st);
            st.changes += 1;
        }
    }

    impl crate::recall::VaultSource for FakeVault {
        fn changes(&self) -> u64 {
            self.state.lock().unwrap().changes
        }
        fn chunks(&self) -> crate::recall::VaultChunks {
            let st = self.state.lock().unwrap();
            if st.off {
                crate::recall::VaultChunks::Off
            } else if !st.ready {
                crate::recall::VaultChunks::NotReady
            } else {
                crate::recall::VaultChunks::Ready(st.chunks.iter().map(|(id, v, _)| (id.clone(), v.clone())).collect())
            }
        }
        fn texts(&self, ids: &[String]) -> Vec<(String, crate::recall::VaultChunk)> {
            self.asked.lock().unwrap().push(ids.to_vec());
            let st = self.state.lock().unwrap();
            ids.iter()
                .map(|id| {
                    let chunk = match st.chunks.iter().find(|(c, _, _)| c == id) {
                        Some((_, _, Some(text))) => crate::recall::VaultChunk::Text(text.clone()),
                        Some((_, _, None)) => crate::recall::VaultChunk::Withheld,
                        None => crate::recall::VaultChunk::Gone,
                    };
                    (id.clone(), chunk)
                })
                .collect()
        }
    }

    #[test]
    fn the_vault_s_passages_are_embedded_vectors_only_and_a_withheld_one_never() {
        let r = recall();
        let vault = FakeVault::with(&[
            ("Plan.md#0", "1:10", Some("the lighthouse plan is to repaint in may")),
            ("Plan.md#1", "1:10", Some("budget about four thousand")),
            ("Keys.md#0", "2:20", None),
        ]);
        r.set_vault(vault.clone());
        let p = vault_step(&r, 10).unwrap();
        assert_eq!((p.embedded, p.refused, p.more), (2, 1, false), "{p:?}");
        assert_eq!(r.index.count(ItemKind::Vault).unwrap(), 2);
        // Found by meaning, by its `<path>#<n>` id.
        let near = crate::recall::hybrid::nearest_vault(&r, "repaint the lighthouse", 5);
        assert_eq!(near.first().map(|(id, _)| id.as_str()), Some("Plan.md#0"), "{near:?}");
        // Unchanged: nothing asked for again, the withheld one included.
        let p = vault_step(&r, 10).unwrap();
        assert_eq!((p.embedded, p.refused, p.examined), (0, 0, 0), "{p:?}");
    }

    #[test]
    fn a_changed_note_is_embedded_again_and_a_gone_one_dropped() {
        let r = recall();
        let vault = FakeVault::with(&[("Plan.md#0", "1:10", Some("repaint in may")), ("Old.md#0", "1:5", Some("old words"))]);
        r.set_vault(vault.clone());
        vault_step(&r, 10).unwrap();
        vault.edit(|st| st.chunks = vec![("Plan.md#0".into(), "2:12".into(), Some("repaint in june".into()))]);
        let p = vault_step(&r, 10).unwrap();
        assert_eq!((p.embedded, p.removed), (1, 1), "{p:?}");
        assert_eq!(vault.asked.lock().unwrap().last().unwrap(), &vec!["Plan.md#0".to_owned()]);
        assert_eq!(r.index.count(ItemKind::Vault).unwrap(), 1);
    }

    #[test]
    fn a_vault_turned_off_or_erased_keeps_no_vector_and_one_still_indexing_keeps_them_all() {
        let r = recall();
        let vault = FakeVault::with(&[("Plan.md#0", "1:10", Some("repaint in may"))]);
        r.set_vault(vault.clone());
        vault_step(&r, 10).unwrap();
        vault.edit(|st| st.ready = false);
        let p = vault_step(&r, 10).unwrap();
        assert!(p.more && p.removed == 0, "{p:?}");
        assert_eq!(r.index.count(ItemKind::Vault).unwrap(), 1, "a vault being indexed is waited for");
        vault.edit(|st| st.off = true);
        let p = vault_step(&r, 10).unwrap();
        assert_eq!(p.removed, 1);
        assert_eq!(r.index.count(ItemKind::Vault).unwrap(), 0);
    }

    #[test]
    fn the_vault_takes_a_step_of_its_own_only_in_a_turn_the_history_left_idle() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let chunks: Vec<(String, String, Option<String>)> =
            (0..40).map(|i| (format!("N{i}.md#0"), "1:1".to_owned(), Some(format!("passage number {i} about boats")))).collect();
        let vault = FakeVault::with(&[]);
        vault.edit(|st| st.chunks = chunks);
        r.set_vault(vault.clone());
        for i in 0..40 {
            add(&store, ClipKind::Text, &format!("clip {i} with some words"));
        }
        let mut state = LoopState::default();
        // The history's backlog first: the vault waits.
        assert!(turn(&store, &r, &settings, &mut state, &|_| {}));
        assert_eq!(state.vault_looks, 0);
        while turn(&store, &r, &settings, &mut state, &|_| {}) {}
        // Then the vault, a step at a time, until all forty are in; then quiet.
        assert_eq!(r.index.count(ItemKind::Vault).unwrap(), 40);
        assert!(state.vault_looks >= 2, "forty passages are more than one step: {}", state.vault_looks);
        let looks = state.vault_looks;
        assert!(!turn(&store, &r, &settings, &mut state, &|_| {}));
        assert_eq!(state.vault_looks, looks, "an unchanged vault is not looked at again");
    }

    #[test]
    fn the_budget_leaves_a_backlog_for_the_next_step() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        for i in 0..10 {
            add(&store, ClipKind::Text, &format!("clip number {i} with words"));
        }
        let p = embed_step(&store, &r, 4).unwrap();
        assert_eq!((p.embedded, p.more), (4, true));
        let p = embed_step(&store, &r, 100).unwrap();
        assert_eq!((p.embedded, p.more), (6, false));
    }

    #[test]
    fn the_sweep_drops_a_hidden_or_erased_clip_s_vector_and_a_deleted_one_waits_for_its_window() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        let a = add(&store, ClipKind::Text, "alpha words here");
        let b = add(&store, ClipKind::Text, "beta words here");
        while embed_step(&store, &r, 10).unwrap().embedded > 0 {}
        clips::set_secret(&store, &a, true).unwrap();
        clips::delete(&store, &b).unwrap();
        assert_eq!(sweep_step(&store, &r, "").unwrap().1, 1, "the hidden clip's vector stayed");
        assert!(r.index.version_of(ItemKind::Clip, &b).unwrap().is_some(), "⌘Z can still bring the deleted one back");
        crate::store::trash::erase_window(&store).unwrap();
        assert_eq!(sweep_step(&store, &r, "").unwrap().1, 1, "the erased clip's vector stayed");
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 0);
        // Shown again and told, it is embedded again.
        clips::set_secret(&store, &a, false).unwrap();
        r.touch_clip(&a);
        assert_eq!(embed_step(&store, &r, 10).unwrap().embedded, 1);
    }

    #[test]
    fn an_edited_note_is_embedded_again() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        let note = crate::store::notes::create(&store).unwrap();
        crate::store::notes::update(&store, &note.id, "Groceries", "milk eggs bread").unwrap();
        assert_eq!(embed_step(&store, &r, 10).unwrap().embedded, 1);
        assert_eq!(embed_step(&store, &r, 10).unwrap().embedded, 0);
        std::thread::sleep(std::time::Duration::from_millis(1_100));
        crate::store::notes::update(&store, &note.id, "Groceries", "milk eggs bread butter").unwrap();
        assert_eq!(embed_step(&store, &r, 10).unwrap().embedded, 1);
        crate::store::notes::delete(&store, &note.id).unwrap();
        assert_eq!(embed_step(&store, &r, 10).unwrap().removed, 1);
    }

    #[test]
    fn turning_meaning_off_clears_the_vectors_and_on_again_rebuilds_them() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        add(&store, ClipKind::Text, "words to find later");
        let mut state = LoopState::default();
        turn(&store, &r, &settings, &mut state, &|_| {});
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 1);
        settings.set(super::super::KEY_SEMANTIC, serde_json::json!(false)).unwrap();
        turn(&store, &r, &settings, &mut state, &|_| {});
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 0);
        settings.set(super::super::KEY_SEMANTIC, serde_json::json!(true)).unwrap();
        turn(&store, &r, &settings, &mut state, &|_| {});
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 1);
    }

    #[test]
    fn a_step_reads_a_bounded_slice_of_the_history_not_all_of_it() {
        // The first run over a long history: each step must read about as many rows as it
        // embeds, not the whole table — which, after every write and every 250 ms of backlog,
        // was quadratic in the history and held the store's lock for the scan.
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        for i in 0..300 {
            add(&store, ClipKind::Text, &format!("clip number {i} with words"));
        }
        let p = embed_step(&store, &r, 50).unwrap();
        // Up to 50, not exactly: `make_way`'s 300 µs pause is a timer, and macOS coalesces a
        // background-QoS thread's timers to milliseconds, so STEP_TIME can end a step early
        // (33 on a Mac under `taskpolicy -b`). What a step reads is the bound under test.
        assert!((1..=50).contains(&p.embedded), "a step of 50 embedded {}", p.embedded);
        assert!(p.examined <= 120, "a step of 50 read {} rows", p.examined);
        let mut total = p.embedded;
        while total < 300 {
            let p = embed_step(&store, &r, 50).unwrap();
            assert!(p.examined <= 120, "a step of 50 read {} rows", p.examined);
            assert!(p.embedded > 0, "the walk stalled at {total}");
            total += p.embedded;
        }
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 300);
    }

    #[test]
    fn a_step_that_runs_out_of_time_leaves_no_clip_behind() {
        // The walk's cursor moves past every clip it hands a step. A step that stopped at
        // STEP_TIME dropped the rest — on a Mac, where NLEmbedding is slow and timers coalesce,
        // most of a long history was never found by meaning. The rest go first next step.
        struct Slow(FakeEmbedder);
        impl crate::recall::embed::Embedder for Slow {
            fn model(&self) -> String {
                self.0.model()
            }
            fn embed(&self, text: &str) -> Option<Vec<f32>> {
                std::thread::sleep(Duration::from_millis(100));
                self.0.embed(text)
            }
        }
        let store = Store::open_in_memory().unwrap();
        let r = Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(Slow(FakeEmbedder::new())), Arc::new(NoRecognizer));
        for i in 0..12 {
            add(&store, ClipKind::Text, &format!("clip number {i} with words"));
        }
        let first = embed_step(&store, &r, 50).unwrap();
        assert!(first.embedded < 12 && first.more, "the step was meant to run out of time: {first:?}");
        for _ in 0..12 {
            if !embed_step(&store, &r, 50).unwrap().more {
                break;
            }
        }
        assert_eq!(r.index.count(ItemKind::Clip).unwrap(), 12);
    }

    #[test]
    fn an_idle_turn_reads_nothing_for_the_recognizer() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        add(&store, ClipKind::Text, "words");
        let mut state = LoopState::default();
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        let looks = state.ocr_looks;
        for _ in 0..5 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        assert_eq!(state.ocr_looks, looks, "the recognizer looked for work on turns when nothing had changed");
    }

    #[test]
    fn a_renamed_clip_is_embedded_again() {
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        let id = add(&store, ClipKind::Text, "sk-live-4f2a9 abc");
        while embed_step(&store, &r, 10).unwrap().embedded > 0 {}
        let before = r.index.known(ItemKind::Clip).unwrap()[&id].1.clone();
        clips::set_label(&store, &id, Some("stripe production key")).unwrap();
        r.touch_clip(&id);
        while embed_step(&store, &r, 10).unwrap().embedded > 0 {}
        let after = r.index.known(ItemKind::Clip).unwrap()[&id].1.clone();
        assert_ne!(before, after, "the name it is now found by never reached its vector");
    }

    fn image(store: &Store, png: &[u8]) -> String {
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: format!("h-{id}"),
                preview_text: "PNG image 10×10".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(png.to_vec()) }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn an_image_s_vector_follows_its_text() {
        // The version is the text's own, so an image whose text changes is embedded again.
        let store = Store::open_in_memory().unwrap();
        let fake = FakeRecognizer::new();
        fake.reads(b"one", "first words on the picture");
        let r = Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(FakeEmbedder::new()), Arc::new(fake));
        let id = image(&store, b"one");
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let mut state = LoopState::default();
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        let first = r.index.known(ItemKind::Clip).unwrap()[&id].1.clone();
        clips::set_derived_meta(&store, &id, "ocrText", serde_json::json!("other words entirely")).unwrap();
        r.touch_clip(&id);
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        assert_ne!(r.index.known(ItemKind::Clip).unwrap()[&id].1, first, "the vector kept the old text's version");
    }

    /// The re-check's ask, measured: 100,000 clips — text, images whose `meta` carries a 16 KiB
    /// thumbnail as a real one does, some hidden — and how long a capture would wait for the
    /// store's lock while each background phase and each kind of search runs.
    /// `cargo test --lib -- --ignored measure_lock_hold --nocapture`.
    #[test]
    #[ignore]
    fn measure_lock_hold_at_100k() {
        use std::sync::atomic::{AtomicBool, Ordering};
        const N: usize = 100_000;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
        let thumbnail = format!("data:image/png;base64,{}", "A".repeat(16 * 1024 - 22));
        let words = ["invoice", "acme", "tracking", "parcel", "flight", "dubai", "deploy", "staging", "renewal", "budget", "report", "thread", "meeting", "notes", "release"];
        let apps = ["Slack", "Safari", "Mail", "Google Chrome"];
        let t0 = Instant::now();
        for i in 0..N {
            let id = new_id();
            let day = 1 + (i % 28);
            let image = i % 10 >= 7;
            let hidden = i % 20 == 3;
            let text = (0..12).map(|k| words[(i * 7 + k * 3) % words.len()]).collect::<Vec<_>>().join(" ");
            let mut meta = if image {
                serde_json::json!({ "thumbnail": thumbnail, "width": 1440, "height": 900, "format": "PNG" })
            } else {
                serde_json::json!({ "charCount": text.len() })
            };
            if hidden {
                meta["secret"] = serde_json::json!(true);
            }
            insert(
                &store,
                &NewClip {
                    id: id.clone(),
                    kind: if image { ClipKind::Image } else { ClipKind::Text },
                    hash: format!("h-{i}"),
                    preview_text: if image { "PNG image 1440×900".into() } else { text.clone() },
                    source: ClipSource { bundle_id: None, app_name: Some(apps[i % apps.len()].into()) },
                    meta,
                    flavors: vec![if image {
                        NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(format!("png-{i}").into_bytes()) }
                    } else {
                        NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: FlavorBytes::Inline(text.into_bytes()) }
                    }],
                    copied_at: format!("2026-10-{day:02}T10:00:00Z"),
                },
            )
            .unwrap();
        }
        eprintln!("MEASURE built {N} clips in {:.1}s", t0.elapsed().as_secs_f64());

        // A capture's view: how long it waits for the store's lock, sampled every 2 ms.
        let waits = Arc::new(std::sync::Mutex::new(Vec::<(Instant, Duration)>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let probe = {
            let (store, waits, stop) = (store.clone(), waits.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let t = Instant::now();
                    let guard = store.conn();
                    let waited = t.elapsed();
                    drop(guard);
                    waits.lock().unwrap().push((t, waited));
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
        };
        let phase = |name: &str, work: &mut dyn FnMut() -> usize| {
            let t = Instant::now();
            let units = work();
            let took = t.elapsed();
            let end = Instant::now();
            // A wait that began in the phase is the phase's, wherever it ended.
            std::thread::sleep(Duration::from_millis(50));
            let mut w: Vec<Duration> =
                waits.lock().unwrap().iter().filter(|(at, _)| *at >= t && *at <= end).map(|(_, d)| *d).collect();
            w.sort();
            let max = w.last().copied().unwrap_or_default();
            let p99 = w.get(w.len().saturating_sub(1).min(w.len() * 99 / 100)).copied().unwrap_or_default();
            eprintln!(
                "MEASURE {name}: {units} units in {:.2}s; capture lock wait max {:.1} ms, p99 {:.2} ms over {} samples",
                took.as_secs_f64(),
                max.as_secs_f64() * 1e3,
                p99.as_secs_f64() * 1e3,
                w.len()
            );
        };

        let fake = Arc::new(FakeRecognizer::new());
        let r = Recall::new(SemanticIndex::open(&dir.path().join("semantic.db")).unwrap(), Arc::new(FakeEmbedder::new()), fake);
        phase("launch scrub of hidden rows", &mut || clips::scrub_hidden_recall_meta(&store).unwrap());
        phase("embedding walk to the end, steps of 32", &mut || {
            let mut n = 0;
            loop {
                let p = embed_step(&store, &r, EMBED_PER_STEP).unwrap();
                n += p.embedded;
                if !p.more {
                    break n;
                }
            }
        });
        phase("text recognition walk, 300 steps of 1", &mut || {
            let mut n = 0;
            for _ in 0..300 {
                n += crate::recall::ocr::ocr_step(&store, &r, OCR_PER_STEP, &|_| {}).unwrap().recognized;
            }
            n
        });
        phase("text recognition walk to the end, steps of 32", &mut || {
            let mut n = 0;
            loop {
                let p = crate::recall::ocr::ocr_step(&store, &r, 32, &|_| {}).unwrap();
                n += p.recognized;
                if !p.more {
                    break n;
                }
            }
        });
        phase("sweep, one round", &mut || {
            let mut after = String::new();
            let mut slices = 0;
            loop {
                after = sweep_step(&store, &r, &after).unwrap().0;
                slices += 1;
                if after.is_empty() {
                    break slices * SWEEP_PER_TURN;
                }
            }
        });
        let dir2 = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir2.path());
        let mut state = LoopState::default();
        // Settle the loop (the recognizer's writes are the history's), then idle.
        while turn(&store, &r, &settings, &mut state, &|_| {}) {}
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        phase("idle turns, 50", &mut || {
            let looks = state.ocr_looks;
            for _ in 0..50 {
                turn(&store, &r, &settings, &mut state, &|_| {});
            }
            assert_eq!(state.ocr_looks, looks, "an idle turn looked for images");
            50
        });
        for (q, label) in [
            ("acme invoice renewal", "search, words and meaning"),
            ("invoice from slack", "search, app filter"),
            ("deploy yesterday", "search, date filter"),
            ("last week", "search, filters only"),
        ] {
            phase(&format!("{label}, cold"), &mut || {
                search_clips_for_test(&store, &r, q);
                1
            });
            phase(&format!("{label}, warm x10"), &mut || {
                for _ in 0..10 {
                    search_clips_for_test(&store, &r, q);
                }
                10
            });
        }
        stop.store(true, Ordering::Relaxed);
        probe.join().unwrap();
    }

    fn search_clips_for_test(store: &Store, r: &Recall, q: &str) {
        let now = crate::recall::query::parse_iso8601("2026-10-29T12:00:00Z").unwrap();
        let _ = crate::recall::hybrid::search_clips(store, r, true, q, 8, now, &crate::recall::query::FixedOffset(0));
    }

    #[test]
    fn turning_image_text_off_removes_it_from_meta_and_from_search() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let store = Store::open_in_memory().unwrap();
        let fake = FakeRecognizer::new();
        fake.reads(b"png", "Boarding pass DXB to LHR");
        let r = Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(FakeEmbedder::new()), Arc::new(fake));
        let id = image(&store, b"png");
        let mut state = LoopState::default();
        turn(&store, &r, &settings, &mut state, &|_| {});
        assert_eq!(clips::get(&store, &id).unwrap().unwrap().meta["ocrText"], "Boarding pass DXB to LHR");
        settings.set(super::super::KEY_OCR, serde_json::json!(false)).unwrap();
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        assert!(clips::get(&store, &id).unwrap().unwrap().meta.get("ocrText").is_none(), "off kept the text");
        let found = crate::store::search::search(
            &store,
            crate::store::search::SearchMode::Exact,
            "boarding pass",
            crate::store::search::SortBy::LastCopiedAt,
            10,
        )
        .unwrap();
        assert!(found.is_empty(), "off kept the text in the search index");
    }

    #[test]
    fn turning_source_urls_off_removes_the_pages() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let store = Store::open_in_memory().unwrap();
        let r = recall();
        let id = new_id();
        insert(
            &store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: "h-page".into(),
                preview_text: "words".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({ "sourceUrl": "https://example.com/a", "charCount": 5 }),
                flavors: vec![NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: FlavorBytes::Inline(b"words".to_vec()) }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        settings.set(super::super::KEY_SOURCE_URLS, serde_json::json!(false)).unwrap();
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state_default(), &|_| {});
        }
        let meta = clips::get(&store, &id).unwrap().unwrap().meta;
        assert!(meta.get("sourceUrl").is_none(), "off kept the page: {meta}");
        assert_eq!(meta["charCount"], 5);
    }

    fn state_default() -> LoopState {
        LoopState::default()
    }

    #[test]
    fn an_image_is_embedded_by_its_recognised_text() {
        let store = Store::open_in_memory().unwrap();
        let fake = FakeRecognizer::new();
        fake.reads(b"png", "Boarding pass DXB to LHR");
        let r = Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(FakeEmbedder::new()), Arc::new(fake));
        let id = new_id();
        insert(
            &store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: "h-img".into(),
                preview_text: "PNG image 10×10".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(b"png".to_vec()) }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        assert_eq!(embed_step(&store, &r, 10).unwrap().embedded, 0, "no text yet");
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let mut state = LoopState::default();
        for _ in 0..3 {
            turn(&store, &r, &settings, &mut state, &|_| {});
        }
        assert!(r.index.known(ItemKind::Clip).unwrap().contains_key(&id), "the image's text was never embedded");
    }
}
