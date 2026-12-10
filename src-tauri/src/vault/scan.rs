//! Which files in a vault are notes, which are sync conflict copies, and which are left alone.
//!
//! ## Never indexed
//!
//! - **Dot folders and dot files** — `.obsidian` (Obsidian's settings), `.trash` (its own
//!   trash), `.stfolder` and `.stversions` (Syncthing's marker and its version history, which
//!   holds an old copy of every note), `.git`. Obsidian itself shows none of them.
//! - **The user's excluded files** (`userIgnoreFilters`).
//! - **Anything that is not `*.md`**, and **any `.md` over [`MAX_NOTE_BYTES`]** — a 1 MiB
//!   "note" is an export or a log, and indexing it would cost more than every real note.
//! - **Symlinks**, followed nowhere: a link out of the vault is not the vault.
//!
//! ## Conflict copies
//!
//! The owner's vault is synced by Syncthing and already holds 66 `*.sync-conflict-*` files.
//! Indexing them as notes would show every conflicted note twice, the stale copy often first.
//! So they are counted and listed, and never offered as notes:
//!
//! - Syncthing: `name.sync-conflict-20261027-101500-ABCDEFG.md`.
//! - Dropbox and others: `name (Ann's conflicted copy 2026-10-27).md` — matched without case.
//! - iCloud: `name 2.md` beside `name.md`. **Only with that sibling, and only when `name 1.md`
//!   does not exist:** Obsidian names its own duplicates `Untitled 1`, `Untitled 2`, … and a
//!   real note called `Chapter 2` must not vanish from search because `Chapter.md` exists.

use super::config::IgnoreFilter;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The largest file indexed as a note.
pub const MAX_NOTE_BYTES: u64 = 1024 * 1024;

/// A note's identity for the incremental scan: unchanged `mtime` and size means unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub mtime_ns: i64,
    pub size: i64,
}

impl Stamp {
    pub fn of(meta: &std::fs::Metadata) -> Self {
        Self::from_facts(crate::fs_anchor::Facts::from_metadata(meta))
    }

    pub fn from_facts(facts: crate::fs_anchor::Facts) -> Self {
        let mtime_ns = facts
            .modified
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        Self { mtime_ns, size: facts.len.min(i64::MAX as u64) as i64 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundNote {
    /// From the vault root, `/`-separated.
    pub rel: String,
    pub stamp: Stamp,
}

#[derive(Debug, Default, Clone)]
pub struct Walk {
    pub notes: Vec<FoundNote>,
    pub conflicts: Vec<String>,
    /// `.md` files over the size limit.
    pub too_large: u32,
    /// Notes whose bytes are in iCloud, not on this Mac ([`is_dataless`]): never read, so
    /// never downloaded, and left in the index as they were when last read.
    pub dataless: Vec<String>,
    /// Paths whose directory walk or metadata read was refused. A directory path protects every
    /// cached note below it from being mistaken for a deletion.
    pub refused: Vec<String>,
}

/// Whether a file's contents are in iCloud rather than on this disk ("Optimise Mac Storage").
///
/// Its name and size are here and a `stat` is free; **reading it makes macOS download it**,
/// and a vault walk that read every evicted note would pull the whole vault down over the
/// network behind the user's back. Always `false` off macOS.
pub fn is_dataless(meta: &std::fs::Metadata) -> bool {
    crate::fs_anchor::Facts::from_metadata(meta).is_dataless()
}

/// The rules for one vault, from its settings.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub ignore: Vec<IgnoreFilter>,
    /// No exclusion list has ever been read successfully for this vault.
    exclude_all: bool,
}

impl Rules {
    pub fn from_filters(ignore: Vec<IgnoreFilter>) -> Self {
        Self { ignore, exclude_all: false }
    }

    pub fn fail_closed() -> Self {
        Self { ignore: Vec::new(), exclude_all: true }
    }

    /// Whether vault search is paused because no exclusion boundary can be applied safely.
    pub fn paused(&self) -> bool {
        self.exclude_all
    }

    /// Whether a vault-relative path is outside what Dibs reads: a dot component anywhere,
    /// an excluded file, or every path while the privacy-bearing config is unknown.
    ///
    /// Byte-exact, for the walk and the local index, and deliberately not
    /// `excludes_on_volume(rel, true)`: that composes, and rebuilds each regex to do it (R23A-3),
    /// which the walk would pay on every entry. What reaches a provider is the gate's call
    /// (decision 11), so a less exact local list only affects what Dibs shows.
    pub fn excludes(&self, rel: &str) -> bool {
        self.paused_or_hidden(rel) || self.ignore.iter().any(|filter| filter.excludes(rel))
    }

    /// The provider gate's exclusion check, under the opened vault volume's rules for what counts
    /// as one name: canonical spellings always, case only where the volume folds it.
    pub fn excludes_on_volume(&self, rel: &str, case_sensitive: bool) -> bool {
        self.paused_or_hidden(rel)
            || self.ignore.iter().any(|filter| filter.excludes_on_volume(rel, case_sensitive))
    }

    fn paused_or_hidden(&self, rel: &str) -> bool {
        self.exclude_all || rel.split('/').any(|part| part.starts_with('.'))
    }
}

/// `rel` from `root` to `path`, `/`-separated; `None` if `path` is not under `root` or a
/// component is not valid UTF-8 (such a name cannot be written in an `obsidian://` URI or a
/// link anyway).
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rest.components() {
        match c {
            std::path::Component::Normal(s) => parts.push(s.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Whether a file name is markdown, by extension, without case.
pub fn is_markdown(name: &str) -> bool {
    name.len() > 3 && name[name.len() - 3..].eq_ignore_ascii_case(".md")
}

/// Whether `rel` names a sync conflict copy. `exists` answers for a sibling path, so the
/// iCloud rule can look beside it.
pub fn is_conflict_copy(rel: &str, exists: impl Fn(&str) -> bool) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if name.contains(".sync-conflict-") {
        return true;
    }
    if name.to_lowercase().contains("conflicted copy") {
        return true;
    }
    let Some(stem) = name.strip_suffix(".md").or_else(|| name.strip_suffix(".MD")) else {
        return false;
    };
    let Some((base, n)) = stem.rsplit_once(' ') else {
        return false;
    };
    if base.is_empty() || !matches!(n, "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") {
        return false;
    }
    let dir = rel.strip_suffix(name).unwrap_or("");
    exists(&format!("{dir}{base}.md")) && !exists(&format!("{dir}{base} 1.md"))
}

/// Walk a vault. Errors on individual entries (a folder that cannot be read) skip that entry;
/// the walk itself does not fail.
pub fn walk(root: &Path, rules: &Rules) -> Walk {
    walk_with(root, root, rules, &is_dataless)
}

/// [`walk`], of `from` (the root or a folder inside it), with the dataless test passed in so
/// a test can be iCloud.
pub fn walk_with(root: &Path, from: &Path, rules: &Rules, dataless: &dyn Fn(&std::fs::Metadata) -> bool) -> Walk {
    let mut found: Vec<(String, Stamp)> = Vec::new();
    let mut too_large = 0;
    let mut evicted = Vec::new();
    let walker = walkdir::WalkDir::new(from).follow_links(false).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        match relative(root, entry.path()) {
            Some(rel) => !rules.excludes(&rel),
            None => false,
        }
    });
    let mut refused = Vec::new();
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let rel = error
                    .path()
                    .and_then(|path| relative(root, path))
                    .unwrap_or_default();
                refused.push(rel);
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str() else { continue };
        if !is_markdown(name) {
            continue;
        }
        let Some(rel) = relative(root, entry.path()) else { continue };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => {
                refused.push(rel);
                continue;
            }
        };
        if meta.len() > MAX_NOTE_BYTES {
            too_large += 1;
            continue;
        }
        if dataless(&meta) {
            evicted.push(rel);
            continue;
        }
        found.push((rel, Stamp::of(&meta)));
    }

    // The sibling test sees evicted notes too: `Plan.md` in iCloud still makes `Plan 2.md` a copy.
    let names: HashSet<&str> = found.iter().map(|(rel, _)| rel.as_str()).chain(evicted.iter().map(String::as_str)).collect();
    let exists = |p: &str| names.contains(p) || absolute(root, p).is_file();
    let mut walk = Walk { too_large, ..Walk::default() };
    let mut conflicts = Vec::new();
    let mut notes = Vec::new();
    for (rel, stamp) in &found {
        if is_conflict_copy(rel, exists) {
            conflicts.push(rel.clone());
        } else {
            notes.push(FoundNote { rel: rel.clone(), stamp: *stamp });
        }
    }
    conflicts.sort();
    notes.sort_by(|a, b| a.rel.cmp(&b.rel));
    walk.notes = notes;
    walk.conflicts = conflicts;
    evicted.sort();
    refused.sort();
    refused.dedup();
    walk.dataless = evicted;
    walk.refused = refused;
    walk
}

/// The absolute path of a vault-relative one.
pub fn absolute(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str, body: &str) {
        let p = absolute(root, rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    #[test]
    fn conflict_copies_are_recognised_in_all_three_spellings() {
        let none = |_: &str| false;
        assert!(is_conflict_copy("Daily/2026-10-01.sync-conflict-20261001-101500-ABCDEFG.md", none));
        assert!(is_conflict_copy("Plan (Ann's conflicted copy 2026-10-27).md", none));
        assert!(is_conflict_copy("Plan (Conflicted copy 2026-10-27 101500).md", none));
        let siblings = |p: &str| p == "Notes/Plan.md";
        assert!(is_conflict_copy("Notes/Plan 2.md", siblings));
        assert!(!is_conflict_copy("Notes/Plan 2.md", none), "no Plan.md beside it: a real note");
        let numbered = |p: &str| p == "Untitled.md" || p == "Untitled 1.md";
        assert!(!is_conflict_copy("Untitled 2.md", numbered), "Obsidian's own numbering");
        assert!(!is_conflict_copy("Chapter 12.md", |p| p == "Chapter.md"));
        assert!(!is_conflict_copy("Plan.md", none));
    }

    #[test]
    fn the_walk_keeps_notes_counts_conflicts_and_skips_everything_else() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(root, "Welcome.md", "hi");
        touch(root, "Daily/2026-10-27.md", "today");
        touch(root, "Daily/2026-10-27.sync-conflict-20261027-090000-AAAAAAA.md", "old");
        touch(root, ".obsidian/workspace.md", "settings");
        touch(root, ".trash/gone.md", "trash");
        touch(root, ".stfolder/x.md", "marker");
        touch(root, ".stversions/Welcome~20261001.md", "version");
        touch(root, "Archive/old.md", "excluded");
        touch(root, "Attachments/pic.png", "png");
        touch(root, "Upper.MD", "caps");
        fs::write(absolute(root, "big.md"), vec![b'a'; (MAX_NOTE_BYTES + 1) as usize]).unwrap();

        let rules = Rules::from_filters(vec![IgnoreFilter::parse("Archive/").unwrap()]);
        let walk = walk(root, &rules);
        let rels: Vec<&str> = walk.notes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(rels, vec!["Daily/2026-10-27.md", "Upper.MD", "Welcome.md"]);
        assert_eq!(walk.conflicts, vec!["Daily/2026-10-27.sync-conflict-20261027-090000-AAAAAAA.md"]);
        assert_eq!(walk.too_large, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_neither_followed_nor_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        touch(outside.path(), "secret.md", "outside");
        touch(dir.path(), "real.md", "inside");
        std::os::unix::fs::symlink(outside.path().join("secret.md"), dir.path().join("link.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked-folder")).unwrap();
        let walk = walk(dir.path(), &Rules::default());
        let rels: Vec<&str> = walk.notes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(rels, vec!["real.md"]);
    }

    #[test]
    fn a_note_in_icloud_is_counted_and_never_read() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "here.md", "local");
        touch(dir.path(), "Cloud/away.md", "evicted");
        let walk = walk_with(dir.path(), dir.path(), &Rules::default(), &|m| m.len() == "evicted".len() as u64);
        assert_eq!(walk.notes.iter().map(|n| n.rel.as_str()).collect::<Vec<_>>(), vec!["here.md"]);
        assert_eq!(walk.dataless, vec!["Cloud/away.md"]);
    }

    #[test]
    fn relative_paths_are_slash_separated_and_refuse_escapes() {
        let root = Path::new("/v");
        assert_eq!(relative(root, Path::new("/v/a/b.md")).as_deref(), Some("a/b.md"));
        assert_eq!(relative(root, Path::new("/w/b.md")), None);
        assert_eq!(relative(root, Path::new("/v")), None);
    }
}
