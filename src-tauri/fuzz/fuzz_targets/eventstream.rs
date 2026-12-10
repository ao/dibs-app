//! Amazon Bedrock's binary event stream (`ai::eventstream`), from arbitrary bytes, and the
//! ConverseStream parser over it (`ai::bedrock::BedrockParser`).
//!
//! Properties:
//! - the messages, the failure and the partial state do not depend on where the bytes were cut;
//! - a failure is terminal and releases the buffer;
//! - no message's payload is larger than the 1 MiB ceiling every framer here has;
//! - the Bedrock parser's events and its decode failure do not depend on the cuts either.
//!
//! The input's first byte says whether to repair the checksums first (`es_repair_checksums`): bit 0
//! the preludes', bit 1 the messages'. Without that the fuzzer would spend its whole budget failing
//! the prelude CRC and never reach the headers parser. The cuts are drawn from the bytes.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_fuzz::{cut_patterns, es_repair_checksums};
use dibs_lib::ai::bedrock::BedrockParser;
use dibs_lib::ai::eventstream::EventStreamDecoder;
use dibs_lib::ai::provider::ChunkParser;

fuzz_target!(|input: &[u8]| {
    // The first byte says which checksums to repair; the rest is the stream.
    let Some((flags, rest)) = input.split_first() else { return };
    let mut data = rest.to_vec();
    es_repair_checksums(&mut data, flags & 1 != 0, flags & 2 != 0);

    let mut whole = EventStreamDecoder::new();
    let at_once = whole.push(&data);
    if whole.failure().is_some() {
        assert!(!whole.has_partial(), "a failed stream still holds bytes");
    }
    for message in &at_once {
        assert!(message.payload.len() <= 1024 * 1024, "a payload past the ceiling");
    }
    let mut bedrock_whole = BedrockParser::new();
    let mut events_whole = bedrock_whole.push(&data);
    events_whole.extend(bedrock_whole.finish());

    for pieces in cut_patterns(&data) {
        let mut cut = EventStreamDecoder::new();
        let mut piecewise = Vec::new();
        for piece in &pieces {
            piecewise.extend(cut.push(piece));
        }
        assert_eq!(at_once, piecewise, "the messages depend on where the bytes were cut");
        assert_eq!(whole.failure(), cut.failure(), "the failure depends on the cuts");
        assert_eq!(whole.has_partial(), cut.has_partial(), "the partial state depends on the cuts");

        let mut bedrock_cut = BedrockParser::new();
        let mut events_cut = Vec::new();
        for piece in &pieces {
            events_cut.extend(bedrock_cut.push(piece));
        }
        events_cut.extend(bedrock_cut.finish());
        assert_eq!(events_whole, events_cut, "Bedrock's events depend on the cuts");
        assert_eq!(bedrock_whole.decode_failure(), bedrock_cut.decode_failure());
    }
    if whole.failure().is_some() {
        assert!(whole.push(&data).is_empty(), "a failed stream decoded more");
    }
});
