//! The field's file paths — `~/s/di/rea`, places by name — over a small fixed tree
//! (`files::matcher`, `files::complete`, `files::parse`).
//!
//! Properties:
//! - the matcher is sound: whatever matches has the typed letters in it, in order, case aside;
//!   a prefix is always found as one; a score never points outside the name;
//! - a path completes within its budget of folders listed — whatever it holds: `..`, `//`, NULs,
//!   bidi marks, a name ten thousand characters long — and never panics;
//! - every row it returns is inside the tree unless the path itself climbs with `..` (a guess never
//!   climbs out of it, and `~//etc` is `~/etc`, not `/etc`).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::files::complete::{self, Budget};
use dibs_lib::files::{disk, matcher, parse, FileQuery};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    name: String,
    typed: String,
    path: String,
    listings: u8,
}

fn tree() -> &'static PathBuf {
    static TREE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &TREE
        .get_or_init(|| {
            let root = tempfile::tempdir().unwrap();
            let home = std::fs::canonicalize(root.path()).unwrap().join("home");
            for d in ["src/dibs/docs", "src/mail", "Documents/Clients", "Library/CloudStorage/OneDrive-x/Customers", ".ssh"] {
                std::fs::create_dir_all(home.join(d)).unwrap();
            }
            for f in ["src/dibs/README.md", "src/dibs/thread.rs", "Documents/Q3 report.pdf"] {
                std::fs::write(home.join(f), "").unwrap();
            }
            std::os::unix::fs::symlink(home.join("src"), home.join("src/dibs/loop")).unwrap();
            (root, home)
        })
        .1
}

fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fuzz_target!(|input: Input| {
    // The matcher, alone. It matches and measures both sides composed (`matcher::composed`, so a
    // name stored decomposed matches the accent typed), and its positions count composed
    // characters, so the properties are stated over the same forms.
    if let Some(score) = matcher::score(&input.name, &input.typed) {
        let name = matcher::composed(&input.name);
        let hay: Vec<char> = name.chars().map(fold).collect();
        let mut i = 0;
        for c in matcher::composed(&input.typed).chars().map(fold) {
            let at = hay[i..].iter().position(|h| *h == c).expect("matched without its letters");
            i += at + 1;
        }
        assert_eq!(score.len, name.chars().count());
        assert!(score.at <= score.len);
    }
    let prefixed = format!("{}{}", input.typed, input.name);
    // A prefix is found as one, unless composing the two together changed the typed part itself:
    // `r` typed before a name that starts with a combining cedilla composes to `ŗ`, a different
    // letter, which accents are kept for (`Accents::Keep`).
    let typed_survives = matcher::composed(&prefixed).starts_with(&*matcher::composed(&input.typed));
    if !input.typed.is_empty() && typed_survives {
        assert!(matcher::score(&prefixed, &input.typed).is_some_and(|s| s.tier <= matcher::Tier::Prefix));
    }

    // A path, completed over the tree within its budget.
    let home = tree();
    let text = format!("~/{}", input.path.chars().take(512).collect::<String>());
    for query in parse(&text, home) {
        if let FileQuery::Complete { dir, partial } = query {
            let listings = usize::from(input.listings % 8);
            let mut budget = Budget { read_dirs: listings, entries: 2_000 };
            disk::reset();
            let rows = complete::path(&dir, &partial, home, 12, &mut budget);
            assert!(disk::counts().read_dirs <= listings, "{text:?}: {:?}", disk::counts());
            assert!(rows.len() <= 12);
            // The path as `parse` reads it — a trailing newline trimmed — climbing with `..` is the
            // user's own way up (`~/..` lists the folder above home), so only a path that does not
            // climb is held to the tree. Found by this target: `..\n`.
            if text.trim_end_matches(['\n', '\r']).split('/').any(|part| part == "..") {
                continue;
            }
            for row in rows {
                assert!(row.path.starts_with(Path::new(home)), "{text:?} escaped to {:?}", row.path);
            }
        }
    }
});
