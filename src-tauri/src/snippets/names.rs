//! A snippet's name: the word typed after `;` (design §4.1).
//!
//! A name is only ever read after `;`, so it cannot clash with a clip's text, an application or a
//! command — `;` is its namespace. What it can clash with is another snippet, and identity is the
//! app's one fold (`store::normalize`, DIBS-M54) with diacritics kept: `;Sig` and `;sig` are one
//! snippet, `;café` and `;cafe` are two.

use crate::store::normalize::{fold as one_fold, Accents};

/// The most characters a name keeps. Long enough for `;signature-work`, short enough to type.
pub const MAX_NAME_CHARS: usize = 32;

/// Why a name was refused. The message is what the editor shows under the name field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameProblem {
    #[error("A snippet needs a name")]
    Empty,
    #[error("A name is at most {MAX_NAME_CHARS} characters")]
    TooLong,
    /// The space is what separates a name from the text that fills its first input (`;greet Sam`).
    #[error("A name has no spaces — the text after a space fills the snippet's first input")]
    Space,
    #[error("A name starts with a letter or a digit")]
    BadStart,
    #[error("A name holds letters, digits, '-', '_' and '.' only — not '{0}'")]
    BadChar(char),
}

/// Whether `c` may be in a name: a letter or digit of any script, or one of `-`, `_`, `.`.
pub fn allowed(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// The name as stored — trimmed, nothing else changed — or why it cannot be one. Refused rather
/// than repaired: a name is typed to be typed again, and a silently altered one is a name the user
/// does not know.
pub fn validate(name: &str) -> Result<String, NameProblem> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(NameProblem::Empty);
    }
    if trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(NameProblem::TooLong);
    }
    if let Some(c) = trimmed.chars().find(|c| !allowed(*c)) {
        return Err(if c.is_whitespace() { NameProblem::Space } else { NameProblem::BadChar(c) });
    }
    if !trimmed.chars().next().is_some_and(char::is_alphanumeric) {
        return Err(NameProblem::BadStart);
    }
    Ok(trimmed.to_owned())
}

/// A name's identity: two names with the same fold are the same snippet.
pub fn fold(name: &str) -> String {
    one_fold(name.trim(), Accents::Keep)
}

/// The name a clip's own name or first word becomes, for "New snippet from clip…": the allowed
/// characters of its first word, cut to the limit, or nothing when none survive. A suggestion the
/// user edits, never a name stored without them.
pub fn suggest(from: &str) -> String {
    from.split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|c| allowed(*c))
                .skip_while(|c| !c.is_alphanumeric())
                .take(MAX_NAME_CHARS)
                .collect::<String>()
                .to_lowercase()
        })
        .find(|word| validate(word).is_ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_people_write_are_names() {
        for name in ["sig", "addr", "1", "sig-work", "a.b_c", "café", "日本", "Ωmega", "x9"] {
            assert_eq!(validate(name).as_deref(), Ok(name), "{name}");
        }
        assert_eq!(validate("  sig  ").as_deref(), Ok("sig"), "trimmed");
    }

    #[test]
    fn what_is_not_a_name_says_why() {
        assert_eq!(validate(""), Err(NameProblem::Empty));
        assert_eq!(validate("   "), Err(NameProblem::Empty));
        assert_eq!(validate("my sig"), Err(NameProblem::Space));
        assert_eq!(validate("-sig"), Err(NameProblem::BadStart));
        assert_eq!(validate(".sig"), Err(NameProblem::BadStart));
        assert_eq!(validate("sig;"), Err(NameProblem::BadChar(';')));
        assert_eq!(validate(";sig"), Err(NameProblem::BadChar(';')));
        assert_eq!(validate("{date}"), Err(NameProblem::BadChar('{')));
        assert_eq!(validate(&"s".repeat(MAX_NAME_CHARS + 1)), Err(NameProblem::TooLong));
        assert!(validate(&"s".repeat(MAX_NAME_CHARS)).is_ok());
    }

    #[test]
    fn case_and_width_are_one_name_and_accents_are_not() {
        assert_eq!(fold("Sig"), fold("sig"));
        assert_eq!(fold("ＳＩＧ"), fold("sig"), "full-width is the plain name");
        assert_ne!(fold("café"), fold("cafe"));
    }

    #[test]
    fn a_suggestion_is_a_valid_name_or_nothing() {
        assert_eq!(suggest("Prod deploy token"), "prod");
        assert_eq!(suggest("— Best regards, Sam"), "best");
        assert_eq!(suggest("!!!"), "");
        assert_eq!(suggest(""), "");
        for text in ["Prod deploy token", "— Best regards", "x".repeat(80).as_str()] {
            let s = suggest(text);
            assert!(s.is_empty() || validate(&s).is_ok(), "{s:?}");
        }
    }

    fn repo() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
    }

    /// One corpus for the name fold here and in the field (`nameFold.corpus.json`): the TypeScript
    /// fold decides when "New snippet ;name" or "New board" is offered and which row is the exact
    /// name, and Rust decides whether the name is taken. Where the two disagree, the field offers a
    /// name Rust refuses, or hides one Rust would take.
    #[test]
    fn the_name_fold_is_the_corpus_in_rust_as_in_the_field() {
        let text = std::fs::read_to_string(repo().join("src/surfaces/clipboard/nameFold.corpus.json")).unwrap();
        let corpus: serde_json::Value = serde_json::from_str(&text).unwrap();
        let cases = corpus["cases"].as_array().unwrap();
        assert!(cases.len() >= 30, "the corpus lost its cases");
        for case in cases {
            let input = case["in"].as_str().unwrap();
            assert_eq!(fold(input), case["snippet"].as_str().unwrap(), "snippet name {input:?}: {}", case["why"]);
            assert_eq!(crate::store::boards::fold_name(input), case["board"].as_str().unwrap(), "board name {input:?}: {}", case["why"]);
        }
    }

    /// One corpus for what a name is, here and in the field (`snippets/names.corpus.json`): the
    /// field's `isValidName` decides whether "New snippet ;name" is offered and whether the editor
    /// writes the name it is given, and this decides whether the store takes it.
    #[test]
    fn what_a_name_is_is_the_corpus_in_rust_as_in_the_field() {
        let text = std::fs::read_to_string(repo().join("src/surfaces/clipboard/snippets/names.corpus.json")).unwrap();
        let corpus: serde_json::Value = serde_json::from_str(&text).unwrap();
        let cases = corpus["cases"].as_array().unwrap();
        assert!(cases.len() >= 20, "the corpus lost its cases");
        for case in cases {
            let input = case["in"].as_str().unwrap();
            assert_eq!(validate(input).is_ok(), case["valid"].as_bool().unwrap(), "{input:?}: {}", case["why"]);
        }
    }

    /// The field's fold runs Rust's own tables (`store::normalize`'s `WIDTH` and `COMPOSE`), copied
    /// into `nameFoldTables.ts`: a table changed on one side only fails here.
    #[test]
    fn the_fields_fold_tables_are_rusts() {
        let numbers = |source: &str, name: &str| -> Vec<u32> {
            let at = source.find(name).unwrap_or_else(|| panic!("no {name}"));
            let from = at + source[at..].find('[').unwrap() + 1;
            let body = &source[from..];
            let end = body.find("];").unwrap();
            let hex = regex::Regex::new(r"0x([0-9A-Fa-f]+)").unwrap();
            hex.captures_iter(&body[..end]).map(|c| u32::from_str_radix(&c[1], 16).unwrap()).collect()
        };
        let rust = std::fs::read_to_string(repo().join("src-tauri/src/store/normalize.rs")).unwrap();
        let ts = std::fs::read_to_string(repo().join("src/surfaces/clipboard/nameFoldTables.ts")).unwrap();
        for (rust_name, ts_name) in [("static WIDTH", "export const WIDTH"), ("static COMPOSE", "export const COMPOSE")] {
            let (ours, theirs) = (numbers(&rust, rust_name), numbers(&ts, ts_name));
            assert!(!ours.is_empty());
            assert_eq!(ours, theirs, "{ts_name} in nameFoldTables.ts is not {rust_name} in normalize.rs: regenerate it");
        }
    }
}
