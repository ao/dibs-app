//! The folders Dibs goes into only when the user does: **never listed on a guess, never walked
//! into from above.**
//!
//! Each is a folder whose listing costs the user something they did not ask for:
//!
//! - **Desktop, Documents, Downloads.** macOS asks before an app reads one (TCC), and three
//!   prompts at once for `~/d/` — a guess at a folder the user never named — is three questions
//!   about nothing they did.
//! - **A disk in `/Volumes`.** A removable or a network volume is asked about too, and a network
//!   one can wait on its server.
//! - **Apps' data.** `~/Library/Containers` and `~/Library/Group Containers`, and each app's folder
//!   in them: macOS 14 asks whether Dibs may "access data from other apps".
//! - **iCloud and every cloud.** `~/Library/Mobile Documents` and each folder in it, and each root
//!   in `~/Library/CloudStorage`: listing one is its provider enumerating it over the network.
//! - **The data macOS keeps behind a privacy setting.** Contacts, Calendars and Reminders, each of
//!   which asks; a Photos library ("the pictures managed by the Photos app in
//!   `~/Pictures/.photoslibrary`", Apple's privacy profile reference); and Mail, Messages, Safari
//!   and Home, which only Full Disk Access opens (System Settings › Privacy & Security), with
//!   Safari's cookies and Siri's suggestions. A walk from `~/Library` read every one.
//!
//! Typed whole, each is the user's own path, and listed — that is the prompt the Info.plist
//! strings promise ("when you type a path to it"). A fuzzy segment that lands on one offers it as
//! a row and stops there (`complete.rs`), → then makes it exact; and a walk from a folder above
//! one — Get info or Summarise on Home, `~/Library`, `/` — steps around it and counts it
//! (`ops::walk`).
//!
//! Judged by name — no disk access — and, where a path may be a link, by where it really is too
//! ([`Fence::stands_at_real`]): a link on the Desktop to `~/Library/Containers/…` is still apps' data.

use std::cell::OnceCell;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Where volumes are mounted, on a Mac.
pub const VOLUMES: &str = "/Volumes";
/// The start-up disk's data volume, where `/Users`, `/Volumes` and the rest are firmlinked to.
const DATA_VOLUME: &str = "/System/Volumes/Data";

/// The folders in home that macOS guards (TCC).
const PRIVATE: &[&str] = &["Desktop", "Documents", "Downloads"];
/// The folders in `~/Library` that hold other apps' data or iCloud's — fenced themselves, and each
/// folder in them.
const SEALED: &[&str] = &["Containers", "Group Containers", "Mobile Documents"];
/// The folder in `~/Library` whose every folder is a cloud's root.
const CLOUDS: &str = "CloudStorage";
/// Apps' data under home that macOS keeps behind a privacy setting: Contacts (`AddressBook`),
/// Calendars and Reminders, which ask; Mail, Messages, Safari and Home (`HomeKit`), which Full
/// Disk Access opens, and Safari's `Cookies` and Siri's `Suggestions` with them.
const GUARDED_DATA: &[&[&str]] = &[
    &["Library", "Application Support", "AddressBook"],
    &["Library", "Calendars"],
    &["Library", "Reminders"],
    &["Library", "Mail"],
    &["Library", "Messages"],
    &["Library", "Safari"],
    &["Library", "HomeKit"],
    &["Library", "Suggestions"],
    &["Library", "Cookies"],
];
/// A Photos library's extension: one is fenced wherever it is — `~/Pictures/Photos
/// Library.photoslibrary`, or one the user keeps on another disk.
const PHOTOS_LIBRARY: &str = "photoslibrary";

/// What the fence is measured from.
#[derive(Debug)]
pub struct Fence<'a> {
    home: &'a Path,
    volumes: &'a Path,
    /// Home as it really is, asked once and only when a path is not under home as given.
    real_home: OnceCell<Option<PathBuf>>,
}

/// Whether two names are one on a case-insensitive disk — which a Mac's start-up disk is.
fn same(a: &OsStr, b: &str) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(b)
}

/// `path`'s parts after `base`, compared case aside, or `None` when it is not under `base`.
fn parts_under<'p>(path: &'p Path, base: &Path) -> Option<Vec<&'p OsStr>> {
    let mut p = path.components();
    for want in base.components() {
        let got = p.next()?;
        if !same(got.as_os_str(), &want.as_os_str().to_string_lossy()) {
            return None;
        }
    }
    Some(p.filter(|c| !matches!(c, Component::CurDir)).map(Component::as_os_str).collect())
}

impl<'a> Fence<'a> {
    pub fn new(home: &'a Path, volumes: &'a Path) -> Self {
        Self { home, volumes, real_home: OnceCell::new() }
    }

    pub fn home(&self) -> &Path {
        self.home
    }

    /// Whether `path`, by its name, is one of the fenced folders: Desktop, Documents or Downloads;
    /// a disk; `~/Library/Containers`, `Group Containers` or `Mobile Documents`, or a folder in one;
    /// a cloud root; the data a privacy setting keeps ([`GUARDED_DATA`]); a Photos library.
    pub fn stands_at(&self, path: &Path) -> bool {
        if path.extension().is_some_and(|e| same(e, PHOTOS_LIBRARY)) {
            return true;
        }
        // The start-up disk's data by its other name: `/Users` and `/Volumes` are firmlinks into
        // `/System/Volumes/Data`, which `realpath` does not undo, so a walk from `/System` meets
        // `~/Desktop` and every disk there. Judged by the name they have everywhere else.
        if let Some(rest) = parts_under(path, Path::new(DATA_VOLUME)).filter(|rest| !rest.is_empty()) {
            let short: PathBuf = std::iter::once(OsStr::new("/")).chain(rest).collect();
            if self.stands_at(&short) {
                return true;
            }
        }
        if parts_under(path, self.volumes).is_some_and(|rest| rest.len() == 1) {
            return true;
        }
        if self.stands_at_under(path, self.home) {
            return true;
        }
        // Home behind a link (a test's temporary folder; a home moved to another disk): its real
        // path too, asked once.
        let real = self.real_home.get_or_init(|| super::disk::canonicalize(self.home).ok().filter(|r| r != self.home));
        real.as_deref().is_some_and(|home| self.stands_at_under(path, home))
    }

    fn stands_at_under(&self, path: &Path, home: &Path) -> bool {
        let Some(rest) = parts_under(path, home) else { return false };
        let fenced = match rest.as_slice() {
            [one] => PRIVATE.iter().any(|f| same(one, f)),
            [library, one] => same(library, "Library") && SEALED.iter().any(|f| same(one, f)),
            [library, one, _] => same(library, "Library") && (SEALED.iter().any(|f| same(one, f)) || same(one, CLOUDS)),
            _ => false,
        };
        fenced || GUARDED_DATA.iter().any(|data| data.len() == rest.len() && data.iter().zip(&rest).all(|(want, got)| same(got, want)))
    }

    /// [`Self::stands_at`], for the path as named and as it really is (one `realpath`, asked only
    /// when the name says no): a link to Desktop is Desktop.
    pub fn stands_at_real(&self, path: &Path) -> bool {
        self.stands_at(path) || super::disk::canonicalize(path).is_ok_and(|real| real != path && self.stands_at(&real))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fence_stands_at_private_folders_disks_apps_data_and_clouds_and_nowhere_else() {
        let home = Path::new("/Users/me");
        let fence = Fence::new(home, Path::new(VOLUMES));
        for fenced in [
            "/Users/me/Desktop",
            "/Users/me/Documents",
            "/Users/me/downloads",
            "/Volumes/Backup",
            "/Users/me/Library/Containers",
            "/Users/me/Library/Containers/com.apple.Notes",
            "/Users/me/Library/Group Containers/group.com.apple.notes",
            "/Users/me/Library/Mobile Documents",
            "/Users/me/Library/Mobile Documents/com~apple~CloudDocs",
            "/Users/me/Library/CloudStorage/OneDrive-contoso.com",
        ] {
            assert!(fence.stands_at(Path::new(fenced)), "{fenced}");
        }
        for open in [
            "/Users/me",
            "/Users/me/src",
            "/Users/me/Desktop/Plans",
            "/Volumes",
            "/Volumes/Backup/Projects",
            "/Users/me/Library",
            "/Users/me/Library/CloudStorage",
            "/Users/me/Library/Containers/com.apple.Notes/Data",
            "/Users/me/Library/CloudStorage/OneDrive-contoso.com/Customers",
            "/Users/other/Desktop",
        ] {
            assert!(!fence.stands_at(Path::new(open)), "{open}");
        }
    }

    #[test]
    fn a_link_to_a_fenced_folder_is_fenced() {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir_all(home.join("Desktop")).unwrap();
        std::os::unix::fs::symlink(home.join("Desktop"), home.join("desk")).unwrap();
        let fence = Fence::new(&home, Path::new(VOLUMES));
        assert!(!fence.stands_at(&home.join("desk")));
        assert!(fence.stands_at_real(&home.join("desk")));
    }

    /// The re-check of the hunt's 3: a walk from `~/Library` read Contacts', Calendars' and
    /// Reminders' data — each a privacy prompt — and Mail, Messages, Safari and Home, and a Photos
    /// library. Fenced, and only those: the folders beside them are not.
    #[test]
    fn the_fence_stands_at_the_data_a_privacy_setting_keeps() {
        let fence = Fence::new(Path::new("/Users/me"), Path::new(VOLUMES));
        for fenced in [
            "/Users/me/Library/Application Support/AddressBook",
            "/Users/me/Library/Calendars",
            "/Users/me/Library/Reminders",
            "/Users/me/Library/Mail",
            "/Users/me/Library/Messages",
            "/Users/me/Library/Safari",
            "/Users/me/Library/HomeKit",
            "/Users/me/Library/Suggestions",
            "/Users/me/Library/cookies",
            "/Users/me/Pictures/Photos Library.photoslibrary",
            "/Volumes/Photos/Old.photoslibrary",
        ] {
            assert!(fence.stands_at(Path::new(fenced)), "{fenced}");
        }
        for open in [
            "/Users/me/Library/Application Support",
            "/Users/me/Library/Application Support/Code",
            "/Users/me/Library/Mail Downloads",
            "/Users/me/Library/Mail/V10",
            "/Users/me/Pictures",
            "/Users/me/src/Mail",
        ] {
            assert!(!fence.stands_at(Path::new(open)), "{open}");
        }
    }

    /// The re-check of the hunt's 2 and 3: the start-up disk's data has a second name. `/Users` and
    /// `/Volumes` are firmlinks into `/System/Volumes/Data` — not symlinks, so `realpath` keeps
    /// whichever name it was given — and Get info on `/System` walked
    /// `/System/Volumes/Data/Volumes/<a network disk>`, Desktop and every cloud by that name.
    #[test]
    fn the_fence_stands_at_the_same_folders_by_the_data_volumes_name() {
        let fence = Fence::new(Path::new("/Users/me"), Path::new(VOLUMES));
        for fenced in [
            "/System/Volumes/Data/Users/me/Desktop",
            "/System/Volumes/Data/Volumes/Backup",
            "/System/Volumes/Data/Users/me/Library/CloudStorage/OneDrive-contoso.com",
            "/System/Volumes/Data/Users/me/Library/Containers/com.apple.Notes",
        ] {
            assert!(fence.stands_at(Path::new(fenced)), "{fenced}");
        }
        for open in [
            "/System/Volumes/Data",
            "/System/Volumes/Data/Users/me",
            "/System/Volumes/Data/Volumes",
            "/System/Volumes/Data/Users/me/Desktop/Plans",
            "/System/Volumes/Preboot",
        ] {
            assert!(!fence.stands_at(Path::new(open)), "{open}");
        }
    }
}
