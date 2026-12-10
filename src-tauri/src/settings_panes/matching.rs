//! Which panes and pages the field's text names, best first (design §3).
//!
//! **By prefix, never by subsequence** — the Shortcuts precedent (`shortcuts/matching.rs`): over
//! 3,500 keyword words a fuzzy matcher claims everything.
//!
//! - **Fold**: `store::normalize::fold` (the one fold, `DIBS-M54`), then every dash — the U+2011 in
//!   `Wi‑Fi` among them — dropped, so `wifi`, `wi-fi` and `Wi‑Fi` are one word. Words are runs of
//!   letters and digits.
//! - **A typed word `q` matches a word `h`** when `h` starts with `q`; or they are one word but
//!   for a plural `s` (or `es` after s, x, z, ch, sh); or `h` is at most three letters shorter than `q` and at least four long
//!   (`record` finds `recording`, and `auto` does not find a typed `automation`, which would put
//!   Accessibility's "Auto…" rows above Privacy › Automation).
//! - **Tiers**, best first: T0 the name exactly · T1 the start of the name · T2 one keyword phrase
//!   exactly · T3 every typed word starts a word of the name · T4 … of one keyword phrase · T5 (a
//!   pane) by its pages' keywords.
//! - **Ties**: pane before page, then a literal match before a plural-folded one, then fewer
//!   words, then System Settings' own sidebar order.
//! - **Caps in All**: two characters at least, [`ALL_ROWS`] rows, [`PER_PANE`] from one pane —
//!   Accessibility alone has 342 pages. `@settings` has neither cap, up to [`SCOPED_ROWS`].

use super::catalogue::{Catalogue, Pane};
use crate::store::normalize::{fold, Accents};

pub const ALL_ROWS: usize = 5;
pub const PER_PANE: usize = 2;
pub const SCOPED_ROWS: usize = 500;
/// The fewest characters All answers.
pub const MIN_CHARS: usize = 2;

/// Where the rows are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// All's section: capped.
    All,
    /// `@settings`: every match; with nothing typed, every pane.
    Scoped,
    /// `@settings` inside one pane (→): its pages, and General's panes.
    Pane(usize),
}

/// One row the search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub pane: usize,
    pub page: Option<usize>,
    /// T0–T5; 0 for a row listed rather than matched.
    pub tier: u8,
    /// The keyword it matched on, when it did not match its title (the row's "matched" chip).
    pub matched: Option<String>,
}

/// `text` as the words the matcher compares.
pub fn words(text: &str) -> Vec<String> {
    let folded: String = fold(text, Accents::Fold).chars().filter(|c| !is_dash(*c)).collect();
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// A title's identity within its pane: its words, joined.
pub fn folded_key(text: &str) -> String {
    words(text).join(" ")
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}')
}

/// A plural's singular: `es` off after s, x, z, ch or sh (`boxes`, `switches`), else the `s`
/// (`notes` → `note`, never `not`, which found "Do Not Disturb" — re-check #14).
fn singular(w: &str) -> &str {
    let n = w.chars().count();
    if n > 4 && w.ends_with("es") {
        let stem = &w[..w.len() - 2];
        if ["s", "x", "z", "ch", "sh"].iter().any(|end| stem.ends_with(end)) {
            return stem;
        }
    }
    if n > 3 && w.ends_with('s') && !w.ends_with("ss") {
        &w[..w.len() - 1]
    } else {
        w
    }
}

fn same(a: &str, b: &str) -> bool {
    a == b || singular(a) == singular(b)
}

fn word_matches(q: &str, h: &str) -> bool {
    let (qn, hn) = (q.chars().count(), h.chars().count());
    h.starts_with(q) || same(q, h) || (q.starts_with(h) && hn >= 4 && qn - hn <= 3)
}

/// Every typed word claims a different word of `h`.
fn claims(q: &[String], h: &[String]) -> bool {
    let mut used = vec![false; h.len()];
    q.iter().all(|qw| {
        let Some(i) = (0..h.len()).find(|&i| !used[i] && word_matches(qw, &h[i])) else { return false };
        used[i] = true;
        true
    })
}

fn phrase_eq(q: &[String], h: &[String]) -> bool {
    q.len() == h.len() && q.iter().zip(h).all(|(a, b)| same(a, b))
}

/// A phrase and its words.
#[derive(Debug, Clone)]
struct Phrase {
    text: String,
    words: Vec<String>,
}

impl Phrase {
    fn new(text: &str) -> Self {
        Self { text: text.to_owned(), words: words(text) }
    }
}

#[derive(Debug, Clone)]
struct Named {
    words: Vec<String>,
    joined: String,
    keywords: Vec<Phrase>,
}

impl Named {
    fn new(title: &str, keywords: &[String]) -> Self {
        let words = words(title);
        Self { joined: words.join(" "), words, keywords: keywords.iter().map(|k| Phrase::new(k)).filter(|p| !p.words.is_empty()).collect() }
    }

    /// The tier `q` reaches on this name, and the keyword it reached it by.
    fn tier(&self, q: &[String], q_joined: &str, inherited: &[Phrase]) -> Option<(u8, Option<String>)> {
        if phrase_eq(q, &self.words) {
            return Some((0, None));
        }
        if self.joined.starts_with(q_joined) {
            return Some((1, None));
        }
        if let Some(k) = self.keywords.iter().find(|k| phrase_eq(q, &k.words)) {
            return Some((2, Some(k.text.clone())));
        }
        if claims(q, &self.words) {
            return Some((3, None));
        }
        if let Some(k) = self.keywords.iter().find(|k| claims(q, &k.words)) {
            return Some((4, Some(k.text.clone())));
        }
        if let Some(k) = inherited.iter().find(|k| claims(q, &k.words)) {
            return Some((5, Some(k.text.clone())));
        }
        None
    }

    /// 0 when the typed words are the name's own first words, letter for letter; 1 when only
    /// plural folding made them so.
    fn literal(&self, q: &[String]) -> u8 {
        u8::from(!(self.words.len() >= q.len() && self.words[..q.len()] == *q))
    }
}

#[derive(Debug, Clone)]
struct PaneIndex {
    name: Named,
    inherited: Vec<Phrase>,
    pages: Vec<Named>,
}

/// The catalogue's words, folded once when it is built — never on a keystroke.
#[derive(Debug, Clone, Default)]
pub struct Index {
    panes: Vec<PaneIndex>,
}

impl Index {
    pub fn new(catalogue: &Catalogue) -> Self {
        let panes = catalogue
            .panes
            .iter()
            .map(|pane: &Pane| PaneIndex {
                name: Named::new(&pane.name, &[pane.aliases.as_slice(), pane.keywords.as_slice()].concat()),
                inherited: pane.pages.iter().flat_map(|p| p.keywords.iter()).map(|k| Phrase::new(k)).filter(|p| !p.words.is_empty()).collect(),
                pages: pane.pages.iter().map(|p| Named::new(&p.title, &p.keywords)).collect(),
            })
            .collect();
        Self { panes }
    }
}

/// A hit's sort key: (tier, a page?, literal, words, sidebar order, page index).
type Key = (u8, u8, u8, usize, usize, usize);

/// The rows `query` names in `scope`, best first.
pub fn search(catalogue: &Catalogue, index: &Index, query: &str, scope: Scope) -> Vec<Hit> {
    let q = words(query);
    let q_joined = q.join(" ");
    let typed: usize = q.iter().map(|w| w.chars().count()).sum();

    if q.is_empty() {
        return match scope {
            Scope::All => Vec::new(),
            // Every pane, in the sidebar's order.
            Scope::Scoped => (0..catalogue.panes.len()).take(SCOPED_ROWS).map(|pane| Hit { pane, page: None, tier: 0, matched: None }).collect(),
            Scope::Pane(i) => listed(catalogue, i),
        };
    }
    if scope == Scope::All && typed < MIN_CHARS {
        return Vec::new();
    }

    let mut found: Vec<(Key, Hit)> = Vec::new();
    let consider_pane = |pane: usize, found: &mut Vec<_>| {
        let entry = &index.panes[pane];
        if let Some((tier, matched)) = entry.name.tier(&q, &q_joined, &entry.inherited) {
            found.push(((tier, 0, entry.name.literal(&q), entry.name.words.len(), pane, 0), Hit { pane, page: None, tier, matched }));
        }
    };
    let consider_pages = |pane: usize, found: &mut Vec<_>| {
        for (j, page) in index.panes[pane].pages.iter().enumerate() {
            if let Some((tier, matched)) = page.tier(&q, &q_joined, &[]) {
                found.push(((tier, 1, page.literal(&q), page.words.len(), pane, j), Hit { pane, page: Some(j), tier, matched }));
            }
        }
    };
    match scope {
        Scope::All | Scope::Scoped => {
            for pane in 0..index.panes.len() {
                consider_pane(pane, &mut found);
                consider_pages(pane, &mut found);
            }
        }
        Scope::Pane(i) if i < index.panes.len() => {
            consider_pane(i, &mut found);
            consider_pages(i, &mut found);
            for &child in &catalogue.panes[i].children {
                consider_pane(child, &mut found);
            }
        }
        Scope::Pane(_) => {}
    }
    found.sort_by_key(|(key, _)| *key);

    let (rows, per_pane) = match scope {
        Scope::All => (ALL_ROWS, PER_PANE),
        _ => (SCOPED_ROWS, usize::MAX),
    };
    let mut taken = std::collections::HashMap::<usize, usize>::new();
    let mut out = Vec::new();
    for (_, hit) in found {
        let n = taken.entry(hit.pane).or_default();
        if *n >= per_pane {
            continue;
        }
        *n += 1;
        out.push(hit);
        if out.len() >= rows {
            break;
        }
    }
    out
}

/// One pane opened with → and nothing typed: the pane itself, then its pages by title — or, for
/// General, the panes it holds, in its own order.
fn listed(catalogue: &Catalogue, i: usize) -> Vec<Hit> {
    let Some(pane) = catalogue.panes.get(i) else { return Vec::new() };
    let mut out = vec![Hit { pane: i, page: None, tier: 0, matched: None }];
    out.extend(pane.children.iter().map(|&c| Hit { pane: c, page: None, tier: 0, matched: None }));
    let mut pages: Vec<(String, usize)> = pane.pages.iter().enumerate().map(|(j, p)| (folded_key(&p.title), j)).collect();
    pages.sort();
    out.extend(pages.into_iter().map(|(_, j)| Hit { pane: i, page: Some(j), tier: 0, matched: None }));
    out.truncate(SCOPED_ROWS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        words(s)
    }

    #[test]
    fn every_dash_is_one_word() {
        assert_eq!(w("Wi‑Fi"), ["wifi"]);
        assert_eq!(w("wi-fi"), ["wifi"]);
        assert_eq!(w("WIFI"), ["wifi"]);
        assert_eq!(w("Écran — Résolution"), ["ecran", "resolution"]);
    }

    #[test]
    fn a_word_matches_its_start_its_plural_and_a_slightly_longer_typing() {
        assert!(word_matches("disp", "displays"));
        assert!(word_matches("display", "displays"));
        assert!(word_matches("displays", "display"));
        assert!(word_matches("recording", "record"));
        assert!(!word_matches("automation", "auto"), "four letters is not enough of `automation`");
        assert!(word_matches("bat", "battery"));
        assert!(!word_matches("x", "y"));
    }

    /// `es` is a plural's ending only after s, x, z, ch or sh; otherwise the plural is the `s`.
    /// `notes` folded to `not` and found "Do Not Disturb" (re-check #14).
    #[test]
    fn a_plural_folds_to_its_singular_and_never_to_another_word() {
        for (plural, one) in [
            ("notes", "note"),
            ("times", "time"),
            ("names", "name"),
            ("lines", "line"),
            ("files", "file"),
            ("displays", "display"),
            ("boxes", "box"),
            ("switches", "switch"),
            ("glasses", "glass"),
            ("brushes", "brush"),
        ] {
            assert_eq!(singular(plural), one, "{plural}");
        }
        let dnd = Named::new("Do Not Disturb", &[]);
        for typed in ["notes", "times", "names", "files"] {
            assert_eq!(dnd.tier(&w(typed), typed, &[]), None, "{typed} is not `not`");
        }
    }

    #[test]
    fn the_name_exactly_beats_the_start_of_a_name() {
        let named = Named::new("Displays", &[]);
        assert_eq!(named.tier(&w("display"), "display", &[]), Some((0, None)));
        assert_eq!(named.tier(&w("disp"), "disp", &[]), Some((1, None)));
        let sleep = Named::new("Sleep Displays", &[]);
        assert_eq!(sleep.tier(&w("display"), "display", &[]), Some((3, None)));
    }
}
