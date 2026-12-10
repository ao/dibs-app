//! The folders whose files live in someone's cloud: `~/Library/CloudStorage/*` (OneDrive,
//! Google Drive, Dropbox, Box — every File Provider) and iCloud Drive. Two things follow from
//! being one, and both are why this module exists:
//!
//! - **A file there may be a placeholder** (`SF_DATALESS`): its name and size are on the Mac,
//!   its bytes are not, and reading it downloads it. Listing a cloud folder can ask the provider
//!   to enumerate it. So the field never *fuzzy*-descends into one ([`super::complete`]) — a
//!   path typed exactly is the user asking, a guess at `~/L/C/O` is not — and no verb reads a
//!   placeholder's bytes without the user's OK.
//! - **Trashing a file there deletes it online**, on every device the account syncs to. The
//!   Trash confirmation says so, by provider name ([`Cloud::trash_warning`]).
//!
//! **Judged where a path really is.** A name is enough for most paths, and costs nothing — but
//! `~/Dropbox` is a link to `~/Library/CloudStorage/Dropbox` (Dropbox makes it), and its name says
//! nothing of a cloud. So the judgements that matter — what the Trash says, whether a guess may
//! list a folder, how deep a walk goes, whether a copy reads a placeholder — follow a path to where
//! it is ([`cloud_of_target`], [`cloud_of_entry`]): one `realpath`, asked only when the name says no.
//! And iCloud's *Desktop & Documents Folders* make `~/Desktop` and `~/Documents` iCloud Drive's,
//! which only the link iCloud Drive keeps to them tells ([`cloud_of_entry`]).
//!
//! And their folder names are not names a person uses: `OneDrive-contoso.com` is shown as
//! *OneDrive (contoso.com)*, `GoogleDrive-me@gmail.com` as *Google Drive (me@gmail.com)*.

use std::path::{Path, PathBuf};

/// One cloud root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cloud {
    pub root: PathBuf,
    /// "OneDrive", "Google Drive", "iCloud Drive".
    pub provider: String,
    /// "contoso.com", "me@gmail.com", or nothing.
    pub account: Option<String>,
}

impl Cloud {
    /// "OneDrive (contoso.com)".
    pub fn friendly(&self) -> String {
        match &self.account {
            Some(account) => format!("{} ({account})", self.provider),
            None => self.provider.clone(),
        }
    }

    /// What the Trash confirmation adds for a file in this cloud.
    pub fn trash_warning(&self) -> String {
        format!(
            "It is in {}: moving it to the Trash deletes it from {} online too, on every device that syncs it.",
            self.friendly(),
            self.provider
        )
    }
}

/// `~/Library/CloudStorage`.
pub fn storage_dir(home: &Path) -> PathBuf {
    home.join("Library/CloudStorage")
}

/// `~/Library/Mobile Documents/com~apple~CloudDocs`.
pub fn icloud_drive(home: &Path) -> PathBuf {
    home.join("Library/Mobile Documents/com~apple~CloudDocs")
}

/// `~/Library/Mobile Documents`, where iCloud Drive and every app's iCloud folder live.
pub fn mobile_documents(home: &Path) -> PathBuf {
    home.join("Library/Mobile Documents")
}

/// The provider names File Provider folders start with, as they should read.
const PROVIDERS: &[(&str, &str)] = &[
    ("OneDrive", "OneDrive"),
    ("GoogleDrive", "Google Drive"),
    ("Dropbox", "Dropbox"),
    ("Box", "Box"),
    ("WorkDocsDrive", "WorkDocs Drive"),
    ("pCloudDrive", "pCloud Drive"),
    ("ProtonDrive", "Proton Drive"),
    ("Nextcloud", "Nextcloud"),
    ("SynologyDrive", "Synology Drive"),
    ("Egnyte", "Egnyte"),
    ("iCloudDrive", "iCloud Drive"),
];

/// `WorkDocsDrive` → `Work Docs Drive`, for a provider not in the table.
fn spaced(word: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = word.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase() {
            out.push(' ');
        }
        out.push(*c);
    }
    out
}

/// A `~/Library/CloudStorage` folder's name read as provider and account:
/// `OneDrive-contoso.com` → (OneDrive, contoso.com); `OneDrive-SharedLibraries-contoso.com` →
/// (OneDrive, contoso.com · shared libraries); `Dropbox` → (Dropbox, none).
pub fn read_folder_name(name: &str) -> (String, Option<String>) {
    let (head, tail) = match name.split_once('-') {
        Some((head, tail)) => (head, Some(tail)),
        None => (name, None),
    };
    let provider = PROVIDERS
        .iter()
        .find(|(prefix, _)| prefix.eq_ignore_ascii_case(head))
        .map(|(_, friendly)| (*friendly).to_owned())
        .unwrap_or_else(|| spaced(head));
    let account = tail.filter(|t| !t.trim().is_empty()).map(|t| match t.strip_prefix("SharedLibraries-") {
        Some(org) => format!("{org} · shared libraries"),
        None => t.to_owned(),
    });
    (provider, account)
}

/// The cloud roots on this Mac: each folder in `~/Library/CloudStorage` (read as one listing of a
/// local folder — the roots are mount points, and nothing inside them is touched), then iCloud
/// Drive when it is there.
pub fn roots(home: &Path) -> Vec<Cloud> {
    let mut out: Vec<Cloud> = super::disk::read_dir(&storage_dir(home))
        .into_iter()
        .flatten()
        .take(64)
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let (provider, account) = read_folder_name(&name);
            Some(Cloud { root: entry.path(), provider, account })
        })
        .collect();
    out.sort_by(|a, b| a.root.cmp(&b.root));
    let icloud = icloud_drive(home);
    if super::disk::symlink_metadata(&icloud).is_ok_and(|m| m.is_dir()) {
        out.push(Cloud { root: icloud, provider: "iCloud Drive".into(), account: None });
    }
    out
}

/// The cloud `path` is in, judged by its name alone — no disk access, so it can be asked of any
/// path at any time: under `~/Library/CloudStorage/<root>` or `~/Library/Mobile Documents`.
pub fn cloud_of(path: &Path, home: &Path) -> Option<Cloud> {
    if let Ok(rest) = path.strip_prefix(storage_dir(home)) {
        let first = rest.components().next()?.as_os_str().to_string_lossy().into_owned();
        let (provider, account) = read_folder_name(&first);
        return Some(Cloud { root: storage_dir(home).join(first), provider, account });
    }
    if path.starts_with(mobile_documents(home)) {
        return Some(Cloud { root: icloud_drive(home), provider: "iCloud Drive".into(), account: None });
    }
    None
}

/// Whether `path` is a cloud root itself or inside one, by its name.
pub fn is_in_cloud(path: &Path, home: &Path) -> bool {
    cloud_of(path, home).is_some()
}

/// The cloud whose contents `path` shows — a link followed, so `~/Dropbox` is Dropbox: what
/// listing, walking or reading it would reach. By its name, then where it really is (one
/// `realpath`, only when the name says no).
pub fn cloud_of_target(path: &Path, home: &Path) -> Option<Cloud> {
    if let Some(cloud) = cloud_of(path, home) {
        return Some(cloud);
    }
    let real = super::disk::canonicalize(path).ok()?;
    cloud_of_resolved(&real, home)
}

/// The cloud the entry at `path` is in — what the Trash would take, or a move would carry: its
/// folder followed to where it really is, and the entry itself not, so `~/Dropbox/Q3.pdf` through
/// the link is Dropbox's and the link `~/Dropbox` is not. And iCloud's Desktop & Documents: with
/// them on, `~/Documents/Plan.pages` is in iCloud Drive.
pub fn cloud_of_entry(path: &Path, home: &Path) -> Option<Cloud> {
    if let Some(cloud) = cloud_of(path, home) {
        return Some(cloud);
    }
    let real = match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) => super::disk::canonicalize(folder).ok()?.join(name),
        _ => return None,
    };
    cloud_of_resolved(&real, home).or_else(|| desktop_and_documents(&real, home))
}

/// The cloud of a path already resolved (`realpath`), by its name: against home as given and —
/// when the real path is not under it (home itself behind a link) — home as it really is.
pub fn cloud_of_resolved(real: &Path, home: &Path) -> Option<Cloud> {
    if let Some(cloud) = cloud_of(real, home) {
        return Some(cloud);
    }
    // Only a path through `Library/CloudStorage` or `Library/Mobile Documents` can be in one, so
    // home's real path is asked only for such a path — not for every row of `/usr/lo`.
    let names: Vec<&std::ffi::OsStr> = real.components().map(|c| c.as_os_str()).collect();
    let through_a_cloud = names.windows(2).any(|w| w[0] == "Library" && (w[1] == "CloudStorage" || w[1] == "Mobile Documents"));
    if real.starts_with(home) || !through_a_cloud {
        return None;
    }
    let real_home = super::disk::canonicalize(home).ok()?;
    (real_home != home).then(|| cloud_of(real, &real_home)).flatten()
}

/// iCloud Drive's *Desktop & Documents Folders*. `~/Desktop` and `~/Documents` stay where they
/// are, and iCloud Drive links each into itself — `com~apple~CloudDocs/Documents` →
/// `~/Documents` — so that link is the sign ([`kept_in_icloud`]), asked only of a path in one of
/// the two. (Measured nowhere yet: the Mac this was written on has no iCloud Drive.)
fn desktop_and_documents(real: &Path, home: &Path) -> Option<Cloud> {
    let homes = [Some(home.to_path_buf()), (!real.starts_with(home)).then(|| super::disk::canonicalize(home).ok()).flatten()];
    for home in homes.into_iter().flatten() {
        let Some(folder) = DESKTOP_AND_DOCUMENTS.into_iter().find(|f| real.starts_with(home.join(f))) else { continue };
        return kept_in_icloud(&home, folder).then(|| Cloud { root: home.join(folder), provider: "iCloud Drive".into(), account: None });
    }
    None
}

/// The two folders iCloud's *Desktop & Documents Folders* takes.
const DESKTOP_AND_DOCUMENTS: [&str; 2] = ["Desktop", "Documents"];

/// Whether iCloud Drive keeps `home`'s `folder`: its link into iCloud Drive is there and points
/// back at it — one `lstat` and one `readlink` inside `com~apple~CloudDocs`. It is asked of every
/// Trash question, Get info and move under the folder, and a **yes** is kept for the launch: the
/// setting is one the user changes rarely and Dibs hears nothing of (no notification, and
/// watching the link would itself be reading inside iCloud Drive). A **no** is never kept, and
/// asked again each time: the user can turn Desktop & Documents on while Dibs runs, and a "no"
/// kept from before then — or from a first look while iCloud Drive was not yet up — had the Trash
/// say "put it back" over a file it deleted from iCloud Drive online. A kept "yes" gone stale costs
/// a warning too many; a kept "no", the warning. Apple documents no privacy prompt for reading
/// there — its PrivacyPreferencesPolicyControl reference has no iCloud Drive service — so the link
/// stays the sign: Finder's own preference for it is undocumented.
fn kept_in_icloud(home: &Path, folder: &'static str) -> bool {
    static KEPT: std::sync::Mutex<Vec<(PathBuf, &str)>> = std::sync::Mutex::new(Vec::new());
    fn known(kept: &[(PathBuf, &'static str)], home: &Path, folder: &str) -> bool {
        kept.iter().any(|(h, f)| h == home && *f == folder)
    }
    let lock = || KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if known(&lock(), home, folder) {
        return true;
    }
    // Asked with no lock held: a look inside iCloud Drive that waits holds up no other question.
    let link = icloud_drive(home).join(folder);
    let kept = super::disk::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink())
        && super::disk::read_link(&link).is_ok_and(|target| {
            let target = if target.is_absolute() { target } else { super::lexical(&icloud_drive(home).join(target)) };
            super::lexical(&target) == home.join(folder)
        });
    if kept {
        let mut now = lock();
        if !known(&now, home, folder) {
            now.push((home.to_path_buf(), folder));
        }
    }
    kept
}

/// How a path reads on a row: under a cloud root, the root's friendly name and the rest as
/// `›`-separated names (`OneDrive (contoso.com) › Customers › Q3.pdf`); otherwise `None`, and the
/// row shows the path as it is.
pub fn friendly_path(path: &Path, home: &Path) -> Option<String> {
    let cloud = cloud_of(path, home)?;
    let rest = path.strip_prefix(&cloud.root).ok()?;
    let mut out = cloud.friendly();
    for part in rest.components() {
        out.push_str(" › ");
        out.push_str(&part.as_os_str().to_string_lossy());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_folders_read_as_a_person_would_say_them() {
        let cases = [
            ("OneDrive-contoso.com", "OneDrive (contoso.com)"),
            ("OneDrive-Personal", "OneDrive (Personal)"),
            ("OneDrive-SharedLibraries-contoso.com", "OneDrive (contoso.com · shared libraries)"),
            ("GoogleDrive-me@gmail.com", "Google Drive (me@gmail.com)"),
            ("Dropbox", "Dropbox"),
            ("Box-Box", "Box (Box)"),
            ("WorkDocsDrive-Documents", "WorkDocs Drive (Documents)"),
            ("SomeNewDrive-acct", "Some New Drive (acct)"),
        ];
        for (folder, friendly) in cases {
            let (provider, account) = read_folder_name(folder);
            assert_eq!(Cloud { root: PathBuf::new(), provider, account }.friendly(), friendly, "{folder}");
        }
    }

    #[test]
    fn a_path_is_in_a_cloud_by_its_name_alone() {
        let home = Path::new("/Users/me");
        let file = home.join("Library/CloudStorage/OneDrive-contoso.com/Customers/Q3.pdf");
        assert_eq!(friendly_path(&file, home).as_deref(), Some("OneDrive (contoso.com) › Customers › Q3.pdf"));
        assert_eq!(
            friendly_path(&home.join("Library/Mobile Documents/com~apple~CloudDocs/Notes"), home).as_deref(),
            Some("iCloud Drive › Notes")
        );
        assert!(is_in_cloud(&home.join("Library/CloudStorage/Dropbox"), home));
        assert!(!is_in_cloud(&home.join("Library/CloudStoragex/Dropbox"), home), "by component, not by prefix");
        assert!(!is_in_cloud(&home.join("Documents"), home));
        assert!(cloud_of(&home.join("Library/CloudStorage"), home).is_none(), "the folder of roots is not one");
    }

    #[test]
    fn the_trash_warning_names_the_provider() {
        let (provider, account) = read_folder_name("OneDrive-contoso.com");
        let warning = Cloud { root: PathBuf::new(), provider, account }.trash_warning();
        assert!(warning.contains("deletes it from OneDrive online"), "{warning}");
    }
}
