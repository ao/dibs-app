//! The one fold every clip search path uses (`store::normalize`).
//!
//! Properties:
//! - the index fold is idempotent: a body folded for the index and folded again is unchanged;
//! - folding a query after the index fold is folding it without — `search` compares the two
//!   (`fold(for_index(query))` against the index's `fold(for_index(body))` on one path, `fold` of
//!   the raw text on another), so a difference is two modes disagreeing about one row;
//! - the iterator and the allocated form of the query fold agree;
//! - the fold is bounded: no more than three characters out per character in (`to_lowercase`'s
//!   own ceiling).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::store::normalize::{accents, fold, fold_chars, for_index, Accents};

fuzz_target!(|text: &str| {
    let indexed = for_index(text);
    assert_eq!(for_index(&indexed), indexed, "the index fold is not idempotent for {text:?}");
    assert!(indexed.chars().count() <= text.chars().count());

    for half in [Accents::Fold, Accents::Keep] {
        let folded = fold(text, half);
        assert_eq!(fold(&indexed, half), folded, "{half:?}: the index fold changed what the query fold makes of {text:?}");
        assert_eq!(fold_chars(text, half).collect::<String>(), folded);
        assert!(folded.chars().count() <= 3 * text.chars().count());
    }
    let _ = accents(text);
});
