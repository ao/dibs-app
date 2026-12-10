//! The launcher's calculator (`actions::calc::evaluate`), which reads every query typed into the
//! panel — including whatever a user pastes there.
//!
//! Properties:
//! - it never panics and always returns promptly (the fuzzer's timeout is the bound);
//! - an answer is a real number, never `NaN`, `inf` or empty, in both the row and what ↵ copies;
//! - it is a function: the same query gives the same answer;
//! - anything past `MAX_QUERY_BYTES` is not a calculation, whatever it says.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::calc::{evaluate, MAX_QUERY_BYTES};

fuzz_target!(|query: &str| {
    let answer = evaluate(query);
    assert_eq!(evaluate(query), answer, "two answers to {query:?}");
    if query.trim().len() > MAX_QUERY_BYTES {
        assert_eq!(answer, None);
    }
    if let Some(answer) = answer {
        for shown in [&answer.display, &answer.copy] {
            assert!(!shown.trim().is_empty(), "an empty answer to {query:?}");
            let lower = shown.to_ascii_lowercase();
            assert!(!lower.contains("nan") && !lower.contains("inf"), "{query:?} answered {shown:?}");
        }
    }
    // The same text as an operand of a sum, which is where the shape gates stop protecting it.
    let _ = evaluate(&format!("1 + {query}"));
    let _ = evaluate(&format!("({query}) in hex"));
});
