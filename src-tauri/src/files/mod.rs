//! `/` and `~` in the field: files, by path and by name, and the places a person goes.
//!
//! - **`~` alone** lists places ([`places`]): where you just were (Finder's window or your
//!   terminal's folder), pinned places, Home and its standard folders, every cloud folder by its
//!   friendly name, Finder's sidebar favourites and recents, the folders you go to often
//!   (`places.db`), volumes and the vault. **`~onedrive`** finds a place by its name.
//! - **A path** — `~/src/mag`, `/usr/lo` — is completed from the folder it names
//!   ([`complete`]): prefix, then the start of a word, then anywhere, then letters in order
//!   ([`matcher`]); and a path whose folders are not there is read as fuzzy segments, so
//!   `~/s/di/rea` is `~/src/dibs/README.md`. Bounded per keystroke, and never a guess into a
//!   cloud folder ([`cloud`]) — nor into Desktop, Documents, Downloads, a disk or apps' data,
//!   which a guess offers and does not list ([`fence`]).
//! - **A name** — `~ invoice`, `/invoice` — is asked of Spotlight: `mdfind -name`, inside home
//!   for `~`, everywhere for `/`, as a plain process with nothing inherited and a 1.5 s limit,
//!   and the latest search wins ([`spotlight`]).
//!
//! The rows sit **above** All's results, never instead of them (`prefix.ts`): a copied
//! `/api/v1/users` still finds the clip. Rows show friendly names — *OneDrive (contoso.com) ›
//! Customers* — and the field is always the real path ([`FileHit::field`]).
//!
//! **↵ never runs anything** ([`Files::open`]): an app, a script, an installer, a disk image, a
//! `.command` or `.webloc`, a binary with an execute bit, anything that is not a regular file or
//! a folder, and a **Finder alias** — anything that would run code or reach out when opened
//! ([`runs_when_opened`]) — is *revealed* in Finder instead. An alias is the one a name cannot
//! give away: `Report.pdf` can be an alias to an app, and opening it opens the app, so it is told
//! by its bytes and its Finder flags ([`is_finder_alias`]) — the bytes read only then, on ↵.
//!
//! **A listing never reads a file** ([`disk`] counts it): a row is judged from metadata alone,
//! because on a OneDrive or iCloud placeholder (`SF_DATALESS`) a read is a download.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::platform::Bundles;
use crate::shell::cwd::CwdProbe;

pub mod attach;
pub mod bookmark;
pub mod bplist;
pub mod cloud;
pub mod commands;
pub mod complete;
pub mod disk;
pub mod favourites;
pub mod fence;
pub mod guard;
pub mod matcher;
pub mod ops;
pub mod paste_as;
pub mod places;
pub mod places_db;
pub mod read;
pub mod spotlight;
pub mod system;

pub use places::PlaceKind;
pub use spotlight::run_capped;

/// The switch for all of this (`settings/schema.rs`): off, `/` and `~` are search text in the field
/// (`prefix.ts`'s `routeField`) and `files_search` refuses.
pub const FILES_ENABLED_KEY: &str = "files.enabled";

/// Whether `/` and `~` find files. A settings file that never stored the key reads on, as shipped.
pub fn files_enabled(settings: &crate::settings::Settings) -> bool {
    settings.get_bool(FILES_ENABLED_KEY).unwrap_or(true)
}

/// How long Spotlight may take.
pub const SPOTLIGHT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Rows at most.
pub const MAX_HITS: usize = 12;

/// One file row. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct FileHit {
    pub path: String,
    /// `~/src/dibs/README.md`.
    pub display: String,
    pub name: String,
    pub is_dir: bool,
    /// ↵ reveals it rather than opening it: it would run code ([`runs_when_opened`]).
    pub reveals: bool,
    /// `path` (completion), `spotlight` or `place`.
    pub source: String,
    /// What kind of place, on a `~` row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub place: Option<PlaceKind>,
    /// The cloud it is in — "OneDrive (contoso.com)" — when it is in one: its files may be
    /// placeholders, and trashing one deletes it online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud: Option<String>,
    /// Its contents are not on this Mac (`SF_DATALESS`): reading it downloads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dataless: Option<bool>,
    /// The real path as the field writes it when → goes into it: `~/src/dibs/` for a folder
    /// (home as `~`, a trailing `/`), the path for a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub field: Option<String>,
}

/// Bundles that are programs, and files that run, install, mount or reach out when opened —
/// by extension, lower case.
const RUNNABLE_BUNDLES: &[&str] = &[
    "app", "prefpane", "saver", "workflow", "action", "bundle", "plugin", "kext", "qlgenerator", "mdimporter", "xpc",
    "appex", "framework", "scptd", "osax", "component", "wdgt",
    // A disk image and an installer can be folders too, and open by mounting or installing.
    "sparsebundle", "pkg", "mpkg",
];

/// Folders macOS shows as one document — Finder opens them, and never goes in: a Keynote deck, an
/// RTF with pictures, a Photos library. With [`RUNNABLE_BUNDLES`], every package the field knows
/// ([`is_package`]).
const DOCUMENT_PACKAGES: &[&str] = &[
    "rtfd", "key", "pages", "numbers", "photoslibrary", "photolibrary", "aplibrary", "migratedphotolibrary", "musiclibrary",
    "tvlibrary", "imovielibrary", "fcpbundle", "logicx", "band", "xcodeproj", "xcworkspace", "playground", "xcarchive",
    "dsym", "docset", "mlpackage", "mlmodelc", "download",
];

/// Whether the folder at `path` is a package — by its extension, as Finder's own list of package
/// types reads (no disk access). A package behaves as a file everywhere a folder would be gone
/// into: → opens its actions, ↵ opens it, a copy of it is named as a file's (`Deck copy.key`), and
/// nothing is made inside it.
pub fn is_package(path: &Path) -> bool {
    ext_of(path).is_some_and(|e| DOCUMENT_PACKAGES.contains(&e.as_str()) || RUNNABLE_BUNDLES.contains(&e.as_str()))
}

/// Whether the folder at `path` is a document package — one an app opens as a document (a deck,
/// a library), not one that runs, mounts or installs ([`RUNNABLE_BUNDLES`]). *Open with…* is for
/// these: on one that runs, `files_op` refuses every app it could be opened with.
pub fn is_document_package(path: &Path) -> bool {
    ext_of(path).is_some_and(|e| DOCUMENT_PACKAGES.contains(&e.as_str()))
}
const RUNNABLE_FILES: &[&str] = &[
    "command", "tool", "sh", "bash", "zsh", "csh", "tcsh", "ksh", "fish", "py", "pyw", "pyc", "pl", "rb", "php", "js",
    "mjs", "cjs", "jar", "scpt", "applescript", "terminal", "term", "webloc", "inetloc", "fileloc", "url", "pkg", "mpkg",
    "dmg", "sparseimage", "sparsebundle", "iso", "mobileconfig", "exe", "msi", "bat", "cmd", "ps1", "vbs", "lnk",
    "desktop", "appimage", "run", "bin", "workflow", "shortcut", "itermcolors", "alias",
];

fn ext_of(p: &Path) -> Option<String> {
    p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)
}

/// Document types Launch Services opens in a viewer or an editor whatever the file's mode bits,
/// because it decides by the type and not by the execute bit. OneDrive and SMB shares mark every
/// file `rwx`; a `.pdf` there is still a PDF, and ↵ must open it.
const DOCUMENTS: &[&str] = &[
    "pdf", "txt", "md", "markdown", "rtf", "rtfd", "csv", "tsv", "json", "xml", "yaml", "yml", "log", "doc", "docx",
    "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "pages", "numbers", "key", "png", "jpg", "jpeg", "gif", "heic",
    "heif", "tif", "tiff", "bmp", "webp", "svg", "psd", "ai", "mp3", "m4a", "aac", "wav", "flac", "mp4", "m4v", "mov",
    "avi", "mkv", "eml", "msg", "vcf", "ics", "epub", "zip", "html", "htm", "css", "vsdx", "one", "drawio",
];

/// Whether opening `path` would run code rather than show a document, judged **without reading
/// it**: anything that is neither a regular file nor a folder (a FIFO, a socket, a device), a
/// program bundle or a script or installer by its extension — the link's name and its target's
/// both — a file with an execute bit, and a file whose Finder flags say it is an alias.
///
/// `link` is the entry as listed (`lstat`), `target` what it resolves to (`stat`; the same
/// metadata when it is not a symlink), `real` the target's path.
fn runs_at_a_glance(path: &Path, real: &Path, target: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if !target.is_file() && !target.is_dir() {
        return true;
    }
    for p in [path, real] {
        if let Some(e) = ext_of(p) {
            let runnable = if target.is_dir() { RUNNABLE_BUNDLES } else { RUNNABLE_FILES };
            if runnable.contains(&e.as_str()) {
                return true;
            }
        }
    }
    if target.is_dir() {
        return false;
    }
    // The execute bit counts only where Launch Services would run the file for it: no extension,
    // or one it does not open as a document. An alias counts whatever it is called.
    let document = [path, real].iter().any(|p| ext_of(p).is_some_and(|e| DOCUMENTS.contains(&e.as_str())));
    (!document && target.permissions().mode() & 0o111 != 0) || finder_flags_say_alias(real)
}

/// Whether opening `path` would run code rather than show a document: a program bundle, a
/// script or installer by its extension, a Finder alias, a file with an execute bit (a Mach-O
/// binary, a script without an extension), and anything that is not a regular file or a folder.
/// Followed through a symlink, and both names checked.
///
/// The one judgement that reads a file — an alias told by its bytes — is made here, when the
/// user has pressed ↵ on it, and only of a regular file, opened without blocking
/// ([`disk::open_regular`]). A row in a list is judged by [`runs_at_a_glance`], which reads
/// nothing: listing a folder of OneDrive placeholders must download none of them.
pub fn runs_when_opened(path: &Path) -> bool {
    let real = disk::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let Ok(target) = disk::metadata(&real) else {
        // Not there to judge: never opened.
        return true;
    };
    runs_at_a_glance(path, &real, &target) || (target.is_file() && alias_bytes(&real))
}

/// The first bytes of a Finder alias file: bookmark data in its `book` … `mark` header.
const ALIAS_MAGIC: (&[u8; 4], &[u8; 4]) = (b"book", b"mark");
/// `kIsAlias` in the Finder flags of `com.apple.FinderInfo` (bytes 8–9, big-endian).
const K_IS_ALIAS: u16 = 0x8000;

/// Whether `path` is a Finder alias — opened, it opens whatever it points at, which can be an
/// app. Two signs, either enough: the bytes begin as an alias does, or the Finder flags say so.
/// Reads the file's first bytes, so it is asked only of a file the user chose.
pub fn is_finder_alias(path: &Path) -> bool {
    alias_bytes(path) || finder_flags_say_alias(path)
}

/// A regular file's first twelve bytes, read through the door that never blocks and never
/// opens anything but a regular file.
fn alias_bytes(path: &Path) -> bool {
    let Ok(mut file) = disk::open_regular(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    &head[0..4] == ALIAS_MAGIC.0 && &head[8..12] == ALIAS_MAGIC.1
}

#[cfg(target_os = "macos")]
fn finder_flags_say_alias(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    disk::note_xattr();
    let mut info = [0u8; 32];
    // SAFETY: both names are NUL-terminated C strings that outlive the call, and `info` is a
    // writable buffer of the length passed. `getxattr` writes at most that many bytes.
    let read = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            c"com.apple.FinderInfo".as_ptr(),
            info.as_mut_ptr().cast(),
            info.len(),
            0,
            0,
        )
    };
    read >= 10 && u16::from_be_bytes([info[8], info[9]]) & K_IS_ALIAS != 0
}

#[cfg(not(target_os = "macos"))]
fn finder_flags_say_alias(_path: &Path) -> bool {
    // No Finder info off the Mac; the bytes are still read (`alias_bytes`).
    let _ = K_IS_ALIAS;
    false
}

/// What the text after `~` or `/` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileQuery {
    /// `~` alone: the places ([`places::places`]).
    Places,
    /// `~onedrive`: the places named so ([`places::named`]).
    PlaceNamed { name: String },
    /// Complete `partial` among the entries of `dir` — or, when `dir` is not a folder, read it as
    /// fuzzy segments ([`complete::path`]).
    Complete { dir: PathBuf, partial: String },
    /// Ask Spotlight for `name`, inside `within` (or everywhere).
    Named { name: String, within: Option<PathBuf> },
}

/// Read the field's text — which starts with `~` or `/` — as one query or two: a single segment
/// after `/` is both a root completion and a Spotlight name, and `~word` both a place name and a
/// Spotlight name inside home.
pub fn parse(text: &str, home: &Path) -> Vec<FileQuery> {
    let text = text.trim_end_matches(['\n', '\r']);
    if text == "~" {
        return vec![FileQuery::Places];
    }
    if let Some(rest) = text.strip_prefix("~/") {
        // `~//etc` is `~/etc`: a second slash is not a way out of home.
        let rest_trimmed = rest.trim_start_matches('/');
        return complete_from(lexical(&home.join(rest_trimmed)), rest.ends_with('/') || rest_trimmed.is_empty());
    }
    if let Some(name) = text.strip_prefix('~') {
        // `~ invoice`, with a space, is a name for Spotlight alone; `~onedrive` is a place first.
        let spaced = name.starts_with(char::is_whitespace);
        let name = name.trim();
        let mut out = Vec::new();
        if !spaced && !name.is_empty() {
            out.push(FileQuery::PlaceNamed { name: name.to_owned() });
        }
        if name.chars().count() >= 2 {
            out.push(FileQuery::Named { name: name.to_owned(), within: Some(home.to_path_buf()) });
        }
        return out;
    }
    if let Some(rest) = text.strip_prefix('/') {
        if !rest.contains('/') {
            let mut out = vec![FileQuery::Complete { dir: PathBuf::from("/"), partial: rest.to_owned() }];
            if rest.chars().count() >= 2 {
                out.push(FileQuery::Named { name: rest.to_owned(), within: None });
            }
            return out;
        }
        return complete_from(lexical(Path::new(text)), text.ends_with('/'));
    }
    Vec::new()
}

/// `path` with `.` dropped and each `..` taking the name before it, never above `/` — read the
/// way `cd` reads it, without asking the disk. So `~/src/../Documents/` lists `~/Documents/`, and
/// every row's path is one a verb accepts (`FileNoun::from_wire` refuses a `..`).
pub fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

fn complete_from(path: PathBuf, is_dir: bool) -> Vec<FileQuery> {
    if is_dir {
        return vec![FileQuery::Complete { dir: path, partial: String::new() }];
    }
    let partial = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
    vec![FileQuery::Complete { dir, partial }]
}

/// The path a field's text names, read as [`parse`] reads it: `~` is home, and `.` and `..` are
/// `cd`'s. `None` for text that is not a path.
pub fn field_path(text: &str, home: &Path) -> Option<PathBuf> {
    let text = text.trim_end_matches(['\n', '\r']);
    if text == "~" {
        return Some(home.to_path_buf());
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Some(lexical(&home.join(rest.trim_start_matches('/'))));
    }
    text.starts_with('/').then(|| lexical(Path::new(text)))
}

/// `~/x` for a path under home.
pub fn display(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if path != home => format!("~/{}", rest.to_string_lossy()),
        _ if path == home => "~".to_owned(),
        _ => path.to_string_lossy().into_owned(),
    }
}

/// What → writes in the field for `path`: its real path, home as `~`, a folder with its `/`.
pub fn field_text(path: &Path, home: &Path, is_dir: bool) -> String {
    let shown = display(path, home);
    if is_dir && !shown.ends_with('/') {
        format!("{shown}/")
    } else {
        shown
    }
}

/// How a row reads `path`: the friendly form in a cloud folder (`OneDrive (contoso.com) ›
/// Customers`), the `~` form otherwise.
pub fn friendly(path: &Path, home: &Path) -> String {
    cloud::friendly_path(path, home).unwrap_or_else(|| display(path, home))
}

/// A row for `path`, from its metadata alone — at most three `stat`s (the entry, where it really
/// is, and for a symlink its target) and one extended attribute, and **never its bytes**.
/// `None` when the entry is not there to show.
fn hit(path: PathBuf, home: &Path, volumes: &Path, source: &str) -> Option<FileHit> {
    let link = disk::symlink_metadata(&path).ok()?;
    // Where it really is: a link's target, or the entry itself under a folder that is a link
    // (`~/Dropbox/Q3.pdf`) — which cloud it is in is judged there. Not for a row on a disk in
    // `/Volumes`, which no cloud is on: `realpath` asks the disk once per folder of the path, and a
    // network disk answers each over the network — for every row of a listing, every keystroke.
    let cloud_by_name = cloud::cloud_of(&path, home);
    let real = if link.file_type().is_symlink() || (cloud_by_name.is_none() && !places::on_a_disk(&path, volumes)) {
        disk::canonicalize(&path).unwrap_or_else(|_| path.clone())
    } else {
        path.clone()
    };
    // A dangling symlink is listed as what it is — a link to nothing — and ↵ only shows it.
    let target = if link.file_type().is_symlink() { disk::metadata(&real).unwrap_or_else(|_| link.clone()) } else { link };
    let reveals = runs_at_a_glance(&path, &real, &target);
    // A package is a document: → does not go into it, and its field has no `/`.
    let is_dir = target.is_dir() && !is_package(&path) && !is_package(&real);
    let cloud = cloud_by_name.or_else(|| (real != path).then(|| cloud::cloud_of_resolved(&real, home)).flatten());
    Some(FileHit {
        display: friendly(&path, home),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned()),
        reveals,
        path: path.to_string_lossy().into_owned(),
        is_dir,
        source: source.to_owned(),
        place: None,
        cloud: cloud.map(|c| c.friendly()),
        dataless: crate::vault::scan::is_dataless(&target).then_some(true),
        field: Some(field_text(&path, home, is_dir)),
    })
}

/// A row for a folder on a disk in `/Volumes`, made **without asking the disk** — a `stat` under a
/// network volume whose server has gone waits for it, and `~` must not. What the place's source
/// knew (a folder) is what it shows; ↵ on one that is not there says so then.
fn hit_on_a_disk(path: PathBuf, home: &Path, source: &str) -> FileHit {
    let reveals = ext_of(&path).is_some_and(|e| RUNNABLE_BUNDLES.contains(&e.as_str()));
    FileHit {
        display: friendly(&path, home),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned()),
        reveals,
        is_dir: !is_package(&path),
        source: source.to_owned(),
        place: None,
        cloud: None,
        dataless: None,
        field: Some(field_text(&path, home, !is_package(&path))),
        path: path.to_string_lossy().into_owned(),
    }
}

/// A place's row: the place's name, its path the friendly way and what kind of place it is. A
/// place on a disk in `volumes` is made without a `stat` ([`hit_on_a_disk`]).
fn place_hit(place: places::Place, home: &Path, volumes: &Path) -> Option<FileHit> {
    let mut row = if places::on_a_disk(&place.path, volumes) {
        hit_on_a_disk(place.path.clone(), home, "place")
    } else {
        hit(place.path.clone(), home, volumes, "place")?
    };
    let label = match (&place.kind, &place.from) {
        (PlaceKind::Here, Some(app)) => format!("where you just were, in {app}"),
        (kind, _) => kind.label().to_owned(),
    };
    row.display = format!("{} · {label}", friendly(&place.path, home));
    row.name = place.name;
    row.place = Some(place.kind);
    Some(row)
}

/// At most this many entries of one folder are read for one keystroke.
pub use complete::MAX_ENTRIES_PER_DIR;

/// The entries of `dir` that match `partial` — prefix, word start, anywhere, letters in order —
/// folders first within each, at most `limit`, `dir` listed exactly as given.
///
/// Sorted by the listing's own entry types (`DirEntry::file_type`, which `readdir` returns with
/// the name and costs no `stat`), then cut to `limit` — and only the rows kept are looked at
/// more closely ([`hit`]).
pub fn complete(dir: &Path, partial: &str, home: &Path, limit: usize) -> Vec<FileHit> {
    let mut budget = complete::Budget::KEYSTROKE;
    complete::in_dir(dir, partial, limit, &mut budget)
        .into_iter()
        .filter_map(|c| hit(c.path, home, Path::new(fence::VOLUMES), "path"))
        .collect()
}

/// `mdfind -name <name>`, inside `within` when there is one.
pub fn spotlight_argv(name: &str, within: Option<&Path>) -> Vec<OsString> {
    let mut argv = vec![OsString::from("/usr/bin/mdfind")];
    if let Some(dir) = within {
        argv.push("-onlyin".into());
        argv.push(dir.as_os_str().to_owned());
    }
    argv.push("-name".into());
    argv.push(name.into());
    argv
}

/// Dibs's own folders read live: the source, and the lists already handed out
/// ([`Files::own_folders`]).
type LiveOwnFolders = (Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>, std::sync::Mutex<&'static [PathBuf]>);

/// The `~` / `/` rows, and opening one.
pub struct Files {
    bundles: Arc<dyn Bundles>,
    home: PathBuf,
    spotlight: spotlight::Spotlight,
    probe: Option<Arc<dyn CwdProbe>>,
    data_dir: Option<PathBuf>,
    db: std::sync::OnceLock<Option<Arc<places_db::PlacesDb>>>,
    volumes: PathBuf,
    finder_lists: bool,
    vault: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    /// Dibs's own folders as they are NOW, when the list can change while Dibs runs — a sync
    /// folder chosen in Settings › Sync — with the lists already handed out ([`Files::own_folders`]).
    live_own: Option<LiveOwnFolders>,
    own: Vec<PathBuf>,
    /// "Where you just were", asked once and kept for a moment: `~` is asked twice a keystroke (the
    /// completion, then Spotlight's), and Finder's folder is an AppleScript round trip. The lock
    /// is held to read and to write the answer, **never while the probe is asked**.
    here: std::sync::Mutex<Here>,
}

/// "Where you just were": the last answer and when it came, and whether a search is asking now.
#[derive(Default)]
struct Here {
    answer: Option<(std::time::Instant, Option<(PathBuf, String)>)>,
    asking: bool,
}

/// How long one answer to "where you just were" is kept: the panel's open, not the session's.
const HERE_FOR: Duration = Duration::from_secs(3);

/// The configured vault's root, as `vault::shared` has it — no I/O.
fn shared_vault_root() -> Option<PathBuf> {
    match crate::vault::shared()?.root_grant()? {
        crate::contracts::Permission::Fs(root) => Some(PathBuf::from(root)),
        _ => None,
    }
}

impl Files {
    pub fn new(bundles: Arc<dyn Bundles>, home: PathBuf) -> Self {
        Self {
            bundles,
            home,
            spotlight: spotlight::Spotlight::mdfind(),
            probe: None,
            data_dir: None,
            db: std::sync::OnceLock::new(),
            volumes: PathBuf::from("/Volumes"),
            finder_lists: true,
            vault: Box::new(shared_vault_root),
            live_own: None,
            own: Vec::new(),
            here: std::sync::Mutex::new(Here::default()),
        }
    }

    /// Dibs's own folders (`ipc::commands::dibs_own_folders`): no verb acts on them, and no
    /// folder verb on a folder that holds them ([`guard`]).
    pub fn with_own_folders(mut self, own: Vec<PathBuf>) -> Self {
        self.own = own;
        self
    }

    /// Dibs's own folders, read live from [`Files::with_live_own_folders`]'s source when there is
    /// one — so a folder that becomes Dibs's while it runs is refused from the next call on.
    ///
    /// A borrowed slice, as every caller takes, so each distinct list is kept for the life of the
    /// process once handed out: a few hundred bytes each time the sync folder changes, which is the
    /// price of a reference that stays valid while a verb holds it.
    pub fn own_folders(&self) -> &[PathBuf] {
        let Some((source, handed_out)) = &self.live_own else { return &self.own };
        let now = source();
        let mut last = handed_out.lock().unwrap_or_else(|e| e.into_inner());
        if *last != now.as_slice() {
            *last = Box::leak(now.into_boxed_slice());
        }
        *last
    }

    /// Read Dibs's own folders from `source` at every use rather than once (`own_folders`).
    pub fn with_live_own_folders(mut self, source: Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>) -> Self {
        let first: &'static [PathBuf] = Box::leak(source().into_boxed_slice());
        self.live_own = Some((source, std::sync::Mutex::new(first)));
        self
    }

    /// `/Volumes`, or a test's folder standing in for it.
    pub fn volumes(&self) -> &Path {
        &self.volumes
    }

    /// The folders a guess or a walk from above never goes into ([`fence`]), measured from this
    /// home and these volumes.
    pub fn fence(&self) -> fence::Fence<'_> {
        fence::Fence::new(&self.home, &self.volumes)
    }

    /// The app the user is in, under the panel — for the terminal the verbs open.
    pub fn frontmost(&self) -> Option<String> {
        self.probe.as_ref().and_then(|p| p.frontmost_bundle())
    }

    /// *Pin as a place*, or unpin it if it is pinned. Whether it is pinned now. A cloud's root keeps
    /// its friendly name — *OneDrive (contoso.com)*, not `OneDrive-contoso.com`.
    pub fn toggle_pin(&self, folder: &Path) -> Result<bool, String> {
        let db = self.db().ok_or("Places cannot be saved right now.")?;
        let pinned = !db.is_pinned(folder);
        let name = cloud::cloud_of(folder, &self.home)
            .filter(|c| c.root == folder)
            .map(|c| c.friendly())
            .or_else(|| folder.file_name().map(|n| n.to_string_lossy().into_owned()));
        db.pin(folder, name.as_deref(), pinned, places_db::now_secs()).map_err(|e| e.to_string())?;
        Ok(pinned)
    }

    /// A Spotlight other than `mdfind` — a test's script.
    pub fn with_spotlight(mut self, spotlight: spotlight::Spotlight) -> Self {
        self.spotlight = spotlight;
        self
    }

    /// Where "where you just were" is asked: the shell's probe (`platform::macos::shell`).
    pub fn with_probe(mut self, probe: Arc<dyn CwdProbe>) -> Self {
        self.probe = Some(probe);
        self
    }

    /// The folder `places.db` lives in — Dibs's data folder, beside `dibs.db`. Opened the
    /// first time it is needed, so a launch pays nothing for it.
    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        self.data_dir = Some(dir);
        self
    }

    /// A folder standing in for `/Volumes`, and Finder's lists on or off — for tests.
    pub fn with_volumes(mut self, volumes: PathBuf, finder_lists: bool) -> Self {
        self.volumes = volumes;
        self.finder_lists = finder_lists;
        self
    }

    /// Where the vault's root is asked — for tests.
    pub fn with_vault(mut self, vault: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>) -> Self {
        self.vault = vault;
        self
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn bundles(&self) -> &Arc<dyn Bundles> {
        &self.bundles
    }

    /// The vault's root, if there is one.
    pub fn vault_root(&self) -> Option<PathBuf> {
        (self.vault)()
    }

    /// `places.db`, opened once; `None` when there is no data folder or it will not open — the
    /// field goes on without its "often" rows.
    pub fn db(&self) -> Option<&Arc<places_db::PlacesDb>> {
        self.db
            .get_or_init(|| {
                let dir = self.data_dir.as_ref()?;
                places_db::PlacesDb::open(dir)
                    .map_err(|e| tracing::warn!("{e}; the field goes on without the places you go to often"))
                    .ok()
            })
            .as_ref()
    }

    /// "Where you just were", from the probe — kept for [`HERE_FOR`].
    ///
    /// Asked **without the lock held**: Finder's folder is an AppleScript round trip, and a search
    /// that waited on another's would wait on Finder. While one search is asking, another goes on
    /// without the row (the panel keeps it from whichever answer has it, `useFiles.ts`), so
    /// Finder is asked once at a time.
    fn here(&self) -> Option<(PathBuf, String)> {
        let probe = self.probe.as_deref()?;
        let lock = || self.here.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut here = lock();
            if let Some((at, answer)) = here.answer.as_ref() {
                if at.elapsed() < HERE_FOR {
                    return answer.clone();
                }
            }
            if here.asking {
                return None;
            }
            here.asking = true;
        }
        /// Clears `asking` however the probe ends — a panic in it included — so one bad answer
        /// does not leave every later search without the row.
        struct Asked<'a>(&'a std::sync::Mutex<Here>);
        impl Drop for Asked<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).asking = false;
            }
        }
        let asked = Asked(&self.here);
        let answer = places::here(probe);
        lock().answer = Some((std::time::Instant::now(), answer.clone()));
        drop(asked);
        answer
    }

    /// The places for `~`, from every source this has.
    pub fn places(&self) -> Vec<places::Place> {
        let here = self.here();
        places::places(&places::Sources {
            home: &self.home,
            volumes: &self.volumes,
            here,
            db: self.db().map(Arc::as_ref),
            vault: self.vault_root(),
            now: places_db::now_secs(),
            finder_lists: self.finder_lists,
        })
    }

    /// The user went into `folder` (→) or opened it (↵): remembered for `~`'s "often" rows. Best
    /// effort — a sidecar that cannot write costs those rows, nothing else.
    pub fn visit(&self, folder: &Path) {
        if let Some(db) = self.db() {
            if let Err(e) = db.visit(folder, places_db::now_secs()) {
                tracing::debug!("{e}");
            }
        }
    }

    /// Spotlight's rows for `name` — the latest search's, or none ([`spotlight::Spotlight`]) —
    /// each judged from its metadata alone, like a completion's.
    fn spotlight(&self, name: &str, within: Option<&Path>, limit: usize) -> Vec<FileHit> {
        self.spotlight
            .search(name, within, &self.home, limit, SPOTLIGHT_TIMEOUT)
            .into_iter()
            .filter_map(|line| hit(PathBuf::from(line), &self.home, &self.volumes, "spotlight"))
            .collect()
    }

    /// Completion at once; Spotlight too when `spotlight_too` is asked for. Blocking — the
    /// command runs it off the async runtime.
    pub fn search(&self, text: &str, spotlight_too: bool) -> Vec<FileHit> {
        let mut hits = Vec::new();
        let mut cap = MAX_HITS;
        let mut budget = complete::Budget::KEYSTROKE;
        for query in parse(text, &self.home) {
            match query {
                FileQuery::Places => {
                    cap = places::MAX_PLACES;
                    hits.extend(self.places().into_iter().filter_map(|p| place_hit(p, &self.home, &self.volumes)));
                }
                FileQuery::PlaceNamed { name } => {
                    let found = places::named(self.places(), &name);
                    hits.extend(found.into_iter().take(MAX_HITS).filter_map(|p| place_hit(p, &self.home, &self.volumes)));
                }
                FileQuery::Complete { dir, partial } => {
                    let found: Vec<FileHit> = complete::path_in(&dir, &partial, &self.fence(), MAX_HITS, &mut budget)
                        .into_iter()
                        .filter_map(|c| hit(c.path, &self.home, &self.volumes, "path"))
                        .collect();
                    // An empty folder is still somewhere: its own row, so ⌘↑, ⌘[ and ↵ (open it
                    // in Finder) have a row to answer on.
                    // One that cannot be listed says so: a folder macOS has not let Dibs read
                    // yet (Desktop, a cloud folder) is not an empty one.
                    if found.is_empty() && partial.is_empty() && disk::metadata(&dir).is_ok_and(|m| m.is_dir()) {
                        if let Some(mut own) = hit(dir.clone(), &self.home, &self.volumes, "path") {
                            let why = match disk::read_dir(&dir).map(|mut entries| entries.next().is_some()) {
                                // Listed above with nothing shown: what is in it, it hides.
                                Ok(true) => "nothing but hidden files",
                                Ok(false) => "empty",
                                Err(_) => "Dibs cannot read it",
                            };
                            own.display = format!("{} · {why}", own.display);
                            hits.push(own);
                        }
                    }
                    hits.extend(found);
                }
                FileQuery::Named { name, within } if spotlight_too => {
                    hits.extend(self.spotlight(&name, within.as_deref(), MAX_HITS));
                }
                FileQuery::Named { .. } => {}
            }
        }
        let mut seen = HashSet::new();
        hits.retain(|h| seen.insert(h.path.clone()));
        hits.truncate(cap);
        hits
    }

    /// ↵ (open) and ⌘R (reveal). Something that would run code is revealed even on ↵. Returns
    /// whether it was revealed, so the panel can say why nothing opened. A folder opened — not
    /// revealed, and not a package — is remembered as one gone to.
    ///
    /// The path is checked as every verb's is (`FileNoun::from_wire`): never one of Dibs's own
    /// files, so a row typed into its folder opens neither `dibs.db` nor a hidden clip's image.
    /// A dangling link, which that check refuses, is still revealed — it is a row, and Finder shows
    /// it — when the folder it is in passes. Only one that points at nothing: a link that resolves
    /// was judged where it leads, and a refusal there (`~/history` → `dibs.db`) stands.
    pub fn open(&self, path: &str, reveal: bool) -> Result<bool, String> {
        // `own_folders`, never `self.own`: the app reads its own folders live and leaves that empty.
        let own = self.own_folders();
        let noun = match guard::noun(path, own) {
            Ok(noun) => noun,
            Err(refused) => {
                let given = Path::new(path);
                let dangling = disk::symlink_metadata(given).is_ok_and(|m| m.file_type().is_symlink())
                    && disk::metadata(given).is_err()
                    && given.parent().is_some_and(|folder| guard::noun(&folder.to_string_lossy(), own).is_ok());
                if !dangling {
                    return Err(refused.to_string());
                }
                // Shown, never opened: a link to nothing opens nothing, and one that comes to point
                // somewhere between this check and `open` must not open that.
                return self.bundles.reveal(given).map(|()| true).map_err(|e| e.to_string());
            }
        };
        let path = noun.path;
        let reveal = reveal || runs_when_opened(&path);
        let done = if reveal { self.bundles.reveal(&path) } else { self.bundles.open_path(&path) };
        if done.is_ok() && !reveal && noun.is_dir && !is_package(&path) {
            self.visit(&path);
        }
        done.map(|()| reveal).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        for d in ["src/dibs", "src/mail", "Documents", ".ssh"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::write(home.join("src/main.rs"), "").unwrap();
        std::fs::write(home.join("src/Makefile"), "").unwrap();
        (root, home)
    }

    #[test]
    fn a_path_is_completed_from_the_folder_it_names_folders_first() {
        let (_root, home) = tree();
        let got = complete(&home.join("src"), "ma", &home, 10);
        assert_eq!(got.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["mail", "main.rs", "Makefile"]);
        assert_eq!(got[0].display, "~/src/mail");
        assert!(got[0].is_dir);
    }

    #[test]
    fn hidden_entries_only_when_the_part_typed_starts_with_a_dot() {
        let (_root, home) = tree();
        assert!(complete(&home, "", &home, 10).iter().all(|h| !h.name.starts_with('.')));
        assert_eq!(complete(&home, ".s", &home, 10)[0].name, ".ssh");
    }

    #[test]
    fn the_field_reads_as_completion_or_a_spotlight_name() {
        let home = Path::new("/Users/me");
        assert_eq!(parse("~", home), vec![FileQuery::Places]);
        assert_eq!(parse("~/src/mag", home), vec![FileQuery::Complete { dir: home.join("src"), partial: "mag".into() }]);
        assert_eq!(parse("~/src/", home), vec![FileQuery::Complete { dir: home.join("src/"), partial: String::new() }]);
        assert_eq!(parse("~ invoice", home), vec![FileQuery::Named { name: "invoice".into(), within: Some(home.into()) }]);
        assert_eq!(parse("/usr/lo", home), vec![FileQuery::Complete { dir: PathBuf::from("/usr"), partial: "lo".into() }]);
        assert_eq!(
            parse("/Applications", home),
            vec![
                FileQuery::Complete { dir: PathBuf::from("/"), partial: "Applications".into() },
                FileQuery::Named { name: "Applications".into(), within: None },
            ]
        );
        assert_eq!(parse("~x", home), vec![FileQuery::PlaceNamed { name: "x".into() }], "one letter is a place's start, not a name for Spotlight");
        assert_eq!(
            parse("~onedrive", home),
            vec![
                FileQuery::PlaceNamed { name: "onedrive".into() },
                FileQuery::Named { name: "onedrive".into(), within: Some(home.into()) },
            ]
        );
    }

    #[test]
    fn a_path_is_read_as_cd_reads_it_and_a_double_slash_never_leaves_home() {
        let home = Path::new("/Users/me");
        assert_eq!(parse("~/src/../Documents/", home), vec![FileQuery::Complete { dir: home.join("Documents"), partial: String::new() }]);
        assert_eq!(parse("~//etc/pa", home), vec![FileQuery::Complete { dir: home.join("etc"), partial: "pa".into() }]);
        assert_eq!(parse("/usr/./local/../lib/x", home), vec![FileQuery::Complete { dir: PathBuf::from("/usr/lib"), partial: "x".into() }]);
        assert_eq!(lexical(Path::new("/../../a")), PathBuf::from("/a"));
        assert_eq!(lexical(Path::new("/..")), PathBuf::from("/"));
    }

    #[test]
    fn spotlight_is_asked_by_name_inside_home_for_a_tilde() {
        let argv = spotlight_argv("invoice", Some(Path::new("/Users/me")));
        assert_eq!(argv, ["/usr/bin/mdfind", "-onlyin", "/Users/me", "-name", "invoice"].map(OsString::from));
        assert_eq!(spotlight_argv("x", None), ["/usr/bin/mdfind", "-name", "x"].map(OsString::from));
        // A name is one argument, whatever it holds: no shell ever reads it.
        assert_eq!(spotlight_argv("a; rm -rf ~", None).last().unwrap(), "a; rm -rf ~");
    }

    #[test]
    fn home_reads_as_a_tilde() {
        let home = Path::new("/Users/me");
        assert_eq!(display(Path::new("/Users/me/a"), home), "~/a");
        assert_eq!(display(home, home), "~");
        assert_eq!(display(Path::new("/tmp"), home), "/tmp");
    }

    #[test]
    fn a_process_is_cut_off_at_its_limit_and_its_time_and_reaped() {
        let dir = tempfile::tempdir().unwrap();
        // Lines, blank ones dropped.
        let argv = ["/bin/sh", "-c", "printf 'a\\n\\nb\\n'"].map(OsString::from);
        assert_eq!(run_capped(&argv, dir.path(), 10, Duration::from_secs(5)), ["a", "b"]);
        // An endless writer stops at the limit, at once.
        let started = Instant::now();
        let yes = ["/bin/sh", "-c", "while :; do echo y; done"].map(OsString::from);
        assert_eq!(run_capped(&yes, dir.path(), 3, Duration::from_secs(5)).len(), 3);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        // A silent one stops at the time.
        let started = Instant::now();
        let sleep = ["/bin/sh", "-c", "sleep 30"].map(OsString::from);
        assert!(run_capped(&sleep, dir.path(), 3, Duration::from_millis(200)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        // Nothing of this process's environment goes along — `cargo test` sets this one.
        let env = ["/bin/sh", "-c", "echo \"[${CARGO_MANIFEST_DIR:-}]\""].map(OsString::from);
        assert_eq!(run_capped(&env, dir.path(), 3, Duration::from_secs(5)), ["[]"]);
        // A program that is not there is no rows, not an error.
        assert!(run_capped(&[OsString::from("/no/such/program")], dir.path(), 3, Duration::from_secs(1)).is_empty());
    }

    struct Recorded(std::sync::Mutex<Vec<(PathBuf, bool)>>);
    impl Bundles for Recorded {
        fn reveal(&self, path: &Path) -> crate::platform::Result<()> {
            self.0.lock().unwrap().push((path.into(), true));
            Ok(())
        }
        fn version(&self, _path: &Path) -> Option<String> {
            None
        }
        fn open_path(&self, path: &Path) -> crate::platform::Result<()> {
            self.0.lock().unwrap().push((path.into(), false));
            Ok(())
        }
        fn open_url(&self, _url: &str) -> crate::platform::Result<()> {
            Ok(())
        }
        fn trash(&self, _path: &Path) -> crate::platform::Result<()> {
            Ok(())
        }
        fn icon_png(&self, _path: &Path, _edge: u32) -> Option<Vec<u8>> {
            None
        }
    }

    #[test]
    fn enter_opens_a_document_and_reveals_anything_that_would_run() {
        use std::os::unix::fs::PermissionsExt;
        let (_root, home) = tree();
        let opened = Arc::new(Recorded(std::sync::Mutex::new(Vec::new())));
        let files = Files::new(opened.clone(), home.clone());
        let hits = files.search(&format!("{}/src/mai", home.display()), false);
        // Prefix matches first, then the one whose letters are in order, `Makefile`.
        assert_eq!(hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["mail", "main.rs", "Makefile"]);
        assert!(!hits[1].reveals);
        assert!(!files.open(&hits[1].path, false).unwrap());
        assert!(files.open(&hits[0].path, true).unwrap());
        // An app, a script, a `.command`, a binary, a symlink to an app, and a Finder alias
        // whose name says PDF: revealed, never opened — searched for or not.
        std::fs::create_dir_all(home.join("Evil.app/Contents")).unwrap();
        std::fs::write(home.join("run.command"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("tool"), "\x7fELF").unwrap();
        std::fs::set_permissions(home.join("tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(home.join("Evil.app"), home.join("innocent")).unwrap();
        let mut alias = b"book\0\0\0\0mark\0\0\0\0".to_vec();
        alias.extend_from_slice(&[0u8; 64]);
        std::fs::write(home.join("Report.pdf"), &alias).unwrap();
        for name in ["Evil.app", "run.command", "tool", "innocent", "Report.pdf"] {
            assert!(files.open(home.join(name).to_str().unwrap(), false).unwrap(), "{name} was opened");
        }
        let log = opened.0.lock().unwrap().clone();
        assert_eq!(log[0], (home.join("src/main.rs"), false));
        assert!(log[1..].iter().all(|(_, revealed)| *revealed), "{log:?}");
        assert!(files.open("relative/path", false).is_err());
        assert!(files.open(home.join("missing").to_str().unwrap(), false).is_err());
    }

    /// OneDrive marks every file `rwx` (measured on the owner's Mac: `-rwx------ compressed,dataless`
    /// on a PDF). The execute bit must not turn every cloud document into one ↵ only reveals; it
    /// still counts on a file Launch Services would run for it.
    #[test]
    fn an_execute_bit_on_a_document_does_not_stop_it_opening() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for (name, runs) in [("Q3 forecast.pdf", false), ("brief.docx", false), ("tool", true), ("thing.xyz", true), ("run.sh", true)] {
            let path = dir.path().join(name);
            std::fs::write(&path, "x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(runs_when_opened(&path), runs, "{name}");
        }
        // A document's name never hides an alias.
        let mut alias = b"book\0\0\0\0mark\0\0\0\0".to_vec();
        alias.extend_from_slice(&[0u8; 64]);
        std::fs::write(dir.path().join("Report.pdf"), &alias).unwrap();
        assert!(runs_when_opened(&dir.path().join("Report.pdf")));
    }

    #[test]
    fn an_alias_is_told_by_its_bytes_and_a_document_that_mentions_book_is_not_one() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("Photo.jpg");
        std::fs::write(&alias, b"book\x10\x02\0\0mark\0\0\0\0\x30\0\0\0").unwrap();
        assert!(is_finder_alias(&alias));
        assert!(runs_when_opened(&alias));
        let prose = dir.path().join("book.txt");
        std::fs::write(&prose, b"bookmarks are mark-ups").unwrap();
        assert!(!is_finder_alias(&prose));
        assert!(!runs_when_opened(&prose));
        let short = dir.path().join("b");
        std::fs::write(&short, b"book").unwrap();
        assert!(!is_finder_alias(&short));
    }

    fn mkfifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
    }

    /// Bug 1: completion read 12 bytes of every entry it listed, to sniff a Finder alias — and on
    /// a OneDrive or iCloud placeholder (`SF_DATALESS`) a read is a download. A listing is the
    /// user looking, not asking: it may read names and metadata, never a file's bytes.
    #[test]
    fn listing_a_folder_never_opens_a_file_in_it() {
        let (_root, home) = tree();
        let mut alias = b"book\0\0\0\0mark\0\0\0\0".to_vec();
        alias.extend_from_slice(&[0u8; 64]);
        for i in 0..40 {
            std::fs::write(home.join(format!("src/doc{i:02}.pdf")), &alias).unwrap();
        }
        disk::reset();
        let hits = complete(&home.join("src"), "doc", &home, MAX_HITS);
        assert_eq!(hits.len(), MAX_HITS);
        assert_eq!(disk::counts().opens, 0, "a listing opened files to read them");
    }

    /// Bug 2: opening a FIFO blocks until something writes to it, and a FIFO named `pipe.pdf` is
    /// one `mkfifo` away. Told without a clock: if anything opens the FIFO to read, a non-blocking
    /// writer can open it too (it fails with `ENXIO` while there is no reader) — so the writer
    /// frees the stuck reader and the open is counted.
    #[test]
    fn a_fifo_is_never_opened_by_a_listing_or_by_enter() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let fifo = home.join("pipe.pdf");
        mkfifo(&fifo);
        let (look_in, look_for) = (home.clone(), fifo.clone());
        let judged = std::thread::spawn(move || {
            let listed = complete(&look_in, "pi", &look_in, MAX_HITS);
            (listed, runs_when_opened(&look_for))
        });
        let mut opened = 0;
        while !judged.is_finished() {
            use std::os::unix::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&fifo) {
                Ok(writer) => {
                    opened += 1;
                    drop(writer);
                }
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => std::thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        }
        let (listed, reveals) = judged.join().unwrap();
        assert_eq!(opened, 0, "the FIFO was opened to read, which blocks until a writer comes");
        assert!(reveals, "a FIFO is not a document: ↵ shows it in Finder, never opens it");
        assert!(listed.iter().all(|h| h.reveals), "{listed:?}");
    }

    /// Bug 3: `complete` asked the disk whether every match was a folder before it cut the list to
    /// twelve — five hundred `stat`s for `~/Downloads/i`. The listing's own entry types sort it;
    /// only the rows returned are looked at more closely.
    #[test]
    fn completion_looks_closely_only_at_the_rows_it_returns() {
        let (_root, home) = tree();
        let dir = home.join("many");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..500 {
            std::fs::write(dir.join(format!("match{i:03}.txt")), "").unwrap();
        }
        for i in 0..20 {
            std::fs::create_dir(dir.join(format!("matchdir{i:02}"))).unwrap();
        }
        disk::reset();
        let hits = complete(&dir, "match", &home, MAX_HITS);
        assert_eq!(hits.len(), MAX_HITS);
        assert!(hits.iter().all(|h| h.is_dir), "folders first: {hits:?}");
        let counts = disk::counts();
        assert!(counts.stats <= 3 * MAX_HITS, "{} stats for {} rows", counts.stats, hits.len());
        assert_eq!(counts.read_dirs, 1);
    }

    /// Bug 1, for Spotlight's rows: `mdfind -onlyin ~` answers from inside `~/Library/CloudStorage`
    /// too, and each answer used to be opened to sniff it. Judged like a listing's: never read.
    #[test]
    fn spotlights_rows_are_judged_without_reading_them() {
        let (_root, home) = tree();
        let mut alias = b"book\0\0\0\0mark\0\0\0\0".to_vec();
        alias.extend_from_slice(&[0u8; 64]);
        std::fs::write(home.join("Documents/Report.pdf"), &alias).unwrap();
        let found = home.join("Documents/Report.pdf");
        let files = Files::new(Arc::new(Recorded(std::sync::Mutex::new(Vec::new()))), home.clone()).with_spotlight(
            spotlight::Spotlight::with_argv(Box::new(move |_, _| {
                vec!["/bin/echo".into(), found.clone().into_os_string()]
            })),
        );
        disk::reset();
        let hits = files.search("~ Report", true);
        assert_eq!(hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["Report.pdf"]);
        assert_eq!(disk::counts().opens, 0, "a Spotlight row was opened to judge it");
        // ↵ on it is the user asking, and the alias is caught then.
        assert!(files.open(&hits[0].path, false).unwrap(), "an alias was opened");
    }

    /// A home with the standard folders, a cloud folder and a project, for the `~` rows.
    fn places_home() -> (tempfile::TempDir, Files) {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let home = base.join("Users/me");
        for d in ["Desktop", "Documents", "Downloads", "src/dibs", "Library/CloudStorage/OneDrive-contoso.com/Customers"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::write(home.join("src/dibs/README.md"), "").unwrap();
        std::fs::write(home.join("Library/CloudStorage/OneDrive-contoso.com/Customers/Q3.pdf"), "").unwrap();
        std::fs::create_dir_all(base.join("Volumes")).unwrap();
        let files = Files::new(Arc::new(Recorded(std::sync::Mutex::new(Vec::new()))), home)
            .with_volumes(base.join("Volumes"), false)
            .with_vault(Box::new(|| None))
            .with_data_dir(base.clone());
        (root, files)
    }

    #[test]
    fn a_tilde_alone_lists_places_and_a_place_is_found_by_its_name() {
        let (_root, files) = places_home();
        let rows = files.search("~", false);
        let names: Vec<&str> = rows.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Home", "Desktop", "Documents", "Downloads", "OneDrive (contoso.com)"]);
        assert!(rows.iter().all(|h| h.source == "place" && h.place.is_some()));
        assert_eq!(rows[4].field.as_deref(), Some("~/Library/CloudStorage/OneDrive-contoso.com/"), "the field is the real path");
        assert!(rows[4].display.starts_with("OneDrive (contoso.com) · "), "{}", rows[4].display);

        let named = files.search("~onedr", false);
        assert_eq!(named[0].name, "OneDrive (contoso.com)");
        assert_eq!(files.search("~desk", false)[0].name, "Desktop");
    }

    #[test]
    fn a_cloud_file_reads_by_its_friendly_path_and_says_which_cloud() {
        let (_root, files) = places_home();
        let rows = files.search("~/Library/CloudStorage/OneDrive-contoso.com/Customers/", false);
        assert_eq!(rows[0].name, "Q3.pdf");
        assert_eq!(rows[0].display, "OneDrive (contoso.com) › Customers › Q3.pdf");
        assert_eq!(rows[0].cloud.as_deref(), Some("OneDrive (contoso.com)"));
    }

    #[test]
    fn fuzzy_segments_find_the_file_and_a_folder_gone_into_comes_back_as_often() {
        let (_root, files) = places_home();
        let rows = files.search("~/s/di/rea", false);
        assert_eq!(rows[0].name, "README.md");
        assert_eq!(rows[0].field.as_deref(), Some("~/src/dibs/README.md"));

        let project = files.home().join("src/dibs");
        files.visit(&project);
        let places = files.search("~", false);
        let often = places.iter().find(|h| h.place == Some(PlaceKind::Frequent)).expect("an often row");
        assert_eq!(often.name, "dibs");
        assert_eq!(often.field.as_deref(), Some("~/src/dibs/"));
    }

    #[test]
    fn an_empty_folder_lists_itself_so_its_keys_have_a_row() {
        let (_root, files) = places_home();
        std::fs::create_dir_all(files.home().join("src/empty")).unwrap();
        let rows = files.search("~/src/empty/", false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "empty");
        assert_eq!(rows[0].display, "~/src/empty · empty");
        assert!(files.search("~/src/empty/zzz", false).is_empty(), "a search inside it that finds nothing is nothing");
    }

    /// The Finder's own flag, on the Mac where it exists: an alias Finder made from an old-style
    /// alias record carries `kIsAlias`, whatever its bytes look like.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_alias_is_told_by_its_finder_flags() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Notes.txt");
        std::fs::write(&file, b"plain text").unwrap();
        assert!(!is_finder_alias(&file));
        let mut info = [0u8; 32];
        info[8..10].copy_from_slice(&K_IS_ALIAS.to_be_bytes());
        let c_path = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated names and a buffer of the length passed.
        let set = unsafe {
            libc::setxattr(c_path.as_ptr(), c"com.apple.FinderInfo".as_ptr(), info.as_ptr().cast(), info.len(), 0, 0)
        };
        assert_eq!(set, 0);
        assert!(is_finder_alias(&file));
        assert!(runs_when_opened(&file));
    }

    /// The hunt's 2, for disks: `<base>/Vol/Bac/` guesses its way to a volume, and listing a
    /// volume the user never named asks macOS for removable or network-volume access. Offered.
    #[test]
    fn a_guess_never_lists_a_disk_it_lands_on() {
        let (_root, files) = places_home();
        let volumes = files.volumes().to_path_buf();
        std::fs::create_dir_all(volumes.join("Backup/Projects")).unwrap();
        let base = volumes.parent().unwrap().to_path_buf();
        disk::reset();
        let rows = files.search(&format!("{}/Vol/Bac/", base.display()), false);
        assert_eq!(rows.iter().map(|r| r.path.clone()).collect::<Vec<_>>(), [volumes.join("Backup").to_string_lossy().into_owned()]);
        assert_eq!(disk::counts().read_dirs, 2, "the base and /Volumes, and not the disk: {:?}", disk::counts());
    }

    /// The hunt's 8 and its nits: → went into a Keynote deck or a Photos library as into a folder,
    /// and a disk image or an installer that is a folder (`.sparsebundle`, a bundle `.pkg`) opened
    /// on ↵ — mounting or installing. A package is a file to the field, and those only shown.
    #[test]
    fn a_package_is_a_file_to_the_field_and_one_that_mounts_or_installs_is_only_revealed() {
        let (_root, home) = tree();
        for d in ["Docs/Deck.key/Data", "Docs/Notes.rtfd", "Docs/Backup.sparsebundle/bands", "Docs/Setup.pkg/Contents", "Docs/v1.2"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        let rows = complete(&home.join("Docs"), "", &home, 20);
        let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no {name}: {rows:?}")).clone();
        for name in ["Deck.key", "Notes.rtfd"] {
            let r = row(name);
            assert!(!r.is_dir && !r.reveals, "{r:?}");
            assert_eq!(r.field.as_deref(), Some(format!("~/Docs/{name}").as_str()), "no `/`: → does not go in");
        }
        for name in ["Backup.sparsebundle", "Setup.pkg"] {
            assert!(row(name).reveals, "{name} would mount or install on ↵");
        }
        assert!(row("v1.2").is_dir, "a folder with a dot in its name is still a folder");
    }

    /// The re-check of the hunt's 1: every row came to cost a `realpath` — one look per folder of
    /// its path — to find a link into a cloud above it; on a network disk each of those is a round
    /// trip, for every row of a listing on every keystroke. No cloud is on a disk in `/Volumes`: a
    /// row there costs its `lstat`, and its link's target only when it is a link.
    #[test]
    fn a_row_on_a_disk_costs_one_stat_and_no_realpath() {
        let (_root, files) = places_home();
        let disk = files.volumes().join("Server/Projects");
        std::fs::create_dir_all(&disk).unwrap();
        for i in 0..10 {
            std::fs::write(disk.join(format!("{i}.txt")), "").unwrap();
        }
        disk::reset();
        let rows = files.search(&format!("{}/", disk.display()), false);
        assert_eq!(rows.len(), 10, "{rows:?}");
        let stats = disk::counts().stats;
        assert!(stats <= 10 + 2, "{stats} stats for 10 rows: {:?}", disk::counts());
    }

    /// The hunt's 10: `~` checked a place on a network volume with a `stat` — and a `stat` under a
    /// server that has gone away waits for it. Places on a mounted disk are offered without one.
    #[test]
    fn places_on_a_disk_are_offered_without_asking_the_disk() {
        let (_root, files) = places_home();
        let volumes = files.volumes().to_path_buf();
        std::fs::create_dir_all(volumes.join("Server/Projects")).unwrap();
        files.toggle_pin(&volumes.join("Server/Projects")).unwrap();
        files.visit(&volumes.join("Server/Projects"));
        disk::watch();
        let rows = files.search("~", false);
        let touched = disk::watched();
        for want in [volumes.join("Server"), volumes.join("Server/Projects")] {
            assert!(rows.iter().any(|r| Path::new(&r.path) == want), "{} is not offered: {rows:?}", want.display());
        }
        let on_the_disk: Vec<&PathBuf> = touched.iter().filter(|p| p.starts_with(volumes.join("Server"))).collect();
        assert!(on_the_disk.is_empty(), "asked the disk: {on_the_disk:?}");
    }

    /// The hunt's 15: ↵ and ⌘R checked only that the path was absolute and there, so a row typed
    /// into Dibs's own folder opened `dibs.db` — or a hidden clip's image — and remembered the
    /// folder in `places.db`. And a nit: ⌘R, or ↵ on an app, was remembered as a folder gone to.
    #[test]
    fn enter_and_reveal_never_act_on_dibs_own_files_and_only_an_opened_folder_is_remembered() {
        let (_root, home) = tree();
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        std::fs::create_dir_all(own.join("blobs")).unwrap();
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        let opened = Arc::new(Recorded(std::sync::Mutex::new(Vec::new())));
        let data = tempfile::tempdir().unwrap();
        let files = Files::new(opened.clone(), home.clone()).with_own_folders(vec![own.clone()]).with_data_dir(data.path().to_path_buf());
        for path in [own.join("dibs.db"), own.join("blobs"), own.clone()] {
            for reveal in [false, true] {
                assert!(files.open(path.to_str().unwrap(), reveal).is_err(), "{} (reveal {reveal})", path.display());
            }
        }
        assert!(opened.0.lock().unwrap().is_empty(), "{:?}", opened.0.lock().unwrap());
        std::fs::create_dir_all(home.join("Evil.app/Contents")).unwrap();
        files.open(home.join("src").to_str().unwrap(), true).unwrap();
        files.open(home.join("Evil.app").to_str().unwrap(), false).unwrap();
        assert!(files.db().unwrap().frequent(10, places_db::now_secs()).unwrap().is_empty(), "a reveal or an app was remembered");
        files.open(home.join("src").to_str().unwrap(), false).unwrap();
        assert_eq!(files.db().unwrap().frequent(10, places_db::now_secs()).unwrap().len(), 1);
    }

    /// The re-check of the hunt's 15: the way through for a dangling link asked only whether the
    /// path *was* a link — so `~/history`, a link to `dibs.db`, was refused by the check and then
    /// opened anyway, and a link to `blobs/` showed a hidden clip's images. Only a link to nothing
    /// is let through, and only to be shown in Finder.
    #[test]
    fn a_link_into_dibs_own_folder_is_never_opened_and_a_dangling_link_is_only_revealed() {
        let (_root, home) = tree();
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        std::fs::create_dir_all(own.join("blobs")).unwrap();
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        std::os::unix::fs::symlink(own.join("dibs.db"), home.join("history")).unwrap();
        std::os::unix::fs::symlink(own.join("blobs"), home.join("pictures")).unwrap();
        std::os::unix::fs::symlink(home.join("gone"), home.join("dangling")).unwrap();
        let opened = Arc::new(Recorded(std::sync::Mutex::new(Vec::new())));
        let files = Files::new(opened.clone(), home.clone()).with_own_folders(vec![own]);
        for link in ["history", "pictures"] {
            for reveal in [false, true] {
                assert!(files.open(home.join(link).to_str().unwrap(), reveal).is_err(), "{link} (reveal {reveal})");
            }
        }
        assert!(opened.0.lock().unwrap().is_empty(), "{:?}", opened.0.lock().unwrap());
        assert_eq!(files.open(home.join("dangling").to_str().unwrap(), false), Ok(true), "a dangling link is shown in Finder");
        assert_eq!(*opened.0.lock().unwrap(), [(home.join("dangling"), true)]);
    }

    /// The app's `Files` reads its own folders live (`with_live_own_folders`, 0.4.0's sync) and
    /// is never given a launch-time list. ↵ and ⌘R judged a path against that launch-time list
    /// alone, which the app leaves empty, so in the app they opened `dibs.db` and a hidden clip's
    /// images again — and a sync folder chosen while Dibs runs was opened as anyone's.
    #[test]
    fn enter_and_reveal_refuse_dibs_own_folders_when_they_are_read_live() {
        let (_root, home) = tree();
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        std::fs::create_dir_all(own.join("blobs")).unwrap();
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        let chosen_later = home.join("Shared/Dibs");
        std::fs::create_dir_all(chosen_later.join("devices")).unwrap();
        std::os::unix::fs::symlink(own.join("dibs.db"), home.join("history")).unwrap();
        let live = Arc::new(std::sync::Mutex::new(vec![own.clone()]));
        let source = live.clone();
        let opened = Arc::new(Recorded(std::sync::Mutex::new(Vec::new())));
        let files = Files::new(opened.clone(), home.clone())
            .with_live_own_folders(Box::new(move || source.lock().unwrap().clone()));
        for path in [own.join("dibs.db"), own.join("blobs"), own.clone(), home.join("history")] {
            for reveal in [false, true] {
                assert!(files.open(path.to_str().unwrap(), reveal).is_err(), "{} (reveal {reveal})", path.display());
            }
        }
        live.lock().unwrap().push(chosen_later.clone());
        for reveal in [false, true] {
            assert!(files.open(chosen_later.join("devices").to_str().unwrap(), reveal).is_err(), "a folder that became Dibs's (reveal {reveal})");
        }
        assert!(opened.0.lock().unwrap().is_empty(), "{:?}", opened.0.lock().unwrap());
    }

    /// A probe for "where you just were" that holds Finder's answer until it is let go, and says
    /// when it has been asked.
    struct HeldProbe {
        asked: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        times: std::sync::atomic::AtomicUsize,
        folder: PathBuf,
    }

    impl CwdProbe for HeldProbe {
        fn frontmost_bundle(&self) -> Option<String> {
            Some(crate::shell::cwd::FINDER.into())
        }
        fn finder_folder(&self) -> Option<PathBuf> {
            self.times.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self.asked.lock().unwrap().send(());
            let _ = self.release.lock().unwrap().recv();
            Some(self.folder.clone())
        }
        fn terminal_cwd(&self, _bundle: &str) -> Option<PathBuf> {
            None
        }
    }

    /// I7 of the hunt: `~` held the cache's lock while Finder was asked — an AppleScript round
    /// trip, up to 15 s with the Automation prompt up behind the panel — so every other `~` search
    /// waited on it. A second search goes on without "where you just were", and Finder is asked once.
    #[test]
    fn a_second_search_never_waits_for_finder_to_answer_the_first() {
        let (_root, files) = places_home();
        let (asked_tx, asked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let probe = Arc::new(HeldProbe {
            asked: std::sync::Mutex::new(asked_tx),
            release: std::sync::Mutex::new(release_rx),
            times: std::sync::atomic::AtomicUsize::new(0),
            folder: files.home().join("src/dibs"),
        });
        let files = Arc::new(files.with_probe(probe.clone()));
        let first = {
            let files = files.clone();
            std::thread::spawn(move || files.places())
        };
        asked_rx.recv().unwrap();
        // Finder is let go whatever happens below, so a failure is a failure and not a hang.
        struct Release(std::sync::mpsc::Sender<()>);
        impl Drop for Release {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let release = Release(release_tx);
        assert!(files.here.try_lock().is_ok(), "the cache is locked while Finder is asked");
        let second = files.places();
        assert!(second.iter().all(|p| p.kind != PlaceKind::Here), "{second:?}");
        assert_eq!(probe.times.load(std::sync::atomic::Ordering::SeqCst), 1, "Finder was asked again while it was being asked");
        drop(release);
        let first = first.join().unwrap();
        assert_eq!(first[0].kind, PlaceKind::Here, "{first:?}");
    }

    /// Nits of the hunt's: a folder holding nothing but dotfiles said "empty", and a cloud root
    /// pinned as a place was named `OneDrive-contoso.com`.
    #[test]
    fn a_folder_of_dotfiles_is_not_empty_and_a_pinned_cloud_keeps_its_friendly_name() {
        let (_root, files) = places_home();
        std::fs::create_dir_all(files.home().join("src/dots")).unwrap();
        std::fs::write(files.home().join("src/dots/.env.example"), "").unwrap();
        let rows = files.search("~/src/dots/", false);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].display.ends_with("· empty"), "{}", rows[0].display);
        assert!(rows[0].display.ends_with("hidden files"), "{}", rows[0].display);
        let onedrive = files.home().join("Library/CloudStorage/OneDrive-contoso.com");
        files.toggle_pin(&onedrive).unwrap();
        let pinned = files.places().into_iter().find(|p| p.kind == PlaceKind::Pinned).expect("pinned");
        assert_eq!(pinned.name, "OneDrive (contoso.com)");
    }
}
