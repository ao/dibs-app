//! What `/usr/bin/shortcuts list --show-identifiers` prints (`shortcuts::list::parse`), and the
//! matcher the field runs over what it read (`shortcuts::matching::matches`). The listing is a
//! child process's stdout: bytes, as far as Dibs knows, of any shape and any length.
//!
//! Properties:
//! - it never panics, and it is a function of its input;
//! - every shortcut kept has a canonical UUID for an identifier, upper-case — the only thing ever
//!   put on an argv (`run.rs`) — and a name that is not blank, has no control character and is
//!   within the bound;
//! - no more than the bound are kept, and what was read plus what was counted is at most the lines;
//! - the matcher, over what was read and with the same bytes as the query, stays within its caps
//!   and only hands over an input when the query really starts with that shortcut's whole name.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::shortcuts::list::{is_identifier, parse, MAX_NAME_CHARS, MAX_SHORTCUTS};
use dibs_lib::shortcuts::matching::{matches, Scope, ALL_CAP, SCOPED_CAP};

fuzz_target!(|bytes: &[u8]| {
    let listing = parse(bytes);
    assert_eq!(parse(bytes), listing, "two readings of one listing");
    assert!(listing.shortcuts.len() <= MAX_SHORTCUTS);
    let lines = bytes.split(|b| *b == b'\n').count();
    assert!(listing.shortcuts.len() + listing.unread <= lines);
    for shortcut in &listing.shortcuts {
        assert!(is_identifier(&shortcut.id), "{:?}", shortcut.id);
        assert_eq!(shortcut.id, shortcut.id.to_uppercase());
        assert!(!shortcut.name.trim().is_empty());
        assert!(shortcut.name.chars().count() <= MAX_NAME_CHARS);
        assert!(!shortcut.name.chars().any(char::is_control), "{:?}", shortcut.name);
    }
    let query = String::from_utf8_lossy(bytes);
    for (scope, cap) in [(Scope::All, ALL_CAP), (Scope::Scoped, SCOPED_CAP)] {
        let found = matches(&listing.shortcuts, &query, scope);
        assert!(found.len() <= cap);
        for m in &found {
            if m.input.is_some() {
                let typed = query.trim().to_lowercase();
                assert!(typed.starts_with(&format!("{} ", m.shortcut.name.to_lowercase())), "{query:?} gave {:?} an input", m.shortcut.name);
            }
        }
    }
});
