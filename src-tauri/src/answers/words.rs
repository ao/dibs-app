//! Arithmetic in words: `100 divided by 12`, `5 times 3`, `sqrt of 16`, `2 to the power of 10`.
//!
//! Not a second calculator. The words are rewritten into calc's own symbols and the result is
//! handed to `actions::calc::evaluate`, gates and all — so `3 times a day` is refused by the same
//! gate that refuses `3 * a day`, and every answer here is rendered by the renderer whose digit
//! budget calc's tests already argue for. What this grammar adds is the vocabulary, and one
//! requirement of its own: **at least one operator word**. Without it this would be calc again,
//! and `1 + 1 = ?` — refused by calc on purpose — would reach calc a second time with its `?`
//! trimmed off.
//!
//! The roots (`sqrt of`, `square root of`, `cube root of`, `√`) are prefixes over the whole rest
//! of the query, because calc has no functions and growing it some would make `sqrt` a word its
//! gate 4 has to know.

use super::{normalise, Answer, AnswerKind};
use crate::actions::calc;

/// An operator phrase: the words, what calc reads, and what the row shows.
struct Phrase {
    words: &'static [&'static str],
    calc: &'static str,
    shown: &'static str,
}

/// Longest first, so `divided by` is never `divided` and an unknown `by`.
static PHRASES: &[Phrase] = &[
    Phrase { words: &["to", "the", "power", "of"], calc: "^", shown: "^" },
    Phrase { words: &["divided", "by"], calc: "/", shown: "÷" },
    Phrase { words: &["multiplied", "by"], calc: "*", shown: "×" },
    Phrase { words: &["plus"], calc: "+", shown: "+" },
    Phrase { words: &["minus"], calc: "-", shown: "−" },
    Phrase { words: &["times"], calc: "*", shown: "×" },
    Phrase { words: &["over"], calc: "/", shown: "÷" },
    Phrase { words: &["mod"], calc: "%", shown: "mod" },
    Phrase { words: &["modulo"], calc: "%", shown: "mod" },
    Phrase { words: &["squared"], calc: "^2", shown: "²" },
    Phrase { words: &["cubed"], calc: "^3", shown: "³" },
];

/// The root prefixes, longest first: what is typed, which root, and its subtitle.
static ROOTS: &[(&str, u8, &str)] = &[
    ("the square root of ", 2, "Square root"),
    ("square root of ", 2, "Square root"),
    ("the cube root of ", 3, "Cube root"),
    ("cube root of ", 3, "Cube root"),
    ("sqrt of ", 2, "Square root"),
    ("sqrt ", 2, "Square root"),
    ("sqrt(", 2, "Square root"),
    ("√", 2, "Square root"),
    ("cbrt ", 3, "Cube root"),
];

/// The answer to `query` in words, or `None`.
pub fn answer(query: &str) -> Option<Answer> {
    let lower = normalise(query);
    if let Some(root) = root(&lower) {
        return Some(root);
    }
    let (for_calc, shown, replaced) = rewrite(&lower);
    if replaced == 0 {
        return None;
    }
    let result = calc::evaluate(&for_calc)?;
    Some(Answer::ready(
        AnswerKind::Calculation,
        shown,
        result.display,
        result.copy,
        result.explanation,
    ))
}

/// `sqrt of 16`: the root of whatever the rest evaluates to, words included.
fn root(lower: &str) -> Option<Answer> {
    let (prefix, degree, subtitle) = ROOTS.iter().find(|(prefix, _, _)| lower.starts_with(prefix))?;
    // `sqrt(` keeps its parenthesis: the rest is `16)`, and `(16)` is what calc reads.
    let rest = &lower[prefix.len()..];
    let rest = if prefix.ends_with('(') { format!("({rest}") } else { rest.to_owned() };
    let (for_calc, shown, _) = rewrite(rest.trim());
    let value = calc::value_of(&for_calc)?;
    let root = match degree {
        2 if value >= 0.0 => value.sqrt(),
        2 => return None,
        _ => value.cbrt(),
    };
    if !root.is_finite() {
        return None;
    }
    let (display, copy) = calc::render_number(root);
    let sign = if *degree == 2 { "√" } else { "∛" };
    let shown = if shown.contains(' ') && !shown.starts_with('(') {
        format!("{sign}({shown})")
    } else {
        format!("{sign}{shown}")
    };
    Some(Answer::ready(AnswerKind::Calculation, shown, display, copy, *subtitle))
}

/// The query with every operator phrase replaced: what calc reads, what the row shows, and how
/// many phrases there were.
fn rewrite(lower: &str) -> (String, String, usize) {
    let words: Vec<&str> = lower.split(' ').filter(|w| !w.is_empty()).collect();
    let (mut for_calc, mut shown): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let mut replaced = 0;
    let mut i = 0;
    while i < words.len() {
        let phrase = PHRASES
            .iter()
            .find(|p| words.get(i..i + p.words.len()) == Some(p.words));
        match phrase {
            Some(phrase) => {
                for_calc.push(phrase.calc.to_owned());
                // `12²`, not `12 ²`: the superscripts belong to the number before them.
                match (phrase.shown, shown.last_mut()) {
                    ("²" | "³", Some(last)) => last.push_str(phrase.shown),
                    _ => shown.push(phrase.shown.to_owned()),
                }
                replaced += 1;
                i += phrase.words.len();
            }
            None => {
                for_calc.push(words[i].to_owned());
                shown.push(words[i].to_owned());
                i += 1;
            }
        }
    }
    (for_calc.join(" "), shown.join(" "), replaced)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `(query, the row's answer)`, asserted exactly.
    pub(crate) static ALWAYS: &[(&str, &str)] = &[
        ("100 divided by 12", "8.333333333"),
        ("100 Divided By 12", "8.333333333"),
        ("100 divided by 4", "25"),
        ("1,000 divided by 8", "125"),
        ("10 divided by 4?", "2.5"),
        ("5 times 3", "15"),
        ("2.5 times 4", "10"),
        ("6 multiplied by 7", "42"),
        ("2 plus 2", "4"),
        ("10 minus 3", "7"),
        ("minus 5 plus 3", "-2"),
        ("1 over 3", "0.3333333333"),
        ("22 over 7", "3.142857143"),
        ("2 to the power of 10", "1,024"),
        ("12 squared", "144"),
        ("3 cubed", "27"),
        ("17 mod 5", "2"),
        ("(2 plus 3) times 4", "20"),
        ("100 plus 15%", "115"),
        ("sqrt of 16", "4"),
        ("square root of 2", "1.414213562"),
        ("the square root of 144", "12"),
        ("sqrt 81", "9"),
        ("sqrt(2)", "1.414213562"),
        ("√49", "7"),
        ("sqrt of 2 times 8", "4"),
        ("cube root of 27", "3"),
        ("the cube root of -8", "-2"),
    ];

    /// Strings with an operator word that must not answer.
    static NEVER: &[&str] = &[
        "5 times",
        "times square",
        "times new roman 12",
        "plus size",
        "plus one",
        "minus",
        "minus 5",
        "over 9000",
        "over 18s",
        "game over",
        "2 over",
        "1 plus 1 equals 2",
        "c plus plus",
        "five plus three",
        "one over two",
        "3 times a day",
        "2 times a week",
        "100 plus tax",
        "divided by",
        "100 divided by 0",
        "10 over 0",
        "10 mod 0",
        "sqrt",
        "sqrt of",
        "sqrt of -4",
        "sqrt of pi",
        "square root",
        "square root of x",
        "cube root",
        "the square root of all evil",
        "1 + 1 = ?",
        "what is 2 plus",
        "2026-09-17 minus 1",
        "version 2 plus",
        "1password plus 1",
    ];

    #[test]
    fn every_string_in_the_positive_corpus_answers_exactly() {
        for (query, expected) in ALWAYS {
            let answer = answer(query).unwrap_or_else(|| panic!("{query:?} produced no row"));
            assert_eq!(&answer.text, expected, "{query:?}");
        }
    }

    #[test]
    fn no_string_in_the_negative_corpus_answers() {
        for query in NEVER {
            assert_eq!(answer(query), None, "{query:?} was answered");
        }
    }

    #[test]
    fn the_row_shows_the_symbols_the_words_meant() {
        // What the grammar understood is what a user checks, so `over` comes back as `÷`.
        for (query, shown) in [
            ("100 divided by 12", "100 ÷ 12"),
            ("6 multiplied by 7", "6 × 7"),
            ("10 minus 3", "10 − 3"),
            ("12 squared", "12²"),
            ("sqrt of 16", "√16"),
            ("sqrt of 2 times 8", "√(2 × 8)"),
            ("cube root of 27", "∛27"),
        ] {
            assert_eq!(answer(query).map(|a| a.expression).as_deref(), Some(shown), "{query:?}");
        }
    }

    #[test]
    fn the_paste_keeps_more_digits_than_the_row_like_calc_s_does() {
        let third = answer("1 over 3").expect("an answer");
        assert_eq!(third.text, "0.3333333333");
        assert_eq!(third.value_to_paste, "0.333333333333");
        assert_eq!(answer("1,000 divided by 8").map(|a| a.value_to_paste).as_deref(), Some("125"));
    }

    #[test]
    fn percent_forms_are_calc_s_and_reach_the_router_through_it() {
        // `x% of y` and `20% off 80` are the design's examples, and calc has answered them since
        // the beginning — so the router hands them to calc, and this grammar stays out of it.
        let env = crate::answers::tests::env();
        for (query, expected) in [("20% off 80", "64"), ("15% of 340", "51"), ("20 percent of 80", "16")] {
            assert!(answer(query).is_none(), "{query:?} reached words");
            match crate::answers::route(query, &env) {
                Some(crate::answers::Intent::Ready(a)) => assert_eq!(a.text, expected, "{query:?}"),
                other => panic!("{query:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 25 && NEVER.len() >= 30);
        for (query, _) in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }
}
