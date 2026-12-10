//! `ai::apple::OnDeviceModel` over `swift/DibsNative/FoundationModels.swift`: start a
//! generation, pull its events, cancel it.
//!
//! The wire only (the module header in `mod.rs`): each method is one C call and the parse of what
//! came back. The provider (`ai::apple::Apple`) owns the decisions — the budget, the differ, the
//! heartbeat, the stall limit — and is tested against `ai::apple::fake`.
//!
//! **The handle is released exactly once.** [`MacStream::cancel`] is idempotent and `Drop` calls
//! it, so a stream the provider forgot to cancel — it never does; its guard cancels on every exit —
//! still leaves nothing generating, and nothing in the bridge's table.

use crate::ai::apple::{Availability, Failure, FailureKind, Generation, OnDeviceModel, OnDeviceStream, Piece, Reason};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

extern "C" {
    /// `FoundationModels.swift`. A handle above 0, or 0 with `{"failure","detail"}` in `error`
    /// (at most `error_capacity` bytes, no terminator).
    fn dibs_fm_start(request: *const u8, length: isize, error: *mut u8, error_capacity: isize) -> i64;
    /// The next event's JSON into `buffer`, waiting up to `wait_millis`; its length. Too small a
    /// buffer gets nothing, and the same event next time.
    fn dibs_fm_next(handle: i64, buffer: *mut u8, capacity: isize, wait_millis: i64) -> isize;
    /// Stop and forget `handle`. Idempotent.
    fn dibs_fm_cancel(handle: i64);
    /// How many tokens `text` is to the model (`tokenCount(for:)`, macOS 26.4 and later), or -1
    /// where it cannot be asked: an earlier macOS, the model unavailable, no answer within five
    /// seconds.
    fn dibs_fm_token_count(text: *const u8, length: isize) -> i64;
    /// 1 where `dibs_fm_token_count` can answer — macOS 26.4 and later — else 0. Never blocks.
    fn dibs_fm_counts_tokens() -> i32;
}

/// The most one event is believed to be. An event carries the text added since the last pull,
/// which the provider caps far below this (`provider::MAX_ANSWER_BYTES` is 4 MiB); past it the
/// bridge is broken, and is reported as broken rather than allocated.
const LONGEST_EVENT: usize = 16 * 1024 * 1024;

/// Apple's on-device model on this Mac.
pub struct MacOnDeviceModel;

impl OnDeviceModel for MacOnDeviceModel {
    fn availability(&self) -> Availability {
        match super::on_device_model_availability() {
            Ok(answer) => Availability::from_bridge(answer.available, answer.reason.as_deref()),
            Err(e) => Availability::Unavailable(Reason::Other(e)),
        }
    }

    fn start(&self, generation: &Generation) -> Result<Arc<dyn OnDeviceStream>, Failure> {
        let request = serde_json::json!({
            "instructions": generation.instructions,
            "prompt": generation.prompt,
            "maxResponseTokens": generation.max_response_tokens,
            "temperature": generation.temperature,
            "stream": generation.stream,
        })
        .to_string();
        let mut error = vec![0u8; 1024];
        // SAFETY: `request` is valid for `request.len()` readable bytes and `error` for
        // `error.len()` writable ones for the whole call; the Swift side reads and writes no more.
        let handle = unsafe {
            dibs_fm_start(request.as_ptr(), request.len() as isize, error.as_mut_ptr(), error.len() as isize)
        };
        if handle > 0 {
            return Ok(Arc::new(MacStream { handle, cancelled: AtomicBool::new(false) }));
        }
        let written = error.iter().rposition(|b| *b != 0).map_or(0, |last| last + 1);
        Err(start_failure(&error[..written]))
    }

    fn token_count(&self, text: &str) -> Option<usize> {
        // SAFETY: `text` is valid for `text.len()` readable bytes for the whole call, and only read.
        let count = unsafe { dibs_fm_token_count(text.as_ptr(), text.len() as isize) };
        usize::try_from(count).ok()
    }

    fn counts_tokens(&self) -> bool {
        // SAFETY: no arguments; an `#available` check on the Swift side.
        unsafe { dibs_fm_counts_tokens() == 1 }
    }
}

/// The failure a refused start wrote, or a broken-bridge one when it wrote nothing readable.
fn start_failure(json: &[u8]) -> Failure {
    #[derive(Deserialize)]
    struct Refused {
        failure: String,
        #[serde(default)]
        detail: String,
    }
    match serde_json::from_slice::<Refused>(json) {
        Ok(refused) => Failure::new(FailureKind::from_word(&refused.failure), refused.detail),
        Err(_) => Failure::new(FailureKind::Other, "the bridge refused the generation without saying why"),
    }
}

/// One generation under way at the bridge.
pub struct MacStream {
    handle: i64,
    cancelled: AtomicBool,
}

impl OnDeviceStream for MacStream {
    fn next(&self, wait: Duration) -> Piece {
        let mut buffer = vec![0u8; 16 * 1024];
        let mut wait_millis = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        // At most twice: once at the default size, once at the event's own length (which the
        // bridge keeps for the second call).
        for _ in 0..2 {
            // SAFETY: `buffer` is valid for `buffer.len()` writable bytes for the whole call, and
            // the Swift side writes at most `capacity` of them.
            let wanted = unsafe { dibs_fm_next(self.handle, buffer.as_mut_ptr(), buffer.len() as isize, wait_millis) };
            let Some(wanted) = usize::try_from(wanted).ok().filter(|&n| n <= LONGEST_EVENT) else {
                return Piece::Failed(Failure::new(FailureKind::Other, format!("the bridge returned an impossible length ({wanted})")));
            };
            if wanted <= buffer.len() {
                return parse(&buffer[..wanted]);
            }
            buffer.resize(wanted, 0);
            wait_millis = 0;
        }
        Piece::Failed(Failure::new(FailureKind::Other, "the bridge's event kept growing"))
    }

    fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            // SAFETY: a plain integer handle; the Swift side ignores one it does not know.
            unsafe { dibs_fm_cancel(self.handle) };
        }
    }
}

impl Drop for MacStream {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// One event, as `DibsGeneration.next` writes it.
fn parse(json: &[u8]) -> Piece {
    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    enum Event {
        Pending,
        Snapshot { base: usize, text: String },
        Done,
        Failed {
            failure: String,
            #[serde(default)]
            detail: String,
        },
    }
    match serde_json::from_slice::<Event>(json) {
        Ok(Event::Pending) => Piece::Pending,
        Ok(Event::Snapshot { base, text }) => Piece::Snapshot { base, text },
        Ok(Event::Done) => Piece::Done,
        Ok(Event::Failed { failure, detail }) => Piece::Failed(Failure::new(FailureKind::from_word(&failure), detail)),
        Err(e) => Piece::Failed(Failure::new(FailureKind::Other, format!("the bridge's event did not parse: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_the_swift_side_writes_parses() {
        assert_eq!(parse(br#"{"kind":"pending"}"#), Piece::Pending);
        assert_eq!(parse(br#"{"kind":"snapshot","base":3,"text":"lo"}"#), Piece::Snapshot { base: 3, text: "lo".into() });
        assert_eq!(parse(br#"{"kind":"done"}"#), Piece::Done);
        assert_eq!(
            parse(br#"{"kind":"failed","failure":"guardrailViolation","detail":"x"}"#),
            Piece::Failed(Failure::new(FailureKind::Guardrail, "x"))
        );
        assert!(matches!(parse(b"garbage"), Piece::Failed(Failure { kind: FailureKind::Other, .. })));
        // JSONSerialization escapes `/`; serde reads it back.
        assert_eq!(parse(br#"{"kind":"snapshot","base":0,"text":"a\/b"}"#), Piece::Snapshot { base: 0, text: "a/b".into() });
    }

    #[test]
    fn a_refused_start_says_why_in_apples_word() {
        assert_eq!(
            start_failure(br#"{"failure":"unavailable","detail":"appleIntelligenceNotEnabled"}"#),
            Failure::new(FailureKind::Unavailable, "appleIntelligenceNotEnabled")
        );
        assert_eq!(start_failure(b"").kind, FailureKind::Other);
    }

    #[test]
    fn the_real_bridge_starts_a_generation_or_says_why_not() {
        // Runs the real Swift on whatever Mac runs the tests. With Apple Intelligence on it
        // generates and is cancelled; off — this Mac's state on 2026-10-28 — the start is refused
        // in Apple's own words, which is the "off" path the owner asked to see for real.
        let model = MacOnDeviceModel;
        let availability = model.availability();
        println!("availability: {availability:?} [{}]", std::env::consts::ARCH);
        let generation = Generation {
            instructions: "Answer in one word.".into(),
            prompt: "What colour is the sky on a clear day?".into(),
            max_response_tokens: Some(16),
            temperature: None,
            stream: true,
        };
        match model.start(&generation) {
            Ok(stream) => {
                assert!(availability.is_available(), "a stream started while unavailable");
                let mut text = String::new();
                for _ in 0..400 {
                    match stream.next(Duration::from_millis(250)) {
                        Piece::Snapshot { base, text: more } => {
                            text.truncate(base);
                            text.push_str(&more);
                        }
                        Piece::Done => break,
                        Piece::Failed(failure) => panic!("{failure:?}"),
                        Piece::Pending => {}
                    }
                }
                println!("answer: {text:?}");
                stream.cancel();
                stream.cancel();
            }
            Err(failure) => {
                let reason = availability.reason().expect("refused while available").clone();
                println!("refused: {failure:?} — {}", reason.objection());
                assert_eq!(failure.kind, FailureKind::Unavailable);
                assert_eq!(Reason::from_word(&failure.detail), reason);
            }
        }
    }

    #[test]
    fn the_real_bridge_counts_tokens_or_says_it_cannot() {
        // macOS 26.4's `tokenCount(for:)`, through the weak-linked framework: a count where the
        // model is available on 26.4 or later, and -1 (None) everywhere else — this Mac, with Apple
        // Intelligence off, on 2026-10-29.
        let model = MacOnDeviceModel;
        let count = model.token_count("The quick brown fox jumps over the lazy dog.");
        println!("token count: {count:?} [{}] {:?}", std::env::consts::ARCH, model.availability());
        if !model.availability().is_available() {
            assert_eq!(count, None, "no count from a model that is not there");
        } else if let Some(count) = count {
            assert!((5..=40).contains(&count), "nine words are not {count} tokens");
        }
    }

    #[test]
    #[ignore = "starts Apple's model for real; run on a Mac with Apple Intelligence on"]
    fn a_real_answer_streams_and_a_cancel_stops_it() {
        let model = MacOnDeviceModel;
        let stream = model
            .start(&Generation {
                instructions: "Be brief.".into(),
                prompt: "Count from one to fifty in words.".into(),
                max_response_tokens: Some(400),
                temperature: None,
                stream: true,
            })
            .expect("Apple Intelligence is on");
        let mut snapshots = 0;
        while snapshots < 3 {
            if let Piece::Snapshot { .. } = stream.next(Duration::from_millis(500)) {
                snapshots += 1;
            }
        }
        stream.cancel();
        let after = stream.next(Duration::from_millis(500));
        assert!(matches!(after, Piece::Failed(Failure { kind: FailureKind::Cancelled, .. })), "{after:?}");
    }
}
