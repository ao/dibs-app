//! What `/usr/bin/shortcuts list --show-identifiers` prints, read.
//!
//! One shortcut per line, its name and then its identifier in parentheses — measured on this Mac
//! (macOS 26.7.1, 2026-10-28):
//!
//! ```text
//! Take a Break (6BD27B46-3F85-4A42-B8B1-04781446C6A7)
//! What’s a shortcut? (206F9CE9-1652-402F-9B08-7083A95D4513)
//! ```
//!
//! ## Why the identifier is the part that matters
//!
//! A shortcut is **run by its identifier, never by its name** (`run.rs`). A name is the user's
//! own text and can be anything Shortcuts allows: `-h`, `--input-path`, `Convert (fast)`, a name
//! two shortcuts share. Handing a name to `shortcuts run` would let a shortcut called `--help`
//! be read as a flag, and two shortcuts with one name would run whichever the tool found first.
//! The identifier is a UUID, so it is hex and dashes and nothing else — this parser refuses any
//! line whose last parenthesis does not hold exactly that, which is what makes the argv in
//! `run.rs` safe by construction rather than by quoting.
//!
//! So the line is read **from the end**: the last ` (` before a final `)` opens the identifier,
//! and everything before it is the name, parentheses and all.
//!
//! ## Bounded
//!
//! The tool's output is untrusted bytes as far as this parser knows (a fuzz target,
//! `fuzz/fuzz_targets/shortcuts_list.rs`, holds it to that). At most [`MAX_SHORTCUTS`] are kept,
//! names are cut at [`MAX_NAME_CHARS`], and control and direction-override characters are taken
//! out of a name, because a name is drawn in a row and a U+202E can make one row read as
//! another. A line that is not a shortcut is counted in [`Listing::unread`], never guessed at.

/// The most shortcuts one listing keeps. Several times any library seen; past it the rest are
/// counted in [`Listing::unread`] rather than held.
pub const MAX_SHORTCUTS: usize = 5_000;

/// The longest name kept, in characters. Shortcuts' own editor stops well short of it; a longer
/// one is cut and ends in `…`.
pub const MAX_NAME_CHARS: usize = 200;

/// One shortcut in the user's library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// As the user named it, made safe to draw.
    pub name: String,
    /// Its identifier, upper-case: `6BD27B46-3F85-4A42-B8B1-04781446C6A7`. What `run` is given.
    pub id: String,
}

/// A whole listing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// In the order the tool printed them, which is the library's own order.
    pub shortcuts: Vec<Shortcut>,
    /// Lines with something on them that were not a shortcut, plus any past [`MAX_SHORTCUTS`]
    /// and any repeat of an identifier already read.
    pub unread: usize,
}

/// Read a listing. Never fails: what cannot be read is counted, not guessed.
pub fn parse(stdout: &[u8]) -> Listing {
    let mut listing = Listing::default();
    let mut seen = std::collections::HashSet::new();
    for raw in stdout.split(|b| *b == b'\n') {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Some(shortcut) = read_line(&String::from_utf8_lossy(raw)) else {
            listing.unread += 1;
            continue;
        };
        if listing.shortcuts.len() >= MAX_SHORTCUTS || !seen.insert(shortcut.id.clone()) {
            listing.unread += 1;
            continue;
        }
        listing.shortcuts.push(shortcut);
    }
    listing
}

/// `Name (UUID)`, read from the end: the last ` (` opens the identifier.
fn read_line(line: &str) -> Option<Shortcut> {
    let inner = line.trim_end().strip_suffix(')')?;
    let open = inner.rfind(" (")?;
    let id = &inner[open + 2..];
    if !is_identifier(id) {
        return None;
    }
    let name = safe_name(&inner[..open]);
    (!name.is_empty()).then(|| Shortcut { name, id: id.to_ascii_uppercase() })
}

/// Whether `text` is a UUID in its canonical 8-4-4-4-12 form, in either case.
pub fn is_identifier(text: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let mut parts = text.split('-');
    GROUPS.iter().all(|&len| parts.next().is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit())))
        && parts.next().is_none()
}

/// A name with what cannot be drawn safely taken out, trimmed and cut to [`MAX_NAME_CHARS`].
fn safe_name(raw: &str) -> String {
    let kept: String = raw.chars().filter(|&c| !c.is_control() && !invisible(c)).collect();
    let kept = kept.trim();
    if kept.chars().count() <= MAX_NAME_CHARS {
        return kept.to_owned();
    }
    let mut cut: String = kept.chars().take(MAX_NAME_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Characters that change how text around them is drawn, or are drawn as nothing: the bidi
/// embeddings, overrides and isolates (U+202A–U+202E, U+2066–U+2069), the bidi marks, and the
/// zero-width space, joiners and no-break space.
fn invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn line(name: &str, id: &str) -> String {
        format!("{name} ({id})\n")
    }

    const ID_A: &str = "6BD27B46-3F85-4A42-B8B1-04781446C6A7";
    const ID_B: &str = "206F9CE9-1652-402F-9B08-7083A95D4513";

    #[test]
    fn the_listing_this_mac_printed_reads_as_four_shortcuts() {
        // Verbatim from `/usr/bin/shortcuts list --show-identifiers` on 2026-10-28, curly
        // apostrophe and question mark included.
        let out = "Take a Break (6BD27B46-3F85-4A42-B8B1-04781446C6A7)\n\
                   Text Last Image (F0BB15B4-65BE-4BB1-89FB-31EA7D5BB15C)\n\
                   Shazam shortcut (BEF2B5E2-B6A2-4A97-8E08-5ECAA8726E94)\n\
                   What\u{2019}s a shortcut? (206F9CE9-1652-402F-9B08-7083A95D4513)\n";
        let listing = parse(out.as_bytes());
        assert_eq!(listing.unread, 0);
        let names: Vec<&str> = listing.shortcuts.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Take a Break", "Text Last Image", "Shazam shortcut", "What\u{2019}s a shortcut?"]);
        assert_eq!(listing.shortcuts[3].id, ID_B);
    }

    #[test]
    fn a_name_with_parentheses_of_its_own_keeps_them_because_the_line_is_read_from_the_end() {
        let listing = parse(line("Convert (fast) (beta)", ID_A).as_bytes());
        assert_eq!(listing.shortcuts, [Shortcut { name: "Convert (fast) (beta)".into(), id: ID_A.into() }]);
    }

    #[test]
    fn a_name_that_looks_like_a_flag_is_only_a_name() {
        // The identifier is what runs (`run.rs`), so a shortcut called `--input-path` is drawn
        // as itself and can never become an argument.
        let listing = parse(line("--input-path", ID_A).as_bytes());
        assert_eq!(listing.shortcuts[0].name, "--input-path");
        assert_eq!(listing.shortcuts[0].id, ID_A);
    }

    #[test]
    fn a_lower_case_identifier_is_read_and_kept_upper_case() {
        let listing = parse(line("Mixed", &ID_A.to_lowercase()).as_bytes());
        assert_eq!(listing.shortcuts[0].id, ID_A);
    }

    #[test]
    fn a_line_without_an_identifier_is_counted_and_never_guessed_at() {
        // The plain `shortcuts list` form, a truncated line, a non-UUID in the parentheses, and
        // an identifier with no name before it.
        let out = format!(
            "Take a Break\nHalf ({}\nNot a uuid (1234)\n ({ID_A})\n{}",
            &ID_A[..20],
            line("Real", ID_B)
        );
        let listing = parse(out.as_bytes());
        assert_eq!(listing.shortcuts.len(), 1);
        assert_eq!(listing.shortcuts[0].name, "Real");
        assert_eq!(listing.unread, 4);
    }

    #[test]
    fn blank_lines_and_windows_line_endings_are_not_shortcuts_and_not_errors() {
        let out = format!("\n\r\n{}\r\n\n", line("One", ID_A).trim_end());
        let listing = parse(out.as_bytes());
        assert_eq!(listing.shortcuts.len(), 1);
        assert_eq!(listing.shortcuts[0].name, "One");
        assert_eq!(listing.unread, 0);
    }

    #[test]
    fn the_same_identifier_twice_is_kept_once() {
        let out = format!("{}{}", line("First", ID_A), line("Second", ID_A));
        let listing = parse(out.as_bytes());
        assert_eq!(listing.shortcuts.len(), 1);
        assert_eq!(listing.shortcuts[0].name, "First");
        assert_eq!(listing.unread, 1);
    }

    #[test]
    fn control_and_direction_override_characters_are_taken_out_of_a_name() {
        // U+202E would draw `Pay invoice` reversed onto the next row's text; a NUL or an escape
        // is nothing a person can read.
        let out = line("Pay\u{202e}eciovni\u{1b}[31m\u{0} now", ID_A);
        let listing = parse(out.as_bytes());
        assert_eq!(listing.shortcuts[0].name, "Payeciovni[31m now");
    }

    #[test]
    fn a_name_that_is_only_invisible_characters_is_not_a_shortcut() {
        let listing = parse(line("\u{202e}\u{200b} \t", ID_A).as_bytes());
        assert!(listing.shortcuts.is_empty());
        assert_eq!(listing.unread, 1);
    }

    #[test]
    fn a_very_long_name_is_cut_and_says_so() {
        let long = "x".repeat(MAX_NAME_CHARS * 3);
        let listing = parse(line(&long, ID_A).as_bytes());
        let name = &listing.shortcuts[0].name;
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
        assert!(name.ends_with('…'));
    }

    #[test]
    fn invalid_utf8_in_a_name_is_replaced_rather_than_losing_the_shortcut() {
        let mut out = b"Caf\xff (".to_vec();
        out.extend_from_slice(ID_A.as_bytes());
        out.extend_from_slice(b")\n");
        let listing = parse(&out);
        assert_eq!(listing.shortcuts[0].name, "Caf\u{fffd}");
    }

    #[test]
    fn no_more_than_the_bound_are_kept_and_the_rest_are_counted() {
        let mut out = String::new();
        for i in 0..MAX_SHORTCUTS + 7 {
            out.push_str(&line(&format!("S{i}"), &format!("00000000-0000-4000-8000-{i:012X}")));
        }
        let listing = parse(out.as_bytes());
        assert_eq!(listing.shortcuts.len(), MAX_SHORTCUTS);
        assert_eq!(listing.unread, 7);
    }

    #[test]
    fn an_identifier_is_exactly_the_canonical_uuid_shape() {
        assert!(is_identifier(ID_A));
        assert!(is_identifier(&ID_A.to_lowercase()));
        for not in ["", "6BD27B46", "6BD27B46-3F85-4A42-B8B1-04781446C6A", "6BD27B46-3F85-4A42-B8B1-04781446C6A77",
                    "6BD27B463F854A42B8B104781446C6A7", "6BD27B46-3F85-4A42-B8B1_04781446C6A7",
                    "GBD27B46-3F85-4A42-B8B1-04781446C6A7", " 6BD27B46-3F85-4A42-B8B1-04781446C6A7"] {
            assert!(!is_identifier(not), "{not:?}");
        }
    }

    fn uuid() -> impl Strategy<Value = String> {
        proptest::array::uniform16(any::<u8>()).prop_map(|b| {
            let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
            format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
        })
    }

    /// A name a person could give a shortcut: printable, no line break, not blank.
    fn name() -> impl Strategy<Value = String> {
        "[A-Za-z0-9 ()’?!&.,'-]{0,40}[A-Za-z0-9]"
            .prop_map(|s| s.trim().to_owned())
            .prop_filter("not blank", |s| !s.is_empty())
    }

    proptest! {
        #[test]
        fn whatever_the_tool_prints_parsing_never_panics_and_keeps_only_safe_shortcuts(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
            let listing = parse(&bytes);
            let lines = bytes.split(|b| *b == b'\n').count();
            prop_assert!(listing.shortcuts.len() <= lines);
            prop_assert!(listing.shortcuts.len() + listing.unread <= lines);
            for s in &listing.shortcuts {
                prop_assert!(is_identifier(&s.id), "{:?}", s.id);
                prop_assert_eq!(s.id.to_uppercase(), s.id.clone());
                prop_assert!(!s.name.trim().is_empty());
                prop_assert!(s.name.chars().count() <= MAX_NAME_CHARS);
                prop_assert!(!s.name.chars().any(|c| c.is_control()), "{:?}", s.name);
            }
        }

        #[test]
        fn a_library_printed_and_read_back_is_the_same_library(entries in proptest::collection::vec((name(), uuid()), 0..40)) {
            let mut seen = std::collections::HashSet::new();
            let unique: Vec<(String, String)> = entries.into_iter().filter(|(_, id)| seen.insert(id.clone())).collect();
            let printed: String = unique.iter().map(|(n, id)| line(n, id)).collect();
            let listing = parse(printed.as_bytes());
            prop_assert_eq!(listing.unread, 0);
            let read: Vec<(String, String)> = listing.shortcuts.into_iter().map(|s| (s.name, s.id)).collect();
            prop_assert_eq!(read, unique);
        }
    }
}
