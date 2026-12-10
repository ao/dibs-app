//! "Format JSON" and "Minify JSON" (`actions::json_fmt`), which re-indent a document token by
//! token so that key order, number spelling and escapes survive.
//!
//! Properties, for any input the grammar accepts — classification's own,
//! `capture::classify::validate_json`, which the verbs share:
//! - the output is JSON, and it means the same document (`serde_json::Value` equality, wherever a
//!   `Value` can hold it);
//! - formatting is idempotent, and so is minifying: `pretty(pretty(x)) = pretty(x)`;
//! - the two agree: `minify(pretty(x)) = minify(x)` and `pretty(minify(x)) = pretty(x)`;
//! - no scalar token is respelled: the minified text is the input with whitespace removed between
//!   tokens, so its length is the input's minus that whitespace;
//! - an input the grammar refuses is refused, never reformatted.
//!
//! The grammar, not `serde_json::Value`: RFC 8259 has no number range, so `1e400` is JSON and the
//! verbs copy it as written (stab-fix-capture 48969e3), where a `Value` refuses it as out of
//! range. Held to `Value` here, the target reported that decision as a crash on every such number.
//!
//! The input is used as is and also wrapped in an object and an array, because most of what the
//! fuzzer finds on its own is a bare scalar.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::json_fmt::{minify, pretty};
use dibs_lib::capture::classify::validate_json;

fn check(input: &str) {
    let grammatical = validate_json(input).is_ok();
    let (Ok(formatted), Ok(minified)) = (pretty(input), minify(input)) else {
        assert!(!grammatical, "valid JSON was refused: {input:?}");
        assert!(pretty(input).is_err() && minify(input).is_err(), "only one of the two refused {input:?}");
        return;
    };
    assert!(grammatical, "pretty accepted what the grammar refuses: {input:?}");
    assert!(validate_json(&formatted).is_ok() && validate_json(&minified).is_ok(), "the output is not JSON: {input:?}");

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(input) {
        assert_eq!(serde_json::from_str::<serde_json::Value>(&formatted).unwrap(), value, "{input:?}");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&minified).unwrap(), value, "{input:?}");
    }
    assert_eq!(pretty(&formatted).unwrap(), formatted, "formatting twice changed {input:?}");
    assert_eq!(minify(&minified).unwrap(), minified, "minifying twice changed {input:?}");
    assert_eq!(minify(&formatted).unwrap(), minified, "{input:?}");
    assert_eq!(pretty(&minified).unwrap(), formatted, "{input:?}");

    let whitespace_between_tokens = {
        let (mut n, mut in_string, mut escaped) = (0, false, false);
        for b in input.bytes() {
            match (in_string, escaped, b) {
                (true, true, _) => escaped = false,
                (true, false, b'\\') => escaped = true,
                (true, false, b'"') => in_string = false,
                (false, _, b'"') => in_string = true,
                (false, _, b' ' | b'\t' | b'\n' | b'\r') => n += 1,
                _ => {}
            }
        }
        n
    };
    assert_eq!(minified.len(), input.len() - whitespace_between_tokens, "a token was respelled: {input:?}");
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    check(text);
    check(&format!("{{\"k\": {text}}}"));
    check(&format!("[{text}, {text}]"));
});
