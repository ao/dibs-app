//! System Settings from the field: type `display`, ↵, and the Displays pane opens.
//!
//! Design approved 2026-10-30, with its recommendations (the maintainer's note, not published). macOS
//! already says, in files on the sealed system volume, which panes System
//! Settings has, what each is called in the user's language, which pages each holds and which
//! words its own search box matches for each page. Dibs reads those files off the main thread
//! ([`SettingsPanes::warm`]), keeps the result in memory, and matches the field's text against it.
//! **Nothing is hand-kept**: no list of panes, synonyms or anchors.
//!
//! ## The rules, and where each is kept
//!
//! | Rule | Where |
//! |---|---|
//! | A pane is found by its extension point and the URL key, never its folder or id | `catalogue` |
//! | Named in the user's language, as System Settings names it | `catalogue`, the host's `localization` |
//! | A pane whose condition Dibs cannot evaluate is not offered | `facts`, `catalogue` |
//! | Prefix matching, tiers, two per pane and five in All | `matching` |
//! | **The webview holds an opaque id; Rust writes every URL** from its own catalogue | `ids`, [`SettingsPanes::target`] |
//! | Opened with `NSWorkspace`, no process, no AppleScript, no prompt | `platform/macos/system_settings.rs` |
//! | Never read: System Settings' group container (TCC) or System Settings by Apple Events | — |
//! | Built off the main thread; a keystroke reads the snapshot only | [`SettingsPanes::warm`], [`SettingsPanes::search`] |
//! | `launcher.systemSettings` off: nothing is read, offered or opened | every entry point |
//!
//! The "similar things" from design §7 that are verbs rather than panes — Keep Awake, Wi‑Fi on and
//! off, Start Screen Saver — are `system.*` commands in [`extras`].

pub mod catalogue;
pub mod commands;
pub mod extras;
pub mod facts;
pub mod fake;
pub mod host;
pub mod ids;
pub mod matching;
pub mod read;
pub mod terms;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use ts_rs::TS;

use crate::settings::Settings;

use catalogue::{Catalogue, Roots, Target};
use host::{OpenTarget, SettingsHost};
use matching::{Index, Scope};

/// The switch. On by default (§11, question 9): read-only, local, and asks for nothing.
pub const KEY_ENABLED: &str = "launcher.systemSettings";

/// Whether System Settings rows are on. `!= Some(false)`, so a settings file from before the key
/// existed reads as the schema's default, which is on.
pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(KEY_ENABLED) != Some(false)
}

/// How long a catalogue is trusted before a panel open checks it again — the languages, the
/// third-party folders, the facts (a mouse plugged in), an administrator's list. The system
/// volume itself is sealed and changes only with an OS update, which restarts Dibs.
pub const STALE_AFTER: Duration = Duration::from_secs(5 * 60);

/// What a refusal says. One sentence for every id that names nothing here — unknown, gone, or
/// not an id at all — because the user can do the same thing about each: nothing.
pub const GONE: &str = "That setting isn't on this Mac any more.";
pub const OFF: &str = "System Settings are switched off in Settings › General.";
/// A third-party `.prefPane`'s second line.
pub const THIRD_PARTY: &str = "Third-party pane";

/// One row of the field's System Settings section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SettingsPaneRow {
    /// Opaque: all ↵, → and ⌘C send back.
    pub id: String,
    pub title: String,
    /// The second line: a page's pane, a General pane's "General", or "System Settings".
    pub parent: String,
    /// How it matched, best first (`matching`'s T0–T5): what the field's launch group compares.
    pub tier: u8,
    /// The keyword it matched on, when it did not match its title.
    pub matched: Option<String>,
    /// A pane, rather than one of its pages.
    pub is_pane: bool,
    /// → shows its pages (or, for General, its panes).
    pub has_pages: bool,
    /// ⌘C copies its link — every system pane and page; never a third-party `.prefPane`.
    pub copyable: bool,
}

/// `settings_panes_search`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SettingsPanesReply {
    pub rows: Vec<SettingsPaneRow>,
    /// A catalogue has been built. `false` while the first one is being read.
    pub ready: bool,
}

/// `settings_panes_status`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SettingsPanesStatus {
    pub enabled: bool,
    pub ready: bool,
    pub building: bool,
    pub panes: u32,
}

/// A catalogue and its folded words, as one immutable snapshot.
pub struct Snapshot {
    pub catalogue: Catalogue,
    pub index: Index,
    key: Freshness,
}

/// What a catalogue was built against. A panel open after [`STALE_AFTER`] reads this again —
/// a handful of cheap calls — and rebuilds only when it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Freshness {
    os: Option<String>,
    languages: Vec<String>,
    facts: facts::Facts,
    disabled: Vec<String>,
    signed_in: Option<bool>,
    third_party: Vec<Option<SystemTime>>,
}

#[derive(Default)]
struct State {
    snapshot: Option<Arc<Snapshot>>,
    building: bool,
    checked_at: Option<Instant>,
}

/// Where an icon comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconSource {
    /// The pane's bundle, through the launcher's `IconCache`.
    Bundle(std::path::PathBuf),
    /// A representation's declared type (`com.apple.graphic-icon.battery`).
    Type(String),
}

pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The service: the snapshot, and the one build at a time that replaces it.
pub struct SettingsPanes {
    host: Arc<dyn SettingsHost>,
    roots: Roots,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    now: Clock,
    state: Mutex<State>,
    builds: AtomicUsize,
    /// Type icons by UTI, encoded once. Bounded by the panes that declare one.
    type_icons: Mutex<HashMap<String, Option<Arc<str>>>>,
}

impl SettingsPanes {
    pub fn new(host: Arc<dyn SettingsHost>, roots: Roots, enabled: Arc<dyn Fn() -> bool + Send + Sync>) -> Arc<Self> {
        Self::with_clock(host, roots, enabled, Arc::new(Instant::now))
    }

    pub fn with_clock(host: Arc<dyn SettingsHost>, roots: Roots, enabled: Arc<dyn Fn() -> bool + Send + Sync>, now: Clock) -> Arc<Self> {
        Arc::new(Self {
            host,
            roots,
            enabled,
            now,
            state: Mutex::new(State::default()),
            builds: AtomicUsize::new(0),
            type_icons: Mutex::new(HashMap::new()),
        })
    }

    pub fn is_enabled(&self) -> bool {
        (self.enabled)()
    }

    /// Whether a build is running.
    pub fn is_building(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).building
    }

    /// How many catalogues have been built.
    pub fn builds(&self) -> usize {
        self.builds.load(Ordering::SeqCst)
    }

    /// The current snapshot — `None` while switched off, whatever was built before.
    pub fn snapshot(&self) -> Option<Arc<Snapshot>> {
        if !self.is_enabled() {
            return None;
        }
        self.state.lock().unwrap().snapshot.clone()
    }

    /// Start a build on a thread of its own when there is no catalogue yet, or when the one there
    /// is older than [`STALE_AFTER`] — which then rebuilds only if what it was built against
    /// changed. Returns whether a thread started. Never blocks; never while switched off.
    pub fn warm(self: &Arc<Self>) -> bool {
        if !self.is_enabled() {
            return false;
        }
        {
            let mut state = self.state.lock().unwrap();
            let now = (self.now)();
            let due = state.snapshot.is_none() || state.checked_at.is_none_or(|at| now.duration_since(at) >= STALE_AFTER);
            if state.building || !due {
                return false;
            }
            state.building = true;
            state.checked_at = Some(now);
        }
        let me = self.clone();
        let started = std::thread::Builder::new().name("settings-panes".into()).spawn(move || me.refresh_now());
        if started.is_err() {
            // No thread, no rows — said in the log, and the next panel open tries again.
            tracing::warn!("settings panes: could not start the catalogue's thread");
            self.state.lock().unwrap().building = false;
            return false;
        }
        true
    }

    /// Build now, on this thread, if what the catalogue was built against changed (or there is
    /// none). `warm`'s thread body, and the tests' synchronous door.
    ///
    /// However it ends — a panic in a reader included — `building` is cleared ([`Building`]), so a
    /// panicked build leaves the next panel open free to try again instead of waiting for good on a
    /// thread that is gone (re-check #17).
    pub fn refresh_now(&self) {
        let _building = Building(&self.state);
        let key = self.freshness();
        let current = self.state.lock().unwrap().snapshot.clone();
        if current.as_ref().is_some_and(|s| s.key == key) {
            let mut state = self.state.lock().unwrap();
            state.building = false;
            state.checked_at = Some((self.now)());
            return;
        }
        let catalogue = Catalogue::build(&self.roots, self.host.as_ref());
        let index = Index::new(&catalogue);
        self.builds.fetch_add(1, Ordering::SeqCst);
        let mut state = self.state.lock().unwrap();
        state.snapshot = Some(Arc::new(Snapshot { catalogue, index, key }));
        state.building = false;
        state.checked_at = Some((self.now)());
    }

    fn freshness(&self) -> Freshness {
        Freshness {
            os: self.host.os_build(),
            languages: self.host.languages(),
            facts: self.host.facts(),
            disabled: self.host.disabled(),
            signed_in: self.host.signed_in(),
            third_party: self.roots.pref_panes.iter().map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).collect(),
        }
    }

    /// The panel was shown: a build if one is due, and where things stand.
    pub fn status(self: &Arc<Self>) -> SettingsPanesStatus {
        if !self.is_enabled() {
            return SettingsPanesStatus { enabled: false, ready: false, building: false, panes: 0 };
        }
        self.warm();
        let state = self.state.lock().unwrap();
        SettingsPanesStatus {
            enabled: true,
            ready: state.snapshot.is_some(),
            building: state.building,
            panes: state.snapshot.as_ref().map_or(0, |s| u32::try_from(s.catalogue.panes.len()).unwrap_or(u32::MAX)),
        }
    }

    /// The rows for the field's text: All's (`scoped` false), `@settings`' (`scoped`), or one
    /// pane's under `@settings` (`pane`, the id → was pressed on). Reads the snapshot only; with
    /// none yet it starts the first build and answers `ready: false`.
    pub fn search(self: &Arc<Self>, query: &str, scoped: bool, pane: Option<&str>) -> SettingsPanesReply {
        let Some(snapshot) = self.snapshot() else {
            if self.is_enabled() {
                self.warm();
            }
            return SettingsPanesReply { rows: Vec::new(), ready: false };
        };
        let scope = match pane {
            Some(id) => match snapshot.catalogue.get(id) {
                Some(Target::Pane(i)) => Scope::Pane(i),
                // A pane that went with a rebuild: nothing inside it any more.
                _ => return SettingsPanesReply { rows: Vec::new(), ready: true },
            },
            None if scoped => Scope::Scoped,
            None => Scope::All,
        };
        let rows = matching::search(&snapshot.catalogue, &snapshot.index, query, scope)
            .into_iter()
            .filter_map(|hit| row(&snapshot.catalogue, &hit))
            .collect();
        SettingsPanesReply { rows, ready: true }
    }

    /// What an id opens — a URL Rust writes, or a third-party pane's path — or why nothing.
    pub fn target(&self, id: &str) -> Result<OpenTarget, &'static str> {
        if !self.is_enabled() {
            return Err(OFF);
        }
        if ids::refused(id) {
            return Err(GONE);
        }
        let snapshot = self.snapshot().ok_or(GONE)?;
        let catalogue = &snapshot.catalogue;
        match catalogue.get(id).ok_or(GONE)? {
            Target::Pane(i) => {
                let pane = catalogue.pane(i).ok_or(GONE)?;
                if pane.third_party {
                    // A bundle id from a user-writable folder is never put into a URL.
                    return Ok(OpenTarget::PrefPane(pane.path.clone()));
                }
                ids::settings_url(&pane.bundle, None).map(OpenTarget::Url).ok_or(GONE)
            }
            Target::Page(i, j) => {
                let pane = catalogue.pane(i).ok_or(GONE)?;
                let page = pane.pages.get(j).ok_or(GONE)?;
                ids::settings_url(&pane.bundle, Some(&page.anchor)).map(OpenTarget::Url).ok_or(GONE)
            }
        }
    }

    /// ↵: open it.
    pub fn open(&self, id: &str) -> Result<(), String> {
        let target = self.target(id).map_err(str::to_owned)?;
        self.host.open(&target)
    }

    /// ⌥↵ on a page: its pane, from the top.
    pub fn open_pane_of(&self, id: &str) -> Result<(), String> {
        let pane_id = self.snapshot().and_then(|s| s.catalogue.pane_of(id).map(|p| p.id.clone())).ok_or_else(|| self.refusal())?;
        self.open(&pane_id)
    }

    /// ⌘C: the link, written by Rust. A third-party pane has none.
    pub fn link(&self, id: &str) -> Result<String, String> {
        match self.target(id).map_err(str::to_owned)? {
            OpenTarget::Url(url) => Ok(url),
            OpenTarget::PrefPane(_) => Err("That pane has no link — ↵ opens it.".to_owned()),
        }
    }

    fn refusal(&self) -> String {
        if self.is_enabled() { GONE } else { OFF }.to_owned()
    }

    /// Where the icon for `id`'s pane comes from.
    pub fn icon_source(&self, id: &str) -> Result<IconSource, String> {
        if !self.is_enabled() {
            return Err(OFF.to_owned());
        }
        let snapshot = self.snapshot().ok_or_else(|| GONE.to_owned())?;
        let pane = snapshot.catalogue.pane_of(id).ok_or_else(|| GONE.to_owned())?;
        Ok(match &pane.icon_type {
            Some(uti) => IconSource::Type(uti.clone()),
            None => IconSource::Bundle(pane.path.clone()),
        })
    }

    /// A declared type's icon as a data URL, rasterised once per type. Blocking: the command runs
    /// it on the blocking pool.
    pub fn type_icon(&self, uti: &str) -> Option<Arc<str>> {
        if let Some(known) = self.type_icons.lock().unwrap().get(uti) {
            return known.clone();
        }
        let url = self
            .host
            .type_icon_png(uti, crate::actions::appicon::ICON_EDGE_PX)
            .and_then(|png| crate::actions::appicon::to_data_url(&png));
        self.type_icons.lock().unwrap().insert(uti.to_owned(), url.clone());
        url
    }
}

/// Clears `building` when a build ends, however it ends.
struct Building<'a>(&'a Mutex<State>);

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).building = false;
    }
}

/// One hit, as the row the webview draws.
fn row(catalogue: &Catalogue, hit: &matching::Hit) -> Option<SettingsPaneRow> {
    let pane = catalogue.pane(hit.pane)?;
    Some(match hit.page {
        None => SettingsPaneRow {
            id: pane.id.clone(),
            title: pane.name.clone(),
            // A pane from a `PreferencePanes` folder says so where a system pane says "System
            // Settings": it is someone else's, and it can share a system pane's name (re-check #16).
            parent: if pane.third_party { THIRD_PARTY.to_owned() } else { pane.parent.clone().unwrap_or_else(|| catalogue.app_name.clone()) },
            tier: hit.tier,
            matched: hit.matched.clone(),
            is_pane: true,
            has_pages: !pane.pages.is_empty() || !pane.children.is_empty(),
            copyable: !pane.third_party,
        },
        Some(j) => {
            let page = pane.pages.get(j)?;
            SettingsPaneRow {
                id: page.id.clone(),
                title: page.title.clone(),
                parent: pane.name.clone(),
                tier: hit.tier,
                matched: hit.matched.clone(),
                is_pane: false,
                has_pages: false,
                copyable: true,
            }
        }
    })
}
