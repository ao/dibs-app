//! The services that carry the sync folder — iCloud Drive, Dropbox, Google Drive, OneDrive, Box,
//! Syncthing, Resilio Sync, a share on a NAS, a drive — and every one of them first-class (the
//! owner's ruling 4 of 2026-10-30). What each leaves in the folder, recognised and never read as
//! data.
//!
//! Pure: names in, verdicts out. The facts are the providers research's of October 2026 (§1 and
//! R1–R37, each with its source; it is not published), and a bracketed tag here is one of its rows.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use super::engine::Problem;
use super::backend::local_folder::Volume;
use super::backend::{Nest, NestError, NestObject};
use super::crypto::{self, CryptoError, NestKey};
use super::keys::{self, Shape};
use super::DeviceUuid;

/// What a provider made of one of Dibs's folder names when two Macs created it at about the same
/// time (R17): iCloud Drive renames the newcomer `devices 2` [A8][A21]; Dropbox's add-mode and Google
/// Drive's desktop app give a second item of one name `devices (1)` [D7][G8]. The name it is a copy
/// of, if `name` is one — `None` for every name Dibs writes.
pub fn duplicate_of(name: &str) -> Option<&str> {
    let (base, tail) = name.rsplit_once(' ')?;
    if base.is_empty() || base.ends_with(' ') {
        return None;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // "devices 2", "devices 13": iCloud numbers from 2, and never pads.
    if digits(tail) && !tail.starts_with('0') && tail != "1" {
        return Some(base);
    }
    // "devices (1)": numbered from 1.
    let inner = tail.strip_prefix('(')?.strip_suffix(')')?;
    digits(inner).then_some(base)
}

/// The folder of `key` that is a provider's copy of one of Dibs's — `devices 2`,
/// `devices/<uuid> 2`, `devices/<uuid>/blobs (1)` — as a path in the sync folder, if one is.
pub fn duplicate_folder(key: &str) -> Option<String> {
    let parts: Vec<&str> = key.split('/').collect();
    let dirs = &parts[..parts.len().saturating_sub(1)];
    let copy = |i: usize| Some(dirs[..=i].join("/"));
    let of = |name: &str| duplicate_of(name).map(str::to_ascii_lowercase);
    match dirs {
        [top, ..] if of(top).as_deref() == Some(keys::DEVICES_FOLDER) => copy(0),
        [top, device, ..] if top.eq_ignore_ascii_case(keys::DEVICES_FOLDER) && DeviceUuid::parse(device).is_err() => {
            duplicate_of(device).filter(|d| DeviceUuid::parse(d).is_ok()).and(copy(1))
        }
        [top, _, blobs, ..] if top.eq_ignore_ascii_case(keys::DEVICES_FOLDER) && of(blobs).as_deref() == Some(keys::BLOBS_FOLDER) => copy(2),
        _ => None,
    }
}

/// Which provider's spelling a conflict copy's name is in: R25's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Spelling {
    /// `log-000042 2.dibs`: iCloud Drive renames a colliding new item [A8][A21].
    ICloud,
    /// `log-000042 (2).dibs`: Dropbox's add-mode [D7]; Google Drive and Box are reported to number
    /// the same way (U).
    Numbered,
    /// `log-000042 (Ann's conflicted copy 2026-10-30).dibs`, and Dropbox's case, Unicode,
    /// whitespace and selective-sync conflicts [D7][D8].
    Dropbox,
    /// `log-000042-MacBook Pro.dibs`: OneDrive appends the computer's name, spaces and all [O4][O8].
    OneDrive,
    /// `log-000042 (ann@example.com).dibs`: Box Drive's (format U) [B4].
    Box,
    /// `log-000042.sync-conflict-20261030-120000-ABCDEFG.dibs` [S1][S9].
    Syncthing,
    /// `log-000042.Conflict.dibs`: Resilio Sync's. NEVER deleted: that deletes the peer's file [RS3].
    Resilio,
}

/// What a name in the folder that `keys::recognise` declines is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Declined {
    /// The system's or a provider's own file, or a temporary — `.DS_Store`, `._log-000001.dibs`
    /// (every file macOS writes on FAT gets one, measured), `Icon\r`, `desktop.ini`, `~$…`,
    /// `.syncthing.….tmp`, `….!sync`, a macOS 13 `.….icloud` stub (R24). Ignored, never counted.
    Litter,
    /// A conflict copy a provider made of one of Dibs's objects (R25): which spelling, and the
    /// object it is a copy of, where that is one of Dibs's shapes.
    Conflict { spelling: Spelling, of: Option<Shape> },
    /// A Resilio Sync placeholder — `….rsls`, `.rsl`, `.bts` — of a file Selective Sync keeps off this
    /// Mac (R22). Never deleted: that deletes the file on every Mac [RS5].
    Placeholder,
    /// Inside a folder a provider made a copy of (R17).
    InDuplicate { folder: String },
    /// Anything else. Not Dibs's.
    Other,
}

fn spellings() -> &'static [(Spelling, Regex)] {
    static ALL: OnceLock<Vec<(Spelling, Regex)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let r = |s: &str| Regex::new(s).expect("a valid pattern");
        vec![
            (Spelling::Syncthing, r(r"^(?P<stem>.+)\.sync-conflict-\d{8}-\d{6}-[A-Z0-9]{7}(?P<ext>\.dibs)$")),
            (Spelling::Resilio, r(r"^(?P<stem>.+)\.Conflict\d*(?P<ext>\.dibs)$")),
            (Spelling::Dropbox, r(r"^(?P<stem>.+?) \((?:[^()]*['’]s )?conflicted copy(?: \d{4}-\d{2}-\d{2})?(?: \d+)?\)(?P<ext>\.dibs)$")),
            (Spelling::Dropbox, r(r"^(?P<stem>.+?) \((?:Case|Unicode Encoding|Whitespace) Conflict(?: \d+)?\)(?P<ext>\.dibs)$")),
            (Spelling::Dropbox, r(r"^(?P<stem>.+?) \(selective sync conflict(?: \d+)?\)(?P<ext>\.dibs)$")),
            (Spelling::Box, r(r"^(?P<stem>.+?) \([^()@]+@[^()]+\)(?P<ext>\.dibs)$")),
            (Spelling::Numbered, r(r"^(?P<stem>.+?) \(\d+\)(?P<ext>\.dibs)$")),
            // OneDrive: only after one of Dibs's own stems, since a hyphen and text is otherwise a
            // name like any other.
            (Spelling::OneDrive, r(r"^(?P<stem>(?:log|snapshot|keys)-\d{6}|registry|retired|[0-9a-f]{2,})-(?P<computer>.+?)(?:-\d+)?(?P<ext>\.dibs)$")),
            (Spelling::ICloud, r(r"^(?P<stem>.+?) (?:[2-9]|[1-9]\d+)(?P<ext>\.dibs)$")),
        ]
    })
}

/// R24: a name never read and never counted. Dibs writes no name that starts with `.` or `~`, or
/// ends `.tmp` outside its staging folder.
fn is_litter(leaf: &str) -> bool {
    leaf.starts_with('.')
        || leaf.starts_with('~')
        || leaf.ends_with(keys::TEMP_SUFFIX)
        || leaf.ends_with(".!sync")
        || leaf == "Icon\r"
        || leaf.eq_ignore_ascii_case("desktop.ini")
        // Windows' thumbnail cache, spelled so `tests/sync_scope.rs` does not take it for a
        // database sync opens.
        || leaf.to_ascii_lowercase().strip_prefix("thumbs.").is_some_and(|ext| ext == "db")
}

/// R22: Resilio Sync's Selective Sync placeholders [RS2].
fn is_placeholder(leaf: &str) -> bool {
    [".rsls", ".rsl", ".bts"].iter().any(|ext| leaf.ends_with(ext))
}

/// What `key`, which `keys::recognise` declined, is (R17, R22, R24, R25).
pub fn classify(key: &str) -> Declined {
    if let Some(folder) = duplicate_folder(key) {
        return Declined::InDuplicate { folder };
    }
    let (dir, leaf) = match key.rsplit_once('/') {
        Some((dir, leaf)) => (Some(dir), leaf),
        None => (None, key),
    };
    if is_litter(leaf) {
        return Declined::Litter;
    }
    if is_placeholder(leaf) {
        return Declined::Placeholder;
    }
    for (spelling, pattern) in spellings() {
        let Some(found) = pattern.captures(leaf) else { continue };
        let original_leaf = format!("{}{}", &found["stem"], &found["ext"]);
        let original = match dir {
            Some(dir) => format!("{dir}/{original_leaf}"),
            None => original_leaf,
        };
        return Declined::Conflict { spelling: *spelling, of: keys::recognise(&original) };
    }
    Declined::Other
}

/// Which service carries the sync folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncProviderKind")]
pub enum ProviderKind {
    #[serde(rename = "iCloudDrive")]
    ICloudDrive,
    Dropbox,
    GoogleDrive,
    OneDrive,
    /// `OneDrive-SharedLibraries-<org>`: a SharePoint library, which other people can read.
    SharePoint,
    Box,
    /// Any other File Provider service under `~/Library/CloudStorage`.
    FileProvider,
    Syncthing,
    Resilio,
    /// A share on a NAS or a server: SMB, AFP, NFS, WebDAV.
    NetworkVolume,
    /// A drive: USB, Thunderbolt, an SD card, a second internal disk.
    Drive,
    /// A folder on this Mac that nothing is known to copy anywhere.
    ThisMac,
}

impl ProviderView {
    /// The view of `kind`, named `name`: its pin hint and what it keeps after an erase follow from
    /// the kind — OneDrive's work-or-school retention for any account but Personal.
    pub fn new(kind: ProviderKind, name: String, warning: Option<String>) -> Self {
        Self::of_folder(kind, name, warning, super::service::ICLOUD_FOLDER_NAME)
    }

    /// [`Self::new`] for a sync folder called `folder` — an empty one, or one already named, keeps
    /// its own name, and the pin instruction says it (the providers re-check's #13 a). Google
    /// Drive's Mirror mode (`…, mirrored)`) keeps every file on this Mac: no pin instruction (#13 b).
    pub fn of_folder(kind: ProviderKind, name: String, warning: Option<String>, folder: &str) -> Self {
        let work_or_school = matches!(kind, ProviderKind::OneDrive | ProviderKind::SharePoint) && name != "OneDrive (Personal)";
        let pin = if name.ends_with(", mirrored)") { None } else { pin_hint(kind, folder) };
        Self { kind, pin_hint: pin, after_erase: after_erase(kind, work_or_school).to_owned(), name, warning }
    }

    /// iCloud Drive's, for the default folder.
    pub fn icloud_drive() -> Self {
        Self {
            kind: ProviderKind::ICloudDrive,
            name: "iCloud Drive".to_owned(),
            warning: None,
            pin_hint: pin_hint(ProviderKind::ICloudDrive, super::service::ICLOUD_FOLDER_NAME),
            after_erase: after_erase(ProviderKind::ICloudDrive, false).to_owned(),
        }
    }
}

impl ProviderKind {
    /// Whether a hard link may ever publish here: never on Box Drive, which does not sync a file
    /// with two directory entries [B5] (R10).
    pub fn hard_links_allowed(self) -> bool {
        !matches!(self, Self::Box)
    }

    /// A File Provider service: its files can be online-only placeholders (R18–R21).
    pub fn has_placeholders(self) -> bool {
        matches!(self, Self::ICloudDrive | Self::Dropbox | Self::GoogleDrive | Self::OneDrive | Self::SharePoint | Self::Box | Self::FileProvider)
    }
}

/// The provider of a folder, as Settings › Sync shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncProvider")]
pub struct ProviderView {
    pub kind: ProviderKind,
    /// "iCloud Drive", "OneDrive (contoso.com)", "Google Drive (me@gmail.com)", "Syncthing", "the
    /// drive “BACKUP”".
    pub name: String,
    /// Something to know before syncing there, when there is something.
    pub warning: Option<String>,
    /// How to keep the folder downloaded, in the provider's own words (R21).
    pub pin_hint: Option<String>,
    /// What the provider keeps after Dibs deletes its files there, and how to remove it (R37):
    /// what the "Erase synced data" sheet says after "This Mac removes its own files there now, and
    /// deletes the key that unlocks them".
    pub after_erase: String,
}

/// R37: what each provider keeps after Dibs deletes its files from the folder — shown after
/// "This Mac removes its own files there now, and deletes the key that unlocks them." Never a
/// promise that the files are gone: those copies are encrypted, and unreadable once the key and the
/// recovery code are gone.
pub fn after_erase(kind: ProviderKind, work_or_school: bool) -> &'static str {
    match kind {
        ProviderKind::ICloudDrive => {
            "iCloud Drive keeps deleted files in Recently Deleted for 30 days. To remove them now: iCloud.com › Drive › Recently Deleted › Delete All. Time Machine backups of your Macs may still hold copies."
        }
        ProviderKind::Dropbox => {
            "Dropbox keeps deleted files for 30 days (Basic, Plus, Family), 180 days (Professional, Essentials, Standard, Business) or 365 days (Advanced, Business Plus, Enterprise), and up to 10 years with Extended Version History. To remove them now: dropbox.com › Deleted files › select the Dibs Sync folder › Permanently delete. A team admin's retention policy can prevent this."
        }
        ProviderKind::GoogleDrive => {
            "Google Drive keeps deleted files in Trash for 30 days, and they still count toward your storage. To remove them now: drive.google.com › Trash › Empty trash."
        }
        ProviderKind::OneDrive | ProviderKind::SharePoint if work_or_school => {
            "Your organisation's OneDrive keeps deleted files for 93 days, including a second recycle bin that only an administrator can empty, and may keep versions longer under its retention rules. If OneDrive asks whether to remove many files, choose Remove."
        }
        ProviderKind::OneDrive | ProviderKind::SharePoint => {
            "OneDrive keeps deleted files in the Recycle bin for 30 days. To remove them now: onedrive.com › Recycle bin › Empty recycle bin. If OneDrive asks whether to remove many files, choose Remove."
        }
        ProviderKind::Box => {
            "Box keeps deleted files in Trash for 30 days unless your administrator changed this. Emptying Trash may need permission, Box Support can restore purged items for 14 days on paid plans, and retention policies or legal holds can keep copies."
        }
        ProviderKind::FileProvider => {
            "The service behind this folder may keep deleted files in a trash or a version history for a while; its website says how to empty it."
        }
        ProviderKind::Syncthing => {
            "Your other Macs delete their copies when they next connect. If File Versioning is on for this folder, each Mac keeps old copies in the hidden .stversions folder; empty it on every Mac."
        }
        ProviderKind::Resilio => {
            "Each of your other Macs moves deleted files into the folder's hidden .sync/Archive and keeps them for 30 days. To remove them now, clear the archive on every Mac."
        }
        ProviderKind::NetworkVolume => {
            "Files are deleted from the share at once, unless your NAS keeps a recycle bin (for example Synology #recycle) or snapshots. Those keep copies until emptied or expired; ask whoever runs the NAS."
        }
        ProviderKind::Drive | ProviderKind::ThisMac => {
            "Files are deleted at once, but their (encrypted) data stays on the disk until it is overwritten. Time Machine backups may still hold copies."
        }
    }
}

/// What detection asks of the disk — a few `lstat`s, a `readlink`, one listing of
/// `~/Library/CloudStorage`, the volume — and never a read inside a cloud folder. A trait so every
/// case is a fixture test.
pub trait Look {
    fn is_dir(&self, path: &Path) -> bool;
    fn exists(&self, path: &Path) -> bool;
    fn read_link(&self, path: &Path) -> Option<PathBuf>;
    fn list(&self, dir: &Path) -> Vec<String>;
    fn volume(&self, path: &Path) -> Volume;
    fn read_small(&self, path: &Path) -> Result<Option<String>, String>;
    fn canonical(&self, path: &Path) -> Option<PathBuf>;
}

/// The disk, as detection reads it.
pub struct Disk;

impl Look for Disk {
    fn is_dir(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }
    fn exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }
    fn read_link(&self, path: &Path) -> Option<PathBuf> {
        std::fs::read_link(path).ok()
    }
    fn list(&self, dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).into_iter().flatten().flatten().take(64).map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    }
    fn volume(&self, path: &Path) -> Volume {
        super::backend::local_folder::volume_of(path)
    }
    fn read_small(&self, path: &Path) -> Result<Option<String>, String> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
            Ok(metadata) if !metadata.is_file() => return Err("it is not a regular file".into()),
            Ok(_) => {}
        }
        let bytes = super::backend::local_folder::read_prefix_no_follow(path, 64 * 1024)
            .map_err(|error| error.to_string())?;
        String::from_utf8(bytes).map(Some).map_err(|_| "it is not UTF-8 text".into())
    }
    fn canonical(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok()
    }
}

/// R21: how to keep the sync folder downloaded, in each provider's own words — for one whose files
/// can be online-only placeholders.
pub fn pin_hint(kind: ProviderKind, folder: &str) -> Option<String> {
    let choose = |what: &str| format!("To keep it on this Mac: in Finder, Control-click the {folder} folder and choose {what}.");
    Some(match kind {
        ProviderKind::ICloudDrive => choose("Keep Downloaded (macOS 15 or later, with Optimise Mac Storage on; with it off, iCloud keeps the files here anyway)"),
        ProviderKind::Dropbox => choose("Make available offline"),
        ProviderKind::GoogleDrive => choose("Offline access › Available offline"),
        ProviderKind::OneDrive | ProviderKind::SharePoint => choose("Always Keep on This Device"),
        ProviderKind::Box => choose("Make Available Offline"),
        ProviderKind::FileProvider => format!("To keep it on this Mac, choose the provider's own “keep downloaded” or “available offline” for the {folder} folder in Finder."),
        _ => return None,
    })
}

/// Provider words a `~/Library/CloudStorage` folder starts with, as they read (the files module
/// keeps the same table for file browsing; sync may not name that module, `tests/sync_scope.rs`).
const CLOUD_WORDS: &[(&str, &str)] = &[
    ("WorkDocsDrive", "WorkDocs Drive"),
    ("pCloudDrive", "pCloud Drive"),
    ("ProtonDrive", "Proton Drive"),
    ("Nextcloud", "Nextcloud"),
    ("SynologyDrive", "Synology Drive"),
    ("Egnyte", "Egnyte"),
];

/// `SomeNewDrive` → `Some New Drive`, for a File Provider not in [`CLOUD_WORDS`].
fn spaced(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase() {
            out.push(' ');
        }
        out.push(*c);
    }
    out
}

/// R1 step 2: a `~/Library/CloudStorage/<dir>` folder's provider, name and warning.
fn cloud_storage(dir: &str) -> (ProviderKind, String, Option<String>) {
    let (head, tail) = match dir.split_once('-') {
        Some((head, tail)) => (head, Some(tail).filter(|t| !t.trim().is_empty())),
        None => (dir, None),
    };
    let named = |provider: &str| match tail {
        Some(account) => format!("{provider} ({account})"),
        None => provider.to_owned(),
    };
    match head {
        "Dropbox" => (ProviderKind::Dropbox, named("Dropbox"), Some(DROPBOX_DEVICES.to_owned())),
        "GoogleDrive" => (ProviderKind::GoogleDrive, named("Google Drive"), None),
        "OneDrive" => match tail.and_then(|t| t.strip_prefix("SharedLibraries-")) {
            Some(org) => (
                ProviderKind::SharePoint,
                format!("SharePoint ({org})"),
                Some(format!("This is a SharePoint library of {org}'s: other people there can see the Dibs Sync folder, though not read what is in it.")),
            ),
            None => (ProviderKind::OneDrive, named("OneDrive"), None),
        },
        "Box" => (
            ProviderKind::Box,
            if tail == Some("Box") || tail.is_none() { "Box".to_owned() } else { named("Box") },
            Some(BOX_MACOS.to_owned()),
        ),
        other => {
            let word = CLOUD_WORDS.iter().find(|(w, _)| w.eq_ignore_ascii_case(other)).map_or_else(|| spaced(other), |(_, f)| (*f).to_owned());
            (ProviderKind::FileProvider, named(&word), None)
        }
    }
}

/// R34: Dropbox Basic's device limit [D15].
const DROPBOX_DEVICES: &str = "Dropbox Basic lets three devices sync, and each of your Macs counts toward that.";
/// R34: Box Drive supports only the two newest macOS releases [B10].
const BOX_MACOS: &str = "Box Drive supports only the two newest versions of macOS.";
/// R1 step 8.
const NOTHING_COPIES_IT: &str = "Nothing copies this folder to your other Macs unless you set up a sync app for it.";

/// The folder as it really is: links followed, so `~/Dropbox` is Dropbox's — or, for a folder not
/// made yet, its parent's real path and its own name.
fn resolved(folder: &Path, look: &dyn Look) -> PathBuf {
    if let Some(real) = look.canonical(folder) {
        return real;
    }
    match (folder.parent().and_then(|p| look.canonical(p)), folder.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => folder.to_path_buf(),
    }
}

/// R1: which service carries `folder`, for `home`, in R1's order — iCloud Drive (Desktop & Documents
/// included), a `~/Library/CloudStorage` provider, Google Drive's mirrored folder, Dropbox's legacy
/// folder, a Syncthing or Resilio Sync folder, a network share, a drive, and otherwise this Mac.
pub fn detect(folder: &Path, home: &Path, look: &dyn Look) -> ProviderView {
    let (kind, name, warning) = carrier(&resolved(folder, look), home, look);
    let called = folder.file_name().map_or_else(|| super::service::ICLOUD_FOLDER_NAME.to_owned(), |n| n.to_string_lossy().into_owned());
    ProviderView::of_folder(kind, name, warning, &called)
}

/// R1's ladder over a resolved folder.
fn carrier(folder: &Path, home: &Path, look: &dyn Look) -> (ProviderKind, String, Option<String>) {
    let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    let storage = home.join("Library/CloudStorage");
    let icloud_drive = || (ProviderKind::ICloudDrive, "iCloud Drive".to_owned(), None);
    if folder.starts_with(home.join("Library/Mobile Documents")) {
        return icloud_drive();
    }
    // Desktop & Documents in iCloud: iCloud Drive keeps a link to each, into itself [A36].
    for kept in ["Desktop", "Documents"] {
        if folder.starts_with(home.join(kept)) && look.read_link(&icloud.join(kept)).is_some_and(|t| t == home.join(kept)) {
            return icloud_drive();
        }
    }
    if let Ok(rest) = folder.strip_prefix(&storage) {
        if let Some(dir) = rest.components().next() {
            return cloud_storage(&dir.as_os_str().to_string_lossy());
        }
    }
    // Google Drive's mirrored mode: `My Drive` there is a link to a plain folder [G4][G13].
    for dir in look.list(&storage).into_iter().filter(|d| d.starts_with("GoogleDrive-")) {
        if let Some(target) = look.read_link(&storage.join(&dir).join("My Drive")) {
            let target = if target.is_absolute() { target } else { storage.join(&dir).join(target) };
            if folder.starts_with(&target) {
                let account = dir.trim_start_matches("GoogleDrive-");
                return (ProviderKind::GoogleDrive, format!("Google Drive ({account}, mirrored)"), None);
            }
        }
    }
    // Dropbox's legacy folder, from its own `info.json` [D4]. A refused read is carried into the
    // provider row rather than turning "could not inspect Dropbox" into "this is on this Mac".
    let mut detection_warning = None;
    let dropbox_info = match look.read_small(&home.join(".dropbox/info.json")) {
        Ok(Some(text)) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(info) => Some(info),
            Err(error) => {
                detection_warning = Some(format!("Dibs could not read Dropbox's folder information ({error})"));
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            detection_warning = Some(format!("Dibs could not read Dropbox's folder information ({error})"));
            None
        }
    };
    if let Some(info) = dropbox_info {
        for (account, entry) in info.as_object().into_iter().flatten() {
            if let Some(path) = entry.get("path").and_then(serde_json::Value::as_str) {
                if !path.is_empty() && folder.starts_with(path) {
                    let name = if account == "personal" { "Dropbox".to_owned() } else { format!("Dropbox ({account})") };
                    return (ProviderKind::Dropbox, name, Some(DROPBOX_DEVICES.to_owned()));
                }
            }
        }
    }
    let warning = |provider: Option<String>| match (detection_warning.clone(), provider) {
        (Some(read), Some(provider)) => Some(format!("{read}. {provider}")),
        (Some(read), None) => Some(read),
        (None, provider) => provider,
    };
    // A Syncthing or Resilio Sync folder: its marker in the folder or above it [S3][RS1].
    for dir in folder.ancestors().filter(|d| d.parent().is_some()) {
        if look.exists(&dir.join(".stfolder")) {
            return (ProviderKind::Syncthing, "Syncthing".to_owned(), warning(None));
        }
        if look.exists(&dir.join(".sync/ID")) {
            return (ProviderKind::Resilio, "Resilio Sync".to_owned(), warning(None));
        }
    }
    let existing = folder.ancestors().find(|d| look.is_dir(d)).unwrap_or(folder);
    let volume = look.volume(existing);
    let mount_name = volume.mount.as_ref().and_then(|m| m.file_name()).map(|n| n.to_string_lossy().into_owned());
    if volume.network {
        let share = mount_name.unwrap_or_else(|| "the server".to_owned());
        return (ProviderKind::NetworkVolume, format!("the network share “{share}”"), warning(None));
    }
    if let (Some(name), true) = (mount_name, volume.mount.as_ref().is_some_and(|m| m.starts_with("/Volumes"))) {
        return (ProviderKind::Drive, format!("the drive “{name}”"), warning(Some(DRIVE_ONE_AT_A_TIME.to_owned())));
    }
    (ProviderKind::ThisMac, "a folder on this Mac".to_owned(), warning(Some(NOTHING_COPIES_IT.to_owned())))
}

/// A drive carries the folder between Macs only as it is carried: plugged into one at a time.
const DRIVE_ONE_AT_A_TIME: &str = "A drive syncs your Macs only when you move it from one to another: plug it into one Mac at a time.";

/// The cloud folders on this Mac a user may sync through, each by name (item 6 of FX-P, the
/// owner's ruling 4): iCloud Drive first where it is on, then each `~/Library/CloudStorage`
/// provider — the folder sync would use being a `Dibs Sync` inside its own (inside Google Drive's
/// `My Drive`), never a provider's root itself. Read from one listing of `~/Library/CloudStorage`
/// and an `lstat` each; nothing inside a cloud folder is read. SharePoint libraries are not offered
/// (other people can read them); "Other folder…" can still choose one, and says so.
pub fn choices(home: &Path, look: &dyn Look) -> Vec<(PathBuf, ProviderView)> {
    let named = super::service::ICLOUD_FOLDER_NAME;
    let mut out = Vec::new();
    let icloud = home.join(super::service::ICLOUD_DRIVE_IN_HOME);
    if look.is_dir(&icloud) {
        out.push((icloud.join(named), ProviderView::icloud_drive()));
    }
    let storage = home.join("Library/CloudStorage");
    let mut dirs = look.list(&storage);
    dirs.sort();
    let there = |p: &Path| look.is_dir(p) || look.read_link(p).is_some();
    for dir in dirs {
        if dir.starts_with('.') || dir.starts_with("OneDrive-SharedLibraries-") {
            continue;
        }
        let root = storage.join(&dir);
        let base = if dir.starts_with("GoogleDrive-") { root.join("My Drive") } else { root.clone() };
        if !there(&root) || !there(&base) {
            continue;
        }
        let (kind, name, warning) = cloud_storage(&dir);
        out.push((base.join(named), ProviderView::new(kind, name, warning)));
    }
    out
}

/// Every service that would carry `folder` — iCloud Drive, a CloudStorage provider, Dropbox's legacy
/// folder, Syncthing, Resilio Sync — by name: more than one is two engines fighting over one set of
/// files (R4 c).
fn carriers(folder: &Path, home: &Path, look: &dyn Look) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let icloud = home.join(super::service::ICLOUD_DRIVE_IN_HOME);
    let kept = |f: &str| folder.starts_with(home.join(f)) && look.read_link(&icloud.join(f)).is_some_and(|t| t == home.join(f));
    if folder.starts_with(home.join("Library/Mobile Documents")) || kept("Desktop") || kept("Documents") {
        out.push("iCloud Drive".into());
    }
    if let Some(dir) = folder.strip_prefix(home.join("Library/CloudStorage")).ok().and_then(|r| r.components().next()) {
        out.push(cloud_storage(&dir.as_os_str().to_string_lossy()).1);
    }
    for dir in folder.ancestors().filter(|d| d.parent().is_some()) {
        if look.exists(&dir.join(".stfolder")) && !out.iter().any(|c| c == "Syncthing") {
            out.push("Syncthing".into());
        }
        if look.exists(&dir.join(".sync/ID")) && !out.iter().any(|c| c == "Resilio Sync") {
            out.push("Resilio Sync".into());
        }
    }
    out
}

/// Why `folder` — the folder sync would use — cannot be one, said for a person, if it cannot
/// (providers.md R4, R6). Nothing is written to find out.
pub fn refusal(folder: &Path, home: &Path, look: &dyn Look) -> Option<String> {
    let storage = home.join("Library/CloudStorage");
    // (a) `~/Library/CloudStorage` itself, or a folder directly in it, where only providers' own are.
    if folder == storage || folder.parent() == Some(storage.as_path()) {
        return Some(
            "~/Library/CloudStorage holds each cloud service's own folder and nothing else: choose the folder of one of them, \
             such as Dropbox or OneDrive, and Dibs makes its folder inside."
                .into(),
        );
    }
    // (b) Google Drive: only My Drive is the user's, offline-able and theirs to write [G4].
    if let Ok(rest) = folder.strip_prefix(&storage) {
        let mut parts = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
        if parts.next().is_some_and(|dir| dir.starts_with("GoogleDrive-")) {
            match parts.next().as_deref() {
                Some("My Drive") => {}
                Some(other @ ("Shared drives" | "Other computers")) => {
                    return Some(format!("Google Drive keeps “{other}” online only, and they are not yours alone: choose a folder in My Drive."))
                }
                _ => return Some("Google Drive's own folder holds only My Drive and what is shared with you: choose My Drive, or a folder in it.".into()),
            }
        }
    }
    // (d) a folder iCloud Drive or Box will not upload [A18][B5].
    for part in folder.components().map(|c| c.as_os_str().to_string_lossy().into_owned()) {
        if part.ends_with(".nosync") || part.ends_with(".tmp") {
            return Some(format!(
                "iCloud Drive and Box do not upload a folder whose name ends .nosync or .tmp, so “{part}” cannot hold the sync folder."
            ));
        }
    }
    // (c) two services carrying one folder.
    let carried = carriers(folder, home, look);
    if carried.len() > 1 {
        return Some(format!(
            "{} and {} would both copy this folder, and fight over its files: choose a folder only one of them keeps.",
            carried[0], carried[1]
        ));
    }
    let provider = detect(folder, home, look);
    let existing = folder.ancestors().find(|d| look.is_dir(d)).unwrap_or(folder);
    // (e) OneDrive does not support a case-sensitive volume [O5].
    if matches!(provider.kind, ProviderKind::OneDrive | ProviderKind::SharePoint) && look.volume(existing).case_sensitive == Some(true) {
        return Some("OneDrive does not sync a case-sensitive volume, and this folder is on one.".into());
    }
    // R6: the path budget — Box's 255 characters and OneDrive's 400 inside the service's own folder
    // [B8][O6], 1024 for the whole path elsewhere — against the longest key Dibs writes.
    let inside = |root: &str| -> Option<usize> {
        let root = storage.join(root);
        folder.strip_prefix(&root).ok().map(|rest| rest.as_os_str().len())
    };
    let cloud_dir = folder.strip_prefix(&storage).ok().and_then(|r| r.components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned());
    let budget = match (provider.kind, cloud_dir.as_deref()) {
        (ProviderKind::Box, Some(dir)) => inside(dir).map(|n| (n, 255, "Box")),
        (ProviderKind::OneDrive | ProviderKind::SharePoint, Some(dir)) => inside(dir).map(|n| (n, 400, "OneDrive")),
        _ => None,
    };
    if let Some((used, limit, who)) = budget {
        if used + 1 + keys::LONGEST_KEY > limit {
            return Some(format!(
                "{who} allows paths of at most {limit} characters inside it, and Dibs's files in this folder would be longer: choose a folder nearer the top of {who}."
            ));
        }
    } else if folder.as_os_str().len() + 1 + keys::LONGEST_KEY > 1024 {
        return Some("This folder's path is too long for Dibs's files in it: choose one nearer the top of the disk.".into());
    }
    None
}

/// What a round's listing holds beyond Dibs's own objects, as the engine reports it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Findings {
    /// Folders a provider made a copy of (R17), by their path in the sync folder.
    pub duplicate_folders: BTreeSet<String>,
    /// Conflict copies of THIS Mac's own sealed segments, by the segment's key: two writers used
    /// its uuid — a cloned Mac, a restored backup (R25).
    pub own_segment_copies: BTreeSet<String>,
    /// Conflict copies of other Macs' sealed segments.
    pub segment_copies: usize,
    /// Every conflict copy but those of this Mac's own segments: blobs, entries, other Macs' segments.
    pub conflict_copies: usize,
    /// Resilio Sync placeholders (R22).
    pub placeholders: usize,
    /// Conflict copies of sealed segments not yet opened under the key: `(copy, original, own)`.
    /// Believed only once [`Findings::verify`] has opened them (the providers re-check's #5): a name
    /// anyone can write is no evidence of a second writer.
    pub unverified: Vec<(String, String, bool)>,
}

/// What a conflict copy of a sealed segment turned out to be, opened under the Nest's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyVerdict {
    /// Opens, and says something else than the original: a second writer under one uuid.
    Differs,
    /// Opens, and is the original again — or the original cannot be read to say otherwise: a
    /// duplicate the provider made, harmless.
    Same,
    /// Does not open under the key: litter anyone could write. Says nothing.
    Litter,
    /// Not on this Mac yet, or still arriving: asked for, and looked at again next round.
    NotYet,
}

/// The verdicts on conflict copies, by the copy's key, with the length and stamp they were given
/// at: a copy is opened again only when the folder lists it otherwise. Kept by the engine.
pub type CopyVerdicts = BTreeMap<String, (u64, Option<u64>, CopyVerdict)>;

/// How many conflict copies a round opens afresh, at most (the final re-check's P4): the rest wait
/// for the next round, unjudged and unsaid.
pub const COPIES_PER_ROUND: usize = 4;

/// Open `copy` as the object `original` — a provider's copy keeps the bytes, and the bytes are
/// sealed to the original's name — and compare it with the original. Read in steps, each refusing
/// what is not this Nest's before the next (the final re-check's P4): the header (its magic, this
/// key's id, a length a segment of its kind can have), then the first chunk, authenticated, and
/// only then the whole, bounded by `ceiling`. Junk costs a header.
fn copy_verdict(nest: &dyn Nest, key: &NestKey, copy: &str, original: &str, ceiling: u64) -> CopyVerdict {
    let first = |n: usize| match nest.get_prefix(copy, n) {
        Ok(bytes) => Ok(bytes),
        Err(NestError::NotDownloaded { .. }) => {
            let _ = nest.request_download(copy);
            Err(CopyVerdict::NotYet)
        }
        Err(NestError::EvictedDuringRead { .. } | NestError::ChangedWhileReading { .. }) => Err(CopyVerdict::NotYet),
        Err(_) => Err(CopyVerdict::Litter),
    };
    let header = match first(crypto::HEADER_BYTES) {
        Ok(header) => header,
        Err(verdict) => return verdict,
    };
    if crypto::key_id_of(&header) != Some(key.key_id()) || crypto::declared_sealed_len(&header).is_none_or(|len| len > ceiling) {
        return CopyVerdict::Litter;
    }
    let chunk = match first(crypto::HEADER_BYTES + crypto::CHUNK_PLAINTEXT_BYTES + crypto::CHUNK_TAG_BYTES) {
        Ok(chunk) => chunk,
        Err(verdict) => return verdict,
    };
    match crypto::open_prefix(key, original, &chunk) {
        Ok(opened) if !opened.stop.is_damage() => {}
        _ => return CopyVerdict::Litter,
    }
    let plain = match nest.get_bounded(copy, ceiling).map(|bytes| crypto::open(key, original, &bytes)) {
        Ok(Ok(plain)) => plain,
        Ok(Err(CryptoError::Incomplete))
        | Err(NestError::NotDownloaded { .. } | NestError::EvictedDuringRead { .. } | NestError::ChangedWhileReading { .. }) => {
            return CopyVerdict::NotYet;
        }
        _ => return CopyVerdict::Litter,
    };
    // The original unreadable — evicted, still arriving, damaged — says nothing yet; never "the
    // same" (P5). Gone, there is nothing a copy could be a second writer beside.
    match nest.get_bounded(original, ceiling) {
        Ok(bytes) => match crypto::open(key, original, &bytes) {
            Ok(theirs) if theirs != plain => CopyVerdict::Differs,
            Ok(_) => CopyVerdict::Same,
            Err(_) => CopyVerdict::NotYet,
        },
        Err(NestError::NotDownloaded { .. }) => {
            let _ = nest.request_download(original);
            CopyVerdict::NotYet
        }
        Err(NestError::EvictedDuringRead { .. } | NestError::ChangedWhileReading { .. }) => CopyVerdict::NotYet,
        Err(NestError::NotFound { .. }) => CopyVerdict::Same,
        Err(_) => CopyVerdict::NotYet,
    }
}

impl Findings {
    /// Open each conflict copy of a sealed segment under the key, once per change in the folder,
    /// and count it as what it is: a second writer only if it opens and differs (#5).
    pub fn verify(&mut self, nest: &dyn Nest, key: &NestKey, listed: &BTreeMap<String, NestObject>, verdicts: &mut CopyVerdicts) {
        verdicts.retain(|copy, _| listed.contains_key(copy));
        let mut fresh = 0usize;
        for (copy, original, own) in std::mem::take(&mut self.unverified) {
            let Some(object) = listed.get(&copy) else { continue };
            // A copy of a Mac this Nest does not know — no registry entry of its in the folder — is
            // nobody's second writer: not read at all (P4).
            let Some(shape) = keys::recognise(&original) else { continue };
            let Shape::Sealed { device, .. } = &shape else { continue };
            if !listed.contains_key(&keys::registry_key(device)) {
                continue;
            }
            let known = verdicts.get(&copy).filter(|(len, at, _)| *len == object.len && at.is_some() && *at == object.modified).map(|(_, _, v)| *v);
            let verdict = match known {
                Some(verdict) => verdict,
                // At most `COPIES_PER_ROUND` opened afresh a round.
                None if fresh >= COPIES_PER_ROUND => continue,
                None => {
                    fresh += 1;
                    copy_verdict(nest, key, &copy, &original, keys::ceiling(&shape))
                }
            };
            // Not yet is asked again next round, never kept (P5).
            if verdict != CopyVerdict::NotYet {
                verdicts.insert(copy, (object.len, object.modified, verdict));
            }
            match verdict {
                CopyVerdict::Differs if own => {
                    self.own_segment_copies.insert(original);
                }
                CopyVerdict::Differs => {
                    self.conflict_copies += 1;
                    self.segment_copies += 1;
                }
                CopyVerdict::Same => self.conflict_copies += 1,
                CopyVerdict::Litter | CopyVerdict::NotYet => {}
            }
        }
    }

    /// The problems the round says for them.
    pub fn problems(&self) -> Vec<Problem> {
        let mut out: Vec<Problem> = self.duplicate_folders.iter().map(|folder| Problem::DuplicateFolder { folder: folder.clone() }).collect();
        out.extend(self.own_segment_copies.iter().map(|key| Problem::IdentityConflict { key: key.clone() }));
        if self.conflict_copies > 0 {
            out.push(Problem::ConflictCopies { count: self.conflict_copies, segments: self.segment_copies });
        }
        if self.placeholders > 0 {
            out.push(Problem::SelectiveSync { count: self.placeholders });
        }
        out
    }
}

/// What `listing` — a round's keys — holds that Dibs did not write, for the round to say. A key
/// `keys::recognise` accepts is Dibs's and is not looked at here; nothing here is read.
pub fn findings<'a>(listing: impl IntoIterator<Item = &'a String>, own: &DeviceUuid) -> Findings {
    let mut out = Findings::default();
    for key in listing {
        if keys::recognise(key).is_some() {
            continue;
        }
        match classify(key) {
            Declined::InDuplicate { folder } => {
                out.duplicate_folders.insert(folder);
            }
            // A copy of a sealed segment is believed only once it opens under the key (#5).
            Declined::Conflict { of: Some(Shape::Sealed { device, series, segment }), .. } => {
                if let Ok(original) = keys::sealed_key(&device, series, segment) {
                    out.unverified.push((key.clone(), original, device == *own));
                }
            }
            Declined::Conflict { .. } => out.conflict_copies += 1,
            Declined::Placeholder => out.placeholders += 1,
            Declined::Litter | Declined::Other => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d";

    #[test]
    fn the_copies_providers_make_of_a_folder_are_recognised_and_nothing_dibs_writes_is() {
        for (made, of) in [
            ("devices 2", "devices"),
            ("devices 13", "devices"),
            ("devices (1)", "devices"),
            ("devices (2)", "devices"),
            ("blobs 2", "blobs"),
            ("Dibs Sync 2", "Dibs Sync"),
            ("Dibs Sync (1)", "Dibs Sync"),
            ("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d 2", UUID),
        ] {
            assert_eq!(duplicate_of(made), Some(of), "{made:?}");
        }
        for name in ["devices", "blobs", "Dibs Sync", "staging.tmp", "devices 1", "devices 02", "devices ()", "devices (x)", " 2", "devices  2", "log-000042.dibs"] {
            assert_eq!(duplicate_of(name), None, "{name:?}");
        }
    }

    /// R17: a key under a provider's copy of `devices/`, of a device's folder or of its `blobs/`
    /// names that copy — and no key Dibs writes names any.
    #[test]
    fn a_key_under_a_copied_folder_names_the_copy() {
        for (key, folder) in [
            (format!("devices 2/{UUID}/log-000001.dibs"), "devices 2".to_owned()),
            (format!("devices (1)/{UUID}/registry.dibs"), "devices (1)".to_owned()),
            (format!("Devices 2/{UUID}/log-000001.dibs"), "Devices 2".to_owned()),
            (format!("devices/{UUID} 2/log-000001.dibs"), format!("devices/{UUID} 2")),
            (format!("devices/{UUID}/blobs 2/aa.dibs"), format!("devices/{UUID}/blobs 2")),
            (format!("devices/{UUID}/blobs (1)/aa.dibs"), format!("devices/{UUID}/blobs (1)")),
        ] {
            assert_eq!(duplicate_folder(&key).as_deref(), Some(folder.as_str()), "{key}");
        }
        let device = DeviceUuid::parse(UUID).expect("a uuid");
        for key in [
            keys::log_key(&device, 1).expect("formats"),
            keys::registry_key(&device),
            keys::retired_key(&device),
            format!("devices/{UUID}/blobs/aa.dibs"),
            format!("devices/{UUID}/log-000042 2.dibs"),
            "devices/not-a-uuid 2/log-000001.dibs".to_owned(),
            ".DS_Store".to_owned(),
        ] {
            assert_eq!(duplicate_folder(&key), None, "{key}");
        }
    }

    /// R25: every provider's spelling of a conflict copy, of every shape Dibs writes, is recognised
    /// as one — with the object it is a copy of — and is never taken for the object itself.
    #[test]
    fn every_providers_conflict_copy_of_every_shape_is_recognised_as_one() {
        let device = DeviceUuid::parse(UUID).expect("a uuid");
        let shapes = [
            keys::log_key(&device, 42).expect("formats"),
            keys::registry_key(&device),
            keys::retired_key(&device),
            keys::blob_key(&device, &"ab".repeat(32)).expect("formats"),
        ];
        type Spell = fn(&str) -> String;
        let spellings: [(Spelling, Spell); 16] = [
            (Spelling::ICloud, |s| format!("{s} 2.dibs")),
            (Spelling::ICloud, |s| format!("{s} 13.dibs")),
            (Spelling::Numbered, |s| format!("{s} (1).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (Ann's conflicted copy 2026-10-30).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (Ann’s conflicted copy 2026-10-30 1).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (conflicted copy 2026-10-30).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (Case Conflict).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (Unicode Encoding Conflict 2).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (Whitespace Conflict).dibs")),
            (Spelling::Dropbox, |s| format!("{s} (selective sync conflict).dibs")),
            (Spelling::OneDrive, |s| format!("{s}-MacBook Pro.dibs")),
            (Spelling::OneDrive, |s| format!("{s}-MacBook Pro von Sebastian-1.dibs")),
            (Spelling::Box, |s| format!("{s} (ann@example.com).dibs")),
            (Spelling::Syncthing, |s| format!("{s}.sync-conflict-20261030-120000-ABCDEFG.dibs")),
            (Spelling::Resilio, |s| format!("{s}.Conflict.dibs")),
            (Spelling::Resilio, |s| format!("{s}.Conflict2.dibs")),
        ];
        for original in &shapes {
            let of = keys::recognise(original).expect("Dibs's own");
            let (dir, leaf) = original.rsplit_once('/').expect("a folder");
            let stem = leaf.strip_suffix(keys::OBJECT_SUFFIX).expect("the suffix");
            for (spelling, spell) in &spellings {
                let copy = format!("{dir}/{}", spell(stem));
                assert_eq!(keys::recognise(&copy), None, "{copy} was read as Dibs's own");
                assert_eq!(classify(&copy), Declined::Conflict { spelling: *spelling, of: Some(of.clone()) }, "{copy}");
            }
        }
        // A copy of a name of Dibs's shape under a folder that is no device's: still a conflict
        // copy, of nothing this Mac can read.
        assert_eq!(classify("devices/not-a-uuid/log-000001 2.dibs"), Declined::Conflict { spelling: Spelling::ICloud, of: None });
    }

    /// R24: what macOS and every provider leave in a folder — and Dibs's own temporaries — is
    /// litter: never read, never counted, never a conflict.
    #[test]
    fn the_litter_macos_and_the_providers_leave_is_never_counted() {
        let dir = format!("devices/{UUID}");
        for leaf in [
            ".DS_Store",
            "._log-000001.dibs",
            "._registry.dibs",
            "._log-000042 2.dibs",
            "Icon\r",
            "desktop.ini",
            "Thumbs.db",
            "~$draft",
            ".~lock.log-000001.dibs#",
            ".syncthing.log-000001.dibs.tmp",
            "~syncthing~log-000001.dibs.tmp",
            "log-000001.dibs.!sync",
            ".log-000001.dibs.icloud",
            ".dropbox",
            ".dropbox.attr",
            ".stfolder",
            ".stignore",
            "log-000001.dibs.3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d.99.tmp",
        ] {
            assert_eq!(classify(&format!("{dir}/{leaf}")), Declined::Litter, "{leaf:?}");
        }
        assert_eq!(classify(".DS_Store"), Declined::Litter);
    }

    /// R22: Resilio Sync's Selective Sync placeholders are recognised — and so refused, never read
    /// and never deleted (that deletes the file on every Mac).
    #[test]
    fn resilio_placeholders_are_recognised() {
        for leaf in ["log-000001.dibs.rsls", "registry.dibs.rsl", "log-000002.dibs.bts"] {
            assert_eq!(classify(&format!("devices/{UUID}/{leaf}")), Declined::Placeholder, "{leaf}");
        }
    }

    /// What is not Dibs's in any spelling stays "other": a person's own file of the same shape
    /// is no conflict copy, and nothing is guessed from a name without Dibs's suffix.
    #[test]
    fn a_name_that_is_not_dibs_in_any_spelling_is_other() {
        for key in ["holiday 2.jpg", "Notes (1).txt", format!("devices/{UUID}/log-000042 2.txt").as_str(), "README-MacBook Pro.md", "report.sync-conflict-20261030-120000-ABCDEFG.docx"] {
            assert_eq!(classify(key), Declined::Other, "{key}");
        }
        assert_eq!(classify(&format!("devices 2/{UUID}/log-000001.dibs")), Declined::InDuplicate { folder: "devices 2".into() });
    }

    /// A disk made of paths, for detection: folders, files, links, two small texts, volumes.
    #[derive(Default)]
    struct Fixture {
        dirs: BTreeSet<PathBuf>,
        files: BTreeSet<PathBuf>,
        links: std::collections::BTreeMap<PathBuf, PathBuf>,
        texts: std::collections::BTreeMap<PathBuf, String>,
        read_errors: std::collections::BTreeMap<PathBuf, String>,
        volumes: Vec<(PathBuf, Volume)>,
    }

    impl Look for Fixture {
        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.contains(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.dirs.contains(path) || self.files.contains(path) || self.links.contains_key(path)
        }
        fn read_link(&self, path: &Path) -> Option<PathBuf> {
            self.links.get(path).cloned()
        }
        fn list(&self, dir: &Path) -> Vec<String> {
            let all = self.dirs.iter().chain(self.files.iter()).chain(self.links.keys());
            all.filter(|p| p.parent() == Some(dir)).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect()
        }
        fn volume(&self, path: &Path) -> Volume {
            self.volumes.iter().filter(|(at, _)| path.starts_with(at)).max_by_key(|(at, _)| at.as_os_str().len()).map(|(_, v)| v.clone()).unwrap_or(Volume {
                fs: "apfs".into(),
                network: false,
                mount: Some(PathBuf::from("/")),
                case_sensitive: Some(false),
            })
        }
        fn read_small(&self, path: &Path) -> Result<Option<String>, String> {
            if let Some(error) = self.read_errors.get(path) {
                return Err(error.clone());
            }
            Ok(self.texts.get(path).cloned())
        }
        fn canonical(&self, _path: &Path) -> Option<PathBuf> {
            None
        }
    }

    #[test]
    fn a_refused_provider_metadata_read_is_shown_in_the_provider_row() {
        // Review 16: provider detection must not turn a changed-while-reading refusal into the
        // ordinary "this Mac" fallback without saying why its answer may be incomplete.
        let home = PathBuf::from("/Users/me");
        let folder = home.join("Dropbox/Work");
        let mut fixture = Fixture::default();
        fixture.dirs.insert(folder.clone());
        fixture.read_errors.insert(home.join(".dropbox/info.json"), "the file changed while reading".into());

        let provider = detect(&folder, &home, &fixture);

        assert!(provider.warning.as_deref().is_some_and(|warning| warning.contains("could not read Dropbox's folder information") && warning.contains("changed while reading")), "{provider:?}");
    }

    /// R1, R3: the provider of a folder, by its path and what is beside it, named as a person
    /// would — every service the owner's ruling 4 names, and a generic File Provider — with its
    /// pin instructions where its files can be placeholders (R21) and its warnings (R34).
    #[test]
    fn every_providers_folder_is_named_as_a_person_would_say_it() {
        let home = PathBuf::from("/Users/me");
        let storage = home.join("Library/CloudStorage");
        let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        let mut disk = Fixture::default();
        disk.dirs.insert(storage.join("GoogleDrive-a@b.c"));
        disk.links.insert(storage.join("GoogleDrive-a@b.c/My Drive"), home.join("GoogleMirror"));
        disk.texts.insert(home.join(".dropbox/info.json"), r#"{"personal": {"path": "/Users/me/Dropbox"}, "business": {"path": "/Users/me/Dropbox (Acme)"}}"#.into());
        disk.files.insert(home.join("Sync/.stfolder"));
        disk.files.insert(home.join("Resilio/.sync/ID"));
        disk.volumes.push((PathBuf::from("/Volumes/share"), Volume { fs: "smbfs".into(), network: true, mount: Some("/Volumes/share".into()), case_sensitive: Some(false) }));
        disk.volumes.push((PathBuf::from("/Volumes/BACKUP"), Volume { fs: "exfat".into(), network: false, mount: Some("/Volumes/BACKUP".into()), case_sensitive: Some(false) }));
        let cases: Vec<(PathBuf, ProviderKind, &str)> = vec![
            (icloud.join("Dibs Sync"), ProviderKind::ICloudDrive, "iCloud Drive"),
            (storage.join("OneDrive-contoso.com/Dibs Sync"), ProviderKind::OneDrive, "OneDrive (contoso.com)"),
            (storage.join("OneDrive-Personal/Dibs Sync"), ProviderKind::OneDrive, "OneDrive (Personal)"),
            (storage.join("OneDrive-SharedLibraries-Acme/Team/Dibs Sync"), ProviderKind::SharePoint, "SharePoint (Acme)"),
            (storage.join("GoogleDrive-a@b.c/My Drive/Dibs Sync"), ProviderKind::GoogleDrive, "Google Drive (a@b.c)"),
            (storage.join("Dropbox/Dibs Sync"), ProviderKind::Dropbox, "Dropbox"),
            (storage.join("Dropbox-Personal/Dibs Sync"), ProviderKind::Dropbox, "Dropbox (Personal)"),
            (storage.join("Box-Box/Dibs Sync"), ProviderKind::Box, "Box"),
            (storage.join("WorkDocsDrive-Documents/Dibs Sync"), ProviderKind::FileProvider, "WorkDocs Drive (Documents)"),
            (storage.join("SomeNewDrive-acct/Dibs Sync"), ProviderKind::FileProvider, "Some New Drive (acct)"),
            (home.join("GoogleMirror/Dibs Sync"), ProviderKind::GoogleDrive, "Google Drive (a@b.c, mirrored)"),
            (home.join("Dropbox/Dibs Sync"), ProviderKind::Dropbox, "Dropbox"),
            (home.join("Dropbox (Acme)/Dibs Sync"), ProviderKind::Dropbox, "Dropbox (business)"),
            (home.join("Sync/Notes/Dibs Sync"), ProviderKind::Syncthing, "Syncthing"),
            (home.join("Resilio/Dibs Sync"), ProviderKind::Resilio, "Resilio Sync"),
            (PathBuf::from("/Volumes/share/Dibs Sync"), ProviderKind::NetworkVolume, "the network share “share”"),
            (PathBuf::from("/Volumes/BACKUP/Dibs Sync"), ProviderKind::Drive, "the drive “BACKUP”"),
            (home.join("Dibs"), ProviderKind::ThisMac, "a folder on this Mac"),
        ];
        for (folder, kind, name) in cases {
            let found = detect(&folder, &home, &disk);
            assert_eq!((found.kind, found.name.as_str()), (kind, name), "{}", folder.display());
            // Google Drive's Mirror mode keeps every file on this Mac: nothing to pin (#13 b).
            let pinned = kind.has_placeholders() && !name.ends_with(", mirrored)");
            assert_eq!(found.pin_hint.is_some(), pinned, "{}: pin hint {:?}", folder.display(), found.pin_hint);
        }
        let warned = |folder: PathBuf| detect(&folder, &home, &disk).warning.unwrap_or_default();
        assert!(warned(storage.join("OneDrive-SharedLibraries-Acme/Team/Dibs Sync")).contains("other people"));
        assert!(warned(storage.join("Dropbox/Dibs Sync")).contains("three devices"));
        assert!(warned(storage.join("Box-Box/Dibs Sync")).contains("two newest versions of macOS"));
        assert!(warned(home.join("Dibs")).contains("Nothing copies this folder"));
        assert!(warned(PathBuf::from("/Volumes/BACKUP/Dibs Sync")).contains("one Mac at a time"));
        assert!(!ProviderKind::Box.hard_links_allowed() && ProviderKind::Dropbox.hard_links_allowed());
    }

    /// The providers re-check's #13: the pin instruction names the folder as it is called — an empty
    /// folder or one already named keeps its own name — and Google Drive's only where its files can
    /// be online-only; OneDrive's work or school erase says what to answer its question.
    #[test]
    fn provider_words_are_true_of_the_folder_they_are_said_of() {
        let home = PathBuf::from("/Users/me");
        let storage = home.join("Library/CloudStorage");
        let mut disk = Fixture::default();
        disk.dirs.insert(storage.join("GoogleDrive-a@b.c"));
        let hint = |folder: PathBuf| detect(&folder, &home, &disk).pin_hint.unwrap_or_default();
        assert!(hint(storage.join("Dropbox/Notes")).contains("Control-click the Notes folder"), "{}", hint(storage.join("Dropbox/Notes")));
        assert!(hint(storage.join("Dropbox/Dibs Sync")).contains("Control-click the Dibs Sync folder"));
        assert!(hint(storage.join("GoogleDrive-a@b.c/My Drive/Dibs Sync")).contains("Available offline"));
        assert!(after_erase(ProviderKind::OneDrive, true).contains("If OneDrive asks whether to remove many files, choose Remove."));
    }

    /// R1 step 1: Desktop & Documents in iCloud — `~/Documents` is iCloud Drive's when iCloud Drive
    /// keeps its link to it [A36] — and not otherwise.
    #[test]
    fn documents_is_icloud_drives_only_while_desktop_and_documents_is_on() {
        let home = PathBuf::from("/Users/me");
        let mut disk = Fixture::default();
        let folder = home.join("Documents/Dibs Sync");
        assert_eq!(detect(&folder, &home, &disk).kind, ProviderKind::ThisMac);
        disk.links.insert(home.join("Library/Mobile Documents/com~apple~CloudDocs/Documents"), home.join("Documents"));
        assert_eq!(detect(&folder, &home, &disk).kind, ProviderKind::ICloudDrive);
    }

    /// Item 6 (the owner's ruling 4): the picker's cloud folders, by name, iCloud Drive first where it
    /// is on; each the `Dibs Sync` inside the provider's own folder (Google Drive's `My Drive`),
    /// never a provider's root; SharePoint libraries and hidden folders not offered.
    #[test]
    fn the_choices_are_the_cloud_folders_by_name_icloud_drive_first() {
        let home = PathBuf::from("/Users/me");
        let storage = home.join("Library/CloudStorage");
        let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        let mut disk = Fixture::default();
        for dir in ["OneDrive-contoso.com", "Dropbox", "GoogleDrive-a@b.c", "GoogleDrive-a@b.c/My Drive", "OneDrive-SharedLibraries-Acme", "Box-Box", ".Trash"] {
            disk.dirs.insert(storage.join(dir));
        }
        let names = |disk: &Fixture| choices(&home, disk).into_iter().map(|(path, p)| (p.name, path)).collect::<Vec<_>>();
        assert_eq!(
            names(&disk),
            vec![
                ("Box".to_owned(), storage.join("Box-Box/Dibs Sync")),
                ("Dropbox".to_owned(), storage.join("Dropbox/Dibs Sync")),
                ("Google Drive (a@b.c)".to_owned(), storage.join("GoogleDrive-a@b.c/My Drive/Dibs Sync")),
                ("OneDrive (contoso.com)".to_owned(), storage.join("OneDrive-contoso.com/Dibs Sync")),
            ]
        );
        disk.dirs.insert(icloud.clone());
        assert_eq!(names(&disk)[0], ("iCloud Drive".to_owned(), icloud.join("Dibs Sync")));
    }

    /// R4, R6: a folder no provider can carry is refused, and the refusal says why; a good one is not.
    #[test]
    fn a_folder_a_provider_or_its_volume_cannot_carry_is_refused_with_why() {
        let home = PathBuf::from("/Users/me");
        let storage = home.join("Library/CloudStorage");
        let mut disk = Fixture::default();
        disk.links.insert(home.join("Library/Mobile Documents/com~apple~CloudDocs/Documents"), home.join("Documents"));
        disk.files.insert(home.join("Documents/Vault/.stfolder"));
        disk.volumes.push((storage.join("OneDrive-Lab"), Volume { fs: "apfs".into(), network: false, mount: Some("/".into()), case_sensitive: Some(true) }));
        let deep = |n: usize| (0..n).map(|i| format!("folder{i:02}")).collect::<Vec<_>>().join("/");
        let cases: Vec<(PathBuf, &str)> = vec![
            (storage.clone(), "CloudStorage"),
            (storage.join("Dibs Sync"), "CloudStorage"),
            (storage.join("GoogleDrive-a@b.c/Dibs Sync"), "My Drive"),
            (storage.join("GoogleDrive-a@b.c/Shared drives/Team/Dibs Sync"), "Shared drives"),
            (storage.join("GoogleDrive-a@b.c/Other computers/Laptop/Dibs Sync"), "Other computers"),
            (home.join("Documents/Vault/Dibs Sync"), "iCloud Drive and Syncthing"),
            (home.join("Notes.nosync/Dibs Sync"), ".nosync"),
            (home.join("Build.tmp/Dibs Sync"), ".tmp"),
            (storage.join("OneDrive-Lab/Dibs Sync"), "case-sensitive"),
            (storage.join(format!("Box-Box/{}/Dibs Sync", deep(12))), "255"),
            (storage.join(format!("OneDrive-contoso.com/{}/Dibs Sync", deep(26))), "400"),
            (home.join(format!("{}/Dibs Sync", deep(100))), "too long"),
        ];
        for (folder, why) in cases {
            let refused = refusal(&folder, &home, &disk);
            assert!(refused.as_deref().is_some_and(|r| r.contains(why)), "{}: {refused:?}", folder.display());
        }
        for folder in [storage.join("Dropbox/Dibs Sync"), storage.join("GoogleDrive-a@b.c/My Drive/Dibs Sync"), home.join("Dibs Sync"), PathBuf::from("/Volumes/BACKUP/Dibs Sync")] {
            assert_eq!(refusal(&folder, &home, &disk), None, "{}", folder.display());
        }
    }

    /// R37: what each provider keeps after Dibs deletes its files — for how long, and how to remove
    /// it — never a promise that they are gone, and never that they cannot be read.
    #[test]
    fn every_provider_says_what_it_keeps_after_an_erase() {
        let home = PathBuf::from("/Users/me");
        let storage = home.join("Library/CloudStorage");
        let mut disk = Fixture::default();
        disk.files.insert(home.join("Sync/.stfolder"));
        disk.files.insert(home.join("Resilio/.sync/ID"));
        disk.volumes.push((PathBuf::from("/Volumes/share"), Volume { fs: "smbfs".into(), network: true, mount: Some("/Volumes/share".into()), case_sensitive: Some(false) }));
        disk.volumes.push((PathBuf::from("/Volumes/BACKUP"), Volume { fs: "exfat".into(), network: false, mount: Some("/Volumes/BACKUP".into()), case_sensitive: Some(false) }));
        let cases: Vec<(PathBuf, &[&str])> = vec![
            (home.join("Library/Mobile Documents/com~apple~CloudDocs/Dibs Sync"), &["Recently Deleted for 30 days", "Delete All"]),
            (storage.join("Dropbox/Dibs Sync"), &["30 days", "180 days", "365 days", "10 years", "Permanently delete"]),
            (storage.join("GoogleDrive-a@b.c/My Drive/Dibs Sync"), &["Trash for 30 days", "Empty trash"]),
            (storage.join("OneDrive-Personal/Dibs Sync"), &["Recycle bin for 30 days", "choose Remove"]),
            (storage.join("OneDrive-contoso.com/Dibs Sync"), &["93 days", "administrator"]),
            (storage.join("Box-Box/Dibs Sync"), &["Trash for 30 days", "legal holds"]),
            (storage.join("WorkDocsDrive-Documents/Dibs Sync"), &["trash or a version history"]),
            (home.join("Sync/Dibs Sync"), &[".stversions", "every Mac"]),
            (home.join("Resilio/Dibs Sync"), &[".sync/Archive", "30 days"]),
            (PathBuf::from("/Volumes/share/Dibs Sync"), &["recycle bin", "snapshots"]),
            (PathBuf::from("/Volumes/BACKUP/Dibs Sync"), &["overwritten"]),
            (home.join("Dibs"), &["overwritten", "Time Machine"]),
        ];
        for (folder, says) in cases {
            let text = detect(&folder, &home, &disk).after_erase;
            for said in says {
                assert!(text.contains(said), "{}: {text:?} does not say {said:?}", folder.display());
            }
            assert!(!text.contains("cannot be read") && !text.contains("are gone"), "{}: {text}", folder.display());
        }
        assert!(ProviderView::icloud_drive().after_erase.contains("Recently Deleted"));
    }

    /// R5: no name Dibs writes is one some provider skips or forbids — a leading `.` or `~` (Box,
    /// OneDrive), a trailing `.tmp` on an object, `.nosync`/`.tmp` on a folder others must see
    /// (iCloud), leading or trailing spaces or dots, eight upper-case hex digits alone (Box),
    /// `" * : < > ? \\ |` (OneDrive, exFAT), Windows' reserved names. Over every key Dibs writes;
    /// its own staging folder, never uploaded, is the one `.tmp` folder, by design.
    #[test]
    fn no_name_dibs_writes_is_one_a_provider_skips_or_forbids() {
        fn refused(part: &str, folder: bool) -> Option<&'static str> {
            let reserved = ["con", "prn", "aux", "nul", "lock", "desktop.ini"];
            let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
            if part.starts_with('.') || part.starts_with('~') {
                return Some("a leading . or ~");
            }
            if part != part.trim() || part.ends_with('.') {
                return Some("a leading or trailing space or dot");
            }
            if !folder && part.ends_with(".tmp") {
                return Some("a .tmp object");
            }
            if folder && (part.ends_with(".nosync") || part.ends_with(".tmp")) {
                return Some("a .nosync or .tmp folder");
            }
            if part.len() == 8 && part.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase()) {
                return Some("eight upper-case hex digits");
            }
            if part.chars().any(|c| "\"*:<>?\\|".contains(c)) {
                return Some("a forbidden character");
            }
            if reserved.contains(&stem.as_str()) || ((stem.starts_with("com") || stem.starts_with("lpt")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit()) || part.contains("_vti_") {
                return Some("a reserved name");
            }
            None
        }
        let device = DeviceUuid::parse(UUID).expect("a uuid");
        let written = [
            keys::log_key(&device, 42).expect("formats"),
            keys::snapshot_key(&device, 42).expect("formats"),
            keys::keys_key(&device, 42).expect("formats"),
            keys::registry_key(&device),
            keys::retired_key(&device),
            keys::blob_key(&device, &"ab".repeat(32)).expect("formats"),
            format!("{}/x", super::super::service::ICLOUD_FOLDER_NAME),
        ];
        for key in written {
            let parts: Vec<&str> = key.split('/').collect();
            for (i, part) in parts.iter().enumerate() {
                let folder = i + 1 < parts.len();
                assert_eq!(refused(part, folder), None, "{part:?} in {key}");
            }
        }
        // And the test refuses what it says it does.
        assert!(refused(".hidden", false).is_some() && refused("x.tmp", false).is_some() && refused("ABCDEF01", false).is_some());
        assert!(refused("a:b", false).is_some() && refused("CON", false).is_some() && refused("x.nosync", true).is_some());
    }

    #[test]
    fn the_findings_say_each_copied_folder_once() {
        let device = DeviceUuid::parse(UUID).expect("a uuid");
        let listing: Vec<String> = vec![
            format!("devices 2/{UUID}/log-000001.dibs"),
            format!("devices 2/{UUID}/registry.dibs"),
            keys::log_key(&device, 1).expect("formats"),
        ];
        let found = findings(&listing, &device);
        assert_eq!(found.problems(), vec![Problem::DuplicateFolder { folder: "devices 2".into() }]);
    }
}
