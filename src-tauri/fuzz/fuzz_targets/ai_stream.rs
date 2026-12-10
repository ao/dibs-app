//! The three HTTP-streaming parsers over arbitrary bytes: Anthropic's and OpenAI's SSE
//! (`provider::SseBuffer` under `AnthropicParser` and `OpenAiParser`, which also serves the
//! user-typed `compatible` endpoint), and Gemini's JSON-array stream (`JsonObjectScanner` under
//! `GeminiParser`).
//!
//! Properties:
//! - the frames, events and decode failures do not depend on where the bytes were cut;
//! - CRLF framing, and lone-CR framing, are LF framing (`SseBuffer::push`);
//! - a frame's `event` is one line and its `data` carries no carriage return.
//!
//! Raw bytes in, so a recorded stream is a seed; the cuts are drawn from the bytes (`cut_patterns`).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_fuzz::cut_patterns;
use dibs_lib::ai::anthropic::AnthropicParser;
use dibs_lib::ai::gemini::GeminiParser;
use dibs_lib::ai::openai::OpenAiParser;
use dibs_lib::ai::provider::{ChunkParser, SseBuffer, SseFrame, StreamEvent};

fn frames(pieces: &[&[u8]]) -> Vec<SseFrame> {
    let mut sse = SseBuffer::new();
    let mut out = Vec::new();
    for piece in pieces {
        out.extend(sse.push(piece));
    }
    out.extend(sse.finish());
    out
}

fn events<P: ChunkParser>(mut parser: P, pieces: &[&[u8]]) -> (Vec<StreamEvent>, Option<String>) {
    let mut out = Vec::new();
    for piece in pieces {
        out.extend(parser.push(piece));
    }
    out.extend(parser.finish());
    (out, parser.decode_failure())
}

fuzz_target!(|data: &[u8]| {
    let whole: &[&[u8]] = &[data];

    let at_once = frames(whole);
    for frame in &at_once {
        assert!(!frame.data.contains('\r'), "a carriage return survived framing");
        if let Some(event) = &frame.event {
            assert!(!event.contains('\n') && !event.contains('\r'), "an event name spans lines");
        }
    }
    // Rewriting the line endings means the same only where the input has none but LF: a `\r`
    // already there is a line break of its own.
    if !data.contains(&b'\r') {
        let crlf: Vec<u8> = data
            .iter()
            .flat_map(|b| if *b == b'\n' { vec![b'\r', b'\n'] } else { vec![*b] })
            .collect();
        assert_eq!(at_once, frames(&[&crlf]), "CRLF framing read differently from LF");
        let cr: Vec<u8> = data.iter().map(|b| if *b == b'\n' { b'\r' } else { *b }).collect();
        assert_eq!(at_once, frames(&[&cr]), "CR framing read differently from LF");
    }

    let anthropic = events(AnthropicParser::new(), whole);
    let openai = events(OpenAiParser::new(), whole);
    let gemini = events(GeminiParser::new(), whole);
    for pieces in cut_patterns(data) {
        assert_eq!(at_once, frames(&pieces), "SSE frames depend on the cuts");
        assert_eq!(anthropic, events(AnthropicParser::new(), &pieces), "Anthropic's events depend on the cuts");
        assert_eq!(openai, events(OpenAiParser::new(), &pieces), "OpenAI's events depend on the cuts");
        assert_eq!(gemini, events(GeminiParser::new(), &pieces), "Gemini's events depend on the cuts");
    }
});
