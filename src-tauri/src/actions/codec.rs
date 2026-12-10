//! Base64 and percent-encoding, hand-rolled.
//!
//! Hand-rolled for the reason `capture::classify::url_host` is: the whole job is
//! a table lookup and some bit shifting, and two crates in the version set to
//! avoid ~80 lines is a bad trade. What that costs is that the edge cases have
//! to be *decided* rather than inherited, so each one is named below and pinned
//! by a test.
//!
//! ## The four decisions
//!
//! 1. **Decoding is lenient about the alphabet, strict about the length.**
//!    Base64 arrives from the wild: MIME wraps at 76 columns, JWTs use the
//!    URL-safe alphabet and drop the padding. All of those decode. A length that
//!    is arithmetically impossible (`len % 4 == 1`) does not, because there is
//!    no input that could have produced it.
//! 2. **A malformed percent-escape is left verbatim, not rejected.** `100% done`
//!    is ordinary text, and a URL-decoder that failed on it would be unusable on
//!    anything but URLs. This is what browsers do.
//! 3. **`+` does not decode to a space.** That is `application/x-www-form-urlencoded`,
//!    not RFC 3986. A `+` in a path or a base64 payload is a literal plus, and
//!    guessing wrong silently corrupts data the user is about to paste.
//! 4. **Bytes that are not valid UTF-8 are an error, never `U+FFFD`.**
//!    `String::from_utf8_lossy` would hand back text that *looks* fine and is
//!    silently wrong. An error the user can see is strictly better than a
//!    replacement character they will not notice until it matters.
//!
//! No function here allocates on the error path with the input in it — the
//! privacy rule from `capture::filter` applies: a clipboard string may be a
//! credential, so it never reaches an error message.

use super::{ActionError, Result};

/// The standard alphabet (RFC 4648 §4). Used for encoding; decoding also accepts
/// the URL-safe substitutions.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `text`'s UTF-8 bytes as padded, standard-alphabet base64.
///
/// Padded and standard rather than URL-safe and bare, because the overwhelmingly
/// common reason to base64 something from a clipboard is to paste it into a
/// config file, a header, or a `data:` URL — all of which want the standard
/// form. `base64.decode` accepts either, so a round-trip is unaffected.
///
/// Not line-wrapped. 76-column wrapping is a MIME transport concern, and a
/// wrapped string pasted into JSON is a syntax error.
pub fn encode_base64(text: &str) -> String {
    encode_base64_bytes(text.as_bytes())
}

/// The same encoding over arbitrary bytes.
///
/// Split out because not everything base64 wraps is text: an image flavour read
/// back for a `data:` URL is bytes that are not valid UTF-8, so it cannot go
/// through [`encode_base64`] at all. [`decode_base64_to_bytes`] has been the
/// mirror of this from the start; this is the half that was missing.
pub fn encode_base64_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);

    for chunk in bytes.chunks(3) {
        // Pack up to three bytes into one 24-bit group, then read it back as
        // four 6-bit indices. Missing input bytes are zero, and the indices they
        // would have produced become '=' below.
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let group = (b0 << 16) | (b1 << 8) | b2;

        out.push(ALPHABET[(group >> 18 & 0x3F) as usize] as char);
        out.push(ALPHABET[(group >> 12 & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(group >> 6 & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(group & 0x3F) as usize] as char
        } else {
            '='
        });
    }

    out
}

/// The 6-bit value of one base64 character, or `None` if it is not one.
///
/// Accepts both alphabets: `-`/`_` (URL-safe, RFC 4648 §5) map to the same
/// values as `+`/`/`.
fn sextet(byte: u8) -> Option<u32> {
    Some(match byte {
        b'A'..=b'Z' => u32::from(byte - b'A'),
        b'a'..=b'z' => u32::from(byte - b'a') + 26,
        b'0'..=b'9' => u32::from(byte - b'0') + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    })
}

/// Decode base64 into text.
///
/// See the module docs for what is and is not accepted. The error messages name
/// the position or the class of problem and never the input.
pub fn decode_base64(input: &str) -> Result<String> {
    decode_base64_to_bytes(input).and_then(|bytes| {
        String::from_utf8(bytes).map_err(|e| {
            let at = e.utf8_error().valid_up_to();
            ActionError::Input(format!(
                "the base64 decoded successfully, but the {} bytes it produced are not valid UTF-8 \
                 (first bad byte at offset {at})",
                e.as_bytes().len()
            ))
        })
    })
}

/// The byte-level half of [`decode_base64`], separated so the UTF-8 rule can be
/// tested independently of the bit twiddling.
pub fn decode_base64_to_bytes(input: &str) -> Result<Vec<u8>> {
    // Whitespace is dropped, not rejected: MIME base64 is line-wrapped, and a
    // clip copied out of a certificate or an email header will have newlines in
    // it. Dropping it cannot create a valid decode from an invalid one, because
    // whitespace carries no bits.
    let significant: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();

    if significant.is_empty() {
        // Base64 of nothing is nothing. Not an error: it is the correct answer,
        // and erroring would make `decode(encode(""))` fail.
        return Ok(Vec::new());
    }

    // Padding, if present, is the only thing allowed at the end.
    let padding = significant.iter().rev().take_while(|b| **b == b'=').count();
    if padding > 2 {
        return Err(ActionError::Input(format!(
            "base64 cannot end with {padding} padding characters; at most two are possible"
        )));
    }
    let body = &significant[..significant.len() - padding];

    if let Some(pos) = body.iter().position(|b| *b == b'=') {
        return Err(ActionError::Input(format!(
            "base64 padding appears at offset {pos}, before the end of the data"
        )));
    }
    if let Some(pos) = body.iter().position(|b| sextet(*b).is_none()) {
        // The character class, not the character: a single character is not a
        // secret, but a message template that interpolates input is one edit
        // away from interpolating all of it.
        return Err(ActionError::Input(format!(
            "the character at offset {pos} is not part of any base64 alphabet"
        )));
    }
    if body.len() % 4 == 1 {
        // Four characters carry three bytes; one leftover character carries six
        // bits, which no whole number of bytes can have produced.
        return Err(ActionError::Input(format!(
            "{} base64 characters cannot encode a whole number of bytes",
            body.len()
        )));
    }

    let mut out = Vec::with_capacity(body.len() / 4 * 3);
    for chunk in body.chunks(4) {
        let mut group = 0u32;
        for (i, byte) in chunk.iter().enumerate() {
            group |= sextet(*byte).expect("the alphabet was checked above") << (18 - 6 * i);
        }
        // A 4-character chunk yields 3 bytes, 3 yields 2, 2 yields 1. The bits
        // of a truncated final group that no output byte covers are ignored
        // rather than required to be zero: real encoders emit canonical output,
        // and rejecting a JWT because its last group has a stray low bit would
        // be pedantry with a user-visible cost.
        for i in 0..chunk.len() - 1 {
            out.push((group >> (16 - 8 * i) & 0xFF) as u8);
        }
    }

    Ok(out)
}

/// Characters that never need escaping (RFC 3986 §2.3, "unreserved").
fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

/// Percent-encode `text` as a single URI *component*.
///
/// Component encoding, not URI encoding: everything outside the unreserved set
/// is escaped, including `/`, `?`, `&` and `=`. That is what "URL encode" means
/// when a human asks for it — they have a value they need to put *inside* a URL,
/// and an encoder that left `&` alone would produce a value that silently splits
/// into two parameters.
///
/// Non-ASCII is encoded as its UTF-8 bytes, so `café` becomes `caf%C3%A9`.
pub fn encode_percent(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        if is_unreserved(*byte) {
            out.push(*byte as char);
        } else {
            // Uppercase hex: RFC 3986 §2.1 says producers should use it, and it
            // makes encoded output stable enough to diff.
            out.push('%');
            out.push(
                char::from_digit(u32::from(byte >> 4), 16)
                    .unwrap()
                    .to_ascii_uppercase(),
            );
            out.push(
                char::from_digit(u32::from(byte & 0x0F), 16)
                    .unwrap()
                    .to_ascii_uppercase(),
            );
        }
    }
    out
}

/// Decode percent-escapes.
///
/// A malformed escape is passed through unchanged (see the module docs), so this
/// fails only when the decoded bytes are not valid UTF-8 — the one case with no
/// lossless answer.
pub fn decode_percent(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }

    String::from_utf8(out).map_err(|e| {
        let at = e.utf8_error().valid_up_to();
        ActionError::Input(format!(
            "the percent-escapes decode to bytes that are not valid UTF-8 \
             (first bad byte at offset {at}). Nothing was changed, because the \
             alternative is silently substituting replacement characters."
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── base64 encoding ──────────────────────────────────────────────────

    #[test]
    fn base64_matches_the_rfc_4648_test_vectors() {
        // The published vectors, so this is checked against the standard rather
        // than against itself. They also cover all three padding cases.
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(plain), encoded, "encoding {plain:?}");
            assert_eq!(
                decode_base64(encoded).unwrap(),
                plain,
                "decoding {encoded:?}"
            );
        }
    }

    #[test]
    fn base64_reaches_the_last_two_symbols_of_the_alphabet() {
        // The seven RFC vectors never emit `+` or `/`, so indices 62 and 63 —
        // the two the URL-safe alphabet substitutes, and therefore the two most
        // likely to be wrong — would otherwise be untested.
        //
        // U+FFFF is EF BF BF, whose sextets are 59, 59, 62, 63.
        assert_eq!(encode_base64("\u{FFFF}"), "77+/");
        assert_eq!(decode_base64("77+/").unwrap(), "\u{FFFF}");
        // And the same bytes through the URL-safe alphabet.
        assert_eq!(decode_base64("77-_").unwrap(), "\u{FFFF}");
    }

    #[test]
    fn base64_round_trips_unicode_including_astral_characters() {
        // Emoji are 4-byte UTF-8, so they exercise the case where character
        // count and byte count diverge most.
        for text in ["café", "日本語のテキスト", "🐦‍⬛ jackdaw", "a\u{0}b"] {
            let encoded = encode_base64(text);
            assert_eq!(decode_base64(&encoded).unwrap(), text, "{text}");
        }
    }

    #[test]
    fn base64_output_is_not_line_wrapped() {
        // A wrapped string pasted into JSON or a shell argument is a syntax
        // error, and MIME wrapping is a transport concern this is not part of.
        let encoded = encode_base64(&"x".repeat(1000));

        assert!(!encoded.contains('\n'));
        assert_eq!(encoded.len(), 1336); // ceil(1000/3) * 4
    }

    #[test]
    fn a_megabyte_encodes_and_decodes_without_quadratic_behaviour() {
        // Clips get large. This is a smoke test for the allocation strategy as
        // much as for correctness: `with_capacity` is sized from the input, so a
        // regression to repeated reallocation would show up as a timeout.
        let text = "jackdaw ".repeat(150_000);
        assert!(text.len() > 1_000_000);

        let encoded = encode_base64(&text);

        assert_eq!(encoded.len(), text.len().div_ceil(3) * 4);
        assert_eq!(decode_base64(&encoded).unwrap(), text);
    }

    // ── base64 decoding leniency ─────────────────────────────────────────

    #[test]
    fn base64_decoding_accepts_the_url_safe_alphabet() {
        // JWTs and anything from a query string use `-` and `_`. Refusing them
        // would make the action useless on exactly the payloads people paste.
        let standard = "+/+/";
        let url_safe = "-_-_";

        assert_eq!(
            decode_base64_to_bytes(url_safe).unwrap(),
            decode_base64_to_bytes(standard).unwrap()
        );
    }

    #[test]
    fn base64_decoding_accepts_missing_padding() {
        // The URL-safe form conventionally drops it, and `len % 4` still says
        // unambiguously how many bytes the last group carries.
        assert_eq!(decode_base64("Zg").unwrap(), "f");
        assert_eq!(decode_base64("Zm8").unwrap(), "fo");
        assert_eq!(decode_base64("Zm9vYg").unwrap(), "foob");
    }

    #[test]
    fn base64_decoding_ignores_line_wrapping_and_surrounding_whitespace() {
        // Certificates, email headers and `base64` (1) all wrap at 64 or 76
        // columns. Whitespace carries no bits, so dropping it cannot turn
        // invalid input into valid input.
        let wrapped = "  Zm9v\nYmFy \r\n";

        assert_eq!(decode_base64(wrapped).unwrap(), "foobar");
    }

    #[test]
    fn decoding_empty_input_produces_empty_output_rather_than_an_error() {
        // Otherwise `decode(encode(""))` fails, and an empty clip is a real
        // thing a user can select.
        assert_eq!(decode_base64("").unwrap(), "");
        assert_eq!(decode_base64("   \n ").unwrap(), "");
    }

    // ── base64 decoding strictness ───────────────────────────────────────

    #[test]
    fn a_single_leftover_base64_character_is_rejected() {
        // Six bits cannot be a whole number of bytes, so no encoder produced
        // this. Decoding it to nothing would silently discard data.
        let err = decode_base64("Zm9vY").expect_err("len % 4 == 1 is impossible");

        assert!(matches!(err, ActionError::Input(_)), "{err:?}");
        assert!(err.to_string().contains('5'), "{err}");
    }

    #[test]
    fn a_character_outside_every_base64_alphabet_is_rejected_with_its_position() {
        // The position is what makes the error actionable; the character itself
        // is deliberately not quoted.
        let err = decode_base64("Zm9v*mFy").expect_err("'*' is not base64");

        assert!(err.to_string().contains("offset 4"), "{err}");
        assert!(!err.to_string().contains('*'), "{err}");
    }

    #[test]
    fn padding_in_the_middle_is_rejected_rather_than_silently_truncating() {
        // A lenient decoder that stopped at the first `=` would return the first
        // half of the data and call it success.
        let err = decode_base64("Zm9v=mFy").expect_err("interior padding is invalid");

        assert!(err.to_string().contains("offset 4"), "{err}");
    }

    #[test]
    fn more_than_two_padding_characters_is_rejected() {
        let err = decode_base64("Zg===").expect_err("three pad characters is invalid");

        assert!(err.to_string().contains("at most two"), "{err}");
    }

    #[test]
    fn base64_that_decodes_to_non_utf8_bytes_is_an_error_not_replacement_characters() {
        // `//8=` is 0xFF 0xFF, which is not valid UTF-8. Lossy conversion would
        // hand back two U+FFFD and look like a successful decode.
        let err = decode_base64("//8=").expect_err("0xFFFF is not text");

        assert!(err.to_string().contains("not valid UTF-8"), "{err}");
        // The bytes are still reachable for a caller that wants them.
        assert_eq!(decode_base64_to_bytes("//8=").unwrap(), vec![0xFF, 0xFF]);
    }

    #[test]
    fn an_ordinary_english_word_is_not_treated_as_a_hard_failure() {
        // `capture::classify` deliberately does *not* classify short words as
        // base64, so this action mostly runs on things that really are base64.
        // But a user can still invoke it on anything, and the two outcomes must
        // both be explicable: either it decodes, or the error says why.
        let decoded = decode_base64("dGVzdA==");
        assert_eq!(decoded.unwrap(), "test");

        let err = decode_base64("Internationalization")
            .expect_err("valid alphabet, valid length, but not text");
        assert!(err.to_string().contains("not valid UTF-8"), "{err}");
    }

    // ── percent-encoding ─────────────────────────────────────────────────

    #[test]
    fn percent_encoding_escapes_everything_outside_the_unreserved_set() {
        // RFC 3986 §2.3. The reserved characters are the point: a value
        // containing `&` that is not escaped silently becomes two parameters.
        assert_eq!(
            encode_percent("a-z.A_Z~0"),
            "a-z.A_Z~0",
            "unreserved characters must pass through untouched"
        );
        assert_eq!(encode_percent("a b"), "a%20b");
        assert_eq!(encode_percent("a&b=c"), "a%26b%3Dc");
        assert_eq!(encode_percent("/path?q"), "%2Fpath%3Fq");
        assert_eq!(encode_percent("100%"), "100%25");
    }

    #[test]
    fn percent_encoding_uses_uppercase_hex() {
        // RFC 3986 §2.1 says producers should, and it makes output diffable.
        assert_eq!(encode_percent("~\u{7f}"), "~%7F");
        assert_eq!(encode_percent("é"), "%C3%A9");
    }

    #[test]
    fn percent_encoding_uses_utf8_bytes_for_non_ascii() {
        assert_eq!(encode_percent("café"), "caf%C3%A9");
        assert_eq!(encode_percent("🐦"), "%F0%9F%90%A6");
        assert_eq!(decode_percent(&encode_percent("🐦")).unwrap(), "🐦");
    }

    #[test]
    fn percent_decoding_round_trips_everything_the_encoder_produces() {
        for text in [
            "",
            "plain",
            "a b&c=d?e/f",
            "café ☕",
            "🐦‍⬛",
            "newline\nand\ttab",
            "%already%encoded%",
        ] {
            assert_eq!(
                decode_percent(&encode_percent(text)).unwrap(),
                text,
                "round trip failed for {text:?}"
            );
        }
    }

    #[test]
    fn a_plus_sign_decodes_to_a_plus_sign() {
        // `+` means space only in application/x-www-form-urlencoded. Treating it
        // as a space here would corrupt base64 payloads, C++ in a path, and any
        // URL with a literal plus — silently, in text about to be pasted.
        assert_eq!(decode_percent("a+b").unwrap(), "a+b");
        assert_eq!(decode_percent("C%2B%2B").unwrap(), "C++");
    }

    #[test]
    fn a_malformed_escape_is_left_verbatim_rather_than_failing() {
        // "100% done" and "50%-off" are ordinary text. A decoder that rejected
        // them would be unusable on anything but a well-formed URL, and a
        // clipboard action gets invoked on whatever is selected.
        for input in ["100% done", "%zz", "%", "%4", "ends with %", "%%20"] {
            let decoded = decode_percent(input)
                .unwrap_or_else(|e| panic!("{input:?} should pass through, got {e}"));
            // Only the well-formed escape inside `%%20` is decoded; the stray
            // `%` in front of it survives.
            let expected = if input == "%%20" { "% " } else { input };
            assert_eq!(decoded, expected, "{input:?}");
        }
    }

    #[test]
    fn percent_escapes_that_decode_to_invalid_utf8_are_an_error() {
        // `%FF` alone is not valid UTF-8. Substituting U+FFFD would produce text
        // that looks correct and is not, which is the failure mode this refuses.
        let err = decode_percent("caf%E9").expect_err("latin-1 é is not valid UTF-8");

        assert!(err.to_string().contains("not valid UTF-8"), "{err}");
        assert!(err.to_string().contains("Nothing was changed"), "{err}");
    }

    #[test]
    fn percent_decoding_is_case_insensitive_about_hex_digits() {
        // Real URLs contain both, and `%c3%a9` is as valid as `%C3%A9`.
        assert_eq!(decode_percent("%c3%a9").unwrap(), "é");
        assert_eq!(decode_percent("%C3%a9").unwrap(), "é");
    }

    #[test]
    fn a_null_byte_survives_both_codecs() {
        // Clipboard text can contain one, and a codec that truncated at NUL
        // would lose data in a way nothing visible would reveal.
        assert_eq!(
            decode_percent(&encode_percent("a\u{0}b")).unwrap(),
            "a\u{0}b"
        );
        assert_eq!(decode_base64(&encode_base64("a\u{0}b")).unwrap(), "a\u{0}b");
    }

    /// Properties over generated input, run by every `cargo test`. The `codec` fuzz target in
    /// `src-tauri/fuzz/` holds the same claims for as long as it is given.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn any_bytes_survive_base64_both_ways(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
                // The verb's contract: what was encoded decodes to exactly itself, at the length
                // four characters per three bytes says.
                let encoded = encode_base64_bytes(&bytes);
                prop_assert_eq!(encoded.len(), bytes.len().div_ceil(3) * 4);
                prop_assert_eq!(decode_base64_to_bytes(&encoded).unwrap(), bytes);
            }

            #[test]
            fn any_text_survives_percent_encoding_both_ways(text in any::<String>()) {
                let encoded = encode_percent(&text);
                prop_assert!(encoded.bytes().all(|b| is_unreserved(b) || b == b'%'));
                prop_assert_eq!(decode_percent(&encoded).unwrap(), text);
            }

            #[test]
            fn whatever_base64_decode_accepts_it_accepts_consistently(text in "[A-Za-z0-9+/_= \n-]{0,40}") {
                // Lenient, but never self-contradicting: what it decoded re-encodes and decodes to
                // the same bytes, and there are as many as the significant characters can carry.
                if let Ok(bytes) = decode_base64_to_bytes(&text) {
                    let body = text.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=').count();
                    prop_assert_eq!(bytes.len(), body * 3 / 4);
                    prop_assert_eq!(decode_base64_to_bytes(&encode_base64_bytes(&bytes)).unwrap(), bytes);
                }
            }
        }
    }
}
