//! "Take me back", the link half: a page URL that scrolls to the copied text, and the copy as a
//! Markdown quote that links to it.
//!
//! ## The text fragment (WICG Scroll-to-Text-Fragment)
//!
//! `#:~:text=[prefix-,]start[,end][,-suffix]`. Supported by Chrome 80, Edge, Safari 16.1 and
//! Firefox 131 (MDN's compatibility data), so it works in every browser Dibs can take a URL
//! from. Rules this follows, from the spec and Chromium's own generator:
//!
//! - **Encoding (§3.3).** Only `[A-Za-z0-9]` and a handful of punctuation may stand as
//!   themselves; `-`, `,`, `&`, space, `%`, `#` and every non-ASCII character must be
//!   percent-encoded as UTF-8. This encodes everything but `[A-Za-z0-9._~]`, a subset of what is
//!   allowed, so it is valid however the spec's list moves — and it also keeps `(` `)` out of a
//!   Markdown link's target.
//! - **One block per term (§3.6.1).** `start` alone must match inside a single block (a
//!   paragraph, a list item); a `start,end` range may span blocks. So a copy of several
//!   paragraphs links its first words to its last, never the whole text.
//! - **Length.** No limit in the spec, which advises an exact match under 300 characters;
//!   Chromium's generator caps an exact match at 300 and a range's terms at 10 words. This uses
//!   an exact match up to [`EXACT_MAX_CHARS`] in one block, and otherwise a range of
//!   [`RANGE_WORDS`] words each end.
//! - **Matching is on rendered text, case- and accent-insensitively**, with whitespace collapsed
//!   — so whitespace is collapsed here, and list markers a copy can begin with (`•`, `1.`) are
//!   dropped, because the page draws them with `::marker` and they are not text to find.
//!
//! A browser that cannot find the text opens the page at its top, which is still the page.

/// The longest text matched exactly, in characters, when it is all in one block.
pub const EXACT_MAX_CHARS: usize = 300;
/// How many words each end of a range is.
pub const RANGE_WORDS: usize = 5;
/// The longest link this builds, in bytes. Chromium takes 2 MiB, but a link is pasted and read;
/// past this it is the page without the fragment.
pub const LINK_MAX_BYTES: usize = 4_096;

/// Percent-encode a term of a text directive: everything but `[A-Za-z0-9._~]`, as UTF-8.
pub fn encode_term(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for byte in term.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'~' => out.push(*byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// The copied text as the blocks a page draws: one per non-empty line, whitespace collapsed,
/// a leading list marker dropped, and the characters a page never draws as text removed.
pub fn blocks(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let cleaned: String = line
                .chars()
                // Zero-width characters and the BOM are not rendered text.
                .filter(|c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'))
                .map(|c| if c.is_whitespace() { ' ' } else { c })
                .collect();
            let words: Vec<&str> = cleaned.split_whitespace().collect();
            let words = strip_list_marker(&words);
            words.join(" ")
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// `•`, `◦`, `▪`, `-`, `*`, `–`, `1.`, `2)`, `a.` as a line's first word, which a page draws as
/// a `::marker` rather than as text to find.
fn strip_list_marker<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
    let Some(first) = words.first() else { return words };
    let marker = matches!(*first, "•" | "◦" | "▪" | "‣" | "-" | "*" | "–" | "—" | "·")
        || {
            let body = first.trim_end_matches(['.', ')']);
            first.len() > body.len()
                && first.len() - body.len() == 1
                && !body.is_empty()
                && body.len() <= 3
                && (body.chars().all(|c| c.is_ascii_digit())
                    || (body.len() == 1 && body.chars().all(|c| c.is_ascii_alphabetic())))
        };
    if marker && words.len() > 1 {
        &words[1..]
    } else {
        words
    }
}

/// The text directive for a copy — `text=…` without the `#:~:` — or `None` for one with no text.
pub fn text_directive(copied: &str) -> Option<String> {
    let blocks = blocks(copied);
    let first = blocks.first()?;
    let last = blocks.last()?;
    if blocks.len() == 1 && first.chars().count() <= EXACT_MAX_CHARS {
        return Some(format!("text={}", encode_term(first)));
    }
    let start_words: Vec<&str> = first.split(' ').take(RANGE_WORDS).collect();
    let end_words: Vec<&str> = {
        let words: Vec<&str> = last.split(' ').collect();
        // Within one block the end must come after the start: a short paragraph that is all
        // start has no separate end, and matches exactly on its first words instead.
        let skip = if blocks.len() == 1 {
            words.len().saturating_sub(RANGE_WORDS).max(start_words.len().min(words.len()))
        } else {
            words.len().saturating_sub(RANGE_WORDS)
        };
        words[skip..].to_vec()
    };
    let start = start_words.join(" ");
    if end_words.is_empty() {
        return Some(format!("text={}", encode_term(&start)));
    }
    Some(format!("text={},{}", encode_term(&start), encode_term(&end_words.join(" "))))
}

/// The page, opened at the copied text: `url#:~:text=…`.
///
/// `url` is a kept page URL (`source::sanitize` — so it has no fragment of its own). When the
/// copy has no text to find, or the link would be longer than [`LINK_MAX_BYTES`], it is the page
/// as it is.
pub fn link(url: &str, copied: &str) -> String {
    let Some(directive) = text_directive(copied) else {
        return url.to_owned();
    };
    let base = url.split('#').next().unwrap_or(url);
    let linked = format!("{base}#:~:{directive}");
    if linked.len() > LINK_MAX_BYTES {
        base.to_owned()
    } else {
        linked
    }
}

/// The copy as a Markdown quote that links to where it was copied:
///
/// ```text
/// > first line
/// > second line
///
/// — [example.com](https://example.com/post#:~:text=first%20line,second%20line)
/// ```
///
/// Every line is quoted, blank ones as a bare `>`, so the quote stays one block. The link's text
/// is the page's host — the pasteboard carries no page title — with Markdown's bracket and
/// backslash escaped.
pub fn quote_markdown(copied: &str, url: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = copied.trim_matches(['\n', '\r']).lines().collect();
    for line in &lines {
        let line = line.trim_end();
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
    let label = super::source::host(url).unwrap_or_else(|| url.to_owned());
    let label = label.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    let target = link(url, copied).replace('(', "%28").replace(')', "%29").replace(' ', "%20");
    out.push('\n');
    out.push_str(&format!("— [{label}]({target})"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_syntax_characters_and_everything_non_ascii_are_encoded() {
        assert_eq!(encode_term("a-b,c&d e%f#g"), "a%2Db%2Cc%26d%20e%25f%23g");
        assert_eq!(encode_term("café"), "caf%C3%A9");
        assert_eq!(encode_term("v1.2_x~"), "v1.2_x~");
        assert_eq!(encode_term("(see)"), "%28see%29");
    }

    #[test]
    fn a_short_copy_in_one_block_matches_exactly() {
        assert_eq!(
            link("https://example.com/post", "The quick  brown\tfox"),
            "https://example.com/post#:~:text=The%20quick%20brown%20fox"
        );
    }

    #[test]
    fn a_copy_of_several_paragraphs_links_its_first_words_to_its_last() {
        let copied = "First paragraph starts here and goes on.\n\nSecond one.\nAnd the third ends right about here.";
        assert_eq!(
            text_directive(copied).as_deref(),
            Some("text=First%20paragraph%20starts%20here%20and,third%20ends%20right%20about%20here.")
        );
    }

    #[test]
    fn a_long_paragraph_is_a_range_inside_its_one_block() {
        let words: Vec<String> = (0..80).map(|i| format!("w{i}")).collect();
        let copied = words.join(" ");
        assert!(copied.chars().count() > EXACT_MAX_CHARS);
        assert_eq!(text_directive(&copied).as_deref(), Some("text=w0%20w1%20w2%20w3%20w4,w75%20w76%20w77%20w78%20w79"));
    }

    #[test]
    fn list_markers_and_invisible_characters_are_not_searched_for() {
        assert_eq!(text_directive("• Buy milk").as_deref(), Some("text=Buy%20milk"));
        assert_eq!(text_directive("1. Preheat the oven").as_deref(), Some("text=Preheat%20the%20oven"));
        assert_eq!(text_directive("\u{200B}zero\u{FEFF}width").as_deref(), Some("text=zerowidth"));
        // A number that is the text, not a marker, stays.
        assert_eq!(text_directive("2026.").as_deref(), Some("text=2026."));
        assert_eq!(text_directive("- ").as_deref(), Some("text=%2D"));
    }

    #[test]
    fn a_copy_with_no_text_links_the_page_itself() {
        assert_eq!(link("https://example.com/", "  \n\t "), "https://example.com/");
    }

    #[test]
    fn a_page_s_own_fragment_never_survives_into_the_link() {
        assert_eq!(link("https://example.com/a#top", "hi"), "https://example.com/a#:~:text=hi");
    }

    #[test]
    fn a_link_too_long_to_paste_is_the_page() {
        let url = format!("https://example.com/{}", "p".repeat(LINK_MAX_BYTES));
        assert_eq!(link(&url, "words"), url);
    }

    #[test]
    fn the_quote_keeps_every_line_and_links_back() {
        let q = quote_markdown("Line one\n\nLine (two)", "https://www.example.com/post");
        assert_eq!(
            q,
            "> Line one\n>\n> Line (two)\n\n— [example.com](https://www.example.com/post#:~:text=Line%20one,Line%20%28two%29)"
        );
    }

    proptest::proptest! {
        /// Whatever was copied, the link is the page, then at most one fragment directive, and
        /// nothing in it a browser would read as the directive's own syntax.
        #[test]
        fn the_link_is_always_the_page_and_one_well_formed_directive(copied in "\\PC{0,400}") {
            let url = "https://example.com/p?q=1";
            let out = link(url, &copied);
            proptest::prop_assert!(out.starts_with(url));
            let rest = &out[url.len()..];
            if !rest.is_empty() {
                let directive = rest.strip_prefix("#:~:text=").expect("one directive");
                let terms: Vec<&str> = directive.split(',').collect();
                proptest::prop_assert!(terms.len() == 1 || terms.len() == 2);
                for term in terms {
                    proptest::prop_assert!(!term.is_empty());
                    proptest::prop_assert!(term.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~%".contains(&b)));
                }
            }
        }
    }
}
