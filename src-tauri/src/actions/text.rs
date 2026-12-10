//! Pure text transforms: case, whitespace, lines, hashes, counts.
//!
//! Every function here takes a `&str` and returns a `String` (or a number). No
//! I/O, no clock, no state, no error path except where the input genuinely has
//! no answer. That is what makes this file exhaustively testable, and it is why
//! the [`Action`](super::Action) impls in `builtin.rs` are one line each.
//!
//! ## Two families of case conversion, deliberately different
//!
//! `upper`, `lower` and [`title_case`] are **prose** transforms: they preserve
//! every byte of layout — punctuation, multiple spaces, newlines — and change
//! only letters. Reflowing a paragraph because someone wanted it capitalised
//! would be a bug.
//!
//! [`snake_case`], [`kebab_case`] and [`camel_case`] are **identifier**
//! transforms: they re-split the input into words (on whitespace, `_`, `-`, and
//! `camelCase` boundaries) and rebuild it. Reflowing is the entire point.
//!
//! Conflating the two is the mistake worth avoiding: a "Title Case" that split on
//! `-` would turn `well-known` into `Well Known`, and a `snake_case` that did not
//! would turn `fooBar` into `foobar`.
//!
//! ## Line endings are preserved
//!
//! `str::lines()` discards them, so every line operation here re-derives the
//! shape of the input and rebuilds it: CRLF stays CRLF, and a file that ended in
//! a newline still does. Silently converting a Windows clip to LF is a diff the
//! user did not ask for, and it is invisible until git shows it.

use sha2::{Digest, Sha256, Sha512};

// ─── Whitespace ──────────────────────────────────────────────────────────────

/// Strip leading and trailing whitespace from the whole clip.
///
/// Maccy #481 and #207, both closed as "use Shortcuts" (spec §15.2). This is the
/// literal request: a copy out of a web page or a terminal usually carries a
/// leading newline or a trailing space, and pasting it into a shell or a form is
/// where you find out.
///
/// Deliberately *not* per-line: stripping the indentation off every line of a
/// code snippet is a different verb, and doing both under one name means one of
/// the two is always wrong.
pub fn trim(text: &str) -> String {
    text.trim().to_owned()
}

// ─── Case ────────────────────────────────────────────────────────────────────

/// Unicode-aware uppercase. `straße` → `STRASSE`, and the length changes.
pub fn upper_case(text: &str) -> String {
    text.to_uppercase()
}

/// Unicode-aware lowercase.
pub fn lower_case(text: &str) -> String {
    text.to_lowercase()
}

/// Capitalise the first letter of each whitespace-delimited word and lowercase
/// the rest.
///
/// Whitespace-delimited, and only whitespace: `well-known` becomes `Well-known`,
/// not `Well Known`. Every space, tab and newline in the input survives in the
/// output at the same position, so this is safe to run on a paragraph.
///
/// The rest of each word *is* lowercased, which means `NASA` becomes `Nasa`. That
/// is the less surprising of the two available behaviours: someone who selects
/// `HELLO WORLD` and asks for title case wants `Hello World`, and someone who
/// wants an acronym left alone has `case.upper` and the original clip.
pub fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // A word boundary is "the previous character was whitespace", which makes
    // the state one bool and makes runs of whitespace, tabs and newlines all
    // behave identically without enumerating them.
    let mut at_word_start = true;

    for ch in text.chars() {
        if ch.is_whitespace() {
            out.push(ch);
            at_word_start = true;
        } else if at_word_start {
            out.extend(ch.to_uppercase());
            at_word_start = false;
        } else {
            out.extend(ch.to_lowercase());
        }
    }

    out
}

/// Split an identifier into its words.
///
/// Handles the four conventions that actually turn up in a clipboard, and the
/// awkward case where two of them meet:
///
/// | Input | Words |
/// |---|---|
/// | `hello world` | `hello`, `world` |
/// | `hello_world` · `hello-world` | `hello`, `world` |
/// | `helloWorld` | `hello`, `World` |
/// | `HTTPServer` | `HTTP`, `Server` |
/// | `parseHTML5Document` | `parse`, `HTML5`, `Document` |
/// | `café menu` with a decomposed `é` · `नमस्ते दुनिया` | the marks stay in their words |
///
/// `HTTPServer` is the one worth naming: a boundary at every lower→upper
/// transition alone would give `HTTPS`+`erver`, so an upper→upper transition also
/// splits when the character *after* it is lowercase. Words are returned with
/// their original case, because each converter needs something different from it.
///
/// **By grapheme cluster, not by `char`.** A combining mark is part of the letter
/// before it, and `char::is_alphanumeric` says no to every mark Unicode does not
/// also call alphabetic — so this split a word at each one and threw the mark
/// away: `snake_case` of a decomposed `café` (`e` + U+0301, how a name copied off
/// an HFS+ volume arrives) was `cafe`, of `नमस्ते` (the virama is such a mark)
/// `नमस_ते`, and Thai lost its tone marks. Found by the `text_transforms` fuzz
/// target. A cluster is a letter or digit when it is built on one, and the case
/// rules read that character, so `É` decomposed splits `HTTPÉcole` where `É`
/// precomposed does.
pub fn words(text: &str) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;

    let clusters: Vec<&str> = text.graphemes(true).collect();
    // The letter a cluster is built on: its first letter or digit, which is its first character
    // unless a prepended sign comes before it — Arabic's U+0600–U+0605 are written before the
    // letter they belong to and cluster with it. Reading only the first character dropped such a
    // cluster, letter and marks too (`text_transforms` again). A cluster with neither is never
    // empty, so the placeholder is never read as a letter.
    let base = |cluster: &str| {
        let mut chars = cluster.chars();
        let first = chars.next().unwrap_or(' ');
        if first.is_alphanumeric() {
            first
        } else {
            chars.find(|c| c.is_alphanumeric()).unwrap_or(first)
        }
    };
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();

    for (i, cluster) in clusters.iter().enumerate() {
        let ch = base(cluster);
        if !ch.is_alphanumeric() {
            // Any other cluster is a separator and is discarded: whitespace,
            // `_`, `-`, `.`, `/`, `:` all mean the same thing here.
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }

        let prev = i.checked_sub(1).map(|j| base(clusters[j]));
        let next = clusters.get(i + 1).map(|c| base(c));
        let boundary = if ch.is_uppercase() {
            match (prev, next) {
                // fooBar → foo | Bar; also foo2Bar.
                (Some(p), _) if p.is_lowercase() || p.is_numeric() => true,
                // HTTPServer → HTTP | Server. Requires the *next* character to
                // be lowercase, or every letter of HTTP would start a word.
                (Some(p), Some(n)) if p.is_uppercase() && n.is_lowercase() => true,
                _ => false,
            }
        } else {
            false
        };

        if boundary && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        current.push_str(cluster);
    }

    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `hello_world`.
pub fn snake_case(text: &str) -> String {
    words(text)
        .iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

/// `hello-world`.
pub fn kebab_case(text: &str) -> String {
    words(text)
        .iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

/// `helloWorld`.
///
/// The first word is fully lowercased and the rest are capitalised, so
/// `HTTPServer` becomes `httpServer` rather than `HTTPServer` — a `camelCase`
/// that left the first word's interior capitals alone would not be camelCase.
pub fn camel_case(text: &str) -> String {
    let mut out = String::new();
    for (i, word) in words(text).iter().enumerate() {
        if i == 0 {
            out.push_str(&word.to_lowercase());
        } else {
            out.push_str(&capitalise(word));
        }
    }
    out
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
    }
}

// ─── Lines ───────────────────────────────────────────────────────────────────

/// The line endings a clip uses, so a transform can put them back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineShape {
    /// `"\r\n"` if the clip contains any CRLF, `"\n"` otherwise.
    ///
    /// A clip with mixed endings is normalised to CRLF. Mixed endings are
    /// already a defect, and picking the *more* structured of the two loses no
    /// information — the reverse would silently strip carriage returns.
    pub ending: &'static str,
    /// Whether the clip ended with a line break. `str::lines()` cannot tell
    /// `"a\nb"` from `"a\nb\n"`, and a transform that dropped the final newline
    /// would break every `cat`-style paste.
    pub trailing: bool,
}

/// Split into lines, remembering the shape so it can be restored.
pub fn split_lines(text: &str) -> (Vec<&str>, LineShape) {
    let shape = LineShape {
        ending: if text.contains("\r\n") { "\r\n" } else { "\n" },
        trailing: text.ends_with('\n'),
    };
    (text.lines().collect(), shape)
}

/// Rejoin lines in the shape they came from.
///
/// The final newline goes back whenever there is a line to end, even an empty one. Testing the
/// joined text for emptiness instead — what this did — read a clip of one blank line (`"\n"`)
/// as nothing, so sorting, reversing or deduplicating it returned an empty clip: found by the
/// `text_transforms` fuzz target, whose first property is that splitting and joining is the
/// identity.
pub fn join_lines(lines: &[&str], shape: LineShape) -> String {
    let mut out = lines.join(shape.ending);
    if shape.trailing && !lines.is_empty() {
        out.push_str(shape.ending);
    }
    out
}

/// Sort lines.
///
/// Case-insensitively, with the case-sensitive comparison as a tiebreak. Two
/// reasons: `Apple` sorting after `banana` is the surprise a byte sort produces
/// and nobody wants, and the tiebreak keeps the order *total*, so the result is
/// deterministic rather than dependent on the input order of lines that differ
/// only in case.
pub fn sort_lines(text: &str) -> String {
    let (lines, shape) = split_lines(text);
    // Decorate-sort-undecorate: the case-folded key is computed once per line
    // rather than once per comparison. Folding inside the comparator would be
    // two allocations per comparison and O(n log n) of them, which is visibly
    // slow on the hundred-thousand-line clips this has to survive.
    let mut decorated: Vec<(String, &str)> = lines.iter().map(|l| (l.to_lowercase(), *l)).collect();
    decorated.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let sorted: Vec<&str> = decorated.into_iter().map(|(_, line)| line).collect();
    join_lines(&sorted, shape)
}

/// Reverse the order of lines. Distinct from a descending sort: this is "show me
/// the log newest-first", which only works on already-ordered input.
pub fn reverse_lines(text: &str) -> String {
    let (mut lines, shape) = split_lines(text);
    lines.reverse();
    join_lines(&lines, shape)
}

/// Drop duplicate lines, keeping the first occurrence.
///
/// Order-preserving, not sorted. `sort -u` is two verbs, and a user who wanted
/// their list reordered can run `lines.sort` as well — whereas a dedupe that
/// sorted has destroyed an ordering they cannot get back.
///
/// Compares whole lines byte-for-byte, including whitespace: two lines that
/// differ only in trailing spaces are different lines, because deciding
/// otherwise would silently drop one of them.
pub fn dedupe_lines(text: &str) -> String {
    let (lines, shape) = split_lines(text);
    let mut seen = std::collections::HashSet::with_capacity(lines.len());
    let kept: Vec<&str> = lines.into_iter().filter(|l| seen.insert(*l)).collect();
    join_lines(&kept, shape)
}

// ─── Counts ──────────────────────────────────────────────────────────────────

/// What `text.stats` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub lines: usize,
    pub words: usize,
    /// Unicode scalar values, which is what a user means by "characters".
    pub chars: usize,
    /// UTF-8 bytes. Present because it is the number that matters for a size
    /// limit, and it differs from `chars` for anything non-ASCII.
    pub bytes: usize,
}

/// Count lines, words, characters and bytes.
///
/// `lines` counts what a user sees, which is why an empty clip has zero lines and
/// a clip with no trailing newline still counts its last line — unlike `wc -l`,
/// which counts newline characters and reports 0 for `"hello"`.
pub fn stats(text: &str) -> Stats {
    Stats {
        lines: if text.is_empty() {
            0
        } else {
            text.lines().count()
        },
        words: text.split_whitespace().count(),
        chars: text.chars().count(),
        bytes: text.len(),
    }
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} · {} {} · {} {} · {} {}",
            self.lines,
            plural(self.lines, "line", "lines"),
            self.words,
            plural(self.words, "word", "words"),
            self.chars,
            plural(self.chars, "character", "characters"),
            self.bytes,
            plural(self.bytes, "byte", "bytes"),
        )
    }
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 {
        one
    } else {
        many
    }
}

// ─── Hashes ──────────────────────────────────────────────────────────────────

/// Lowercase hex SHA-256 of the text's UTF-8 bytes.
///
/// Of the *bytes*, and of the whole clip: the caller passes the full flavor, not
/// `preview_text`, because a digest of a 4 KB truncation is indistinguishable
/// from a correct one. `ActionContext` exists in the shape it does for this
/// reason.
///
/// Lowercase because that is what `shasum`, `sha256sum` and every checksum file
/// emit, so the output can be compared without re-casing it.
pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Lowercase hex SHA-512 of the text's UTF-8 bytes.
pub fn sha512_hex(text: &str) -> String {
    hex::encode(Sha512::digest(text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── trim ─────────────────────────────────────────────────────────────

    #[test]
    fn trim_removes_surrounding_whitespace_and_nothing_else() {
        assert_eq!(trim("  hello  "), "hello");
        assert_eq!(trim("\n\thello world\r\n"), "hello world");
        // Interior whitespace, including newlines, is untouched — this is not a
        // reflow.
        assert_eq!(trim("  a\n  b  \n"), "a\n  b");
        assert_eq!(trim(""), "");
        assert_eq!(trim("   \n\t "), "");
    }

    #[test]
    fn trim_handles_unicode_whitespace() {
        // A non-breaking space and an ideographic space are whitespace to
        // `str::trim` and invisible to the user, which is exactly the case where
        // a manual trim fails.
        assert_eq!(trim("\u{00a0}hello\u{3000}"), "hello");
    }

    // ── case: prose ──────────────────────────────────────────────────────

    #[test]
    fn upper_and_lower_are_unicode_aware() {
        // `ß` uppercases to two characters, so a byte-wise implementation would
        // be wrong here and only here.
        assert_eq!(upper_case("straße"), "STRASSE");
        assert_eq!(lower_case("STRASSE"), "strasse");
        assert_eq!(upper_case("日本語"), "日本語");
    }

    #[test]
    fn title_case_capitalises_words_and_lowercases_their_remainder() {
        assert_eq!(title_case("the quick brown fox"), "The Quick Brown Fox");
        assert_eq!(title_case("HELLO WORLD"), "Hello World");
        assert_eq!(title_case("hELLO wORLD"), "Hello World");
    }

    #[test]
    fn title_case_preserves_layout_exactly() {
        // The property that makes it safe on a paragraph: only letters change,
        // never positions. Runs of spaces, tabs and newlines all survive.
        let input = "one  two\tthree\n\nfour";
        let output = title_case(input);

        assert_eq!(output, "One  Two\tThree\n\nFour");
        assert_eq!(output.len(), input.len());
    }

    #[test]
    fn title_case_does_not_split_on_punctuation() {
        // `well-known` → `Well-known`, not `Well Known`. Splitting here would
        // make this transform reflow text, which is the identifier family's job.
        assert_eq!(title_case("well-known issue"), "Well-known Issue");
        assert_eq!(title_case("o'brien said"), "O'brien Said");
        assert_eq!(title_case("(parenthetical)"), "(parenthetical)");
    }

    #[test]
    fn title_case_of_an_empty_string_is_an_empty_string() {
        assert_eq!(title_case(""), "");
        assert_eq!(title_case("   "), "   ");
    }

    // ── case: identifiers ────────────────────────────────────────────────

    #[test]
    fn words_splits_every_convention_that_turns_up_in_a_clipboard() {
        let cases: &[(&str, &[&str])] = &[
            ("hello world", &["hello", "world"]),
            ("hello_world", &["hello", "world"]),
            ("hello-world", &["hello", "world"]),
            ("helloWorld", &["hello", "World"]),
            ("HelloWorld", &["Hello", "World"]),
            ("hello.world/again", &["hello", "world", "again"]),
            ("  spaced   out  ", &["spaced", "out"]),
            ("__leading_and_trailing__", &["leading", "and", "trailing"]),
            ("", &[]),
            ("___", &[]),
            ("single", &["single"]),
        ];

        for (input, expected) in cases {
            assert_eq!(words(input), *expected, "splitting {input:?}");
        }
    }

    #[test]
    fn an_acronym_followed_by_a_word_splits_between_them() {
        // The case a lower→upper rule alone gets wrong: it would give
        // `HTTPS` + `erver`.
        assert_eq!(words("HTTPServer"), ["HTTP", "Server"]);
        assert_eq!(words("parseHTMLDocument"), ["parse", "HTML", "Document"]);
        assert_eq!(words("ABC"), ["ABC"]);
        assert_eq!(words("AB"), ["AB"]);
    }

    #[test]
    fn a_digit_before_a_capital_starts_a_new_word() {
        // `parseHTML5Document` and `v2Api` both read as two things.
        assert_eq!(words("parseHTML5Document"), ["parse", "HTML5", "Document"]);
        assert_eq!(words("v2Api"), ["v2", "Api"]);
        // …but a digit inside a word does not split it, or `utf8` would become
        // `utf` + `8`.
        assert_eq!(words("utf8bytes"), ["utf8bytes"]);
    }

    #[test]
    fn identifier_conversions_agree_on_the_same_words() {
        // One splitter, three renderers: if they ever disagreed it would mean
        // two word models, which is the bug this asserts against.
        for input in [
            "hello world",
            "hello_world",
            "helloWorld",
            "HelloWorld",
            "hello-world",
            "  Hello   World  ",
        ] {
            assert_eq!(snake_case(input), "hello_world", "snake of {input:?}");
            assert_eq!(kebab_case(input), "hello-world", "kebab of {input:?}");
            assert_eq!(camel_case(input), "helloWorld", "camel of {input:?}");
        }
    }

    #[test]
    fn identifier_conversions_flatten_acronyms() {
        assert_eq!(snake_case("HTTPServer"), "http_server");
        assert_eq!(kebab_case("HTTPServer"), "http-server");
        // The first word is fully lowercased, or this would not be camelCase.
        assert_eq!(camel_case("HTTPServer"), "httpServer");
    }

    #[test]
    fn identifier_conversions_of_an_empty_or_separator_only_string_are_empty() {
        for input in ["", "   ", "___", "-.-"] {
            assert_eq!(snake_case(input), "", "snake of {input:?}");
            assert_eq!(kebab_case(input), "", "kebab of {input:?}");
            assert_eq!(camel_case(input), "", "camel of {input:?}");
        }
    }

    #[test]
    fn identifier_conversions_keep_non_ascii_letters() {
        // `is_alphanumeric` is Unicode-aware, so an accented identifier survives
        // instead of being shredded into separators.
        assert_eq!(snake_case("caféBar"), "café_bar");
        assert_eq!(snake_case("日本 語"), "日本_語");
    }

    #[test]
    fn snake_case_is_idempotent() {
        // Running it twice must not keep changing the answer, or repeated ⌘K
        // presses would walk the text somewhere unexpected.
        for input in ["helloWorld", "HTTPServer", "already_snake", "a"] {
            let once = snake_case(input);
            assert_eq!(snake_case(&once), once, "{input:?} → {once:?}");
        }
    }

    // ── lines ────────────────────────────────────────────────────────────

    #[test]
    fn sorting_is_case_insensitive_so_capitals_do_not_float_to_the_top() {
        // A byte sort puts every capitalised line first, which is the behaviour
        // users report as "sort is broken".
        assert_eq!(sort_lines("banana\nApple\ncherry"), "Apple\nbanana\ncherry");
    }

    #[test]
    fn sorting_is_total_so_lines_differing_only_in_case_have_a_fixed_order() {
        // Without the case-sensitive tiebreak these compare equal, and the
        // result would depend on the sort's stability rather than on the data.
        assert_eq!(sort_lines("b\nB\na\nA"), "A\na\nB\nb");
        // Same input, different order in: same output.
        assert_eq!(sort_lines("B\nb\nA\na"), "A\na\nB\nb");
    }

    #[test]
    fn line_operations_preserve_crlf_endings() {
        // A Windows clip that came back with LF endings is a diff on every line
        // that nothing in the UI would show.
        assert_eq!(sort_lines("b\r\na"), "a\r\nb");
        assert_eq!(reverse_lines("a\r\nb"), "b\r\na");
        assert_eq!(dedupe_lines("a\r\na\r\nb"), "a\r\nb");
    }

    #[test]
    fn line_operations_preserve_a_trailing_newline() {
        // `str::lines()` cannot tell "a\nb" from "a\nb\n", so this has to be
        // restored explicitly. Losing it breaks every `cat`-style paste.
        assert_eq!(sort_lines("b\na\n"), "a\nb\n");
        assert_eq!(sort_lines("b\na"), "a\nb");
        assert_eq!(dedupe_lines("a\na\n"), "a\n");
        assert_eq!(reverse_lines("a\nb\r\n"), "b\r\na\r\n");
    }

    #[test]
    fn dedupe_keeps_the_first_occurrence_and_the_original_order() {
        // Not `sort -u`: an ordering the user had is not recoverable once lost,
        // and `lines.sort` is right there if they want one.
        assert_eq!(
            dedupe_lines("charlie\nalpha\ncharlie\nbravo\nalpha"),
            "charlie\nalpha\nbravo"
        );
    }

    #[test]
    fn dedupe_treats_lines_differing_only_in_whitespace_as_different() {
        // Trimming before comparing would silently delete one of them. Two
        // verbs, not one.
        assert_eq!(dedupe_lines("a\na \n a"), "a\na \n a");
    }

    #[test]
    fn dedupe_keeps_blank_lines_but_only_one_run_of_them() {
        // A blank line is a line. It deduplicates like any other, which is
        // usually what someone removing duplicates wants.
        assert_eq!(dedupe_lines("a\n\nb\n\nc"), "a\n\nb\nc");
    }

    #[test]
    fn line_operations_on_a_single_line_or_an_empty_clip_change_nothing() {
        for input in ["", "only one line", "only one line\n"] {
            assert_eq!(sort_lines(input), input, "sort of {input:?}");
            assert_eq!(reverse_lines(input), input, "reverse of {input:?}");
            assert_eq!(dedupe_lines(input), input, "dedupe of {input:?}");
        }
    }

    #[test]
    fn reversing_twice_returns_the_original() {
        for input in ["a\nb\nc", "a\nb\nc\n", "a\r\nb\r\n", ""] {
            assert_eq!(reverse_lines(&reverse_lines(input)), input, "{input:?}");
        }
    }

    #[test]
    fn sorting_fifty_thousand_lines_completes() {
        // Clips get large. `sort_lines` folds case once per line rather than
        // once per comparison, and the difference between those two only shows
        // up at this size — a comparator that allocated would make this test
        // take seconds.
        //
        // 7919 is coprime with 50_000, so this is a permutation: exactly 50_000
        // distinct lines, shuffled.
        let input = (0..50_000)
            .map(|i| format!("line {}", (i * 7919) % 50_000))
            .collect::<Vec<_>>()
            .join("\n");

        let sorted = sort_lines(&input);

        assert_eq!(sorted.lines().count(), 50_000);
        assert!(sorted.starts_with("line 0\n"));
    }

    // ── stats ────────────────────────────────────────────────────────────

    #[test]
    fn stats_counts_what_the_user_can_see() {
        let s = stats("one two\nthree");

        assert_eq!(
            s,
            Stats {
                lines: 2,
                words: 3,
                chars: 13,
                bytes: 13
            }
        );
    }

    #[test]
    fn stats_counts_the_last_line_even_without_a_trailing_newline() {
        // `wc -l` reports 0 for "hello" because it counts newlines. A user
        // looking at one line expects 1.
        assert_eq!(stats("hello").lines, 1);
        assert_eq!(stats("a\nb").lines, 2);
        assert_eq!(stats("a\nb\n").lines, 2);
    }

    #[test]
    fn stats_of_an_empty_clip_is_all_zero() {
        assert_eq!(
            stats(""),
            Stats {
                lines: 0,
                words: 0,
                chars: 0,
                bytes: 0
            }
        );
    }

    #[test]
    fn stats_distinguishes_characters_from_bytes() {
        // The distinction that matters: `🐦` is one character and four bytes,
        // and reporting only one of the two is misleading for exactly the clips
        // where a size limit bites.
        let s = stats("🐦é");

        assert_eq!(s.chars, 2);
        assert_eq!(s.bytes, 6);
    }

    #[test]
    fn stats_words_are_whitespace_delimited_runs() {
        // Consecutive whitespace is one separator, so "a  b" is two words and
        // not three.
        assert_eq!(stats("a  b\t\tc\n\nd").words, 4);
        assert_eq!(stats("   ").words, 0);
    }

    #[test]
    fn stats_renders_singular_and_plural_correctly() {
        // It is a toast a user reads; "1 lines" is the kind of detail that makes
        // software feel unfinished.
        assert_eq!(
            stats("a").to_string(),
            "1 line · 1 word · 1 character · 1 byte"
        );
        assert_eq!(
            stats("ab cd").to_string(),
            "1 line · 2 words · 5 characters · 5 bytes"
        );
    }

    // ── hashes ───────────────────────────────────────────────────────────

    #[test]
    fn sha256_matches_the_published_test_vectors() {
        // Checked against the standard rather than against itself.
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha512_matches_the_published_test_vectors() {
        assert_eq!(
            sha512_hex(""),
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
             47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
        assert_eq!(
            sha512_hex("abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn hashes_are_lowercase_hex_of_the_expected_length() {
        // Lowercase so the output can be compared against a checksum file
        // without re-casing it.
        let digest = sha256_hex("dibs");

        assert_eq!(digest.len(), 64);
        assert!(digest
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_eq!(sha512_hex("dibs").len(), 128);
    }

    #[test]
    fn a_clip_of_one_blank_line_keeps_its_newline_through_every_line_verb() {
        // Found by the `text_transforms` fuzz target. `"\n"` is one empty line and its line
        // break, and `join_lines` tested the joined text rather than the lines for emptiness,
        // so every line verb handed back an empty clip. Two blank lines deduplicate to one.
        for clip in ["\n", "\r\n"] {
            assert_eq!(sort_lines(clip), clip);
            assert_eq!(reverse_lines(clip), clip);
            assert_eq!(dedupe_lines(clip), clip);
        }
        assert_eq!(dedupe_lines("\n\n"), "\n");
        assert_eq!(dedupe_lines(""), "", "and nothing stays nothing");
    }

    #[test]
    fn an_identifier_keeps_the_combining_marks_of_its_letters() {
        // Found by the `text_transforms` fuzz target. A mark Unicode does not also call
        // alphabetic was a separator, so it split the word and vanished from the result.
        let decomposed = "cafe\u{301} menu";
        assert_eq!(snake_case(decomposed), "cafe\u{301}_menu");
        assert_eq!(kebab_case(decomposed), "cafe\u{301}-menu");
        assert_eq!(camel_case(decomposed), "cafe\u{301}Menu");
        // The virama of `नमस्ते` and the tone mark of `ไม่` are marks of that kind.
        assert_eq!(snake_case("नमस्ते दुनिया"), "नमस्ते_दुनिया");
        assert_eq!(kebab_case("ไม่ ใช่"), "ไม่-ใช่");
        // And a decomposed capital is still a word boundary where a precomposed one is.
        assert_eq!(words("HTTPE\u{301}cole"), vec!["HTTP", "E\u{301}cole"]);
        assert_eq!(words("HTTPÉcole"), vec!["HTTP", "École"]);
        // A prepended sign clusters with the letter after it, and the letter is still a letter.
        assert_eq!(snake_case("a \u{603}l\u{7fd} b"), "a_\u{603}l\u{7fd}_b");
    }

    #[test]
    fn a_mark_stays_with_its_letter_exactly_when_this_builds_unicode_knows_it() {
        // Found by the `text_transforms` fuzz target, minimised to `9` + U+0B53 (it first followed
        // a Devanagari `स`): `snake_case` gave `9`. Not the splitter's fault, and not a mark from
        // another script: U+0B53 is a mark from Unicode 18.0, and this build's Unicode — Rust's
        // `char` and unicode-segmentation 1.13.3 — is 17.0, where it is unassigned. A code point
        // the tables do not know clusters with nothing and is no letter, so it goes with the
        // separators; the fuzz oracle's table, unicode-normalization 0.1.26, was 18.0, and the
        // oracle now asks the app's. Asserted as the relationship, so the day the tables reach
        // 18.0 this holds the mark to the digit instead.
        use unicode_segmentation::UnicodeSegmentation;
        let found = "9\u{b53}";
        let known = found.graphemes(true).count() == 1;
        assert_eq!(snake_case(found).contains('\u{b53}'), known, "{:?}", snake_case(found));
        // A mark this build does know stays, whatever script it and its letter are from: U+0B55,
        // an Oriya mark since 13.0, after a digit and after Devanagari.
        assert_eq!(snake_case("9\u{b55}"), "9\u{b55}");
        assert_eq!(snake_case("स\u{b55} स"), "स\u{b55}_स");
    }

    #[test]
    fn hashing_is_over_utf8_bytes_so_unicode_is_stable() {
        // Two encodings of "the same" text must not hash the same, and the
        // digest must not depend on how Rust happens to store the string.
        assert_ne!(sha256_hex("café"), sha256_hex("cafe"));
        assert_eq!(
            sha256_hex("café"),
            sha256_hex(std::str::from_utf8(&[99, 97, 102, 195, 169]).unwrap())
        );
    }

    #[test]
    fn hashing_a_megabyte_produces_a_digest_of_the_whole_thing() {
        // The bug this guards: hashing `preview_text` instead of the full flavor
        // produces a digest of the first 4 KB, which looks exactly like a
        // correct hash. Truncating changes the answer, so a truncation cannot
        // pass this.
        let big = "x".repeat(1_000_000);
        let truncated = &big[..crate::contracts::PREVIEW_TEXT_MAX_BYTES];

        assert_ne!(sha256_hex(&big), sha256_hex(truncated));
    }

    /// Properties over generated clips, run by every `cargo test`. The `text_transforms` fuzz
    /// target in `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// Few distinct characters and many newlines, so blank lines, duplicates and a trailing
        /// break — the cases the line verbs exist to preserve — come up in most clips.
        fn clip() -> impl Strategy<Value = String> {
            prop_oneof!["[ab\n]{0,24}", "[ab \r\n]{0,24}", any::<String>()]
        }

        fn lines(text: &str) -> Vec<&str> {
            split_lines(text).0
        }

        /// `lines` as a joined clip can say them. A clip with no final newline cannot end in an
        /// empty line — joined, that line *is* the newline, and read back it ends the line before
        /// it — so reversing `"\na"` gives `"a\n"`: the blank line last, as one would see it, and
        /// one line to `split_lines`. That is the line model, not a lost line.
        fn as_joined(mut lines: Vec<&str>, trailing: bool) -> Vec<&str> {
            if !trailing && lines.last() == Some(&"") {
                lines.pop();
            }
            lines
        }

        /// A clip whose last line ends in a carriage return. Moved before another line, that `\r`
        /// meets the `\n` the join puts after it and becomes CRLF — a line ending — which no line
        /// model can avoid. (A `\r` before a `\n` anywhere else already is one.)
        fn ends_in_cr(text: &str) -> bool {
            text.ends_with('\r')
        }

        proptest! {
            #[test]
            fn an_lf_clip_splits_and_joins_back_to_itself(text in "[ab\n]{0,24}") {
                // The module's promise: endings and the final newline survive a line verb.
                let (split, shape) = split_lines(&text);
                prop_assert_eq!(join_lines(&split, shape), text);
            }

            #[test]
            fn sorting_keeps_every_line_and_sorting_again_changes_nothing(text in clip()) {
                prop_assume!(!ends_in_cr(&text));
                let sorted = sort_lines(&text);
                prop_assert_eq!(sort_lines(&sorted), sorted.clone());
                let (mut before, mut after) = (lines(&text), lines(&sorted));
                before.sort_unstable();
                after.sort_unstable();
                prop_assert_eq!(before, after);
            }

            #[test]
            fn reversing_puts_the_lines_in_reverse_order(text in clip()) {
                prop_assume!(!ends_in_cr(&text));
                let mut backwards = lines(&text);
                backwards.reverse();
                let reversed = reverse_lines(&text);
                prop_assert_eq!(lines(&reversed), as_joined(backwards, text.ends_with('\n')));
            }

            #[test]
            fn deduplicating_keeps_each_first_occurrence_once(text in clip()) {
                prop_assume!(!ends_in_cr(&text));
                let deduped = dedupe_lines(&text);
                prop_assert_eq!(dedupe_lines(&deduped), deduped.clone());
                let mut seen = std::collections::HashSet::new();
                let firsts: Vec<&str> = lines(&text).into_iter().filter(|l| seen.insert(*l)).collect();
                prop_assert_eq!(lines(&deduped), as_joined(firsts, text.ends_with('\n')));
            }

            #[test]
            fn an_identifier_transform_keeps_every_mark_of_a_letter(
                text in "[a-zA-Z\u{300}-\u{36f}\u{94d}\u{e48} _-]{0,20}",
            ) {
                // The marks a word owns are the ones after a letter, through other marks; none of
                // them may be lost by re-splitting the word. Exact because the generator's marks
                // are the only marks in its text.
                let is_mark = |c: char| matches!(c, '\u{300}'..='\u{36f}' | '\u{94d}' | '\u{e48}');
                let (mut owned, mut after_letter) = (0, false);
                for c in text.chars() {
                    if is_mark(c) {
                        owned += usize::from(after_letter);
                    } else {
                        after_letter = c.is_alphanumeric();
                    }
                }
                for out in [snake_case(&text), kebab_case(&text), camel_case(&text)] {
                    prop_assert!(out.chars().filter(|c| is_mark(*c)).count() >= owned, "{:?} → {:?}", text, out);
                }
            }

            #[test]
            fn title_case_moves_no_whitespace(text in any::<String>()) {
                let spaces = |s: &str| s.chars().filter(|c| c.is_whitespace()).collect::<String>();
                prop_assert_eq!(spaces(&title_case(&text)), spaces(&text));
            }
        }
    }
}
