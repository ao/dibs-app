//! Hybrid search: the index's words, the vectors' meaning, and plain date and app words, as one
//! ranked answer — for the "by meaning" group in All (`semantic_search`), and for Ask's own
//! `semantic_search` tool ([`retrieve`], through `recall::ask`).
//!
//! ## How two incomparable scores become one order
//!
//! Reciprocal rank fusion: each list ranks its own candidates, and a candidate scores
//! `Σ 1 / (K + rank)` over the lists it is in. It needs no calibration between a trigram match
//! and a cosine — which have no common scale, the argument `rows.ts` makes against blending
//! sections — and a clip both lists found outranks one either found alone. `K = 60` is the
//! constant of the paper that named the method (Cormack et al., SIGIR 2009).
//!
//! ## What "by meaning" admits
//!
//! A vector match counts only above an absolute floor and within a window of the best one
//! ([`MIN_MEANING`], [`MEANING_WINDOW`]): every clip has *some* cosine with every query, and a
//! list that always shows five "related" clips teaches the user to ignore it. Both numbers are
//! starting points for `NLEmbedding`; they are the first thing to tune on the owner's history,
//! which only a Mac can do.
//!
//! ## What a keystroke costs the history's lock
//!
//! The filters are answered in SQL on indexed columns (`last_copied_at`), never by reading every
//! row's `meta` in Rust, and remembered until the history next changes ([`HybridCache`]): typing
//! on after "yesterday" asks the same filter again on every key. The applications `from X` can
//! name are kept too, and topped up from the rows added since — never a scan of the history.

use super::embed;
use super::query::{self, Calendar, Epoch, Parsed};
use super::semantic::ItemKind;
use super::Recall;
use crate::contracts::Clip;
use crate::store::search::{SearchMode, SortBy};
use crate::store::{clips, Store};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// The rank-fusion constant.
pub const RRF_K: f32 = 60.0;
/// How many candidates each list contributes before fusion.
pub const POOL: usize = 60;
/// The lowest cosine a vector match may have and count as "by meaning".
pub const MIN_MEANING: f32 = 0.30;
/// How far below the best vector match another may be and still count.
pub const MEANING_WINDOW: f32 = 0.20;

/// Why a clip is in the answer — the row's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// The index matched its words.
    Words,
    /// Its vector is near the query's.
    Meaning,
    /// It was copied in the date range the query named.
    Date,
    /// It came from the application the query named.
    App,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticMatch {
    pub clip: Clip,
    pub score: f32,
    pub why: Vec<Why>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SemanticResults {
    pub matches: Vec<SemanticMatch>,
    /// The filters the query named, as written — `["yesterday", "from Slack"]` — for the
    /// group's header.
    pub filters: Vec<String>,
    /// Vault notes the query means, one row each at its best passage (`vault_by_meaning`,
    /// `Vault::hits_for_chunks`) — drawn and opened as the vault's own rows. Empty when a date
    /// or app filter was named (a note has neither), and without a vault.
    pub vault: Vec<crate::vault::index::VaultHit>,
}

/// Words too common to narrow a search, dropped before the per-word half of the index search.
/// English only: the vectors are English too (`platform/macos/natural_language.rs`).
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "what", "was", "were", "are", "you", "your", "from",
    "have", "has", "had", "did", "does", "not", "but", "all", "any", "can", "copied", "copy", "pasted",
    "where", "when", "which", "who", "how", "about", "into", "some", "there", "their", "they", "them",
    "then", "than", "its", "it's", "i've", "find", "show", "me", "my",
];

/// The most clips one filter admits, for the vectors to keep. Past this the newest are kept:
/// a filter that admits more is not narrowing anything a person could read.
pub const ALLOWED_MAX: usize = 20_000;

/// What searches remember between keystrokes.
#[derive(Default)]
pub struct HybridCache {
    /// The applications the history has copied from, and how far through the history they go.
    apps: Mutex<AppsSeen>,
    /// The clips the last filter admitted: the filter, the history's change count it was read
    /// at, and the ids.
    allowed: Mutex<Option<AllowedEntry>>,
    allowed_runs: std::sync::atomic::AtomicUsize,
}

/// A filter, as the cache compares them.
type FilterKey = (Option<(Epoch, Epoch)>, Vec<String>);

/// The clips one filter admitted, and the history's change count when it was read.
type AllowedEntry = (FilterKey, u64, Arc<HashSet<String>>);

impl HybridCache {
    /// How many times a filtered search has had to read which clips its filters admit.
    pub fn allowed_runs(&self) -> usize {
        self.allowed_runs.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// What [`history_apps`] has read: the names, the newest rowid and the newest `last_copied_at`
/// they cover, and the store's change count when it looked.
#[derive(Default)]
struct AppsSeen {
    rowid: i64,
    copied: String,
    changes: u64,
    names: BTreeSet<String>,
}

/// The newest rowid, and the newest `last_copied_at` of a live clip. Subqueries, each read off an
/// index, never a scan: `MAX(rowid)` off the table's own, and the newest copy once per value of
/// `pinned` off `idx_clips_pinned_last_copied` — the only index `last_copied_at` is in, after
/// `pinned` and only for live rows — the larger of the two kept (each `''` when there is none,
/// because a two-argument `max` with a NULL is NULL).
const NEWEST: &str = "SELECT (SELECT COALESCE(MAX(rowid), 0) FROM clips),
    max(COALESCE((SELECT last_copied_at FROM clips WHERE deleted_at IS NULL AND pinned = 1
                   ORDER BY last_copied_at DESC LIMIT 1), ''),
        COALESCE((SELECT last_copied_at FROM clips WHERE deleted_at IS NULL AND pinned = 0
                   ORDER BY last_copied_at DESC LIMIT 1), ''))";

/// The apps of the rows added after a rowid: `rowid`'s own range, never a scan.
const APPS_ADDED_SINCE: &str = "SELECT DISTINCT source_name FROM clips
  WHERE rowid > ?1 AND source_name IS NOT NULL AND source_name != ''";

/// The apps of the live rows copied at or after a time — a re-copy names its app
/// (`capture::provenance`), and stamps the row then; a revival from the delete window makes the
/// row live again as it does. Through `idx_clips_pinned_last_copied`, a range for each value of
/// `pinned`, never a scan. A deleted row's app is not wanted: its filter admits nothing.
const APPS_COPIED_SINCE: &str = "SELECT DISTINCT source_name FROM clips
  WHERE deleted_at IS NULL AND pinned IN (1, 0) AND last_copied_at >= ?1
    AND source_name IS NOT NULL AND source_name != ''";

/// The applications the history has copied from, for `from X` — kept, and topped up from the
/// rows added since it last looked, and from the rows copied since: a re-copy in another app
/// names that app on a row that already existed (an app whose clips are all gone stays named,
/// harmlessly: its filter admits nothing). Started again when the newest rows went (an erase).
///
/// Looked at again whenever the store changed, through its indexes: the rows copied in the
/// second it last saw are read again, so a re-copy within that second is not missed.
fn history_apps(store: &Store, cache: &HybridCache) -> Vec<String> {
    let mut seen = cache.apps.lock().unwrap_or_else(|p| p.into_inner());
    let conn = store.conn();
    let (newest, copied): (i64, String) =
        conn.query_row(NEWEST, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
    let changes = conn.total_changes();
    if newest < seen.rowid {
        *seen = AppsSeen::default();
    }
    if newest > seen.rowid || changes != seen.changes {
        fn read(conn: &rusqlite::Connection, sql: &str, arg: &dyn rusqlite::ToSql, into: &mut BTreeSet<String>) {
            if let Ok(mut stmt) = conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map([arg], |r| r.get::<_, String>(0)) {
                    into.extend(rows.flatten());
                }
            }
        }
        let AppsSeen { rowid, copied: since, names, .. } = &mut *seen;
        read(&conn, APPS_ADDED_SINCE, rowid, names);
        // Nothing to look at again before the first look: the rowid half has read every row.
        if !since.is_empty() {
            read(&conn, APPS_COPIED_SINCE, since, names);
        }
        seen.rowid = newest;
        seen.copied = copied;
        seen.changes = changes;
    }
    seen.names.iter().cloned().collect()
}

/// Whether a clip passes the query's date and app filters.
fn passes(clip: &Clip, parsed: &Parsed) -> bool {
    passes_at(&clip.first_copied_at, &clip.last_copied_at, clip.source.app_name.as_deref(), parsed)
}

/// [`passes`], from the columns.
fn passes_at(first: &str, last: &str, app: Option<&str>, parsed: &Parsed) -> bool {
    if let Some(range) = parsed.range {
        let first = query::parse_iso8601(first);
        let last = query::parse_iso8601(last);
        // Copied in the range: the first copy, the last, or (for a clip copied many times) a
        // span that covers it — the clip was in use then.
        let hit = first.is_some_and(|t| range.contains(t))
            || last.is_some_and(|t| range.contains(t))
            || matches!((first, last), (Some(f), Some(l)) if f < range.start && l >= range.end);
        if !hit {
            return false;
        }
    }
    if !parsed.apps.is_empty() {
        let Some(name) = app else { return false };
        if !parsed.apps.iter().any(|a| a == name) {
            return false;
        }
    }
    true
}

/// The SQL condition for the filters, and its arguments: the date range on `last_copied_at`'s
/// index and the applications by name — columns that sit before `meta_json` in the row, so the
/// scan never reads an image's 16 KiB of metadata. Deleted and hidden clips are left to the load
/// (`clips::get`, `clips::is_secret`), which every answer goes through anyway: tested here, they
/// made the store read every row's metadata, and the history's lock was held for most of a
/// second at 100,000 clips.
///
/// "Copied in the range" is a clip in use then: copied first before its end and last after its
/// start — its first copy, its last, or a span of copies that covers it.
fn filter_sql(parsed: &Parsed) -> (String, Vec<String>) {
    let mut sql = String::from("1");
    let mut args: Vec<String> = Vec::new();
    if let Some(range) = parsed.range {
        let at = |t: Epoch| clips::iso8601(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t.max(0) as u64));
        sql.push_str(" AND last_copied_at >= ? AND first_copied_at < ?");
        args.push(at(range.start));
        args.push(at(range.end));
    }
    if !parsed.apps.is_empty() {
        sql.push_str(&format!(" AND source_name IN ({})", vec!["?"; parsed.apps.len()].join(", ")));
        args.extend(parsed.apps.iter().cloned());
    }
    (sql, args)
}

fn ids_where(store: &Store, sql: &str, args: &[String]) -> Vec<String> {
    let conn = store.conn();
    let ids: Vec<String> = match conn.prepare(sql) {
        Ok(mut stmt) => stmt
            .query_map(rusqlite::params_from_iter(args.iter()), |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default(),
        Err(e) => {
            tracing::warn!("recall: the filter query failed: {e}");
            Vec::new()
        }
    };
    ids
}

/// The ids of the clips the filters admit — the vectors' `keep` — kept until the history
/// changes. A deleted or hidden one among them is refused at the load, like any candidate.
fn allowed_ids(store: &Store, cache: &HybridCache, parsed: &Parsed) -> Arc<HashSet<String>> {
    let key: FilterKey = (parsed.range.map(|r| (r.start, r.end)), parsed.apps.clone());
    let changes = store.conn().total_changes();
    {
        let held = cache.allowed.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((k, at, ids)) = held.as_ref() {
            if *k == key && *at == changes {
                return ids.clone();
            }
        }
    }
    cache.allowed_runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let (condition, args) = filter_sql(parsed);
    let ids: HashSet<String> =
        ids_where(store, &format!("SELECT id FROM clips WHERE {condition} LIMIT {ALLOWED_MAX}"), &args)
            .into_iter()
            .collect();
    let ids = Arc::new(ids);
    *cache.allowed.lock().unwrap_or_else(|p| p.into_inner()) = Some((key, changes, ids.clone()));
    ids
}

/// The newest clips the filters admit, for a query that is only filters — twice as many as
/// asked for, since the load refuses the deleted and hidden ones among them.
fn newest_allowed(store: &Store, parsed: &Parsed, limit: usize) -> Vec<String> {
    let (condition, args) = filter_sql(parsed);
    ids_where(
        store,
        &format!("SELECT id FROM clips WHERE {condition} ORDER BY last_copied_at DESC LIMIT {}", limit * 2),
        &args,
    )
}


/// The words worth searching the index for one at a time.
fn content_words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let w: String = word
            .to_lowercase()
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_owned();
        if w.chars().count() >= 3 && !STOPWORDS.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out.truncate(6);
    out
}

/// The index's candidates, best first: the phrase, then clips that contain every content word.
fn word_hits(store: &Store, text: &str, per_word: bool) -> Vec<String> {
    let search = |q: &str| -> Vec<String> {
        crate::store::search::search(store, SearchMode::Exact, q, SortBy::LastCopiedAt, POOL as u32)
            .map(|clips| clips.into_iter().map(|c| c.id).collect())
            .unwrap_or_default()
    };
    let mut out = search(text);
    let mut words = content_words(text);
    // Each word is a search of the index on the store's lock: only when the phrase found little,
    // and only the first three words.
    words.truncate(3);
    if !per_word || out.len() >= 10 || words.is_empty() || (words.len() == 1 && words[0] == text.trim().to_lowercase()) {
        return out;
    }
    let mut common: Option<Vec<String>> = None;
    for word in &words {
        let ids = search(word);
        common = Some(match common {
            None => ids,
            Some(prev) => prev.into_iter().filter(|id| ids.contains(id)).collect(),
        });
    }
    for id in common.unwrap_or_default() {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The vectors' candidates, best first, with their cosines — only those "by meaning" admits.
fn meaning_hits(
    recall: &Recall,
    text: &str,
    kinds: &[ItemKind],
    keep: &dyn Fn(ItemKind, &str) -> bool,
) -> Vec<(ItemKind, String, f32)> {
    if !recall.embedder.available() {
        return Vec::new();
    }
    let Some(prepared) = embed::prepare(None, text) else { return Vec::new() };
    let Some(q) = recall.embedder.embed(&prepared) else { return Vec::new() };
    let hits = match recall.index.nearest(&q, kinds, POOL, MIN_MEANING, keep) {
        Ok(hits) => hits,
        Err(e) => {
            tracing::warn!("recall: the vector search failed: {e}");
            return Vec::new();
        }
    };
    let best = hits.first().map_or(0.0, |h| h.score);
    hits.into_iter()
        .filter(|h| h.score >= best - MEANING_WINDOW)
        .map(|h| (h.kind, h.id, h.score))
        .collect()
}

/// Fuse ranked lists by reciprocal rank.
fn fuse(lists: &[(&[String], Why)]) -> Vec<(String, f32, Vec<Why>)> {
    let mut scored: HashMap<String, (f32, Vec<Why>, usize)> = HashMap::new();
    let mut order = 0usize;
    for (list, why) in lists {
        for (rank, id) in list.iter().enumerate() {
            let entry = scored.entry(id.clone()).or_insert_with(|| {
                order += 1;
                (0.0, Vec::new(), order)
            });
            entry.0 += 1.0 / (RRF_K + rank as f32 + 1.0);
            if !entry.1.contains(why) {
                entry.1.push(*why);
            }
        }
    }
    let mut out: Vec<(String, f32, Vec<Why>, usize)> =
        scored.into_iter().map(|(id, (s, w, o))| (id, s, w, o)).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.3.cmp(&b.3)));
    out.into_iter().map(|(id, s, w, _)| (id, s, w)).collect()
}

/// Search the history by words, meaning, date and app.
///
/// `meaning` is `false` while `recall.semantic` is off: the words, dates and apps still work.
/// Hidden and deleted clips are never in the answer, whatever the index or the vectors hold —
/// each candidate is read back through `clips::get` and refused if it is hidden.
pub fn search_clips(
    store: &Store,
    recall: &Recall,
    meaning: bool,
    query_text: &str,
    limit: usize,
    now: Epoch,
    calendar: &dyn Calendar,
) -> SemanticResults {
    search_clips_with(store, recall, meaning, false, query_text, limit, now, calendar)
}

/// [`search_clips`], and — for [`retrieve`], which runs once per question rather than once per
/// keystroke — also the clips holding each content word of a phrase the index did not find
/// whole ([`word_hits`]): three more searches of the index on the store's lock, which the
/// "by meaning" group, asked on every pause in typing, does not pay for.
#[allow(clippy::too_many_arguments)]
fn search_clips_with(
    store: &Store,
    recall: &Recall,
    meaning: bool,
    per_word: bool,
    query_text: &str,
    limit: usize,
    now: Epoch,
    calendar: &dyn Calendar,
) -> SemanticResults {
    let parsed = query::parse(query_text, &history_apps(store, &recall.hybrid), now, calendar);
    let text = parsed.text.trim().to_owned();
    if text.is_empty() && !parsed.has_filters() {
        return SemanticResults::default();
    }

    let allowed = parsed.has_filters().then(|| allowed_ids(store, &recall.hybrid, &parsed));
    let keep = |kind: ItemKind, id: &str| kind == ItemKind::Clip && allowed.as_ref().is_none_or(|a| a.contains(id));

    let (words, by_meaning): (Vec<String>, Vec<String>) = if text.is_empty() {
        // Only filters: the clips they admit, newest first.
        let ids = newest_allowed(store, &parsed, POOL);
        (ids, Vec::new())
    } else {
        let words = word_hits(store, &text, per_word).into_iter().filter(|id| keep(ItemKind::Clip, id)).collect();
        let by_meaning = if meaning {
            meaning_hits(recall, &text, &[ItemKind::Clip], &keep).into_iter().map(|(_, id, _)| id).collect()
        } else {
            Vec::new()
        };
        (words, by_meaning)
    };

    let fused = fuse(&[(&words, Why::Words), (&by_meaning, Why::Meaning)]);
    let mut matches = Vec::new();
    for (id, score, mut why) in fused {
        if matches.len() >= limit {
            break;
        }
        let Ok(Some(clip)) = clips::get(store, &id) else { continue };
        if clips::is_secret(&clip) || !passes(&clip, &parsed) {
            continue;
        }
        if parsed.range.is_some() {
            why.push(Why::Date);
        }
        if !parsed.apps.is_empty() {
            why.push(Why::App);
        }
        // Only-filter answers are not "words".
        if text.is_empty() {
            why.retain(|w| *w != Why::Words);
        }
        matches.push(SemanticMatch { clip, score, why });
    }
    SemanticResults { matches, filters: parsed.said, vault: Vec::new() }
}

/// One thing [`retrieve`] found: text to ground an answer in, and what to cite.
///
/// **No page address, ever.** A clip's `sourceUrl` stays on the Mac (`recall` module docs), and
/// this type has no field it could travel in.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Retrieved {
    pub kind: ItemKind,
    pub id: String,
    /// A note's title, or a clip's name.
    pub title: Option<String>,
    /// The text, at most [`RETRIEVED_MAX_CHARS`]. Empty for a vault chunk, which the vault's own
    /// index holds the text of (`vault-index.db`) — its caller reads it from there.
    pub text: String,
    /// When it was copied or last edited (`YYYY-MM-DDTHH:MM:SSZ`).
    pub at: Option<String>,
    /// The application a clip came from.
    pub app: Option<String>,
    pub score: f32,
}

/// The most of an item's text handed to Ask.
pub const RETRIEVED_MAX_CHARS: usize = 1_500;

fn head(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Clips, notes and vault chunks for a question, best first. `recall::ask::MeaningRetriever`
/// exposes only clips and Dibs notes; decision 12 leaves these vault ids for local vault search,
/// and an Obsidian note reaches Ask only after the user attaches it.
///
/// Clips go through [`search_clips`] (so a hidden clip is never retrieved); notes through their
/// own index and their vectors; vault chunks through their vectors only, by id, for the vault
/// stream to blend with `vault-index.db`. `meaning` is `false` when `recall.semantic` is off.
pub fn retrieve(
    store: &Store,
    recall: &Recall,
    meaning: bool,
    question: &str,
    limit: usize,
    now: Epoch,
    calendar: &dyn Calendar,
) -> Vec<Retrieved> {
    let mut out: Vec<Retrieved> = Vec::new();

    for m in search_clips_with(store, recall, meaning, true, question, limit, now, calendar).matches {
        let text = if m.clip.kind == crate::contracts::ClipKind::Image {
            super::ocr_text_for_index(&m.clip.meta.to_string()).unwrap_or_else(|| m.clip.preview_text.clone())
        } else {
            clips::plain_text_head(store, &m.clip.id)
                .ok()
                .flatten()
                .unwrap_or_else(|| m.clip.preview_text.clone())
        };
        out.push(Retrieved {
            kind: ItemKind::Clip,
            id: m.clip.id.clone(),
            title: m.clip.meta.get(clips::META_LABEL_KEY).and_then(|v| v.as_str()).map(str::to_owned),
            text: head(&text, RETRIEVED_MAX_CHARS),
            at: Some(m.clip.last_copied_at.clone()),
            app: m.clip.source.app_name.clone(),
            score: m.score,
        });
    }

    // Notes: the phrase in their own index, and their vectors.
    let parsed = query::parse(question, &[], now, calendar);
    let text = parsed.text.trim();
    if !text.is_empty() {
        let words: Vec<String> = crate::store::notes::list(store, text, POOL as u32)
            .map(|notes| notes.into_iter().map(|n| n.id).collect())
            .unwrap_or_default();
        let by_meaning: Vec<String> = if meaning {
            meaning_hits(recall, text, &[ItemKind::Note], &|k, _| k == ItemKind::Note)
                .into_iter()
                .map(|(_, id, _)| id)
                .collect()
        } else {
            Vec::new()
        };
        for (id, score, _) in fuse(&[(&words, Why::Words), (&by_meaning, Why::Meaning)]).into_iter().take(limit) {
            if let Ok(Some(note)) = crate::store::notes::get(store, &id) {
                out.push(Retrieved {
                    kind: ItemKind::Note,
                    id: note.id,
                    title: Some(note.title).filter(|t| !t.is_empty()),
                    text: head(&note.body, RETRIEVED_MAX_CHARS),
                    at: Some(note.updated_at),
                    app: None,
                    score,
                });
            }
        }
        if meaning {
            for (_, id, score) in meaning_hits(recall, text, &[ItemKind::Vault], &|k, _| k == ItemKind::Vault).into_iter().take(limit) {
                out.push(Retrieved { kind: ItemKind::Vault, id, title: None, text: String::new(), at: None, app: None, score });
            }
        }
    }

    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(limit);
    out
}

/// The vault passages nearest a query, by id (`<path>#<n>`) and cosine, best first. The
/// passages are the vault's to choose (`recall::VaultSource`, `worker::vault_step`); only their
/// vectors are here.
pub fn nearest_vault(recall: &Recall, query_text: &str, limit: usize) -> Vec<(String, f32)> {
    meaning_hits(recall, query_text, &[ItemKind::Vault], &|k, _| k == ItemKind::Vault)
        .into_iter()
        .take(limit)
        .map(|(_, id, s)| (id, s))
        .collect()
}

/// The vault notes a query means, for the "by meaning" group: each note's best passage id, best
/// note first, at most `limit` notes — the vault turns them into rows (`Vault::hits_for_chunks`).
pub fn vault_by_meaning(recall: &Recall, query_text: &str, limit: usize) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (id, _) in nearest_vault(recall, query_text, POOL) {
        if out.len() >= limit {
            break;
        }
        let note = id.rsplit_once('#').map_or(id.as_str(), |(path, _)| path).to_owned();
        if seen.insert(note) {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::recall::embed::{Embedder, FakeEmbedder};
    use crate::recall::ocr::NoRecognizer;
    use crate::recall::query::FixedOffset;
    use crate::recall::semantic::SemanticIndex;
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
    use std::sync::Arc;

    const NOW: Epoch = 1_793_098_800; // Tuesday 2026-10-27 11:00Z
    const UTC: FixedOffset = FixedOffset(0);

    fn recall_with(embedder: FakeEmbedder) -> Recall {
        Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(embedder), Arc::new(NoRecognizer))
    }

    fn add(store: &Store, text: &str, app: &str, at: &str) -> String {
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: format!("h-{id}"),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: Some(app.into()) },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: at.into(),
            },
        )
        .unwrap();
        id
    }

    fn embed_all(store: &Store, recall: &Recall) {
        while crate::recall::worker::embed_step(store, recall, 64).unwrap().embedded > 0 {}
    }

    #[test]
    fn a_match_by_meaning_finds_what_the_words_cannot() {
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::with_concepts(&[("car", "automobile")]));
        let auto = add(&store, "automobile insurance renewal", "Mail", "2026-10-20T10:00:00Z");
        let _pasta = add(&store, "pasta with basil", "Notes", "2026-10-21T10:00:00Z");
        embed_all(&store, &recall);

        let r = search_clips(&store, &recall, true, "car insurance", 10, NOW, &UTC);
        let first = &r.matches[0];
        assert_eq!(first.clip.id, auto);
        assert!(first.why.contains(&Why::Meaning));
        assert!(!r.matches.iter().any(|m| m.clip.preview_text.contains("pasta")));
    }

    #[test]
    fn the_words_and_the_meaning_together_outrank_either_alone() {
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let both = add(&store, "tracking number for the parcel", "Safari", "2026-10-26T10:00:00Z");
        let _words = add(&store, "tracking", "Safari", "2026-10-26T11:00:00Z");
        embed_all(&store, &recall);
        let r = search_clips(&store, &recall, true, "tracking number", 10, NOW, &UTC);
        assert_eq!(r.matches[0].clip.id, both);
        assert!(r.matches[0].why.contains(&Why::Words) && r.matches[0].why.contains(&Why::Meaning));
    }

    #[test]
    fn dates_and_apps_filter_and_say_so() {
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let monday_slack = add(&store, "deploy link for staging", "Slack", "2026-10-26T09:00:00Z");
        let _monday_mail = add(&store, "deploy link for staging again", "Mail", "2026-10-26T09:30:00Z");
        let _last_week = add(&store, "deploy link old", "Slack", "2026-10-19T09:00:00Z");
        embed_all(&store, &recall);

        let r = search_clips(&store, &recall, true, "deploy link yesterday from Slack", 10, NOW, &UTC);
        assert_eq!(r.matches.iter().map(|m| m.clip.id.clone()).collect::<Vec<_>>(), vec![monday_slack.clone()]);
        assert!(r.matches[0].why.contains(&Why::Date) && r.matches[0].why.contains(&Why::App));
        assert_eq!(r.filters, vec!["yesterday", "from Slack"]);

        // Filters alone list what they admit, newest first.
        let r = search_clips(&store, &recall, true, "from slack", 10, NOW, &UTC);
        assert_eq!(r.matches.len(), 2);
        assert_eq!(r.matches[0].clip.id, monday_slack);
        assert!(!r.matches[0].why.contains(&Why::Words));
    }

    #[test]
    fn a_hidden_clip_is_never_in_the_answer_whatever_the_vectors_hold() {
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let secret = add(&store, "bank password reset code", "Safari", "2026-10-26T10:00:00Z");
        embed_all(&store, &recall);
        assert_eq!(recall.index.count(ItemKind::Clip).unwrap(), 1);
        clips::set_secret(&store, &secret, true).unwrap();
        // The vector is still there (the reconcile has not run), and still nothing comes back.
        let r = search_clips(&store, &recall, true, "bank password reset", 10, NOW, &UTC);
        assert!(r.matches.is_empty(), "{:?}", r.matches);
        let r = search_clips(&store, &recall, true, "today", 10, NOW, &UTC);
        assert!(r.matches.is_empty());
        assert!(retrieve(&store, &recall, true, "bank password", 10, NOW, &UTC).is_empty());
    }

    #[test]
    fn with_meaning_off_the_words_and_filters_still_answer() {
        let store = Store::open_in_memory().unwrap();
        let id = add(&store, "flight to dubai on friday", "Mail", "2026-10-27T08:00:00Z");
        let recall = recall_with(FakeEmbedder::new());
        let r = search_clips(&store, &recall, false, "flight to dubai today", 10, NOW, &UTC);
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].clip.id, id);
        assert_eq!(r.matches[0].why, vec![Why::Words, Why::Date]);
    }

    #[test]
    fn ask_s_retriever_also_finds_every_word_where_the_phrase_is_missing() {
        // The panel's group searches the phrase; the retriever, once per question, also each word.
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let id = add(&store, "flight to dubai on friday", "Mail", "2026-10-27T08:00:00Z");
        assert!(search_clips(&store, &recall, false, "dubai flight", 10, NOW, &UTC).matches.is_empty());
        let got = retrieve(&store, &recall, false, "dubai flight", 10, NOW, &UTC);
        assert_eq!(got.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![id]);
    }

    #[test]
    fn a_filter_is_read_once_until_the_history_changes() {
        // Typing on after "yesterday" asks the same filter again on every keystroke; the clips
        // it admits are read once, not once per key, until a write changes the answer.
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        add(&store, "deploy link for staging", "Slack", "2026-10-26T09:00:00Z");
        search_clips(&store, &recall, true, "yesterday dep", 10, NOW, &UTC);
        search_clips(&store, &recall, true, "yesterday deploy", 10, NOW, &UTC);
        search_clips(&store, &recall, true, "yesterday deploy li", 10, NOW, &UTC);
        assert_eq!(recall.hybrid.allowed_runs(), 1);
        let later = add(&store, "deploy link again", "Slack", "2026-10-26T10:00:00Z");
        let r = search_clips(&store, &recall, true, "yesterday deploy link", 10, NOW, &UTC);
        assert_eq!(recall.hybrid.allowed_runs(), 2, "a write must invalidate the filter");
        assert!(r.matches.iter().any(|m| m.clip.id == later));
    }

    #[test]
    fn an_app_a_recopy_named_first_is_one_from_x_can_name() {
        // Review M2. A re-copy names the app it was copied in (`capture::provenance`), so a row's
        // app is no longer written by its insert alone. The list `from X` is read against was
        // topped up from new rows only, so "from Notes" was no filter until a clip was inserted
        // from Notes — a Safari clip copied again in Notes was not found by it.
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let notes = ClipSource { bundle_id: Some("com.apple.Notes".into()), app_name: Some("Notes".into()) };
        let later = add(&store, "deploy link for staging", "Safari", "2026-10-26T09:00:00Z");
        let same_second = add(&store, "the standup notes", "Safari", "2026-10-26T09:30:00Z");
        assert!(search_clips(&store, &recall, false, "from Notes", 10, NOW, &UTC).filters.is_empty(), "the premise");

        clips::bump_copy(&store, &later, "2026-10-26T10:00:00Z", Some(&notes)).unwrap();
        let r = search_clips(&store, &recall, false, "from Notes", 10, NOW, &UTC);
        assert_eq!(r.filters, vec!["from Notes"]);
        assert_eq!(r.matches.iter().map(|m| m.clip.id.clone()).collect::<Vec<_>>(), vec![later.clone()]);

        // And one copied again within the second the list last looked at: no newer time to see.
        let mail = ClipSource { bundle_id: Some("com.apple.mail".into()), app_name: Some("Mail".into()) };
        clips::bump_copy(&store, &same_second, "2026-10-26T10:00:00Z", Some(&mail)).unwrap();
        let r = search_clips(&store, &recall, false, "from Mail", 10, NOW, &UTC);
        assert_eq!(r.filters, vec!["from Mail"]);
        assert_eq!(r.matches.iter().map(|m| m.clip.id.clone()).collect::<Vec<_>>(), vec![same_second]);
    }

    #[test]
    fn the_app_list_is_read_through_indexes_and_never_by_a_scan() {
        // Class 8. Asked on every pause in typing and topped up whenever the store changed — a
        // pin included — so each read must touch only the rows it is about, at a million clips as
        // at ten: a plan step that scans `clips` is one that grows with the history.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        let plan = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> Vec<String> {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            stmt.query_map(args, |r| r.get::<_, String>(3)).unwrap().flatten().collect()
        };
        let plans = [
            (NEWEST, plan(NEWEST, &[])),
            (APPS_ADDED_SINCE, plan(APPS_ADDED_SINCE, &[&0i64])),
            (APPS_COPIED_SINCE, plan(APPS_COPIED_SINCE, &[&"2026-10-26T10:00:00Z"])),
        ];
        for (sql, steps) in &plans {
            let reads: Vec<&String> = steps.iter().filter(|step| step.contains(" clips")).collect();
            assert!(!reads.is_empty(), "{sql}\n{plans:#?}");
            assert!(reads.iter().all(|step| step.starts_with("SEARCH clips")), "{sql}\n{plans:#?}");
        }
    }

    #[test]
    fn an_empty_query_answers_nothing() {
        let store = Store::open_in_memory().unwrap();
        add(&store, "anything", "Mail", "2026-10-27T08:00:00Z");
        let recall = recall_with(FakeEmbedder::new());
        assert!(search_clips(&store, &recall, true, "   ", 10, NOW, &UTC).matches.is_empty());
    }

    #[test]
    fn retrieve_grounds_a_question_in_clips_and_notes_and_carries_no_page() {
        let store = Store::open_in_memory().unwrap();
        let recall = recall_with(FakeEmbedder::new());
        let id = new_id();
        insert(
            &store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: "h-track".into(),
                preview_text: "1Z999AA10123456784 tracking number".into(),
                source: ClipSource { bundle_id: None, app_name: Some("Safari".into()) },
                meta: serde_json::json!({ "sourceUrl": "https://ups.example.com/track?n=1" }),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(b"1Z999AA10123456784 tracking number".to_vec()),
                }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        let note = crate::store::notes::create(&store).unwrap();
        crate::store::notes::update(&store, &note.id, "Parcels", "the tracking number is in my clips").unwrap();
        embed_all(&store, &recall);

        let got = retrieve(&store, &recall, true, "what was the tracking number I copied tuesday", 5, NOW, &UTC);
        assert!(got.iter().any(|r| r.kind == ItemKind::Clip && r.id == id));
        let json = serde_json::to_string(&got).unwrap();
        assert!(!json.contains("ups.example.com"), "a page address reached Ask: {json}");
    }

    /// Throughput with the fake, for the report — `cargo test --lib -- --ignored measure_`.
    /// What a Linux box can measure: the store, the index, the scan and the blend. What it
    /// cannot: `NLEmbedding`'s own speed, which replaces the fake's `embed`, and Vision's.
    #[test]
    #[ignore]
    fn measure_recall_throughput_with_the_fake() {
        use std::time::Instant;
        let vocab = [
            "invoice", "acme", "tracking", "number", "parcel", "flight", "dubai", "meeting", "notes",
            "rust", "tauri", "clipboard", "password", "reset", "link", "recipe", "basil", "pasta",
            "budget", "report", "quarter", "slack", "thread", "deploy", "staging", "error", "log",
            "customer", "renewal", "insurance", "contract", "draft", "review", "release", "build",
        ];
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for n in [1_000usize, 10_000] {
            let store = Store::open_in_memory().unwrap();
            let recall = recall_with(FakeEmbedder::new());
            let texts: Vec<String> = (0..n)
                .map(|_| (0..12).map(|_| vocab[next() % vocab.len()]).collect::<Vec<_>>().join(" "))
                .collect();
            for (i, t) in texts.iter().enumerate() {
                let day = 1 + (i % 27);
                add(&store, t, if i % 3 == 0 { "Slack" } else { "Safari" }, &format!("2026-10-{day:02}T10:00:00Z"));
            }
            let t0 = Instant::now();
            let mut steps = 0;
            while crate::recall::worker::embed_step(&store, &recall, 256).unwrap().embedded > 0 {
                steps += 1;
            }
            let index_secs = t0.elapsed().as_secs_f64();

            let e = FakeEmbedder::new();
            let t1 = Instant::now();
            for t in texts.iter().take(1_000) {
                let _ = e.embed(t);
            }
            let embed_per_sec = 1_000.0 / t1.elapsed().as_secs_f64();

            let q = e.embed("acme invoice renewal").unwrap();
            let t2 = Instant::now();
            for _ in 0..50 {
                let _ = recall.index.nearest(&q, &[ItemKind::Clip], 60, MIN_MEANING, &|_, _| true).unwrap();
            }
            let scan_ms = t2.elapsed().as_secs_f64() * 1000.0 / 50.0;

            let t3 = Instant::now();
            for _ in 0..20 {
                let _ = search_clips(&store, &recall, true, "acme invoice renewal", 8, NOW, &UTC);
            }
            let hybrid_ms = t3.elapsed().as_secs_f64() * 1000.0 / 20.0;
            let t4 = Instant::now();
            for _ in 0..20 {
                let _ = search_clips(&store, &recall, true, "invoice from slack last week", 8, NOW, &UTC);
            }
            let filtered_ms = t4.elapsed().as_secs_f64() * 1000.0 / 20.0;
            eprintln!(
                "MEASURE n={n}: index {index_secs:.2}s in {steps} steps ({:.0} clips/s incl. reads+writes); \
                 fake embed {embed_per_sec:.0}/s; scan {scan_ms:.2} ms; hybrid {hybrid_ms:.1} ms; \
                 hybrid+filters {filtered_ms:.1} ms; vectors {} B each",
                n as f64 / index_secs,
                FakeEmbedder::DIM
            );
        }
    }

    #[test]
    fn a_vault_note_by_meaning_comes_back_once_at_its_best_passage() {
        let recall = recall_with(FakeEmbedder::new());
        let put = |id: &str, text: &str| {
            let v = recall.embedder.embed(&embed::prepare(None, text).unwrap()).unwrap();
            recall.index.upsert(ItemKind::Vault, id, &recall.embedder.model(), "1:1", &v).unwrap();
        };
        put("Projects/Roadmap.md#1", "clipboard manager roadmap");
        put("Projects/Roadmap.md#2", "clipboard manager roadmap and the release");
        put("Recipes/Soup.md#0", "tomato soup with basil");
        let found = vault_by_meaning(&recall, "dibs roadmap for the clipboard manager", 5);
        assert_eq!(found.len(), 1, "one row per note: {found:?}");
        assert!(found[0].starts_with("Projects/Roadmap.md#"), "{found:?}");
        assert!(vault_by_meaning(&recall, "", 5).is_empty());
    }
}
