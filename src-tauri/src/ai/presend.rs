//! What Dibs works out or looks up *before* sending a question to a model that calls no tools
//! of its own — Apple's on-device model (`AiProvider::calls_tools`).
//!
//! A hosted model is handed the tools and decides; this one is not (`ai::apple`'s header says
//! why). So `AiService::presend` decides for it, narrowly, and every decision here is a pure
//! function with its own tests:
//!
//! - **The offline calculators** (`calculate`, `convert`, `time_in`) are tried on the question,
//!   with its question words taken off ([`calculable`]). The first that answers is a card and a
//!   "Worked out on this Mac" block in the prompt; one that cannot is silence, because a question
//!   that is not a sum is not a failed sum.
//! - **The look-ups** run only when the question is about the user's own things ([`wants_lookups`],
//!   the rule the Ask tab's `lookups.ts` uses to offer them) — and only with `ai.tools` on, which
//!   is the registry's doing: without it, `ipc::commands::question_tools` puts no look-up in it.
//!   They search Dibs's own clips and notes for the question's content words ([`keywords`]), not
//!   its whole sentence. Decision 12 keeps Obsidian out: the user must attach a vault note.
//!
//! Each result goes into the prompt as a block whose heading the compact system prompt names as
//! data (`system_prompt::build_compact`), cut to [`MAX_BLOCK_CHARS`] so four look-ups cannot fill
//! a 4,096-token window. The card's `sent` is that block, character for character — what the
//! on-device model saw.

use super::tools::ToolSpec;

/// The look-ups tried, in order.
pub const LOOKUP_TOOLS: [&str; 3] = ["search_clips", "search_notes", "semantic_search"];

/// The most one block may carry.
pub const MAX_BLOCK_CHARS: usize = 1_200;

/// The most words a look-up searches for.
const MAX_KEYWORDS: usize = 6;

/// Whether the question is about something the user copied, saved or wrote — `lookups.ts`'s
/// `wouldLookUp`, word for word, so the Ask tab's offer and this agree. "How do I copy a file"
/// is a question about copying, not about something copied, and does not match.
pub fn wants_lookups(question: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static ABOUT_THE_USERS_OWN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?i)\bi(?:'ve| have| had)?\s+(?:just\s+)?(?:copied|pasted|saved|wrote|written|noted|clipped|kept)\b",
            r"(?i)\bwhat\s+did\s+i\s+(?:just\s+)?(?:copy|paste|save|write|note)\b",
            r"(?i)\bmy\s+(?:clipboard|clips?|notes?|clip\s+history)\b",
            r"(?i)\bclipboard\s+history\b",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("a look-up pattern is malformed"))
        .collect()
    });
    ABOUT_THE_USERS_OWN.iter().any(|pattern| pattern.is_match(question))
}

/// Words with no subject in them — `fieldIntent.ts`'s list, plus the verbs of remembering.
const STOP_WORDS: &[&str] = &[
    "what", "when", "where", "which", "who", "whom", "whose", "why", "how", "can", "could", "would", "will", "should",
    "shall", "do", "does", "did", "is", "are", "was", "were", "has", "have", "had", "may", "might", "i", "you", "u",
    "we", "it", "there", "this", "that", "they", "he", "she", "my", "your", "me", "a", "an", "the", "of", "in", "on",
    "at", "to", "for", "from", "with", "by", "about", "as", "into", "and", "or", "but", "please", "pls", "our",
    "their", "his", "her", "its", "mine", "yours", "be", "been", "am", "not", "no", "if", "than", "then", "copied",
    "copy", "pasted", "paste", "saved", "save", "wrote", "write", "written", "noted", "note", "notes", "clipped",
    "kept", "clip", "clips", "clipboard", "history", "just", "find", "show", "tell", "remind", "remember", "last",
    "earlier", "ago", "some", "any", "one", "thing",
];

/// What a look-up searches for: the question's content words, in order, at most six.
pub fn keywords(question: &str) -> String {
    let lower = question.to_lowercase();
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '’'))
        // `what's` is `what`, `I'd` is `i`: the tail after an apostrophe is not the subject.
        .map(|word| word.split(['\'', '’']).next().unwrap_or(word))
        .filter(|word| word.chars().count() >= 2 && !STOP_WORDS.contains(word))
        .take(MAX_KEYWORDS)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The question as a calculator reads it: without the question words around a sum or a
/// conversion ("what is", "how much is", "convert", a closing `?`).
pub fn calculable(question: &str) -> String {
    let mut text = question.trim().trim_end_matches(['?', '？', '.', '!']).trim().to_owned();
    // Longest first, so "what is" is not left as "is" by a shorter match.
    const LEADS: &[&str] = &["how much is", "what is", "what's", "whats", "calculate", "convert", "compute", "work out"];
    while let Some(lead) = LEADS.iter().find(|lead| {
        text.get(..lead.len()).is_some_and(|start| start.eq_ignore_ascii_case(lead))
            && text[lead.len()..].starts_with(char::is_whitespace)
    }) {
        text = text[lead.len()..].trim_start().to_owned();
    }
    text
}

/// The argument a tool's schema names as required — `expression` for `calculate`, `query` for the
/// rest — or `query` when it names none.
pub fn argument_of(spec: &ToolSpec) -> String {
    spec.input_schema["required"]
        .as_array()
        .and_then(|required| required.first())
        .and_then(|first| first.as_str())
        .unwrap_or("query")
        .to_owned()
}

/// The block a calculator's answer goes into the prompt as.
pub fn worked_out_block(tool: &str, data: &serde_json::Value) -> String {
    block(format!("Worked out on this Mac ({tool}):"), data)
}

/// The block a look-up's results go into the prompt as.
pub fn looked_up_block(tool: &str, query: &str, data: &serde_json::Value) -> String {
    block(format!("Looked up on this Mac ({tool}, “{query}”):"), data)
}

/// `heading`, then `data` as compact JSON, cut to [`MAX_BLOCK_CHARS`] — with the ellipsis
/// `clip_text` ends a cut text with, so the model can tell a cut block from a whole one.
fn block(heading: String, data: &serde_json::Value) -> String {
    let body = serde_json::to_string(data).unwrap_or_default();
    let (body, _) = super::tools::clip_text(&body, MAX_BLOCK_CHARS);
    format!("{heading}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_question_about_the_users_own_things_looks_anything_up() {
        // ALWAYS: past tense about what they copied, saved or wrote; their clips and notes.
        for yes in [
            "what was the tracking number I copied on Tuesday?",
            "I just pasted an address, what city is it in",
            "what did I write about the lease",
            "summarise my notes on the offsite",
            "search my clipboard history for the invoice",
            "find the code I saved yesterday",
        ] {
            assert!(wants_lookups(yes), "{yes}");
        }
        // NEVER: questions about copying, and everything general.
        for no in [
            "how do I copy a file in Terminal",
            "what is the capital of France",
            "rewrite this more politely",
            "15% of 230",
            "write a haiku about notes",
        ] {
            assert!(!wants_lookups(no), "{no}");
        }
    }

    #[test]
    fn a_look_up_searches_for_the_subject_not_the_sentence() {
        assert_eq!(keywords("what was the tracking number I copied on Tuesday?"), "tracking number tuesday");
        assert_eq!(keywords("summarise my notes on the offsite"), "summarise offsite");
        assert_eq!(keywords("what did I write about the lease"), "lease");
        assert_eq!(
            keywords("find invoice receipt amazon order number total refund date"),
            "invoice receipt amazon order number total",
            "at most six words"
        );
        assert_eq!(keywords("what did I copy"), "", "nothing to search for is nothing");
    }

    #[test]
    fn a_calculator_is_handed_the_sum_without_the_question_around_it() {
        assert_eq!(calculable("what is 15% of 230?"), "15% of 230");
        assert_eq!(calculable("What's 70 F in C"), "70 F in C");
        assert_eq!(calculable("how much is 100 USD in EUR?"), "100 USD in EUR");
        assert_eq!(calculable("convert 5 kg to lb"), "5 kg to lb");
        assert_eq!(calculable("calculate 2^10"), "2^10");
        assert_eq!(calculable("time in Tokyo?"), "time in Tokyo");
        assert_eq!(calculable("100/12"), "100/12");
    }

    #[test]
    fn the_required_argument_is_read_from_the_schema() {
        let spec = |schema: serde_json::Value| ToolSpec {
            name: "t".into(),
            description: String::new(),
            input_schema: schema,
            policy: crate::ai::tools::Policy::Auto,
        };
        assert_eq!(argument_of(&spec(json!({"required": ["expression"]}))), "expression");
        assert_eq!(argument_of(&spec(json!({"type": "object"}))), "query");
    }

    #[test]
    fn a_block_names_where_it_came_from_and_is_cut_to_its_room() {
        let worked = worked_out_block("calculate", &json!({"expression": "15% of 230", "value": "34.5"}));
        assert!(worked.starts_with("Worked out on this Mac (calculate):"), "{worked}");
        assert!(worked.contains("34.5"), "{worked}");

        let big = json!({"results": ["x".repeat(10_000)]});
        let looked = looked_up_block("search_clips", "invoice", &big);
        assert!(looked.starts_with("Looked up on this Mac (search_clips, “invoice”):"), "{looked}");
        assert!(looked.chars().count() <= MAX_BLOCK_CHARS + 120, "{}", looked.chars().count());
        assert!(looked.ends_with('…'), "a cut block says so");
    }
}
