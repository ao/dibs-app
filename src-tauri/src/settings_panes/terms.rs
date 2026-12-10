//! System Settings' own search index: a pane's `.searchTerms` file, as pages.
//!
//! Each pane names a file (`SettingsExtensionAttributes.searchTermsFileName`) in each of its
//! `.lproj`s. It is a plist whose **keys are the URL anchors** and whose values list the rows
//! Settings' own search box shows, each with the words that find it:
//!
//! ```text
//! { nightShiftSection: { localizableStrings: [ { title: "Night Shift options",
//!                                                index: "night, shift, warm, … sunset, sunrise" } ] } }
//! ```
//!
//! One anchor can carry several rows (Displays' `ambienceSection` is "Display Brightness" and
//! "True Tone"); each is a page here, and both open the anchor.
//!
//! **Bounded**, because the same reader takes a third-party pane's file from the user-writable
//! `~/Library/PreferencePanes`: [`MAX_FILE_BYTES`] a file (Accessibility's, the largest, is
//! 158 KB), [`MAX_PAGES`] pages a pane, [`MAX_PHRASE_CHARS`] characters a phrase — some of
//! Accessibility's entries are paragraphs, which find everything — and [`MAX_PHRASES`] phrases a
//! page.

use std::path::Path;

pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_PAGES: usize = 4_000;
pub const MAX_PHRASE_CHARS: usize = 64;
pub const MAX_PHRASES: usize = 200;

/// One row of a pane's search index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The URL anchor — the file's key.
    pub anchor: String,
    /// What Settings' search shows for it, in the user's language.
    pub title: String,
    /// The words that find it.
    pub keywords: Vec<String>,
}

/// The pages in the `.searchTerms` file at `path`, or `None` when there is no such file or it is
/// not one (too big, a link, not a plist). An empty file is `Some` of nothing.
pub fn read(path: &Path) -> Option<Vec<Page>> {
    Some(parse(&super::read::plist_at(path, MAX_FILE_BYTES)?))
}

/// The pages of an already-parsed `.searchTerms` plist. Keys keep the file's order; a row with no
/// title is not a page, since a row has to be called something.
pub fn parse(value: &plist::Value) -> Vec<Page> {
    let Some(anchors) = value.as_dictionary() else {
        return Vec::new();
    };
    let mut pages = Vec::new();
    for (anchor, group) in anchors {
        if anchor.trim().is_empty() {
            continue;
        }
        let strings = group
            .as_dictionary()
            .and_then(|g| g.get("localizableStrings"))
            .and_then(plist::Value::as_array);
        for entry in strings.into_iter().flatten() {
            if pages.len() >= MAX_PAGES {
                return pages;
            }
            let Some(entry) = entry.as_dictionary() else { continue };
            let title = entry.get("title").and_then(plist::Value::as_string).unwrap_or("").trim();
            if title.is_empty() || title.chars().count() > MAX_PHRASE_CHARS * 2 {
                continue;
            }
            let index = entry.get("index").and_then(plist::Value::as_string).unwrap_or("");
            pages.push(Page { anchor: anchor.clone(), title: title.to_owned(), keywords: phrases(index) });
        }
    }
    pages
}

/// `index`, split on `,` and newlines, trimmed, without the empty, the over-long and repeats.
pub fn phrases(index: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for phrase in index.split([',', '\n', '\r']) {
        let phrase = phrase.trim();
        if phrase.is_empty() || phrase.chars().count() > MAX_PHRASE_CHARS {
            continue;
        }
        if out.iter().any(|seen| seen.eq_ignore_ascii_case(phrase)) {
            continue;
        }
        out.push(phrase.to_owned());
        if out.len() >= MAX_PHRASES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plist(xml: &str) -> plist::Value {
        plist::Value::from_reader_xml(xml.as_bytes()).unwrap()
    }

    #[test]
    fn each_row_of_an_anchor_is_a_page_and_rows_without_a_title_are_not() {
        let v = plist(
            r#"<plist><dict>
              <key>ambienceSection</key><dict><key>localizableStrings</key><array>
                <dict><key>title</key><string>Display Brightness</string><key>index</key><string>brighten, dimming</string></dict>
                <dict><key>title</key><string>True Tone</string><key>index</key><string>white balance</string></dict>
                <dict><key>title</key><string> </string><key>index</key><string>nothing</string></dict>
              </array></dict>
              <key>advancedSection</key><dict><key>localizableStrings</key><array>
                <dict><key>title</key><string>Advanced Settings</string><key>index</key><string></string></dict>
              </array></dict>
            </dict></plist>"#,
        );
        let pages = parse(&v);
        let titles: Vec<_> = pages.iter().map(|p| (p.anchor.as_str(), p.title.as_str())).collect();
        assert_eq!(
            titles,
            [("ambienceSection", "Display Brightness"), ("ambienceSection", "True Tone"), ("advancedSection", "Advanced Settings")]
        );
        assert_eq!(pages[0].keywords, ["brighten", "dimming"]);
        assert!(pages[2].keywords.is_empty());
    }

    #[test]
    fn a_paragraph_is_not_a_keyword() {
        let long = "x".repeat(MAX_PHRASE_CHARS + 1);
        assert_eq!(phrases(&format!("night, shift\nwarm,, {long}, Night")), ["night", "shift", "warm"]);
    }
}
