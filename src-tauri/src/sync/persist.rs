//! Sync's state at rest: the LATTICE — never the rows — and what a round needs to survive a crash.
//!
//! # PERSIST THE LATTICE, DERIVE THE VIEW
//!
//! S1's fix made the resume point the lattice itself (`merge::ResolvedState` carries the
//! `MergeState` it was resolved from), and its module doc names the one way to undo that fix: *a
//! store that saves only the rows and rebuilds the lattice from them reintroduces the defect
//! exactly, with every test still green.* So this module stores [`MergeState`] — every claim with
//! every life, every register with its stamp, the copy vector, the tombstones, the carried records
//! with their bytes — and nothing here reads or writes `clips`. The view is derived by
//! `merge::resolve` after every load.
//!
//! The property that makes that true is `load(save(s)) == s` for EVERY `s`, not only for states a
//! fold of records can produce: `tests/sync_persist.rs` asserts it over `arb_state()`, the same
//! generator S1's join laws run over, and the partition test and the 3-5 Mac simulation now resume
//! through `load(save(..))` rather than through memory.
//!
//! # THE STORED FORM
//!
//! One row per hash, one per item, one per uninterpreted kind, each a small JSON document with a
//! format version, SEALED with the at-rest key (`crypto::AtRestKey`) and NAMED by an HMAC of what it
//! holds, so `dibs.db` lists neither a content hash nor a note id. Three choices in the JSON that
//! are frozen now that it is written to two machines' disks:
//!
//! * **`FieldValue` is serialised by NAME** — `never_set`, `set`, `cleared` — and never by its
//!   discriminant. Its declaration order is the join's order and was already wrong once (`NeverSet`
//!   was last, `e0990a0`); a stored discriminant would freeze whatever order it had that day.
//! * **A record identity is its object KEY and its replay ordinal** (`merge::RecordId`).
//! * **A carried record keeps its bytes**, as hex, so a later build can interpret it from here.
//!
//! One row per entry is also why a save is cheap: [`SyncDb::save_lattice`] rewrites only the rows
//! whose entry changed, so a pull that touched three clips writes three rows, not the history.
//!
//! # WHY THE TABLES ARE IN `dibs.db`, AND THE DDL IS HERE
//!
//! The apply step writes clip rows and its own bookkeeping, and one file lets a later change make
//! the two one transaction. The tables belong to migration 10, which the integrator merges with the
//! boards and snippets tables; [`SYNC_SCHEMA`] is the sync half, verbatim, and every test here runs
//! against it. `store/migrations.rs` is not this stream's file.
//!
//! # DURABLE BEFORE PUBLISHED — the ruling of 2026-10-28
//!
//! A Mac that crashes after publishing a segment and before persisting the counter that stamped it
//! comes back with a lower counter, and its next edit re-issues a stamp a peer has already merged:
//! two records, one `(counter, device)`, different values. The merge converges on that (S1's value
//! tie-break), but the user's edit can lose to their own earlier one. The ruling avoids it rather
//! than recovering from it: [`SyncDb::durably`] commits the counter, the stamped records and the
//! segment they will be published as in ONE transaction with `synchronous = FULL` and `fullfsync`
//! — `F_FULLFSYNC` on macOS, what survives a power cut — and only then does the engine publish.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::codec::ClipContent;
use super::crypto::{AtRestKey, CryptoError, KeyId};
use super::merge::{
    Carried, CopyVector, ExistenceClaim, FieldStamp, FieldValue, HashState, ItemKey, ItemState, Life,
    MergeState, Provenance, RecordId, Stamped, Tombstone,
};

/// The stored form's version. A row at a higher version was written by a newer version of Dibs
/// and is not read: the lattice is rebuilt from the Nest instead (see [`Loaded::unreadable`]).
pub const STORE_FORMAT: u32 = 1;

/// The sync half of migration 10, verbatim. Every table is `sync_`-prefixed and none is referenced
/// by anything outside `src/sync/`, so the integrator can append it beside the boards and snippets
/// tables without ordering constraints.
pub const SYNC_SCHEMA: &str = r#"
CREATE TABLE sync_lattice (
    name   BLOB PRIMARY KEY,
    sealed BLOB NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_intents (
    seq    INTEGER PRIMARY KEY,
    sealed BLOB NOT NULL
);
CREATE TABLE sync_outbox (
    seq     INTEGER PRIMARY KEY,
    segment INTEGER NOT NULL,
    sealed  BLOB NOT NULL
);
CREATE INDEX idx_sync_outbox_segment ON sync_outbox(segment);
CREATE TABLE sync_objects (
    key      TEXT PRIMARY KEY,
    salt     BLOB,
    records  INTEGER NOT NULL DEFAULT 0,
    complete INTEGER NOT NULL DEFAULT 0,
    seen_len INTEGER NOT NULL DEFAULT 0,
    stalls   INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    verdict  TEXT
) WITHOUT ROWID;
CREATE TABLE sync_content (
    name   BLOB PRIMARY KEY,
    sealed BLOB NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_applied (
    name        BLOB PRIMARY KEY,
    fingerprint BLOB NOT NULL
) WITHOUT ROWID;
"#;

/// How long a sync connection waits for another connection's write — a round's commit, a hook's
/// insert, the store's own — before it gives up. Every connection sync opens has one
/// ([`open_connection`]): SQLite's default is none, so a write that met a lock failed at once.
pub const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A connection to `dibs.db` for sync's own use. EVERY ONE SYNC OPENS IS OPENED HERE, so each
/// has what the store's own connection has (`store::Store::apply_pragmas`) where it matters to
/// what sync writes:
///
/// * a busy timeout ([`BUSY_TIMEOUT`]), so a hook or a flag written while a round commits waits
///   for it rather than failing;
/// * `secure_delete`, so what a hide, a prune or an erase takes out of a sync table is overwritten
///   in the file, not left in a free page;
/// * `checkpoint_fullfsync`, so a checkpoint run by a sync connection — a round's commit that
///   crosses the threshold, the `wal_checkpoint(TRUNCATE)` after an erase — reaches the disk with
///   `F_FULLFSYNC` as the store's do, and a power cut cannot leave the database half-copied back.
///
/// `tests` hold the source to it: no `Connection::open` elsewhere under `src/sync/`.
pub fn open_connection(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    configure_connection(&conn)?;
    Ok(conn)
}

/// [`open_connection`]'s settings, for a connection opened elsewhere.
pub fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "secure_delete", true)?;
    conn.pragma_update(None, "checkpoint_fullfsync", true)?;
    Ok(())
}

/// The `sync_state` keys whose values are SEALED with the at-rest key, as every other row that
/// could say something about a clip is. `pending_blobs` names clips by their content hashes (and
/// held their bytes, once); `notes_dismissed` names them in its note ids ("alias t <hash> <hash>").
/// An unkeyed SHA-256 of a short secret — a PIN copied once — is a brute force away from the secret,
/// and both outlived a hide and an erase. `not_sent` names an item a change of could not be sent —
/// a clip by its hash (D14) — and `relied_blobs` the images this Mac holds that another Mac sent.
/// The other keys are counters, flags, a folder path, a key id and a time: nothing about any clip.
pub const SEALED_STATE: &[&str] = &["pending_blobs", "notes_dismissed", "not_sent", "relied_blobs"];

/// Why the store refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistError {
    /// SQLite said no. The message is SQLite's.
    Sql(String),
    /// Sealing failed; only a broken random number generator gets here.
    Crypto(CryptoError),
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistError::Sql(why) => write!(f, "the sync state could not be saved: {why}"),
            PersistError::Crypto(e) => write!(f, "the sync state could not be sealed: {e}"),
        }
    }
}

impl std::error::Error for PersistError {}

impl From<rusqlite::Error> for PersistError {
    fn from(e: rusqlite::Error) -> Self {
        PersistError::Sql(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, PersistError>;

// ---------------------------------------------------------------------------
// The stored shapes
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct StoredStamp {
    counter: u64,
    device: String,
}

impl StoredStamp {
    fn from(stamp: &FieldStamp) -> Self {
        Self { counter: stamp.counter, device: stamp.device.clone() }
    }
    fn into_stamp(self) -> FieldStamp {
        FieldStamp { counter: self.counter, device: self.device }
    }
}

/// `FieldValue` BY NAME. See the module comment for why never by discriminant.
#[derive(Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
enum StoredValue<T> {
    NeverSet,
    Set(T),
    Cleared,
}

impl<T: Clone> StoredValue<T> {
    fn from(value: &FieldValue<T>) -> Self {
        match value {
            FieldValue::NeverSet => StoredValue::NeverSet,
            FieldValue::Set(v) => StoredValue::Set(v.clone()),
            FieldValue::Cleared => StoredValue::Cleared,
        }
    }
    fn into_value(self) -> FieldValue<T> {
        match self {
            StoredValue::NeverSet => FieldValue::NeverSet,
            StoredValue::Set(v) => FieldValue::Set(v),
            StoredValue::Cleared => FieldValue::Cleared,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredRegister<T> {
    stamp: StoredStamp,
    value: StoredValue<T>,
}

impl<T: Clone> StoredRegister<T> {
    fn from(register: &Stamped<FieldValue<T>>) -> Self {
        Self { stamp: StoredStamp::from(&register.stamp), value: StoredValue::from(&register.value) }
    }
    fn into_register(self) -> Stamped<FieldValue<T>> {
        Stamped { value: self.value.into_value(), stamp: self.stamp.into_stamp() }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredLife {
    stamp: u64,
    first_copied_at: String,
    last_copied_at: String,
    utis: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredClaim {
    id: String,
    lives: Vec<StoredLife>,
    preview: String,
    preview_stamp: StoredStamp,
    source_bundle_id: String,
    source_name: String,
    provenance_stamp: StoredStamp,
}

#[derive(Serialize, Deserialize)]
struct StoredCopy {
    device: String,
    incarnation: u64,
    count: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredTombstone {
    hash: String,
    deleted_at: String,
    stamp: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredHash {
    v: u32,
    hash: String,
    claims: Vec<StoredClaim>,
    copies: Vec<StoredCopy>,
    tombstone: Option<StoredTombstone>,
    pinned: StoredRegister<bool>,
    pin_alias: StoredRegister<String>,
    label: StoredRegister<String>,
    secret: StoredRegister<bool>,
    unparseable_meta_from: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredField {
    name: String,
    register: StoredRegister<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredItem {
    v: u32,
    collection: String,
    id: String,
    fields: Vec<StoredField>,
    removed: StoredStamp,
}

#[derive(Serialize, Deserialize)]
struct StoredCarried {
    /// The object key the record was replayed from — `RecordId`'s first half.
    key: String,
    /// Its replay ordinal — `RecordId`'s second half.
    ordinal: u32,
    flags: u8,
    payload_hex: String,
}

#[derive(Serialize, Deserialize)]
struct StoredCarriedKind {
    v: u32,
    kind: u8,
    records: Vec<StoredCarried>,
}

fn encode_hash(hash: &str, slot: &HashState) -> Vec<u8> {
    let stored = StoredHash {
        v: STORE_FORMAT,
        hash: hash.to_owned(),
        claims: slot
            .claims
            .iter()
            .map(|(id, claim)| StoredClaim {
                id: id.clone(),
                lives: claim
                    .lives
                    .iter()
                    .map(|(stamp, life)| StoredLife {
                        stamp: *stamp,
                        first_copied_at: life.first_copied_at.clone(),
                        last_copied_at: life.last_copied_at.clone(),
                        utis: life.utis.iter().cloned().collect(),
                    })
                    .collect(),
                preview: claim.preview.value.clone(),
                preview_stamp: StoredStamp::from(&claim.preview.stamp),
                source_bundle_id: claim.provenance.value.source_bundle_id.clone(),
                source_name: claim.provenance.value.source_name.clone(),
                provenance_stamp: StoredStamp::from(&claim.provenance.stamp),
            })
            .collect(),
        copies: slot
            .copies
            .components()
            .iter()
            .map(|((device, incarnation), count)| StoredCopy {
                device: device.clone(),
                incarnation: *incarnation,
                count: *count,
            })
            .collect(),
        tombstone: slot.tombstone.as_ref().map(|t| StoredTombstone {
            hash: t.hash.clone(),
            deleted_at: t.deleted_at.clone(),
            stamp: t.existence_lamport,
        }),
        pinned: StoredRegister::from(&slot.pinned),
        pin_alias: StoredRegister::from(&slot.pin_alias),
        label: StoredRegister::from(&slot.label),
        secret: StoredRegister::from(&slot.secret),
        unparseable_meta_from: slot.unparseable_meta_from.iter().cloned().collect(),
    };
    serde_json::to_vec(&stored).unwrap_or_default()
}

fn decode_hash(bytes: &[u8]) -> Option<(String, HashState)> {
    let stored: StoredHash = serde_json::from_slice(bytes).ok()?;
    if stored.v != STORE_FORMAT {
        return None;
    }
    let mut copies = CopyVector::default();
    for c in stored.copies {
        copies.observe(&c.device, c.incarnation, c.count);
    }
    let claims = stored
        .claims
        .into_iter()
        .map(|c| {
            let lives = c
                .lives
                .into_iter()
                .map(|l| {
                    (
                        l.stamp,
                        Life {
                            first_copied_at: l.first_copied_at,
                            last_copied_at: l.last_copied_at,
                            utis: l.utis.into_iter().collect(),
                        },
                    )
                })
                .collect();
            let claim = ExistenceClaim {
                lives,
                preview: Stamped { value: c.preview, stamp: c.preview_stamp.into_stamp() },
                provenance: Stamped {
                    value: Provenance { source_bundle_id: c.source_bundle_id, source_name: c.source_name },
                    stamp: c.provenance_stamp.into_stamp(),
                },
            };
            (c.id, claim)
        })
        .collect();
    let slot = HashState {
        claims,
        copies,
        tombstone: stored.tombstone.map(|t| Tombstone {
            hash: t.hash,
            deleted_at: t.deleted_at,
            existence_lamport: t.stamp,
        }),
        pinned: stored.pinned.into_register(),
        pin_alias: stored.pin_alias.into_register(),
        label: stored.label.into_register(),
        secret: stored.secret.into_register(),
        unparseable_meta_from: stored.unparseable_meta_from.into_iter().collect(),
    };
    Some((stored.hash, slot))
}

fn encode_item(key: &ItemKey, item: &ItemState) -> Vec<u8> {
    let stored = StoredItem {
        v: STORE_FORMAT,
        collection: key.collection.clone(),
        id: key.id.clone(),
        fields: item
            .fields
            .iter()
            .map(|(name, register)| StoredField { name: name.clone(), register: StoredRegister::from(register) })
            .collect(),
        removed: StoredStamp::from(&item.removed),
    };
    serde_json::to_vec(&stored).unwrap_or_default()
}

fn decode_item(bytes: &[u8]) -> Option<(ItemKey, ItemState)> {
    let stored: StoredItem = serde_json::from_slice(bytes).ok()?;
    if stored.v != STORE_FORMAT {
        return None;
    }
    let item = ItemState {
        fields: stored.fields.into_iter().map(|f| (f.name, f.register.into_register())).collect(),
        removed: stored.removed.into_stamp(),
    };
    Some((ItemKey { collection: stored.collection, id: stored.id }, item))
}

fn encode_carried(kind: u8, records: &BTreeSet<Carried>) -> Vec<u8> {
    let stored = StoredCarriedKind {
        v: STORE_FORMAT,
        kind,
        records: records
            .iter()
            .map(|c| StoredCarried {
                key: c.id.key.clone(),
                ordinal: c.id.ordinal,
                flags: c.flags,
                payload_hex: hex::encode(&c.payload),
            })
            .collect(),
    };
    serde_json::to_vec(&stored).unwrap_or_default()
}

fn decode_carried(bytes: &[u8]) -> Option<(u8, BTreeSet<Carried>)> {
    let stored: StoredCarriedKind = serde_json::from_slice(bytes).ok()?;
    if stored.v != STORE_FORMAT {
        return None;
    }
    let mut records = BTreeSet::new();
    for c in stored.records {
        records.insert(Carried {
            id: RecordId::in_object(&c.key, c.ordinal),
            flags: c.flags,
            payload: hex::decode(&c.payload_hex).ok()?,
        });
    }
    Some((stored.kind, records))
}

/// The entries a round touched — by hash, by item, by carried kind — which are the only rows its
/// commit writes. Built from the deltas the round joins (`add`), so it names exactly the entries
/// [`merge::join_into`](super::merge::join_into) can have changed, and nothing the join routes
/// is second-guessed here.
#[derive(Debug, Default)]
pub struct LatticeKeys {
    hashes: BTreeSet<String>,
    items: BTreeSet<ItemKey>,
    kinds: BTreeSet<u8>,
}

impl LatticeKeys {
    /// Every entry `delta` holds: what joining it into a lattice can change.
    pub fn add(&mut self, delta: &MergeState) {
        self.hashes.extend(delta.hashes.keys().cloned());
        self.items.extend(delta.items.keys().cloned());
        self.kinds.extend(delta.uninterpreted.keys().copied());
    }

    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty() && self.items.is_empty() && self.kinds.is_empty()
    }

    /// One hash's entry, touched by something other than a join — the prune (`sync::prune`).
    pub fn add_hash(&mut self, hash: &str) {
        self.hashes.insert(hash.to_owned());
    }

    /// The hashes touched.
    pub fn hashes(&self) -> &BTreeSet<String> {
        &self.hashes
    }
}

/// One lattice entry in its stored form, before sealing: what a row holds. Public so the fuzz target
/// can drive the reader directly; see `fuzz/fuzz_targets/sync_lattice.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Boxed: a hash's state is the large variant, and clippy's `large_enum_variant` is answered
    /// rather than silenced.
    Hash(String, Box<HashState>),
    Item(ItemKey, ItemState),
    Carried(u8, BTreeSet<Carried>),
}

/// Every entry of a lattice, with the row kind and id it is named by.
fn entries(state: &MergeState) -> Vec<(&'static str, String, Vec<u8>)> {
    let mut out = Vec::new();
    for (hash, slot) in &state.hashes {
        out.push(("hash", hash.clone(), encode_hash(hash, slot)));
    }
    for (key, item) in &state.items {
        out.push(("item", item_row_id(key), encode_item(key, item)));
    }
    for (kind, records) in &state.uninterpreted {
        out.push(("carried", kind.to_string(), encode_carried(*kind, records)));
    }
    out
}

/// What a sealed `sync_state` value starts with, before its hex ([`SEALED_STATE`]).
const SEALED_MARK: &str = "sealed:";

/// A sealed `sync_state` value's associated data: its key, so values swapped between keys do not
/// open.
fn state_aad(key: &str) -> Vec<u8> {
    format!("state {key}").into_bytes()
}

/// An item's row id: the collection's length, then the collection and the id. Length-prefixed, so
/// no two keys share one — a separator could appear in either half
/// (`two_items_that_differ_only_in_where_a_nul_falls_are_two_rows`).
fn item_row_id(key: &ItemKey) -> String {
    format!("{}:{}{}", key.collection.len(), key.collection, key.id)
}

/// Read one entry's plaintext, whatever kind of row it was. `None` for anything that is not a
/// well-formed entry at [`STORE_FORMAT`] — the reader the fuzz target drives.
pub fn decode_entry(plaintext: &[u8]) -> Option<Entry> {
    if let Some((hash, slot)) = decode_hash(plaintext) {
        return Some(Entry::Hash(hash, Box::new(slot)));
    }
    if let Some((key, item)) = decode_item(plaintext) {
        return Some(Entry::Item(key, item));
    }
    decode_carried(plaintext).map(|(kind, records)| Entry::Carried(kind, records))
}

/// One entry to its plaintext — [`decode_entry`]'s inverse, for the fuzz target's round trip.
pub fn encode_entry(entry: &Entry) -> Vec<u8> {
    match entry {
        Entry::Hash(hash, slot) => encode_hash(hash, slot),
        Entry::Item(key, item) => encode_item(key, item),
        Entry::Carried(kind, records) => encode_carried(*kind, records),
    }
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// What a load found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub state: MergeState,
    /// Rows that did not open or did not parse. Never deleted by the load — the user's data is not
    /// destroyed to recover from an error — but the engine, seeing any, re-reads every object in
    /// the Nest from the start: the lattice is a fold of the Nest plus this Mac's outbox, so it can
    /// always be rebuilt, and that is the honest recovery for a lattice it cannot trust.
    pub unreadable: usize,
}

/// The queued local changes, in authoring order, and how many rows did not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedIntents {
    pub intents: Vec<(i64, Vec<u8>)>,
    pub unreadable: usize,
}

/// One Nest object's read progress: the resume point (`DIBS-M67`, a record COUNT) and the give-up
/// bookkeeping of `sync/engine.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ObjectState {
    /// The object's salt when last read. A different salt means the object was re-sealed under the
    /// same key — a device that lost its prefix and re-used a number — and is read again from 0.
    pub salt: Option<Vec<u8>>,
    /// Records folded from it.
    pub records: u32,
    /// Sealed and fully read: never read again.
    pub complete: bool,
    /// Its length at the last read.
    pub seen_len: u64,
    /// Consecutive polls at which it was incomplete, downloaded, and its length had not moved.
    pub stalls: u32,
    /// Consecutive polls at which a chunk with all its bytes present did not authenticate.
    pub failures: u32,
    /// Why it was given up on, or `None`.
    pub verdict: Option<String>,
}

/// The sync tables of one database, sealed with one Nest's at-rest key.
pub struct SyncDb<'c> {
    conn: &'c Connection,
    key: AtRestKey,
}

impl<'c> SyncDb<'c> {
    /// The tables in `conn`, sealed with `key`. The tables must exist (migration 10, or
    /// [`SYNC_SCHEMA`] in a test).
    pub fn new(conn: &'c Connection, key: AtRestKey) -> Self {
        Self { conn, key }
    }

    /// Create the tables, for a test or a sidecar database. The app's own database gets them from
    /// migration 10.
    pub fn create_tables(conn: &Connection) -> Result<()> {
        conn.execute_batch(SYNC_SCHEMA)?;
        Ok(())
    }

    fn seal(&self, name: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        self.key.seal_row(name, plaintext).map_err(PersistError::Crypto)
    }

    /// Run `body` in one IMMEDIATE transaction with `synchronous = FULL` and `fullfsync` on, and
    /// restore the connection's own settings after — whether `body` succeeds or not. See the
    /// module comment: this is what "durable before published" means.
    ///
    /// Inside a transaction already — a batch that queues a hide — `body` runs in that one, which
    /// commits it or not.
    pub fn durably<T>(&self, body: impl FnOnce(&SyncDb<'_>) -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return body(self);
        }
        let synchronous: i64 = self.conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        let fullfsync: i64 = self.conn.query_row("PRAGMA fullfsync", [], |r| r.get(0))?;
        self.conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA fullfsync = ON;")?;
        let outcome = (|| -> Result<T> {
            let tx = Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
            let value = body(self)?;
            tx.commit()?;
            Ok(value)
        })();
        // Restored even when the body failed: the connection is the app's, not this module's.
        let restore = format!("PRAGMA synchronous = {synchronous}; PRAGMA fullfsync = {fullfsync};");
        let restored = self.conn.execute_batch(&restore);
        let value = outcome?;
        restored?;
        Ok(value)
    }

    // --- the lattice -------------------------------------------------------------------------

    /// Load the lattice. Rows that do not open or parse are counted, not deleted.
    pub fn load_lattice(&self) -> Result<Loaded> {
        let mut state = MergeState::default();
        let mut unreadable = 0usize;
        let mut stmt = self.conn.prepare("SELECT name, sealed FROM sync_lattice")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        for row in rows {
            let (name, sealed) = row?;
            let Ok(plain) = self.key.open_row(&name, &sealed) else {
                unreadable += 1;
                continue;
            };
            // The row must be named for what it holds: a row moved under another entry's name
            // opens (the name is its associated data) only if it was sealed under that name.
            match decode_entry(&plain) {
                Some(Entry::Hash(hash, slot)) if name == self.key.row_name("hash", &hash) => {
                    state.hashes.insert(hash, *slot);
                }
                Some(Entry::Item(key, item)) if name == self.key.row_name("item", &item_row_id(&key)) => {
                    state.items.insert(key, item);
                }
                Some(Entry::Carried(kind, records)) if name == self.key.row_name("carried", &kind.to_string()) => {
                    state.uninterpreted.insert(kind, records);
                }
                _ => unreadable += 1,
            }
        }
        Ok(Loaded { state, unreadable })
    }

    /// Save `after`, writing only the rows whose entry differs from `before`. Pass the default
    /// state as `before` to write every row. Entries present in `before` and absent from `after`
    /// are deleted, which a join never produces and leaving a Nest does.
    pub fn save_lattice(&self, before: &MergeState, after: &MergeState) -> Result<usize> {
        let old: BTreeMap<(&'static str, String), Vec<u8>> =
            entries(before).into_iter().map(|(kind, id, bytes)| ((kind, id), bytes)).collect();
        let mut written = 0usize;
        let mut kept = BTreeSet::new();
        for (kind, id, bytes) in entries(after) {
            kept.insert((kind, id.clone()));
            if old.get(&(kind, id.clone())) == Some(&bytes) {
                continue;
            }
            let name = self.key.row_name(kind, &id);
            let sealed = self.seal(&name, &bytes)?;
            self.conn.execute(
                "INSERT INTO sync_lattice (name, sealed) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET sealed = excluded.sealed",
                params![name, sealed],
            )?;
            written += 1;
        }
        for (kind, id) in old.keys() {
            if !kept.contains(&(*kind, id.clone())) {
                self.conn
                    .execute("DELETE FROM sync_lattice WHERE name = ?1", params![self.key.row_name(kind, id)])?;
                written += 1;
            }
        }
        Ok(written)
    }

    /// Write the rows for the entries `touched` names, as `state` holds them. A round's commit: a
    /// join only ever adds or raises, so no entry it touched is absent and nothing is deleted.
    pub fn save_entries(&self, state: &MergeState, touched: &LatticeKeys) -> Result<usize> {
        let mut written = 0usize;
        let mut put = |kind: &'static str, id: &str, bytes: Vec<u8>| -> Result<()> {
            let name = self.key.row_name(kind, id);
            let sealed = self.seal(&name, &bytes)?;
            self.conn.execute(
                "INSERT INTO sync_lattice (name, sealed) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET sealed = excluded.sealed",
                params![name, sealed],
            )?;
            written += 1;
            Ok(())
        };
        for hash in &touched.hashes {
            if let Some(slot) = state.hashes.get(hash) {
                put("hash", hash, encode_hash(hash, slot))?;
            }
        }
        for key in &touched.items {
            if let Some(item) = state.items.get(key) {
                put("item", &item_row_id(key), encode_item(key, item))?;
            }
        }
        for kind in &touched.kinds {
            if let Some(records) = state.uninterpreted.get(kind) {
                put("carried", &kind.to_string(), encode_carried(*kind, records))?;
            }
        }
        Ok(written)
    }

    /// Whether the lattice, as committed, has an entry for `hash`: one point lookup, no decrypt.
    pub fn knows_hash(&self, hash: &str) -> Result<bool> {
        let name = self.key.row_name("hash", hash);
        Ok(self.conn.query_row("SELECT 1 FROM sync_lattice WHERE name = ?1", params![name], |_| Ok(())).optional()?.is_some())
    }

    /// One hash's entry as committed, read on its own: what a hook judges a change against
    /// (`sync::intake`) without the whole lattice in memory. `None` for a hash the lattice has no
    /// entry for, and for a row that does not open or is not that hash's.
    pub fn load_hash(&self, hash: &str) -> Result<Option<HashState>> {
        let name = self.key.row_name("hash", hash);
        Ok(self.load_row(&name)?.and_then(|plain| match decode_entry(&plain) {
            Some(Entry::Hash(h, slot)) if h == hash => Some(*slot),
            _ => None,
        }))
    }

    /// One item's entry as committed, read on its own, as [`SyncDb::load_hash`] reads a hash's.
    pub fn load_item(&self, key: &ItemKey) -> Result<Option<ItemState>> {
        let name = self.key.row_name("item", &item_row_id(key));
        Ok(self.load_row(&name)?.and_then(|plain| match decode_entry(&plain) {
            Some(Entry::Item(k, item)) if k == *key => Some(item),
            _ => None,
        }))
    }

    fn load_row(&self, name: &[u8]) -> Result<Option<Vec<u8>>> {
        let sealed: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT sealed FROM sync_lattice WHERE name = ?1", params![name], |r| r.get(0))
            .optional()?;
        Ok(sealed.and_then(|s| self.key.open_row(name, &s).ok()))
    }

    // --- small state -------------------------------------------------------------------------

    /// A `sync_state` value. One of [`SEALED_STATE`] is opened with the at-rest key: `None` when it
    /// does not open (another Nest's), and the value as stored when it is not sealed at all —
    /// written by a build before it was, and sealed at its next write.
    pub fn state(&self, key: &str) -> Result<Option<String>> {
        let stored: Option<String> =
            self.conn.query_row("SELECT value FROM sync_state WHERE key = ?1", params![key], |r| r.get(0)).optional()?;
        let Some(stored) = stored else { return Ok(None) };
        if !SEALED_STATE.contains(&key) {
            return Ok(Some(stored));
        }
        let Some(sealed) = stored.strip_prefix(SEALED_MARK).and_then(|h| hex::decode(h).ok()) else {
            return Ok(Some(stored));
        };
        Ok(self.key.open_row(&state_aad(key), &sealed).ok().and_then(|plain| String::from_utf8(plain).ok()))
    }

    pub fn set_state(&self, key: &str, value: &str) -> Result<()> {
        let stored = if SEALED_STATE.contains(&key) {
            format!("{SEALED_MARK}{}", hex::encode(self.seal(&state_aad(key), value.as_bytes())?))
        } else {
            value.to_owned()
        };
        self.conn.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, stored],
        )?;
        Ok(())
    }

    /// Remove a `sync_state` value.
    pub fn clear_state(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM sync_state WHERE key = ?1", params![key])?;
        Ok(())
    }

    fn state_u64(&self, key: &str) -> Result<u64> {
        Ok(self.state(key)?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// The Lamport counter as last made durable.
    pub fn lamport(&self) -> Result<u64> {
        self.state_u64("lamport")
    }

    /// Raise the stored counter; never lowers it, whatever the caller passes.
    pub fn raise_lamport(&self, to: u64) -> Result<()> {
        let current = self.lamport()?;
        self.set_state("lamport", &current.max(to).to_string())
    }

    /// This device's next segment number, as last made durable: `publish::next_segment`'s floor.
    pub fn next_segment_floor(&self) -> Result<u32> {
        Ok(self.state_u64("next_segment")? as u32)
    }

    pub fn raise_next_segment_floor(&self, to: u32) -> Result<()> {
        let current = self.next_segment_floor()?;
        self.set_state("next_segment", &current.max(to).to_string())
    }

    /// The key id the stored rows were sealed for. A different one means the rows belong to a
    /// Nest this Mac no longer holds the key to — see [`SyncDb::forget_everything`].
    pub fn key_id(&self) -> Result<Option<String>> {
        self.state("key_id")
    }

    pub fn set_key_id(&self, id: KeyId) -> Result<()> {
        self.set_state("key_id", &id.to_hex())
    }

    // --- intents: local changes not yet stamped ----------------------------------------------

    /// Record a local change, sealed — it may carry a clip's preview and content.
    ///
    /// SEQUENCE NUMBERS ARE NEVER REUSED: one past the highest ever issued (`intent_seq`), not past
    /// the highest still queued. A round drops what it stamped by "every intent through N"; a hide
    /// that took back intent N and was queued as a new N would be dropped with it, unsent. One
    /// transaction of its own when called outside one, because the service queues on a connection
    /// of its own while a round commits on another.
    pub fn push_intent(&self, plaintext: &[u8]) -> Result<i64> {
        let body = || -> Result<i64> {
            let max: i64 = self.conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM sync_intents", [], |r| r.get(0))?;
            let issued = self.state_u64("intent_seq")? as i64;
            let next = max.max(issued) + 1;
            self.set_state("intent_seq", &next.to_string())?;
            let sealed = self.seal(format!("intent {next}").as_bytes(), plaintext)?;
            self.conn.execute("INSERT INTO sync_intents (seq, sealed) VALUES (?1, ?2)", params![next, sealed])?;
            Ok(next)
        };
        if !self.conn.is_autocommit() {
            return body();
        }
        let tx = Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
        let seq = body()?;
        tx.commit()?;
        Ok(seq)
    }

    /// Every pending intent in authoring order. One that does not open is skipped and counted.
    pub fn intents(&self) -> Result<QueuedIntents> {
        let mut stmt = self.conn.prepare("SELECT seq, sealed FROM sync_intents ORDER BY seq")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let (mut out, mut bad) = (Vec::new(), 0usize);
        for row in rows {
            let (seq, sealed) = row?;
            match self.key.open_row(format!("intent {seq}").as_bytes(), &sealed) {
                Ok(plain) => out.push((seq, plain)),
                Err(_) => bad += 1,
            }
        }
        Ok(QueuedIntents { intents: out, unreadable: bad })
    }

    /// Drop these intents: what a hide or a delete takes back (`sync::intake`).
    pub fn drop_intents(&self, seqs: &[i64]) -> Result<()> {
        let mut stmt = self.conn.prepare("DELETE FROM sync_intents WHERE seq = ?1")?;
        for seq in seqs {
            stmt.execute(params![seq])?;
        }
        Ok(())
    }

    /// The first `limit` intents in authoring order: what one round stamps.
    pub fn intents_first(&self, limit: usize) -> Result<QueuedIntents> {
        let mut stmt = self.conn.prepare("SELECT seq, sealed FROM sync_intents ORDER BY seq LIMIT ?1")?;
        let rows = stmt.query_map(params![limit as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let (mut out, mut bad) = (Vec::new(), 0usize);
        for row in rows {
            let (seq, sealed) = row?;
            match self.key.open_row(format!("intent {seq}").as_bytes(), &sealed) {
                Ok(plain) => out.push((seq, plain)),
                Err(_) => bad += 1,
            }
        }
        Ok(QueuedIntents { intents: out, unreadable: bad })
    }

    /// How many intents are queued.
    pub fn intent_count(&self) -> Result<usize> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM sync_intents", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// The oldest queued intent's number and how many are queued: what a cache of the queue checks
    /// itself against after a round stamped part of it (`intake::QueueCache::after_round`).
    pub fn intent_span(&self) -> Result<(Option<i64>, usize)> {
        Ok(self.conn.query_row("SELECT MIN(seq), COUNT(*) FROM sync_intents", [], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)? as usize))
        })?)
    }

    /// The queued changes' numbers up to `seq`: what a round that read the queue finds still there
    /// when it commits — one a hook took back meanwhile is not (`Engine::round`).
    pub fn intent_seqs_through(&self, seq: i64) -> Result<BTreeSet<i64>> {
        let mut stmt = self.conn.prepare("SELECT seq FROM sync_intents WHERE seq <= ?1")?;
        let seqs = stmt.query_map(params![seq], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<BTreeSet<i64>>>()?;
        Ok(seqs)
    }

    pub fn drop_intents_through(&self, seq: i64) -> Result<()> {
        self.conn.execute("DELETE FROM sync_intents WHERE seq <= ?1", params![seq])?;
        Ok(())
    }

    // --- the outbox: stamped records waiting to be published ---------------------------------

    /// Queue one framed record (its kind byte then its payload) for `segment`.
    pub fn push_outbox(&self, segment: u32, framed: &[u8]) -> Result<()> {
        let next: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM sync_outbox", [], |r| r.get(0))?;
        let sealed = self.seal(format!("outbox {next}").as_bytes(), framed)?;
        self.conn.execute(
            "INSERT INTO sync_outbox (seq, segment, sealed) VALUES (?1, ?2, ?3)",
            params![next, segment, sealed],
        )?;
        Ok(())
    }

    /// The queued records, by segment, in order.
    pub fn outbox(&self) -> Result<BTreeMap<u32, Vec<Vec<u8>>>> {
        let mut stmt = self.conn.prepare("SELECT seq, segment, sealed FROM sync_outbox ORDER BY seq")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, r.get::<_, Vec<u8>>(2)?))
        })?;
        let mut out: BTreeMap<u32, Vec<Vec<u8>>> = BTreeMap::new();
        for row in rows {
            let (seq, segment, sealed) = row?;
            if let Ok(plain) = self.key.open_row(format!("outbox {seq}").as_bytes(), &sealed) {
                out.entry(segment).or_default().push(plain);
            }
        }
        Ok(out)
    }

    /// One segment's queued records, in order, read as they are NOW: what the publish seals, read
    /// just before it seals them, so a hide that rewrote the outbox while earlier segments were
    /// being written is in what is sealed (`sync::intake`, a hide).
    pub fn outbox_segment(&self, segment: u32) -> Result<Vec<Vec<u8>>> {
        let mut stmt = self.conn.prepare("SELECT seq, sealed FROM sync_outbox WHERE segment = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(params![segment], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, sealed) = row?;
            if let Ok(plain) = self.key.open_row(format!("outbox {seq}").as_bytes(), &sealed) {
                out.push(plain);
            }
        }
        Ok(out)
    }

    /// Every queued record with its sequence number, in order: what an erase rewrites
    /// (`engine::rewrite_outbox`).
    pub fn outbox_entries(&self) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut stmt = self.conn.prepare("SELECT seq, sealed FROM sync_outbox ORDER BY seq")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, sealed) = row?;
            if let Ok(plain) = self.key.open_row(format!("outbox {seq}").as_bytes(), &sealed) {
                out.push((seq, plain));
            }
        }
        Ok(out)
    }

    /// Replace one queued record's bytes, keeping its place and its segment.
    pub fn replace_outbox(&self, seq: i64, framed: &[u8]) -> Result<()> {
        let sealed = self.seal(format!("outbox {seq}").as_bytes(), framed)?;
        self.conn.execute("UPDATE sync_outbox SET sealed = ?2 WHERE seq = ?1", params![seq, sealed])?;
        Ok(())
    }

    pub fn clear_outbox(&self, segment: u32) -> Result<()> {
        self.conn.execute("DELETE FROM sync_outbox WHERE segment = ?1", params![segment])?;
        Ok(())
    }

    // --- read progress ----------------------------------------------------------------------

    pub fn object(&self, key: &str) -> Result<ObjectState> {
        Ok(self
            .conn
            .query_row(
                "SELECT salt, records, complete, seen_len, stalls, failures, verdict
                 FROM sync_objects WHERE key = ?1",
                params![key],
                |r| {
                    Ok(ObjectState {
                        salt: r.get(0)?,
                        records: r.get(1)?,
                        complete: r.get::<_, i64>(2)? != 0,
                        seen_len: r.get::<_, i64>(3)? as u64,
                        stalls: r.get(4)?,
                        failures: r.get(5)?,
                        verdict: r.get(6)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_object(&self, key: &str, o: &ObjectState) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync_objects (key, salt, records, complete, seen_len, stalls, failures, verdict)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(key) DO UPDATE SET salt = excluded.salt, records = excluded.records,
               complete = excluded.complete, seen_len = excluded.seen_len, stalls = excluded.stalls,
               failures = excluded.failures, verdict = excluded.verdict",
            params![key, o.salt, o.records, o.complete as i64, o.seen_len as i64, o.stalls, o.failures, o.verdict],
        )?;
        Ok(())
    }

    /// The blobs this Mac published and has not read back since, with the sealed length each was
    /// published at: what step 6b of a round compares the folder's listing with, to find one cut.
    pub fn published_blobs(&self) -> Result<Vec<(String, u64)>> {
        let mut stmt = self.conn.prepare(
            // Every Mac's blobs are under its own `devices/<uuid>/blobs/` (providers.md R15); the
            // engine reads its own out of these.
            "SELECT key, seen_len FROM sync_objects WHERE complete = 1 AND verdict IS NULL AND seen_len > 0 AND key LIKE 'devices/%/blobs/%' ORDER BY key",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Every object with a verdict: what the status line reports as a problem.
    pub fn given_up(&self) -> Result<Vec<(String, String)>> {
        let mut stmt =
            self.conn.prepare("SELECT key, verdict FROM sync_objects WHERE verdict IS NOT NULL ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Forget every resume point, so the next pull re-reads the whole Nest — the recovery for a
    /// lattice that did not load.
    pub fn reset_objects(&self) -> Result<()> {
        self.conn.execute("DELETE FROM sync_objects", [])?;
        Ok(())
    }

    // --- content and the apply's bookkeeping -------------------------------------------------

    pub fn put_content(&self, hash: &str, content: &ClipContent) -> Result<()> {
        let name = self.key.row_name("content", hash);
        let plain = serde_json::to_vec(content).unwrap_or_default();
        let sealed = self.seal(&name, &plain)?;
        self.conn.execute(
            "INSERT INTO sync_content (name, sealed) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET sealed = excluded.sealed",
            params![name, sealed],
        )?;
        Ok(())
    }

    /// Forget the content cached for `hash`: a clip every Mac has deleted (`sync::prune`). Returns
    /// whether there was any.
    pub fn delete_content(&self, hash: &str) -> Result<bool> {
        let name = self.key.row_name("content", hash);
        Ok(self.conn.execute("DELETE FROM sync_content WHERE name = ?1", params![name])? > 0)
    }

    /// Every blob name the cached content names: what a retired Nest's blobs are, by name.
    pub fn content_blob_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT name, sealed FROM sync_content")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (name, sealed) = row?;
            let Ok(plain) = self.key.open_row(&name, &sealed) else { continue };
            let Ok(content) = serde_json::from_slice::<ClipContent>(&plain) else { continue };
            for f in content.flavors {
                if let super::codec::FlavorBody::Blob { name } = f.body {
                    out.push(name);
                }
            }
        }
        Ok(out)
    }

    pub fn content(&self, hash: &str) -> Result<Option<ClipContent>> {
        let name = self.key.row_name("content", hash);
        let sealed: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT sealed FROM sync_content WHERE name = ?1", params![name], |r| r.get(0))
            .optional()?;
        Ok(sealed
            .and_then(|s| self.key.open_row(&name, &s).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok()))
    }

    /// The fingerprint of what the apply last wrote for `subject`, so a pull applies only what
    /// changed and an evicted clip is not brought back by a pull that changed nothing about it.
    pub fn applied(&self, subject: &str) -> Result<Option<Vec<u8>>> {
        let name = self.key.row_name("applied", subject);
        Ok(self
            .conn
            .query_row("SELECT fingerprint FROM sync_applied WHERE name = ?1", params![name], |r| r.get(0))
            .optional()?)
    }

    pub fn set_applied(&self, subject: &str, fingerprint: &[u8]) -> Result<()> {
        let name = self.key.row_name("applied", subject);
        self.conn.execute(
            "INSERT INTO sync_applied (name, fingerprint) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET fingerprint = excluded.fingerprint",
            params![name, fingerprint],
        )?;
        Ok(())
    }

    /// Empty every sync table: leaving a Nest, or finding rows sealed for another one. Nothing here
    /// is the user's data in the sense `AGENTS.md` §1.6 protects — every row is derived from a Nest
    /// or is a queued copy of a change already made to `dibs.db` — and rows sealed with a key this
    /// Mac no longer holds cannot be read by anyone.
    pub fn forget_everything(&self) -> Result<()> {
        self.conn.execute_batch(
            "DELETE FROM sync_lattice; DELETE FROM sync_state; DELETE FROM sync_intents;
             DELETE FROM sync_outbox; DELETE FROM sync_objects; DELETE FROM sync_content;
             DELETE FROM sync_applied;",
        )?;
        Ok(())
    }
}

/// The lattice as committed, read a row at a time: what a hook's change is judged against
/// (`sync::intake`), so the service's door needs no copy of the lattice in memory — and never holds
/// one a round behind. A row that does not open is no entry.
impl super::local::Held for SyncDb<'_> {
    fn get(&self, key: &ItemKey) -> Option<std::borrow::Cow<'_, ItemState>> {
        self.load_item(key).ok().flatten().map(std::borrow::Cow::Owned)
    }

    fn hash(&self, hash: &str) -> Option<super::local::HashFacts> {
        self.load_hash(hash).ok().flatten().map(|slot| super::local::HashFacts::of(&slot))
    }
}

impl fmt::Debug for SyncDb<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyncDb")
    }
}

/// `load(save(state))`, through a fresh in-memory database: the round trip the tests assert and
/// the simulation resumes through. Public because `tests/sync_convergence.rs` uses it as the resume
/// point; it is exactly the path the engine takes, minus the file.
pub fn round_trip(state: &MergeState, key: &AtRestKey) -> Result<MergeState> {
    let conn = Connection::open_in_memory()?;
    SyncDb::create_tables(&conn)?;
    let db = SyncDb::new(&conn, key.clone());
    db.save_lattice(&MergeState::default(), state)?;
    let loaded = db.load_lattice()?;
    if loaded.unreadable > 0 {
        return Err(PersistError::Sql(format!("{} rows did not read back", loaded.unreadable)));
    }
    Ok(loaded.state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::crypto::NestKey;
    use crate::sync::merge::{accumulate, Field, FieldEdit, Insert, ItemEdit, Literal, Record};

    fn db_with_key() -> (Connection, NestKey) {
        let conn = Connection::open_in_memory().expect("memory");
        SyncDb::create_tables(&conn).expect("tables");
        (conn, NestKey::generate().expect("random"))
    }

    fn sample() -> MergeState {
        let insert = Insert {
            hash: "sha-x".into(),
            id: "id-a".into(),
            copy_count: 2,
            incarnation: 0,
            first_copied_at: "2026-10-01T00:00:00.000Z".into(),
            last_copied_at: "2026-10-02T00:00:00.000Z".into(),
            existence_lamport: 4,
            utis: ["public.utf8-plain-text".to_owned()].into_iter().collect(),
            preview: "the deploy token sk-live-8f2b".into(),
            provenance: Provenance { source_bundle_id: "com.apple.Terminal".into(), source_name: "Terminal".into() },
            pinned: true,
            pin_alias: Some("t".into()),
            meta_json: r#"{"label":"deploy"}"#.into(),
        };
        accumulate(&[
            (RecordId::new("aaa", 0, 0), Record::Insert(Box::new(insert))),
            (
                RecordId::new("bbb", 0, 0),
                Record::FieldEdit(FieldEdit { hash: "sha-x".into(), field: Field::Secret, value: Some(Literal::Bool(true)), counter: 5 }),
            ),
            (
                RecordId::new("bbb", 0, 1),
                Record::ItemEdit(ItemEdit { item: ItemKey::new("notes", "n1"), field: "body".into(), value: Some("my note".into()), counter: 6 }),
            ),
            (RecordId::new("ccc", 2, 3), Record::Unknown { kind: 99, flags: 0x10, payload: b"\x00\xffa future".to_vec() }),
        ])
    }

    #[test]
    fn a_saved_lattice_loads_back_exactly_and_nothing_readable_is_in_the_file() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        let state = sample();
        assert_eq!(db.save_lattice(&MergeState::default(), &state).expect("saves"), 3);
        let loaded = db.load_lattice().expect("loads");
        assert_eq!(loaded.unreadable, 0);
        assert_eq!(loaded.state, state);

        // ENCRYPTED AT REST: no preview, label, note, hash or device id in any stored byte.
        let mut stmt = conn.prepare("SELECT name, sealed FROM sync_lattice").expect("prepare");
        let rows: Vec<(Vec<u8>, Vec<u8>)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).expect("query").map(|r| r.expect("row")).collect();
        for (name, sealed) in rows {
            for needle in [&b"sk-live"[..], b"deploy", b"my note", b"sha-x", b"aaa", b"never_set", b"a future"] {
                assert!(!sealed.windows(needle.len()).any(|w| w == needle), "{:?} in a row", String::from_utf8_lossy(needle));
                assert!(!name.windows(needle.len()).any(|w| w == needle));
            }
        }
    }

    /// Two items whose collection and id differ only in where a NUL falls are two rows, not one:
    /// the row name is not a concatenation two keys can share.
    #[test]
    fn two_items_that_differ_only_in_where_a_nul_falls_are_two_rows() {
        use crate::sync::merge::{ItemKey, ItemState};
        let key = NestKey::generate().expect("random").at_rest();
        let mut state = MergeState::default();
        state.items.insert(ItemKey::new("a\u{0}b", "c"), ItemState::default());
        state.items.insert(ItemKey::new("a", "b\u{0}c"), ItemState::default());
        assert_eq!(round_trip(&state, &key).expect("round trips"), state);
    }

    #[test]
    fn a_second_save_writes_only_the_rows_that_changed() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        let before = sample();
        db.save_lattice(&MergeState::default(), &before).expect("saves");
        let mut after = before.clone();
        after.hashes.get_mut("sha-x").expect("present").label.value = FieldValue::Cleared;
        assert_eq!(db.save_lattice(&before, &after).expect("saves"), 1, "one changed entry, one row");
        assert_eq!(db.save_lattice(&after, &after).expect("saves"), 0, "nothing changed, nothing written");
        assert_eq!(db.load_lattice().expect("loads").state, after);
    }

    #[test]
    fn a_tampered_or_foreign_row_is_counted_and_not_believed() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        db.save_lattice(&MergeState::default(), &sample()).expect("saves");
        // Flip one byte of one row's ciphertext.
        let name: Vec<u8> = conn.query_row("SELECT name FROM sync_lattice LIMIT 1", [], |r| r.get(0)).expect("a row");
        let mut sealed: Vec<u8> = conn.query_row("SELECT sealed FROM sync_lattice WHERE name = ?1", params![name], |r| r.get(0)).expect("a row");
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        conn.execute("UPDATE sync_lattice SET sealed = ?1 WHERE name = ?2", params![sealed, name]).expect("tamper");
        let loaded = db.load_lattice().expect("loads");
        assert_eq!(loaded.unreadable, 1, "the tampered row is counted");
        assert_eq!(loaded.state.hashes.len() + loaded.state.items.len() + loaded.state.uninterpreted.len(), 2);
        // The row is still there: a load never deletes.
        let rows: i64 = conn.query_row("SELECT COUNT(*) FROM sync_lattice", [], |r| r.get(0)).expect("count");
        assert_eq!(rows, 3);
        // Another Nest's key reads nothing at all.
        let other = SyncDb::new(&conn, NestKey::generate().expect("random").at_rest());
        let loaded = other.load_lattice().expect("loads");
        assert_eq!(loaded.unreadable, 3);
        assert_eq!(loaded.state, MergeState::default());
    }

    #[test]
    fn a_row_moved_under_another_entrys_name_is_not_believed() {
        let (conn, key) = db_with_key();
        let rest = key.at_rest();
        let db = SyncDb::new(&conn, rest.clone());
        db.save_lattice(&MergeState::default(), &sample()).expect("saves");
        // Re-seal the item's plaintext under the hash's name: it opens (the name is its AAD), and
        // must still be refused, because it is not the entry that name is for.
        let item_name = rest.row_name("item", &item_row_id(&ItemKey::new("notes", "n1")));
        let hash_name = rest.row_name("hash", "sha-x");
        let sealed: Vec<u8> = conn.query_row("SELECT sealed FROM sync_lattice WHERE name = ?1", params![item_name], |r| r.get(0)).expect("row");
        let plain = rest.open_row(&item_name, &sealed).expect("opens");
        let moved = rest.seal_row(&hash_name, &plain).expect("seals");
        conn.execute("UPDATE sync_lattice SET sealed = ?1 WHERE name = ?2", params![moved, hash_name]).expect("move");
        let loaded = db.load_lattice().expect("loads");
        assert_eq!(loaded.unreadable, 1);
        assert!(!loaded.state.hashes.contains_key("sha-x"));
    }

    #[test]
    fn the_counter_only_rises_and_survives_in_the_table() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        // The app's own setting (`store::apply_pragmas`), which `durably` must hand back.
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA fullfsync = OFF;").expect("pragma");
        assert_eq!(db.lamport().expect("reads"), 0);
        db.durably(|db| db.raise_lamport(41)).expect("commits");
        db.raise_lamport(7).expect("a lower value is ignored");
        assert_eq!(db.lamport().expect("reads"), 41);
        // And `durably` restored the connection's own settings.
        let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0)).expect("pragma");
        let fullfsync: i64 = conn.query_row("PRAGMA fullfsync", [], |r| r.get(0)).expect("pragma");
        assert_eq!((synchronous, fullfsync), (1, 0), "FULL and fullfsync must not outlive the transaction");
    }

    #[test]
    fn a_durable_body_that_fails_commits_nothing() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        let err = db.durably(|db| {
            db.raise_lamport(99)?;
            Err::<(), _>(PersistError::Sql("the publish was refused".into()))
        });
        assert!(err.is_err());
        assert_eq!(db.lamport().expect("reads"), 0, "rolled back with the body");
    }

    #[test]
    fn intents_and_the_outbox_are_sealed_ordered_and_cleared_by_their_own_keys() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        let a = db.push_intent(b"captured: the deploy token").expect("push");
        let b = db.push_intent(b"pinned").expect("push");
        assert!(a < b);
        let queued = db.intents().expect("reads");
        assert_eq!(queued.unreadable, 0);
        assert_eq!(queued.intents.iter().map(|(_, p)| p.as_slice()).collect::<Vec<_>>(), vec![&b"captured: the deploy token"[..], b"pinned"]);
        db.drop_intents_through(a).expect("drops");
        assert_eq!(db.intents().expect("reads").intents.len(), 1);

        db.push_outbox(3, b"\x01{one}").expect("push");
        db.push_outbox(4, b"\x02{two}").expect("push");
        db.push_outbox(3, b"\x03{three}").expect("push");
        let outbox = db.outbox().expect("reads");
        assert_eq!(outbox[&3], vec![b"\x01{one}".to_vec(), b"\x03{three}".to_vec()]);
        db.clear_outbox(3).expect("clears");
        assert_eq!(db.outbox().expect("reads").keys().copied().collect::<Vec<_>>(), vec![4]);

        let raw: Vec<u8> = conn.query_row("SELECT sealed FROM sync_intents LIMIT 1", [], |r| r.get(0)).expect("row");
        assert!(!raw.windows(6).any(|w| w == b"pinned"), "an intent is sealed at rest");
    }

    #[test]
    fn resume_points_and_verdicts_round_trip() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        let k = "devices/aa11bb22-cc33-dd44-ee55-ff6677889900/log-000001.dibs";
        assert_eq!(db.object(k).expect("reads"), ObjectState::default());
        let o = ObjectState { salt: Some(vec![1; 32]), records: 9, complete: false, seen_len: 4096, stalls: 2, failures: 1, verdict: Some("damaged".into()) };
        db.set_object(k, &o).expect("writes");
        assert_eq!(db.object(k).expect("reads"), o);
        assert_eq!(db.given_up().expect("reads"), vec![(k.to_owned(), "damaged".to_owned())]);
        db.reset_objects().expect("resets");
        assert_eq!(db.object(k).expect("reads"), ObjectState::default());
    }

    /// Migration 10 creates what `SYNC_SCHEMA` creates: the app's database, migrated, holds every
    /// sync table with the columns this module reads, so the engine runs on it as on a test's.
    #[test]
    fn a_store_at_the_latest_version_holds_every_sync_table() {
        let store = crate::store::Store::open_in_memory().expect("a migrated store");
        let conn = store.conn();
        let tables = |conn: &Connection, sql: &str| -> Vec<(String, String)> {
            let mut stmt = conn.prepare(sql).expect("prepare");
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).expect("query").map(|r| r.expect("row")).collect()
        };
        let columns_sql = "SELECT m.name, group_concat(p.name, ',') FROM sqlite_master m, pragma_table_info(m.name) p \
                           WHERE m.type = 'table' AND m.name LIKE 'sync_%' GROUP BY m.name ORDER BY m.name";
        let migrated = tables(&conn, columns_sql);
        let fresh = Connection::open_in_memory().expect("memory");
        SyncDb::create_tables(&fresh).expect("tables");
        assert_eq!(migrated, tables(&fresh, columns_sql), "migration 10 and SYNC_SCHEMA disagree");
        assert_eq!(migrated.len(), 7);
        let key = NestKey::generate().expect("random");
        let db = SyncDb::new(&conn, key.at_rest());
        db.save_lattice(&MergeState::default(), &sample()).expect("saves into the app's own database");
        assert_eq!(db.load_lattice().expect("loads").state, sample());
    }

    #[test]
    fn forgetting_everything_leaves_every_sync_table_empty() {
        let (conn, key) = db_with_key();
        let db = SyncDb::new(&conn, key.at_rest());
        db.save_lattice(&MergeState::default(), &sample()).expect("saves");
        db.raise_lamport(5).expect("raises");
        db.push_intent(b"x").expect("push");
        db.push_outbox(0, b"y").expect("push");
        db.set_object("k", &ObjectState::default()).expect("writes");
        db.put_content("sha-x", &ClipContent::default()).expect("writes");
        db.set_applied("clip sha-x", b"f").expect("writes");
        db.forget_everything().expect("forgets");
        for table in ["sync_lattice", "sync_state", "sync_intents", "sync_outbox", "sync_objects", "sync_content", "sync_applied"] {
            let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).expect("count");
            assert_eq!(n, 0, "{table}");
        }
    }
}
