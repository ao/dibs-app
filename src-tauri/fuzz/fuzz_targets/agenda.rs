//! The calendar grammar (`agenda::grammar::parse`), which reads every query typed into the field —
//! and whose reminders ↵ writes into the user's Reminders.
//!
//! Properties, at a fixed moment (Tuesday 27 October 2026, 10:00 in Dubai, an `en-US` locale):
//! - it never panics, and it is a function of the text and the clock;
//! - anything past `MAX_QUERY_BYTES` is not a question, whatever it says;
//! - a reminder has a title with something in it, within the bound, and a due moment that is ahead
//!   of now and within the reach `in …` is allowed;
//! - the same text behind each of the grammar's starts is read without panicking too, so the fuzzer
//!   spends its time inside the time and duration parsers.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::agenda::grammar::{parse, Due, Intent, MAX_AHEAD_MINUTES, MAX_QUERY_BYTES, MAX_TITLE_CHARS};
use dibs_lib::answers::Env;

fuzz_target!(|query: &str| {
    let Ok(now) = "2026-10-27T10:00:00[Asia/Dubai]".parse::<jiff::Zoned>() else { return };
    let env = Env { now, place: Some("AE".to_owned()), locale: Some("US".to_owned()), hour12: None };
    let read = parse(query, &env);
    assert_eq!(parse(query, &env), read, "two readings of {query:?}");
    if query.trim().len() > MAX_QUERY_BYTES {
        assert_eq!(read, None);
    }
    if let Some(Intent::Remind { title, due }) = &read {
        assert!(title.chars().any(char::is_alphanumeric), "{query:?} read {title:?}");
        assert!(title.chars().count() <= MAX_TITLE_CHARS);
        if let Some(Due::At(at)) = due {
            assert!(*at > env.now, "{query:?} is due before now: {at}");
            let ahead = at.timestamp().as_second() - env.now.timestamp().as_second();
            assert!(ahead <= MAX_AHEAD_MINUTES * 60 + 2 * 86_400, "{query:?} is {ahead}s ahead");
        }
    }
    for start in ["remind me at ", "remind me in ", "remind me to ", "remind me tomorrow at ", "remind me to x at "] {
        let _ = parse(&format!("{start}{query}"), &env);
    }
});
