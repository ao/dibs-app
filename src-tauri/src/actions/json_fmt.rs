//! JSON pretty-printing and minification that **preserve the document**.
//!
//! ## Why this is not four lines of `serde_json`
//!
//! The obvious implementation is
//! `to_string_pretty(&from_str::<Value>(input)?)`, and it silently mangles real
//! documents in two ways:
//!
//! 1. **`serde_json::Map` is a `BTreeMap`** unless the `preserve_order` feature
//!    is on, so every object key comes back in alphabetical order. Pretty-printing
//!    a `package.json` would reorder every field in it. A user who pressed ⌘K to
//!    make a config readable does not expect a diff on every line.
//! 2. **Every number becomes an `f64`.** `12345678901234567890123` comes back as
//!    `1.2345678901234568e22`, and `1.0` may come back as `1.0` or `1` depending
//!    on the value. That is data loss in a tool whose entire job is not losing
//!    what you copied.
//!
//! Turning on `preserve_order` fixes the first problem, not the second, and costs
//! an `indexmap` dependency. So instead:
//!
//! **`serde_json` validates; a token-level re-indenter formats.** The parser that
//! decides whether the input is JSON at all is the battle-tested one. The code
//! that produces the output only ever *copies* scalar tokens verbatim and changes
//! the whitespace between them, so key order, number spelling, duplicate keys and
//! string escapes all survive by construction.
//!
//! `serde_json_preserves_nothing_we_care_about` pins the reasoning: if it ever
//! starts preserving key order in this workspace, that test fails and this module
//! can be deleted.

use super::{ActionError, Result};

/// Two spaces. The convention JSON is overwhelmingly formatted with, and what
/// `jq`, `prettier` and `python -m json.tool` all default to.
const INDENT: &str = "  ";

/// Validate `input` as JSON and re-emit it indented.
pub fn pretty(input: &str) -> Result<String> {
    validate(input)?;
    reformat(input, Some(INDENT))
}

/// Validate `input` as JSON and re-emit it with all insignificant whitespace
/// removed.
pub fn minify(input: &str) -> Result<String> {
    validate(input)?;
    reformat(input, None)
}

/// The grammar check: classification's own (`capture::classify::validate_json`), so a clip
/// shown as JSON is one these verbs accept. It parsed into a `Value` here while classification
/// had moved to `IgnoredAny`, and the two disagreed about `1e400` and about nesting past 128
/// levels — the verb was offered, built the whole tree, and failed.
///
/// The error message is `serde_json`'s, which carries the line and column —
/// the only thing that makes a JSON syntax error actionable. It is safe to
/// surface: validating can only produce `serde_json`'s fixed error codes
/// ("expected value", "trailing characters", …) or the depth, none of which
/// interpolate the input.
fn validate(input: &str) -> Result<()> {
    crate::capture::classify::validate_json(input)
        .map_err(|e| ActionError::Input(format!("not valid JSON: {e}")))
}

/// The most a pretty-printed document may come to: 16 times its input, or 16 MiB if that is
/// more. Indentation is two bytes a level on every line, so 128 levels of one-byte tokens grow
/// a document some 250-fold — a 4 MB clip into a gigabyte. Ordinary JSON pretty-prints to a
/// few times its size; past this it is a shape built to be large, and the result would be a
/// clip of its own.
fn output_ceiling(input: &str) -> usize {
    input.len().saturating_mul(16).max(16 * 1024 * 1024)
}

/// Re-emit already-validated JSON with `indent` per level, or on one line when
/// `indent` is `None`, refusing once the output passes [`output_ceiling`].
///
/// Byte-level rather than char-level, which is safe because every byte of a
/// multi-byte UTF-8 sequence is `>= 0x80` and so can never be mistaken for one
/// of the ASCII delimiters this scans for. String and number tokens are copied
/// through untouched.
fn reformat(input: &str, indent: Option<&str>) -> Result<String> {
    let ceiling = output_ceiling(input);
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    let mut depth = 0usize;
    // True only between an opening bracket and its immediately following token,
    // and only when that token is the matching close. It is what makes `{}` and
    // `[]` stay on one line instead of becoming three.
    let mut container_is_empty = false;
    let mut i = 0;

    let newline = |out: &mut String, depth: usize| {
        if let Some(indent) = indent {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(indent);
            }
        }
    };

    while i < bytes.len() {
        if out.len() > ceiling {
            return Err(ActionError::Input(format!(
                "too large to pretty-print: more than {} MB",
                ceiling / (1024 * 1024)
            )));
        }
        let byte = bytes[i];

        // Whitespace between tokens carries no meaning and is entirely
        // regenerated below. Whitespace *inside* a string never reaches here,
        // because the string arm consumes the whole literal.
        if byte.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        match byte {
            b'"' => {
                let end = end_of_string(bytes, i);
                out.push_str(&input[i..end]);
                i = end;
                container_is_empty = false;
            }
            b'{' | b'[' => {
                out.push(byte as char);
                depth += 1;
                let closer = if byte == b'{' { b'}' } else { b']' };
                container_is_empty = next_significant(bytes, i + 1) == Some(closer);
                if !container_is_empty {
                    newline(&mut out, depth);
                }
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                if !container_is_empty {
                    newline(&mut out, depth);
                }
                out.push(byte as char);
                container_is_empty = false;
                i += 1;
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                i += 1;
            }
            // A number, `true`, `false` or `null`. Copied verbatim, which is the
            // whole point: `1e3`, `1.0` and 23-digit integers all survive
            // exactly as written.
            _ => {
                let end = end_of_literal(bytes, i);
                out.push_str(&input[i..end]);
                i = end;
                container_is_empty = false;
            }
        }
    }

    Ok(out)
}

/// The index just past the closing quote of the string starting at `start`.
///
/// `\\` must be handled before `\"`, or `"a\\"` would be read as an unterminated
/// string whose escape swallowed the closing quote.
fn end_of_string(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    // Unreachable for validated input; returning the end rather than panicking
    // keeps a hypothetical caller that skipped validation from crashing the app.
    bytes.len()
}

/// The index just past a number, `true`, `false` or `null` starting at `start`.
fn end_of_literal(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b',' | b':' | b'{' | b'}' | b'[' | b']' | b'"')
    {
        i += 1;
    }
    // A single unrecognised byte still advances, so the loop in `reformat`
    // cannot spin forever on malformed input.
    i.max(start + 1)
}

fn next_significant(bytes: &[u8], from: usize) -> Option<u8> {
    bytes[from..]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_printing_indents_with_two_spaces_per_level() {
        let input = r#"{"a":1,"b":[2,3],"c":{"d":null}}"#;

        assert_eq!(
            pretty(input).unwrap(),
            "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ],\n  \"c\": {\n    \"d\": null\n  }\n}"
        );
    }

    #[test]
    fn minifying_removes_every_insignificant_byte() {
        let input = "{\n  \"a\" : 1,\n  \"b\" : [ 2, 3 ]\n}\n";

        assert_eq!(minify(input).unwrap(), r#"{"a":1,"b":[2,3]}"#);
    }

    // ── the two reasons this module exists ───────────────────────────────

    #[test]
    fn object_key_order_is_preserved() {
        // A user pretty-printing a package.json expects a readable file, not a
        // reordered one. This is the single most important assertion here.
        let input = r#"{"name":"dibs","version":"0.1.0","private":true,"author":"x"}"#;

        let formatted = pretty(input).unwrap();

        let order: Vec<&str> = ["name", "version", "private", "author"]
            .into_iter()
            .filter(|k| formatted.contains(&format!("\"{k}\"")))
            .collect();
        assert_eq!(order, ["name", "version", "private", "author"]);
        // Positional, so a reordering cannot hide behind mere presence.
        let pos = |k: &str| formatted.find(&format!("\"{k}\"")).unwrap();
        assert!(pos("name") < pos("version"));
        assert!(pos("version") < pos("private"));
        assert!(pos("private") < pos("author"));
    }

    #[test]
    fn serde_json_preserves_nothing_we_care_about() {
        // The justification for this module, asserted rather than asserted-in-a-
        // comment. If this test ever fails, `serde_json` has gained
        // order-preserving maps and exact number round-tripping in this
        // workspace — at which point delete `reformat` and use it directly.
        let value: serde_json::Value = serde_json::from_str(r#"{"b":1,"a":2}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            r#"{"a":2,"b":1}"#,
            "serde_json::Map is no longer a BTreeMap — this module may be redundant"
        );

        let big: serde_json::Value = serde_json::from_str("[12345678901234567890123]").unwrap();
        assert_ne!(
            serde_json::to_string(&big).unwrap(),
            "[12345678901234567890123]",
            "serde_json now round-trips big integers — this module may be redundant"
        );
    }

    #[test]
    fn numbers_keep_the_spelling_they_arrived_with() {
        // Every one of these is a different string with the same or a nearby
        // f64, and a `Value` round-trip changes all of them.
        for input in [
            "[1e3]",
            "[1.0]",
            "[1.500]",
            "[-0.0]",
            "[12345678901234567890123]",
            "[1E+2]",
            "[0.1000000000000000000001]",
        ] {
            assert_eq!(minify(input).unwrap(), input, "{input} was rewritten");
        }
    }

    #[test]
    fn duplicate_keys_are_preserved_rather_than_collapsed() {
        // `serde_json` keeps the last value and drops the first. A clipboard
        // tool that silently deleted half a document would be a bug report
        // nobody could reproduce, because the output is valid JSON.
        let input = r#"{"a":1,"a":2}"#;

        assert_eq!(minify(input).unwrap(), input);
        assert_eq!(pretty(input).unwrap().matches("\"a\"").count(), 2);
    }

    // ── structure ────────────────────────────────────────────────────────

    #[test]
    fn empty_containers_stay_on_one_line() {
        // `{\n}` is what a naive re-indenter produces and it looks broken.
        assert_eq!(pretty("{}").unwrap(), "{}");
        assert_eq!(pretty("[]").unwrap(), "[]");
        assert_eq!(
            pretty(r#"{"a":{},"b":[]}"#).unwrap(),
            "{\n  \"a\": {},\n  \"b\": []\n}"
        );
        assert_eq!(pretty("[ [ ] ]").unwrap(), "[\n  []\n]");
    }

    #[test]
    fn nesting_indents_cumulatively() {
        assert_eq!(pretty("[[1]]").unwrap(), "[\n  [\n    1\n  ]\n]");
    }

    #[test]
    fn formatting_is_idempotent_and_the_two_directions_compose() {
        let input = r#"{"z":[1,{"y":"x"}],"a":null}"#;

        let pretty_once = pretty(input).unwrap();
        assert_eq!(pretty(&pretty_once).unwrap(), pretty_once);

        let minified = minify(input).unwrap();
        assert_eq!(minified, input, "already-minimal input is unchanged");
        assert_eq!(minify(&pretty_once).unwrap(), minified);
        assert_eq!(pretty(&minified).unwrap(), pretty_once);
    }

    // ── strings ──────────────────────────────────────────────────────────

    #[test]
    fn strings_containing_json_punctuation_are_not_treated_as_structure() {
        // The tokenizer's central risk: a `{` inside a string must not open a
        // level, or the indentation drifts and the output is invalid JSON.
        let input = r#"{"a":"{\"nested\": [1,2]}","b":": , { } [ ]"}"#;

        let formatted = pretty(input).unwrap();

        assert_eq!(minify(&formatted).unwrap(), input);
        // Two members, so exactly one comma at depth 1 and no others introduced.
        assert_eq!(formatted.lines().count(), 4, "{formatted}");
    }

    #[test]
    fn an_escaped_backslash_before_the_closing_quote_ends_the_string() {
        // `"a\\"` — if `\\` is not consumed as a unit, the closing quote is read
        // as escaped and the rest of the document is swallowed into the string.
        let input = r#"["a\\","b"]"#;

        assert_eq!(minify(input).unwrap(), input);
        assert_eq!(pretty(input).unwrap(), "[\n  \"a\\\\\",\n  \"b\"\n]");
    }

    #[test]
    fn unicode_escapes_and_literal_unicode_both_survive_as_written() {
        // `é` must not be unescaped to `é`, and `é` must not be escaped to
        // `é`. Both are the same document to a parser and a diff on every
        // affected line to the user.
        let input = r#"{"escaped":"café","literal":"café","emoji":"🐦‍⬛"}"#;

        assert_eq!(minify(input).unwrap(), input);

        let formatted = pretty(input).unwrap();
        assert!(formatted.contains(r#""café""#), "{formatted}");
        assert!(formatted.contains(r#""café""#), "{formatted}");
        assert!(formatted.contains("🐦‍⬛"), "{formatted}");
    }

    #[test]
    fn multibyte_characters_do_not_shift_the_byte_scanner() {
        // A byte-level scanner that mis-measured a multi-byte character would
        // slice a string mid-codepoint and panic. The emoji sit either side of
        // every kind of delimiter.
        let input = "{\"🐦\":[\"⬛\",{\"日\":\"本\"}]}";

        assert_eq!(minify(input).unwrap(), input);
        assert!(pretty(input).unwrap().contains("🐦"));
    }

    // ── invalid input ────────────────────────────────────────────────────

    #[test]
    fn invalid_json_is_rejected_with_a_position_and_without_quoting_the_input() {
        let err = pretty(r#"{"a": oops}"#).expect_err("`oops` is not a value");

        let message = err.to_string();
        assert!(message.starts_with("not valid JSON:"), "{message}");
        assert!(message.contains("line 1"), "{message}");
        assert!(message.contains("column"), "{message}");
        assert!(!message.contains("oops"), "the input leaked: {message}");
    }

    #[test]
    fn trailing_content_after_a_complete_document_is_rejected() {
        // Two documents concatenated is a common copy accident, and silently
        // formatting only the first would hide half the clip.
        assert!(minify(r#"{"a":1} {"b":2}"#).is_err());
    }

    #[test]
    fn an_empty_or_whitespace_only_clip_is_rejected_rather_than_returning_nothing() {
        // "" is not a JSON document. Returning "" would look like it worked.
        for input in ["", "   ", "\n\t"] {
            assert!(pretty(input).is_err(), "{input:?} should not be valid JSON");
        }
    }

    #[test]
    fn an_unterminated_string_or_container_is_rejected() {
        for input in [r#"{"a": "unterminated}"#, r#"{"a": 1"#, "[1,2"] {
            assert!(pretty(input).is_err(), "{input:?} should be rejected");
        }
    }

    #[test]
    fn nan_and_infinity_are_rejected_because_they_are_not_json() {
        // JavaScript prints them; JSON has no syntax for them. Accepting them
        // would produce output no other parser can read.
        for input in "[NaN] [Infinity] [-Infinity] [undefined]".split(' ') {
            assert!(pretty(input).is_err(), "{input} should be rejected");
        }
    }

    #[test]
    fn a_deeply_nested_document_does_not_overflow_the_stack() {
        // `reformat` is iterative, so depth costs one `usize`, and validation
        // neither recurses (`IgnoredAny` skips with a loop) nor accepts past 128
        // levels (`classify::validate_json`) — it returns an error rather than
        // crashing, which is the behaviour to pin, since a hostile clip can be
        // any shape.
        let deep = format!("{}1{}", "[".repeat(500), "]".repeat(500));

        match pretty(&deep) {
            Ok(formatted) => assert!(formatted.contains('1')),
            Err(e) => assert!(matches!(e, ActionError::Input(_)), "{e:?}"),
        }
    }

    #[test]
    fn a_number_past_f64_is_json_and_is_formatted_as_written() {
        // Classification calls it JSON (`IgnoredAny` checks a number's syntax, not its range), so
        // the verb it is offered must agree: it parsed into a `Value` and said "not valid JSON".
        assert_eq!(pretty("[1e400]").unwrap(), "[\n  1e400\n]");
        assert_eq!(
            crate::capture::classify::classify("[1e400]", &[]),
            crate::contracts::ClipKind::Json
        );
    }

    #[test]
    fn nesting_past_128_levels_is_json_to_neither_classification_nor_the_verbs() {
        // `IgnoredAny` has no depth limit, so classification called a 500-deep array JSON and
        // offered a verb whose `Value` parse refused it. One rule now, at serde_json's 128.
        let at = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        assert!(pretty(&at(128)).is_ok());
        assert_eq!(crate::capture::classify::classify(&at(128), &[]), crate::contracts::ClipKind::Json);
        assert!(pretty(&at(129)).is_err());
        assert_ne!(crate::capture::classify::classify(&at(129), &[]), crate::contracts::ClipKind::Json);
    }

    #[test]
    fn pretty_printing_refuses_a_shape_built_to_grow_rather_than_building_it() {
        // 128 levels of one-byte tokens, repeated: each 255-byte member pretty-prints to some
        // 33 KB of indentation, so 600 of them — 150 KB — would be 20 MB. Refused at the ceiling,
        // and minifying, which never grows, still works.
        let member = format!("{}1{}", "[".repeat(127), "]".repeat(127));
        let input = format!("[{}]", vec![member; 600].join(","));

        let err = pretty(&input).expect_err("pretty-printed into 20 MB");
        assert!(err.to_string().contains("too large"), "{err}");
        assert_eq!(minify(&input).unwrap(), input);
    }

    #[test]
    fn a_large_document_is_formatted_in_one_pass() {
        // Sized-up version of the real thing, to catch a quadratic re-indenter.
        let members: Vec<String> = (0..20_000).map(|i| format!(r#""k{i}":{i}"#)).collect();
        let input = format!("{{{}}}", members.join(","));

        let formatted = pretty(&input).unwrap();

        assert_eq!(formatted.lines().count(), 20_002);
        assert_eq!(minify(&formatted).unwrap(), input);
    }

    /// Properties over generated documents, run by every `cargo test`. The `json_fmt` fuzz target
    /// in `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// JSON text with the spellings `serde_json` would not reproduce — `1.0`, `-0`, `1e3`, a
        /// 23-digit integer — and strings full of the delimiters a re-indenter scans for.
        fn document() -> impl Strategy<Value = String> {
            let leaf = prop_oneof![
                Just("null".to_owned()),
                Just("true".to_owned()),
                Just("1.0".to_owned()),
                Just("-0".to_owned()),
                Just("1e3".to_owned()),
                Just("12345678901234567890123".to_owned()),
                "[a-z\"\\\\{}\\[\\]:, ]{0,8}".prop_map(|s| serde_json::to_string(&s).unwrap()),
            ];
            leaf.prop_recursive(4, 32, 4, |inner| {
                prop_oneof![
                    proptest::collection::vec(inner.clone(), 0..4).prop_map(|items| format!("[ {} ]", items.join(" ,\n"))),
                    proptest::collection::vec(("[a-z\"{}]{0,4}", inner), 0..4).prop_map(|pairs| {
                        let members: Vec<String> =
                            pairs.iter().map(|(k, v)| format!("{} :\t{v}", serde_json::to_string(k).unwrap())).collect();
                        format!("{{{}}}", members.join(","))
                    }),
                ]
            })
        }

        proptest! {
            #[test]
            fn formatting_is_idempotent_and_keeps_the_document(text in document()) {
                // A re-indenter that respelled a token, or moved a key, would show here as a
                // second pass that changes something or a value that is no longer equal.
                let formatted = pretty(&text).unwrap();
                let minified = minify(&text).unwrap();
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                prop_assert_eq!(&serde_json::from_str::<serde_json::Value>(&formatted).unwrap(), &value);
                prop_assert_eq!(&pretty(&formatted).unwrap(), &formatted);
                prop_assert_eq!(&minify(&formatted).unwrap(), &minified);
                prop_assert_eq!(pretty(&minified).unwrap(), formatted);
            }
        }
    }
}
