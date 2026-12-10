//! Which shortcuts a query names — pure, so the rules are tests.
//!
//! ## Prefixes, never a fuzzy match
//!
//! All is a list of things the user *has*, and a row there is a claim that the user meant it.
//! A subsequence matcher claims far too much on a short query — `launcherIpc.ts` measured
//! nucleo answering `api` with 86 applications on one Mac — and a Shortcut row is worse to
//! claim by accident than an application, because ↵ on it *runs* something. So a shortcut is
//! named only by a prefix: of its whole name (`take` → "Take a Break") or of one of its words
//! (`brea` → "Take a Break"). Under `@shortcuts` the user has said what they are looking for, so
//! the same rules apply to an empty query too, which lists the library.
//!
//! ## The rest of the field is the input
//!
//! `translate bonjour tout le monde` names "Translate" **and** says what to give it: when the
//! query starts with a shortcut's whole name and then a space, what follows is the shortcut's
//! input ([`Match::input`]). That is the field-text path — Alfred's keyword-and-argument, without
//! a second field to fill in. A shortcut whose name the query only begins (`transl`) takes no
//! input, and ↵ runs it with none.
//!
//! ## How much of All it may take
//!
//! [`ALL_CAP`] rows at most, and only once [`ALL_MIN_CHARS`] have been typed: one letter is the
//! start of a word in most of a library. `@shortcuts` lists up to [`SCOPED_CAP`], a bound on one
//! reply rather than a display rule.

use super::list::Shortcut;

/// Shortcut rows in All, at most — fewer than applications (`MIXED_CAPS.apps`, 5), because a
/// shortcut row runs something on ↵.
pub const ALL_CAP: usize = 3;

/// Characters typed before All offers a shortcut at all.
pub const ALL_MIN_CHARS: usize = 2;

/// Rows one `@shortcuts` reply carries, at most.
pub const SCOPED_CAP: usize = 200;

/// The longest field text handed to a shortcut as its input, in bytes. A field is typed, so this
/// is far past anything a person enters; a paste longer than this is refused rather than cut,
/// because a shortcut given half a paste does the wrong thing with confidence.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// How well a shortcut answers a query, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// The whole name, or the whole name and then the input.
    Exact,
    /// The start of the name.
    Prefix,
    /// The start of one of its words.
    WordPrefix,
}

/// One shortcut a query names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub shortcut: Shortcut,
    pub tier: Tier,
    /// What follows the name, when the query was the whole name and then a space.
    pub input: Option<String>,
}

/// Where the list is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// All, the mixed list.
    All,
    /// `@shortcuts`.
    Scoped,
}

/// The shortcuts `query` names, best first and then in the library's order, capped for `scope`.
pub fn matches(library: &[Shortcut], query: &str, scope: Scope) -> Vec<Match> {
    let typed = query.trim();
    let (cap, floor) = match scope {
        Scope::All => (ALL_CAP, ALL_MIN_CHARS),
        Scope::Scoped => (SCOPED_CAP, 0),
    };
    if typed.chars().count() < floor {
        return Vec::new();
    }
    let wanted = typed.to_lowercase();
    let mut found: Vec<(Tier, usize, usize, Match)> = Vec::new();
    for (order, shortcut) in library.iter().enumerate() {
        let name = shortcut.name.to_lowercase();
        let named = if let Some(input) = input_after(typed, &shortcut.name) {
            // `None` is a whole name followed by more than a shortcut is handed: no match at all,
            // rather than one that runs on half of it.
            input.map(|input| (Tier::Exact, Some(input)))
        } else if name == wanted {
            Some((Tier::Exact, None))
        } else if name.starts_with(&wanted) {
            Some((Tier::Prefix, None))
        } else if words(&name).any(|word| word.starts_with(&wanted)) {
            Some((Tier::WordPrefix, None))
        } else {
            None
        };
        if let Some((tier, input)) = named {
            // Among whole names that take an input, the longest name first: "Translate Clipboard
            // now" is that shortcut given "now", before "Translate" given "Clipboard now".
            let longest_first = usize::MAX - shortcut.name.len();
            found.push((tier, longest_first, order, Match { shortcut: shortcut.clone(), tier, input }));
        }
    }
    found.sort_by_key(|(tier, longest, order, m)| (*tier, if m.input.is_some() { *longest } else { usize::MAX }, *order));
    found.into_iter().take(cap).map(|(_, _, _, m)| m).collect()
}

/// When `typed` is `name`, case aside, then a space and something: `Some(Some(input))`, or
/// `Some(None)` when the input is past [`MAX_INPUT_BYTES`]. `None` when it is not.
fn input_after(typed: &str, name: &str) -> Option<Option<String>> {
    // Sliced at the name's own length in bytes, so a case variant of a different length simply
    // does not match — and `get` makes a slice through a character no match rather than a panic.
    let head = typed.get(..name.len())?;
    let rest = typed.get(name.len()..)?.strip_prefix(' ')?;
    if !head.eq_ignore_ascii_case(name) && head.to_lowercase() != name.to_lowercase() {
        return None;
    }
    if rest.trim().is_empty() {
        return None;
    }
    Some((rest.len() <= MAX_INPUT_BYTES).then(|| rest.to_owned()))
}

/// The words of a lowered name: runs of letters and digits.
fn words(name: &str) -> impl Iterator<Item = &str> {
    name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn s(name: &str, n: u8) -> Shortcut {
        Shortcut { name: name.to_owned(), id: format!("00000000-0000-4000-8000-0000000000{n:02X}") }
    }

    fn library() -> Vec<Shortcut> {
        vec![
            s("Take a Break", 1),
            s("Translate", 2),
            s("Translate Clipboard", 3),
            s("Text Last Image", 4),
            s("What’s a shortcut?", 5),
            s("Shazam shortcut", 6),
            s("Tally", 7),
        ]
    }

    fn names(found: &[Match]) -> Vec<&str> {
        found.iter().map(|m| m.shortcut.name.as_str()).collect()
    }

    #[test]
    fn the_start_of_a_name_or_of_one_of_its_words_names_it_and_nothing_else_does() {
        let lib = library();
        assert_eq!(names(&matches(&lib, "take", Scope::All)), ["Take a Break"]);
        assert_eq!(names(&matches(&lib, "brea", Scope::All)), ["Take a Break"]);
        // `ake` is inside "Take" but starts no word: a prefix rule, not a substring one.
        assert!(matches(&lib, "ake", Scope::All).is_empty());
        // A subsequence of "Take a Break" that a fuzzy matcher would take.
        assert!(matches(&lib, "tkbr", Scope::All).is_empty());
    }

    #[test]
    fn case_and_the_space_around_the_query_do_not_matter() {
        let lib = library();
        assert_eq!(names(&matches(&lib, "  TAKE a ", Scope::All)), ["Take a Break"]);
    }

    #[test]
    fn the_whole_name_ranks_above_a_longer_name_it_begins_and_both_above_a_word_match() {
        let lib = vec![s("Clipboard Translate", 1), s("Translate Clipboard", 2), s("Translate", 3)];
        let found = matches(&lib, "translate", Scope::Scoped);
        assert_eq!(names(&found), ["Translate", "Translate Clipboard", "Clipboard Translate"]);
        assert_eq!(found.iter().map(|m| m.tier).collect::<Vec<_>>(), [Tier::Exact, Tier::Prefix, Tier::WordPrefix]);
    }

    #[test]
    fn what_follows_a_whole_name_and_a_space_is_the_input() {
        let lib = library();
        let found = matches(&lib, "translate bonjour tout le monde", Scope::All);
        assert_eq!(names(&found), ["Translate"]);
        assert_eq!(found[0].input.as_deref(), Some("bonjour tout le monde"));
        // The input is what was typed, its case and inner spacing kept — only the one space after
        // the name is the separator.
        let found = matches(&lib, "Translate  Hello,  World ", Scope::All);
        assert_eq!(found[0].input.as_deref(), Some(" Hello,  World"));
    }

    #[test]
    fn the_longest_whole_name_wins_the_input() {
        // "Translate Clipboard now" is "Translate Clipboard" with the input "now", not
        // "Translate" with "Clipboard now".
        let lib = library();
        let found = matches(&lib, "translate clipboard now", Scope::All);
        assert_eq!(found[0].shortcut.name, "Translate Clipboard");
        assert_eq!(found[0].input.as_deref(), Some("now"));
    }

    #[test]
    fn a_name_only_begun_takes_no_input() {
        let found = matches(&library(), "transl", Scope::All);
        assert!(found.iter().all(|m| m.input.is_none()));
    }

    #[test]
    fn all_waits_for_two_characters_and_shows_at_most_three() {
        let lib = library();
        assert!(matches(&lib, "t", Scope::All).is_empty());
        assert!(matches(&lib, "", Scope::All).is_empty());
        let found = matches(&lib, "ta", Scope::All);
        assert!(found.len() <= ALL_CAP);
        // `@shortcuts` has no such floor: one letter, and an empty query lists the library.
        assert!(matches(&lib, "t", Scope::Scoped).len() > ALL_CAP);
        assert_eq!(matches(&lib, "", Scope::Scoped).len(), lib.len());
    }

    #[test]
    fn an_empty_scoped_query_lists_the_library_in_its_own_order() {
        let lib = library();
        let found = matches(&lib, "", Scope::Scoped);
        assert_eq!(names(&found), lib.iter().map(|s| s.name.as_str()).collect::<Vec<_>>());
    }

    #[test]
    fn a_scoped_reply_is_bounded() {
        let lib: Vec<Shortcut> = (0..=255u8).chain(0..=255u8).enumerate()
            .map(|(i, _)| Shortcut { name: format!("Run {i}"), id: format!("00000000-0000-4000-8000-{i:012X}") })
            .collect();
        assert_eq!(matches(&lib, "run", Scope::Scoped).len(), SCOPED_CAP);
    }

    #[test]
    fn an_input_longer_than_the_bound_is_no_match_rather_than_half_an_input() {
        let lib = library();
        let query = format!("translate {}", "x".repeat(MAX_INPUT_BYTES + 1));
        let found = matches(&lib, &query, Scope::All);
        assert!(found.iter().all(|m| m.input.is_none()), "an overlong input must not be handed over");
        assert!(found.is_empty());
    }

    #[test]
    fn words_split_on_punctuation_as_well_as_spaces() {
        let lib = vec![s("Resize-Image.v2", 1), s("What’s a shortcut?", 2)];
        assert_eq!(names(&matches(&lib, "image", Scope::All)), ["Resize-Image.v2"]);
        assert_eq!(names(&matches(&lib, "shortc", Scope::All)), ["What’s a shortcut?"]);
    }

    proptest! {
        #[test]
        fn every_match_is_a_prefix_of_the_name_or_of_one_of_its_words_or_the_name_and_an_input(query in "[a-zA-Z ]{0,24}") {
            let lib = library();
            let q = query.trim().to_lowercase();
            for m in matches(&lib, &query, Scope::Scoped) {
                let name = m.shortcut.name.to_lowercase();
                match &m.input {
                    Some(input) => {
                        prop_assert!(q.starts_with(&format!("{name} ")), "{query:?} gave {:?} an input", m.shortcut.name);
                        prop_assert!(!input.trim().is_empty());
                    }
                    None => {
                        let named = name.starts_with(&q)
                            || name.split(|c: char| !c.is_alphanumeric()).any(|w| !w.is_empty() && w.starts_with(&q));
                        prop_assert!(named, "{query:?} matched {:?}", m.shortcut.name);
                    }
                }
            }
        }

        #[test]
        fn a_longer_query_never_matches_more_in_all(query in "[a-z]{2,8}", more in "[a-z]{1,3}") {
            let lib = library();
            let fewer = matches(&lib, &format!("{query}{more}"), Scope::Scoped).len();
            prop_assert!(fewer <= matches(&lib, &query, Scope::Scoped).len());
        }
    }
}
