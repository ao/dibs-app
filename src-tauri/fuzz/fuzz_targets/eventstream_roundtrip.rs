//! The event stream decoder against an encoder written from the format's table
//! (`dibs_fuzz::es_frame`): any sequence of well-formed messages, with headers of all ten value
//! types, cut anywhere, decodes to exactly those messages — no failure, nothing left over.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_fuzz::{chunks, es_expected_headers, es_frame, es_headers, EsValue};
use dibs_lib::ai::eventstream::{EventStreamDecoder, Message};

#[derive(Debug, arbitrary::Arbitrary)]
struct Wire {
    headers: Vec<(String, EsValue)>,
    payload: Vec<u8>,
}

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    messages: Vec<Wire>,
    cuts: Vec<u16>,
}

fuzz_target!(|input: Input| {
    let mut bytes = Vec::new();
    let mut expected = Vec::new();
    for wire in &input.messages {
        bytes.extend(es_frame(&es_headers(&wire.headers), &wire.payload));
        expected.push(Message {
            headers: es_expected_headers(&wire.headers),
            payload: wire.payload.clone(),
        });
    }

    let mut decoder = EventStreamDecoder::new();
    let mut decoded = Vec::new();
    for piece in chunks(&bytes, &input.cuts) {
        decoded.extend(decoder.push(piece));
    }

    assert_eq!(decoder.failure(), None, "a well-formed stream was refused");
    assert!(!decoder.has_partial(), "a well-formed stream left bytes behind");
    assert_eq!(decoded, expected);
});
