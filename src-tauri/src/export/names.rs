//! File names for an export: readable, safe on every file system a user is likely to copy them to,
//! and never two the same in one folder (parity checklist row 380).

use std::collections::HashSet;

/// The most characters a name keeps, before its extension: long enough to recognise a clip by its
/// first words, short of every file system's limit once a number and an extension are added.
pub const MAX_NAME_CHARS: usize = 120;

/// `raw` as a file name: `/`, `:`, `\`, NUL and every control character become `-` (a `/` is a
/// folder, a `:` is how Finder shows one, and a newline in a name breaks every script that lists
/// the folder); leading dots go, so no name is hidden; at most [`MAX_NAME_CHARS`] characters, cut on
/// a character, never inside one; and an empty name is `Untitled`.
pub fn safe_name(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| if matches!(c, '/' | ':' | '\\') || c.is_control() { '-' } else { c })
        .collect();
    let trimmed = replaced.trim().trim_start_matches('.').trim_start();
    let cut: String = trimmed.chars().take(MAX_NAME_CHARS).collect();
    let cut = cut.trim_end();
    if cut.is_empty() {
        "Untitled".to_owned()
    } else {
        cut.to_owned()
    }
}

/// The names given out in one folder, case-folded: macOS's file systems are case-insensitive by
/// default, so `Note.md` and `note.md` are one file there.
#[derive(Default)]
pub struct Taken(HashSet<String>);

impl Taken {
    pub fn new() -> Self {
        Self::default()
    }

    /// `stem.ext`, or `stem 2.ext`, `stem 3.ext`… — the first nobody in this folder has.
    pub fn claim(&mut self, stem: &str, ext: &str) -> String {
        let mut n = 1u32;
        loop {
            let name = match n {
                1 => format!("{stem}.{ext}"),
                _ => format!("{stem} {n}.{ext}"),
            };
            if self.0.insert(name.to_lowercase()) {
                return name;
            }
            n += 1;
        }
    }

    /// Whether `name` is given out already, as [`Self::claim`] compares.
    pub fn has(&self, name: &str) -> bool {
        self.0.contains(&name.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_slashes_colons_nul_and_leading_dots_becomes_a_safe_file_name() {
        assert_eq!(safe_name("a/b:c\\d\0e\nf"), "a-b-c-d-e-f");
        assert_eq!(safe_name("..hidden"), "hidden", "a leading dot hides the file");
        assert_eq!(safe_name("  . spaced  "), "spaced");
        assert_eq!(safe_name(""), "Untitled");
        assert_eq!(safe_name("..."), "Untitled");
        assert_eq!(safe_name(&"x".repeat(500)).chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn two_items_with_one_title_get_two_files() {
        let mut taken = Taken::new();
        assert_eq!(taken.claim("Invoice", "txt"), "Invoice.txt");
        assert_eq!(taken.claim("Invoice", "txt"), "Invoice 2.txt");
        assert_eq!(taken.claim("Invoice", "txt"), "Invoice 3.txt");
        assert_eq!(taken.claim("Invoice", "md"), "Invoice.md", "another extension is another file");
    }

    #[test]
    fn names_differing_only_in_case_do_not_collide() {
        let mut taken = Taken::new();
        assert_eq!(taken.claim("Note", "md"), "Note.md");
        assert_eq!(taken.claim("note", "md"), "note 2.md");
        assert!(taken.has("NOTE.MD"));
    }

    #[test]
    fn a_name_is_cut_on_a_character_boundary() {
        let name = safe_name(&"é".repeat(300));
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
        assert!(name.chars().all(|c| c == 'é'));
        let emoji = safe_name(&"👍".repeat(200));
        assert_eq!(emoji.chars().count(), MAX_NAME_CHARS);
    }
}
