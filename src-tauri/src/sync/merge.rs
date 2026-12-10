//! The sync merge engine: a pure function from a set of records to a resolved state.
//!
//! PURITY IS THE CONTRACT OF THIS FILE and it is meant to become a lint
//! (`DIBS-M66` criterion 6, `DIBS-M66-two-macs-reach-the-same-history-whatever-order-they-read-in.md:213-226`,
//! whose precedent is `src-tauri/tests/architecture.rs:32` and `:105`). Nothing here reads a clock,
//! a filesystem, a random number generator, a pasteboard or any platform API, and nothing here is
//! behind a `#[cfg(target_os)]`. Every time value is a string that arrived in a record. That is
//! what makes this file testable in a Linux container, which is the whole reason the sync engine is
//! the first part of this product to be built portable.
//!
//! WHAT THIS FILE DOES NOT DO, deliberately:
//!   * it writes nothing to SQLite and names no migration. The lattice this file joins is stored
//!     by `sync::persist`, in the `sync_*` tables of migration 10 (`LATEST_VERSION` 10 in
//!     `src-tauri/src/store/migrations.rs`; 8 is the history-order indexes, DIBS-084, 9 the delete
//!     window, DIBS-M55, and 10's sync half is `persist::SYNC_SCHEMA`) — the LATTICE, never the
//!     rows. The merge resolves records into VALUES.
//!   * it does not apply anything. The apply step is `sync::apply` (the pure plan) and
//!     `sync::store_history` (its executor), which writes through `store/`'s own functions so the
//!     index, the cost and the census triggers stay in step (`DIBS-M62` criterion 7's closing
//!     paragraph is why it is not here).
//!   * it implements NO group rule. Groups have a proposed shape and zero acceptance criteria, so
//!     [`Record`] is `#[non_exhaustive]` with an [`Record::Unknown`] variant that CARRIES an
//!     uninterpreted record rather than dropping it (`DIBS-M57` criterion 6), and a later group
//!     record is additive.
//!   * it implements no rule of its own for notes or settings: they are items in named
//!     collections ([`ItemKey`]), one stamped register per field, joined like a clip's fields.
//!
//! THE RULES IMPLEMENTED HERE, each with the criterion that fixes it:
//!   * existence is a union over the content hash; `first_copied_at` is a min and `last_copied_at`
//!     a max — `DIBS-M62` criteria 1-2, `DIBS-496` criterion 3.
//!   * deletion is a hash-keyed 2P-Set whose tombstone loses only to a STRICTLY greater existence
//!     stamp — `DIBS-M63` criteria 1-4, and criterion 6 for the field edit above a tombstone.
//!   * five stamps, independent per field: `existence_lamport` plus `pinned_stamp`, `alias_stamp`,
//!     `label_stamp`, `secret_stamp` — `DIBS-M65` criteria 1-7. A pin at stamp 5 does not take a
//!     label written at stamp 4, which is the single most important behaviour in this file.
//!   * `secret` is a max-register whose EQUAL-counter tie resolves to HIDDEN, compared
//!     counter-then-value and NEVER as one packed string — `DIBS-M65` criterion 7.
//!   * `copy_count` is a per-device G-Counter generation-keyed on `incarnation`, summed across
//!     devices — `DIBS-M62` criterion 1 as amended, reconciled with `DIBS-M63` criterion 2.
//!   * `pin_alias` claims converge on the LETTER, not on the clip — `DIBS-M65` criterion 8.
//!   * commutative, associative, idempotent, and per-field independent — `DIBS-M66` criteria 1-5.
//!   * AND A FIFTH PROPERTY NO CRITERION NAMES: `merge(A ++ B)` equals
//!     `merge_into(MergeState::from_resolved(&merge(A)), B)`. The first four are about the ORDER of
//!     a record set; this one is about the PARTITION, which is what a resume point produces, and it
//!     is a property a permutation test cannot reach: the thing between the two halves is a resolved
//!     state, and only a split goes through one. Two defects hid behind
//!     that gap — a field edit arriving before its own insert was discarded for good, un-hiding a
//!     clip the user had hidden, and the uninterpreted count was summed in one path and maxed in
//!     the other. See [`PendingFields`] and
//!     `the_resolved_history_does_not_depend_on_where_the_resume_point_fell`. Worth proposing as a
//!     criterion; not written into the spec by this stream.
//!
//!     A THIRD, AND THE LARGEST, HID THERE TOO: `from_resolved` rebuilt the lattice from the rows,
//!     and the rows are a lossy view of it — one id per hash where the lattice holds a claim per
//!     id. Thirteen fields diverged across a resume point. The fix is not a better rebuild but no
//!     rebuild: a [`ResolvedState`] carries the lattice it was resolved from, and the resume point
//!     is that lattice. The property is now held at the state level —
//!     `from_resolved(&resolve(s)) == s` — and `tests/sync_convergence.rs` asserts it, the
//!     partition property and a 3-5 Mac simulation over generated histories.
//!
//! WHAT IS NOT MERGED HERE, and the omission is the privacy fix. `kind`, `preview_text`,
//! `source_bundle_id` and `source_name` are NOT fields of [`ResolvedClip`]. `DIBS-M62` criterion 5
//! replaced the whole-record rule for all four on 2026-10-08 because taking `preview_text` whole
//! from the earlier record "took the plaintext preview from the earlier record for a clip the user
//! had marked secret on the later one, and both Macs then drew the contents of a hidden clip".
//! [`ResolvedClip`] carries the INGREDIENTS — the UTI union, the resolved label, the resolved
//! secret flag, the peer's own preview as an explicit fallback — and a separate still-pure stage
//! ([`derive_preview_text`]) turns them into a row value using this machine's local text.
//!
//! COORDINATION, because this file was written beside a sibling that owns `sync/record.rs`.
//! `record.rs` owns the WIRE: framing, the CRC, the byte layout, the truncated-tail reader. This
//! file owns the SEMANTIC record types the wire decodes into ([`Record`] and friends) and the join
//! over them. If the sibling's `record.rs` declares its own [`Record`], one of the two should become
//! a re-export or a `From` impl; the split proposed here is "bytes in `record.rs`, values in
//! `merge.rs`", which keeps the framing tests and the merge tests from sharing a fixture type.
//! This file declares no `mod` and touches no `lib.rs`. `pub mod merge;` now exists in
//! `src/sync/mod.rs`; `pub mod sync;` in `src/lib.rs` is still outside any stream's lease and is
//! still reported rather than written, which is why
//! `every_source_file_is_reachable_from_a_module_declaration` is red.
//!
//! TWO NAMES NOW EXIST TWICE IN `src/sync/`, measured against the sibling's landed `record.rs`.
//! Neither is a compile error — they are in sibling modules — and both are a drift hazard:
//!   * `record::Record` (`src/sync/record.rs:249`) is the WIRE record: `{ kind: u8, flags: u8,
//!     payload: Vec<u8>, ordinal: u32, interpreted: bool }`, and its own doc says "The record enum
//!     proper is a later stream's" (`record.rs:252`). [`Record`] here is that enum. The recommended
//!     resolution is that `sync/mod.rs` re-exports NEITHER bare, so a caller writes
//!     `record::Record` or `merge::Record` and cannot confuse them.
//!   * `record::DeviceId` (`src/sync/record.rs:212`) is `pub struct DeviceId(pub [u8; 16])`;
//!     [`DeviceId`] here is a `String`. THE TWO ORDERINGS AGREE and that is load-bearing rather
//!     than lucky: `DIBS-M65` criterion 4's tie-break is "the lexicographically larger device id",
//!     and lowercase hex is a monotone encoding of a byte string with the hyphens at fixed
//!     positions, so ordering 16 raw bytes and ordering `to_hyphenated()` give the same answer.
//!     If either side ever switches to uppercase hex, Base64 or a different separator position,
//!     the two machines stop agreeing on who wins a tie. Stated here because no spec says it.
//!
//! AND THE STEP NEITHER FILE OWNS: `record::Record` stops at `payload: Vec<u8>` and this file
//! starts at typed values, so the PAYLOAD CODEC — bytes to [`Insert`] / [`Tombstone`] /
//! [`FieldEdit`] / [`AliasClaim`] — is unimplemented and unassigned in this wave. It is reported
//! rather than invented here, because its versioning (`v` field, unknown-field policy) is a wire
//! decision and the wire is the sibling's.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

// ---------------------------------------------------------------------------------------------
// Newtypes.
//
// Declared here as aliases rather than as newtypes because `sync/mod.rs` — which the layout gives
// the shared newtypes — is a sibling's file and does not exist yet. When it lands, these aliases
// should become `use super::{ContentHash, DeviceId, ...}` and nothing else in this file changes.
// ---------------------------------------------------------------------------------------------

/// A device's uuid-shaped derived id. `DIBS-M69` derives it from (hardware id, sync identity public
/// key) and stores it nowhere; nothing in this file derives it, it only orders by it.
pub type DeviceId = String;
/// The content hash, which is the union key. `clips.hash` is already `TEXT NOT NULL UNIQUE`
/// (`src-tauri/src/store/migrations.rs:31`), which is why union-by-hash is the only merge the
/// shipped table can physically hold.
pub type ContentHash = String;
/// `clips.id`, `TEXT PRIMARY KEY` (`src-tauri/src/store/migrations.rs:29`), minted per device.
pub type ClipId = String;
/// The ⌥-letter of a pin alias. One character in practice; a `String` here so the merge never has
/// to decide what a grapheme is.
pub type AliasLetter = String;
/// The generation key of the copy G-Counter: the newest RESOLVED tombstone stamp the writing device
/// knew, 0 if it knew of none. `DIBS-M62` criterion 1's amendment is emphatic that it cannot be the
/// insert's own stamp.
pub type Incarnation = u64;

// ---------------------------------------------------------------------------------------------
// Stamps.
// ---------------------------------------------------------------------------------------------

/// One field's Lamport stamp: a counter and the device that wrote it.
///
/// DECOMPOSED EVERYWHERE, PACKED ONLY AT THE COLUMN, and that is a privacy decision rather than a
/// style one. `DIBS-M65`'s Mechanism packs the stamp as `"%020d/<device_id>"` so that four of the
/// five stamped fields compare as one lexicographic string. For `secret` that same optimisation is
/// a bug: with `aaa` holding `true` at 6 and `bbb` holding `false` at 6, `"…006/bbb" >
/// "…006/aaa"` elects `false` and both Macs draw the contents of a clip the user hid
/// (`DIBS-M65` criterion 7's third clause). Keeping the type decomposed makes the packed compare
/// structurally unavailable rather than merely discouraged; [`FieldStamp::packed`] exists for the
/// apply step, which writes the column.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct FieldStamp {
    /// The Lamport counter. 0 together with an empty device is the UNSET stamp, which `DIBS-M65`
    /// criterion 6 spells as the empty string in the column and which is a distinct state from a
    /// clear at some counter.
    pub counter: u64,
    pub device: DeviceId,
}

impl FieldStamp {
    pub fn new(counter: u64, device: &str) -> Self {
        Self { counter, device: device.to_owned() }
    }

    /// The unset stamp: `DIBS-M65` criterion 6's "the empty string".
    pub fn unset() -> Self {
        Self::default()
    }

    pub fn is_unset(&self) -> bool {
        self.counter == 0 && self.device.is_empty()
    }

    /// `"%020d/<device_id>"`, the stored spelling. Twenty zero-padded digits is exactly
    /// `u64::MAX`'s width, so for the four fields whose tie breaks on the device id a lexicographic
    /// compare of this string equals a numeric compare of the counter. The unset stamp packs to the
    /// empty string.
    pub fn packed(&self) -> String {
        if self.is_unset() {
            return String::new();
        }
        format!("{:020}/{}", self.counter, self.device)
    }

    /// The inverse of [`FieldStamp::packed`], tolerant of an unpadded counter so that a hand-written
    /// fixture spelled `5/aaa` round-trips. An unparseable counter reads as the unset stamp rather
    /// than as a panic: a corrupt column must not take the process down.
    pub fn parse_packed(packed: &str) -> Self {
        if packed.is_empty() {
            return Self::unset();
        }
        match packed.split_once('/') {
            Some((counter, device)) => match counter.parse::<u64>() {
                Ok(counter) => Self { counter, device: device.to_owned() },
                Err(_) => Self::unset(),
            },
            None => Self::unset(),
        }
    }
}

/// A field value and the stamp that won it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stamped<T> {
    pub value: T,
    pub stamp: FieldStamp,
}

/// Three states, not two. `DIBS-M65` criterion 3 requires `Cleared` and `NeverSet` to be
/// distinguishable: `meta.label` and `meta.secret` are cleared by REMOVING the key
/// (`src-tauri/src/store/clips.rs:495` and `:770-772`), so on a record that carried `meta_json`
/// verbatim "this key was removed" and "this record has nothing to say about this key" would be
/// byte-identical.
/// # THE VARIANT ORDER IS THE JOIN'S ORDER, AND IT IS LOAD-BEARING
///
/// `Ord` is derived, so **declaration order is the lattice order**, and two consumers compare these
/// values as the second key of a tie-break: [`raise`] (`(&stamp, &value)`) and [`secret_join`]
/// (`(&stamp.device, &value)`). So this list is not cosmetic.
///
/// Two requirements, and they used to conflict:
///
/// * **`Cleared` must beat `Set`** on an equal stamp — that is this type's whole reason for
///   existing, stated in `Cleared`'s own doc below, and it is why `Cleared` sits *after* `Set`.
/// * **`NeverSet` must be the LEAST element**, because it is what `#[default]` and therefore
///   `BTreeMap::or_default()` produce. A join that takes the maximum has to start from the bottom.
///
/// **`NeverSet` used to be declared LAST, which made it the GREATEST element** while still being
/// the default. So an empty slot *outranked every real value*, and `MergeState::default()` was not
/// the identity of a keyed join — a join against a default-constructed slot could keep the default.
/// Moving it to the front satisfies both requirements at once: `NeverSet < Set(_) < Cleared`.
///
/// **This order is free to change only until something serialises a discriminant.** Nothing writes
/// a `FieldValue` to a column, a snapshot or an IPC payload today; the moment one does, this order
/// is frozen in stored data on two machines and cannot be edited.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum FieldValue<T> {
    /// No record anywhere has an opinion about this field. **First, so it is the lattice's bottom
    /// and `or_default()` cannot outrank a real value.**
    #[default]
    NeverSet,
    Set(T),
    /// A merged value that beats an earlier `Set`. The apply step spells this as key REMOVAL for
    /// `label` and `secret`, never as `false` and never as `""`, because "a second spelling for one
    /// state would make two Macs disagree on a field the user cannot see and could not fix".
    ///
    /// **Last, so it still beats `Set` on an equal stamp** — the property the previous order got
    /// right and which this reordering preserves.
    Cleared,
}

impl<T> FieldValue<T> {
    pub fn as_set(&self) -> Option<&T> {
        match self {
            FieldValue::Set(v) => Some(v),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The copy G-Counter.
// ---------------------------------------------------------------------------------------------

/// `copy_count` is NOT an integer in the merged state, and that is the only shape that satisfies
/// both `DIBS-M62` criterion 1 and `DIBS-M63` criterion 2.
///
/// A max-register per `(device, incarnation)`, summed across devices at the incarnation the
/// resolved state sits above. A plain G-Counter keyed on `(hash, device)` alone computed
/// `max(3,1) + 2 = 5` for A at 3, B at 2, deleted at 7 and re-copied by A at 9, where `DIBS-M63`
/// criterion 2 requires 1 — "and because each component is a max-register the re-copy's own 1 was
/// not merely overruled but INVISIBLE".
///
/// Rows at a superseded incarnation are RETAINED rather than deleted, because a device that has not
/// yet read the tombstone resolves to incarnation 0 and must still see its own honest total.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyVector(BTreeMap<(DeviceId, Incarnation), u64>);

impl CopyVector {
    pub fn observe(&mut self, device: &str, incarnation: Incarnation, count: u64) {
        let slot = self.0.entry((device.to_owned(), incarnation)).or_insert(0);
        *slot = (*slot).max(count);
    }

    pub fn join(&mut self, other: &CopyVector) {
        for ((device, incarnation), count) in &other.0 {
            self.observe(device, *incarnation, *count);
        }
    }

    /// The sum over devices of each device's maximum AT THIS INCARNATION. A device whose knowledge
    /// of the tombstone is stale contributes nothing, which `DIBS-M62` criterion 1's amendment calls
    /// `DIBS-M63` criterion 2's intended reading rather than a loss this rule hides.
    pub fn total_at(&self, incarnation: Incarnation) -> u64 {
        let mut per_device: BTreeMap<&str, u64> = BTreeMap::new();
        for ((device, inc), count) in &self.0 {
            if *inc != incarnation {
                continue;
            }
            let slot = per_device.entry(device.as_str()).or_insert(0);
            *slot = (*slot).max(*count);
        }
        per_device.values().sum()
    }

    pub fn components(&self) -> &BTreeMap<(DeviceId, Incarnation), u64> {
        &self.0
    }
}

// ---------------------------------------------------------------------------------------------
// Records: the semantic shapes `sync/record.rs` decodes bytes into.
// ---------------------------------------------------------------------------------------------

/// `(object key, replay ordinal)`: which object a record was read from, and where in it.
///
/// This is the record identity `DIBS-M62` criterion 3's idempotence turns on, and both values a
/// reader already has — the key from the listing, the ordinal from the record's position in the
/// replay — so nothing is added to the wire for it. `DIBS-M62` criterion 3 defers the definition to
/// `DIBS-M56`, and `DIBS-M56` does not define it; this shape is PROPOSED.
///
/// # THE KEY, AND NOT `(device, segment)`
///
/// This used to be `(device, segment, ordinal)`, which cannot tell `log-000003` from
/// `snapshot-000003`: a device that compacts publishes a snapshot whose number is free to equal a
/// log's, and two different records would then share one identity. The key names the series as well
/// as the number, so it can. It is also the form that is persisted (`sync/persist.rs`), and a stored
/// identity that has to be re-derived from three fields is three places for the derivation to drift.
///
/// The author device is taken from the KEY and never from the record body, so a record cannot claim
/// an author other than the directory it was found in. `DIBS-M72`'s `DeviceIdentityConflict` is the
/// detection for the file-level version of the same lie, and the object's authenticated encryption
/// binds the key into the ciphertext (`sync/crypto.rs`), so a segment copied under another device's
/// prefix does not open there at all.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordId {
    /// The object key relative to the Nest root, e.g. `devices/<uuid>/log-000003.dibs`.
    pub key: String,
    /// Zero-based position in that object's replay. An uninterpreted record still consumes one.
    pub ordinal: u32,
}

impl RecordId {
    /// A record in `device`'s LOG segment `segment`: the shape nearly every test wants. The key is
    /// composed by [`super::keys::object_key`], the one function that writes a device prefix.
    pub fn new(device: &str, segment: u32, ordinal: u32) -> Self {
        Self {
            key: super::keys::object_key(device, super::keys::Series::Log, segment),
            ordinal,
        }
    }

    /// A record at `ordinal` in the object at `key`, as a reader that listed the key builds it.
    pub fn in_object(key: &str, ordinal: u32) -> Self {
        Self { key: key.to_owned(), ordinal }
    }

    /// The device whose prefix the key is under, or `""` for a key outside `devices/`. The merge
    /// stamps every field the record carries with this, never with anything the record says.
    pub fn device(&self) -> &str {
        super::keys::device_of(&self.key).unwrap_or("")
    }
}

/// Where a clip came from. Per-machine by design: `DIBS-M62` criterion 5 "asserts the disagreement
/// rather than hiding it", because the badge is honest exactly when it says Safari on the Mac where
/// the user copied from Safari.
/// `Ord` is derived **so that it can be the second key of a stamp tie-break** in
/// [`ExistenceClaim::join`], exactly as `String` is for `preview`. It carries no ordering meaning
/// of its own — no provenance is "greater" than another — it exists only so that two devices
/// holding different provenance at the same stamp converge on one of them deterministically
/// instead of on whichever arrived last.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Provenance {
    pub source_bundle_id: String,
    pub source_name: String,
}

/// A clip insert. One per (device, capture generation).
#[derive(Clone, PartialEq, Eq)]
pub struct Insert {
    pub hash: ContentHash,
    pub id: ClipId,
    /// This device's own running total for this hash at this incarnation.
    pub copy_count: u64,
    /// The newest resolved tombstone stamp the writing device knew, 0 if none.
    pub incarnation: Incarnation,
    pub first_copied_at: String,
    pub last_copied_at: String,
    /// The EXISTENCE stamp. `DIBS-M65`'s finding 1 renames `clips.lamport` to
    /// `clips.existence_lamport` rather than deleting it, precisely so this comparison survives a
    /// resume point that has passed the record.
    pub existence_lamport: u64,
    /// The flavour UTI set. A G-Set: it can only grow, and it is the input to the re-derived `kind`.
    pub utis: BTreeSet<String>,
    /// The PEER's own preview, carried only so `DIBS-M62` criterion 5's fallback clause has a value
    /// when this machine does not hold the text flavour. Never applied whole-record.
    pub preview: String,
    pub provenance: Provenance,
    pub pinned: bool,
    /// `Some` is an opinion; `None` is NO opinion. An insert cannot clear an alias, because on an
    /// insert "cleared" and "unmentioned" are indistinguishable and the safe reading of an
    /// ambiguity is silence. A clear needs a [`Record::FieldEdit`].
    pub pin_alias: Option<AliasLetter>,
    /// `meta_json` verbatim, because `DIBS-M65` criterion 5 hands the merge the literal string `{`.
    /// Unparseable JSON reads as NO metadata, matching `src-tauri/src/store/clips.rs:649`.
    pub meta_json: String,
}

impl fmt::Debug for Insert {
    /// Prints the preview's LENGTH and `meta_json`'s length, never either one's text.
    ///
    /// The same rule and the same spelling as `record.rs`'s `Record`, which redacts its payload —
    /// and this layer has a stronger reason than that one does, because this is the layer that
    /// knows the clip is secret. A derived `Debug` put the plaintext of a hidden clip into any log
    /// line, panic message or error chain that happened to format a record or a merged state.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Insert")
            .field("hash", &self.hash)
            .field("id", &self.id)
            .field("copy_count", &self.copy_count)
            .field("incarnation", &self.incarnation)
            .field("first_copied_at", &self.first_copied_at)
            .field("last_copied_at", &self.last_copied_at)
            .field("existence_lamport", &self.existence_lamport)
            .field("utis", &self.utis)
            .field("preview", &format_args!("<{} chars>", self.preview.chars().count()))
            .field("provenance", &self.provenance)
            .field("pinned", &self.pinned)
            .field("pin_alias", &self.pin_alias)
            .field("meta_json", &format_args!("<{} bytes>", self.meta_json.len()))
            .finish()
    }
}

/// A tombstone. Hash-keyed, which is what makes the 2P-Set possible over a table whose only clip
/// identity is `clips.hash UNIQUE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    pub hash: ContentHash,
    pub deleted_at: String,
    /// Compared against the insert's `existence_lamport`, never against a field stamp: deletion is
    /// about whether the clip exists and not about any field of it (`DIBS-M63`'s Mechanism).
    pub existence_lamport: u64,
}

/// The four stamped fields. Group-membership edges are a fifth in `DIBS-M65` finding 2 and carry
/// their stamp on the edge row; this wave implements no group rule and so declares no variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Pinned,
    PinAlias,
    Label,
    Secret,
}

impl Field {
    pub fn name(self) -> &'static str {
        match self {
            Field::Pinned => "pinned",
            Field::PinAlias => "pin_alias",
            Field::Label => "label",
            Field::Secret => "secret",
        }
    }
}

/// A field value on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal {
    Bool(bool),
    Text(String),
}

/// One field, one stamp, one explicit value — including an explicit CLEAR.
///
/// `value: None` is a CLEAR and never "no opinion": a `FieldEdit` names the field it edits, so its
/// silence is not expressible and does not have to be. That is `DIBS-M65` criterion 3's last clause
/// satisfied by the shape of the type rather than by a convention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEdit {
    pub hash: ContentHash,
    pub field: Field,
    pub value: Option<Literal>,
    pub counter: u64,
}

/// A pin-alias claim KEYED ON THE LETTER.
///
/// `DIBS-M65` criterion 8: "The fix is a different key, not a better tie-break". A claim resolved
/// per clip produces a legal row set in which one clip silently loses its chord and no criterion
/// says which. `hash: None` releases the letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasClaim {
    pub letter: AliasLetter,
    pub hash: Option<ContentHash>,
    pub counter: u64,
}

/// Something that is not a clip, kept in a named collection: a note, a chosen setting, and — later,
/// through these same records — a board or a snippet.
///
/// ONE SHAPE FOR EVERY COLLECTION, so a new collection is a new name and not a new record kind, a new
/// lattice field and a new persistence column. The rule is the clip fields' rule: one stamped
/// max-register per field, independent of every other field, so a title renamed on one Mac and a
/// body edited on the other both survive.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemKey {
    /// `notes`, `settings`, and later `boards` and `snippets`.
    pub collection: String,
    /// The item's id within its collection: a note's uuid, a setting's key.
    pub id: String,
}

impl ItemKey {
    pub fn new(collection: &str, id: &str) -> Self {
        Self { collection: collection.to_owned(), id: id.to_owned() }
    }
}

/// One field of one item, one stamp, one explicit value — including an explicit clear (`None`).
#[derive(Clone, PartialEq, Eq)]
pub struct ItemEdit {
    pub item: ItemKey,
    pub field: String,
    /// The value as text: a note's title or body as written, a setting's value as JSON.
    pub value: Option<String>,
    pub counter: u64,
}

impl fmt::Debug for ItemEdit {
    /// A note's body is the user's writing, so its length is printed and never its text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ItemEdit")
            .field("item", &self.item)
            .field("field", &self.field)
            .field("value", &self.value.as_ref().map(|v| format!("<{} chars>", v.chars().count())))
            .field("counter", &self.counter)
            .finish()
    }
}

/// An item removed. Like a clip's tombstone it is a stamp and not an erasure of the registers, so
/// an edit made after it — on a Mac that had not seen it yet — brings the item back with every field
/// it had, rather than half of one. See [`resolve`] for why a removed note comes back whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRemoval {
    pub item: ItemKey,
    pub counter: u64,
}

/// A record this build carries without understanding: the identity it arrived under, and its bytes.
///
/// THE BYTES ARE KEPT, which they were not. The lattice is now what a resume point stores, and a
/// resume point outlives the build that wrote it: a later build that does understand kind 7 resumes
/// from a lattice holding every kind-7 record this one saw. With only the identities it would have
/// to re-read every segment to find them — and a segment compacted away in the meantime would leave
/// it nothing to find. So the payload rides along, and a later build interprets it from here.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Carried {
    pub id: RecordId,
    /// The record header's `flags`, which may be why it was not interpreted.
    pub flags: u8,
    pub payload: Vec<u8>,
}

impl fmt::Debug for Carried {
    /// The payload is unread bytes from another Mac, which may be anything — a note, a board, a
    /// clip from a later format — so only its length is printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Carried")
            .field("id", &self.id)
            .field("flags", &self.flags)
            .field("payload", &format_args!("<{} bytes>", self.payload.len()))
            .finish()
    }
}

/// One record.
///
/// `#[non_exhaustive]` and [`Record::Unknown`] together are how this wave touches the group question
/// without implementing it: an unrecognised kind is CARRIED rather than dropped (`DIBS-M57`
/// criterion 6 asserts 3 records from a three-record segment whose middle kind is 99, "not 2 and
/// not 1"), and a later group record is additive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Record {
    /// Boxed so that one `Record` is not four times the size of a tombstone: a replay holds a
    /// `Vec<Record>` and `Insert` is the only large variant. clippy's `large_enum_variant` is
    /// `-D warnings` here and the crate carries no `allow(clippy::…)` anywhere, so the lint is
    /// answered rather than silenced.
    Insert(Box<Insert>),
    Tombstone(Tombstone),
    FieldEdit(FieldEdit),
    AliasClaim(AliasClaim),
    ItemEdit(ItemEdit),
    ItemRemoval(ItemRemoval),
    /// A record kind this build does not interpret. It merges to nothing but its own carriage — see
    /// [`Carried`] for why the bytes come too — and it is reported, so a count over a replay is a
    /// count of what arrived.
    Unknown { kind: u8, flags: u8, payload: Vec<u8> },
}

impl Record {
    /// A record of a kind this build does not interpret, with no flags and no payload: what most
    /// fixtures want. A real one carries what arrived; see [`Carried`].
    pub fn unknown(kind: u8) -> Self {
        Record::Unknown { kind, flags: 0, payload: Vec::new() }
    }
}

// ---------------------------------------------------------------------------------------------
// The Lamport advance.
// ---------------------------------------------------------------------------------------------

/// `DIBS-M65` OPEN QUESTION 2 IS OPEN. This is an implementation choice, not a ruling.
///
/// The question in full: "Who advances the counter, and by how much. A Lamport counter is advanced
/// on a local edit and raised to one past any stamp received. Nothing in either document says so,
/// and the choice decides whether a device that has been offline for a month wins or loses its next
/// edit against a device that has made fifty. Criterion 1's *no clock* assertion holds under any of
/// them; the user-visible behaviour does not."
///
/// `40-validation/sync-conflict-matrix.md` §4.2 prices both answers: "Under raise-to-max-plus-one
/// the returning device always wins; under local-increment-only the busier device always wins. Both
/// converge. Both are defensible. They give opposite answers to 'I renamed this on my laptop last
/// week.'"
///
/// This function takes the standard Lamport rule — raise to one past the highest stamp seen — and
/// exists as ONE named function with one call site per edit path so a ruling changes one line. It
/// is not called by the merge at all: the merge only ever compares stamps. It is here because the
/// edit paths that will call it must not each invent their own.
pub fn advance(highest_seen: u64) -> u64 {
    highest_seen.saturating_add(1)
}

/// The highest stamp anywhere in a resolved state, which is the input [`advance`] wants. Reads every
/// one of the five stamps, because raising past only the existence stamp would let a field edit
/// made locally lose to one already merged.
///
/// AND IT READS [`ResolvedState::pending`], which is a correctness point and not tidiness. A stamp
/// this device has SEEN must be raised past even when the edit carrying it resolved to nothing: the
/// alternative is to re-issue a counter a peer has already used, and then two devices hold one
/// counter and the tie-break on the device id becomes load-bearing for an edit the user made
/// deliberately. Before `pending` existed this was an open defect — the number was dropped, so
/// there was nothing to read — and it is closed here rather than left as the known gap it was.
pub fn highest_stamp_seen(state: &ResolvedState) -> u64 {
    let mut high = 0u64;
    for clip in state.clips.values() {
        high = high.max(clip.existence_lamport);
        high = high.max(clip.pinned.stamp.counter);
        high = high.max(clip.pin_alias.stamp.counter);
        high = high.max(clip.label.stamp.counter);
        high = high.max(clip.secret.stamp.counter);
    }
    for tomb in state.tombstones.values() {
        high = high.max(tomb.existence_lamport);
    }
    for pending in state.pending.values() {
        high = high.max(pending.pinned.stamp.counter);
        high = high.max(pending.pin_alias.stamp.counter);
        high = high.max(pending.label.stamp.counter);
        high = high.max(pending.secret.stamp.counter);
    }
    for item in state.items.values() {
        high = high.max(item.removed.counter);
        for stamp in item.stamps.values() {
            high = high.max(stamp.counter);
        }
    }
    // AND THE LATTICE, which sees what the view drops: a claim a tombstone suppressed, a register a
    // tombstone suppressed on a clip that came back. Every stamp a device has folded is a stamp it
    // must raise past, or its next edit can re-issue a counter a peer already used.
    high.max(highest_lattice_stamp(&state.lattice))
}

/// The highest stamp anywhere in a lattice element.
pub fn highest_lattice_stamp(state: &MergeState) -> u64 {
    let mut high = 0u64;
    for slot in state.hashes.values() {
        for claim in slot.claims.values() {
            high = high.max(claim.existence_lamport());
            high = high.max(claim.preview.stamp.counter);
            high = high.max(claim.provenance.stamp.counter);
        }
        if let Some(tombstone) = &slot.tombstone {
            high = high.max(tombstone.existence_lamport);
        }
        high = high.max(slot.pinned.stamp.counter);
        high = high.max(slot.pin_alias.stamp.counter);
        high = high.max(slot.label.stamp.counter);
        high = high.max(slot.secret.stamp.counter);
    }
    for item in state.items.values() {
        high = high.max(item.removed.counter);
        for register in item.fields.values() {
            high = high.max(register.stamp.counter);
        }
    }
    high
}

// ---------------------------------------------------------------------------------------------
// The accumulator: the lattice element the join is over.
// ---------------------------------------------------------------------------------------------

/// What one insert said about the clip's life, at one existence stamp.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Life {
    /// Min over this id's inserts at this stamp.
    pub first_copied_at: String,
    /// Max over this id's inserts at this stamp.
    pub last_copied_at: String,
    /// G-Set union over this id's inserts at this stamp.
    pub utis: BTreeSet<String>,
}

impl Life {
    fn join(&mut self, other: &Life) {
        if other.first_copied_at < self.first_copied_at {
            self.first_copied_at = other.first_copied_at.clone();
        }
        if other.last_copied_at > self.last_copied_at {
            self.last_copied_at = other.last_copied_at.clone();
        }
        for uti in &other.utis {
            self.utis.insert(uti.clone());
        }
    }
}

/// One device's claim to a clip's existence, keyed by the `clips.id` it minted.
///
/// Bounded by the number of distinct ids for one hash, which is the number of devices that
/// independently captured those bytes. Keeping the claims separate rather than collapsing them
/// immediately is what lets the tombstone comparison filter by STAMP at resolve time without
/// retaining records — which is the per-record shape `DIBS-M65` finding 1 rejects.
///
/// # A REUSED ID AFTER A TOMBSTONE IS A NEW LIFE — the ruling of 2026-10-28
///
/// The times and the UTIs used to be one min, one max and one union over EVERY insert that named
/// this id. An id outlives a delete in two ordinary ways — the delete window revives the same row
/// (`trash::revive` keeps the id), and a Mac that applied a peer's clip re-copies it under the
/// peer's id — so a clip deleted in March and copied again in October came back saying it was
/// first copied in March, with the flavours of a copy that no longer exists. The ruling: the new
/// life's `first_copied_at`, `last_copied_at` and UTIs come ONLY from inserts after the tombstone.
///
/// That needs to know which insert said what, so the facts are kept per existence stamp in
/// [`ExistenceClaim::lives`], and [`resolve`] reads only the lives above the tombstone. It is still a
/// join — a keyed union of per-stamp min/max/unions — and it costs one entry per distinct stamp an
/// id was asserted at. Collapsing the entries at or below a tombstone is the pruning the same ruling
/// defers.
///
/// The preview and the provenance stay one register per id, because the register's winner is
/// already the insert with the highest stamp, and a claim survives only when that stamp is above
/// the tombstone: the winner is always from the new life.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ExistenceClaim {
    /// What each insert said, by its existence stamp.
    pub lives: BTreeMap<u64, Life>,
    /// The peer's own preview, at the stamp that wrote it.
    pub preview: Stamped<String>,
    pub provenance: Stamped<Provenance>,
}

impl fmt::Debug for ExistenceClaim {
    /// The decoded form of [`Insert::preview`], so it carries the same bytes and gets the same
    /// redaction. A `MergeState` is the thing a poll loop is most likely to format.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExistenceClaim")
            .field("lives", &self.lives)
            .field(
                "preview",
                &format_args!(
                    "<{} chars> at {:?}",
                    self.preview.value.chars().count(),
                    self.preview.stamp
                ),
            )
            .field("provenance", &self.provenance)
            .finish()
    }
}

impl ExistenceClaim {
    /// A claim made by one insert: what a fixture, and [`ingest`], build.
    pub fn single(
        existence_lamport: u64,
        first_copied_at: &str,
        last_copied_at: &str,
        utis: BTreeSet<String>,
        preview: Stamped<String>,
        provenance: Stamped<Provenance>,
    ) -> Self {
        let life = Life {
            first_copied_at: first_copied_at.to_owned(),
            last_copied_at: last_copied_at.to_owned(),
            utis,
        };
        Self { lives: BTreeMap::from([(existence_lamport, life)]), preview, provenance }
    }

    /// Max over this id's inserts — 0 for a claim with no life at all, which only a stored or
    /// hand-built state can hold, and which therefore loses to any tombstone.
    pub fn existence_lamport(&self) -> u64 {
        self.lives.keys().next_back().copied().unwrap_or(0)
    }

    /// The lives strictly above `tombstone`, or every life when there is none: what this claim says
    /// about the clip as it exists now.
    pub fn lives_above(&self, tombstone: Option<u64>) -> impl Iterator<Item = &Life> {
        self.lives
            .range(tombstone.map_or(0, |t| t.saturating_add(1))..)
            .filter(move |(stamp, _)| tombstone.is_none_or(|t| **stamp > t))
            .map(|(_, life)| life)
    }

    fn join(&mut self, other: &ExistenceClaim) {
        for (stamp, life) in &other.lives {
            match self.lives.get_mut(stamp) {
                Some(existing) => existing.join(life),
                None => {
                    self.lives.insert(*stamp, life.clone());
                }
            }
        }
        // THE VALUE IS THE SECOND KEY, and it was missing. These two were `other.X.stamp >
        // self.X.stamp` — a bare stamp compare — while `raise` (the other place in this file that
        // joins a `Stamped`) compares `(&stamp, &value)` under a doc comment that says mutation
        // testing found exactly this hazard and that without the value key "the merge stops being
        // commutative on a fixture no criterion contains". `ExistenceClaim` never got the same
        // fix, so on an equal stamp with differing values `join` kept whichever side it was called
        // on: `join(a, b) != join(b, a)`, which is not a join at all.
        //
        // The comparator of the day could not see it: `first_difference` compared sixteen fields
        // and `peer_preview` and `peer_provenance` were not among them, so a convergence assertion
        // over these two fields could not fail. That is why this was found by reading rather than
        // by a red test, and why the test added below asserts the algebra directly instead of going
        // through the comparator. (`first_difference` reads `peer_preview` now, and the
        // `differences` census reads both.)
        //
        // `Provenance` gained `PartialOrd, Ord` for this line and for no other reason.
        if (other.preview.stamp.clone(), &other.preview.value)
            > (self.preview.stamp.clone(), &self.preview.value)
        {
            self.preview = other.preview.clone();
        }
        if (other.provenance.stamp.clone(), &other.provenance.value)
            > (self.provenance.stamp.clone(), &self.provenance.value)
        {
            self.provenance = other.provenance.clone();
        }
    }
}

/// Everything the merge knows about one content hash, as a lattice element.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HashState {
    pub claims: BTreeMap<ClipId, ExistenceClaim>,
    pub copies: CopyVector,
    /// Max-register over `(existence_lamport, deleted_at)`. A tombstone is never re-stamped, which
    /// is `DIBS-M63` criterion 4: "a tombstone that is re-stamped on each pass is a tombstone whose
    /// age restarts, and `DIBS-M64`'s horizon is measured against `deleted_at`".
    pub tombstone: Option<Tombstone>,
    pub pinned: Stamped<FieldValue<bool>>,
    pub pin_alias: Stamped<FieldValue<AliasLetter>>,
    pub label: Stamped<FieldValue<String>>,
    /// The one field whose comparison is not a stamp compare. See [`secret_join`].
    pub secret: Stamped<FieldValue<bool>>,
    /// Devices whose `meta_json` would not parse. Carried so the refusal is reportable rather than
    /// silent; a local fault must not cross a device boundary (`DIBS-M65` criterion 5).
    pub unparseable_meta_from: BTreeSet<DeviceId>,
}

/// The lattice the merge is a join over, keyed by content hash.
///
/// This type exists so that `merge(merge(A, B), C)` is expressible: `DIBS-M66` criterion 2's
/// associativity is about a PARTIAL pull, and `DIBS-M65` criterion 6 hands the merge "one row and
/// one record" rather than two whole logs, which is what a resume point actually leaves behind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergeState {
    pub hashes: BTreeMap<ContentHash, HashState>,
    /// Notes, chosen settings — every collection that is not clips. See [`ItemKey`].
    pub items: BTreeMap<ItemKey, ItemState>,
    /// Record kinds this build did not interpret, as a G-Set of carried records per kind.
    /// Carried, not dropped, and with their bytes: see [`Carried`]. See
    /// [`ResolvedState::uninterpreted`] for why this is a set and not a count.
    pub uninterpreted: BTreeMap<u8, BTreeSet<Carried>>,
}

/// Everything the merge knows about one item, as a lattice element: a register per field and the
/// stamp of the newest removal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemState {
    pub fields: BTreeMap<String, Stamped<FieldValue<String>>>,
    /// Max-register. Unset when nothing removed the item.
    pub removed: FieldStamp,
}

impl ItemState {
    /// The highest stamp any field holds.
    fn newest_edit(&self) -> Option<&FieldStamp> {
        self.fields.values().map(|register| &register.stamp).filter(|s| !s.is_unset()).max()
    }

    /// Whether the item exists: some edit is newer than the newest removal.
    ///
    /// EDIT WINS OVER A CONCURRENT REMOVAL, deliberately and unlike a clip's re-copy. A note edited
    /// on the laptop while the desktop deleted it comes back WHOLE — title, body, everything — rather
    /// than with only the field the laptop touched, because a note with a body and no title, or a
    /// title and no body, is a worse surprise than a note that comes back. Losing the user's writing
    /// to a delete they made on another machine before they saw the edit is the one outcome this
    /// rule exists to prevent.
    pub fn is_live(&self) -> bool {
        self.newest_edit().is_some_and(|edit| *edit > self.removed)
    }
}

// ---------------------------------------------------------------------------------------------
// The resolved state: the values the apply step writes.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedClip {
    pub hash: ContentHash,
    /// The lexicographically smaller surviving id (`DIBS-M62` criterion 4).
    pub id: ClipId,
    /// Every other id that named these bytes. `DIBS-M62` criterion 6's `latch::retarget` rewrites
    /// `query_latches` rows naming these, and without that "the user's 'type tok, get the deploy
    /// token' stops working — with no event, no message, and no way to tell which of their habits
    /// died".
    pub superseded_ids: BTreeSet<ClipId>,
    pub existence_lamport: u64,
    pub first_copied_at: String,
    pub last_copied_at: String,
    /// Not collapsed to an integer. `copy_count()` is the materialised sum the column holds.
    pub copies: CopyVector,
    /// The incarnation this clip's resolved state sits above: the resolved tombstone's stamp, or 0.
    pub incarnation: Incarnation,
    pub pinned: Stamped<bool>,
    pub pin_alias: Stamped<FieldValue<AliasLetter>>,
    pub label: Stamped<FieldValue<String>>,
    pub secret: Stamped<FieldValue<bool>>,
    /// The flavour UTI union. The flavour BYTES are deliberately not a convergence subject
    /// (`DIBS-M62` criterion 8): one hash covers only the primary flavour and can legitimately carry
    /// two different `public.html` bodies.
    pub utis: BTreeSet<String>,
    /// `DIBS-M62` criterion 5's fallback ONLY, and only when the resolved state is not secret.
    pub peer_preview: String,
    /// Taken by the apply step only for a clip this machine never captured.
    pub peer_provenance: Provenance,
}

impl fmt::Debug for ResolvedClip {
    /// `peer_preview` is redacted for the same reason [`Insert::preview`] is, and with one extra
    /// turn of the screw: by the time a clip is RESOLVED this type knows whether the user hid it,
    /// and `DIBS-M62` criterion 5's whole subject is that a hidden clip's text must not reach a
    /// place it can be read. `label` is NOT redacted — a secret clip deliberately shows its name,
    /// which is what [`derive_preview_text`] returns for one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedClip")
            .field("hash", &self.hash)
            .field("id", &self.id)
            .field("superseded_ids", &self.superseded_ids)
            .field("existence_lamport", &self.existence_lamport)
            .field("first_copied_at", &self.first_copied_at)
            .field("last_copied_at", &self.last_copied_at)
            .field("copies", &self.copies)
            .field("incarnation", &self.incarnation)
            .field("pinned", &self.pinned)
            .field("pin_alias", &self.pin_alias)
            .field("label", &self.label)
            .field("secret", &self.secret)
            .field("utis", &self.utis)
            .field("peer_preview", &format_args!("<{} chars>", self.peer_preview.chars().count()))
            .field("peer_provenance", &self.peer_provenance)
            .finish()
    }
}

impl ResolvedClip {
    /// The materialised sum `clips.copy_count` holds. `clips.copy_count` stays exactly as it is, so
    /// `idx_clips_pinned_copy_count` (migration 8 in `src-tauri/src/store/migrations.rs`, which
    /// replaced migration 1's `idx_clips_copy_count`) and every sort order are untouched.
    ///
    /// # AT LEAST ONE — the ruling of 2026-10-28
    ///
    /// A clip that exists was copied, so its count is never 0. The vector can say 0: a Mac that had
    /// not yet read a tombstone at 7 re-copies at 9 and writes its count under incarnation 0, the
    /// clip survives because 9 > 7, and the sum at incarnation 7 holds nothing. The column is
    /// `DEFAULT 1`, the store never writes less, and a row reading "copied 0 times" is a row that
    /// contradicts itself. Both Macs apply the same floor to the same vector, so it converges.
    pub fn copy_count(&self) -> u64 {
        self.copies.total_at(self.incarnation).max(1)
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.secret.value, FieldValue::Set(true))
    }

    pub fn label_text(&self) -> Option<&str> {
        self.label.value.as_set().map(|s| s.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTombstone {
    pub hash: ContentHash,
    pub deleted_at: String,
    pub existence_lamport: u64,
}

/// One item as the apply step writes it.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedItem {
    /// Whether it exists. A removed item stays in the view so the apply step can remove the local
    /// copy, which an absence could not tell it to do.
    pub live: bool,
    /// The field values that are set. A cleared field is absent, which is the one spelling for it.
    pub fields: BTreeMap<String, String>,
    /// Every field's stamp, cleared ones included: the census compares these, and a convergence
    /// check over the values alone passes two Macs that agree on a title by disagreeing about who
    /// wrote it.
    pub stamps: BTreeMap<String, FieldStamp>,
    pub removed: FieldStamp,
}

impl fmt::Debug for ResolvedItem {
    /// Field values are the user's writing; their lengths are printed and never their text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lengths: BTreeMap<&String, usize> =
            self.fields.iter().map(|(name, value)| (name, value.chars().count())).collect();
        f.debug_struct("ResolvedItem")
            .field("live", &self.live)
            .field("field_chars", &lengths)
            .field("stamps", &self.stamps)
            .field("removed", &self.removed)
            .finish()
    }
}

/// The field registers of a hash whose INSERT HAS NOT ARRIVED YET, carried rather than discarded.
///
/// WHY THIS TYPE EXISTS, and it is the defect it was added to repair rather than a refinement.
/// A pull reads one object per device per poll, and the objects arrive independently: iCloud can
/// present one device's log while the other's is still a `.icloud` placeholder — the fault
/// [`crate::sync::backend::fake::FakeNest`] models on purpose — or can present it with a truncated
/// tail. So a field edit arriving in an EARLIER pull than its own insert is the ordinary shape of
/// an incremental reader.
///
/// Without this map, [`resolve`] dropped such a hash entirely and [`MergeState::from_resolved`]
/// had nothing to restore, so the edit was lost PERMANENTLY across a resume point while being
/// kept when both logs happened to land in one pull. Two Macs on one Nest therefore converged to
/// DIFFERENT history on a user-visible field — `DIBS-M66` criterion 2 is about exactly this partial
/// pull — and for `secret` the lost edit un-hid a clip the user had deliberately hidden, putting
/// its plaintext back through [`derive_preview_text`]'s fallback. That is the privacy regression
/// `DIBS-M62` criterion 5 forbids, reached by a different route.
///
/// WHERE THIS MAP LIVES BETWEEN TWO RUNS OF THE APP, which this comment used to leave open: in the
/// lattice. These registers are the hash's own registers in [`MergeState`], so a resume point that
/// stores [`ResolvedState::lattice`] — which is what a resume point must store, see
/// [`ResolvedState`] — stores them, and a restart between the two pulls no longer loses the edit.
/// This map is the VIEW of them: what a caller may read without walking the lattice. What is still
/// open is the storage itself — sync's migration, the next free number, is barriered — and that
/// question is now "how is a `MergeState` saved", not "where does this one map go".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingFields {
    pub pinned: Stamped<FieldValue<bool>>,
    pub pin_alias: Stamped<FieldValue<AliasLetter>>,
    pub label: Stamped<FieldValue<String>>,
    pub secret: Stamped<FieldValue<bool>>,
}

impl PendingFields {
    /// True when no register has an opinion, in which case there is nothing to carry.
    fn is_empty(&self) -> bool {
        self.pinned.stamp.is_unset()
            && self.pin_alias.stamp.is_unset()
            && self.label.stamp.is_unset()
            && self.secret.stamp.is_unset()
    }
}

/// What the merge refused, discarded or could not decide.
///
/// NOT a status variant, and `DIBS-M72` criterion 8 is emphatic about why: "this enum's subject is
/// the Nest and the devices in it … a clip losing its ⌥-letter to a peer's claim is a property of a
/// clip", so it "is reported rather than minted". Sorted and deduplicated, so the note list is a
/// function of the input set like everything else here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MergeNote {
    /// Every insert for this hash sat at or below the tombstone's stamp.
    InsertSuppressedByTombstone { hash: ContentHash, tombstone_stamp: u64 },
    /// `DIBS-M63` criterion 6. Names the field and the device that wrote it, which the criterion
    /// requires.
    EditDiscardedAboveTombstone {
        hash: ContentHash,
        field: &'static str,
        device: DeviceId,
        counter: u64,
    },
    /// A field edit at or below a tombstone, against a clip a later insert resurrected. No spec
    /// rules this; see the note on [`resolve`].
    EditSuppressedBelowTombstone {
        hash: ContentHash,
        field: &'static str,
        device: DeviceId,
        counter: u64,
    },
    /// A field edit for a hash no insert has arrived for. No spec rules this either.
    EditForUnknownClip { hash: ContentHash, field: &'static str, device: DeviceId },
    /// `DIBS-M65` criterion 8's loser. The clip keeps its row, its pin, its name and its history.
    AliasClaimSkipped { letter: AliasLetter, hash: ContentHash, reason: &'static str },
    /// `DIBS-M65` criterion 5: a local fault that did not cross the device boundary.
    UnparseableMetaJson { hash: ContentHash, device: DeviceId },
    /// `DIBS-M57` criterion 6's carried record.
    UninterpretedRecordKind { kind: u8, count: u64 },
}

/// The values the apply step writes — and the lattice element they were resolved from.
///
/// # THE RESUME POINT IS THE LATTICE, NOT THE ROWS
///
/// A device that pulls on a schedule stores something between two pulls, and the next pull folds
/// new records into it. That something used to be rebuilt from the rows alone
/// ([`MergeState::from_resolved`] walked `clips`), and the rows are a LOSSY VIEW: one id per hash
/// where the lattice holds a claim per id, each with its own stamp; registers a tombstone
/// suppressed, which the row shows as unset; an ⌥-letter a loser held, which the row shows as
/// cleared; the copy vector and the claims of a hash with no surviving row; the devices whose
/// `meta_json` would not parse. Every one of those was measured diverging across a resume point —
/// `clips.id` first, because two Macs copying the same bytes is this product's first sentence, and
/// then twelve more fields once the comparator stopped stopping at `id`.
///
/// No better rebuild exists, because the information is not in the view to rebuild from. So the
/// view now CARRIES the lattice it was resolved from, `from_resolved` hands it back unchanged, and
/// `from_resolved(&resolve(s)) == s` for every `s`. A resume point is therefore exactly as good as
/// never having stopped, which is the property `DIBS-M66`'s "however they were batched" asks for.
///
/// The consequence for storage, and the one thing a caller must not get wrong: **persist
/// [`ResolvedState::lattice`], and derive the rows from it.** A store that saves only the rows and
/// rebuilds the lattice from them reintroduces the defect exactly, with every test in this file
/// still green, because no test here can see what a caller chose to write.
///
/// The field is private so that only [`resolve`] can pair a view with a lattice; the view's own
/// fields stay public because the apply step reads them and tests tamper with them. Editing the
/// view does not edit the lattice — it is a projection, not a second source of truth.
///
/// NO `Default`, DELIBERATELY. With one, `ResolvedState::default()` plus the public view fields let
/// a caller fill a "state" in from database rows; [`MergeState::from_resolved`] then hands back the
/// EMPTY lattice the default carried, the next pull resumes from nothing, and a deleted clip comes
/// back — the original defect, with every comparison of the views still agreeing. Without it, the
/// only way to hold a `ResolvedState` is to have resolved a lattice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedState {
    pub clips: BTreeMap<ContentHash, ResolvedClip>,
    pub tombstones: BTreeMap<ContentHash, ResolvedTombstone>,
    /// The converged ⌥-letter NAMESPACE: letter to the hash that holds it.
    pub aliases: BTreeMap<AliasLetter, ContentHash>,
    /// Field edits whose insert has not arrived. See [`PendingFields`]. A view of registers the
    /// lattice holds; it is what made the first resume-point defect visible, and the carried
    /// lattice is what makes `resolve` → `from_resolved` → `resolve` the identity.
    pub pending: BTreeMap<ContentHash, PendingFields>,
    /// Record kinds this build did not interpret, as the SET of record identities per kind.
    ///
    /// A SET AND NOT A COUNT, because a count is not a lattice. `accumulate` summed per record
    /// while [`join`] took a max, so one pull of four unknown records reported 4 and two pulls of
    /// two reported 2 — the same partition dependence the `pending` map was added to remove, in a
    /// field the type's own doc comment claimed was "a function of the input set like everything
    /// else here". A union of identities is order-, batch- and duplication-independent by
    /// construction, and [`MergeNote::UninterpretedRecordKind`]'s count is its cardinality.
    ///
    /// GROWTH, stated rather than discovered: one [`Carried`] per record this build could not
    /// interpret, payload included. That is bounded by the uninterpreted history, not by the clip
    /// count, and the place to prune it is the snapshot stage (`sync/compact.rs`, not this wave).
    /// The alternative — keep a count and redefine it as "the most any one replay saw" — is bounded
    /// but reports a number that is not the number of records, and this field is the only place a
    /// future group record is visible at all.
    pub uninterpreted: BTreeMap<u8, BTreeSet<Carried>>,
    /// Every item the lattice knows, live or removed. See [`ResolvedItem`].
    pub items: BTreeMap<ItemKey, ResolvedItem>,
    /// What the merge refused, discarded or could not decide. Sorted and deduplicated, and a
    /// function of the lattice alone — so of the input SET, and of the input PARTITION too.
    pub notes: Vec<MergeNote>,
    /// The lattice element this view was resolved from. See the type's doc: this, and not the
    /// view, is what a resume point must store.
    lattice: MergeState,
}

impl ResolvedState {
    /// The lattice element this state was resolved from — what a resume point stores.
    pub fn lattice(&self) -> &MergeState {
        &self.lattice
    }

    /// The same, by value, for a caller that is done with the view.
    pub fn into_lattice(self) -> MergeState {
        self.lattice
    }
}

// ---------------------------------------------------------------------------------------------
// Accumulation.
// ---------------------------------------------------------------------------------------------

/// Read `meta_json` leniently. Unparseable JSON, or JSON that is not an object, reads as NO
/// metadata — the same choice the shipped readers already make
/// (`src-tauri/src/store/clips.rs:649`, "corrupt JSON as no metadata").
///
/// `META_LABEL_KEY` is `"label"` (`src-tauri/src/store/clips.rs:437`) and `META_SECRET_KEY` is
/// `"secret"` (`:665`). Spelled as literals here rather than imported because those constants are
/// `store`'s and this file is pure of `store`.
fn parse_meta(meta_json: &str) -> Option<(Option<String>, Option<bool>)> {
    let value: serde_json::Value = serde_json::from_str(meta_json).ok()?;
    let object = value.as_object()?;
    let label = object.get("label").and_then(|v| v.as_str()).map(|s| s.to_owned());
    let secret = object.get("secret").and_then(|v| v.as_bool());
    Some((label, secret))
}

/// Raise a stamped max-register. The tie breaks on the device id, which `DIBS-M65` criterion 4 rules
/// and which `DIBS-M66` criterion 4 is the property of: "without a tie-break the two merges differ
/// and criterion 1 fails on a fixture nobody would think to write".
///
/// THE SECOND TIE-BREAK — THE VALUE — WAS FOUND BY MUTATION TESTING AND NO SPEC NAMES IT.
/// `DIBS-M65` criterion 4's tie-break is the device id, which makes `(counter, device)` the key. That
/// key is NOT total: one device can publish two different values for one field at one counter — a
/// buggy writer, a restored backup that re-used a counter, or a peer that simply does not advance.
/// With `(counter, device)` alone, `join(a, b)` keeps `a`'s value and `join(b, a)` keeps `b`'s, so
/// the merge stops being commutative on a fixture no criterion contains. Comparing `(stamp, value)`
/// makes this a genuine join — idempotent, commutative and associative — at the cost of one
/// `T: Ord` bound and one arbitrary-but-deterministic choice in a case that should never occur.
/// Reported as an implementation choice, not presented as a ruling.
fn raise<T: Clone + Ord>(slot: &mut Stamped<FieldValue<T>>, stamp: FieldStamp, value: FieldValue<T>) {
    if (&stamp, &value) > (&slot.stamp, &slot.value) {
        slot.stamp = stamp;
        slot.value = value;
    }
}

/// THE ONE COMPARISON IN THIS FILE THAT IS NOT A STAMP COMPARE, and the reason is a privacy bug.
///
/// `DIBS-M65` criterion 7: the comparison "reads the counter first and the value only on a tie, so
/// an implementation that compares the packed `secret_stamp` as one string FAILS this criterion
/// rather than passing it on a fixture where the hiding device happens to sort later". The equal-
/// counter tie resolves to HIDDEN, in both directions, so exchanging the two device ids does not
/// change the answer.
///
/// It is a MAX-REGISTER and NOT a monotone OR-join. An un-mark at a strictly greater counter WINS
/// and leaves a value with no `secret` key at all — "and specifically not to `secret` of `false`".
/// The spec rejects monotonicity by name: "A pure monotone OR-join would be safer and simpler and
/// would break that criterion silently: the un-mark would be local-only and the next pull would
/// re-hide the clip, with no event and nothing on screen."
fn secret_join(
    slot: &mut Stamped<FieldValue<bool>>,
    stamp: FieldStamp,
    value: FieldValue<bool>,
) {
    // Step 1: the counter, on its own.
    if stamp.counter > slot.stamp.counter {
        slot.stamp = stamp;
        slot.value = value;
        return;
    }
    if stamp.counter < slot.stamp.counter {
        return;
    }
    // Step 2, reached only on an equal counter: the VALUE, where hidden wins.
    let incoming_hides = matches!(value, FieldValue::Set(true));
    let current_hides = matches!(slot.value, FieldValue::Set(true));
    if incoming_hides && !current_hides {
        slot.stamp = stamp;
        slot.value = value;
        return;
    }
    if current_hides && !incoming_hides {
        return;
    }
    // Step 3, reached only when the counters AND the hiddenness agree: the device id and then the
    // value, so that the STORED stamp and the stored spelling both converge. Nothing a user can see
    // turns on this branch — the resolved hiddenness is already decided — but `DIBS-M66` criterion
    // 1's field-by-field comparison reads `secret` and `secret_stamp`, so a merge that left either
    // one to arrival order would fail a convergence assertion on a field the user cannot see. The
    // value is the second key for the same reason it is in `raise`: `(counter, device)` is not a
    // total key over one device's own records.
    if (&stamp.device, &value) > (&slot.stamp.device, &slot.value) {
        slot.stamp = stamp;
        slot.value = value;
    }
}

/// `secret` has exactly two legal spellings on the wire and `false` is not one of them.
///
/// `set_secret` removes the key rather than writing `false`, "matching how a cleared label is
/// removed: one spelling for 'not a secret'" (`src-tauri/src/store/clips.rs:770-772`), and
/// `DIBS-M65` criterion 7's amendment makes a second spelling a convergence bug because `DIBS-M66`
/// criterion 1 compares `meta_json` field by field. So an EDIT carrying `false` is normalised to a
/// clear: the user's act was to un-hide, and that is what a clear means.
fn normalise_secret_edit(value: Option<Literal>) -> FieldValue<bool> {
    match value {
        Some(Literal::Bool(true)) => FieldValue::Set(true),
        Some(Literal::Bool(false)) | None => FieldValue::Cleared,
        // A text value for a boolean field is a malformed record. Treated as a clear rather than as
        // `true`, because inventing a hide the user did not ask for is the error that hides data,
        // and the recovery for a lost un-hide is one keystroke.
        Some(Literal::Text(_)) => FieldValue::Cleared,
    }
}

/// Fold one record into the lattice.
fn ingest(state: &mut MergeState, id: &RecordId, record: &Record) {
    match record {
        Record::Insert(insert) => {
            let slot = state.hashes.entry(insert.hash.clone()).or_default();
            let stamp = FieldStamp::new(insert.existence_lamport, id.device());

            let claim = ExistenceClaim::single(
                insert.existence_lamport,
                &insert.first_copied_at,
                &insert.last_copied_at,
                insert.utis.clone(),
                Stamped { value: insert.preview.clone(), stamp: stamp.clone() },
                Stamped { value: insert.provenance.clone(), stamp: stamp.clone() },
            );
            match slot.claims.get_mut(&insert.id) {
                Some(existing) => existing.join(&claim),
                None => {
                    slot.claims.insert(insert.id.clone(), claim);
                }
            }

            slot.copies.observe(id.device(), insert.incarnation, insert.copy_count);

            // `pinned` is a non-null column, so an insert always has an opinion about it.
            raise(&mut slot.pinned, stamp.clone(), FieldValue::Set(insert.pinned));
            // An alias is an opinion only when present; see the field's doc comment.
            if let Some(letter) = &insert.pin_alias {
                raise(&mut slot.pin_alias, stamp.clone(), FieldValue::Set(letter.clone()));
            }
            match parse_meta(&insert.meta_json) {
                Some((label, secret)) => {
                    if let Some(label) = label {
                        raise(&mut slot.label, stamp.clone(), FieldValue::Set(label));
                    }
                    // `secret: true` is an opinion. `secret: false` is NOT: on an insert the
                    // absence of the key is the normal spelling for "not a secret", so a literal
                    // `false` is an ambiguity, and the safe reading of an ambiguity about this
                    // field is silence rather than an un-hide nobody asked for.
                    if secret == Some(true) {
                        secret_join(&mut slot.secret, stamp.clone(), FieldValue::Set(true));
                    }
                }
                None => {
                    slot.unparseable_meta_from.insert(id.device().to_owned());
                }
            }
        }
        Record::Tombstone(tombstone) => {
            let slot = state.hashes.entry(tombstone.hash.clone()).or_default();
            if tombstone_beats(tombstone, slot.tombstone.as_ref()) {
                slot.tombstone = Some(tombstone.clone());
            }
        }
        Record::FieldEdit(edit) => {
            let slot = state.hashes.entry(edit.hash.clone()).or_default();
            let stamp = FieldStamp::new(edit.counter, id.device());
            match edit.field {
                Field::Pinned => {
                    let value = match &edit.value {
                        Some(Literal::Bool(b)) => FieldValue::Set(*b),
                        // `pinned` has no third state: the column is `INTEGER NOT NULL DEFAULT 0`
                        // (`src-tauri/src/store/migrations.rs:38`), so a clear is `false`.
                        Some(Literal::Text(_)) | None => FieldValue::Cleared,
                    };
                    raise(&mut slot.pinned, stamp, value);
                }
                Field::PinAlias => {
                    let value = match &edit.value {
                        Some(Literal::Text(letter)) => FieldValue::Set(letter.clone()),
                        Some(Literal::Bool(_)) | None => FieldValue::Cleared,
                    };
                    raise(&mut slot.pin_alias, stamp, value);
                }
                Field::Label => {
                    let value = match &edit.value {
                        Some(Literal::Text(text)) => FieldValue::Set(text.clone()),
                        Some(Literal::Bool(_)) | None => FieldValue::Cleared,
                    };
                    raise(&mut slot.label, stamp, value);
                }
                Field::Secret => {
                    let value = normalise_secret_edit(edit.value.clone());
                    secret_join(&mut slot.secret, stamp, value);
                }
            }
        }
        Record::AliasClaim(claim) => {
            // A letter-keyed claim is the same per-clip max-register raise, applied to the clip the
            // claim names. The LETTER's uniqueness is enforced in `resolve`, where every claim is
            // in hand at once; that is the only place it can be, because two clips claiming one
            // letter is a cross-clip fact.
            let Some(hash) = &claim.hash else {
                // A release names a letter and no clip. It cannot be routed to a per-clip register,
                // so it is expressed as a clear on whichever clip currently holds the letter, which
                // `resolve` cannot know either. Deliberately a no-op in this wave, and reported as
                // an uninterpreted shape rather than silently dropped.
                // The letter and the counter ride along as the carried payload, so a build that
                // implements releases can interpret this one from a stored lattice.
                let payload = serde_json::json!({ "letter": claim.letter, "counter": claim.counter })
                    .to_string()
                    .into_bytes();
                state
                    .uninterpreted
                    .entry(ALIAS_RELEASE_PSEUDO_KIND)
                    .or_default()
                    .insert(Carried { id: id.clone(), flags: 0, payload });
                return;
            };
            let slot = state.hashes.entry(hash.clone()).or_default();
            let stamp = FieldStamp::new(claim.counter, id.device());
            raise(&mut slot.pin_alias, stamp, FieldValue::Set(claim.letter.clone()));
        }
        Record::ItemEdit(edit) => {
            let slot = state.items.entry(edit.item.clone()).or_default();
            let register = slot.fields.entry(edit.field.clone()).or_default();
            let value = match &edit.value {
                Some(text) => FieldValue::Set(text.clone()),
                None => FieldValue::Cleared,
            };
            raise(register, FieldStamp::new(edit.counter, id.device()), value);
        }
        Record::ItemRemoval(removal) => {
            let slot = state.items.entry(removal.item.clone()).or_default();
            let stamp = FieldStamp::new(removal.counter, id.device());
            if stamp > slot.removed {
                slot.removed = stamp;
            }
        }
        Record::Unknown { kind, flags, payload } => {
            state.uninterpreted.entry(*kind).or_default().insert(Carried {
                id: id.clone(),
                flags: *flags,
                payload: payload.clone(),
            });
        }
    }
}

/// The tombstone register's order, ONE function for `ingest` and `join` so the two cannot drift:
/// the stamp, then `deleted_at` (`DIBS-M64`'s horizon is measured against it, so it must not be
/// arrival-order either), then the hash the tombstone names.
///
/// THE HASH IS THERE ONLY TO MAKE THE ORDER TOTAL, and the case it decides cannot come from a
/// record: `ingest` files a tombstone under its own hash. It can come from a STORED lattice — a
/// tombstone whose `hash` disagrees with the key it sits under, from a half-written or hand-repaired
/// row — and the resume point is a stored lattice now. With two keys, two such tombstones at one
/// stamp and one `deleted_at` made `join` keep whichever side it was called on, so
/// `join(a, b) != join(b, a)`: measured by `the_join_is_a_join_over_every_state_and_not_only_over_
/// folded_records` in `tests/sync_convergence.rs`, which generates states directly.
fn tombstone_beats(incoming: &Tombstone, current: Option<&Tombstone>) -> bool {
    match current {
        None => true,
        Some(current) => {
            (incoming.existence_lamport, incoming.deleted_at.as_str(), incoming.hash.as_str())
                > (current.existence_lamport, current.deleted_at.as_str(), current.hash.as_str())
        }
    }
}

/// Reported in [`MergeState::uninterpreted`] for an alias RELEASE, which this wave does not
/// implement. Chosen above the five allocated record kinds and above the proposed alias-claim kind
/// 6 so it cannot be mistaken for a wire value.
const ALIAS_RELEASE_PSEUDO_KIND: u8 = 0xFE;

/// Build a lattice element from a set of records.
///
/// A FOLD OF [`ingest`], AND ITS ORDER CANNOT MATTER: `ingest(s, r)` is `join(s, accumulate(&[r]))`,
/// and [`join`] is commutative, associative and idempotent. So iCloud Drive re-presenting a file —
/// the normal behaviour of this transport rather than a fault
/// (`docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:42-43`), and `DIBS-M62` criterion 3's case —
/// changes nothing, and needs no deduplication to change nothing.
///
/// IT USED TO DEDUPLICATE BY [`RecordId`] FIRST, keeping the LAST record for each identity, and
/// that was a convergence defect of its own: two DIFFERENT records under one identity resolved by
/// list order, and a resume point between them kept both, which neither order did. Two Macs that
/// both believe they are one device (`DIBS-M72`'s `DeviceIdentityConflict`, which `publish.rs`
/// models) allocate the same segment numbers, and a Mac restored from a backup can too; segments
/// are unsigned, so so can anyone who can write to the Nest. Whether a clip the user hid showed its
/// text then depended on which record came last. Now both records are folded, which is the only
/// answer that is a function of the record set.
pub fn accumulate(records: &[(RecordId, Record)]) -> MergeState {
    let mut state = MergeState::default();
    for (id, record) in records {
        ingest(&mut state, id, record);
    }
    state
}

/// The lattice join. Commutative, associative and idempotent by construction: every component is a
/// max-register, a min, a max, a set union or a keyed join of those.
pub fn join(left: &MergeState, right: &MergeState) -> MergeState {
    let mut out = left.clone();
    join_into(&mut out, right);
    out
}

/// [`join`] in place: `*out = join(out, right)`, at a cost proportional to `right` alone.
///
/// THE ONE BODY OF THE JOIN — `join` is a clone and this — so the two cannot drift. It exists for
/// the engine, which folds each round's records into a lattice of the whole history: cloning that
/// lattice once per record made a first sync of a large history quadratic.
pub fn join_into(out: &mut MergeState, right: &MergeState) {
    for (hash, incoming) in &right.hashes {
        let slot = out.hashes.entry(hash.clone()).or_default();
        for (id, claim) in &incoming.claims {
            match slot.claims.get_mut(id) {
                Some(existing) => existing.join(claim),
                None => {
                    slot.claims.insert(id.clone(), claim.clone());
                }
            }
        }
        slot.copies.join(&incoming.copies);
        if let Some(tombstone) = &incoming.tombstone {
            if tombstone_beats(tombstone, slot.tombstone.as_ref()) {
                slot.tombstone = Some(tombstone.clone());
            }
        }
        raise(&mut slot.pinned, incoming.pinned.stamp.clone(), incoming.pinned.value.clone());
        raise(
            &mut slot.pin_alias,
            incoming.pin_alias.stamp.clone(),
            incoming.pin_alias.value.clone(),
        );
        raise(&mut slot.label, incoming.label.stamp.clone(), incoming.label.value.clone());
        secret_join(&mut slot.secret, incoming.secret.stamp.clone(), incoming.secret.value.clone());
        for device in &incoming.unparseable_meta_from {
            slot.unparseable_meta_from.insert(device.clone());
        }
    }
    for (kind, ids) in &right.uninterpreted {
        // A SET UNION, which is the same function `accumulate` computes. The previous version took
        // a max over two counts here while `accumulate` summed per record, so the two paths
        // disagreed: one pull of four unknown records reported 4 and two pulls of two reported 2.
        // A max is idempotent but it is not the cardinality of anything.
        let slot = out.uninterpreted.entry(*kind).or_default();
        for id in ids {
            slot.insert(id.clone());
        }
    }
    for (key, incoming) in &right.items {
        let slot = out.items.entry(key.clone()).or_default();
        for (field, register) in &incoming.fields {
            raise(
                slot.fields.entry(field.clone()).or_default(),
                register.stamp.clone(),
                register.value.clone(),
            );
        }
        if incoming.removed > slot.removed {
            slot.removed = incoming.removed.clone();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Resolution.
// ---------------------------------------------------------------------------------------------

/// Turn the lattice element into the values the apply step writes.
///
/// TWO RULES HERE ARE IMPLEMENTATION CHOICES WITH NO SPEC BEHIND THEM, and both are reported as
/// notes rather than applied silently:
///   1. A field edit AT OR BELOW a surviving tombstone's stamp is suppressed even when a later
///      insert resurrected the clip. `DIBS-M63` criterion 6 rules the edit ABOVE a tombstone
///      (discarded) and `DIBS-M63` criterion 2 rules the insert above it (a new clip whose count is
///      its own); nothing rules a pre-delete pin against a post-delete re-copy. Suppressing is the
///      reading consistent with both — "the user deleted it, so the history went with it".
///   2. A field edit for a hash with no insert anywhere is reported AND CARRIED, in
///      [`ResolvedState::pending`]. It is not applied — there is no row to apply it to — but it is
///      not discarded either, because discarding it made the merge depend on how the pull was
///      partitioned. Carrying the four REGISTERS rather than the records is what keeps this out of
///      the per-record shape `DIBS-M65` finding 1 rejects: the registers are bounded by four per
///      hash however many records arrive. See [`PendingFields`].
pub fn resolve(state: &MergeState) -> ResolvedState {
    let mut out = ResolvedState {
        clips: BTreeMap::new(),
        tombstones: BTreeMap::new(),
        aliases: BTreeMap::new(),
        pending: BTreeMap::new(),
        uninterpreted: BTreeMap::new(),
        items: BTreeMap::new(),
        notes: Vec::new(),
        lattice: MergeState::default(),
    };
    let mut notes: BTreeSet<MergeNote> = BTreeSet::new();
    // (stamp counter, device, hash, letter) for the namespace pass.
    let mut claims: Vec<(u64, DeviceId, ContentHash, AliasLetter)> = Vec::new();

    for (hash, slot) in &state.hashes {
        let tombstone_stamp = slot.tombstone.as_ref().map(|t| t.existence_lamport);
        if let Some(tombstone) = &slot.tombstone {
            out.tombstones.insert(
                hash.clone(),
                ResolvedTombstone {
                    hash: hash.clone(),
                    deleted_at: tombstone.deleted_at.clone(),
                    existence_lamport: tombstone.existence_lamport,
                },
            );
        }

        // THE 2P-SET COMPARISON. A tombstone beats an insert whose stamp is less than OR EQUAL to
        // its own and loses to one that is STRICTLY greater (`DIBS-M63` criteria 1, 2 and 3). The
        // equality is its own criterion because "greater than" and "greater than or equal to" are
        // one character apart in the implementation.
        let surviving: BTreeMap<&ClipId, &ExistenceClaim> = slot
            .claims
            .iter()
            .filter(|(_, claim)| match tombstone_stamp {
                Some(stamp) => claim.existence_lamport() > stamp,
                None => true,
            })
            .collect();

        let field_stamps = [
            (Field::Pinned, &slot.pinned.stamp),
            (Field::PinAlias, &slot.pin_alias.stamp),
            (Field::Label, &slot.label.stamp),
            (Field::Secret, &slot.secret.stamp),
        ];

        if surviving.is_empty() {
            if !slot.claims.is_empty() {
                notes.insert(MergeNote::InsertSuppressedByTombstone {
                    hash: hash.clone(),
                    tombstone_stamp: tombstone_stamp.unwrap_or(0),
                });
            }
            // `DIBS-M63` CRITERION 6: an edit above a tombstone is discarded and REPORTED, naming
            // the field and the device that wrote it — and specifically not resurrecting the clip
            // and not applied to a row that does not exist.
            for (field, stamp) in field_stamps {
                if stamp.is_unset() {
                    continue;
                }
                if let Some(tombstone_stamp) = tombstone_stamp {
                    if stamp.counter > tombstone_stamp {
                        notes.insert(MergeNote::EditDiscardedAboveTombstone {
                            hash: hash.clone(),
                            field: field.name(),
                            device: stamp.device.clone(),
                            counter: stamp.counter,
                        });
                    } else {
                        notes.insert(MergeNote::EditSuppressedBelowTombstone {
                            hash: hash.clone(),
                            field: field.name(),
                            device: stamp.device.clone(),
                            counter: stamp.counter,
                        });
                    }
                } else {
                    notes.insert(MergeNote::EditForUnknownClip {
                        hash: hash.clone(),
                        field: field.name(),
                        device: stamp.device.clone(),
                    });
                }
            }
            // AND THE REGISTERS THEMSELVES ARE CARRIED RATHER THAN DROPPED.
            //
            // DISCARDING AN EDIT AND FORGETTING THE REGISTER THAT HOLDS IT ARE DIFFERENT ACTS, and
            // conflating them is what made the merge depend on how the pull was partitioned.
            // `DIBS-M63` criterion 6 rules the RESOLUTION — an edit above a tombstone is discarded,
            // reported, not resurrecting the clip and not applied to a row that does not exist —
            // and all of that still holds: nothing here builds a clip, because a clip is built from
            // surviving CLAIMS and never from a register.
            //
            // What the criterion does not license is forgetting the edit, and a second insert ABOVE
            // the same tombstone is exactly the case where the difference shows: `DIBS-M63`
            // criterion 2's re-copy resurrects the hash, the edit above the tombstone legitimately
            // applies to it, and a reader whose resume point fell between the two reached a
            // different history from a reader who saw both in one pull. Found by this function's own
            // partition-invariance test at the tombstone fixture, after the no-tombstone case was
            // already fixed — the same defect twice.
            //
            // Registers at or BELOW the tombstone are carried too, even though implementation
            // choice 1 suppresses them: carrying them costs nothing (the suppression runs again on
            // the next resolve, so the value is identical) and it keeps the suppression NOTE
            // identical as well, which is the only other thing a reader can observe.
            let carried = PendingFields {
                pinned: slot.pinned.clone(),
                pin_alias: slot.pin_alias.clone(),
                label: slot.label.clone(),
                secret: slot.secret.clone(),
            };
            if !carried.is_empty() {
                out.pending.insert(hash.clone(), carried);
            }
            continue;
        }

        // `DIBS-M62` criterion 4: the lexicographically smaller id survives, "because the tie has to
        // break on something both machines can compute without talking".
        let id = (*surviving.keys().next().expect("non-empty")).clone();
        let superseded: BTreeSet<ClipId> =
            slot.claims.keys().filter(|candidate| **candidate != id).cloned().collect();

        let mut first_copied_at: Option<&str> = None;
        let mut last_copied_at: Option<&str> = None;
        let mut utis: BTreeSet<String> = BTreeSet::new();
        let mut existence_lamport = 0u64;
        let mut preview: Option<&Stamped<String>> = None;
        let mut provenance: Option<&Stamped<Provenance>> = None;
        for claim in surviving.values() {
            // ONLY THE LIVES ABOVE THE TOMBSTONE. A claim survives because one of its inserts is
            // newer than the delete; the ones that are not belong to the life the user deleted, and
            // their times and flavours must not come back with the new one. See `ExistenceClaim`.
            for life in claim.lives_above(tombstone_stamp) {
                first_copied_at = Some(match first_copied_at {
                    Some(current) if current <= life.first_copied_at.as_str() => current,
                    _ => life.first_copied_at.as_str(),
                });
                last_copied_at = Some(match last_copied_at {
                    Some(current) if current >= life.last_copied_at.as_str() => current,
                    _ => life.last_copied_at.as_str(),
                });
                for uti in &life.utis {
                    utis.insert(uti.clone());
                }
            }
            existence_lamport = existence_lamport.max(claim.existence_lamport());
            // THE SAME TUPLE KEY AS `ExistenceClaim::join`, and these were the last two bare
            // stamp compares in this file.
            //
            // A tie here was never a convergence bug the way the one in `join` was: this fold
            // walks `claims`, a `BTreeMap<ClipId, _>`, so with `>` being strict the winner was
            // the SMALLEST ClipId and that is a pure function of the state. But it left the file
            // with two different undocumented answers to one question — `join` kept the greater
            // VALUE, `resolve` kept the smaller ClipId — and a reader comparing the two sites
            // would reasonably assume they agreed. Worse, the determinism was a property of the
            // container rather than of the comparison, so a later change from `BTreeMap` to
            // anything unordered would silently change the resolved preview with every test
            // still green.
            //
            // Comparing the tuple makes the answer a function of the stamps and values alone,
            // independent of iteration order, and makes `resolve` agree with `join` — which is
            // what the lattice-to-view correspondence needs if it is ever to be asserted.
            if preview.is_none_or(|current| {
                (&claim.preview.stamp, &claim.preview.value) > (&current.stamp, &current.value)
            }) {
                preview = Some(&claim.preview);
            }
            if provenance.is_none_or(|current| {
                (&claim.provenance.stamp, &claim.provenance.value)
                    > (&current.stamp, &current.value)
            }) {
                provenance = Some(&claim.provenance);
            }
        }

        // Each field's resolved stamp is compared against the tombstone on its own, which is what
        // keeps the five stamps independent. See implementation choice 1 on this function.
        let mut pinned = slot.pinned.clone();
        let mut pin_alias = slot.pin_alias.clone();
        let mut label = slot.label.clone();
        let mut secret = slot.secret.clone();
        if let Some(tombstone_stamp) = tombstone_stamp {
            for (field, stamp) in field_stamps {
                if stamp.is_unset() || stamp.counter > tombstone_stamp {
                    continue;
                }
                notes.insert(MergeNote::EditSuppressedBelowTombstone {
                    hash: hash.clone(),
                    field: field.name(),
                    device: stamp.device.clone(),
                    counter: stamp.counter,
                });
                match field {
                    Field::Pinned => pinned = Stamped::default(),
                    Field::PinAlias => pin_alias = Stamped::default(),
                    Field::Label => label = Stamped::default(),
                    Field::Secret => secret = Stamped::default(),
                }
            }
        }

        for device in &slot.unparseable_meta_from {
            notes.insert(MergeNote::UnparseableMetaJson {
                hash: hash.clone(),
                device: device.clone(),
            });
        }

        if let FieldValue::Set(letter) = &pin_alias.value {
            claims.push((
                pin_alias.stamp.counter,
                pin_alias.stamp.device.clone(),
                hash.clone(),
                letter.clone(),
            ));
        }

        out.clips.insert(
            hash.clone(),
            ResolvedClip {
                hash: hash.clone(),
                id,
                superseded_ids: superseded,
                existence_lamport,
                first_copied_at: first_copied_at.unwrap_or_default().to_owned(),
                last_copied_at: last_copied_at.unwrap_or_default().to_owned(),
                copies: slot.copies.clone(),
                incarnation: tombstone_stamp.unwrap_or(0),
                pinned: Stamped {
                    value: matches!(pinned.value, FieldValue::Set(true)),
                    stamp: pinned.stamp,
                },
                pin_alias,
                label,
                secret,
                utis,
                peer_preview: preview.map(|p| p.value.clone()).unwrap_or_default(),
                peer_provenance: provenance.map(|p| p.value.clone()).unwrap_or_default(),
            },
        );
    }

    // THE ⌥-LETTER NAMESPACE PASS. `DIBS-M65` criterion 8: order every claim by (stamp, device id)
    // DESCENDING and assign GREEDILY, skipping a claim whose letter or whose clip is already taken.
    // Greedy is optimal rather than a heuristic because a clip holds at most one letter. The loser
    // keeps its row, its pin, its name and its history, so nothing becomes evictable and no clip
    // can be lost to this rule.
    //
    // The hash is the last sort key so the order is TOTAL: without it, one device writing two
    // claims at one counter would leave the assignment dependent on map iteration order, which is
    // the class of defect `DIBS-M66` exists to forbid.
    claims.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2))
    });
    let mut taken_letters: BTreeSet<&AliasLetter> = BTreeSet::new();
    let mut taken_clips: BTreeSet<&ContentHash> = BTreeSet::new();
    let mut awarded: Vec<(AliasLetter, ContentHash)> = Vec::new();
    for (_, _, hash, letter) in &claims {
        if taken_letters.contains(letter) {
            notes.insert(MergeNote::AliasClaimSkipped {
                letter: letter.clone(),
                hash: hash.clone(),
                reason: "the letter is held by a claim at a higher stamp",
            });
            continue;
        }
        if taken_clips.contains(hash) {
            notes.insert(MergeNote::AliasClaimSkipped {
                letter: letter.clone(),
                hash: hash.clone(),
                reason: "the clip already holds another letter",
            });
            continue;
        }
        taken_letters.insert(letter);
        taken_clips.insert(hash);
        awarded.push((letter.clone(), hash.clone()));
    }
    for (letter, hash) in awarded {
        out.aliases.insert(letter, hash);
    }
    // Every clip whose claim lost keeps its row and loses only the letter. The stamp stays, so the
    // loss is a value the row holds rather than an absence a stale record can overwrite.
    for clip in out.clips.values_mut() {
        if let FieldValue::Set(letter) = clip.pin_alias.value.clone() {
            if out.aliases.get(&letter) != Some(&clip.hash) {
                clip.pin_alias.value = FieldValue::Cleared;
            }
        }
    }

    out.uninterpreted = state.uninterpreted.clone();
    for (kind, ids) in &state.uninterpreted {
        notes.insert(MergeNote::UninterpretedRecordKind {
            kind: *kind,
            count: ids.len() as u64,
        });
    }

    for (key, item) in &state.items {
        let mut fields = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        for (name, register) in &item.fields {
            stamps.insert(name.clone(), register.stamp.clone());
            if let FieldValue::Set(value) = &register.value {
                fields.insert(name.clone(), value.clone());
            }
        }
        out.items.insert(
            key.clone(),
            ResolvedItem { live: item.is_live(), fields, stamps, removed: item.removed.clone() },
        );
    }

    out.notes = notes.into_iter().collect();
    // The view's source, carried so the resume point loses nothing. See `ResolvedState`.
    out.lattice = state.clone();
    out
}

/// Records in, resolved state out. The whole engine.
pub fn merge(records: &[(RecordId, Record)]) -> ResolvedState {
    resolve(&accumulate(records))
}

/// Merge several already-resolved states and a batch of new records — which is what a device with a
/// resume point actually does. `DIBS-M65` criterion 6 hands the merge "one row and one record", and
/// `DIBS-M66` criterion 2's associativity is about exactly this partial pull.
pub fn merge_into(state: &MergeState, records: &[(RecordId, Record)]) -> ResolvedState {
    resolve(&join(state, &accumulate(records)))
}

impl MergeState {
    /// The lattice element a resolved state was resolved from: what a pull resumes from.
    ///
    /// # THIS USED TO REBUILD THE LATTICE FROM THE ROWS, AND THAT WAS THE CONVERGENCE DEFECT
    ///
    /// It walked `state.clips` — one [`ResolvedClip`] per hash — and inserted ONE
    /// [`ExistenceClaim`] keyed by the surviving `clip.id`, stamped with the MAX existence stamp of
    /// the claims it stood for. So a hash two Macs had copied came back with one claim wearing the
    /// younger claim's stamp, and a tombstone that fell between the two stamps could suppress the
    /// older claim before a resume point and not after it: one pass resolved `clips.id` to `"b"`,
    /// a pull split between the inserts and the tombstone resolved it to `"a"`. Pinned by
    /// `an_id_chosen_for_bytes_copied_on_two_macs_survives_a_resume_point` and
    /// `from_resolved_carries_every_existence_claim_and_not_only_the_winner`.
    ///
    /// The collapse was not the only loss, and a fix that repaired only it would have left the
    /// rest. Measured with the [`differences`] census over 14,516 single-cut partitions of 2,048
    /// generated record sets (`tests/sync_convergence.rs`), the rebuild also lost:
    ///   * the times, UTIs, preview and provenance of a claim a tombstone suppressed, which the
    ///     collapsed claim then carried past the tombstone;
    ///   * the DEVICE of the preview and provenance stamps, which it replaced with the clip id, so
    ///     an equal-stamp tie between two Macs broke on an id instead of a device;
    ///   * every register a tombstone suppressed, which the row shows as unset;
    ///   * `pinned`'s third state, spelling `Cleared` as `Set(false)` — so a clear and a set at one
    ///     stamp resolved to unpinned in one pass and PINNED across a resume point;
    ///   * the ⌥-letter of a clip that lost the namespace, which the row shows as cleared — so when
    ///     the winner later let the letter go, one pass gave it to the loser and a resumed pull gave
    ///     it to nobody;
    ///   * the claims and the copy vector of a hash with no surviving row;
    ///   * the devices whose `meta_json` would not parse.
    ///
    /// None of that is recoverable from the rows, so nothing rebuilds it. [`resolve`] keeps the
    /// lattice it resolved, and this hands it back: `from_resolved(&resolve(s)) == s` for every `s`.
    /// The superseded ids, which this comment once said were "LOST IN THE DATABASE TOO", are claims
    /// in the lattice like any other and now survive a resume point with it.
    pub fn from_resolved(state: &ResolvedState) -> MergeState {
        state.lattice.clone()
    }
}

// ---------------------------------------------------------------------------------------------
// The comparison. `DIBS-M66` criterion 5 is the positive control for every other property here.
// ---------------------------------------------------------------------------------------------

/// What a [`Difference`] is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    /// A resolved clip, by hash.
    Clip(ContentHash),
    /// A resolved tombstone, by hash.
    Tombstone(ContentHash),
    /// The ⌥-letter namespace, as a whole.
    Aliases,
    /// The carried registers of a hash whose insert has not arrived ([`ResolvedState::pending`]).
    Pending(ContentHash),
    /// The identities of the records of one kind this build did not interpret.
    Uninterpreted(u8),
    /// The merge's report, [`ResolvedState::notes`].
    Notes,
    /// The lattice element behind the view, by hash ([`ResolvedState::lattice`]). Two views can
    /// agree while their sources do not, and the next record then resolves them apart, so a
    /// census that stopped at the view would call a state converged one record too early.
    Lattice(ContentHash),
    /// A note, a chosen setting, or any other item ([`ResolvedState::items`]).
    Item(ItemKey),
}

/// One field on which two resolved states disagree.
///
/// The unit of [`differences`], which is a CENSUS: it reports every field that differs, not the
/// first one. See that function for why the distinction cost this file a withdrawn finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub subject: Subject,
    /// The field, by its column name where it has one (`pinned_stamp`, `alias_stamp`, …), and
    /// `presence` when the subject exists on one side only.
    pub field: &'static str,
    /// Whether [`first_difference`] reads this field: `DIBS-M66` criterion 1's list, plus
    /// `peer_preview` (see the note on it in [`differences`]). Everything else is in the census
    /// only.
    pub cross_machine: bool,
    /// One sentence naming both values. Clip text is withheld; see `peer_preview`.
    message: String,
}

impl Difference {
    fn new(subject: Subject, field: &'static str, cross_machine: bool, message: String) -> Self {
        Self { subject, field, cross_machine, message }
    }

    /// The sentence, which never contains a clip's text.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// EVERY field on which two resolved states disagree, in a fixed order.
///
/// # WHY A CENSUS AND NOT A FIRST DIFFERENCE
///
/// [`first_difference`] used to be the only comparator, and it `return`ed on the first mismatch
/// with `id` compared FIRST. So once `id` diverged nothing after it was examined, and a sweep run
/// through it reported the resume-point defect as "exactly one field, `id`" — a claim that was an
/// artefact of the oracle and had to be withdrawn (`bf3292e`). A comparator that stops at the
/// first field cannot measure how far a defect reaches. This one does not stop.
///
/// [`first_difference`] and [`first_field_difference`] are now VIEWS of this list, so the field
/// list exists once and the three cannot drift apart — two hand-maintained lists of the same
/// fields with different message shapes was the audit's other finding.
///
/// # WHAT IT COMPARES
///
/// Every field of every [`ResolvedClip`], every [`ResolvedTombstone`], the alias namespace, every
/// [`PendingFields`] register, the uninterpreted record identities and the notes. Fields
/// [`first_difference`] reads are marked [`Difference::cross_machine`]; the census adds
/// `peer_provenance`, `superseded_ids`, `pending`, `uninterpreted` and `notes`, each of which has a
/// documented reason to be outside `DIBS-M66` criterion 1's list and none of which has a reason to
/// be outside a measurement.
///
/// Clip text is never put in a message: `peer_preview` reports lengths and withholds values, for
/// the reason given at that field below.
pub fn differences(left: &ResolvedState, right: &ResolvedState) -> Vec<Difference> {
    // The same compile-time census as in `clip_differences`, one level up: a field added to
    // `ResolvedState`, `ResolvedTombstone` or `PendingFields` must be named here to build.
    let ResolvedState {
        clips: _,
        tombstones: _,
        aliases: _,
        pending: _,
        uninterpreted: _,
        items: _,
        notes: _,
        lattice: _,
    } = left;
    let mut out = Vec::new();

    let hashes: BTreeSet<&ContentHash> = left.clips.keys().chain(right.clips.keys()).collect();
    for hash in hashes {
        match (left.clips.get(hash), right.clips.get(hash)) {
            (Some(a), Some(b)) => clip_differences(hash, a, b, &mut out),
            (Some(_), None) => out.push(Difference::new(
                Subject::Clip(hash.clone()),
                "presence",
                true,
                format!("clip {hash} present on the left and absent on the right"),
            )),
            (None, Some(_)) => out.push(Difference::new(
                Subject::Clip(hash.clone()),
                "presence",
                true,
                format!("clip {hash} absent on the left and present on the right"),
            )),
            (None, None) => unreachable!("the hash came from one of the two maps"),
        }
    }

    let graves: BTreeSet<&ContentHash> =
        left.tombstones.keys().chain(right.tombstones.keys()).collect();
    for hash in graves {
        let subject = || Subject::Tombstone(hash.clone());
        match (left.tombstones.get(hash), right.tombstones.get(hash)) {
            (Some(a), Some(b)) => {
                let ResolvedTombstone { hash: _, deleted_at: _, existence_lamport: _ } = a;
                if a.deleted_at != b.deleted_at {
                    out.push(Difference::new(
                        subject(),
                        "deleted_at",
                        true,
                        format!("tombstone {hash} deleted_at: {} vs {}", a.deleted_at, b.deleted_at),
                    ));
                }
                if a.existence_lamport != b.existence_lamport {
                    out.push(Difference::new(
                        subject(),
                        "existence_lamport",
                        true,
                        format!(
                            "tombstone {hash} existence_lamport: {} vs {}",
                            a.existence_lamport, b.existence_lamport
                        ),
                    ));
                }
                if a.hash != b.hash {
                    out.push(Difference::new(
                        subject(),
                        "hash",
                        false,
                        format!("tombstone {hash} hash: {} vs {}", a.hash, b.hash),
                    ));
                }
            }
            (Some(_), None) => out.push(Difference::new(
                subject(),
                "presence",
                true,
                format!("tombstone {hash} present on the left and absent on the right"),
            )),
            (None, Some(_)) => out.push(Difference::new(
                subject(),
                "presence",
                true,
                format!("tombstone {hash} absent on the left and present on the right"),
            )),
            (None, None) => unreachable!("the hash came from one of the two maps"),
        }
    }

    if left.aliases != right.aliases {
        out.push(Difference::new(
            Subject::Aliases,
            "aliases",
            true,
            format!("alias namespace: {:?} vs {:?}", left.aliases, right.aliases),
        ));
    }

    // [`ResolvedState::pending`] IS IN THE CENSUS AND NOT IN `first_difference`. It is a function
    // of the record set like everything else, so it can and must converge; what it does not have is
    // a COLUMN, which is why criterion 1's list — the comparison two Macs could run against their
    // own `clips` rows — does not name it. A measurement has no such constraint.
    let parked: BTreeSet<&ContentHash> = left.pending.keys().chain(right.pending.keys()).collect();
    for hash in parked {
        let subject = || Subject::Pending(hash.clone());
        match (left.pending.get(hash), right.pending.get(hash)) {
            (Some(a), Some(b)) => {
                let PendingFields { pinned: _, pin_alias: _, label: _, secret: _ } = a;
                macro_rules! register {
                    ($name:literal, $lhs:expr, $rhs:expr) => {
                        if $lhs != $rhs {
                            out.push(Difference::new(
                                subject(),
                                $name,
                                false,
                                format!("pending {hash} field {}: {:?} vs {:?}", $name, $lhs, $rhs),
                            ));
                        }
                    };
                }
                register!("pinned", a.pinned, b.pinned);
                register!("pin_alias", a.pin_alias, b.pin_alias);
                register!("label", a.label, b.label);
                register!("secret", a.secret, b.secret);
            }
            (Some(_), None) => out.push(Difference::new(
                subject(),
                "presence",
                false,
                format!("pending {hash} present on the left and absent on the right"),
            )),
            (None, Some(_)) => out.push(Difference::new(
                subject(),
                "presence",
                false,
                format!("pending {hash} absent on the left and present on the right"),
            )),
            (None, None) => unreachable!("the hash came from one of the two maps"),
        }
    }

    let kinds: BTreeSet<&u8> = left.uninterpreted.keys().chain(right.uninterpreted.keys()).collect();
    for kind in kinds {
        let empty = BTreeSet::new();
        let a = left.uninterpreted.get(kind).unwrap_or(&empty);
        let b = right.uninterpreted.get(kind).unwrap_or(&empty);
        if a != b {
            // `Carried`'s `Debug` prints the identity and the payload's length, never its bytes.
            let only_left: Vec<&Carried> = a.difference(b).collect();
            let only_right: Vec<&Carried> = b.difference(a).collect();
            out.push(Difference::new(
                Subject::Uninterpreted(*kind),
                "uninterpreted",
                false,
                format!(
                    "uninterpreted kind {kind}: {} vs {} records; only on the left {only_left:?}, \
                     only on the right {only_right:?}",
                    a.len(),
                    b.len()
                ),
            ));
        }
    }

    // THE ITEMS. Field values are the user's writing (a note's body), so a difference names the
    // field and the two lengths and never either text — the same rule as `peer_preview`.
    let keys: BTreeSet<&ItemKey> = left.items.keys().chain(right.items.keys()).collect();
    for key in keys {
        let subject = || Subject::Item(key.clone());
        let label = format!("{}/{}", key.collection, key.id);
        match (left.items.get(key), right.items.get(key)) {
            (Some(a), Some(b)) => {
                let ResolvedItem { live: _, fields: _, stamps: _, removed: _ } = a;
                if a.live != b.live {
                    out.push(Difference::new(
                        subject(),
                        "live",
                        true,
                        format!("item {label} live: {} vs {}", a.live, b.live),
                    ));
                }
                if a.stamps != b.stamps {
                    out.push(Difference::new(
                        subject(),
                        "stamps",
                        true,
                        format!("item {label} stamps: {:?} vs {:?}", a.stamps, b.stamps),
                    ));
                }
                if a.removed != b.removed {
                    out.push(Difference::new(
                        subject(),
                        "removed",
                        true,
                        format!("item {label} removed: {:?} vs {:?}", a.removed, b.removed),
                    ));
                }
                let names: BTreeSet<&String> = a.fields.keys().chain(b.fields.keys()).collect();
                for name in names {
                    let (x, y) = (a.fields.get(name), b.fields.get(name));
                    if x != y {
                        let chars = |v: Option<&String>| {
                            v.map_or("absent".to_owned(), |v| format!("{} chars", v.chars().count()))
                        };
                        out.push(Difference::new(
                            subject(),
                            "field",
                            true,
                            format!(
                                "item {label} field {name}: <{}, withheld> vs <{}, withheld>",
                                chars(x),
                                chars(y)
                            ),
                        ));
                    }
                }
            }
            (Some(_), None) => out.push(Difference::new(
                subject(),
                "presence",
                true,
                format!("item {label} present on the left and absent on the right"),
            )),
            (None, Some(_)) => out.push(Difference::new(
                subject(),
                "presence",
                true,
                format!("item {label} absent on the left and present on the right"),
            )),
            (None, None) => unreachable!("the key came from one of the two maps"),
        }
    }

    // THE REPORT. `MergeNote` carries hashes, field names, device ids, counters and letters — never
    // a clip's text — so its `Debug` is safe to print.
    if left.notes != right.notes {
        let a: BTreeSet<&MergeNote> = left.notes.iter().collect();
        let b: BTreeSet<&MergeNote> = right.notes.iter().collect();
        let only_left: Vec<&&MergeNote> = a.difference(&b).collect();
        let only_right: Vec<&&MergeNote> = b.difference(&a).collect();
        out.push(Difference::new(
            Subject::Notes,
            "notes",
            false,
            format!("notes: only on the left {only_left:?}; only on the right {only_right:?}"),
        ));
    }

    // THE SOURCE. Last, so every view-level difference is named before the one that explains it.
    // Reported by hash and not printed: the view-level entries above already say what differs in
    // terms a reader can use, and a `HashState` is large.
    let sources: BTreeSet<&ContentHash> =
        left.lattice.hashes.keys().chain(right.lattice.hashes.keys()).collect();
    for hash in sources {
        if left.lattice.hashes.get(hash) != right.lattice.hashes.get(hash) {
            out.push(Difference::new(
                Subject::Lattice(hash.clone()),
                "lattice",
                false,
                format!("lattice {hash}: the merge states behind the two views differ"),
            ));
        }
    }
    // The lattice's `uninterpreted` needs no entry of its own: `resolve` copies it into the view
    // verbatim, so the `Uninterpreted` entries above already compare it. Its `items` DO need one:
    // the view spells a cleared field and a never-set one at the same stamp alike — both absent —
    // and only a stored state can hold the second, so only the lattice can show them apart.
    let item_sources: BTreeSet<&ItemKey> =
        left.lattice.items.keys().chain(right.lattice.items.keys()).collect();
    for key in item_sources {
        if left.lattice.items.get(key) != right.lattice.items.get(key) {
            out.push(Difference::new(
                Subject::Item(key.clone()),
                "lattice",
                false,
                format!("lattice item {}/{}: the merge states behind the two views differ", key.collection, key.id),
            ));
        }
    }

    out
}

/// Every field of one clip present on both sides. The ORDER is load-bearing and is the order
/// [`first_difference`] has always reported in: two live assertions depend on `copy_count` being
/// reported before `copies`, so a new field goes at the END.
fn clip_differences(hash: &ContentHash, a: &ResolvedClip, b: &ResolvedClip, out: &mut Vec<Difference>) {
    // A COMPILE-TIME CENSUS. This names every field of `ResolvedClip` and has no `..`, so a field
    // added to the type without being added below is a build error here rather than a field no
    // comparison reads — which is how `peer_preview` and `peer_provenance` went unread.
    let ResolvedClip {
        hash: _,
        id: _,
        superseded_ids: _,
        existence_lamport: _,
        first_copied_at: _,
        last_copied_at: _,
        copies: _,
        incarnation: _,
        pinned: _,
        pin_alias: _,
        label: _,
        secret: _,
        utis: _,
        peer_preview: _,
        peer_provenance: _,
    } = a;
    macro_rules! field {
        ($name:literal, $cross:expr, $lhs:expr, $rhs:expr) => {
            if $lhs != $rhs {
                out.push(Difference::new(
                    Subject::Clip(hash.clone()),
                    $name,
                    $cross,
                    format!("clip {hash} field {}: {:?} vs {:?}", $name, $lhs, $rhs),
                ));
            }
        };
    }
    field!("id", true, a.id, b.id);
    field!("copy_count", true, a.copy_count(), b.copy_count());
    // The vector behind the sum, not only the sum: "comparing only the sum passes over two
    // machines that agree on a total by disagreeing about who contributed it".
    field!("copies", true, a.copies, b.copies);
    field!("incarnation", true, a.incarnation, b.incarnation);
    field!("first_copied_at", true, a.first_copied_at, b.first_copied_at);
    field!("last_copied_at", true, a.last_copied_at, b.last_copied_at);
    field!("pinned", true, a.pinned.value, b.pinned.value);
    field!("pinned_stamp", true, a.pinned.stamp, b.pinned.stamp);
    field!("pin_alias", true, a.pin_alias.value, b.pin_alias.value);
    field!("alias_stamp", true, a.pin_alias.stamp, b.pin_alias.stamp);
    field!("label", true, a.label.value, b.label.value);
    field!("label_stamp", true, a.label.stamp, b.label.stamp);
    field!("secret", true, a.secret.value, b.secret.value);
    field!("secret_stamp", true, a.secret.stamp, b.secret.stamp);
    field!("existence_lamport", true, a.existence_lamport, b.existence_lamport);
    field!("utis", true, a.utis, b.utis);

    // `peer_preview` IS COMPARED BY `first_difference` TOO, and it was APPENDED to that list rather
    // than inserted in a tidier place, for the ordering reason on this function.
    //
    // # WHY IT WAS EXCLUDED, AND WHY THAT ARGUMENT WAS WRONG
    //
    // The exclusion mapped this field onto `DIBS-M66` criterion 1's exclusion of `preview_text`.
    // That is a category error. `preview_text` is excluded because it is RE-DERIVED LOCALLY from the
    // merged state — `derive_preview_text` runs over a resolved clip and local facts — so two Macs
    // may legitimately render it differently. `peer_preview` is not derived from the merged state;
    // it is PART of the merged state that `preview_text` is derived from. Excluding an input
    // because its output is excluded leaves the input unchecked.
    //
    // # IT MUST NOT BE PRINTED, WHICH IS WHY IT DOES NOT USE `field!`
    //
    // `ResolvedClip`'s manual `Debug` deliberately omits `peer_preview`, and its doc says why: by
    // the time a clip is resolved this type knows whether the user hid it, and `DIBS-M62`
    // criterion 5's whole subject is that a hidden clip's text must not reach a place it can be
    // read. `field!` formats with `{:?}` applied to the FIELD, not to the struct, so it would walk
    // straight around that redaction and put clip text — possibly a password — into test output
    // and CI logs. So the lengths are reported and the values never are.
    if a.peer_preview != b.peer_preview {
        out.push(Difference::new(
            Subject::Clip(hash.clone()),
            "peer_preview",
            true,
            format!(
                "clip {hash} field peer_preview: <{} chars, withheld> vs <{} chars, withheld>",
                a.peer_preview.chars().count(),
                b.peer_preview.chars().count()
            ),
        ));
    }

    // CENSUS ONLY FROM HERE.
    //
    // `peer_provenance` is outside criterion 1's list because the BADGE a row shows is per-machine
    // provenance (`DIBS-M62` criterion 5), and `source_bundle_id_and_source_name_are_not_convergence_
    // subjects` pins that `first_difference` does not read it. But `peer_provenance` is not the
    // badge: like `peer_preview` it is part of the merged state the badge falls back to for a clip
    // this machine never captured, so it is a function of the record set and a measurement must
    // see it. It carries a bundle id and an app name, which `ResolvedClip`'s `Debug` already prints.
    field!("peer_provenance", false, a.peer_provenance, b.peer_provenance);
    // `superseded_ids` is outside criterion 1's list: it is the apply step's instruction (which ids
    // `latch::retarget` must rewrite), not a column. It used to be the one field documented as
    // unable to converge, because the rows had nowhere to keep a losing id; now the claims live in
    // the carried lattice, it converges like the rest, and this census asserts that it does.
    field!("superseded_ids", false, a.superseded_ids, b.superseded_ids);
    field!("hash", false, a.hash, b.hash);
}

/// Where two resolved states first differ, as a sentence, or `None` if they agree.
///
/// THE CROSS-MACHINE VIEW of [`differences`]: the first [`Difference`] whose field `DIBS-M66`
/// criterion 1 names — `hash`, `clips.id`, `copy_count`, `first_copied_at`, `last_copied_at`,
/// `pinned`, `pin_alias`, `meta_json` and the stamp, amended on 2026-10-08 so that the one
/// `lamport` becomes FIVE stamps, `copy_count` gains the vector behind it, and the flavour UTI SET is
/// added while the flavour BYTES are explicitly excluded — plus `peer_preview`, for the reason at
/// that field in [`clip_differences`].
///
/// FOUR FIELDS ARE DELIBERATELY ABSENT and that is what makes per-machine re-derivation legal:
/// `kind`, `preview_text`, `source_bundle_id` and `source_name`. Two are re-derived locally and two
/// are per-machine provenance, "so asserting cross-machine equality on any of the four would now
/// assert something false". `superseded_ids` and [`ResolvedState::pending`] are absent because
/// neither is a column. ALL of these are still MEASURED by [`differences`]; this function is the
/// comparison two Macs could run against their own rows, and a census is not.
///
/// It returns a difference rather than a bool because `DIBS-M66` criterion 5 is about the
/// comparison's ability to fail: "A comparison that cannot fail is not a comparison."
pub fn first_difference(left: &ResolvedState, right: &ResolvedState) -> Option<String> {
    differences(left, right)
        .into_iter()
        .find(|difference| difference.cross_machine)
        .map(|difference| difference.message)
}

/// Per-field independence, which `DIBS-M66`'s Mechanism names as the fourth property and asserts
/// without a criterion ("No criterion here asserts P7 yet"), and which
/// `40-validation/sync-conflict-matrix.md:877-881` proposes as P7 — "stronger than P1-P3 together
/// and cheaper to test". It became satisfiable only once `DIBS-M65` gave each field its own stamp.
///
/// Returns the first of the four stamped fields on which the two states disagree for some hash,
/// naming the field, which is what localises a failure to a field instead of to a whole state
/// comparison. A VIEW of [`differences`], so the field list is not written twice.
pub fn first_field_difference(left: &ResolvedState, right: &ResolvedState) -> Option<String> {
    differences(left, right).into_iter().find_map(|difference| {
        let Subject::Clip(hash) = &difference.subject else { return None };
        let field = match difference.field {
            "presence" => return Some(format!("clip {hash} is present on only one side")),
            "pinned" | "pinned_stamp" => "pinned",
            "pin_alias" | "alias_stamp" => "pin_alias",
            "label" | "label_stamp" => "label",
            "secret" | "secret_stamp" => "secret",
            _ => return None,
        };
        Some(format!("clip {hash}: {field}"))
    })
}

// ---------------------------------------------------------------------------------------------
// The derivation stage. Still pure, and deliberately separate from the merge.
// ---------------------------------------------------------------------------------------------

/// What this machine holds locally for a clip. The merge does not read it; the derivation does.
#[derive(Debug, Clone, Default)]
pub struct LocalFacts<'a> {
    /// The primary text flavour's bytes as a string, or `None` for `DIBS-496` criterion 7's
    /// unavailable-content state — permanent above `sync.maxBlobBytes` and transient for
    /// everything else.
    pub primary_text: Option<&'a str>,
}

/// `preview_text`, re-derived rather than taken whole-record.
///
/// THE ORDER IS THE CRITERION. `DIBS-M62` criterion 5: "that fallback is never taken when the
/// resolved state is secret: the order is `secret` first, then the fallback, so an unfetched secret
/// clip shows its name and never the peer's preview", and "*fall back when the text is missing* and
/// *a secret clip has no text to derive from* are the same code path". Collapsing the two is how the
/// plaintext of a hidden clip gets back onto a screen.
///
/// NOT the whole of `DIBS-M62` criterion 5, and the gap is reported rather than papered over.
/// `preview_text` in `src-tauri/src/capture/pipeline.rs:289` is PRIVATE, so the shipped derivation
/// — including `truncate_on_char_boundary` — is unreachable from `sync/`. This function implements
/// the ordering and the three sources; the truncation and `kind` belong to the apply step in
/// `store/`, which can reach them. `capture::classify::classify` IS public
/// (`src-tauri/src/capture/classify.rs:100`) and takes exactly
/// [`ResolvedClip::utis`] plus the primary text, so the apply step can call it with no new
/// visibility; this file does not, because calling into `capture` from the merge directory would
/// make the purity lint's job a judgement rather than a grep.
pub fn derive_preview_text(clip: &ResolvedClip, local: &LocalFacts<'_>) -> String {
    // 1. `secret` resolves FIRST.
    if clip.is_secret() {
        return clip.label_text().unwrap_or_default().to_owned();
    }
    // 2. this machine's own text, when it holds it.
    if let Some(text) = local.primary_text {
        return text.to_owned();
    }
    // 3. the peer record's own preview, "rather than to an empty string", and re-derived locally
    //    once the bytes arrive.
    clip.peer_preview.clone()
}

/// The two inputs `capture::classify::classify(text, utis)` takes, as a function of the MERGED
/// state alone — which is what makes `kind` trivially order-independent. `DIBS-M62`'s own words: "a
/// derived field has no merge rule to get wrong, which is the cheapest form of convergence
/// available".
pub fn classify_inputs<'a>(clip: &'a ResolvedClip, local: &LocalFacts<'a>) -> (&'a str, Vec<String>) {
    (local.primary_text.unwrap_or(""), clip.utis.iter().cloned().collect())
}

// =============================================================================================
// Tests.
//
// THE TEST NAMES ARE THE SPECS' OWN. Each `## Which criteria are held today` table in
// `30-capabilities/sync/` gives a test file path and a test function name (authoring-rules §11.26),
// and those names are used verbatim here so the orchestrator's TRACE rows can point at them without
// a rename. The property tests that follow them have no spec-given name because `DIBS-M66`'s
// Mechanism requests the fourth property ("No criterion here asserts P7 yet") rather than asserting
// it.
//
// EVERY TEST HERE IS PURE. No clock, no filesystem, no temp directory, no randomness. The live
// clipboard database at ~/Library/Application Support/com.ataiva.dibs/ is not read, not opened and
// not named by any test in this file.
// =============================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// One device's records, in the order a reader saw them.
    type Log = Vec<(RecordId, Record)>;

    const T0: &str = "2026-01-02T00:00:00.000Z";
    const T1: &str = "2026-01-03T00:00:00.000Z";
    const T2: &str = "2026-02-02T00:00:00.000Z";
    const T3: &str = "2026-02-03T00:00:00.000Z";
    const TEXT_UTI: &str = "public.utf8-plain-text";
    /// The string that must not reach a column. `DIBS-M62` criterion 5's fixture.
    const PLAINTEXT: &str = "sk-live-8f2b91c04ad7e6";

    // ---------------------------------------------------------------------------------------
    // Fixture builders. Terse on purpose: a criterion with eight clauses needs its fixture to fit
    // on one screen beside the clauses, or the fixture becomes the thing under review.
    // ---------------------------------------------------------------------------------------

    struct Ins {
        rid: RecordId,
        insert: Insert,
    }

    fn ins(device: &str, ordinal: u32, hash: &str) -> Ins {
        Ins {
            rid: RecordId::new(device, 0, ordinal),
            insert: Insert {
                hash: hash.to_owned(),
                id: format!("id-{device}"),
                copy_count: 1,
                incarnation: 0,
                first_copied_at: T0.to_owned(),
                last_copied_at: T0.to_owned(),
                existence_lamport: 1,
                utis: [TEXT_UTI.to_owned()].into_iter().collect(),
                preview: String::new(),
                provenance: Provenance::default(),
                pinned: false,
                pin_alias: None,
                meta_json: "{}".to_owned(),
            },
        }
    }

    impl Ins {
        fn id(mut self, id: &str) -> Self {
            self.insert.id = id.to_owned();
            self
        }
        fn count(mut self, count: u64) -> Self {
            self.insert.copy_count = count;
            self
        }
        fn incarnation(mut self, incarnation: u64) -> Self {
            self.insert.incarnation = incarnation;
            self
        }
        fn stamp(mut self, stamp: u64) -> Self {
            self.insert.existence_lamport = stamp;
            self
        }
        fn times(mut self, first: &str, last: &str) -> Self {
            self.insert.first_copied_at = first.to_owned();
            self.insert.last_copied_at = last.to_owned();
            self
        }
        fn utis(mut self, utis: &[&str]) -> Self {
            self.insert.utis = utis.iter().map(|u| (*u).to_owned()).collect();
            self
        }
        fn preview(mut self, preview: &str) -> Self {
            self.insert.preview = preview.to_owned();
            self
        }
        fn meta(mut self, meta_json: &str) -> Self {
            self.insert.meta_json = meta_json.to_owned();
            self
        }
        fn pinned(mut self, pinned: bool) -> Self {
            self.insert.pinned = pinned;
            self
        }
        fn source(mut self, bundle_id: &str, name: &str) -> Self {
            self.insert.provenance =
                Provenance { source_bundle_id: bundle_id.to_owned(), source_name: name.to_owned() };
            self
        }
        fn rec(self) -> (RecordId, Record) {
            (self.rid, Record::Insert(Box::new(self.insert)))
        }
    }

    fn tomb(device: &str, ordinal: u32, hash: &str, stamp: u64) -> (RecordId, Record) {
        (
            RecordId::new(device, 0, ordinal),
            Record::Tombstone(Tombstone {
                hash: hash.to_owned(),
                deleted_at: T1.to_owned(),
                existence_lamport: stamp,
            }),
        )
    }

    fn tomb_at(
        device: &str,
        ordinal: u32,
        hash: &str,
        stamp: u64,
        deleted_at: &str,
    ) -> (RecordId, Record) {
        (
            RecordId::new(device, 0, ordinal),
            Record::Tombstone(Tombstone {
                hash: hash.to_owned(),
                deleted_at: deleted_at.to_owned(),
                existence_lamport: stamp,
            }),
        )
    }

    fn edit(
        device: &str,
        ordinal: u32,
        hash: &str,
        field: Field,
        value: Option<Literal>,
        counter: u64,
    ) -> (RecordId, Record) {
        (
            RecordId::new(device, 0, ordinal),
            Record::FieldEdit(FieldEdit { hash: hash.to_owned(), field, value, counter }),
        )
    }

    fn pin(device: &str, ordinal: u32, hash: &str, pinned: bool, counter: u64) -> (RecordId, Record) {
        edit(device, ordinal, hash, Field::Pinned, Some(Literal::Bool(pinned)), counter)
    }

    fn label(device: &str, ordinal: u32, hash: &str, text: &str, counter: u64) -> (RecordId, Record) {
        edit(device, ordinal, hash, Field::Label, Some(Literal::Text(text.to_owned())), counter)
    }

    fn clear(device: &str, ordinal: u32, hash: &str, field: Field, counter: u64) -> (RecordId, Record) {
        edit(device, ordinal, hash, field, None, counter)
    }

    fn alias(device: &str, ordinal: u32, hash: &str, letter: &str, counter: u64) -> (RecordId, Record) {
        edit(device, ordinal, hash, Field::PinAlias, Some(Literal::Text(letter.to_owned())), counter)
    }

    fn claim(device: &str, ordinal: u32, letter: &str, hash: &str, counter: u64) -> (RecordId, Record) {
        (
            RecordId::new(device, 0, ordinal),
            Record::AliasClaim(AliasClaim {
                letter: letter.to_owned(),
                hash: Some(hash.to_owned()),
                counter,
            }),
        )
    }

    fn secret_true(device: &str, ordinal: u32, hash: &str, counter: u64) -> (RecordId, Record) {
        edit(device, ordinal, hash, Field::Secret, Some(Literal::Bool(true)), counter)
    }

    fn unmark(device: &str, ordinal: u32, hash: &str, counter: u64) -> (RecordId, Record) {
        clear(device, ordinal, hash, Field::Secret, counter)
    }

    /// Re-stamp a fixture's records into a different SEGMENT.
    ///
    /// NEEDED BY A TEST THAT FAILED WITHOUT IT, which is worth recording: two fixtures in this file
    /// both used device `bbb`, segment 0, ordinals 0.. , so concatenating them handed the merge two
    /// DIFFERENT records under one identity. `accumulate` then kept the later one and silently
    /// dropped the earlier, and this comment called that "correct behaviour for a duplicate
    /// identity" and said a real Nest "cannot produce the collision". Both were wrong: two Macs that
    /// believe they are one device can, and keeping one record per identity made the merge depend on
    /// their order (`two_records_under_one_identity_merge_the_same_in_any_order_and_across_any_
    /// split`). `accumulate` folds both now; this helper still keeps fixtures that MEAN to be
    /// distinct records distinct.
    fn in_segment(records: &[(RecordId, Record)], segment: u32) -> Vec<(RecordId, Record)> {
        records
            .iter()
            .map(|(id, record)| {
                (RecordId::new(id.device(), segment, id.ordinal), record.clone())
            })
            .collect()
    }

    fn reversed(records: &[(RecordId, Record)]) -> Vec<(RecordId, Record)> {
        let mut out = records.to_vec();
        out.reverse();
        out
    }

    /// Heap's algorithm. Every permutation of `0..n`, so an order-independence claim is tested over
    /// ORDERS rather than over one order — which is `DIBS-M66`'s whole subject and the thing a
    /// two-element "and the same in the other order" clause cannot reach.
    fn permutations(n: usize) -> Vec<Vec<usize>> {
        let mut state: Vec<usize> = (0..n).collect();
        let mut counters = vec![0usize; n];
        let mut out = vec![state.clone()];
        let mut i = 0;
        while i < n {
            if counters[i] < i {
                if i % 2 == 0 {
                    state.swap(0, i);
                } else {
                    state.swap(counters[i], i);
                }
                out.push(state.clone());
                counters[i] += 1;
                i = 0;
            } else {
                counters[i] = 0;
                i += 1;
            }
        }
        out
    }

    fn permute(records: &[(RecordId, Record)], order: &[usize]) -> Vec<(RecordId, Record)> {
        order.iter().map(|i| records[*i].clone()).collect()
    }

    fn clip<'a>(state: &'a ResolvedState, hash: &str) -> &'a ResolvedClip {
        state.clips.get(hash).unwrap_or_else(|| panic!("no clip for {hash}: {state:?}"))
    }

    #[test]
    fn the_permutation_helper_is_a_permutation_helper() {
        // The positive control for every property test below. A generator that silently returned
        // one order would make four convergence tests pass over nothing.
        assert_eq!(permutations(1).len(), 1);
        assert_eq!(permutations(4).len(), 24);
        let six = permutations(6);
        assert_eq!(six.len(), 720);
        let distinct: BTreeSet<Vec<usize>> = six.iter().cloned().collect();
        assert_eq!(distinct.len(), 720, "every permutation must be distinct");
        for order in &six {
            let seen: BTreeSet<usize> = order.iter().copied().collect();
            assert_eq!(seen.len(), 6, "every permutation must be total");
        }
    }

    // =======================================================================================
    // DIBS-M62 — bytes copied on two machines are one clip.
    // =======================================================================================

    #[test]
    fn union_by_hash_sums_each_devices_count_and_not_the_records() {
        // Criterion 1, all eleven clauses.
        let a = ins("aaa", 0, "H").count(3).rec();
        let b = ins("bbb", 0, "H").count(2).rec();
        let merged = merge(&[a.clone(), b.clone()]);
        assert_eq!(merged.clips.len(), 1);
        let c = clip(&merged, "H");
        assert_eq!(c.copy_count(), 5, "the sum over devices of each device's maximum");
        assert_ne!(c.copy_count(), 3, "3 is what a maximum returns");
        assert_ne!(c.copy_count(), 2, "2 is what last-writer-wins returns");
        assert_ne!(c.copy_count(), 1, "1 is what a set union over hashes returns");

        // "A's LATER record at copy_count 4 merged with A's own earlier record at 3 and B's at 2":
        // 6, and not 9, which is what summing over records returns because the log is append-only
        // and A's record at 3 survives in a sealed segment.
        let a_later = ins("aaa", 1, "H").count(4).stamp(2).rec();
        let merged = merge(&[a, b, a_later]);
        let c = clip(&merged, "H");
        assert_eq!(c.copy_count(), 6);
        assert_ne!(c.copy_count(), 9, "9 is what summing over records returns");
        assert_ne!(c.copy_count(), 4, "4 is what a maximum over all records returns");

        // "a tombstone for H at stamp 7 and A's fresh insert at stamp 9 above it": the resurrected
        // clip's copy_count is the insert's own 1, not 5 and not 6.
        let records = vec![
            ins("aaa", 0, "H").count(3).stamp(1).rec(),
            ins("bbb", 0, "H").count(2).stamp(2).rec(),
            tomb("aaa", 1, "H", 7),
            ins("aaa", 2, "H").count(1).incarnation(7).stamp(9).rec(),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.copy_count(), 1, "the insert's own count");
            assert_ne!(c.copy_count(), 5, "5 is what the vector returns when a tombstone resets nothing");
            assert_ne!(c.copy_count(), 6, "6 is what it returns if the re-copy is added to the old total");
        }
    }

    #[test]
    fn the_time_bounds_do_not_depend_on_which_log_was_read_first() {
        // Criterion 2. The B-first ordering is the assertion.
        let a = ins("aaa", 0, "H").times(T0, T1).rec();
        let b = ins("bbb", 0, "H").times(T2, T3).rec();
        for order in [vec![b.clone(), a.clone()], vec![a, b]] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.first_copied_at, T0, "the minimum");
            assert_eq!(c.last_copied_at, T3, "the maximum");
        }
    }

    #[test]
    fn a_log_merged_twice_does_not_double_the_copy_count() {
        // Criterion 3, this row's PRIMARY proof: the one that fails first if the merge stops being a
        // union and becomes a fold.
        let log = vec![ins("aaa", 0, "H").count(3).rec()];
        let once = merge(&log);
        let mut twice_input = log.clone();
        twice_input.extend(log.iter().cloned());
        let twice = merge(&twice_input);
        assert_eq!(clip(&once, "H").copy_count(), 3);
        assert_eq!(clip(&twice, "H").copy_count(), 3);
        assert_ne!(clip(&twice, "H").copy_count(), 6, "6 is what a fold over records returns");
        assert_ne!(clip(&twice, "H").copy_count(), 4, "4 is what bump_copy's copy_count + 1 returns");
        // And the whole state, not only the number: `DIBS-M66` criterion 3's law.
        assert_eq!(once, twice);
    }

    #[test]
    fn one_hash_keeps_one_id_and_both_sets_of_flavours() {
        // Criterion 4.
        let a = ins("aaa", 0, "H").id("aaa").utis(&[TEXT_UTI, "public.rtf"]).rec();
        let b = ins("bbb", 0, "H").id("bbb").utis(&[TEXT_UTI, "public.html"]).rec();
        for order in [vec![a.clone(), b.clone()], vec![b, a]] {
            let merged = merge(&order);
            assert_eq!(merged.clips.len(), 1);
            let c = clip(&merged, "H");
            assert_eq!(c.id, "aaa", "the lexicographically smaller of the two");
            assert_eq!(
                c.superseded_ids,
                ["bbb".to_owned()].into_iter().collect::<BTreeSet<_>>(),
                "the id criterion 6's latch::retarget has to rewrite"
            );
            // "both flavour rows are present under that one id"
            assert_eq!(c.utis.len(), 3);
        }
    }

    #[test]
    fn nothing_in_this_file_prints_a_clips_contents() {
        // THE SIBLING FILE ALREADY DOES THIS AND ASSERTS IT: `record.rs`'s `Record` prints its
        // payload as `<N bytes>`, with a test. This file derived `Debug` on the types that carry
        // the SAME bytes in their decoded form — and it is the layer that actually knows the clip
        // is secret, which `record.rs` does not.
        //
        // One `dbg!`, one panic message or one error chain that formats a record is then a hidden
        // clip's plaintext in a log or a crash report. There is no logger, `dbg!`, `println!` or
        // `eprintln!` anywhere under `src/sync/` today, so this is a leak that is closed before it
        // is reachable rather than after — which is the only time it is cheap.
        // TWO MARKERS, because two different rules apply and one assertion cannot tell them apart.
        // `sk-live-…` is the clip's CONTENTS and must never be printed. The unknown `note` key is a
        // peer's RAW `meta_json` and must never be printed either, because printing the blob whole
        // is the same whole-record habit `DIBS-M62` criterion 5 withdrew. The `label`, by contrast,
        // IS printable and deliberately so: a secret clip shows its name — that is exactly what
        // `derive_preview_text` returns for one — so redacting it would be theatre.
        let secret_meta =
            "{\"secret\":true,\"label\":\"deploy token\",\"note\":\"raw-meta-marker\"}";
        let record = ins("aaa", 0, "H").preview(PLAINTEXT).meta(secret_meta).rec();

        // THE FIXTURE HAS TO CARRY THE THING, or this test passes over an empty string.
        let Record::Insert(insert) = &record.1 else { panic!("the fixture is an insert") };
        assert_eq!(insert.preview, PLAINTEXT, "the fixture really does hold the contents");
        assert!(insert.meta_json.contains("raw-meta-marker"), "and really does hold raw metadata");

        let lattice = accumulate(&[record.clone(), ins("bbb", 0, "H").preview(PLAINTEXT).rec()]);
        let resolved = resolve(&lattice);
        assert!(resolved.clips.contains_key("H"), "and the merge really did take it in");

        for (what, rendered) in [
            ("the record", format!("{:?}", record.1)),
            ("the record, pretty-printed", format!("{:#?}", record.1)),
            ("the lattice element", format!("{lattice:?}")),
            ("the resolved state", format!("{resolved:?}")),
            ("one resolved clip", format!("{:?}", clip(&resolved, "H"))),
        ] {
            assert!(
                !rendered.contains("sk-live"),
                "{what} printed the contents of a clip: {rendered}"
            );
            assert!(
                !rendered.contains("raw-meta-marker"),
                "{what} printed a peer's raw meta_json: {rendered}"
            );
        }

        // And the control for the deliberate non-redaction: the resolved LABEL is still readable,
        // so this test is a rule about contents and raw blobs and not a blanket ban on strings.
        assert!(
            format!("{:?}", clip(&resolved, "H")).contains("deploy token"),
            "the label stays printable on purpose"
        );

        // And the redaction says how much it is hiding, so a Debug line is still worth reading —
        // the same shape `record.rs` uses for its payload.
        let rendered = format!("{:?}", record.1);
        assert!(rendered.contains("preview: <22 chars>"), "{rendered}");
        assert!(rendered.contains(&format!("meta_json: <{} bytes>", secret_meta.len())), "{rendered}");
    }

    #[test]
    fn a_merged_preview_is_rederived_and_never_restores_a_hidden_clips_text() {
        // Criterion 5 as REPLACED on 2026-10-08. The withdrawn whole-record rule "took the plaintext
        // preview from the earlier record for a clip the user had marked secret on the later one,
        // and both Macs then drew the contents of a hidden clip".
        let earlier = ins("aaa", 0, "H")
            .times(T0, T0)
            .stamp(1)
            .preview(PLAINTEXT)
            .source("com.apple.Terminal", "Terminal")
            .rec();
        let later = ins("bbb", 0, "H")
            .times(T2, T2)
            .stamp(2)
            .preview("Prod deploy token")
            .meta(r#"{"secret":true,"label":"Prod deploy token"}"#)
            .source("com.google.Chrome", "Chrome")
            .rec();

        for order in [vec![earlier.clone(), later.clone()], vec![later.clone(), earlier.clone()]] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert!(c.is_secret(), "secret is resolved first and on its own stamp");
            // The machine that holds the later record also holds the text locally.
            let local = LocalFacts { primary_text: Some(PLAINTEXT) };
            let preview = derive_preview_text(c, &local);
            assert_eq!(preview, "Prod deploy token", "the resolved meta.label");
            assert!(!preview.contains("sk-live"), "sk-live is in no column of the merged row");
            assert_ne!(preview, PLAINTEXT, "which is what taking the earlier record whole returns");
            // `kind` is re-derived over the UNION of both records' UTIs plus the merged text, so it
            // cannot contradict the row's own clip_flavors. The union is what classify sees.
            let (text, utis) = classify_inputs(c, &local);
            assert_eq!(text, PLAINTEXT);
            assert_eq!(utis, vec![TEXT_UTI.to_owned()]);
        }

        // THE ORDERING CLAUSE, stated as its own fixture because it is the one an implementer gets
        // wrong: "fall back when the text is missing" and "a secret clip has no text to derive from"
        // are the same code path. Here the PEER's preview is the plaintext and sits at the GREATER
        // stamp, so a fallback taken before the secret check would publish it.
        let records = vec![
            ins("aaa", 0, "H").stamp(9).preview(PLAINTEXT).rec(),
            label("bbb", 0, "H", "Prod deploy token", 3),
            secret_true("bbb", 1, "H", 4),
        ];
        let merged = merge(&records);
        let c = clip(&merged, "H");
        assert_eq!(c.peer_preview, PLAINTEXT, "the peer record really does carry the plaintext");
        let absent = LocalFacts { primary_text: None };
        assert_eq!(
            derive_preview_text(c, &absent),
            "Prod deploy token",
            "secret first, THEN the fallback"
        );

        // And the fallback itself, on a clip whose resolved state is NOT secret and whose text this
        // machine does not hold: the peer record's own preview "rather than to an empty string".
        let records = vec![ins("aaa", 0, "H").preview("a sentence from the laptop").rec()];
        let merged = merge(&records);
        let c = clip(&merged, "H");
        assert!(!c.is_secret());
        assert_eq!(derive_preview_text(c, &absent), "a sentence from the laptop");
        assert_ne!(derive_preview_text(c, &absent), "", "never a blank row");
    }

    #[test]
    fn source_bundle_id_and_source_name_are_not_convergence_subjects() {
        // Criterion 5's last two clauses, and the reason they are a SEPARATE test: the criterion
        // "asserts the disagreement rather than hiding it". ResolvedClip has no `source_bundle_id`
        // field at all — only `peer_provenance`, which the apply step takes only for a clip this
        // machine never captured — so the disagreement is structural rather than asserted.
        let a = ins("aaa", 0, "H").stamp(1).source("com.apple.Terminal", "Terminal").rec();
        let b = ins("bbb", 0, "H").stamp(2).source("com.google.Chrome", "Chrome").rec();
        let merged = merge(&[a, b]);
        let c = clip(&merged, "H");
        assert_eq!(c.peer_provenance.source_bundle_id, "com.google.Chrome");
        // `first_difference` is the cross-machine comparison and it does NOT read provenance, which
        // is what makes two Macs reporting two different badges legal.
        let mut other = merged.clone();
        other.clips.get_mut("H").unwrap().peer_provenance =
            Provenance { source_bundle_id: "com.apple.Terminal".into(), source_name: "Terminal".into() };
        assert_eq!(
            first_difference(&merged, &other),
            None,
            "provenance is outside DIBS-M66 criterion 1's list, so the cross-machine view does not read it"
        );
    }

    #[test]
    fn superseded_ids_survive_a_resume_point_now_that_the_claims_do() {
        // THIS TEST USED TO ASSERT THE OPPOSITE, and the reversal is the fix rather than a change of
        // mind. It was `superseded_ids_is_an_instruction_to_this_machine_and_not_a_convergence_
        // subject`, and it asserted that a Mac reading three ids across a resume point kept only
        // the one that arrived after it — "the stored row could not carry b1" — and that the two
        // Macs' states were therefore structurally UNEQUAL. That was true of the rows, and the rows
        // were the resume point. It was the same loss as the `clips.id` defect, pinned as a feature.
        //
        // The resume point is now the lattice, which holds a claim per id, so the losing ids come
        // back with it. The field is still outside `DIBS-M66` criterion 1's list — it is the apply
        // step's instruction to `latch::retarget`, not a column — but it is no longer a field two
        // Macs may disagree on, and the census asserts that they do not.
        let a = ins("aaa", 0, "H").id("a1").stamp(2).rec();
        let b = ins("bbb", 0, "H").id("b1").stamp(3).rec();
        let c = ins("ccc", 0, "H").id("c1").stamp(4).rec();

        let one_pull = merge(&[a.clone(), b.clone(), c.clone()]);
        let both_losers: BTreeSet<ClipId> = ["b1".to_owned(), "c1".to_owned()].into_iter().collect();
        assert_eq!(clip(&one_pull, "H").superseded_ids, both_losers, "all three ids were in hand");

        // The same three records, read across a resume point: a and b, resolved and stored, then c.
        let stored = MergeState::from_resolved(&merge(&[a, b]));
        let across_a_resume = merge_into(&stored, &[c]);
        assert_eq!(
            clip(&across_a_resume, "H").superseded_ids,
            both_losers,
            "b1 is a claim in the stored lattice, so it is still in hand after the resume point"
        );
        assert_eq!(differences(&one_pull, &across_a_resume), Vec::new(), "every field agrees");
        assert_eq!(one_pull, across_a_resume, "and so does the structure, lattice included");
    }

    #[test]
    fn the_flavour_set_unions_and_the_non_primary_bytes_stay_local() {
        // Criterion 8. A's three flavours and B's two, where B's public.html bytes differ from A's.
        let a = ins("aaa", 0, "H").utis(&[TEXT_UTI, "public.rtf", "public.html"]).rec();
        let b = ins("bbb", 0, "H").utis(&[TEXT_UTI, "public.html"]).rec();
        for order in [vec![a.clone(), b.clone()], vec![b, a]] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.utis.len(), 3, "the union");
            // "a status or diff surface reports 0 conflicts for the differing public.html": the
            // bytes are not a field of the resolved state, so there is nothing to conflict over.
            let conflicts = merged
                .notes
                .iter()
                .filter(|note| !matches!(note, MergeNote::UninterpretedRecordKind { .. }))
                .count();
            assert_eq!(conflicts, 0);
        }
    }

    // =======================================================================================
    // DIBS-M63 — a delete reaches the other Mac and stays.
    // =======================================================================================

    #[test]
    fn a_stale_insert_loses_to_a_tombstone_and_the_tombstone_survives() {
        // Criterion 1, this row's primary proof. The second assertion "is the one that separates
        // this from a filter".
        let records = vec![tomb("aaa", 0, "H", 7), ins("bbb", 0, "H").stamp(4).rec()];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            assert!(!merged.clips.contains_key("H"));
            assert!(
                merged.tombstones.contains_key("H"),
                "a merge that drops both lets the NEXT peer resurrect the clip"
            );
        }
    }

    #[test]
    fn a_fresh_copy_after_a_delete_is_a_clip_again() {
        // Criterion 2, and the spec says to write this one FIRST: criteria 1 and 3 are what "a
        // tombstone always beats an insert" produces on its own.
        let records = vec![
            ins("aaa", 0, "H").count(3).stamp(1).rec(),
            ins("bbb", 0, "H").count(2).stamp(2).rec(),
            tomb("aaa", 1, "H", 7),
            ins("bbb", 1, "H").count(1).incarnation(7).stamp(9).rec(),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            assert_eq!(merged.clips.len(), 1);
            let c = clip(&merged, "H");
            assert_eq!(c.copy_count(), 1, "the insert's own count and not the sum of anything");
            assert_ne!(c.copy_count(), 5);
            assert_ne!(c.copy_count(), 6);
        }
    }

    #[test]
    fn an_equal_stamp_goes_to_the_tombstone() {
        // Criterion 3. "greater than" and "greater than or equal to" are one character apart in the
        // implementation and no other criterion distinguishes them.
        let records = vec![tomb("aaa", 0, "H", 7), ins("bbb", 0, "H").stamp(7).rec()];
        for order in [records.clone(), reversed(&records)] {
            assert!(!merge(&order).clips.contains_key("H"));
        }
    }

    #[test]
    fn a_re_offered_insert_does_not_restamp_the_tombstone() {
        // Criterion 4. "A tombstone whose clock resets every time a peer re-offers the insert would
        // never expire, which inverts DIBS-M64 without touching it."
        let records = vec![tomb_at("aaa", 0, "H", 7, T0), ins("bbb", 0, "H").stamp(4).rec()];
        let first = merge(&records);
        let again = merge_into(&MergeState::from_resolved(&first), &[records[1].clone()]);
        assert!(!again.clips.contains_key("H"));
        let before = first.tombstones.get("H").unwrap();
        let after = again.tombstones.get("H").unwrap();
        assert_eq!(after.existence_lamport, before.existence_lamport);
        assert_eq!(after.deleted_at, before.deleted_at);
        assert_eq!(after.deleted_at, T0, "the horizon is measured against this");
    }

    #[test]
    fn an_edit_above_a_tombstone_is_discarded_and_reported_rather_than_resurrecting() {
        // Criterion 6, added 2026-10-08 and "the one criterion in this domain whose absence left the
        // largest hole" — the matrix counts twelve unruled cells closed by it.
        let records = vec![tomb("aaa", 0, "H", 7), pin("bbb", 0, "H", true, 9)];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            assert!(!merged.clips.contains_key("H"), "not resurrected with pinned of 1");
            assert!(merged.tombstones.contains_key("H"));
            let reported = merged.notes.iter().any(|note| {
                matches!(
                    note,
                    MergeNote::EditDiscardedAboveTombstone { hash, field, device, counter }
                        if hash == "H" && *field == "pinned" && device == "bbb" && *counter == 9
                )
            });
            assert!(reported, "the discarded edit names the field and the device: {:?}", merged.notes);
        }

        // "given instead a FRESH INSERT for H at stamp 9, criterion 2's rule applies unchanged and
        // exactly 1 clip is in the result". The asymmetry is the point: a fresh insert is new intent
        // and deservedly wins; an edit is stale intent about a thing that is gone.
        let records = vec![tomb("aaa", 0, "H", 7), ins("bbb", 0, "H").stamp(9).rec()];
        assert_eq!(merge(&records).clips.len(), 1);
    }

    // =======================================================================================
    // DIBS-M64 — a forgotten delete is the one that comes back.
    // =======================================================================================

    #[test]
    fn a_pruned_tombstone_lets_a_stale_insert_back() {
        // Criterion 2, written as a PASSING criterion rather than as prose so a later author does
        // not "fix" the resurrection by making the prune conditional on something it cannot know.
        // The prune itself is `sync/tombstones.rs`, which is another stream's file; here the pruned
        // tombstone is simply absent from the record set, which is what a prune leaves.
        let insert = ins("bbb", 0, "H").stamp(4).rec();
        let before_the_horizon = merge(&[tomb("aaa", 0, "H", 7), insert.clone()]);
        assert_eq!(before_the_horizon.clips.len(), 0, "the control: inside the horizon it stays gone");
        let after_the_prune = merge(&[insert]);
        assert_eq!(after_the_prune.clips.len(), 1, "a pruned tombstone DOES let the clip back");
    }

    // =======================================================================================
    // DIBS-M65 — a token named on the desktop is named on the laptop. THE FIVE STAMPS.
    // =======================================================================================

    #[test]
    fn the_higher_stamp_wins_and_no_timestamp_is_consulted() {
        // Criterion 1. "The swapped-timestamp assertion is the criterion": a merge that reaches the
        // right answer by comparing last_copied_at passes every other criterion on this page.
        let build = |a_times: (&str, &str), b_times: (&str, &str)| {
            vec![
                ins("aaa", 0, "H").stamp(1).times(a_times.0, a_times.1).rec(),
                ins("bbb", 0, "H").stamp(2).times(b_times.0, b_times.1).rec(),
                pin("aaa", 1, "H", true, 4),
                pin("bbb", 1, "H", false, 9),
            ]
        };
        let straight = build((T0, T1), (T2, T3));
        let swapped = build((T2, T3), (T0, T1));
        for records in [straight.clone(), reversed(&straight), swapped.clone(), reversed(&swapped)] {
            let merged = merge(&records);
            assert!(!clip(&merged, "H").pinned.value, "the stamp 9 record wins, whatever the clocks say");
        }
    }

    #[test]
    fn a_pin_on_one_mac_and_a_label_on_the_other_both_survive() {
        // Criterion 2 — THE P0. "Under per-row last-write-wins the first case returns a pinned clip
        // with NO label, which is the exact outcome the plan forbids."
        for (pin_stamp, label_stamp) in [(5u64, 4u64), (4u64, 5u64)] {
            let records = vec![
                ins("aaa", 0, "H").stamp(1).rec(),
                pin("aaa", 1, "H", true, pin_stamp),
                label("bbb", 0, "H", "prod deploy token", label_stamp),
            ];
            for order in [records.clone(), reversed(&records)] {
                let merged = merge(&order);
                let c = clip(&merged, "H");
                assert!(c.pinned.value, "the pin survives");
                assert_eq!(c.label_text(), Some("prod deploy token"), "and so does the label");
                // "two stored values, not one high-water mark": the last clause, which is what makes
                // this criterion fail against the per-RECORD shape as well as the per-row one.
                assert_eq!(c.pinned.stamp, FieldStamp::new(pin_stamp, "aaa"));
                assert_eq!(c.label.stamp, FieldStamp::new(label_stamp, "bbb"));
                assert_ne!(
                    c.label.stamp.counter, c.pinned.stamp.counter,
                    "not one high-water mark across the two fields"
                );
            }
        }
    }

    #[test]
    fn clearing_an_alias_beats_an_earlier_set() {
        // Criterion 3. "A merge that treats a null field in a record as 'this record has nothing to
        // say about this field' can never un-pin or un-name anything."
        let records = vec![
            ins("aaa", 0, "H").stamp(1).rec(),
            alias("aaa", 1, "H", "t", 6),
            clear("bbb", 0, "H", Field::PinAlias, 7),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.pin_alias.value, FieldValue::Cleared, "a MERGED value, not an absence");
            assert_ne!(
                c.pin_alias.value,
                FieldValue::NeverSet,
                "'nothing said anything about pin_alias' is a different state"
            );
            assert!(merged.aliases.is_empty(), "and the letter is free in the namespace");
        }

        // "the same two meta_json keys": a label set at 6 and CLEARED at 7 leaves no label key, with
        // label_stamp holding B's stamp, so a stale set at 2 arriving afterwards is rejected.
        let records = vec![
            ins("aaa", 0, "H").stamp(1).rec(),
            label("aaa", 1, "H", "named on the desktop", 6),
            clear("bbb", 0, "H", Field::Label, 7),
        ];
        let merged = merge(&records);
        let c = clip(&merged, "H");
        assert_eq!(c.label.value, FieldValue::Cleared);
        assert_eq!(c.label.stamp, FieldStamp::new(7, "bbb"));
        let later = merge_into(
            &MergeState::from_resolved(&merged),
            &[label("ccc", 0, "H", "stale", 2)],
        );
        assert_eq!(clip(&later, "H").label.value, FieldValue::Cleared, "the stale set is rejected");

        // "and the same for meta.secret, whose cleared spelling is likewise the key's removal".
        let records = vec![
            ins("aaa", 0, "H").stamp(1).rec(),
            secret_true("aaa", 1, "H", 6),
            unmark("bbb", 0, "H", 7),
        ];
        let merged = merge(&records);
        let c = clip(&merged, "H");
        assert_eq!(c.secret.value, FieldValue::Cleared);
        assert!(!c.is_secret());
    }

    #[test]
    fn an_equal_stamp_breaks_on_the_device_id_and_not_on_arrival() {
        // Criterion 4. Without a tie-break "a last-write-wins is not deterministic, so this
        // criterion is not a refinement — it is the difference between a merge that converges and
        // one that does not".
        let records = vec![
            ins("aaa", 0, "H").stamp(1).rec(),
            alias("aaa", 1, "H", "x", 5),
            alias("bbb", 0, "H", "y", 5),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(
                c.pin_alias.value,
                FieldValue::Set("y".to_owned()),
                "from the lexicographically larger device id"
            );
            assert_eq!(c.pin_alias.stamp.device, "bbb", "so the ROW can reject a late third record");
        }
        // "a third record arriving later at stamp 5 from device aaa is rejected FROM THE ROW ALONE,
        // with neither original record in hand".
        let merged = merge(&records);
        let row_only = MergeState::from_resolved(&merged);
        let later = merge_into(&row_only, &[alias("aaa", 2, "H", "z", 5)]);
        assert_eq!(clip(&later, "H").pin_alias.value, FieldValue::Set("y".to_owned()));
    }

    #[test]
    fn unparseable_meta_json_does_not_cross_a_device_boundary() {
        // Criterion 5. "A merge that propagates an unparseable blob to the second machine has moved
        // a local fault across a device boundary."
        let records = vec![
            ins("aaa", 0, "H").stamp(1).meta("{").rec(),
            label("bbb", 0, "H", "prod deploy token", 5),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.label_text(), Some("prod deploy token"), "B's label");
            assert_eq!(c.secret.value, FieldValue::NeverSet, "no other field from the corrupt blob");
            let reported = merged.notes.iter().any(|note| {
                matches!(note, MergeNote::UnparseableMetaJson { hash, device } if hash == "H" && device == "aaa")
            });
            assert!(reported, "refused, and reported rather than silently dropped");
        }
        // And a blob that parses as something that is not an object is the same case rather than a
        // panic: `"[]"` and `"7"` are valid JSON and carry no keys.
        for malformed in ["[]", "7", "null", "\"label\""] {
            let merged = merge(&[ins("aaa", 0, "H").meta(malformed).rec()]);
            assert_eq!(clip(&merged, "H").label.value, FieldValue::NeverSet, "{malformed}");
        }
    }

    #[test]
    fn one_row_and_one_record_still_resolve_each_field_on_its_own_stamp() {
        // Criterion 6, "the criterion finding 1's amendment exists for, and the one no fixture of
        // two whole logs can express". The merge is given one ROW and one RECORD, which is what a
        // resume point and a snapshot actually leave it.
        let mut row = MergeState::default();
        let slot = row.hashes.entry("H".to_owned()).or_default();
        slot.claims.insert(
            "id-aaa".to_owned(),
            ExistenceClaim::single(
                1,
                T0,
                T0,
                [TEXT_UTI.to_owned()].into_iter().collect(),
                Stamped::default(),
                Stamped::default(),
            ),
        );
        // pinned 1 at pinned_stamp `5/aaa`, pin_alias null at alias_stamp the empty string, and
        // meta_json with no label key at label_stamp the empty string.
        slot.pinned =
            Stamped { value: FieldValue::Set(true), stamp: FieldStamp::parse_packed("5/aaa") };
        assert_eq!(slot.pin_alias.stamp.packed(), "", "the unset stamp IS the empty string");
        assert_eq!(slot.label.stamp.packed(), "");

        let first = merge_into(&row, &[label("bbb", 0, "H", "prod deploy token", 4)]);
        let c = clip(&first, "H");
        assert_eq!(c.label_text(), Some("prod deploy token"), "a label at 4 is ACCEPTED");
        assert!(c.pinned.value, "and the pin is untouched");
        assert_eq!(c.pinned.stamp, FieldStamp::new(5, "aaa"), "at its own stamp");

        let second = merge_into(
            &MergeState::from_resolved(&first),
            &[label("ccc", 0, "H", "stale", 2)],
        );
        assert_eq!(
            clip(&second, "H").label_text(),
            Some("prod deploy token"),
            "and a label at 2 is REJECTED — the two excluded answers are 'reject 4' and 'accept 2'"
        );

        // "the two applications in the other order produce the same row".
        let other_order = merge_into(
            &MergeState::from_resolved(&merge_into(&row, &[label("ccc", 0, "H", "stale", 2)])),
            &[label("bbb", 0, "H", "prod deploy token", 4)],
        );
        assert_eq!(first_difference(&second, &other_order), None);
    }

    #[test]
    fn an_equal_stamp_on_the_secret_flag_resolves_to_hidden() {
        // Criterion 7. THE ONE FIELD WHOSE EQUAL-STAMP TIE IS NOT BROKEN ON THE DEVICE ID.
        // Both assignments of the two device ids, because "criterion 4's rule applied here returns
        // false for one assignment and true for the other".
        for (hider, unmarker) in [("bbb", "aaa"), ("aaa", "bbb")] {
            let records = vec![
                ins("sss", 0, "H").stamp(1).rec(),
                secret_true(hider, 0, "H", 6),
                unmark(unmarker, 1, "H", 6),
            ];
            for order in [records.clone(), reversed(&records)] {
                let merged = merge(&order);
                let c = clip(&merged, "H");
                assert_eq!(
                    c.secret.value,
                    FieldValue::Set(true),
                    "hider={hider}: an equal stamp resolves to HIDDEN"
                );
                assert_eq!(c.secret.stamp.device, hider, "secret_stamp carries the WINNING stamp");
            }
        }

        // "the same two logs at stamps 6 and 7, with the UN-MARK at 7, merge to a meta_json with no
        // secret key at all — and specifically NOT to secret of false."
        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            secret_true("bbb", 0, "H", 6),
            unmark("aaa", 1, "H", 7),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert_eq!(c.secret.value, FieldValue::Cleared, "the key is REMOVED");
            assert_ne!(c.secret.value, FieldValue::Set(false), "and specifically not secret of false");
            assert_eq!(c.secret.stamp, FieldStamp::new(7, "aaa"), "a value the row holds");
        }
        // A register, not a monotone OR-join: an un-mark at a strictly greater stamp WINS. The brief
        // this file was built from called `secret` "MONOTONIC"; the spec rejects monotonicity by
        // name, because under an OR-join "the un-mark would be local-only and the next pull would
        // re-hide the clip, with no event and nothing on screen".
        let rehide = merge_into(
            &MergeState::from_resolved(&merge(&records)),
            &[secret_true("ccc", 0, "H", 3)],
        );
        assert!(!clip(&rehide, "H").is_secret(), "a stale re-hide at 3 does not win");
    }

    #[test]
    fn a_packed_string_compare_of_the_secret_stamp_would_un_hide_the_clip() {
        // THE SPECIFIC MISTAKE, with the device ids arranged so that the one-line optimisation
        // fails. `DIBS-M65`'s Mechanism packs a stamp as "%020d/<device_id>" and says a comparison is
        // "a single lexicographic string compare" — for four of the five fields. Here `aaa` hides at
        // 6 and `bbb` un-marks at 6, so the packed compare "…006/bbb" > "…006/aaa" elects the
        // UN-MARK and both Macs draw the contents of a clip the user hid.
        let hide = FieldStamp::new(6, "aaa");
        let reveal = FieldStamp::new(6, "bbb");
        assert!(
            reveal.packed() > hide.packed(),
            "the packed form really does rank the revealing device higher"
        );

        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            secret_true("aaa", 0, "H", 6),
            unmark("bbb", 1, "H", 6),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert!(c.is_secret(), "the decomposed compare reads the counter first and the VALUE on a tie");
            assert_eq!(c.secret.stamp.device, "aaa");
        }

        // And the comparison must be decomposed in the TYPE as well as in the branch: the four
        // ordinary fields do break on the device id, so the two rules must not share a code path.
        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            label("aaa", 0, "H", "from aaa", 6),
            label("bbb", 1, "H", "from bbb", 6),
        ];
        assert_eq!(clip(&merge(&records), "H").label_text(), Some("from bbb"));
    }

    #[test]
    fn two_clips_claiming_one_letter_leave_exactly_one_chord() {
        // Criterion 8, the ⌥-letter NAMESPACE. "The fix is a different key, not a better tie-break."
        let records = vec![
            ins("aaa", 0, "C1").stamp(1).pinned(true).rec(),
            ins("bbb", 0, "C2").stamp(1).pinned(true).rec(),
            claim("aaa", 1, "t", "C1", 5),
            claim("bbb", 1, "t", "C2", 5),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let holders: Vec<&str> = merged
                .clips
                .values()
                .filter(|c| c.pin_alias.value.as_set().is_some())
                .map(|c| c.hash.as_str())
                .collect();
            assert_eq!(holders, vec!["C2"], "exactly 1 clip holds t, from the larger device id");
            assert_eq!(merged.aliases.get("t"), Some(&"C2".to_owned()));
            let c1 = clip(&merged, "C1");
            assert_eq!(c1.pin_alias.value, FieldValue::Cleared, "C1's pin_alias is null");
            assert!(c1.pinned.value, "and C1 is STILL PINNED — the loser keeps its row and its pin");
            let reported = merged.notes.iter().any(|note| {
                matches!(note, MergeNote::AliasClaimSkipped { letter, hash, .. } if letter == "t" && hash == "C1")
            });
            assert!(reported, "the skipped claim is reported: {:?}", merged.notes);
        }

        // "given instead two claims by one device for two letters, t for C1 and u for C2, both
        // claims hold and 2 clips carry an alias".
        let records = vec![
            ins("aaa", 0, "C1").stamp(1).rec(),
            ins("bbb", 0, "C2").stamp(1).rec(),
            claim("aaa", 1, "t", "C1", 5),
            claim("aaa", 2, "u", "C2", 5),
        ];
        let merged = merge(&records);
        assert_eq!(merged.aliases.len(), 2);
        assert_eq!(merged.aliases.get("t"), Some(&"C1".to_owned()));
        assert_eq!(merged.aliases.get("u"), Some(&"C2".to_owned()));
    }

    #[test]
    fn a_clip_holds_at_most_one_letter_so_the_greedy_assignment_is_optimal() {
        // The clause under criterion 8 that makes greedy the right algorithm rather than a
        // heuristic. One clip claimed by two letters keeps the higher-stamped letter and the other
        // letter goes free rather than to nobody's clip.
        let records = vec![
            ins("aaa", 0, "C1").stamp(1).rec(),
            claim("aaa", 1, "t", "C1", 5),
            claim("bbb", 0, "u", "C1", 9),
        ];
        let merged = merge(&records);
        assert_eq!(merged.aliases.len(), 1);
        assert_eq!(merged.aliases.get("u"), Some(&"C1".to_owned()));
        assert_eq!(clip(&merged, "C1").pin_alias.value, FieldValue::Set("u".to_owned()));
    }

    // =======================================================================================
    // DIBS-M66 — two Macs reach the same history whatever order they read in.
    // =======================================================================================

    /// Two logs over an overlapping set of hashes, each carrying inserts, a tombstone and a pin
    /// edit — `DIBS-M66` criterion 1's Given, and the substrate for the property tests below.
    fn two_overlapping_logs() -> (Log, Log) {
        let log_a = vec![
            ins("aaa", 0, "H1").id("a1").count(3).stamp(2).times(T0, T1).rec(),
            ins("aaa", 1, "H2").id("a2").count(1).stamp(3).times(T0, T0).meta(r#"{"label":"desktop"}"#).rec(),
            tomb("aaa", 2, "H3", 7),
            pin("aaa", 3, "H1", true, 5),
        ];
        let log_b = vec![
            ins("bbb", 0, "H1").id("b1").count(2).stamp(4).times(T2, T3).utis(&[TEXT_UTI, "public.html"]).rec(),
            ins("bbb", 1, "H3").id("b3").count(5).stamp(4).rec(),
            label("bbb", 2, "H1", "prod deploy token", 4),
            alias("bbb", 3, "H2", "t", 6),
        ];
        (log_a, log_b)
    }

    fn concat(parts: &[&[(RecordId, Record)]]) -> Vec<(RecordId, Record)> {
        parts.iter().flat_map(|p| p.iter().cloned()).collect()
    }

    #[test]
    fn merging_in_either_order_gives_the_same_history_field_by_field() {
        // Criterion 1. COMMUTATIVITY.
        let (a, b) = two_overlapping_logs();
        let ab = merge(&concat(&[&a, &b]));
        let ba = merge(&concat(&[&b, &a]));
        assert_eq!(first_difference(&ab, &ba), None);
        assert_eq!(ab, ba, "and by the strictly stronger structural equality too");
        // The fixture has to be able to fail: a merge over nothing is also commutative.
        assert_eq!(ab.clips.len(), 2, "H1 and H2; H3 is tombstoned below B's insert");
        assert_eq!(ab.tombstones.len(), 1);
        assert_eq!(clip(&ab, "H1").copy_count(), 5);
        assert_eq!(clip(&ab, "H1").label_text(), Some("prod deploy token"));
        assert!(clip(&ab, "H1").pinned.value);
    }

    #[test]
    fn three_logs_merge_the_same_however_they_are_grouped() {
        // Criterion 2. ASSOCIATIVITY — "what makes a PARTIAL pull safe".
        let (a, b) = two_overlapping_logs();
        let c = vec![
            ins("ccc", 0, "H1").id("c1").count(4).stamp(9).rec(),
            ins("ccc", 1, "H4").id("c4").stamp(1).rec(),
            unmark("ccc", 2, "H2", 8),
        ];
        let left = join(&join(&accumulate(&a), &accumulate(&b)), &accumulate(&c));
        let right = join(&accumulate(&a), &join(&accumulate(&b), &accumulate(&c)));
        assert_eq!(first_difference(&resolve(&left), &resolve(&right)), None);
        assert_eq!(resolve(&left), resolve(&right), "structural equality, which is stronger");
        // And the grouping that a resume point actually produces: resolve, store, come back. This
        // used to be asserted with `first_difference` only, "because a stored row cannot carry the
        // superseded ids". The stored state is the lattice now, which carries them, so the
        // strongest comparison holds here too.
        let staged = merge_into(&MergeState::from_resolved(&merge(&concat(&[&a, &b]))), &c);
        let all_at_once = merge(&concat(&[&a, &b, &c]));
        assert_eq!(first_difference(&staged, &all_at_once), None);
        assert_eq!(staged, all_at_once, "structural equality across the resume point");
        assert_eq!(resolve(&left).clips.len(), 3, "the fixture has to be able to fail");
    }

    #[test]
    fn merging_the_same_log_twice_changes_nothing() {
        // Criterion 3. IDEMPOTENCE. "A folder that re-presents a file is the normal case for this
        // transport rather than a fault."
        let (a, b) = two_overlapping_logs();
        let all = concat(&[&a, &b]);
        let once = merge(&all);
        let twice = merge(&concat(&[&all, &all]));
        assert_eq!(first_difference(&once, &twice), None);
        assert_eq!(once, twice);
        for (hash, clip) in &once.clips {
            assert_eq!(
                clip.copy_count(),
                twice.clips.get(hash).unwrap().copy_count(),
                "the copy_count clause, which is the one that fails against a fold"
            );
        }
        // merge(A, A) against merge(A, the empty set), stated as the criterion words it.
        let empty: Vec<(RecordId, Record)> = Vec::new();
        assert_eq!(merge(&concat(&[&all, &empty])), once);
        // And the join is idempotent on the lattice, which is the law behind the number.
        let acc = accumulate(&all);
        assert_eq!(join(&acc, &acc), acc);
    }

    #[test]
    fn equal_stamps_converge_because_the_tie_breaks_on_the_device_id() {
        // Criterion 4. "Equal stamps look like an edge case and are an ordinary consequence of two
        // machines making the same number of edits."
        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            pin("aaa", 0, "H", true, 5),
            pin("bbb", 0, "H", false, 5),
        ];
        let forward = merge(&records);
        let backward = merge(&reversed(&records));
        assert_eq!(first_difference(&forward, &backward), None);
        assert_eq!(forward, backward);
        assert!(!clip(&forward, "H").pinned.value, "bbb's value, from the larger device id");
    }

    #[test]
    fn the_equality_rejects_two_histories_with_one_differing_count() {
        // Criterion 5, THE POSITIVE CONTROL for every other property in this file, and the spec says
        // to write it first: "A comparison that cannot fail is not a comparison."
        let (a, b) = two_overlapping_logs();
        let left = merge(&concat(&[&a, &b]));
        let mut right = left.clone();
        right.clips.get_mut("H1").unwrap().copies.observe("zzz", 0, 1);

        assert_eq!(left.clips.len(), right.clips.len(), "the same number of clips");
        assert_eq!(left.tombstones.len(), right.tombstones.len(), "and of tombstones");
        assert_eq!(
            clip(&left, "H1").copy_count() + 1,
            clip(&right, "H1").copy_count(),
            "differing in exactly one clip's copy_count"
        );

        let difference = first_difference(&left, &right);
        assert!(difference.is_some(), "it reports them unequal");
        assert!(
            difference.as_deref().unwrap().contains("copy_count"),
            "and names the field: {difference:?}"
        );
        assert_eq!(first_difference(&left, &left), None, "and agrees with itself");

        // The vector behind the sum, not only the sum: two machines can agree on a total while
        // disagreeing about who contributed it, "and then diverge on the next record from either".
        let mut same_total = left.clone();
        let clip_ref = same_total.clips.get_mut("H1").unwrap();
        clip_ref.copies = CopyVector::default();
        clip_ref.copies.observe("zzz", 0, 5);
        assert_eq!(clip(&left, "H1").copy_count(), clip_ref.copy_count());
        let difference = first_difference(&left, &same_total);
        assert!(difference.is_some(), "the components differ even though the sums agree");
        assert!(difference.as_deref().unwrap().contains("copies"), "{difference:?}");
    }

    // =======================================================================================
    // DIBS-496 — history arrives on the second Mac. The three criteria it holds in this file.
    // =======================================================================================

    #[test]
    fn union_by_hash_sums_copy_count_and_takes_the_time_extremes() {
        // Criterion 3 as amended: "the sum over devices of each device's own count, not the sum over
        // records".
        let records = vec![
            ins("aaa", 0, "H").count(3).stamp(1).times(T0, T1).rec(),
            ins("aaa", 1, "H").count(4).stamp(2).times(T0, T1).rec(),
            ins("bbb", 0, "H").count(2).stamp(1).times(T2, T3).rec(),
        ];
        let merged = merge(&records);
        assert_eq!(merged.clips.len(), 1);
        let c = clip(&merged, "H");
        assert_eq!(c.copy_count(), 6);
        assert_ne!(c.copy_count(), 9, "the sum over RECORDS, which an append-only log makes wrong");
        assert_eq!(c.first_copied_at, T0);
        assert_eq!(c.last_copied_at, T3);
    }

    #[test]
    fn a_tombstone_beats_an_insert_in_either_order() {
        // Criterion 4, including its second clause: "the same merge run twice in either input order
        // gives the same result".
        let records = vec![ins("aaa", 0, "H").stamp(2).rec(), tomb("bbb", 0, "H", 7)];
        let forward = merge(&records);
        let backward = merge(&reversed(&records));
        assert!(forward.clips.is_empty());
        assert!(backward.clips.is_empty());
        assert_eq!(first_difference(&forward, &backward), None);
        assert_eq!(forward, backward);
    }

    #[test]
    fn lamport_compare_resolves_pin_alias_and_label_independently() {
        // Criterion 5, RATIFIED UNCHANGED on 2026-10-08 and "the one that was right all along".
        // "A named pin's meta.label survives the merge, because the plan makes it the feature the
        // user cares most about."
        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            pin("aaa", 0, "H", true, 7),
            alias("aaa", 1, "H", "t", 7),
            label("bbb", 0, "H", "prod deploy token", 3),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            let c = clip(&merged, "H");
            assert!(c.pinned.value);
            assert_eq!(c.pin_alias.value, FieldValue::Set("t".to_owned()));
            assert_eq!(c.label_text(), Some("prod deploy token"), "a lower stamp on ANOTHER field survives");
            assert_eq!(merged.aliases.get("t"), Some(&"H".to_owned()));
        }
    }

    // =======================================================================================
    // THE PROPERTIES, over permutations rather than over one order.
    //
    // `DIBS-M66`'s criteria are stated over two or three logs. A two-element "and the same in the
    // other order" clause tests 2 of n! orders; these test all of them.
    // =======================================================================================

    /// A record set deliberately built to exercise every rule at once: two devices and one third,
    /// two hashes, a tombstone, a resurrecting insert, both tie cases and a contested letter.
    fn adversarial_set() -> Vec<(RecordId, Record)> {
        vec![
            ins("aaa", 0, "H1").id("a1").count(3).stamp(2).times(T0, T1).rec(),
            ins("bbb", 0, "H1").id("b1").count(2).stamp(4).times(T2, T3).rec(),
            pin("aaa", 1, "H1", true, 5),
            label("bbb", 1, "H1", "prod deploy token", 4),
            secret_true("aaa", 2, "H1", 6),
            unmark("bbb", 2, "H1", 6),
        ]
    }

    #[test]
    fn every_permutation_of_a_record_set_resolves_identically() {
        // CONVERGENCE, over 720 orders.
        let records = adversarial_set();
        assert_eq!(records.len(), 6);
        let baseline = merge(&records);
        for order in permutations(records.len()) {
            let candidate = merge(&permute(&records, &order));
            assert_eq!(
                first_difference(&baseline, &candidate),
                None,
                "order {order:?} reached a different history"
            );
            assert_eq!(baseline, candidate, "order {order:?}");
        }
        // The fixture has to be able to fail: a state with nothing in it converges trivially.
        assert_eq!(baseline.clips.len(), 1);
        assert!(clip(&baseline, "H1").is_secret());
        assert_eq!(clip(&baseline, "H1").copy_count(), 5);
    }

    #[test]
    fn every_permutation_of_a_delete_and_a_resurrection_resolves_identically() {
        let records = vec![
            ins("aaa", 0, "H").id("a").count(3).stamp(2).rec(),
            ins("bbb", 0, "H").id("b").count(2).stamp(3).rec(),
            tomb("aaa", 1, "H", 7),
            pin("bbb", 1, "H", true, 4),
            ins("bbb", 2, "H").id("b").count(1).incarnation(7).stamp(9).rec(),
            label("ccc", 0, "H", "after the delete", 11),
        ];
        let baseline = merge(&records);
        for order in permutations(records.len()) {
            assert_eq!(merge(&permute(&records, &order)), baseline, "order {order:?}");
        }
        assert_eq!(clip(&baseline, "H").copy_count(), 1, "the insert's own count");
        assert_eq!(clip(&baseline, "H").label_text(), Some("after the delete"));
        assert!(!clip(&baseline, "H").pinned.value, "the pre-delete pin did not come back");
    }

    #[test]
    fn applying_any_record_twice_changes_nothing() {
        // IDEMPOTENCE, per record rather than per log: for every record in the set, re-presenting
        // that one record leaves the resolved state untouched. iCloud Drive re-presents a FILE, so
        // the real case is a subset re-arriving rather than the whole log.
        // Segment 9 for the second fixture, so the two do not share a record identity — see
        // `in_segment`.
        let records = concat(&[&adversarial_set(), &in_segment(&two_overlapping_logs().1, 9)]);
        let baseline = merge(&records);
        for (index, record) in records.iter().enumerate() {
            let mut again = records.clone();
            again.push(record.clone());
            assert_eq!(merge(&again), baseline, "re-presenting record {index} changed the history");
            // And through the resume point, which is the path that actually re-presents.
            let folded =
                merge_into(&MergeState::from_resolved(&baseline), std::slice::from_ref(record));
            assert_eq!(
                first_difference(&folded, &baseline),
                None,
                "record {index} through a stored row changed the history"
            );
        }
    }

    #[test]
    fn no_ordering_un_hides_a_secret_clip() {
        // MONOTONICITY, in the one direction where the two answers are not equally bad. Every one of
        // these sets resolves to HIDDEN; no permutation of any of them may resolve to anything else.
        let sets = [
            // the equal-stamp tie, with the hiding device sorting FIRST
            vec![
                ins("sss", 0, "H").stamp(1).rec(),
                secret_true("aaa", 0, "H", 6),
                unmark("bbb", 0, "H", 6),
            ],
            // the equal-stamp tie, with the hiding device sorting LAST
            vec![
                ins("sss", 0, "H").stamp(1).rec(),
                secret_true("bbb", 0, "H", 6),
                unmark("aaa", 0, "H", 6),
            ],
            // a stale un-mark against a later hide
            vec![
                ins("sss", 0, "H").stamp(1).rec(),
                unmark("zzz", 0, "H", 4),
                secret_true("aaa", 0, "H", 9),
            ],
            // the insert itself carries the flag, and a stale un-mark cannot beat it
            vec![
                ins("aaa", 0, "H").stamp(9).meta(r#"{"secret":true}"#).rec(),
                unmark("bbb", 0, "H", 2),
            ],
            // `secret: false` ON AN INSERT is not an opinion, so it cannot un-hide
            vec![
                ins("aaa", 0, "H").stamp(2).meta(r#"{"secret":true}"#).rec(),
                ins("bbb", 0, "H").stamp(9).meta(r#"{"secret":false}"#).rec(),
            ],
        ];
        for (index, records) in sets.iter().enumerate() {
            for order in permutations(records.len()) {
                let merged = merge(&permute(records, &order));
                assert!(
                    clip(&merged, "H").is_secret(),
                    "set {index} order {order:?} un-hid the clip: {:?}",
                    clip(&merged, "H").secret
                );
            }
        }
        // And the control that keeps this from being a monotone OR-join: an un-mark at a STRICTLY
        // greater stamp does win, in every order.
        let records = vec![
            ins("sss", 0, "H").stamp(1).rec(),
            secret_true("bbb", 0, "H", 6),
            unmark("aaa", 0, "H", 7),
        ];
        for order in permutations(records.len()) {
            assert!(!clip(&merge(&permute(&records, &order)), "H").is_secret(), "{order:?}");
        }
    }

    #[test]
    fn no_ordering_resurrects_a_deleted_clip() {
        // MONOTONICITY in the other direction. Every record here sits at or below the tombstone, so
        // no permutation may produce a clip — and the tombstone must survive every one of them, or
        // the NEXT peer resurrects it.
        let records = vec![
            ins("aaa", 0, "H").id("a").count(3).stamp(2).rec(),
            ins("bbb", 0, "H").id("b").count(2).stamp(7).rec(),
            tomb("aaa", 1, "H", 7),
            pin("bbb", 1, "H", true, 9),
            label("ccc", 0, "H", "renamed while offline", 12),
            alias("ccc", 1, "H", "t", 12),
        ];
        for order in permutations(records.len()) {
            let merged = merge(&permute(&records, &order));
            assert!(merged.clips.is_empty(), "order {order:?} resurrected the clip");
            assert!(merged.tombstones.contains_key("H"), "order {order:?} dropped the tombstone");
            assert!(merged.aliases.is_empty(), "order {order:?} left a chord on a clip that is gone");
        }
    }

    #[test]
    fn every_field_resolves_independently_of_order() {
        // `DIBS-M66`'s FOURTH property, which its Mechanism asserts without a criterion ("No
        // criterion here asserts P7 yet") and which the conflict matrix proposes as P7 — "stronger
        // than P1-P3 together and cheaper to test". It became satisfiable only once each field got
        // its own stamp.
        let records = adversarial_set();
        let baseline = merge(&records);
        for order in permutations(records.len()) {
            let candidate = merge(&permute(&records, &order));
            assert_eq!(
                first_field_difference(&baseline, &candidate),
                None,
                "order {order:?} resolved a FIELD differently"
            );
        }
        // The per-field comparison has to be able to fail, or this test is decoration.
        let mut tampered = baseline.clone();
        tampered.clips.get_mut("H1").unwrap().label.value = FieldValue::Cleared;
        let difference = first_field_difference(&baseline, &tampered);
        assert!(difference.as_deref().unwrap_or("").contains("label"), "{difference:?}");
    }

    #[test]
    fn the_join_is_commutative_when_two_devices_hold_an_equal_stamp() {
        // FOUND BY MUTATION TESTING, and it is a finding about this file's TEST STRATEGY rather
        // than about one rule. `accumulate` used to key its input by `RecordId` into a `BTreeMap`
        // before folding anything, so it NORMALISED the order: permuting a record list could not
        // reach an arrival-order bug, because every permutation was ingested in the same sorted
        // order. (It folds in list order now, so permutations do reach it; see `accumulate`.) Two
        // mutations survived every permutation test in this file for exactly that reason —
        // `raise` taking an equal stamp (`>` for `>=`), and the tombstone register taking whichever
        // arrived last. Both are reachable only through `join`, which is the real arrival order: a
        // device that pulls A's segment now and B's segment in ten seconds calls `join` twice, in
        // an order the filesystem chose.
        let a = accumulate(&[
            ins("aaa", 0, "H").id("a").stamp(5).rec(),
            pin("aaa", 1, "H", true, 5),
            label("aaa", 2, "H", "from aaa", 5),
            alias("aaa", 3, "H", "x", 5),
            secret_true("aaa", 4, "H", 5),
            tomb_at("aaa", 5, "G", 7, "2026-03-01T00:00:00.000Z"),
        ]);
        let b = accumulate(&[
            ins("bbb", 0, "H").id("b").stamp(5).rec(),
            pin("bbb", 1, "H", false, 5),
            label("bbb", 2, "H", "from bbb", 5),
            alias("bbb", 3, "H", "y", 5),
            unmark("bbb", 4, "H", 5),
            tomb_at("bbb", 5, "G", 7, "2026-04-01T00:00:00.000Z"),
        ]);

        let forward = resolve(&join(&a, &b));
        let backward = resolve(&join(&b, &a));
        assert_eq!(first_difference(&forward, &backward), None, "the join must commute");
        assert_eq!(first_field_difference(&forward, &backward), None, "field by field");

        // And the values, so the fixture is shown to be reaching the tie rather than avoiding it.
        let c = clip(&forward, "H");
        assert_eq!(c.pinned.stamp, FieldStamp::new(5, "bbb"), "the larger device id");
        assert_eq!(c.label_text(), Some("from bbb"));
        assert_eq!(c.pin_alias.value, FieldValue::Set("y".to_owned()));
        assert!(c.is_secret(), "and secret is the exception: HIDDEN wins the tie, not bbb");
        assert_eq!(c.secret.stamp.device, "aaa", "the hiding device, which sorts FIRST");
        assert_eq!(
            forward.tombstones.get("G").unwrap().deleted_at,
            "2026-04-01T00:00:00.000Z",
            "and the tombstone register is a max rather than whichever arrived last"
        );

        // ONE DEVICE, ONE COUNTER, TWO VALUES — the case `(counter, device)` cannot order, found by
        // mutation testing rather than by reading a spec. No criterion contains it and a real writer
        // should never produce it, but a restored backup that re-used a counter can, and the merge
        // must not stop converging because a peer misbehaved.
        let one = accumulate(&[
            ins("aaa", 0, "H").id("a").stamp(5).rec(),
            label("aaa", 1, "H", "first value at counter 5", 5),
        ]);
        let other = accumulate(&[
            ins("aaa", 0, "H").id("a").stamp(5).rec(),
            label("aaa", 2, "H", "second value at counter 5", 5),
        ]);
        let one_then_other = resolve(&join(&one, &other));
        let other_then_one = resolve(&join(&other, &one));
        assert_eq!(
            first_difference(&one_then_other, &other_then_one),
            None,
            "two values at one (counter, device) must still converge"
        );
        assert_eq!(one_then_other, other_then_one);

        // Associativity through the join as well, with a third device at the same stamp.
        let c3 = accumulate(&[
            ins("ccc", 0, "H").id("c").stamp(5).rec(),
            label("ccc", 1, "H", "from ccc", 5),
            tomb_at("ccc", 2, "G", 7, "2026-02-01T00:00:00.000Z"),
        ]);
        let left = resolve(&join(&join(&a, &b), &c3));
        let right = resolve(&join(&a, &join(&b, &c3)));
        assert_eq!(first_difference(&left, &right), None);
        assert_eq!(left, right);
        assert_eq!(clip(&left, "H").label_text(), Some("from ccc"), "the largest of three ids");
    }

    #[test]
    fn the_secret_join_commutes_even_at_a_fully_equal_stamp() {
        // THE LAST MUTATION SURVIVOR, and closing it needed the lattice rather than records.
        // `secret_join`'s final tie-break — the value, at an equal counter, equal hiddenness and
        // equal device — is UNREACHABLE from any record: `ingest` normalises an edit to `Set(true)`
        // or `Cleared` and never emits `Set(false)` or `NeverSet`. It IS reachable through
        // `MergeState`, whose fields are public and which is the type a snapshot and a resume point
        // round-trip through. A branch that cannot be reached from records and can be reached from
        // the API is exactly the branch that goes untested, so it is tested here.
        let build = |value: FieldValue<bool>| {
            let mut state = MergeState::default();
            let slot = state.hashes.entry("H".to_owned()).or_default();
            slot.claims.insert(
                "a".to_owned(),
                ExistenceClaim::single(
                    1,
                    T0,
                    T0,
                    BTreeSet::new(),
                    Stamped::default(),
                    Stamped::default(),
                ),
            );
            slot.secret = Stamped { value, stamp: FieldStamp::new(6, "aaa") };
            state
        };
        let cleared = build(FieldValue::Cleared);
        let spelled_false = build(FieldValue::Set(false));
        let forward = resolve(&join(&cleared, &spelled_false));
        let backward = resolve(&join(&spelled_false, &cleared));
        assert_eq!(first_difference(&forward, &backward), None, "the join must still commute");
        assert_eq!(forward, backward);
        assert!(!clip(&forward, "H").is_secret(), "and neither spelling hides the clip");
        // The same for `Cleared` against `NeverSet`. The old row rebuild could produce that pairing;
        // nothing in this file can now, and the join must commute over it anyway.
        let never = build(FieldValue::NeverSet);
        assert_eq!(resolve(&join(&cleared, &never)), resolve(&join(&never, &cleared)));
    }

    #[test]
    fn the_copy_vector_is_a_commutative_idempotent_join() {
        // `DIBS-M62`'s own framing: "each component a max-register, so replaying one device's log
        // twice changes nothing and merging in either order gives the same sum".
        let mut left = CopyVector::default();
        left.observe("aaa", 0, 3);
        left.observe("bbb", 0, 2);
        let mut right = CopyVector::default();
        right.observe("aaa", 0, 1);
        right.observe("ccc", 7, 9);

        let mut forward = left.clone();
        forward.join(&right);
        let mut backward = right.clone();
        backward.join(&left);
        assert_eq!(forward, backward, "commutative");

        let mut twice = forward.clone();
        twice.join(&right);
        assert_eq!(twice, forward, "idempotent");

        assert_eq!(forward.total_at(0), 5, "aaa's max of 3 and 1, plus bbb's 2");
        assert_eq!(forward.total_at(7), 9, "and the other incarnation is a separate generation");
        assert_eq!(forward.total_at(3), 0, "an incarnation nobody wrote at contributes nothing");
        assert_eq!(forward.components().len(), 3, "superseded rows are RETAINED, not deleted");
    }

    // =======================================================================================
    // The concrete two-device traces from `40-validation/sync-conflict-matrix.md`.
    // =======================================================================================

    #[test]
    fn renamed_on_both_macs_leaves_one_name_and_the_same_one_on_each() {
        // The matrix's headline conflict, and the case `DIBS-M65` criterion 4's tie-break exists for.
        // Both Macs rename the same token at the same counter, offline.
        let records = vec![
            ins("aaa", 0, "H").id("a").stamp(1).rec(),
            ins("bbb", 0, "H").id("b").stamp(1).rec(),
            label("aaa", 1, "H", "desktop name", 5),
            label("bbb", 1, "H", "laptop name", 5),
        ];
        let desktop = merge(&records);
        let laptop = merge(&reversed(&records));
        assert_eq!(first_difference(&desktop, &laptop), None, "both Macs agree");
        assert_eq!(clip(&desktop, "H").label_text(), Some("laptop name"), "the larger device id");
        assert_eq!(clip(&desktop, "H").label.stamp, FieldStamp::new(5, "bbb"));
        // And the loser's name is lost rather than silently merged into a third string.
        assert_ne!(clip(&desktop, "H").label_text(), Some("desktop name"));
    }

    #[test]
    fn pinned_on_one_mac_and_deleted_on_the_other() {
        // `40-validation/sync-conflict-matrix.md` §4.2's trace and `DIBS-M63` criterion 6's rule.
        // The laptop has been in a drawer; it pins a clip the desktop deleted last week.
        let records = vec![
            ins("aaa", 0, "H").stamp(2).rec(),
            tomb("aaa", 1, "H", 7),
            pin("bbb", 0, "H", true, 9),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            assert!(merged.clips.is_empty(), "the delete holds — the pin does not bring it back");
            assert!(merged.tombstones.contains_key("H"));
            assert_eq!(
                merged.notes.iter().filter(|n| matches!(n, MergeNote::EditDiscardedAboveTombstone { .. })).count(),
                1,
                "and the lost pin is reported rather than silently dropped"
            );
        }
    }

    #[test]
    fn identical_bytes_on_both_macs_are_one_clip() {
        // The product's own first sentence: the user copies the same deploy token on the desktop in
        // the morning and the laptop in the afternoon, and does not get two rows.
        let records = vec![
            ins("aaa", 0, "H").id("a").count(3).stamp(1).times(T0, T1).source("com.apple.Terminal", "Terminal").rec(),
            ins("bbb", 0, "H").id("b").count(2).stamp(1).times(T2, T3).source("com.google.Chrome", "Chrome").rec(),
        ];
        for order in [records.clone(), reversed(&records)] {
            let merged = merge(&order);
            assert_eq!(merged.clips.len(), 1, "one clip, which is all clips.hash UNIQUE can hold");
            let c = clip(&merged, "H");
            assert_eq!(c.copy_count(), 5);
            assert_eq!(c.first_copied_at, T0);
            assert_eq!(c.last_copied_at, T3);
            assert_eq!(c.id, "a");
            assert!(c.superseded_ids.contains("b"), "the other id, for latch::retarget");
        }
    }

    #[test]
    fn a_device_that_rejoins_stale_resurrects_nothing_and_still_lands_its_own_edit() {
        // §4.2 in full. The laptop was away 30 days; it carries its own stale copy of a deleted clip
        // AND one genuine rename of a clip that still exists. The first must not land and the second
        // must. The open question §4.2 names — who advances the counter — decides WHICH rename wins
        // between two live devices, not whether a stale insert resurrects.
        let desktop = vec![
            ins("aaa", 0, "KEEP").id("a-keep").stamp(2).rec(),
            ins("aaa", 1, "GONE").id("a-gone").stamp(2).rec(),
            tomb("aaa", 2, "GONE", 7),
            label("aaa", 3, "KEEP", "renamed fifty times", 50),
        ];
        let laptop = vec![
            ins("bbb", 0, "GONE").id("b-gone").stamp(3).rec(),
            label("bbb", 1, "KEEP", "renamed once, last week", 51),
        ];
        let merged = merge(&concat(&[&desktop, &laptop]));
        assert!(!merged.clips.contains_key("GONE"), "the drawer does not resurrect anything");
        assert!(merged.tombstones.contains_key("GONE"));
        assert_eq!(
            clip(&merged, "KEEP").label_text(),
            Some("renamed once, last week"),
            "under raise-to-max-plus-one the returning device wins; DIBS-M65 open question 2 is OPEN"
        );
        assert_eq!(merge(&concat(&[&laptop, &desktop])), merged);
    }

    #[test]
    fn a_months_clock_skew_changes_no_merge_decision() {
        // §4.1. Mac A's clock is a month BEHIND, so every wall-clock comparison ranks it first. The
        // only place two devices' clocks are compared at all is criterion 2's min and max, and no
        // decision in this file reads them.
        let skewed = vec![
            ins("aaa", 0, "H").id("a").stamp(9).times("2025-12-01T00:00:00.000Z", "2025-12-01T00:00:00.000Z").rec(),
            ins("bbb", 0, "H").id("b").stamp(1).times(T2, T3).rec(),
            label("aaa", 1, "H", "from the slow clock", 2),
            label("bbb", 1, "H", "from the right clock", 8),
        ];
        let merged = merge(&skewed);
        let c = clip(&merged, "H");
        assert_eq!(c.label_text(), Some("from the right clock"), "the STAMP decides, not the clock");
        assert_eq!(c.first_copied_at, "2025-12-01T00:00:00.000Z", "the min is still the min");
        assert_eq!(c.last_copied_at, T3);
        // And the record type itself makes the stronger claim: a FieldEdit carries no timestamp at
        // all, so there is no clock for the field comparison to consult even by mistake.
        let Record::FieldEdit(edit) = &skewed[2].1 else { panic!("a field edit") };
        assert_eq!(edit.counter, 2);
    }

    // =======================================================================================
    // Stamps, the advance, and the carried unknown record.
    // =======================================================================================

    #[test]
    fn the_packed_stamp_round_trips_and_the_unset_stamp_is_the_empty_string() {
        assert_eq!(FieldStamp::new(5, "aaa").packed(), "00000000000000000005/aaa");
        assert_eq!(FieldStamp::unset().packed(), "", "DIBS-M65 criterion 6's spelling");
        assert!(FieldStamp::parse_packed("").is_unset());
        assert_eq!(FieldStamp::parse_packed("5/aaa"), FieldStamp::new(5, "aaa"));
        assert_eq!(
            FieldStamp::parse_packed(&FieldStamp::new(u64::MAX, "zzz").packed()),
            FieldStamp::new(u64::MAX, "zzz"),
            "twenty digits is exactly u64::MAX's width"
        );
        // Twenty zero-padded digits exist so that a lexicographic compare equals a numeric one, for
        // the four fields whose tie breaks on the device id.
        assert!(FieldStamp::new(10, "a").packed() > FieldStamp::new(9, "z").packed());
        assert!(FieldStamp::new(5, "bbb").packed() > FieldStamp::new(5, "aaa").packed());
        // A corrupt column reads as unset rather than panicking.
        assert!(FieldStamp::parse_packed("not-a-number/aaa").is_unset());
        assert!(FieldStamp::parse_packed("nostroke").is_unset());
    }

    #[test]
    fn the_lamport_advance_is_one_named_function_and_its_rule_is_an_open_question() {
        // `DIBS-M65` OPEN QUESTION 2. This asserts the behaviour of the choice taken, not the
        // correctness of the choice: "Nothing in either document says so, and the choice decides
        // whether a device that has been offline for a month wins or loses its next edit against a
        // device that has made fifty."
        assert_eq!(advance(0), 1);
        assert_eq!(advance(9), 10, "raise to one past the highest stamp seen");
        assert_eq!(advance(u64::MAX), u64::MAX, "saturating, so a merge cannot be panicked by a peer");

        // The input it takes reads ALL FIVE stamps, because raising past only the existence stamp
        // would let a locally made field edit lose to one already merged. The fixture is arranged so
        // that the highest stamp in the whole state is a FIELD stamp and not the existence stamp or
        // the tombstone — which is the arrangement a mutation test found this test was missing: with
        // the tombstone highest, an implementation that read only the existence stamps still
        // returned the right number.
        let merged = merge(&[
            ins("aaa", 0, "H").stamp(3).rec(),
            label("bbb", 0, "H", "named", 40),
            ins("aaa", 1, "G").stamp(2).rec(),
            tomb("ccc", 0, "G", 20),
        ]);
        assert_eq!(merged.clips.len(), 1, "H survives; G is tombstoned above its insert");
        assert_eq!(clip(&merged, "H").label.stamp.counter, 40);
        assert_eq!(merged.tombstones.get("G").unwrap().existence_lamport, 20);
        assert_eq!(highest_stamp_seen(&merged), 40, "a FIELD stamp is the highest");
        assert_eq!(advance(highest_stamp_seen(&merged)), 41);

        // THE GAP THIS FUNCTION USED TO HAVE, now closed, and the assertion is kept rather than
        // deleted because the reason it closed is worth reading.
        //
        // It used to be that a DISCARDED edit's stamp was nowhere in the resolved state — `DIBS-M63`
        // criterion 6 drops the edit — so a device whose only knowledge of a counter came from one
        // could re-issue a counter a peer had already used, and this test asserted 7 "and NOT 900,
        // which is a stamp this Nest has really seen". That was a defect the test recorded instead
        // of fixing, and it could not be fixed then: the number was gone.
        //
        // It is not gone now. `ResolvedState::pending` carries the registers of a hash with no row,
        // which the resume-point defect forced, so the stamp is in hand and `highest_stamp_seen`
        // reads it. Retaining a number and then ignoring it would be worse than either.
        let discarded = merge(&[tomb("aaa", 0, "H", 7), pin("bbb", 0, "H", true, 900)]);
        assert!(discarded.clips.is_empty(), "the edit is still discarded: there is no row");
        assert!(
            discarded.notes.iter().any(|n| matches!(
                n,
                MergeNote::EditDiscardedAboveTombstone { counter: 900, .. }
            )),
            "and still reported, which is what the criterion requires"
        );
        assert_eq!(
            highest_stamp_seen(&discarded),
            900,
            "but the counter is no longer forgotten, so the next local edit cannot re-issue it"
        );
        assert_eq!(advance(highest_stamp_seen(&discarded)), 901);
    }

    #[test]
    fn an_uninterpreted_record_kind_is_carried_and_reported_rather_than_dropped() {
        // `DIBS-M57` criterion 6's rule, seen from the merge's side: an unknown kind merges to
        // nothing and is REPORTED, so a count over a replay is a count of what arrived. This is also
        // where a future GROUP record lands — groups have a proposed shape and zero acceptance
        // criteria, so this wave implements no group rule.
        let records = vec![
            ins("aaa", 0, "H").rec(),
            (RecordId::new("aaa", 0, 1), Record::unknown(99)),
            (RecordId::new("aaa", 0, 2), Record::unknown(99)),
        ];
        let merged = merge(&records);
        assert_eq!(merged.clips.len(), 1, "the interpretable record still lands");
        let reported = merged.notes.iter().any(|note| {
            matches!(note, MergeNote::UninterpretedRecordKind { kind: 99, count: 2 })
        });
        assert!(reported, "{:?}", merged.notes);
        // Idempotent: re-presenting the segment does not inflate the count.
        assert_eq!(merge(&concat(&[&records, &records])), merged);
    }

    #[test]
    fn a_field_edit_for_a_hash_no_insert_has_arrived_for_is_dropped_and_reported() {
        // IMPLEMENTATION CHOICE WITH NO SPEC RULE, asserted so it is visible rather than discovered.
        // The alternative — hold the edit until the insert arrives — needs the records retained,
        // which is the per-record shape `DIBS-M65` finding 1 rejects.
        let merged = merge(&[label("aaa", 0, "H", "a name for nothing", 5)]);
        assert!(merged.clips.is_empty());
        assert!(merged.tombstones.is_empty());
        let reported = merged.notes.iter().any(|note| {
            matches!(note, MergeNote::EditForUnknownClip { hash, field, device }
                if hash == "H" && *field == "label" && device == "aaa")
        });
        assert!(reported, "{:?}", merged.notes);
        // And the edit is not LOST to the lattice: once the insert arrives it still applies.
        let later = merge(&[
            label("aaa", 0, "H", "a name for nothing", 5),
            ins("bbb", 0, "H").stamp(1).rec(),
        ]);
        assert_eq!(clip(&later, "H").label_text(), Some("a name for nothing"));
    }

    #[test]
    fn an_edit_that_arrives_before_its_insert_survives_the_resume_point() {
        // THE PROPERTY NO OTHER TEST IN THIS FILE ASSERTS: round-trip stability through the
        // resolved state. Convergence, idempotence, monotonicity and commutativity are all about
        // the ORDER of a record set; this is about the SHAPE of the thing between two pulls.
        //
        // A pull reads one device's log per object, and the objects arrive independently: iCloud
        // can present `aaa`'s log while `bbb`'s is still a `.icloud` placeholder (`FakeNest`
        // models exactly that), or `bbb`'s can arrive with a truncated tail. So a field edit
        // arriving in an EARLIER pull than its own insert is the ordinary shape of an incremental
        // reader, not a corner case — and `resolve` then `from_resolved` is what the poll loop
        // does across a restart, because the resume point exists precisely so the logs are not
        // replayed again.
        //
        // The fixture is the worst of the four fields: the user hid a clip on the studio Mac.
        for (name, edit_record, check) in [
            (
                "secret",
                secret_true("aaa", 0, "H", 9),
                (|c: &ResolvedClip| c.is_secret().to_string()) as fn(&ResolvedClip) -> String,
            ),
            ("label", label("aaa", 0, "H", "deploy token", 9), |c| {
                format!("{:?}", c.label.value)
            }),
            ("pinned", pin("aaa", 0, "H", true, 9), |c| c.pinned.value.to_string()),
            ("pin_alias", alias("aaa", 0, "H", "k", 9), |c| format!("{:?}", c.pin_alias.value)),
        ] {
            let insert = ins("bbb", 0, "H").stamp(1).preview(PLAINTEXT).rec();

            // One pull, both logs in hand. This is the answer the other Mac reaches.
            let together = merge(&[edit_record.clone(), insert.clone()]);

            // Two pulls, the edit's log first: resolve, store the row, come back, read the insert.
            let first = merge(std::slice::from_ref(&edit_record));
            let across =
                merge_into(&MergeState::from_resolved(&first), std::slice::from_ref(&insert));

            assert_eq!(
                first_difference(&together, &across),
                None,
                "{name}: a resume point between the edit and its insert changed the history"
            );
            assert_eq!(
                check(clip(&together, "H")),
                check(clip(&across, "H")),
                "{name}: the edit did not survive the resume point"
            );
        }

        // And the consequence that makes this a privacy defect rather than a lost preference: a
        // hide that does not survive the resume point puts the plaintext back on the screen.
        let hide = secret_true("aaa", 0, "H", 9);
        let insert = ins("bbb", 0, "H").stamp(1).preview(PLAINTEXT).rec();
        let across =
            merge_into(&MergeState::from_resolved(&merge(&[hide])), &[insert]);
        let shown = derive_preview_text(clip(&across, "H"), &LocalFacts::default());
        assert!(
            !shown.contains("sk-live"),
            "the plaintext of a clip the user hid came back after a resume point: {shown:?}"
        );
    }

    #[test]
    fn the_resolved_history_does_not_depend_on_where_the_resume_point_fell() {
        // THE FIFTH PROPERTY, and the one this file was missing. Convergence, associativity,
        // idempotence and monotonicity are all about the ORDER of a record set. This one is about
        // the PARTITION: a reader with a resume point sees the same records in two halves, and the
        // thing between the halves is a `ResolvedState`.
        //
        // So the property is `merge(A ++ B) == merge_into(from_resolved(merge(A)), B)`, and it is
        // the property that the orphan-edit drop, the uninterpreted COUNT and the claim collapse
        // all broke while every order-based property stayed green. A permutation test cannot reach
        // it: the thing between the halves is a resolved state, and only a split goes through one.
        //
        // THE FIRST FIVE FIXTURES ARE WHY THIS TEST PASSED OVER THE CLAIM COLLAPSE: every one has at
        // most ONE existence claim per hash, and two claims on one hash was the precondition. The
        // fixtures after them are the shapes the census found diverging, one per defect, each of
        // which fails this test against the old `from_resolved`.
        //
        // Asserted at EVERY cut position, through both groupings a partial pull can produce, with
        // the census (every field) and with structural equality (the lattice too).
        let mut adversarial_with_a_delete = adversarial_set();
        // Between a1's stamp 2 and b1's stamp 4: the shape the claim collapse needed.
        adversarial_with_a_delete.push(tomb("ccc", 0, "H1", 3));
        let fixtures: Vec<(&str, Log)> = vec![
            (
                "a hide that arrived before its own insert",
                vec![secret_true("aaa", 0, "H", 9), ins("bbb", 0, "H").stamp(1).preview(PLAINTEXT).rec()],
            ),
            (
                "a label, a pin and an alias all ahead of the insert",
                vec![
                    label("aaa", 0, "H", "deploy token", 9),
                    pin("aaa", 1, "H", true, 9),
                    alias("aaa", 2, "H", "t", 9),
                    ins("bbb", 0, "H").stamp(1).rec(),
                ],
            ),
            (
                "a delete landing between the edit and the insert",
                vec![
                    secret_true("aaa", 0, "H", 9),
                    tomb("aaa", 1, "H", 5),
                    ins("bbb", 0, "H").stamp(10).rec(),
                ],
            ),
            (
                "four records nobody can interpret",
                vec![
                    (RecordId::new("aaa", 0, 0), Record::unknown(99)),
                    (RecordId::new("aaa", 0, 1), Record::unknown(99)),
                    (RecordId::new("bbb", 0, 0), Record::unknown(99)),
                    (RecordId::new("bbb", 0, 1), Record::unknown(7)),
                ],
            ),
            (
                "two clips contending for one letter, split from their claims",
                vec![
                    ins("aaa", 0, "H1").id("a1").stamp(1).rec(),
                    ins("bbb", 0, "H2").id("b2").stamp(1).rec(),
                    claim("aaa", 1, "t", "H1", 4),
                    claim("bbb", 1, "t", "H2", 6),
                ],
            ),
            (
                // The claim collapse, with every field a claim carries made distinct, so a collapsed
                // claim shows in the times, the UTIs, the preview and the provenance, not only `id`.
                "two Macs copied the same bytes and a delete fell between their stamps",
                vec![
                    ins("aaa", 0, "H")
                        .id("a")
                        .stamp(3)
                        .times(T0, T1)
                        .utis(&[TEXT_UTI, "public.rtf"])
                        .preview("from the desktop")
                        .source("com.apple.Terminal", "Terminal")
                        .rec(),
                    ins("bbb", 0, "H")
                        .id("b")
                        .stamp(5)
                        .times(T2, T3)
                        .utis(&[TEXT_UTI, "public.html"])
                        .preview("from the laptop")
                        .source("com.google.Chrome", "Chrome")
                        .rec(),
                    tomb("ccc", 0, "H", 4),
                ],
            ),
            (
                // The rebuild stamped a claim's preview with the CLIP ID where the device belongs, so
                // an equal-stamp tie broke on `"zzz" > "bbb"` after a resume and on `"bbb" > "aaa"`
                // before it.
                "two Macs copied the same bytes at one stamp, with ids that sort against their devices",
                vec![
                    ins("aaa", 0, "H").id("zzz").stamp(5).preview("from aaa").source("a.a", "A").rec(),
                    ins("bbb", 0, "H").id("b").stamp(5).preview("from bbb").source("b.b", "B").rec(),
                ],
            ),
            (
                // The rebuild dropped the claims and the copy vector of a hash with no surviving row.
                "a deleted clip's copy counts, then a copy after the delete",
                vec![
                    ins("aaa", 0, "H").id("a").count(3).stamp(1).rec(),
                    tomb("bbb", 0, "H", 5),
                    ins("ccc", 0, "H").id("c").count(1).incarnation(5).stamp(6).rec(),
                ],
            ),
            (
                // The rebuild spelled `pinned`'s `Cleared` as `Set(false)`, which a `Set(true)` at the
                // same stamp outranks — a Mac restored from a backup re-uses a counter exactly so.
                // One pass: unpinned. Across a resume point: PINNED.
                "a clear and a set at one stamp from one Mac",
                vec![
                    ins("sss", 0, "H").stamp(1).rec(),
                    clear("aaa", 0, "H", Field::Pinned, 5),
                    pin("aaa", 1, "H", true, 5),
                ],
            ),
            (
                // The rebuild kept a namespace loser's alias as `Cleared`. When the holder let the
                // letter go, one pass gave it to the loser and a resumed pull gave it to nobody.
                "a letter its holder lets go of",
                vec![
                    ins("aaa", 0, "H1").id("a1").stamp(1).rec(),
                    ins("bbb", 0, "H2").id("b2").stamp(1).rec(),
                    claim("aaa", 1, "t", "H1", 4),
                    claim("bbb", 1, "t", "H2", 6),
                    clear("bbb", 2, "H2", Field::PinAlias, 8),
                ],
            ),
            (
                // The rebuild dropped a register a tombstone suppressed, and the devices whose
                // metadata would not parse, so the report changed across a resume point.
                "an unparseable blob, and a rename a delete suppressed",
                vec![
                    ins("aaa", 0, "H").stamp(6).meta("{").rec(),
                    label("bbb", 0, "H", "renamed before the delete", 2),
                    tomb("ccc", 0, "H", 4),
                ],
            ),
            ("the adversarial set, with a delete between its two claims", adversarial_with_a_delete),
        ];

        for (name, records) in &fixtures {
            let together = merge(records);
            for cut in 0..=records.len() {
                let (head, tail) = records.split_at(cut);

                // (a) THROUGH THE ROW, which is what a restart between two polls produces.
                let via_row = merge_into(&MergeState::from_resolved(&merge(head)), tail);
                // (b) THROUGH THE LATTICE, which is what one process polling twice produces.
                let via_lattice = resolve(&join(&accumulate(head), &accumulate(tail)));

                for (how, split) in [("row", &via_row), ("lattice", &via_lattice)] {
                    assert_eq!(
                        first_difference(&together, split),
                        None,
                        "{name}: cut at {cut} via the {how} changed the history"
                    );
                    // EVERY FIELD, and THE REPORT WITH NO EXCLUSION. The report used to be invariant
                    // with one exception, `AliasClaimSkipped`, because the row DESTROYED the losing
                    // claim — a clip that lost the letter had its `pin_alias` replaced by `Cleared` —
                    // so a second resolve over the stored row had nothing left to skip. That was the
                    // namespace defect seen from the report's side ("a letter its holder lets go of"
                    // above). The lattice keeps the loser's claim, the note is re-derived on every
                    // resolve like every other note, and the exclusion is gone.
                    let census = differences(&together, split);
                    assert!(
                        census.is_empty(),
                        "{name}: cut at {cut} via the {how}: {}",
                        census.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ")
                    );
                    assert_eq!(&together, split, "{name}: cut at {cut} via the {how}, structurally");
                }
            }
        }

        // The namespace across a resume point: the letter stays where it was, the loser's cleared
        // alias and its stamp survive, and the report says so on every pull rather than only on the
        // pull that moved the chord. Anything that wants to tell the user their chord MOVED diffs
        // two reports; a report is a function of the state.
        let contended = vec![
            ins("aaa", 0, "H1").id("a1").stamp(1).rec(),
            ins("bbb", 0, "H2").id("b2").stamp(1).rec(),
            claim("aaa", 1, "t", "H1", 4),
            claim("bbb", 1, "t", "H2", 6),
        ];
        let at_once = merge(&contended);
        let staged = merge_into(&MergeState::from_resolved(&at_once), &[]);
        assert_eq!(at_once.aliases.get("t"), Some(&"H2".to_owned()), "the higher claim holds it");
        assert_eq!(at_once.aliases, staged.aliases, "and still holds it after the round-trip");
        assert_eq!(
            clip(&at_once, "H1").pin_alias,
            clip(&staged, "H1").pin_alias,
            "the loser's cleared alias and its stamp both survive the round-trip"
        );
        let skipped = |state: &ResolvedState| {
            state.notes.iter().filter(|n| matches!(n, MergeNote::AliasClaimSkipped { .. })).count()
        };
        assert_eq!(skipped(&at_once), 1, "the pull that moved the chord reports it");
        assert_eq!(skipped(&staged), 1, "and so does every later pull over the stored state");

        // And the case that made the old exclusion a defect: the holder lets go, and the letter goes
        // to the clip that lost it — after a resume point exactly as in one pass.
        let release = [clear("bbb", 2, "H2", Field::PinAlias, 8)];
        let let_go = merge_into(&MergeState::from_resolved(&at_once), &release);
        assert_eq!(let_go.aliases.get("t"), Some(&"H1".to_owned()), "the next claim takes the letter");
        assert_eq!(clip(&let_go, "H1").pin_alias.value, FieldValue::Set("t".to_owned()));

        // THE FIXTURES HAVE TO BE ABLE TO FAIL, which is `DIBS-M66` criterion 5's point applied to
        // this test: a comparison over empty states is also partition-invariant.
        let hidden = merge(&[
            secret_true("aaa", 0, "H", 9),
            ins("bbb", 0, "H").stamp(1).preview(PLAINTEXT).rec(),
        ]);
        assert!(clip(&hidden, "H").is_secret(), "the fixture really does hide the clip");
        let unknown = merge(&[
            (RecordId::new("aaa", 0, 0), Record::unknown(99)),
            (RecordId::new("aaa", 0, 1), Record::unknown(99)),
            (RecordId::new("bbb", 0, 0), Record::unknown(99)),
            (RecordId::new("bbb", 0, 1), Record::unknown(7)),
        ]);
        assert_eq!(unknown.uninterpreted[&99].len(), 3, "and really does see three of kind 99");
        assert!(unknown.notes.contains(&MergeNote::UninterpretedRecordKind { kind: 99, count: 3 }));
        // And the claim-collapse precondition is really reached: two claims on one hash and a
        // tombstone at or above the lower stamp and below the higher.
        let reaching = fixtures
            .iter()
            .filter(|(_, records)| {
                accumulate(records).hashes.values().any(|slot| {
                    let stamps: Vec<u64> = slot.claims.values().map(|c| c.existence_lamport()).collect();
                    match (&slot.tombstone, stamps.iter().min(), stamps.iter().max()) {
                        (Some(t), Some(lo), Some(hi)) => {
                            stamps.len() >= 2 && *lo <= t.existence_lamport && t.existence_lamport < *hi
                        }
                        _ => false,
                    }
                })
            })
            .count();
        assert_eq!(reaching, 3, "three fixtures put a delete between two claims on one hash");
    }

    /// TWO DIFFERENT RECORDS UNDER ONE IDENTITY must merge to the same history in any order and
    /// across any resume point.
    ///
    /// `accumulate` used to key its input by `RecordId` and keep the LAST record for each, so the
    /// answer depended on list order — and a resume point between the two kept both, which neither
    /// order did. The collision is not hypothetical: two Macs that both believe they are one device
    /// (`DIBS-M72`'s `DeviceIdentityConflict`, which `publish.rs` models) allocate the same segment
    /// numbers, and a Mac restored from a backup can too. The second fixture is the one that
    /// matters: whether a clip the user hid shows its text depended on which record came last.
    #[test]
    fn two_records_under_one_identity_merge_the_same_in_any_order_and_across_any_split() {
        let shared = RecordId::new("aaa", 0, 0);
        let delete = (shared.clone(), tomb("aaa", 0, "H", 5).1);
        let copy = (shared, ins("aaa", 0, "H").id("a").stamp(3).rec().1);
        let forward = merge(&[delete.clone(), copy.clone()]);
        let backward = merge(&[copy.clone(), delete.clone()]);
        let split = merge_into(
            &MergeState::from_resolved(&merge(std::slice::from_ref(&delete))),
            std::slice::from_ref(&copy),
        );
        assert_eq!(forward, backward, "the order of two records under one identity changed the history");
        assert_eq!(forward, split, "a resume point between them changed the history");
        assert!(!forward.clips.contains_key("H"), "both are folded: the delete at 5 beats the copy at 3");
        assert!(forward.tombstones.contains_key("H"));

        let shared = RecordId::new("aaa", 1, 0);
        let copied = ins("bbb", 0, "H").stamp(1).preview(PLAINTEXT).rec();
        let hide = (shared.clone(), secret_true("aaa", 0, "H", 4).1);
        let rename = (shared, label("aaa", 0, "H", "renamed", 4).1);
        for order in [
            vec![copied.clone(), hide.clone(), rename.clone()],
            vec![copied.clone(), rename.clone(), hide.clone()],
        ] {
            let merged = merge(&order);
            assert!(clip(&merged, "H").is_secret(), "the hide was dropped for a record under its identity");
            assert_eq!(clip(&merged, "H").label_text(), Some("renamed"), "and so was the rename");
            assert!(!derive_preview_text(clip(&merged, "H"), &LocalFacts::default()).contains("sk-live"));
        }
        let split = merge_into(&MergeState::from_resolved(&merge(&[copied, hide])), &[rename]);
        assert!(clip(&split, "H").is_secret());
    }

    /// `DIBS-M66`'s title claims convergence "whatever order the records arrived in, **however they
    /// were batched**". The batching half is false, and this is the smallest fixture that shows it.
    ///
    /// # THE DEFECT
    ///
    /// Two Macs copy the same bytes. `DIBS-M62` is the capability for exactly that — one clip for
    /// one hash — and criterion 4 is the comparison that decides WHICH clip id survives. Then the
    /// clip is deleted, with a tombstone whose stamp falls between the two inserts' stamps.
    ///
    /// Merged in one pass, the tombstone suppresses the older claim and the survivor is `"b"`.
    /// Merged across a resume point that falls between the inserts and the tombstone, the survivor
    /// is `"a"`. Same records, same order, different history — so two Macs that pulled on different
    /// schedules disagree on `clips.id` for identical content.
    ///
    /// # WHY, EXACTLY
    ///
    /// [`MergeState::from_resolved`] collapses the claim set. Its loop (`:1415`) walks
    /// `state.clips`, which holds ONE `ResolvedClip` per hash, and inserts ONE `ExistenceClaim`
    /// keyed by the surviving `clip.id` (`:1417-1433`). The loser's claim is destroyed, and the
    /// survivor's claim is re-stamped with `clip.existence_lamport` (`:1426`) — the MAX over the
    /// claims that were collapsed. So after a resume the older claim is wearing the younger claim's
    /// stamp, and a tombstone that could suppress it before the resume cannot suppress it after.
    ///
    /// `from_resolved`'s own doc comment (`:1409-1412`) already concedes "ONE THING IS LOST AND IT
    /// IS LOST IN THE DATABASE TOO: the superseded ids" — but it frames that as a recoverability
    /// limit. It is not only that. It is a convergence break, and `DIBS-M62` criterion 6's
    /// `latch::retarget` runs in the same transaction as the id rewrite, so the two Macs' latches
    /// diverge with the id.
    ///
    /// # WHY THE SHIPPED PARTITION TEST DOES NOT CATCH IT
    ///
    /// `the_resolved_history_does_not_depend_on_where_the_resume_point_fell` asserts this exact
    /// property and passes. Every one of its five fixtures (`:3530-3570`) has **at most one
    /// existence claim per hash**, and two claims on one hash is the precondition here. It passes
    /// as a property of its fixture list, not of the engine.
    ///
    /// MEASURED, not inferred: the divergence appears for a tombstone stamp in `[3, 5)` — at or
    /// above the older claim's stamp and strictly below the younger's. A sweep over tombstone
    /// stamps `0..=8` crossed with the eight present/absent combinations of a pin, a label and an
    /// alias produced 40 divergences, every one of them reported against `id`.
    ///
    /// # ⚠ THE SCOPE OF THIS DEFECT IS UNMEASURED, AND THE FIRST VERSION OF THIS COMMENT SAID
    /// OTHERWISE
    ///
    /// It read *"in exactly one field, `id`"*, and listed `copy_count`, `pinned`, `pin_alias`,
    /// `label` and `preview` as having converged. **That was an artefact of the oracle, not a
    /// finding.** [`first_difference`] is not a field census: its `field!` macro `return`s on the
    /// first mismatch (`:1503`) and `field!("id", …)` is the **first** comparison it makes
    /// (`:1510`). So the moment `id` differs it never looks at `copy_count`, `copies`,
    /// `first_copied_at`, `last_copied_at` or `utis` — and `peer_preview` and `peer_provenance`
    /// are not in its list at all, while `superseded_ids` is excluded on purpose (`:1528`).
    ///
    /// So the honest statement is: **`id` diverges, and whether anything else does is unknown**,
    /// because nothing in this repository can currently answer it. The sibling claim that an
    /// earlier report of five diverging fields "did not reproduce" rests on the same broken oracle
    /// and is withdrawn too — it was not reproduced, which is not the same as refuted.
    ///
    /// Fixing the oracle therefore comes **before** fixing what it measures: make the census
    /// explicit, bring `peer_preview` and `peer_provenance` in or document their exclusion the way
    /// `superseded_ids` is, and only then re-run this sweep.
    ///
    /// # MEASURED, THEN FIXED
    ///
    /// The census ([`differences`]) now exists, and over 14,516 single-cut partitions of 2,048
    /// generated record sets it found thirteen fields diverging against the old `from_resolved`,
    /// not one (`tests/sync_convergence.rs`, `the_census_finds_no_field_that_depends_on_a_resume_
    /// point`). The fix is that a resolved state carries the lattice it was resolved from and the
    /// resume point is that lattice — see [`ResolvedState`]. Un-ignored as the acceptance check,
    /// and asserted now through the census as well as through `first_difference`.
    #[test]
    fn an_id_chosen_for_bytes_copied_on_two_macs_survives_a_resume_point() {
        // `a` is copied first and carries the lower existence stamp; `b` is the same bytes on the
        // other Mac. The tombstone's stamp sits between them, which is what makes the two claims
        // distinguishable to a tombstone and indistinguishable after a collapse.
        let records = vec![
            ins("aaa", 0, "H").id("a").stamp(3).rec(),
            ins("bbb", 0, "H").id("b").stamp(5).rec(),
            tomb("ccc", 0, "H", 4),
        ];

        let together = merge(&records);
        for cut in 0..=records.len() {
            let (head, tail) = records.split_at(cut);
            let via_row = merge_into(&MergeState::from_resolved(&merge(head)), tail);
            assert_eq!(
                first_difference(&together, &via_row),
                None,
                "a resume point at {cut} changed the history"
            );
            assert_eq!(
                differences(&together, &via_row),
                Vec::new(),
                "a resume point at {cut} changed a field the cross-machine view does not read"
            );
        }

        // THE BOUNDARY, pinned rather than left to the single case above: the defect is a function
        // of where the tombstone's stamp falls, so a fix that only repairs stamp 4 is not a fix.
        for tomb_stamp in 0..=8u64 {
            let records = vec![
                ins("aaa", 0, "H").id("a").stamp(3).rec(),
                ins("bbb", 0, "H").id("b").stamp(5).rec(),
                tomb("ccc", 0, "H", tomb_stamp),
            ];
            let together = merge(&records);
            for cut in 0..=records.len() {
                let (head, tail) = records.split_at(cut);
                let via_row = merge_into(&MergeState::from_resolved(&merge(head)), tail);
                assert_eq!(
                    first_difference(&together, &via_row),
                    None,
                    "tombstone at {tomb_stamp}, resume point at {cut}, changed the history"
                );
                assert_eq!(
                    differences(&together, &via_row),
                    Vec::new(),
                    "tombstone at {tomb_stamp}, resume point at {cut}, changed some field"
                );
            }
        }
    }

    /// The mechanism behind the test above, asserted directly so that a fix has to repair the cause
    /// rather than the symptom.
    ///
    /// A `MergeState` is a lattice element and a `ResolvedState` is a row set. `from_resolved` is
    /// the only edge between them, and it is lossy: two existence claims go in and one comes out.
    /// Any fix that keeps the collapse but special-cases tombstone comparison would leave this red,
    /// and would break again on the next thing that reads a per-claim stamp.
    ///
    /// MEASURED at the commit that adds this test: `claims.len()` is **1**, and the surviving key is
    /// `"a"` — so the assertion below fails on the count, not on the identity.
    ///
    /// FIXED by carrying the lattice rather than rebuilding it: `from_resolved` now returns the
    /// state `resolve` was given, so both claims come back with their own stamps — and so does
    /// everything else the rebuild dropped, which the last assertion here checks wholesale.
    #[test]
    fn from_resolved_carries_every_existence_claim_and_not_only_the_winner() {
        let both = vec![
            ins("aaa", 0, "H").id("a").stamp(3).rec(),
            ins("bbb", 0, "H").id("b").stamp(5).rec(),
        ];
        let carried = MergeState::from_resolved(&merge(&both));
        let claims = &carried.hashes.get("H").expect("the hash is carried").claims;

        let keys: Vec<_> = claims.keys().cloned().collect();
        assert_eq!(
            claims.len(),
            2,
            "two devices copied these bytes, so two existence claims must survive the row \
             round-trip; carried: {keys:?}"
        );

        // And each must keep ITS OWN stamp. A collapse that merely re-inserted both keys while
        // stamping both with the max would still make a tombstone between them undecidable.
        assert_eq!(
            claims.get("a").map(|c| c.existence_lamport()),
            Some(3),
            "the older claim keeps its own stamp, not the survivor's"
        );
        assert_eq!(
            claims.get("b").map(|c| c.existence_lamport()),
            Some(5),
            "and the younger keeps its own"
        );

        // Not only the claims: the whole lattice element round-trips, so nothing else the old
        // rebuild dropped can be dropped instead.
        assert_eq!(carried, accumulate(&both), "the resume point is the lattice it came from");
    }

    /// `ExistenceClaim::join` compared bare stamps and kept whichever side it was called on when
    /// two stamps tied, so it was not commutative and therefore not a join.
    ///
    /// **This asserts the algebra directly rather than through `first_difference`, deliberately.**
    /// The comparator cannot see this defect: it compares sixteen fields and neither
    /// `peer_preview` nor `peer_provenance` is among them, so a convergence assertion over the two
    /// fields this claim carries has never been able to fail. A test routed through the oracle
    /// would pass before the fix and after it.
    #[test]
    fn an_existence_claims_join_is_commutative_when_two_stamps_tie() {
        // One stamp, two values. The tie is the whole fixture: with distinct stamps the bare
        // compare is already correct, which is why this went unnoticed.
        let claim = |preview: &str, bundle: &str| ExistenceClaim::single(
            5,
            T0,
            T0,
            [TEXT_UTI.to_owned()].into_iter().collect(),
            Stamped { value: preview.to_owned(), stamp: FieldStamp::new(7, "D") },
            Stamped {
                value: Provenance {
                    source_bundle_id: bundle.to_owned(),
                    source_name: bundle.to_owned(),
                },
                stamp: FieldStamp::new(7, "D"),
            },
        );

        let a = claim("from the desktop", "com.apple.Safari");
        let b = claim("from the laptop", "com.apple.TextEdit");

        let mut ab = a.clone();
        ab.join(&b);
        let mut ba = b.clone();
        ba.join(&a);

        assert_eq!(
            ab, ba,
            "join(a,b) must equal join(b,a): a bare stamp compare keeps whichever side join was \
             called on, which makes two Macs disagree on the preview and the source badge"
        );

        // And idempotent, which the bare compare happened to satisfy — asserted so a fix that
        // reaches for `>=` instead of a second key is caught here rather than in a sweep.
        let mut aa = a.clone();
        aa.join(&a);
        assert_eq!(aa, a, "joining a claim with itself must change nothing");
    }

    /// `peer_preview` was not in [`first_difference`]'s census, so two Macs could show
    /// different text for one clip while the oracle reported agreement.
    ///
    /// Both halves matter and the second is the one a reviewer should not drop: the message must
    /// NOT contain the preview. `ResolvedClip`'s manual `Debug` omits `peer_preview` because a
    /// resolved clip knows whether the user hid it, and `field!` formats the FIELD rather than the
    /// struct — so the obvious implementation walks around that redaction and puts clip text,
    /// possibly a password, into test output and CI logs.
    #[test]
    fn the_comparison_notices_a_preview_two_macs_disagree_on_without_printing_it() {
        // One hash, one clip id, one stamp — only the preview differs. So every other compared
        // field agrees and `peer_preview` is the only thing left to notice.
        let left = merge(&[ins("aaa", 0, "H").preview("alpha-side-text").rec()]);
        let right = merge(&[ins("aaa", 0, "H").preview("bravo-side-text").rec()]);

        assert_eq!(clip(&left, "H").id, clip(&right, "H").id, "the fixture must differ ONLY in the preview");

        let diff = first_difference(&left, &right)
            .expect("two different previews for one clip is a divergence");
        assert!(
            diff.contains("peer_preview"),
            "the comparison noticed something, but not the preview: {diff}"
        );

        // THE REDACTION. Neither side's text may appear, and nor may a fragment of it.
        assert!(
            !diff.contains("alpha") && !diff.contains("bravo"),
            "the divergence message leaked the clip's text: {diff}"
        );
        assert!(
            diff.contains("withheld"),
            "the message should say the value was withheld rather than silently omit it: {diff}"
        );
    }

    /// The census is a census: given two clips that differ in EVERY field, it names every field,
    /// where `first_difference` names one. That gap is how the resume-point defect was once
    /// reported as "exactly one field, `id`" — the oracle stopped at `id`, which it compares first.
    ///
    /// Each field is also mutated ON ITS OWN, so a field the census silently skipped would fail
    /// here by name rather than by a count being off by one.
    #[test]
    fn the_census_names_every_field_that_differs_and_not_only_the_first() {
        let records = vec![
            ins("aaa", 0, "H").id("a").count(2).stamp(3).times(T0, T1).preview("alpha-text").rec(),
            ins("bbb", 0, "H").id("b").count(1).stamp(4).times(T2, T3).rec(),
            pin("aaa", 1, "H", true, 5),
            alias("aaa", 2, "H", "t", 5),
            label("bbb", 1, "H", "deploy token", 6),
            secret_true("bbb", 2, "H", 7),
        ];
        let base = merge(&records);
        assert!(base.clips.contains_key("H"), "the fixture resolves to a clip");

        type Mutation = fn(&mut ResolvedClip);
        // A function rather than a tuple literal, so the slice and the closure coerce at a call.
        fn case(expected: &'static [&'static str], mutate: Mutation) -> (&'static [&'static str], Mutation) {
            (expected, mutate)
        }
        let one_at_a_time: Vec<(&[&str], Mutation)> = vec![
            case(&["id"], |c| c.id = "z".into()),
            case(&["copy_count", "copies"], |c| c.copies.observe("zzz", c.incarnation, 9)),
            case(&["copies"], |c| {
                // The same total from a different contributor: only the vector differs.
                let total = c.copy_count();
                c.copies = CopyVector::default();
                c.copies.observe("zzz", c.incarnation, total);
            }),
            case(&["incarnation", "copy_count"], |c| c.incarnation = 99),
            case(&["first_copied_at"], |c| c.first_copied_at = "1999-01-01T00:00:00.000Z".into()),
            case(&["last_copied_at"], |c| c.last_copied_at = "2099-01-01T00:00:00.000Z".into()),
            case(&["pinned"], |c| c.pinned.value = !c.pinned.value),
            case(&["pinned_stamp"], |c| c.pinned.stamp = FieldStamp::new(99, "zzz")),
            case(&["pin_alias"], |c| c.pin_alias.value = FieldValue::Set("q".into())),
            case(&["alias_stamp"], |c| c.pin_alias.stamp = FieldStamp::new(99, "zzz")),
            case(&["label"], |c| c.label.value = FieldValue::Cleared),
            case(&["label_stamp"], |c| c.label.stamp = FieldStamp::new(99, "zzz")),
            case(&["secret"], |c| c.secret.value = FieldValue::Cleared),
            case(&["secret_stamp"], |c| c.secret.stamp = FieldStamp::new(99, "zzz")),
            case(&["existence_lamport"], |c| c.existence_lamport = 99),
            case(&["utis"], |c| {
                c.utis.insert("public.html".into());
            }),
            case(&["peer_preview"], |c| c.peer_preview = "bravo-text".into()),
            case(&["peer_provenance"], |c| c.peer_provenance.source_name = "Elsewhere".into()),
            case(&["superseded_ids"], |c| {
                c.superseded_ids.insert("y".into());
            }),
            case(&["hash"], |c| c.hash = "not-H".into()),
        ];

        let mut every: BTreeSet<&str> = BTreeSet::new();
        for (expected, mutate) in &one_at_a_time {
            let mut other = base.clone();
            mutate(other.clips.get_mut("H").unwrap());
            let found: BTreeSet<&str> = differences(&base, &other).iter().map(|d| d.field).collect();
            let expected: BTreeSet<&str> = expected.iter().copied().collect();
            assert_eq!(found, expected, "mutating {expected:?} alone");
            assert!(differences(&base, &base).is_empty(), "and the census agrees with itself");
            every.extend(expected);
        }
        // Twenty fields: `ResolvedClip`'s fifteen, with the four registers counted as value and
        // stamp, and `copy_count` as the sum the column holds.
        assert_eq!(every.len(), 20, "{every:?}");

        // ALL AT ONCE: the census names every one of them; the cross-machine view names one.
        let mut everything = base.clone();
        for (_, mutate) in &one_at_a_time {
            mutate(everything.clips.get_mut("H").unwrap());
        }
        let census = differences(&base, &everything);
        let named: BTreeSet<&str> = census.iter().map(|d| d.field).collect();
        assert_eq!(named, every, "every differing field, not the first one");
        assert_eq!(
            first_difference(&base, &everything).as_deref(),
            Some("clip H field id: \"a\" vs \"z\""),
            "the cross-machine view still stops at the first, which is `id`"
        );
        // And no clip text in any sentence, even with the previews differing.
        for difference in &census {
            assert!(
                !difference.message().contains("alpha") && !difference.message().contains("bravo"),
                "the census leaked a clip's text: {difference}"
            );
        }
    }

    #[test]
    fn the_census_reaches_tombstones_the_namespace_the_carried_edits_and_the_report() {
        let records = vec![
            ins("aaa", 0, "H").id("a").stamp(1).rec(),
            alias("aaa", 1, "H", "t", 2),
            tomb("aaa", 2, "G", 3),
            label("bbb", 0, "P", "no insert yet", 4),
            (RecordId::new("bbb", 0, 1), Record::unknown(99)),
        ];
        let base = merge(&records);
        assert!(base.tombstones.contains_key("G"));
        assert!(base.pending.contains_key("P"));
        assert_eq!(base.aliases.get("t"), Some(&"H".to_owned()));
        assert!(!base.uninterpreted.is_empty());
        assert!(!base.notes.is_empty());

        type Mutation = fn(&mut ResolvedState);
        fn case(
            subject: Subject,
            field: &'static str,
            cross_machine: bool,
            mutate: Mutation,
        ) -> (Subject, &'static str, bool, Mutation) {
            (subject, field, cross_machine, mutate)
        }
        let cases: Vec<(Subject, &str, bool, Mutation)> = vec![
            case(Subject::Tombstone("G".into()), "deleted_at", true, |s| {
                s.tombstones.get_mut("G").unwrap().deleted_at = T3.into()
            }),
            case(Subject::Tombstone("G".into()), "existence_lamport", true, |s| {
                s.tombstones.get_mut("G").unwrap().existence_lamport = 99
            }),
            case(Subject::Tombstone("G".into()), "presence", true, |s| {
                s.tombstones.remove("G");
            }),
            case(Subject::Aliases, "aliases", true, |s| {
                s.aliases.insert("u".into(), "H".into());
            }),
            case(Subject::Pending("P".into()), "label", false, |s| {
                s.pending.get_mut("P").unwrap().label.value = FieldValue::Cleared
            }),
            case(Subject::Pending("P".into()), "presence", false, |s| {
                s.pending.remove("P");
            }),
            case(Subject::Uninterpreted(99), "uninterpreted", false, |s| {
                s.uninterpreted.get_mut(&99).unwrap().insert(Carried {
                    id: RecordId::new("ccc", 0, 0),
                    flags: 0,
                    payload: Vec::new(),
                });
            }),
            case(Subject::Notes, "notes", false, |s| s.notes.clear()),
        ];
        for (subject, field, cross_machine, mutate) in cases {
            let mut other = base.clone();
            mutate(&mut other);
            let found = differences(&base, &other);
            assert_eq!(found.len(), 1, "{field}: {found:?}");
            assert_eq!(found[0].subject, subject, "{field}");
            assert_eq!(found[0].field, field);
            assert_eq!(found[0].cross_machine, cross_machine, "{field}");
            // The cross-machine view sees exactly the cross-machine half.
            assert_eq!(first_difference(&base, &other).is_some(), cross_machine, "{field}");
        }
    }

    /// `FieldValue`'s `#[default]` variant was declared LAST, so the derived `Ord` made
    /// `NeverSet` the GREATEST element while `or_default()` kept producing it — an empty slot
    /// outranked every real value, and `MergeState::default()` was not the identity of a keyed
    /// join.
    #[test]
    fn the_default_field_value_is_the_bottom_of_the_lattice_and_cleared_is_still_the_top() {
        let bottom: FieldValue<bool> = FieldValue::default();
        assert_eq!(bottom, FieldValue::NeverSet, "the default is still NeverSet");
        assert!(bottom < FieldValue::Set(false), "a real value must outrank an empty slot");
        assert!(bottom < FieldValue::Set(true));
        assert!(bottom < FieldValue::Cleared);

        // The property the OLD order got right, kept: `Cleared` beats `Set` on an equal stamp.
        // Asserted so that a future "fix" which reorders by moving `Cleared` instead fails here.
        assert!(FieldValue::Cleared > FieldValue::Set(true), "a clear still beats a set value");
        assert!(FieldValue::Cleared > FieldValue::Set(false));

        // Through `raise`, which is the consumer that makes the order matter. The FIRST assertion
        // is the one that failed before the reorder: raising a real value over a default slot was
        // a no-op, because the default was the maximum.
        let mut slot: Stamped<FieldValue<bool>> = Stamped::default();
        raise(&mut slot, FieldStamp::new(1, "A"), FieldValue::Set(true));
        assert_eq!(slot.value, FieldValue::Set(true), "a real value must reach an empty slot");
        raise(&mut slot, FieldStamp::new(1, "A"), FieldValue::Cleared);
        assert_eq!(slot.value, FieldValue::Cleared, "and a clear must beat it at the same stamp");
    }

    #[test]
    fn a_tombstone_is_resolved_deterministically_when_two_devices_publish_one() {
        // Two devices both delete the same clip. `DIBS-M63` names no rule for which tombstone's
        // `deleted_at` survives, and `DIBS-M64`'s horizon is measured against that string — so an
        // arrival-order answer would make the horizon arrival-order too.
        // THE STAMPS DIFFER AND THEY DISAGREE WITH THE RECORD ORDER, which a mutation test showed
        // this fixture needed. `accumulate` then ingested in `RecordId` order (it folds in list
        // order now), so with an equal stamp an implementation that simply kept the LAST tombstone
        // it saw reached the same answer as a max-register and survived. Here `aaa` holds the GREATER stamp and the SMALLER record id,
        // so "the last one ingested" and "the greatest stamp" are different tombstones.
        let records = vec![
            tomb_at("aaa", 0, "H", 9, "2026-03-01T00:00:00.000Z"),
            tomb_at("bbb", 0, "H", 7, "2026-04-01T00:00:00.000Z"),
            ins("aaa", 1, "H").stamp(2).rec(),
        ];
        for order in permutations(records.len()) {
            let merged = merge(&permute(&records, &order));
            let tombstone = merged.tombstones.get("H").expect("the tombstone survives");
            assert_eq!(tombstone.existence_lamport, 9, "the greater stamp, in order {order:?}");
            assert_eq!(
                tombstone.deleted_at, "2026-03-01T00:00:00.000Z",
                "and its own deleted_at, which DIBS-M64's horizon is measured against"
            );
        }

        // And the equal-stamp case on its own, where `deleted_at` is the only key left. The horizon
        // is measured against this string, so an arrival-order answer would make the horizon
        // arrival-order too.
        let equal = vec![
            tomb_at("aaa", 0, "H", 7, "2026-03-01T00:00:00.000Z"),
            tomb_at("bbb", 0, "H", 7, "2026-04-01T00:00:00.000Z"),
        ];
        for order in permutations(equal.len()) {
            let merged = merge(&permute(&equal, &order));
            assert_eq!(
                merged.tombstones.get("H").unwrap().deleted_at,
                "2026-04-01T00:00:00.000Z",
                "the later deleted_at at an equal stamp, in every order"
            );
        }
    }
}
