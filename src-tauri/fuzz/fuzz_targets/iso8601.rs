//! The store's timestamps: `store::clips::iso8601` writes them and `actions::frecency::parse_iso8601`
//! reads `action_usage.used_at` back, and eviction compares them as strings — which is only
//! chronological because every one is written in exactly one fixed-width shape.
//!
//! Properties:
//! - every instant the store can write (years 1970–9999, whole seconds) reads back as itself;
//! - the reader accepts only what the writer can produce — its own doc says it is strict, because a
//!   string in any other shape did not come from Dibs. The one stated exception is a leap second
//!   (`:60`), which the writer never emits and the reader tolerates.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::frecency::parse_iso8601;
use dibs_lib::store::clips::iso8601;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    seconds: u64,
    text: String,
}

fuzz_target!(|input: Input| {
    // 9999-12-31T23:59:59Z.
    let at = UNIX_EPOCH + Duration::from_secs(input.seconds % 253_402_300_800);
    let written = iso8601(at);
    assert_eq!(written.len(), 20, "{written}");
    assert_eq!(parse_iso8601(&written), Some(at), "{written} did not read back");

    let text = &input.text;
    if let Some(read) = parse_iso8601(text) {
        if text.get(17..19) != Some("60") {
            assert_eq!(&iso8601(read), text, "read a timestamp the store could not have written");
        }
    }
    // The same, with the fuzzer's text spliced into a real timestamp, which is where a malformed
    // field has to be caught.
    if text.len() <= 4 {
        for at in [0, 5, 8, 11, 14, 17] {
            let mut spliced = written.clone();
            let end = (at + text.len()).min(19);
            if spliced.is_char_boundary(end) {
                spliced.replace_range(at..end, text);
                if let Some(read) = parse_iso8601(&spliced) {
                    if spliced.get(17..19) != Some("60") {
                        assert_eq!(iso8601(read), spliced, "read a timestamp the store could not have written");
                    }
                }
            }
        }
    }
});
