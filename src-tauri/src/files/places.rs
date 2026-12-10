//! `~` alone: the places a person goes, before they have typed where — and `~onedrive`, a
//! place found by its name.
//!
//! In this order, each place once (the first kind that has it keeps it):
//!
//! 1. **Where you just were** — Finder's front window, or the folder of the shell in the
//!    terminal you came from — through the shell's own probe (`shell::cwd::CwdProbe`), read and
//!    never changed.
//! 2. **Pinned** — the places pinned with *Pin as a place* (`places.db`).
//! 3. **Home, Desktop, Documents, Downloads.**
//! 4. **Cloud folders** — every `~/Library/CloudStorage/*` by its friendly name (*OneDrive
//!    (contoso.com)*), then iCloud Drive.
//! 5. **Finder's sidebar favourites**, best effort (`favourites.rs`) — the owner's include
//!    *OneDrive › Customers*.
//! 6. **Often** — the folders gone to most (`places.db`).
//! 7. **Recent in Finder** (`FXRecentFolders`).
//! 8. **Volumes** in `/Volumes`, the start-up disk aside.
//! 9. **The Obsidian vault.**
//!
//! Nothing here lists a folder but `/Volumes` and `~/Library/CloudStorage` — the folders that
//! hold the roots, both local — and nothing reads a file but Finder's two lists. A place is
//! checked to be there with one `stat`, except one on a disk in `/Volumes`, which is never asked:
//! one on a volume that is not mounted is left out, and one on a mounted volume — the volume's
//! own row too — is offered as its source knew it ([`on_a_disk`]), because a `stat` under
//! `/Volumes/<server>` waits for a server that has gone away.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::cloud;
use super::matcher;
use super::places_db::PlacesDb;
use crate::shell::cwd::{CwdProbe, FINDER};

/// What kind of place a row is. Crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum PlaceKind {
    /// Finder's front window or the terminal's folder, when you opened Dibs over one.
    Here,
    Pinned,
    Home,
    /// Desktop, Documents, Downloads.
    Standard,
    /// A File Provider folder or iCloud Drive.
    Cloud,
    Favourite,
    /// Gone to often (`places.db`).
    Frequent,
    /// Recent in Finder.
    Recent,
    Volume,
    Vault,
}

impl PlaceKind {
    /// What a row says after the path.
    pub fn label(self) -> &'static str {
        match self {
            PlaceKind::Here => "where you just were",
            PlaceKind::Pinned => "pinned",
            PlaceKind::Home => "home",
            PlaceKind::Standard => "folder",
            PlaceKind::Cloud => "cloud",
            PlaceKind::Favourite => "Finder favourite",
            PlaceKind::Frequent => "often",
            PlaceKind::Recent => "recent in Finder",
            PlaceKind::Volume => "volume",
            PlaceKind::Vault => "Obsidian vault",
        }
    }
}

/// One place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// What it is called: "OneDrive (contoso.com)", "Desktop", "Customers".
    pub name: String,
    pub kind: PlaceKind,
    /// For `Here`: which app the folder came from ("Finder", "Terminal").
    pub from: Option<String>,
}

/// At most this many places for `~`.
pub const MAX_PLACES: usize = 24;
const MAX_PER_SOURCE: usize = 8;

/// What places are read from — every source optional, so a test (or a Mac without a vault)
/// passes what it has.
pub struct Sources<'a> {
    pub home: &'a Path,
    /// `/Volumes`, or a test's folder standing in for it.
    pub volumes: &'a Path,
    /// Where the user just was ([`here`]), already asked.
    pub here: Option<(PathBuf, String)>,
    pub db: Option<&'a PlacesDb>,
    pub vault: Option<PathBuf>,
    pub now: i64,
    /// Read Finder's sidebar and recents (`favourites.rs`). Off in tests that build a home.
    pub finder_lists: bool,
}

/// The apps the shell's probe knows, by the name a row shows.
fn app_name(bundle: &str) -> String {
    match bundle {
        FINDER => "Finder".into(),
        "com.apple.Terminal" => "Terminal".into(),
        "com.googlecode.iterm2" => "iTerm".into(),
        "com.mitchellh.ghostty" => "Ghostty".into(),
        "net.kovidgoyal.kitty" => "kitty".into(),
        "io.alacritty" | "org.alacritty" => "Alacritty".into(),
        "com.github.wez.wezterm" => "WezTerm".into(),
        "dev.warp.Warp-Stable" => "Warp".into(),
        _ => "the terminal".into(),
    }
}

/// Where the user just was: Finder's front window, or the frontmost terminal's folder. Only
/// those two — not the shell chip's fallbacks (the last folder a command ran in, home), which
/// are not "where you were".
pub fn here(probe: &dyn CwdProbe) -> Option<(PathBuf, String)> {
    let front = probe.frontmost_bundle()?;
    let folder = if front == FINDER {
        probe.finder_folder()
    } else if crate::shell::cwd::is_terminal(&front) {
        probe.terminal_cwd(&front)
    } else {
        None
    }?;
    (folder.is_absolute() && super::disk::metadata(&folder).is_ok_and(|m| m.is_dir())).then(|| (folder, app_name(&front)))
}

/// The volumes in `/Volumes`, the start-up disk's link aside, by name — one listing of a local
/// folder.
pub fn volumes(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = super::disk::read_dir(dir)
        .into_iter()
        .flatten()
        .take(64)
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            // The start-up disk appears as a symlink to `/`; it is not a volume to go to.
            if name.starts_with('.') || entry.file_type().ok()?.is_symlink() {
                return None;
            }
            Some((name, entry.path()))
        })
        .collect();
    out.sort();
    out
}

/// Whether a place is worth one `stat`: not on a volume that is not mounted (whose path would
/// be a `stat` that waits on a server, or simply fails).
fn reachable(path: &Path, volumes_dir: &Path, mounted: &HashSet<PathBuf>) -> bool {
    match path.strip_prefix(volumes_dir) {
        Ok(rest) => rest
            .components()
            .next()
            .is_some_and(|first| mounted.contains(&volumes_dir.join(first.as_os_str()))),
        Err(_) => true,
    }
}

/// Whether `path` is on a disk in `volumes_dir` — a volume, or a folder on one — whose `stat` can
/// wait on a server. `/Volumes` itself is a local folder.
pub fn on_a_disk(path: &Path, volumes_dir: &Path) -> bool {
    path.strip_prefix(volumes_dir).is_ok_and(|rest| rest.components().next().is_some())
}

fn last_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Every place, in the order the module docs give, at most [`MAX_PLACES`].
pub fn places(src: &Sources<'_>) -> Vec<Place> {
    let home = src.home;
    let mounted_list = volumes(src.volumes);
    let mounted: HashSet<PathBuf> = mounted_list.iter().map(|(_, p)| p.clone()).collect();
    let mut out: Vec<Place> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push = |out: &mut Vec<Place>, path: PathBuf, name: String, kind: PlaceKind, from: Option<String>, check: bool| {
        if out.len() >= MAX_PLACES || seen.contains(&path) {
            return;
        }
        if check
            && !(reachable(&path, src.volumes, &mounted)
                && (on_a_disk(&path, src.volumes) || super::disk::metadata(&path).is_ok_and(|m| m.is_dir())))
        {
            return;
        }
        seen.insert(path.clone());
        out.push(Place { path, name, kind, from });
    };

    if let Some((folder, app)) = src.here.clone() {
        let name = last_name(&folder);
        push(&mut out, folder, name, PlaceKind::Here, Some(app), false);
    }
    if let Some(db) = src.db {
        for p in db.pinned().unwrap_or_default().into_iter().take(MAX_PER_SOURCE) {
            let name = p.name.clone().unwrap_or_else(|| last_name(&p.path));
            push(&mut out, p.path, name, PlaceKind::Pinned, None, true);
        }
    }
    push(&mut out, home.to_path_buf(), "Home".into(), PlaceKind::Home, None, false);
    for folder in ["Desktop", "Documents", "Downloads"] {
        push(&mut out, home.join(folder), folder.into(), PlaceKind::Standard, None, true);
    }
    for root in cloud::roots(home) {
        let name = root.friendly();
        push(&mut out, root.root, name, PlaceKind::Cloud, None, false);
    }
    if src.finder_lists {
        for mark in super::favourites::favourites(home).into_iter().take(MAX_PER_SOURCE * 2) {
            // Applications, Desktop, Downloads… are favourites too, and already here.
            let name = mark.name.clone().unwrap_or_else(|| last_name(&mark.path));
            push(&mut out, mark.path, name, PlaceKind::Favourite, None, true);
        }
    }
    if let Some(db) = src.db {
        for p in db.frequent(MAX_PER_SOURCE, src.now).unwrap_or_default() {
            let name = p.name.clone().unwrap_or_else(|| last_name(&p.path));
            push(&mut out, p.path, name, PlaceKind::Frequent, None, true);
        }
    }
    if src.finder_lists {
        for mark in super::favourites::recent_folders(home).into_iter().take(MAX_PER_SOURCE) {
            let name = mark.name.clone().unwrap_or_else(|| last_name(&mark.path));
            push(&mut out, mark.path, name, PlaceKind::Recent, None, true);
        }
    }
    for (name, path) in mounted_list {
        push(&mut out, path, name, PlaceKind::Volume, None, false);
    }
    if let Some(vault) = src.vault.clone() {
        let name = format!("{} (Obsidian)", last_name(&vault));
        push(&mut out, vault, name, PlaceKind::Vault, None, true);
    }
    out
}

/// The places whose name — or folder name — matches `typed` (`~onedrive`, `~cust`), best match
/// first, then in [`places`]' order.
pub fn named(all: Vec<Place>, typed: &str) -> Vec<Place> {
    let mut scored: Vec<(matcher::Score, usize, Place)> = all
        .into_iter()
        .enumerate()
        .filter_map(|(order, place)| {
            let by_name = matcher::score(&place.name, typed);
            let by_folder = matcher::score(&last_name(&place.path), typed);
            let best = match (by_name, by_folder) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }?;
            Some((best, order, place))
        })
        .collect();
    scored.sort_by(|a, b| a.0.tier.cmp(&b.0.tier).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::cwd::FakeProbe;

    struct Home {
        _root: tempfile::TempDir,
        home: PathBuf,
        volumes: PathBuf,
    }

    fn home() -> Home {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let home = base.join("Users/me");
        for d in [
            "Desktop",
            "Documents",
            "Downloads",
            "src/dibs",
            "Library/CloudStorage/OneDrive-contoso.com/Customers",
            "Library/CloudStorage/GoogleDrive-me@gmail.com",
            "Library/Mobile Documents/com~apple~CloudDocs",
        ] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        let volumes = base.join("Volumes");
        std::fs::create_dir_all(volumes.join("Backup")).unwrap();
        std::os::unix::fs::symlink("/", volumes.join("Macintosh HD")).unwrap();
        Home { _root: root, home, volumes }
    }

    fn sources<'a>(h: &'a Home, probe: Option<&'a dyn CwdProbe>, db: Option<&'a PlacesDb>) -> Sources<'a> {
        Sources { home: &h.home, volumes: &h.volumes, here: probe.and_then(here), db, vault: None, now: 1_000, finder_lists: false }
    }

    fn names(places: &[Place]) -> Vec<&str> {
        places.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn the_places_in_order_with_cloud_folders_by_their_friendly_names() {
        let h = home();
        let got = places(&sources(&h, None, None));
        assert_eq!(
            names(&got),
            ["Home", "Desktop", "Documents", "Downloads", "Google Drive (me@gmail.com)", "OneDrive (contoso.com)", "iCloud Drive", "Backup"]
        );
        assert_eq!(got[4].kind, PlaceKind::Cloud);
        assert_eq!(got.last().unwrap().kind, PlaceKind::Volume);
    }

    #[test]
    fn where_you_just_were_comes_first_and_only_from_finder_or_a_terminal() {
        let h = home();
        let finder = FakeProbe { front: Some(FINDER.into()), finder: Some(h.home.join("src/dibs")), ..FakeProbe::default() };
        let got = places(&sources(&h, Some(&finder), None));
        assert_eq!((got[0].name.as_str(), got[0].kind, got[0].from.as_deref()), ("dibs", PlaceKind::Here, Some("Finder")));

        let safari = FakeProbe { front: Some("com.apple.Safari".into()), finder: Some(h.home.join("src")), ..FakeProbe::default() };
        assert_ne!(places(&sources(&h, Some(&safari), None))[0].kind, PlaceKind::Here);

        // A folder that is not there is nowhere you were.
        let gone = FakeProbe { front: Some(FINDER.into()), finder: Some(h.home.join("gone")), ..FakeProbe::default() };
        assert_ne!(places(&sources(&h, Some(&gone), None))[0].kind, PlaceKind::Here);
    }

    #[test]
    fn pinned_and_frequent_places_come_from_the_sidecar_and_each_place_appears_once() {
        let h = home();
        let db = PlacesDb::open_in_memory().unwrap();
        db.pin(&h.home.join("src/dibs"), Some("Dibs"), true, 1).unwrap();
        db.visit(&h.home.join("Library/CloudStorage/OneDrive-contoso.com/Customers"), 999).unwrap();
        db.visit(&h.home.join("Desktop"), 999).unwrap();
        let got = places(&sources(&h, None, Some(&db)));
        assert_eq!(got[0].name, "Dibs");
        assert_eq!(got[0].kind, PlaceKind::Pinned);
        assert!(got.iter().any(|p| p.name == "Customers" && p.kind == PlaceKind::Frequent), "{got:?}");
        let desktops = got.iter().filter(|p| p.path == h.home.join("Desktop")).count();
        assert_eq!(desktops, 1, "Desktop is a standard place, and listed once");
    }

    #[test]
    fn a_place_on_a_volume_that_is_not_mounted_is_left_out_without_asking_the_disk() {
        let h = home();
        let db = PlacesDb::open_in_memory().unwrap();
        db.pin(&h.volumes.join("Server/Projects"), None, true, 1).unwrap();
        super::super::disk::reset();
        let got = places(&sources(&h, None, Some(&db)));
        assert!(got.iter().all(|p| !p.path.starts_with(h.volumes.join("Server"))));
    }

    #[test]
    fn a_place_is_found_by_its_name_or_its_folders_name() {
        let h = home();
        let all = places(&sources(&h, None, None));
        assert_eq!(names(&named(all.clone(), "onedrive")), ["OneDrive (contoso.com)"]);
        assert_eq!(names(&named(all.clone(), "desk")), ["Desktop"]);
        assert_eq!(names(&named(all.clone(), "icloud")), ["iCloud Drive"]);
        // By the folder's name too: `~google` and `~GoogleDrive` both reach it.
        assert_eq!(names(&named(all.clone(), "googledrive")), ["Google Drive (me@gmail.com)"]);
        assert!(named(all, "zzzz").is_empty());
    }
}
