//! The ⌘K text transforms (`actions::text`): lines, case, identifiers.
//!
//! Properties:
//! - a clip with plain LF endings splits into lines and joins back to itself — the module promises
//!   line endings and the final newline are preserved;
//! - sorting and deduplicating are idempotent, sorting keeps every line (as a multiset), and
//!   deduplicating keeps exactly the first occurrence of each;
//! - reversing gives the lines in reverse, as far as a joined clip can say them;
//! - title case changes letters only: every whitespace character stays, in order;
//! - an identifier transform (`snake_case`, `kebab_case`, `camel_case`) never drops a combining
//!   mark that belongs to a letter — `e` + U+0301 is `é`, and a word that loses it is another word —
//!   as the Unicode the app implements knows marks (`a_mark_to_the_app`).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::text::{
    camel_case, dedupe_lines, kebab_case, lower_case, reverse_lines, sha256_hex, snake_case, sort_lines, split_lines,
    join_lines, stats, title_case, trim, upper_case,
};
use unicode_normalization::char::is_combining_mark;
use unicode_segmentation::UnicodeSegmentation;

fn lines(text: &str) -> Vec<String> {
    split_lines(text).0.into_iter().map(str::to_owned).collect()
}

/// `lines` as a joined clip can say them: one with no final newline cannot end in an empty line,
/// because joined that line is the newline (`actions::text`'s property tests say more).
fn as_joined(mut lines: Vec<String>, trailing: bool) -> Vec<String> {
    if !trailing && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// Whether `c` is a combining mark in the Unicode the app implements: one that extends a letter's
/// grapheme cluster in unicode-segmentation's tables, the ones `actions::text::words` splits by.
///
/// `is_combining_mark` alone asks unicode-normalization, whose tables can be newer than the app's:
/// at 0.1.26 they are Unicode 18.0, while unicode-segmentation 1.13.3 and Rust's `char` are 17.0.
/// U+0B53 is a mark in 18.0 and unassigned in 17.0 — to the app a code point it knows nothing
/// about, which belongs to no letter — and the oracle counted it as a letter's, a crash that was
/// the version gap, not the code (`actions::text`'s
/// `a_mark_stays_with_its_letter_exactly_when_this_builds_unicode_knows_it`).
fn a_mark_to_the_app(c: char) -> bool {
    is_combining_mark(c) && format!("a{c}").graphemes(true).count() == 1
}

/// The marks in `text` that follow a letter or a digit, possibly through other marks.
fn attached_marks(text: &str) -> usize {
    let (mut n, mut after_word) = (0, false);
    for c in text.chars() {
        if a_mark_to_the_app(c) {
            if after_word {
                n += 1;
            }
        } else {
            after_word = c.is_alphanumeric();
        }
    }
    n
}

fn marks(text: &str) -> usize {
    text.chars().filter(|c| is_combining_mark(*c)).count()
}

fuzz_target!(|text: &str| {
    if !text.contains('\r') {
        let (split, shape) = split_lines(text);
        assert_eq!(join_lines(&split, shape), text, "splitting and joining changed the clip");
    }

    // A last line ending in `\r` becomes CRLF when the join puts a `\n` after it: no line model
    // can keep it, so the order properties are asked of every other clip.
    if !text.ends_with('\r') {
        let trailing = text.ends_with('\n');
        let sorted = sort_lines(text);
        assert_eq!(sort_lines(&sorted), sorted, "sorting twice changed the result");
        let (mut before, mut after) = (lines(text), lines(&sorted));
        before.sort();
        after.sort();
        assert_eq!(before, after, "sorting lost or invented a line");

        let deduped = dedupe_lines(text);
        assert_eq!(dedupe_lines(&deduped), deduped, "deduplicating twice changed the result");
        let mut seen = std::collections::HashSet::new();
        let firsts: Vec<String> = lines(text).into_iter().filter(|l| seen.insert(l.clone())).collect();
        assert_eq!(lines(&deduped), as_joined(firsts, trailing), "deduplicating kept the wrong lines");

        let mut backwards = lines(text);
        backwards.reverse();
        assert_eq!(lines(&reverse_lines(text)), as_joined(backwards, trailing), "reversing did not reverse");
    }

    let titled = title_case(text);
    let spaces = |s: &str| s.chars().filter(|c| c.is_whitespace()).collect::<String>();
    assert_eq!(spaces(&titled), spaces(text), "title case moved whitespace");

    let attached = attached_marks(text);
    for (name, out) in [("snake_case", snake_case(text)), ("kebab_case", kebab_case(text)), ("camel_case", camel_case(text))] {
        assert!(
            marks(&out) >= attached,
            "{name} dropped a combining mark: {text:?} → {out:?}"
        );
    }

    let _ = (trim(text), upper_case(text), lower_case(text), stats(text));
    assert_eq!(sha256_hex(text).len(), 64);
});
