//! What happened on this Mac, as the records that say so — and the gate that decides what may leave.
//!
//! The app tells the engine what the user did (a [`LocalChange`]); the engine queues it durably
//! (`persist::SyncDb::push_intent`), and at the next round turns it into stamped records with
//! [`to_records`]. Stamping happens at the ROUND and not at the edit, so every stamp is issued after
//! the round's pull has raised the counter past everything the Nest holds — including this Mac's
//! own segments, re-read after a backup restore or a power cut took the counter back.
//!
//! # SECRET AND HIDDEN CLIPS NEVER LEAVE THE MAC
//!
//! "Hidden" and "secret" are one flag in Dibs (`meta.secret`), and concealed, transient and
//! auto-generated pasteboard types never become rows at all (`capture/filter.rs`). [`admit`] is the
//! gate, a pure function, and `tests/sync_engine.rs` (end to end, with a plaintext scan of the
//! Nest) and `tests/sync_scope.rs` (the gate itself) are its census — every way a hidden clip's
//! content could reach a record, each asserted closed:
//!
//! * a clip captured while hidden publishes NOTHING — no insert, no preview, no blob;
//! * an edit to a hidden clip (pin, name, ⌥-letter) publishes nothing;
//! * hiding a clip the Nest already has publishes ONE record, `secret = true`, which carries the
//!   hash and a boolean and no content — it is what makes the other Macs hide their copy;
//! * un-hiding a clip that never synced publishes it then, as a capture, because it is an ordinary
//!   clip from that moment;
//! * a concealed type, or a clip from an app in `sync.excludeApps`, publishes nothing, even if a
//!   caller passes one (capture should never have made the row — this is the second line);
//! * a clip whose secrecy Dibs cannot judge publishes nothing (`capture::secrecy::uncertain`): a
//!   copy from a password manager, which capture lets in only with "Never capture from password
//!   managers" off, and a copy its app marked concealed that an exception let in — and nothing
//!   made from either.
//!
//! # STAMPS ARE ISSUED HERE AND NOWHERE ELSE
//!
//! [`Clock::above`] starts a round's counter above the durable one and every stamp the lattice
//! holds; [`Clock::tick`] is `merge::advance` from there. Every record a round stamps goes through
//! that one clock, so it stays above everything without reading the lattice again. One named
//! place, as `merge.rs` asks of every edit path.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use super::codec::{ClipContent, Flavor, FlavorBody, INLINE_FLAVOR_MAX_BYTES, INLINE_TOTAL_MAX_BYTES};
use super::crypto::NestKey;
use super::merge::{
    advance, highest_lattice_stamp, resolve, Field, FieldEdit, FieldValue, HashState, Insert, ItemEdit, ItemKey,
    ItemRemoval, ItemState, Literal, MergeState, Provenance, Record, Tombstone,
};

// How many queued values `narrow` and the queue's door looked at, on this thread: what the scaling
// tests read, so "in proportion to the queue" is counted rather than timed.
#[cfg(test)]
thread_local! {
    pub(crate) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count `n` queued values looked at ([`VISITED`]); nothing outside the tests.
#[inline]
pub(crate) fn visited(n: usize) {
    #[cfg(test)]
    VISITED.with(|v| v.set(v.get() + n));
    #[cfg(not(test))]
    let _ = n;
}

/// The collection notes travel in.
pub const NOTES: &str = "notes";
/// The collection chosen settings travel in.
pub const SETTINGS: &str = "settings";
/// The collection "history was erased on that Mac" travels in: what the other Macs are told.
pub const NOTICES: &str = "notices";
/// The collection boards travel in: `name`, `position`, and a `clip:<hash>` field per member
/// holding its key — cleared, it is not a member (the boards and snippets design, §5.1).
pub const BOARDS: &str = "boards";
/// The collection snippets travel in: `name`, `body`, and `secret`, always `"true"` or `"false"`
/// and never cleared, so a tie between a hide and a show resolves to hidden (design §5.2).
pub const SNIPPETS: &str = "snippets";
/// A board's member field is this and the clip's hash.
pub const MEMBER_PREFIX: &str = "clip:";

/// A board's member field for `hash`.
pub fn member_field(hash: &str) -> String {
    format!("{MEMBER_PREFIX}{hash}")
}

/// What joins a board's name to the tail of its id while it waits ([`waiting_name`]).
pub const BOARD_WAITING_JOINER: &str = " ·";
/// What joins a snippet's name to the tail of its id while it waits.
pub const SNIPPET_WAITING_JOINER: &str = "-";

fn id_tail(id: &str) -> String {
    let tail: String = id.chars().rev().filter(|c| c.is_ascii_alphanumeric()).take(6).collect::<Vec<_>>().into_iter().rev().collect();
    tail.to_lowercase()
}

/// A name for a board or a snippet from another Mac to wait under, for a round, while another item
/// on this Mac still holds `name` (`store_history`'s executors): it, cut to fit, with the last
/// characters of the item's id — which no plan gives, because the suffix rule's are numbers.
pub fn waiting_name(name: &str, id: &str, max_chars: usize, joiner: &str) -> String {
    let suffix = format!("{joiner}{}", id_tail(id));
    let room = max_chars.saturating_sub(suffix.chars().count());
    format!("{}{suffix}", name.chars().take(room).collect::<String>().trim_end())
}

/// Whether `name` is one [`waiting_name`] gave the item `id`. Such a name is this Mac's alone, for
/// a round: a hook that reads it back (a board moved, a clip put on it) never publishes it, or it
/// would be the item's name on every Mac, for good.
pub fn is_waiting_name(name: &str, id: &str, joiner: &str) -> bool {
    name.ends_with(&format!("{joiner}{}", id_tail(id)))
}

/// A board as it is on this Mac now, as its hook reports it: what [`narrow`] judges against the
/// Nest to find what changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardNow {
    pub name: String,
    pub position: String,
    /// Every membership the board holds here, clips not arrived yet included.
    pub members: Vec<MemberNow>,
}

/// One membership of a [`BoardNow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberNow {
    pub hash: String,
    pub position: String,
    /// The clip is hidden here, so its membership never leaves this Mac (design §3.3) — or it is
    /// not live here: held in the delete window, where the board keeps it only for ⌘Z, or not on
    /// this Mac at all (`service::board_changed`, `service::SyncService::record`). Either way the
    /// membership is neither published nor taken off, and stays as the Nest has it.
    pub secret: bool,
}

/// A snippet as it is on this Mac now, as its hook reports it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetNow {
    pub name: String,
    pub body: String,
    pub secret: bool,
}

impl fmt::Debug for SnippetNow {
    /// A body is the user's writing: its length, never its text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnippetNow")
            .field("name", &self.name)
            .field("body", &format_args!("<{} chars>", self.body.chars().count()))
            .field("secret", &self.secret)
            .finish()
    }
}

/// One flavour of a local clip: inline bytes for a small one, a file for a large one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFlavor {
    pub uti: String,
    pub size: u64,
    /// The bytes, hex, when the flavour is held inline in `clip_flavors`.
    #[serde(default)]
    pub inline_hex: Option<String>,
    /// The file holding the bytes, when it is on disk under `blobs/` — read at publish time.
    #[serde(default)]
    pub path: Option<String>,
}

impl fmt::Debug for LocalFlavor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LocalFlavor({} · {} bytes · {})", self.uti, self.size, if self.path.is_some() { "file" } else { "inline" })
    }
}

/// A local clip row, as the hooks report it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalClip {
    pub hash: String,
    pub id: String,
    pub utis: Vec<String>,
    pub preview: String,
    pub source_bundle_id: String,
    pub source_name: String,
    pub first_copied_at: String,
    pub last_copied_at: String,
    pub pinned: bool,
    pub pin_alias: Option<String>,
    pub label: Option<String>,
    pub secret: bool,
    pub flavors: Vec<LocalFlavor>,
    /// What the row's metadata says about the clip beyond its content. `default` so a change
    /// queued by a build before these existed still reads.
    #[serde(default)]
    pub facts: ClipFacts,
}

impl fmt::Debug for LocalClip {
    /// A row is the user's clipboard: the preview and the label are printed as lengths.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalClip")
            .field("hash", &self.hash)
            .field("id", &self.id)
            .field("utis", &self.utis)
            .field("preview", &format_args!("<{} chars>", self.preview.chars().count()))
            .field("source_bundle_id", &self.source_bundle_id)
            .field("pinned", &self.pinned)
            .field("pin_alias", &self.pin_alias)
            .field("label", &self.label.as_ref().map(|l| format!("<{} chars>", l.chars().count())))
            .field("secret", &self.secret)
            .field("flavors", &self.flavors)
            .field("facts", &self.facts)
            .finish()
    }
}

/// What a row's metadata says about a clip that its flavours do not: the files it names, and the
/// clip it was made from.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipFacts {
    /// `meta.filePaths`: the files a file-reference clip names (`capture::classify`). What tells a
    /// Finder copy's plain text — the files' names — from text of its own (see [`shareable`]).
    #[serde(default)]
    pub file_paths: Vec<String>,
    /// `meta.fileCount`: how many files it names, which can be more than `file_paths` lists.
    #[serde(default)]
    pub file_count: usize,
    /// Made from another clip — a rewrite, a summary, a translation, an answer about it, a
    /// shortcut's output on it (`sync::derived`) — and what it inherited.
    #[serde(default)]
    pub derived: Option<Derivation>,
    /// `meta.markedConcealed`: an app marked the copy concealed and an exception let it in
    /// (`capture::secrecy`). Queued locally only, never a Nest record; `serde(default)` keeps a
    /// change 0.4 queued readable.
    #[serde(default)]
    pub marked_concealed: bool,
}

impl fmt::Debug for ClipFacts {
    /// Paths are where the user keeps things: counted, never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipFacts")
            .field("file_paths", &format_args!("<{} paths of {}>", self.file_paths.len(), self.file_count))
            .field("derived", &self.derived)
            .field("marked_concealed", &self.marked_concealed)
            .finish()
    }
}

/// What a derived clip inherits from the clips it was made from, committed with its direct insert
/// (`sync::derived::annotate_meta`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Derivation {
    /// The source clips' ids.
    #[serde(default)]
    pub from: Vec<String>,
    /// The apps the sources were copied from, so `sync.excludeApps` reaches the derived clip as it
    /// stands when the derived clip is published, not as it stood when it was made.
    #[serde(default)]
    pub apps: Vec<String>,
    /// A source never leaves this Mac — hidden, a file reference, itself kept here, or gone — so
    /// neither does this.
    #[serde(default)]
    pub kept_here: bool,
}

/// Something the user did on this Mac, as a hook reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum LocalChange {
    /// A copy: a new row, a re-copy of an existing one, or a revival from the delete window.
    Captured { clip: LocalClip },
    /// A row that was already here when sync started, or when this Mac joined a Nest: published
    /// with the copies it already counts (`copies`, its `copy_count`), not as one more copy.
    ///
    /// `imported`: a row an import added (Settings › Storage › Import), told as the old history it
    /// is — never a copy made now — whose seed rule no delete applied here lifts (F5-2, [`capture`]).
    /// Absent in what an earlier build queued, which never told an import as a seed.
    Seeded {
        clip: LocalClip,
        copies: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        imported: bool,
    },
    Pinned { hash: String, pinned: bool, secret: bool },
    Renamed { hash: String, label: Option<String>, secret: bool },
    Aliased { hash: String, letter: Option<String>, secret: bool },
    /// Hidden or un-hidden. `clip` is the row, needed when un-hiding a clip that never synced.
    Hidden { hash: String, secret: bool, clip: Option<LocalClip> },
    /// Deleted by the user — NOT evicted by the history limit, which tells the other Macs nothing.
    Deleted { hash: String, at: String },
    /// "Undo this import" took this Mac's row `id` of the clip back (F5-2). A delete on the other
    /// Macs only where the import brought the clip to them: decided when it is stamped, against the
    /// lattice then ([`to_records`]) — a clip another Mac holds of its own stays there.
    ImportUndone { hash: String, id: String, at: String },
    /// "Erase everything". See [`to_records`] for what the other Macs are told.
    ErasedEverything { at: String, device_name: String },
    /// An "Erase everything" the other Macs were never told of, carried out of a synced copy this
    /// Mac then retired ("A Mac was lost…") into the copy that replaced it — FIRST, before any
    /// other Mac joins it (`sync::service`). What it erases is named, as the old copy held it
    /// ([`erase_scope`]): the new copy's lattice knows none of it, and a Mac joining with those
    /// clips would otherwise seed them back.
    ErasedCarried { at: String, device_name: String, hashes: Vec<String>, boards: Vec<String>, snippets: Vec<String> },
    /// A note saved. Each field is `Some` when it CHANGED: the hook passes all three and
    /// [`narrow`] — run when the change is queued — clears the ones the Nest already holds.
    NoteSaved { id: String, title: Option<String>, body: Option<String>, pinned: Option<bool> },
    NoteRemoved { id: String },
    SettingChanged { key: String, value_json: String },
    /// A board changed here — made, renamed, moved, a clip put on it, moved or taken off, deleted,
    /// brought back — as it is now, `None` once it is not live. Never queued as it is: [`narrow`]
    /// makes it the [`LocalChange::BoardEdited`] or [`LocalChange::BoardRemoved`] of what changed.
    /// `seed`: a board that was here when this Mac joined, published only if the Nest has never
    /// heard of it, so joining renames nothing another Mac renamed.
    BoardChanged {
        id: String,
        now: Option<BoardNow>,
        #[serde(default)]
        seed: bool,
    },
    /// What changed of a board: its name, its key, members set `(hash, key)`, members taken off.
    BoardEdited {
        id: String,
        name: Option<String>,
        position: Option<String>,
        set: Vec<(String, String)>,
        cleared: Vec<String>,
        #[serde(default)]
        seed: bool,
    },
    BoardRemoved { id: String },
    /// A snippet changed here, as it is now; as [`LocalChange::BoardChanged`] is for a board.
    SnippetChanged {
        id: String,
        now: Option<SnippetNow>,
        #[serde(default)]
        seed: bool,
    },
    /// What changed of a snippet. `secret` alone, `true`, is a hide: a hidden snippet's name and
    /// body never leave this Mac after it, nor do its edits (design §5.4).
    SnippetEdited {
        id: String,
        name: Option<String>,
        body: Option<String>,
        secret: Option<bool>,
        #[serde(default)]
        seed: bool,
    },
    SnippetRemoved { id: String },
}

/// Why a change publishes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The clip is hidden, and hidden clips never leave the Mac.
    Hidden,
    /// A concealed or transient pasteboard type: a password manager's, which never syncs.
    ConcealedType(String),
    /// Copied from an app the user excluded from sync.
    ExcludedApp(String),
    /// A setting that is not one of the chosen ones.
    NotASyncedSetting(String),
    /// A setting that never syncs, whatever `sync.settings` says ([`NEVER_SYNCED`]).
    NeverSyncedSetting(String),
    /// Hiding or un-hiding a clip the Nest has never had: there is nothing remote to change.
    NothingToTell,
    /// A clip whose only content is a reference to a file on this Mac: a Finder copy, "Copy the
    /// file". The other Macs have no such file to open ([`shareable`]).
    FileReference,
    /// Made from a clip that never leaves this Mac, so it does not either ([`Derivation`]).
    DerivedFromKeptHere,
    /// A clip Dibs cannot judge to be anything but a secret: copied from a password manager, or
    /// marked concealed by its app and let in by an exception (`capture::secrecy::uncertain`).
    UncertainSecret(crate::capture::secrecy::Uncertain),
}

/// What the gate needs to know about this Mac's choices.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// `sync.excludeApps`, matched as capture matches its ignored apps ([`Policy::excludes_app`]).
    pub exclude_apps: BTreeSet<String>,
    /// The chosen settings: the keys that sync. [`Policy::syncs_setting`] is the only reader that
    /// decides anything, because it also applies [`NEVER_SYNCED`] and the pairs.
    pub synced_settings: BTreeSet<String>,
    /// `sync.maxBlobBytes`.
    pub max_blob_bytes: u64,
}

impl Policy {
    /// Whether `bundle_id` is one of `sync.excludeApps`: IGNORING ASCII CASE, as capture's ignored
    /// apps are matched (`capture::filter::list_contains`), and never by a blank entry. A hand-typed
    /// `com.apple.terminal` kept Terminal out of capture and not out of sync (ui-sync-polish).
    pub fn excludes_app(&self, bundle_id: &str) -> bool {
        self.exclude_apps.iter().any(|entry| {
            let entry = entry.trim();
            !entry.is_empty() && entry.eq_ignore_ascii_case(bundle_id)
        })
    }

    /// Whether `key` — a setting's key, or a pair's ([`IGNORED_APPS_PAIR`]) — syncs on this Mac.
    ///
    /// ONE ANSWER FOR THE PUBLISH AND THE APPLY. A key in [`NEVER_SYNCED`] never does, whatever
    /// the user put in `sync.settings` and whatever another Mac sends; a key that travels only as
    /// half of a pair never does on its own; the pair does when either of its keys is chosen.
    pub fn syncs_setting(&self, key: &str) -> bool {
        if never_synced(key) {
            return false;
        }
        if key == IGNORED_APPS_PAIR {
            return IGNORED_APPS_KEYS.iter().any(|k| self.synced_settings.contains(*k));
        }
        if IGNORED_APPS_KEYS.contains(&key) {
            return false;
        }
        self.synced_settings.contains(key)
    }

    /// The chosen settings with every [`NEVER_SYNCED`] key taken out: what a policy is built from.
    pub fn chosen_settings(chosen: impl IntoIterator<Item = String>) -> BTreeSet<String> {
        chosen.into_iter().filter(|k| !never_synced(k)).collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Which settings sync — the rulings of 2026-10-29
// ---------------------------------------------------------------------------------------------

/// Settings that NEVER sync, even if the user adds them to `sync.settings`. An entry ending in `.`
/// is a prefix.
///
/// Each belongs to one Mac, and a synced value would be wrong on the other — or worse, would look
/// like the user's own choice there:
///
/// * `hotkey.` — keyboards and layouts differ, and a chord one Mac's OS refuses is a broken hotkey;
/// * `ai.` — a key lives in one Mac's Keychain, and a synced `ai.enabled` or `ai.defaultProvider`
///   would count as "the user's choice" on the other Mac, which then never turns Apple's on-device
///   model on by itself and may send questions to a provider that Mac never chose;
/// * `shell.` — what runs and how is that Mac's;
/// * `agenda.`, `shortcuts.` — that Mac's Calendar, Reminders and Shortcuts library, and the
///   permissions it granted for them;
/// * `clipboard.capturePaused` — a pause is said to one Mac;
/// * `sync.` — one Mac must not be able to turn sync off, or move it, on another;
/// * folders and paths — `vault.path`, `launcher.searchPaths` (and `sync.folder`, above): paths
///   name one Mac's disk;
/// * `general.launchAtLogin` — a login item is one Mac's.
///
/// Boards' one setting, `hotkey.addToBoard`, is a hotkey, above, and never syncs. Snippets' date
/// and time formats DO sync, by default (the ruling of 2026-10-29, phase 2): they are how the
/// user writes a date, not something of one Mac's, and the snippets that use them sync too
/// ([`DEFAULT_SYNCED_SETTINGS`]).
pub const NEVER_SYNCED: &[&str] = &[
    "hotkey.",
    "ai.",
    "shell.",
    "agenda.",
    "shortcuts.",
    "sync.",
    "clipboard.capturePaused",
    "vault.path",
    "launcher.searchPaths",
    "general.launchAtLogin",
];

/// Whether `key` is in [`NEVER_SYNCED`].
pub fn never_synced(key: &str) -> bool {
    NEVER_SYNCED.iter().any(|entry| if entry.ends_with('.') { key.starts_with(entry) } else { key == *entry })
}

/// The ignored-apps list and its polarity: one PAIR, which travels as one register.
///
/// Two registers would converge one at a time, and the list and the switch that says what it
/// means could come from different Macs: Studio's "capture only these" list with Air's "never
/// capture these" switch is a list that changed polarity, and Dibs would then capture exactly
/// the apps the user meant it never to. As one item with one value, whatever wins, wins whole.
pub const IGNORED_APPS: &str = "clipboard.ignoredApps";
pub const IGNORED_APPS_INVERTED: &str = "clipboard.ignoredAppsInverted";
/// The pair's item id in the `settings` collection.
pub const IGNORED_APPS_PAIR: &str = "clipboard.ignoredApps+clipboard.ignoredAppsInverted";
const IGNORED_APPS_KEYS: [&str; 2] = [IGNORED_APPS, IGNORED_APPS_INVERTED];

/// Whether `key` is half of the pair, and so travels only as [`ignored_apps_pair`].
pub fn is_paired(key: &str) -> bool {
    IGNORED_APPS_KEYS.contains(&key)
}

/// The pair as one change: the list and its polarity as they are on this Mac now, in one value
/// whose spelling is fixed (so `narrow` can tell an unchanged pair from a changed one). `None` when
/// either value is not the shape the schema gives it.
pub fn ignored_apps_pair(apps_json: &str, inverted_json: &str) -> Option<LocalChange> {
    let apps: Vec<String> = serde_json::from_str(apps_json).ok()?;
    let inverted: bool = serde_json::from_str(inverted_json).ok()?;
    let value_json = format!(
        "{{{}:{},{}:{}}}",
        serde_json::to_string(IGNORED_APPS).ok()?,
        serde_json::to_string(&apps).ok()?,
        serde_json::to_string(IGNORED_APPS_INVERTED).ok()?,
        inverted
    );
    Some(LocalChange::SettingChanged { key: IGNORED_APPS_PAIR.to_owned(), value_json })
}

/// The settings to write for one synced setting item: one key, or both halves of the pair. `Err`
/// for a pair that is not whole — it is never applied half.
pub fn settings_to_write(key: &str, value_json: &str) -> Result<Vec<(String, serde_json::Value)>, String> {
    if key != IGNORED_APPS_PAIR {
        let value = serde_json::from_str(value_json).map_err(|e| e.to_string())?;
        return Ok(vec![(key.to_owned(), value)]);
    }
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(value_json).map_err(|e| format!("the ignored-apps pair is not an object: {e}"))?;
    let apps = object.get(IGNORED_APPS).filter(|v| v.as_array().is_some_and(|a| a.iter().all(|s| s.is_string())));
    let inverted = object.get(IGNORED_APPS_INVERTED).filter(|v| v.is_boolean());
    match (apps, inverted) {
        (Some(apps), Some(inverted)) if object.len() == 2 => Ok(vec![
            (IGNORED_APPS.to_owned(), apps.clone()),
            (IGNORED_APPS_INVERTED.to_owned(), inverted.clone()),
        ]),
        _ => Err("the ignored-apps pair is not whole, so neither half is applied".to_owned()),
    }
}

// ---------------------------------------------------------------------------------------------
// File references — the ruling of 2026-10-29
// ---------------------------------------------------------------------------------------------

/// The pasteboard types that name a file rather than carry content: what Finder's ⌘C and "Copy the
/// file" put there. A path to a file on this Mac is nothing on another.
pub const FILE_REFERENCE_UTIS: &[&str] =
    &["public.file-url", "com.apple.pasteboard.promised-file-url", "NSFilenamesPboardType"];

fn is_file_reference(uti: &str) -> bool {
    FILE_REFERENCE_UTIS.contains(&uti)
}

/// The primary text flavour.
const PLAIN_TEXT: &str = "public.utf8-plain-text";

/// The paths a clip's file-reference flavours and its metadata name, for telling its own text from
/// the files' names.
fn referenced_paths(clip: &LocalClip) -> Vec<String> {
    let mut paths: Vec<String> = clip.facts.file_paths.clone();
    for f in clip.flavors.iter().filter(|f| is_file_reference(&f.uti)) {
        let Some(bytes) = f.inline_hex.as_ref().and_then(|h| hex::decode(h).ok()) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            paths.push(match line.strip_prefix("file://") {
                Some(rest) => percent_decoded(rest.strip_prefix("localhost").unwrap_or(rest)),
                None => line.to_owned(),
            });
        }
    }
    paths
}

fn percent_decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        if bytes[i] == b'%' {
            if let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `text` says nothing but which files a reference names: each of its lines is one of the
/// files' paths, `~` paths, `file://` URLs or names. A Finder copy's plain text is the files'
/// names; "Copy the file"'s is its path. With no path to judge against — no `meta.filePaths` and
/// no file URL this Mac can read — the text is taken as the reference's: the direction that keeps
/// a file's name on this Mac rather than the one that sends it.
fn is_reference_text(text: &str, paths: &[String]) -> bool {
    let lines: Vec<&str> = text.split(['\n', '\r']).map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return true;
    }
    let names: BTreeSet<String> = paths
        .iter()
        .flat_map(|p| {
            let trimmed = p.trim_end_matches('/');
            let name = trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned();
            let tilde = trimmed.find("/Users/").and_then(|at| {
                let rest = &trimmed[at + "/Users/".len()..];
                rest.find('/').map(|slash| format!("~{}", &rest[slash..]))
            });
            [Some(trimmed.to_owned()), Some(name), Some(format!("file://{trimmed}")), tilde].into_iter().flatten()
        })
        .collect();
    names.is_empty() || lines.iter().all(|l| names.contains(*l))
}

/// The clip as it may travel, or `None` when its only content is a reference to a file.
///
/// THE RULING: a clip whose only content is a file reference does not sync — the other Mac has no
/// such file. A clip that also carries text of its own syncs WITHOUT its file-reference flavours.
/// A path copied as text — no file-reference flavour at all — is text, and syncs as text.
pub fn shareable(clip: &LocalClip) -> Option<LocalClip> {
    let references = clip.utis.iter().chain(clip.flavors.iter().map(|f| &f.uti)).any(|u| is_file_reference(u));
    if !references {
        return Some(clip.clone());
    }
    let paths = referenced_paths(clip);
    // More files than `meta.filePaths` lists (it stops at `MAX_FILE_URLS`): their names cannot all
    // be checked, so the text is the reference's.
    let paths_short = clip.facts.file_count > clip.facts.file_paths.len();
    let rest: Vec<LocalFlavor> = clip.flavors.iter().filter(|f| !is_file_reference(&f.uti)).cloned().collect();
    let only_reference_text = rest.iter().all(|f| {
        // Finder's icon for the file is the reference's, not content of the clip's own. Only that
        // type: an image carrying a file URL or a file promise — Photos' ⌘C, a screenshot tool's
        // Copy — is a picture, and travels without its reference.
        if f.uti == "com.apple.icns" {
            return true;
        }
        if f.uti != PLAIN_TEXT {
            return false;
        }
        match f.inline_hex.as_ref().and_then(|h| hex::decode(h).ok()) {
            Some(bytes) => paths_short || is_reference_text(&String::from_utf8_lossy(&bytes), &paths),
            // Held in a file, not inline: too long to judge here, so it is the reference's — the
            // direction that keeps a list of file names on this Mac.
            None => true,
        }
    });
    if rest.is_empty() || only_reference_text {
        return None;
    }
    Some(LocalClip {
        utis: clip.utis.iter().filter(|u| !is_file_reference(u)).cloned().collect(),
        flavors: rest,
        ..clip.clone()
    })
}

/// The pasteboard types that mark content as a password manager's. `platform::CONCEALED_UTIS` is
/// the capture-side list; this is the sync-side second line, kept here so `sync/` names no
/// `platform` item. A capture filter that let one through is a bug this gate still stops. Apple's
/// `com.apple.is-sensitive` marker was appended after the Dibs release audit found that content
/// carrying it could otherwise reach this second line too.
pub const CONCEALED_UTIS: &[&str] = &[
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "org.nspasteboard.AutoGeneratedType",
    "com.agilebits.onepassword",
    "de.petermaurer.TransientPasteboardType",
    "com.apple.is-sensitive",
];

/// The gate. Pure: the same change, policy and `known` always answer the same.
///
/// `known(hash)` is "the Nest has heard of this clip" — in the lattice (a clip, a tombstone or a
/// carried edit for the hash), or, when a change is queued, introduced by a capture still in the
/// queue. AN EDIT OR A DELETE OF A CLIP THE NEST NEVER HAD TELLS IT NOTHING: a clip refused at
/// capture (an excluded app, a concealed type) stays refused when it is renamed, pinned, given a
/// letter or deleted, because each of those records would name it to the other Macs.
pub fn admit(change: &LocalChange, policy: &Policy, known: &dyn Fn(&str) -> bool) -> Result<(), Refusal> {
    match change {
        // A hidden clip's seed carries nothing but its hash (`intake::seed_of_hidden`): what it
        // tells is a hide, and only of a clip the Nest has heard of (re-check g).
        LocalChange::Seeded { clip, .. } if clip.secret => {
            if known(&clip.hash) {
                Ok(())
            } else {
                Err(Refusal::Hidden)
            }
        }
        LocalChange::Captured { clip } | LocalChange::Seeded { clip, .. } => admit_clip(clip, policy),
        LocalChange::Pinned { secret: true, .. }
        | LocalChange::Renamed { secret: true, .. }
        | LocalChange::Aliased { secret: true, .. } => Err(Refusal::Hidden),
        LocalChange::Pinned { hash, .. }
        | LocalChange::Renamed { hash, .. }
        | LocalChange::Aliased { hash, .. }
        | LocalChange::Deleted { hash, .. }
        | LocalChange::ImportUndone { hash, .. }
        | LocalChange::Hidden { hash, secret: true, .. } => {
            if known(hash) {
                Ok(())
            } else {
                Err(Refusal::NothingToTell)
            }
        }
        LocalChange::Hidden { hash, secret: false, clip } => {
            if known(hash) {
                Ok(())
            } else {
                match clip {
                    Some(clip) => admit_clip(&LocalClip { secret: false, ..clip.clone() }, policy),
                    None => Err(Refusal::NothingToTell),
                }
            }
        }
        LocalChange::SettingChanged { key, .. } => {
            if policy.syncs_setting(key) {
                Ok(())
            } else if never_synced(key) {
                Err(Refusal::NeverSyncedSetting(key.clone()))
            } else {
                Err(Refusal::NotASyncedSetting(key.clone()))
            }
        }
        _ => Ok(()),
    }
}

/// Whether a clip copied from `bundle_id` stays on this Mac by its app alone: a password manager
/// (`capture::secrecy`), or an app in `sync.excludeApps` ([`Policy::excludes_app`]).
///
/// One home for the rule, so a path that moves or reads a clip's source app — `admit`, the note
/// verbs (`stickies::from_clip::kept_here`), a re-copy that would correct the app — cannot apply
/// one half of it.
pub fn source_kept_here(policy: &Policy, bundle_id: &str) -> bool {
    crate::capture::secrecy::password_manager(bundle_id).is_some() || policy.excludes_app(bundle_id)
}

fn admit_clip(clip: &LocalClip, policy: &Policy) -> Result<(), Refusal> {
    if clip.secret {
        return Err(Refusal::Hidden);
    }
    if let Some(uti) = clip
        .utis
        .iter()
        .chain(clip.flavors.iter().map(|f| &f.uti))
        .find(|u| {
            // Capture already compares marker identifiers without case. The sync backstop must
            // make the same refusal or a differently-cased marker can escape only at this layer.
            CONCEALED_UTIS
                .iter()
                .any(|concealed| concealed.eq_ignore_ascii_case(u))
        })
    {
        return Err(Refusal::ConcealedType(uti.clone()));
    }
    // 0.5.0: a copy from a password manager (captured with "Never capture from password managers"
    // off), or one its app marked concealed that an exception let in. Neither is hidden, and the
    // marker type is not stored, so nothing above would keep it here.
    if let Some(why) = crate::capture::secrecy::uncertain(Some(&clip.source_bundle_id), clip.facts.marked_concealed) {
        return Err(Refusal::UncertainSecret(why));
    }
    // The password-manager half was answered above, with its own reason; this is the other half.
    if source_kept_here(policy, &clip.source_bundle_id) {
        return Err(Refusal::ExcludedApp(clip.source_bundle_id.clone()));
    }
    if let Some(derived) = &clip.facts.derived {
        if derived.kept_here {
            return Err(Refusal::DerivedFromKeptHere);
        }
        // Made from a password manager's clip before 0.5.0 marked such a clip kept here. Counted as
        // made from a clip kept here, which it is: a summary is no password manager's copy.
        if derived.apps.iter().any(|app| crate::capture::secrecy::password_manager(app).is_some()) {
            return Err(Refusal::DerivedFromKeptHere);
        }
        if let Some(app) = derived.apps.iter().find(|app| source_kept_here(policy, app)) {
            return Err(Refusal::ExcludedApp(app.clone()));
        }
    }
    if shareable(clip).is_none() {
        return Err(Refusal::FileReference);
    }
    Ok(())
}

/// What a queued change sets, for [`narrow`]: the last value queued for a field is what the Nest
/// will hold once the queue is stamped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuedValue {
    /// `(collection, id, field)` will hold this value, or — `None` — the item is being removed.
    Field { collection: String, id: String, field: String, value: Option<String> },
    /// A capture of this clip is queued: the Nest will have heard of it, so a board may name it.
    Introduces(String),
    /// A delete of this clip is queued: every membership the Nest holds for it ends there
    /// (the tombstone rule, design §5.2).
    Deletes(String),
    /// "Erase everything" is queued: every membership the Nest holds ends there.
    DeletesAll,
    /// Nothing `narrow` reads.
    Other,
}

impl QueuedValue {
    /// What `change`, queued, will set.
    pub fn of(change: &LocalChange) -> Vec<QueuedValue> {
        let field = |collection: &str, id: &str, field: &str, value: Option<String>| QueuedValue::Field {
            collection: collection.to_owned(),
            id: id.to_owned(),
            field: field.to_owned(),
            value,
        };
        match change {
            LocalChange::NoteSaved { id, title, body, pinned } => {
                let mut out = Vec::new();
                if let Some(t) = title {
                    out.push(field(NOTES, id, "title", Some(t.clone())));
                }
                if let Some(b) = body {
                    out.push(field(NOTES, id, "body", Some(b.clone())));
                }
                if let Some(p) = pinned {
                    out.push(field(NOTES, id, "pinned", Some(if *p { "true" } else { "false" }.to_owned())));
                }
                out
            }
            LocalChange::NoteRemoved { id } => ["title", "body", "pinned"].iter().map(|f| field(NOTES, id, f, None)).collect(),
            LocalChange::SettingChanged { key, value_json } => vec![field(SETTINGS, key, "value", Some(value_json.clone()))],
            LocalChange::Seeded { clip, .. } if clip.secret => vec![QueuedValue::Other],
            LocalChange::Captured { clip } | LocalChange::Seeded { clip, .. } => vec![QueuedValue::Introduces(clip.hash.clone())],
            LocalChange::Hidden { hash, secret: false, clip: Some(_) } => vec![QueuedValue::Introduces(hash.clone())],
            LocalChange::Deleted { hash, .. } => vec![QueuedValue::Deletes(hash.clone())],
            // Not a `Deletes`: whether it ends anything in the Nest is decided when it is stamped.
            LocalChange::ImportUndone { .. } => vec![QueuedValue::Other],
            LocalChange::ErasedEverything { .. } | LocalChange::ErasedCarried { .. } => vec![QueuedValue::DeletesAll],
            LocalChange::BoardEdited { id, name, position, set, cleared, .. } => {
                let mut out = Vec::new();
                if let Some(n) = name {
                    out.push(field(BOARDS, id, "name", Some(n.clone())));
                }
                if let Some(p) = position {
                    out.push(field(BOARDS, id, "position", Some(p.clone())));
                }
                for (hash, key) in set {
                    out.push(field(BOARDS, id, &member_field(hash), Some(key.clone())));
                }
                for hash in cleared {
                    out.push(field(BOARDS, id, &member_field(hash), None));
                }
                out
            }
            LocalChange::BoardRemoved { id } => ["name", "position"].iter().map(|f| field(BOARDS, id, f, None)).collect(),
            LocalChange::SnippetEdited { id, name, body, secret, .. } => {
                let mut out = Vec::new();
                if let Some(n) = name {
                    out.push(field(SNIPPETS, id, "name", Some(n.clone())));
                }
                if let Some(b) = body {
                    out.push(field(SNIPPETS, id, "body", Some(b.clone())));
                }
                if let Some(s) = secret {
                    out.push(field(SNIPPETS, id, "secret", Some(bool_text(*s).to_owned())));
                }
                out
            }
            LocalChange::SnippetRemoved { id } => ["name", "body", "secret"].iter().map(|f| field(SNIPPETS, id, f, None)).collect(),
            _ => vec![QueuedValue::Other],
        }
    }
}

/// What the Nest holds of one hash, as the gate and [`narrow`] read it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HashFacts {
    /// A claim stands above its tombstone: the clip is in the Nest's history, from some Mac.
    pub live: bool,
    /// Its tombstone's stamp; 0 for none.
    pub tombstone: u64,
    /// Hidden in the Nest.
    pub secret: bool,
}

impl HashFacts {
    pub fn of(slot: &HashState) -> Self {
        Self {
            live: !slot.claims.is_empty() && !super::prune::is_dead(slot),
            tombstone: slot.tombstone.as_ref().map_or(0, |t| t.existence_lamport),
            secret: matches!(slot.secret.value, FieldValue::Set(true)),
        }
    }
}

/// The lattice a change is judged against: the engine's, in memory, or as committed in the
/// database (`persist::SyncDb`) — the queue's door holds no lattice of its own, so it reads what a
/// change needs, and reads it as the last round COMMITTED it: never a copy taken a round before.
pub trait Held {
    /// The item, if the lattice has an entry for it.
    fn get(&self, key: &ItemKey) -> Option<Cow<'_, ItemState>>;
    /// What the lattice holds of the hash, if it has an entry for it.
    fn hash(&self, hash: &str) -> Option<HashFacts>;
}

impl Held for MergeState {
    fn get(&self, key: &ItemKey) -> Option<Cow<'_, ItemState>> {
        self.items.get(key).map(Cow::Borrowed)
    }

    fn hash(&self, hash: &str) -> Option<HashFacts> {
        self.hashes.get(hash).map(HashFacts::of)
    }
}

/// The changes still queued, as [`narrow`] reads them: what the Nest will hold once they are
/// stamped, found by key. It was a scan of the queue — which a seed of a long history makes tens of
/// thousands long — once for every change queued beside it, and once more for every member of a
/// board, which was minutes at the caps (re-check c).
#[derive(Debug, Clone, Default)]
pub struct QueueIndex {
    /// How many values were pushed: each one's place, for which of two came last.
    at: usize,
    /// The last value queued for each `(collection, id, field)`.
    fields: HashMap<(String, String, String), (usize, Option<String>)>,
    /// The last field queued for each item, and whether it set one (`false`: a removal).
    items: HashMap<(String, String), (usize, bool)>,
    /// The last removal of each item: its `name` or `position` cleared.
    removed: HashMap<(String, String), usize>,
    /// Every member a queued change names, by board.
    members: HashMap<String, BTreeSet<String>>,
    /// Every clip a queued capture introduces.
    introduces: HashSet<String>,
    /// The last queued delete of each clip.
    deletes: HashMap<String, usize>,
    /// The last queued "Erase everything".
    deletes_all: Option<usize>,
}

impl QueueIndex {
    /// The index of `values`, in queue order.
    pub fn of<'a>(values: impl IntoIterator<Item = &'a QueuedValue>) -> Self {
        let mut index = Self::default();
        for value in values {
            index.push(value);
        }
        index
    }

    /// One more value, queued after every one before it.
    pub fn push(&mut self, value: &QueuedValue) {
        self.at += 1;
        let at = self.at;
        match value {
            QueuedValue::Field { collection, id, field, value } => {
                self.fields.insert((collection.clone(), id.clone(), field.clone()), (at, value.clone()));
                self.items.insert((collection.clone(), id.clone()), (at, value.is_some()));
                if value.is_none() && (field == "name" || field == "position") {
                    self.removed.insert((collection.clone(), id.clone()), at);
                }
                if collection == BOARDS {
                    if let Some(hash) = field.strip_prefix(MEMBER_PREFIX) {
                        self.members.entry(id.clone()).or_default().insert(hash.to_owned());
                    }
                }
            }
            QueuedValue::Introduces(hash) => {
                self.introduces.insert(hash.clone());
            }
            QueuedValue::Deletes(hash) => {
                self.deletes.insert(hash.clone(), at);
            }
            QueuedValue::DeletesAll => self.deletes_all = Some(at),
            QueuedValue::Other => {}
        }
    }

    /// The last value queued for the field, if one is.
    fn field(&self, collection: &str, id: &str, field: &str) -> Option<&(usize, Option<String>)> {
        visited(1);
        self.fields.get(&(collection.to_owned(), id.to_owned(), field.to_owned()))
    }

    /// Whether the item will be live by what is queued, if anything queued sets or removes it.
    fn item(&self, collection: &str, id: &str) -> Option<bool> {
        visited(1);
        self.items.get(&(collection.to_owned(), id.to_owned())).map(|(_, live)| *live)
    }

    fn introduces(&self, hash: &str) -> bool {
        visited(1);
        self.introduces.contains(hash)
    }

    /// What the queue says of `hash` as a member of board `id`: `Some(key)` it will be one,
    /// `Some(None)` it will not be (taken off, the board removed, the clip deleted or erased after
    /// the last membership queued), `None` the queue says nothing.
    fn member(&self, id: &str, hash: &str) -> Option<Option<String>> {
        visited(1);
        let set = self.fields.get(&(BOARDS.to_owned(), id.to_owned(), member_field(hash)));
        let ends = [self.removed.get(&(BOARDS.to_owned(), id.to_owned())).copied(), self.deletes.get(hash).copied(), self.deletes_all]
            .into_iter()
            .flatten()
            .max();
        match (set, ends) {
            (Some((at, value)), end) if end.is_none_or(|end| end < *at) => Some(value.clone()),
            (_, Some(_)) => Some(None),
            (None, None) => None,
            (Some(_), _) => Some(None),
        }
    }

    /// Every member a queued change names on board `id`.
    fn named(&self, id: &str) -> impl Iterator<Item = &String> {
        self.members.get(id).into_iter().flatten()
    }
}

/// Keep only what CHANGED, judged against what the Nest will hold when the change is made — the
/// lattice, with the changes still queued on top — and not when it is stamped. `None` when nothing
/// did.
///
/// THE ORDER IS THE FIX. A note saved here is stamped at the next round, after that round's pull. If
/// "what changed" were judged then, a title another Mac renamed in the meantime would read as
/// changed HERE — this Mac's save still carries the old title — and the old title would be stamped
/// above the rename and undo it: an edit nobody made, beating one somebody did. Measured by
/// `notes_and_chosen_settings_sync_and_other_settings_stay_here`, which failed exactly so.
///
/// AND THE QUEUE IS PART OF IT: a title saved as "A" and then back as the original before a round
/// must send the original too, or the queued "A" is the last word. Measured by
/// `a_note_saved_and_saved_back_before_a_round_ends_as_it_was_saved`.
///
/// The item is read once, whatever `held` is ([`Held`]): from the database, that is one row.
pub fn narrow(change: LocalChange, held: &dyn Held, queued: &QueueIndex) -> Option<LocalChange> {
    let (collection, id) = match &change {
        LocalChange::NoteSaved { id, .. } => (NOTES, id.clone()),
        LocalChange::SettingChanged { key, .. } => (SETTINGS, key.clone()),
        LocalChange::BoardChanged { id, .. } => (BOARDS, id.clone()),
        LocalChange::SnippetChanged { id, .. } => (SNIPPETS, id.clone()),
        _ => return Some(change),
    };
    let item = held.get(&ItemKey::new(collection, &id));
    let item = item.as_deref();
    let holds = |field: &str, value: &str| match queued.field(collection, &id, field) {
        Some((_, pending)) => pending.as_deref() == Some(value),
        None => item
            .filter(|item| item.is_live())
            .and_then(|item| item.fields.get(field))
            .and_then(|register| register.value.as_set())
            .is_some_and(|held| held == value),
    };
    // Whether the Nest will hold the item live: a queued change sets a field of it after anything
    // queued removed it, or nothing is queued for it and the lattice says so.
    let live = queued.item(collection, &id).unwrap_or_else(|| item.is_some_and(ItemState::is_live));
    match change {
        LocalChange::NoteSaved { id, title, body, pinned } => {
            let title = title.filter(|t| !holds("title", t));
            let body = body.filter(|b| !holds("body", b));
            let pinned = pinned.filter(|p| !holds("pinned", bool_text(*p)));
            if title.is_none() && body.is_none() && pinned.is_none() {
                return None;
            }
            Some(LocalChange::NoteSaved { id, title, body, pinned })
        }
        LocalChange::SettingChanged { key, value_json } => {
            (!holds("value", &value_json)).then_some(LocalChange::SettingChanged { key, value_json })
        }
        LocalChange::BoardChanged { id, now, seed } => narrow_board(id, now, seed, item, live, held, queued, &holds),
        LocalChange::SnippetChanged { id, now, seed } => narrow_snippet(id, now, seed, live, &holds),
        other => Some(other),
    }
}

/// `"true"` or `"false"`: how a boolean item field is spelled.
pub fn bool_text(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

/// [`Held::hash`] asked once per hash in one narrowing: from the database, each is a row.
struct Facts<'a> {
    held: &'a dyn Held,
    seen: std::cell::RefCell<HashMap<String, Option<HashFacts>>>,
}

impl<'a> Facts<'a> {
    fn new(held: &'a dyn Held) -> Self {
        Self { held, seen: Default::default() }
    }

    fn of(&self, hash: &str) -> Option<HashFacts> {
        if let Some(facts) = self.seen.borrow().get(hash) {
            return *facts;
        }
        let facts = self.held.hash(hash);
        self.seen.borrow_mut().insert(hash.to_owned(), facts);
        facts
    }
}

/// [`narrow`] of a board: what changed of it, judged as `narrow` judges a note. A membership of a
/// hidden clip is neither published nor taken off (design §3.3); one of a clip the Nest does not
/// hold live — an excluded app's, a file reference, one only a tombstone names (re-check i) — is
/// not published (§5.4).
#[allow(clippy::too_many_arguments)]
fn narrow_board(
    id: String,
    now: Option<BoardNow>,
    seed: bool,
    item: Option<&ItemState>,
    live: bool,
    held: &dyn Held,
    queued: &QueueIndex,
    holds: &dyn Fn(&str, &str) -> bool,
) -> Option<LocalChange> {
    let Some(now) = now else {
        return live.then_some(LocalChange::BoardRemoved { id });
    };
    let facts = Facts::new(held);
    let known = |hash: &str| facts.of(hash).is_some_and(|f| f.live) || queued.introduces(hash);
    let held_as = |hash: &str| member_held(&id, hash, item, &facts, queued);
    let name = Some(now.name).filter(|n| !holds("name", n) && !is_waiting_name(n, &id, BOARD_WAITING_JOINER));
    let position = Some(now.position).filter(|p| !holds("position", p));
    let set: Vec<(String, String)> = now
        .members
        .iter()
        .filter(|m| !m.secret && known(&m.hash) && held_as(&m.hash).as_deref() != Some(m.position.as_str()))
        .map(|m| (m.hash.clone(), m.position.clone()))
        .collect();
    // Taken off here: a member the Nest will hold that this board no longer has.
    let here: BTreeSet<&str> = now.members.iter().map(|m| m.hash.as_str()).collect();
    let mut named: BTreeSet<String> = BTreeSet::new();
    if let Some(item) = item {
        named.extend(item.fields.keys().filter_map(|f| f.strip_prefix(MEMBER_PREFIX)).map(str::to_owned));
    }
    named.extend(queued.named(&id).cloned());
    let cleared: Vec<String> = named.into_iter().filter(|hash| !here.contains(hash.as_str()) && held_as(hash).is_some()).collect();
    if name.is_none() && position.is_none() && set.is_empty() && cleared.is_empty() {
        return None;
    }
    Some(LocalChange::BoardEdited { id, name, position, set, cleared, seed })
}

/// The key the Nest will hold for `hash` on board `id`, if it will hold it as a member: what the
/// queue says last ([`QueueIndex::member`]); else the lattice's, if the board is live and the field
/// is stamped above the clip's tombstone — a member stamped at or below it is not one (design §5.2),
/// wherever the field still says it is.
fn member_held(id: &str, hash: &str, item: Option<&ItemState>, facts: &Facts<'_>, queued: &QueueIndex) -> Option<String> {
    if let Some(queued) = queued.member(id, hash) {
        return queued;
    }
    let register = item.filter(|item| item.is_live())?.fields.get(&member_field(hash))?;
    let tombstone = facts.of(hash).map_or(0, |f| f.tombstone);
    if register.stamp.counter <= tombstone {
        return None;
    }
    register.value.as_set().cloned()
}

/// [`narrow`] of a snippet. A hidden one publishes its hide, once, if the Nest has it shown, and
/// nothing else — not its name, not its body, not an edit (design §5.4). Shown again, what the
/// Nest does not hold is published with `secret = "false"`.
///
/// A SEED of a hidden snippet is decided again when it is stamped, after the round's pull: a Mac
/// that hid it while sync could not hear, or that joins with it hidden, tells the Nest its hide if
/// the Nest shows it by then (re-check g, `to_records`).
fn narrow_snippet(id: String, now: Option<SnippetNow>, seed: bool, live: bool, holds: &dyn Fn(&str, &str) -> bool) -> Option<LocalChange> {
    let Some(now) = now else {
        return live.then_some(LocalChange::SnippetRemoved { id });
    };
    if now.secret {
        let shown_there = seed || (live && !holds("secret", "true"));
        return shown_there.then_some(LocalChange::SnippetEdited { id, name: None, body: None, secret: Some(true), seed });
    }
    let name = Some(now.name).filter(|n| !holds("name", n) && !is_waiting_name(n, &id, SNIPPET_WAITING_JOINER));
    let body = Some(now.body).filter(|b| !holds("body", b));
    let secret = (!holds("secret", "false")).then_some(false);
    if name.is_none() && body.is_none() && secret.is_none() {
        return None;
    }
    Some(LocalChange::SnippetEdited { id, name, body, secret, seed })
}

/// The Lamport counter: the durable value and everything the merged state holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock(pub u64);

impl Clock {
    /// A round's counter: at or above the durable value and every stamp `lattice` holds — read
    /// ONCE, after the pull. (`merge::highest_stamp_seen` of the resolved view is this same number:
    /// every stamp the view shows comes from the lattice.)
    pub fn above(durable: u64, lattice: &MergeState) -> Self {
        Clock(durable.max(highest_lattice_stamp(lattice)))
    }

    /// The next stamp: one past the last. Every record of the round is stamped through this clock,
    /// so the last stamp is above everything the round folded in.
    pub fn tick(&mut self) -> u64 {
        self.0 = advance(self.0);
        self.0
    }
}

/// A blob a record names and the publish must put in the Nest first.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingBlob {
    pub name: String,
    /// Where the bytes are: inline, or a file read at publish time.
    pub source: BlobSource,
    /// The clip it is a flavour of: asked about again at publish time — hidden or gone from this
    /// Mac since, it is not published (`LocalHistory::may_publish`).
    pub hash: String,
}

impl fmt::Debug for PendingBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PendingBlob({})", self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobSource {
    Inline(Vec<u8>),
    File(String),
}

/// The records one change becomes, and the blobs and content they need.
#[derive(Debug, Clone, Default)]
pub struct Translated {
    pub records: Vec<(Record, Option<ClipContent>)>,
    pub blobs: Vec<PendingBlob>,
}

fn label_meta(label: &Option<String>) -> String {
    let mut object = serde_json::Map::new();
    if let Some(label) = label {
        object.insert("label".into(), label.clone().into());
    }
    serde_json::Value::Object(object).to_string()
}

/// A clip's flavours as they travel: inline when small, a blob when large, said-but-not-sent when
/// over `sync.maxBlobBytes`.
///
/// A blob is named `NestKey::blob_name` of `(clip hash, uti, size)`: deterministic without reading a
/// file that may be megabytes, the same on every Mac that holds the same clip — so a Mac that finds
/// another Mac's copy of a name in the folder does not send its own (each Mac publishes under its
/// own `devices/<uuid>/blobs/`, providers.md R15, so a second publish would be a second copy:
/// `engine::Engine::round`, step 6) — and an HMAC, so the folder never shows a content hash. Two
/// Macs holding DIFFERENT bytes under one name (a rich flavour that differs, which `DIBS-M62`
/// criterion 8 allows) keep each their own locally, and a reader takes the copy in the folder.
pub fn blob_name_for(key: &NestKey, hash: &str, uti: &str, size: u64) -> String {
    key.blob_name(&format!("{hash}\u{0}{uti}\u{0}{size}"))
}

fn content_of(clip: &LocalClip, key: &NestKey, max_blob_bytes: u64) -> (ClipContent, Vec<PendingBlob>) {
    let mut flavors = Vec::new();
    let mut blobs = Vec::new();
    let mut inline_total = 0usize;
    for f in &clip.flavors {
        let inline = f.inline_hex.as_ref().and_then(|h| hex::decode(h).ok());
        let body = if f.size > max_blob_bytes {
            FlavorBody::TooLarge
        } else if let Some(bytes) = inline.as_ref().filter(|b| {
            b.len() <= INLINE_FLAVOR_MAX_BYTES && inline_total + b.len() <= INLINE_TOTAL_MAX_BYTES
        }) {
            inline_total += bytes.len();
            match String::from_utf8(bytes.clone()) {
                Ok(text) => FlavorBody::Text { text },
                Err(_) => FlavorBody::Hex { hex: hex::encode(bytes) },
            }
        } else {
            let source = match (inline, &f.path) {
                (Some(bytes), _) => BlobSource::Inline(bytes),
                (None, Some(path)) => BlobSource::File(path.clone()),
                // Neither bytes nor a file: the row says it had a flavour this Mac no longer holds.
                (None, None) => {
                    flavors.push(Flavor { uti: f.uti.clone(), size: f.size, body: FlavorBody::TooLarge });
                    continue;
                }
            };
            let name = blob_name_for(key, &clip.hash, &f.uti, f.size);
            blobs.push(PendingBlob { name: name.clone(), source, hash: clip.hash.clone() });
            FlavorBody::Blob { name }
        };
        flavors.push(Flavor { uti: f.uti.clone(), size: f.size, body });
    }
    (ClipContent { flavors }, blobs)
}

/// Turn one admitted change into stamped records. `own` is this device's merge id; `lattice` is
/// the lattice as the round holds it, with every record stamped before this one already in it.
/// `applied_a_delete(hash)`: this Mac applied a delete of the clip — another Mac's delete or erase
/// took it off this Mac (`sync_applied`, `apply::applied_a_delete`) — which the seed rule reads
/// ([`capture`]).
///
/// Refused changes must not reach here; the engine calls [`admit`] first and drops what it refuses.
pub fn to_records(
    change: &LocalChange,
    lattice: &MergeState,
    clock: &mut Clock,
    own: &str,
    key: &NestKey,
    policy: &Policy,
    applied_a_delete: &dyn Fn(&str) -> bool,
) -> Translated {
    let mut out = Translated::default();
    let edit = |clock: &mut Clock, hash: &str, field: Field, value: Option<Literal>| {
        Record::FieldEdit(FieldEdit { hash: hash.to_owned(), field, value, counter: clock.tick() })
    };
    match change {
        LocalChange::Captured { clip } => capture(clip, None, lattice, clock, own, key, policy, applied_a_delete, &mut out),
        // A clip hidden here and seeded — hidden while sync could not hear, or before this Mac
        // joined: its HIDE, if the Nest shows it by now, and never its content (re-check g). What
        // was queued for it carries none ([`seed_of_hidden`]).
        LocalChange::Seeded { clip, .. } if clip.secret => {
            if lattice.hashes.get(&clip.hash).map(HashFacts::of).is_some_and(|f| f.live && !f.secret) {
                out.records.push((edit(clock, &clip.hash, Field::Secret, Some(Literal::Bool(true))), None));
            }
        }
        // AN IMPORT IS AN OLD HISTORY (F5-2): what another app held, from before any delete made
        // since — so a delete or an erase another Mac made wins over it even where this Mac applied
        // that delete, which for a seed means a copy made here after it. An import is no copy.
        LocalChange::Seeded { clip, copies, imported } => {
            let no_delete_lifts_it = |_: &str| false;
            let applied_a_delete: &dyn Fn(&str) -> bool = if *imported { &no_delete_lifts_it } else { applied_a_delete };
            capture(clip, Some(*copies), lattice, clock, own, key, policy, applied_a_delete, &mut out)
        }
        // Un-hiding a clip the Nest never had: it is an ordinary clip from now on, so it is
        // published as a capture. (Un-hiding one it has is a field edit, below.)
        LocalChange::Hidden { hash, secret: false, clip: Some(clip) } if !lattice.hashes.contains_key(hash) => {
            capture(clip, None, lattice, clock, own, key, policy, applied_a_delete, &mut out)
        }
        LocalChange::Pinned { hash, pinned, .. } => {
            out.records.push((edit(clock, hash, Field::Pinned, Some(Literal::Bool(*pinned))), None));
        }
        LocalChange::Renamed { hash, label, .. } => {
            out.records.push((edit(clock, hash, Field::Label, label.clone().map(Literal::Text)), None));
        }
        LocalChange::Aliased { hash, letter, .. } => {
            out.records.push((edit(clock, hash, Field::PinAlias, letter.clone().map(Literal::Text)), None));
        }
        LocalChange::Hidden { hash, secret, .. } => {
            let value = if *secret { Some(Literal::Bool(true)) } else { None };
            out.records.push((edit(clock, hash, Field::Secret, value), None));
        }
        LocalChange::Deleted { hash, at } => {
            out.records.push((
                Record::Tombstone(Tombstone { hash: hash.clone(), deleted_at: at.clone(), existence_lamport: clock.tick() }),
                None,
            ));
        }
        // UNDO AN IMPORT, NOT ANOTHER MAC'S COPY (F5-2): a tombstone only where the import's row
        // alone keeps the clip live in the Nest — the import brought it there. A clip another Mac
        // copied, or this Mac copied before the import under another row, stays on the other Macs;
        // one the Nest holds dead, or never heard of, needs nothing (its seed, still queued, was
        // taken back with the undo, or is not stamped: the row is gone here).
        LocalChange::ImportUndone { hash, id, at } => {
            if lattice.hashes.get(hash).is_some_and(|slot| brought_by_import_alone(slot, id, own)) {
                out.records.push((
                    Record::Tombstone(Tombstone { hash: hash.clone(), deleted_at: at.clone(), existence_lamport: clock.tick() }),
                    None,
                ));
            }
        }
        LocalChange::ErasedEverything { at, device_name } => {
            // TELL THE OTHER MACS, decided 2026-10-28. "Erase everything" is a privacy act, and a
            // history that survives on the laptop and syncs back to the desktop is an erase that
            // did not happen. So every clip this Mac knows is tombstoned at one stamp — the same
            // records a delete writes, so the other Macs need no new rule to obey it — and one
            // notice says who erased and when, which is what they show. Clips copied on another
            // Mac AFTER it saw this (a higher stamp) survive, as a re-copy after a delete does.
            // Notes are not touched, matching `trash::forget_everything`. What it names is
            // [`erase_scope`]'s.
            let scope = erase_scope(lattice);
            erase_records(at, device_name, &scope, clock, own, &mut out);
        }
        // The same records, for what the retired copy held (`LocalChange::ErasedCarried`).
        LocalChange::ErasedCarried { at, device_name, hashes, boards, snippets } => {
            let scope = EraseScope { hashes: hashes.clone(), boards: boards.clone(), snippets: snippets.clone() };
            erase_records(at, device_name, &scope, clock, own, &mut out);
        }
        LocalChange::NoteSaved { id, title, body, pinned } => {
            // Only the fields `narrow` kept — the ones that changed when the user saved.
            let item = ItemKey::new(NOTES, id);
            let pinned = pinned.map(|p| if p { "true".to_owned() } else { "false".to_owned() });
            for (field, value) in [("title", title), ("body", body), ("pinned", &pinned)] {
                let Some(value) = value else { continue };
                out.records.push((
                    Record::ItemEdit(ItemEdit { item: item.clone(), field: field.to_owned(), value: Some(value.clone()), counter: clock.tick() }),
                    None,
                ));
            }
        }
        LocalChange::NoteRemoved { id } => {
            out.records.push((Record::ItemRemoval(ItemRemoval { item: ItemKey::new(NOTES, id), counter: clock.tick() }), None));
        }
        LocalChange::SettingChanged { key: setting, value_json } => {
            out.records.push((
                Record::ItemEdit(ItemEdit {
                    item: ItemKey::new(SETTINGS, setting),
                    field: "value".to_owned(),
                    value: Some(value_json.clone()),
                    counter: clock.tick(),
                }),
                None,
            ));
        }
        // Narrowed when queued, always; one that was not is narrowed now.
        LocalChange::BoardChanged { .. } | LocalChange::SnippetChanged { .. } => {
            if let Some(narrowed) = narrow(change.clone(), lattice, &QueueIndex::default()) {
                return to_records(&narrowed, lattice, clock, own, key, policy, applied_a_delete);
            }
        }
        LocalChange::BoardEdited { id, name, position, set, cleared, seed } => {
            let item = ItemKey::new(BOARDS, id);
            // A seed of a board the Nest already knows says nothing: the Nest's is the board.
            if *seed && lattice.items.contains_key(&item) {
                return out;
            }
            let mut edit = |field: String, value: Option<String>, clock: &mut Clock| {
                out.records.push((Record::ItemEdit(ItemEdit { item: item.clone(), field, value, counter: clock.tick() }), None));
            };
            if let Some(name) = name {
                edit("name".to_owned(), Some(name.clone()), clock);
            }
            if let Some(position) = position {
                edit("position".to_owned(), Some(position.clone()), clock);
            }
            // Asked again now: a member must be a clip the Nest holds live, and not hidden there —
            // not one a tombstone alone names (re-check i).
            for (hash, member_key) in set {
                if lattice.hashes.get(hash).map(HashFacts::of).is_some_and(|f| f.live && !f.secret) {
                    edit(member_field(hash), Some(member_key.clone()), clock);
                }
            }
            for hash in cleared {
                edit(member_field(hash), None, clock);
            }
        }
        LocalChange::BoardRemoved { id } => {
            out.records.push((Record::ItemRemoval(ItemRemoval { item: ItemKey::new(BOARDS, id), counter: clock.tick() }), None));
        }
        LocalChange::SnippetEdited { id, name, body, secret, seed } => {
            let item = ItemKey::new(SNIPPETS, id);
            // A seed of a snippet the Nest knows says nothing — the Nest's is the snippet — but a
            // hide, made here while sync could not hear (re-check g): that is told if the Nest
            // shows it. A hide-only seed of one the Nest never had tells nobody anything.
            let hide_only = *secret == Some(true) && name.is_none() && body.is_none();
            if *seed && (lattice.items.contains_key(&item) || hide_only) {
                let shown_there = lattice.items.get(&item).is_some_and(|i| {
                    i.is_live() && i.fields.get("secret").and_then(|r| r.value.as_set()).map(String::as_str) != Some("true")
                });
                if *secret == Some(true) && shown_there {
                    out.records.push((
                        Record::ItemEdit(ItemEdit { item, field: "secret".to_owned(), value: Some(bool_text(true).to_owned()), counter: clock.tick() }),
                        None,
                    ));
                }
                return out;
            }
            let fields = [("name", name.clone()), ("body", body.clone()), ("secret", secret.map(|s| bool_text(s).to_owned()))];
            for (field, value) in fields {
                let Some(value) = value else { continue };
                out.records.push((
                    Record::ItemEdit(ItemEdit { item: item.clone(), field: field.to_owned(), value: Some(value), counter: clock.tick() }),
                    None,
                ));
            }
        }
        LocalChange::SnippetRemoved { id } => {
            out.records.push((Record::ItemRemoval(ItemRemoval { item: ItemKey::new(SNIPPETS, id), counter: clock.tick() }), None));
        }
    }
    out
}

/// Whether an import's row `row_id` alone keeps `slot`'s clip live in the Nest — what undoing that
/// import may tombstone ([`LocalChange::ImportUndone`]): some claim lives above the tombstone, every
/// one that does is that row's, and no Mac but this one (`own`) has counted a copy of the clip. The
/// copies are asked too because a Mac that applied the import's insert keeps its id for its own row
/// (`store_history::upsert_clip`), and a copy it makes later is a claim under that same id.
fn brought_by_import_alone(slot: &HashState, row_id: &str, own: &str) -> bool {
    let tombstone = slot.tombstone.as_ref().map(|t| t.existence_lamport);
    let mut live = slot.claims.iter().filter(|(_, claim)| claim.lives_above(tombstone).next().is_some()).peekable();
    live.peek().is_some()
        && live.all(|(id, _)| id == row_id)
        && slot.copies.components().iter().all(|((device, _), copies)| *copies == 0 || device == own)
}

/// A register the lattice holds for the clip's current life: set, and stamped above its tombstone.
fn holds_now<T>(register: &super::merge::Stamped<FieldValue<T>>, incarnation: u64) -> bool {
    !matches!(register.value, FieldValue::NeverSet) && register.stamp.counter > incarnation
}

/// What "Erase everything" names, as `lattice` holds it: every clip — live, and already deleted,
/// through `view.pending`, which carries a dead hash's registers, so another Mac's held copy of it
/// is erased (`apply::plan`) — and every clip a board names, arrived here or not, so a membership
/// synced in before its clip neither outlives the erase nor shows the clip when it arrives. And
/// the live boards and snippets, where the erase takes them (the owner's ruling 3 of 2026-10-29,
/// `store::boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS`), by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EraseScope {
    pub hashes: Vec<String>,
    pub boards: Vec<String>,
    pub snippets: Vec<String>,
}

/// [`EraseScope`], as `lattice` holds it.
pub fn erase_scope(lattice: &MergeState) -> EraseScope {
    let view = resolve(lattice);
    let named = lattice
        .items
        .iter()
        .filter(|(key, _)| key.collection == BOARDS)
        .flat_map(|(_, item)| item.fields.keys().filter_map(|f| f.strip_prefix(MEMBER_PREFIX)));
    let mut hashes: BTreeSet<&str> = view.clips.keys().chain(view.pending.keys()).map(String::as_str).collect();
    hashes.extend(named);
    let live = |collection: &str| -> Vec<String> {
        if crate::store::boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS {
            return Vec::new();
        }
        lattice.items.iter().filter(|(k, i)| k.collection == collection && i.is_live()).map(|(k, _)| k.id.clone()).collect()
    };
    EraseScope { hashes: hashes.into_iter().map(str::to_owned).collect(), boards: live(BOARDS), snippets: live(SNIPPETS) }
}

/// An erase's records: each clip of the scope tombstoned at one stamp, `at` its time; each board
/// and snippet of it removed at that stamp, so the next round does not bring a board or a snippet back
/// from the other Macs (an edit made on another Mac after it read this is above it, and that
/// board comes back whole, as a note does); and the notice that says who erased and when — which
/// is also what makes the other Macs ERASE what the tombstones name rather than hold it for ⌘Z
/// (`apply::plan`'s `erases`). Clear history on quit is this Mac's alone and sends none of this.
fn erase_records(at: &str, device_name: &str, scope: &EraseScope, clock: &mut Clock, own: &str, out: &mut Translated) {
    let stamp = clock.tick();
    for hash in &scope.hashes {
        out.records.push((Record::Tombstone(Tombstone { hash: hash.clone(), deleted_at: at.to_owned(), existence_lamport: stamp }), None));
    }
    let removed = scope.boards.iter().map(|id| ItemKey::new(BOARDS, id)).chain(scope.snippets.iter().map(|id| ItemKey::new(SNIPPETS, id)));
    for item in removed {
        out.records.push((Record::ItemRemoval(ItemRemoval { item, counter: stamp }), None));
    }
    let item = ItemKey::new(NOTICES, &format!("erased {own} {stamp}"));
    for (field, value) in [("erased_at", at.to_owned()), ("device_name", device_name.to_owned())] {
        out.records.push((
            Record::ItemEdit(ItemEdit { item: item.clone(), field: field.to_owned(), value: Some(value), counter: clock.tick() }),
            None,
        ));
    }
}

/// One clip as an insert: that it exists, how often this Mac copied it, and its content.
///
/// AN INSERT SAYS WHAT A COPY SAYS, AND NO MORE. Its pin, name and letter come from this Mac's row
/// only where the lattice holds nothing for the clip's current life; where it does, the insert
/// repeats the lattice's pin and says nothing about the name or the letter. Otherwise a copy —
/// or a Mac joining with a history of its own, whose seed is stamped after the pull that brought
/// the other Mac's pins — would carry this Mac's stale row above them, and unpin what the user
/// pinned elsewhere. Measured by `a_mac_joining_with_history_unpins_nothing_the_other_mac_pinned`.
/// Pinning, naming and lettering are their own changes, stamped in their own records.
///
/// `seeded` is a seed's copy count: a row that was here before sync, which counts its copies
/// already (`seeding_keeps_the_copy_counts_each_mac_already_had`).
#[allow(clippy::too_many_arguments)]
fn capture(
    clip: &LocalClip,
    seeded: Option<u64>,
    lattice: &MergeState,
    clock: &mut Clock,
    own: &str,
    key: &NestKey,
    policy: &Policy,
    applied_a_delete: &dyn Fn(&str) -> bool,
    out: &mut Translated,
) {
    // What may travel: a clip that also carries text of its own goes without its file-reference
    // flavours (`shareable`); one that is only a reference was refused by `admit` and is not here.
    let Some(clip) = shareable(clip) else { return };
    let clip = LocalClip { secret: false, ..clip };
    let slot = lattice.hashes.get(&clip.hash);
    // The incarnation is the tombstone this Mac knows; a copy above it starts a new life.
    let tombstone = slot.and_then(|s| s.tombstone.as_ref());
    let incarnation = tombstone.map_or(0, |t| t.existence_lamport);
    let live = slot.is_some_and(|s| s.claims.values().any(|c| tombstone.is_none_or(|t| c.existence_lamport() > t.existence_lamport)));
    // A SEED IS NOT A COPY MADE NOW (security #6). It is what this Mac already had — a history from
    // before it joined, a `dibs.db` restored from before sync, a folder changed — and it is
    // stamped after the round's pull, so above every tombstone that pull folded. A clip deleted or
    // erased everywhere stays so: THE TOMBSTONE WINS, and the row stays on this Mac, which never
    // asked for it to go — unless this Mac APPLIED that delete (`sync_applied` says sync took the
    // clip off it), when a copy live here now was made after it: a new life, published. Not for an
    // import (F5-2): its row is another app's old history, made after nothing, and `to_records`
    // asks this rule with an `applied_a_delete` that never says yes. No clock
    // is compared across Macs (rc-s1): this Mac's "last copied" against another Mac's "deleted at"
    // was a wall clock against a wall clock, and a Mac whose clock ran fast published a clip every
    // other Mac had deleted.
    if seeded.is_some() && !live && tombstone.is_some() && !applied_a_delete(&clip.hash) {
        return;
    }
    // THE RULING OF 2026-10-28: a new life's first copy is this one. A clip nobody has brought back
    // is plainly a new life; one another Mac brought back first is too, for a row of this Mac's that
    // dates from before the delete — a revival from the delete window keeps its old first copy.
    let new_life = tombstone.is_some_and(|t| !live || clip.first_copied_at.as_str() <= t.deleted_at.as_str());
    let own_count = slot.and_then(|s| s.copies.components().get(&(own.to_owned(), incarnation)).copied()).unwrap_or(0);
    let copy_count = match seeded {
        // A seed counts what this Mac counted, once: a second seed of the same row adds nothing.
        Some(copies) if own_count == 0 => copies.max(1),
        Some(_) => own_count,
        None => own_count + 1,
    };
    let pinned = match slot {
        Some(s) if holds_now(&s.pinned, incarnation) => s.pinned.value.as_set().copied().unwrap_or(clip.pinned),
        _ => clip.pinned,
    };
    let pin_alias = match slot {
        Some(s) if holds_now(&s.pin_alias, incarnation) => None,
        _ => clip.pin_alias.clone(),
    };
    let label = match slot {
        Some(s) if holds_now(&s.label, incarnation) => None,
        _ => clip.label.clone(),
    };
    let (content, blobs) = content_of(&clip, key, policy.max_blob_bytes);
    let insert = Insert {
        hash: clip.hash.clone(),
        id: clip.id.clone(),
        copy_count,
        incarnation,
        first_copied_at: if new_life { clip.last_copied_at.clone() } else { clip.first_copied_at.clone() },
        last_copied_at: clip.last_copied_at.clone(),
        existence_lamport: clock.tick(),
        utis: clip.utis.iter().cloned().collect(),
        preview: clip.preview.clone(),
        provenance: Provenance { source_bundle_id: clip.source_bundle_id.clone(), source_name: clip.source_name.clone() },
        pinned,
        pin_alias,
        meta_json: label_meta(&label),
    };
    out.records.push((Record::Insert(Box::new(insert)), Some(content)));
    out.blobs = blobs;
}

/// The settings that sync unless the user chooses otherwise: how Dibs looks and behaves, and
/// nothing that names this Mac — no folder, no path, no login item, no hotkey (keyboards differ),
/// no AI provider (a key lives in this Mac's Keychain), and no `sync.*` key, which would let one
/// Mac turn sync off on another. None of it is in [`NEVER_SYNCED`] — asserted, with every key of
/// the schema given a decision, by `tests/sync_scope.rs`.
///
/// 0.3.0's settings stay out (the ruling of 2026-10-29): `shortcuts.*` and `agenda.*` are one
/// Mac's library and permissions, and the `ai.*` keys 0.3.0 changed would count as the user's
/// choice on the other Mac. The ignored-apps list and its polarity are both here, and travel as
/// one pair ([`IGNORED_APPS_PAIR`]). The other capture filters sync only when chosen (the
/// orchestrator's ruling, same day): `clipboard.ignoredRegexps` holds literal secrets — a pattern
/// is often the very token it refuses — and `clipboard.concealedTypeExceptions` would let another
/// Mac weaken what this one refuses to record.
pub const DEFAULT_SYNCED_SETTINGS: &[&str] = &[
    "appearance.highlightMatches",
    "appearance.highlightStyle",
    "appearance.showApplicationIcons",
    "appearance.showFooter",
    "appearance.showSpecialSymbols",
    "appearance.textSize",
    "behavior.keepOpenAfterPaste",
    "behavior.numericShortcutsEnabled",
    "behavior.pasteAutomatically",
    "clipboard.ignoredApps",
    "clipboard.ignoredAppsInverted",
    "clipboard.keepDeletedForDays",
    "clipboard.searchMode",
    "clipboard.sortBy",
    "snippets.dateFormat",
    "snippets.timeFormat",
    "stacks.joinSeparator",
];

/// The parts of a [`Translated`] the engine stores, keyed so tests can read them.
pub fn records_only(t: &Translated) -> Vec<Record> {
    t.records.iter().map(|(r, _)| r.clone()).collect()
}

/// Counts of what [`admit`] refused, by reason, for the status line ("3 hidden clips stayed on this
/// Mac") and for the privacy census.
pub fn tally(refusals: &[Refusal]) -> BTreeMap<&'static str, usize> {
    let mut out = BTreeMap::new();
    for r in refusals {
        let name = match r {
            Refusal::Hidden => "hidden",
            Refusal::ConcealedType(_) => "concealed",
            Refusal::ExcludedApp(_) => "excluded app",
            Refusal::NotASyncedSetting(_) => "setting not synced",
            Refusal::NeverSyncedSetting(_) => "setting never synced",
            Refusal::NothingToTell => "nothing to tell",
            Refusal::FileReference => "file reference",
            Refusal::DerivedFromKeptHere => "made from a clip kept here",
            Refusal::UncertainSecret(crate::capture::secrecy::Uncertain::PasswordManager { .. }) => "password manager",
            Refusal::UncertainSecret(crate::capture::secrecy::Uncertain::MarkedConcealed) => "marked concealed",
        };
        *out.entry(name).or_insert(0) += 1;
    }
    out
}
