//! The history search (`store::search::search`), end to end over a real in-memory store: the
//! trigram index, the fold (`store::normalize`), the scan, and the four modes.
//!
//! Property — the one `DIBS-M54` is named for, *the four modes must not disagree about membership*:
//! a clip whose text contains the query literally is found by `exact`, `fuzzy` and `mixed`, and by
//! `regex` given the query escaped. No mode may answer with a storage error for any query; only
//! `regex` may refuse one, and only as a pattern error.
//!
//! The query sits between spaces in the clip, so no character of it can compose with a neighbour
//! that is not part of it — a combining mark at the start of a query is a different string from
//! the same mark after the clip's last letter, and that is not what this asks.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::capture::classify::UTI_TEXT;
use dibs_lib::contracts::{ClipKind, ClipSource};
use dibs_lib::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
use dibs_lib::store::search::{search, SearchError, SearchMode, SortBy};
use dibs_lib::store::Store;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    before: String,
    query: String,
    after: String,
    others: Vec<String>,
}

fn clip(text: &str, n: usize) -> NewClip {
    NewClip {
        id: new_id(),
        kind: ClipKind::Text,
        hash: format!("{n:064x}"),
        preview_text: dibs_fuzz::cut(text, 4096).to_owned(),
        source: ClipSource { bundle_id: None, app_name: None },
        meta: serde_json::json!({}),
        flavors: vec![NewFlavor { uti: UTI_TEXT.into(), bytes: FlavorBytes::Inline(text.as_bytes().to_vec()) }],
        copied_at: "2026-10-26T10:00:00Z".into(),
    }
}

fuzz_target!(|input: Input| {
    let query = input.query.trim();
    if query.is_empty() || query.len() > 256 {
        return;
    }
    let store = Store::open_in_memory().unwrap();
    let body = format!("{} {query} {}", dibs_fuzz::cut(&input.before, 512), dibs_fuzz::cut(&input.after, 512));
    let planted = clip(&body, 0);
    insert(&store, &planted).unwrap();
    for (n, other) in input.others.iter().take(4).enumerate() {
        let _ = insert(&store, &clip(dibs_fuzz::cut(other, 512), n + 1));
    }

    for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed] {
        let found = search(&store, mode, query, SortBy::FirstCopiedAt, 50)
            .unwrap_or_else(|e| panic!("{mode:?} failed for {query:?}: {e}"));
        assert!(
            found.iter().any(|c| c.id == planted.id),
            "{mode:?} did not find {query:?} in {body:?}"
        );
    }
    match search(&store, SearchMode::Regex, &regex::escape(query), SortBy::FirstCopiedAt, 50) {
        Ok(found) => assert!(found.iter().any(|c| c.id == planted.id), "regex did not find {query:?} in {body:?}"),
        // An escaped literal can still be too large to compile; that refusal is the user's to read.
        Err(SearchError::Pattern(_)) => {}
        Err(e) => panic!("regex failed with a storage error for {query:?}: {e}"),
    }
    // Any query, as typed, in every mode: a refusal is a pattern error or nothing.
    for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed, SearchMode::Regex] {
        match search(&store, mode, &input.query, SortBy::LastCopiedAt, 10) {
            Ok(_) | Err(SearchError::Pattern(_)) if mode == SearchMode::Regex => {}
            Ok(_) => {}
            Err(e) => panic!("{mode:?} failed for {:?}: {e}", input.query),
        }
    }
});
