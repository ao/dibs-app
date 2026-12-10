//! The ⌘K codecs (`actions::codec`): base64 and percent-encoding, both directions.
//!
//! Properties:
//! - encode → decode is the identity, for text and for arbitrary bytes;
//! - whatever decode accepts, it accepts consistently: encoding its output and decoding again
//!   returns the same bytes, and the byte count is what the significant characters can carry;
//! - decode accepts only what an encoder could have produced, give or take the leniencies the
//!   module names (whitespace, the URL-safe alphabet, missing padding, stray low bits) — and for a
//!   canonical input, re-encoding reproduces it exactly;
//! - the two percent-decoders in the app — `codec::decode_percent` (the verb) and the one
//!   `capture::classify::file_paths` uses on a `file://` clip — decode the same escapes the same way.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::codec::{
    decode_base64, decode_base64_to_bytes, decode_percent, encode_base64, encode_base64_bytes, encode_percent,
};
use dibs_lib::capture::classify::file_paths;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    bytes: Vec<u8>,
    text: String,
}

fuzz_target!(|input: Input| {
    // Round trips.
    let encoded = encode_base64_bytes(&input.bytes);
    assert_eq!(decode_base64_to_bytes(&encoded).unwrap(), input.bytes);
    assert_eq!(encoded.len(), input.bytes.len().div_ceil(3) * 4);
    assert_eq!(decode_base64(&encode_base64(&input.text)).unwrap(), input.text);
    let percent = encode_percent(&input.text);
    assert!(percent.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)));
    assert_eq!(decode_percent(&percent).unwrap(), input.text);

    // Whatever base64 decode accepts.
    let text = &input.text;
    if let Ok(decoded) = decode_base64_to_bytes(text) {
        let significant: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let body = significant.iter().take_while(|b| **b != b'=').count();
        assert!(significant[body..].iter().all(|b| *b == b'='), "padding before the end: {text:?}");
        assert!(significant.len() - body <= 2, "three padding characters: {text:?}");
        assert!(
            significant[..body]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"+/-_".contains(b)),
            "a character outside both alphabets: {text:?}"
        );
        assert_ne!(body % 4, 1, "a length no encoder produces: {text:?}");
        assert_eq!(decoded.len(), body * 3 / 4, "the wrong number of bytes for {text:?}");

        let again = encode_base64_bytes(&decoded);
        assert_eq!(decode_base64_to_bytes(&again).unwrap(), decoded);
        let canonical = !text.contains(['-', '_']) && significant.len() == text.len() && significant.len() % 4 == 0;
        if canonical && again.len() == text.len() {
            // Equal unless the input set bits the last group cannot carry, which decode ignores.
            let differs: Vec<usize> = (0..text.len()).filter(|i| text.as_bytes()[*i] != again.as_bytes()[*i]).collect();
            assert!(
                differs.iter().all(|i| *i >= text.len().saturating_sub(4)),
                "a canonical input re-encoded differently: {text:?} → {again:?}"
            );
        }
    }

    // Whatever percent decode accepts.
    if let Ok(decoded) = decode_percent(text) {
        assert_eq!(decode_percent(&encode_percent(&decoded)).unwrap(), decoded);
        // The capture path's decoder, on a single-line path it would read.
        if !text.contains(['\n', '\r']) && text.trim() == text && !text.is_empty() && !text.starts_with("localhost") {
            let paths = file_paths(&format!("file://{text}"));
            assert_eq!(paths, vec![decoded.clone()], "the two percent-decoders disagree about {text:?}");
        }
    }
});
