//! How a typed segment matches a name: prefix, then the start of a word, then anywhere, then its
//! letters in order — `rea` finds `README.md`, `cust` finds `Customers`, `odr` finds
//! `OneDrive-contoso.com`.
//!
//! One function, [`score`], used for every list the field draws from the disk — a folder's
//! entries, the segments of `~/s/di/rea`, and the names of places (`~onedrive`) — so a name
//! that ranks first in one ranks first in all of them.
//!
//! Case never matters. What a name *is* never changes either: the score is computed over the
//! name's characters, lower-cased one by one, so a name whose lower case is longer than it (`İ`)
//! cannot move a match position or split a character.
//!
//! **Nor does how an accent was written.** macOS hands a name back as it was made — a download, a
//! zip or a disk from elsewhere can name a file `Re\u{301}sume\u{301}.pdf`, an `e` and a combining
//! accent — and an accent typed on a Mac is one character. Both sides are composed first, as the
//! clip search composes (`store::normalize::for_index`), so each finds the other; positions and
//! lengths are then of the composed name.

use std::borrow::Cow;
use std::cmp::Ordering;

/// How well a name matches, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// The whole name, in any case.
    Exact,
    /// The name starts with it.
    Prefix,
    /// A word inside the name starts with it: after a space, `-`, `_`, `.`, a bracket, a digit
    /// run, or a lower-to-upper step (`myReadme` → `Readme`).
    WordStart,
    /// It is somewhere in the name.
    Substring,
    /// Its letters are in the name, in order, with others between.
    InOrder,
}

/// A match: its tier, then where in the name it starts and how long the name is — so `doc`
/// ranks `docs` above `my-docs` within a tier, and a short name above a long one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Score {
    pub tier: Tier,
    /// The character the match starts at.
    pub at: usize,
    /// The name's length in characters.
    pub len: usize,
}

impl Ord for Score {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.tier, self.at, self.len).cmp(&(other.tier, other.at, other.len))
    }
}

impl PartialOrd for Score {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One character in a case-free form: its lower case when that is a single character, and
/// itself otherwise. One character in, one character out, which is what keeps positions honest.
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '.' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | '+' | '&' | '@' | '\'' | '›' | '/' | '·')
}

/// Where words start in `name`: the first character, and after each boundary.
fn word_starts(name: &[char]) -> impl Iterator<Item = usize> + '_ {
    (0..name.len()).filter(move |&i| {
        if i == 0 {
            return true;
        }
        let (prev, here) = (name[i - 1], name[i]);
        if is_separator(here) {
            return false;
        }
        is_separator(prev)
            || (prev.is_lowercase() && here.is_uppercase())
            || (prev.is_ascii_digit() != here.is_ascii_digit() && here.is_alphanumeric())
    })
}

/// `text` composed (and full-width forms made plain), as the clip search keeps text — borrowed
/// when it is ASCII, which is nearly every name and needs nothing.
pub fn composed(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(crate::store::normalize::for_index(text))
    }
}

/// How `typed` matches `name`, or `None` when its letters are not all in it in order. An empty
/// `typed` matches everything as a prefix: `~/src/` lists the folder.
pub fn score(name: &str, typed: &str) -> Option<Score> {
    let (name, typed) = (composed(name), composed(typed));
    let raw: Vec<char> = name.chars().collect();
    let hay: Vec<char> = raw.iter().copied().map(fold).collect();
    let needle: Vec<char> = typed.chars().map(fold).collect();
    let len = hay.len();
    if needle.is_empty() {
        return Some(Score { tier: Tier::Prefix, at: 0, len });
    }
    if needle.len() > hay.len() {
        return None;
    }
    if hay == needle {
        return Some(Score { tier: Tier::Exact, at: 0, len });
    }
    let found_at = |at: usize| hay.get(at..at + needle.len()) == Some(needle.as_slice());
    if found_at(0) {
        return Some(Score { tier: Tier::Prefix, at: 0, len });
    }
    if let Some(at) = word_starts(&raw).find(|&at| at > 0 && found_at(at)) {
        return Some(Score { tier: Tier::WordStart, at, len });
    }
    if let Some(at) = (1..=hay.len() - needle.len()).find(|&at| found_at(at)) {
        return Some(Score { tier: Tier::Substring, at, len });
    }
    // Letters in order, each taken as early as it can be: if that fails, nothing would succeed.
    let mut wanted = needle.iter().peekable();
    let mut first = None;
    for (i, c) in hay.iter().enumerate() {
        if wanted.peek() == Some(&c) {
            first.get_or_insert(i);
            wanted.next();
            if wanted.peek().is_none() {
                return Some(Score { tier: Tier::InOrder, at: first.unwrap_or(0), len });
            }
        }
    }
    None
}

/// Whether `typed` asks for hidden entries: it starts with a dot, as a shell's completion does.
pub fn wants_hidden(typed: &str) -> bool {
    typed.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn tier(name: &str, typed: &str) -> Option<Tier> {
        score(name, typed).map(|s| s.tier)
    }

    #[test]
    fn the_four_tiers_in_order() {
        assert_eq!(tier("README.md", "readme.md"), Some(Tier::Exact));
        assert_eq!(tier("README.md", "rea"), Some(Tier::Prefix));
        assert_eq!(tier("my-readme", "rea"), Some(Tier::WordStart));
        assert_eq!(tier("myReadme", "rea"), Some(Tier::WordStart));
        assert_eq!(tier("Customers", "cust"), Some(Tier::Prefix));
        assert_eq!(tier("OneDrive-contoso.com", "cont"), Some(Tier::WordStart));
        assert_eq!(tier("thread.rs", "rea"), Some(Tier::Substring));
        assert_eq!(tier("OneDrive-contoso.com", "odr"), Some(Tier::InOrder));
        assert_eq!(tier("dibs", "dbs"), Some(Tier::InOrder));
        assert_eq!(tier("dibs", "sd"), None, "letters out of order are no match");
        assert_eq!(tier("ab", "abc"), None);
    }

    #[test]
    fn a_better_tier_always_ranks_first_and_then_the_earlier_and_shorter_name() {
        let mut names = vec!["thread.rs", "my-readme", "rx-early-a", "README.md", "readme"];
        names.sort_by_key(|n| score(n, "rea"));
        assert_eq!(names, ["readme", "README.md", "my-readme", "thread.rs", "rx-early-a"]);
    }

    #[test]
    fn an_empty_segment_lists_everything_and_a_dot_asks_for_hidden_ones() {
        assert_eq!(tier("anything", ""), Some(Tier::Prefix));
        assert!(wants_hidden(".ss"));
        assert!(!wants_hidden("ss"));
    }

    #[test]
    fn a_name_whose_lower_case_is_longer_keeps_its_positions() {
        // `İ` lower-cases to two characters; folded as itself, it cannot shift the match.
        let s = score("İstanbul-trip", "trip").unwrap();
        assert_eq!((s.tier, s.at), (Tier::WordStart, 9));
    }

    /// The hunt's 9: macOS hands a name back decomposed — `Re\u{301}sume\u{301}.pdf`, an `e` and a
    /// combining accent — when it was made so (a download, a zip, a disk from elsewhere), and an
    /// accent typed on a Mac keyboard is one character. Neither matched the other.
    #[test]
    fn a_decomposed_name_matches_the_accent_typed_and_the_other_way_round() {
        assert!(score("Re\u{301}sume\u{301}.pdf", "rés").is_some());
        assert_eq!(tier("Re\u{301}sume\u{301}.pdf", "résumé.pdf"), Some(Tier::Exact));
        assert!(score("Résumé.pdf", "re\u{301}s").is_some());
        assert_eq!(tier("Ame\u{301}lie", "méli"), Some(Tier::Substring));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        /// Sound: whatever matches has the typed letters in it, in order, case aside.
        #[test]
        fn a_match_always_has_the_letters_in_order(name in "\\PC{0,24}", typed in "\\PC{0,6}") {
            if score(&name, &typed).is_some() {
                let hay: Vec<char> = composed(&name).chars().map(fold).collect();
                let mut i = 0;
                for c in composed(&typed).chars().map(fold) {
                    let pos = hay[i..].iter().position(|h| *h == c);
                    prop_assert!(pos.is_some(), "{typed:?} matched {name:?} without its letters");
                    i += pos.unwrap() + 1;
                }
            }
        }

        /// Complete: every name that starts with what was typed is a prefix match or exact.
        #[test]
        fn a_prefix_is_always_found_as_one(rest in "\\PC{0,12}", typed in "[a-zA-Z0-9 ._-]{1,8}") {
            let name = format!("{typed}{rest}");
            let t = tier(&name, &typed).expect("a prefix must match");
            prop_assert!(t <= Tier::Prefix, "{name:?} / {typed:?}: {t:?}");
        }

        /// The case of what is typed never decides. (The name's case can: `myReadme` has a word
        /// starting at `R`, which `MYREADME` does not — proptest found `aG` / `g`.)
        #[test]
        fn the_case_typed_never_changes_the_tier(name in "[a-zA-Z0-9 ._-]{0,16}", typed in "[a-zA-Z0-9._-]{0,6}") {
            prop_assert_eq!(tier(&name, &typed.to_uppercase()), tier(&name, &typed.to_lowercase()));
        }

        /// Whether it matches at all never depends on case, the name's or the typed text's.
        #[test]
        fn case_never_decides_whether_it_matches(name in "[a-zA-Z0-9 ._-]{0,16}", typed in "[a-zA-Z0-9._-]{0,6}") {
            prop_assert_eq!(score(&name, &typed).is_some(), score(&name.to_uppercase(), &typed.to_lowercase()).is_some());
        }

        /// Positions are in characters and inside the name, whatever the name holds.
        #[test]
        fn a_score_never_points_outside_the_name(name in "\\PC{0,24}", typed in "\\PC{0,6}") {
            if let Some(s) = score(&name, &typed) {
                prop_assert_eq!(s.len, composed(&name).chars().count());
                prop_assert!(s.at <= s.len);
            }
        }
    }
}
