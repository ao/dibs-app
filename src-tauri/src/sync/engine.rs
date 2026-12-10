//! The round: read what the Nest holds, stamp what this Mac did, make it durable, publish, apply.
//!
//! One [`Engine`] per Mac, owning its OWN connection to `dibs.db`. Not the store's: a round reads
//! and writes the synced folder, which on iCloud Drive can take seconds, and the store's one
//! connection sits behind a mutex the clipboard poller takes five times a second. WAL lets the two
//! connections share the file; the engine writes only `sync_*` tables, and the apply goes through
//! the app's [`LocalHistory`], which uses the store's connection for the rows.
//!
//! # THE ORDER OF A ROUND, AND WHY EACH STEP IS WHERE IT IS
//!
//! 1. **Retired?** A Nest some Mac chose "Erase synced data" on is not written to again.
//! 2. **Pull** every object not yet read to its end — this device's own included, which is how a Mac
//!    restored from a backup learns what it had already published.
//! 3. **Merge** the new records into the lattice.
//! 4. **Stamp** this Mac's queued changes, AFTER the pull: every stamp is issued above everything
//!    the Nest holds, including stamps this Mac issued before a backup restore took its counter back.
//! 5. **Commit durably**, in one transaction with `F_FULLFSYNC`: the lattice, the counter, the
//!    records and the segment number they will be published as — the ruling of 2026-10-28, "the
//!    counter is persisted durably before publishing". A crash after this re-publishes the same
//!    records under the same number (`publish` sees the same plaintext and calls it success); a
//!    crash before it re-stamps them, above everything, from the queue that is still there.
//! 6. **Publish** blobs, then segments, then this Mac's registry entry.
//! 7. **Apply** what changed to this Mac's history.
//!
//! Steps 3 to 5 fold into the lattice IN PLACE — a lattice of the whole history, which a clone per
//! record made quadratic — and only the entries they touched are written. A failure anywhere
//! between the first fold and the commit reloads the lattice from the database, which still holds
//! the last commit; what the round read is read again next round, because its resume points were
//! not committed either (`a_round_that_fails_after_its_pull_loses_nothing_it_read`).
//!
//! Step 4 waits while any of THIS Mac's own segments is still in iCloud: a Mac reinstalled, or
//! restored, with its old log evicted, cannot know what its counter already issued until it has
//! read it (`while_this_macs_own_segments_are_still_in_icloud_it_stamps_nothing`).
//!
//! # THE GIVE-UP POLICY — bounded counts, never a clock
//!
//! An object that is not whole is one of four things, and the reader tells them apart by what it
//! can count:
//!
//! * **A placeholder** (`NestError::NotDownloaded`): iCloud has not brought it down. A download is
//!   requested, every round, and nothing else is concluded. After [`Config::download_polls`]
//!   requests the status says "waiting for iCloud", which is a fact, not a verdict: the object is
//!   never given up on for being slow to download.
//! * **A late eviction** (`NestError::EvictedDuringRead`): the file became dataless after its
//!   opened-descriptor check. The macOS thread policy refuses the read with `EDEADLK`; the object is
//!   skipped for this round, the visible status says so, and no download is requested.
//! * **A concurrent in-place update** (`NestError::ChangedWhileReading`): size, mtime or ctime moved
//!   during both read attempts. No mixed bytes are used; the visible status says the object remains
//!   pending, and the next round reads it again.
//! * **Short and authentic** (`crypto::Stop::Truncated`, a record cut mid-way): a download in flight.
//!   Not read again while the folder lists it at the same length and stamp — the round counts it
//!   from the listing. Only when its length has not moved for [`Config::stall_polls`] rounds IN
//!   A ROW while the provider says it is on this Mac is it given up on — a file that is downloaded
//!   and short is not "still arriving", and its declared length, which an attacker without the
//!   secret can forge to look perpetually in flight, is not believed forever.
//! * **A chunk with all its bytes present that fails its tag**: damage or tampering. No download in
//!   flight explains it, so it gets [`Config::failure_polls`] chances — one more read, in case the
//!   provider was mid-replace — and is then given up on, with a reason.
//!
//! **NONE OF A SEGMENT IS APPLIED UNTIL IT IS WHOLE** (the 0.4.0 security review, item #3). Its
//! prefix authenticates, and until 2026-10-29 it was folded as it arrived; but a cut or a changed
//! byte needs no secret, and what it takes off may be the undoing of what it leaves — the hide of a
//! clip the segment copies. So a cut segment, and a damaged one, contribute nothing.
//!
//! A given-up object is reported (`Problem::Damaged` names it) and not read again until its length
//! or stamp changes, which is what a provider repairing it looks like. Blobs are given up on the same
//! way (item #13), and a publish of the same content replaces a cut one.
//!
//! # WHAT THE FOLDER MAY NOT DO TO A READER (items #1, #3, #4, #7)
//!
//! * **Nothing is read on trust of its size.** Every recognised object listed longer than its kind
//!   can be (`keys::ceiling`) is named and never read nor downloaded; registry entries and
//!   retirement statements are read again only when their length or stamp moves.
//! * **Nothing deleted passes for nothing written.** Each Mac's registry entry carries its HEAD
//!   (`devices::Head`): how many log segments it published, and a keyed chain over them. A reader
//!   keeps the highest head it has seen — an older copy of the file put back lowers nothing — and
//!   expects every segment it counts; one missing is waited for like a file iCloud has not brought
//!   ([`Config::download_polls`] rounds, the clips only that Mac copied held back), then named. A
//!   recomputed chain that is not the head's means a segment was replaced under its own number:
//!   that Mac's segments are read again, once, then it is said. A retirement statement seen and
//!   then removed before it could be read is said too — and one at the name of a Mac this one knows
//!   in its Nest STOPS the round at once, with no wait and no "Forget that Mac": seen, it was no file
//!   on its way (the re-check of the 0.4.0 integration). And a Mac this one has seen whose files are
//!   ALL gone — no registry entry, no segment, no retirement statement, no word that it left — is
//!   what an "Erase synced data" looks like with its statement taken away: from the first round it
//!   is seen, this Mac sends nothing (it still reads and applies), and after the same bounded wait
//!   the round STOPS and says so, rather than publish on into a Nest the user may have retired. A
//!   file at one of its names that does not open under the secret is none of
//!   those (junk there needs no secret). What this cannot tell from a Mac that is merely offline:
//!   a copy of its old files put back, and anything written by a holder of the secret.
//! * **A Mac that left keeps a floor.** "Join another Mac" removes this Mac's segments from the Nest
//!   it leaves and leaves its registry entry as `left`, past every number it used and at the
//!   counter it reached; joining again — over a fresh database, as a rejoin has — starts above both
//!   ([`Engine::remove_own_objects`]).
//! * **A folder renamed by case is never silently passed over** (`keys::recognise_folded`).
//! * **A Nest the service set aside is passed over without a word**: segments sealed under a key id
//!   in [`Config::set_aside_keys`] — a retired Nest, or the one the user started beside — or one
//!   another Mac of this Nest tells it set aside (`devices::Tells`, so a Mac that joins later sets
//!   aside what it never held the key to) are not counted as another key's, and no segment under
//!   another key is read past its header, or again while it does not change. But never one at a number a head of THIS Nest counts: a Mac's
//!   directory is named by this Nest's secret, so nothing under another key belongs there, and a
//!   header naming a set-aside key (public, in every one of that Nest's files) is no way to make a
//!   segment vanish — it is missing, and said, as a deleted one is.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::apply::{self, LocalHistory};
use super::backend::{Nest, NestError, NestObject};
use super::codec::{self, ClipContent, FlavorBody};
use super::crypto::{self, CryptoError, NestKey};
use super::devices::{self, DeviceEntry, Forgotten, Head, Tells};
use super::keys::{self, Series, Shape};
use super::intake::{self, QueueCache};
use super::local::{self, BlobSource, Clock, LocalChange, PendingBlob, Policy, Refusal};
use super::merge::{accumulate, join_into, resolve, MergeNote, MergeState, Record, RecordId, ResolvedState};
use super::persist::{LatticeKeys, ObjectState, PersistError, SyncDb};
use super::prune;
use super::publish::{self, Published};
use super::record::{self, Write1};
use super::{DeviceUuid, SyncError};

/// The format this build writes, as the registry reports it.
pub const NEST_FORMAT: u16 = 1;

/// How the engine behaves. Every number is a count of rounds or records — but one: how long a file
/// another Mac counted as published may be missing before it is named, or before a Mac whose files
/// have all gone stops the round ([`Config::missing_wait`]), which is a duration on the engine's
/// wait clock with a count of rounds as its floor.
#[derive(Debug, Clone)]
pub struct Config {
    pub device: DeviceUuid,
    /// The user's name for this Mac, defaulting to its computer name.
    pub device_name: String,
    pub app_version: String,
    pub policy: Policy,
    /// Records per segment before the next one is started.
    pub segment_records: usize,
    /// Rounds a downloaded object may stay short with its length unchanged before it is damage.
    pub stall_polls: u32,
    /// Rounds a fully-present object may fail authentication before it is damage.
    pub failure_polls: u32,
    /// Download requests for one placeholder before the status says "waiting for iCloud". Also the
    /// fewest rounds a missing file is waited for ([`Config::missing_wait`]).
    pub download_polls: u32,
    /// How long, on the engine's WAIT CLOCK ([`Engine::set_wait_clock`]), a segment another Mac's
    /// head counts may be missing before it is named, and a Mac whose files have all gone before
    /// the round stops — and never fewer than [`Config::download_polls`] rounds. A duration, not
    /// rounds alone: the service runs a round for every change, so twenty rounds can pass in a
    /// minute of copying while iCloud has not yet brought a registry entry's segment.
    pub missing_wait: std::time::Duration,
    /// Blobs fetched per round, so one round over a thousand screenshots does not stall the next.
    pub blobs_per_round: usize,
    /// Publish this Mac's registry entry every this many rounds (and on the first).
    pub registry_every: u32,
    /// Queued changes stamped per round, so a first sync of a large history is many short rounds
    /// rather than one long one.
    pub intents_per_round: usize,
    /// Rounds a blob may fail to publish before it is dropped: the record says the flavour exists
    /// and the other Macs show the clip without it.
    pub blob_attempts: u32,
    /// Key ids of the synced copies this Mac knows are not the one it syncs, and sets aside without
    /// a word: retired (here, or by a retirement statement it read) and the ones the user chose to
    /// sync beside with "Start a new synced copy here" — the service keeps them in `sync-nests.json`
    /// (`service::Nests`). A segment sealed under one is that copy's, never "a different sync key"
    /// ([`Problem::WrongKey`]) — which, for a copy whose Macs are gone, would be a problem for ever —
    /// and is not read again while it does not change. Never one at a number a head of THIS Nest
    /// counts: a Mac's directory is named by this Nest's secret, so that one is missing, and said.
    pub set_aside_keys: BTreeSet<crypto::KeyId>,
}

impl Config {
    pub fn new(device: DeviceUuid, device_name: &str, app_version: &str) -> Self {
        Self {
            device,
            device_name: device_name.to_owned(),
            app_version: app_version.to_owned(),
            policy: Policy {
                exclude_apps: BTreeSet::new(),
                synced_settings: Policy::chosen_settings(local::DEFAULT_SYNCED_SETTINGS.iter().map(|s| (*s).to_owned())),
                max_blob_bytes: 10 * 1024 * 1024,
            },
            segment_records: 512,
            stall_polls: 6,
            failure_polls: 2,
            download_polls: 20,
            missing_wait: std::time::Duration::from_secs(30 * 60),
            blobs_per_round: 32,
            registry_every: 60,
            intents_per_round: 2000,
            blob_attempts: 8,
            set_aside_keys: BTreeSet::new(),
        }
    }
}

/// The footer's four words, and Off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum SyncState {
    Off,
    Synced,
    Syncing,
    Paused,
    Problem,
}

/// Why sync is paused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", tag = "reason")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncPauseReason")]
pub enum PauseReason {
    /// The user paused it in Settings › Sync.
    User,
    /// Capture is paused ("Pause capturing"), and so is sync, so a pause means one thing.
    CapturePaused,
}

/// Something the user can act on, by name. Each renders as one sentence and one remedy in the UI;
/// none of the remedies is "turn sync off" (`DIBS-M71` criterion 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncProblem")]
pub enum Problem {
    /// The folder is gone or unreadable: a disconnected drive, iCloud Drive turned off.
    FolderMissing { why: String },
    /// Objects sealed with a different key: another Nest's, or this one before the user started
    /// over on another Mac. The remedy is that Mac's recovery code.
    WrongKey { objects: usize },
    /// The disk holding the folder is full. Nothing half-written was left.
    DiskFull,
    /// Another Mac is publishing as this one: a cloned disk or a Migration Assistant copy.
    IdentityConflict { key: String },
    /// An object given up on, and why.
    Damaged { key: String, why: String },
    /// Objects iCloud has not downloaded after many requests.
    WaitingForICloud { objects: usize },
    /// Objects evicted after their final descriptor check. The thread policy skipped them without
    /// downloading; the next round looks again.
    EvictedDuringRead { objects: usize },
    /// Objects written by a newer version of Dibs.
    NewerFormat { objects: usize },
    /// Changes that could not be written to this Mac's history.
    ApplyFailed { count: usize },
    /// Another Mac chose "Erase synced data": this folder is no longer synced.
    Retired,
    /// "Erase everything" on this Mac could not be queued for the other Macs, and why. No round
    /// runs until it is (`service::UnsentErase`).
    EraseNotSent { why: String },
    /// This Mac's changes — its history being seeded, a change the user made — could not be saved
    /// for the other Macs, and why: a full disk, the sync database refusing a write. Tried again
    /// each round; until then nothing is "Synced" (upgrade #6).
    NotSaved { why: String },
    /// Changes from the other Macs that wait here — a board at the most boards this Mac keeps, a
    /// name another board here still holds — and why, the first of them. NOT A FAILURE (re-check b):
    /// said as information, and alone it leaves the state what it is; tried again as things change.
    Waiting { count: usize, why: String },
    /// Every file of a Mac this one has seen has gone from the folder — no registry entry, no
    /// segment, no retirement statement, no word that it left — so this Mac stopped sending: the
    /// shape of an "Erase synced data" whose statement was taken away. `device` is its id, for
    /// "Forget that Mac" ([`Engine::forget_mac`]); `name` what it was called, when this Mac knew.
    Vanished { device: String, name: String },
    /// The provider made a second copy of one of Dibs's folders — `devices 2`, `devices (1)` — when
    /// two Macs created it at about the same time (providers.md R17). What is in it is not read, and
    /// may be a Mac's history: said, never silently passed over. `folder` is its path in the sync
    /// folder.
    DuplicateFolder { folder: String },
    /// Conflict copies the provider made of Dibs's files (providers.md R25): `log-000042 2.dibs`,
    /// `… (Ann's conflicted copy …)`, `….sync-conflict-…`, `-MacBook Pro`, `.Conflict`. Never read,
    /// never deleted. `segments` of them are copies of another Mac's sealed segments — two Macs
    /// wrote as one (a copy of this Mac's own is [`Problem::IdentityConflict`]) — and only those make
    /// it a failure: a copy of a blob or a registry entry is harmless, said as information.
    ConflictCopies { count: usize, segments: usize },
    /// Resilio Sync shows files of the folder as placeholders (Selective Sync, providers.md R22), so
    /// this Mac cannot read them. Never deleted: deleting a placeholder deletes the file everywhere.
    SelectiveSync { count: usize },
    /// A Mac this one synced with says, in its own entry, that it left this folder — it moved to
    /// another, or joined another synced copy — so it no longer syncs with this Mac (the final
    /// round's L15). Said by the service until the user says they meant it.
    LeftFolder { device: String, name: String },
    /// The service carrying the folder stopped taking this Mac's files — its storage is full, or
    /// it refused the upload — and why, in its words (the final round's L9). Said by the service.
    NotUploading { why: String },
    /// One of THIS Mac's own files could not be put in the folder, and why. Tried again each round;
    /// nothing newer of this Mac's is sent until it is there. Not [`Problem::Damaged`], whose remedy
    /// is another Mac's (the providers re-check's C6).
    NotPublished { key: String, why: String },
    /// A statement that sync was ended on this folder, seen listed, was removed before this Mac could
    /// read it. `stopped`: it was at the name of a Mac in this synced copy, so THE ROUND STOPS —
    /// nothing is stamped, published or applied until the user erases here or joins the copy that
    /// followed (C6). Otherwise another copy's, and said.
    StatementRemoved { key: String, stopped: bool },
    /// macOS will not let this Mac list the sync folder, or its `devices/` (providers.md R35): read
    /// as empty, every other Mac would look gone. `privacy`: refused by Privacy & Security (EPERM —
    /// Files & Folders, a File Provider's grant); otherwise by the folder's own permissions.
    NotPermitted { privacy: bool },
}

impl Problem {
    /// Whether this is something wrong — everything but a wait, and conflict copies of nothing
    /// that matters.
    pub fn is_failure(&self) -> bool {
        match self {
            Problem::Waiting { .. } | Problem::EvictedDuringRead { .. } => false,
            Problem::ConflictCopies { segments, .. } => *segments > 0,
            _ => true,
        }
    }
}

/// A note for the user about something the merge did, shown once.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SyncNote {
    /// An ⌥-letter this clip held went to another clip, set more recently on another Mac.
    AliasMoved { id: String, letter: String, from_hash: String, to_hash: String },
    /// "History was erased on <device>": the other Macs were told, as decided on 2026-10-28.
    HistoryErased { id: String, device_name: String, erased_at: String },
    /// Two live boards (or snippets) whose names fold to one — two Macs each had a `;sig` when one
    /// joined — and this one is shown by the suffix rule as `shown_as`, `;sig-2` (design §5.2: "a
    /// notice says so once", final-upgrade-firstrun #5). `collection` is `boards` or `snippets`.
    NameTaken { id: String, collection: String, name: String, shown_as: String },
    /// A change of this item could not be sent and stays on this Mac alone (D14): `collection` and
    /// `item` name it — a note by id, a clip by hash — and `why` says why. Until it is dismissed, or
    /// a later change of the item goes.
    NotSent { id: String, collection: String, item: String, why: String },
}

impl SyncNote {
    pub fn id(&self) -> &str {
        match self {
            SyncNote::AliasMoved { id, .. }
            | SyncNote::HistoryErased { id, .. }
            | SyncNote::NameTaken { id, .. }
            | SyncNote::NotSent { id, .. } => id,
        }
    }
}

/// One device in the Nest, as Settings › Sync lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
#[ts(rename = "SyncDevice")]
pub struct DeviceSummary {
    pub device_id: String,
    pub name: String,
    pub app_version: String,
    pub last_read_at: String,
    pub this_mac: bool,
}

/// Everything the footer and Settings › Sync show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub state: SyncState,
    pub paused: Option<PauseReason>,
    pub problems: Vec<Problem>,
    /// Records and objects still on their way, in either direction.
    pub pending: usize,
    pub devices: Vec<DeviceSummary>,
    pub notes: Vec<SyncNote>,
    /// Changes this round kept on this Mac, by reason ("hidden": 3).
    pub kept_here: BTreeMap<String, usize>,
    /// When the last round finished, in the caller's own words.
    pub last_round_at: Option<String>,
}

/// What one round did, for tests and the log.
#[derive(Debug, Clone, Default)]
pub struct RoundReport {
    pub objects_read: usize,
    pub records_folded: usize,
    pub records_stamped: usize,
    pub segments_published: Vec<u32>,
    pub blobs_published: usize,
    pub blobs_fetched: usize,
    pub applied: usize,
    pub downloads_requested: usize,
    /// Files the platform policy found evicted after the final descriptor check. No download was
    /// requested for these; each remains pending for the next round.
    pub evicted_during_read: usize,
    /// Files which changed during both attempts. Each remains pending for the next round.
    pub changed_while_reading: usize,
    pub refused: Vec<Refusal>,
    /// Queued changes left for the next round.
    pub intents_left: usize,
    /// What is queued waits to be stamped: all of it, because this Mac's own segments are still in
    /// iCloud; or a seed and what was queued after it, because another Mac's later file is.
    pub stamping_deferred: bool,
    /// Blobs sent again: one another Mac gave up on, or one this Mac found cut (step 6b).
    pub blobs_sent_again: usize,
    /// Cached content rows step 6b read to find which clip a blob is a flavour of: every clip's
    /// once a run, to build the index ([`Engine::round`]), and none after (the final hunt's D4).
    pub contents_read: usize,
    /// Records of changes that would not encode, and were not sent (D14).
    pub not_sent: usize,
}

/// What [`Engine::record`] did with a change — `intake`'s, named here too for the engine's callers.
pub use super::intake::Admission;

fn sql(e: PersistError) -> SyncError {
    match e {
        PersistError::Crypto(c) => SyncError::Crypto(c),
        PersistError::Sql(why) => SyncError::SecretStore(format!("the sync state: {why}")),
    }
}

/// A pending blob, as the durable queue stores it.
#[derive(Serialize, Deserialize)]
struct StoredBlob {
    name: String,
    inline_hex: Option<String>,
    path: Option<String>,
    /// Rounds it failed to publish.
    #[serde(default)]
    attempts: u32,
    /// The clip it is a flavour of (`local::PendingBlob::hash`).
    #[serde(default)]
    hash: Option<String>,
}

/// The engine.
pub struct Engine {
    conn: Connection,
    nest: Box<dyn Nest>,
    key: NestKey,
    cfg: Config,
    lattice: MergeState,
    rounds: u32,
    paused: Option<PauseReason>,
    /// Download requests per placeholder, this run. In memory on purpose: a restart asks again,
    /// which is what a user who restarted Dibs to "fix sync" would want.
    downloads: BTreeMap<String, u32>,
    status: SyncStatus,
    /// A round failed between its first fold and its commit: the lattice in memory is ahead of the
    /// database, and is reloaded from it before anything else reads it.
    needs_reload: bool,
    /// The apply step has work an earlier round left. True on open: the first round compares the
    /// whole view with what was applied.
    apply_pending: bool,
    /// Rounds each clip new here has waited for a later file of the Mac that copied it (step 7a),
    /// this run. In memory, as `downloads` is: the bound is per clip, and a restart starts it again.
    held_rounds: BTreeMap<String, u32>,
    /// Rounds in a row a seed has waited behind another Mac's later file (step 4), this run: the
    /// wait is bounded per seed, as a clip's hold-back is per clip (`held_rounds`).
    seed_waited: u32,
    /// Whether this Mac publishes: false, nothing is stamped or written to the Nest but this Mac's
    /// registry entry — the owner's ruling 1, a Mac alone uploads nothing (`service`). True for
    /// an engine on its own.
    publishing: bool,
    /// The apply step left boards or snippets waiting (re-check b): how many, and why the first —
    /// said every round as `Problem::Waiting`, and planned again every [`WAITS_EVERY`] rounds, not
    /// every round, when nothing else changed.
    waits: Option<(usize, String)>,
    /// Registry entries and retirement statements as last read, with the length and stamp they were
    /// read at: one that has not changed is not read again (review item #1). In memory: a restart
    /// reads each once.
    meta_seen: BTreeMap<String, MetaSeen>,
    /// Each segment's and blob's listed length and stamp at the last round it was looked at: one that
    /// has not moved is counted, not read, and a complete one that has moved has its header looked at.
    listed_before: BTreeMap<String, (u64, Option<u64>)>,
    /// Segments sealed under another key, with the length and stamp they were seen at and that key's
    /// id: not read again while they do not change.
    foreign: BTreeMap<String, (u64, Option<u64>, crypto::KeyId)>,
    /// The retirement statement this Mac read last, or wrote.
    last_retirement: Option<Retirement>,
    /// The copies the other Macs of this Nest set aside, as their entries tell
    /// (`devices::Tells::set_aside`), read again every round: set aside here too.
    told: BTreeSet<crypto::KeyId>,
    /// What this Mac's own entry last told, so a change is published at once.
    told_published: Option<Tells>,
    /// Time since this engine opened ([`Engine::set_wait_clock`]).
    wait_clock: Box<dyn Fn() -> std::time::Duration + Send>,
    /// The wait clock's reading when this engine opened, from the sync state: the clock goes on
    /// from where the last run left it.
    wait_base_ms: u64,
    /// The Macs whose files have all gone that the last round stopped for: the ones
    /// [`Engine::forget_mac`] may forget.
    vanished: BTreeSet<String>,
    /// Blobs step 6b answered — sent again, or passed over (hidden here, not held here) — with the
    /// folder's listing of each (length and stamp, `None` for not listed) as it was after: a report
    /// still standing is not answered again until the blob has changed in the folder. The outer
    /// `None` is "sent this round, not listed since". In memory: a restart answers one at most once more.
    sent_again: BTreeMap<String, Option<Listing>>,
    /// The Macs whose files have all gone that the last round waited for, sending nothing, by name
    /// — a folder tidied by hand looks like this for the whole wait ([`Engine::holding_for`]).
    holding_for: Vec<String>,
    /// The Macs whose own entry in the folder says they left it — joined another copy, or moved to
    /// another folder — by id, with the name this Mac last knew ([`Engine::left_here`]).
    left_here: BTreeMap<String, String>,
    /// Conflict copies of sealed segments, opened under the key once each (`providers::Findings::verify`).
    copy_verdicts: super::providers::CopyVerdicts,
    /// Which clip's flavour each blob name is — `(hash, uti, size)` — as this Mac's cached content
    /// names them: what step 6b looks a blob up in (the final hunt's D4). Built from every content
    /// row the first time a round has a blob to send again, and kept in step with each row a round
    /// writes after, so a folder writer who cuts a blob every round costs a lookup a round, not a
    /// read of every clip's content. An entry may be stale — the clip hidden, gone or erased since:
    /// what is sent is checked against the lattice and this Mac's history first, as before.
    blob_sources: Option<BlobSources>,
    /// A round has pulled the folder and committed what it folded since this engine opened
    /// ([`Engine::has_pulled`]).
    pulled: bool,
}

/// Blob name → the clip, type and size it is a flavour of (`Engine`'s `blob_sources`).
type BlobSources = BTreeMap<String, (String, String, u64)>;

/// What the folder lists of an object — its length and stamp — or `None` for not listed.
type Listing = Option<(u64, Option<u64>)>;

/// A registry entry or a retirement statement as last read.
#[derive(Debug, Clone)]
struct MetaSeen {
    len: u64,
    modified: Option<u64>,
    /// Its plaintext, if it opened under this Nest's secret.
    opened: Option<Vec<u8>>,
}

/// What reading a registry entry or a retirement statement came to.
enum Meta {
    Opened(Vec<u8>),
    /// An iCloud placeholder: asked for, read on a later round.
    Waiting,
    /// Not this Nest's, damaged, or unreadable.
    Other,
}

/// The `sync_state` key holding what this Mac knows of every device's segments ([`Tracked`]).
const HEADS: &str = "heads";
/// The `sync_state` key holding retirement statements seen listed and not yet read.
const RETIRED_PENDING: &str = "retired_pending";
/// The `sync_state` key holding the Macs the user confirmed are gone, as this Mac tells it
/// ([`Engine::forget_mac`], `devices::Tells::forgotten`).
const FORGOTTEN: &str = "forgotten";
/// The `sync_state` key holding the wait clock's last reading, in milliseconds
/// ([`Engine::set_wait_clock`]): a restart goes on from it, so a wait is not started again.
const WAIT_CLOCK: &str = "wait_clock_ms";
/// The `sync_state` key holding how many Macs this Mac has forgotten (`devices::Forgotten::n`).
const FORGET_COUNT: &str = "forget_count";
/// The `sync_state` key holding the blob names this Mac did not publish because another Mac's copy
/// was in the folder (step 6): sent from here if no copy is left (step 6b). Sealed
/// (`persist::SEALED_STATE`): which images this Mac holds is something about its clips.
const RELIED: &str = "relied_blobs";
/// The `sync_state` key holding the changes this Mac could not send ([`NotSent`]). Sealed
/// (`persist::SEALED_STATE`): a clip's is named by its hash.
pub const NOT_SENT: &str = "not_sent";

/// A change that would not encode (D14): the item it was of — `clips` and a hash, `notes` and an
/// id — why, and the stamp it would have had, which makes each failure a note of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NotSent {
    collection: String,
    item: String,
    why: String,
    at: u64,
}

fn load_not_sent(db: &SyncDb<'_>) -> Vec<NotSent> {
    db.state(NOT_SENT).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The item a change is of, as `(collection, id)`: what a change that cannot be sent names.
fn subject_of(change: &LocalChange) -> (String, String) {
    let item = |collection: &str, id: &str| (collection.to_owned(), id.to_owned());
    match change {
        LocalChange::Captured { clip } | LocalChange::Seeded { clip, .. } => item("clips", &clip.hash),
        LocalChange::Pinned { hash, .. }
        | LocalChange::Renamed { hash, .. }
        | LocalChange::Aliased { hash, .. }
        | LocalChange::Hidden { hash, .. }
        | LocalChange::Deleted { hash, .. }
        | LocalChange::ImportUndone { hash, .. } => item("clips", hash),
        LocalChange::ErasedEverything { .. } | LocalChange::ErasedCarried { .. } => item("history", ""),
        LocalChange::NoteSaved { id, .. } | LocalChange::NoteRemoved { id } => item(local::NOTES, id),
        LocalChange::SettingChanged { key, .. } => item(local::SETTINGS, key),
        LocalChange::BoardChanged { id, .. } | LocalChange::BoardEdited { id, .. } | LocalChange::BoardRemoved { id } => item(local::BOARDS, id),
        LocalChange::SnippetChanged { id, .. } | LocalChange::SnippetEdited { id, .. } | LocalChange::SnippetRemoved { id } => {
            item(local::SNIPPETS, id)
        }
    }
}

/// What this Mac knows of one device's log segments (review items #3 and #7): the highest head its
/// registry entry has said, and the chain over the segments this Mac has read whole.
///
/// The chain is recomputed here from the segments themselves (`NestKey::chain_step`), so a reader
/// whose recomputed chain reaches the head's end with a different value knows the segments in the
/// folder are not the ones the device published — one replaced under its own number, the reuse
/// review item #7 found — and reads that device's segments again, once, before it says so.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Tracked {
    /// The highest head seen, by [`Head::rank`]. An older copy of the registry file lowers nothing.
    head: Head,
    /// The next segment the chain waits for, and the chain through the one before it.
    next: u32,
    chain: String,
    /// Digests of segments read whole past `next`, waiting for the ones before them.
    #[serde(default)]
    pending: BTreeMap<u32, String>,
    /// Rounds in a row at which a segment the head counts was not in the folder.
    #[serde(default)]
    missing_rounds: u32,
    /// The wait clock's reading, in milliseconds, at the first of those rounds: what
    /// [`Config::missing_wait`] is measured from.
    #[serde(default)]
    missing_since: Option<u64>,
    /// The head chain this Mac re-read the device's segments for: once per head, then it says so.
    #[serde(default)]
    reset_for: Option<String>,
    /// What the device called itself in the last entry of it this Mac read: what the stop for a Mac
    /// whose files have all gone calls it ([`Problem::Vanished`]).
    #[serde(default)]
    name: String,
    /// `head.left` was set by a FORGET — this Mac's "Forget that Mac", or one another Mac told
    /// (`devices::Tells::forgotten`) — and not by the device's own word that it left: taken back
    /// the moment the device has a file in the folder again (the final hunt's D3).
    #[serde(default)]
    forgot: bool,
    /// The forgets of this device, `(by, n)`, this Mac has seen told while the device had a file in
    /// the folder: each was about a disappearance that ended, and is never honoured again
    /// (`devices::Forgotten`). At most [`devices::MAX_TOLD`], the newest kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    spent: Vec<(String, u32)>,
}

impl Tracked {
    /// Take a higher head. A device whose range now starts past where this Mac's chain is — it left
    /// and came back, or this Mac never read its first segments — is followed from the head's base.
    fn adopt(&mut self, key: &NestKey, device: &[u8; 16], head: &Head) {
        self.head = head.clone();
        if head.from > self.next {
            self.next = head.from;
            self.chain = head.base.clone();
            self.pending.retain(|k, _| *k >= head.from);
        }
        self.drain(key, device);
    }

    /// One of the device's segments was read whole.
    fn complete(&mut self, key: &NestKey, device: &[u8; 16], segment: u32, digest: &[u8; 32]) {
        if segment < self.next {
            return;
        }
        self.pending.insert(segment, hex::encode(digest));
        self.drain(key, device);
    }

    fn drain(&mut self, key: &NestKey, device: &[u8; 16]) {
        while let Some(digest) = self.pending.remove(&self.next) {
            let step = key.chain_step(device, &devices::chain_bytes(&self.chain), self.next, &devices::chain_bytes(&digest));
            self.chain = hex::encode(step);
            self.next += 1;
        }
    }

    /// The head this Mac publishes for itself: the segments it has chained, or — if a segment of
    /// its own is missing and its chain stopped short — what it published before, never less.
    fn own_head(&self, lamport: u64) -> Head {
        let (count, chain) = if self.next >= self.head.end() {
            (self.next.saturating_sub(self.head.from), self.chain.clone())
        } else {
            (self.head.count, self.head.chain.clone())
        };
        Head { lamport, from: self.head.from, base: self.head.base.clone(), count, chain, left: false }
    }
}

fn load_heads(db: &SyncDb<'_>) -> BTreeMap<String, Tracked> {
    db.state(HEADS).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn load_forgotten(db: &SyncDb<'_>) -> Vec<Forgotten> {
    db.state(FORGOTTEN).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn load_set(db: &SyncDb<'_>, key: &str) -> BTreeSet<String> {
    db.state(key).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Whether `key` is the retirement statement of a Mac this one knows in its Nest (`heads`): its
/// name is that Mac's id, which only this Nest's secret makes, so it is this Nest's retirement and
/// no other copy's.
fn statement_of_a_mac_here(key: &str, heads: &BTreeMap<String, Tracked>) -> bool {
    matches!(keys::recognise(key), Some(Shape::Retired { device }) if heads.contains_key(device.as_str()))
}

/// The topmost directory of `key` whose name is not Dibs's lowercase one, for a key the case-folded
/// recogniser accepted: the folder a person or a sync client renamed (review item #4).
fn miscased_dir(key: &str) -> Option<String> {
    let parts: Vec<&str> = key.split('/').collect();
    let dirs = &parts[..parts.len().saturating_sub(1)];
    let at = dirs.iter().position(|p| p.to_ascii_lowercase() != *p)?;
    Some(dirs[..=at].join("/"))
}

/// How often, in rounds, the apply step tries again what only waits — a board at the cap, a name
/// another board here still holds — when nothing else has changed: a wait is not a failure, and the
/// whole history is not planned again every round for one.
pub const WAITS_EVERY: u32 = 10;

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine").field("device", &self.cfg.device).field("status", &self.status.state).finish()
    }
}

impl Engine {
    /// Open the engine over `conn` (whose `sync_*` tables exist), the Nest, and the Nest's secret.
    ///
    /// Rows sealed for a different secret are forgotten — they belong to a Nest this Mac no longer
    /// holds the key to, and nobody can read them. A lattice with unreadable rows is rebuilt from the
    /// Nest by forgetting every resume point.
    pub fn open(conn: Connection, nest: Box<dyn Nest>, key: NestKey, mut cfg: Config) -> Result<Self, SyncError> {
        // A Nest's own key is never set aside in it, whatever a list says.
        cfg.set_aside_keys.remove(&key.key_id());
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        // What a prune deletes — an erased clip's cached content, its text in the lattice — is
        // overwritten in the file, as the store's own connection does for an erase
        // (`store::Store::open`), not left in a free page; the WAL is emptied after (`round`).
        let _ = conn.pragma_update(None, "secure_delete", true);
        let lattice = {
            let db = SyncDb::new(&conn, key.at_rest());
            match db.key_id().map_err(sql)? {
                Some(id) if id != key.key_id().to_hex() => db.forget_everything().map_err(sql)?,
                _ => {}
            }
            db.set_key_id(key.key_id()).map_err(sql)?;
            let loaded = db.load_lattice().map_err(sql)?;
            if loaded.unreadable > 0 {
                db.reset_objects().map_err(sql)?;
            }
            let mut state = loaded.state;
            // Once per stored state: a lattice committed before rounds pruned what they left dead
            // is pruned whole here, its dead content and queued blobs with it (`sync::prune`).
            if db.state("pruned").map_err(sql)?.as_deref() != Some(PRUNED_AT) {
                let changed = prune::prune(&mut state);
                let dead: BTreeSet<String> =
                    state.hashes.iter().filter(|(_, slot)| prune::is_dead(slot)).map(|(h, _)| h.clone()).collect();
                let mut touched = LatticeKeys::default();
                for hash in &changed {
                    touched.add_hash(hash);
                }
                let lattice = &state;
                db.durably(|db| {
                    db.save_entries(lattice, &touched)?;
                    let doomed = forget_dead_content(db, &dead, &[])?;
                    if !doomed.is_empty() {
                        let mut queued = pending_blobs(db);
                        queued.retain(|b| !doomed.contains(&b.name));
                        db.set_state("pending_blobs", &serde_json::to_string(&queued).unwrap_or_default())?;
                    }
                    db.set_state("pruned", PRUNED_AT)
                })
                .map_err(sql)?;
                if !changed.is_empty() || !dead.is_empty() {
                    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
                }
            }
            // A quit whose erase on this Mac alone could not reach the engine in time left this
            // for the next start (`SyncService::forget_here_on_quit`): done before any round.
            if db.state(FORGET_HERE_PENDING).map_err(sql)?.as_deref() == Some("1") {
                forget_here_in(&db, &mut state).map_err(sql)?;
                db.set_state(FORGET_HERE_PENDING, "0").map_err(sql)?;
                let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            }
            state
        };
        let wait_base_ms = SyncDb::new(&conn, key.at_rest()).state(WAIT_CLOCK).map_err(sql)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        let status = SyncStatus {
            state: SyncState::Syncing,
            paused: None,
            problems: Vec::new(),
            pending: 0,
            devices: Vec::new(),
            notes: Vec::new(),
            kept_here: BTreeMap::new(),
            last_round_at: None,
        };
        Ok(Self {
            conn,
            nest,
            key,
            cfg,
            lattice,
            rounds: 0,
            paused: None,
            downloads: BTreeMap::new(),
            status,
            needs_reload: false,
            apply_pending: true,
            held_rounds: BTreeMap::new(),
            seed_waited: 0,
            publishing: true,
            waits: None,
            meta_seen: BTreeMap::new(),
            listed_before: BTreeMap::new(),
            foreign: BTreeMap::new(),
            last_retirement: None,
            told: BTreeSet::new(),
            told_published: None,
            wait_clock: {
                let opened = std::time::Instant::now();
                Box::new(move || opened.elapsed())
            },
            wait_base_ms,
            vanished: BTreeSet::new(),
            sent_again: BTreeMap::new(),
            holding_for: Vec::new(),
            left_here: BTreeMap::new(),
            copy_verdicts: Default::default(),
            blob_sources: None,
            pulled: false,
        })
    }

    fn db(&self) -> SyncDb<'_> {
        SyncDb::new(&self.conn, self.key.at_rest())
    }

    /// The lattice as this engine holds it.
    pub fn lattice(&self) -> &MergeState {
        &self.lattice
    }

    /// The lattice as this Mac's database holds it — what a restart would load. Equal to
    /// [`Engine::lattice`] after every round; the tests assert so after each one.
    pub fn stored_lattice(&self) -> Result<MergeState, SyncError> {
        Ok(self.db().load_lattice().map_err(sql)?.state)
    }

    /// The resolved view.
    pub fn view(&self) -> ResolvedState {
        resolve(&self.lattice)
    }

    pub fn status(&self) -> &SyncStatus {
        &self.status
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Every copy this Mac sets aside: the service's ([`Config::set_aside_keys`], from
    /// `sync-nests.json`) and the ones the other Macs of this Nest tell (`devices::Tells`).
    pub fn set_aside_keys(&self) -> BTreeSet<crypto::KeyId> {
        let own = self.key.key_id();
        self.cfg.set_aside_keys.iter().chain(self.told.iter()).copied().filter(|id| *id != own).collect()
    }

    /// Whether a round has pulled the folder and committed what it folded since this engine opened:
    /// until one has, the lattice is what this Mac last knew, and what another Mac did meanwhile —
    /// while sync was off here — is not in it (the reconcile's Items phase waits for it, the final
    /// re-check #9).
    pub fn has_pulled(&self) -> bool {
        self.pulled
    }

    /// The copies the other Macs of this Nest set aside, as their entries told this round: what the
    /// service keeps in `sync-nests.json` too, so the one set is the same everywhere it is read.
    pub fn told_set_aside(&self) -> &BTreeSet<crypto::KeyId> {
        &self.told
    }

    /// The set-aside copies this Mac's entry tells, at most [`devices::MAX_TOLD`] of `set_aside`
    /// (the final hunt's D2). Chosen by what a Mac joining later needs, never by key id: thirty-two
    /// ids smaller than a real one — told by a Mac of this Nest, and so set aside here too — pushed
    /// the real one out of every entry, and a Mac that joined later called that copy's files still
    /// in the folder "a different sync key". So first the copies whose files are in the folder now
    /// (`in_folder`, this round's), then the ones this Mac set aside on its own word (retired here,
    /// chosen to sync beside), then the rest; sorted, so the entry changes only when the choice does.
    fn set_aside_to_tell(&self, set_aside: &BTreeSet<crypto::KeyId>, in_folder: &[crypto::KeyId]) -> Vec<String> {
        let mut chosen: Vec<crypto::KeyId> = Vec::new();
        let own_word = self.cfg.set_aside_keys.iter().filter(|id| !self.told.contains(id));
        for id in in_folder.iter().chain(own_word).chain(set_aside.iter()) {
            if chosen.len() >= devices::MAX_TOLD {
                break;
            }
            if set_aside.contains(id) && !chosen.contains(id) {
                chosen.push(*id);
            }
        }
        chosen.sort();
        chosen.iter().map(|id| id.to_hex()).collect()
    }

    /// The engine's WAIT CLOCK: how much time has passed since the engine opened. The default is
    /// the process's monotonic clock — which stops while the Mac sleeps, when iCloud brings nothing
    /// either — and a test sets its own. Its reading is kept with the sync state each round and the
    /// next run goes on from it, so it never goes back, and a wall clock set back or forward moves
    /// no wait.
    pub fn set_wait_clock(&mut self, clock: Box<dyn Fn() -> std::time::Duration + Send>) {
        self.wait_clock = clock;
    }

    /// The wait clock's reading now, in milliseconds: never less than the last one kept.
    fn wait_now(&self, kept: u64) -> u64 {
        let elapsed = u64::try_from((self.wait_clock)().as_millis()).unwrap_or(u64::MAX);
        self.wait_base_ms.saturating_add(elapsed).max(kept)
    }

    /// "Forget that Mac": the user says the Mac whose files have all gone ([`Problem::Vanished`])
    /// was theirs and is gone. This Mac stops waiting for its files, as for a Mac that left, and
    /// TELLS the others so in its registry entry, sealed under the Nest's secret
    /// (`devices::Tells::forgotten`), at the head it last saw of it — published at the next round,
    /// which the stop no longer stops. A Mac that reads it does the same. The way out of the stop
    /// that is not "Erase synced data", the end of the Nest.
    ///
    /// `Ok(false)`, and nothing changed, for a Mac the last round did not stop for: one whose files
    /// are here is never forgotten. And never while a retirement statement of this Nest was seen
    /// and not read ([`Engine::retirement_seen`]): what the confirmation advises against — forgetting
    /// the Mac that chose "Erase synced data" — is then refused, not left to the user's reading.
    pub fn forget_mac(&mut self, device: &DeviceUuid) -> Result<bool, SyncError> {
        if self.retirement_seen() || !self.vanished.remove(device.as_str()) {
            return Ok(false);
        }
        let db = self.db();
        let mut heads = load_heads(&db);
        let tracked = heads.entry(device.as_str().to_owned()).or_default();
        let rank = tracked.head.rank();
        tracked.head.left = true;
        tracked.forgot = true;
        tracked.missing_rounds = 0;
        tracked.missing_since = None;
        // Which of this Mac's forgets it is: a Mac forgotten, back and gone again at the same rank
        // is forgotten anew, and the other Macs must not take it for the forget they saw spent.
        let n = db.state(FORGET_COUNT).map_err(sql)?.and_then(|s| s.parse::<u32>().ok()).unwrap_or(0).saturating_add(1);
        db.set_state(FORGET_COUNT, &n.to_string()).map_err(sql)?;
        let mut forgotten = load_forgotten(&db);
        forgotten.retain(|f| f.device_id != device.as_str());
        forgotten.push(Forgotten { device_id: device.as_str().to_owned(), rank, n });
        let over = forgotten.len().saturating_sub(devices::MAX_TOLD);
        forgotten.drain(..over);
        db.set_state(HEADS, &serde_json::to_string(&heads).unwrap_or_default()).map_err(sql)?;
        db.set_state(FORGOTTEN, &serde_json::to_string(&forgotten).unwrap_or_default()).map_err(sql)?;
        self.status.problems.retain(|p| !matches!(p, Problem::Vanished { device: d, .. } if d == device.as_str()));
        Ok(true)
    }

    /// Whether this Mac saw a retirement statement of its Nest — at the name of a Mac it knows in it —
    /// listed, and has not read it: still on its way, or removed before it came. "Forget that Mac"
    /// is refused while it has ([`Engine::forget_mac`]); a removed one stops the round.
    pub fn retirement_seen(&self) -> bool {
        let db = self.db();
        let heads = load_heads(&db);
        load_set(&db, RETIRED_PENDING).iter().any(|key| statement_of_a_mac_here(key, &heads))
    }

    /// Publish or not: off, a round still reads the Nest, applies what it brings and publishes this
    /// Mac's registry entry — so a second Mac finds this Nest and asks for its code — and stamps and
    /// publishes nothing else (`publishing`).
    pub fn set_publishing(&mut self, publishing: bool) {
        self.publishing = publishing;
    }

    /// Pause or resume. A paused engine does no I/O at all and says so.
    pub fn set_paused(&mut self, reason: Option<PauseReason>) {
        self.paused = reason.clone();
        self.status.paused = reason;
        if self.status.paused.is_some() {
            self.status.state = SyncState::Paused;
        }
    }

    /// Queue a local change, or say why it stays on this Mac. Durable before it returns: a change
    /// queued and then lost to a crash would be a pin, a name or a delete the other Macs never hear
    /// of.
    pub fn record(&self, change: &LocalChange) -> Result<Admission, SyncError> {
        intake::queue(&self.db(), &self.cfg.policy, &self.lattice, change, &mut QueueCache::default())
    }

    /// Queue many changes in one transaction.
    pub fn record_many(&self, changes: &[LocalChange]) -> Result<Vec<Admission>, SyncError> {
        intake::queue_many(&self.db(), &self.cfg.policy, &self.lattice, changes, None)
    }

    /// Whether this Mac's history has been seeded into this Nest — false until [`Engine::seed`]
    /// commits, so a seed a crash cut short is done again at the next start.
    pub fn seeded(&self) -> Result<bool, SyncError> {
        Ok(self.db().state("seeded").map_err(sql)?.as_deref() == Some(self.key.key_id().to_hex().as_str()))
    }

    /// Queue this Mac's history for the Nest and record that it was, in one transaction.
    pub fn seed(&self, changes: &[LocalChange]) -> Result<Vec<Admission>, SyncError> {
        let id = self.key.key_id().to_hex();
        intake::queue_many(&self.db(), &self.cfg.policy, &self.lattice, changes, Some(("seeded", &id)))
    }

    /// Read every object in the Nest from the start next round: the Nest is in another folder now.
    /// The lattice is kept — every record is folded again, which changes nothing it already holds.
    ///
    /// What the OLD folder's files led this Mac to expect goes too (the re-check of FX-T): the head
    /// of every other Mac, and the retirement statements it saw arriving there. Kept, they were
    /// expectations of files the new folder never held — the Mac that moved first stopped sending,
    /// every file of a Mac that had not moved yet being "gone", and each then named the segments
    /// left behind as missing. This Mac's own head goes on from where its chain is, so it counts
    /// what it publishes from here and re-uses no number: the floor is kept.
    pub fn forget_resume_points(&mut self) -> Result<(), SyncError> {
        self.downloads.clear();
        self.meta_seen.clear();
        self.listed_before.clear();
        self.foreign.clear();
        let db = self.db();
        db.reset_objects().map_err(sql)?;
        let own = load_heads(&db).remove(self.cfg.device.as_str()).unwrap_or_default();
        // A chain that has not started (nothing published since heads were kept) starts at the
        // floor, the first number this Mac will publish.
        let (from, base) = if own.next > 0 { (own.next, own.chain) } else { (db.next_segment_floor().map_err(sql)?, String::new()) };
        let fresh = Tracked { head: Head { from, base: base.clone(), ..Head::default() }, next: from, chain: base, ..Tracked::default() };
        let heads: BTreeMap<String, Tracked> = [(self.cfg.device.as_str().to_owned(), fresh)].into_iter().collect();
        db.set_state(HEADS, &serde_json::to_string(&heads).unwrap_or_default()).map_err(sql)?;
        db.set_state(RETIRED_PENDING, "[]").map_err(sql)
    }

    /// Note the folder this engine syncs through, and say whether it is another one than last time
    /// — `false` the first time. Kept with the sync state, so a folder changed while Dibs was
    /// not running is seen too.
    pub fn note_folder(&self, folder: &str) -> Result<bool, SyncError> {
        let db = self.db();
        let before = db.state("folder").map_err(sql)?;
        db.set_state("folder", folder).map_err(sql)?;
        Ok(before.is_some_and(|b| b != folder))
    }

    /// Dismiss a note the user has read.
    pub fn dismiss_note(&mut self, id: &str) -> Result<(), SyncError> {
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        let mut dismissed = dismissed_notes(&db);
        dismissed.insert(id.to_owned());
        db.set_state("notes_dismissed", &serde_json::to_string(&dismissed).unwrap_or_default()).map_err(sql)?;
        self.status.notes.retain(|n| n.id() != id);
        Ok(())
    }

    /// One round. `now` is the caller's wall clock as an ISO 8601 string, used only for what the
    /// registry and the notices SAY — no decision here reads it.
    pub fn round(&mut self, local: &mut dyn LocalHistory, now: &str) -> Result<RoundReport, SyncError> {
        let mut report = RoundReport::default();
        if self.paused.is_some() {
            self.status.state = SyncState::Paused;
            return Ok(report);
        }
        if self.needs_reload {
            self.lattice = self.db().load_lattice().map_err(sql)?.state;
            self.needs_reload = false;
        }
        self.rounds += 1;
        let mut problems: Vec<Problem> = Vec::new();
        // "Forget that Mac" is for a Mac THIS round stops for, and no other (`Engine::forget_mac`):
        // a round that ends before it decides — the folder gone, the Nest retired — stops for none.
        self.vanished.clear();
        self.holding_for.clear();

        // 1-2. List and pull.
        let listing = match self.nest.list("") {
            Ok(listing) => listing,
            Err(NestError::NotPermitted { privacy }) => {
                self.status.problems = vec![Problem::NotPermitted { privacy }];
                self.status.state = SyncState::Problem;
                return Ok(report);
            }
            // Its own words, not the backend's (P6): "it could not be listed (…)".
            Err(NestError::RootUnusable { why }) => {
                self.status.problems = vec![Problem::FolderMissing { why }];
                self.status.state = SyncState::Problem;
                return Ok(report);
            }
            Err(e) => {
                self.status.problems = vec![Problem::FolderMissing { why: e.to_string() }];
                self.status.state = SyncState::Problem;
                return Ok(report);
            }
        };
        // Every object once, with what the folder says of it: its length is how a reader decides
        // whether to read it at all (review item #1).
        let listed: BTreeMap<String, NestObject> = listing.into_iter().map(|o| (o.key.clone(), o)).collect();
        let keys: BTreeSet<String> = listed.keys().cloned().collect();
        // Every listed copy of each blob, by name: each Mac publishes its own, under its own
        // `devices/<uuid>/blobs/` (providers.md R15), so one name can be listed under several Macs.
        let mut blob_copies: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for key in &keys {
            if let Some(Shape::Blob { name, .. }) = keys::recognise(key) {
                blob_copies.entry(name).or_default().push(key.clone());
            }
        }
        let mut new_records: Vec<(RecordId, Record)> = Vec::new();
        let mut contents: Vec<(String, ClipContent)> = Vec::new();
        let mut objects: Vec<(String, ObjectState)> = Vec::new();
        let mut registry_files: Vec<(String, Vec<u8>)> = Vec::new();
        let (mut newer, mut waiting) = (0usize, 0usize);
        // The key ids of the segments here sealed under another key: which of them are "a different
        // sync key" is decided once the registry has said what this Nest's Macs set aside.
        let mut other_keys: Vec<crypto::KeyId> = Vec::new();
        let mut retired = false;
        let mut in_flight = 0usize;
        // One of this Mac's own segments not yet on this Mac: see step 4.
        let mut own_unread = false;
        // Per other Mac: the segments read (or read before), and those still in iCloud and not yet
        // given up on — for the hold-back in step 7.
        let mut read_from: BTreeMap<String, u32> = BTreeMap::new();
        let mut awaited_from: BTreeMap<String, u32> = BTreeMap::new();
        // Per device: the log segments listed, the ones skipped as read before, and the digests of
        // the ones read whole this round — for the heads below.
        let mut listed_logs: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut skipped_complete: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut completed: Vec<(DeviceUuid, u32, [u8; 32])> = Vec::new();
        // This Mac's own registry entry is listed and not on this Mac yet: what it says — the floor
        // a rejoining Mac must stay above — is not known, so nothing is stamped or published over it.
        let mut own_registry_waiting = false;
        // Every device with a file in the folder that is still its own: one that opens under this
        // Nest's secret, or one on its way (an iCloud placeholder). A Mac with none has vanished
        // (below). Not merely LISTED: a file at one of its names that does not open is not one of
        // its files, and junk there — no secret needed — kept a Mac publishing into a Nest whose
        // retirement had been taken away (the re-check of FX-T).
        let mut alive: BTreeSet<String> = BTreeSet::new();
        // Per device: its log segments sealed under another key. No Mac of this Nest writes under
        // another key into its own directory — the directory's name comes from this Nest's secret —
        // so one there is not another Nest's: it is that Mac's segment, replaced, and the head that
        // counts it still expects it (the re-check of FX-T).
        let mut foreign_logs: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut retired_pending = load_set(&self.db(), RETIRED_PENDING);

        // A folder of Dibs's renamed by case on a case-sensitive volume (review item #4): its
        // objects are listed under the new name, and said, never silently passed over. (On a
        // case-insensitive volume the backend lists it under Dibs's name: it is the same folder.)
        let miscased: BTreeSet<String> =
            keys.iter().filter(|k| keys::recognise_folded(k).is_some()).filter_map(|k| miscased_dir(k)).collect();
        for dir in miscased {
            problems.push(Problem::Damaged {
                key: dir.clone(),
                why: format!(
                    "Dibs's folders are named in lower case, and this one was renamed, so nothing in it is read — rename it back to “{}”",
                    dir.to_ascii_lowercase()
                ),
            });
        }
        // A second copy of one of Dibs's folders, made by the provider (R17): what is in it is
        // listed under the copy's name and never read — and said, because it may be a Mac's history.
        let mut found = super::providers::findings(&keys, &self.cfg.device);
        found.verify(self.nest.as_ref(), &self.key, &listed, &mut self.copy_verdicts);
        problems.extend(found.problems());

        for key in &keys {
            let Some(shape) = keys::recognise(key) else { continue };
            let object = &listed[key];
            // Longer than any object of its kind: refused on the length the folder lists, never
            // read and never downloaded (review item #1). A sparse gigabyte costs one `lstat`.
            if object.len > keys::ceiling(&shape) {
                problems.push(Problem::Damaged {
                    key: key.clone(),
                    why: format!("it is {} bytes, more than a sync file of its kind can be, so it was not read", object.len),
                });
                continue;
            }
            match &shape {
                Shape::Sealed { device, series: series @ (Series::Log | Series::Snapshot), segment } => {
                    let (series, segment) = (*series, *segment);
                    if series == Series::Log {
                        listed_logs.entry(device.as_str().to_owned()).or_default().insert(segment);
                    }
                    let outcome = self.read_segment(key, device, segment, object, &mut report)?;
                    if *device == self.cfg.device && matches!(outcome, Read::Waiting { .. }) {
                        own_unread = true;
                    }
                    if series == Series::Log && matches!(outcome, Read::OtherKey(_)) {
                        foreign_logs.entry(device.as_str().to_owned()).or_default().insert(segment);
                    }
                    let its_own = match &outcome {
                        Read::Records { state, .. } => state.verdict.is_none(),
                        Read::Skip { complete } => *complete,
                        Read::Noted { .. } | Read::Waiting { .. } | Read::Newer => true,
                        _ => false,
                    };
                    if its_own {
                        alive.insert(device.as_str().to_owned());
                    }
                    if *device != self.cfg.device {
                        let id = device.as_merge_id();
                        match &outcome {
                            // Not applied yet and not given up on: in iCloud, or cut short.
                            Read::Waiting { over: false } | Read::Records { whole: false, .. } => {
                                let at = awaited_from.entry(id).or_insert(segment);
                                *at = (*at).max(segment);
                            }
                            Read::Records { .. } | Read::Skip { .. } | Read::Noted { .. } => {
                                let at = read_from.entry(id).or_insert(segment);
                                *at = (*at).min(segment);
                            }
                            _ => {}
                        }
                    }
                    match outcome {
                        Read::Records { records, content, state, whole, digest } => {
                            new_records.extend(records);
                            contents.extend(content);
                            if !whole {
                                in_flight += 1;
                            }
                            if let (Some(digest), Series::Log) = (digest, series) {
                                completed.push((device.clone(), segment, digest));
                            }
                            objects.push((key.clone(), state));
                        }
                        Read::Skip { complete } => {
                            if complete && series == Series::Log {
                                skipped_complete.entry(device.as_str().to_owned()).or_default().insert(segment);
                            }
                        }
                        Read::Noted { state } => {
                            if series == Series::Log {
                                skipped_complete.entry(device.as_str().to_owned()).or_default().insert(segment);
                            }
                            objects.push((key.clone(), state));
                        }
                        Read::Shorter => {
                            if series == Series::Log {
                                skipped_complete.entry(device.as_str().to_owned()).or_default().insert(segment);
                            }
                            problems.push(Problem::Damaged {
                                key: key.clone(),
                                why: "it is shorter in the sync folder than when this Mac read it; a Mac that joins later will not get what was cut".into(),
                            });
                        }
                        Read::Waiting { over } => {
                            in_flight += 1;
                            if over {
                                waiting += 1;
                            }
                        }
                        Read::OtherKey(id) => other_keys.push(id),
                        Read::Newer => newer += 1,
                        Read::Problem(p) => problems.push(p),
                        Read::FolderGone(why) => {
                            self.status.problems = vec![Problem::FolderMissing { why }];
                            self.status.state = SyncState::Problem;
                            return Ok(report);
                        }
                    }
                }
                Shape::Registry { device } => match self.read_meta(key, &shape, object, &mut report) {
                    Meta::Opened(plain) => {
                        alive.insert(device.as_str().to_owned());
                        registry_files.push((key.clone(), plain));
                    }
                    Meta::Waiting => {
                        alive.insert(device.as_str().to_owned());
                        own_registry_waiting |= *device == self.cfg.device;
                    }
                    Meta::Other => {}
                },
                // Only a statement that opens under this Nest's secret retires it: nobody without
                // the secret can turn sync off on the user's Macs.
                Shape::Retired { device } => match self.read_meta(key, &shape, object, &mut report) {
                    Meta::Opened(plain) => {
                        retired = true;
                        self.last_retirement = serde_json::from_slice(&plain).ok();
                    }
                    // Seen, and not read yet: remembered, so that its disappearing is said.
                    Meta::Waiting => {
                        alive.insert(device.as_str().to_owned());
                        retired_pending.insert(key.clone());
                    }
                    Meta::Other => {
                        retired_pending.remove(key);
                    }
                },
                _ => {}
            }
        }
        if retired {
            // Another Mac chose "Erase synced data". This Mac does its part — removes its own
            // objects, forgets its sync state — and stops; its local history is untouched. The
            // caller turns the setting off and forgets the secret.
            let _ = self.remove_own_segments_and_entry();
            let _ = self.remove_blobs();
            self.db().forget_everything().map_err(sql)?;
            self.lattice = MergeState::default();
            self.blob_sources = None;
            self.status.problems = vec![Problem::Retired];
            self.status.state = SyncState::Off;
            return Ok(report);
        }

        // 2b. HEADS (review items #3 and #7). What each Mac's registry entry says it published,
        // never lowered by an older copy of the file; the chain over what this Mac read of it;
        // and what that says is missing. Before the stamp, because this Mac's own entry is where a
        // Mac rejoining over a fresh database learns the floor it must stay above.
        let own_id = self.cfg.device.as_str().to_owned();
        let mut heads = load_heads(&self.db());
        let kept_clock = self.db().state(WAIT_CLOCK).map_err(sql)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        let wait_now = self.wait_now(kept_clock);
        let missing_wait = u64::try_from(self.cfg.missing_wait.as_millis()).unwrap_or(u64::MAX);
        // This Mac's own entry still in iCloud matters only when this database does not know what
        // it published — a fresh one, after a rejoin or a reinstall. Then nothing is stamped (step 4)
        // and the entry is not replaced until it has been read.
        let own_floor_unknown = own_registry_waiting && heads.get(&own_id).is_none_or(|t| t.head == Head::default() && t.next == 0);
        if own_floor_unknown {
            own_unread = true;
        }
        let mut republish_registry = false;
        let registry = devices::read_registry(&registry_files);
        // What this Nest's Macs set aside is set aside here (the 0.4.0 integration): a Mac that joins
        // after "A Mac was lost…" or "Start a new synced copy here" never held the old key, and its
        // `sync-nests.json` names nothing. Only an entry that opened under this Nest's secret says so.
        let own_key = self.key.key_id();
        self.told = registry
            .devices
            .values()
            .flat_map(|e| e.tells.set_aside.iter())
            .filter_map(|hex| crypto::KeyId::from_hex(hex))
            .filter(|id| *id != own_key)
            .collect();
        let set_aside = self.set_aside_keys();
        let wrong_key = other_keys.iter().filter(|id| !set_aside.contains(id)).count();
        for (device, entry) in &registry.devices {
            let id = device.as_str().to_owned();
            let tracked = heads.entry(id.clone()).or_default();
            if !entry.name.is_empty() {
                tracked.name.clone_from(&entry.name);
            }
            if entry.head.left && id != own_id {
                self.left_here.insert(id.clone(), tracked.name.clone());
            } else {
                self.left_here.remove(&id);
            }
            let head = &entry.head;
            match head.rank().cmp(&tracked.head.rank()) {
                std::cmp::Ordering::Greater => {
                    tracked.adopt(&self.key, &device.to_bytes(), head);
                    if id == own_id {
                        // This Mac's own word, from before its database forgot: it never re-uses a
                        // number it published, nor a stamp it issued.
                        let db = self.db();
                        db.raise_next_segment_floor(head.end()).map_err(sql)?;
                        db.raise_lamport(head.lamport).map_err(sql)?;
                    }
                }
                std::cmp::Ordering::Less if id == own_id => republish_registry = true,
                std::cmp::Ordering::Less => problems.push(Problem::Damaged {
                    key: keys::registry_key(device),
                    why: "an older copy of this Mac's sync entry was put back in the folder; what the newer one said \
                          it had published is still what this Mac expects"
                        .into(),
                }),
                std::cmp::Ordering::Equal if head.count > 0 && head.chain != tracked.head.chain => {
                    if id == own_id {
                        republish_registry = true;
                    } else {
                        problems.push(Problem::Damaged {
                            key: keys::device_prefix(device).trim_end_matches('/').to_owned(),
                            why: "that Mac's files in the sync folder are not the ones it published: they were replaced".into(),
                        });
                    }
                }
                std::cmp::Ordering::Equal => {}
            }
        }
        // "Forget that Mac" (`Engine::forget_mac`), told by any Mac of this Nest — this one's own
        // entry included: no wait for a Mac its user confirmed is gone, as for one that left. ONLY
        // WHILE IT HAS NO FILE IN THE FOLDER (the final hunt's D1 and D3), whatever head of it this
        // Mac saw: one with a file here came back, and is followed again — every forget told of it
        // is spent, and what one did here is taken back — so no forget, at any rank, turns off what
        // is expected of a Mac that is here. Never this Mac, which is plainly here.
        let told_forgets: Vec<(String, &Forgotten)> = registry
            .devices
            .iter()
            .flat_map(|(by, e)| e.tells.forgotten.iter().map(move |f| (by.as_str().to_owned(), f)))
            .filter(|(_, f)| f.device_id != own_id)
            .collect();
        for (id, tracked) in heads.iter_mut().filter(|(id, _)| **id != own_id) {
            let of_it = told_forgets.iter().filter(|(_, f)| f.device_id == *id);
            if alive.contains(id) {
                for (by, f) in of_it {
                    let spent = (by.clone(), f.n);
                    if !tracked.spent.contains(&spent) {
                        tracked.spent.push(spent);
                    }
                }
                let over = tracked.spent.len().saturating_sub(devices::MAX_TOLD);
                tracked.spent.drain(..over);
                if tracked.forgot {
                    tracked.forgot = false;
                    tracked.head.left = DeviceUuid::parse(id).ok().and_then(|d| registry.devices.get(&d)).is_some_and(|e| e.head.left);
                    tracked.missing_rounds = 0;
                    tracked.missing_since = None;
                }
            } else if !tracked.head.left && of_it.into_iter().any(|(by, f)| !tracked.spent.contains(&(by.clone(), f.n))) {
                tracked.head.left = true;
                tracked.forgot = true;
                tracked.missing_rounds = 0;
                tracked.missing_since = None;
            }
        }
        for (device, segment, digest) in &completed {
            heads.entry(device.as_str().to_owned()).or_default().complete(&self.key, &device.to_bytes(), *segment, digest);
        }
        // Expectations: every segment a head counts is in the folder, and the chain over them is
        // the head's. A Mac whose segments are missing, or whose chain is being re-read, is
        // `suspect`: the clips only it copied wait, as they wait for a file iCloud has not brought.
        let mut suspect: BTreeSet<String> = BTreeSet::new();
        let mut rereads: Vec<String> = Vec::new();
        let mut resets: BTreeSet<String> = BTreeSet::new();
        let mut vanished: Vec<DeviceUuid> = Vec::new();
        // A Mac whose files have all gone, still within the wait: nothing is sent meanwhile (below).
        let mut holding = false;
        for (id, tracked) in heads.iter_mut() {
            let Ok(device) = DeviceUuid::parse(id) else { continue };
            let head = tracked.head.clone();
            let present = listed_logs.get(id);
            let foreign = foreign_logs.get(id);
            // In the folder, and not one sealed under another key in its place.
            let ours = |k: &u32| present.is_some_and(|p| p.contains(k)) && !foreign.is_some_and(|f| f.contains(k));
            let have = present.map_or(0, |p| p.range(head.from..head.end()).filter(|k| ours(k)).count());
            let gone = head.count as usize - have.min(head.count as usize);
            // A Mac this one has seen, with no registry entry, none of its segments and no
            // retirement statement in the folder — none that opens, or is on its way — and no word
            // that it left: what an "Erase synced data" looks like when its statement has been
            // taken away. Waited for like a missing segment, then the round stops (FX-S2's ask on
            // item #3). A copy of its old files put back is not told from a Mac that is offline.
            let gone_entirely = *id != own_id && !head.left && !alive.contains(id);
            if head.left || (head.count == 0 && !gone_entirely) {
                tracked.missing_rounds = 0;
                tracked.missing_since = None;
                continue;
            }
            if gone > 0 || gone_entirely {
                // BOUNDED BY TIME, with rounds as the floor (`Config::missing_wait`): the service runs
                // a round per change, and `download_polls` rounds alone passed in a minute of copying.
                tracked.missing_rounds += 1;
                let since = *tracked.missing_since.get_or_insert(wait_now);
                let over = tracked.missing_rounds >= self.cfg.download_polls.max(1) && wait_now.saturating_sub(since) >= missing_wait;
                if over && gone_entirely {
                    vanished.push(device.clone());
                } else if over {
                    let first = (head.from..head.end()).find(|k| !ours(k)).unwrap_or(head.from);
                    problems.push(Problem::Damaged {
                        key: keys::log_key(&device, first)?,
                        why: if foreign.is_some_and(|f| f.contains(&first)) {
                            "a file sealed with another sync key is in its place, though the Mac that wrote it counted it as \
                             published; none of it was read"
                                .to_owned()
                        } else if gone == 1 {
                            "it is missing from the sync folder, though the Mac that wrote it counted it as published".to_owned()
                        } else {
                            format!(
                                "it and {} more of that Mac's sync files are missing from the folder, though it counted them as published",
                                gone - 1
                            )
                        },
                    });
                } else {
                    // Possibly not delivered yet: iCloud can bring a registry entry before the
                    // segment it counts. Waited for, a bounded number of rounds.
                    in_flight += gone.max(1);
                    if *id != own_id {
                        suspect.insert(id.clone());
                    }
                    // A Mac whose files have ALL gone: what the wait is for is a statement on its
                    // way (iCloud can bring the deletions of an "Erase synced data" before it), so
                    // this Mac sends nothing while it waits — it says so only after (the re-check
                    // of the 0.4.0 integration). Publishing on through the wait published into the
                    // copy the user may have ended, and after "A Mac was lost…" to the lost Mac.
                    holding |= gone_entirely;
                    if gone_entirely {
                        self.holding_for.push(tracked.name.clone());
                    }
                }
            } else {
                tracked.missing_rounds = 0;
                tracked.missing_since = None;
            }
            // Read whole before this Mac kept digests (or before a glitch lost them): read again.
            // (A chain already past the head — a head not republished yet — has nothing to catch up.)
            if let Some(skipped) = skipped_complete.get(id).filter(|_| tracked.next < head.end()) {
                for k in skipped.range(tracked.next..head.end()) {
                    if !tracked.pending.contains_key(k) {
                        rereads.push(keys::log_key(&device, *k)?);
                    }
                }
            }
            if tracked.next == head.end() && tracked.chain != head.chain {
                if tracked.reset_for.as_deref() != Some(head.chain.as_str()) {
                    // Not what it published: a segment replaced under its own number. Every one of
                    // its segments is read again, once, and the chain recomputed from the head.
                    tracked.reset_for = Some(head.chain.clone());
                    tracked.next = head.from;
                    tracked.chain = head.base.clone();
                    tracked.pending.clear();
                    resets.insert(id.clone());
                    in_flight += 1;
                    if *id != own_id {
                        suspect.insert(id.clone());
                    }
                } else {
                    problems.push(Problem::Damaged {
                        key: keys::device_prefix(&device).trim_end_matches('/').to_owned(),
                        why: "that Mac's files in the sync folder are not the ones it published".into(),
                    });
                }
            }
        }

        // A retirement statement this Mac saw listed and could not read yet, gone from the folder
        // (review item #3): deleting it is how a folder writer would keep this Mac publishing
        // under a key the user retired. One at the name of a Mac this one knows in its Nest — a
        // name only this Nest's secret makes — STOPS the round at once (the re-check of the 0.4.0
        // integration): it was seen, so it is not a file on its way, which is all the wait for a
        // Mac whose files have gone is for, and nothing more is sent into a Nest whose end this Mac
        // saw arrive. One of a Mac it never knew here — another copy's, left in the folder — is
        // said, and stops nothing.
        let mut statement_removed = false;
        for key in &retired_pending {
            if listed.contains_key(key) {
                continue;
            }
            let ours = statement_of_a_mac_here(key, &heads);
            statement_removed |= ours;
            problems.push(Problem::StatementRemoved { key: key.clone(), stopped: ours });
        }

        if !vanished.is_empty() || statement_removed {
            // THE ROUND STOPS: nothing is stamped, published or applied while a Mac's files are gone
            // with no statement saying why, because publishing on would be publishing into a Nest
            // the user may have retired. Ended by the files coming back, by the statement arriving,
            // or by the user choosing "Erase synced data" here too.
            let db = self.db();
            db.set_state(HEADS, &serde_json::to_string(&heads).unwrap_or_default()).map_err(sql)?;
            db.set_state(WAIT_CLOCK, &wait_now.to_string()).map_err(sql)?;
            db.set_state(RETIRED_PENDING, &serde_json::to_string(&retired_pending).unwrap_or_default()).map_err(sql)?;
            // A statement seen and removed is the retirement itself: no Mac is offered to forget.
            if !statement_removed {
                self.vanished = vanished.iter().map(|d| d.as_str().to_owned()).collect();
                for device in &vanished {
                    let name = heads.get(device.as_str()).map(|t| t.name.clone()).unwrap_or_default();
                    problems.push(Problem::Vanished { device: device.to_string(), name });
                }
            }
            self.status.problems = problems;
            self.status.pending = in_flight;
            self.status.last_round_at = Some(now.to_owned());
            self.status.state = SyncState::Problem;
            return Ok(report);
        }

        // Whether this round sends anything: not while this Mac does not publish (`publishing`), and
        // not while a Mac's files have all gone and the wait for why is not over (`holding`).
        let sending = self.publishing && !holding;

        // 3-5. Fold in place, stamp, commit. On any failure the lattice is reloaded from the
        // database before it is read again (the module comment says why).
        report.records_folded = new_records.len();
        // Another Mac's file still on its way: a seed waits for it (`merge_stamp_commit`). A segment a
        // Mac's head counts that the folder does not list yet — iCloud brought the entry first — is
        // one too, as much as a placeholder is (`suspect`, the re-check of the 0.4.0 integration).
        let awaiting = !awaited_from.is_empty() || !suspect.is_empty();
        let shown_here = |hash: &str| local.may_publish(hash);
        let committed = self.merge_stamp_commit(
            new_records,
            contents,
            objects,
            own_unread || !sending,
            awaiting,
            !suspect.is_empty(),
            &shown_here,
            &mut report,
            &mut problems,
        );
        if let Err(e) = committed {
            self.needs_reload = true;
            if let Ok(loaded) = self.db().load_lattice() {
                self.lattice = loaded.state;
                self.needs_reload = false;
            }
            return Err(e);
        }
        self.pulled = true;
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        // After the commit, which wrote this round's read progress: what is to be read again.
        for key in &rereads {
            db.set_object(key, &ObjectState::default()).map_err(sql)?;
        }
        for key in &keys {
            if let Some(Shape::Sealed { device, .. }) = keys::recognise(key) {
                if resets.contains(device.as_str()) {
                    db.set_object(key, &ObjectState::default()).map_err(sql)?;
                }
            }
        }
        db.set_state(RETIRED_PENDING, &serde_json::to_string(&retired_pending).unwrap_or_default()).map_err(sql)?;

        // 6. Publish: blobs first, so a reader that sees a segment can fetch what it names. Not
        // while this Mac does not publish (`publishing`) — but its registry entry, below.
        let mut publish_blocked = false;
        let mut still_pending: Vec<StoredBlob> = Vec::new();
        // Blob names published this round: the listing above was taken before them (step 6b).
        let mut published_now: BTreeSet<String> = BTreeSet::new();
        // A copy another Mac published that this Mac has not given up on — in the folder this round.
        let covered = |name: &str| {
            blob_copies.get(name).is_some_and(|copies| copies.iter().any(|copy| db.object(copy).is_ok_and(|state| state.verdict.is_none())))
        };
        let mut relied = load_set(&db, RELIED);
        let relied_before = relied.len();
        for b in pending_blobs(&db) {
            if publish_blocked || !sending {
                still_pending.push(b);
                continue;
            }
            // Hidden, deleted or evicted since it was stamped: not published, and gone from the
            // queue, bytes and all (security #2, #12).
            if b.hash.as_deref().is_some_and(|hash| !local.may_publish(hash)) {
                continue;
            }
            // ONE COPY IN THE FOLDER IS ENOUGH (the providers re-check, #8). Each Mac publishes
            // under its own `devices/<uuid>/blobs/` (providers.md R15), so a re-seed — after "A Mac
            // was lost…", an erase and sync on again, a folder change — had every Mac upload its
            // own copy of every image another Mac had sent already, up to `sync.maxBlobBytes` each.
            // A copy any Mac published that this Mac has not given up on is what a reader fetches
            // (`blob_copy`); one given up on is told, and a Mac that holds the flavour sends it
            // again (step 6b).
            // Remembered (`RELIED`): if that copy goes and none is left, this Mac sends its own.
            if covered(&b.name) {
                relied.insert(b.name);
                continue;
            }
            let bytes = match (&b.inline_hex, &b.path) {
                (Some(h), _) => hex::decode(h).ok(),
                (None, Some(path)) => local.read_file(path),
                (None, None) => None,
            };
            // A file evicted from this Mac before it could be published: the record says the
            // flavour exists and the other Macs show the clip without it.
            let Some(bytes) = bytes else { continue };
            let Ok(object) = keys::blob_key(&self.cfg.device, &b.name) else { continue };
            match publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &object, &bytes) {
                Ok(_) => {
                    report.blobs_published += 1;
                    // Its sealed length, so this Mac's own check can tell it was cut (step 6b).
                    let seen_len = crypto::sealed_len(bytes.len() as u64);
                    db.set_object(&object, &ObjectState { complete: true, seen_len, ..ObjectState::default() }).map_err(sql)?;
                    published_now.insert(b.name.clone());
                }
                Err(SyncError::BlobCollision { .. }) => {}
                // A collision read that changed authenticated nothing. It is not one of the
                // bounded corrupt-blob attempts: however many provider rewrites overlap, the
                // known-good local blob remains pending until one stable read decides it.
                Err(SyncError::Backend(NestError::ChangedWhileReading { .. })) => {
                    still_pending.push(b);
                }
                Err(SyncError::Backend(NestError::DiskFull)) => {
                    problems.push(Problem::DiskFull);
                    publish_blocked = true;
                    still_pending.push(b);
                }
                // The folder refused the write itself — a link or a file where a folder of Dibs's
                // belongs (review item #14), a volume without hard links, one that failed — which no
                // blob can get past: said, nothing more is sent this round, and not counted against
                // the blob, which a refusal would otherwise drop with every other image queued.
                Err(SyncError::Backend(NestError::Io { why })) => {
                    problems.push(Problem::NotPublished { key: object, why });
                    publish_blocked = true;
                    still_pending.push(b);
                }
                // Tried again next round, a bounded number of times; then the clip goes without it,
                // as one whose file was evicted does.
                Err(_) => {
                    let attempts = b.attempts + 1;
                    if attempts < self.cfg.blob_attempts {
                        still_pending.push(StoredBlob { attempts, ..b });
                    }
                }
            }
        }
        db.set_state("pending_blobs", &serde_json::to_string(&still_pending).unwrap_or_default()).map_err(sql)?;
        if relied.len() != relied_before {
            db.set_state(RELIED, &serde_json::to_string(&relied).unwrap_or_default()).map_err(sql)?;
        }

        // 6b. A BLOB SENT AGAIN (the 0.4.0 integration): "the Mac that made it can send it again",
        // as a given-up blob's verdict said, was a remedy nothing did. Now a blob another Mac of this Nest TELLS it gave up on
        // (`devices::Tells::given_up`: cut short, damaged, unreadable), one this Mac published
        // that the folder lists at another length or not at all (its own check), or one it did not
        // send because another Mac's copy was there, now gone (step 6, `RELIED`), is sealed again
        // from the flavour this Mac holds — whichever Mac holds it — and published, which replaces
        // one that does not open (`publish::Published::Repaired`). Only what may be published: the
        // clip still here and not hidden, its bytes the ones its name was made from. Once per
        // change in the folder, however long a report stands; a bounded number a round.
        if !publish_blocked && sending {
            let mut asked: BTreeSet<String> = registry
                .devices
                .iter()
                .filter(|(device, _)| **device != self.cfg.device)
                .flat_map(|(_, e)| e.tells.given_up.iter().cloned())
                .collect();
            for (key, sealed) in db.published_blobs().map_err(sql)? {
                let Some(Shape::Blob { device, name }) = keys::recognise(&key) else { continue };
                if device == self.cfg.device && listed.get(&key).is_none_or(|at| at.len != sealed) {
                    asked.insert(name);
                }
            }
            // A blob this Mac did not send because another Mac's copy was in the folder, when no
            // copy it has not given up on is there now: that Mac left, or its copy was taken away.
            // This Mac sends its own (D13's other half: one copy is enough, none is not).
            asked.extend(relied.iter().filter(|name| !covered(name)).cloned());
            // Just published: what the folder listed before it is not what is there now.
            asked.retain(|name| !published_now.contains(name));
            self.sent_again.retain(|name, _| asked.contains(name));
            // This Mac's own copy: the one it sends again (R15).
            let own = self.cfg.device.clone();
            let listing_of =
                |name: &str| keys::blob_key(&own, name).ok().and_then(|object| listed.get(&object).map(|o| (o.len, o.modified)));
            let mut due: Vec<String> = Vec::new();
            for name in &asked {
                let now_listed = listing_of(name);
                match self.sent_again.get_mut(name) {
                    // Sent again last round: what the folder lists now is what it sent.
                    Some(at @ None) => *at = Some(now_listed),
                    Some(Some(at)) if *at == now_listed => {}
                    _ => due.push(name.clone()),
                }
            }
            due.truncate(self.cfg.blobs_per_round.max(1));
            if !due.is_empty() {
                // Which clip's flavour each is, from the index of what this Mac's cached content
                // names (D4: built once a run) — and only a clip the Nest still shows and does not
                // hide, the lattice as this round's fold left it. A hide or a delete another Mac sent
                // this round reaches this Mac's history only when the round applies (step 7), after
                // this step, so `may_publish` alone still said yes to it (the re-check of the 0.4.0
                // integration).
                if self.blob_sources.is_none() {
                    let (index, read) = index_blob_sources(&db, &self.lattice).map_err(sql)?;
                    report.contents_read += read;
                    self.blob_sources = Some(index);
                }
                let index = self.blob_sources.as_ref();
                // A blob relied on another Mac's copy for whose clip is gone everywhere — its content
                // pruned with it — is forgotten: the list holds no more than the images the Nest does.
                let before = relied.len();
                let alive_here = |name: &String| {
                    index.and_then(|i| i.get(name)).is_some_and(|(hash, _, _)| self.lattice.hashes.get(hash).is_some_and(|slot| !prune::is_dead(slot)))
                };
                relied.retain(alive_here);
                if relied.len() != before {
                    db.set_state(RELIED, &serde_json::to_string(&relied).unwrap_or_default()).map_err(sql)?;
                }
                let shown = |hash: &str| self.lattice.hashes.get(hash).map(local::HashFacts::of).is_some_and(|f| f.live && !f.secret);
                let sources: BTreeMap<String, (String, String, u64)> = due
                    .iter()
                    .filter_map(|name| index.and_then(|i| i.get(name)).filter(|(hash, _, _)| shown(hash)).map(|s| (name.clone(), s.clone())))
                    .collect();
                for name in due {
                    // Passed over — not a clip this Mac knows, hidden or gone here, not held here —
                    // until the folder's copy changes.
                    let pass = Some(listing_of(&name));
                    let Some((hash, uti, size)) = sources.get(&name) else {
                        self.sent_again.insert(name, pass);
                        continue;
                    };
                    let bytes = local.may_publish(hash).then(|| local.flavour_bytes(hash, uti)).flatten();
                    let Some(bytes) = bytes.filter(|b| b.len() as u64 == *size && local::blob_name_for(&self.key, hash, uti, *size) == name)
                    else {
                        self.sent_again.insert(name, pass);
                        continue;
                    };
                    let Ok(object) = keys::blob_key(&self.cfg.device, &name) else { continue };
                    match publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &object, &bytes) {
                        Ok(_) => {
                            report.blobs_sent_again += 1;
                            let seen_len = crypto::sealed_len(bytes.len() as u64);
                            db.set_object(&object, &ObjectState { complete: true, seen_len, ..ObjectState::default() }).map_err(sql)?;
                            self.sent_again.insert(name, None);
                        }
                        Err(SyncError::Backend(NestError::DiskFull)) => {
                            problems.push(Problem::DiskFull);
                            publish_blocked = true;
                            break;
                        }
                        Err(SyncError::Backend(NestError::Io { why })) => {
                            problems.push(Problem::NotPublished { key: object, why });
                            publish_blocked = true;
                            break;
                        }
                        // Tried again when the folder changes, or at the next run.
                        Err(_) => {
                            self.sent_again.insert(name, None);
                        }
                    }
                }
            }
        }

        let queued: Vec<u32> = db.outbox().map_err(sql)?.into_keys().collect();
        for seg in queued {
            if publish_blocked || !sending {
                break;
            }
            // Read again now, just before it is sealed: a hide queued while the segments before it
            // were being written has rewritten it (`intake`, security #2).
            let framed = db.outbox_segment(seg).map_err(sql)?;
            let writes: Vec<Write1> = framed
                .iter()
                .filter(|f| !f.is_empty())
                .map(|f| Write1 { kind: f[0], payload: f[1..].to_vec() })
                .collect();
            let plaintext = match record::encode_segment(self.cfg.device.as_record_id(), seg, &writes, true) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let object = keys::log_key(&self.cfg.device, seg)?;
            match publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &object, &plaintext) {
                Ok(Published::Written | Published::AlreadyPresent | Published::Repaired) => {
                    db.clear_outbox(seg).map_err(sql)?;
                    // Its sealed length is known exactly, so a later listing can tell it moved.
                    let seen_len = crypto::sealed_len(plaintext.len() as u64);
                    db.set_object(&object, &ObjectState { records: writes.len() as u32, complete: true, seen_len, ..ObjectState::default() })
                        .map_err(sql)?;
                    heads.entry(own_id.clone()).or_default().complete(
                        &self.key,
                        &self.cfg.device.to_bytes(),
                        seg,
                        &self.key.segment_digest(&plaintext),
                    );
                    report.segments_published.push(seg);
                }
                Err(SyncError::DeviceIdentityConflict { key }) => {
                    problems.push(Problem::IdentityConflict { key });
                    publish_blocked = true;
                }
                Err(SyncError::Backend(NestError::DiskFull)) => {
                    problems.push(Problem::DiskFull);
                    publish_blocked = true;
                }
                // Refused by the folder (above), or something in this segment's place this Mac cannot
                // read: said. Before, the round said nothing and the footer said "Syncing" for good.
                Err(SyncError::Backend(NestError::Io { why })) => {
                    problems.push(Problem::NotPublished { key: object, why });
                    publish_blocked = true;
                }
                Err(SyncError::Backend(NestError::Unreadable { why, .. })) => {
                    problems.push(Problem::NotPublished { key: object, why });
                    publish_blocked = true;
                }
                Err(_) => publish_blocked = true,
            }
        }

        // The registry entry: on the first round, then every `registry_every` — and whenever a
        // segment went out, so the head it carries counts it (review item #3), or an older copy of
        // it was found in the folder. Never while this Mac's own entry, or one of its own segments
        // it has not read, is still in iCloud: until it has read them it does not know what it last
        // published, and an entry from what it knows would replace a newer one — a Mac restored
        // from a backup, whose iCloud Drive starts as placeholders, had every other Mac say "an
        // older copy of this Mac's sync entry was put back" (the re-check of FX-T).
        // And whenever what it tells the others changed (`devices::Tells`).
        // The Macs this Mac's user forgot, but none with a file in the folder again, nor one that has
        // said more since: it came back (D3), and the forget is not told any more.
        let mut forgotten = load_forgotten(&db);
        let before = forgotten.len();
        forgotten.retain(|f| !alive.contains(&f.device_id) && heads.get(&f.device_id).is_none_or(|t| t.head.rank() <= f.rank));
        if forgotten.len() != before {
            db.set_state(FORGOTTEN, &serde_json::to_string(&forgotten).unwrap_or_default()).map_err(sql)?;
        }
        // The blobs this Mac gave up on, so the Mac that holds one sends it again (step 6b).
        let given_up: Vec<String> = db
            .given_up()
            .map_err(sql)?
            .into_iter()
            .filter_map(|(key, _)| match keys::recognise(&key) {
                Some(Shape::Blob { name, .. }) => Some(name),
                _ => None,
            })
            .take(devices::MAX_TOLD)
            .collect();
        let tells = Tells { set_aside: self.set_aside_to_tell(&set_aside, &other_keys), forgotten, given_up };
        let registry_due = self.rounds == 1
            || self.rounds % self.cfg.registry_every.max(1) == 0
            || !report.segments_published.is_empty()
            || republish_registry
            || self.told_published.as_ref() != Some(&tells);
        if !publish_blocked && !holding && !own_unread && !own_registry_waiting && registry_due {
            let joined_at = match db.state("joined_at").map_err(sql)? {
                Some(at) => at,
                None => {
                    db.set_state("joined_at", now).map_err(sql)?;
                    now.to_owned()
                }
            };
            let head = heads.get(&own_id).cloned().unwrap_or_default().own_head(db.lamport().map_err(sql)?);
            let entry = DeviceEntry {
                device_id: self.cfg.device.to_string(),
                name: self.cfg.device_name.clone(),
                app_version: self.cfg.app_version.clone(),
                format: NEST_FORMAT,
                joined_at,
                last_read_at: now.to_owned(),
                head,
                tells: tells.clone(),
            };
            if let Ok(plain) = devices::encode_entry(&entry) {
                let key = keys::registry_key(&self.cfg.device);
                if publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &key, &plain).is_ok() {
                    registry_files.retain(|(k, _)| k != &key);
                    registry_files.push((key, plain));
                    self.told_published = Some(tells);
                }
            }
        }

        // What this Mac knows of every device's segments, with this round's publishes in it.
        db.set_state(HEADS, &serde_json::to_string(&heads).unwrap_or_default()).map_err(sql)?;
        if wait_now != kept_clock {
            db.set_state(WAIT_CLOCK, &wait_now.to_string()).map_err(sql)?;
        }

        // 7a. THE HOLD-BACK (phase 2, item 5): a Mac whose later file is still in iCloud, past one
        // already read, may have erased in it what any Mac copied before. A clip new here waits
        // while one does (`apply::waiting_clips`) — so an erase a file behind its copy, the copier's
        // or a third Mac's, is not preceded by the
        // copy, shown whole and pasteable (`docs/superpowers/sync-two-mac-test-plan.md`, 6b.10).
        // Bounded twice: a file asked for `download_polls` times is given up on (`Read::Waiting { over
        // }`), the footer says so, and the clips show; and a clip waits at most `download_polls - 1`
        // rounds, as long as a file is waited for, whatever comes after it — a Mac that goes on
        // writing while iCloud is slow always has a later file on its way (`apply::waiting_clips`).
        // The same for a Mac whose head counts a segment the folder does not have, or whose segments
        // are being read again (review item #3).
        let mut held_back: BTreeSet<String> = awaited_from
            .iter()
            .filter(|(device, awaited)| read_from.get(*device).is_some_and(|read| read < *awaited))
            .map(|(device, _)| device.clone())
            .collect();
        held_back.extend(suspect);

        // 7. Apply — when something could have changed what it would do: records folded or stamped
        // this round, or work an earlier round left (a blob still to come, an apply that failed).
        // An idle round over a large history used to resolve and fingerprint every clip, every
        // round, to find nothing to do.
        let changed = report.records_folded > 0 || report.records_stamped > 0;
        let mut apply_failed = 0usize;
        let retry_waits = self.waits.is_some() && self.rounds % WAITS_EVERY.max(1) == 0;
        if changed || self.apply_pending || retry_waits {
            let view = resolve(&self.lattice);
            let content = |hash: &str| db.content(hash).ok().flatten();
            let applied = |subject: &str| db.applied(subject).ok().flatten();
            let wanted = apply::wanted_blobs(&view, &content, &applied);
            let mut fetched: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            // A different window of the wanted blobs each round, so one that never arrives cannot
            // stand in front of the rest forever (`a_blob_that_never_arrives_does_not_starve_the_others`).
            let per_round = self.cfg.blobs_per_round.max(1);
            let start = if wanted.is_empty() { 0 } else { (self.rounds as usize).wrapping_mul(per_round) % wanted.len() };
            let window: Vec<String> = wanted.iter().cycle().skip(start).take(per_round.min(wanted.len())).cloned().collect();
            // A BLOB is given up on as a segment is (review item #13): one cut short and not growing
            // for `stall_polls` rounds, or one that does not open for `failure_polls`, is named in
            // the status and not read again until its length or stamp moves — which is what a
            // publish of it repairing it looks like (`publish::Published::Repaired`). Until then it
            // is in flight, not silently "still arriving".
            let window_set: BTreeSet<String> = window.iter().cloned().collect();
            for name in window {
                // The copy to read: each Mac that published it has its own (R15). Not in the folder,
                // yet or ever (a publisher whose file was evicted first): nothing to read. Over the
                // ceiling: refused in the pull above.
                let Some(object) = blob_copy(&db, blob_copies.get(&name))? else { continue };
                let Some(at) = listed.get(&object) else { continue };
                if at.len > crypto::max_sealed_len() {
                    continue;
                }
                let stored = db.object(&object).map_err(sql)?;
                let mut state = stored.clone();
                let before = self.listed_before.insert(object.clone(), (at.len, at.modified));
                let unchanged = at.modified.is_some() && before == Some((at.len, at.modified));
                if state.verdict.is_some() {
                    if at.len == state.seen_len && (before.is_none() || unchanged) {
                        continue;
                    }
                    state = ObjectState::default();
                } else if state.stalls > 0 && at.len == state.seen_len && unchanged {
                    state.stalls += 1;
                    if state.stalls >= self.cfg.stall_polls {
                        state.verdict = Some(BLOB_CUT.into());
                    } else {
                        in_flight += 1;
                    }
                    db.set_object(&object, &state).map_err(sql)?;
                    continue;
                }
                match self.nest.get_bounded(&object, crypto::max_sealed_len()) {
                    Ok(bytes) => match crypto::open(&self.key, &object, &bytes) {
                        Ok(plain) => {
                            fetched.insert(name, plain);
                            report.blobs_fetched += 1;
                            if stored != ObjectState::default() {
                                db.set_object(&object, &ObjectState::default()).map_err(sql)?;
                            }
                        }
                        Err(CryptoError::Incomplete) => {
                            state.stalls = 1;
                            state.seen_len = at.len;
                            in_flight += 1;
                            db.set_object(&object, &state).map_err(sql)?;
                        }
                        Err(_) => {
                            state.failures += 1;
                            state.seen_len = at.len;
                            if state.failures >= self.cfg.failure_polls {
                                state.verdict = Some("it is damaged, or was not made with this sync key; the Mac that has it is asked to send it again".into());
                            } else {
                                in_flight += 1;
                            }
                            db.set_object(&object, &state).map_err(sql)?;
                        }
                    },
                    Err(NestError::NotDownloaded { .. }) => {
                        let _ = self.nest.request_download(&object);
                        report.downloads_requested += 1;
                        in_flight += 1;
                    }
                    Err(NestError::EvictedDuringRead { .. }) => {
                        report.evicted_during_read += 1;
                        in_flight += 1;
                    }
                    Err(NestError::ChangedWhileReading { .. }) => {
                        report.changed_while_reading += 1;
                        in_flight += 1;
                    }
                    Err(e @ (NestError::Unreadable { .. } | NestError::TooLarge { .. })) => {
                        state.verdict = Some(e.to_string());
                        state.seen_len = at.len;
                        db.set_object(&object, &state).map_err(sql)?;
                    }
                    Err(_) => {}
                }
            }
            // The wanted blobs outside this round's window, there and not given up on: in flight.
            for name in wanted.iter().filter(|n| !window_set.contains(*n)) {
                let Some(object) = blob_copy(&db, blob_copies.get(name))? else { continue };
                if db.object(&object).map_err(sql)?.verdict.is_none() {
                    in_flight += 1;
                }
            }
            // A blob given up on that no clip wants any more — every copy of it — is no longer a
            // problem.
            for (key, _) in db.given_up().map_err(sql)? {
                if matches!(keys::recognise(&key), Some(Shape::Blob { name, .. }) if !wanted.contains(&name)) {
                    db.set_object(&key, &ObjectState::default()).map_err(sql)?;
                }
            }
            let waiting = apply::waiting_clips(&view, &applied, &held_back);
            self.held_rounds.retain(|hash, _| waiting.contains(hash));
            let polls = self.cfg.download_polls.max(1);
            let held: BTreeSet<String> = waiting
                .into_iter()
                .filter(|hash| {
                    let rounds = self.held_rounds.entry(hash.clone()).or_insert(0);
                    *rounds += 1;
                    *rounds < polls
                })
                .collect();
            let at_rest = self.key.at_rest();
            let print_key = |digest: &[u8]| at_rest.row_name("print", &hex::encode(digest));
            let mut plan =
                apply::plan_with(&view, &content, &|name: &str| fetched.get(name).cloned(), &applied, local.names(), &held, &print_key);
            // A setting is applied only where THIS Mac chose to sync it, never one of
            // `local::NEVER_SYNCED`, and the ignored apps only as their pair — whatever another Mac
            // sent (`a_setting_this_mac_does_not_sync_is_never_applied_from_another`,
            // `tests/sync_scope.rs`).
            let policy = &self.cfg.policy;
            plan.retain(|p| match &p.op {
                apply::Apply::SetSetting { key, .. } => policy.syncs_setting(key),
                _ => true,
            });
            // A NOTE THIS MAC COULD NOT SEND (D14, the final re-check #8) keeps its words here: the
            // Nest's body is the one this Mac's change never replaced, so another Mac's later edit —
            // a new title, carrying that older body — wrote this Mac's unsent words away. Its title
            // and pin are applied onto the words this Mac has; a removal from another Mac waits
            // (planned again each round) until a change of the note goes from here — an edit above
            // the removal, which brings it back whole, as the notes rule has it.
            let unsent: BTreeSet<String> =
                load_not_sent(&db).into_iter().filter(|n| n.collection == local::NOTES).map(|n| n.item).collect();
            if !unsent.is_empty() {
                plan.retain(|p| !matches!(&p.op, apply::Apply::RemoveNote { id } if unsent.contains(id)));
                for planned in &mut plan {
                    if let apply::Apply::UpsertNote { id, title, pinned, .. } = &planned.op {
                        if unsent.contains(id) {
                            planned.op = apply::Apply::UpsertNoteTitle { id: id.clone(), title: title.clone(), pinned: *pinned };
                        }
                    }
                }
            }
            // What waits is tried once more when the rest is applied: a board that gives up the
            // name another one wants is often later in the plan (re-check b).
            let mut waiting: Vec<apply::Planned> = Vec::new();
            for planned in plan {
                match local.apply(&planned.op) {
                    Ok(()) => {
                        db.set_applied(&planned.subject, &planned.fingerprint).map_err(sql)?;
                        report.applied += 1;
                    }
                    Err(_) if local.take_wait() => waiting.push(planned),
                    Err(_) => apply_failed += 1,
                }
            }
            let mut waits: Option<(usize, String)> = None;
            for planned in waiting {
                match local.apply(&planned.op) {
                    Ok(()) => {
                        db.set_applied(&planned.subject, &planned.fingerprint).map_err(sql)?;
                        report.applied += 1;
                    }
                    Err(why) if local.take_wait() => {
                        let (count, _) = waits.get_or_insert((0, why));
                        *count += 1;
                    }
                    Err(_) => apply_failed += 1,
                }
            }
            local.finished();
            self.status.notes = notes_for(&view, &dismissed_notes(&db), local.names());
            self.apply_pending = apply_failed > 0 || !wanted.is_empty() || !held.is_empty();
            self.waits = waits;
        }

        // What could not be sent, said every round until it goes or is dismissed (D14).
        let dismissed = dismissed_notes(&db);
        self.status.notes.retain(|n| !matches!(n, SyncNote::NotSent { .. }));
        self.status.notes.extend(
            load_not_sent(&db)
                .into_iter()
                .map(|n| SyncNote::NotSent { id: format!("not sent {} {} {}", n.collection, n.item, n.at), collection: n.collection, item: n.item, why: n.why })
                .filter(|n| !dismissed.contains(n.id())),
        );

        // The status.
        for (key, why) in db.given_up().map_err(sql)? {
            problems.push(Problem::Damaged { key, why });
        }
        if wrong_key > 0 {
            problems.push(Problem::WrongKey { objects: wrong_key });
        }
        if newer > 0 {
            problems.push(Problem::NewerFormat { objects: newer });
        }
        if waiting > 0 {
            problems.push(Problem::WaitingForICloud { objects: waiting });
        }
        if report.evicted_during_read > 0 {
            problems.push(Problem::EvictedDuringRead { objects: report.evicted_during_read });
        }
        if report.changed_while_reading > 0 {
            problems.push(Problem::Waiting {
                count: report.changed_while_reading,
                why: "A sync object changed while Dibs was reading it; Dibs kept it for the next round".into(),
            });
        }
        if apply_failed > 0 {
            problems.push(Problem::ApplyFailed { count: apply_failed });
        }
        if let Some((count, why)) = &self.waits {
            problems.push(Problem::Waiting { count: *count, why: why.clone() });
        }
        // What waits to leave, while this Mac publishes: one that does not has nothing on its way.
        let still_queued = if self.publishing {
            db.outbox().map_err(sql)?.values().map(Vec::len).sum::<usize>() + db.intent_count().map_err(sql)? + pending_blobs(&db).len()
        } else {
            0
        };
        let registry = devices::read_registry(&registry_files);
        self.status.devices = registry
            .devices
            .values()
            // A Mac that left keeps an entry, so it never re-uses a number; it is not in the list.
            .filter(|e| !e.head.left)
            .map(|e| DeviceSummary {
                device_id: e.device_id.clone(),
                name: e.name.clone(),
                app_version: e.app_version.clone(),
                last_read_at: e.last_read_at.clone(),
                this_mac: e.device_id == self.cfg.device.as_str(),
            })
            .collect();
        // "Nothing to tell" is not something kept here: a hide or a delete of a clip the Nest
        // never had.
        for refusal in report.refused.iter().filter(|r| **r != Refusal::NothingToTell) {
            let tally = local::tally(std::slice::from_ref(refusal));
            for (name, n) in tally {
                *self.status.kept_here.entry(name.to_owned()).or_insert(0) += n;
            }
        }
        self.status.pending = still_queued + in_flight;
        self.status.problems = problems;
        self.status.last_round_at = Some(now.to_owned());
        self.status.state = if self.status.problems.iter().any(Problem::is_failure) {
            SyncState::Problem
        } else if self.status.pending > 0 {
            SyncState::Syncing
        } else {
            SyncState::Synced
        };
        Ok(report)
    }

    /// Steps 3 to 5 of a round: fold what was pulled, stamp what is queued, commit both durably.
    /// Folds into `self.lattice` in place; the caller reloads it from the database on `Err`.
    ///
    /// `shown_here(hash)` is this Mac's history NOW: the clip is on this Mac and not hidden
    /// (`LocalHistory::may_publish`). A queued change that would publish a clip's content is
    /// stamped only while it is (final-regressions #4): the queue holds what a hook said when it
    /// ran, and two hooks can land in another order than their writes — a "show" built before a
    /// hide and queued after it published the hidden clip's text.
    #[allow(clippy::too_many_arguments)]
    fn merge_stamp_commit(
        &mut self,
        new_records: Vec<(RecordId, Record)>,
        mut contents: Vec<(String, ClipContent)>,
        objects: Vec<(String, ObjectState)>,
        own_unread: bool,
        awaiting: bool,
        awaiting_counted: bool,
        shown_here: &dyn Fn(&str) -> bool,
        report: &mut RoundReport,
        problems: &mut Vec<Problem>,
    ) -> Result<(), SyncError> {
        let mut touched = LatticeKeys::default();

        // 3. Merge.
        if !new_records.is_empty() {
            let delta = accumulate(&new_records);
            touched.add(&delta);
            join_into(&mut self.lattice, &delta);
        }

        // 4. Stamp this Mac's queued changes — after the pull, and not while its own log is out.
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        let floor = db.next_segment_floor().map_err(sql)?;
        let mut clock = Clock::above(db.lamport().map_err(sql)?, &self.lattice);
        let mut outbox: Vec<(u32, Write1)> = Vec::new();
        let mut blobs: Vec<PendingBlob> = Vec::new();
        let mut last_intent = None;
        // Each stamped change of a clip, by its place in the queue: what the commit checks is still
        // queued (TAKEN BACK MEANWHILE, below).
        let mut stamped_clips: Vec<(i64, String)> = Vec::new();
        // Changes that would not encode, and the items of the ones that went (D14).
        let mut not_sent: Vec<NotSent> = Vec::new();
        let mut sent_items: BTreeSet<(String, String)> = BTreeSet::new();
        let mut segment = floor;
        if own_unread {
            report.stamping_deferred = true;
        } else {
            // An intent that does not open was sealed for another Nest's key, which `open`
            // forgets wholesale; one that does not parse is from a newer build. Neither is stamped.
            let mut queued = db.intents_first(self.cfg.intents_per_round.max(1)).map_err(sql)?;
            // A SEED WAITS FOR THE PULL TO BE WHOLE (security #6): another Mac's file still in
            // iCloud may hold the tombstone of a clip this Mac's history still has, and a seed
            // stamped before it is read is stamped above it. So a seed, and what was queued after
            // it, waits while one is on its way. A late file (`awaited_from`) is waited for as that
            // file's wait is (`download_polls`), and per seed as a clip's hold-back is (step 7a): a Mac
            // that goes on writing while iCloud is slow always has a later file on its way, so the seed
            // waits behind them at most `download_polls` rounds in a row. A segment another Mac's head
            // counts and the folder does not list (`awaiting_counted`) is waited for until its own wait
            // ends (`Config::missing_wait`), whatever that count says: it may hold the tombstone.
            if !awaiting {
                self.seed_waited = 0;
            } else if awaiting_counted || self.seed_waited < self.cfg.download_polls.max(1) {
                if let Some(first) = queued.intents.iter().position(|(_, plain)| {
                    matches!(serde_json::from_slice::<LocalChange>(plain), Ok(LocalChange::Seeded { .. }))
                }) {
                    queued.intents.truncate(first);
                    self.seed_waited += 1;
                    // Said: the wait is counted in rounds, so a round run at once after this one
                    // would use it up before the file had time to come.
                    report.stamping_deferred = true;
                }
            }
            last_intent = queued.intents.last().map(|(seq, _)| *seq);
            if !queued.intents.is_empty() {
                segment = match publish::next_segment(self.nest.as_ref(), &self.cfg.device, Series::Log, floor)? {
                    Some(n) => n,
                    None => {
                        problems.push(Problem::Damaged {
                            key: keys::device_prefix(&self.cfg.device),
                            why: "this Mac has published a million segments; compaction is needed".into(),
                        });
                        floor
                    }
                };
            }
            let own = self.cfg.device.as_merge_id();
            let mut ordinal = 0u32;
            for (seq, plain) in &queued.intents {
                let Ok(change) = serde_json::from_slice::<LocalChange>(plain) else { continue };
                // Admitted when queued; asked again, because the lattice may have learned since
                // that a hide now has something to tell, or a setting stopped being synced.
                let known = |hash: &str| self.lattice.hashes.contains_key(hash);
                if let Err(refusal) = local::admit(&change, &self.cfg.policy, &known) {
                    report.refused.push(refusal);
                    continue;
                }
                // ASKED OF THIS MAC'S HISTORY AS IT IS NOW, for what would publish a clip's content
                // or show it again: hidden, deleted or gone here since the hook ran, it is not
                // stamped. Its hide, if the Nest heard of it, is a change of its own in the queue.
                if publishes_clip(&change).is_some_and(|hash| !shown_here(hash)) {
                    report.refused.push(Refusal::NothingToTell);
                    continue;
                }
                if let Some(hash) = clip_of(&change) {
                    stamped_clips.push((*seq, hash.to_owned()));
                }
                let applied_a_delete =
                    |hash: &str| db.applied(&format!("clip {hash}")).ok().flatten().is_some_and(|print| apply::applied_a_delete(&print));
                let translated = local::to_records(&change, &self.lattice, &mut clock, &own, &self.key, &self.cfg.policy, &applied_a_delete);
                // WHOLE OR NOT AT ALL, AND SAID (D14). A record that will not encode — a note whose
                // escaped JSON is over `record::MAX_RECORD_BYTES` — was skipped without a word, and
                // the change's other records went: a note's new title without its body, which the
                // apply then wrote back over this Mac's own note with the body the Nest held. Now
                // the change sends nothing, the round goes on, and what was not sent is kept and
                // shown (`SyncNote::NotSent`) until a later change of the same item goes.
                let encoded: Result<Vec<Write1>, codec::CodecError> =
                    translated.records.iter().map(|(record, content)| codec::encode(record, content.as_ref())).collect();
                let subject = subject_of(&change);
                let writes = match encoded {
                    Ok(writes) => writes,
                    Err(e) => {
                        report.not_sent += translated.records.len();
                        let why = match e {
                            codec::CodecError::TooLarge { .. } => "it is too large for sync to send",
                            _ => "sync could not write it",
                        };
                        // Ids only: never a clip's hash, never what the item holds.
                        let named = if subject.0 == "clips" { "a clip".to_owned() } else { format!("{} {}", subject.0, subject.1) };
                        tracing::warn!("sync: a change of {named} was not sent: {why}");
                        not_sent.push(NotSent { collection: subject.0, item: subject.1, why: why.to_owned(), at: clock.0 });
                        continue;
                    }
                };
                sent_items.insert(subject);
                for ((record, content), write) in translated.records.into_iter().zip(writes) {
                    if ordinal as usize >= self.cfg.segment_records {
                        segment += 1;
                        ordinal = 0;
                    }
                    let object = keys::log_key(&self.cfg.device, segment)?;
                    let id = RecordId::in_object(&object, ordinal);
                    if let (Record::Insert(insert), Some(content)) = (&record, &content) {
                        contents.push((insert.hash.clone(), content.clone()));
                    }
                    let delta = accumulate(&[(id, record)]);
                    touched.add(&delta);
                    join_into(&mut self.lattice, &delta);
                    outbox.push((segment, write));
                    ordinal += 1;
                    report.records_stamped += 1;
                }
                blobs.extend(translated.blobs);
            }
        }

        // 4b. Prune what this round left dead: a clip whose tombstone now stands over every claim
        // keeps its stamps and loses its text, here and in its cached content (`sync::prune`, the
        // ruling of 2026-10-29 on "Erase everything"). Only the hashes the round touched can have
        // changed, so only they are looked at.
        let touched_hashes: Vec<String> = touched.hashes().iter().cloned().collect();
        // And at the horizon this Mac erased each at on its own, if it did ("erased here").
        let horizons: BTreeMap<String, u64> = touched_hashes
            .iter()
            .filter_map(|h| db.applied(&format!("clip {h}")).ok().flatten().and_then(|p| apply::erased_here(&p)).map(|s| (h.clone(), s)))
            .collect();
        let prune::Pruned { dead, changed: text_emptied } =
            prune::prune_hashes(&mut self.lattice, &touched_hashes, &|h| horizons.get(h).copied().unwrap_or(0));

        // 5. Commit durably: the lattice, the counter, the records and their segment, together.
        let next_floor = if outbox.is_empty() { floor } else { segment + 1 };
        let lattice = &self.lattice;
        let mut erased_rows = false;
        db.durably(|db| {
            // TAKEN BACK MEANWHILE (security #2, its last stage): a hide, a delete or an erase a hook
            // queued while this round stamped — after it read the queue, on a connection of its own
            // (`intake`) — took the clip's changes back from the queue, and found nothing of them in
            // the outbox to rewrite. What this round stamped for them is rewritten here, before the
            // outbox is published, as the hide would have rewritten it a moment later: stubs, with
            // no text, and none of their flavours sent.
            let taken: BTreeSet<String> = match last_intent {
                Some(seq) if !stamped_clips.is_empty() => {
                    let still = db.intent_seqs_through(seq)?;
                    stamped_clips.iter().filter(|(s, _)| !still.contains(s)).map(|(_, hash)| hash.clone()).collect()
                }
                _ => BTreeSet::new(),
            };
            db.save_entries(lattice, &touched)?;
            for (hash, content) in &contents {
                if dead.contains(hash) {
                    continue;
                }
                let merged = merge_content(db.content(hash)?, content.clone());
                db.put_content(hash, &merged)?;
            }
            let doomed = forget_dead_content(db, &dead, &contents)?;
            erased_rows = doomed.contains("");
            for (key, state) in &objects {
                db.set_object(key, state)?;
            }
            db.raise_lamport(clock.0)?;
            for (seg, write) in &outbox {
                let mut framed = vec![write.kind];
                framed.extend_from_slice(&write.payload);
                db.push_outbox(*seg, &framed)?;
            }
            // A record of a clip now dead that has not been published yet keeps its stamps and
            // loses its text: what waits in the outbox while publishing is blocked is as pruned as
            // the lattice (`rewrite_outbox`).
            erased_rows |= !dead.is_empty() && prune::rewrite_outbox(db, &dead, &|h| lattice.hashes.get(h).is_some_and(prune::is_dead))?;
            erased_rows |= !taken.is_empty() && prune::rewrite_outbox(db, &taken, &|_| false)?;
            db.raise_next_segment_floor(next_floor)?;
            if !blobs.is_empty() || !doomed.is_empty() || !taken.is_empty() {
                let mut queued = pending_blobs(db);
                for b in &blobs {
                    let (inline_hex, path) = match &b.source {
                        BlobSource::Inline(bytes) => (Some(hex::encode(bytes)), None),
                        BlobSource::File(path) => (None, Some(path.clone())),
                    };
                    queued.push(StoredBlob { name: b.name.clone(), inline_hex, path, attempts: 0, hash: Some(b.hash.clone()) });
                }
                // A blob of a clip every Mac has deleted is needed by nobody: its bytes leave the
                // queue rather than the Mac. Nor one of a clip taken back while it was stamped.
                queued.retain(|b| !doomed.contains(&b.name) && !b.hash.as_ref().is_some_and(|h| taken.contains(h)));
                db.set_state("pending_blobs", &serde_json::to_string(&queued).unwrap_or_default())?;
            }
            if let Some(seq) = last_intent {
                db.drop_intents_through(seq)?;
            }
            if !not_sent.is_empty() || !sent_items.is_empty() {
                let mut kept = load_not_sent(db);
                let before = kept.clone();
                kept.retain(|n| !sent_items.contains(&(n.collection.clone(), n.item.clone())));
                for n in &not_sent {
                    kept.retain(|k| (&k.collection, &k.item) != (&n.collection, &n.item));
                    kept.push(n.clone());
                }
                let over = kept.len().saturating_sub(devices::MAX_TOLD);
                kept.drain(..over);
                if kept != before {
                    db.set_state(NOT_SENT, &serde_json::to_string(&kept).unwrap_or_default())?;
                }
            }
            Ok(())
        })
        .map_err(sql)?;
        // The blob index, if built, in step with what was written (D4).
        if let Some(index) = self.blob_sources.as_mut() {
            for (hash, content) in contents.iter().filter(|(hash, _)| !dead.contains(hash)) {
                index_flavours(index, hash, content);
            }
        }
        report.intents_left = db.intent_count().map_err(sql)?;
        if erased_rows || text_emptied {
            // What the prune overwrote is still in the write-ahead log until a checkpoint; empty
            // it, as the store does after an erase (`Store::scrub`). Best effort: a reader holding
            // the log open (the store's poller) leaves it for the next one.
            let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        }
        Ok(())
    }

    /// Read one sealed segment, and decide what its state is.
    ///
    /// WHOLE OR NOT AT ALL (review item #3): a segment's records are folded only once it opens
    /// complete and its seal trailer verifies. A prefix authenticates, but cutting a file short —
    /// or changing one byte of a later chunk — needs no secret, and what it removes may be the
    /// undoing of what it leaves: the hide of a clip the segment copies, the delete of a note it
    /// saves. A download in flight costs only the wait.
    ///
    /// The folder's listing decides whether to read it at all (review item #1): a segment whose
    /// length and stamp are what they were last round is not read again — a stall is counted from
    /// the listing, and a given-up one stays given up — and a complete one whose length or stamp
    /// moved has its HEADER read, because a different salt is a different object under the same key.
    fn read_segment(
        &mut self,
        key: &str,
        device: &DeviceUuid,
        segment: u32,
        listed: &NestObject,
        report: &mut RoundReport,
    ) -> Result<Read, SyncError> {
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        let mut state = db.object(key).map_err(sql)?;
        let before = self.listed_before.insert(key.to_owned(), (listed.len, listed.modified));
        // Unchanged since the last round, as far as the folder can say.
        let unchanged = listed.modified.is_some() && before == Some((listed.len, listed.modified));
        // Sealed under another key, and unchanged since: what it was, without reading it again.
        // Whether its key is set aside is the round's to say, once the registry is read.
        if let Some((len, modified, id)) = self.foreign.get(key) {
            if listed.modified.is_some() && (*len, *modified) == (listed.len, listed.modified) {
                return Ok(Read::OtherKey(*id));
            }
            self.foreign.remove(key);
        }
        if state == ObjectState::default() {
            // Never read: its header says whose it is, before the rest of it is read.
            match self.nest.get_prefix(key, crypto::HEADER_BYTES) {
                Ok(header) => {
                    if let Some(id) = crypto::key_id_of(&header) {
                        if id != self.key.key_id() {
                            return Ok(self.foreign_object(key, listed, id));
                        }
                    }
                }
                Err(NestError::ChangedWhileReading { .. }) => {
                    report.changed_while_reading += 1;
                    return Ok(Read::Waiting { over: false });
                }
                Err(_) => {}
            }
        }
        if state.complete {
            if listed.len < state.seen_len {
                return Ok(Read::Shorter);
            }
            let moved = listed.len != state.seen_len || before.is_some_and(|b| b != (listed.len, listed.modified));
            if !moved {
                return Ok(Read::Skip { complete: true });
            }
            // Its header only, and never a placeholder's: a complete segment evicted by "Optimize
            // Mac Storage" is not downloaded again to look at it.
            let header = match self.nest.get_prefix(key, crypto::HEADER_BYTES) {
                Ok(header) => header,
                Err(NestError::ChangedWhileReading { .. }) => {
                    report.changed_while_reading += 1;
                    return Ok(Read::Skip { complete: true });
                }
                Err(_) => return Ok(Read::Skip { complete: true }),
            };
            match crypto::salt_of(&header) {
                // A whole header that is not a sync file's any more, at the length it was read at or
                // longer: something else was put in its place (the re-check of FX-T). Read again,
                // so that what it is now is said — a Mac joining later will not get what it held.
                None if header.len() >= crypto::HEADER_BYTES => state = ObjectState::default(),
                None => return Ok(Read::Skip { complete: true }),
                Some(salt) => match &state.salt {
                    Some(known) if known.as_slice() != salt.as_slice() => {
                        // Replaced under its own number (review item #7): read it again, from the start.
                        state = ObjectState::default();
                    }
                    Some(_) => {
                        state.seen_len = listed.len;
                        return Ok(Read::Noted { state });
                    }
                    // Published by this Mac, which never read it back: what it is now is what it is.
                    None => {
                        state.salt = Some(salt.to_vec());
                        state.seen_len = listed.len;
                        return Ok(Read::Noted { state });
                    }
                },
            }
        }
        if state.verdict.is_some() {
            // Given up on: not read again until its length or stamp moves, which is what a provider
            // repairing it looks like.
            if listed.len == state.seen_len && (before.is_none() || unchanged) {
                return Ok(Read::Skip { complete: false });
            }
            state.verdict = None;
            state.stalls = 0;
            state.failures = 0;
        } else if state.seen_len > 0 && state.seen_len == listed.len && unchanged && state.failures == 0 {
            // Short, and nothing more has arrived since the last round: counted, not read.
            state.stalls += 1;
            if state.stalls >= self.cfg.stall_polls {
                state.verdict = Some(stalled(state.stalls));
            }
            let whole = state.verdict.is_some();
            return Ok(Read::Records { records: Vec::new(), content: Vec::new(), state, whole, digest: None });
        }
        let bytes = match self.nest.get_bounded(key, crypto::max_sealed_len()) {
            Ok(bytes) => bytes,
            Err(NestError::NotDownloaded { .. }) => {
                let _ = self.nest.request_download(key);
                report.downloads_requested += 1;
                let asked = self.downloads.entry(key.to_owned()).or_insert(0);
                *asked += 1;
                return Ok(Read::Waiting { over: *asked >= self.cfg.download_polls });
            }
            Err(NestError::EvictedDuringRead { .. }) => {
                // The thread policy already refused materialisation. Asking now would undo that
                // privacy decision; leave the object pending and look again next round.
                report.evicted_during_read += 1;
                return Ok(Read::Waiting { over: false });
            }
            Err(NestError::ChangedWhileReading { .. }) => {
                report.changed_while_reading += 1;
                return Ok(Read::Waiting { over: false });
            }
            Err(NestError::NotFound { .. }) => return Ok(Read::Skip { complete: false }),
            Err(NestError::RootUnusable { why }) => return Ok(Read::FolderGone(why)),
            Err(e) => return Ok(Read::Problem(Problem::Damaged { key: key.to_owned(), why: e.to_string() })),
        };
        self.downloads.remove(key);
        report.objects_read += 1;
        let opened = match crypto::open_prefix(&self.key, key, &bytes) {
            Ok(opened) => opened,
            Err(CryptoError::WrongKey) => {
                let id = crypto::key_id_of(&bytes).unwrap_or(self.key.key_id());
                return Ok(self.foreign_object(key, listed, id));
            }
            Err(e) => {
                state.verdict = Some(e.to_string());
                state.seen_len = listed.len;
                return Ok(Read::Records { records: Vec::new(), content: Vec::new(), state, whole: true, digest: None });
            }
        };
        // A different salt is a different object under the same key — this device lost its
        // prefix and a number was re-used. Read it from the start.
        if bytes.len() >= crypto::HEADER_BYTES {
            let salt = opened.salt.to_vec();
            if state.salt.as_ref().is_some_and(|s| *s != salt) {
                state.records = 0;
            }
            state.salt = Some(salt);
        }
        let replay = record::replay(&opened.plaintext);
        if let record::Stop::UnsupportedFormat { .. } = replay.stop {
            return Ok(Read::Newer);
        }
        if let Some(header) = &replay.header {
            if header.check_placement(device.as_record_id(), segment).is_err() {
                state.verdict = Some("its header names another device or another number".to_owned());
                state.seen_len = listed.len;
                return Ok(Read::Records { records: Vec::new(), content: Vec::new(), state, whole: true, digest: None });
            }
        }
        let complete = opened.stop == crypto::Stop::Complete && replay.stop == record::Stop::Clean;
        let damaged = opened.stop.is_damage() || replay.stop.is_damage();
        let mut records = Vec::new();
        let mut content = Vec::new();
        let mut digest = None;
        if complete {
            // Whole, so every record is folded — past any a build before this one folded from a
            // prefix (`state.records`), which are in the lattice already.
            for r in replay.records.iter().skip(state.records as usize) {
                let decoded = codec::decode(r);
                if let (Record::Insert(insert), Some(c)) = (&decoded.record, decoded.content) {
                    content.push((insert.hash.clone(), c));
                }
                records.push((RecordId::in_object(key, r.ordinal), decoded.record));
            }
            state.records = state.records.max(replay.records.len() as u32);
            state.complete = true;
            state.stalls = 0;
            state.failures = 0;
            digest = Some(self.key.segment_digest(&opened.plaintext));
        } else if damaged {
            state.failures += 1;
            if state.failures >= self.cfg.failure_polls {
                state.verdict = Some(match (&opened.stop, &replay.stop) {
                    (crypto::Stop::Unauthenticated { chunk }, _) => {
                        format!("part {} of it is damaged or was altered; none of it was applied", chunk + 1)
                    }
                    (crypto::Stop::TrailingBytes { .. }, _) => "it has bytes past its end; none of it was applied".to_owned(),
                    (_, record::Stop::Damaged { reason, .. }) => format!("it is damaged ({reason:?}); none of it was applied"),
                    _ => "it is damaged; none of it was applied".to_owned(),
                });
            }
        } else {
            // Authentic as far as it goes: whatever failed before was not damage that stayed.
            state.failures = 0;
            if listed.len == state.seen_len {
                state.stalls += 1;
            } else {
                state.stalls = 0;
            }
            if state.stalls >= self.cfg.stall_polls {
                state.verdict = Some(stalled(state.stalls));
            }
        }
        state.seen_len = listed.len;
        let whole = state.complete || state.verdict.is_some();
        Ok(Read::Records { records, content, state, whole, digest })
    }

    /// A segment sealed under another key: remembered, so it is not read again until it changes.
    /// Whether that key is set aside, or "a different sync key", the round decides once the
    /// registry has told it what this Nest's Macs set aside.
    fn foreign_object(&mut self, key: &str, listed: &NestObject, id: crypto::KeyId) -> Read {
        self.foreign.insert(key.to_owned(), (listed.len, listed.modified, id));
        Read::OtherKey(id)
    }

    /// Read a registry entry or a retirement statement — unless its length and stamp are what they
    /// were when it was last read, when the last read is the answer (review item #1). Bounded by
    /// its kind's ceiling, and never through a link.
    fn read_meta(&mut self, key: &str, shape: &Shape, listed: &NestObject, report: &mut RoundReport) -> Meta {
        if let Some(seen) = self.meta_seen.get(key) {
            if listed.modified.is_some() && seen.len == listed.len && seen.modified == listed.modified {
                return match &seen.opened {
                    Some(plain) => Meta::Opened(plain.clone()),
                    None => Meta::Other,
                };
            }
        }
        match self.nest.get_bounded(key, keys::ceiling(shape)) {
            Ok(bytes) => {
                let opened = crypto::open(&self.key, key, &bytes).ok();
                self.meta_seen.insert(key.to_owned(), MetaSeen { len: listed.len, modified: listed.modified, opened: opened.clone() });
                match opened {
                    Some(plain) => Meta::Opened(plain),
                    None => Meta::Other,
                }
            }
            Err(NestError::NotDownloaded { .. }) => {
                let _ = self.nest.request_download(key);
                report.downloads_requested += 1;
                Meta::Waiting
            }
            Err(NestError::EvictedDuringRead { .. }) => {
                report.evicted_during_read += 1;
                Meta::Waiting
            }
            Err(NestError::ChangedWhileReading { .. }) => {
                report.changed_while_reading += 1;
                Meta::Waiting
            }
            Err(_) => Meta::Other,
        }
    }

    /// "Erase synced data": retire this Nest for every Mac, remove this Mac's own objects from it,
    /// and forget this Mac's sync state. Local history is untouched.
    ///
    /// RETIRED, NOT EMPTIED, and the difference is a convergence argument. This Mac cannot remove
    /// another Mac's objects (each has one writer), and removing only its own would let a Mac that
    /// joins later read the other Macs' inserts without this Mac's tombstones — a clip deleted here
    /// would come back there. So the statement is "this Nest is over": every Mac that reads it stops
    /// syncing with the folder and removes its own objects, and the folder empties as they do. To
    /// sync again, turn sync on: it starts a new Nest under a new secret.
    pub fn retire(&mut self, now: &str) -> Result<usize, SyncError> {
        self.retire_because(now, None)
    }

    /// [`Engine::retire`], saying why — `"lost"`, for a Mac that was lost or stolen — so that the
    /// Macs that read the statement can say what happened ([`Engine::last_retirement`]).
    pub fn retire_because(&mut self, now: &str, reason: Option<&str>) -> Result<usize, SyncError> {
        let statement = Retirement { retired_at: now.to_owned(), by: self.cfg.device_name.clone(), reason: reason.map(str::to_owned) };
        // Three strings: serialising them cannot fail.
        let plain = serde_json::to_vec(&statement).unwrap_or_default();
        let key = keys::retired_key(&self.cfg.device);
        publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &key, &plain)?;
        self.last_retirement = Some(statement);
        let removed = self.remove_own_segments_and_entry()? + self.remove_blobs()?;
        self.db().forget_everything().map_err(sql)?;
        self.lattice = MergeState::default();
        self.blob_sources = None;
        self.status.state = SyncState::Off;
        Ok(removed)
    }

    /// Remove this Nest's blobs. Only for a RETIRED Nest: a blob has no single writer — any Mac
    /// holding the same flavour may have published it — so no Mac removes one while the Nest lives;
    /// once it is retired no Mac reads it again, and "Erase synced data" means the large flavours
    /// too (the images, the long texts), not only each Mac's own logs. Done by the Mac that retires
    /// it and again by each that reads the retirement, so one cut short is finished.
    ///
    /// ONLY BLOBS SEALED WITH THIS NEST'S KEY, judged by the key id in each one's header. A folder
    /// can hold a NEW Nest beside a retired one — turning sync on again after "Erase synced data"
    /// starts one there — and a Mac of the old Nest that comes back online and reads the retirement
    /// must not take the new Nest's images with it. A blob this Mac cannot read (still in iCloud,
    /// unreadable) is not known to be this Nest's, and is left.
    ///
    /// A blob this Mac's own sync state names — the content of every clip it holds — is this
    /// Nest's by its name (an HMAC under this Nest's key), so it is removed without being read:
    /// that is what reaches the ones still in iCloud, never downloaded here. Call it before the
    /// sync state is forgotten.
    pub fn remove_blobs(&self) -> Result<usize, SyncError> {
        let ours = self.key.key_id();
        let named: BTreeSet<String> = self.db().content_blob_names().map_err(sql)?.into_iter().collect();
        let mut removed = 0usize;
        // Every Mac's copies (R15: each publishes its own, under its own `devices/<uuid>/blobs/`).
        for object in self.nest.list(&keys::devices_prefix())? {
            let Some(Shape::Blob { name, .. }) = keys::recognise(&object.key) else { continue };
            // Its header says whose it is; the rest of it is not read (the review's nit).
            let this_nests = named.contains(&name)
                || self.nest.get_prefix(&object.key, crypto::HEADER_BYTES).is_ok_and(|bytes| crypto::key_id_of(&bytes) == Some(ours));
            if this_nests {
                self.nest.remove(&object.key)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// "Clear history on quit", or "Erase everything" with sync off: this Mac's own history is gone,
    /// and so must be its sync state's copy of it — while the other Macs keep theirs.
    /// [`forget_here_in`] says how. Returns how many clips were forgotten.
    pub fn forget_here(&mut self) -> Result<usize, SyncError> {
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        let n = forget_here_in(&db, &mut self.lattice).map_err(sql)?;
        let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        self.apply_pending = true;
        Ok(n)
    }

    /// Leave this Nest: remove every object under this Mac's own prefix, and replace its registry
    /// entry with a FLOOR (review item #7) — `left`, starting past every segment number this Mac
    /// used and carrying the counter it reached — so that joining this Nest again, even over a
    /// fresh database, re-uses no number another Mac has read to its end and no stamp it issued.
    /// What the service calls on "Join another Mac" for the Nest it leaves.
    ///
    /// Only while another Mac is in the Nest — the only one that can have read this one's segments
    /// or hold its stamps. The last Mac to leave removes its entry, as before: a folder of nothing
    /// but floors would still look like somebody's Nest to a Mac setting up there
    /// (`service::owners_of` reads registry headers, which say whose key, not whether it left).
    pub fn remove_own_objects(&self) -> Result<usize, SyncError> {
        let (removed, highest) = self.remove_own_segments()?;
        if !self.another_mac_is_here()? {
            self.nest.remove(&keys::registry_key(&self.cfg.device))?;
            return Ok(removed);
        }
        let db = self.db();
        let own = load_heads(&db).remove(self.cfg.device.as_str()).unwrap_or_default();
        let published = own.own_head(db.lamport().map_err(sql)?);
        let floor = db.next_segment_floor().map_err(sql)?;
        let from = published.end().max(floor).max(highest.map_or(0, |h| h.saturating_add(1)));
        let entry = DeviceEntry {
            device_id: self.cfg.device.to_string(),
            name: String::new(),
            app_version: String::new(),
            format: NEST_FORMAT,
            joined_at: String::new(),
            last_read_at: String::new(),
            head: Head { from, base: published.chain.clone(), count: 0, left: true, ..published },
            tells: Tells::default(),
        };
        let plain = devices::encode_entry(&entry)?;
        publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &keys::registry_key(&self.cfg.device), &plain)?;
        // That publish staged again: the folder goes after it.
        self.nest.clear_staging()?;
        Ok(removed)
    }

    /// Leave this folder for another (the final round's L15, "Choose folder…" while other Macs sync
    /// here): this Mac's entry says it left, as [`Engine::remove_own_objects`]'s does, and with its
    /// name, so the Macs that stay stop waiting for it and say it left rather than list it as "last
    /// synced" for ever. Its segments are not removed. Back in this folder, it is followed from
    /// there, as a Mac that left and came back is (`Tracked::adopt`).
    pub fn leave_folder(&self) -> Result<(), SyncError> {
        let db = self.db();
        let own = load_heads(&db).remove(self.cfg.device.as_str()).unwrap_or_default();
        let published = own.own_head(db.lamport().map_err(sql)?);
        let from = published.end().max(db.next_segment_floor().map_err(sql)?);
        let entry = DeviceEntry {
            device_id: self.cfg.device.to_string(),
            name: self.cfg.device_name.clone(),
            app_version: self.cfg.app_version.clone(),
            format: NEST_FORMAT,
            joined_at: String::new(),
            last_read_at: String::new(),
            head: Head { from, base: published.chain.clone(), count: 0, left: true, ..published },
            tells: Tells::default(),
        };
        let plain = devices::encode_entry(&entry)?;
        publish::publish(self.nest.as_ref(), &self.cfg.device, &self.key, &keys::registry_key(&self.cfg.device), &plain)?;
        Ok(())
    }

    /// The Macs the last round waited for because their files have all gone, sending nothing
    /// meanwhile, by the names they had (`""` for one never named here).
    pub fn holding_for(&self) -> &[String] {
        &self.holding_for
    }

    /// The Macs whose own entry says they left this folder, by id, with their last known names.
    pub fn left_here(&self) -> &BTreeMap<String, String> {
        &self.left_here
    }

    /// Whether another Mac's registry entry, one that has not left, is in the folder.
    fn another_mac_is_here(&self) -> Result<bool, SyncError> {
        for object in self.nest.list(&keys::devices_prefix())? {
            let Some(Shape::Registry { device }) = keys::recognise(&object.key) else { continue };
            if device == self.cfg.device {
                continue;
            }
            let bytes = match self.nest.get_bounded(&object.key, keys::ceiling(&Shape::Registry { device })) {
                Ok(bytes) => bytes,
                // Not on this Mac yet: it may well be a Mac that read this one's segments.
                Err(NestError::NotDownloaded { .. } | NestError::EvictedDuringRead { .. } | NestError::ChangedWhileReading { .. }) => return Ok(true),
                Err(_) => continue,
            };
            let Ok(plain) = crypto::open(&self.key, &object.key, &bytes) else { continue };
            if serde_json::from_slice::<DeviceEntry>(&plain).is_ok_and(|e| !e.head.left) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Remove every object under this Mac's own prefix and its registry file — what a Mac does when
    /// the Nest is retired, here or on another Mac: the folder empties, and a Mac that kept its
    /// head sees this one's segments gone if the retirement statement is taken away.
    fn remove_own_segments_and_entry(&self) -> Result<usize, SyncError> {
        let (removed, _) = self.remove_own_segments()?;
        self.nest.remove(&keys::registry_key(&self.cfg.device))?;
        Ok(removed)
    }

    /// Every sealed segment under this Mac's own prefix, removed; how many, and the highest log
    /// number. Not its registry entry (the callers decide), its retirement statement, or its blobs:
    /// a Mac that leaves leaves its images for the Macs still fetching them, as it did when blobs
    /// were shared, and a retirement removes them all ([`Engine::remove_blobs`]).
    fn remove_own_segments(&self) -> Result<(usize, Option<u32>), SyncError> {
        let mut removed = 0usize;
        let mut highest: Option<u32> = None;
        for object in self.nest.list(&keys::device_prefix(&self.cfg.device))? {
            if let Some(Shape::Sealed { series, segment, .. }) = keys::recognise(&object.key) {
                if series == Series::Log {
                    highest = Some(highest.map_or(segment, |h| h.max(segment)));
                }
                self.nest.remove(&object.key)?;
                removed += 1;
            }
        }
        // And its staging folder in the Nest, with what a crashed run left there (#15).
        self.nest.clear_staging()?;
        Ok((removed, highest))
    }
}

/// A retirement statement: when, by which Mac (in its own words), and why if it said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retirement {
    pub retired_at: String,
    pub by: String,
    /// `"lost"` for a Mac that was lost or stolen; absent when "Erase synced data" gave none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Engine {
    /// The retirement statement this Mac read last, or wrote, if there was one.
    pub fn last_retirement(&self) -> Option<&Retirement> {
        self.last_retirement.as_ref()
    }
}

/// Which listed copy of a blob to read (R15: one per Mac that published it): the first, by key,
/// not given up on — or, every one given up on, the first, which is looked at again when it moves.
fn blob_copy(db: &SyncDb<'_>, copies: Option<&Vec<String>>) -> Result<Option<String>, SyncError> {
    let Some(copies) = copies else { return Ok(None) };
    for key in copies {
        if db.object(key).map_err(sql)?.verdict.is_none() {
            return Ok(Some(key.clone()));
        }
    }
    Ok(copies.first().cloned())
}

/// Why a segment cut short is given up on.
fn stalled(rounds: u32) -> String {
    format!("it is on this Mac but incomplete, and has not grown in {rounds} rounds; none of it was applied")
}

/// Why a blob cut short is given up on.
const BLOB_CUT: &str = "it is shorter than what it holds and has not grown; the Mac that has it is asked to send it again";

enum Read {
    /// Read, or counted from the listing. `whole`: complete or given up on. `digest`: complete,
    /// for the device's chain.
    Records { records: Vec<(RecordId, Record)>, content: Vec<(String, ClipContent)>, state: ObjectState, whole: bool, digest: Option<[u8; 32]> },
    /// Not read: read whole before (`complete`), given up on, or gone since it was listed.
    Skip { complete: bool },
    /// Read whole before; its header was looked at and it is the same object.
    Noted { state: ObjectState },
    /// Read whole before, and shorter in the folder now.
    Shorter,
    Waiting { over: bool },
    /// Sealed under another key, whose id this is: set aside ([`Engine::set_aside_keys`]) and
    /// passed over without a word, or counted as "a different sync key" ([`Problem::WrongKey`]).
    OtherKey(crypto::KeyId),
    Newer,
    Problem(Problem),
    FolderGone(String),
}

/// Forget, on this Mac alone, every clip `lattice` holds: the history here was erased and the
/// other Macs keep theirs. In one durable transaction —
///
/// * each live clip is marked "erased here" at the highest stamp it carries (`apply::erased_here`):
///   this Mac shows it again only for a copy above that stamp, made anywhere;
/// * its text in the lattice is emptied at or below that stamp (`prune::prune_hash_below`) — the
///   property the tombstone's prune has holds with a fixed horizon, so a re-read or a late record
///   is emptied again in the commit that folds it;
/// * its cached content, its queued blobs, its records waiting in the outbox (rewritten to stubs:
///   stamps kept, text gone — `rewrite_outbox`) and its changes still queued go.
///
/// What remains, sealed with the at-rest key: each clip's content hash, ids, stamps, times, types,
/// source app, copy counts and letter — the lattice entry its tombstone or its next copy joins.
pub fn forget_here_in(db: &SyncDb<'_>, lattice: &mut MergeState) -> Result<usize, PersistError> {
    let marks: Vec<(String, u64)> = lattice
        .hashes
        .iter()
        .filter(|(_, slot)| !prune::is_dead(slot))
        .map(|(h, slot)| (h.clone(), prune::highest_stamp(slot)))
        .collect();
    // And every clip a board names that never arrived here: erased here at the stamp the board
    // named it at, so its copy — made before it was put on the board — is not shown when it
    // arrives, and the board here does not get it back (`apply::plan_with`).
    let mut unarrived: BTreeMap<String, u64> = BTreeMap::new();
    for (_, item) in lattice.items.iter().filter(|(key, item)| key.collection == local::BOARDS && item.is_live()) {
        for (field, register) in &item.fields {
            let Some(hash) = field.strip_prefix(local::MEMBER_PREFIX) else { continue };
            if !lattice.hashes.contains_key(hash) && register.value.as_set().is_some() {
                let at = unarrived.entry(hash.to_owned()).or_insert(0);
                *at = (*at).max(register.stamp.counter);
            }
        }
    }
    let mut touched = LatticeKeys::default();
    let mut forgotten = BTreeSet::new();
    for (hash, stamp) in &marks {
        if let Some(slot) = lattice.hashes.get_mut(hash) {
            prune::prune_hash_below(slot, *stamp);
        }
        touched.add_hash(hash);
        forgotten.insert(hash.clone());
    }
    let lattice = &*lattice;
    db.durably(|db| {
        db.save_entries(lattice, &touched)?;
        for (hash, stamp) in &marks {
            db.set_applied(&format!("clip {hash}"), &apply::erased_here_mark(*stamp))?;
        }
        for (hash, stamp) in &unarrived {
            db.set_applied(&format!("clip {hash}"), &apply::erased_here_mark(*stamp))?;
        }
        let doomed = forget_dead_content(db, &forgotten, &[])?;
        if !doomed.is_empty() {
            let mut queued = pending_blobs(db);
            queued.retain(|b| !doomed.contains(&b.name));
            db.set_state("pending_blobs", &serde_json::to_string(&queued).unwrap_or_default())?;
        }
        prune::rewrite_outbox(db, &forgotten, &|_| false)?;
        intake::drop_clip_intents(db)?;
        Ok(())
    })?;
    Ok(marks.len())
}

impl Engine {
    /// What the size and count budgets (`clipboard.historySize`, `clipboard.maxTotalBytes`) evicted
    /// from this Mac goes from this Mac's sync state too (final-upgrade-firstrun #13, D12): the
    /// cached content of each clip `hashes` names — every Mac's inline text and flavours, which
    /// nothing pruned, so the database grew past what the budget let the history keep — and its
    /// text in the lattice, as "Clear history on quit" forgets a clip here
    /// ([`forget_here_in`]): marked "erased here" at the highest stamp it carries, so it is shown
    /// here again only for a copy made after, anywhere, which brings its content with it. What waits
    /// to be published of it still goes — a size eviction is this Mac's alone, and stays local.
    /// Returns how many were forgotten.
    pub fn forget_evicted(&mut self, hashes: &[String]) -> Result<usize, SyncError> {
        let marks: Vec<(String, u64)> = hashes
            .iter()
            .filter_map(|hash| self.lattice.hashes.get(hash).filter(|slot| !prune::is_dead(slot)).map(|slot| (hash.clone(), prune::highest_stamp(slot))))
            .collect();
        if marks.is_empty() {
            return Ok(0);
        }
        let mut touched = LatticeKeys::default();
        let mut forgotten = BTreeSet::new();
        for (hash, stamp) in &marks {
            if let Some(slot) = self.lattice.hashes.get_mut(hash) {
                prune::prune_hash_below(slot, *stamp);
            }
            touched.add_hash(hash);
            forgotten.insert(hash.clone());
        }
        let db = SyncDb::new(&self.conn, self.key.at_rest());
        let lattice = &self.lattice;
        db.durably(|db| {
            db.save_entries(lattice, &touched)?;
            for (hash, stamp) in &marks {
                db.set_applied(&format!("clip {hash}"), &apply::erased_here_mark(*stamp))?;
            }
            forget_dead_content(db, &forgotten, &[])?;
            Ok(())
        })
        .map_err(sql)?;
        // What was overwritten is in the write-ahead log until a checkpoint (`forget_here`).
        let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(marks.len())
    }
}

/// Drop the cached content of every hash in `dead`, and say which blob names it — or this round's
/// incoming content for it — named, so the queue drops them too; the empty name is in the answer
/// when a content row was deleted. Inside the caller's transaction.
fn forget_dead_content(
    db: &SyncDb<'_>,
    dead: &BTreeSet<String>,
    incoming: &[(String, ClipContent)],
) -> Result<BTreeSet<String>, PersistError> {
    let mut doomed = BTreeSet::new();
    let blob_names = |content: &ClipContent, out: &mut BTreeSet<String>| {
        for f in &content.flavors {
            if let FlavorBody::Blob { name } = &f.body {
                out.insert(name.clone());
            }
        }
    };
    for hash in dead {
        if let Some(content) = db.content(hash)? {
            blob_names(&content, &mut doomed);
        }
        if db.delete_content(hash)? {
            // Not a blob name: the marker that a row was deleted, for the WAL truncation after.
            doomed.insert(String::new());
        }
    }
    for (hash, content) in incoming {
        if dead.contains(hash) {
            blob_names(content, &mut doomed);
        }
    }
    Ok(doomed)
}

/// The stored-state version of the prune: a lattice stored before it existed, or by a build that
/// did not run it, is pruned once at open. Bumped only if what is pruned changes.
const PRUNED_AT: &str = "1";

/// The `sync_state` key a quit sets when its erase on this Mac alone could not be done at once.
pub const FORGET_HERE_PENDING: &str = "forget_here_pending";

/// The clip a queued change brings to the Nest or edits — a capture, a seed, an un-hide that
/// publishes, a pin, a name, a letter: what a hide, a delete or an erase of it takes back from the
/// queue (`intake`'s take-back).
fn clip_of(change: &LocalChange) -> Option<&str> {
    match change {
        LocalChange::Captured { clip } | LocalChange::Seeded { clip, .. } => Some(&clip.hash),
        LocalChange::Hidden { hash, secret: false, .. }
        | LocalChange::Pinned { hash, .. }
        | LocalChange::Renamed { hash, .. }
        | LocalChange::Aliased { hash, .. } => Some(hash),
        _ => None,
    }
}

/// Every blob name this Mac's cached content names, with the clip, type and size it is a flavour
/// of — [`Engine`]'s `blob_sources` — and how many content rows that read: one per clip the
/// lattice holds.
fn index_blob_sources(db: &SyncDb<'_>, lattice: &MergeState) -> Result<(BlobSources, usize), PersistError> {
    let mut index = BTreeMap::new();
    let mut read = 0;
    for hash in lattice.hashes.keys() {
        read += 1;
        let Some(content) = db.content(hash)? else { continue };
        index_flavours(&mut index, hash, &content);
    }
    Ok((index, read))
}

/// `content`'s blob flavours, into the index of [`index_blob_sources`].
fn index_flavours(index: &mut BlobSources, hash: &str, content: &ClipContent) {
    for f in &content.flavors {
        if let FlavorBody::Blob { name } = &f.body {
            index.insert(name.clone(), (hash.to_owned(), f.uti.clone(), f.size));
        }
    }
}

/// The clip a queued change would publish the content of, or show again: a capture, a seed of a
/// clip shown here, an un-hide. What the round asks this Mac's history about before it stamps one
/// (`merge_stamp_commit`).
fn publishes_clip(change: &LocalChange) -> Option<&str> {
    match change {
        LocalChange::Captured { clip } => Some(&clip.hash),
        LocalChange::Seeded { clip, .. } if !clip.secret => Some(&clip.hash),
        LocalChange::Hidden { hash, secret: false, .. } => Some(hash),
        _ => None,
    }
}

fn pending_blobs(db: &SyncDb<'_>) -> Vec<StoredBlob> {
    db.state("pending_blobs").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn dismissed_notes(db: &SyncDb<'_>) -> BTreeSet<String> {
    db.state("notes_dismissed").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Content from two records for one hash: every flavour either names, the one with bytes winning
/// over one without. Content is not a convergence subject (`DIBS-M62` criterion 8), so this only has
/// to be sensible, and keeping a flavour some Mac has beats forgetting it.
fn merge_content(existing: Option<ClipContent>, incoming: ClipContent) -> ClipContent {
    let Some(existing) = existing else { return incoming };
    let mut by_uti: BTreeMap<String, codec::Flavor> = BTreeMap::new();
    for f in existing.flavors.into_iter().chain(incoming.flavors) {
        match by_uti.get(&f.uti) {
            Some(current) if !matches!(current.body, FlavorBody::TooLarge) => {}
            _ => {
                by_uti.insert(f.uti.clone(), f);
            }
        }
    }
    ClipContent { flavors: by_uti.into_values().collect() }
}

/// The notes the user has not dismissed, from the merge's report, the notices collection, and the
/// names the suffix rule changed (`apply::boards_and_snippets`, as this Mac's store names them).
fn notes_for(view: &ResolvedState, dismissed: &BTreeSet<String>, names: &dyn apply::NameRules) -> Vec<SyncNote> {
    let mut out = BTreeSet::new();
    for note in &view.notes {
        if let MergeNote::AliasClaimSkipped { letter, hash, reason } = note {
            if *reason != "the letter is held by a claim at a higher stamp" {
                continue;
            }
            let Some(to) = view.aliases.get(letter) else { continue };
            // Only for a clip that exists: a skipped claim on a deleted clip moved nothing visible.
            if !view.clips.contains_key(hash) {
                continue;
            }
            let id = format!("alias {letter} {hash} {to}");
            if !dismissed.contains(&id) {
                out.insert(SyncNote::AliasMoved { id, letter: letter.clone(), from_hash: hash.clone(), to_hash: to.clone() });
            }
        }
    }
    for (key, item) in &view.items {
        if key.collection == local::NOTICES && item.live {
            let id = format!("notice {}", key.id);
            if !dismissed.contains(&id) {
                out.insert(SyncNote::HistoryErased {
                    id,
                    device_name: item.fields.get("device_name").cloned().unwrap_or_default(),
                    erased_at: item.fields.get("erased_at").cloned().unwrap_or_default(),
                });
            }
        }
    }
    // A name the suffix rule changed, once per name it shows: dismissed, it is not said again until
    // the name shown changes.
    let (boards, snippets) = apply::boards_and_snippets(view, names);
    let raw = |key: super::merge::ItemKey| view.items.get(&key).and_then(|item| item.fields.get("name")).map(|n| names.clean(&key.collection, n));
    let renamed = boards
        .iter()
        .map(|b| (local::BOARDS, &b.id, &b.name, raw(super::merge::ItemKey::new(local::BOARDS, &b.id))))
        // Never a hidden snippet's: its name is not shown here either (design §5.4).
        .chain(snippets.iter().filter(|s| !s.secret).map(|s| (local::SNIPPETS, &s.id, &s.name, raw(super::merge::ItemKey::new(local::SNIPPETS, &s.id)))));
    for (collection, item_id, shown_as, raw) in renamed {
        let Some(name) = raw.filter(|name| name != shown_as) else { continue };
        let id = format!("name {collection} {item_id} {shown_as}");
        if !dismissed.contains(&id) {
            out.insert(SyncNote::NameTaken { id, collection: collection.to_owned(), name, shown_as: shown_as.clone() });
        }
    }
    out.into_iter().collect()
}
