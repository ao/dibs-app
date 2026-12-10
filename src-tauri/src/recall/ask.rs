//! "Find by meaning", for Ask: [`hybrid::retrieve`] as the `semantic_search` tool's retriever.
//!
//! What it hands Ask is text and a citation, never a page address ([`hybrid::Retrieved`] has no
//! field for one). A hidden clip is not retrieved — [`hybrid::retrieve`] goes through the same
//! store check as the "By meaning" group — and every hit that cites a clip is checked against
//! the store again by `ai::tools::builtin::search_with` before the model sees it, so a vector
//! older than the user's last hide cannot hand one on.
//!
//! **Vault chunks are left out.** `hybrid::retrieve` returns them by id with no text, but decision
//! 12 keeps Obsidian notes out of model-initiated search; the user must attach one explicitly.
//! This retriever therefore neither reads nor returns a vault passage.

use super::hybrid::{self, Retrieved};
use super::query::{self, LocalCalendar};
use super::semantic::ItemKind;
use super::Recall;
use crate::ai::clock::Clock;
use crate::ai::tools::retrieval::{bounds, Hit, Query, Retriever};
use crate::ai::tools::MAX_RESULT_TEXT_CHARS;
use crate::settings::Settings;
use crate::store::Store;
use async_trait::async_trait;
use std::sync::Arc;

/// `semantic_search`: clips and Dibs notes by meaning, blended with the index's words, and
/// within the dates and the app the model asked for.
pub struct MeaningRetriever {
    store: Arc<Store>,
    recall: Arc<Recall>,
    settings: Arc<Settings>,
    clock: Arc<dyn Clock>,
}

impl MeaningRetriever {
    pub fn new(store: Arc<Store>, recall: Arc<Recall>, settings: Arc<Settings>, clock: Arc<dyn Clock>) -> Self {
        Self { store, recall, settings, clock }
    }
}

/// `retrieved` as a hit, or `None` for what Ask does not get from here (a vault chunk).
fn hit(retrieved: Retrieved) -> Option<Hit> {
    let cite = match retrieved.kind {
        ItemKind::Clip => crate::links::clip(&retrieved.id),
        ItemKind::Note => crate::links::note(&retrieved.id),
        ItemKind::Vault => return None,
    };
    let first_line = retrieved.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned();
    let (text, truncated) = crate::ai::tools::clip_text(&retrieved.text, MAX_RESULT_TEXT_CHARS);
    Some(Hit {
        cite,
        title: retrieved.title.filter(|t| !t.trim().is_empty()).unwrap_or(first_line),
        truncated: truncated || retrieved.text.chars().count() >= hybrid::RETRIEVED_MAX_CHARS,
        text,
        at: retrieved.at,
        app: retrieved.app,
        kind: Some(match retrieved.kind {
            ItemKind::Note => "note".to_owned(),
            _ => "clip".to_owned(),
        }),
    })
}

#[async_trait]
impl Retriever for MeaningRetriever {
    async fn retrieve(&self, query: &Query) -> Result<Vec<Hit>, String> {
        let (since, until) = bounds(self.clock.as_ref(), query.since.as_deref(), query.until.as_deref())?;
        let (store, recall) = (self.store.clone(), self.recall.clone());
        let meaning = super::worker::semantic_enabled(&self.settings);
        let (text, limit) = (query.text.clone(), query.limit);
        // Over-fetched, because the dates and the app the model named are applied after.
        let pool = if since.is_some() || until.is_some() || query.app.is_some() { limit * 4 } else { limit };
        let found = tokio::task::spawn_blocking(move || {
            hybrid::retrieve(&store, &recall, meaning, &text, pool, query::now(), &LocalCalendar)
        })
        .await
        .map_err(|e| format!("the search stopped: {e}"))?;
        let app = query.app.as_deref().map(str::to_lowercase);
        Ok(found
            .into_iter()
            .filter(|r| match (&since, &r.at) {
                (Some(since), Some(at)) => at >= since,
                (Some(_), None) => false,
                (None, _) => true,
            })
            .filter(|r| match (&until, &r.at) {
                (Some(until), Some(at)) => at < until,
                (Some(_), None) => false,
                (None, _) => true,
            })
            .filter(|r| app.as_deref().is_none_or(|app| r.app.as_deref().is_some_and(|a| a.to_lowercase().contains(app))))
            .filter_map(hit)
            .take(limit)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::clock::FixedClock;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::recall::embed::FakeEmbedder;
    use crate::recall::ocr::NoRecognizer;
    use crate::recall::semantic::SemanticIndex;
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};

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

    fn retriever(store: &Arc<Store>, recall: &Arc<Recall>, dir: &std::path::Path) -> MeaningRetriever {
        MeaningRetriever::new(
            store.clone(),
            recall.clone(),
            Arc::new(Settings::load(dir)),
            Arc::new(FixedClock { now: crate::ai::clock::days_from_civil(2026, 10, 27) * 86_400, offset_seconds: 0 }),
        )
    }

    #[tokio::test]
    async fn semantic_search_finds_by_meaning_cites_the_clip_and_never_a_hidden_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let recall = Arc::new(Recall::new(
            SemanticIndex::open_in_memory().unwrap(),
            Arc::new(FakeEmbedder::with_concepts(&[("car", "automobile")])),
            Arc::new(NoRecognizer),
        ));
        let auto = add(&store, "automobile insurance renewal", "Mail", "2026-10-20T10:00:00Z");
        let hidden = add(&store, "automobile loan PIN 4242", "Mail", "2026-10-21T10:00:00Z");
        while crate::recall::worker::embed_step(&store, &recall, 64).unwrap().embedded > 0 {}
        crate::store::clips::set_secret(&store, &hidden, true).unwrap();

        let hits = retriever(&store, &recall, dir.path())
            .retrieve(&Query { text: "car insurance".into(), limit: 5, ..Query::default() })
            .await
            .unwrap();
        assert_eq!(hits.first().map(|h| h.cite.clone()), Some(crate::links::clip(&auto)));
        assert!(!hits.iter().any(|h| h.cite.contains(&hidden) || h.text.contains("4242")), "{hits:?}");
    }

    #[tokio::test]
    async fn the_dates_and_the_app_the_model_named_narrow_what_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let recall = Arc::new(Recall::new(SemanticIndex::open_in_memory().unwrap(), Arc::new(FakeEmbedder::new()), Arc::new(NoRecognizer)));
        let _old = add(&store, "deploy link old", "Slack", "2026-10-01T10:00:00Z");
        let mail = add(&store, "deploy link from mail", "Mail", "2026-10-26T10:00:00Z");
        let slack = add(&store, "deploy link staging", "Slack", "2026-10-26T11:00:00Z");
        while crate::recall::worker::embed_step(&store, &recall, 64).unwrap().embedded > 0 {}
        let r = retriever(&store, &recall, dir.path());
        let recent = r
            .retrieve(&Query { text: "deploy link".into(), since: Some("2026-10-25".into()), limit: 10, ..Query::default() })
            .await
            .unwrap();
        let cites: Vec<String> = recent.iter().map(|h| h.cite.clone()).collect();
        assert!(cites.contains(&crate::links::clip(&mail)) && cites.contains(&crate::links::clip(&slack)), "{cites:?}");
        assert_eq!(cites.len(), 2, "{cites:?}");
        let from_slack = r
            .retrieve(&Query { text: "deploy link".into(), since: Some("2026-10-25".into()), app: Some("slack".into()), limit: 10, ..Query::default() })
            .await
            .unwrap();
        assert_eq!(from_slack.iter().map(|h| h.cite.clone()).collect::<Vec<_>>(), vec![crate::links::clip(&slack)]);
        assert!(r.retrieve(&Query { text: "x".into(), since: Some("not a date".into()), limit: 3, ..Query::default() }).await.is_err());
    }

    #[test]
    fn a_vault_chunk_never_becomes_model_search_context() {
        let chunk = Retrieved {
            kind: ItemKind::Vault,
            id: "Plan.md#0".into(),
            title: None,
            text: String::new(),
            at: None,
            app: None,
            score: 1.0,
        };
        assert_eq!(hit(chunk), None);
    }
}
