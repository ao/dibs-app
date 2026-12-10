//! Fitting a question into Apple's on-device model, which reads about 4,096 tokens at once —
//! instructions, prompt and answer together (`SystemLanguageModel.contextSize`, which is 4,096
//! on every macOS before 26.4 and the value Apple documents).
//!
//! A cloud model's window is a hundred times that, so nothing upstream of this file ever had to
//! choose what to leave out. Here something must be, and the choice is made in Rust, before the
//! request crosses the bridge, rather than discovered as `exceededContextWindowSize` after it:
//!
//! 1. **The answer's room first** ([`response_tokens`]): a question with no room left to answer
//!    in is not worth sending.
//! 2. **The instructions** — Dibs's compact prompt (`system_prompt::build_compact`) or a verb's
//!    — capped at [`MAX_INSTRUCTION_TOKENS`], so an About me cannot crowd out the question.
//! 3. **The latest turn**: the question whole if it can be, then as much of what is attached to
//!    it as fits, cut at the end with a marker the model can read.
//! 4. **Earlier turns**, newest first, each capped, while they fit.
//!
//! Tokens are *estimated* ([`estimate_tokens`]): the real count needs macOS 26.4's
//! `tokenCount(for:)` and a round trip into the model. The estimate leans high for every script —
//! three ASCII characters a token where English averages about four, a CJK character two, and any
//! other character by its UTF-8 length: one for Latin, Greek, Cyrillic, Arabic and Hebrew, two for
//! Devanagari, Thai and the other three-byte scripts, three for an emoji — so the fit is
//! conservative, and [`SAFETY_TOKENS`] covers the chat template the framework adds. The property
//! tests below hold the one promise that matters: whatever goes in, what comes out is within
//! [`CONTEXT_TOKENS`] by this estimate.
//!
//! A one-key verb's request (`CompletionRequest::bare`) is fitted by [`fit_bare`]: its answer is
//! as long as its text, so it may take more of the window ([`MAX_BARE_RESPONSE_TOKENS`]), and a
//! cut is made *inside* the text's markers with no marker of its own — a rewrite would copy
//! "[… cut to fit …]" into the text ↵ pastes.

use crate::ai::provider::{Message, Role};

/// Apple's documented context size for the on-device model.
pub const CONTEXT_TOKENS: usize = 4096;

/// Kept free for what the framework wraps around the text — role markers, the template — and for
/// the estimate being a little low on text it has never seen.
pub const SAFETY_TOKENS: usize = 192;

/// The most of the window the instructions may take.
pub const MAX_INSTRUCTION_TOKENS: usize = 640;

/// The answer's room, whatever the caller asked for: at least enough for a paragraph, and at most
/// a little over a third of the window, so the question keeps most of it.
pub const MIN_RESPONSE_TOKENS: usize = 256;
pub const MAX_RESPONSE_TOKENS: usize = 1536;

/// A verb's answer's most: a rewrite or a translation is as long as its text, and the text a verb
/// is capped to on this model (`ipc::commands::ON_DEVICE_VERB_TOKENS`, 1,300) still fits beside it,
/// with its instructions, inside the window.
pub const MAX_BARE_RESPONSE_TOKENS: usize = 2300;

/// The most one earlier turn may take, so a long answer from three questions ago cannot crowd out
/// the two since.
pub const MAX_EARLIER_TURN_TOKENS: usize = 400;

/// What the model reads where text was cut.
pub const CUT_MARKER: &str = "\n[… cut to fit Apple's on-device model]";

/// How many tokens `text` is taken to cost. Leans high; see the module comment.
pub fn estimate_tokens(text: &str) -> usize {
    let (ascii, wider) = weigh(text.chars());
    ascii.div_ceil(3) + wider
}

/// The ASCII characters, and the weight of the rest ([`weight`]).
fn weigh(chars: impl Iterator<Item = char>) -> (usize, usize) {
    chars.fold((0, 0), |(ascii, wider), c| if c.is_ascii() { (ascii + 1, wider) } else { (ascii, wider + weight(c)) })
}

/// What a character that is not ASCII is taken to cost: two for a CJK one, and otherwise one less
/// than its UTF-8 length — one for Latin, Greek, Cyrillic, Arabic or Hebrew, two for Devanagari,
/// Thai and the other three-byte scripts, three for an emoji. A tokenizer that has not learnt a
/// script falls back to its bytes, so the length is the honest upper side to lean on.
fn weight(c: char) -> usize {
    if is_wide(c) {
        2
    } else {
        c.len_utf8() - 1
    }
}

/// Han, kana, Hangul and the CJK punctuation and compatibility blocks — scripts whose characters
/// are a token each or more.
fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// The answer's room for a request that asked for `requested` tokens.
pub fn response_tokens(requested: u32) -> usize {
    (requested as usize).clamp(MIN_RESPONSE_TOKENS, MAX_RESPONSE_TOKENS)
}

/// The longest prefix of `text` that, with `marker` after it when it is cut, is within `max`
/// tokens — and whether it was cut. Never splits a character. `None` when not even the marker fits.
fn clip_to(text: &str, max: usize, marker: &str) -> (String, bool) {
    if estimate_tokens(text) <= max {
        return (text.to_owned(), false);
    }
    let room = max.saturating_sub(estimate_tokens(marker));
    // The estimate of a prefix only grows with it, so the first character that would overrun
    // the room ends it.
    let mut end = 0;
    let (mut ascii, mut wider) = (0usize, 0usize);
    for (at, c) in text.char_indices() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            wider += weight(c);
        }
        if ascii.div_ceil(3) + wider > room {
            break;
        }
        end = at + c.len_utf8();
    }
    if room == 0 || max < estimate_tokens(marker) {
        return (String::new(), true);
    }
    let mut out = text[..end].trim_end().to_owned();
    out.push_str(marker);
    (out, true)
}

/// The longest prefix of `text` within `max` tokens, at a character boundary, and whether it is
/// less than the whole — for a caller that caps its own text before it is fitted (a verb, whose
/// model must not see a cut marker it would then rewrite).
pub fn prefix_within(text: &str, max: usize) -> (&str, bool) {
    if estimate_tokens(text) <= max {
        return (text, false);
    }
    let (mut ascii, mut wider, mut end) = (0usize, 0usize, 0usize);
    for (at, c) in text.char_indices() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            wider += weight(c);
        }
        if ascii.div_ceil(3) + wider > max {
            break;
        }
        end = at + c.len_utf8();
    }
    (&text[..end], true)
}

/// A question, fitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fitted {
    /// FoundationModels' `instructions`.
    pub instructions: String,
    /// The prompt: earlier turns, then the latest.
    pub prompt: String,
    /// `GenerationOptions.maximumResponseTokens`.
    pub response_tokens: usize,
    /// Earlier turns left out because they did not fit.
    pub dropped_turns: usize,
    /// Something was cut short — the instructions, the latest turn or an earlier one.
    pub cut: bool,
    /// What of it, for the card that says so (`apple::fit_card`).
    pub cuts: Cuts,
}

/// What [`fit`] cut short, part by part. `Fitted::cut` is any of these, or an earlier turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cuts {
    pub instructions: bool,
    /// The question itself — or, for a verb, its text.
    pub question: bool,
    /// What rides along with the question: `Context…`, `Attached …`.
    pub attached: bool,
}

impl Fitted {
    /// The whole request as the estimate counts it, answer room and margin included.
    pub fn total_tokens(&self) -> usize {
        estimate_tokens(&self.instructions) + estimate_tokens(&self.prompt) + self.response_tokens + SAFETY_TOKENS
    }
}

/// Fit `system` and `dialogue` (oldest first, the last being the question) into the window.
/// `scale` below 1 fits into that fraction of the room — the provider's one retry after the model
/// says the estimate was still too low.
pub fn fit(system: Option<&str>, dialogue: &[Message], requested_max_tokens: u32, scale: f64) -> Fitted {
    fit_with(system, dialogue, requested_max_tokens, scale, false)
}

/// [`fit`] for a one-key verb's request: more room for the answer, and a cut inside the text's
/// markers with no marker added (the module comment).
pub fn fit_bare(system: Option<&str>, dialogue: &[Message], requested_max_tokens: u32, scale: f64) -> Fitted {
    fit_with(system, dialogue, requested_max_tokens, scale, true)
}

fn fit_with(system: Option<&str>, dialogue: &[Message], requested_max_tokens: u32, scale: f64, bare: bool) -> Fitted {
    let response_tokens = if bare {
        (requested_max_tokens as usize).clamp(MIN_RESPONSE_TOKENS, MAX_BARE_RESPONSE_TOKENS)
    } else {
        response_tokens(requested_max_tokens)
    };
    let scale = if scale.is_finite() { scale.clamp(0.1, 1.0) } else { 1.0 };
    let room = ((CONTEXT_TOKENS - SAFETY_TOKENS - response_tokens) as f64 * scale) as usize;

    let mut cut = false;
    let mut cuts = Cuts::default();
    let (instructions, clipped) = clip_to(system.unwrap_or_default().trim(), MAX_INSTRUCTION_TOKENS.min(room / 3), CUT_MARKER);
    cut |= clipped;
    cuts.instructions = clipped;
    let mut left = room.saturating_sub(estimate_tokens(&instructions));

    let Some((latest, earlier)) = dialogue.split_last() else {
        return Fitted { instructions, prompt: String::new(), response_tokens, dropped_turns: 0, cut, cuts };
    };

    // The latest turn: its question whole if it can be, then what rides along with it. A verb's
    // text is its question, and is cut inside its markers.
    let content = latest.content.trim();
    let latest_text = if bare {
        let (text, clipped) = clip_framed(content, left);
        cut |= clipped;
        cuts.question = clipped;
        text
    } else {
        let question = question_of(content);
        let rest = &content[question.len()..];
        let (question, clipped) = clip_to(question, left, CUT_MARKER);
        cut |= clipped;
        cuts.question = clipped;
        left = left.saturating_sub(estimate_tokens(&question));
        let rest = if rest.trim().is_empty() || left == 0 {
            cut |= !rest.trim().is_empty();
            cuts.attached = !rest.trim().is_empty();
            String::new()
        } else {
            let (rest, clipped) = clip_to(rest, left, CUT_MARKER);
            cut |= clipped;
            cuts.attached = clipped;
            rest
        };
        format!("{question}{rest}")
    };

    // Earlier turns, newest first, while they fit — each capped so one long answer cannot take
    // the room of the turns after it.
    const EARLIER: &str = "Earlier in this conversation:\n";
    const NOW: &str = "\n\nNow:\n";
    let mut kept: Vec<String> = Vec::new();
    let mut budget = estimate_tokens(&latest_text);
    let frame = estimate_tokens(EARLIER) + estimate_tokens(NOW);
    let limit = room.saturating_sub(estimate_tokens(&instructions));
    let mut older = earlier.iter().rev().filter(|turn| !turn.content.trim().is_empty());
    for turn in older.by_ref() {
        let who = match turn.role {
            Role::Assistant => "Assistant: ",
            _ => "User: ",
        };
        let (text, clipped) = clip_to(turn.content.trim(), MAX_EARLIER_TURN_TOKENS, CUT_MARKER);
        let line = format!("{who}{text}\n");
        // Parts are estimated apart, which can only over-count the whole they are joined into.
        let cost = estimate_tokens(&line) + if kept.is_empty() { frame } else { 0 };
        if budget + cost > limit {
            // Once one turn does not fit, no older one is kept above it: a gap in the middle of
            // a thread reads as the model forgetting, not as a thread cut short.
            kept.reverse();
            let dropped_turns = 1 + older.count();
            return finish(Fitted { instructions, prompt: assemble(kept, latest_text), response_tokens, dropped_turns, cut, cuts }, bare);
        }
        cut |= clipped;
        budget += cost;
        kept.push(line);
    }
    kept.reverse();
    finish(Fitted { instructions, prompt: assemble(kept, latest_text), response_tokens, dropped_turns: 0, cut, cuts }, bare)
}

/// The prompt: what was kept of earlier turns, then the latest.
fn assemble(kept: Vec<String>, latest_text: String) -> String {
    const EARLIER: &str = "Earlier in this conversation:\n";
    const NOW: &str = "\n\nNow:\n";
    if kept.is_empty() {
        latest_text
    } else {
        format!("{EARLIER}{}{NOW}{latest_text}", kept.concat().trim_end())
    }
}

/// The request held to the window as a whole.
fn finish(mut fitted: Fitted, bare: bool) -> Fitted {
    // A net under the arithmetic above: parts are estimated apart, and a whole is never estimated
    // higher than its parts, but the promise is about the whole — so the whole is what is checked.
    while fitted.total_tokens() > CONTEXT_TOKENS {
        let over = fitted.total_tokens() - CONTEXT_TOKENS;
        let target = estimate_tokens(&fitted.prompt).saturating_sub(over + 1);
        let (prompt, _) = if bare { clip_framed(&fitted.prompt, target) } else { clip_to(&fitted.prompt, target, CUT_MARKER) };
        // A verb's markers are never cut, so its prompt stops shrinking at them.
        let stuck = prompt == fitted.prompt;
        fitted.prompt = prompt;
        fitted.cut = true;
        // The end of the prompt is the end of the latest turn: what rode along with it, if
        // anything did and was already cut, else its question (a verb's text).
        fitted.cuts.question |= bare || !fitted.cuts.attached;
        if fitted.prompt.is_empty() || stuck {
            break;
        }
    }
    fitted
}

/// A verb's framed text (`presets::prompt`) cut to `max` tokens inside its markers, with nothing
/// added, and whether it was cut. Text that is not framed is cut from its end, unmarked.
fn clip_framed(text: &str, max: usize) -> (String, bool) {
    use crate::ai::presets::{FRAME_CLOSE, FRAME_OPEN};
    if estimate_tokens(text) <= max {
        return (text.to_owned(), false);
    }
    let Some(inner) = text.strip_prefix(FRAME_OPEN).and_then(|rest| rest.strip_suffix(FRAME_CLOSE)) else {
        return clip_to(text, max, "");
    };
    let frame = estimate_tokens(FRAME_OPEN) + estimate_tokens(FRAME_CLOSE);
    let (kept, _) = prefix_within(inner, max.saturating_sub(frame));
    (format!("{FRAME_OPEN}{}{FRAME_CLOSE}", kept.trim_end()), true)
}

/// The question in a user turn, without what rides along with it. The webview composes a turn
/// as the question, a blank line, then `Context…` or `Attached …` blocks (`ask/context.ts`,
/// `ask/attachments.ts`); the pre-send look-ups add `Worked out…` and `Looked up…` blocks.
pub fn question_of(content: &str) -> &str {
    let mut end = content.len();
    for marker in ["\n\nContext", "\n\nAttached ", "\n\nWorked out on this Mac", "\n\nLooked up on this Mac"] {
        if let Some(at) = content.find(marker) {
            end = end.min(at);
        }
    }
    content[..end].trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        Message::user(text)
    }

    #[test]
    fn english_is_estimated_high_and_cjk_higher() {
        // About four characters a token for English; the estimate says three, so it errs high.
        let english = "The quick brown fox jumps over the lazy dog. ".repeat(10);
        assert!(estimate_tokens(&english) * 3 >= english.len(), "{}", estimate_tokens(&english));
        // A CJK character is often one token or more: two each.
        assert_eq!(estimate_tokens("日本語"), 6);
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("ab"), 1, "a partial token still costs one");
    }

    #[test]
    fn scripts_whose_characters_cost_more_than_a_token_are_estimated_high_too() {
        // The bug hunt's #12: Devanagari, Thai and emoji were counted one a code point, which a
        // tokenizer often exceeds — the estimate is promised to lean high, for every script.
        for text in ["नमस्ते दुनिया", "สวัสดีครับ", "ممنون"] {
            let points = text.chars().filter(|c| !c.is_ascii()).count();
            assert!(estimate_tokens(text) >= points, "{text}: {} for {points} code points", estimate_tokens(text));
        }
        for text in ["नमस्ते", "สวัสดี"] {
            assert!(estimate_tokens(text) >= 2 * text.chars().count(), "{text}: {}", estimate_tokens(text));
        }
        assert!(estimate_tokens("🦊") >= 3, "an emoji is several bytes, and often several tokens");
        // Latin, Greek and Cyrillic stay one a character: high already for a word of them.
        assert_eq!(estimate_tokens("é"), 1);
        assert_eq!(estimate_tokens("Привет"), 6);
    }

    #[test]
    fn a_prefix_within_a_budget_is_the_longest_that_fits_and_never_splits_a_character() {
        let (whole, cut) = prefix_within("short", 100);
        assert_eq!((whole, cut), ("short", false));
        let text = "日本語".repeat(500);
        let (prefix, cut) = prefix_within(&text, 101);
        assert!(cut);
        assert!(estimate_tokens(prefix) <= 101);
        assert!(text.starts_with(prefix) && prefix.len() % 3 == 0, "whole characters only");
        assert!(estimate_tokens(&text[..prefix.len() + 3]) > 101, "one more character would not fit");
    }

    #[test]
    fn the_answer_always_has_room_and_never_most_of_the_window() {
        assert_eq!(response_tokens(0), MIN_RESPONSE_TOKENS);
        assert_eq!(response_tokens(4096), MAX_RESPONSE_TOKENS);
        assert_eq!(response_tokens(800), 800);
    }

    #[test]
    fn a_short_question_goes_whole_with_its_instructions() {
        let fitted = fit(Some("Be brief."), &[user("What is the capital of France?")], 4096, 1.0);
        assert_eq!(fitted.instructions, "Be brief.");
        assert_eq!(fitted.prompt, "What is the capital of France?");
        assert!(!fitted.cut);
        assert_eq!(fitted.dropped_turns, 0);
    }

    #[test]
    fn a_long_attachment_is_cut_at_its_end_and_the_question_survives() {
        let question = "Summarise this report";
        let report = "Revenue grew in every region this quarter. ".repeat(2_000);
        let turn = format!("{question}\n\nContext from Safari:\n\"\"\"\n{report}\n\"\"\"");
        let fitted = fit(None, &[user(&turn)], 1024, 1.0);
        assert!(fitted.prompt.starts_with(question), "{}", &fitted.prompt[..80]);
        assert!(fitted.prompt.ends_with(CUT_MARKER), "the model is told the text was cut");
        assert!(fitted.cut);
        assert!(fitted.total_tokens() <= CONTEXT_TOKENS, "{}", fitted.total_tokens());
    }

    #[test]
    fn earlier_turns_go_newest_first_until_the_room_runs_out() {
        let mut dialogue = Vec::new();
        for i in 0..40 {
            dialogue.push(user(&format!("question {i} {}", "padding ".repeat(60))));
            dialogue.push(Message::assistant(format!("answer {i} {}", "padding ".repeat(60))));
        }
        dialogue.push(user("and the last question?"));
        let fitted = fit(None, &dialogue, 1024, 1.0);
        assert!(fitted.prompt.contains("answer 39"), "the newest earlier turn is kept");
        assert!(!fitted.prompt.contains("question 0 "), "the oldest is the first to go");
        assert!(fitted.dropped_turns > 0);
        assert!(fitted.prompt.ends_with("and the last question?"));
        assert!(fitted.total_tokens() <= CONTEXT_TOKENS);
    }

    #[test]
    fn long_instructions_are_capped_so_they_cannot_crowd_out_the_question() {
        let about = "I like detailed answers. ".repeat(800);
        let fitted = fit(Some(&about), &[user("Hi")], 1024, 1.0);
        assert!(estimate_tokens(&fitted.instructions) <= MAX_INSTRUCTION_TOKENS);
        assert_eq!(fitted.prompt, "Hi");
        assert!(fitted.cut);
    }

    #[test]
    fn a_smaller_scale_fits_into_less() {
        let turn = format!("Explain\n\nContext:\n\"\"\"\n{}\n\"\"\"", "words and more words ".repeat(1_000));
        let whole = fit(None, &[user(&turn)], 1024, 1.0);
        let smaller = fit(None, &[user(&turn)], 1024, 0.6);
        assert!(estimate_tokens(&smaller.prompt) < estimate_tokens(&whole.prompt));
    }

    #[test]
    fn the_question_is_found_ahead_of_whatever_rides_along() {
        assert_eq!(question_of("what is this?\n\nContext from Safari:\n\"\"\"\nx\n\"\"\""), "what is this?");
        assert_eq!(question_of(&format!("why?\n\nAttached clip “a” ({}1):\n\"\"\"\nx\n\"\"\"", crate::links::CLIP)), "why?");
        assert_eq!(question_of("plain question"), "plain question");
    }

    /// Properties over generated conversations, run by every `cargo test`.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn text(max: usize) -> impl Strategy<Value = String> {
            proptest::collection::vec(
                prop_oneof![
                    4 => Just("word ".to_owned()),
                    1 => Just("日本".to_owned()),
                    1 => Just("🦊".to_owned()),
                    1 => Just("0f3a9c".to_owned()),
                    1 => Just("\n".to_owned()),
                ],
                0..max,
            )
            .prop_map(|parts| parts.concat())
        }

        fn dialogue() -> impl Strategy<Value = Vec<Message>> {
            proptest::collection::vec((any::<bool>(), text(2_000)), 0..9).prop_map(|turns| {
                turns
                    .into_iter()
                    .map(|(mine, content)| Message { role: if mine { Role::User } else { Role::Assistant }, content })
                    .collect()
            })
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(128))]

            #[test]
            fn whatever_goes_in_the_request_is_within_the_window(
                system in proptest::option::of(text(3_000)),
                mut turns in dialogue(),
                last in text(6_000),
                requested in 0u32..10_000,
                scale_percent in 30u32..=100,
            ) {
                turns.push(Message::user(last));
                let fitted = fit(system.as_deref(), &turns, requested, f64::from(scale_percent) / 100.0);
                prop_assert!(
                    fitted.total_tokens() <= CONTEXT_TOKENS,
                    "{} tokens: {} instructions, {} prompt, {} answer",
                    fitted.total_tokens(),
                    estimate_tokens(&fitted.instructions),
                    estimate_tokens(&fitted.prompt),
                    fitted.response_tokens
                );
                prop_assert!(estimate_tokens(&fitted.instructions) <= MAX_INSTRUCTION_TOKENS);
                prop_assert!((MIN_RESPONSE_TOKENS..=MAX_RESPONSE_TOKENS).contains(&fitted.response_tokens));
            }

            #[test]
            fn a_verbs_text_is_cut_inside_its_markers_with_nothing_added_and_the_whole_fits(
                system in text(1_000),
                body in text(8_000),
                requested in 0u32..6_000,
                scale_percent in 30u32..=100,
            ) {
                use crate::ai::presets::{prompt, FRAME_CLOSE, FRAME_OPEN};
                let framed = prompt(&body);
                let fitted = fit_bare(Some(&system), &[Message::user(framed.clone())], requested, f64::from(scale_percent) / 100.0);
                prop_assert!(fitted.total_tokens() <= CONTEXT_TOKENS, "{} tokens", fitted.total_tokens());
                prop_assert!(fitted.prompt.starts_with(FRAME_OPEN) && fitted.prompt.ends_with(FRAME_CLOSE), "{:?}", fitted.prompt);
                prop_assert!(!fitted.prompt.contains(CUT_MARKER.trim()), "no marker for a rewrite to copy");
                prop_assert!((MIN_RESPONSE_TOKENS..=MAX_BARE_RESPONSE_TOKENS).contains(&fitted.response_tokens));
                // What goes is the start of the text, whole characters only.
                let inner = &fitted.prompt[FRAME_OPEN.len()..fitted.prompt.len() - FRAME_CLOSE.len()];
                prop_assert!(body.trim().starts_with(inner), "{inner:?}");
            }

            #[test]
            fn the_start_of_the_question_always_goes(
                turns in dialogue(),
                question in "[a-z ]{1,200}",
            ) {
                let mut all = turns;
                all.push(Message::user(question.clone()));
                let fitted = fit(None, &all, 1024, 1.0);
                // The turn is sent trimmed, so its start is the first character that is not a space.
                let head: String = question.trim().chars().take(40).collect();
                prop_assert!(fitted.prompt.contains(&head), "{:?} lost from {:?}", head, &fitted.prompt);
            }
        }
    }
}
