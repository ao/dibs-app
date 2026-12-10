//! Sync as the app runs it: one [`SyncService`], its engine, its rounds, its status.
//!
//! The engine is the round; this is everything around it that the app needs and the engine must
//! not know: the settings that turn sync on and say where, the secret in the Keychain, the device
//! id derived from this Mac's hardware, the first publish of this Mac's existing history, joining
//! another Mac's sync with its code, and the background loop that runs rounds and tells the UI.
//!
//! # READY BY DEFAULT, AND NOTHING LEAVES A MAC ALONE — the owner's ruling 1 of 2026-10-29
//!
//! "Ready by default": a Mac with no key has nothing in any folder and nothing to send, so at a
//! start it reads neither iCloud Drive nor the chosen folder and writes nothing to the Keychain — no
//! macOS prompt at launch for a feature that is not sending anything (upgrade-sync-ux #21). The
//! status says sync is ready (`NoticeKind::Ready`). The key, and the folder, are made when the user
//! asks for something that needs them: "Show recovery code" (to add a Mac), the backup switch
//! (`sync.backup`), "Start a new synced copy here"; or typed in, with another Mac's code
//! ([`SyncService::join`]).
//!
//! With a key, this Mac's registry entry is written to the folder — sealed, a name and a version —
//! so a second Mac finds the Nest and a join can check its code. NOTHING ELSE IS UPLOADED — no
//! segment, no blob, no seed — until a second Mac has joined this Nest
//! ([`PublishingReason::AnotherMac`], seen in the registry, and kept) or the user turns on
//! `sync.backup` ([`PublishingReason::Backup`]). Until then a hook costs nothing ([`tell`]) and the
//! engine publishes nothing (`Engine::set_publishing`). When a second Mac joins, this one reconciles
//! — seeds its history — and publishes, in the round that saw it. The status says which
//! ([`PublishingView`]).
//!
//! A Mac that never set sync up — no key ever held here (`Nests::set_up`) — reads neither the
//! Keychain nor iCloud Drive at a start (the final round's L3): it is Ready without asking.
//!
//! # A COPY IN THE FOLDER STILL HEARS WHAT IS REMOVED (the orchestrator's ruling 6)
//!
//! A Mac alone whose copy is in the folder — the backup kept one, then was turned off — sends no
//! new content there, but still sends its removals: a delete, a hide, an erase ([`is_removal`]), so
//! a Mac that joins later never shows what was removed here since. What was queued and not sent
//! when the backup went off goes back to this Mac unless it is a removal. Turning the backup off
//! asks to remove the copy ([`SyncService::remove_copy`]), yes by default.
//!
//! On a Mac where iCloud Drive is off there is no such folder; that is a Mac where sync cannot start
//! yet, said in Settings › Sync ("turn on iCloud Drive, or choose a folder") with no banner. A folder
//! the user CHOSE that has gone missing is a problem, and is reported — and tried again each round.
//!
//! # A START DROPS NOTHING, AND A FAILED ONE TRIES AGAIN (upgrade #3)
//!
//! The queue's door ([`Intake`]) is opened as soon as the key is read — before the folder is looked
//! at, the engine opened or anything waited for — and stays open across restarts while the key is
//! the same. So a change made while a start is under way, while the folder's drive is unplugged or
//! iCloud Drive is off, is queued durably, and a hide then takes back what was queued before it. A
//! start that could not run for a reason that passes tries again at the next round. A change that
//! could not be queued at all (the Keychain refused the key, the database the write), and every
//! change made with sync off, is caught by the RECONCILE: at the next start that can, this Mac's
//! history is compared with the lattice as it last committed it, and what differs is queued — a
//! clip new to the Nest is seeded, one hidden, pinned, named or lettered here is told, and so is
//! every note deleted here and every clip, board and snippet deleted here while it is still in the
//! delete window ([`SyncService::reconcile_page`]). One erased here past that window while sync
//! could not hear is this Mac's alone, as an eviction is: nothing left on this Mac says it was the
//! user's delete. A first start, a join and a folder change are reconciles too.
//!
//! # THE SEED IS PAGED, AFTER THE PULL, AND FAILS OUT LOUD (upgrade #6, security #6)
//!
//! A page of [`SEED_PAGE`] clips at a time, each page one transaction, from the sync thread — never
//! the whole history in one transaction or in memory, so the store's own writes go on between pages
//! and a capture never waits for a seed. It is queued before a round's pull and stamped after it,
//! below every tombstone: a clip deleted or erased on another Mac is never brought back by a seed
//! (`local::to_records`), and none is stamped while another Mac's file is still on its way
//! (`Engine::round`). A page that cannot be saved is a Problem ([`Problem::NotSaved`]), tried again
//! every round, and the footer says "Syncing…" while one is still to come — never "Synced" over a
//! Nest that holds none of the history.
//!
//! # A SECOND MAC DOES NOT START A SECOND NEST
//!
//! Before this Mac makes a key it looks: a folder that already holds a plausible registry of another
//! key is somebody's Nest, and the status asks for that Mac's recovery code instead (or for the
//! user's explicit "Start a new synced copy here", the way out when the code is lost).
//!
//! ONLY WHAT OPENS UNDER A KEY IS BELIEVED ABOUT THAT KEY ([`owners_of`]; sync-security #8). A
//! retirement or a registry naming this Mac's key counts only if it opens under the key; one naming
//! another key cannot be checked here, so it is never evidence that a Nest ended — a planted
//! "retired" file must not let a second Nest start beside a live one — and a Mac whose own Nest is
//! authenticated in the folder is never stopped by files it cannot open. What a file of another key
//! can do is limited to what a keyless Mac cannot avoid: a sentence that says "if it is one of your
//! Macs", and a join that refuses any code that opens nothing in the folder.
//!
//! # WHAT JOINING DOES
//!
//! The typed code must open a Mac's registry in the folder (upgrade-sync-ux #9): a stale code, or
//! another folder's, is refused before anything changes. Then it becomes the secret (in the
//! Keychain), this Mac's objects under any old key are removed from the folder (it is leaving that
//! Nest), and this Mac's own history is reconciled into the Nest — the same seed a first start does
//! — so the joined Nest gets it and this Mac gets theirs.
//!
//! # A MAC WAS LOST (the owner's ruling 2; sync-security #15)
//!
//! [`SyncService::lost_mac`]: the Nest's key is retired with a statement every Mac holding it reads
//! and honours (it stops, removes its files and forgets the key) — the lost one too, if it ever runs
//! again — and a new Nest starts in the same folder under a new key whose recovery code only the
//! Macs that remain are given. The lost Mac keeps what it already had; nothing written from now on
//! is sealed with a key it holds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use serde::Serialize;

use super::apply::{self, LocalHistory};
use super::backend::local_folder::{validate_folder, validate_folder_unwritten, validate_parent_of_nest, FolderGuards, FolderProvider, LocalFolder, PlainFolder};
use super::backend::Nest;
use super::crypto::{self, AtRestKey, KeyId, NestKey, RecoveryCode};
use super::devices::derive_device_id_for;
use super::engine::{Config, DeviceSummary, Engine, PauseReason, Problem, SyncNote, SyncState};
use super::intake::{self, QueueCache};
use super::keys::{self, Shape};
use super::local::{self, ClipFacts, Derivation, HashFacts, LocalChange, LocalClip, LocalFlavor, Policy};
use super::merge::{FieldValue, MergeState, Stamped};
use super::persist::{self, SyncDb};
use super::store_history::StoreHistory;
use super::{HostIdentity, KeyStorage, SyncSecrets};
use crate::settings::Settings;
use crate::store::{boards, clips, notes, snippets, Store};

pub const ENABLED_KEY: &str = "sync.enabled";
pub const FOLDER_KEY: &str = "sync.folder";
pub const MAX_BLOB_KEY: &str = "sync.maxBlobBytes";
pub const EXCLUDE_APPS_KEY: &str = "sync.excludeApps";
pub const SETTINGS_KEY: &str = "sync.settings";
/// "Keep a copy in the sync folder even with one Mac": publish before a second Mac joins.
pub const BACKUP_KEY: &str = "sync.backup";

/// The folder inside iCloud Drive a default Nest lives in. Visible in Finder, where the user can
/// see it and delete it; see `docs/superpowers/sync-two-mac-test-plan.md` for why not the app's own
/// iCloud container. Named for Dibs in 0.5.1, before sync had been set up on any Mac, and pinned
/// from here: every Mac syncing finds the others' files by this name, and another one splits them
/// into two Nests (`tests/identity.rs`).
pub const ICLOUD_FOLDER_NAME: &str = "Dibs Sync";

/// iCloud Drive's folder, under the home folder.
pub const ICLOUD_DRIVE_IN_HOME: &str = "Library/Mobile Documents/com~apple~CloudDocs";

/// The oldest macOS sync runs on (providers.md R7, the orchestrator's ruling 5): on 13 iCloud Drive
/// keeps another Mac's files as hidden `.<name>.icloud` stubs, not the dataless files Dibs
/// reads, so a Mac there would show a shorter history without a word. Dibs itself still runs
/// on 13.
pub const SYNC_NEEDS_MACOS: u32 = 14;

/// iCloud Drive's folder for `home`.
pub fn icloud_root(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|h| h.join(ICLOUD_DRIVE_IN_HOME))
}

/// The most changes one transaction of a seed — a reconcile, a Clear's deletes, an undo's restores
/// — queues: a page of the history, so no one transaction holds the database for the whole of it.
pub const SEED_PAGE: usize = 500;

/// How often, in rounds, the retention's removals are looked for when the store said nothing.
const RETENTION_EVERY: u32 = 60;

/// How many times a quit looks for the engine before it leaves "Clear history when Dibs quits"'s
/// forgetting to the next start: once — a quit never waits for a round (the final round's L14).
const QUIT_ATTEMPTS: u32 = 1;

/// What the UI is sent: the engine's status, and what only the service knows. The webview's type
/// is GENERATED from this one (`packages/api/src/generated/SyncStatusView.ts`), so the two cannot
/// drift — the hand-written copy had already lost `notice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SyncStatusView {
    pub enabled: bool,
    pub state: SyncState,
    pub paused: Option<PauseReason>,
    pub problems: Vec<Problem>,
    pub pending: usize,
    pub devices: Vec<DeviceSummary>,
    pub notes: Vec<NoteView>,
    #[ts(type = "Record<string, number>")]
    pub kept_here: std::collections::BTreeMap<String, usize>,
    pub last_round_at: Option<String>,
    pub folder: Option<String>,
    pub folder_is_i_cloud: bool,
    pub key_storage: Option<KeyStorageView>,
    /// Why sync is not running although it is on — iCloud Drive off, another Mac's code needed.
    pub notice: Option<String>,
    /// What `notice` is about, so the footer and the banner can place it (upgrade-sync-ux #5).
    pub notice_kind: Option<NoticeKind>,
    /// Whether this Mac holds a sync key — a Nest of its own, which "Erase synced data", "Show
    /// recovery code" and "A Mac was lost…" act on, with sync on or off. `None`: not read yet (sync
    /// is off, and the Keychain is read only when Settings › Sync asks — `SyncService::check_key`).
    pub has_key: Option<bool>,
    /// Whether this Mac uploads anything, and why (the owner's ruling 1). The UI reads `allowed`.
    pub publishing: PublishingView,
    /// The service that carries the folder, named as a person would (providers.md R1, R3), with
    /// how to keep it downloaded and what to know about it; `None` with no folder.
    pub provider: Option<super::providers::ProviderView>,
    /// The Macs whose files have all gone from the folder and that this Mac waits for, by name
    /// (an empty name: one it never knew the name of) — a folder tidied by hand — while the wait
    /// lasts and nothing is sent (`Engine::holding_for`; the final round's L13).
    pub waiting_for: Vec<String>,
    /// The retirement this Mac read and stopped for, while that is the news: who, and whether it
    /// was "A Mac was lost…" (the final round's L12).
    pub retirement: Option<RetirementView>,
}

/// A retirement this Mac read: the Mac that wrote it, in its own words, and whether it was "A Mac
/// was lost…" — then that Mac shows the new recovery code to type here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncRetirement")]
pub struct RetirementView {
    pub by: String,
    pub lost: bool,
}

/// One folder the provider picker offers (stream FX-P's item 6, the owner's ruling 4): a cloud
/// folder on this Mac, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncFolderChoice")]
pub struct FolderChoice {
    /// The folder sync would use: a `Dibs Sync` inside the provider's own. Not made until chosen.
    pub path: String,
    /// iCloud Drive's `Dibs Sync`, the default: chosen as no folder at all (`sync_set_folder(null)`).
    pub is_default: bool,
    /// Where this Mac syncs now.
    pub current: bool,
    pub provider: super::providers::ProviderView,
}

/// What checking a folder found (item 6): the folder sync would use there, who carries it, and what
/// will happen there, sentence by sentence. Checking makes nothing in the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncFolderCheck")]
pub struct FolderCheck {
    pub folder: String,
    pub provider: super::providers::ProviderView,
    pub sentences: Vec<String>,
}

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncNoticeKind")]
pub enum NoticeKind {
    /// On, with no key yet: nothing has left this Mac, and nothing does until the user adds a Mac
    /// or turns the backup on (the owner's ruling 1).
    Ready,
    /// iCloud Drive is off, or this Mac has none.
    #[serde(rename = "iCloudOff")]
    ICloudOff,
    /// The folder holds synced data under a code this Mac does not have.
    AnotherMac,
    /// iCloud is still downloading the folder's registry.
    Downloading,
    /// The Keychain refused the key, or a new one.
    Keychain,
    /// Sync could not start for another reason; the notice says which.
    CouldNotStart,
    /// Running. Another copy of Dibs set up sync in this folder too, and by the folder's own order
    /// (`owners_of`'s lowest key id) the user should type THIS Mac's code on it.
    AlsoHereGiveCode,
    /// Running. As above, and the user should type ITS code here.
    AlsoHereJoinIt,
    /// Running. iCloud Drive made a second "Dibs Sync" folder.
    SecondFolder,
    /// This Mac runs macOS 13: sync needs 14 or later (providers.md R7, the orchestrator's ruling
    /// 5), so it makes nothing and stays off. Dibs itself runs.
    NeedsNewerMacos,
    /// `settings.json` could not be read (the safe mode, `startup::for_settings`): sync is off and
    /// its verbs wait, because which folder the user chose is not known (the final round's L8).
    SafeMode,
    /// Running. The folder holds a root `meta/` or `blobs/`: files of a test build of 0.4.0, in a
    /// layout this version does not read (the providers re-check's #14).
    TestBuild,
    /// A joined Mac's folder is on a drive or a share that is not connected (#11).
    FolderAway,
    /// A joined Mac's folder has not come after [`FOLDER_WAIT_ROUNDS`] rounds: "Start a new synced
    /// copy here" is offered (#11).
    FolderNeverArrived,    /// A joined Mac's key opens nothing in its folder but opens its copy in another of this Mac's
    /// cloud folders: "Sync through Dropbox" is offered, never a copy of its own (P1).
    KeyOpensElsewhere,
}

/// How many rounds a joined Mac waits for its folder before it offers to start the synced copy
/// itself (#11): the vanished-Mac stop's floor of twenty syncs.
pub(crate) const FOLDER_WAIT_ROUNDS: u32 = 20;

/// Whether this Mac publishes its history to the sync folder, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncPublishing")]
pub struct PublishingView {
    pub allowed: bool,
    pub reason: PublishingReason,
    /// Alone, this Mac published to the folder it syncs through — the backup kept a copy there —
    /// so it still sends what is deleted, hidden or erased here, and nothing new, until that copy
    /// is removed (the orchestrator's ruling 6).
    pub copy_in_folder: bool,
}

/// Why this Mac publishes, or does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncPublishingReason")]
pub enum PublishingReason {
    /// Another Mac has joined this Nest: what is copied here goes to it.
    AnotherMac,
    /// No other Mac has joined, and the user chose to keep a copy in the folder anyway
    /// (`sync.backup`).
    Backup,
    /// This Mac is alone in its Nest: nothing leaves it until another Mac joins with the code.
    OneMac,
}

/// Where the Nest's secret is kept, which decides what Settings tells the user about another Mac.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "KeyStorage")]
pub enum KeyStorageView {
    #[serde(rename = "iCloudKeychain")]
    ICloudKeychain,
    #[serde(rename = "thisMac")]
    ThisMac,
}

/// A note as the UI shows it: with the clips' own names, never their hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncNote")]
pub enum NoteView {
    AliasMoved { id: String, letter: String, from_title: String, to_title: String },
    HistoryErased { id: String, device_name: String, erased_at: String },
    /// A board or a snippet shown under another name by the suffix rule: `item` is `board` or
    /// `snippet`, `name` what it was called, `shown_as` what it is shown as on every Mac.
    NameTaken { id: String, item: String, name: String, shown_as: String },
    /// A change that could not be sent (D14): `item` is `note`, `snippet`, `board`, `setting` or
    /// `clip`; `title` the item's own name here — empty for a hidden one, or one gone — and `why`.
    NotSent { id: String, item: String, title: String, why: String },
}

/// What the service needs from the app.
pub struct Deps {
    pub store: Arc<Store>,
    pub settings: Arc<Settings>,
    pub secrets: Arc<dyn SyncSecrets>,
    pub host: Arc<dyn HostIdentity>,
    /// The provider for iCloud Drive (placeholders, downloads, coordination); a plain folder is
    /// used for any other.
    pub icloud: Arc<dyn FolderProvider>,
    /// `~/Library/Mobile Documents/com~apple~CloudDocs`, when this Mac has one.
    pub icloud_root: Option<PathBuf>,
    pub db_path: PathBuf,
    pub blob_root: PathBuf,
    pub guards: FolderGuards,
    /// This Mac's name for the devices list, when it is known up front; see `computer_name`.
    pub device_name: String,
    pub app_version: String,
    pub folder_dialog: Option<Arc<dyn crate::platform::FolderDialog>>,
    /// The wall clock, for what is measured against a day — the retention's cutoff
    /// (`clipboard.purgeAfterDays`) — and nothing else. A test sets it.
    pub clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>,
    /// How to read this Mac's name, when `device_name` is not given: once, on the sync thread —
    /// it runs `scutil`, which the launch's setup on the main thread must not wait for.
    pub computer_name: Option<fn() -> String>,
}

struct Running {
    engine: Engine,
    history: StoreHistory,
    /// The id of the key the engine runs under: what a retirement it reads retired.
    key: crypto::KeyId,
    /// The key itself, for what the folder says beside this Nest, looked at again while it runs
    /// ([`SyncService::refresh_folder_notice`]).
    nest_key: NestKey,
}

/// The service's own door to the queue: a connection of its own, so a hook never waits for a
/// round, which on iCloud Drive can take seconds (`sync::intake`'s module comment). Open whenever
/// sync is on and the key has been read, running or not; what a change is judged against is the
/// lattice as the database holds it (`persist::SyncDb` is a `local::Held`), so it keeps no copy.
struct Intake {
    conn: rusqlite::Connection,
    at_rest: AtRestKey,
    key_id: KeyId,
    policy: Policy,
    cache: QueueCache,
}

#[derive(Default)]
struct Inner {
    running: Option<Running>,
    key_storage: Option<KeyStorage>,
    notice: Option<String>,
    problems: Vec<Problem>,
    paused: bool,
    /// Sync could not start for a reason that passes — the folder's drive unplugged, iCloud Drive
    /// off, iCloud still downloading the registry, the Keychain refusing — so the next round tries
    /// again.
    retry_start: bool,
    /// What the running sync was started from ([`SyncService::start_key`]): a second start with
    /// the same opens nothing again.
    started_with: Option<String>,
    /// Why the last page of the reconcile could not be saved, until one can.
    not_saved: Option<String>,
    rounds: u32,
    /// What the notice above is about, with the very text it was said with: a notice written
    /// without a kind is `NoticeKind::CouldNotStart` ([`SyncService::view`]).
    notice_kind: Option<(NoticeKind, String)>,
    /// Whether the Keychain holds a key, as last read.
    has_key: Option<bool>,
    /// The copies the running engine's Nest told it are set aside, as last written to
    /// `sync-nests.json` (`Nests::told`): written again only when that changes.
    told_seen: BTreeSet<crypto::KeyId>,
    /// The Keychain refused the key this many starts in a row, and the next start that may ask it
    /// again ([`KEYCHAIN_WAITS`]): a locked keychain asks the user each time it is read, so it is not
    /// read every round (the final round's L2). "Sync now" asks at once.
    keychain_refusals: u32,
    keychain_next: Option<std::time::Instant>,
    /// The retirement read by the last round that stopped for one, while it is the news.
    retirement: Option<RetirementView>,
    /// The Macs this one synced with that say they left this folder, by id and name, until the
    /// user says they meant it ([`Problem::LeftFolder`], [`SyncService::dismiss_left`]).
    leavers: Vec<(String, String)>,
    /// The newest file this Mac put in the folder, asked of its provider each round until it is
    /// uploaded ([`SyncService::check_uploads`]), and what the provider said refused it.
    watching: Option<PathBuf>,
    not_uploading: Option<String>,
    /// The rounds a joined Mac has waited for its folder to come, in a row (#11).
    folder_waits: u32,
}

/// How long a start waits before it asks the Keychain again after the `n`th refusal in a row: a
/// minute, then two, four, eight, sixteen, and half an hour from then on.
const KEYCHAIN_WAITS: [u64; 6] = [1, 2, 4, 8, 16, 30];

/// Say `text` as the notice, of `kind`.
fn say(inner: &mut Inner, kind: NoticeKind, text: &str) {
    inner.notice = Some(text.to_owned());
    inner.notice_kind = Some((kind, text.to_owned()));
}

/// A setting the service changed itself — sync turned off by a retirement, on by a join — told to
/// every open surface as `settings:changed`, so Settings' switch follows (upgrade-sync-ux #18).
pub type SettingsChanged = Arc<dyn Fn(&str, &serde_json::Value) + Send + Sync>;

/// An "Erase everything" this Mac could not queue for the other Macs — the Keychain refused the
/// key, the sync database refused the write — and why. The Erase sheet promised the other Macs
/// would erase, so this is said (`Problem::EraseNotSent`) with a retry, and NO ROUND RUNS while it
/// stands: a round would fold and stamp what came after the erase, so the erase sent later would
/// cover more than the user erased, and an edit made on another Mac would bring an erased clip
/// back here. Kept in `sync_state` unsealed — it holds no clip, only a time, this Mac's name and a
/// reason — so it outlives a relaunch, and needs no key to write, which is what failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnsentErase {
    at: String,
    device_name: String,
    why: String,
    /// An erase carried into a new synced copy after "A Mac was lost…" that could not be queued
    /// there: what it erases, as the OLD copy held it — read once, before that copy was retired, and
    /// never again readable — sealed with the new copy's key (it names clips' hashes), as hex. Kept
    /// so "Try again" carries it, rather than erasing nothing a Mac alone can tell (the final
    /// round's L4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carried: Option<String>,
    /// The id of the key this Mac synced under when it erased (`sync_state`'s `key_id`, read
    /// without the key): the copy whose Macs were promised the erase. Sent only there — a Mac that
    /// has since joined another copy does not erase that one's Macs (the re-check's #13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

/// [`UnsentErase`]'s `sync_state` key.
const UNSENT_ERASE: &str = "unsent_erase";
/// `sync_state`: `another_mac` once a second Mac has been seen in this Nest's registry (ruling 1).
/// Unsealed: it says nothing about any clip.
const PUBLISHING: &str = "publishing";
/// `sync_state`: where the reconcile is ([`Reconcile`]), while one is to do. Unsealed: a phase, a
/// time and a row id, nothing of a clip's content.
const RECONCILE: &str = "reconcile";
/// `sync_state`: `1` while the user has paused sync, so a relaunch keeps the pause.
const PAUSED: &str = "paused";
/// `sync_state`: `1` while an erase carried into a new synced copy waits to be published there
/// (`LocalChange::ErasedCarried`, [`SyncService::lost_mac`]). Unsealed: a flag.
const CARRYING: &str = "carrying_erase";
/// `sync_state`: the folder this Mac last stamped a change for, under this key — so its copy is
/// there (the orchestrator's ruling 6), and alone it still sends its removals there. Unsealed: a
/// path the settings hold too. Gone with the rest of `sync_state` when the key changes.
const PUBLISHED_IN: &str = "published_in";
/// `sync_state`: the Macs whose leaving this folder was said and seen (`Problem::LeftFolder`), as
/// a JSON list of device ids. Unsealed: ids every registry header names.
const LEFT_SEEN: &str = "left_seen";
/// `sync_state`: the other Macs this one has listed in this folder, id to name, so one that leaves
/// while this Mac is not running is said too. Unsealed, as the engine's heads keep the same names.
const LISTED: &str = "listed_macs";
/// What an erase carried into a new copy is sealed under (`UnsentErase::carried`): it opens as that
/// and as nothing else.
const CARRIED_AAD: &[u8] = b"dibs carried erase";
/// `sync_state`: where the removals' reconcile is ([`Pass::Removals`]), while one is to do: what a
/// Mac alone with its copy in the folder did while sync could not hear (the re-check's #1).
/// Unsealed, as [`RECONCILE`] is.
const REMOVALS_PASS: &str = "reconcile_removals";
/// `sync_state`: the clips whose stamped records entering removals mode sent as stubs, sealed
/// (they are content hashes): the next whole reconcile seeds each again, so the Macs that join get
/// what the stub left out (the re-check's #17).
const RESEED: &str = "reseed";
const RESEED_AAD: &[u8] = b"dibs reseed";
/// What a Mac alone answers on a move while its copy is in the folder (the re-check's #3).
const COPY_MOVE_ASKS_FIRST: &str = "This Mac's encrypted copy is in its sync folder. To move it, choose Choose folder… in Settings › \
     Sync, which asks first whether to remove that copy.";
/// Try again on an erase with sync off (the re-check's #13).
/// `sync_state`: `1` once sync was turned off with an erase the other Macs were not told of
/// standing — the start that turns it on again sends it (the re-check's #13). Unsealed: a flag.
const SEND_WHEN_ON: &str = "send_unsent_when_on";
const SYNC_OFF_UNSENT: &str = "Sync is off on this Mac. Turn it on, and the erase is sent to your other Macs then.";

/// Which reconcile ([`SyncService::reconcile_page`]): the whole one, when this Mac publishes, or the
/// removals' alone, when it is alone with its copy in the folder (the re-check's #1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    Full,
    Removals,
}

/// Where a reconcile is: a phase, and the last row of it done.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
struct Reconcile {
    phase: Phase,
    /// The last row done: its time and its id, in the order the phase reads its rows.
    #[serde(default)]
    after: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    /// The live clips, oldest copy first: each new to the Nest is seeded, each it holds is
    /// compared — hidden, pinned, named, lettered here.
    #[default]
    Clips,
    /// The clips deleted here and held for ⌘Z: one the Nest still shows was deleted here unheard.
    Held,
    /// Notes, boards and snippets, each narrowed against the Nest.
    Items,
    /// The notes, boards and snippets deleted here while sync could not hear
    /// (`SyncService::deleted_unheard`) — after a round has pulled, so what another Mac edited
    /// meanwhile is in the lattice they are judged against (the final re-check #9).
    Deletes,
}

/// Sync, as the app holds it: `Arc<SyncService>` in Tauri's state.
///
/// Two locks, always taken in this order: `inner` (the engine, held for a round) and `intake` (the
/// queue's door, held for one change). A hook takes only `intake`. `unsent`, an erase the other
/// Macs were not told of ([`UnsentErase`]), is taken last and alone, so an erase never waits for a
/// round to say whether it was told. The status view takes neither while a round runs.
pub struct SyncService {
    deps: Deps,
    /// Reads the boards' in-memory index again after a round applied a board or a clip
    /// (`store_history::BoardsChanged`, [`SyncService::with_boards_changed`]).
    boards_changed: Option<super::store_history::BoardsChanged>,
    /// Hears the notes a round wrote or removed (`store_history::NotesChanged`,
    /// [`SyncService::with_notes_changed`]).
    notes_changed: Option<super::store_history::NotesChanged>,
    /// Tells open cards which existing clips a sync round hid.
    hidden_clips_changed: Option<super::store_history::HiddenClipsChanged>,
    /// Tells the surfaces a setting this service changed ([`SettingsChanged`]).
    settings_changed: Option<SettingsChanged>,
    inner: Mutex<Inner>,
    intake: Mutex<Option<Intake>>,
    unsent: Mutex<Option<UnsentErase>>,
    nudge: (Mutex<bool>, Condvar),
    /// This Mac publishes ([`PublishingView`]): what a hook reads before it builds anything.
    allowed: AtomicBool,
    /// A second Mac has been seen in this Nest.
    another_mac: AtomicBool,
    /// An engine is running.
    running: AtomicBool,
    /// A start was asked for from another thread ([`SyncService::request_start`]).
    start_requested: AtomicBool,
    /// The store evicted clips since the last round ([`SyncService::note_evicted`]).
    evicted: AtomicBool,
    /// How many clips are hidden here, read on the sync thread when something may have changed it.
    hidden: AtomicUsize,
    hidden_dirty: AtomicBool,
    /// The view as it was last composed, for a caller that asks while a round runs.
    last_view: Mutex<Option<SyncStatusView>>,
    /// This Mac's name, read once.
    name: OnceLock<String>,
    /// A reconcile is to do (`RECONCILE`), as the view reads it without the database.
    reconciling: AtomicBool,
    /// An erase carried into a new synced copy waits to be published ([`CARRYING`]): published
    /// alone, before this Mac publishes anything else, a second Mac or not.
    carrying: AtomicBool,
    /// Held while a key is made ([`SyncService::make_key`]), so two asks at once make one key.
    keying: Mutex<()>,
    /// The provider of the folder last asked about, and the folder ([`SyncService::provider_view`]).
    provider_seen: Mutex<Option<(PathBuf, super::providers::ProviderView)>>,
    /// The macOS major version this Mac runs, when the app has said ([`SyncService::with_os_major`]).
    os_major: Option<u32>,
    /// This Mac's copy is in the folder it syncs through ([`PUBLISHED_IN`]): alone, it sends its
    /// removals there and nothing new (the orchestrator's ruling 6).
    published_here: AtomicBool,
    /// `allowed` and `published_here` are known for the key this Mac holds: read by a start that got
    /// the key (`load_publishing`), or known to be false because there is no key. Not known — a
    /// launch whose Keychain refused, a start still under way — a change is judged by what the
    /// database says without the key, and an erase is never taken for this Mac's alone (the final
    /// round's L17, L18).
    publishing_known: AtomicBool,
    /// The most changes one `record_all` was handed at once, for the tests that bound it.
    #[cfg(test)]
    largest_batch: AtomicUsize,
    /// Seconds the process clock is moved on by, for the tests of the Keychain's wait.
    #[cfg(test)]
    skew_secs: std::sync::atomic::AtomicU64,
    /// Copies the capture path told of, by clip id with how many copies of it, in the order each was
    /// first made, not queued yet ([`SyncService::record_capture`]): at most [`CAPTURES_MAX`] ids.
    /// Held only to push or to take.
    captures: Mutex<Vec<(String, u32)>>,
    /// A copy was told past [`CAPTURES_MAX`] and not kept: the next flush asks for a reconcile.
    captures_lost: AtomicBool,
    /// The clips the store's budgets evicted since the last round, by id ([`SyncService::note_evicted_clips`]):
    /// what the round forgets from sync's own copy here (D12). At most [`CAPTURES_MAX`].
    evicted_ids: Mutex<Vec<String>>,
}

/// The most clips the capture path's tells hold in memory before the sync thread queues them
/// ([`SyncService::record_capture`]). One an id — a re-copy of one already noted counts on it — so
/// only a sync thread stuck in a long round for thousands of different copies reaches it; past it,
/// a reconcile at the next flush finds what was not kept.
pub const CAPTURES_MAX: usize = 4096;

/// Beside `dibs.db`: copies are noted in memory and not queued yet ([`SyncService::record_capture`]).
/// Made with the first one noted, gone once they are queued; found at a start, a crash or a
/// force-quit lost them, and that start reconciles (the final re-check #10). A file, not a row, so
/// noting a copy never waits for the database.
const CAPTURES_PENDING_FILE: &str = "sync-captures.pending";

/// The longest the way out waits for the sync database to queue the copies still noted
/// ([`SyncService::flush_captures_on_exit`]); past it the mark stays, and the next start reconciles.
const EXIT_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const ANOTHER_MACS: &str = "This folder already has synced data from another Mac. To join it, type the recovery code shown in \
     Settings › Sync on that Mac. If none of your Macs syncs here any more, or its code is lost, choose Start a new \
     synced copy here.";
const ICLOUD_OFF: &str =
    "iCloud Drive is off on this Mac. Turn it on in System Settings › Apple Account › iCloud, or choose a folder to sync.";
const ICLOUD_DOWNLOADING: &str =
    "iCloud is still downloading the synced folder to this Mac. Sync starts when it has.";
const OWNER_STILL_CHANGING: &str =
    "The sync folder is still changing; try again when the sync app has finished.";
const BRINGING_THE_FOLDER: &str =
    "Waiting for the sync folder to arrive from your other Mac: the app that syncs it is still bringing it here. Sync starts when it has.";
const READY: &str =
    "Sync is ready. Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.";
const ALSO_HERE_GIVE_CODE: &str = "Another copy of Dibs also set up sync in this folder. If it is one of your Macs, \
     type this Mac's recovery code there, under Join, so the two sync.";
const ALSO_HERE_JOIN_IT: &str = "Another copy of Dibs also set up sync in this folder. If it is one of your Macs, \
     type the recovery code shown in its Settings › Sync here, under Join, so the two sync.";
const NO_KEY_HERE: &str = "This Mac has no sync key, so there is no synced copy of its own to erase.";
const NEEDS_MACOS_14: &str =
    "Sync needs macOS 14 or later, so it stays off on this Mac. Everything else in Dibs works, and your history stays on this Mac.";
/// Where a code, or this Mac's key, may be when it opens nothing here: anywhere macOS's folder
/// window can point (P2, P7).
const FIND_IT: &str = "If your other Mac syncs through another folder — Dropbox, OneDrive, a shared folder — choose Find it… and \
     choose that folder.";

/// Where a join looks for the code's synced copy.
enum JoinAt {
    /// This Mac's folder; one elsewhere is named, not moved to.
    Here,
    /// This Mac's folder, or the one elsewhere it opens in ("Join through Dropbox").
    Found,
    /// The folder macOS's window chose ("Find it…").
    In(PathBuf),
}

const TEST_BUILD: &str = "This sync folder was set up by a test build of Dibs, and this version doesn't read the files it \
     wrote. Once each Mac runs this version: choose Erase synced data, move the folder's “meta” and “blobs” folders to the \
     Trash, and set sync up again.";
const SAFE_MODE: &str =
    "Dibs couldn't read its settings, so sync is off until they are fixed: nothing is read from or written to the sync folder.";
/// What a sync verb answers in the safe mode: it would act on the default folder, not the chosen one.
pub const SAFE_MODE_VERB: &str = "Dibs couldn't read its settings, so it doesn't know which sync folder you chose: this waits until \
     they are fixed, and sync is off until then.";
/// A folder change typed into the setting while other Macs sync with this one (the final round's L15):
/// the confirmation that names their folder is Settings › Sync's.
const MOVE_ASKS_FIRST: &str = "Your other Macs sync with this one through its sync folder. To move it, choose Choose folder… in \
     Settings › Sync, which says first what happens to them.";

/// What a folder holds, as far as one key can tell (the module comment's ONLY WHAT OPENS UNDER A
/// KEY IS BELIEVED). Read from the registry and retirement files' headers, and opened in full only
/// where the key they name is the one held.
#[derive(Debug, Default, PartialEq, Eq)]
struct Owners {
    /// A registry or retirement file is still an iCloud placeholder: who owns the folder is not
    /// known yet, and a second Mac that took "not downloaded" for "nobody's" would start a second
    /// Nest beside the first.
    downloading: bool,
    /// Registries that opened under the key: its Nest is here, with this many Macs — not one whose
    /// entry says it left (the re-check's #11).
    ours: usize,
    /// Their device ids.
    ours_devices: Vec<String>,
    /// Entries that opened under the key and say they left: every Mac moved to another folder, or
    /// joined another copy, from here.
    ours_left: usize,
    /// A retirement that opened under the key: its Nest was retired here.
    ours_retired: bool,
    /// Key ids of plausible registries the key cannot open — other Nests, or files made to look
    /// like them — less those this Mac retired, or chose to sync beside ([`Nests`]).
    others: Vec<crypto::KeyId>,
}

/// The largest registry or retirement file [`owners_of`] reads: each is a few hundred bytes.
const OWNER_FILE_MAX: u64 = 64 * 1024;

/// What this Mac knows about the Nests in its folder beyond its key: the key ids it retired, or saw
/// retired (`retired`), the ones the user chose to sync beside with "Start a new synced copy
/// here" (`beside`), and the ones the other Macs of a copy this Mac syncs told it they set aside
/// (`told`, `devices::Tells`) — a Mac that joined after "A Mac was lost…" never saw the old key. Key
/// ids only — public in every header — so a small file beside `dibs.db`, unsealed; not in
/// `sync_state`, which a retirement or a new key wipes (`Engine::open`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
struct Nests {
    #[serde(default)]
    retired: Vec<String>,
    #[serde(default)]
    beside: Vec<String>,
    #[serde(default)]
    told: Vec<String>,
    /// The Nests this Mac JOINED, with another Mac's code (providers.md R8): it never makes their
    /// folder or its `devices/` — the Mac that started each made them, and the provider brings them.
    #[serde(default)]
    joined: Vec<String>,
    /// This Mac has held a sync key — set sync up, joined, or read one a start found — at some
    /// time. Until it has, a launch reads neither the Keychain nor iCloud Drive (the final round's
    /// L3): an upgrader who never set sync up is asked nothing by macOS for it.
    #[serde(default)]
    set_up: bool,
    /// The keys this Mac MADE — set sync up, the backup switch, "A Mac was lost…" — the only ones whose
    /// folder it makes. A key it finds in the Keychain and did not make came from the Mac that did
    /// (iCloud Keychain): that Mac's folder is on its way, and this Mac joins it (the providers
    /// re-check's #7).
    #[serde(default)]
    made: Vec<String>,
    /// The `~/Library/CloudStorage` services' folders chosen in macOS's folder window: the only
    /// ones a sync key is looked for in unasked, since reading another's files can make macOS ask
    /// (the final re-check's P7).
    #[serde(default)]
    granted: Vec<String>,
    /// This account's id as Directory Services last gave it (`guid=…`): kept, so a read that fails
    /// once never moves this Mac to a new device id (P11).
    #[serde(default)]
    account: Option<String>,
}

const NESTS_FILE: &str = "sync-nests.json";

impl SyncService {
    pub fn new(deps: Deps) -> Self {
        Self {
            deps,
            boards_changed: None,
            notes_changed: None,
            hidden_clips_changed: None,
            settings_changed: None,
            inner: Mutex::new(Inner::default()),
            intake: Mutex::new(None),
            unsent: Mutex::new(None),
            nudge: (Mutex::new(false), Condvar::new()),
            allowed: AtomicBool::new(false),
            another_mac: AtomicBool::new(false),
            running: AtomicBool::new(false),
            start_requested: AtomicBool::new(false),
            evicted: AtomicBool::new(false),
            hidden: AtomicUsize::new(0),
            hidden_dirty: AtomicBool::new(true),
            last_view: Mutex::new(None),
            name: OnceLock::new(),
            reconciling: AtomicBool::new(false),
            carrying: AtomicBool::new(false),
            keying: Mutex::new(()),
            provider_seen: Mutex::new(None),
            os_major: None,
            published_here: AtomicBool::new(false),
            publishing_known: AtomicBool::new(false),
            #[cfg(test)]
            largest_batch: AtomicUsize::new(0),
            #[cfg(test)]
            skew_secs: std::sync::atomic::AtomicU64::new(0),
            captures: Mutex::new(Vec::new()),
            captures_lost: AtomicBool::new(false),
            evicted_ids: Mutex::new(Vec::new()),
        }
    }

    /// The host's macOS major version (`platform::macos::permissions::os_version`): the seam R7's
    /// gate reads, so a test can be macOS 13.
    pub fn with_os_major(mut self, major: u32) -> Self {
        self.os_major = Some(major);
        self
    }

    /// This Mac's macOS is older than sync needs (R7): sync makes nothing here — no key, no
    /// folder, no Ready — and every verb that would set it up says why.
    fn too_old(&self) -> bool {
        self.os_major.is_some_and(|major| major < SYNC_NEEDS_MACOS)
    }

    /// `settings.json` could not be read: which folder the user chose, and which apps they
    /// excluded, are not known, so sync is off and no verb acts on the default folder in their
    /// place (the final round's L8).
    fn safe_mode(&self) -> bool {
        self.deps.settings.unreadable().is_some()
    }

    /// Why a verb that sets sync up, or acts on its folder, cannot run here now: macOS 13, or the
    /// safe mode.
    fn refused_here(&self) -> Result<(), String> {
        if self.too_old() {
            return Err(NEEDS_MACOS_14.into());
        }
        if self.safe_mode() {
            return Err(SAFE_MODE_VERB.into());
        }
        Ok(())
    }

    /// Whether this Mac has ever held a sync key ([`Nests::set_up`]) — or, set up by a build from
    /// before that was noted, has the sync state a key leaves behind.
    fn ever_set_up(&self) -> bool {
        let nests = self.nests();
        nests.set_up
            || !nests.retired.is_empty()
            || !nests.joined.is_empty()
            || !nests.beside.is_empty()
            || self.stored_state("key_id").is_some()
    }

    /// Note that this Mac holds a sync key: from now on a launch reads the Keychain.
    fn mark_set_up(&self) {
        if !self.nests().set_up {
            let _ = self.update_nests(|n| n.set_up = true);
        }
    }

    /// Tell every open surface when this service changes a setting itself (`lib.rs` emits
    /// `settings:changed`).
    pub fn with_settings_changed(mut self, changed: SettingsChanged) -> Self {
        self.settings_changed = Some(changed);
        self
    }

    /// Turn `sync.enabled` on or off from here — a join, an erase, a retirement read — and say so.
    fn set_enabled_setting(&self, enabled: bool) -> Result<(), String> {
        let value = serde_json::Value::Bool(enabled);
        let saved = self.deps.settings.set(ENABLED_KEY, value.clone()).map(|_| ()).map_err(|e| e.to_string());
        if let Some(changed) = &self.settings_changed {
            changed(ENABLED_KEY, &value);
        }
        saved
    }

    /// Read the boards' in-memory index again after a round applied a board or a clip: what
    /// `store::boards::apply_synced`'s caller must do (`boards::index`).
    pub fn with_boards_changed(mut self, changed: super::store_history::BoardsChanged) -> Self {
        self.boards_changed = Some(changed);
        self
    }

    /// Hear the notes each round wrote or removed, when it ends: an open sticky of one follows it
    /// (`stickies::commands::notes_synced`).
    pub fn with_notes_changed(mut self, changed: super::store_history::NotesChanged) -> Self {
        self.notes_changed = Some(changed);
        self
    }

    /// Tell open cards which existing visible clips a round changed to hidden.
    pub fn with_hidden_clips_changed(mut self, changed: super::store_history::HiddenClipsChanged) -> Self {
        self.hidden_clips_changed = Some(changed);
        self
    }

    fn enabled(&self) -> bool {
        self.deps.settings.unreadable().is_none() && self.deps.settings.get_bool(ENABLED_KEY).unwrap_or(true)
    }

    /// Whether a hook should build and queue a change: sync is on and this Mac publishes. Off, or
    /// alone in its Nest, a hook costs one read of a setting and one of a flag.
    pub fn listening(&self) -> bool {
        self.allowed.load(Ordering::SeqCst) && self.enabled()
    }

    /// Whether a removal — a delete, a hide, an erase — is told: whenever this Mac publishes, and
    /// also, alone, while its earlier copy is in the folder (the orchestrator's ruling 6): a Mac
    /// that joins later must never show what was removed here since.
    pub fn hears_removals(&self) -> bool {
        (self.allowed.load(Ordering::SeqCst) || self.published_here.load(Ordering::SeqCst)) && self.enabled()
    }

    /// A hook ([`tell`]): `change` is built only when it can be told — sync on, and this Mac
    /// publishing, or alone with its copy in the folder and the change a removal ([`is_removal`]).
    /// With sync off, or a Mac alone with nothing in the folder, a hook costs a read of a setting
    /// and two flags. The hidden clips are counted again either way: a hide on a Mac alone is
    /// still one clip more that Settings › Sync says stays here (the final round's L6).
    pub fn tell_with(&self, change: impl FnOnce() -> Option<LocalChange>) {
        if !self.hears_removals() {
            self.hidden_dirty.store(true, Ordering::SeqCst);
            return;
        }
        if let Some(change) = change() {
            self.record(change);
        }
    }

    /// This Mac's name, read once: given, or asked of macOS on first need — never on the main
    /// thread at launch.
    fn device_name(&self) -> String {
        self.name.get_or_init(|| self.deps.computer_name.map_or_else(|| self.deps.device_name.clone(), |read| read())).clone()
    }

    /// The folder: the chosen one, or iCloud Drive's `Dibs Sync`.
    pub fn folder(&self) -> (Option<PathBuf>, bool) {
        let chosen = self.deps.settings.get_str(FOLDER_KEY).unwrap_or_default();
        if !chosen.trim().is_empty() {
            return (Some(PathBuf::from(chosen)), false);
        }
        (self.deps.icloud_root.as_ref().map(|root| root.join(ICLOUD_FOLDER_NAME)), true)
    }

    /// The provider for `folder`: iCloud's — placeholders seen before they are read, downloads
    /// asked for — for the default folder and for any folder the user chose inside iCloud Drive or
    /// a File Provider's (`~/Library/CloudStorage`: Dropbox, OneDrive, Google Drive), whose files
    /// can be dataless too; a plain folder for any other (upgrade #14).
    fn provider_for(&self, folder: &Path, is_icloud: bool) -> Arc<dyn FolderProvider> {
        let root = self.deps.icloud_root.as_deref();
        let library = root.and_then(Path::parent).and_then(Path::parent);
        let cloudy = root.is_some_and(|root| folder.starts_with(root))
            || library.is_some_and(|lib| folder.starts_with(lib.join("Mobile Documents")) || folder.starts_with(lib.join("CloudStorage")));
        // And wherever detection finds a File Provider: iCloud's Desktop & Documents, for one.
        if is_icloud || cloudy || self.provider_view(folder, is_icloud).kind.has_placeholders() {
            self.deps.icloud.clone()
        } else {
            Arc::new(PlainFolder)
        }
    }

    /// The service that carries `folder`, named (providers.md R1, R3): iCloud Drive for the default
    /// folder, and otherwise read from the disk — a few `lstat`s, `statfs`, one listing of
    /// `~/Library/CloudStorage`, never a read inside a cloud folder — once per folder.
    fn provider_view(&self, folder: &Path, is_icloud: bool) -> super::providers::ProviderView {
        if is_icloud {
            return super::providers::ProviderView::icloud_drive();
        }
        let mut seen = lock(&self.provider_seen);
        if let Some((_, view)) = seen.as_ref().filter(|(at, _)| at == folder) {
            return view.clone();
        }
        let home = self.deps.icloud_root.as_deref().and_then(home_of).unwrap_or_else(|| PathBuf::from("/"));
        let view = super::providers::detect(folder, &home, &super::providers::Disk);
        *seen = Some((folder.to_path_buf(), view.clone()));
        view
    }

    /// [`Self::provider_for`] the folder sync uses now.
    fn provider(&self, is_icloud: bool) -> Arc<dyn FolderProvider> {
        match self.folder().0 {
            Some(folder) => self.provider_for(&folder, is_icloud),
            None if is_icloud => self.deps.icloud.clone(),
            None => Arc::new(PlainFolder),
        }
    }

    /// The gate's policy, from the settings.
    fn policy(&self) -> Policy {
        let mut policy = Policy {
            exclude_apps: Default::default(),
            synced_settings: Policy::chosen_settings(local::DEFAULT_SYNCED_SETTINGS.iter().map(|s| (*s).to_owned())),
            max_blob_bytes: 10 * 1024 * 1024,
        };
        if let Some(max) = self.deps.settings.get_i64(MAX_BLOB_KEY) {
            policy.max_blob_bytes = max.max(0) as u64;
        }
        if let Some(apps) = self.deps.settings.get_string_list(EXCLUDE_APPS_KEY) {
            policy.exclude_apps = apps.into_iter().collect();
        }
        if let Some(chosen) = self.deps.settings.get_string_list(SETTINGS_KEY) {
            // Never one of `local::NEVER_SYNCED`, whatever the user chose: one Mac must not turn
            // sync off on another, or make another's AI provider "the user's choice" there.
            policy.synced_settings = Policy::chosen_settings(chosen);
        }
        policy
    }

    fn config(&self, device: super::DeviceUuid) -> Config {
        let mut cfg = Config::new(device, &self.device_name(), &self.deps.app_version);
        cfg.policy = self.policy();
        // The copies this Mac retired, saw retired, or chose to sync beside: their files in the
        // folder are theirs, not a problem — the way out "Start a new synced copy here" offers
        // would otherwise end in "Sync problem" for as long as the old copy's files stay.
        cfg.set_aside_keys = self.set_aside_keys();
        cfg
    }

    /// The identity-anchored local Nest construction shared by every production engine. The
    /// anchor retains no descriptor between operations, so an idle engine does not block eject.
    fn open_local_folder(
        &self,
        folder: &Path,
        device: super::DeviceUuid,
        is_icloud: bool,
    ) -> Result<LocalFolder, String> {
        LocalFolder::with_provider(folder, device, self.provider_for(folder, is_icloud))
            .with_outside_staging(self.deps.db_path.with_file_name("sync-staging"))
            .anchor_root()
            .map_err(|error| format!("The sync folder could not be opened safely: {error}"))
    }

    /// An engine over `folder` with `key`.
    fn open_engine(&self, key: NestKey, folder: &Path, is_icloud: bool) -> Result<Engine, String> {
        // This Mac AND this user account: two accounts on one Mac are two devices (the final hunt's
        // item 6).
        let device = self.device_for(&key)?;
        // Temporaries are staged beside `dibs.db` whenever that is on the folder's volume, so none
        // enters a folder a provider uploads (providers.md R12).
        let mut local = self.open_local_folder(folder, device.clone(), is_icloud)?;
        if self.joined(&key) {
            local = local.as_joiner();
        }
        if !self.provider_view(folder, is_icloud).kind.hard_links_allowed() {
            local = local.without_hard_links();
        }
        let nest: Box<dyn Nest> = Box::new(local);
        let conn = persist::open_connection(&self.deps.db_path).map_err(|e| format!("The sync state could not be opened: {e}"))?;
        Engine::open(conn, nest, key, self.config(device)).map_err(|e| format!("Sync could not start: {e}"))
    }

    /// What a start is made from: the settings it reads. A start with the same, while sync runs,
    /// opens nothing again ("Choose folder…" sets the folder and then asks for a start the
    /// setting's own arm had asked for already).
    fn start_key(&self) -> String {
        let read = |key: &str| self.deps.settings.get(key).map(|v| v.to_string()).unwrap_or_default();
        [ENABLED_KEY, FOLDER_KEY, MAX_BLOB_KEY, EXCLUDE_APPS_KEY, SETTINGS_KEY, BACKUP_KEY].iter().map(|k| read(k)).collect::<Vec<_>>().join("\u{0}")
    }

    /// Ask the sync thread for a start: what a command does, so a Keychain read and a folder walk
    /// never run on the command's thread (upgrade #4). Several asks before it runs are one start.
    pub fn request_start(&self) {
        self.start_requested.store(true, Ordering::SeqCst);
        self.nudge();
    }

    /// Start, or restart, from the settings and the Keychain. Idempotent; never fails outright —
    /// what stops it is in the status, and a start that could not run tries again at the next
    /// round. A start with nothing changed while sync runs does nothing.
    ///
    /// A Nest in ANOTHER FOLDER than last time — the setting changed, here or in the file — is read
    /// from the start and gets this Mac's history: nothing it holds was read yet, whatever the
    /// resume points of the old folder said.
    pub fn start(&self) {
        self.start_with(false);
    }

    /// [`Self::start`], or — `only_if_changed`, a start a command asked for ([`Self::request_start`])
    /// — nothing at all when sync runs with the settings it would start from now: "Choose folder…"
    /// stores the folder, whose arm asks for a start, and then starts sync itself.
    fn start_with(&self, only_if_changed: bool) {
        self.reconcile_if_captures_were_lost();
        let mut inner = lock(&self.inner);
        self.start_requested.store(false, Ordering::SeqCst);
        let wanted = self.start_key();
        // A quit's forgetting left for a start is done by a whole one: the engine's lattice is
        // read again after it.
        let forgetting = self.stored_state(super::engine::FORGET_HERE_PENDING).as_deref() == Some("1");
        let unchanged = inner.running.is_some() && !inner.retry_start && !forgetting && inner.started_with.as_deref() == Some(wanted.as_str());
        if only_if_changed && unchanged {
            return;
        }
        inner.running = None;
        self.running.store(false, Ordering::SeqCst);
        // Read again by this start, for the key it reads (`load_publishing`); until then not known.
        self.publishing_known.store(false, Ordering::SeqCst);
        inner.started_with = Some(wanted);
        // A quit's forgetting left for this start, done whether or not sync runs now.
        self.finish_forget_here();
        // An erase the other Macs were not told of, from before a relaunch. One held only in
        // memory — its database could not be written either — is kept, not read over.
        if let Some(stored) = self.stored_unsent_erase() {
            *lock(&self.unsent) = Some(stored);
        }
        inner.notice = None;
        inner.problems.clear();
        inner.retirement = None;
        inner.retry_start = false;
        inner.not_saved = None;
        inner.paused = self.stored_state(PAUSED).as_deref() == Some("1");
        self.start_in(&mut inner);
        drop(inner);
        // An erase the other Macs were not told of, kept while sync was off, goes once sync is on
        // again (the re-check's #13); if it cannot yet, it stays said, with Try again.
        if self.running.load(Ordering::SeqCst) && self.stored_state(SEND_WHEN_ON).as_deref() == Some("1") {
            self.write_state(SEND_WHEN_ON, None);
            if lock(&self.unsent).is_some() {
                let _ = self.send_unsent();
            }
        }
        self.hidden_dirty.store(true, Ordering::SeqCst);
        self.refresh_hidden();
        let _ = self.view();
        self.nudge();
    }

    fn start_in(&self, inner: &mut Inner) {
        // Upgrade #10: settings that could not be read stand on defaults that would sync to iCloud
        // with no exclusions — so sync fails CLOSED until they are checked. Nothing is queued
        // meanwhile, as with sync off: the next start that runs reconciles with the history, or a
        // clip hidden in safe mode stays shown on the other Macs.
        if self.safe_mode() {
            // Said as what it is (the final round's L8), and the switch says it too: off for the
            // session, and in the new settings file a change in the safe mode starts, so the next
            // launch does not sync through the default folder with no apps excluded.
            say(inner, NoticeKind::SafeMode, SAFE_MODE);
            self.deps.settings.hold_in_safe_mode(ENABLED_KEY, serde_json::Value::Bool(false));
            // And the folder this Mac syncs through, as its sync state last noted it (the re-check's
            // #19): the new settings file a change starts would otherwise hold no folder, and the
            // Mac would come back alone in iCloud Drive's default, its other Macs elsewhere.
            if let Some(at) = self.stored_state("folder") {
                let default = self.deps.icloud_root.as_ref().map(|root| root.join(ICLOUD_FOLDER_NAME));
                let value = if default.is_some_and(|d| same_folder(&d, Path::new(&at))) { String::new() } else { at };
                self.deps.settings.hold_in_safe_mode(FOLDER_KEY, serde_json::Value::String(value));
            }
            self.close_door();
            self.allowed.store(false, Ordering::SeqCst);
            self.mark_reconcile();
            return;
        }
        // R7: on macOS 13 nothing is read or made — not the Keychain, not the folder — on or off.
        if self.too_old() {
            say(inner, NoticeKind::NeedsNewerMacos, NEEDS_MACOS_14);
            inner.has_key = Some(false);
            self.close_door();
            self.alone_without_a_key();
            return;
        }
        if !self.enabled() {
            // Off: nothing is queued, and turning it on again reconciles with the history. An
            // erase the other Macs were not told of is KEPT (the re-check's #13): it was made with
            // sync on, the other Macs were promised it, and the start that turns sync on again sends
            // it. Settings' switch comes here, through `set_setting`'s start, and so does
            // `set_enabled` (the final round's L10).
            self.close_door();
            self.allowed.store(false, Ordering::SeqCst);
            self.mark_reconcile();
            if lock(&self.unsent).is_some() {
                self.write_state(SEND_WHEN_ON, Some("1"));
            }
            // What the Erase sheet says of the folder with sync off: read without the key.
            self.published_here.store(self.published_in_folder(), Ordering::SeqCst);
            return;
        }
        // The key, the folder, and that the folder is this key's to sync in — or why not, said in
        // the status. A Mac with no key reads neither (READY BY DEFAULT, the module comment). The
        // queue's door is opened as soon as the key is read (`prepared`), before anything waits.
        let Some((key, folder, is_icloud)) = self.prepared(inner) else { return };
        let key_id = key.key_id();
        let nest_key = key.clone();
        let mut engine = match self.open_engine(key, &folder, is_icloud) {
            Ok(engine) => engine,
            Err(why) => {
                inner.notice = Some(why);
                inner.retry_start = true;
                return;
            }
        };
        // Seeded: this history is in THIS Nest — false on a first start, after a join from another
        // Nest (whose stored state `Engine::open` forgets), and after a reconcile a crash cut short.
        let seeded = engine.seeded().unwrap_or(false);
        let moved = engine.note_folder(&folder.to_string_lossy()).unwrap_or(false);
        if moved && seeded {
            let _ = engine.forget_resume_points();
        }
        if !seeded || moved {
            self.mark_full_reconcile();
        }
        if moved && self.another_mac.load(Ordering::SeqCst) {
            // ANOTHER FOLDER IS ANOTHER PLACE (the final round's L15): the other Macs of this Nest
            // sync through the old one until they move too, so here this Mac is alone, and sends
            // nothing until one of them is seen in this folder (the owner's ruling 1).
            self.with_door(|db| db.clear_state(PUBLISHING));
            self.another_mac.store(false, Ordering::SeqCst);
            self.allowed.store(self.backup_on(), Ordering::SeqCst);
        }
        self.published_here.store(self.published_in_folder(), Ordering::SeqCst);
        engine.set_publishing(self.sends(false));
        if inner.paused {
            engine.set_paused(Some(PauseReason::User));
        }
        let history = StoreHistory::new(self.deps.store.clone(), self.deps.settings.clone(), self.deps.blob_root.clone())
            .with_boards_changed(self.boards_changed.clone())
            .with_notes_changed(self.notes_changed.clone())
            .with_hidden_clips_changed(self.hidden_clips_changed.clone());
        inner.running = Some(Running { engine, history, key: key_id, nest_key });
        self.running.store(true, Ordering::SeqCst);
    }

    /// Whether the engine sends this round: while this Mac publishes, while an erase carried into
    /// a new copy waits (`carrying`), and — alone — while its earlier copy is in the folder, whose
    /// queue then holds only removals (the orchestrator's ruling 6, [`Self::keep_only_removals`]).
    fn sends(&self, carrying: bool) -> bool {
        self.allowed.load(Ordering::SeqCst) || carrying || self.published_here.load(Ordering::SeqCst)
    }

    /// Whether this Mac's copy is in the folder it syncs through now ([`PUBLISHED_IN`]).
    fn published_in_folder(&self) -> bool {
        let Some(folder) = self.folder().0 else { return false };
        self.stored_state(PUBLISHED_IN).is_some_and(|at| at == folder.to_string_lossy())
    }

    /// Open the queue's door for `key`, or keep the one open for it. Rows sealed for another key
    /// are forgotten first, as `Engine::open` does — they belong to a Nest this Mac no longer holds
    /// the key to, and nobody can read them.
    fn open_door(&self, key: &NestKey) {
        let mut intake = lock(&self.intake);
        if let Some(door) = intake.as_mut() {
            if door.key_id == key.key_id() {
                door.policy = self.policy();
                return;
            }
        }
        *intake = persist::open_connection(&self.deps.db_path).ok().and_then(|conn| {
            {
                let db = SyncDb::new(&conn, key.at_rest());
                match db.key_id() {
                    Ok(Some(id)) if id == key.key_id().to_hex() => {}
                    Ok(Some(_)) => {
                        db.forget_everything().ok()?;
                        db.set_key_id(key.key_id()).ok()?;
                    }
                    Ok(None) => db.set_key_id(key.key_id()).ok()?,
                    Err(_) => return None,
                }
            }
            Some(Intake { conn, at_rest: key.at_rest(), key_id: key.key_id(), policy: self.policy(), cache: QueueCache::default() })
        });
    }

    fn close_door(&self) {
        *lock(&self.intake) = None;
    }

    /// Read whether this Mac publishes: a second Mac seen in this Nest, or the backup chosen.
    fn load_publishing(&self) {
        self.carrying.store(self.stored_state(CARRYING).as_deref() == Some("1"), Ordering::SeqCst);
        let another = self.with_door(|db| db.state(PUBLISHING).ok().flatten()).flatten().as_deref() == Some("another_mac");
        self.another_mac.store(another, Ordering::SeqCst);
        let allowed = another || self.deps.settings.get_bool(BACKUP_KEY).unwrap_or(false);
        self.allowed.store(allowed, Ordering::SeqCst);
        let copy = self.published_in_folder();
        self.published_here.store(copy, Ordering::SeqCst);
        self.publishing_known.store(true, Ordering::SeqCst);
        if !allowed {
            // What this Mac does from here is not queued: whenever it publishes, it reconciles.
            self.mark_full_reconcile();
            if copy {
                // The backup turned off, or the other Macs gone: from here only removals leave.
                self.keep_only_removals();
            }
        }
    }

    /// No key here — never set up, erased, retired, macOS 13 — so no Nest: this Mac publishes nothing,
    /// has no copy anywhere, and that is known.
    fn alone_without_a_key(&self) {
        self.allowed.store(false, Ordering::SeqCst);
        self.another_mac.store(false, Ordering::SeqCst);
        self.published_here.store(false, Ordering::SeqCst);
        self.publishing_known.store(true, Ordering::SeqCst);
    }

    /// Whether this Mac publishes, and whether its copy is in the folder: as a start read them for
    /// the key — or, not known yet (the Keychain refused the key, a start is still under way), as the
    /// database says without the key, so a Mac that may have other Macs, or a copy in the folder, is
    /// never taken for one alone (the final round's L17, L18).
    fn publishing_now(&self) -> (bool, bool) {
        if self.publishing_known.load(Ordering::SeqCst) {
            return (self.allowed.load(Ordering::SeqCst), self.published_here.load(Ordering::SeqCst));
        }
        let another = self.stored_state(PUBLISHING).as_deref() == Some("another_mac");
        (another || self.backup_on(), self.published_in_folder())
    }

    /// Alone with its copy in the folder (the orchestrator's ruling 6): what is queued and was not
    /// sent yet goes back to this Mac unless it is a removal — the backup was turned off before it
    /// left, and nothing new leaves a Mac alone. The reconcile, marked whenever this Mac does not
    /// publish, queues it again if it ever does.
    fn keep_only_removals(&self) {
        let mut intake = lock(&self.intake);
        let Some(door) = intake.as_mut() else { return };
        // A page at a time: a seed queued whole while the backup was on is the whole history.
        let mut after = i64::MIN;
        let mut dropped = false;
        loop {
            let page: Vec<(i64, Vec<u8>)> = {
                let Ok(mut stmt) = door.conn.prepare("SELECT seq, sealed FROM sync_intents WHERE seq > ?1 ORDER BY seq LIMIT ?2") else { return };
                let Ok(rows) = stmt.query_map(rusqlite::params![after, SEED_PAGE as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))
                else {
                    return;
                };
                rows.flatten().collect()
            };
            let Some(&(last, _)) = page.last() else { break };
            after = last;
            let new_content: Vec<i64> = page
                .iter()
                .filter(|(seq, sealed)| {
                    let plain = door.at_rest.open_row(format!("intent {seq}").as_bytes(), sealed).ok();
                    !plain.and_then(|p| serde_json::from_slice::<LocalChange>(&p).ok()).is_some_and(|c| is_removal(&c))
                })
                .map(|(seq, _)| *seq)
                .collect();
            let db = SyncDb::new(&door.conn, door.at_rest.clone());
            if !new_content.is_empty() && db.drop_intents(&new_content).is_ok() {
                dropped = true;
            }
        }
        if dropped {
            door.cache.invalidate();
        }
        // What the backup had STAMPED and not sent yet — a full disk, a folder that refused writes —
        // leaves as stubs, without its text (the re-check's #17), and its images wait no more; each
        // such clip is seeded again, whole, by the next whole reconcile, when this Mac publishes.
        let db = SyncDb::new(&door.conn, door.at_rest.clone());
        let stamped = outbox_content(&db);
        if !stamped.is_empty() && super::prune::rewrite_outbox(&db, &stamped, &|_| false).is_ok() {
            let mut reseed = reseeds_in(&db, &door.at_rest);
            reseed.extend(stamped);
            if let Some(sealed) = serde_json::to_vec(&reseed).ok().and_then(|plain| door.at_rest.seal_row(RESEED_AAD, &plain).ok()) {
                let _ = db.set_state(RESEED, &hex::encode(sealed));
            }
        }
        if db.state("pending_blobs").ok().flatten().is_some_and(|b| b != "[]") {
            let _ = db.set_state("pending_blobs", "[]");
        }
    }

    /// The clips [`Self::keep_only_removals`] sent as stubs, to seed again ([`RESEED`]).
    fn reseeds(&self) -> BTreeSet<String> {
        let intake = lock(&self.intake);
        intake.as_ref().map(|door| reseeds_in(&SyncDb::new(&door.conn, door.at_rest.clone()), &door.at_rest)).unwrap_or_default()
    }

    fn publishing_view(&self) -> PublishingView {
        let another = self.another_mac.load(Ordering::SeqCst);
        let backup = self.deps.settings.get_bool(BACKUP_KEY).unwrap_or(false);
        let reason = if another {
            PublishingReason::AnotherMac
        } else if backup {
            PublishingReason::Backup
        } else {
            PublishingReason::OneMac
        };
        let allowed = self.enabled() && (another || backup);
        PublishingView { allowed, reason, copy_in_folder: !allowed && self.published_here.load(Ordering::SeqCst) }
    }

    fn with_door<T>(&self, f: impl FnOnce(&SyncDb<'_>) -> T) -> Option<T> {
        let intake = lock(&self.intake);
        let door = intake.as_ref()?;
        Some(f(&SyncDb::new(&door.conn, door.at_rest.clone())))
    }

    /// A `sync_state` value that is not sealed, read with a connection of its own: no key needed.
    fn stored_state(&self, key: &str) -> Option<String> {
        let conn = persist::open_connection(&self.deps.db_path).ok()?;
        conn.query_row("SELECT value FROM sync_state WHERE key = ?1", [key], |r| r.get(0)).ok()
    }

    fn write_state(&self, key: &str, value: Option<&str>) {
        let Ok(conn) = persist::open_connection(&self.deps.db_path) else { return };
        let _ = match value {
            Some(value) => conn.execute(
                "INSERT INTO sync_state (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, value],
            ),
            None => conn.execute("DELETE FROM sync_state WHERE key = ?1", [key]),
        };
    }

    /// The history and the lattice are to be reconciled when this Mac next can: from the start of
    /// the history, unless one is under way already.
    ///
    /// And the removals' own reconcile too ([`Pass::Removals`]): what this Mac did while sync could
    /// not hear — off, a Keychain that refused, a change not queued — may be a removal, and alone
    /// with its copy in the folder it sends its removals there (the re-check's #1).
    fn mark_reconcile(&self) {
        self.mark_full_reconcile();
        if self.stored_state(REMOVALS_PASS).is_none() {
            let fresh = serde_json::to_string(&Reconcile::default()).unwrap_or_default();
            self.write_state(REMOVALS_PASS, Some(&fresh));
        }
    }

    /// The whole reconcile only, for when this Mac publishes again: what it did while alone, which
    /// its hooks heard where it was a removal, was not queued as new content.
    fn mark_full_reconcile(&self) {
        if self.stored_state(RECONCILE).is_none() {
            let fresh = serde_json::to_string(&Reconcile::default()).unwrap_or_default();
            self.write_state(RECONCILE, Some(&fresh));
        }
        self.reconciling.store(true, Ordering::SeqCst);
    }

    /// The process's clock, which no one sets back: what the Keychain's wait is measured on (the
    /// re-check's #26, L10).
    fn monotonic_now(&self) -> std::time::Instant {
        let now = std::time::Instant::now();
        #[cfg(test)]
        let now = now + std::time::Duration::from_secs(self.skew_secs.load(Ordering::SeqCst));
        now
    }

    /// Whether other Macs sync with this one, and whether this Mac's copy is in its folder: as a
    /// start read them for the key — or, before one has (the first round of a launch, a Keychain
    /// that refused), as the database says without the key (the re-check's #26, L9).
    fn others_and_copy(&self) -> (bool, bool) {
        if self.publishing_known.load(Ordering::SeqCst) {
            return (self.another_mac.load(Ordering::SeqCst), self.published_here.load(Ordering::SeqCst));
        }
        (self.stored_state(PUBLISHING).as_deref() == Some("another_mac"), self.published_in_folder())
    }

    /// Turn sync on or off. Off stops this Mac; nothing is erased, and the key stays, so turning it
    /// on again resumes the same Nest — and reconciles with what was done meanwhile.
    ///
    /// THE SWITCH'S OWN PATH (the final round's L10): Settings' switch is `set_setting`, which
    /// stores the value and asks for a start ([`Self::request_start`]), and the round that follows
    /// runs it first ([`Self::start_with`]); this does exactly that, at once. What turning sync off
    /// does — an unsent erase kept, and sent when sync is on again (the re-check's #13) — is the
    /// start's, so no path can skip it.
    pub fn set_enabled(&self, enabled: bool) -> Result<SyncStatusView, String> {
        self.set_enabled_setting(enabled)?;
        self.request_start();
        self.start_with(true);
        Ok(self.view())
    }

    /// Use `path` as the Nest, or the iCloud Drive default for `None`: checked and placed by
    /// [`Self::checked_folder`], the same however it is set — here, or `set_setting` with a typed one.
    pub fn set_folder(&self, path: Option<&str>) -> Result<SyncStatusView, String> {
        self.move_folder(path, false)
    }

    /// [`Self::set_folder`], `confirmed` by the user where other Macs sync with this one (the final
    /// round's L15): Settings › Sync asks first, naming the folder they use, because a move splits
    /// this Mac from them until they move too. Before it goes, this Mac says in the OLD folder that
    /// it left, so the Macs there stop listing it as "last synced" days ago and say it moved.
    pub fn move_folder(&self, path: Option<&str>, confirmed: bool) -> Result<SyncStatusView, String> {
        self.move_folder_with(path, confirmed, false)
    }

    /// [`Self::move_folder`] — and, ALONE WITH ITS COPY IN THE FOLDER (the re-check's #3), asked too:
    /// left behind, that copy no longer hears what is removed here, and a Mac set up later with
    /// this Mac's code lands in it. `remove_copy` retires it first, as "Remove the copy" does; kept,
    /// it stays as it is. Who syncs here, and whether the copy is, are read without the key before
    /// a start has (the re-check's #26, L9).
    pub fn move_folder_with(&self, path: Option<&str>, confirmed: bool, remove_copy: bool) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let stored = match path {
            Some(path) => self.checked_folder(path)?,
            None => String::new(),
        };
        let current = self.deps.settings.get_str(FOLDER_KEY).unwrap_or_default();
        let moving = stored != current.trim();
        let (others, copy) = self.others_and_copy();
        if moving && others {
            if !confirmed {
                return Err(MOVE_ASKS_FIRST.into());
            }
            if let Some(running) = lock(&self.inner).running.as_ref() {
                let _ = running.engine.leave_folder();
            }
        } else if moving && copy {
            if !confirmed {
                return Err(COPY_MOVE_ASKS_FIRST.into());
            }
            if remove_copy {
                self.remove_copy(&clips::now_iso8601())?;
            }
        }
        let value = serde_json::Value::String(stored);
        self.deps.settings.set(FOLDER_KEY, value.clone()).map_err(|e| e.to_string())?;
        if let Some(changed) = &self.settings_changed {
            changed(FOLDER_KEY, &value);
        }
        self.start();
        Ok(self.view())
    }

    /// The folder to store for what the user chose or typed, or why it cannot be one.
    ///
    /// NEVER AMONG A FOLDER'S OTHER FILES (upgrade-sync-ux's nits): a chosen folder that already
    /// holds other things — a whole Dropbox, the home folder, a drive's root — gets a `Dibs Sync`
    /// folder of its own inside it, so `devices/` never lands beside the user’s
    /// files, and a round never walks them. An empty folder, one named `Dibs Sync`, and one that
    /// already holds a Nest are used as they are. The default iCloud Drive folder, chosen by hand, is
    /// stored as the default (empty), so it gets iCloud's placeholder handling.
    pub fn checked_folder(&self, typed: &str) -> Result<String, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(String::new());
        }
        // R7 and the safe mode, every way in: the Settings field and Choose folder… as well as the
        // picker.
        self.refused_here()?;
        let chosen = self.typed_folder(typed)?;
        let folder = self.placed_folder(&chosen);
        // A folder no provider can carry is refused before anything is made (providers.md R4, R6).
        if let Some(why) = super::providers::refusal(&folder, &self.home(), &super::providers::Disk) {
            return Err(why);
        }
        // Nothing is made here (the providers re-check's #1, #2): a `Dibs Sync` not there yet is
        // made when sync is set up in it, by the Mac that sets it up — never by one that joins.
        self.validate_nest(&folder)?;
        let default = self.deps.icloud_root.as_ref().map(|root| root.join(ICLOUD_FOLDER_NAME));
        if default.is_some_and(|d| same_folder(&d, &folder)) {
            return Ok(String::new());
        }
        Ok(folder.to_string_lossy().into_owned())
    }

    /// Whether `folder` can be the Nest, writing nothing: itself when it is there; when it is a
    /// `Dibs Sync` not made yet, the folder it will be made in — which may hold anything of the
    /// user's, a `settings.json` too (the final re-check's P9).
    fn validate_nest(&self, folder: &Path) -> Result<(), String> {
        let not_yet = std::fs::symlink_metadata(folder).is_err();
        match folder.parent().filter(|p| not_yet && p.is_dir()) {
            Some(parent) => validate_parent_of_nest(parent, &self.deps.guards),
            None => validate_folder_unwritten(folder, &self.deps.guards),
        }
        .map_err(|e| e.to_string())
    }

    /// The home folder: iCloud Drive's folder's, as the app gives it.
    fn home(&self) -> PathBuf {
        self.deps.icloud_root.as_deref().and_then(home_of).unwrap_or_else(|| PathBuf::from("/"))
    }

    /// The full path `typed` names, `~/` expanded, or why it is not one.
    fn typed_folder(&self, typed: &str) -> Result<PathBuf, String> {
        let chosen = match typed.strip_prefix("~/") {
            Some(rest) => self.deps.icloud_root.as_deref().and_then(home_of).map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(typed)),
            None => PathBuf::from(typed),
        };
        if !chosen.is_absolute() {
            return Err(format!("“{typed}” is not a full path to a folder. Choose the folder with Choose folder… instead."));
        }
        Ok(chosen)
    }

    /// Where sync puts its folder for `chosen`, without making it: `chosen` itself when it is
    /// empty, named `Dibs Sync`, or holds a Nest already; otherwise — and always for a provider's
    /// own folder or the home folder — a `Dibs Sync` inside it, so Dibs's files never land among
    /// the user's. Google Drive's own folder means its My Drive (providers.md R4 b).
    fn placed_folder(&self, chosen: &Path) -> PathBuf {
        let home = self.home();
        let storage = home.join("Library/CloudStorage");
        let mut chosen = chosen.to_path_buf();
        let google_root = chosen.parent().is_some_and(|p| same_folder(&storage, p))
            && chosen.file_name().is_some_and(|n| n.to_string_lossy().starts_with("GoogleDrive-"));
        if google_root {
            chosen = chosen.join("My Drive");
        }
        let is_nest = |dir: &Path| dir.join(keys::DEVICES_FOLDER).is_dir();
        let empty = |dir: &Path| {
            std::fs::read_dir(dir).map(|it| it.flatten().all(|e| e.file_name().to_string_lossy().starts_with('.'))).unwrap_or(false)
        };
        let named = chosen.file_name().is_some_and(|n| n.to_string_lossy() == ICLOUD_FOLDER_NAME);
        let icloud = self.deps.icloud_root.as_deref();
        let root = google_root
            || icloud.is_some_and(|r| same_folder(r, &chosen))
            || same_folder(&home, &chosen)
            || chosen.parent().is_some_and(|p| same_folder(&storage, p));
        if !root && (named || is_nest(&chosen) || empty(&chosen)) {
            chosen
        } else {
            chosen.join(ICLOUD_FOLDER_NAME)
        }
    }

    /// [`Self::checked_folder`] for a `sync.folder` value as `set_setting` receives it.
    pub fn checked_folder_value(&self, value: &serde_json::Value) -> Result<serde_json::Value, String> {
        let typed = value.as_str().ok_or_else(|| "The sync folder is a path.".to_owned())?;
        let checked = self.checked_folder(typed)?;
        // Typed while other Macs sync with this one: the move is Settings › Sync's, which asks
        // first ([`Self::move_folder`]).
        let current = self.deps.settings.get_str(FOLDER_KEY).unwrap_or_default();
        if checked != current.trim() {
            match self.others_and_copy() {
                (true, _) => return Err(MOVE_ASKS_FIRST.into()),
                (false, true) => return Err(COPY_MOVE_ASKS_FIRST.into()),
                _ => {}
            }
        }
        Ok(serde_json::Value::String(checked))
    }

    /// The cloud folders this Mac could sync through, by name, iCloud Drive first where it is on
    /// (item 6). Nothing inside them is read.
    pub fn folder_choices(&self) -> Vec<FolderChoice> {
        if self.refused_here().is_err() {
            return Vec::new();
        }
        let (current, is_icloud) = self.folder();
        let default = self.deps.icloud_root.as_ref().map(|root| root.join(ICLOUD_FOLDER_NAME));
        super::providers::choices(&self.home(), &super::providers::Disk)
            .into_iter()
            .map(|(path, provider)| {
                let is_default = default.as_ref().is_some_and(|d| same_folder(d, &path));
                let current = if is_default { is_icloud } else { !is_icloud && current.as_ref().is_some_and(|c| same_folder(c, &path)) };
                FolderChoice { path: path.to_string_lossy().into_owned(), is_default, current, provider }
            })
            .collect()
    }

    /// What syncing through `typed` would do — who carries it, how files are put in place there, what
    /// its volume does — or why it cannot be (providers.md R4, R6, R10–R12). Nothing is made in it:
    /// the publish probe runs beside `dibs.db` when that is on its volume, and otherwise in a
    /// folder of its own there, removed after.
    pub fn check_folder(&self, typed: &str) -> Result<FolderCheck, String> {
        self.refused_here()?;
        let chosen = self.typed_folder(typed.trim())?;
        let folder = self.placed_folder(&chosen);
        if let Some(why) = super::providers::refusal(&folder, &self.home(), &super::providers::Disk) {
            return Err(why);
        }
        self.validate_nest(&folder)?;
        let default = self.deps.icloud_root.as_ref().map(|root| root.join(ICLOUD_FOLDER_NAME));
        let is_icloud = default.as_ref().is_some_and(|d| same_folder(d, &folder));
        let provider = self.provider_view(&folder, is_icloud);
        let mut sentences = Vec::new();
        let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        sentences.push(if folder.is_dir() {
            format!("Dibs will sync your Macs through “{name}” in {}.", provider.name)
        } else {
            format!("Dibs will make a folder “{name}” in {} and sync your Macs through it.", provider.name)
        });
        // How a file is put in place there: probed where temporaries are written — beside
        // `dibs.db`, on the folder's disk — and never in the folder itself, so checking makes
        // nothing there for its provider to upload (the providers re-check's #12).
        let seam = self.provider_for(&folder, is_icloud);
        let existing = existing_of(&chosen).to_path_buf();
        let staging = self.deps.db_path.with_file_name("sync-staging");
        let _ = std::fs::create_dir_all(&staging);
        use super::backend::local_folder::PublishMethod;
        if super::backend::local_folder::same_volume_as(&staging, &existing) {
            let method = super::backend::local_folder::probe_publish(&staging, seam.as_ref(), provider.kind.hard_links_allowed())
                .map_err(|e| format!("Dibs could not write beside its own data on this Mac ({e})."))?;
            sentences.push(match method {
                PublishMethod::ExclusiveRename => "Each file is written beside Dibs's own data on this disk, then moved into the folder whole with an exclusive rename — this disk has one, checked just now — so your other Macs never see half of one.".to_owned(),
                PublishMethod::LinkThenUnlink => "Each file is written beside Dibs's own data on this disk, then put in the folder whole with a hard link — this disk has no exclusive rename, checked just now — so your other Macs never see half of one.".to_owned(),
                PublishMethod::CreateExclusive | PublishMethod::CheckThenRename => "Each file is written beside Dibs's own data on this disk, which has no exclusive rename and no hard links (checked just now): Dibs checks each name and then moves the file in, so your other Macs may see one while it is still arriving, and wait for it.".to_owned(),
            });
        } else {
            sentences.push("This folder is on another disk: Dibs writes each file in a folder of its own inside it, staging.tmp, until it is whole, and finds out then how that disk lets it put files in place. Checking made nothing there.".to_owned());
        }
        let volume = super::backend::local_folder::volume_of(&existing);
        if volume.case_sensitive == Some(true) {
            sentences.push("This volume tells “Devices” from “devices”: leave the names of Dibs's folders as they are.".to_owned());
        }
        if matches!(volume.fs.as_str(), "msdos" | "exfat") {
            sentences.push("macOS gives every file it writes on this drive a hidden “._” companion; Dibs ignores them.".to_owned());
        }
        use super::providers::ProviderKind;
        match provider.kind {
            ProviderKind::Syncthing => sentences.push("Syncthing copies this folder to your other Macs: share it with each of them in Syncthing.".to_owned()),
            ProviderKind::Resilio => sentences.push("Resilio Sync copies this folder to your other Macs: set it to Synced on each, not Selective Sync.".to_owned()),
            ProviderKind::NetworkVolume => sentences.push("Your other Macs sync only while they have this share mounted too.".to_owned()),
            _ => {}
        }
        sentences.extend(provider.warning.clone());
        sentences.extend(provider.pin_hint.clone());
        // macOS asks before an app uses a File Provider's files, and choosing the folder in its own
        // window is the asking (R35): the picker opens that window at Continue, on this folder.
        let a_choice = || super::providers::choices(&self.home(), &super::providers::Disk).iter().any(|(p, _)| same_folder(p, &folder));
        if folder.starts_with(self.home().join("Library/CloudStorage")) && a_choice() {
            sentences.push(format!(
                "When you press Continue, a window opens on {}’s folder: choose Use This Folder there, so macOS lets Dibs use it.",
                provider.name
            ));
        }
        Ok(FolderCheck { folder: folder.to_string_lossy().into_owned(), provider, sentences })
    }

    /// The system's folder window, opened on `start` (a cloud service's own folder, from the picker:
    /// choosing it there is how macOS lets Dibs use it, providers.md R35), or where it was last.
    pub fn choose_folder(&self, start: Option<&str>) -> Result<Option<String>, String> {
        // No folder is chosen for a sync that cannot run here (macOS 13, the safe mode); and the
        // folder chosen is set with `move_folder`, which asks first where other Macs sync.
        self.refused_here()?;
        let dialog = self.deps.folder_dialog.clone().ok_or_else(|| "choosing a folder needs macOS".to_owned())?;
        let start = start.map(|s| self.typed_folder(s)).transpose()?;
        let chosen = dialog
            .ask_from(
                "Choose a folder to sync Dibs through — iCloud Drive, Dropbox, or any folder your Macs share",
                "Use This Folder",
                start.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        // Chosen in macOS's own window: macOS lets Dibs use that service's files from now on, so
        // it is one of the places a sync key is looked for (`found_elsewhere`, P7).
        if let Some(root) = chosen.as_deref().and_then(|c| self.provider_root(c)) {
            let root = root.to_string_lossy().into_owned();
            let _ = self.update_nests(|n| {
                if !n.granted.contains(&root) {
                    n.granted.push(root);
                }
            });
        }
        Ok(chosen.map(|p| p.to_string_lossy().into_owned()))
    }

    /// The recovery code, for the user who asked to see it — to add another Mac. A Mac with no key
    /// yet makes one now (THE KEY IS MADE LAZILY): asking for the code is asking to add a Mac. Not
    /// where the folder holds another Mac's Nest: that Mac's code is the one to type, here.
    pub fn recovery_code(&self) -> Result<String, String> {
        // In the safe mode the code is not made, and not shown either: the folder it would be
        // typed for is not known (the final round's L8).
        self.refused_here()?;
        if let Some(key) = self.deps.secrets.load_key().map_err(|e| keychain_refused(&e.to_string()))? {
            self.mark_set_up();
            return Ok(key.expose_recovery_code().expose());
        }
        if !self.enabled() {
            return Err("Sync is off on this Mac. Turn it on to set it up and see its recovery code.".into());
        }
        let key = self.make_key_now(false)?;
        self.started_with_new_key();
        Ok(key.expose_recovery_code().expose())
    }

    /// The way out when the folder holds a Nest this Mac cannot join — its code lost, its Macs gone
    /// (upgrade-sync-ux #8): start this Mac's own synced copy in the folder anyway, beside it. The
    /// Nests there now are remembered as chosen-beside, so they never stop this Mac again.
    pub fn start_here(&self) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let (folder, is_icloud) = self.folder();
        let folder = folder.ok_or_else(|| ICLOUD_OFF.to_owned())?;
        let key = self.deps.secrets.load_key().map_err(|e| keychain_refused(&e.to_string()))?;
        let owners = owners_of(&folder, self.provider(is_icloud).as_ref(), key.as_ref(), &self.set_aside_keys())
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())?;
        // Started here: this Mac makes the folder now, whoever made the key (#11's way out).
        let starting = key.as_ref().map(|k| k.key_id().to_hex());
        self.update_nests(|n| {
            for id in &owners.others {
                if !n.beside.contains(&id.to_hex()) {
                    n.beside.push(id.to_hex());
                }
            }
            if let Some(id) = starting {
                n.joined.retain(|j| *j != id);
                if !n.made.contains(&id) {
                    n.made.push(id);
                }
            }
        })?;
        if key.is_none() {
            self.make_key_now(true)?;
        }
        self.set_enabled_setting(true)?;
        self.started_with_new_key();
        Ok(self.view())
    }

    /// Whether the Keychain holds a key: what Settings › Sync asks with sync off, when a start has
    /// not read it, so "Erase synced data" is offered whenever a Nest of this Mac's exists.
    ///
    /// Asked when the user opens Settings › Sync, so a key a launch did not read — it reads none
    /// until sync was set up here ([`Self::ever_set_up`]) — is found then: one iCloud Keychain
    /// brought from another Mac, say. Found, sync starts with it.
    pub fn check_key(&self) -> SyncStatusView {
        if self.refused_here().is_err() {
            return self.view();
        }
        let has = self.deps.secrets.load_key().ok().map(|k| k.is_some());
        lock(&self.inner).has_key = has;
        if has == Some(true) && !self.ever_set_up() {
            self.mark_set_up();
            self.request_start();
        }
        self.view()
    }

    /// Join another Mac's Nest with its recovery code. The code must open a Mac's registry in the
    /// folder first (upgrade-sync-ux #9): a stale code — one from before "Erase synced data" or "A
    /// Mac was lost…" — or another folder's would take this Mac out of its own sync for nothing.
    pub fn join(&self, typed: &str) -> Result<SyncStatusView, String> {
        self.join_in(typed, JoinAt::Here)
    }

    fn join_in(&self, typed: &str, at: JoinAt) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let code = RecoveryCode::parse(typed).map_err(|e| e.to_string())?;
        let key = NestKey::from_recovery_code(&code);
        let current = self.deps.secrets.load_key().ok().flatten().map(|k| k.key_id());
        // This Mac's own code, or the Nest it is already in: nothing to leave, nothing to remove.
        if current != Some(key.key_id()) {
            // Where the code opens: here, or the folder of this Mac's it opens in instead (#2) —
            // found, or pointed at in macOS's folder window (P2). Moved to only after the key is
            // stored, and through `move_folder` (P3).
            let mut moving_to: Option<PathBuf> = None;
            if let Err(why) = self.opens_here(&key) {
                let there = match &at {
                    JoinAt::In(chosen) => Some(self.opens_in(chosen, &key)?.ok_or_else(|| {
                        format!("That code opens nothing in {} either, so this Mac was left as it was.", chosen.display())
                    })?),
                    _ if self.code_retired_here(&key)? => return Err(why),
                    _ => self.found_elsewhere(&key)?.map(|(there, provider)| (there, provider.name)).map(|(there, name)| {
                        if matches!(at, JoinAt::Found) {
                            Ok(there)
                        } else {
                            let here = match self.folder() {
                                (Some(folder), is_icloud) => self.provider_view(&folder, is_icloud).name,
                                (None, _) => "this Mac's sync folder".to_owned(),
                            };
                            Err(format!(
                                "That code opens nothing in {here}, but your other Mac syncs through {name}: it opens its synced \
                                 copy there. To sync through {name} on this Mac too, choose Join through {name}."
                            ))
                        }
                    }).transpose()?,
                };
                let Some(there) = there else { return Err(format!("{why} {FIND_IT}")) };
                // Checked before anything changes.
                self.checked_folder(&there.to_string_lossy())?;
                moving_to = Some(there);
            }
            let previous = self.deps.secrets.load_key().ok().flatten();
            // The new key first: a Keychain that refuses it leaves this Mac in the sync it was in,
            // its files there and its key with them.
            let storage = self.deps.secrets.store_key(&key).map_err(|e| keychain_refused(&e.to_string()))?;
            self.mark_set_up();
            // A Nest this Mac joined: its folder is the starting Mac's to make (R8).
            let id = key.key_id().to_hex();
            let _ = self.update_nests(|n| {
                if !n.joined.contains(&id) {
                    n.joined.push(id);
                }
            });
            // Leaving whatever Nest this Mac was in: its own objects there go.
            let leaving = {
                let mut inner = lock(&self.inner);
                *lock(&self.intake) = None;
                self.running.store(false, Ordering::SeqCst);
                self.allowed.store(false, Ordering::SeqCst);
                inner.key_storage = Some(storage);
                inner.has_key = Some(true);
                inner.running.take()
            };
            if let Some(running) = leaving {
                let _ = running.engine.remove_own_objects();
            }
            // Then the move, as any move goes (ff2-life's `move_folder_with`: the safe mode and macOS 13
            // refused, word left in the old folder where other Macs sync; the user's choice of the
            // folder its answer). Its own copy there is gone already — it left that copy above — so
            // there is no copy to remove. Refused, the key this Mac had is put back, and it joined
            // nothing.
            if let Some(there) = moving_to {
                if let Err(why) = self.move_folder_with(Some(&there.to_string_lossy()), true, false) {
                    let _ = match &previous {
                        Some(key) => self.deps.secrets.store_key(key).map(drop),
                        None => self.deps.secrets.delete_key(),
                    };
                    let id = key.key_id().to_hex();
                    let _ = self.update_nests(|n| n.joined.retain(|j| *j != id));
                    return Err(why);
                }
            }
        }
        self.set_enabled_setting(true)?;
        self.start();
        // One round now (the final round's L12): it reads the registry the code just opened, so
        // the status says who this Mac now syncs with — never "Ready… until another Mac joins" over
        // a join — and this Mac's history is on its way.
        Ok(self.round(&clips::now_iso8601()))
    }

    /// Sync through the folder this Mac's key opens in, when it opens nothing here (P1): the one it
    /// was found in (`found_elsewhere`, "Sync through Dropbox"), or `chosen` in macOS's folder window
    /// ("Find it…"). A move like any other (`move_folder`).
    pub fn follow_key(&self, chosen: Option<&str>) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let key = match self.deps.secrets.load_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Err(NO_KEY_HERE.into()),
            Err(e) => return Err(keychain_refused(&e.to_string())),
        };
        let there = match chosen {
            Some(chosen) => {
                let chosen = self.typed_folder(chosen)?;
                self.opens_in(&chosen, &key)?
                    .ok_or_else(|| format!("This Mac's sync key opens nothing in {} either, so nothing was changed.", chosen.display()))?
            }
            None => self.found_elsewhere(&key)?.map(|(there, _)| there).ok_or_else(|| FIND_IT.to_owned())?,
        };
        // A move like any other (`move_folder_with`); a Mac that waited for its folder put no copy of
        // its own anywhere, so there is none to remove.
        self.move_folder_with(Some(&there.to_string_lossy()), true, false)?;
        Ok(self.round(&clips::now_iso8601()))
    }

    /// [`Self::join`], in `folder` as macOS's folder window chose it ("Find it…", P2): the folder
    /// itself, or the `Dibs Sync` placed in it.
    pub fn join_in_folder(&self, typed: &str, folder: &str) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let chosen = self.typed_folder(folder)?;
        self.join_in(typed, JoinAt::In(chosen))
    }

    /// Where in `chosen` — itself, or the `Dibs Sync` placed in it — `key` opens a Mac's registry.
    fn opens_in(&self, chosen: &Path, key: &NestKey) -> Result<Option<PathBuf>, String> {
        let placed = self.placed_folder(chosen);
        for dir in [placed, chosen.to_path_buf()] {
            if !dir.is_dir() {
                continue;
            }
            let owners = owners_of(
                &dir,
                self.provider_for(&dir, false).as_ref(),
                Some(key),
                &BTreeSet::new(),
            )
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())?;
            if owners.ours > 0 {
                return Ok(Some(dir));
            }
        }
        Ok(None)
    }

    /// Whether `key` is retired in this Mac's folder: a join with it looks nowhere else.
    fn code_retired_here(&self, key: &NestKey) -> Result<bool, String> {
        let (Some(folder), is_icloud) = self.folder() else { return Ok(false) };
        owners_of(&folder, self.provider(is_icloud).as_ref(), Some(key), &BTreeSet::new())
            .map(|owners| owners.ours_retired)
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())
    }

    /// The `~/Library/CloudStorage` service's own folder that `path` is in.
    fn provider_root(&self, path: &Path) -> Option<PathBuf> {
        let storage = self.home().join("Library/CloudStorage");
        let first = path.strip_prefix(&storage).ok()?.components().next()?;
        Some(storage.join(first.as_os_str()))
    }

    /// This Mac's device id under `key`: its hardware and this account (`open_engine`'s).
    pub(crate) fn device_for(&self, key: &NestKey) -> Result<super::DeviceUuid, String> {
        let hardware = self.deps.host.hardware_id().map_err(|e| format!("Sync could not identify this Mac: {e}"))?;
        Ok(derive_device_id_for(&hardware, &self.stable_account(), key))
    }

    /// The account's id, kept (P11): Directory Services' answer, noted the first time; and when a
    /// later read fails (`uid=<n>`, the fallback), the noted one — so the device id never flips.
    fn stable_account(&self) -> String {
        let read = self.deps.host.account_id();
        let noted = self.nests().account;
        if read.starts_with("guid=") {
            if noted.as_deref() != Some(read.as_str()) {
                let _ = self.update_nests(|n| n.account = Some(read.clone()));
            }
            return read;
        }
        noted.unwrap_or(read)
    }

    /// [`Self::join`], in the cloud folder the code opens when it opens nothing in this one — what
    /// "Join through Dropbox" asks after a join named that folder (the providers re-check's #2).
    pub fn join_through(&self, typed: &str) -> Result<SyncStatusView, String> {
        self.join_in(typed, JoinAt::Found)
    }

    /// The cloud folder of this Mac's — iCloud Drive's, each `~/Library/CloudStorage` provider's —
    /// other than the one it syncs through, in which `key` opens a Mac's registry, with its provider:
    /// where the Mac that showed the code syncs. Only registries are read, as a join reads them.
    ///
    /// ONLY WHERE NO PROMPT COMES (the final re-check's P7): iCloud Drive's, and the services whose
    /// folder this Mac chose in macOS's folder window ([`Nests::granted`]) or syncs through now —
    /// reading another's files can make macOS ask, once per service, and a refusal would read as
    /// "not there". Anywhere else, "Find it…" opens that window.
    fn found_elsewhere(&self, key: &NestKey) -> Result<Option<(PathBuf, super::providers::ProviderView)>, String> {
        let current = self.folder().0;
        let mut granted: BTreeSet<PathBuf> = self.nests().granted.into_iter().map(PathBuf::from).collect();
        granted.extend(current.as_deref().and_then(|c| self.provider_root(c)));
        for (path, provider) in super::providers::choices(&self.home(), &super::providers::Disk) {
            let is_icloud = provider.kind == super::providers::ProviderKind::ICloudDrive;
            let may_look = is_icloud || self.provider_root(&path).is_some_and(|root| granted.contains(&root));
            if !may_look || current.as_ref().is_some_and(|c| same_folder(c, &path)) || !path.is_dir() {
                continue;
            }
            let owners = owners_of(
                &path,
                self.provider_for(&path, is_icloud).as_ref(),
                Some(key),
                &BTreeSet::new(),
            )
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())?;
            if owners.ours > 0 {
                return Ok(Some((path, provider)));
            }
        }
        Ok(None)
    }

    /// Whether `key` opens a Mac's registry in the folder, live: what a join checks before it
    /// changes anything. The error says what to do.
    fn opens_here(&self, key: &NestKey) -> Result<(), String> {
        let (folder, is_icloud) = self.folder();
        let Some(folder) = folder else { return Err(ICLOUD_OFF.into()) };
        if is_icloud && !folder.parent().is_some_and(Path::is_dir) {
            return Err(ICLOUD_OFF.into());
        }
        if !folder.is_dir() {
            return Err(if is_icloud {
                "iCloud Drive has no Dibs Sync folder on this Mac yet. If your other Mac shows its recovery code, iCloud \
                 may still be bringing the folder here: try again in a minute."
                    .into()
            } else if folder.parent().is_some_and(Path::is_dir) {
                // A provider's folder that is here, and its `Dibs Sync` not yet: the other Mac's is
                // on its way, and this Mac never makes one of its own (R8, #2).
                let provider = self.provider_view(&folder, false);
                let who = if provider.kind.has_placeholders() { provider.name } else { "The app that syncs this folder".to_owned() };
                format!(
                    "{who} hasn't brought the Dibs Sync folder to this Mac yet. If your other Mac shows its recovery code, \
                     try again in a minute — or choose the folder your other Mac syncs through."
                )
            } else {
                format!("The sync folder can't be reached ({}). Reconnect it, or choose the folder your other Mac syncs through.", folder.display())
            });
        }
        // A folder this Mac may not list holds nothing it can see, which is not "opens nothing" (#4).
        for dir in [folder.clone(), folder.join(keys::DEVICES_FOLDER)] {
            match std::fs::read_dir(&dir) {
                Err(e) if e.raw_os_error() == Some(libc::EPERM) => {
                    let name = self.provider_view(&folder, is_icloud).name;
                    return Err(format!(
                        "macOS isn't letting Dibs read {name}. Open System Settings › Privacy & Security › Files & Folders, turn \
                         on Dibs, then reopen Dibs."
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err("Dibs may not read the sync folder: in Finder, choose it, then File › Get Info, and under \
                                Sharing & Permissions give yourself Read & Write."
                        .into());
                }
                _ => {}
            }
        }
        let owners = owners_of(&folder, self.provider(is_icloud).as_ref(), Some(key), &BTreeSet::new())
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())?;
        if owners.ours_retired {
            return Err("That code belongs to a synced copy that was erased, or replaced after a Mac was lost. Type the \
                        recovery code Settings › Sync shows on your other Mac now."
                .into());
        }
        if owners.ours > 0 {
            return Ok(());
        }
        if owners.downloading {
            return Err("iCloud is still downloading the sync folder to this Mac. Try again in a minute.".into());
        }
        // Every Mac of that copy left this folder (the re-check's #11): said, with where to look.
        if owners.ours_left > 0 {
            return Err("Every Mac that synced here with that code has left this folder: they now sync through another \
                        folder, or another synced copy. Choose the folder your other Mac uses with Choose folder…, then \
                        type its code again."
                .into());
        }
        // The right code typed before iCloud brought the other Mac's registry here reads the same
        // as a stale one: said, so a code that is right is not doubted.
        let arriving = if is_icloud {
            " If that Mac only just showed its code, iCloud may still be bringing its files here: try again in a minute."
        } else {
            ""
        };
        Err(format!(
            "That code opens nothing in {}, so this Mac was left as it was. Type the code shown in Settings › Sync on a \
             Mac that syncs through this folder — and only a code one of your own Macs shows you.{arriving}",
            if is_icloud { "iCloud Drive › Dibs Sync".to_owned() } else { folder.display().to_string() }
        ))
    }

    /// "Erase synced data": retire the Nest for every Mac and forget the key. Local history stays.
    /// Works with sync off on this Mac too — the user asked for the copy in the folder to go.
    ///
    /// THE KEY IS FORGOTTEN ONLY ONCE THE RETIREMENT IS IN THE FOLDER (sync-security #5): written,
    /// then read back from the folder and opened under the key. A folder that cannot be reached — a
    /// drive unplugged, iCloud Drive off — is an error, and the key is kept: forgotten, it would
    /// leave the other Macs syncing a Nest nobody could ever retire again.
    pub fn erase_synced_data(&self, now: &str) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let key = match self.deps.secrets.load_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Err(NO_KEY_HERE.into()),
            Err(e) => return Err(format!("{} Nothing was erased.", keychain_refused(&e.to_string()))),
        };
        self.retire_confirmed(&key, now, None)?;
        self.remember_retired(&key);
        self.deps.secrets.delete_key().map_err(|e| {
            format!(
                "The synced copy was retired, but the Keychain refused to forget its key ({e}). Your other Macs stop \
                 syncing; this one does at its next start."
            )
        })?;
        lock(&self.inner).has_key = Some(false);
        self.set_enabled_setting(false)?;
        // No Nest is left to tell an unsent erase to.
        self.set_unsent_erase(None);
        Ok(self.view())
    }

    /// About how many bytes joining sends of this Mac's history (the final round's L9): what Settings
    /// › Sync says before a join, or before the code that adds a Mac is shown, since both start a
    /// whole history's upload. Every live clip's flavours that sync — not a hidden clip's, nor an
    /// image larger than `sync.maxBlobBytes` — counted on a connection of its own, never the
    /// store's: one pass of the history, on the command's thread, when the user opens the row.
    pub fn upload_size(&self) -> Result<u64, String> {
        let conn = persist::open_connection(&self.deps.db_path).map_err(|e| format!("The history's size could not be read: {e}"))?;
        let max = self.policy().max_blob_bytes.min(i64::MAX as u64) as i64;
        conn.query_row(
            "SELECT COALESCE(SUM(CASE WHEN f.byte_size <= ?1 THEN f.byte_size ELSE 0 END), 0)
               FROM clip_flavors f JOIN clips c ON c.id = f.clip_id
              WHERE c.deleted_at IS NULL
                AND COALESCE(CASE WHEN json_valid(c.meta_json) THEN json_extract(c.meta_json, '$.secret') END, 0) != 1",
            [max],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as u64)
        .map_err(|e| format!("The history's size could not be read: {e}"))
    }

    /// "Remove the copy" — what turning the backup off asks (the orchestrator's ruling 6): on a Mac
    /// alone, the encrypted copy the backup kept in the folder is retired there, its files removed
    /// and its key forgotten, exactly as "Erase synced data" does — but sync stays on, Ready, and
    /// this Mac's history is untouched. Refused where another Mac syncs with this one: the copy is
    /// theirs too, and "Erase synced data" is the verb that says so.
    pub fn remove_copy(&self, now: &str) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        if self.another_mac.load(Ordering::SeqCst) || self.stored_state(PUBLISHING).as_deref() == Some("another_mac") {
            return Err("Another of your Macs syncs with this one through the folder, so the copy there is theirs too. To \
                        remove it from every Mac, choose Erase synced data."
                .into());
        }
        let key = match self.deps.secrets.load_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Err("This Mac has no sync key, so it has no copy in the sync folder to remove.".into()),
            Err(e) => return Err(format!("{} Nothing was removed.", keychain_refused(&e.to_string()))),
        };
        // ASKED OF THE FOLDER, NOT OF MEMORY (the re-check's #12): a Mac that joined a moment ago is
        // in the registry before this Mac's next round says so, and Remove is the default answer.
        if let (Some(folder), is_icloud) = self.folder() {
            let owners = owners_of(&folder, self.provider(is_icloud).as_ref(), Some(&key), &self.set_aside_keys())
                .map_err(|_| format!("{OWNER_STILL_CHANGING} Nothing was removed."))?;
            if owners.downloading {
                return Err("A file in the sync folder is still downloading, so Dibs can't tell yet whether another of your \
                            Macs has joined. Nothing was removed: try again in a minute."
                    .into());
            }
            let own = self.deps.host.hardware_id().ok().map(|hw| derive_device_id_for(&hw, &self.deps.host.account_id(), &key).to_string());
            if owners.ours_devices.iter().any(|d| Some(d) != own.as_ref()) {
                return Err("Another of your Macs has just joined this Mac's sync, so the copy is theirs too now. Nothing was \
                            removed; to remove it from every Mac, choose Erase synced data."
                    .into());
            }
        }
        self.retire_confirmed(&key, now, None)?;
        self.remember_retired(&key);
        self.deps.secrets.delete_key().map_err(|e| {
            format!("The copy was removed from the sync folder, but the Keychain refused to forget its key ({e}). Choose Remove the copy again.")
        })?;
        lock(&self.inner).has_key = Some(false);
        self.published_here.store(false, Ordering::SeqCst);
        self.allowed.store(false, Ordering::SeqCst);
        self.set_unsent_erase(None);
        // Ready again: a key and a folder are made when the user next adds a Mac.
        self.start();
        Ok(self.view())
    }

    /// "A Mac was lost…" (the owner's ruling 2): retire this Nest's key — every Mac holding it reads
    /// the retirement and stops, the lost one too if it ever runs again — then start a new Nest in
    /// the same folder under a new key, whose recovery code Settings shows next, for the Macs that
    /// remain. The lost Mac keeps what it already had, on its disk; it cannot open anything written
    /// from now on.
    ///
    /// The old key's files the other Macs left in the folder are removed (`sweep_retired`): once
    /// retired nobody reads them, and the new Nest does not count them as "a different sync key".
    pub fn lost_mac(&self, now: &str) -> Result<SyncStatusView, String> {
        self.refused_here()?;
        let old = match self.deps.secrets.load_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Err("This Mac has no sync key, so there is no synced copy to start again.".into()),
            Err(e) => return Err(format!("{} Nothing was changed.", keychain_refused(&e.to_string()))),
        };
        // An erase the other Macs were never told of goes with this Mac into the new copy (FX-S2's
        // re-check #5): what it erased, as the old copy holds it, read now, before the old copy is
        // retired. Dropped, the Macs that remain would join the new copy with the erased clips and
        // seed them back to every Mac, this one too.
        let carried = lock(&self.unsent).clone().map(|unsent| {
            // Carried once already — an earlier "A Mac was lost…" whose new copy refused it — it
            // names what the copy before that held, which this copy never did.
            let change = unsent.carried.as_deref().and_then(|sealed| open_carried(&old, sealed)).unwrap_or_else(|| {
                let scope = self.erase_scope_of(&old);
                LocalChange::ErasedCarried {
                    at: unsent.at.clone(),
                    device_name: unsent.device_name.clone(),
                    hashes: scope.hashes,
                    boards: scope.boards,
                    snippets: scope.snippets,
                }
            });
            (UnsentErase { carried: None, ..unsent }, change)
        });
        // "lost", in the statement: the Macs that read it can tell this from an erase.
        self.retire_confirmed(&old, now, Some("lost"))?;
        // Alone in the copy that follows until another Mac joins it: no hook queues for it as if
        // the old copy's Macs were in it (ruling 1), from now — not only once it starts.
        self.allowed.store(false, Ordering::SeqCst);
        self.another_mac.store(false, Ordering::SeqCst);
        self.published_here.store(false, Ordering::SeqCst);
        self.publishing_known.store(true, Ordering::SeqCst);
        self.remember_retired(&old);
        if let (Some(folder), is_icloud) = self.folder() {
            sweep_retired(&folder, self.provider(is_icloud).as_ref(), old.key_id()).map_err(|_| {
                "The old synced copy was retired, but the sync folder is still changing; try again before starting the replacement copy."
                    .to_owned()
            })?;
        }
        let new = NestKey::generate().map_err(|e| {
            format!("The old synced copy was retired, but a new sync key could not be made ({e}). Turn sync on to try again.")
        })?;
        let storage = self.deps.secrets.store_key(&new).map_err(|e| {
            format!(
                "The old synced copy was retired, but the new sync key could not be saved in the Keychain ({e}). Turn sync \
                 on to try again."
            )
        })?;
        self.remember_made(&new)?;
        {
            let mut inner = lock(&self.inner);
            inner.key_storage = Some(storage);
            inner.has_key = Some(true);
        }
        self.set_enabled_setting(true)?;
        match carried {
            Some((unsent, change)) => self.carry_erase(&new, unsent, change),
            None => self.set_unsent_erase(None),
        }
        self.started_with_new_key();
        Ok(self.view())
    }

    /// What an erase made under `key` names, from its copy's lattice as this Mac holds it: the
    /// running engine's, or the one in the database.
    fn erase_scope_of(&self, key: &NestKey) -> local::EraseScope {
        if let Some(running) = lock(&self.inner).running.as_ref().filter(|r| r.key == key.key_id()) {
            return local::erase_scope(running.engine.lattice());
        }
        let Ok(conn) = persist::open_connection(&self.deps.db_path) else { return local::EraseScope::default() };
        let db = SyncDb::new(&conn, key.at_rest());
        match db.key_id() {
            Ok(Some(id)) if id == key.key_id().to_hex() => db.load_lattice().map(|l| local::erase_scope(&l.state)).unwrap_or_default(),
            _ => local::EraseScope::default(),
        }
    }

    /// Queue `unsent`, the erase the old copy's Macs were never told of, as the FIRST change of the
    /// new copy under `key` (`LocalChange::ErasedCarried`), and publish it before anything else —
    /// before any Mac joins, so the one that does reads it before it seeds: it erases what it had
    /// of it and seeds none of it back (`apply::Apply::EraseCopiedBefore`, `local::capture`'s seed
    /// rule). It holds no clip — the hashes it names are sealed, as every record is — so a Mac
    /// alone publishes it (the owner's ruling 1 keeps the HISTORY here). Not queued — the
    /// database refused — it stays unsent, said, with its retry.
    ///
    /// THE SCOPE OUTLIVES A REFUSAL (the final round's L4): what the erase names was read from the
    /// old copy, which is retired by now and never readable again, so a refused queue keeps it —
    /// sealed with `key` ([`UnsentErase::carried`]) — and "Try again" carries the same change. Kept
    /// as only a time, "Try again" on a Mac alone would erase nothing anyone is told of, and the
    /// Macs that join the new copy would seed the erased clips back.
    fn carry_erase(&self, key: &NestKey, unsent: UnsentErase, change: LocalChange) {
        self.open_door(key);
        let queued = {
            let mut intake = lock(&self.intake);
            intake.as_mut().map(|door| {
                let db = SyncDb::new(&door.conn, door.at_rest.clone());
                intake::queue(&db, &door.policy, &db, &change, &mut door.cache).map(|_| ()).map_err(|e| e.to_string())
            })
        };
        let carried = || seal_carried(key, &change);
        match queued {
            Some(Ok(())) => {
                self.write_state(CARRYING, Some("1"));
                self.carrying.store(true, Ordering::SeqCst);
                self.set_unsent_erase(None);
            }
            Some(Err(e)) => self.set_unsent_erase(Some(UnsentErase {
                why: format!("the sync database could not be written ({e})"),
                carried: carried(),
                ..unsent
            })),
            None => self.set_unsent_erase(Some(UnsentErase { carried: carried(), ..unsent })),
        }
    }

    /// Retire `key`'s Nest in the folder and confirm it there: the statement, read back from the
    /// folder, opens under the key. Nothing is forgotten before that — not the key, and not the
    /// engine, which is put back if the retirement could not be written. `reason` goes into the
    /// statement (`Engine::retire_because`): `"lost"` for "A Mac was lost…".
    fn retire_confirmed(&self, key: &NestKey, now: &str, reason: Option<&str>) -> Result<(), String> {
        let (folder, is_icloud) = self.folder();
        let unreachable = |why: String| {
            format!("{why} Nothing was erased, and this Mac kept its sync key, so you can try again once the folder is back.")
        };
        let Some(folder) = folder else { return Err(unreachable("iCloud Drive is off on this Mac.".into())) };
        // iCloud Drive itself, not only the folder: a folder made again under a missing iCloud Drive
        // is a local one no other Mac reads (sync-security #5's variant).
        if is_icloud && !folder.parent().is_some_and(Path::is_dir) {
            return Err(unreachable("iCloud Drive is off on this Mac.".into()));
        }
        if let Err(e) = validate_folder(&folder, &self.deps.guards) {
            return Err(unreachable(format!("The sync folder can't be reached: {e}.")));
        }
        let mut inner = lock(&self.inner);
        let was_running = inner.running.is_some();
        let mut engine = match inner.running.take() {
            Some(running) => {
                self.running.store(false, Ordering::SeqCst);
                running.engine
            }
            None => self.open_engine(key.clone(), &folder, is_icloud).map_err(unreachable)?,
        };
        let statement = keys::retired_key(&engine.config().device);
        if let Err(e) = engine.retire_because(now, reason) {
            if was_running {
                let history = StoreHistory::new(self.deps.store.clone(), self.deps.settings.clone(), self.deps.blob_root.clone())
                    .with_boards_changed(self.boards_changed.clone())
                    .with_notes_changed(self.notes_changed.clone())
                    .with_hidden_clips_changed(self.hidden_clips_changed.clone());
                inner.running = Some(Running { engine, history, key: key.key_id(), nest_key: key.clone() });
            }
            return Err(unreachable(format!("The sync folder refused the erase ({e}).")));
        }
        *lock(&self.intake) = None;
        drop(inner);
        let confirmed = read_small(&folder.join(&statement))
            .map_err(|_| {
                "The erase was written, but the sync folder is still changing; try again. This Mac kept its sync key."
                    .to_owned()
            })?
            .is_some_and(|bytes| crypto::open(key, &statement, &bytes).is_ok());
        if !confirmed {
            return Err(
                "The erase was written, but could not be read back from the sync folder, so this Mac kept its sync key. Check \
                 the folder, then choose Erase synced data again."
                    .into(),
            );
        }
        Ok(())
    }

    /// Make this Mac's key, now: the user asked for something that needs one. Not where the folder
    /// holds another Mac's Nest — unless `beside`, the user's explicit "Start a new synced copy
    /// here". The folder (iCloud Drive's `Dibs Sync`) is made here too, and not at a launch.
    ///
    /// ONE AT A TIME, and never over a key made a moment ago: two asks at once — a double click on
    /// Show recovery code, a second press while macOS asks about the Keychain, the backup switch's
    /// start beside either — would each make a key, the second replace the first in the Keychain,
    /// and the code shown first open nothing. A key already there is returned, with no storage
    /// to tell (`None`).
    fn make_key(&self, beside: bool) -> Result<(NestKey, Option<KeyStorage>), String> {
        let _one = lock(&self.keying);
        if let Ok(Some(key)) = self.deps.secrets.load_key() {
            return Ok((key, None));
        }
        let (folder, is_icloud) = self.folder();
        let folder = folder.ok_or_else(|| ICLOUD_OFF.to_owned())?;
        if is_icloud {
            if !folder.parent().is_some_and(Path::is_dir) {
                return Err(ICLOUD_OFF.into());
            }
            let _ = std::fs::create_dir_all(&folder);
        } else {
            // A chosen folder's `Dibs Sync`, made by the Mac that sets sync up in it (the
            // providers re-check's #1): choosing the folder made nothing.
            make_sync_folder(&folder);
        }
        validate_folder(&folder, &self.deps.guards).map_err(|e| format!("{e}."))?;
        let owners = owners_of(&folder, self.provider(is_icloud).as_ref(), None, &self.set_aside_keys())
            .map_err(|_| OWNER_STILL_CHANGING.to_owned())?;
        if owners.downloading {
            return Err(ICLOUD_DOWNLOADING.into());
        }
        if !beside && !owners.others.is_empty() {
            return Err(ANOTHER_MACS.into());
        }
        let key = NestKey::generate().map_err(|e| format!("Sync could not make a key on this Mac ({e})."))?;
        let storage = self.deps.secrets.store_key(&key).map_err(|e| keychain_refused(&e.to_string()))?;
        // Kept only with the note that this Mac made it (P8): without it, nothing is set up.
        if let Err(why) = self.remember_made(&key) {
            let _ = self.deps.secrets.delete_key();
            return Err(format!("{why} Nothing was set up; try again."));
        }
        self.mark_set_up();
        Ok((key, Some(storage)))
    }

    /// [`Self::make_key`], and the status told: for a caller that holds no lock.
    fn make_key_now(&self, beside: bool) -> Result<NestKey, String> {
        let (key, storage) = self.make_key(beside)?;
        let mut inner = lock(&self.inner);
        if storage.is_some() {
            inner.key_storage = storage;
        }
        inner.has_key = Some(true);
        Ok(key)
    }

    /// After a new key: start, and run one round, so this Mac's registry is in the folder before
    /// its code is typed anywhere — a join checks for it.
    fn started_with_new_key(&self) {
        self.start();
        self.round(&clips::now_iso8601());
    }

    /// Everything [`Self::start`] needs before it opens the engine (its own comment says what):
    /// the key, the folder, and that the folder is the key's to sync in. `None` when sync cannot run
    /// yet, with why in the status.
    ///
    /// With a key, the queue's door opens here, first (upgrade #3): what the user does while the
    /// folder is missing, iCloud Drive is off or the registry is still downloading is queued, not
    /// dropped. A start that cannot run for a reason that passes — the folder, iCloud Drive, the
    /// Keychain, a download — is tried again at the next round.
    fn prepared(&self, inner: &mut Inner) -> Option<(NestKey, PathBuf, bool)> {
        inner.notice_kind = None;
        // NEVER SET UP, NEVER ASKED (the final round's L3): a Mac that has never held a sync key
        // has nothing to read, so a launch asks neither the Keychain — a locked login keychain asks
        // the user for its password — nor iCloud Drive, whose first look may ask too, and a "no"
        // there would read as "iCloud Drive is off". Ready, until the user sets sync up. A key that
        // came another way is found when Settings › Sync is opened ([`Self::check_key`]).
        if !self.backup_on() && !self.ever_set_up() {
            inner.has_key = Some(false);
            self.alone_without_a_key();
            say(inner, NoticeKind::Ready, READY);
            return None;
        }
        let key = match self.deps.secrets.load_key() {
            Ok(Some(key)) => {
                inner.keychain_refusals = 0;
                inner.keychain_next = None;
                self.mark_set_up();
                key
            }
            Ok(None) if self.backup_on() => match self.make_key(false) {
                // The backup is the user's explicit "keep a copy with one Mac": its key is made now.
                Ok((key, storage)) => {
                    if storage.is_some() {
                        inner.key_storage = storage;
                    }
                    key
                }
                Err(why) => {
                    // Said as what it is: another Mac's Nest here is that Mac's code to type.
                    let kind = match why.as_str() {
                        ANOTHER_MACS => NoticeKind::AnotherMac,
                        ICLOUD_OFF => NoticeKind::ICloudOff,
                        ICLOUD_DOWNLOADING => NoticeKind::Downloading,
                        _ => NoticeKind::CouldNotStart,
                    };
                    inner.has_key = Some(false);
                    self.alone_without_a_key();
                    say(inner, kind, &why);
                    return None;
                }
            },
            Ok(None) => {
                inner.has_key = Some(false);
                self.alone_without_a_key();
                // A stat of iCloud Drive's own folder — never a read of what is in it — so a Mac
                // with iCloud Drive off is not told it is ready.
                match self.folder() {
                    (None, _) => say(inner, NoticeKind::ICloudOff, ICLOUD_OFF),
                    (Some(folder), true) if !folder.parent().is_some_and(Path::is_dir) => say(inner, NoticeKind::ICloudOff, ICLOUD_OFF),
                    _ => say(inner, NoticeKind::Ready, READY),
                }
                return None;
            }
            Err(e) => {
                // ASKED AGAIN LATER, NOT EVERY ROUND (the final round's L2): a locked keychain asks
                // the user for its password each time it is read. Tried again after a wait that
                // grows — a minute, two, four… half an hour — and at once on "Try again".
                let waits = KEYCHAIN_WAITS[(inner.keychain_refusals as usize).min(KEYCHAIN_WAITS.len() - 1)];
                inner.keychain_refusals = inner.keychain_refusals.saturating_add(1);
                // The process's own clock (L10): a wall clock set back would make the wait for ever.
                inner.keychain_next = Some(self.monotonic_now() + std::time::Duration::from_secs(waits * 60));
                let when = if waits == 1 { "in a minute".to_owned() } else { format!("in {waits} minutes") };
                say(
                    inner,
                    NoticeKind::Keychain,
                    &format!("{} Dibs asks the Keychain again {when}, or now if you choose Try again in Settings › Sync.", keychain_refused(&e.to_string())),
                );
                // What the user does meanwhile cannot be queued — the queue is sealed with the key —
                // so the next start that can reconciles with the history. Whether this Mac publishes
                // is not known without it (L17, L18).
                inner.retry_start = true;
                self.publishing_known.store(false, Ordering::SeqCst);
                // Whether its copy is in the folder, read without the key (the re-check's #1): alone
                // with one, a hide or a delete meanwhile is still a removal the hooks hear.
                self.published_here.store(self.published_in_folder(), Ordering::SeqCst);
                self.close_door();
                self.mark_reconcile();
                return None;
            }
        };
        inner.has_key = Some(true);
        self.open_door(&key);
        // Whether this Mac publishes, for THIS key's Nest, read before anything below can stop the
        // start: a start stopped with the last key's word on it — another Mac in a copy since retired
        // by "A Mac was lost…" — kept this Mac queueing for a new copy it is alone in (ruling 1).
        self.load_publishing();
        let (folder, is_icloud) = self.folder();
        let Some(folder) = folder else {
            say(inner, NoticeKind::ICloudOff, ICLOUD_OFF);
            inner.retry_start = true;
            return None;
        };
        if is_icloud {
            if !folder.parent().is_some_and(Path::is_dir) {
                say(inner, NoticeKind::ICloudOff, ICLOUD_OFF);
                inner.retry_start = true;
                return None;
            }
            if !self.joined(&key) {
                let _ = std::fs::create_dir_all(&folder);
            }
        } else if !self.joined(&key) {
            make_sync_folder(&folder);
        }
        // A Nest this Mac joined is never made here (providers.md R8): made, the provider would keep
        // both folders — iCloud's "Dibs Sync 2" — and each Mac would sync through its own. Waited
        // for, and said.
        // A joined Mac waits for its folder, and the `devices/` in it (P12), that the Mac which made
        // them brings — or finds its key's copy elsewhere (P1).
        if self.joined(&key) && (!folder.is_dir() || !folder.join(keys::DEVICES_FOLDER).is_dir()) {
            inner.retry_start = true;
            // On a drive or a share that is not connected: nothing is on its way (#11).
            if let Some(volume) = unmounted_volume(&folder) {
                let text = format!(
                    "The sync folder is on “{volume}”, which isn't connected to this Mac. Reconnect the drive, or connect to \
                     the share in Finder (Go › Connect to Server), and sync starts again."
                );
                say(inner, NoticeKind::FolderAway, &text);
                return None;
            }
            // Its copy in another folder of this Mac's: followed when the user says, never begun again
            // here (P1).
            match self.found_elsewhere(&key) {
                Ok(Some((_, provider))) => {
                    let (here, name) = (self.provider_view(&folder, is_icloud).name, provider.name);
                    let text = format!(
                        "Your other Mac syncs through {name}: this Mac's sync key opens its synced copy there, not in {here}. To \
                         sync there too, choose Sync through {name}."
                    );
                    say(inner, NoticeKind::KeyOpensElsewhere, &text);
                    return None;
                }
                Ok(None) => {}
                Err(_) => {
                    say(inner, NoticeKind::CouldNotStart, OWNER_STILL_CHANGING);
                    return None;
                }
            }
            // And a folder that never comes — the Mac that made it gone, the provider not signed in
            // here — is waited for a bounded number of rounds, then this Mac offers to find it or start it.
            inner.folder_waits = inner.folder_waits.saturating_add(1);
            if inner.folder_waits < FOLDER_WAIT_ROUNDS {
                say(inner, NoticeKind::Downloading, BRINGING_THE_FOLDER);
            } else {
                let who = self.provider_view(&folder, is_icloud).name;
                let text = format!(
                    "Dibs has waited for the sync folder to come from your other Mac, and it hasn't. {FIND_IT} If it syncs \
                     through {who}, check that {who} is on here and signed in to the same account as there. If none of your \
                     Macs syncs any more, choose Start a new synced copy here."
                );
                say(inner, NoticeKind::FolderNeverArrived, &text);
            }
            return None;
        }
        inner.folder_waits = 0;
        if let Err(e) = validate_folder(&folder, &self.deps.guards) {
            inner.problems.push(Problem::FolderMissing { why: e.to_string() });
            // The drive comes back, the folder is made again: tried every round (upgrade #3b).
            inner.retry_start = true;
            return None;
        }
        // A SECOND MAC DOES NOT START A SECOND NEST (the module comment): a key whose Nest is not
        // in this folder, where another's is, is that Mac's to join.
        let owners = match owners_of(&folder, self.provider(is_icloud).as_ref(), Some(&key), &self.set_aside_keys()) {
            Ok(owners) => owners,
            Err(_) => {
                say(inner, NoticeKind::CouldNotStart, OWNER_STILL_CHANGING);
                inner.retry_start = true;
                return None;
            }
        };
        if owners.downloading {
            say(inner, NoticeKind::Downloading, ICLOUD_DOWNLOADING);
            inner.retry_start = true;
            return None;
        }
        // A retirement of this key is the engine's to read and honour, whoever else is here.
        if owners.ours == 0 && !owners.ours_retired && !owners.others.is_empty() {
            say(inner, NoticeKind::AnotherMac, ANOTHER_MACS);
            return None;
        }
        // Running: what the folder says beside this Nest (upgrade-sync-ux #20).
        if let Some((kind, text)) = folder_notice(&folder, is_icloud, &key, &owners) {
            say(inner, kind, &text);
        }
        // A test build's folder (#14): its root `meta/` and `blobs/` are a layout this version never
        // reads, so what they hold met silence. Said once, when nothing else is.
        let test_build = ["meta", "blobs"].iter().any(|d| std::fs::symlink_metadata(folder.join(d)).is_ok_and(|m| m.is_dir()));
        if test_build && inner.notice_kind.is_none() {
            say(inner, NoticeKind::TestBuild, TEST_BUILD);
        }
        Some((key, folder, is_icloud))
    }

    /// The backup switch (`sync.backup`): keep an encrypted copy in the folder with one Mac.
    fn backup_on(&self) -> bool {
        self.deps.settings.get_bool(BACKUP_KEY).unwrap_or(false)
    }

    fn nests_path(&self) -> PathBuf {
        self.deps.db_path.with_file_name(NESTS_FILE)
    }

    fn nests(&self) -> Nests {
        std::fs::read(self.nests_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Change [`Nests`], written whole and renamed into place.
    fn update_nests(&self, change: impl FnOnce(&mut Nests)) -> Result<(), String> {
        let mut nests = self.nests();
        change(&mut nests);
        let path = self.nests_path();
        let temp = path.with_extension("json.tmp");
        let json = serde_json::to_vec(&nests).map_err(|e| e.to_string())?;
        std::fs::write(&temp, json).and_then(|()| std::fs::rename(&temp, &path)).map_err(|e| {
            format!("Dibs could not note which synced copies are this Mac's ({e}).")
        })
    }

    /// Whether this Mac joins `key`'s Nest rather than starting it (R8): it joined with another Mac's
    /// code, or it did not make the key — iCloud Keychain brought it (the providers re-check's #7).
    fn joined(&self, key: &NestKey) -> bool {
        let (nests, id) = (self.nests(), key.key_id().to_hex());
        nests.joined.contains(&id) || !nests.made.contains(&id)
    }

    /// Note that this Mac made `key`: its folder is this Mac's to make. Never silent (P8): a key whose
    /// making is not noted is one this Mac would join, and never publish under.
    fn remember_made(&self, key: &NestKey) -> Result<(), String> {
        let id = key.key_id().to_hex();
        self.update_nests(|n| {
            if !n.made.contains(&id) {
                n.made.push(id);
            }
        })
    }

    /// The synced copies this Mac has SET ASIDE, by key id — the ones it retired or saw retired, the
    /// ones the user chose to sync beside, and the ones its copy's other Macs told it of, from
    /// `sync-nests.json` ([`Nests`]): never "another Mac's synced data" here, and never "a different
    /// sync key" to the engine (`engine::Config::set_aside_keys`, the one set both read).
    fn set_aside_keys(&self) -> BTreeSet<crypto::KeyId> {
        let nests = self.nests();
        nests.retired.iter().chain(nests.beside.iter()).chain(nests.told.iter()).filter_map(|hex| key_id_from_hex(hex)).collect()
    }

    /// Note `key`'s Nest as retired, so its leftover files are never "another Mac's" here.
    fn remember_retired(&self, key: &NestKey) {
        self.remember_retired_id(key.key_id());
    }

    /// [`Self::remember_retired`], by the key's id.
    fn remember_retired_id(&self, id: crypto::KeyId) {
        let id = id.to_hex();
        let _ = self.update_nests(|n| {
            if !n.retired.contains(&id) {
                n.retired.push(id);
            }
        });
    }

    /// "Forget that Mac" on the stop for a Mac whose files have all gone (`Problem::Vanished`): the
    /// user confirms it was theirs and is gone. This Mac stops waiting for it and tells the other
    /// Macs so, under the Nest's secret (`Engine::forget_mac`), and a round runs at once, so sync
    /// goes on — the way out that is not "Erase synced data". Refused for anything but a Mac the
    /// last round stopped for.
    pub fn forget_mac(&self, device: &str) -> Result<SyncStatusView, String> {
        const NOT_GONE: &str = "Dibs is not waiting for that Mac's files, so there is nothing to forget.";
        let device = super::DeviceUuid::parse(device).map_err(|_| NOT_GONE.to_owned())?;
        {
            let mut inner = lock(&self.inner);
            let Some(running) = inner.running.as_mut() else { return Err("Sync is not running on this Mac.".into()) };
            match running.engine.forget_mac(&device) {
                Ok(true) => {}
                // What the confirmation advises against, refused: forgetting the Mac that ended sync.
                Ok(false) if running.engine.retirement_seen() => {
                    return Err("A statement that sync was ended was seen in the sync folder, so Dibs does not forget that Mac. \
                                If you chose Erase synced data on another Mac, choose it here too."
                        .into())
                }
                Ok(false) => return Err(NOT_GONE.into()),
                Err(e) => return Err(format!("Dibs could not note that the Mac is gone ({e}).")),
            }
        }
        Ok(self.round(&clips::now_iso8601()))
    }

    /// Pause syncing, or resume it. Kept in the sync state, so a relaunch keeps a pause.
    pub fn pause(&self, paused: bool) -> SyncStatusView {
        self.write_state(PAUSED, paused.then_some("1"));
        let mut inner = lock(&self.inner);
        inner.paused = paused;
        if let Some(running) = inner.running.as_mut() {
            running.engine.set_paused(paused.then_some(PauseReason::User));
        }
        drop(inner);
        if !paused {
            self.nudge();
        }
        self.view()
    }

    pub fn dismiss_note(&self, id: &str) {
        if let Some(running) = lock(&self.inner).running.as_mut() {
            let _ = running.engine.dismiss_note(id);
        }
    }

    /// A hook: something happened on this Mac. Queued durably whenever sync is on and this Mac
    /// publishes — running or not, a start under way or not; never waits for a round. With sync
    /// off, or a Mac alone in its Nest, nothing is queued: turning it on, or a second Mac joining,
    /// reconciles with the history then.
    pub fn record(&self, change: LocalChange) {
        self.record_all(vec![change], false);
    }

    /// The capture path's hook (rc-s1, D6): a copy, noted IN MEMORY by its clip id and the sync
    /// thread nudged — no sync database, no lock a round holds. [`Self::record`] queues durably,
    /// on a connection whose busy timeout is 30 s (`persist::BUSY_TIMEOUT`), and the capture
    /// poller called it synchronously: a long commit stalled capture for as long. The copies noted
    /// are queued in order ([`Self::queue_captures`]) by the sync thread before each round, by any
    /// other hook before its own change — so a pin or a hide made just after a copy is queued after
    /// it — and on the way out ([`Self::flush_captures`], from `on_exit`). Each is read from the
    /// store when it is queued, so it says what the row says then: hidden since, it is kept here;
    /// deleted since, it is not told. Past [`CAPTURES_MAX`] a copy is not kept, and the next flush
    /// asks for a reconcile, which seeds every clip new to the Nest: nothing new is lost.
    pub fn record_capture(&self, clip_id: &str) {
        let first = {
            let mut noted = lock(&self.captures);
            let first = noted.is_empty();
            // A re-copy of a clip already noted counts on it (the final re-check #25): its copies
            // and their order are kept, and the bound is on clips, not on copies.
            if let Some((_, copies)) = noted.iter_mut().find(|(id, _)| id == clip_id) {
                *copies = copies.saturating_add(1);
            } else if noted.len() < CAPTURES_MAX {
                noted.push((clip_id.to_owned(), 1));
            } else {
                self.captures_lost.store(true, Ordering::SeqCst);
            }
            first
        };
        if first {
            // The durable mark (#10): a crash before the queue holds these leaves it for the start.
            let _ = std::fs::File::create(self.captures_pending_file());
        }
        self.nudge();
    }

    fn captures_pending_file(&self) -> PathBuf {
        self.deps.db_path.with_file_name(CAPTURES_PENDING_FILE)
    }

    /// Queue the copies [`Self::record_capture`] noted, through `door`, whose lock the caller holds:
    /// each clip as its row reads now, once for each copy noted. `false` if one could not be queued —
    /// the database refused — or one was not kept: the caller asks for a reconcile, or leaves the
    /// mark for the next start. The mark goes once everything noted is in the queue.
    fn queue_captures(&self, door: &mut Intake) -> bool {
        let noted = std::mem::take(&mut *lock(&self.captures));
        let lost = self.captures_lost.swap(false, Ordering::SeqCst);
        let mut changes: Vec<LocalChange> = Vec::new();
        for (id, copies) in &noted {
            if let Some(clip) = local_clip(&self.deps.store, id) {
                changes.extend(std::iter::repeat_n(LocalChange::Captured { clip }, *copies as usize));
            }
        }
        let db = SyncDb::new(&door.conn, door.at_rest.clone());
        let failed = changes.chunks(SEED_PAGE).any(|page| intake::queue_batch(&db, &door.policy, &db, page, &mut door.cache, None).is_err());
        let whole = !lost && !failed;
        if whole && lock(&self.captures).is_empty() {
            let _ = std::fs::remove_file(self.captures_pending_file());
        }
        whole
    }

    /// At a start: copies were noted and never queued — the last run ended before it could, by a
    /// crash or a force-quit (the final re-check #10) — so a reconcile is asked for, which seeds
    /// every clip new to the Nest. (A re-copy of a clip the Nest has is all such a crash loses.)
    fn reconcile_if_captures_were_lost(&self) {
        let pending = self.captures_pending_file();
        if lock(&self.captures).is_empty() && pending.exists() {
            self.mark_reconcile();
            let _ = std::fs::remove_file(pending);
        }
    }

    /// Queue now what the capture path noted ([`Self::record_capture`]): the sync thread before each
    /// round, and `on_exit` on the way out, so a quit loses no copy told before it. Off, or alone in
    /// the Nest since, nothing is told, as for any hook then (the reconcile that turning sync on, or
    /// a second Mac, runs finds them); with the door shut, a reconcile is asked for.
    pub fn flush_captures(&self) {
        if lock(&self.captures).is_empty() && !self.captures_lost.load(Ordering::SeqCst) {
            return;
        }
        if !self.enabled() || !self.allowed.load(Ordering::SeqCst) {
            lock(&self.captures).clear();
            self.captures_lost.store(false, Ordering::SeqCst);
            let _ = std::fs::remove_file(self.captures_pending_file());
            return;
        }
        let mut intake = lock(&self.intake);
        match intake.as_mut() {
            Some(door) => {
                if !self.queue_captures(door) {
                    drop(intake);
                    self.mark_reconcile();
                }
            }
            None => {
                drop(intake);
                lock(&self.captures).clear();
                self.captures_lost.store(false, Ordering::SeqCst);
                self.mark_reconcile();
            }
        }
    }

    /// [`Self::flush_captures`] on the way out, BOUNDED (the final re-check #25): it never waits for
    /// another hook holding the queue, and waits at most [`EXIT_BUSY_TIMEOUT`] for the database — a
    /// commit in flight held a quit for up to the 30 s busy timeout. What it cannot queue in that
    /// time keeps its mark beside `dibs.db`, and the next start reconciles
    /// ([`Self::reconcile_if_captures_were_lost`]).
    pub fn flush_captures_on_exit(&self) {
        if lock(&self.captures).is_empty() && !self.captures_lost.load(Ordering::SeqCst) {
            return;
        }
        if !self.enabled() || !self.allowed.load(Ordering::SeqCst) {
            lock(&self.captures).clear();
            self.captures_lost.store(false, Ordering::SeqCst);
            let _ = std::fs::remove_file(self.captures_pending_file());
            return;
        }
        let Ok(mut intake) = self.intake.try_lock() else { return };
        let Some(door) = intake.as_mut() else { return };
        let _ = door.conn.busy_timeout(EXIT_BUSY_TIMEOUT);
        let _ = self.queue_captures(door);
        let _ = door.conn.busy_timeout(persist::BUSY_TIMEOUT);
    }

    /// The user's deletes of these clips — a Clear, a delete of several — queued a page at a time,
    /// one transaction a page (upgrade #17).
    pub fn record_deletes(&self, hashes: Vec<String>, at: &str) {
        self.record_all(hashes.into_iter().map(|hash| LocalChange::Deleted { hash, at: at.to_owned() }).collect(), false);
    }

    /// The rows an import added, by id (F5-2): each told as the old history it is — a seed, with
    /// the copies the row counts, that no delete applied here lifts (`local::to_records`) — never
    /// as a copy made now, which would bring back on every Mac a clip another Mac deleted or erased.
    /// A page at a time, one transaction a page, as a seed is.
    pub fn record_imported(&self, ids: &[String]) {
        let store = &self.deps.store;
        for page in ids.chunks(SEED_PAGE) {
            let changes: Vec<LocalChange> = page
                .iter()
                .filter_map(|id| {
                    let copies = clips::get(store, id).ok().flatten().map_or(1, |c| u64::from(c.copy_count)).max(1);
                    local_clip(store, id).map(|clip| LocalChange::Seeded { clip, copies, imported: true })
                })
                .collect();
            self.record_all(changes, false);
        }
    }

    /// "Undo this import" took these rows back, `(hash, id)` (F5-2): each told as an undone import,
    /// which deletes the clip on the other Macs only where the import brought it to them.
    pub fn record_import_undone(&self, rows: Vec<(String, String)>, at: &str) {
        self.record_all(rows.into_iter().map(|(hash, id)| LocalChange::ImportUndone { hash, id, at: at.to_owned() }).collect(), false);
    }

    /// What a ⌘Z put back ([`undone_changes`]): every clip, a page at a time — and each back on the
    /// boards that kept its membership while it was away, which only an undo does (re-check h).
    pub fn record_restored(&self, changes: Vec<LocalChange>) {
        self.record_all(changes, true);
    }

    /// The store evicted clips — capture's pass, the drain — and what the privacy retention
    /// (`clipboard.purgeAfterDays`) removed is told to the other Macs as deletes at the next round
    /// (the orchestrator's ruling). What the size budgets evict stays this Mac's alone.
    ///
    /// NOT A ROUND PER COPY (the final round's L14): every copy past the budget evicts, and a round
    /// reads the whole folder. Noted, and looked at by the next round — at most the loop's 30 s away.
    pub fn note_evicted(&self) {
        self.evicted.store(true, Ordering::SeqCst);
    }

    /// [`Self::note_evicted`], with the ids of the clips the store evicted: what the size and count
    /// budgets took from this Mac goes from sync's own copy of it here too, at the next round
    /// ([`Self::forget_evicted`]). Past [`CAPTURES_MAX`] waiting, the rest are not kept: their
    /// content stays in sync's state, as it did before.
    pub fn note_evicted_clips(&self, ids: &[String]) {
        {
            let mut waiting = lock(&self.evicted_ids);
            let room = CAPTURES_MAX.saturating_sub(waiting.len());
            waiting.extend(ids.iter().take(room).cloned());
        }
        self.note_evicted();
    }

    /// D12 (final-upgrade-firstrun #13): sync's state held every Mac's inline content for each clip
    /// in the Nest, and nothing pruned it when the store's budgets evicted the clip here — so the
    /// database grew past what `clipboard.maxTotalBytes` let the history keep. The clips evicted
    /// since the last round, found by the ids their claims carry (in memory, no read of the
    /// history), are forgotten from it here (`Engine::forget_evicted`) — but not one still here (a
    /// copy since), one a live board names or the Nest pins (it can be put back here, and needs its
    /// content then: design §5.3), nor one past `clipboard.purgeAfterDays`, which the retention
    /// tells as a delete instead.
    fn forget_evicted(&self, engine: &mut Engine) {
        let ids: std::collections::HashSet<String> = std::mem::take(&mut *lock(&self.evicted_ids)).into_iter().collect();
        if ids.is_empty() {
            return;
        }
        let days = self.deps.settings.get_i64("clipboard.purgeAfterDays").unwrap_or(0);
        let cutoff = (days > 0).then(|| clips::iso8601((self.deps.clock)() - std::time::Duration::from_secs(days as u64 * 86_400)));
        let lattice = engine.lattice();
        let on_boards: BTreeSet<&str> = lattice
            .items
            .iter()
            .filter(|(key, item)| key.collection == local::BOARDS && item.is_live())
            .flat_map(|(_, item)| item.fields.iter().filter(|(_, r)| r.value.as_set().is_some()).filter_map(|(f, _)| f.strip_prefix(local::MEMBER_PREFIX)))
            .collect();
        let hashes: Vec<String> = lattice
            .hashes
            .iter()
            .filter(|(_, slot)| slot.claims.keys().any(|id| ids.contains(id)))
            .filter(|(hash, slot)| {
                let facts = HashFacts::of(slot);
                let newest = slot.claims.values().flat_map(|c| c.lives_above(slot.tombstone.as_ref().map(|t| t.existence_lamport))).map(|l| l.last_copied_at.as_str()).max();
                let retention = cutoff.as_deref().is_some_and(|cutoff| newest.is_some_and(|at| at < cutoff));
                let pinned = matches!(slot.pinned.value, FieldValue::Set(true));
                facts.live && !retention && !pinned && !on_boards.contains(hash.as_str())
            })
            .map(|(hash, _)| hash.clone())
            .filter(|hash| !clip_here(&self.deps.store, hash))
            .collect();
        if let Err(e) = engine.forget_evicted(&hashes) {
            tracing::warn!("sync could not forget its copy of the clips evicted here: {e}");
        }
    }

    fn record_all(&self, changes: Vec<LocalChange>, restored: bool) {
        if changes.is_empty() {
            return;
        }
        #[cfg(test)]
        self.largest_batch.fetch_max(changes.len(), Ordering::SeqCst);
        // Counted again whether or not the hide is told: on a Mac alone it is still a clip more that
        // Settings › Sync says stays here (the final round's L6).
        if changes.iter().any(|c| matches!(c, LocalChange::Hidden { .. })) {
            self.hidden_dirty.store(true, Ordering::SeqCst);
        }
        let erase = changes.iter().find_map(|c| match c {
            LocalChange::ErasedEverything { at, device_name } => Some((at.clone(), device_name.clone())),
            _ => None,
        });
        let (publishing, copy) = self.publishing_now();
        if !self.enabled() || !(publishing || copy) {
            // Off, or alone with nothing in the folder — known so, never guessed (L17, L18): nothing
            // is told. An erase still forgets this Mac's own sync state.
            if erase.is_some() {
                if let Some(running) = lock(&self.inner).running.as_mut() {
                    let _ = running.engine.forget_here();
                } else {
                    let _ = self.forget_here_stopped();
                }
                // Alone, an earlier erase not sent has nobody left to tell. Off, it is kept: the
                // other Macs were promised it, and turning sync on sends it (the re-check's #13).
                if self.enabled() {
                    self.set_unsent_erase(None);
                }
            }
            return;
        }
        // Alone with its copy in the folder (the orchestrator's ruling 6): what is removed here is
        // removed there too, so a Mac that joins later never shows it; nothing new is sent.
        let changes: Vec<LocalChange> = if publishing { changes } else { changes.into_iter().filter(is_removal).collect() };
        if changes.is_empty() {
            return;
        }
        // The boards clips came back on, each once, in the order first met.
        let mut boards_back: Vec<String> = Vec::new();
        let mut prepared: Vec<LocalChange> = Vec::with_capacity(changes.len());
        for change in changes {
            let change = self.paired(change);
            let change = self.with_members_kept(change);
            // A clip back on this Mac by ⌘Z or an un-hide is on the boards that kept its membership
            // while it was away: they tell the Nest it is a member again, above the delete that
            // cleared it there (design §5.2). A re-copy is not: after a delete it is on no board.
            for board in self.boards_holding(&change, restored) {
                if !boards_back.contains(&board) {
                    boards_back.push(board);
                }
            }
            prepared.push(change);
        }
        // Each board told once, after every clip of it — read whole once, not once per clip back.
        for board in boards_back {
            if let Some(change) = board_changed(&self.deps.store, &board) {
                prepared.push(self.with_members_kept(change));
            }
        }
        let queued: Option<Result<(), String>> = {
            let mut intake = lock(&self.intake);
            intake.as_mut().map(|door| {
                // The copies made before this change, first (`record_capture`) — none while this
                // Mac sends only its removals (ruling 6).
                if publishing {
                    if !self.queue_captures(door) {
                        self.mark_reconcile();
                    }
                } else {
                    lock(&self.captures).clear();
                }
                let db = SyncDb::new(&door.conn, door.at_rest.clone());
                let mut result = Ok(());
                // As the history holds it now — and still only a removal, alone with a copy: a hide
                // shown again since is not sent.
                let prepared: Vec<LocalChange> =
                    prepared.iter().cloned().filter_map(|c| self.as_it_is_now(c)).filter(|c| publishing || is_removal(c)).collect();
                for page in prepared.chunks(SEED_PAGE) {
                    let outcome = if page.len() == 1 {
                        intake::queue(&db, &door.policy, &db, &page[0], &mut door.cache).map(|_| ())
                    } else {
                        intake::queue_batch(&db, &door.policy, &db, page, &mut door.cache, None).map(|_| ())
                    };
                    if let Err(e) = outcome {
                        result = Err(format!("the sync database could not be written ({e})"));
                        break;
                    }
                }
                result
            })
        };
        if queued.as_ref().is_none_or(Result::is_err) && erase.is_none() {
            // Not queued — the Keychain refused the key, the database the write: the next start
            // that can reconciles with the history, which is what this change was.
            self.mark_reconcile();
        }
        if let Some((at, device_name)) = erase {
            let open = queued.is_some();
            let told = match queued {
                Some(told) => told,
                None => self.queue_while_stopped(&LocalChange::ErasedEverything { at: at.clone(), device_name: device_name.clone() }),
            };
            let failed = told.is_err();
            // Said, and no round runs from here, before anything waits for the engine.
            let key = self.stored_state("key_id");
            self.set_unsent_erase(told.err().map(|why| UnsentErase { at, device_name, why, carried: None, key }));
            if !open || !self.running.load(Ordering::SeqCst) {
                // Not running here: the round that would prune what the erase covers will not
                // come soon, so this Mac's sync state forgets it now.
                let _ = self.forget_here_stopped();
            } else if failed {
                // Not told: no round prunes what the erase covers until it is, so this Mac's
                // sync state forgets it now, if its database lets it — after a round in flight.
                if let Some(running) = lock(&self.inner).running.as_mut() {
                    let _ = running.engine.forget_here();
                }
            }
        }
        self.nudge();
    }

    /// A hide, a show or a note's change AS THIS MAC'S HISTORY HOLDS IT NOW — read under the queue's
    /// lock, so the last one queued says what the store says after every write before it, whatever
    /// order the hooks reached the lock in (final-regressions #1 and #4). Each command writes, then
    /// tells; two of them at once could queue a "show" built before a hide after that hide, which
    /// published the hidden clip's text, and a note's save after its delete, which brought it back on
    /// every Mac. `None`: nothing to tell — a show of a clip gone here. A row that cannot be read
    /// leaves the change as it was (the round asks the history again before it stamps a show).
    fn as_it_is_now(&self, change: LocalChange) -> Option<LocalChange> {
        let store = &self.deps.store;
        match &change {
            LocalChange::Hidden { hash, secret, .. } => match clips::find_by_hash(store, hash) {
                Ok(Some(row)) => Some(hidden(store, &row)),
                Ok(None) => secret.then_some(change),
                Err(_) => Some(change),
            },
            LocalChange::NoteSaved { id, .. } | LocalChange::NoteRemoved { id } => match notes::get(store, id) {
                Ok(Some(note)) => Some(note_saved(&note)),
                Ok(None) => Some(LocalChange::NoteRemoved { id: id.clone() }),
                Err(_) => Some(change),
            },
            _ => Some(change),
        }
    }

    /// A board's change, with every membership the Nest holds that this Mac's board does not show
    /// kept as the Nest has it — neither published nor taken off:
    ///
    /// * one whose clip is not on this Mac at all — erased here, purged from the delete window, not
    ///   arrived yet: the board did not lose it, the history did, and what the history lost is told
    ///   (a tombstone) or this Mac's alone ("Clear history on quit"), never a board edit;
    /// * one this Mac's CAP left off (re-check a): a board the Nest holds at the cap, with clips of
    ///   this Mac's own beside them (a hidden one), is applied here without its last members in
    ///   board order (`store_history::upsert_board`) — and an edit here must not take them off the
    ///   other Macs. The members the Nest holds past the last one shown here, while the Nest holds
    ///   more than this board can, are those.
    fn with_members_kept(&self, change: LocalChange) -> LocalChange {
        let LocalChange::BoardChanged { id, now: Some(mut now), seed } = change else { return change };
        let item = self.with_door(|db| db.load_item(&super::merge::ItemKey::new(local::BOARDS, &id)).ok().flatten()).flatten();
        if let Some(item) = item.filter(|item| item.is_live()) {
            let here: std::collections::BTreeSet<String> = now.members.iter().map(|m| m.hash.clone()).collect();
            let nest: Vec<(String, String)> = item
                .fields
                .iter()
                .filter_map(|(field, register)| Some((field.strip_prefix(local::MEMBER_PREFIX)?.to_owned(), register.value.as_set()?.clone())))
                .collect();
            let shown_last = now.members.iter().filter(|m| !m.secret).map(|m| m.position.clone()).max();
            let cut = nest.len() > boards::MAX_CLIPS_PER_BOARD.saturating_sub(now.members.iter().filter(|m| m.secret).count());
            for (hash, position) in nest {
                if here.contains(&hash) {
                    continue;
                }
                let past_the_cut = cut && shown_last.as_ref().is_none_or(|last| position > *last);
                if past_the_cut || !clip_here(&self.deps.store, &hash) {
                    now.members.push(local::MemberNow { hash, position: String::new(), secret: true });
                }
            }
        }
        LocalChange::BoardChanged { id, now: Some(now), seed }
    }

    /// The boards a clip coming back is on here: put back by ⌘Z (`restored`), or shown again.
    fn boards_holding(&self, change: &LocalChange, restored: bool) -> Vec<String> {
        let id = match change {
            LocalChange::Captured { clip } if restored => Some(clip.id.clone()),
            LocalChange::Hidden { hash, secret: false, .. } => clips::find_by_hash(&self.deps.store, hash).ok().flatten().map(|c| c.id),
            _ => None,
        };
        id.and_then(|id| boards::boards_for_clip(&self.deps.store, &id).ok()).unwrap_or_default().into_iter().map(|b| b.id).collect()
    }

    /// "Try again" on an erase the other Macs were not told of ([`UnsentErase`]): queued now if it
    /// can be — sync started first if the Keychain refused it at launch — and then what this Mac
    /// has copied since the erase is queued again after it, so its stamps are above the erase's
    /// tombstones and it survives. No round ran in between, so the erase covers what the user
    /// erased and nothing copied since, here or on another Mac.
    ///
    /// An erase carried into a new copy after "A Mac was lost…" is carried again, whole
    /// ([`Self::carry_erase`]): it is not this Mac's history to erase again, but what the retired
    /// copy held. What was copied since is queued again a page at a time ([`seed_pages`]), never
    /// the whole history at once (the final round's L5).
    ///
    /// CLEARED ONLY ONCE IT IS QUEUED (the final round's L17): a Keychain that still refuses, a
    /// start that still cannot run, is an erase still not sent — never "alone" — and the answer
    /// says so, `Err("Still not sent: …")`, where the banner that was pressed can show it (L19).
    ///
    /// With sync off it is kept, and said: turning sync on sends it (the re-check's #13).
    pub fn retry_erase(&self) -> Result<SyncStatusView, String> {
        if lock(&self.unsent).is_none() {
            return Ok(self.view());
        }
        if !self.enabled() {
            return Err(SYNC_OFF_UNSENT.into());
        }
        if !self.running.load(Ordering::SeqCst) && lock(&self.unsent).as_ref().is_some_and(|u| u.carried.is_none()) {
            // The start sends it, if it can (`start_with`).
            lock(&self.inner).retry_start = true;
            self.start();
        }
        self.send_unsent()
    }

    /// Queue the erase the other Macs were not told of, if it can be now: what Try again does, and
    /// the first start that runs after sync was turned off with one standing ([`Self::start_with`],
    /// `SEND_WHEN_ON`) — so an erase kept while sync was off goes when it is on again (the
    /// re-check's #13). Any other start leaves it to Try again, as the banner says. An erase carried into a new copy is carried again,
    /// whole; any other is queued again, and then what was copied since, a page at a time.
    fn send_unsent(&self) -> Result<SyncStatusView, String> {
        let Some(unsent) = lock(&self.unsent).clone() else { return Ok(self.view()) };
        if let Some(sealed) = unsent.carried.clone() {
            match self.deps.secrets.load_key() {
                Ok(Some(key)) => match open_carried(&key, &sealed) {
                    Some(change) => self.carry_erase(&key, UnsentErase { carried: None, ..unsent }, change),
                    // Sealed for a copy this Mac holds no key to now — erased, or replaced again —
                    // so there is no copy left to carry it into.
                    None => self.set_unsent_erase(None),
                },
                Ok(None) => self.set_unsent_erase(None),
                // The Keychain would not give the key up: kept, and said, until it does.
                Err(e) => {
                    let why = format!("the sync key could not be read from the Keychain ({e})");
                    self.set_unsent_erase(Some(UnsentErase { why, ..unsent }));
                }
            }
            self.nudge();
            return self.still_unsent();
        }
        // Made under another key — this Mac has joined another copy since — it is not that copy's.
        let current = lock(&self.intake).as_ref().map(|door| door.key_id.to_hex()).or_else(|| self.stored_state("key_id"));
        if unsent.key.as_ref().is_some_and(|made| current.as_ref().is_some_and(|now| now != made)) {
            self.set_unsent_erase(None);
            return Ok(self.view());
        }
        self.record(LocalChange::ErasedEverything { at: unsent.at, device_name: unsent.device_name });
        if lock(&self.unsent).is_none() && lock(&self.intake).is_some() {
            seed_pages(&self.deps.store, |page| self.record_all(page, false));
        }
        self.nudge();
        self.still_unsent()
    }

    /// The view, or why the erase the other Macs were not told of is still not sent.
    fn still_unsent(&self) -> Result<SyncStatusView, String> {
        // Read out first: the view takes this lock too.
        let unsent = lock(&self.unsent).clone();
        match unsent {
            Some(unsent) => Err(format!("Still not sent: {}.", unsent.why)),
            None => Ok(self.view()),
        }
    }

    fn set_unsent_erase(&self, unsent: Option<UnsentErase>) {
        {
            let mut held = lock(&self.unsent);
            if held.is_none() && unsent.is_none() {
                return;
            }
            *held = unsent.clone();
        }
        let json = unsent.and_then(|u| serde_json::to_string(&u).ok());
        self.write_state(UNSENT_ERASE, json.as_deref());
    }

    fn stored_unsent_erase(&self) -> Option<UnsentErase> {
        serde_json::from_str(&self.stored_state(UNSENT_ERASE)?).ok()
    }

    /// "Clear history on quit": this Mac's history is gone, so its sync state's copy goes too —
    /// the other Macs keep theirs (`engine::forget_here_in`). On the way out, so it waits for a
    /// round in flight a bounded number of times; past that it leaves the work for the next start,
    /// which does it before any round (`engine::FORGET_HERE_PENDING`).
    ///
    /// QUITTING NEVER WAITS FOR A ROUND (the final round's L14): one look — a round in flight, which
    /// on iCloud Drive can take seconds, leaves the forgetting to the next start, which does it
    /// before any round ([`QUIT_ATTEMPTS`]).
    pub fn forget_here_on_quit(&self) {
        self.forget_here_waiting(QUIT_ATTEMPTS, &mut || std::thread::sleep(std::time::Duration::from_millis(100)));
    }

    /// [`Self::forget_here_on_quit`], trying `attempts` times with `between` in between — never
    /// after the last.
    ///
    /// THE MARK FIRST (upgrade #22): the flag that has the next start do the forgetting is written
    /// before anything waits, and cleared once the forgetting is done — a quit killed during the
    /// wait left sync's sealed copy of the history the user asked to be gone.
    fn forget_here_waiting(&self, attempts: u32, between: &mut dyn FnMut()) {
        self.write_state(super::engine::FORGET_HERE_PENDING, Some("1"));
        for attempt in 0..attempts {
            if attempt > 0 {
                between();
            }
            if let Ok(mut inner) = self.inner.try_lock() {
                let done = match inner.running.as_mut() {
                    Some(running) => running.engine.forget_here().is_ok(),
                    None => {
                        drop(inner);
                        self.forget_here_stopped().is_ok()
                    }
                };
                if done {
                    self.write_state(super::engine::FORGET_HERE_PENDING, Some("0"));
                }
                return;
            }
        }
    }

    /// Do the forgetting a quit left for the next start (`super::engine::FORGET_HERE_PENDING`).
    fn finish_forget_here(&self) {
        if self.stored_state(super::engine::FORGET_HERE_PENDING).as_deref() == Some("1") && self.forget_here_stopped().is_ok() {
            self.write_state(super::engine::FORGET_HERE_PENDING, Some("0"));
        }
    }

    /// [`super::engine::forget_here_in`] over the stored state, with no engine running: the rows
    /// opened with the key in the Keychain. Rows sealed with a key this Mac no longer holds — or
    /// none — need nothing: nobody can open them. Returns how many clips were forgotten.
    fn forget_here_stopped(&self) -> Result<usize, String> {
        let Ok(Some(key)) = self.deps.secrets.load_key() else { return Ok(0) };
        let conn = persist::open_connection(&self.deps.db_path).map_err(|e| e.to_string())?;
        let db = SyncDb::new(&conn, key.at_rest());
        if db.key_id().ok().flatten() != Some(key.key_id().to_hex()) {
            return Ok(0);
        }
        let mut lattice = db.load_lattice().map_err(|e| e.to_string())?.state;
        let n = super::engine::forget_here_in(&db, &mut lattice).map_err(|e| e.to_string())?;
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        if let Some(door) = lock(&self.intake).as_mut() {
            door.cache.invalidate();
        }
        Ok(n)
    }

    /// "Erase everything" while sync is ON but its door is not open — the Keychain would not give
    /// the key up when sync started: the erase is queued in this Mac's sync state if the key can be
    /// read now, and the round that runs when sync can stamps it, so the other Macs still erase
    /// (the Erase sheet says they do, `syncText.ts`). Only where this Mac has synced with the Nest
    /// its key opens: a Mac that never has has nothing of theirs to erase, and its erase must not
    /// reach a history it never held. (A Keychain that will not give the key up cannot be queued
    /// for either: the queue is sealed with it.)
    ///
    /// `Ok` when it is queued, and when there is nothing to tell: no key (this Mac has no Nest), or
    /// a stored state of another Nest (this Mac never synced with the key's). `Err` says why the
    /// other Macs could not be told.
    fn queue_while_stopped(&self, change: &LocalChange) -> Result<(), String> {
        let key = match self.deps.secrets.load_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("the sync key could not be read from the Keychain ({e})")),
        };
        let conn = persist::open_connection(&self.deps.db_path).map_err(|e| format!("the sync database could not be opened ({e})"))?;
        let db = SyncDb::new(&conn, key.at_rest());
        if db.key_id().map_err(|e| format!("the sync database could not be read ({e})"))? != Some(key.key_id().to_hex()) {
            return Ok(());
        }
        intake::queue(&db, &Policy::default(), &MergeState::default(), change, &mut QueueCache::default())
            .map(|_| ())
            .map_err(|e| format!("the sync database could not be written ({e})"))
    }

    /// Half of the ignored-apps pair changed: the change becomes the PAIR, both halves as they are
    /// in this Mac's settings now, so the list never travels without its polarity
    /// (`local::IGNORED_APPS_PAIR`). Any other change is itself.
    fn paired(&self, change: LocalChange) -> LocalChange {
        match &change {
            LocalChange::SettingChanged { key, .. } if local::is_paired(key) => {
                let read = |key: &str| self.deps.settings.get(key).map(|v| v.to_string());
                match (read(local::IGNORED_APPS), read(local::IGNORED_APPS_INVERTED)) {
                    (Some(apps), Some(inverted)) => local::ignored_apps_pair(&apps, &inverted).unwrap_or(change),
                    _ => change,
                }
            }
            _ => change,
        }
    }

    /// The Macs that synced here and now say they left (the final round's L15): of `left` — whose
    /// own entries say so — those this Mac had listed (`others` now, or [`LISTED`] before) and the
    /// user has not said they meant it of ([`LEFT_SEEN`]). Names as this Mac knew them.
    fn leavers(&self, others: &[(String, String)], left: &[(String, String)]) -> Vec<(String, String)> {
        self.with_door(|db| {
            let mut listed: std::collections::BTreeMap<String, String> =
                db.state(LISTED).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            let mut seen: Vec<String> = db.state(LEFT_SEEN).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            let before = (listed.clone(), seen.len());
            for (id, name) in others {
                listed.insert(id.clone(), name.clone());
                // Back in this folder: its next leaving is news again.
                seen.retain(|s| s != id);
            }
            if before != (listed.clone(), seen.len()) {
                let _ = db.set_state(LISTED, &serde_json::to_string(&listed).unwrap_or_default());
                let _ = db.set_state(LEFT_SEEN, &serde_json::to_string(&seen).unwrap_or_default());
            }
            left.iter()
                .filter(|(id, _)| listed.contains_key(id) && !seen.contains(id))
                .map(|(id, name)| (id.clone(), if name.is_empty() { listed.get(id).cloned().unwrap_or_default() } else { name.clone() }))
                .collect()
        })
        .unwrap_or_default()
    }

    /// What the folder says beside this Nest, looked at again while sync runs (the final round's
    /// L11): a notice that another copy of Dibs set up sync here goes once the two sync — this
    /// Mac joined it, or it joined this one — and one set up since is said. Every round while such a
    /// notice stands, and otherwise every [`RETENTION_EVERY`] rounds: a few small reads of `devices/`.
    fn refresh_folder_notice(&self) {
        let beside = |kind: Option<NoticeKind>| matches!(kind, Some(NoticeKind::AlsoHereGiveCode | NoticeKind::AlsoHereJoinIt | NoticeKind::SecondFolder));
        let (key, standing, rounds) = {
            let inner = lock(&self.inner);
            let Some(running) = inner.running.as_ref() else { return };
            (running.nest_key.clone(), beside(inner.notice_kind.as_ref().map(|(k, _)| *k)), inner.rounds)
        };
        if !standing && rounds % RETENTION_EVERY != 0 {
            return;
        }
        let (Some(folder), is_icloud) = self.folder() else { return };
        let owners = match owners_of(&folder, self.provider(is_icloud).as_ref(), Some(&key), &self.set_aside_keys()) {
            Ok(owners) => owners,
            Err(_) => {
                let mut inner = lock(&self.inner);
                if inner.running.as_ref().is_some_and(|running| running.key == key.key_id()) {
                    say(&mut inner, NoticeKind::CouldNotStart, OWNER_STILL_CHANGING);
                }
                return;
            }
        };
        if owners.downloading {
            return;
        }
        let said = folder_notice(&folder, is_icloud, &key, &owners);
        let mut inner = lock(&self.inner);
        if inner.running.as_ref().is_none_or(|r| r.key != key.key_id()) {
            return;
        }
        match said {
            Some((kind, text)) => say(&mut inner, kind, &text),
            None if beside(inner.notice_kind.as_ref().map(|(k, _)| *k)) => {
                inner.notice = None;
                inner.notice_kind = None;
            }
            None => {}
        }
    }

    /// Whether the service carrying the folder still takes this Mac's files (the final round's L9):
    /// the newest file it put there, asked of the provider after each round until it is uploaded.
    /// One it refused — a full iCloud storage plan, say — is a problem, said in its words; a write
    /// the disk refused for room or quota is `Problem::DiskFull`, from the folder itself.
    fn check_uploads(&self) {
        let Some(path) = lock(&self.inner).watching.clone() else { return };
        let (_, is_icloud) = self.folder();
        let state = self.provider(is_icloud).upload_state(&path);
        let mut inner = lock(&self.inner);
        match state {
            super::backend::local_folder::UploadState::Refused(why) => inner.not_uploading = Some(why),
            super::backend::local_folder::UploadState::Uploaded | super::backend::local_folder::UploadState::Unknown => {
                inner.not_uploading = None;
                if inner.watching.as_ref() == Some(&path) {
                    inner.watching = None;
                }
            }
            super::backend::local_folder::UploadState::Pending => inner.not_uploading = None,
        }
    }

    /// "OK" on a Mac that left this folder ([`Problem::LeftFolder`]): the user meant it, so it is
    /// not said again — unless it comes back and leaves again.
    pub fn dismiss_left(&self, device: &str) -> SyncStatusView {
        let device = device.to_owned();
        self.with_door(|db| {
            let mut seen: Vec<String> = db.state(LEFT_SEEN).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            if !seen.contains(&device) {
                seen.push(device.clone());
                let _ = db.set_state(LEFT_SEEN, &serde_json::to_string(&seen).unwrap_or_default());
            }
        });
        lock(&self.inner).leavers.retain(|(id, _)| *id != device);
        self.view()
    }

    /// One round now, if running — the reconcile's next page first, when there is one — and the
    /// retention's removals after. Returns the view.
    pub fn round(&self, now: &str) -> SyncStatusView {
        // The copies the capture path noted, queued before the round reads the queue.
        self.flush_captures();
        let retry = {
            let inner = lock(&self.inner);
            // A start the Keychain refused waits its turn (the final round's L2).
            inner.retry_start && inner.keychain_next.is_none_or(|next| self.monotonic_now() >= next)
        };
        if retry {
            self.start();
        } else if self.start_requested.load(Ordering::SeqCst) {
            self.start_with(true);
        }
        // No round while an erase the other Macs were not told of stands ([`UnsentErase`]).
        if lock(&self.unsent).is_some() {
            return self.view();
        }
        let (retired, more) = self.round_in(now);
        // F5-1: a clip hidden here that another Mac's record showed — a copy of the same text there,
        // of a clip hidden here before the Nest had heard of it — keeps its hide here
        // (`store_history::upsert_clip`), and the hide is told now that the Nest knows the clip, so
        // the other Macs hide their copy too. Through the door, as a hook's hide is: read again
        // from the row first, so one shown here since is not told hidden.
        let untold = lock(&self.inner).running.as_mut().map(|r| r.history.take_untold_hides()).unwrap_or_default();
        if !untold.is_empty() {
            self.record_all(untold.into_iter().map(|hash| LocalChange::Hidden { hash, secret: true, clip: None }).collect(), false);
        }
        if retired.is_none() {
            self.refresh_folder_notice();
            self.check_uploads();
        }
        if let Some((retired, statement)) = retired {
            // Another Mac erased the synced data, or started a new synced copy after a Mac was lost:
            // stop, forget the key, keep the history. The retirement opened under the key (the
            // engine believes nothing else), so forgetting it is safe; its id is kept, so the
            // retired Nest's leftover files are never "another Mac's" here (`Nests`).
            //
            // ONLY THE KEY IT RETIRED. A different key in the Keychain by now — the new one iCloud
            // Keychain brought from the Mac that started again after a Mac was lost, or one a join
            // stored while this round ran — is this Mac's way into the copy that replaced the old
            // one: deleted, it would be deleted on every Mac sharing the Keychain item; remembered
            // as retired, the new copy would never stop this Mac starting a second one beside it.
            self.remember_retired_id(retired);
            let held = self.deps.secrets.load_key().ok().flatten().map(|k| k.key_id());
            let another = held.is_some_and(|id| id != retired);
            if !another {
                let _ = self.deps.secrets.delete_key();
                let _ = self.set_enabled_setting(false);
            }
            let mut inner = lock(&self.inner);
            let stopped = inner.running.as_ref().is_some_and(|r| r.key == retired);
            if stopped {
                inner.running = None;
                inner.started_with = None;
                self.running.store(false, Ordering::SeqCst);
                self.allowed.store(false, Ordering::SeqCst);
                *lock(&self.intake) = None;
            }
            if another {
                drop(inner);
                if stopped {
                    self.start();
                }
            } else {
                inner.has_key = Some(false);
                inner.problems = vec![Problem::Retired];
                self.alone_without_a_key();
                // Who, and why (the final round's L12): after "A Mac was lost…" that Mac shows the
                // new code to type here, and the banner says so.
                inner.retirement = statement.map(|s| RetirementView { lost: s.reason.as_deref() == Some("lost"), by: s.by });
            }
        }
        self.refresh_hidden();
        if more {
            // A large first sync goes on at once, a round's worth of changes at a time.
            self.nudge();
        }
        self.view()
    }

    /// "Sync now", and "Try again" on a Keychain that refused the key: a round at once, which asks
    /// the Keychain again whatever the wait said (the final round's L2).
    pub fn sync_now(&self, now: &str) -> SyncStatusView {
        lock(&self.inner).keychain_next = None;
        self.round(now)
    }

    /// The round under the engine's lock: `(the key a retirement it read retired and what its
    /// statement said, more to do at once)`.
    fn round_in(&self, now: &str) -> (Option<(crypto::KeyId, Option<super::engine::Retirement>)>, bool) {
        let mut inner = lock(&self.inner);
        inner.rounds = inner.rounds.wrapping_add(1);
        let rounds = inner.rounds;
        let Inner { running, not_saved, told_seen, leavers, watching, .. } = &mut *inner;
        let Some(Running { engine, history, key, .. }) = running.as_mut() else { return (None, false) };
        let mut more = false;
        let mut retired = false;
        for _ in 0..2 {
            // The reconcile's next page, before the pull, while this Mac publishes — and, alone
            // with its copy in the folder, the removals' (the re-check's #1): a hide or a delete
            // made while sync could not hear reaches that copy before any Mac joins it.
            let mut pages_left = false;
            let pass = if self.allowed.load(Ordering::SeqCst) {
                Some(Pass::Full)
            } else if self.published_here.load(Ordering::SeqCst) {
                Some(Pass::Removals)
            } else {
                None
            };
            if let Some(pass) = pass {
                match self.reconcile_page(engine, pass) {
                    Ok(left) => {
                        *not_saved = None;
                        pages_left = left;
                    }
                    Err(why) => *not_saved = Some(why),
                }
            }
            // An erase carried into this copy is published alone, first (`carry_erase`): this
            // Mac publishes for the round, with nothing else queued — the hooks queue nothing and
            // the reconcile runs not while it does not publish.
            //
            // Alone with its copy in the folder, it publishes too: its queue holds only removals
            // (the orchestrator's ruling 6, `keep_only_removals`, `record_all`).
            let carrying = self.carrying.load(Ordering::SeqCst) && !self.allowed.load(Ordering::SeqCst);
            engine.set_publishing(self.sends(carrying));
            let report = engine.round(history as &mut dyn LocalHistory, now);
            engine.set_publishing(self.sends(false));
            // The note-apply wait's line moves on only past a round that left nothing of this
            // Mac's unstamped (the re-check's #18).
            history.all_stamped(report.as_ref().is_ok_and(|r| r.intents_left == 0 && !r.stamping_deferred));
            // The newest segment put in the folder is the one whose upload is watched.
            if let Some(segment) = report.as_ref().ok().and_then(|r| r.segments_published.last().copied()) {
                if let (Some(folder), Ok(key)) = (self.folder().0, keys::log_key(&engine.config().device, segment)) {
                    *watching = Some(folder.join(key));
                }
            }
            if report.as_ref().is_ok_and(|r| r.records_stamped > 0) && !self.published_here.load(Ordering::SeqCst) {
                // This Mac's copy is in this folder from now (`PUBLISHED_IN`).
                if let Some(folder) = self.folder().0 {
                    self.with_door(|db| db.set_state(PUBLISHED_IN, &folder.to_string_lossy()));
                    self.published_here.store(true, Ordering::SeqCst);
                }
            }
            if self.carrying.load(Ordering::SeqCst) && report.as_ref().is_ok_and(|r| r.intents_left == 0) && engine.status().pending == 0 {
                // Out: in the folder for every Mac that joins.
                self.carrying.store(false, Ordering::SeqCst);
                self.write_state(CARRYING, None);
            }
            if let Some(door) = lock(&self.intake).as_mut() {
                door.cache.after_round(&SyncDb::new(&door.conn, door.at_rest.clone()));
            }
            if report.as_ref().is_ok_and(|r| r.applied > 0) {
                self.hidden_dirty.store(true, Ordering::SeqCst);
            }
            // More at once — a page of the reconcile, or changes past a round's worth — but not
            // while the stamping waits: for this Mac's own files, or for another Mac's later file a
            // seed waits behind. That wait is counted in rounds (`engine::Config::download_polls`),
            // and rounds run back to back used it up in seconds (security #6).
            let deferred = report.as_ref().is_ok_and(|r| r.stamping_deferred);
            more |= !deferred && (pages_left || report.as_ref().is_ok_and(|r| r.intents_left > 0));
            retired = engine.status().problems.contains(&Problem::Retired);
            // A second Mac in this Nest: from now, this Mac publishes — its history first, in this
            // round (the owner's ruling 1).
            if !retired && !self.allowed.load(Ordering::SeqCst) && engine.status().devices.iter().any(|d| !d.this_mac) {
                self.with_door(|db| db.set_state(PUBLISHING, "another_mac"));
                self.another_mac.store(true, Ordering::SeqCst);
                self.allowed.store(true, Ordering::SeqCst);
                engine.set_publishing(true);
                self.mark_full_reconcile();
                continue;
            }
            break;
        }
        // What this copy's other Macs told it they set aside is this Mac's to set aside too, before
        // any engine runs — `owners_of`, at a start, reads the same set (`Nests::told`).
        let told = engine.told_set_aside();
        if !told.is_subset(told_seen) {
            let fresh: Vec<String> = told.iter().map(|id| id.to_hex()).collect();
            if self
                .update_nests(|n| {
                    for id in fresh {
                        if !n.told.contains(&id) {
                            n.told.push(id);
                        }
                    }
                })
                .is_ok()
            {
                *told_seen = told.clone();
            }
        }
        let statement = retired.then(|| engine.last_retirement().cloned()).flatten();
        // A Mac that synced here and says it left — moved to another folder, or joined another
        // copy — is said, once, until the user says they meant it (the final round's L15).
        if !retired {
            let others: Vec<(String, String)> =
                engine.status().devices.iter().filter(|d| !d.this_mac).map(|d| (d.device_id.clone(), d.name.clone())).collect();
            let left: Vec<(String, String)> = engine.left_here().iter().map(|(id, name)| (id.clone(), name.clone())).collect();
            *leavers = self.leavers(&others, &left);
            self.forget_evicted(engine);
        }
        // The privacy retention's removals are removals: told with the copy in the folder too.
        if !retired && self.sends(false) && (self.evicted.swap(false, Ordering::SeqCst) || rounds % RETENTION_EVERY == 0) {
            let removed = self.retention(engine);
            if !removed.is_empty() {
                drop(inner);
                self.record_deletes(removed, &clips::iso8601((self.deps.clock)()));
                return (None, true);
            }
        }
        (retired.then_some((*key, statement)), more)
    }

    /// What the privacy retention (`clipboard.purgeAfterDays`) removed from this Mac: clips the
    /// Nest still shows, older by their newest copy anywhere than the retention keeps, that this
    /// Mac had and has no more. Size evictions are left out by the age: a clip the budgets evicted
    /// that is younger than the retention stays on the other Macs; one older is past it anyway.
    fn retention(&self, engine: &Engine) -> Vec<String> {
        let days = self.deps.settings.get_i64("clipboard.purgeAfterDays").unwrap_or(0);
        if days <= 0 {
            return Vec::new();
        }
        let cutoff = clips::iso8601((self.deps.clock)() - std::time::Duration::from_secs(days as u64 * 86_400));
        let lattice = engine.lattice();
        let candidates: Vec<String> = lattice
            .hashes
            .iter()
            .filter(|(_, slot)| {
                let facts = HashFacts::of(slot);
                let newest = slot.claims.values().flat_map(|c| c.lives_above(slot.tombstone.as_ref().map(|t| t.existence_lamport))).map(|l| l.last_copied_at.as_str()).max();
                facts.live && newest.is_some_and(|at| at < cutoff.as_str())
            })
            .map(|(hash, _)| hash.clone())
            .collect();
        self.with_door(|db| {
            candidates
                .into_iter()
                .filter(|hash| db.applied(&format!("clip {hash}")).ok().flatten().is_some_and(|print| !apply::gone_here(&print)))
                .filter(|hash| !clip_here(&self.deps.store, hash))
                .collect()
        })
        .unwrap_or_default()
    }

    /// One page of the reconcile, if one is to do (the module comment): `Ok(true)` while more is
    /// left. A PAGE is at most [`SEED_PAGE`] rows of the history, read across the phases in order —
    /// a short history is reconciled whole in one — and queued, with where it got to, in one
    /// transaction. Under the engine's lock, on the sync thread, before a round's pull.
    ///
    /// [`Pass::Removals`] is the same walk with its own cursor ([`REMOVALS_PASS`]) and only the
    /// removals it finds queued: a Mac alone with its copy in the folder tells that copy what it
    /// removed while sync could not hear, and nothing new (the re-check's #1). It never stands for
    /// the whole reconcile, which stays marked for when this Mac publishes again.
    fn reconcile_page(&self, engine: &Engine, pass: Pass) -> Result<bool, String> {
        let state_key = match pass {
            Pass::Full => RECONCILE,
            Pass::Removals => REMOVALS_PASS,
        };
        let Some(mut at) = self.stored_state(state_key).and_then(|s| serde_json::from_str::<Reconcile>(&s).ok()) else {
            if pass == Pass::Full {
                self.reconciling.store(false, Ordering::SeqCst);
            }
            return Ok(false);
        };
        if pass == Pass::Full {
            self.reconciling.store(true, Ordering::SeqCst);
        }
        // The clips whose records entering removals mode sent as stubs: seeded again, whole.
        let reseed = if pass == Pass::Full { self.reseeds() } else { BTreeSet::new() };
        let store = &self.deps.store;
        let lattice = engine.lattice();
        let mut changes: Vec<LocalChange> = Vec::new();
        let mut copied: Vec<String> = Vec::new();
        let mut budget = SEED_PAGE;
        let mut finished = false;
        while budget > 0 && !finished {
            let (after_at, after_id) = at.after.clone().unwrap_or_default();
            let sql = match at.phase {
                Phase::Clips => "SELECT id, last_copied_at, copy_count, hash FROM clips WHERE deleted_at IS NULL
                                   AND (last_copied_at > ?1 OR (last_copied_at = ?1 AND id > ?2))
                                 ORDER BY last_copied_at, id LIMIT ?3",
                Phase::Held => "SELECT id, deleted_at, 0, hash FROM clips WHERE deleted_at IS NOT NULL
                                  AND (deleted_at > ?1 OR (deleted_at = ?1 AND id > ?2))
                                ORDER BY deleted_at, id LIMIT ?3",
                Phase::Items | Phase::Deletes => "",
            };
            let page: Vec<(String, String, i64, String)> = if sql.is_empty() {
                Vec::new()
            } else {
                let conn = store.conn();
                let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(rusqlite::params![after_at, after_id, budget as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
            };
            let full = page.len() >= budget;
            budget = budget.saturating_sub(page.len());
            let resume = page.last().map(|(id, t, _, _)| (t.clone(), id.clone()));
            match at.phase {
                Phase::Clips => {
                    for (id, _, copies, _) in &page {
                        let Some(clip) = local_clip(store, id) else { continue };
                        copied.push(clip.hash.clone());
                        if reseed.contains(&clip.hash) && !clip.secret {
                            changes.push(LocalChange::Seeded { clip, copies: (*copies).max(1) as u64, imported: false });
                            continue;
                        }
                        reconcile_clip(lattice, clip, (*copies).max(1) as u64, &mut changes);
                    }
                    at = if full { Reconcile { phase: Phase::Clips, after: resume } } else { Reconcile { phase: Phase::Held, after: None } };
                }
                Phase::Held => {
                    let told: Vec<(String, String)> = self
                        .with_door(|db| {
                            page.iter()
                                .filter(|(_, deleted_at, _, hash)| {
                                    // Not in the Nest as committed: its delete goes to the queue all
                                    // the same, which takes back a copy of it still queued from
                                    // before sync could hear the delete — published, it would bring
                                    // the clip to the other Macs after it was deleted here. With
                                    // nothing queued for it, the queue keeps it here, told to nobody
                                    // (`intake::queue`).
                                    let Some(slot) = lattice.hashes.get(hash) else { return true };
                                    // Shown in the Nest, by no copy newer than this delete — a copy
                                    // elsewhere after it is a copy after a delete — and not taken off
                                    // this Mac by sync.
                                    let tombstone = slot.tombstone.as_ref().map(|t| t.existence_lamport);
                                    let newest = slot.claims.values().flat_map(|c| c.lives_above(tombstone)).map(|l| l.last_copied_at.as_str()).max();
                                    HashFacts::of(slot).live
                                        && newest.is_none_or(|copied| copied <= deleted_at.as_str())
                                        && !db.applied(&format!("clip {hash}")).ok().flatten().is_some_and(|p| apply::gone_here(&p))
                                })
                                .map(|(_, deleted_at, _, hash)| (hash.clone(), deleted_at.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    changes.extend(told.into_iter().map(|(hash, at)| LocalChange::Deleted { hash, at }));
                    at = if full { Reconcile { phase: Phase::Held, after: resume } } else { Reconcile { phase: Phase::Items, after: None } };
                }
                Phase::Items => {
                    if let Ok(list) = notes::list(store, "", u32::MAX) {
                        for summary in list {
                            if let Ok(Some(note)) = notes::get(store, &summary.id) {
                                changes.push(note_saved(&note));
                            }
                        }
                    }
                    let knows = |collection: &str, id: &str| {
                        lattice.items.contains_key(&super::merge::ItemKey { collection: collection.to_owned(), id: id.to_owned() })
                    };
                    for board in boards::list(store).unwrap_or_default() {
                        if let Some(LocalChange::BoardChanged { id, now, .. }) = board_changed(store, &board.id) {
                            let seed = !knows(local::BOARDS, &id);
                            changes.push(self.with_members_kept(LocalChange::BoardChanged { id, now, seed }));
                        }
                    }
                    for snippet in snippets::list(store).unwrap_or_default() {
                        if let Some(LocalChange::SnippetChanged { id, now, .. }) = snippet_changed(store, &snippet.id) {
                            let seed = !knows(local::SNIPPETS, &id);
                            changes.push(LocalChange::SnippetChanged { id, now, seed });
                        }
                    }
                    // Queued, gone from this Mac, and never heard of by the Nest: a board or a snippet
                    // made, then deleted while sync could not hear — off, or not running. Its removal
                    // takes back what is still queued for it (`intake::queue`) and then tells nobody
                    // anything; left queued, it was published and brought the board back, here and
                    // on every Mac. One the Nest knows is not guessed at: this Mac cannot tell its
                    // user's delete from one sync applied, and a guessed removal removes everywhere.
                    for (collection, id) in self.queued_items() {
                        if knows(&collection, &id) {
                            continue;
                        }
                        if collection == local::BOARDS && matches!(boards::synced_view(store, &id), Ok(None)) {
                            changes.push(LocalChange::BoardChanged { id, now: None, seed: false });
                        } else if collection == local::SNIPPETS && matches!(snippets::get(store, &id), Ok(None)) {
                            changes.push(LocalChange::SnippetChanged { id, now: None, seed: false });
                        } else if collection == local::NOTES && matches!(notes::get(store, &id), Ok(None)) {
                            changes.push(LocalChange::NoteRemoved { id });
                        }
                    }
                    at = Reconcile { phase: Phase::Deletes, after: None };
                }
                // Not before a round has pulled since this engine opened (the final re-check #9): what
                // another Mac edited while sync was off here is not in the lattice until then, and a
                // delete told against the older one outranked that edit on every Mac.
                Phase::Deletes if !engine.has_pulled() => break,
                Phase::Deletes => {
                    changes.extend(self.deleted_unheard(store, lattice));
                    finished = true;
                }
            }
        }
        if pass == Pass::Removals {
            changes.retain(is_removal);
        }
        let mut intake = lock(&self.intake);
        let door = intake.as_mut().ok_or_else(|| "the sync key could not be read, so this Mac's history waits to be synced".to_owned())?;
        let db = SyncDb::new(&door.conn, door.at_rest.clone());
        let cursor = serde_json::to_string(&at).unwrap_or_default();
        let key_hex = door.key_id.to_hex();
        let done = match (finished, pass) {
            (true, Pass::Full) => ("seeded", key_hex.as_str()),
            _ => (state_key, cursor.as_str()),
        };
        let unsaved = |e: &dyn std::fmt::Display| format!("the sync database could not be written ({e})");
        if changes.is_empty() {
            db.durably(|db| db.set_state(done.0, done.1)).map_err(|e| unsaved(&e))?;
        } else {
            intake::queue_batch(&db, &door.policy, &db, &changes, &mut door.cache, Some(done)).map_err(|e| unsaved(&e))?;
        }
        if finished {
            db.clear_state(state_key).map_err(|e| unsaved(&e))?;
            if pass == Pass::Full {
                // The whole reconcile told every removal too, and seeded every stub again.
                db.clear_state(REMOVALS_PASS).map_err(|e| unsaved(&e))?;
                db.clear_state(RESEED).map_err(|e| unsaved(&e))?;
                self.reconciling.store(false, Ordering::SeqCst);
            }
        }
        // Hidden or deleted between this page's read and its queueing: what was queued for it is
        // taken back, as a hook in time would have.
        for hash in copied {
            let row = clips::find_by_hash(store, &hash).ok().flatten();
            let change = match row {
                Some(clip) if clips::is_secret(&clip) => LocalChange::Hidden { hash, secret: true, clip: None },
                Some(_) => continue,
                // Held for ⌘Z: the user's delete. Gone without a trace: an eviction, this Mac's alone.
                None if clip_here(store, &hash) => LocalChange::Deleted { hash, at: clips::now_iso8601() },
                None => continue,
            };
            let _ = intake::queue(&db, &door.policy, &db, &change, &mut door.cache);
        }
        Ok(!finished)
    }

    /// The notes, boards and snippets the Nest still shows that the user deleted here while sync
    /// could not hear — off, not running, a change that could not be queued (final-upgrade-firstrun
    /// #3) — as their removals, for the reconcile's Items phase:
    ///
    /// * a note gone from this Mac: nothing else takes a note (an erase keeps notes);
    /// * a board or a snippet held in its delete window (`boards::delete`, `snippets::delete`): one an
    ///   erase took has no row at all, and is this Mac's alone.
    ///
    /// Each only if this Mac HAD it — what it last applied of it, or published from here, is
    /// recorded (`sync_applied`) and is not sync's own removal (`apply::gone_here`): one the Nest
    /// removed here was another Mac's delete, and one never applied here was never this Mac's to
    /// delete. And only one the Nest still holds as this Mac last applied it (the final re-check
    /// #9): edited on another Mac since, its edit wins and it comes back here. Bounded by the notes,
    /// boards and snippets the Nest holds; the view is resolved once, and only when one is gone.
    fn deleted_unheard(&self, store: &Store, lattice: &MergeState) -> Vec<LocalChange> {
        let (held_boards, held_snippets) = (boards::held_ids(store).unwrap_or_default(), snippets::held_ids(store).unwrap_or_default());
        let gone: Vec<(&str, &str)> = lattice
            .items
            .iter()
            .filter(|(_, item)| item.is_live())
            .filter_map(|(key, _)| {
                let id = key.id.as_str();
                let deleted = match key.collection.as_str() {
                    local::NOTES => matches!(notes::get(store, id), Ok(None)),
                    local::BOARDS => held_boards.contains(id),
                    local::SNIPPETS => held_snippets.contains(id),
                    _ => false,
                };
                deleted.then_some((key.collection.as_str(), id))
            })
            .collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let subject = |collection: &str, id: &str| match collection {
            local::NOTES => format!("note {id}"),
            local::BOARDS => format!("board {id}"),
            _ => format!("snippet {id}"),
        };
        // AND ONLY ONE THE NEST STILL HOLDS AS THIS MAC LAST APPLIED IT (the final re-check #9): the
        // removal is stamped after the pull, so it outranked an edit another Mac made after this
        // Mac's delete — the delete won on every Mac, over words this Mac never saw. Edited there
        // since, the item is not told removed: the round applies the edit, and it comes back here
        // whole, as design §5.2 has a removal and a later edit. Its fingerprint as the plan makes it
        // (`apply::item_prints`), keyed as the engine keys it.
        let Some(at_rest) = lock(&self.intake).as_ref().map(|door| door.at_rest.clone()) else { return Vec::new() };
        let view = super::merge::resolve(lattice);
        let print_key = |digest: &[u8]| at_rest.row_name("print", &hex::encode(digest));
        self.with_door(|db| {
            let applied = |subject: &str| db.applied(subject).ok().flatten();
            let prints = apply::item_prints(&view, &super::store_history::StoreNames, &applied, &print_key);
            gone.iter()
                .filter(|(collection, id)| {
                    let subject = subject(collection, id);
                    applied(&subject).is_some_and(|p| !apply::gone_here(&p) && prints.get(&subject) == Some(&p))
                })
                .map(|(collection, id)| {
                    let id = (*id).to_owned();
                    match *collection {
                        local::NOTES => LocalChange::NoteRemoved { id },
                        local::BOARDS => LocalChange::BoardChanged { id, now: None, seed: false },
                        _ => LocalChange::SnippetChanged { id, now: None, seed: false },
                    }
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// The boards and snippets a queued change sets a field of, through the door's own view of the
    /// queue (`intake::queued_items`).
    fn queued_items(&self) -> BTreeSet<(String, String)> {
        let mut intake = lock(&self.intake);
        let Some(door) = intake.as_mut() else { return BTreeSet::new() };
        let db = SyncDb::new(&door.conn, door.at_rest.clone());
        intake::queued_items(&db, &mut door.cache).unwrap_or_default()
    }

    /// Read again how many clips are hidden here, if something may have changed it: on the sync
    /// thread, never in the status view (upgrade #15).
    ///
    /// NEVER UNDER THE STORE'S LOCK, AND ONLY WHERE IT IS SHOWN (the final round's L6): the count
    /// reads the whole history, so it runs on a connection of its own — a reader beside the store's,
    /// which no copy waits for — and only while sync runs, which is when Settings › Sync says it.
    /// A launch with sync off, or not set up, counts nothing.
    fn refresh_hidden(&self) {
        if self.running.load(Ordering::SeqCst) && self.hidden_dirty.swap(false, Ordering::SeqCst) {
            self.hidden.store(hidden_clips(&self.deps.db_path), Ordering::SeqCst);
        }
    }

    /// The status. BOUNDED (upgrade #15): it reads nothing in proportion to the history — the
    /// hidden clips are counted on the sync thread — and never waits for a round: while one runs,
    /// the view it last composed is returned, with what is read on the spot (on or off, the
    /// folder, whether this Mac publishes) brought up to date.
    pub fn view(&self) -> SyncStatusView {
        let composed = match self.inner.try_lock() {
            Ok(inner) => Some(self.compose(&inner)),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(self.compose(&p.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        match composed {
            Some(view) => {
                *lock(&self.last_view) = Some(view.clone());
                view
            }
            None => {
                let last = lock(&self.last_view).clone();
                let fresh = self.base_view(None, &[]);
                match last {
                    Some(last) => SyncStatusView {
                        enabled: fresh.enabled,
                        folder: fresh.folder,
                        folder_is_i_cloud: fresh.folder_is_i_cloud,
                        publishing: fresh.publishing,
                        state: if fresh.enabled { last.state } else { SyncState::Off },
                        ..last
                    },
                    None => fresh,
                }
            }
        }
    }

    /// The view's fields that are read on the spot.
    fn base_view(&self, key_storage: Option<KeyStorage>, problems: &[Problem]) -> SyncStatusView {
        let (folder, is_icloud) = self.folder();
        let enabled = self.enabled();
        let key_storage = key_storage.map(|s| match s {
            KeyStorage::ICloudKeychain => KeyStorageView::ICloudKeychain,
            KeyStorage::ThisMac => KeyStorageView::ThisMac,
        });
        let provider = folder.as_deref().map(|f| self.provider_view(f, is_icloud));
        SyncStatusView {
            enabled,
            state: SyncState::Off,
            paused: None,
            problems: problems.to_vec(),
            pending: 0,
            devices: Vec::new(),
            notes: Vec::new(),
            kept_here: Default::default(),
            last_round_at: None,
            folder: folder.map(|f| f.to_string_lossy().into_owned()),
            folder_is_i_cloud: is_icloud,
            key_storage: key_storage.or(Some(KeyStorageView::ThisMac)).filter(|_| enabled),
            notice: None,
            notice_kind: None,
            has_key: None,
            publishing: self.publishing_view(),
            provider,
            waiting_for: Vec::new(),
            retirement: None,
        }
    }

    fn compose(&self, inner: &Inner) -> SyncStatusView {
        let unsent = lock(&self.unsent).as_ref().map(|u| Problem::EraseNotSent { why: u.why.clone() });
        let not_saved = inner.not_saved.as_ref().map(|why| Problem::NotSaved { why: why.clone() });
        let not_uploading = inner.not_uploading.as_ref().map(|why| Problem::NotUploading { why: why.clone() });
        let leavers = inner.leavers.iter().map(|(device, name)| Problem::LeftFolder { device: device.clone(), name: name.clone() });
        let ours: Vec<Problem> = unsent
            .iter()
            .cloned()
            .chain(not_saved.iter().cloned())
            .chain(not_uploading)
            .chain(leavers)
            .chain(inner.problems.iter().cloned())
            .collect();
        let base = SyncStatusView {
            notice: inner.notice.clone(),
            // The kind said with the very text: a notice written without one could not start.
            notice_kind: match (&inner.notice, &inner.notice_kind) {
                (Some(notice), Some((kind, said))) if notice == said => Some(*kind),
                (Some(_), _) => Some(NoticeKind::CouldNotStart),
                (None, _) => None,
            },
            has_key: inner.has_key,
            retirement: inner.retirement.clone(),
            ..self.base_view(inner.key_storage, &ours)
        };
        let enabled = base.enabled;
        let Some(running) = inner.running.as_ref() else {
            let state = if !base.problems.is_empty() && (enabled || unsent.is_some()) { SyncState::Problem } else { SyncState::Off };
            return SyncStatusView { state, ..base };
        };
        let s = running.engine.status();
        let mut kept_here = s.kept_here.clone();
        // Hidden clips are counted where they are — this Mac's history — not by how often a hook
        // was refused: a clip hidden before it ever synced is never refused, it is taken back.
        kept_here.remove("hidden");
        let hidden = self.hidden.load(Ordering::SeqCst);
        if hidden > 0 {
            kept_here.insert("hidden".to_owned(), hidden);
        }
        // A reconcile still to do is work on its way: never "Synced" over a Nest without it.
        let reconciling = self.allowed.load(Ordering::SeqCst) && self.reconciling.load(Ordering::SeqCst);
        let pending = s.pending + usize::from(reconciling);
        let problems: Vec<Problem> = ours.into_iter().chain(s.problems.iter().cloned()).collect();
        let state = if problems.iter().any(Problem::is_failure) {
            SyncState::Problem
        } else if s.state == SyncState::Synced && reconciling {
            SyncState::Syncing
        } else {
            s.state
        };
        SyncStatusView {
            state,
            paused: s.paused.clone(),
            problems,
            pending,
            devices: s.devices.clone(),
            notes: s.notes.iter().map(|n| self.note_view(n)).collect(),
            kept_here,
            last_round_at: s.last_round_at.clone(),
            waiting_for: running.engine.holding_for().to_vec(),
            ..base
        }
    }

    fn title_of(&self, hash: &str) -> String {
        match clips::find_by_hash(&self.deps.store, hash) {
            Ok(Some(clip)) => clip
                .meta
                .get(clips::META_LABEL_KEY)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| clip.preview_text.chars().take(40).collect()),
            _ => "a clip".to_owned(),
        }
    }

    fn note_view(&self, note: &SyncNote) -> NoteView {
        match note {
            SyncNote::AliasMoved { id, letter, from_hash, to_hash } => NoteView::AliasMoved {
                id: id.clone(),
                letter: letter.clone(),
                from_title: self.title_of(from_hash),
                to_title: self.title_of(to_hash),
            },
            SyncNote::HistoryErased { id, device_name, erased_at } => {
                NoteView::HistoryErased { id: id.clone(), device_name: device_name.clone(), erased_at: erased_at.clone() }
            }
            SyncNote::NameTaken { id, collection, name, shown_as } => NoteView::NameTaken {
                id: id.clone(),
                item: if collection == local::SNIPPETS { "snippet" } else { "board" }.to_owned(),
                name: name.clone(),
                shown_as: shown_as.clone(),
            },
            SyncNote::NotSent { id, collection, item, why } => {
                let store = &self.deps.store;
                let (kind, title) = match collection.as_str() {
                    local::NOTES => ("note", notes::get(store, item).ok().flatten().map(|n| n.title).unwrap_or_default()),
                    // Never a hidden snippet's name (design §5.4).
                    local::SNIPPETS => ("snippet", snippets::get(store, item).ok().flatten().filter(|s| !s.secret).map(|s| s.name).unwrap_or_default()),
                    local::BOARDS => ("board", boards::list(store).unwrap_or_default().into_iter().find(|b| b.id == *item).map(|b| b.name).unwrap_or_default()),
                    local::SETTINGS => ("setting", item.clone()),
                    "clips" => ("clip", self.title_of(item)),
                    _ => ("change", String::new()),
                };
                NoteView::NotSent { id: id.clone(), item: kind.to_owned(), title, why: why.clone() }
            }
        }
    }

    /// Ask for a round soon: after a local change, after a resume.
    pub fn nudge(&self) {
        *lock(&self.nudge.0) = true;
        self.nudge.1.notify_all();
    }

    /// Wait for a nudge or for `rounds_apart` to pass, whichever is first. The loop's one wait,
    /// and the only duration in sync: how often to poll a folder, never a decision.
    pub fn wait(&self, rounds_apart: std::time::Duration) {
        let guard = lock(&self.nudge.0);
        let (mut guard, _) = self
            .nudge
            .1
            .wait_timeout_while(guard, rounds_apart, |nudged| !*nudged)
            .unwrap_or_else(|e| e.into_inner());
        *guard = false;
    }
}

/// A live clip of this Mac's history against what the Nest holds of it, as the reconcile's
/// changes: new to the Nest (or dead there), a seed — judged below the tombstones when it is
/// stamped (`local::to_records`); hidden here and shown there, its hide; else what this Mac's row
/// says that the Nest's current life does not — its pin, its name, its letter — each as the edit
/// that says it.
fn reconcile_clip(lattice: &MergeState, clip: LocalClip, copies: u64, out: &mut Vec<LocalChange>) {
    let Some(slot) = lattice.hashes.get(&clip.hash).filter(|slot| HashFacts::of(slot).live) else {
        out.push(LocalChange::Seeded { clip, copies, imported: false });
        return;
    };
    let facts = HashFacts::of(slot);
    if clip.secret {
        if !facts.secret {
            out.push(LocalChange::Hidden { hash: clip.hash.clone(), secret: true, clip: None });
        }
        return;
    }
    if facts.secret {
        // Hidden there and shown here: the hide may not have been applied here yet. A show is
        // never guessed.
        return;
    }
    fn current<T>(register: &Stamped<FieldValue<T>>, incarnation: u64) -> Option<&T> {
        if register.stamp.counter > incarnation {
            register.value.as_set()
        } else {
            None
        }
    }
    let incarnation = facts.tombstone;
    let label = current(&slot.label, incarnation).cloned();
    let letter = current(&slot.pin_alias, incarnation).cloned();
    // A name or a letter pins a clip here (`store_history::upsert_clip`): a pin that is only that
    // is not one to tell.
    let pinned = current(&slot.pinned, incarnation).copied().unwrap_or(false) || label.is_some() || letter.is_some();
    if clip.pinned != pinned {
        out.push(LocalChange::Pinned { hash: clip.hash.clone(), pinned: clip.pinned, secret: false });
    }
    if clip.label != label {
        out.push(LocalChange::Renamed { hash: clip.hash.clone(), label: clip.label.clone(), secret: false });
    }
    if clip.pin_alias.is_some() && clip.pin_alias != letter {
        out.push(LocalChange::Aliased { hash: clip.hash.clone(), letter: clip.pin_alias.clone(), secret: false });
    }
}

/// The background loop: a round whenever nudged or every `every`, and `emit` with the view after
/// each. Runs on its own thread for the life of the app.
pub fn spawn_loop(service: Arc<SyncService>, every: std::time::Duration, emit: impl Fn(&SyncStatusView) + Send + 'static) {
    let _ = std::thread::Builder::new().name("dibs-sync".into()).spawn(move || {
        // Started here and not on the launch path: a first start reads the Keychain and the
        // folder, and a launch must not wait for either.
        service.start();
        loop {
            let view = service.round(&clips::now_iso8601());
            emit(&view);
            service.wait(every);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Hooks: one line at each place the app changes something the other Macs should hear about.
// ---------------------------------------------------------------------------------------------

/// Tell sync what the user did. `change` is built only when sync is listening — on, and this Mac
/// publishing — so with sync off, or on a Mac alone in its Nest, a hook costs one read of a
/// setting and one of a flag (a board moved no longer builds every board for nothing).
pub fn tell(app: &tauri::AppHandle, change: impl FnOnce() -> Option<LocalChange>) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        sync.tell_with(change);
    }
}

/// The capture path's [`tell`] (rc-s1, D6): the copy is noted in memory for the sync thread to
/// queue ([`SyncService::record_capture`]), so a capture never waits for the sync database — a
/// round's long commit held the poller for up to the 30 s busy timeout.
pub fn tell_capture(app: &tauri::AppHandle, clip_id: &str) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        if sync.listening() {
            sync.record_capture(clip_id);
        }
    }
}

/// On the way out: the copies the capture path noted and the sync thread has not queued yet are
/// queued now ([`SyncService::flush_captures`]), so a quit loses none.
pub fn flush_on_exit(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        sync.flush_captures_on_exit();
    }
}

/// Whether a hook would be heard: what a caller asks before it does work only sync needs — a
/// Clear reading every row's hash (upgrade #17).
///
/// What it is asked for is a removal's work, so it is a removal's answer: heard alone too, while this
/// Mac's copy is in the folder ([`SyncService::hears_removals`]).
pub fn listening(app: &tauri::AppHandle) -> bool {
    use tauri::Manager;
    app.try_state::<Arc<SyncService>>().is_some_and(|sync| sync.hears_removals())
}

/// "Erase everything": told to the other Macs when sync is listening, and this Mac's sync state
/// forgets what it erased whatever it is — on, off or alone.
pub fn erased(app: &tauri::AppHandle, at: String) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        let device_name = sync.device_name();
        sync.record(LocalChange::ErasedEverything { at, device_name });
    }
}

/// What a ⌘Z put back, told as [`SyncService::record_restored`].
pub fn restored(app: &tauri::AppHandle, store: &Store, undone: &crate::store::trash::Undone) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        if sync.listening() {
            sync.record_restored(undone_changes(store, undone));
        }
    }
}

/// The store evicted clips, these by id (`SyncService::note_evicted_clips`).
pub fn evicted(app: &tauri::AppHandle, ids: &[String]) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        sync.note_evicted_clips(ids);
    }
}

/// An erase of this Mac's history that the launch finished (`startup::finish_interrupted_erasures`):
/// a "Clear history when Dibs quits" that macOS cut short, which never reached `on_exit`'s
/// [`SyncService::forget_here_on_quit`]. Leaves the flag a quit that could not wait for a round
/// leaves (`engine::FORGET_HERE_PENDING`), so the start that follows — after this, on the launch
/// path — forgets the clips in sync's state here before any round, and tells the other Macs nothing.
/// Through the store's own connection: the flag is the one unsealed sync row, and needs no key.
pub fn forget_here_at_next_start(store: &Store) {
    let flagged = store.conn().execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, '1') ON CONFLICT(key) DO UPDATE SET value = '1'",
        [super::engine::FORGET_HERE_PENDING],
    );
    if let Err(e) = flagged {
        tracing::error!("the launch erased the history, and could not ask sync to forget its copy here: {e}");
    }
}

/// A capture: a new row, a re-copy, a revival from the delete window.
pub fn captured(store: &Store, clip: &crate::contracts::Clip) -> Option<LocalChange> {
    local_clip(store, &clip.id).map(|clip| LocalChange::Captured { clip })
}

/// What a ⌘Z put back, as the changes the other Macs hear: EVERY clip it restored, copied again —
/// not only the page the panel draws (`trash::UNDO_PAGE`): a Clear of more than a page put back
/// stayed deleted on the other Macs (upgrade #7).
pub fn undone_changes(store: &Store, undone: &crate::store::trash::Undone) -> Vec<LocalChange> {
    undone.restored_ids.iter().filter_map(|id| local_clip(store, id).map(|clip| LocalChange::Captured { clip })).collect()
}

pub fn pinned(clip: &crate::contracts::Clip) -> LocalChange {
    LocalChange::Pinned { hash: clip.hash.clone(), pinned: clip.pinned, secret: clips::is_secret(clip) }
}

pub fn renamed(clip: &crate::contracts::Clip) -> LocalChange {
    let label = clip.meta.get(clips::META_LABEL_KEY).and_then(serde_json::Value::as_str).map(str::to_owned);
    LocalChange::Renamed { hash: clip.hash.clone(), label, secret: clips::is_secret(clip) }
}

pub fn aliased(clip: &crate::contracts::Clip) -> LocalChange {
    LocalChange::Aliased { hash: clip.hash.clone(), letter: clip.pin_alias.clone(), secret: clips::is_secret(clip) }
}

pub fn hidden(store: &Store, clip: &crate::contracts::Clip) -> LocalChange {
    let secret = clips::is_secret(clip);
    LocalChange::Hidden {
        hash: clip.hash.clone(),
        secret,
        // Un-hiding a clip that never synced publishes it; the row is what it publishes.
        clip: if secret { None } else { local_clip(store, &clip.id) },
    }
}

/// The hashes of rows by id, held ones included — what a delete's tombstones name, read before
/// the delete or after a Clear that held its rows.
pub fn hashes_of(store: &Store, ids: &[String]) -> Vec<String> {
    let conn = store.conn();
    let Ok(mut stmt) = conn.prepare("SELECT hash FROM clips WHERE id = ?1") else { return Vec::new() };
    ids.iter().filter_map(|id| stmt.query_row([id], |r| r.get::<_, String>(0)).ok()).collect()
}

/// Every live row's hash, by id: what a Clear's tombstones name, read before the Clear erases the
/// hidden rows outright. Read only when sync is listening ([`listening`]).
pub fn live_hashes(store: &Store) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let conn = store.conn();
    if let Ok(mut stmt) = conn.prepare("SELECT id, hash FROM clips WHERE deleted_at IS NULL") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            out.extend(rows.flatten());
        }
    }
    out
}

/// A note as saved: every field, which `local::narrow` reduces to what changed.
pub fn note_saved(note: &notes::Note) -> LocalChange {
    LocalChange::NoteSaved {
        id: note.id.clone(),
        title: Some(note.title.clone()),
        body: Some(note.body.clone()),
        pinned: Some(note.pinned),
    }
}

/// This Mac's name as the devices list shows it.
pub fn device_name(app: &tauri::AppHandle) -> String {
    use tauri::Manager;
    app.try_state::<Arc<SyncService>>().map(|s| s.device_name()).unwrap_or_else(|| "another Mac".to_owned())
}

/// Tombstones for clips the user deleted, by hash, a page at a time ([`SyncService::record_deletes`]).
pub fn deleted(app: &tauri::AppHandle, hashes: Vec<String>) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        if sync.hears_removals() {
            sync.record_deletes(hashes, &clips::now_iso8601());
        }
    }
}

/// An import's rows, by id, told as the old history they are ([`SyncService::record_imported`]),
/// off the command's thread: an import can add a long history. Only while sync is listening, as a
/// copy is told; otherwise turning it on, or a second Mac joining, reconciles with the history then.
pub async fn imported(app: &tauri::AppHandle, ids: &[String]) {
    use tauri::Manager;
    let Some(sync) = app.try_state::<Arc<SyncService>>().map(|s| Arc::clone(s.inner())) else { return };
    if ids.is_empty() || !sync.listening() {
        return;
    }
    let ids = ids.to_vec();
    if let Err(e) = tauri::async_runtime::spawn_blocking(move || sync.record_imported(&ids)).await {
        tracing::warn!("sync was not told of an import's clips: {e}");
    }
}

/// The rows "Undo this import" took back, `(hash, id)` ([`SyncService::record_import_undone`]):
/// told whenever a removal is heard, as a delete is.
pub fn import_undone(app: &tauri::AppHandle, rows: Vec<(String, String)>) {
    use tauri::Manager;
    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        if sync.hears_removals() {
            sync.record_import_undone(rows, &clips::now_iso8601());
        }
    }
}

/// Each row's hash with its id, held rows included — what an undone import names, read after the
/// undo held its rows ([`import_undone`]).
pub fn rows_of(store: &Store, ids: &[String]) -> Vec<(String, String)> {
    let conn = store.conn();
    let Ok(mut stmt) = conn.prepare("SELECT hash FROM clips WHERE id = ?1") else { return Vec::new() };
    ids.iter().filter_map(|id| stmt.query_row([id], |r| r.get::<_, String>(0)).ok().map(|hash| (hash, id.clone()))).collect()
}

/// What `folder` holds, as far as `key` can tell (the module comment's ONLY WHAT OPENS UNDER A KEY
/// IS BELIEVED; sync-security #8).
///
/// * A registry or retirement naming `key`'s id counts only if it OPENS under `key`. One that names
///   it and does not open is junk or a forgery, and evidence of nothing.
/// * A retirement naming any other key cannot be checked here, so it is never believed: a planted
///   "retired" file with the live Nest's id must not let a keyless Mac start a second Nest beside it.
/// * A registry naming another key is counted, as a Nest this Mac cannot open, only when it is
///   PLAUSIBLE — exactly as long as its own header says a sealed file of its length is — and not one
///   of `set_aside` ([`Nests`]: retired here, or chosen to sync beside). A few bytes of junk with the
///   magic are not a Nest.
///
/// Reads at most [`OWNER_FILE_MAX`] of a regular file, never through a symlink, a FIFO or a
/// placeholder — it asks iCloud for that one and says so (`downloading`).
fn owners_of(
    folder: &Path,
    provider: &dyn FolderProvider,
    key: Option<&NestKey>,
    set_aside: &BTreeSet<crypto::KeyId>,
) -> std::io::Result<Owners> {
    let mut out = Owners::default();
    let ours = key.map(NestKey::key_id);
    // Each Mac's entry and statement are in its own folder (providers.md R15), never through a link.
    for (device, dir) in devices_folders(folder)? {
        let Ok(device) = super::DeviceUuid::parse(&device) else { continue };
        for (registry, name) in [(true, keys::registry_key(&device)), (false, keys::retired_key(&device))] {
            let path = dir.join(name.rsplit('/').next().unwrap_or_default());
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
            if provider.is_placeholder(&path) {
                let _ = provider.request_download(&path);
                out.downloading = true;
                continue;
            }
            let Some(bytes) = read_small(&path)? else { continue };
            let Some(id) = crypto::key_id_of(&bytes) else { continue };
            match key {
                Some(key) if Some(id) == ours => {
                    if let Ok(plain) = crypto::open(key, &name, &bytes) {
                        if !registry {
                            out.ours_retired = true;
                        } else if serde_json::from_slice::<super::devices::DeviceEntry>(&plain).is_ok_and(|e| e.head.left) {
                            // A Mac that moved away, or joined another copy, from here is not here.
                            out.ours_left += 1;
                        } else {
                            out.ours += 1;
                            out.ours_devices.push(device.to_string());
                        }
                    }
                }
                _ if registry && plausible(&bytes) && !set_aside.contains(&id) && !out.others.contains(&id) => out.others.push(id),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// What the folder says beside this Nest while it runs (upgrade-sync-ux #20): iCloud's duplicate
/// folder first; then two Nests set up at once, each alone, where the folder's own order — the
/// lowest key id — says which Mac joins which, the same on both. `None` with nothing beside it.
fn folder_notice(folder: &Path, is_icloud: bool, key: &NestKey, owners: &Owners) -> Option<(NoticeKind, String)> {
    if let Some(second) = second_sync_folder(folder) {
        let own = folder.file_name().map_or_else(|| ICLOUD_FOLDER_NAME.to_owned(), |n| n.to_string_lossy().into_owned());
        let provider = if is_icloud { "iCloud Drive" } else { "The app that syncs this folder" };
        let text = format!(
            "{provider} made a second sync folder, “{second}”, when two Macs set up sync at about the same time. This \
             Mac syncs through “{own}”. On any Mac whose Settings › Sync doesn't list your other Macs, \
             type this Mac's recovery code under Join; then you can delete “{second}” in Finder."
        );
        return Some((NoticeKind::SecondFolder, text));
    }
    if owners.ours <= 1 && !owners.ours_retired {
        if let Some(lowest) = owners.others.iter().min_by_key(|id| id.0) {
            return Some(if lowest.0 < key.key_id().0 {
                (NoticeKind::AlsoHereJoinIt, ALSO_HERE_JOIN_IT.to_owned())
            } else {
                (NoticeKind::AlsoHereGiveCode, ALSO_HERE_GIVE_CODE.to_owned())
            });
        }
    }
    None
}

/// The clips whose stamped records wait in the outbox with their text — an insert, a name — not
/// published yet: what entering removals mode sends as stubs ([`SyncService::keep_only_removals`]).
fn outbox_content(db: &SyncDb<'_>) -> BTreeSet<String> {
    use super::merge::{Field, Literal, Record};
    let mut out = BTreeSet::new();
    for (_, framed) in db.outbox_entries().unwrap_or_default() {
        let Some((&kind, payload)) = framed.split_first() else { continue };
        let wire = super::record::Record { kind, flags: 0, payload: payload.to_vec(), ordinal: 0, interpreted: true };
        match super::codec::decode(&wire).record {
            Record::Insert(insert) => {
                out.insert(insert.hash);
            }
            Record::FieldEdit(edit) if edit.field == Field::Label && matches!(&edit.value, Some(Literal::Text(_))) => {
                out.insert(edit.hash);
            }
            _ => {}
        }
    }
    out
}

/// [`RESEED`], opened: empty when there is none, or it does not open.
fn reseeds_in(db: &SyncDb<'_>, at_rest: &AtRestKey) -> BTreeSet<String> {
    db.state(RESEED)
        .ok()
        .flatten()
        .and_then(|hex| hex::decode(hex).ok())
        .and_then(|sealed| at_rest.open_row(RESEED_AAD, &sealed).ok())
        .and_then(|plain| serde_json::from_slice(&plain).ok())
        .unwrap_or_default()
}

/// Whether a change is a removal — a delete, a hide, an erase, a note, board or snippet gone — the
/// only kind a Mac alone tells the folder its copy is in (the orchestrator's ruling 6).
fn is_removal(change: &LocalChange) -> bool {
    match change {
        LocalChange::Deleted { .. }
        | LocalChange::ImportUndone { .. }
        | LocalChange::ErasedEverything { .. }
        | LocalChange::ErasedCarried { .. }
        | LocalChange::NoteRemoved { .. } => true,
        LocalChange::Hidden { secret, .. } => *secret,
        LocalChange::BoardChanged { now, .. } => now.is_none(),
        LocalChange::SnippetChanged { now, .. } => now.as_ref().is_none_or(|s| s.secret),
        _ => false,
    }
}

/// Every Mac's folder in `devices/` — real folders only, never a link — as its name and path.
fn devices_folders(folder: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let devices = folder.join(keys::DEVICES_FOLDER);
    let metadata = match std::fs::symlink_metadata(&devices) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&devices)? {
        let entry = entry?;
        if std::fs::symlink_metadata(entry.path())?.file_type().is_dir() {
            out.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
        }
    }
    Ok(out)
}

/// A regular file's bytes, at most [`OWNER_FILE_MAX`] of plaintext's worth sealed — never through a
/// symlink, and never from a FIFO or a device, whose `open` would wait for a writer with `start()`
/// holding the service's lock: opened `O_NOFOLLOW | O_NONBLOCK` and checked again on its `fstat`
/// (`local_folder::read_prefix_no_follow`, the 0.4.0 security review's nit). One byte past the
/// bound is read, so a file that grew past it since its `lstat` is refused too.
fn read_small(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let meta = std::fs::symlink_metadata(path)?;
    let limit = crypto::sealed_len(OWNER_FILE_MAX);
    if !meta.file_type().is_file() || meta.len() > limit {
        return Ok(None);
    }
    let bytes = super::backend::local_folder::read_prefix_no_follow(path, limit as usize + 1)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// Whether `bytes` could be a whole sealed registry: its length is what its header declares, and no
/// more than a registry entry can be. (`DIBNEST2` declares the padded inner length, not the
/// plaintext's: `crypto::declared_sealed_len` turns it into the whole object's.)
fn plausible(bytes: &[u8]) -> bool {
    crypto::declared_sealed_len(bytes).is_some_and(|whole| whole <= crypto::sealed_len(OWNER_FILE_MAX) && bytes.len() as u64 == whole)
}

/// The provider's duplicate of the sync folder — iCloud Drive's "Dibs Sync 2", the "Dibs Sync
/// (1)" Dropbox and Google Drive make — when two Macs created it before either saw the other's
/// (providers.md R17), and it holds a Nest's folder. Every provider, not iCloud Drive alone.
fn second_sync_folder(folder: &Path) -> Option<String> {
    let (root, own) = (folder.parent()?, folder.file_name()?.to_string_lossy().into_owned());
    std::fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let copy = super::providers::duplicate_of(&name) == Some(own.as_str());
        (copy && entry.path().join(keys::DEVICES_FOLDER).is_dir()).then_some(name)
    })
}

/// Remove the files of a retired Nest — any Mac's — that are not its retirements: no Mac reads them
/// again (`Engine::remove_blobs` says why that makes another Mac's file this Mac's to remove), and
/// left, the new Nest beside them would count them as "a different sync key". Only files whose
/// header names `retired`, read as [`owners_of`] reads; a placeholder is left, unknown.
fn sweep_retired(
    folder: &Path,
    provider: &dyn FolderProvider,
    retired: crypto::KeyId,
) -> std::io::Result<usize> {
    // Never through a link and never from a FIFO, as [`read_small`] reads.
    let header = |path: &Path| -> std::io::Result<Option<crypto::KeyId>> {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.file_type().is_file() || provider.is_placeholder(path) {
            return Ok(None);
        }
        let bytes = super::backend::local_folder::read_prefix_no_follow(path, crypto::HEADER_BYTES)?;
        Ok(crypto::key_id_of(&bytes))
    };
    let mut removed = 0usize;
    let mut sweep = |dir: &Path, prefix: &str| -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let ours = matches!(keys::recognise(&name), Some(Shape::Sealed { .. } | Shape::Registry { .. } | Shape::Blob { .. }));
            if ours && header(&entry.path())? == Some(retired) {
                std::fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(())
    };
    // Each Mac's folder, and its blobs (providers.md R15). A retirement statement stays.
    for (name, dir) in devices_folders(folder)? {
        sweep(&dir, &format!("devices/{name}/"))?;
        let blobs = dir.join(keys::BLOBS_FOLDER);
        match std::fs::symlink_metadata(&blobs) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                sweep(&blobs, &format!("devices/{name}/{}/", keys::BLOBS_FOLDER))?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

/// What a Keychain refusal says: what failed, and that macOS may ask about it.
///
/// The service is the one the key is saved under, by its constant: macOS's prompt names it, and an
/// alert that named another would send the user looking for a request that never came.
fn keychain_refused(why: &str) -> String {
    let service = super::KEYCHAIN_SERVICE;
    format!(
        "The Keychain refused the sync key ({why}). If macOS asked whether Dibs may use “{service}” in your \
         login keychain, choose Always Allow: it is the key that encrypts your synced history, and Dibs keeps \
         nothing else there."
    )
}

fn key_id_from_hex(hex: &str) -> Option<crypto::KeyId> {
    crypto::KeyId::from_hex(hex)
}

/// The home folder, from iCloud Drive's folder under it.
/// What to check for `chosen`: itself, or — for a `Dibs Sync` not made yet — the folder it will be
/// made in (the providers re-check's #1: the picker offers `<provider>/Dibs Sync` before any is).
fn existing_of(chosen: &Path) -> &Path {
    let not_yet = std::fs::symlink_metadata(chosen).is_err() && chosen.file_name().is_some_and(|n| n == ICLOUD_FOLDER_NAME);
    match chosen.parent() {
        Some(parent) if not_yet && parent.is_dir() => parent,
        _ => chosen,
    }
}

/// Make a chosen folder's `Dibs Sync` — one level, in a folder that is there — for the Mac that
/// sets sync up in it. Anything else missing stays missing, and is said.
fn make_sync_folder(folder: &Path) {
    if folder.file_name().is_some_and(|n| n == ICLOUD_FOLDER_NAME) && folder.parent().is_some_and(Path::is_dir) {
        let _ = std::fs::create_dir(folder);
    }
}

/// The name of the drive or share `folder` is on, when that is not connected: `/Volumes/<name>/…`
/// with no `/Volumes/<name>` (#11).
fn unmounted_volume(folder: &Path) -> Option<String> {
    let mut parts = folder.strip_prefix("/Volumes").ok()?.components();
    let name = parts.next()?.as_os_str().to_string_lossy().into_owned();
    (!Path::new("/Volumes").join(&name).is_dir()).then_some(name)
}

fn home_of(icloud_root: &Path) -> Option<PathBuf> {
    icloud_root.ancestors().nth(ICLOUD_DRIVE_IN_HOME.split('/').count()).map(Path::to_path_buf)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// How many clips in this Mac's history are hidden: what Settings › Sync says stayed here. On a
/// connection of its own to `db_path` ([`SyncService::refresh_hidden`]), never the store's.
fn hidden_clips(db_path: &Path) -> usize {
    persist::open_connection(db_path).map_or(0, |conn| hidden_count_on(&conn))
}

/// [`hidden_clips`]' count, on `conn`.
fn hidden_count_on(conn: &rusqlite::Connection) -> usize {
    conn.query_row(
        // `CASE`, not `AND`: SQLite does not promise to skip `json_extract` on a row whose
        // metadata does not parse, and one such row must not make the count an error.
        "SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL
           AND CASE WHEN json_valid(meta_json) THEN json_extract(meta_json, '$.secret') END = 1",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n.max(0) as usize)
    .unwrap_or(0)
}

/// This Mac's history as captures and note saves — what "Try again" queues again after an unsent
/// erase — handed to `each` a page of at most [`SEED_PAGE`] at a time (the final round's L5): the
/// whole history is never in memory at once, nor read under one hold of the store's lock. Hidden
/// clips are included as captures and refused by the gate, so the "kept here" count is true.
pub fn seed_pages(store: &Store, mut each: impl FnMut(Vec<LocalChange>)) {
    // The clips by row, after the last one read: the table's own order, which every page reads
    // from where the last stopped — no index holds the live clips by time, and a page ordered so
    // would sort the whole history each time.
    let mut after: i64 = 0;
    loop {
        let ids: Vec<(String, i64)> = {
            let conn = store.conn();
            let Ok(mut stmt) = conn.prepare("SELECT id, rowid FROM clips WHERE rowid > ?1 AND deleted_at IS NULL ORDER BY rowid LIMIT ?2") else {
                return;
            };
            let rows = stmt.query_map(rusqlite::params![after, SEED_PAGE as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)));
            match rows {
                Ok(rows) => rows.flatten().collect(),
                Err(_) => return,
            }
        };
        let Some(&(_, last)) = ids.last() else { break };
        let full = ids.len() >= SEED_PAGE;
        let page: Vec<LocalChange> = ids
            .into_iter()
            .filter_map(|(id, _)| {
                let copies = clips::get(store, &id).ok().flatten().map(|c| u64::from(c.copy_count)).unwrap_or(1);
                local_clip(store, &id).map(|clip| LocalChange::Seeded { clip, copies, imported: false })
            })
            .collect();
        if !page.is_empty() {
            each(page);
        }
        if !full {
            break;
        }
        after = last;
    }
    // Notes, a page at a time; then every live board and snippet, as a SEED: published only where
    // the Nest has never heard of it, so joining renames nothing another Mac renamed (design §5.3).
    let notes: Vec<String> = notes::list(store, "", u32::MAX).map(|l| l.into_iter().map(|n| n.id).collect()).unwrap_or_default();
    for ids in notes.chunks(SEED_PAGE) {
        let page: Vec<LocalChange> = ids.iter().filter_map(|id| notes::get(store, id).ok().flatten()).map(|note| note_saved(&note)).collect();
        if !page.is_empty() {
            each(page);
        }
    }
    let mut items: Vec<LocalChange> = Vec::new();
    for board in boards::list(store).unwrap_or_default() {
        if let Some(LocalChange::BoardChanged { id, now, .. }) = board_changed(store, &board.id) {
            items.push(LocalChange::BoardChanged { id, now, seed: true });
        }
    }
    for snippet in snippets::list(store).unwrap_or_default() {
        if let Some(LocalChange::SnippetChanged { id, now, .. }) = snippet_changed(store, &snippet.id) {
            items.push(LocalChange::SnippetChanged { id, now, seed: true });
        }
    }
    for page in items.chunks(SEED_PAGE) {
        each(page.to_vec());
    }
}

/// An erase carried into a new copy, sealed with that copy's key for `sync_state`
/// ([`UnsentErase::carried`]): it names clips' hashes, which no unsealed row holds.
fn seal_carried(key: &NestKey, change: &LocalChange) -> Option<String> {
    let plain = serde_json::to_vec(change).ok()?;
    key.at_rest().seal_row(CARRIED_AAD, &plain).ok().map(hex::encode)
}

/// [`seal_carried`] undone: `None` for one sealed with another key, or not one at all.
fn open_carried(key: &NestKey, sealed: &str) -> Option<LocalChange> {
    let bytes = hex::decode(sealed).ok()?;
    let plain = key.at_rest().open_row(CARRIED_AAD, &bytes).ok()?;
    serde_json::from_slice::<LocalChange>(&plain).ok().filter(|c| matches!(c, LocalChange::ErasedCarried { .. }))
}

/// Whether a row with these bytes is on this Mac, live or held in the delete window.
fn clip_here(store: &Store, hash: &str) -> bool {
    store
        .conn()
        .query_row("SELECT EXISTS(SELECT 1 FROM clips WHERE hash = ?1)", [hash], |r| r.get::<_, bool>(0))
        .unwrap_or(true)
}

/// A board's hook: the board as it is here now, `now: None` once it is not live. `None` when the
/// board cannot be read — never a removal the database did not say.
pub fn board_changed(store: &Store, id: &str) -> Option<LocalChange> {
    let now = boards::synced_view(store, id).ok()?.map(|board| local::BoardNow {
        name: board.name,
        position: board.position,
        members: board
            .members
            .into_iter()
            .map(|(hash, position)| {
                // Kept as the Nest has it — neither published nor taken off — when the clip is
                // hidden here, and when it is not live here: held in the delete window, where the
                // board keeps it only for ⌘Z (whose capture hook tells the Nest it is back,
                // `SyncService::boards_holding`), or not arrived yet. Published, a held clip's
                // membership would be stamped above its delete and put it back on the board on
                // every Mac, so that a copy made after the delete was on it (design §5.2).
                let secret = clips::find_by_hash(store, &hash).ok().flatten().is_none_or(|c| clips::is_secret(&c));
                local::MemberNow { hash, position, secret }
            })
            .collect(),
    });
    Some(LocalChange::BoardChanged { id: id.to_owned(), now, seed: false })
}

/// A snippet's hook, as [`board_changed`] is a board's.
pub fn snippet_changed(store: &Store, id: &str) -> Option<LocalChange> {
    let name = snippets::get(store, id).ok()?.map(|s| s.name);
    let body = snippets::body_for_paste(store, id).ok()?;
    let now = match (name, body) {
        (Some(name), Some((body, secret))) => Some(local::SnippetNow { name, body, secret }),
        _ => None,
    };
    Some(LocalChange::SnippetChanged { id: id.to_owned(), now, seed: false })
}

/// One row as a [`LocalClip`] — what a capture hook reports.
pub fn local_clip(store: &Store, id: &str) -> Option<LocalClip> {
    let clip = clips::get(store, id).ok()??;
    let sources = clips::paste_sources(store, id).ok()?.unwrap_or_default();
    let flavors = sources
        .into_iter()
        .map(|(uti, inline, path)| {
            let size = inline.as_ref().map(|b| b.len() as u64).or_else(|| path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len())).unwrap_or(0);
            LocalFlavor { uti, size, inline_hex: inline.map(hex::encode), path }
        })
        .collect();
    Some(LocalClip {
        hash: clip.hash.clone(),
        id: clip.id.clone(),
        utis: clip.flavors.iter().map(|f| f.uti.clone()).collect(),
        preview: clip.preview_text.clone(),
        source_bundle_id: clip.source.bundle_id.clone().unwrap_or_default(),
        source_name: clip.source.app_name.clone().unwrap_or_default(),
        first_copied_at: clip.first_copied_at.clone(),
        last_copied_at: clip.last_copied_at.clone(),
        pinned: clip.pinned,
        pin_alias: clip.pin_alias.clone(),
        label: clip.meta.get(clips::META_LABEL_KEY).and_then(serde_json::Value::as_str).map(str::to_owned),
        secret: clips::is_secret(&clip),
        flavors,
        facts: facts_of(&clip.meta),
    })
}

/// What a row's metadata says beyond its content: the files it names (`capture::classify`'s
/// `filePaths`) and what it was made from (`sync::derived`).
pub fn facts_of(meta: &serde_json::Value) -> ClipFacts {
    let strings = |key: &str| -> Vec<String> {
        meta.get(key)
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    let derived = meta.get(super::derived::META_DERIVED_FROM).map(|_| Derivation {
        from: strings(super::derived::META_DERIVED_FROM),
        apps: strings(super::derived::META_DERIVED_APPS),
        kept_here: meta.get(super::derived::META_KEPT_HERE).and_then(serde_json::Value::as_bool).unwrap_or(false),
    });
    let file_count = meta.get("fileCount").and_then(serde_json::Value::as_u64).map_or(0, |n| n as usize);
    ClipFacts {
        file_paths: strings("filePaths"),
        file_count,
        derived,
        marked_concealed: crate::capture::secrecy::marked_concealed(meta),
    }
}

/// Dibs Sync's own folders, for file browsing: the iCloud Drive one and the folder chosen in
/// Settings › Sync, when there is one. They join the app's data folders in the list no file verb
/// may act on (`ipc::commands::own_folders_from`) — listed, never trashed, renamed, moved or opened
/// from the field, because a file changed there by hand is a sync file damaged on every Mac.
pub fn own_folders(icloud_root: Option<&Path>, settings: &Settings) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(root) = icloud_root {
        out.push(root.join(ICLOUD_FOLDER_NAME));
    }
    let chosen = settings.get_str(FOLDER_KEY).unwrap_or_default();
    if !chosen.trim().is_empty() {
        out.push(PathBuf::from(chosen));
    }
    out
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
#[path = "provider_tests.rs"]
mod provider_tests;

#[cfg(test)]
#[path = "data_tests.rs"]
mod data_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::backend::fake::{FakeHostIdentity, MemorySyncSecrets};
    use crate::sync::devices::derive_device_id;

    struct NoDialog;
    impl crate::platform::FolderDialog for NoDialog {
        fn ask(&self, _: &str) -> crate::platform::Result<Option<PathBuf>> {
            Ok(None)
        }
    }

    fn deps(home: &Path, secrets: Arc<MemorySyncSecrets>, hw: &str) -> (Deps, Arc<Store>) {
        let support = home.join(format!("support-{hw}"));
        std::fs::create_dir_all(&support).expect("support");
        let db_path = support.join("dibs.db");
        // A Keychain that holds a key is a Mac set up before: a launch reads the Keychain only then
        // (`SyncService::ever_set_up`, the final round's L3) — and it made that key, not a Mac iCloud
        // Keychain gave it to, which joins (the providers re-check's #7).
        if let Ok(Some(key)) = secrets.load_key() {
            let nests = format!("{{\"set_up\":true,\"made\":[\"{}\"]}}", key.key_id().to_hex());
            std::fs::write(support.join(NESTS_FILE), nests).expect("the set-up mark");
        }
        // `Store::open` runs migration 10, which creates the sync tables, as in the app.
        let store = Arc::new(Store::open(&db_path).expect("a store"));
        let icloud = home.join("CloudDocs");
        std::fs::create_dir_all(&icloud).expect("an iCloud Drive");
        let deps = Deps {
            store: store.clone(),
            settings: Arc::new(Settings::load(&support)),
            secrets,
            host: Arc::new(FakeHostIdentity::new(hw)),
            icloud: Arc::new(PlainFolder),
            icloud_root: Some(icloud),
            db_path,
            blob_root: support.clone(),
            guards: FolderGuards { app_support_dir: Some(support.clone()), settings_dir: Some(support) },
            device_name: hw.to_owned(),
            app_version: "0.4.0".to_owned(),
            folder_dialog: Some(Arc::new(NoDialog)),
            clock: Arc::new(std::time::SystemTime::now),
            computer_name: None,
        };
        (deps, store)
    }

    fn capture(store: &Store, hash: &str, text: &str) -> String {
        let id = clips::new_id();
        clips::insert(
            store,
            &clips::NewClip {
                id: id.clone(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.into(),
                preview_text: text.into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()) }],
                copied_at: "2026-10-28T09:00:00Z".into(),
            },
        )
        .expect("inserts");
        id
    }

    fn capture_derived(store: &Store, hash: &str, text: &str, source: &str) -> String {
        let mut meta = serde_json::json!({});
        let inherited = super::super::derived::inherited(store, &[source.to_owned()]);
        super::super::derived::annotate_meta(&mut meta, &inherited);
        let id = clips::new_id();
        clips::insert(
            store,
            &clips::NewClip {
                id: id.clone(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.into(),
                preview_text: text.into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta,
                flavors: vec![clips::NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()) }],
                copied_at: "2026-10-28T09:00:00Z".into(),
            },
        )
        .expect("inserts");
        id
    }

    #[cfg(unix)]
    #[test]
    fn production_sync_anchors_the_resolved_folder_before_any_round_reads_it() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps, _store) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let real = home.path().join("RealNest");
        let selected = home.path().join("SelectedNest");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &selected).unwrap();
        let service = SyncService::new(deps);
        let key = NestKey::generate().unwrap();
        let nest = service
            .open_local_folder(&selected, derive_device_id("HW-A", &key), false)
            .expect("a selected symlink is usable");

        assert!(nest.list("").is_ok(), "the production Nest refused its selected folder");

        std::fs::rename(&real, home.path().join("RealNest-old")).unwrap();
        let outside = home.path().join("OtherNest");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &real).unwrap();

        assert!(
            nest.list("").is_err(),
            "the production Nest followed a replacement at its resolved root"
        );
    }

    #[test]
    fn on_by_default_a_first_mac_starts_a_nest_and_a_second_joins_it_with_the_code() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-before", "copied before sync was set up");
        let a = SyncService::new(deps_a);
        a.start();
        // Ready, and nothing made yet (the owner's ruling 1): asking for the code makes the Nest.
        let view = a.round("2026-10-28T10:00:00Z");
        assert!(view.enabled && view.folder_is_i_cloud, "{view:?}");
        assert_eq!((view.state, view.notice_kind), (SyncState::Off, Some(NoticeKind::Ready)), "{view:?}");
        let code = a.recovery_code().expect("the code");
        let view = a.round("2026-10-28T10:00:00Z");
        assert_eq!(view.state, SyncState::Synced, "{view:?}");

        // The second Mac, on by default too: it does NOT start a second Nest in the folder — asked
        // for a code of its own, it says whose to type.
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.start();
        let view = b.round("2026-10-28T10:00:01Z");
        assert_eq!(view.notice_kind, Some(NoticeKind::Ready), "{view:?}");
        assert!(b.recovery_code().expect_err("a second Nest").contains("recovery code shown in"));
        assert_eq!(view.state, SyncState::Off);

        assert!(b.join("not a code").is_err());
        b.join(&code).expect("joins");
        b.round("2026-10-28T10:00:02Z");
        a.round("2026-10-28T10:00:03Z");
        let view = b.round("2026-10-28T10:00:04Z");
        assert!(clips::find_by_hash(&store_b, "sha-before").expect("reads").is_some(), "{view:?}");
        assert_eq!(view.devices.len(), 2, "{view:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_owner_registry_read_never_creates_a_second_nest_key() {
        // Review 17: a sync provider can replace or evict a registry between checks. Until the
        // strict read succeeds, setup must say that the folder is changing instead of treating
        // the unreadable owner as nobody's Nest and storing a second key.
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("the first Nest");
        a.round("t1");
        let key_a = SyncSecrets::load_key(secrets_a.as_ref()).expect("reads").expect("the first key");
        let registry = a.folder().0.expect("folder").join(keys::registry_key(&derive_device_id("HW-A", &key_a)));
        std::fs::set_permissions(&registry, std::fs::Permissions::from_mode(0o000)).expect("refuse owner read");

        let secrets_b = Arc::new(MemorySyncSecrets::new());
        let (deps_b, _store_b) = deps(home.path(), secrets_b.clone(), "HW-B");
        let b = SyncService::new(deps_b);
        b.start();
        let result = b.recovery_code();

        std::fs::set_permissions(&registry, std::fs::Permissions::from_mode(0o600)).expect("restore owner registry");
        let error = result.expect_err("an unreadable owner never means an empty folder");
        assert!(error.contains("still changing; try again"), "{error}");
        assert!(SyncSecrets::load_key(secrets_b.as_ref()).expect("reads").is_none(), "setup stored a second key");
    }

    /// A Mac set up before (its key since erased) — a launch looks at iCloud Drive only then (the
    /// final round's L3) — with iCloud Drive off.
    #[test]
    fn a_mac_without_icloud_drive_says_so_and_raises_no_banner() {
        let home = tempfile::tempdir().expect("scratch");
        let (mut d, _store) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        d.icloud_root = Some(home.path().join("no-such-CloudDocs"));
        std::fs::write(d.db_path.with_file_name(NESTS_FILE), br#"{"set_up":true}"#).expect("set up before");
        let s = SyncService::new(d);
        s.start();
        let view = s.view();
        assert_eq!(view.state, SyncState::Off);
        assert!(view.problems.is_empty());
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("iCloud Drive is off")), "{view:?}");
    }

    fn log_files(folder: &Path) -> usize {
        fn walk(dir: &Path, n: &mut usize) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, n);
                } else if path.file_name().is_some_and(|f| f.to_string_lossy().starts_with("log-")) {
                    *n += 1;
                }
            }
        }
        let mut n = 0;
        walk(&folder.join("devices"), &mut n);
        n
    }

    /// Typing this Mac's own code — or joining the Nest it is already in — changes nothing: its
    /// history stays in the folder for the Macs that join later.
    #[test]
    fn joining_with_this_macs_own_code_keeps_its_history_in_the_folder() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-kept", "stays in the folder");
        // Alone in its Nest, a Mac uploads nothing (the owner's ruling 1) — unless kept as a backup.
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        a.round("t1");
        let folder = a.folder().0.expect("a folder");
        let before = log_files(&folder);
        assert!(before > 0);
        a.join(&a.recovery_code().expect("code")).expect("joins its own Nest");
        a.round("t2");
        assert!(log_files(&folder) >= before, "its own log was removed from the folder");

        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t3");
        assert!(clips::find_by_hash(&store_b, "sha-kept").expect("reads").is_some());
    }

    /// A Mac already syncing through a folder of its own, pointed at another Mac's: it asks for that
    /// Mac's code instead of starting a second synced copy beside the first, and joining brings its
    /// own history into the Nest it joined.
    #[test]
    fn a_mac_with_its_own_synced_copy_asks_for_the_code_and_joining_brings_its_history() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-a", "from the first Mac");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        a.round("t1");
        let shared = a.folder().0.expect("a folder");

        let (mut deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let elsewhere = home.path().join("OtherCloud");
        std::fs::create_dir_all(&elsewhere).expect("another iCloud");
        deps_b.icloud_root = Some(elsewhere);
        let store_b = deps_b.store.clone();
        capture(&store_b, "sha-b", "from the second Mac");
        let b = SyncService::new(deps_b);
        b.start();
        b.recovery_code().expect("set up");
        assert_eq!(b.round("t2").state, SyncState::Synced, "b syncs through a folder of its own");

        let view = b.set_folder(Some(&shared.to_string_lossy())).expect("a valid folder");
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("recovery code")), "{view:?}");
        assert_eq!(view.state, SyncState::Off, "{view:?}");

        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t3");
        a.round("t4");
        assert!(clips::find_by_hash(&store_a, "sha-b").expect("reads").is_some(), "b's own history reached the Nest it joined");
    }

    /// A reconcile a crash cut short — between two of its pages, each committed with its cursor — is
    /// finished at the next start, rather than the history never reaching the Nest.
    #[test]
    fn a_seed_a_crash_cut_short_is_done_again_at_the_next_start() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        capture(&store_a, "sha-cut", "seeded again after a crash");
        for n in 0..SEED_PAGE {
            capture(&store_a, &format!("sha-more-{n:04}"), &format!("more history {n}"));
        }
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a);
        a.start();
        // One page, and then the crash: no round stamped it, and nothing is marked seeded.
        {
            let inner = lock(&a.inner);
            let running = inner.running.as_ref().expect("running");
            assert!(a.reconcile_page(&running.engine, Pass::Full).expect("a page"), "the premise: more pages to come");
        }
        drop(a);
        let (deps_a, _store_a) = deps(home.path(), secrets_a, "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");

        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        assert!(clips::find_by_hash(&store_b, "sha-cut").expect("reads").is_some());
    }

    /// "Erase synced data" with sync off on this Mac still erases it — the user asked for the copy
    /// in the folder to go, and the other Macs to stop.
    #[test]
    fn erasing_synced_data_while_sync_is_off_here_still_retires_it() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        a.set_enabled(false).expect("off");

        a.erase_synced_data("t3").expect("erases");
        let view = b.round("t4");
        assert!(view.problems.contains(&Problem::Retired), "{view:?}");
        assert!(!view.enabled);
    }

    /// Ruling 3 at the hook: a change to either half of the ignored apps sends BOTH halves as this
    /// Mac has them, so the other Mac never pairs this list with its own polarity.
    #[test]
    fn a_change_to_either_half_of_the_ignored_apps_sends_the_whole_pair() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        let settings_a = deps_a.settings.clone();
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let settings_b = deps_b.settings.clone();
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        // Studio sees Air in the Nest, and publishes from now (the owner's ruling 1).
        a.round("t2b");
        // Air has its own allowlist polarity; Studio changes only its list.
        settings_b.set(local::IGNORED_APPS_INVERTED, serde_json::json!(true)).expect("set");
        settings_a.set(local::IGNORED_APPS, serde_json::json!(["com.spotify.client"])).expect("set");
        a.record(LocalChange::SettingChanged { key: local::IGNORED_APPS.into(), value_json: r#"["com.spotify.client"]"#.into() });
        a.round("t3");
        b.round("t4");
        assert_eq!(settings_b.get_string_list(local::IGNORED_APPS), Some(vec!["com.spotify.client".to_owned()]));
        assert_eq!(
            settings_b.get_bool(local::IGNORED_APPS_INVERTED),
            Some(false),
            "Studio's list arrived with Studio's polarity, not Air's"
        );
    }

    /// Ruling 5 end to end: a summary of a clip copied from an app excluded from sync is captured
    /// on this Mac, marked as made from it, and never reaches the other Mac; a summary of an
    /// ordinary clip does.
    #[test]
    fn a_clip_made_from_an_excluded_apps_clip_stays_on_this_mac() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        deps_a.settings.set(EXCLUDE_APPS_KEY, serde_json::json!(["com.work.app"])).expect("set");
        let work = clips::insert(
            &store_a,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: "sha-work".into(),
                preview_text: "the memo".into(),
                source: crate::contracts::ClipSource { bundle_id: Some("com.work.app".into()), app_name: Some("Work".into()) },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: clips::FlavorBytes::Inline(b"the memo".to_vec()) }],
                copied_at: "2026-10-28T09:00:00Z".into(),
            },
        )
        .expect("inserts");
        let ordinary_id = capture(&store_a, "sha-ordinary", "an article");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");

        for (source, text, hash) in [(&work.id, "SUMMARY-OF-THE-MEMO", "sha-sum-work"), (&ordinary_id, "summary of the article", "sha-sum-ordinary")] {
            let id = capture_derived(&store_a, hash, text, source);
            let made = clips::get(&store_a, &id).expect("reads").expect("a row");
            if let Some(change) = captured(&store_a, &made) {
                a.record(change);
            }
        }
        a.round("t3");
        b.round("t4");
        assert!(clips::find_by_hash(&store_b, "sha-sum-ordinary").expect("reads").is_some());
        assert!(clips::find_by_hash(&store_b, "sha-work").expect("reads").is_none(), "the source never synced");
        assert!(clips::find_by_hash(&store_b, "sha-sum-work").expect("reads").is_none(), "the summary of it did");
    }

    /// "Erase everything" while sync is on but cannot run here — the chosen folder's drive is not
    /// connected — still reaches the other Macs, once this Mac can sync again; with sync turned
    /// OFF, the erase is this Mac's alone. The Erase sheet says exactly this (`syncText.ts`).
    #[test]
    fn an_erase_while_sync_cannot_run_reaches_the_other_macs_once_it_can_and_one_while_off_does_not() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        let settings_a = deps_a.settings.clone();
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        a.round("t2a");
        b.round("t2b");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());

        // Off: the erase is this Mac's alone.
        a.set_enabled(false).expect("off");
        a.record(LocalChange::ErasedEverything { at: "t3".into(), device_name: "Studio".into() });
        a.set_enabled(true).expect("on");
        a.round("t4");
        b.round("t5");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some(), "an erase made with sync off reached Air");

        // On, but the chosen folder is on a drive that is not connected.
        settings_a.set(FOLDER_KEY, serde_json::json!(home.path().join("Unplugged/Dibs Sync").to_string_lossy())).expect("set");
        a.start();
        assert_eq!(a.view().state, SyncState::Problem, "{:?}", a.view());
        a.record(LocalChange::ErasedEverything { at: "t6".into(), device_name: "Studio".into() });
        // The drive is back (here: the default folder again), and sync runs.
        settings_a.set(FOLDER_KEY, serde_json::json!("")).expect("set");
        a.start();
        a.round("t7");
        let view = b.round("t8");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_none(), "the erase never reached Air");
        assert!(view.notes.iter().any(|n| matches!(n, NoteView::HistoryErased { device_name, .. } if device_name == "Studio")), "{view:?}");
    }

    /// What this Mac's sync state still holds of the clips' text, opened with its key: the cached
    /// content rows, and the previews and names in the stored lattice.
    fn sync_text_left(db_path: &Path, secrets: &MemorySyncSecrets) -> (i64, usize) {
        let conn = rusqlite::Connection::open(db_path).expect("the database");
        let key = secrets.load_key().expect("reads").expect("a key");
        let db = SyncDb::new(&conn, key.at_rest());
        let content: i64 = conn.query_row("SELECT COUNT(*) FROM sync_content", [], |r| r.get(0)).expect("counts");
        let lattice = db.load_lattice().expect("loads").state;
        let texts = lattice
            .hashes
            .values()
            .map(|s| s.claims.values().filter(|c| !c.preview.value.is_empty()).count() + usize::from(s.label.value.as_set().is_some()))
            .sum();
        (content, texts)
    }

    /// Ruling 8: "Clear history on quit" erases this Mac only. The other Mac keeps its history, and
    /// this Mac's next rounds tell it nothing. Round 2, item 3: and this Mac's sync state forgets
    /// the erased clips' text — its content cache and the lattice's previews and names.
    #[test]
    fn clearing_on_quit_erases_this_mac_only() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let db_a = deps_a.db_path.clone();
        capture(&store_a, "sha-1", "one");
        let settings_a = deps_a.settings.clone();
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        a.round("t3");
        b.round("t3b");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());

        settings_a.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).expect("set");
        let (content, texts) = sync_text_left(&db_a, &secrets_a);
        assert!(texts > 0, "the probe finds the text in sync's state before the quit ({content} content rows)");
        let erased = crate::store::trash::forget_on_quit(&store_a, &settings_a, || true).expect("erases");
        assert!(matches!(erased, crate::store::trash::QuitErase::Erased(_)));
        // What `lib.rs`'s `on_exit` does next.
        a.forget_here_on_quit();
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none(), "this Mac's history is gone");
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "sync's copy of the erased history is still here");
        // The next launch, here and there.
        a.start();
        a.round("t4");
        b.round("t5");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some(), "the other Mac keeps its history");
        assert!(b.view().notes.is_empty(), "nobody was told of an erase: {:?}", b.view().notes);
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none(), "and it does not come back here unasked");
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "the next rounds brought the text back");
    }

    /// Round 2, item 5: an "Erase everything" the other Macs cannot be told of — here the Keychain
    /// refuses the key while sync cannot run — is said, with the reason, and survives a relaunch;
    /// no round runs while it stands, so the other Mac keeps its copy and nothing erased comes
    /// back; and "Try again" sends it, covering what was erased and not what was copied since.
    #[test]
    fn an_erase_the_other_macs_cannot_be_told_of_is_said_and_sent_on_retry() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let settings_a = deps_a.settings.clone();
        capture(&store_a, "sha-1", "one");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        a.round("t3");
        b.round("t3b");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());

        // On, not running here (the folder's drive is not connected), and the Keychain refuses.
        settings_a.set(FOLDER_KEY, serde_json::json!(home.path().join("Unplugged/Dibs Sync").to_string_lossy())).expect("set");
        // From the start: the Keychain refuses, so the queue's door never opened.
        secrets_a.refuse_reads(true);
        a.start();
        crate::store::trash::forget_everything(&store_a).expect("erases");
        a.record(LocalChange::ErasedEverything { at: "t4".into(), device_name: "Studio".into() });
        let not_sent = |view: &SyncStatusView| {
            view.problems.iter().find_map(|p| match p {
                Problem::EraseNotSent { why } => Some(why.clone()),
                _ => None,
            })
        };
        let why = not_sent(&a.view()).expect("the failed erase is not said");
        assert!(why.contains("Keychain"), "{why}");
        assert_eq!(a.view().state, SyncState::Problem);

        // A relaunch, with the drive and the Keychain back: still said, and no round runs.
        secrets_a.refuse_reads(false);
        settings_a.set(FOLDER_KEY, serde_json::json!("")).expect("set");
        drop(a);
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        assert!(not_sent(&a.view()).is_some(), "a relaunch forgot the erase the other Macs were not told of");
        let after = capture(&store_a, "sha-2", "copied after the erase");
        a.record(captured(&store_a, &clips::get(&store_a, &after).expect("reads").expect("a row")).expect("a clip"));
        // And the other Mac pins the erased clip meanwhile.
        let row = clips::find_by_hash(&store_b, "sha-1").expect("reads").expect("a row");
        clips::set_pinned(&store_b, &row.id, true).expect("pins");
        b.record(pinned(&clips::get(&store_b, &row.id).expect("reads").expect("a row")));
        a.round("t5");
        b.round("t6");
        a.round("t7");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some(), "the other Mac was told after all");
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none(), "an edit on the other Mac brought the erased clip back");
        assert!(clips::find_by_hash(&store_b, "sha-2").expect("reads").is_none(), "a round ran while the erase stood");

        // Try again: sent. The erased clip goes there; the one copied since stays, and travels.
        let view = a.retry_erase().expect("sent");
        assert_eq!(not_sent(&view), None, "{view:?}");
        a.round("t8");
        let there = b.round("t9");
        a.round("t10");
        b.round("t11");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_none(), "the erase never reached the other Mac");
        assert!(clips::find_by_hash(&store_b, "sha-2").expect("reads").is_some(), "the erase took what was copied after it");
        assert!(clips::find_by_hash(&store_a, "sha-2").expect("reads").is_some());
        assert!(there.notes.iter().any(|n| matches!(n, NoteView::HistoryErased { device_name, .. } if device_name == "Studio")), "{there:?}");
    }

    /// Phase 2: a board made with the store's own functions travels through the app's executor
    /// to the other Mac's store — its name, its clips in order — and the boards' index there is
    /// read again; a snippet does too, and a hidden one says only that it is hidden.
    #[test]
    fn a_board_and_a_snippet_made_in_the_store_reach_the_other_macs_store() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let refreshed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = refreshed.clone();
        let b = SyncService::new(deps_b).with_boards_changed(Arc::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");

        let first = capture(&store_a, "sha-1", "the invoice address");
        let second = capture(&store_a, "sha-2", "the VAT number");
        for id in [&first, &second] {
            a.record(captured(&store_a, &clips::get(&store_a, id).expect("reads").expect("a row")).expect("a clip"));
        }
        let board = boards::create(&store_a, "Acme").expect("a board");
        boards::add(&store_a, &board.id, &[first.clone(), second.clone()]).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        let snippet = snippets::create(&store_a, "sig", "Best, Sam").expect("a snippet");
        a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
        a.round("t3");
        b.round("t4");
        b.round("t5");
        let there = boards::list(&store_b).expect("lists");
        assert_eq!(there.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), vec!["Acme"]);
        let texts = |store: &Store| -> Vec<String> { boards::clips(store, &board.id).expect("reads").into_iter().map(|c| c.preview_text).collect() };
        assert_eq!(texts(&store_b).len(), 2);
        assert_eq!(texts(&store_b), texts(&store_a), "the board's order");
        assert!(refreshed.load(std::sync::atomic::Ordering::SeqCst) > 0, "the boards' index was not read again");
        let got = snippets::get(&store_b, &snippet.id).expect("reads").expect("arrived");
        assert_eq!((got.name.as_str(), got.body.as_deref()), ("sig", Some("Best, Sam")));

        snippets::set_secret(&store_a, &snippet.id, true).expect("hidden");
        a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
        a.round("t6");
        b.round("t7");
        assert!(snippets::get(&store_b, &snippet.id).expect("reads").expect("there").secret, "hidden here, shown there");
    }

    /// Phase 2: "Clear history on quit" empties this Mac's boards (`store::boards::forget`), and
    /// that is this Mac's alone — a board edited here afterwards takes no clip off the other
    /// Mac's board (`SyncService::with_members_kept`).
    #[test]
    fn a_board_edited_after_clearing_on_quit_takes_nothing_off_the_other_macs_board() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let settings_a = deps_a.settings.clone();
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        b.round("t1b");
        a.round("t1c");
        let id = capture(&store_a, "sha-1", "kept on a board");
        a.record(captured(&store_a, &clips::get(&store_a, &id).expect("reads").expect("a row")).expect("a clip"));
        let board = boards::create(&store_a, "Acme").expect("a board");
        boards::add(&store_a, &board.id, std::slice::from_ref(&id)).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t2");
        b.round("t3");
        a.round("t4");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1);

        settings_a.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).expect("set");
        crate::store::trash::forget_on_quit(&store_a, &settings_a, || true).expect("erases");
        a.forget_here_on_quit();
        assert!(boards::synced_view(&store_a, &board.id).expect("reads").expect("live").members.is_empty(), "the quit kept the board here");
        a.start();
        boards::rename(&store_a, &board.id, "Acme Ltd").expect("renamed");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t5");
        b.round("t6");
        assert_eq!(boards::list(&store_b).expect("lists")[0].name, "Acme Ltd", "the rename did not arrive");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1, "clearing on quit here took the clip off the other Mac's board");
    }

    /// Phase 2: a board the user deletes here is in the other Mac's undo window; a clip there
    /// deleted on its own leaves the board's membership for ⌘Z, and ⌘Z puts it back everywhere.
    #[test]
    fn a_clip_put_back_with_undo_is_on_its_board_again_on_every_mac() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        b.round("t1b");
        a.round("t1c");
        let id = capture(&store_a, "sha-1", "kept on a board");
        a.record(captured(&store_a, &clips::get(&store_a, &id).expect("reads").expect("a row")).expect("a clip"));
        let board = boards::create(&store_a, "Acme").expect("a board");
        boards::add(&store_a, &board.id, std::slice::from_ref(&id)).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t2");
        b.round("t3");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1);

        // Deleted on A: off the board on B (the tombstone rule), still on A's board for ⌘Z.
        let row = clips::get(&store_a, &id).expect("reads").expect("a row");
        clips::delete(&store_a, &id).expect("deleted");
        a.record(LocalChange::Deleted { hash: row.hash.clone(), at: "t4".into() });
        a.round("t5");
        b.round("t6");
        a.round("t7");
        assert!(boards::clips(&store_b, &board.id).expect("reads").is_empty(), "the deleted clip is on the other Mac's board");
        assert_eq!(boards::synced_view(&store_a, &board.id).expect("reads").expect("live").members.len(), 1, "sync took the membership ⌘Z needs");

        // ⌘Z on A: the clip comes back (its hook is a capture), and so does its membership — told
        // to the Nest, so a Mac that never held it (one that joins now) has it on the board too.
        let policy = clips::EvictionPolicy::from_settings(&a.deps.settings);
        let undone = crate::store::trash::undo(&store_a, crate::store::trash::keep_days(&a.deps.settings), &policy, std::time::SystemTime::now()).expect("undone");
        // What `undo_delete` tells sync: every clip put back, on the boards that kept it.
        a.record_restored(undone_changes(&store_a, &undone));
        a.round("t8");
        b.round("t9");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1, "⌘Z put it back here, and not on the other Mac's board");
        let (deps_c, store_c) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-C");
        let c = SyncService::new(deps_c);
        c.join(&a.recovery_code().expect("code")).expect("joins");
        c.round("t10");
        c.round("t11");
        assert_eq!(boards::clips(&store_c, &board.id).expect("reads").len(), 1, "the membership ⌘Z put back was never told to the Nest");
    }

    /// Recheck: a snippet hidden on one Mac and then shown there again is shown again on the
    /// other. The hide the other Mac applied made it "hidden here", which the executor kept hidden
    /// whatever came after — so it stayed hidden there for good.
    #[test]
    fn a_snippet_shown_again_on_one_mac_is_shown_again_on_the_other() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        let snippet = snippets::create(&store_a, "sig", "Best, Sam").expect("a snippet");
        a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
        a.round("t3");
        b.round("t4");
        snippets::set_secret(&store_a, &snippet.id, true).expect("hidden");
        a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
        a.round("t5");
        b.round("t6");
        assert!(snippets::get(&store_b, &snippet.id).expect("reads").expect("there").secret, "the premise: hidden there too");
        snippets::set_secret(&store_a, &snippet.id, false).expect("shown");
        a.record(snippet_changed(&store_a, &snippet.id).expect("reads"));
        a.round("t7");
        b.round("t8");
        let got = snippets::get(&store_b, &snippet.id).expect("reads").expect("there");
        assert!(!got.secret, "shown again on A, still hidden on B");
        assert_eq!(got.body.as_deref(), Some("Best, Sam"));
    }

    /// Recheck: a board from another Mac that has the smaller id keeps the name, and here it waits a
    /// round, under a name no plan gives, while this Mac's own board still holds it. A hook for it
    /// in that round — any board moved tells sync about every board — must not tell the Nest that
    /// name: it would be the board's name on every Mac, for good, and the suffix the plan chose
    /// would be lost.
    #[test]
    fn the_name_a_board_waits_under_here_never_reaches_the_other_macs() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let first = boards::create(&store_a, "Acme").expect("A's board");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let second = boards::create(&store_b, "Acme").expect("B's board, made later");
        assert!(first.id < second.id, "the premise: ids are made in order");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        let name_of = |store: &Store, id: &str| boards::list(store).expect("lists").into_iter().find(|x| x.id == id).map(|x| x.name);
        assert_ne!(name_of(&store_b, &first.id).as_deref(), Some("Acme"), "the premise: A's board waits here a round");
        b.record(board_changed(&store_b, &first.id).expect("reads"));
        for t in ["t3", "t4", "t5", "t6"] {
            b.round(t);
            a.round(t);
        }
        for (mac, store) in [("A", &store_a), ("B", &store_b)] {
            assert_eq!(name_of(store, &first.id).as_deref(), Some("Acme"), "{mac}: the board that keeps the name");
            assert_eq!(name_of(store, &second.id).as_deref(), Some("Acme (2)"), "{mac}: the board suffixed");
        }
    }

    /// The waiting name is recognised for the item it was given, and for no other.
    #[test]
    fn a_waiting_name_is_known_for_its_own_item_only() {
        let id = "0192ffff-0000-7000-8000-00000000abc1";
        let waiting = local::waiting_name("Acme", id, boards::NAME_MAX_CHARS, local::BOARD_WAITING_JOINER);
        assert!(local::is_waiting_name(&waiting, id, local::BOARD_WAITING_JOINER));
        assert!(!local::is_waiting_name(&waiting, "0192ffff-0000-7000-8000-00000000abc2", local::BOARD_WAITING_JOINER));
        assert!(!local::is_waiting_name("Acme", id, local::BOARD_WAITING_JOINER));
    }

    /// Recheck: a clip deleted while it is on a board is held for ⌘Z here, membership and all; a
    /// later edit of that board (a rename) must not tell the Nest it is a member — that would stamp
    /// the membership above the delete, and a copy made after the delete, on any Mac, would be on
    /// the board, which the tombstone rule says it is not (design §5.2).
    #[test]
    fn a_board_edited_while_one_of_its_clips_is_held_for_undo_does_not_put_that_clip_back_on_it() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        b.round("t1b");
        a.round("t1c");
        let id = capture(&store_a, "sha-1", "kept on a board");
        a.record(captured(&store_a, &clips::get(&store_a, &id).expect("reads").expect("a row")).expect("a clip"));
        let board = boards::create(&store_a, "Acme").expect("a board");
        boards::add(&store_a, &board.id, std::slice::from_ref(&id)).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t2");
        b.round("t3");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1);

        // Deleted on A — held there for ⌘Z, on the board — and then the board renamed on A.
        let row = clips::get(&store_a, &id).expect("reads").expect("a row");
        clips::delete(&store_a, &id).expect("deleted");
        a.record(LocalChange::Deleted { hash: row.hash.clone(), at: "t4".into() });
        boards::rename(&store_a, &board.id, "Acme Ltd").expect("renamed");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t5");
        b.round("t6");
        assert_eq!(boards::list(&store_b).expect("lists")[0].name, "Acme Ltd", "the rename did not arrive");

        // A Mac that joins now and copies the same text: a copy after the delete, on no board.
        let (deps_c, store_c) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-C");
        let c = SyncService::new(deps_c);
        c.join(&a.recovery_code().expect("code")).expect("joins");
        c.round("t7");
        let again = capture(&store_c, "sha-1", "kept on a board");
        c.record(captured(&store_c, &clips::get(&store_c, &again).expect("reads").expect("a row")).expect("a clip"));
        c.round("t8");
        c.round("t9");
        assert!(boards::clips(&store_c, &board.id).expect("reads").is_empty(), "a copy made after the delete is on the board");
        assert_eq!(boards::list(&store_c).expect("lists")[0].name, "Acme Ltd");
    }

    /// Recheck: a clip deleted while it is on a board is held for ⌘Z on the Macs that had it, with
    /// its membership. Copied again on another Mac, it comes back to their histories — a copy
    /// after a delete — and not onto the board: the membership kept was for ⌘Z, and a copy after
    /// a delete is on no board (design §5.2), as it is not pinned. Kept, the Macs that held it
    /// showed it on the board while the Mac that copied it did not.
    #[test]
    fn a_clip_held_for_undo_and_copied_again_on_another_mac_comes_back_off_its_board() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        a.round("t1");
        b.join(&a.recovery_code().expect("code")).expect("joins");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        b.round("t1b");
        a.round("t1c");
        let id = capture(&store_a, "sha-1", "kept on a board");
        a.record(captured(&store_a, &clips::get(&store_a, &id).expect("reads").expect("a row")).expect("a clip"));
        let board = boards::create(&store_a, "Acme").expect("a board");
        boards::add(&store_a, &board.id, std::slice::from_ref(&id)).expect("added");
        a.record(board_changed(&store_a, &board.id).expect("reads"));
        a.round("t2");
        b.round("t3");
        assert_eq!(boards::clips(&store_b, &board.id).expect("reads").len(), 1);
        let row = clips::get(&store_a, &id).expect("reads").expect("a row");
        clips::delete(&store_a, &id).expect("deleted");
        a.record(LocalChange::Deleted { hash: row.hash.clone(), at: "t4".into() });
        a.round("t5");
        b.round("t6");
        a.round("t7");
        assert!(boards::clips(&store_b, &board.id).expect("reads").is_empty(), "the premise: deleted, off the board");

        let (deps_c, store_c) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-C");
        let c = SyncService::new(deps_c);
        c.join(&a.recovery_code().expect("code")).expect("joins");
        c.round("t8");
        let again = capture(&store_c, "sha-1", "kept on a board");
        c.record(captured(&store_c, &clips::get(&store_c, &again).expect("reads").expect("a row")).expect("a clip"));
        c.round("t9");
        a.round("t10");
        b.round("t11");
        for (mac, store) in [("A", &store_a), ("B", &store_b), ("C", &store_c)] {
            assert!(clips::find_by_hash(store, "sha-1").expect("reads").is_some(), "{mac}: the copy made after the delete did not arrive");
            assert!(boards::clips(store, &board.id).expect("reads").is_empty(), "{mac}: a copy made after the delete is on the board");
        }
    }

    /// Phase 2, item 3 (round 2's item-8 evidence, un-ignored): an "Erase everything" on one Mac
    /// reaches another as tombstones its notice names, and that Mac ERASES the clips — it does not
    /// hold them in its delete window, where ⌘Z would read them and bring them back to every Mac.
    /// The Erase sheet says the other Mac "erases its copy"; this is what makes it so.
    #[test]
    fn evidence_an_erase_from_another_mac_leaves_nothing_in_this_macs_delete_window() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        capture(&store_a, "sha-2", "two");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        a.round("t2a");
        b.round("t2b");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());
        // And one the other Mac deleted itself, before the erase: held there for ⌘Z.
        let two = clips::find_by_hash(&store_b, "sha-2").expect("reads").expect("arrived");
        clips::delete(&store_b, &two.id).expect("held");
        b.record(LocalChange::Deleted { hash: "sha-2".into(), at: "t2b".into() });
        b.round("t2c");
        a.round("t2d");
        crate::store::trash::forget_everything(&store_a).expect("erases");
        a.record(LocalChange::ErasedEverything { at: "t3".into(), device_name: "Studio".into() });
        a.round("t4");
        b.round("t5");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_none(), "the erase reached the other Mac");
        let held: i64 = store_b
            .conn()
            .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NOT NULL", [], |r| r.get(0))
            .expect("counts");
        assert_eq!(held, 0, "the erased clip is held in the other Mac's delete window, where ⌘Z reads it and brings it back");
    }

    /// A quit that cannot reach the engine in time — a round holds it past the bounded wait —
    /// leaves the forgetting to the next start, which does it before any round.
    #[test]
    fn a_quit_that_cannot_wait_for_a_round_forgets_at_the_next_start() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let db_a = deps_a.db_path.clone();
        capture(&store_a, "sha-1", "one");
        // Alone, a Mac uploads nothing and so holds nothing of its history for sync — unless backed up.
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        a.round("t1");
        assert!(sync_text_left(&db_a, &secrets_a).1 > 0);
        crate::store::trash::forget_everything(&store_a).expect("erases");
        {
            // A round in flight holds the engine for the whole of the quit's wait.
            let _held = lock(&a.inner);
            a.forget_here_waiting(3, &mut || {});
        }
        assert!(sync_text_left(&db_a, &secrets_a).1 > 0, "nothing was done while the round held the engine");
        a.start();
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "the next start did not finish the quit's forgetting");
        a.round("t2");
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none());
    }

    /// A quit's erase that macOS cut short — a logout ends the process inside it — never reaches
    /// `on_exit`'s [`SyncService::forget_here_on_quit`]. The next launch finishes the erase from its
    /// marker, before sync starts (`startup::finish_interrupted_erasures`); the clips are gone from
    /// the history, and sync's copy of them must go at that start too, as a quit that could not
    /// wait for a round leaves it to.
    #[test]
    fn an_erase_on_quit_the_launch_finishes_is_forgotten_by_sync_at_the_next_start() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let db_a = deps_a.db_path.clone();
        let settings_a = deps_a.settings.clone();
        capture(&store_a, "sha-1", "one");
        settings_a.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        a.round("t1");
        assert!(sync_text_left(&db_a, &secrets_a).1 > 0, "the premise: sync holds the clip's text");
        // The quit's erase wrote its marker and was cut short: the history is whole, and nothing
        // reached sync.
        let marker = store_a.dir().expect("a folder").join(crate::store::trash::FORGET_PENDING);
        std::fs::write(&marker, format!("{}\n", clips::now_iso8601())).expect("the marker");

        assert!(crate::startup::finish_interrupted_erasures(&store_a, &settings_a, None).is_none(), "the launch finished it");
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none(), "the premise: the history is erased");
        a.start();
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "sync kept its copy of a history the launch erased");
    }

    /// Round 2, item 3: "Erase everything" with sync OFF is this Mac's alone, and this Mac's sync
    /// state forgets what it erased at once — no round is coming to prune it. The other Mac keeps
    /// its copy, and turning sync on again does not bring it back here.
    #[test]
    fn an_erase_with_sync_off_forgets_the_clips_in_this_macs_sync_state_at_once() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let db_a = deps_a.db_path.clone();
        capture(&store_a, "sha-1", "one");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        a.round("t2a");
        assert!(sync_text_left(&db_a, &secrets_a).1 > 0);

        a.set_enabled(false).expect("off");
        // What `erase_history` does: the store's history goes, then sync is told.
        crate::store::trash::forget_everything(&store_a).expect("erases");
        a.record(LocalChange::ErasedEverything { at: "t3".into(), device_name: "Studio".into() });
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "sync's copy of the erased history is still here");

        a.set_enabled(true).expect("on");
        a.round("t4");
        b.round("t5");
        a.round("t6");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some(), "the other Mac lost its copy");
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_none(), "the erased clip came back here");
        assert_eq!(sync_text_left(&db_a, &secrets_a), (0, 0), "the rounds brought the text back");
    }

    #[test]
    fn erasing_synced_data_turns_sync_off_here_and_on_the_other_mac_and_keeps_both_histories() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&a.recovery_code().expect("code")).expect("joins");
        b.round("t2");
        // The first Mac publishes once it has seen the second in the Nest (the owner's ruling 1).
        a.round("t2a");
        b.round("t2b");
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());

        let view = a.erase_synced_data("t3").expect("erases");
        assert!(!view.enabled);
        let view = b.round("t4");
        assert!(!view.enabled, "{view:?}");
        assert!(view.problems.contains(&Problem::Retired));
        assert!(clips::find_by_hash(&store_a, "sha-1").expect("reads").is_some());
        assert!(clips::find_by_hash(&store_b, "sha-1").expect("reads").is_some());
    }

    // ── FX-S2: Nest and key management, the lost Mac, what the status says ─────────────────────

    /// A file in the folder that claims `id` in its header and opens under no key — what anyone with
    /// write access to the folder can make. `plausible`: as long as its header says a sealed file
    /// of its length is — the PADDED inner length since review item #10 (`crypto::padded_len`); a
    /// header declaring the bare 64 stopped being plausible then, and nothing said so (D8), so the
    /// helper now asserts it made what it was asked for.
    fn plant(folder: &Path, at: &str, id: crypto::KeyId, plausible: bool) {
        let path = folder.join(at);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        let mut bytes = crypto::MAGIC.to_vec();
        bytes.extend_from_slice(&id.0);
        bytes.extend_from_slice(&[7u8; 32]);
        if plausible {
            let inner = crypto::padded_len(crypto::LENGTH_PREFIX_BYTES as u64 + 64);
            bytes.extend_from_slice(&inner.to_le_bytes());
            bytes.resize(crypto::sealed_len(64) as usize, 9);
        } else {
            bytes.truncate(20);
        }
        assert_eq!(super::plausible(&bytes), plausible, "the planted file is not what was asked for");
        std::fs::write(path, bytes).expect("planted");
    }

    /// The key ids of every registry in the folder, by header.
    fn registry_ids(folder: &Path) -> std::collections::BTreeSet<String> {
        std::fs::read_dir(folder.join("devices"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read(e.path().join("registry.dibs")).ok())
            .filter_map(|b| crypto::key_id_of(&b).map(|id| id.to_hex()))
            .collect()
    }

    /// A device id for a planted file: any well-formed one will do, so under one key made once.
    fn uuid(n: &str) -> String {
        static PLANTED: OnceLock<NestKey> = OnceLock::new();
        derive_device_id(n, PLANTED.get_or_init(|| NestKey::generate().expect("random"))).to_string()
    }

    /// Ruling 1 and upgrade-sync-ux #21: a Mac with no key, at a start, writes nothing to the
    /// Keychain and makes no folder in iCloud Drive, and says sync is ready; nothing leaves it.
    #[test]
    fn a_mac_with_no_key_makes_nothing_at_a_start_and_says_sync_is_ready() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets.clone(), "HW-A");
        capture(&store_a, "sha-1", "never left this Mac");
        let folder = deps_a.icloud_root.clone().expect("iCloud").join(ICLOUD_FOLDER_NAME);
        let a = SyncService::new(deps_a);
        a.start();
        let view = a.round("t1");
        assert!(secrets.load_key().expect("reads").is_none(), "a key was made at a start");
        assert!(!folder.exists(), "a Dibs Sync folder was made in iCloud Drive at a start");
        assert_eq!((view.state, view.notice_kind, view.has_key), (SyncState::Off, Some(NoticeKind::Ready), Some(false)), "{view:?}");
        assert!(view.problems.is_empty());
    }

    /// sync-security #8: a retirement planted with the live Nest's key id — which nobody without
    /// that key can make open — never lets a second Mac start a second Nest beside the first.
    #[test]
    fn a_planted_retirement_never_lets_a_second_mac_start_a_second_nest() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        let folder = a.folder().0.expect("a folder");
        let live = secrets_a.load_key().expect("reads").expect("a key").key_id();
        plant(&folder, &format!("devices/{}/retired.dibs", uuid("x")), live, true);

        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.start();
        b.round("t2");
        assert!(b.recovery_code().is_err(), "B made a key of its own beside A's live Nest");
        b.round("t3");
        assert_eq!(registry_ids(&folder), [live.to_hex()].into_iter().collect(), "a second Nest started in the folder");
    }

    /// sync-security #8: junk with the magic and another key's id, and a "retirement" forged with
    /// this Nest's own id, never stop a Mac whose own Nest is authenticated in the folder.
    #[test]
    fn junk_and_forged_files_never_stop_a_mac_whose_own_nest_is_here() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        let folder = a.folder().0.expect("a folder");
        let live = secrets_a.load_key().expect("reads").expect("a key").key_id();
        plant(&folder, &format!("devices/{}/registry.dibs", uuid("junk")), crypto::KeyId([0; 8]), false);
        plant(&folder, &format!("devices/{}/retired.dibs", uuid("forged")), live, true);
        a.start();
        let view = a.round("t2");
        assert_eq!(view.state, SyncState::Synced, "{view:?}");
        assert_eq!(view.notice, None, "{view:?}");
        assert!(view.enabled && secrets_a.load_key().expect("reads").is_some(), "the forged retirement was believed");
    }

    /// The other side of `junk_and_forged_files_never_stop_a_mac_whose_own_nest_is_here` (D8): a
    /// registry of another key that looks whole — exactly as long as its header says — is somebody's
    /// synced copy, and a Mac with no key asks for that Mac's code rather than start a second copy
    /// beside it. No test reached this since objects were padded: `plant` stopped making a
    /// plausible registry, and the junk case passed for the wrong reason beside it.
    #[test]
    fn a_plausible_registry_of_another_key_makes_a_mac_with_no_key_ask_for_its_code() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.round("t1");
        let folder = a.folder().0.expect("a folder");
        plant(&folder, &format!("devices/{}/registry.dibs", uuid("other")), crypto::KeyId([5; 8]), true);
        let refused = a.recovery_code().expect_err("a second synced copy was started beside another Mac's");
        assert!(refused.contains("recovery code shown in"), "{refused}");
        assert!(secrets.load_key().expect("reads").is_none(), "a key was made beside another Mac's copy");
    }

    /// upgrade-sync-ux #20: two Macs that each set up sync at once, each alone in a Nest of its own
    /// in one folder, are never both told to join the other: the folder's own order — the lowest key
    /// id — names the same Mac on both, and only it is told to type the other's code.
    #[test]
    fn two_macs_that_set_up_sync_at_once_are_told_the_same_one_joins_the_other() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("A set up");
        let shared = a.folder().0.expect("a folder");
        // B set up in the same moment, before iCloud brought A's files: in a folder of its own,
        // which iCloud then merges into A's.
        let (mut deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let elsewhere = home.path().join("BCloud");
        std::fs::create_dir_all(&elsewhere).expect("dirs");
        deps_b.icloud_root = Some(elsewhere.clone());
        let settings_b = deps_b.settings.clone();
        let b = SyncService::new(deps_b);
        b.start();
        b.recovery_code().expect("B set up");
        // B's own folder — its registry entry in it — copied into the shared folder.
        for entry in std::fs::read_dir(elsewhere.join(ICLOUD_FOLDER_NAME).join("devices")).expect("B's folder").flatten() {
            let into = shared.join("devices").join(entry.file_name());
            std::fs::create_dir_all(&into).expect("dirs");
            std::fs::copy(entry.path().join("registry.dibs"), into.join("registry.dibs")).expect("merged");
        }
        settings_b.set(FOLDER_KEY, serde_json::json!(shared.to_string_lossy())).expect("set");
        a.start();
        b.start();
        let (va, vb) = (a.round("t2"), b.round("t3"));
        let kinds = [va.notice_kind, vb.notice_kind];
        assert!(kinds.contains(&Some(NoticeKind::AlsoHereJoinIt)) && kinds.contains(&Some(NoticeKind::AlsoHereGiveCode)), "{kinds:?}");
        assert!(va.state != SyncState::Off && vb.state != SyncState::Off, "a hint, never a stop: {va:?} {vb:?}");
    }

    /// upgrade-sync-ux #20: iCloud's duplicate "Dibs Sync 2" is said, with what to do.
    #[test]
    fn a_second_dibs_sync_folder_made_by_icloud_is_said() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let root = deps_a.icloud_root.clone().expect("iCloud");
        std::fs::create_dir_all(root.join("Dibs Sync 2/devices")).expect("a duplicate");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        let view = a.view();
        assert_eq!(view.notice_kind, Some(NoticeKind::SecondFolder), "{view:?}");
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("“Dibs Sync 2”")), "{view:?}");
    }

    /// The final hunt's item 6: one Mac, two user accounts, one Nest — the two-Mac test plan's spare
    /// account — are two devices: each listed, each with its own folder, neither said to be another
    /// Mac "writing as this Mac".
    #[test]
    fn two_user_accounts_on_one_mac_are_two_devices_in_sync() {
        let home = tempfile::tempdir().expect("scratch");
        let (mut deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "account-a");
        deps_a.host = Arc::new(FakeHostIdentity::new("HW-ONE-MAC").with_account("uid=501:home=a"));
        capture(&store_a, "sha-a", "copied in the first account");
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("the code");
        let (mut deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "account-b");
        deps_b.host = Arc::new(FakeHostIdentity::new("HW-ONE-MAC").with_account("uid=502:home=b"));
        let b = SyncService::new(deps_b);
        b.join(&code).expect("joins");
        for t in ["t1", "t2", "t3", "t4"] {
            b.round(t);
            a.round(t);
        }
        for view in [a.view(), b.view()] {
            assert_eq!(view.devices.len(), 2, "{view:?}");
            assert!(!view.problems.iter().any(|p| matches!(p, Problem::IdentityConflict { .. })), "{view:?}");
        }
        assert!(clips::find_by_hash(&store_b, "sha-a").expect("reads").is_some(), "the first account's clip never reached the second");
    }

    /// providers.md R7 (the orchestrator's ruling 5, and the final hunt's item 1): on macOS 13 sync
    /// makes nothing — no key, no folder, no Ready — and says it needs macOS 14; Show recovery code,
    /// Join, Start a new synced copy here, A Mac was lost and the backup switch refuse the same way.
    /// On 14 the same Mac is Ready.
    #[test]
    fn on_macos_13_sync_makes_nothing_and_says_it_needs_macos_14() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets.clone(), "HW-A");
        let folder = deps_a.icloud_root.clone().expect("iCloud").join(ICLOUD_FOLDER_NAME);
        // The backup switch too: the one start that would make a key on its own.
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a).with_os_major(13);
        a.start();
        let view = a.round("t1");
        assert_eq!((view.state, view.notice_kind), (SyncState::Off, Some(NoticeKind::NeedsNewerMacos)), "{view:?}");
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("macOS 14")), "{view:?}");
        let says = |r: Result<SyncStatusView, String>| r.expect_err("refused on 13").contains("macOS 14");
        assert!(a.recovery_code().expect_err("refused on 13").contains("macOS 14"));
        let code = NestKey::generate().expect("random").expose_recovery_code().expose();
        assert!(says(a.join(&code)));
        assert!(says(a.start_here()));
        assert!(says(a.lost_mac("t2")));
        assert!(secrets.load_key().expect("reads").is_none(), "a key was made on macOS 13");
        assert!(!folder.exists(), "a sync folder was made on macOS 13");
        assert_ne!(a.check_key().notice_kind, Some(NoticeKind::Ready));

        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b).with_os_major(SYNC_NEEDS_MACOS);
        b.start();
        assert_eq!(b.round("t3").notice_kind, Some(NoticeKind::Ready));
    }

    /// Item 6 (the owner's ruling 4): the picker offers iCloud Drive first, then each cloud folder by
    /// name; checking a folder says what will happen there — who carries it, how files are put in
    /// place — and makes nothing; one no provider can carry is refused, saying why.
    #[test]
    fn the_picker_names_each_cloud_folder_and_checking_one_says_what_will_happen() {
        let home = tempfile::tempdir().expect("scratch");
        let (mut deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let icloud = home.path().join(ICLOUD_DRIVE_IN_HOME);
        std::fs::create_dir_all(&icloud).expect("an iCloud Drive");
        deps_a.icloud_root = Some(icloud);
        let storage = home.path().join("Library/CloudStorage");
        for provider in ["Dropbox", "OneDrive-contoso.com"] {
            std::fs::create_dir_all(storage.join(provider)).expect("a provider");
        }
        let a = SyncService::new(deps_a);
        let choices = a.folder_choices();
        let names: Vec<&str> = choices.iter().map(|c| c.provider.name.as_str()).collect();
        assert_eq!(names, ["iCloud Drive", "Dropbox", "OneDrive (contoso.com)"]);
        assert!(choices[0].is_default && choices[0].current && !choices[1].current);
        let dropbox = storage.join("Dropbox");
        let check = a.check_folder(&dropbox.to_string_lossy()).expect("a folder that can sync");
        assert_eq!(check.folder, dropbox.join(ICLOUD_FOLDER_NAME).to_string_lossy());
        assert_eq!(check.provider.name, "Dropbox");
        let said = check.sentences.join(" ");
        assert!(said.contains("“Dibs Sync”") && said.contains("Dropbox"), "{said}");
        assert!(said.contains("exclusive rename"), "{said}");
        assert!(!dropbox.join(ICLOUD_FOLDER_NAME).exists(), "checking made the folder");
        let nosync = home.path().join("Notes.nosync");
        std::fs::create_dir_all(&nosync).expect("a folder");
        assert!(a.check_folder(&nosync.to_string_lossy()).expect_err("refused").contains(".nosync"));
    }

    /// providers.md R1, R3: the folder's provider is named as a person would — the default is iCloud
    /// Drive; a folder chosen in `~/Library/CloudStorage/OneDrive-contoso.com` is OneDrive's.
    #[test]
    fn the_folders_provider_is_named_as_a_person_would() {
        let home = tempfile::tempdir().expect("scratch");
        let (mut deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let icloud = home.path().join(ICLOUD_DRIVE_IN_HOME);
        std::fs::create_dir_all(&icloud).expect("an iCloud Drive");
        deps_a.icloud_root = Some(icloud);
        let a = SyncService::new(deps_a);
        a.start();
        let named = |a: &SyncService| a.view().provider.map(|p| (p.kind, p.name));
        assert_eq!(named(&a), Some((super::super::providers::ProviderKind::ICloudDrive, "iCloud Drive".to_owned())));
        // Dropbox, not OneDrive: OneDrive is refused on a case-sensitive volume (R4 e), and the
        // builder's disk is one.
        let dropbox = home.path().join("Library/CloudStorage/Dropbox-Personal");
        std::fs::create_dir_all(&dropbox).expect("a Dropbox");
        a.set_folder(Some(&dropbox.to_string_lossy())).expect("chosen");
        assert_eq!(named(&a), Some((super::super::providers::ProviderKind::Dropbox, "Dropbox (Personal)".to_owned())));
        assert!(a.view().provider.and_then(|p| p.pin_hint).is_some_and(|h| h.contains("Make available offline")));
    }

    /// providers.md R17 for every provider, not iCloud Drive alone: a chosen folder — Dropbox's,
    /// Google Drive's, OneDrive's — whose provider made a second `Dibs Sync (1)` is said too.
    #[test]
    fn a_second_dibs_sync_folder_any_provider_made_is_said() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let dropbox = home.path().join("Library/CloudStorage/Dropbox");
        std::fs::create_dir_all(dropbox.join("Dibs Sync (1)/devices")).expect("a duplicate");
        let a = SyncService::new(deps_a);
        a.set_folder(Some(&dropbox.to_string_lossy())).expect("chosen");
        a.recovery_code().expect("set up");
        let view = a.view();
        assert_eq!(view.notice_kind, Some(NoticeKind::SecondFolder), "{view:?}");
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("“Dibs Sync (1)”")), "{view:?}");
    }

    /// providers.md R8: a Mac that JOINED never makes the Nest's folder: when iCloud has not brought
    /// it yet, or took it away, it waits and says so. Made there, iCloud would rename one of the two
    /// `Dibs Sync 2`, and each Mac would sync through its own.
    #[test]
    fn a_mac_that_joined_waits_for_the_folder_and_never_makes_it() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let folder = deps_a.icloud_root.clone().expect("iCloud").join(ICLOUD_FOLDER_NAME);
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("the code");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&code).expect("joins");
        b.round("2026-10-28T10:00:02Z");
        // iCloud takes the folder away on this Mac for a while.
        let away = home.path().join("away");
        std::fs::rename(&folder, &away).expect("moved away");
        b.start();
        let view = b.round("2026-10-28T10:00:03Z");
        assert!(!folder.exists(), "the Mac that joined made the sync folder itself: {view:?}");
        assert_eq!(view.notice_kind, Some(NoticeKind::Downloading), "{view:?}");
        // Brought back, it syncs.
        std::fs::rename(&away, &folder).expect("moved back");
        let view = b.round("2026-10-28T10:00:04Z");
        assert_ne!(view.state, SyncState::Off, "{view:?}");
        assert_eq!(view.devices.len(), 2, "{view:?}");
    }

    /// upgrade-sync-ux #9: a code that opens nothing in the folder — a stale one, another folder's
    /// — is refused before anything changes: this Mac stays in its sync, its files and key with it.
    #[test]
    fn a_code_that_opens_nothing_here_leaves_this_mac_in_its_own_sync() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-1", "one");
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("set up");
        let secrets_b = Arc::new(MemorySyncSecrets::new());
        let (deps_b, _store_b) = deps(home.path(), secrets_b.clone(), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&code).expect("joins");
        b.round("t2");
        let folder = a.folder().0.expect("a folder");
        let before = registry_ids(&folder);
        let stale = NestKey::generate().expect("a key").expose_recovery_code().expose();
        let why = b.join(&stale).expect_err("joined a Nest that is not in the folder");
        assert!(why.contains("opens nothing"), "{why}");
        // The right code, typed before iCloud brought the other Mac's files, reads the same way:
        // the sentence says so rather than leaving the user to doubt a code that is right.
        assert!(why.contains("iCloud may still be bringing"), "{why}");
        assert_eq!(secrets_b.load_key().expect("reads").expect("a key").key_id(), NestKey::from_recovery_code(&RecoveryCode::parse(&code).expect("a code")).key_id());
        assert_eq!(registry_ids(&folder), before);
        assert_eq!(b.round("t3").state, SyncState::Synced);
    }

    /// sync-security #5: "Erase synced data" with the folder unreachable — iCloud Drive off, while
    /// sync runs and while it is off — erases nothing and keeps the key, and says so; with the folder
    /// back it retires the Nest, and the other Mac stops.
    #[test]
    fn erasing_synced_data_with_the_folder_unreachable_keeps_the_key_until_the_retirement_is_there() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        capture(&store_a, "sha-1", "one");
        let root = deps_a.icloud_root.clone().expect("iCloud");
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("set up");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&code).expect("joins");
        b.round("t2");
        let away = home.path().join("CloudDocs-away");
        for running in [true, false] {
            a.set_enabled(running).expect("set");
            std::fs::rename(&root, &away).expect("iCloud Drive off");
            let why = a.erase_synced_data("t3").expect_err("erased with iCloud Drive off");
            assert!(why.contains("kept its sync key"), "{why}");
            assert!(secrets_a.load_key().expect("reads").is_some(), "the key went with nothing retired");
            assert!(!root.exists(), "the folder was made again under a missing iCloud Drive");
            std::fs::rename(&away, &root).expect("iCloud Drive on");
        }
        assert_eq!(a.check_key().has_key, Some(true), "Settings would not offer the erase with sync off");
        a.erase_synced_data("t4").expect("erases");
        assert!(secrets_a.load_key().expect("reads").is_none());
        assert!(retirements(&root.join(ICLOUD_FOLDER_NAME)) > 0, "no retirement statement in the folder");
        let view = b.round("t5");
        assert!(view.problems.contains(&Problem::Retired) && !view.enabled, "{view:?}");
    }

    /// The owner's ruling 2: "A Mac was lost…" retires the old code for every Mac that holds it,
    /// starts a new synced copy, and the Macs that remain sync again with the new code; nothing
    /// written after it opens under the old key, and the old code joins nothing.
    #[test]
    fn a_lost_mac_is_retired_and_the_macs_that_remain_sync_again_with_a_new_code() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        capture(&store_a, "sha-1", "before the loss");
        let a = SyncService::new(deps_a);
        a.start();
        let old_code = a.recovery_code().expect("set up");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&old_code).expect("a code"));
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        let (deps_l, _store_l) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-LOST");
        let lost = SyncService::new(deps_l);
        b.join(&old_code).expect("B joins");
        lost.join(&old_code).expect("the Mac later lost joins");
        for t in ["t1", "t2", "t3"] {
            a.round(t);
            b.round(t);
            lost.round(t);
        }

        a.lost_mac("t4").expect("started again");
        let new_code = a.recovery_code().expect("the new code");
        assert_ne!(new_code, old_code);
        let view = b.round("t5");
        assert!(view.problems.contains(&Problem::Retired) && !view.enabled, "B did not honour the retirement: {view:?}");
        assert!(b.join(&old_code).is_err(), "the old code still joins");
        b.join(&new_code).expect("B joins the new synced copy");
        let after = capture(&store_a, "sha-2", "after the loss");
        a.record(captured(&store_a, &clips::get(&store_a, &after).expect("reads").expect("a row")).expect("a clip"));
        for t in ["t6", "t7", "t8"] {
            a.round(t);
            b.round(t);
        }
        assert!(clips::find_by_hash(&store_b, "sha-2").expect("reads").is_some(), "the remaining Mac does not sync");
        assert_ne!(a.view().state, SyncState::Problem, "{:?}", a.view());
        // What the lost Mac's key opens in the folder now: nothing written after the loss.
        let folder = a.folder().0.expect("a folder");
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else if let (Ok(rel), Ok(bytes)) = (path.strip_prefix(root), std::fs::read(&path)) {
                    out.push((rel.to_string_lossy().into_owned(), bytes));
                }
            }
        }
        let mut files = Vec::new();
        walk(&folder, &folder, &mut files);
        for (name, bytes) in &files {
            if let Ok(plain) = crypto::open(&old, name, bytes) {
                assert!(!String::from_utf8_lossy(&plain).contains("after the loss"), "{name} opens under the lost Mac's key");
            }
        }
        // And the lost Mac, if it ever runs again, stops.
        assert!(lost.round("t9").problems.contains(&Problem::Retired));
    }

    /// upgrade-sync-ux #8: with the code lost — the folder holds a Nest no Mac of the user's can
    /// give a code for — a Mac can start its own synced copy beside it, and is not stopped again.
    #[test]
    fn with_the_code_lost_a_mac_can_start_a_new_synced_copy_beside_the_old_one() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("the Nest whose code is lost");
        drop(a);
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.start();
        assert!(b.recovery_code().is_err(), "the premise: B is told to join");
        let view = b.start_here().expect("starts beside");
        assert_eq!(view.has_key, Some(true));
        b.start();
        let view = b.round("t2");
        assert_eq!((view.notice.as_deref(), view.has_key), (None, Some(true)), "{view:?}");
        assert!(view.enabled && view.state != SyncState::Off, "stopped again by the Nest it chose to sync beside: {view:?}");
    }

    /// upgrade-sync-ux #18: when sync turns itself on or off — a join, an erase, a retirement
    /// read — the surfaces are told, so Settings' switch follows.
    #[test]
    fn sync_turning_itself_on_or_off_is_told_to_the_surfaces() {
        let home = tempfile::tempdir().expect("scratch");
        let heard: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        let tell = |heard: &Arc<Mutex<Vec<(String, serde_json::Value)>>>| -> SettingsChanged {
            let heard = heard.clone();
            Arc::new(move |k: &str, v: &serde_json::Value| heard.lock().expect("lock").push((k.to_owned(), v.clone())))
        };
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a).with_settings_changed(tell(&heard));
        a.start();
        let code = a.recovery_code().expect("set up");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        deps_b.settings.set(ENABLED_KEY, serde_json::json!(false)).expect("set");
        let b = SyncService::new(deps_b).with_settings_changed(tell(&heard));
        b.join(&code).expect("joins");
        assert_eq!(heard.lock().expect("lock").last(), Some(&(ENABLED_KEY.to_owned(), serde_json::json!(true))), "the join");
        heard.lock().expect("lock").clear();
        a.erase_synced_data("t2").expect("erases");
        b.round("t3");
        let told = heard.lock().expect("lock").clone();
        assert_eq!(told.iter().filter(|(k, v)| k == ENABLED_KEY && v == &serde_json::json!(false)).count(), 2, "{told:?}");
    }

    /// The backup switch on a Mac with no key makes the key at the next start — the user's explicit
    /// "keep a copy with one Mac" — except where the folder holds another Mac's synced copy, which is
    /// said as that, not as a failure to start.
    #[test]
    fn the_backup_switch_makes_the_key_and_another_macs_nest_is_said_as_such() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let a = SyncService::new(deps_a);
        a.start();
        assert!(secrets_a.load_key().expect("reads").is_some(), "the backup made no key");
        assert_eq!(a.view().has_key, Some(true));
        a.round("t1");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        deps_b.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let b = SyncService::new(deps_b);
        b.start();
        assert_eq!(b.view().notice_kind, Some(NoticeKind::AnotherMac), "{:?}", b.view());
    }

    /// A Keychain that refuses the key is said, with what to do about macOS's question.
    #[test]
    fn a_keychain_that_refuses_is_said_with_what_to_do() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets.clone(), "HW-A");
        // Set up before: a launch reads the Keychain only then (the final round's L3).
        std::fs::write(deps_a.db_path.with_file_name(NESTS_FILE), br#"{"set_up":true}"#).expect("set up before");
        let a = SyncService::new(deps_a);
        secrets.refuse_reads(true);
        a.start();
        let view = a.view();
        assert_eq!(view.notice_kind, Some(NoticeKind::Keychain), "{view:?}");
        assert!(view.notice.as_deref().is_some_and(|n| n.contains("Always Allow")), "{view:?}");
    }

    /// Nits: a folder chosen or typed is checked and placed the same way — a folder holding other
    /// files gets a Dibs Sync folder of its own inside it; an empty one, or one already a Nest, is
    /// used as it is; iCloud Drive's own is the default; a relative path is refused.
    #[test]
    fn a_folder_with_other_files_in_it_gets_a_dibs_sync_folder_of_its_own() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let root = deps_a.icloud_root.clone().expect("iCloud");
        let a = SyncService::new(deps_a);
        let dropbox = home.path().join("Dropbox");
        std::fs::create_dir_all(&dropbox).expect("dirs");
        std::fs::write(dropbox.join("taxes.pdf"), b"the user's own").expect("a file");
        let placed = a.checked_folder(&dropbox.to_string_lossy()).expect("usable");
        assert_eq!(PathBuf::from(&placed), dropbox.join(ICLOUD_FOLDER_NAME));
        // Made when sync is set up there, by the Mac that sets it up — never when it is chosen
        // (the providers re-check's #1, #2).
        assert!(!dropbox.join(ICLOUD_FOLDER_NAME).exists());
        let empty = home.path().join("USB");
        std::fs::create_dir_all(&empty).expect("dirs");
        assert_eq!(PathBuf::from(a.checked_folder(&empty.to_string_lossy()).expect("usable")), empty);
        assert_eq!(a.checked_folder(&root.to_string_lossy()).expect("usable"), "", "iCloud Drive's own folder, by hand");
        assert!(a.checked_folder("Dropbox/Notes").is_err());
        a.set_folder(Some(&dropbox.to_string_lossy())).expect("set");
        assert_eq!(a.folder().0, Some(dropbox.join(ICLOUD_FOLDER_NAME)));
    }

    // ── The FX-S2 re-check ────────────────────────────────────────────────────────────────────

    /// "Start a new synced copy here" is the way out when the code is lost: the old copy's Macs
    /// are gone and its files stay in the folder. Those files are the copy the user chose to sync
    /// beside, so they are never "Sync problem" here — not at once, and not for ever.
    #[test]
    fn a_copy_started_beside_one_whose_code_is_lost_is_not_a_sync_problem() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-a", "in the copy whose code is lost");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("the copy whose code is lost");
        a.round("t1");
        drop(a);
        let (deps_b, store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        capture(&store_b, "sha-b", "this Mac's own");
        let b = SyncService::new(deps_b);
        b.start();
        assert!(b.recovery_code().is_err(), "the premise: B is told to join");
        b.start_here().expect("starts beside");
        for t in ["t2", "t3", "t4"] {
            b.round(t);
        }
        let view = b.view();
        assert!(!view.problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })), "{view:?}");
        assert_eq!(view.state, SyncState::Synced, "{view:?}");
    }

    /// "A Mac was lost…" removes the old copy's files it can read now; a file of the lost Mac's
    /// that iCloud had not downloaded here is left, and arrives later. It is the retired copy's:
    /// never "Sync problem" for ever on the Macs that remain, though the lost Mac never syncs again.
    #[test]
    fn a_retired_copys_file_that_arrives_after_a_lost_mac_is_not_a_sync_problem() {
        let home = tempfile::tempdir().expect("scratch");
        let cloud = Arc::new(crate::sync::backend::fake::FakeCloud::new());
        let (mut deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        deps_a.icloud = cloud.clone();
        capture(&store_a, "sha-a", "from the Mac that remains");
        let a = SyncService::new(deps_a);
        a.start();
        let old_code = a.recovery_code().expect("set up");
        let (deps_l, store_l) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-LOST");
        capture(&store_l, "sha-l", "from the Mac later lost");
        let lost = SyncService::new(deps_l);
        lost.join(&old_code).expect("joins");
        for t in ["t1", "t2", "t3"] {
            lost.round(t);
            a.round(t);
        }
        // iCloud evicts the lost Mac's files here before the loss.
        let folder = a.folder().0.expect("a folder");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&old_code).expect("a code"));
        let lost_macs = folder.join("devices").join(derive_device_id("HW-LOST", &old).as_str());
        let mut evicted = 0;
        for file in std::fs::read_dir(&lost_macs).expect("the lost Mac's files").flatten() {
            cloud.evict(&file.path(), 3);
            evicted += 1;
        }
        assert!(evicted > 0, "the premise: the lost Mac wrote files");
        drop(lost);
        a.lost_mac("t4").expect("started again");
        for t in ["t5", "t6", "t7", "t8", "t9", "t10"] {
            a.round(t);
        }
        let view = a.view();
        assert!(!view.problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })), "{view:?}");
        assert_ne!(view.state, SyncState::Problem, "{view:?}");
    }

    /// A retirement read forgets the key it retired, and no other. Where the Keychain holds a
    /// different key by then — iCloud Keychain brought the new one "A Mac was lost…" made on
    /// another Mac, or the user joined the new copy in that moment — that key is the Mac's way into
    /// the new copy: deleted, it is deleted on every Mac that shares it, and remembered as
    /// "retired", it would let this Mac start a second copy beside the new one later.
    #[test]
    fn a_retirement_read_forgets_only_the_key_it_retired() {
        let home = tempfile::tempdir().expect("scratch");
        // One Keychain item for both Macs: iCloud Keychain, as `store_key` uses where it can.
        let shared = Arc::new(MemorySyncSecrets::synchronizable());
        let (deps_a, store_a) = deps(home.path(), shared.clone(), "HW-A");
        capture(&store_a, "sha-a", "one");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        let (deps_b, _store_b) = deps(home.path(), shared.clone(), "HW-B");
        let b = SyncService::new(deps_b);
        b.start();
        for t in ["t1", "t2"] {
            a.round(t);
            b.round(t);
        }
        a.lost_mac("t3").expect("started again");
        let new = shared.load_key().expect("reads").expect("the new key").key_id();
        b.round("t4");
        assert_eq!(shared.load_key().expect("reads").map(|k| k.key_id()), Some(new), "B forgot the new copy's key");
        assert!(!b.set_aside_keys().contains(&new), "B remembered the new copy as retired");
        let view = a.round("t5");
        assert_eq!(view.has_key, Some(true), "{view:?}");
    }

    /// A join the Keychain refuses changes nothing: this Mac stays in the copy it was in, with its
    /// files there, rather than leaving it for a key it could not keep.
    #[test]
    fn a_join_the_keychain_refuses_leaves_this_mac_in_its_own_sync() {
        struct RefusesStores(Arc<MemorySyncSecrets>, std::sync::atomic::AtomicBool);
        impl SyncSecrets for RefusesStores {
            fn load_key(&self) -> Result<Option<NestKey>, crate::sync::SyncError> {
                self.0.load_key()
            }
            fn store_key(&self, key: &NestKey) -> Result<KeyStorage, crate::sync::SyncError> {
                if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(crate::sync::SyncError::SecretStore("the Keychain refused the write (-25308)".into()));
                }
                self.0.store_key(key)
            }
            fn delete_key(&self) -> Result<(), crate::sync::SyncError> {
                self.0.delete_key()
            }
        }
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, _store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let code_a = a.recovery_code().expect("A's copy");
        let inner_b = Arc::new(MemorySyncSecrets::new());
        let secrets_b = Arc::new(RefusesStores(inner_b.clone(), Default::default()));
        let (mut deps_b, store_b) = deps(home.path(), inner_b.clone(), "HW-B");
        deps_b.secrets = secrets_b.clone();
        capture(&store_b, "sha-b", "B's own");
        let b = SyncService::new(deps_b);
        b.start();
        b.start_here().expect("B's copy, beside A's");
        let folder = a.folder().0.expect("a folder");
        let before = registry_ids(&folder);
        let b_id = inner_b.load_key().expect("reads").expect("a key").key_id().to_hex();
        assert!(before.contains(&b_id), "the premise: B's copy is in the folder");
        secrets_b.1.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(b.join(&code_a).is_err(), "joined with a key the Keychain refused");
        assert_eq!(registry_ids(&folder), before, "B left its copy for a key it could not keep");
        assert_ne!(b.round("t2").state, SyncState::Off);
    }

    /// Two asks for the code at once — a double click on Show recovery code, or a second press
    /// while macOS asks about the Keychain — make one key between them, and both show its code:
    /// a second key would replace the first, and the code shown first would open nothing.
    #[test]
    fn two_presses_of_show_recovery_code_at_once_make_one_key() {
        /// A Keychain whose store waits, as macOS's "allow" prompt makes it, until a second store
        /// arrives or a moment passes.
        struct Prompting {
            inner: Arc<MemorySyncSecrets>,
            stored: Mutex<Vec<crypto::KeyId>>,
            arrived: (Mutex<usize>, Condvar),
        }
        impl SyncSecrets for Prompting {
            fn load_key(&self) -> Result<Option<NestKey>, crate::sync::SyncError> {
                self.inner.load_key()
            }
            fn store_key(&self, key: &NestKey) -> Result<KeyStorage, crate::sync::SyncError> {
                lock(&self.stored).push(key.key_id());
                let mut arrived = lock(&self.arrived.0);
                *arrived += 1;
                self.arrived.1.notify_all();
                let _ = self.arrived.1.wait_timeout_while(arrived, std::time::Duration::from_millis(500), |n| *n < 2);
                self.inner.store_key(key)
            }
            fn delete_key(&self) -> Result<(), crate::sync::SyncError> {
                self.inner.delete_key()
            }
        }
        let home = tempfile::tempdir().expect("scratch");
        let inner = Arc::new(MemorySyncSecrets::new());
        let prompting = Arc::new(Prompting { inner: inner.clone(), stored: Mutex::default(), arrived: (Mutex::new(0), Condvar::new()) });
        let (mut deps_a, _store_a) = deps(home.path(), inner.clone(), "HW-A");
        deps_a.secrets = prompting.clone();
        let a = SyncService::new(deps_a);
        a.start();
        let (first, second) = std::thread::scope(|s| {
            let one = s.spawn(|| a.recovery_code());
            let two = s.spawn(|| a.recovery_code());
            (one.join().expect("a press"), two.join().expect("a press"))
        });
        let (first, second) = (first.expect("a code"), second.expect("a code"));
        assert_eq!(first, second, "two presses showed two codes");
        let kept = inner.load_key().expect("reads").expect("a key").expose_recovery_code().expose();
        assert_eq!(kept, first, "the code shown is not the key kept");
        assert_eq!(lock(&prompting.stored).len(), 1, "two keys were made");
    }

    /// How many retirement statements the folder holds: one per Mac that retired a Nest there, in its
    /// own folder.
    fn retirements(folder: &Path) -> usize {
        std::fs::read_dir(folder.join("devices")).into_iter().flatten().flatten().filter(|d| d.path().join("retired.dibs").is_file()).count()
    }

    /// The files under `devices/` — each Mac's folder and its blobs — whose header names `id`, but
    /// for the retirement statements, which must stay (`retirements` counts those).
    fn files_of_key(folder: &Path, id: crypto::KeyId) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        let mut look = |dir: &Path, prefix: &str| {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_name() == "retired.dibs" {
                    continue;
                }
                if std::fs::read(entry.path()).ok().and_then(|b| crypto::key_id_of(&b)) == Some(id) {
                    out.insert(format!("{prefix}{}", entry.file_name().to_string_lossy()));
                }
            }
        };
        for device in std::fs::read_dir(folder.join("devices")).into_iter().flatten().flatten() {
            let name = device.file_name().to_string_lossy().into_owned();
            look(&device.path(), &format!("devices/{name}/"));
            look(&device.path().join("blobs"), &format!("devices/{name}/blobs/"));
        }
        out
    }

    /// "A Mac was lost…" removes the old copy's files — the lost Mac's and the other Macs' — and
    /// nothing else: not its retirement, which every Mac holding the old code must still read, and
    /// not a file of a copy synced beside it (two-Mac plan 6c.5). That removal cannot be undone, so
    /// what it removes is pinned here.
    #[test]
    fn a_lost_mac_removes_the_old_copys_files_and_no_other_copys() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-a", "from the Mac that remains");
        let a = SyncService::new(deps_a);
        a.start();
        let old_code = a.recovery_code().expect("set up");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&old_code).expect("a code")).key_id();
        let (deps_l, store_l) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-LOST");
        capture(&store_l, "sha-l", "from the Mac later lost");
        let lost = SyncService::new(deps_l);
        lost.join(&old_code).expect("joins");
        // Someone else's copy in the same folder, beside the user's.
        let secrets_c = Arc::new(MemorySyncSecrets::new());
        let (deps_c, store_c) = deps(home.path(), secrets_c.clone(), "HW-C");
        capture(&store_c, "sha-c", "another person's");
        // With the backup on, so this copy, alone in it, writes more than its registry (the owner's
        // ruling 1: a Mac alone uploads nothing else).
        deps_c.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        let c = SyncService::new(deps_c);
        c.start();
        c.start_here().expect("a copy beside");
        let beside = secrets_c.load_key().expect("reads").expect("a key").key_id();
        for t in ["t1", "t2", "t3"] {
            a.round(t);
            lost.round(t);
            c.round(t);
        }
        let folder = a.folder().0.expect("a folder");
        let beside_files = files_of_key(&folder, beside);
        assert!(!files_of_key(&folder, old).is_empty() && beside_files.len() > 1, "the premise: both copies wrote files");
        drop(lost);
        a.lost_mac("t4").expect("started again");
        assert_eq!(files_of_key(&folder, old), Default::default(), "the old copy's files stayed");
        assert_eq!(files_of_key(&folder, beside), beside_files, "a file of the copy beside was removed");
        let retired = retirements(&folder);
        assert_eq!(retired, 1, "the retirement every Mac holding the old code must read");
    }

    /// sync-security #1's part in `owners_of` (what a keyless Mac and a start believe about the
    /// folder): a FIFO, a link to `/dev/zero` and a sparse 1 GiB file planted at registry and
    /// retirement names are never opened or read, and never change who the folder belongs to.
    #[cfg(unix)]
    #[test]
    fn owners_of_never_reads_a_fifo_a_link_or_an_oversized_file() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("set up");
        let folder = a.folder().0.expect("a folder");
        let key = secrets_a.load_key().expect("reads").expect("a key");
        let fifo = folder.join(format!("devices/{}/registry.dibs", uuid("fifo")));
        std::fs::create_dir_all(fifo.parent().expect("a parent")).expect("dirs");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().expect("mkfifo runs").success());
        let link = folder.join(format!("devices/{}/retired.dibs", uuid("link")));
        std::fs::create_dir_all(link.parent().expect("a parent")).expect("dirs");
        std::os::unix::fs::symlink("/dev/zero", &link).expect("a link");
        let sparse = folder.join(format!("devices/{}/registry.dibs", uuid("sparse")));
        std::fs::create_dir_all(sparse.parent().expect("a parent")).expect("dirs");
        let mut head = crypto::MAGIC.to_vec();
        head.extend_from_slice(&[9u8; 8]);
        std::fs::write(&sparse, &head).expect("a header");
        std::fs::OpenOptions::new().write(true).open(&sparse).expect("opens").set_len(1 << 30).expect("sparse");
        for planted in [&fifo, &link, &sparse] {
            assert!(read_small(planted).expect("reader result").is_none(), "{} was read", planted.display());
        }
        let keyless = owners_of(&folder, &PlainFolder, None, &BTreeSet::new()).expect("reads owners");
        assert_eq!((keyless.others, keyless.downloading), (vec![key.key_id()], false));
        let keyed = owners_of(&folder, &PlainFolder, Some(&key), &BTreeSet::new()).expect("reads owners");
        assert_eq!((keyed.ours, keyed.ours_retired, keyed.others), (1, false, Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn directory_enumeration_refusals_are_not_an_empty_nest() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().expect("scratch");
        let folder = home.path().join("Nest");
        let devices = folder.join(keys::DEVICES_FOLDER);
        std::fs::create_dir_all(&devices).expect("devices");
        std::fs::set_permissions(&devices, std::fs::Permissions::from_mode(0o000)).expect("refuse enumeration");

        let owners = owners_of(&folder, &PlainFolder, None, &BTreeSet::new());

        std::fs::set_permissions(&devices, std::fs::Permissions::from_mode(0o700)).expect("restore permissions");
        assert!(owners.is_err(), "setup treated a refused owner directory as an empty Nest");
    }

    #[cfg(unix)]
    #[test]
    fn a_lost_mac_sweep_reports_a_refused_directory_enumeration() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().expect("scratch");
        let folder = home.path().join("Nest");
        let devices = folder.join(keys::DEVICES_FOLDER);
        std::fs::create_dir_all(&devices).expect("devices");
        std::fs::set_permissions(&devices, std::fs::Permissions::from_mode(0o000)).expect("refuse enumeration");

        let swept = sweep_retired(&folder, &PlainFolder, crypto::KeyId([0; 8]));

        std::fs::set_permissions(&devices, std::fs::Permissions::from_mode(0o700)).expect("restore permissions");
        assert!(swept.is_err(), "lost-Mac cleanup reported a refused enumeration as success");
    }

    #[cfg(unix)]
    #[test]
    fn a_lost_mac_sweep_reports_a_delete_refusal() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().expect("scratch");
        let folder = home.path().join("Nest");
        let device = uuid("delete-refused");
        let device_dir = folder.join(keys::DEVICES_FOLDER).join(device.as_str());
        std::fs::create_dir_all(&device_dir).expect("device");
        let key = NestKey::generate().expect("key");
        let object = device_dir.join("log-000000.dibs");
        let sealed = crypto::seal(&key, "devices/test/log-000000.dibs", b"retired object").expect("sealed");
        std::fs::write(&object, sealed).expect("object");
        std::fs::set_permissions(&device_dir, std::fs::Permissions::from_mode(0o500)).expect("refuse delete");

        let swept = sweep_retired(&folder, &PlainFolder, key.key_id());

        std::fs::set_permissions(&device_dir, std::fs::Permissions::from_mode(0o700)).expect("restore permissions");
        assert!(swept.is_err(), "lost-Mac cleanup reported a refused delete as success");
        assert!(object.exists(), "the refused object unexpectedly disappeared");
    }

    /// "A Mac was lost…" removes the old copy's files in the folder and never follows a link out
    /// of it: a log name linked to a file elsewhere, and a device folder linked to a folder
    /// elsewhere, both holding a file sealed under the old key, leave those files where they are.
    #[cfg(unix)]
    #[test]
    fn a_lost_macs_sweep_never_follows_a_link_out_of_the_folder() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-a", "one");
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("set up");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&code).expect("a code"));
        let folder = a.folder().0.expect("a folder");
        let outside = home.path().join("outside");
        std::fs::create_dir_all(outside.join("dir")).expect("dirs");
        let sealed = crypto::seal(&old, "devices/x/log-000000.dibs", b"the user's own file, sealed").expect("seals");
        std::fs::write(outside.join("file.dibs"), &sealed).expect("a file");
        std::fs::write(outside.join("dir/log-000000.dibs"), &sealed).expect("a file");
        let linked_file = folder.join(format!("devices/{}", uuid("one")));
        std::fs::create_dir_all(&linked_file).expect("dirs");
        std::os::unix::fs::symlink(outside.join("file.dibs"), linked_file.join("log-000000.dibs")).expect("a link");
        std::os::unix::fs::symlink(outside.join("dir"), folder.join(format!("devices/{}", uuid("two")))).expect("a link");
        a.lost_mac("t2").expect("started again");
        assert!(outside.join("file.dibs").is_file() && outside.join("dir/log-000000.dibs").is_file(), "the sweep followed a link");
    }

    // ── The 0.4.0 integration: one set of copies set aside, and every Mac of a copy knows it ──────

    /// A segment of `old`'s copy, sealed under its key, at the lost Mac's directory there: what a
    /// lost Mac that goes on writing — a thief's Mac, or one never told — puts in the folder after
    /// "A Mac was lost…" swept the old copy's files.
    fn plant_old_segment(folder: &Path, old: &NestKey, hardware: &str, segment: u32) {
        let device = derive_device_id(hardware, old);
        let key = keys::log_key(&device, segment).expect("a key");
        let sealed = crypto::seal(old, &key, b"what the lost Mac wrote after it was lost").expect("seals");
        let path = folder.join(&key);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        std::fs::write(path, sealed).expect("planted");
    }

    fn wrong_key(view: &SyncStatusView) -> bool {
        view.problems.iter().any(|p| matches!(p, Problem::WrongKey { .. }))
    }

    /// "A Mac was lost…", and the lost Mac goes on writing under the old key: the Mac that chose it
    /// set the old copy aside, and so does a Mac that joins the new copy LATER — one that never held
    /// the old key and whose `sync-nests.json` names nothing. Its files are the retired copy's,
    /// never "a different sync key" there, for ever.
    #[test]
    fn a_mac_that_joins_after_a_mac_was_lost_is_not_shown_the_lost_macs_later_files_as_a_problem() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        capture(&store_a, "sha-a", "from the Mac that remains");
        let a = SyncService::new(deps_a);
        a.start();
        let old_code = a.recovery_code().expect("set up");
        let (deps_l, _store_l) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-LOST");
        let lost = SyncService::new(deps_l);
        lost.join(&old_code).expect("joins");
        for t in ["t1", "t2", "t3"] {
            lost.round(t);
            a.round(t);
        }
        drop(lost);
        a.lost_mac("t4").expect("started again");
        let new_code = a.recovery_code().expect("the new copy's code");
        let folder = a.folder().0.expect("a folder");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&old_code).expect("a code"));
        plant_old_segment(&folder, &old, "HW-LOST", 7);

        let (deps_d, store_d) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-D");
        capture(&store_d, "sha-d", "from the Mac that joins later");
        let d = SyncService::new(deps_d);
        d.join(&new_code).expect("joins the new copy");
        for t in ["t5", "t6", "t7", "t8"] {
            a.round(t);
            d.round(t);
        }
        plant_old_segment(&folder, &old, "HW-LOST", 8);
        for t in ["t9", "t10"] {
            a.round(t);
            d.round(t);
        }
        let (view_a, view_d) = (a.view(), d.view());
        assert!(!wrong_key(&view_a), "the Mac that chose it: {view_a:?}");
        assert!(!wrong_key(&view_d), "a Mac that joined the new copy later: {view_d:?}");
        assert_ne!(view_d.state, SyncState::Problem, "{view_d:?}");
    }

    /// "Start a new synced copy here" beside a copy whose code is lost, then a second Mac joins the
    /// new copy: the old copy's files are set aside there too, though only the first Mac chose it.
    #[test]
    fn a_mac_that_joins_a_copy_started_beside_another_is_not_shown_the_other_as_a_problem() {
        let home = tempfile::tempdir().expect("scratch");
        let (deps_a, store_a) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-A");
        // A backup, so the copy whose code is lost has its history in the folder, not only its entry.
        deps_a.settings.set(BACKUP_KEY, serde_json::json!(true)).expect("set");
        capture(&store_a, "sha-a", "in the copy whose code is lost");
        let a = SyncService::new(deps_a);
        a.start();
        a.recovery_code().expect("the copy whose code is lost");
        for t in ["t0", "t1"] {
            a.round(t);
        }
        let folder = a.folder().0.expect("a folder");
        assert!(
            std::fs::read_dir(folder.join("devices")).into_iter().flatten().flatten().any(|d| std::fs::read_dir(d.path()).is_ok_and(|mut f| f.next().is_some())),
            "the premise: the old copy has segments in the folder"
        );
        drop(a);
        let (deps_x, store_x) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-X");
        capture(&store_x, "sha-x", "this Mac's own");
        let x = SyncService::new(deps_x);
        x.start();
        x.start_here().expect("starts beside");
        let code = x.recovery_code().expect("the new copy's code");
        let (deps_d, _store_d) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-D");
        let d = SyncService::new(deps_d);
        d.join(&code).expect("joins the copy started beside");
        for t in ["t2", "t3", "t4", "t5"] {
            x.round(t);
            d.round(t);
        }
        let view = d.view();
        assert!(!wrong_key(&view), "{view:?}");
        assert_eq!(view.state, SyncState::Synced, "{view:?}");
    }

    /// "Forget that Mac" on the service: the stop for a Mac whose files have all gone ends, and
    /// sync goes on, without "Erase synced data". Anything but a Mac it stopped for is refused.
    #[test]
    fn forget_that_mac_ends_the_stop_for_a_mac_whose_files_have_all_gone() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets_a = Arc::new(MemorySyncSecrets::new());
        let (deps_a, store_a) = deps(home.path(), secrets_a.clone(), "HW-A");
        capture(&store_a, "sha-a", "one");
        let a = SyncService::new(deps_a);
        a.start();
        let code = a.recovery_code().expect("set up");
        let (deps_b, _store_b) = deps(home.path(), Arc::new(MemorySyncSecrets::new()), "HW-B");
        let b = SyncService::new(deps_b);
        b.join(&code).expect("joins");
        for t in ["t1", "t2", "t3"] {
            b.round(t);
            a.round(t);
        }
        drop(b);
        let key = secrets_a.load_key().expect("reads").expect("a key");
        let gone = derive_device_id("HW-B", &key);
        let folder = a.folder().0.expect("a folder");
        let _ = std::fs::remove_dir_all(folder.join(keys::device_prefix(&gone)));
        let _ = std::fs::remove_file(folder.join(keys::registry_key(&gone)));
        // Two minutes a round on the engine's wait clock, so the thirty-minute bound passes.
        let minutes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let turned = minutes.clone();
        lock(&a.inner).running.as_mut().expect("running").engine.set_wait_clock(Box::new(move || {
            std::time::Duration::from_secs(turned.load(Ordering::SeqCst) * 60)
        }));
        for round in 0..25 {
            minutes.fetch_add(2, Ordering::SeqCst);
            a.round(&format!("t{}", 10 + round));
        }
        let view = a.view();
        assert!(view.problems.contains(&Problem::Vanished { device: gone.to_string(), name: "HW-B".into() }), "{view:?}");
        assert!(a.forget_mac("not a device").is_err());
        let view = a.forget_mac(gone.as_str()).expect("forgets");
        assert!(!view.problems.iter().any(|p| matches!(p, Problem::Vanished { .. })), "{view:?}");
        assert_ne!(view.state, SyncState::Problem, "{view:?}");
    }

    /// "A Mac was lost…" says so in the statement it writes (FX-T's `Engine::retire_because`): the
    /// Macs that read it can tell a lost Mac from an "Erase synced data". The erase gives no reason.
    #[test]
    fn a_lost_macs_retirement_says_lost_and_an_erase_says_nothing() {
        let home = tempfile::tempdir().expect("scratch");
        let secrets = Arc::new(MemorySyncSecrets::new());
        let (deps_a, _store_a) = deps(home.path(), secrets.clone(), "HW-A");
        let a = SyncService::new(deps_a);
        a.start();
        let old_code = a.recovery_code().expect("set up");
        let old = NestKey::from_recovery_code(&RecoveryCode::parse(&old_code).expect("a code"));
        let folder = a.folder().0.expect("a folder");
        let statement = |key: &NestKey| -> Option<crate::sync::engine::Retirement> {
            let name = keys::retired_key(&derive_device_id("HW-A", key));
            let bytes = read_small(&folder.join(&name)).expect("reads retirement")?;
            serde_json::from_slice(&crypto::open(key, &name, &bytes).ok()?).ok()
        };
        a.lost_mac("t1").expect("started again");
        assert_eq!(statement(&old).and_then(|r| r.reason).as_deref(), Some("lost"));
        let new = secrets.load_key().expect("reads").expect("the new key");
        a.erase_synced_data("t2").expect("erased");
        let erased = statement(&new).expect("the erase's statement");
        assert_eq!(erased.reason, None);
    }
}
