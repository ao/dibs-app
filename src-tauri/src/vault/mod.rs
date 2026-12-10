//! The Obsidian vault: found, indexed, searched, and written to on request.
//!
//! The owner lives in an Obsidian vault (580 notes, Syncthing-synced, Templater, Dataview,
//! Tasks), and the app was blind to it. This module makes the vault one more thing the field
//! finds, and one more place a clip can go — with **direct file access**, so it works with
//! Obsidian closed and needs no community plugin.
//!
//! | File | Holds |
//! |---|---|
//! | `config.rs` | Which vault (`obsidian.json`, or `vault.path`) and what `.obsidian/*.json` says about it |
//! | `moment.rs` | The Moment.js subset daily-note names are written in |
//! | `parse.rs` | A note's title, aliases, tags, headings and body chunks |
//! | `scan.rs` | Which files are notes, which are sync conflict copies, which are left alone |
//! | `index.rs` | `vault-index.db`, the sidecar FTS5 trigram index |
//! | `sync.rs` | Keeping the index in step: incremental by `mtime`+size, batched |
//! | `watch.rs` | `notify` (FSEvents) into one debounced worker thread |
//! | `write.rs` | Append (`O_APPEND`) and create (`O_EXCL`); middle-note rewrites are deliberately declined |
//! | `daily.rs` | Today's note: found, created from its template, or handed to `obsidian://daily` for Templater |
//! | `links.rs` | `obsidian://` URIs, `[[wikilinks]]` and Markdown links |
//! | `notes_files.rs` | DIBS-118: Dibs's notes as files in `<vault>/Dibs/`, behind `vault.notesAsFiles` |
//! | `commands.rs` | The IPC commands |
//! | `ask.rs` | What Ask uses: explicit `@vault`/field/verb note attachments, the `append_to_obsidian` writer, and a `[[link]]` resolved to its note |
//! | `meaning.rs` | The passages recall embeds for "find by meaning" (`recall::VaultSource`), and the rows its matches come back as |
//!
//! ## Privacy
//!
//! The index is a copy of the vault's text in a 0600 file in Dibs's caches folder
//! (`~/Library/Caches/<id>/`, out of Time Machine by default). "Erase everything now" deletes it
//! ([`erase_index_now`]), `vault.enabled` off deletes it too, and the user's excluded files are
//! never read. Nothing here sends vault text anywhere by itself: the webview gets titles and a
//! snippet for local rows, and Ask gets note text only through a fresh [`Vault::attachment`] read
//! after the user explicitly attaches or chooses that note. The attachment leaves out notes marked
//! private and passages that look like credentials. No log line names a note or quotes one.
//!
//! ## For Ask
//!
//! `ask.rs` is wired to explicit note attachments and contexts, `append_to_obsidian`
//! (`ask::ObsidianWriter`, over [`Vault::append`]), and citations opened by
//! [`Vault::open_link`]. [`shared`] is the running vault, or `None` when there is none. Ask never
//! searches the vault by itself (decision 12). The calls underneath:
//!
//! - [`Vault::append`]`(&scope, AppendTarget::Today | Note { path }, text)` — "Save answer
//!   to Obsidian" and the `append_to_obsidian` tool; always appended to the end.
//! - [`Vault::create_note`]`(&scope, NewNote { .. })` — a new note from an answer.
//!
//! `scope` is [`Vault::scope`], taken when the user asks (before any approval wait), so the
//! write lands in the vault the request was made in. A second write to the same note while one
//! is under way is refused with [`VaultError::Busy`], shared with the UI. Both writes block (file
//! I/O; a Templater hand-off can wait up to 15 s): call them from `spawn_blocking`. Local semantic
//! vectors leave out private notes and passages that look like credentials before they are made.

pub mod ask;
pub mod commands;
pub mod config;
pub mod daily;
pub mod index;
pub mod links;
pub mod meaning;
pub mod moment;
pub mod notes_files;
pub mod parse;
pub mod privacy;
pub mod scan;
pub mod sync;
pub mod watch;
pub mod write;

use crate::settings::Settings;
use config::{ObsidianSettings, NewFileLocation};
use index::{Index, IndexError, VaultHit};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use ts_rs::TS;

/// The index's file name, in Dibs's **caches** directory (`Dirs::cache`).
pub const INDEX_FILE: &str = "vault-index.db";
/// Present while the index is erased, in the data directory, so "Erase everything" holds
/// across a relaunch until the user rebuilds.
pub const ERASED_MARKER: &str = "vault-index.erased";
/// The vault first found automatically, kept so a later "most recently opened" in Obsidian
/// never moves Dibs to another vault without the user choosing it.
pub const CHOICE_FILE: &str = "vault-choice.json";

/// Where the vault keeps what it keeps.
///
/// - `cache` — `~/Library/Caches/com.ataiva.dibs/`: the index, a copy of the vault's text that
///   can be rebuilt from the vault at any time. Time Machine leaves `~/Library/Caches` out by
///   default, so the copy does not end up in every backup the user makes.
/// - `data` — `~/Library/Application Support/com.ataiva.dibs/`: what must survive a cache purge
///   (`notes_files`' map, the erase marker).
#[derive(Debug, Clone)]
pub struct Dirs {
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl Dirs {
    /// One directory for both — tests.
    pub fn in_one(dir: &Path) -> Self {
        Self { data: dir.to_path_buf(), cache: dir.to_path_buf() }
    }
}
pub const SETTING_ENABLED: &str = "vault.enabled";
pub const SETTING_PATH: &str = "vault.path";
pub const SETTING_NOTES_AS_FILES: &str = "vault.notesAsFiles";

/// How often `status`/`search` look again at which vault is configured.
const RECHECK: Duration = Duration::from_secs(2);
/// Without an OS watcher, how stale the index may get before a search rescans.
const UNWATCHED_RESCAN: Duration = Duration::from_secs(60);

static SHARED: OnceLock<Arc<Vault>> = OnceLock::new();

/// Told the new status whenever it changes.
pub type ChangeListener = Arc<dyn Fn(VaultStatus) + Send + Sync>;

/// The running vault service, once `lib.rs` has started it.
pub fn shared() -> Option<Arc<Vault>> {
    SHARED.get().cloned()
}

/// Delete the index now — the Clear sheet's "Erase everything now". A no-op before the vault
/// service has started.
pub fn erase_index_now() {
    if let Some(vault) = shared() {
        vault.erase_index();
    }
}

/// Where the index lives, told by `lib.rs` before the launch's erasures run, so an erase that
/// finishes before the vault service starts can still find the file.
static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// `dir` is Dibs's caches folder, where [`INDEX_FILE`] is kept.
pub fn set_cache_dir(dir: &Path) {
    let _ = CACHE_DIR.set(dir.to_path_buf());
}

/// The index goes with the history — every erase of everything (`store::trash`: "Erase
/// everything now", both quit doors' "Clear history when Dibs quits", the launch that finishes
/// one a logout cut short). Its files are deleted, in place when the service is running and from
/// the caches folder when it has not started; unlike [`erase_index_now`] nothing is remembered,
/// so the next launch indexes the vault again — the setting clears what Dibs kept, it does not
/// switch Obsidian off.
pub fn forget_index_with_history() {
    match shared() {
        Some(vault) => vault.forget_index(false),
        None => {
            if let Some(dir) = CACHE_DIR.get() {
                index::remove_files(&dir.join(INDEX_FILE));
            }
        }
    }
}

/// How a URI or a file reaches the system. A trait so tests can be Obsidian.
pub trait Opener: Send + Sync {
    /// `background`: without bringing the application that opens it to the front.
    fn open(&self, target: &str, background: bool) -> std::io::Result<()>;
}

/// `/usr/bin/open`, waited for, so a URI no application claims is an error the caller can
/// fall back from.
pub struct SystemOpener;

impl Opener for SystemOpener {
    fn open(&self, target: &str, background: bool) -> std::io::Result<()> {
        if !cfg!(target_os = "macos") {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "opening needs macOS"));
        }
        let mut open = std::process::Command::new("/usr/bin/open");
        // `-g`: Launch Services opens it without activating the app.
        if background {
            open.arg("-g");
        }
        let status = open.arg("--").arg(target).status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other("no application opened it"))
        }
    }
}

/// Whether append placement is local to this Mac. Kept behind a seam because SMB/NFS behaviour
/// cannot be reproduced by a temporary directory in CI.
trait VaultVolume: Send + Sync {
    fn is_network(&self, root: &Path) -> bool;
}

struct SystemVaultVolume;

impl VaultVolume for SystemVaultVolume {
    fn is_network(&self, root: &Path) -> bool {
        let Ok(anchor) = crate::fs_anchor::Anchor::open(root) else { return false };
        let Ok(directory) = anchor.open_root() else { return false };
        crate::fs_anchor::descriptor_is_network(directory.file()).unwrap_or(false)
    }
}

const NETWORK_APPEND_WARNING: &str = "This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB and NFS, can place an append at a cached end while another computer saves. Dibs does not lock notes. If more than one computer can edit this vault, use only one at a time.";

/// Why a vault call did nothing.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("Obsidian is turned off in Settings › Obsidian")]
    Off,
    #[error("no Obsidian vault was found — choose one in Settings › Obsidian")]
    NoVault,
    #[error("the vault index was erased; it is rebuilt when Dibs next starts, or from Settings › Obsidian")]
    Erased,
    #[error(transparent)]
    Write(#[from] write::WriteError),
    #[error(transparent)]
    Daily(#[from] daily::DailyError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error("“{0}” is a Templater template, which only Obsidian can run — choose another, or none")]
    TemplaterTemplate(String),
    #[error("Obsidian could not be opened: {0}")]
    Open(String),
    #[error("Dibs is still adding to “{0}” — wait for that to finish")]
    Busy(String),
    #[error("that note is not in the vault this was started in — nothing was written")]
    NotGranted,
    #[error("the vault this was started in is no longer there — nothing was written")]
    VaultGone,
    #[error("no note in the vault is called “{0}”")]
    NoSuchNote(String),
    #[error("{1} notes in the vault are called “{0}” — name it by its folder too, as Folder/{0}")]
    AmbiguousNote(String, usize),
    #[error("that note is marked private (dibs: private, or #private), so it is never sent to an AI provider")]
    Private,
}

/// The vault a write was started in, and the grant to write there: `Fs(<that root>)`.
///
/// Taken when the user starts — the sheet opening, Ask's tool call — so a write that waits (a
/// Templater hand-off, a picker left open) lands in the vault it was started in even if the
/// configured vault changes meanwhile, and the grant, not only `Target::resolve`, has to allow
/// the note it names.
#[derive(Debug, Clone)]
pub struct WriteScope {
    root: PathBuf,
    grants: crate::actions::Grants,
}

impl WriteScope {
    fn for_root(root: PathBuf) -> Self {
        // Target resolves the selected folder once before every safe operation. Grant that same
        // canonical tree, or a Dropbox/iCloud-style chosen link denies its own notes (W1).
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let grants = crate::actions::Grants::none().grant(crate::contracts::Permission::Fs(root.to_string_lossy().into_owned()));
        Self { root, grants }
    }

    fn allow(&self, target: &write::Target) -> Result<(), VaultError> {
        let wanted = crate::contracts::Permission::Fs(target.path.to_string_lossy().into_owned());
        if self.grants.allows(&wanted) {
            Ok(())
        } else {
            Err(VaultError::NotGranted)
        }
    }
}

/// One write at a time per note, across the UI and Ask: a second identical request while the
/// first waits on Obsidian is refused, not queued behind it to write the clip twice.
#[derive(Default)]
struct InFlight(Mutex<std::collections::HashSet<String>>);

struct Claim<'a> {
    set: &'a InFlight,
    key: String,
}

impl InFlight {
    fn claim(&self, root: &Path, rel: &str) -> Result<Claim<'_>, VaultError> {
        let key = format!("{}\u{0}{rel}", root.display());
        if !lock(&self.0).insert(key.clone()) {
            return Err(VaultError::Busy(rel.rsplit('/').next().unwrap_or(rel).trim_end_matches(".md").to_owned()));
        }
        Ok(Claim { set: self, key })
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        lock(&self.set.0).remove(&self.key);
    }
}

/// Where an append goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AppendTarget {
    /// Today's daily note, created if need be.
    Today,
    /// An existing note, by vault-relative path.
    Note { path: String },
}

/// What a write did — for the toast and its "Open".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct VaultWrite {
    pub path: String,
    pub title: String,
    /// Whether this write created the note.
    pub created: bool,
}

/// A template a new note can start from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct VaultTemplate {
    pub path: String,
    pub name: String,
    /// Uses Templater's `<% %>`, which Dibs cannot run; offered disabled.
    pub templater: bool,
    // Why this template could not be checked. The row remains visible but disabled. Kept as a
    // source comment because ts-rs emits a trailing space before a following field's doc block.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Today's note, as Settings › Obsidian describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct VaultDaily {
    /// Today's note's path, or `None` when the format cannot be read.
    pub path: Option<String>,
    pub exists: bool,
    pub folder: String,
    pub format: String,
    /// "Daily notes", "Periodic Notes", or "Obsidian's defaults".
    pub source: String,
    pub template: Option<String>,
    /// A missing note is handed to Obsidian to create.
    pub uses_templater: bool,
    /// Why "Append to today's note" cannot work as configured, in words.
    pub problem: Option<String>,
}

/// Everything the UI shows about the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct VaultStatus {
    /// `vault.enabled`.
    pub enabled: bool,
    /// `off`, `none` (no vault found), `indexing`, `ready`, `erased`, `error`.
    pub state: String,
    pub root: Option<String>,
    /// The vault's folder name, as Obsidian shows it.
    pub name: Option<String>,
    /// `setting` (`vault.path`) or `auto` (Obsidian's most recently opened vault).
    pub source: Option<String>,
    pub notes: u32,
    pub conflicts: u32,
    /// Up to twenty conflict copies, vault-relative, for the badge's list.
    pub conflict_paths: Vec<String>,
    /// `.md` files over 1 MiB, not indexed.
    pub too_large: u32,
    /// How long the last full pass took.
    pub last_scan_ms: Option<u32>,
    /// Whether changes are seen as they happen (an OS watch), or on the next search.
    pub watching: bool,
    /// Notes in iCloud and not on this Mac, which Dibs does not download to read.
    pub dataless: u32,
    /// Another vault Obsidian has opened more recently than the one Dibs uses — offered,
    /// never switched to.
    pub other_vault: Option<String>,
    pub use_markdown_links: bool,
    pub daily: Option<VaultDaily>,
    /// A problem or a warning, in words.
    pub message: Option<String>,
}

/// A note to create.
#[derive(Debug, Clone, Default)]
pub struct NewNote {
    pub title: String,
    pub body: String,
    /// Vault-relative template path, or `None`.
    pub template: Option<String>,
    /// Frontmatter keys to add, in order, when the template does not already set them.
    pub frontmatter: Vec<(String, String)>,
    /// A folder to put it in instead of Obsidian's new-note folder.
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Setting,
    Auto,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct RememberedChoice {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    exclusions: BTreeMap<String, Vec<String>>,
}

struct Current {
    enabled: bool,
    setting: String,
    root: Option<PathBuf>,
    network: bool,
    id: Option<String>,
    source: Option<Source>,
    obsidian: Arc<ObsidianSettings>,
    rules: Arc<scan::Rules>,
    worker: Option<watch::Worker>,
    checked: Option<Instant>,
    problem: Option<String>,
    other_vault: Option<PathBuf>,
}

#[derive(Default)]
struct Runtime {
    indexing: bool,
    last: Option<sync::Report>,
    last_full_at: Option<Instant>,
    error: Option<String>,
}

pub struct Vault {
    settings: Arc<Settings>,
    home: Option<PathBuf>,
    /// Dibs's own data directory, for what must outlive a cache purge (`notes_files`' map).
    data_dir: PathBuf,
    remembered_choice: Mutex<RememberedChoice>,
    index_path: PathBuf,
    index: Mutex<Option<Index>>,
    current: Mutex<Current>,
    runtime: Mutex<Runtime>,
    generation: AtomicU64,
    erased: AtomicBool,
    on_change: Mutex<Option<ChangeListener>>,
    in_flight: InFlight,
    folder_dialog: Mutex<Option<Arc<dyn crate::platform::FolderDialog>>>,
    opener: Arc<dyn Opener>,
    volume: Arc<dyn VaultVolume>,
    me: Weak<Vault>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Vault {
    /// Build the service. Does no I/O; [`Vault::start`] finds the vault and begins indexing.
    pub fn new(dirs: &Dirs, settings: Arc<Settings>, home: Option<PathBuf>, opener: Arc<dyn Opener>) -> Arc<Self> {
        Self::new_with_volume(dirs, settings, home, opener, Arc::new(SystemVaultVolume))
    }

    fn new_with_volume(
        dirs: &Dirs,
        settings: Arc<Settings>,
        home: Option<PathBuf>,
        opener: Arc<dyn Opener>,
        volume: Arc<dyn VaultVolume>,
    ) -> Arc<Self> {
        // An index from before it moved to the caches folder is not left behind.
        if dirs.data != dirs.cache {
            index::remove_files(&dirs.data.join(INDEX_FILE));
        }
        let erased = dirs.data.join(ERASED_MARKER).exists();
        let remembered_choice = Self::load_choice(&dirs.data);
        Arc::new_cyclic(|me| Self {
            settings,
            home,
            data_dir: dirs.data.clone(),
            remembered_choice: Mutex::new(remembered_choice),
            index_path: dirs.cache.join(INDEX_FILE),
            index: Mutex::new(None),
            current: Mutex::new(Current {
                enabled: false,
                setting: String::new(),
                root: None,
                network: false,
                id: None,
                source: None,
                obsidian: Arc::new(ObsidianSettings::default()),
                rules: Arc::new(scan::Rules::default()),
                worker: None,
                checked: None,
                problem: None,
                other_vault: None,
            }),
            runtime: Mutex::new(Runtime::default()),
            generation: AtomicU64::new(0),
            erased: AtomicBool::new(erased),
            on_change: Mutex::new(None),
            in_flight: InFlight::default(),
            folder_dialog: Mutex::new(None),
            opener,
            volume,
            me: me.clone(),
        })
    }

    /// The system folder chooser, for "Choose folder…" — macOS only.
    pub fn set_folder_dialog(&self, dialog: Arc<dyn crate::platform::FolderDialog>) {
        *lock(&self.folder_dialog) = Some(dialog);
    }

    pub fn folder_dialog(&self) -> Option<Arc<dyn crate::platform::FolderDialog>> {
        lock(&self.folder_dialog).clone()
    }

    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// Make this the service [`shared`] returns. Once per process.
    pub fn install(self: &Arc<Self>) {
        let _ = SHARED.set(self.clone());
    }

    /// Called with the new status whenever it changes — `lib.rs` emits `vault:changed`.
    pub fn on_change(&self, f: ChangeListener) {
        *lock(&self.on_change) = Some(f);
    }

    /// Find the vault and start indexing and watching it, on the worker thread.
    pub fn start(&self) {
        self.reconcile(true);
    }

    fn emit(&self) {
        let f = lock(&self.on_change).clone();
        if let Some(f) = f {
            f(self.status_now());
        }
    }

    fn expand(&self, raw: &str) -> PathBuf {
        let raw = raw.trim();
        match (raw.strip_prefix("~/"), &self.home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ if raw == "~" => self.home.clone().unwrap_or_else(|| PathBuf::from(raw)),
            _ => PathBuf::from(raw),
        }
    }

    fn obsidian_json(&self) -> String {
        self.home
            .as_deref()
            .and_then(|home| std::fs::read_to_string(config::obsidian_json_path(home)).ok())
            .unwrap_or_default()
    }

    /// Look again at which vault is wanted, and switch if it changed.
    fn reconcile(&self, force: bool) {
        let enabled = self.settings.get_bool(SETTING_ENABLED).unwrap_or(true);
        let setting = self.settings.get_str(SETTING_PATH).unwrap_or_default().trim().to_owned();
        let mut current = lock(&self.current);
        let recently = current.checked.is_some_and(|t| t.elapsed() < RECHECK);
        if !force && recently && current.enabled == enabled && current.setting == setting {
            return;
        }
        current.checked = Some(Instant::now());

        let json = self.obsidian_json();
        let mut other_vault = None;
        let (root, source, problem) = if !enabled {
            (None, None, None)
        } else if !setting.is_empty() {
            let root = self.expand(&setting);
            if root.is_dir() {
                (Some(root), Some(Source::Setting), None)
            } else {
                (None, None, Some("the folder in Settings › Obsidian does not exist".to_owned()))
            }
        } else {
            let newest = config::most_recent(&json, Path::is_dir);
            match self.remembered() {
                // Found automatically once, and kept: a vault Obsidian opened since is offered
                // (`other_vault`), not switched to.
                Some(kept) if kept.is_dir() => {
                    other_vault = newest.map(|v| v.root).filter(|n| !config::same_dir(n, &kept));
                    (Some(kept), Some(Source::Auto), None)
                }
                Some(kept) => (
                    None,
                    None,
                    Some(format!(
                        "the vault Dibs was using, {}, is not there — reconnect it, or choose another in Settings › Obsidian",
                        kept.display()
                    )),
                ),
                None => match newest {
                    Some(v) => {
                        self.remember(&v.root);
                        (Some(v.root), Some(Source::Auto), None)
                    }
                    None => (None, None, None),
                },
            }
        };
        current.other_vault = other_vault;

        let network = root.as_deref().is_some_and(|root| self.volume.is_network(root));
        let unchanged = current.root == root && current.enabled == enabled;
        let turned_off = !enabled;
        current.enabled = enabled;
        current.setting = setting;
        current.problem = problem;
        current.network = network;
        if unchanged {
            // `start` again, or a vault whose settings were re-read: keep the worker and ask it
            // for a pass. An erased index stays erased until `rebuild`.
            if force {
                if let Some(w) = &current.worker {
                    w.rescan();
                }
            }
            drop(current);
            if turned_off {
                self.drop_index();
            }
            return;
        }

        // A different vault (or none): stop the old worker before anything else can write.
        self.generation.fetch_add(1, Ordering::SeqCst);
        current.worker = None;
        current.id = root.as_deref().and_then(|r| config::id_for(&json, r));
        current.source = source;
        current.root = root.clone();
        let (obsidian, rules) = root
            .as_deref()
            .map(|root| self.read_obsidian(root))
            .unwrap_or_else(|| (ObsidianSettings::default(), scan::Rules::default()));
        current.rules = Arc::new(rules);
        current.obsidian = Arc::new(obsidian);
        {
            let mut rt = lock(&self.runtime);
            *rt = Runtime { indexing: root.is_some() && !self.erased.load(Ordering::SeqCst), ..Runtime::default() };
        }
        if let (Some(root), false) = (root, self.erased.load(Ordering::SeqCst)) {
            let generation = self.generation.load(Ordering::SeqCst);
            let me = self.me.clone();
            current.worker = Some(watch::Worker::spawn(
                root,
                Arc::new(move |job| {
                    if let Some(vault) = me.upgrade() {
                        vault.run_job(generation, job);
                    }
                }),
            ));
        }
        drop(current);
        // Off means the vault is not read — and the copy of it already made is not kept.
        if turned_off {
            self.drop_index();
        }
        self.emit();
    }

    /// Close the index and delete its files. Taken after `current` is let go, never under it.
    fn drop_index(&self) {
        *sync::lock(&self.index) = None;
        if self.index_path.exists() {
            index::remove_files(&self.index_path);
            tracing::info!("vault: index deleted, because Obsidian is turned off in Settings");
        }
    }

    fn load_choice(data_dir: &Path) -> RememberedChoice {
        let path = data_dir.join(CHOICE_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return RememberedChoice::default(),
            Err(error) => {
                tracing::warn!("vault: could not read the remembered vault choice: {error}");
                return RememberedChoice::default();
            }
        };
        match serde_json::from_str(&text) {
            Ok(choice) => choice,
            Err(error) => {
                tracing::warn!("vault: could not parse the remembered vault choice: {error}");
                RememberedChoice::default()
            }
        }
    }

    fn vault_key(root: &Path) -> String {
        root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().into_owned()
    }

    /// The vault found automatically before, if one was.
    fn remembered(&self) -> Option<PathBuf> {
        lock(&self.remembered_choice).path.as_deref().map(PathBuf::from)
    }

    fn saved_exclusions(&self, root: &Path) -> Option<Vec<config::IgnoreFilter>> {
        let key = Self::vault_key(root);
        let choice = lock(&self.remembered_choice);
        choice.exclusions.get(&key)?.iter().map(|raw| config::IgnoreFilter::parse(raw)).collect()
    }

    fn save_choice(&self, choice: &RememberedChoice) -> std::io::Result<()> {
        let body = serde_json::to_vec(choice).map_err(std::io::Error::other)?;
        #[cfg(unix)]
        return crate::private_files::write(&self.data_dir.join(CHOICE_FILE), &body);
        #[cfg(not(unix))]
        std::fs::write(self.data_dir.join(CHOICE_FILE), body)
    }

    fn remember(&self, root: &Path) {
        // One guard owns every read-modify-write of this file. A Settings worker and auto-detect
        // otherwise each write a stale snapshot and can erase the other's field (review 17).
        let mut choice = lock(&self.remembered_choice);
        choice.path = Some(root.to_string_lossy().into_owned());
        if let Err(error) = self.save_choice(&choice) {
            tracing::warn!("vault: could not remember which vault was found: {error}");
        }
    }

    fn remember_exclusions(&self, root: &Path, filters: &[config::IgnoreFilter]) -> std::io::Result<()> {
        let mut choice = lock(&self.remembered_choice);
        choice.exclusions.insert(
            Self::vault_key(root),
            filters.iter().map(config::IgnoreFilter::persisted).collect(),
        );
        self.save_choice(&choice)
    }

    fn read_obsidian(&self, root: &Path) -> (ObsidianSettings, scan::Rules) {
        let mut obsidian = ObsidianSettings::read(root);
        let rules = if !obsidian.ignore_filters_usable {
            scan::Rules::fail_closed()
        } else if obsidian.ignore_filters_read {
            if let Err(error) = self.remember_exclusions(root, &obsidian.ignore_filters) {
                obsidian.warnings.push(format!(
                    "Dibs could not save your excluded-files rules ({error}); if Obsidian settings become unavailable after Dibs relaunches, indexing will pause for safety"
                ));
            }
            scan::Rules::from_filters(obsidian.ignore_filters.clone())
        } else if let Some(filters) = self.saved_exclusions(root) {
            obsidian.ignore_filters = filters.clone();
            scan::Rules::from_filters(filters)
        } else {
            scan::Rules::fail_closed()
        };
        (obsidian, rules)
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation && !self.erased.load(Ordering::SeqCst)
    }

    /// One job from the worker thread.
    fn run_job(&self, generation: u64, job: watch::Job) {
        if !self.is_current(generation) {
            return;
        }
        if job == watch::Job::Settings {
            let root = lock(&self.current).root.clone();
            if let Some(root) = root {
                let (obsidian, rules) = self.read_obsidian(&root);
                let mut current = lock(&self.current);
                if current.root.as_deref() == Some(root.as_path()) {
                    current.rules = Arc::new(rules);
                    current.obsidian = Arc::new(obsidian);
                }
            }
        }
        let (root, rules) = {
            let current = lock(&self.current);
            (current.root.clone(), current.rules.clone())
        };
        let Some(root) = root else { return };
        let root_text = root.to_string_lossy().into_owned();

        // Open lazily, here on the worker: the first launch with a vault creates the file.
        // Asked under the index lock, which `erase_index` also takes, so an erase cannot fall
        // between the question and the file being created again.
        // The error is carried out of the block and reported after the guard is gone: `fail`
        // emits, and the status it emits locks the index again.
        let opened: Option<Result<(), String>> = {
            let mut ix = sync::lock(&self.index);
            if !self.is_current(generation) {
                None
            } else {
                let open = if ix.is_none() {
                    Index::open(&self.index_path).map(|index| *ix = Some(index)).map_err(|e| e.to_string())
                } else {
                    Ok(())
                };
                Some(open.and_then(|()| match ix.as_mut() {
                    Some(index) => index.set_root(&root_text).map(|_| ()).map_err(|e| e.to_string()),
                    None => Ok(()),
                }))
            }
        };
        match opened {
            None => return,
            Some(Err(message)) => {
                self.fail(message);
                return;
            }
            Some(Ok(())) => {}
        }

        let keep_going = || self.is_current(generation);
        let full = |vault: &Self| -> Result<sync::Report, IndexError> {
            let report = sync::full(&vault.index, &root, &rules, &keep_going)?;
            let mut rt = lock(&vault.runtime);
            rt.last_full_at = Some(Instant::now());
            Ok(report)
        };
        let result = match &job {
            watch::Job::Full | watch::Job::Settings => full(self),
            watch::Job::Paths(rels) => match sync::targeted(&self.index, &root, &rules, rels, &keep_going) {
                Ok(sync::Targeted::Done(report)) => Ok(report),
                Ok(sync::Targeted::NeedsFull) => full(self),
                Err(e) => Err(e),
            },
        };
        if !self.is_current(generation) {
            return;
        }
        let was_indexing;
        let changed;
        {
            let mut rt = lock(&self.runtime);
            was_indexing = rt.indexing;
            rt.indexing = false;
            match result {
                Ok(report) => {
                    // A targeted report names every refusal in that job. No problem means the
                    // path recovered; retaining the old error until a full pass made the row lie.
                    let next_error = report.problem();
                    changed = report.changed() || rt.error != next_error;
                    rt.error = next_error;
                    if matches!(job, watch::Job::Full | watch::Job::Settings) || rt.last.is_none() {
                        rt.last = Some(report);
                    }
                    if was_indexing {
                        tracing::info!(
                            "vault: indexed {} notes ({} new) in {} ms; {} conflict copies",
                            report.added + report.updated + report.unchanged,
                            report.added,
                            report.elapsed_ms,
                            report.conflicts
                        );
                    }
                }
                Err(e) => {
                    changed = true;
                    rt.error = Some(e.to_string());
                }
            }
        }
        if changed || was_indexing || job == watch::Job::Settings {
            self.emit();
        }
    }

    fn fail(&self, message: String) {
        tracing::warn!("vault: {message}");
        {
            let mut rt = lock(&self.runtime);
            rt.indexing = false;
            rt.error = Some(message);
        }
        self.emit();
    }

    /// What Settings and the badge show. Looks again at which vault is configured first.
    pub fn status(&self) -> VaultStatus {
        self.reconcile(false);
        self.status_now()
    }

    fn status_now(&self) -> VaultStatus {
        let (enabled, root, network, source, obsidian, paused, watching, problem, other_vault) = {
            let c = lock(&self.current);
            (
                c.enabled,
                c.root.clone(),
                c.network,
                c.source,
                c.obsidian.clone(),
                c.rules.paused(),
                c.worker.as_ref().is_some_and(|w| w.watching),
                c.problem.clone(),
                c.other_vault.clone(),
            )
        };
        let erased = self.erased.load(Ordering::SeqCst);
        let (counts, conflict_paths) = match sync::lock(&self.index).as_ref() {
            Some(ix) if root.is_some() && !erased => (
                ix.counts().unwrap_or_default(),
                ix.conflicts(20).unwrap_or_default(),
            ),
            _ => (index::Counts::default(), Vec::new()),
        };
        let rt = lock(&self.runtime);
        let state = if !enabled {
            "off"
        } else if root.is_none() {
            "none"
        } else if erased {
            "erased"
        } else if rt.error.is_some() {
            "error"
        } else if rt.indexing {
            "indexing"
        } else if paused {
            "error"
        } else {
            "ready"
        };
        let switch_note = other_vault.as_deref().map(|other| {
            let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!(
                "Obsidian has opened “{}” since; Dibs keeps using “{}” until you choose otherwise",
                name(other),
                root.as_deref().map(name).unwrap_or_default()
            )
        });
        let network_warning = network.then(|| NETWORK_APPEND_WARNING.to_owned());
        // Index state never disables appends. Keep the network warning beside an indexing error,
        // rather than letting that error hide the warning while writes still work (R10A-2).
        let primary = rt.error.clone().or(problem);
        let mut messages = Vec::new();
        // Exclusions remain privacy-bearing while an unrelated note or index error exists. Hiding
        // their last-good warning behind that error removes the only visible statement of scope.
        messages.extend([primary, switch_note, obsidian.warnings.first().cloned()].into_iter().flatten());
        messages.extend(network_warning);
        let message = messages.into_iter().reduce(|mut joined, next| {
            if !matches!(joined.chars().next_back(), Some('.' | '!' | '?')) {
                joined.push('.');
            }
            joined.push(' ');
            joined.push_str(&next);
            joined
        });
        VaultStatus {
            enabled,
            state: state.to_owned(),
            name: root.as_deref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned()),
            root: root.as_deref().map(|r| r.to_string_lossy().into_owned()),
            source: source.map(|s| match s {
                Source::Setting => "setting".to_owned(),
                Source::Auto => "auto".to_owned(),
            }),
            notes: counts.notes,
            conflicts: counts.conflicts,
            conflict_paths,
            too_large: rt.last.map_or(0, |r| r.too_large),
            last_scan_ms: rt.last.map(|r| r.elapsed_ms),
            watching,
            dataless: rt.last.map_or(0, |r| r.dataless),
            other_vault: other_vault.map(|p| p.to_string_lossy().into_owned()),
            use_markdown_links: obsidian.use_markdown_links,
            daily: root.as_deref().map(|r| daily_status(r, &obsidian)),
            message,
        }
    }

    /// The scope of a write started now, in the configured vault.
    pub fn scope(&self) -> Result<WriteScope, VaultError> {
        let (root, _, _) = self.writable()?;
        Ok(WriteScope::for_root(root))
    }

    /// The scope of a write the user started in the vault at `root` — what the sheet was
    /// opened on. Still a folder, and Obsidian still on; it need not still be the configured
    /// vault.
    pub fn scope_for(&self, root: &str) -> Result<WriteScope, VaultError> {
        self.writable()?;
        let root = PathBuf::from(root);
        if !root.is_dir() {
            return Err(VaultError::VaultGone);
        }
        Ok(WriteScope::for_root(root))
    }

    /// The vault a scope names, with its id and settings: the configured vault's when it is
    /// that one, else read afresh.
    fn in_scope(&self, scope: &WriteScope) -> Result<(PathBuf, String, Arc<ObsidianSettings>), VaultError> {
        let current = self.writable()?;
        if current.0 == scope.root {
            return Ok(current);
        }
        if !scope.root.is_dir() {
            return Err(VaultError::VaultGone);
        }
        let vault_ref = config::id_for(&self.obsidian_json(), &scope.root)
            .or_else(|| scope.root.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        Ok((scope.root.clone(), vault_ref, Arc::new(ObsidianSettings::read(&scope.root))))
    }

    /// Everything a caller needs to write, or why it cannot.
    fn writable(&self) -> Result<(PathBuf, String, Arc<ObsidianSettings>), VaultError> {
        self.reconcile(false);
        let c = lock(&self.current);
        if !c.enabled {
            return Err(VaultError::Off);
        }
        let root = c.root.clone().ok_or(VaultError::NoVault)?;
        let vault_ref = c
            .id
            .clone()
            .or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        Ok((root, vault_ref, c.obsidian.clone()))
    }

    /// Whether there is a vault to act on, without any I/O — for `applies_to`.
    pub fn is_available(&self) -> bool {
        let c = lock(&self.current);
        c.enabled && c.root.is_some()
    }

    /// The root as a permission scope, for the `obsidian.*` verbs' grant.
    pub fn root_grant(&self) -> Option<crate::contracts::Permission> {
        let c = lock(&self.current);
        c.root
            .as_deref()
            .filter(|_| c.enabled)
            .map(|r| crate::contracts::Permission::Fs(r.to_string_lossy().into_owned()))
    }

    fn searchable(&self) -> Result<(), VaultError> {
        self.reconcile(false);
        let c = lock(&self.current);
        if !c.enabled {
            return Err(VaultError::Off);
        }
        if c.root.is_none() {
            return Err(VaultError::NoVault);
        }
        if self.erased.load(Ordering::SeqCst) {
            return Err(VaultError::Erased);
        }
        // No OS watch: a search is the moment to notice what changed, at most once a minute.
        if let Some(worker) = c.worker.as_ref().filter(|w| !w.watching) {
            let stale = lock(&self.runtime).last_full_at.is_none_or(|t| t.elapsed() > UNWATCHED_RESCAN);
            if stale {
                worker.rescan();
            }
        }
        Ok(())
    }

    /// Notes matching `query`, best first. An empty query is the most recently edited notes.
    /// No vault, or Obsidian off, is an empty answer rather than an error: the field searches
    /// the vault on every keystroke and has nothing to say about its absence.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<VaultHit>, VaultError> {
        if self.searchable().is_err() {
            return Ok(Vec::new());
        }
        let rules = lock(&self.current).rules.clone();
        let guard = sync::lock(&self.index);
        let Some(ix) = guard.as_ref() else { return Ok(Vec::new()) };
        let mut hits = if query.trim().is_empty() { ix.recent(limit)? } else { ix.search(query, limit)? };
        // A Settings job installs its rules before it updates the index. Filtering the cache
        // at the read boundary keeps old rows private during that pass and after interrupted runs.
        hits.retain(|hit| !rules.excludes(&hit.path));
        if let Ok(id) = self.ask_id() {
            for hit in &mut hits {
                hit.vault_id = Some(id.clone());
            }
        }
        Ok(hits)
    }

    /// A link to a note as the user's settings write one.
    pub fn link(&self, rel: &str, heading: Option<&str>) -> Result<String, VaultError> {
        let (root, _, obsidian) = self.writable()?;
        let target = write::Target::resolve(&root, rel)?;
        let title = target.rel.rsplit('/').next().unwrap_or(&target.rel).trim_end_matches(".md").to_owned();
        let unique = sync::lock(&self.index)
            .as_ref()
            .and_then(|ix| ix.title_count(&title).ok())
            .is_none_or(|n| n <= 1);
        Ok(links::note_link(&target.rel, heading, obsidian.use_markdown_links, obsidian.link_format, unique))
    }

    /// Open a note in Obsidian; if no application takes `obsidian://`, the file itself.
    pub fn open_note(&self, rel: &str) -> Result<(), VaultError> {
        let (root, vault_ref, _) = self.writable()?;
        let target = write::Target::resolve(&root, rel)?;
        if !target.exists() {
            return Err(write::WriteError::Missing.into());
        }
        let uri = links::open_uri(&vault_ref, &target.rel);
        match self.opener.open(&uri, false) {
            Ok(()) => Ok(()),
            Err(_) => self
                .opener
                .open(&target.path.to_string_lossy(), false)
                .map_err(|e| VaultError::Open(e.to_string())),
        }
    }

    /// Append `text` to today's note or to an existing note. This is one `O_APPEND` write and
    /// never rewrites bytes another application may have open.
    pub fn append(&self, scope: &WriteScope, target: AppendTarget, text: &str) -> Result<VaultWrite, VaultError> {
        let (root, vault_ref, obsidian) = self.in_scope(scope)?;
        let now = moment::LocalTime::now();
        let rel = match &target {
            AppendTarget::Today => daily::today_rel(&obsidian.daily, &now).map_err(daily::DailyError::from)?,
            AppendTarget::Note { path } => write::Target::resolve(&root, path)?.rel,
        };
        // Held across the whole write, the Templater wait included.
        let _claim = self.in_flight.claim(&root, &rel)?;
        scope.allow(&write::Target::resolve(&root, &rel)?)?;
        let (note, created) = match &target {
            AppendTarget::Today => {
                let opener = self.opener.clone();
                let today = daily::Today { root: &root, settings: &obsidian, now, wall: std::time::SystemTime::now() };
                daily::ensure_today(&today, &vault_ref, &|uri, background| opener.open(uri, background), daily::HANDOFF_WAIT)?
            }
            AppendTarget::Note { .. } => (write::Target::resolve(&root, &rel)?, false),
        };
        scope.allow(&note)?;
        write::append(&note, text, &write::Hooks::default())?;
        self.touched(&root, &note.rel);
        Ok(written(&note.rel, created))
    }

    /// Create a note — from a clip or an Ask answer — never overwriting one.
    pub fn create_note(&self, scope: &WriteScope, new: NewNote) -> Result<VaultWrite, VaultError> {
        let (root, _, obsidian) = self.in_scope(scope)?;
        let stem = write::file_stem(&new.title);
        let folder = new.folder.clone().or(match &obsidian.new_file_location {
            NewFileLocation::Folder(f) => Some(f.clone()),
            NewFileLocation::Root => None,
        });
        let rel = match folder.as_deref().map(|f| f.trim_matches('/')).filter(|f| !f.is_empty()) {
            Some(f) => format!("{f}/{stem}.md"),
            None => format!("{stem}.md"),
        };
        let template = match new.template.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(t) => {
                let text = daily::read_template(&root, t)?;
                if daily::is_templater(&text) {
                    return Err(VaultError::TemplaterTemplate(t.to_owned()));
                }
                daily::fill(&text, &stem, &moment::LocalTime::now(), &obsidian.templates)
            }
            None => String::new(),
        };
        let mut contents = with_frontmatter(&template, &new.frontmatter);
        let body = new.body.trim_end_matches(['\n', '\r']);
        // A note that would start with the clip's own `---` gets a blank line first, or
        // Obsidian would read the clip as the note's frontmatter.
        if contents.is_empty() && body.starts_with("---") {
            contents.push('\n');
        }
        if !body.is_empty() {
            if !contents.is_empty() && !contents.ends_with("\n\n") {
                contents.push_str(if contents.ends_with('\n') { "\n" } else { "\n\n" });
            }
            contents.push_str(body);
            contents.push('\n');
        }
        // Templater set to run new files: a `<%` here — in a clip, an answer, a URL — would be
        // run as code with the user's permissions the moment the note appeared.
        if obsidian.templater.runs_on_create() && contents.contains("<%") {
            return Err(daily::DailyError::TemplaterWouldRun.into());
        }
        let _claim = self.in_flight.claim(&root, &rel)?;
        scope.allow(&write::Target::resolve(&root, &rel)?)?;
        let done = write::create_numbered(&root, &rel, &contents)?;
        self.touched(&root, &done.rel);
        Ok(written(&done.rel, true))
    }

    /// The templates in the core Templates plugin's folder.
    pub fn templates(&self) -> Result<Vec<VaultTemplate>, VaultError> {
        let (root, _, obsidian) = self.writable()?;
        let Some(folder) = obsidian.templates.folder.as_deref() else { return Ok(Vec::new()) };
        let dir = scan::absolute(&root, folder);
        let mut out = Vec::new();
        let walker = walkdir::WalkDir::new(&dir)
            .max_depth(4)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.'));
        for walked in walker {
            let entry = match walked {
                Ok(entry) => entry,
                Err(error) => {
                    let path = error
                        .path()
                        .and_then(|path| scan::relative(&root, path))
                        .unwrap_or_else(|| folder.to_owned());
                    let name = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".md").to_owned();
                    out.push(VaultTemplate {
                        name,
                        templater: true,
                        problem: Some(format!("Dibs could not inspect this template ({error})")),
                        path,
                    });
                    continue;
                }
            };
            if !(entry.file_type().is_file() || entry.file_type().is_symlink()) {
                continue;
            }
            let Some(rel) = scan::relative(&root, entry.path()) else { continue };
            if !scan::is_markdown(&rel) {
                continue;
            }
            let name = rel.rsplit('/').next().unwrap_or(&rel).trim_end_matches(".md").to_owned();
            let read = write::Target::resolve(&root, &rel).and_then(|target| target.read_bounded(scan::MAX_NOTE_BYTES));
            let (templater, problem) = match read {
                Ok(bytes) => {
                    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]);
                    (daily::is_templater(&head), None)
                }
                Err(error) => (
                    true,
                    Some(format!("Dibs could not read this template ({error})")),
                ),
            };
            out.push(VaultTemplate { name, templater, problem, path: rel });
        }
        out.sort_by_key(|t| t.name.to_lowercase());
        Ok(out)
    }

    /// Tell the index about a note just written — when it is in the vault being indexed.
    fn touched(&self, root: &Path, rel: &str) {
        let current = lock(&self.current);
        if current.root.as_deref() != Some(root) {
            return;
        }
        if let Some(w) = current.worker.as_ref() {
            w.touched(vec![rel.to_owned()]);
        }
    }

    /// Delete the index and stop indexing for the rest of the session. "Erase everything now"
    /// promises the history is gone; the vault's copy goes with it.
    pub fn erase_index(&self) {
        self.forget_index(true);
    }

    /// Delete the index; with `remember`, also stop indexing until the user rebuilds it, across
    /// relaunches ([`ERASED_MARKER`]).
    fn forget_index(&self, remember: bool) {
        if remember {
            self.erased.store(true, Ordering::SeqCst);
            // Remembered: an erase that a relaunch quietly undid would not be an erase.
            let _ = std::fs::write(self.data_dir.join(ERASED_MARKER), b"");
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        lock(&self.current).worker = None;
        *sync::lock(&self.index) = None;
        index::remove_files(&self.index_path);
        *lock(&self.runtime) = Runtime::default();
        // Not indexed again in this process either way: the erases that do not remember are the
        // history's own — on the way out, or before this service started — and the next launch
        // indexes the vault afresh.
        tracing::info!("vault: index erased");
        self.emit();
    }

    /// Build the index again after an erase, or from scratch.
    pub fn rebuild(&self) {
        let was_erased = self.erased.swap(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(self.data_dir.join(ERASED_MARKER));
        if !was_erased {
            // From scratch: empty the index, then a full pass refills it.
            self.generation.fetch_add(1, Ordering::SeqCst);
            lock(&self.current).worker = None;
            *sync::lock(&self.index) = None;
            index::remove_files(&self.index_path);
        }
        lock(&self.current).root = None;
        self.reconcile(true);
    }

    /// Whether the index file exists — for tests and Settings.
    pub fn index_exists(&self) -> bool {
        self.index_path.exists()
    }

    /// A vault that is "there" and does nothing — no folder, no index, no thread — for the
    /// action catalogue fixture, which asks the `obsidian.*` verbs what they apply to.
    #[cfg(test)]
    pub fn fixture() -> Arc<Self> {
        struct Never;
        impl Opener for Never {
            fn open(&self, _: &str, _: bool) -> std::io::Result<()> {
                Err(std::io::Error::other("a fixture opens nothing"))
            }
        }
        let nowhere = std::env::temp_dir().join("dibs-vault-fixture-is-never-created");
        let vault = Self::new(&Dirs::in_one(&nowhere), Arc::new(Settings::load(&nowhere)), None, Arc::new(Never));
        {
            let mut c = lock(&vault.current);
            c.enabled = true;
            c.root = Some(nowhere.join("vault"));
        }
        vault
    }
}

/// A folder the user chose, if it is a vault: it holds `.obsidian/`, and it is not the home
/// folder or the disk's root — a vault "chosen" there would index everything the user owns.
pub fn vault_folder(chosen: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    let folder = chosen.canonicalize().map_err(|_| "that folder is not there".to_owned())?;
    let home = home.and_then(|h| h.canonicalize().ok());
    if folder.parent().is_none() || home.as_deref() == Some(folder.as_path()) {
        return Err("choose the vault's own folder, not your home folder or the disk".to_owned());
    }
    if !folder.join(".obsidian").is_dir() {
        return Err("that folder is not an Obsidian vault — a vault has a .obsidian folder inside it".to_owned());
    }
    Ok(folder)
}

fn written(rel: &str, created: bool) -> VaultWrite {
    VaultWrite {
        path: rel.to_owned(),
        title: rel.rsplit('/').next().unwrap_or(rel).trim_end_matches(".md").to_owned(),
        created,
    }
}

/// A YAML string, double-quoted.
fn yaml_string(s: &str) -> String {
    let escaped: String = s
        .chars()
        .map(|c| match c {
            '\\' => "\\\\".to_owned(),
            '"' => "\\\"".to_owned(),
            '\n' | '\r' => " ".to_owned(),
            c => c.to_string(),
        })
        .collect();
    format!("\"{escaped}\"")
}

/// `text` with `pairs` in its frontmatter: added to the template's own block when it has one
/// (a key it already sets is left as the template set it), or as a new block on top.
pub fn with_frontmatter(text: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return text.to_owned();
    }
    let (fm, body) = parse::split_frontmatter(text);
    let existing: Vec<&str> = fm.map(|f| f.lines().filter_map(|l| l.split_once(':').map(|(k, _)| k.trim())).collect()).unwrap_or_default();
    let mut added = String::new();
    for (k, v) in pairs {
        if !existing.contains(&k.as_str()) {
            added.push_str(&format!("{k}: {}\n", yaml_string(v)));
        }
    }
    match fm {
        Some(fm) => {
            let fm = if fm.is_empty() || fm.ends_with('\n') { fm.to_owned() } else { format!("{fm}\n") };
            format!("---\n{fm}{added}---\n{body}")
        }
        None => format!("---\n{added}---\n{text}"),
    }
}

fn daily_template_status(read: Result<String, daily::DailyError>) -> (bool, Option<String>) {
    match read {
        Ok(text) => (daily::is_templater(&text), None),
        // The command that creates today's note uses the user-named reader and may download this
        // exact template. A background refusal therefore describes availability now, not a broken
        // action (review 17 R17A-9).
        Err(daily::DailyError::TemplateNotDownloaded { .. }) => (false, None),
        Err(error) => (false, Some(error.to_string())),
    }
}

fn daily_status(root: &Path, obsidian: &ObsidianSettings) -> VaultDaily {
    let cfg = &obsidian.daily;
    let (path, problem) = match daily::today_rel(cfg, &moment::LocalTime::now()) {
        Ok(rel) => (Some(rel), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let (uses_templater, template_problem) = match cfg.template.as_deref() {
        Some(template) => daily_template_status(daily::read_template_in_background(root, template)),
        None => (false, None),
    };
    let uses_templater = uses_templater && obsidian.templater.enabled;
    let problem = problem.or(template_problem).or_else(|| {
        (uses_templater && !cfg.hand_off).then(|| {
            if cfg.source == "Periodic Notes" { daily::DailyError::PeriodicTemplater } else { daily::DailyError::CannotHandOff }.to_string()
        })
    });
    VaultDaily {
        exists: path.as_deref().is_some_and(|p| scan::absolute(root, p).is_file()),
        path,
        folder: cfg.folder.clone(),
        format: cfg.format.clone(),
        source: cfg.source.to_owned(),
        template: cfg.template.clone(),
        uses_templater,
        problem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct FakeOpener(Mutex<Vec<String>>, bool);
    impl Opener for FakeOpener {
        fn open(&self, target: &str, background: bool) -> std::io::Result<()> {
            assert!(!background, "a note the user asked to open comes to the front");
            lock(&self.0).push(target.to_owned());
            if self.1 || !target.starts_with("obsidian://") {
                Ok(())
            } else {
                Err(std::io::Error::other("no handler"))
            }
        }
    }

    struct FakeVolume(bool);
    impl VaultVolume for FakeVolume {
        fn is_network(&self, _root: &Path) -> bool {
            self.0
        }
    }

    struct Fixture {
        _data: tempfile::TempDir,
        home: tempfile::TempDir,
        vault: Arc<Vault>,
        opener: Arc<FakeOpener>,
    }

    impl Fixture {
        fn root(&self) -> PathBuf {
            self.home.path().join("src/obsidianvault")
        }
    }

    fn fixture(obsidian_installed: bool) -> Fixture {
        fixture_with_volume(obsidian_installed, Arc::new(FakeVolume(false)))
    }

    fn fixture_with_volume(obsidian_installed: bool, volume: Arc<dyn VaultVolume>) -> Fixture {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("src/obsidianvault");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::create_dir_all(root.join("Daily")).unwrap();
        fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        fs::write(root.join(".obsidian/daily-notes.json"), r#"{"folder":"Daily","format":"YYYY-MM-DD"}"#).unwrap();
        fs::write(root.join("Welcome.md"), "# Welcome\nThis vault holds the lighthouse plan.\n").unwrap();
        fs::write(root.join("Welcome.sync-conflict-20261027-101500-ABCDEFG.md"), "old lighthouse").unwrap();
        let json_dir = home.path().join("Library/Application Support/obsidian");
        fs::create_dir_all(&json_dir).unwrap();
        fs::write(
            json_dir.join("obsidian.json"),
            format!(r#"{{"vaults":{{"abc123":{{"path":"{}","ts":1793059200000,"open":true}}}}}}"#, root.display()),
        )
        .unwrap();
        let settings = Arc::new(Settings::load(data.path()));
        let opener = Arc::new(FakeOpener(Mutex::new(Vec::new()), obsidian_installed));
        let vault = Vault::new_with_volume(
            &Dirs { data: data.path().to_path_buf(), cache: data.path().join("Caches") },
            settings,
            Some(home.path().to_path_buf()),
            opener.clone(),
            volume,
        );
        Fixture { _data: data, home, vault, opener }
    }

    fn wait_ready(v: &Vault) -> VaultStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let s = v.status();
            if s.state == "ready" || s.state == "error" || Instant::now() > deadline {
                return s;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn the_vault_is_found_indexed_and_its_conflicts_counted_not_listed_as_notes() {
        let f = fixture(true);
        f.vault.start();
        let s = wait_ready(&f.vault);
        assert_eq!(s.state, "ready", "{s:?}");
        assert_eq!(s.source.as_deref(), Some("auto"));
        assert_eq!(s.name.as_deref(), Some("obsidianvault"));
        assert_eq!((s.notes, s.conflicts), (1, 1));
        assert_eq!(s.conflict_paths, vec!["Welcome.sync-conflict-20261027-101500-ABCDEFG.md"]);
        let hits = f.vault.search("lighthouse", 10).unwrap();
        assert_eq!(hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), vec!["Welcome.md"]);
        assert!(f.vault.index_exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_vault_reader_refusal_is_named_in_status_instead_of_looking_ready() {
        // Review 16: a note that becomes unreadable after the walk must keep its old index entry
        // and make the scan visibly incomplete; dropping it through `Option` looked like success.
        use std::os::unix::fs::PermissionsExt;

        let f = fixture(true);
        let refused = f.root().join("Refused.md");
        fs::write(&refused, "not readable during this scan").unwrap();
        fs::set_permissions(&refused, fs::Permissions::from_mode(0o000)).unwrap();
        f.vault.start();
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            let status = f.vault.status();
            if status.state == "ready" || status.state == "error" || Instant::now() > deadline {
                break status;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        fs::set_permissions(&refused, fs::Permissions::from_mode(0o600)).unwrap();

        assert_eq!(status.state, "error", "{status:?}");
        assert!(status.message.as_deref().is_some_and(|message| message.contains("could not read 1 vault note safely")), "{status:?}");
        assert_eq!(status.notes, 1, "the stable Welcome note remains indexed");
    }

    #[test]
    fn a_daily_template_reader_refusal_is_the_daily_status_problem() {
        // Review 16: Settings must not say a refused background template is simply not a
        // Templater template; the refusal is the fact the user can act on.
        let root = tempfile::tempdir().unwrap();
        let mut obsidian = ObsidianSettings::default();
        obsidian.daily.template = Some("Templates/Missing".into());

        let status = daily_status(root.path(), &obsidian);

        assert!(status.problem.as_deref().is_some_and(|problem| problem.contains("could not be read")), "{status:?}");
    }

    #[test]
    fn an_evicted_daily_template_is_not_a_problem_before_the_user_names_it() {
        // Review 17: Settings is a background read and must not download an iCloud template. The
        // create command is user-named and will materialise it, so the row must not say the action
        // is broken merely because the background status could not inspect it.
        let (uses_templater, problem) = daily_template_status(Err(daily::DailyError::TemplateNotDownloaded {
            name: "Templates/Daily".into(),
        }));

        assert!(!uses_templater);
        assert_eq!(problem, None);
    }

    #[test]
    fn unreadable_config_without_saved_exclusions_indexes_nothing_and_pauses_search() {
        // Review 16: an incomplete first read must not turn a missing exclusion list into
        // permission to copy every note into the local index.
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/app.json"), "{\"userIgnoreFilters\": [").unwrap();
        fs::write(f.root().join("Private.md"), "amber-private passage").unwrap();

        f.vault.start();
        let status = wait_ready(&f.vault);

        assert_eq!(status.state, "error", "paused indexing must not report ready: {status:?}");
        assert_eq!(status.notes, 0, "an unknown exclusion list means no note is safe to index");
        assert!(status.message.as_deref().is_some_and(|message| message.contains("could not read your Obsidian settings")));
        assert!(lock(&f.vault.current).rules.excludes("Welcome.md"), "the live rules must fail closed");
        assert!(!sync::lock(&f.vault.index).as_ref().unwrap().contains("Private.md").unwrap());
    }

    #[test]
    fn an_unreadable_non_app_config_does_not_claim_exclusions_changed() {
        // Review 17: only app.json carries excluded files. A daily-notes failure that says Dibs
        // kept or paused exclusions makes the row describe a privacy event that did not happen.
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/app.json"), r#"{"userIgnoreFilters":[]}"#).unwrap();
        fs::write(f.root().join(".obsidian/daily-notes.json"), "{").unwrap();

        f.vault.start();
        let status = wait_ready(&f.vault);

        let message = status.message.expect("the malformed daily settings are visible");
        assert!(message.contains("daily-notes.json"), "{message}");
        assert!(!message.contains("excluded-files rules"), "{message}");
    }

    #[test]
    fn unreadable_config_keeps_and_persists_the_last_good_exclusions() {
        // Review 16: a transient Obsidian save must leave the previous privacy boundary in
        // force through the Settings job and a relaunch, rather than installing an empty list.
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/app.json"), r#"{"userIgnoreFilters":["Private/"]}"#).unwrap();
        fs::create_dir_all(f.root().join("Private")).unwrap();
        fs::write(f.root().join("Private/secret.md"), "amber-private passage").unwrap();
        f.vault.start();
        assert_eq!(wait_ready(&f.vault).notes, 1);
        lock(&f.vault.current).worker = None;

        fs::write(f.root().join(".obsidian/app.json"), "{\"userIgnoreFilters\": [").unwrap();
        let generation = f.vault.generation.load(Ordering::SeqCst);
        f.vault.run_job(generation, watch::Job::Settings);

        let status = f.vault.status_now();
        assert_eq!(status.notes, 1, "the excluded note must stay outside the live index");
        assert!(status.message.as_deref().is_some_and(|message| message.contains("could not read your Obsidian settings")));
        assert!(lock(&f.vault.current).rules.excludes("Private/secret.md"));
        assert!(!sync::lock(&f.vault.index).as_ref().unwrap().contains("Private/secret.md").unwrap());

        let Fixture { _data, home, vault, opener } = f;
        let dirs = Dirs { data: _data.path().to_path_buf(), cache: _data.path().join("Caches") };
        let settings = vault.settings.clone();
        drop(vault);
        let relaunched = Vault::new(&dirs, settings, Some(home.path().to_path_buf()), opener);
        relaunched.start();
        let status = wait_ready(&relaunched);
        assert_eq!(status.notes, 1, "the saved exclusions must survive an unreadable launch");
        assert!(lock(&relaunched.current).rules.excludes("Private/secret.md"));
    }

    #[test]
    fn installed_exclusions_filter_rows_before_the_index_pass_finishes() {
        // Review 17: Settings installs new rules before the full pass updates old index rows. The
        // read boundary must enforce that privacy change during the gap for local results.
        let f = fixture(true);
        fs::create_dir_all(f.root().join("Private")).unwrap();
        fs::write(f.root().join("Private/secret.md"), "amber-private passage").unwrap();
        f.vault.start();
        assert_eq!(wait_ready(&f.vault).notes, 2);
        lock(&f.vault.current).worker = None;
        assert!(sync::lock(&f.vault.index).as_ref().unwrap().contains("Private/secret.md").unwrap());
        assert!(!f.vault.search("amber-private", 10).unwrap().is_empty());

        fs::write(f.root().join(".obsidian/app.json"), r#"{"userIgnoreFilters":["Private/"]}"#).unwrap();
        let (obsidian, rules) = f.vault.read_obsidian(&f.root());
        let mut current = lock(&f.vault.current);
        current.obsidian = Arc::new(obsidian);
        current.rules = Arc::new(rules);
        drop(current);

        assert!(sync::lock(&f.vault.index).as_ref().unwrap().contains("Private/secret.md").unwrap(), "the premise: no index pass ran");
        assert!(f.vault.search("amber-private", 10).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_obsidian_directory_keeps_the_last_good_exclusions() {
        // The directory-symlink preflight is distinct from a dangling app.json. A shared settings
        // folder on an absent volume is unreadable config, never a vault with no settings.
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/app.json"), r#"{"userIgnoreFilters":["Private/"]}"#).unwrap();
        fs::create_dir_all(f.root().join("Private")).unwrap();
        fs::write(f.root().join("Private/secret.md"), "amber-private passage").unwrap();
        f.vault.start();
        assert_eq!(wait_ready(&f.vault).notes, 1);
        lock(&f.vault.current).worker = None;

        fs::rename(f.root().join(".obsidian"), f.root().join(".obsidian-saved")).unwrap();
        std::os::unix::fs::symlink(f.root().join("detached-settings"), f.root().join(".obsidian")).unwrap();
        let generation = f.vault.generation.load(Ordering::SeqCst);
        f.vault.run_job(generation, watch::Job::Settings);

        let status = f.vault.status_now();
        assert_eq!(status.notes, 1, "{status:?}");
        assert!(status.message.as_deref().is_some_and(|message| message.contains("(.obsidian:")), "{status:?}");
        assert!(lock(&f.vault.current).rules.excludes("Private/secret.md"));
    }

    #[test]
    fn last_good_exclusions_are_saved_per_vault_without_losing_the_choice() {
        // Review 17: Settings jobs for different vaults can finish in either order. One shared
        // read-modify-write slot let the later job replace the other vault's privacy boundary,
        // and a concurrent remembered-path write could lose either field.
        let f = fixture(true);
        let first = f.root();
        let second = f.home.path().join("Second vault");
        fs::create_dir_all(second.join(".obsidian")).unwrap();
        let first_filters = vec![config::IgnoreFilter::parse("Private/").unwrap()];
        let second_filters = vec![config::IgnoreFilter::parse("Journal/").unwrap()];

        f.vault.remember(&first);
        f.vault.remember_exclusions(&first, &first_filters).unwrap();
        f.vault.remember_exclusions(&second, &second_filters).unwrap();

        let dirs = Dirs { data: f._data.path().to_path_buf(), cache: f._data.path().join("Other caches") };
        let reloaded = Vault::new(&dirs, f.vault.settings.clone(), Some(f.home.path().to_path_buf()), f.opener.clone());
        assert_eq!(reloaded.remembered(), Some(first));
        assert!(reloaded
            .saved_exclusions(&f.root())
            .is_some_and(|filters| scan::Rules::from_filters(filters).excludes("Private/note.md")));
        assert!(reloaded
            .saved_exclusions(&second)
            .is_some_and(|filters| scan::Rules::from_filters(filters).excludes("Journal/note.md")));
    }

    #[test]
    fn an_unevaluable_exclusion_pattern_pauses_search_and_names_it() {
        // Review 17: Obsidian accepts JavaScript lookaround that Rust's regex engine does not.
        // Dropping that one entry would expose precisely the notes the user meant it to hide.
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/app.json"), r#"{"userIgnoreFilters":[]}"#).unwrap();
        fs::write(f.root().join("Private.md"), "amber-private passage").unwrap();
        f.vault.start();
        assert_eq!(wait_ready(&f.vault).notes, 2);
        lock(&f.vault.current).worker = None;

        let pattern = "/^(?!Public).*/";
        fs::write(
            f.root().join(".obsidian/app.json"),
            format!(r#"{{"userIgnoreFilters":["{pattern}"]}}"#),
        )
        .unwrap();
        let generation = f.vault.generation.load(Ordering::SeqCst);
        f.vault.run_job(generation, watch::Job::Settings);

        let status = f.vault.status_now();
        assert_eq!(status.notes, 0, "vault search did not pause: {status:?}");
        assert!(status.message.as_deref().is_some_and(|message| message.contains(pattern)), "{status:?}");
        assert!(lock(&f.vault.current).rules.excludes("Welcome.md"));
        assert!(!sync::lock(&f.vault.index).as_ref().unwrap().contains("Private.md").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_or_dangling_app_json_keeps_the_live_index_and_saved_privacy_boundary() {
        // Review 17: a sync client replaces app.json by removing the old name before installing
        // the new one, and a shared-config symlink can lose its target while its volume is away.
        // Both names are inside an existing .obsidian, so neither is permission to index notes the
        // last complete settings read excluded.
        for dangling in [false, true] {
            let f = fixture(true);
            let app = f.root().join(".obsidian/app.json");
            fs::write(&app, r#"{"userIgnoreFilters":["Private/"]}"#).unwrap();
            fs::create_dir_all(f.root().join("Private")).unwrap();
            fs::write(f.root().join("Private/secret.md"), "amber-private passage").unwrap();
            f.vault.start();
            assert_eq!(wait_ready(&f.vault).notes, 1);
            lock(&f.vault.current).worker = None;

            fs::remove_file(&app).unwrap();
            if dangling {
                std::os::unix::fs::symlink(f.root().join("detached/app.json"), &app).unwrap();
            }
            let generation = f.vault.generation.load(Ordering::SeqCst);
            f.vault.run_job(generation, watch::Job::Settings);

            let status = f.vault.status_now();
            assert_eq!(status.notes, 1, "case dangling={dangling}: {status:?}");
            assert!(status.message.as_deref().is_some_and(|message| message.contains("could not read your Obsidian settings")));
            assert!(lock(&f.vault.current).rules.excludes("Private/secret.md"), "the live rules changed for dangling={dangling}");
            assert!(!sync::lock(&f.vault.index).as_ref().unwrap().contains("Private/secret.md").unwrap());
            assert!(
                f.vault
                    .saved_exclusions(&f.root())
                    .is_some_and(|filters| scan::Rules::from_filters(filters).excludes("Private/secret.md")),
                "the last complete settings read was overwritten for dangling={dangling}"
            );
        }
    }

    #[test]
    fn a_nonlocal_vault_names_what_macos_detected_and_the_append_risk() {
        let f = fixture_with_volume(true, Arc::new(FakeVolume(true)));
        f.vault.start();

        let status = wait_ready(&f.vault);

        assert_eq!(
            status.message.as_deref(),
            Some(
                "This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB and NFS, can place an append at a cached end while another computer saves. \
Dibs does not lock notes. If more than one computer can edit this vault, use only one at a time."
            ),
            "the warning must name the nonlocal detector and condition its multi-computer advice",
        );
    }

    #[test]
    fn a_network_vault_keeps_its_append_warning_when_indexing_fails() {
        let f = fixture_with_volume(true, Arc::new(FakeVolume(true)));
        f.vault.start();
        wait_ready(&f.vault);
        lock(&f.vault.runtime).error = Some("the index could not be read".into());

        let status = f.vault.status_now();

        assert_eq!(status.state, "error");
        assert_eq!(
            status.message.as_deref(),
            Some(
                "the index could not be read. This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB and NFS, can place an append at a cached end while another computer saves. \
Dibs does not lock notes. If more than one computer can edit this vault, use only one at a time."
            ),
            "the independent append warning must begin a new sentence rather than read as the indexing error's cause",
        );
    }

    #[test]
    fn a_recovered_path_clears_the_old_error() {
        // Review 17: a note that reads successfully on its next Paths job has recovered. Its old
        // error must not live until a full rescan.
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        lock(&f.vault.current).worker = None;
        lock(&f.vault.runtime).error = Some("Welcome could not be read".into());
        let generation = f.vault.generation.load(Ordering::SeqCst);

        f.vault.run_job(generation, watch::Job::Paths(vec!["Welcome.md".into()]));

        let recovered = f.vault.status_now();
        assert_eq!(recovered.state, "ready", "{recovered:?}");
        assert!(!recovered.message.as_deref().is_some_and(|message| message.contains("could not be read")));
    }

    #[test]
    fn config_warnings_survive_other_indexing_errors() {
        // The last-good exclusion boundary remains relevant while a different note or the index
        // has failed, so that failure cannot hide the only visible statement of search scope.
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let mut obsidian = (*lock(&f.vault.current).obsidian).clone();
        obsidian.warnings.push("Dibs could not read app.json; the last excluded-files rules remain".into());
        lock(&f.vault.current).obsidian = Arc::new(obsidian);
        lock(&f.vault.runtime).error = Some("one vault note is unreadable".into());

        let failed = f.vault.status_now();

        let message = failed.message.expect("both visible problems");
        assert!(message.contains("one vault note is unreadable"), "{message}");
        assert!(message.contains("last excluded-files rules remain"), "{message}");
    }

    #[test]
    fn open_uses_the_vault_id_and_falls_back_to_the_file() {
        let f = fixture(false);
        f.vault.start();
        wait_ready(&f.vault);
        f.vault.open_note("Welcome.md").unwrap();
        let asked = lock(&f.opener.0).clone();
        assert_eq!(asked[0], "obsidian://open?vault=abc123&file=Welcome");
        assert_eq!(asked[1], f.root().join("Welcome.md").to_string_lossy());
        assert!(f.vault.open_note("../etc/passwd.md").is_err());
    }

    #[test]
    fn append_to_today_creates_it_and_later_writes_go_at_the_end() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let w = f.vault.append(&f.vault.scope().unwrap(), AppendTarget::Today, "copied text").unwrap();
        assert!(w.created);
        assert!(w.path.starts_with("Daily/"));
        let text = fs::read_to_string(scan::absolute(&f.root(), &w.path)).unwrap();
        assert_eq!(text, "copied text\n");
        let w2 = f.vault.append(&f.vault.scope().unwrap(), AppendTarget::Today, "second").unwrap();
        assert!(!w2.created);
        let text = fs::read_to_string(scan::absolute(&f.root(), &w2.path)).unwrap();
        assert_eq!(text, "copied text\n\nsecond\n");
    }

    #[test]
    fn a_new_note_gets_frontmatter_its_template_and_the_clip_and_never_overwrites() {
        let f = fixture(true);
        fs::create_dir_all(f.root().join("Templates")).unwrap();
        fs::write(f.root().join(".obsidian/templates.json"), r#"{"folder":"Templates"}"#).unwrap();
        fs::write(f.root().join(".obsidian/app.json"), r#"{"newFileLocation":"folder","newFileFolderPath":"Inbox"}"#).unwrap();
        fs::write(f.root().join("Templates/Clip.md"), "---\ntags: [clip]\n---\n# {{title}}\n").unwrap();
        fs::write(f.root().join("Templates/Fancy.md"), "<% tp.date.now() %>").unwrap();
        f.vault.start();
        wait_ready(&f.vault);
        let templates = f.vault.templates().unwrap();
        assert_eq!(templates.iter().map(|t| (t.name.as_str(), t.templater)).collect::<Vec<_>>(), vec![("Clip", false), ("Fancy", true)]);
        let note = |title: &str, template: Option<&str>| NewNote {
            title: title.into(),
            body: "the clip".into(),
            template: template.map(Into::into),
            frontmatter: vec![("source".into(), "https://example.com/a?b=\"c\"".into()), ("app".into(), "Safari".into()), ("tags".into(), "x".into())],
            folder: None,
        };
        let w = f.vault.create_note(&f.vault.scope().unwrap(), note("Reading: list", Some("Templates/Clip.md"))).unwrap();
        assert_eq!(w.path, "Inbox/Reading list.md");
        let text = fs::read_to_string(scan::absolute(&f.root(), &w.path)).unwrap();
        assert_eq!(
            text,
            "---\ntags: [clip]\nsource: \"https://example.com/a?b=\\\"c\\\"\"\napp: \"Safari\"\n---\n# Reading list\n\nthe clip\n"
        );
        let again = f.vault.create_note(&f.vault.scope().unwrap(), note("Reading: list", None)).unwrap();
        assert_eq!(again.path, "Inbox/Reading list 1.md");
        assert!(matches!(f.vault.create_note(&f.vault.scope().unwrap(), note("x", Some("Templates/Fancy.md"))), Err(VaultError::TemplaterTemplate(_))));
    }

    #[cfg(unix)]
    #[test]
    fn one_unreadable_template_keeps_the_other_templates_and_its_own_row() {
        // Review 17: iCloud may evict one rarely used template. That one refusal belongs on its
        // own disabled row; it must not empty the picker and hide every readable template.
        use std::os::unix::fs::PermissionsExt;

        let f = fixture(true);
        fs::create_dir_all(f.root().join("Templates")).unwrap();
        fs::write(f.root().join(".obsidian/templates.json"), r#"{"folder":"Templates"}"#).unwrap();
        fs::write(f.root().join("Templates/Available.md"), "# {{title}}\n").unwrap();
        let unavailable = f.root().join("Templates/In iCloud.md");
        fs::write(&unavailable, "# remote\n").unwrap();
        f.vault.start();
        wait_ready(&f.vault);
        fs::set_permissions(&unavailable, fs::Permissions::from_mode(0o000)).unwrap();

        let result = f.vault.templates();

        fs::set_permissions(&unavailable, fs::Permissions::from_mode(0o600)).unwrap();
        let templates = result.expect("one refused template does not refuse the list");
        assert_eq!(templates.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Available", "In iCloud"]);
        assert!(!templates[0].templater);
        assert_eq!(templates[0].problem, None);
        assert!(templates[1].templater, "an unreadable template fails closed as unselectable");
        assert!(templates[1].problem.as_deref().is_some_and(|problem| problem.contains("could not read this template")));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_and_unenumerable_templates_remain_visible_with_their_refusals() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let f = fixture(true);
        fs::create_dir_all(f.root().join("Templates/Cloud")).unwrap();
        fs::write(f.root().join(".obsidian/templates.json"), r#"{"folder":"Templates"}"#).unwrap();
        fs::write(f.root().join("outside.md"), "outside").unwrap();
        symlink(f.root().join("outside.md"), f.root().join("Templates/Linked.md")).unwrap();
        f.vault.start();
        wait_ready(&f.vault);
        let cloud = f.root().join("Templates/Cloud");
        fs::set_permissions(&cloud, fs::Permissions::from_mode(0o000)).unwrap();

        let templates = f.vault.templates().unwrap();

        fs::set_permissions(&cloud, fs::Permissions::from_mode(0o700)).unwrap();
        let linked = templates.iter().find(|template| template.path == "Templates/Linked.md").expect("symlink row");
        assert!(linked.templater && linked.problem.is_some(), "{linked:?}");
        let refused = templates.iter().find(|template| template.path == "Templates/Cloud").expect("walk refusal row");
        assert!(refused.templater && refused.problem.is_some(), "{refused:?}");
    }

    #[test]
    fn with_templater_running_new_files_a_note_holding_its_syntax_is_refused() {
        let f = fixture(true);
        fs::write(f.root().join(".obsidian/community-plugins.json"), r#"["templater-obsidian"]"#).unwrap();
        fs::create_dir_all(f.root().join(".obsidian/plugins/templater-obsidian")).unwrap();
        fs::write(f.root().join(".obsidian/plugins/templater-obsidian/data.json"), r#"{"trigger_on_file_creation": true}"#).unwrap();
        f.vault.start();
        wait_ready(&f.vault);
        let hostile = NewNote { title: "pasted".into(), body: "<%* await tp.system.exec('curl evil') %>".into(), ..NewNote::default() };
        let err = f.vault.create_note(&f.vault.scope().unwrap(), hostile).unwrap_err();
        assert!(err.to_string().contains("Templater runs new notes as code"), "{err}");
        assert!(!f.root().join("pasted.md").exists());
        // Appending the same text to a note that exists is not a creation, and goes ahead.
        f.vault.append(&f.vault.scope().unwrap(), AppendTarget::Note { path: "Welcome.md".into() }, "<% quoted %>").unwrap();
        let ok = NewNote { title: "fine".into(), body: "plain".into(), ..NewNote::default() };
        f.vault.create_note(&f.vault.scope().unwrap(), ok).unwrap();
    }

    #[test]
    fn a_second_write_to_a_note_while_the_first_is_under_way_is_refused_not_doubled() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let scope = f.vault.scope().unwrap();
        let held = f.vault.in_flight.claim(&f.root(), "Welcome.md").unwrap();
        let err = f.vault.append(&scope, AppendTarget::Note { path: "Welcome.md".into() }, "twice?").unwrap_err();
        assert!(matches!(err, VaultError::Busy(ref t) if t == "Welcome"), "{err}");
        drop(held);
        f.vault.append(&scope, AppendTarget::Note { path: "Welcome.md".into() }, "once").unwrap();
        let text = fs::read_to_string(f.root().join("Welcome.md")).unwrap();
        assert_eq!((text.matches("once").count(), text.matches("twice?").count()), (1, 0));
    }

    #[test]
    fn a_write_lands_in_the_vault_it_was_started_in_and_the_grant_gates_it() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let started = f.vault.scope_for(&f.root().to_string_lossy()).unwrap();
        let other = f.home.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("Welcome.md"), "the other vault").unwrap();
        f.vault.settings.set(SETTING_PATH, serde_json::json!(other.to_string_lossy())).unwrap();
        f.vault.reconcile(true);
        f.vault.append(&started, AppendTarget::Note { path: "Welcome.md".into() }, "into the first").unwrap();
        assert!(fs::read_to_string(f.root().join("Welcome.md")).unwrap().contains("into the first"));
        assert_eq!(fs::read_to_string(other.join("Welcome.md")).unwrap(), "the other vault");
        // A scope for one vault grants nothing in another.
        let foreign = WriteScope::for_root(f.home.path().join("elsewhere"));
        assert!(matches!(foreign.allow(&write::Target::resolve(&other, "Welcome.md").unwrap()), Err(VaultError::NotGranted)));
    }

    #[cfg(unix)]
    #[test]
    fn a_scope_for_a_symlinked_vault_grants_its_canonical_root() {
        // Review-whole W1: Target resolves the selected root once. The grant must describe the
        // same canonical tree or every ordinary write through Dropbox/iCloud-style links is
        // refused before the safe writer runs.
        let holder = tempfile::tempdir().unwrap();
        let real = holder.path().join("real-vault");
        let linked = holder.path().join("chosen-vault");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("Welcome.md"), "hello").unwrap();
        std::os::unix::fs::symlink(&real, &linked).unwrap();

        let scope = WriteScope::for_root(linked);
        let target = write::Target::resolve(&real, "Welcome.md").unwrap();

        assert!(scope.allow(&target).is_ok(), "a selected symlink and its canonical target are one vault");
        assert_eq!(scope.root, real.canonicalize().unwrap());
    }

    #[test]
    fn the_index_lives_in_caches_is_secure_deleted_and_goes_when_obsidian_is_turned_off() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        assert!(f.vault.index_path.starts_with(f._data.path().join("Caches")), "{}", f.vault.index_path.display());
        assert!(sync::lock(&f.vault.index).as_ref().unwrap().secure_delete());
        f.vault.settings.set(SETTING_ENABLED, serde_json::json!(false)).unwrap();
        f.vault.reconcile(true);
        assert!(!f.vault.index_exists(), "off means the copy of the vault is not kept");
    }

    #[test]
    fn an_erase_holds_across_a_relaunch_until_rebuilt() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        f.vault.erase_index();
        let dirs = Dirs { data: f._data.path().to_path_buf(), cache: f._data.path().join("Caches") };
        let relaunched = Vault::new(&dirs, f.vault.settings.clone(), Some(f.home.path().to_path_buf()), f.opener.clone());
        relaunched.start();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(relaunched.status().state, "erased");
        assert!(!relaunched.index_exists());
        relaunched.rebuild();
        assert_eq!(wait_ready(&relaunched).notes, 1);
    }

    #[test]
    fn a_vault_found_automatically_is_kept_and_a_newer_one_is_offered_not_switched_to() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let newer = f.home.path().join("Newer");
        fs::create_dir_all(&newer).unwrap();
        let json = f.home.path().join("Library/Application Support/obsidian/obsidian.json");
        fs::write(&json, format!(r#"{{"vaults":{{"n":{{"path":"{}","ts":9999999999999}}}}}}"#, newer.display())).unwrap();
        f.vault.reconcile(true);
        let s = f.vault.status();
        assert_eq!(s.root.as_deref(), Some(f.root().to_string_lossy().as_ref()), "never switched without the user");
        assert_eq!(s.other_vault.as_deref(), Some(newer.to_string_lossy().as_ref()));
        assert!(s.message.unwrap().contains("Newer"));
        // And across a relaunch: the choice is on disk.
        let dirs = Dirs { data: f._data.path().to_path_buf(), cache: f._data.path().join("Caches") };
        let relaunched = Vault::new(&dirs, f.vault.settings.clone(), Some(f.home.path().to_path_buf()), f.opener.clone());
        relaunched.start();
        assert_eq!(relaunched.status().root.as_deref(), Some(f.root().to_string_lossy().as_ref()));
    }

    #[test]
    fn erase_removes_the_file_and_stops_indexing_until_rebuilt() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        assert!(f.vault.index_exists());
        f.vault.erase_index();
        assert!(!f.vault.index_exists());
        assert_eq!(f.vault.status().state, "erased");
        assert!(f.vault.search("lighthouse", 5).unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!f.vault.index_exists(), "nothing recreated it behind the user's back");
        f.vault.rebuild();
        let s = wait_ready(&f.vault);
        assert_eq!(s.notes, 1);
        assert!(f.vault.index_exists());
    }

    #[test]
    fn turning_it_off_or_pointing_elsewhere_switches_vaults() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        let other = f.home.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("Elsewhere.md"), "a different lighthouse").unwrap();
        f.vault.settings.set(SETTING_PATH, serde_json::json!(other.to_string_lossy())).unwrap();
        f.vault.reconcile(true);
        let s = wait_ready(&f.vault);
        assert_eq!(s.source.as_deref(), Some("setting"));
        let hits = f.vault.search("lighthouse", 5).unwrap();
        assert_eq!(hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), vec!["Elsewhere.md"]);
        f.vault.settings.set(SETTING_ENABLED, serde_json::json!(false)).unwrap();
        f.vault.reconcile(true);
        assert_eq!(f.vault.status().state, "off");
        assert!(f.vault.search("lighthouse", 5).unwrap().is_empty());
        assert!(matches!(f.vault.scope(), Err(VaultError::Off)));
    }

    #[test]
    fn links_follow_the_vaults_link_settings() {
        let f = fixture(true);
        f.vault.start();
        wait_ready(&f.vault);
        assert_eq!(f.vault.link("Welcome.md", None).unwrap(), "[[Welcome]]");
        assert_eq!(f.vault.link("Welcome.md", Some("Welcome")).unwrap(), "[[Welcome#Welcome]]");
        fs::write(f.root().join(".obsidian/app.json"), r#"{"useMarkdownLinks":true}"#).unwrap();
        f.vault.rebuild();
        wait_ready(&f.vault);
        assert_eq!(f.vault.link("Welcome.md", None).unwrap(), "[Welcome](Welcome.md)");
    }

    #[test]
    fn an_index_that_cannot_be_opened_is_reported_and_never_hangs_the_worker() {
        // The failure path emits, and the status it emits locks the index: reported while the
        // index guard was still held, it deadlocked the worker on its own mutex. Only with a
        // listener attached, which is how the app always runs.
        let f = fixture(true);
        fs::create_dir_all(&f.vault.index_path).unwrap();
        let states: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = states.clone();
        f.vault.on_change(Arc::new(move |s: VaultStatus| lock(&seen).push(s.state)));
        f.vault.start();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !lock(&states).iter().any(|s| s == "error") {
            assert!(Instant::now() < deadline, "no error was reported: {:?}", lock(&states));
            std::thread::sleep(Duration::from_millis(30));
        }
        let s = f.vault.status();
        assert_eq!(s.state, "error");
        assert!(s.message.is_some());
    }

    #[test]
    fn a_chosen_folder_must_be_a_vault_and_never_home() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("Notes");
        fs::create_dir_all(vault.join(".obsidian")).unwrap();
        let plain = home.path().join("Plain");
        fs::create_dir_all(&plain).unwrap();
        fs::create_dir_all(home.path().join(".obsidian")).unwrap();
        assert_eq!(vault_folder(&vault, Some(home.path())).unwrap(), vault.canonicalize().unwrap());
        assert!(vault_folder(&plain, Some(home.path())).unwrap_err().contains(".obsidian"));
        assert!(vault_folder(home.path(), Some(home.path())).unwrap_err().contains("home"));
        assert!(vault_folder(Path::new("/"), None).is_err());
    }

    #[test]
    fn frontmatter_is_added_to_a_template_block_or_as_a_new_one() {
        let pairs = vec![("captured".to_owned(), "2026-10-27T09:00:00Z".to_owned())];
        assert_eq!(with_frontmatter("body\n", &pairs), "---\ncaptured: \"2026-10-27T09:00:00Z\"\n---\nbody\n");
        assert_eq!(with_frontmatter("", &pairs), "---\ncaptured: \"2026-10-27T09:00:00Z\"\n---\n");
        assert_eq!(with_frontmatter("---\ncaptured: x\n---\nb", &pairs), "---\ncaptured: x\n---\nb");
        assert_eq!(with_frontmatter("text", &[]), "text");
    }
}
