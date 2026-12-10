//! A path, completed: the entries of the folder it names that match what follows its last `/`
//! ([`super::matcher`]'s tiers, folders first within a tier), and — when that folder is not there
//! — the path read as **fuzzy segments**: `~/s/di/rea` is `~/src/dibs/README.md`.
//!
//! ## Bounded per keystroke
//!
//! This runs on every keystroke, so it is held to a [`Budget`] of folders listed and entries
//! read, shared by every segment of one path: a folder of 100 000 files costs at most
//! [`MAX_ENTRIES_PER_DIR`] entries, a path of many segments at most [`Budget::KEYSTROKE`]'s
//! listings, and a guess that would cost more stops and shows what it has. A name typed whole is
//! still found past the cap — that is one `stat` of the name itself.
//!
//! ## Never a guess into a cloud, a private folder, a disk or an app's data
//!
//! A folder in `~/Library/CloudStorage` or iCloud Drive is listed only when the user typed its
//! path exactly: listing one can make the provider enumerate it over the network, and that must
//! follow from a path the user wrote, not from `~/L/C/O` guessed at. A fuzzy segment that lands on
//! a cloud folder offers the folder itself and stops there (→ then makes it exact). Judged where
//! the folder really is, so a link to one (`~/Dropbox`) is one.
//!
//! The same for the other folders the [`Fence`] stands at — Desktop, Documents, Downloads, a disk
//! in `/Volumes`, apps' containers, iCloud: a guess that lands on one offers it, and lists nothing
//! in it, so `~/d/` is three rows and not three privacy prompts. Typed whole, each is listed.

use std::path::{Component, Path, PathBuf};

use super::cloud;
use super::disk;
use super::fence::{self, Fence};
use super::matcher::{self, Score};

/// At most this many entries of one folder are read for one keystroke.
pub const MAX_ENTRIES_PER_DIR: usize = 20_000;
/// Symlinks among the matches whose targets are looked up to sort them with the folders.
const MAX_SYMLINKS_RESOLVED: usize = 32;
/// Folders a fuzzy segment carries on to the next one.
const FRONTIER: usize = 3;

/// What one keystroke may ask of the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub read_dirs: usize,
    pub entries: usize,
}

impl Budget {
    /// One keystroke's worth.
    pub const KEYSTROKE: Budget = Budget { read_dirs: 12, entries: 60_000 };

    fn spend_listing(&mut self) -> bool {
        if self.read_dirs == 0 {
            return false;
        }
        self.read_dirs -= 1;
        true
    }
}

/// An entry that matched, before it is made a row.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: PathBuf,
    pub score: Score,
    pub is_dir: bool,
}

/// List `dir` and keep the entries matching `typed`, best first: by tier, then folders, then
/// name. `dirs_only` keeps folders alone (a segment that is not the last). Reads at most the
/// budget's entries and spends one listing.
fn matches_in(dir: &Path, typed: &str, dirs_only: bool, budget: &mut Budget) -> Vec<Candidate> {
    if !budget.spend_listing() {
        return Vec::new();
    }
    let Ok(entries) = disk::read_dir(dir) else {
        return Vec::new();
    };
    let cap = MAX_ENTRIES_PER_DIR.min(budget.entries);
    let hidden = matcher::wants_hidden(typed);
    let mut symlinks = 0;
    let mut read = 0;
    let mut found: Vec<(Candidate, String)> = Vec::new();
    for entry in entries.take(cap).flatten() {
        read += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let Some(score) = matcher::score(&name, typed) else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        let is_dir = if kind.is_symlink() && symlinks < MAX_SYMLINKS_RESOLVED {
            symlinks += 1;
            disk::metadata(&entry.path()).is_ok_and(|m| m.is_dir())
        } else {
            kind.is_dir()
        };
        if dirs_only && !is_dir {
            continue;
        }
        found.push((Candidate { path: entry.path(), score, is_dir }, name.to_lowercase()));
    }
    budget.entries = budget.entries.saturating_sub(read);
    // Past the cap a name typed whole is still found: one `stat` of exactly that name.
    if read >= cap && !typed.is_empty() && !found.iter().any(|(c, _)| c.score.tier == matcher::Tier::Exact) {
        let exact = dir.join(typed);
        if let Ok(meta) = disk::metadata(&exact) {
            if !dirs_only || meta.is_dir() {
                let len = typed.chars().count();
                found.push((
                    Candidate { path: exact, score: Score { tier: matcher::Tier::Exact, at: 0, len }, is_dir: meta.is_dir() },
                    typed.to_lowercase(),
                ));
            }
        }
    }
    found.sort_by(|(a, an), (b, bn)| {
        a.score.tier.cmp(&b.score.tier).then(b.is_dir.cmp(&a.is_dir)).then(a.score.at.cmp(&b.score.at)).then(an.cmp(bn))
    });
    found.into_iter().map(|(c, _)| c).collect()
}

/// The entries of `dir` matching `partial`, best first, at most `limit` — `dir` listed exactly
/// as typed, so a cloud folder too.
pub fn in_dir(dir: &Path, partial: &str, limit: usize, budget: &mut Budget) -> Vec<Candidate> {
    let mut found = matches_in(dir, partial, false, budget);
    found.truncate(limit);
    found
}

/// Whether `path` names a folder: one `stat`.
fn is_dir(path: &Path) -> bool {
    disk::metadata(path).is_ok_and(|m| m.is_dir())
}

/// A path the user typed, completed: `dir` is everything before the last `/`, `partial` what
/// follows it. When `dir` is a folder this is [`in_dir`]; when it is not, `dir` is read as
/// segments from its deepest folder that exists, each matched among the folders of the one
/// before ([`matcher`]'s tiers, the best [`FRONTIER`] carried on), and `partial` completed in
/// what that reaches. Disks are the ones in `/Volumes`.
pub fn path(dir: &Path, partial: &str, home: &Path, limit: usize, budget: &mut Budget) -> Vec<Candidate> {
    path_in(dir, partial, &Fence::new(home, Path::new(fence::VOLUMES)), limit, budget)
}

/// A folder a guess offers rather than lists.
fn offer(folder: PathBuf) -> Candidate {
    Candidate { path: folder, score: Score { tier: matcher::Tier::InOrder, at: 0, len: 0 }, is_dir: true }
}

/// Whether the walk through a path's segments stops at `folder` — offers it, and neither lists it
/// nor looks for a name in it: a guess (`guessed`) that landed on a folder the fence stands at, or
/// a cloud folder however it was reached. Where it really is, when its name says neither (one
/// `realpath`).
fn stops_at(folder: &Path, guessed: bool, fence: &Fence) -> bool {
    if guessed && fence.stands_at(folder) {
        return true;
    }
    if cloud::is_in_cloud(folder, fence.home()) {
        return true;
    }
    let Ok(real) = disk::canonicalize(folder) else { return false };
    if real == folder {
        return false;
    }
    (guessed && fence.stands_at(&real)) || cloud::cloud_of_resolved(&real, fence.home()).is_some()
}

/// [`path`], with the fence a search measures from (`Files` has its own `/Volumes` in a test).
pub fn path_in(dir: &Path, partial: &str, fence: &Fence, limit: usize, budget: &mut Budget) -> Vec<Candidate> {
    if is_dir(dir) {
        return in_dir(dir, partial, limit, budget);
    }
    // The deepest ancestor that exists, and the segments after it.
    let mut base = dir.to_path_buf();
    let mut segments: Vec<String> = Vec::new();
    loop {
        let Some(name) = base.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return Vec::new();
        };
        segments.push(name);
        if !base.pop() {
            return Vec::new();
        }
        if base.components().all(|c| matches!(c, Component::RootDir)) || is_dir(&base) {
            break;
        }
    }
    segments.reverse();
    if segments.iter().any(|s| s == "." || s == "..") {
        return Vec::new();
    }

    // Each folder on the way, and whether a guess reached it: an exact name under a guessed folder
    // is still somewhere the user did not write whole.
    let mut frontier: Vec<(PathBuf, bool)> = vec![(base, false)];
    for segment in &segments {
        let mut next: Vec<(Candidate, bool)> = Vec::new();
        let mut stopped: Vec<PathBuf> = Vec::new();
        for (folder, guessed) in &frontier {
            if *guessed && stops_at(folder, true, fence) {
                // A guess that landed on a fenced folder or a cloud: never into it, not even a
                // `stat` of a name in it. Offered.
                stopped.push(folder.clone());
                continue;
            }
            // A folder whose child is named exactly: no listing needed, and no guess made.
            let exact = folder.join(segment);
            if is_dir(&exact) {
                next.push((Candidate { path: exact, score: Score { tier: matcher::Tier::Exact, at: 0, len: 0 }, is_dir: true }, *guessed));
                continue;
            }
            if !*guessed && stops_at(folder, false, fence) {
                // Never a guess inside a cloud folder, typed or not: the folder itself is offered.
                stopped.push(folder.clone());
                continue;
            }
            next.extend(matches_in(folder, segment, true, budget).into_iter().take(FRONTIER).map(|c| (c, true)));
        }
        next.sort_by_key(|(c, _)| c.score);
        next.truncate(FRONTIER);
        if next.is_empty() {
            // Nothing further: offer the folders the guess stopped at, if any.
            return stopped.into_iter().map(offer).take(limit).collect();
        }
        frontier = next.into_iter().map(|(c, guessed)| (c.path, guessed)).collect();
    }

    let mut out: Vec<Candidate> = Vec::new();
    for (folder, guessed) in frontier {
        if stops_at(&folder, guessed, fence) {
            out.push(offer(folder));
            continue;
        }
        out.extend(matches_in(&folder, partial, false, budget));
    }
    out.sort_by(|a, b| a.score.tier.cmp(&b.score.tier).then(b.is_dir.cmp(&a.is_dir)).then(a.score.at.cmp(&b.score.at)));
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap().join("home");
        for d in [
            "src/dibs/docs",
            "src/mail",
            "src/scratch",
            "Library/CloudStorage/OneDrive-contoso.com/Customers",
            "Documents",
        ] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        for f in ["src/dibs/README.md", "src/dibs/Cargo.toml", "src/dibs/thread.rs", "src/mail/notes.txt"] {
            std::fs::write(home.join(f), "").unwrap();
        }
        (root, home)
    }

    fn names(c: &[Candidate]) -> Vec<String> {
        c.iter().map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_folder_is_completed_by_tier_then_folders_first() {
        let (_r, home) = tree();
        let mut b = Budget::KEYSTROKE;
        assert_eq!(names(&in_dir(&home.join("src/dibs"), "rea", 10, &mut b)), ["README.md", "thread.rs"]);
        let mut b = Budget::KEYSTROKE;
        assert_eq!(names(&in_dir(&home.join("src"), "s", 10, &mut b)), ["scratch", "dibs"]);
    }

    #[test]
    fn segments_that_are_not_folders_are_read_as_fuzzy_ones() {
        let (_r, home) = tree();
        let mut b = Budget::KEYSTROKE;
        let got = path(&home.join("s/di"), "rea", &home, 10, &mut b);
        assert_eq!(got[0].path, home.join("src/dibs/README.md"));
        // Exact segments stay exact: `src` is not guessed at.
        let mut b = Budget::KEYSTROKE;
        let got = path(&home.join("src/ds"), "doc", &home, 10, &mut b);
        assert_eq!(got[0].path, home.join("src/dibs/docs"));
    }

    #[test]
    fn a_guess_never_lists_inside_a_cloud_folder_and_offers_the_folder_instead() {
        let (_r, home) = tree();
        disk::reset();
        let mut b = Budget::KEYSTROKE;
        let got = path(&home.join("Library/CloudStorage/One"), "cus", &home, 10, &mut b);
        assert_eq!(got.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), [home.join("Library/CloudStorage/OneDrive-contoso.com")]);
        // CloudStorage itself was listed (it holds the roots); the OneDrive root was not.
        assert_eq!(disk::counts().read_dirs, 1);
        // Typed exactly, it is the user's own path, and listed.
        let mut b = Budget::KEYSTROKE;
        let exact = path(&home.join("Library/CloudStorage/OneDrive-contoso.com"), "cus", &home, 10, &mut b);
        assert_eq!(names(&exact), ["Customers"]);
    }

    #[test]
    fn the_budget_bounds_listings_and_entries_for_any_path() {
        let (_r, home) = tree();
        disk::reset();
        let mut b = Budget { read_dirs: 2, entries: 1_000 };
        let _ = path(&home.join("s/m/d/x/y/z"), "q", &home, 10, &mut b);
        assert!(disk::counts().read_dirs <= 2, "{:?}", disk::counts());
    }

    #[test]
    fn a_name_typed_whole_is_found_past_the_entry_cap() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for i in 0..50 {
            std::fs::write(dir.join(format!("f{i:03}")), "").unwrap();
        }
        std::fs::write(dir.join("zz-target"), "").unwrap();
        let mut b = Budget { read_dirs: 4, entries: 10 };
        let got = in_dir(dir, "zz-target", 10, &mut b);
        assert_eq!(names(&got), ["zz-target"]);
    }

    /// The hunt's 1: `~/OneDrive` — a link into `~/Library/CloudStorage`, as some providers and
    /// some people make one — was not a cloud by its name, so `~/OneDrive/cu/x` listed inside it
    /// on a guess. Judged where it really is, it is offered and nothing in it is listed.
    #[test]
    fn a_link_into_a_cloud_is_a_cloud_and_nothing_in_it_is_guessed_at() {
        let (_r, home) = tree();
        std::os::unix::fs::symlink(home.join("Library/CloudStorage/OneDrive-contoso.com"), home.join("OneDrive")).unwrap();
        disk::reset();
        let mut b = Budget::KEYSTROKE;
        let got = path(&home.join("OneDrive/cu"), "x", &home, 10, &mut b);
        assert_eq!(disk::counts().read_dirs, 0, "a guess listed inside the cloud: {:?}", disk::counts());
        assert_eq!(got.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), [home.join("OneDrive")]);
    }

    /// The hunt's 2: `~/d/` names no folder, so it is a guess — and the guess listed Desktop,
    /// Documents and Downloads, three privacy prompts at once for folders the user never named.
    /// Offered, and listed when typed; and app data and iCloud the same.
    #[test]
    fn a_guess_never_lists_desktop_documents_downloads_or_an_apps_data_and_offers_them() {
        let (_r, home) = tree();
        for d in [
            "Desktop/Plans",
            "Documents/Clients",
            "Downloads/Setup",
            "Library/Containers/com.apple.Notes/Data",
            "Library/Mobile Documents/com~apple~CloudDocs/Notes",
            "Library/Mail/V10",
        ] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        disk::reset();
        let mut b = Budget::KEYSTROKE;
        let got = path(&home.join("d"), "", &home, 10, &mut b);
        assert!(disk::counts().read_dirs <= 1, "{:?}", disk::counts());
        for f in ["Desktop", "Documents", "Downloads"] {
            assert!(got.iter().any(|c| c.path == home.join(f)), "{f} was not offered: {:?}", names(&got));
        }
        // Typed whole, it is the user's own path, and listed.
        let mut b = Budget::KEYSTROKE;
        assert_eq!(names(&path(&home.join("Documents"), "cl", &home, 10, &mut b)), ["Clients"]);
        for (typed, offered) in [("L/Cont", "Library/Containers"), ("L/Mob", "Library/Mobile Documents"), ("L/Mai", "Library/Mail")] {
            disk::reset();
            let mut b = Budget::KEYSTROKE;
            let got = path(&home.join(typed), "", &home, 10, &mut b);
            assert_eq!(disk::counts().read_dirs, 2, "{typed}: only home and Library: {:?}", disk::counts());
            assert!(got.iter().any(|c| c.path == home.join(offered)), "{typed}: {:?}", names(&got));
        }
    }
}
