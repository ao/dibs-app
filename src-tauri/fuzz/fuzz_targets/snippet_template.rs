//! A snippet's body (`snippets::template::parse`), filled in (`snippets::expand::expand`), and the
//! date patterns in it (`snippets::tr35`) — what every snippet the user writes, and every one a
//! later build imports or another Mac syncs, goes through before a byte is pasted.
//!
//! Properties, at a fixed moment (Thursday 29 October 2026, 14:05:09 in Dubai), with three fake
//! clips behind `{clipboard}` and every question answered from the input:
//! - nothing panics, and reading and filling are functions of their input;
//! - every span the editor is handed lies inside the body, on character boundaries;
//! - a body with no placeholder in it pastes exactly as written — braces, backslashes and all;
//! - `escape` is undone by `parse`: escaped text reads back as itself;
//! - a body that has a blocking problem is never filled in, and nothing filled in passes the cap;
//! - any pattern is drawn or refused, never a panic, and the editor's check agrees with the drawing.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::snippets::expand::{expand, Answers, Env, Formats, MAX_EXPANSION_BYTES};
use dibs_lib::snippets::template::{escape, parse, text_of};
use dibs_lib::snippets::tr35;

fn clips(back: u8) -> Result<Option<String>, String> {
    Ok(["the newest", "the one before", "{date} as text"].get(usize::from(back)).map(|s| s.to_string()))
}

fuzz_target!(|input: &str| {
    let Ok(now) = "2026-10-29T14:05:09[Asia/Dubai]".parse::<jiff::Zoned>() else { return };
    let t = parse(input);
    assert_eq!(parse(input), t, "two readings of one body");
    for span in t.spans.iter().chain(t.problems.iter().map(|p| &p.span)) {
        assert!(span.start <= span.end && span.end <= input.len(), "{span:?} outside {} bytes", input.len());
        assert!(input.is_char_boundary(span.start) && input.is_char_boundary(span.end));
    }
    // No placeholder shape anywhere (so nothing to escape): it pastes exactly as written.
    let escaped = escape(input);
    if escaped == input {
        assert!(t.spans.is_empty());
        assert_eq!(text_of(&t).as_deref(), Some(input), "a body with no placeholder changed");
    }
    assert_eq!(text_of(&parse(&escaped)).as_deref(), Some(input), "escape was not undone");

    let answer: String = input.chars().take(40).collect();
    let answers = Answers(t.inputs().into_iter().map(|i| (i.key, answer.clone())).collect());
    for hour12 in [false, true] {
        let env = Env { now: now.clone(), hour12, formats: Formats::default(), clipboard: &clips };
        let filled = expand(&t, &env, &answers);
        if t.blocked() {
            assert!(filled.is_err(), "a blocked body was filled in");
        }
        if let Ok(text) = &filled {
            assert!(text.len() <= MAX_EXPANSION_BYTES);
            assert_eq!(expand(&t, &env, &answers).as_ref(), Ok(text), "two fillings of one body");
        }
    }

    // The same text as a pattern, and as the setting a `{date}` is drawn in.
    let pattern: String = input.chars().take(64).collect();
    assert_eq!(tr35::format(&pattern, &now).is_ok(), tr35::check(&pattern).is_ok());
    let env = Env { now, hour12: false, formats: Formats { date: pattern.clone(), time: pattern }, clipboard: &clips };
    let _ = expand(&parse("{date} {time} {datetime-3}"), &env, &Answers::default());
});
