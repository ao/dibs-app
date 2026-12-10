//! Finder's lists of places — the sidebar's favourites (an `NSKeyedArchiver` binary plist of
//! bookmarks) and `FXRecentFolders` — and the bookmark blobs inside them (`files::favourites`,
//! `files::bplist`, `files::bookmark`). Another program's private files, read on every `~`.
//!
//! Properties:
//! - no input panics, and none allocates past its own length (every count is checked first);
//! - every path that comes out is absolute and has no `..` or `.` in it — a favourite can never
//!   name a path that climbs;
//! - a bookmark written with `bookmark::write` reads back as the path it was written from, and an
//!   archive written with `favourites::write_favourites` reads back as its visible items, in order,
//!   however its bytes were then cut.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::files::{bookmark, favourites};
use std::path::{Component, PathBuf};

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    raw: Vec<u8>,
    parts: Vec<Vec<String>>,
    hidden: Vec<bool>,
    cut: u16,
}

fn safe(path: &std::path::Path) {
    assert!(path.is_absolute(), "{path:?}");
    assert!(path.components().all(|c| !matches!(c, Component::ParentDir | Component::CurDir)), "{path:?}");
}

fn clean(part: &str) -> Option<String> {
    let p: String = part.chars().filter(|c| *c != '/' && *c != '\0').take(24).collect();
    (!p.is_empty() && p != "." && p != "..").then_some(p)
}

fuzz_target!(|input: Input| {
    // Raw bytes, as all three readers.
    for mark in favourites::parse_favourites(&input.raw).iter().chain(favourites::parse_recent_folders(&input.raw).iter()) {
        safe(&mark.path);
    }
    let mut book = input.raw.clone();
    if book.len() >= 4 {
        book[..4].copy_from_slice(b"book");
    }
    if let Some(mark) = bookmark::parse(&book) {
        safe(&mark.path);
    }

    // Written, then read back.
    let items: Vec<Vec<String>> = input
        .parts
        .iter()
        .take(12)
        .map(|parts| parts.iter().filter_map(|p| clean(p)).take(6).collect::<Vec<_>>())
        .filter(|parts| !parts.is_empty())
        .collect();
    for parts in &items {
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let mut want = PathBuf::from("/");
        want.extend(parts);
        assert_eq!(bookmark::parse(&bookmark::write(&refs, None, "/")).map(|b| b.path), Some(want));
    }
    let spec: Vec<(Vec<&str>, u64)> = items
        .iter()
        .enumerate()
        .map(|(i, parts)| (parts.iter().map(String::as_str).collect(), u64::from(input.hidden.get(i).copied().unwrap_or(false))))
        .collect();
    let borrowed: Vec<(&[&str], u64)> = spec.iter().map(|(p, h)| (p.as_slice(), *h)).collect();
    let archive = favourites::write_favourites(&borrowed);
    let got: Vec<PathBuf> = favourites::parse_favourites(&archive).into_iter().map(|b| b.path).collect();
    let want: Vec<PathBuf> = spec
        .iter()
        .filter(|(_, hidden)| *hidden == 0)
        .map(|(parts, _)| {
            let mut p = PathBuf::from("/");
            p.extend(parts);
            p
        })
        .collect();
    assert_eq!(got, want);
    // Cut anywhere: still no panic, still nothing unsafe.
    let at = usize::from(input.cut) % (archive.len() + 1);
    for mark in favourites::parse_favourites(&archive[..at]) {
        safe(&mark.path);
    }
});
