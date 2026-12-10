//! `translate::Translator` over `swift/DibsNative/Translation.swift`: detect a text's language,
//! ask whether a pair can be translated here, translate it.
//!
//! The wire only (the module header in `mod.rs`); `translate::route` decides when to use it.

use crate::translate::{Pair, Translator};
use serde::Deserialize;

extern "C" {
    fn dibs_translate_detect(text: *const u8, length: isize, buffer: *mut u8, capacity: isize) -> isize;
    fn dibs_translate_pair(source: *const u8, source_length: isize, target: *const u8, target_length: isize) -> i32;
    fn dibs_translate_run(request: *const u8, length: isize, buffer: *mut u8, capacity: isize) -> isize;
}

/// The most a translation result is believed to be: a source is capped at
/// `ai::presets::MAX_SOURCE_CHARS`, and no language is sixteen times longer than another.
const LONGEST_RESULT: usize = 16 * 1024 * 1024;

/// How long one translation may take before it is given up — and cancelled at the framework.
const TIMEOUT_SECONDS: u32 = 30;

/// Apple's Translation framework on this Mac.
pub struct MacTranslator;

impl Translator for MacTranslator {
    fn detect(&self, text: &str) -> Option<String> {
        let mut buffer = [0u8; 64];
        // SAFETY: `text` is valid for `text.len()` readable bytes and `buffer` for its length in
        // writable ones for the whole call; the Swift side reads and writes no more.
        let length = unsafe { dibs_translate_detect(text.as_ptr(), text.len() as isize, buffer.as_mut_ptr(), buffer.len() as isize) };
        let length = usize::try_from(length).ok().filter(|&n| n > 0 && n <= buffer.len())?;
        std::str::from_utf8(&buffer[..length]).ok().map(str::to_owned)
    }

    fn pair(&self, source: &str, target: &str) -> Pair {
        // SAFETY: both strings are valid for their lengths for the whole call, and only read.
        let answer = unsafe { dibs_translate_pair(source.as_ptr(), source.len() as isize, target.as_ptr(), target.len() as isize) };
        pair_from(answer)
    }

    fn translate(&self, text: &str, source: &str, target: &str) -> Result<String, String> {
        let request = serde_json::json!({
            "text": text,
            "source": source,
            "target": target,
            "timeoutSeconds": TIMEOUT_SECONDS,
        })
        .to_string();
        // A result longer than the buffer is asked for again at its own length — which runs the
        // whole translation a second time — so the first buffer is made big enough not to need it.
        let mut buffer = vec![0u8; first_buffer(text.len())];
        for _ in 0..2 {
            // SAFETY: as in `detect`.
            let wanted = unsafe { dibs_translate_run(request.as_ptr(), request.len() as isize, buffer.as_mut_ptr(), buffer.len() as isize) };
            let wanted = usize::try_from(wanted)
                .ok()
                .filter(|&n| n <= LONGEST_RESULT)
                .ok_or_else(|| format!("the translation bridge returned an impossible length ({wanted})"))?;
            if wanted <= buffer.len() {
                return result(&buffer[..wanted]);
            }
            buffer.resize(wanted, 0);
        }
        Err("the translation kept growing".into())
    }
}

/// The first buffer a translation is read into, for a source of `source_bytes`: eight times it.
/// English into Hindi or Japanese is three bytes a character where the source had one, a longer
/// text in characters too, and then JSON's escapes — about five times; four, which this was, sent
/// such a text through the translator twice (a nit of the 0.3.0 bug hunt).
fn first_buffer(source_bytes: usize) -> usize {
    source_bytes.saturating_mul(8).max(16 * 1024)
}

/// `Translation.swift`'s answer to a pair, as a [`Pair`].
fn pair_from(answer: i32) -> Pair {
    match answer {
        0 => Pair::Installed,
        1 => Pair::NotInstalled,
        3 => Pair::NoTranslation("osTooOld".into()),
        4 => Pair::NoTranslation("notBuilt".into()),
        5 => Pair::NoTranslation("unanswered".into()),
        _ => Pair::Unsupported,
    }
}

/// A run's answer: the translation, or the framework's words for why there is none.
fn result(json: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Answer {
        text: Option<String>,
        error: Option<String>,
        kind: Option<String>,
    }
    let answer: Answer = serde_json::from_slice(json).map_err(|e| format!("the translation did not parse: {e}"))?;
    match (answer.text, answer.error) {
        (Some(text), _) => Ok(text),
        (None, Some(error)) => Err(match answer.kind.as_deref() {
            Some("notInstalled") => format!(
                "A language for this isn't downloaded. Download it in System Settings › General › Language & Region › \
                 Translation Languages. ({error})"
            ),
            _ => format!("Translation could not finish: {error}"),
        }),
        (None, None) => Err("Translation said nothing.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_answer_the_swift_side_gives_reads_as_a_pair_or_a_result() {
        assert_eq!(pair_from(0), Pair::Installed);
        assert_eq!(pair_from(1), Pair::NotInstalled);
        assert_eq!(pair_from(2), Pair::Unsupported);
        assert_eq!(pair_from(3), Pair::NoTranslation("osTooOld".into()));
        assert_eq!(pair_from(4), Pair::NoTranslation("notBuilt".into()));
        assert_eq!(pair_from(5), Pair::NoTranslation("unanswered".into()));
        assert_eq!(result(br#"{"text":"Hello"}"#), Ok("Hello".into()));
        assert!(result(br#"{"error":"x","kind":"notInstalled"}"#).unwrap_err().contains("Translation Languages"));
        assert!(result(b"nope").is_err());
    }

    #[test]
    fn the_first_buffer_holds_a_translation_into_a_wider_script_without_a_second_run() {
        // English into Devanagari: each ASCII byte becomes about 1.2 characters of three bytes,
        // and JSON escapes a quote or a newline into two.
        let english = "The quick \"brown\" fox jumps over the lazy dog.\n".repeat(400);
        let worst = english.len() * 3 * 12 / 10 + english.matches(['"', '\n']).count();
        assert!(first_buffer(english.len()) >= worst + worst / 4, "{} for {worst}", first_buffer(english.len()));
        assert!(first_buffer(0) >= 16 * 1024, "room for a short answer and its error");
        assert_eq!(first_buffer(usize::MAX), usize::MAX, "never overflows");
    }

    #[test]
    fn the_real_recogniser_tells_french_from_english() {
        // The real Swift: NaturalLanguage, on any macOS.
        let translator = MacTranslator;
        assert_eq!(translator.detect("Bonjour tout le monde, comment allez-vous aujourd'hui ?").as_deref(), Some("fr"));
        assert_eq!(translator.detect("The quick brown fox jumps over the lazy dog.").as_deref(), Some("en"));
        assert_eq!(translator.detect(""), None);
    }

    /// Ignored in `cargo test` for a measured reason: `LanguageAvailability` and
    /// `TranslationSession` finish their work on the main queue, which a test binary's main thread
    /// — parked waiting for the tests — never runs, so every call waits out its deadline (seen
    /// 2026-10-28: ten seconds, then "unanswered"). In the app the main thread runs AppKit's loop,
    /// and every caller here is off it (`ask_verb` is an async command, the translation a thread
    /// of its own). `scripts/probes/on-device-bridge.swift` makes the same calls with the main queue
    /// running.
    #[test]
    #[ignore = "Translation finishes on the main queue, which a test binary does not run"]
    fn the_real_framework_answers_about_a_pair() {
        let translator = MacTranslator;
        let pair = translator.pair("fr", "en");
        println!("fr → en on this Mac: {pair:?} [{}]", std::env::consts::ARCH);
        if pair == Pair::Installed {
            let translated = translator.translate("Bonjour", "fr", "en").expect("an installed pair translates");
            assert!(!translated.trim().is_empty());
        }
    }
}
