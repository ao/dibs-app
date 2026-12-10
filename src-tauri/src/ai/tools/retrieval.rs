//! Finding the user's own things for a question: the [`Retriever`] trait, and the two Dibs
//! ships — clips and notes, both over `dibs.db`.
//!
//! A trait because the next release has four sources and this stream builds two of them: the
//! vault stream supplies an Obsidian retriever and the recall stream a by-meaning one, and each
//! becomes a tool through [`super::builtin::search_with`] with no change here.
//!
//! **A secret clip is never a hit.** [`ClipRetriever`] drops every clip
//! `store::clips::is_secret` says is hidden before a [`Hit`] is built — its name included,
//! though the search index keeps the name, because a model that is told "there is a clip
//! called *Bank PIN*" has been told something the user hid.

use crate::ai::clock::{self, Clock};
use crate::store::{clips, notes, search, Store};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;

use super::{clip_text, one_line, MAX_RESULTS, MAX_RESULT_TEXT_CHARS};

/// What to look for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Words to match. Empty means "anything", for the most recent.
    pub text: String,
    /// The first local day to include, `YYYY-MM-DD`.
    pub since: Option<String>,
    /// The last local day to include, `YYYY-MM-DD`.
    pub until: Option<String>,
    /// Only things copied from this application (a name or a bundle id, any case).
    pub app: Option<String>,
    /// At most this many hits; clamped to [`MAX_RESULTS`].
    pub limit: usize,
}

/// One thing found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// What the answer cites and a click opens: `dibs://clip/<id>`, `dibs://note/<id>`
    /// (`crate::links`), a vault `[[Note#Heading]]`.
    pub cite: String,
    /// One line: a clip's name or first line, a note's title.
    pub title: String,
    /// The text, cut to [`MAX_RESULT_TEXT_CHARS`].
    pub text: String,
    /// Whether `text` is less than the whole.
    pub truncated: bool,
    /// When, as the store writes it (ISO 8601 UTC).
    pub at: Option<String>,
    /// Which application it came from.
    pub app: Option<String>,
    /// `text`, `url`, `code`…, for a clip.
    pub kind: Option<String>,
}

/// A source of hits.
#[async_trait]
pub trait Retriever: Send + Sync {
    async fn retrieve(&self, query: &Query) -> Result<Vec<Hit>, String>;
}

/// Words too common to search for on their own.
const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "what", "was", "were", "are", "you", "your",
    "have", "had", "did", "copied", "copy", "clip", "clips", "about", "into", "when", "which",
];

/// The words of `text` worth a search of their own: two characters or more, no stop words, at
/// most six, longest first — the rarest words are usually the longest.
fn search_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '“' | '”' | '?' | '!'))
        .map(|w| w.trim_matches(|c: char| c.is_ascii_punctuation()).to_owned())
        .filter(|w| w.chars().count() >= 2 && !STOP_WORDS.contains(&w.to_lowercase().as_str()))
        .collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    words.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    words.truncate(6);
    words
}

/// The UTC bounds a pair of local dates covers: `[since's midnight, the midnight after until)`.
/// A date that is not one is an error the model can correct.
pub fn bounds(clock: &dyn Clock, since: Option<&str>, until: Option<&str>) -> Result<(Option<String>, Option<String>), String> {
    let midnight = |date: &str, after: bool| -> Result<String, String> {
        let (y, m, d) = clock::parse_date(date)
            .ok_or_else(|| format!("'{date}' is not a date; use YYYY-MM-DD"))?;
        let start = clock
            .local_midnight(y, m, d)
            .ok_or_else(|| format!("'{date}' is not a date; use YYYY-MM-DD"))?;
        // The next local midnight: a day later by the calendar, which is not always 86,400
        // seconds when the clocks change, so it is asked for rather than added.
        let next = clock::civil_from_days(clock::days_from_civil(y, m, d) + 1);
        let end = clock.local_midnight(next.0, next.1, next.2).unwrap_or(start + 86_400);
        Ok(clock::utc_stamp(if after { end } else { start }))
    };
    Ok((
        since.map(|d| midnight(d, false)).transpose()?,
        until.map(|d| midnight(d, true)).transpose()?,
    ))
}

/// The clipboard history, without its secrets.
pub struct ClipRetriever {
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
}

impl ClipRetriever {
    pub fn new(store: Arc<Store>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }
}

/// How many rows a search reads to have enough left after the date, app and secret filters.
const CANDIDATES: u32 = 400;

impl ClipRetriever {
    /// The search itself, on a blocking thread's time: `store::search` is synchronous.
    fn find(store: &Store, query: &Query, window: (Option<String>, Option<String>)) -> Result<Vec<clips_hit::Scored>, String> {
        let limit = query.limit.clamp(1, MAX_RESULTS);
        let text = query.text.trim();
        let mut scored: HashMap<String, clips_hit::Scored> = HashMap::new();
        let mut consider = |clip: crate::contracts::Clip, score: u32| {
            // A clip whose secrecy is uncertain — a password manager's, or marked concealed by its
            // app — is never a hit, as a hidden one is not (0.5.0, review I4): a hit goes to the model.
            if crate::capture::secrecy::clip_is_uncertain(&clip) {
                return;
            }
            if clips::is_secret(&clip) || !in_window(&clip, &window) || !from_app(&clip, query.app.as_deref()) {
                return;
            }
            scored
                .entry(clip.id.clone())
                .and_modify(|s| s.score += score)
                .or_insert(clips_hit::Scored { clip, score });
        };

        let read = |needle: &str| {
            search::search(store, search::SearchMode::Exact, needle, search::SortBy::LastCopiedAt, CANDIDATES)
                .map_err(|e| format!("the clipboard history could not be searched: {e}"))
        };
        if text.is_empty() {
            for clip in read("")? {
                consider(clip, 0);
            }
        } else {
            // The phrase first, worth most; then each word, so "UPS tracking" finds a clip that
            // says "Tracking: 1Z…" from UPS.
            for clip in read(text)? {
                consider(clip, 100);
            }
            let words = search_words(text);
            if words.len() > 1 || words.first().is_some_and(|w| !w.eq_ignore_ascii_case(text)) {
                for word in &words {
                    for clip in read(word)? {
                        consider(clip, 10);
                    }
                }
            }
        }

        let mut hits: Vec<clips_hit::Scored> = scored.into_values().collect();
        // Best match first, then the most recently copied: "recent" means recent, so a pin does
        // not jump the queue here as it does in the list.
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.clip.last_copied_at.cmp(&a.clip.last_copied_at))
                .then_with(|| b.clip.id.cmp(&a.clip.id))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}

/// A scored clip, before it becomes a [`Hit`].
mod clips_hit {
    pub struct Scored {
        pub clip: crate::contracts::Clip,
        pub score: u32,
    }
}

/// Whether the clip was copied — first or last — inside the window.
fn in_window(clip: &crate::contracts::Clip, (since, until): &(Option<String>, Option<String>)) -> bool {
    let inside = |at: &str| since.as_deref().is_none_or(|s| at >= s) && until.as_deref().is_none_or(|u| at < u);
    inside(&clip.last_copied_at) || inside(&clip.first_copied_at)
}

fn from_app(clip: &crate::contracts::Clip, app: Option<&str>) -> bool {
    let Some(app) = app.map(str::trim).filter(|a| !a.is_empty()) else {
        return true;
    };
    let app = app.to_lowercase();
    [clip.source.app_name.as_deref(), clip.source.bundle_id.as_deref()]
        .into_iter()
        .flatten()
        .any(|name| name.to_lowercase().contains(&app))
}

/// A clip's name, as the list headlines it: `meta.label`, else a pin alias of two characters
/// or more (one character is the ⌥ accelerator, not a name).
pub fn clip_label(clip: &crate::contracts::Clip) -> Option<String> {
    clip.meta
        .get("label")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .or_else(|| clip.pin_alias.as_deref().map(str::trim).filter(|a| a.chars().count() > 1).map(str::to_owned))
}

fn kind_name(kind: crate::contracts::ClipKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "text".to_owned())
}

/// A clip as a hit. Public for `@clip`, which attaches one the same way.
pub fn clip_hit(clip: &crate::contracts::Clip) -> Hit {
    let (text, truncated) = clip_text(&clip.preview_text, MAX_RESULT_TEXT_CHARS);
    Hit {
        cite: crate::links::clip(&clip.id),
        title: clip_label(clip).unwrap_or_else(|| one_line(&clip.preview_text, 80)),
        text,
        // The preview is itself capped at 4 KiB, so a clip longer than that is cut too.
        truncated: truncated || clip.preview_text.len() >= crate::contracts::PREVIEW_TEXT_MAX_BYTES,
        at: Some(clip.last_copied_at.clone()),
        app: clip.source.app_name.clone(),
        kind: Some(kind_name(clip.kind)),
    }
}

#[async_trait]
impl Retriever for ClipRetriever {
    async fn retrieve(&self, query: &Query) -> Result<Vec<Hit>, String> {
        let window = bounds(self.clock.as_ref(), query.since.as_deref(), query.until.as_deref())?;
        let store = self.store.clone();
        let query = query.clone();
        let found = tokio::task::spawn_blocking(move || Self::find(&store, &query, window))
            .await
            .map_err(|e| format!("the clipboard search stopped: {e}"))??;
        Ok(found.iter().map(|s| clip_hit(&s.clip)).collect())
    }
}

/// The user's Dibs notes. None of them is secret: a note is text the user wrote in Dibs.
pub struct NoteRetriever {
    store: Arc<Store>,
}

impl NoteRetriever {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    fn find(store: &Store, query: &Query) -> Result<Vec<Hit>, String> {
        let limit = query.limit.clamp(1, MAX_RESULTS);
        let text = query.text.trim();
        let failed = |e: crate::store::StoreError| format!("the notes could not be searched: {e}");
        let mut order: Vec<String> = Vec::new();
        let mut scores: HashMap<String, u32> = HashMap::new();
        let mut add = |id: String, score: u32| {
            if !scores.contains_key(&id) {
                order.push(id.clone());
            }
            *scores.entry(id).or_insert(0) += score;
        };
        for summary in notes::list(store, text, 200).map_err(failed)? {
            add(summary.id, 100);
        }
        if !text.is_empty() {
            for word in search_words(text) {
                for summary in notes::list(store, &word, 200).map_err(failed)? {
                    add(summary.id, 10);
                }
            }
        }
        // Stable: equal scores keep the list's own order, most recently edited first.
        let mut ranked: Vec<(usize, String)> = order.into_iter().enumerate().collect();
        ranked.sort_by_key(|(i, id)| (std::cmp::Reverse(scores[id]), *i));
        let mut hits = Vec::new();
        for (_, id) in ranked.into_iter().take(limit) {
            if let Some(note) = notes::get(store, &id).map_err(failed)? {
                let (body, truncated) = clip_text(&note.body, MAX_RESULT_TEXT_CHARS);
                hits.push(Hit {
                    cite: crate::links::note(&note.id),
                    title: if note.title.trim().is_empty() { one_line(&note.body, 80) } else { note.title.clone() },
                    text: body,
                    truncated,
                    at: Some(note.updated_at.clone()),
                    app: None,
                    kind: None,
                        });
            }
        }
        Ok(hits)
    }
}

#[async_trait]
impl Retriever for NoteRetriever {
    async fn retrieve(&self, query: &Query) -> Result<Vec<Hit>, String> {
        let store = self.store.clone();
        let query = query.clone();
        tokio::task::spawn_blocking(move || Self::find(&store, &query))
            .await
            .map_err(|e| format!("the note search stopped: {e}"))?
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ai::clock::FixedClock;
    use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};

    /// Tuesday 27 October 2026, 12:00 UTC, in a zone four hours east (Dubai).
    fn clock() -> Arc<dyn Clock> {
        Arc::new(FixedClock { now: clock::days_from_civil(2026, 10, 27) * 86_400 + 12 * 3600, offset_seconds: 4 * 3600 })
    }

    fn store() -> Arc<Store> {
        Arc::new(Store::open_in_memory().unwrap())
    }

    pub(crate) fn add_clip(store: &Store, text: &str, app: &str, at: &str) -> crate::contracts::Clip {
        clips::insert(
            store,
            &NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: format!("hash-{text}"),
                preview_text: text.to_owned(),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                source: crate::contracts::ClipSource { bundle_id: None, app_name: Some(app.to_owned()) },
                copied_at: at.to_owned(),
                meta: serde_json::json!({}),
            },
        )
        .unwrap()
    }

    fn query(text: &str) -> Query {
        Query { text: text.into(), limit: 10, ..Query::default() }
    }

    #[tokio::test]
    async fn a_secret_clip_is_never_a_hit_by_its_text_or_its_name() {
        let store = store();
        let open = add_clip(&store, "Tracking 1Z999AA10123456784", "Safari", "2026-10-20T10:00:00.000Z");
        let hidden = add_clip(&store, "tracking PIN 4242", "Notes", "2026-10-20T11:00:00.000Z");
        clips::set_label(&store, &hidden.id, Some("Tracking secret")).unwrap();
        clips::set_secret(&store, &hidden.id, true).unwrap();

        let hits = ClipRetriever::new(store.clone(), clock()).retrieve(&query("tracking")).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.cite.clone()).collect::<Vec<_>>(), vec![crate::links::clip(&open.id)]);
        let recent = ClipRetriever::new(store, clock()).retrieve(&query("")).await.unwrap();
        assert!(recent.iter().all(|h| !h.cite.contains(&hidden.id) && !h.title.contains("secret")), "{recent:?}");
    }

    /// 0.5.0, review I4: a clip copied from a password manager (recorded with the switch off) or
    /// marked concealed by its app is never a hit, so its text never goes to a provider.
    #[tokio::test]
    async fn a_clip_whose_secrecy_is_uncertain_is_never_a_hit() {
        let store = store();
        let open = add_clip(&store, "tracking 1Z999", "Safari", "2026-10-20T10:00:00.000Z");
        let manager = add_clip(&store, "tracking vault entry", "Passwords", "2026-10-20T11:00:00.000Z");
        store.conn().execute("UPDATE clips SET source_bundle_id = 'com.apple.Passwords' WHERE id = ?1", [&manager.id]).unwrap();
        let marked = add_clip(&store, "tracking private window", "Firefox", "2026-10-20T12:00:00.000Z");
        clips::mark_concealed(&store, &marked.id).unwrap();

        for text in ["tracking", ""] {
            let hits = ClipRetriever::new(store.clone(), clock()).retrieve(&query(text)).await.unwrap();
            let cites: Vec<String> = hits.iter().map(|h| h.cite.clone()).collect();
            assert_eq!(cites, vec![crate::links::clip(&open.id)], "{text:?}");
        }
    }

    #[tokio::test]
    async fn a_local_date_range_finds_what_was_copied_on_the_users_tuesday() {
        // 21:00 UTC on Monday the 19th is 01:00 on Tuesday the 20th in Dubai.
        let store = store();
        let tuesday = add_clip(&store, "late night order 1001", "Mail", "2026-10-19T21:00:00.000Z");
        let monday = add_clip(&store, "afternoon order 1002", "Mail", "2026-10-19T12:00:00.000Z");
        let hits = ClipRetriever::new(store, clock())
            .retrieve(&Query { text: "order".into(), since: Some("2026-10-20".into()), until: Some("2026-10-20".into()), limit: 10, ..Query::default() })
            .await
            .unwrap();
        let cites: Vec<String> = hits.iter().map(|h| h.cite.clone()).collect();
        assert_eq!(cites, vec![crate::links::clip(&tuesday.id)]);
        assert!(!cites.iter().any(|c| c.contains(&monday.id)));
    }

    #[tokio::test]
    async fn words_find_a_clip_the_phrase_misses_and_the_app_narrows_it() {
        let store = store();
        let ups = add_clip(&store, "Your UPS parcel: tracking 1Z12345", "Mail", "2026-10-20T10:00:00.000Z");
        add_clip(&store, "tracking pixel removed", "Safari", "2026-10-20T10:00:00.000Z");
        let hits = ClipRetriever::new(store.clone(), clock()).retrieve(&query("UPS tracking")).await.unwrap();
        assert_eq!(hits[0].cite, crate::links::clip(&ups.id), "both words beat one");
        let mail = ClipRetriever::new(store, clock())
            .retrieve(&Query { app: Some("mail".into()), ..query("tracking") })
            .await
            .unwrap();
        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].app.as_deref(), Some("Mail"));
    }

    #[tokio::test]
    async fn a_date_that_is_not_one_is_an_error_the_model_can_correct() {
        let err = ClipRetriever::new(store(), clock())
            .retrieve(&Query { since: Some("last Tuesday".into()), ..query("") })
            .await
            .unwrap_err();
        assert!(err.contains("YYYY-MM-DD"), "{err}");
    }

    #[tokio::test]
    async fn notes_are_found_by_title_and_body_and_cited_by_id() {
        let store = store();
        let note = notes::create(&store).unwrap();
        notes::update(&store, &note.id, "Lease", "The break clause is at month 6.").unwrap();
        let hits = NoteRetriever::new(store).retrieve(&query("break clause")).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].cite, crate::links::note(&note.id));
        assert_eq!(hits[0].title, "Lease");
        assert!(hits[0].text.contains("month 6"));
    }

    #[test]
    fn search_words_drop_stop_words_and_keep_the_rarest_first() {
        assert_eq!(search_words("what was the UPS tracking number?"), vec!["tracking", "number", "UPS"]);
    }
}
