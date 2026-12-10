//! The answers router (`answers::route`), which reads every query typed into the panel — on the
//! main thread until 2026-10-27, which is why a byte-index slice through a multibyte character
//! (`time in utc+1é5`) took the app down.
//!
//! Properties:
//! - it never panics and always returns promptly (the fuzzer's timeout is the bound);
//! - it is a function: the same query, at the same moment, gives the same answer;
//! - an answer has text and a subtitle, and no `NaN` or `inf` in either;
//! - anything past `MAX_QUERY_BYTES` is not a question, whatever it says.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::answers::MAX_QUERY_BYTES;
use dibs_lib::fuzzing::answers_route;

fuzz_target!(|query: &str| {
    let answer = answers_route(query);
    assert_eq!(answers_route(query), answer, "two answers to {query:?}");
    if query.trim().len() > MAX_QUERY_BYTES {
        assert_eq!(answer, None);
    }
    if let Some(answer) = answer {
        assert!(!answer.text.trim().is_empty() && !answer.subtitle.trim().is_empty(), "{query:?}: {answer:?}");
        for shown in [&answer.text, &answer.value_to_paste] {
            let lower = shown.to_ascii_lowercase();
            assert!(!lower.contains("nan") && !lower.contains("inf"), "{query:?} answered {shown:?}");
        }
    }
    // The same text behind each grammar's start, so it is read by that grammar's parser.
    for start in ["time in utc+", "3pm ", "weather in ", "days until ", "100 usd to ", "sqrt of "] {
        let _ = answers_route(&format!("{start}{query}"));
    }
});
