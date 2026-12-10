//! The Nest: one folder the user already owns, and the engine that reads it.
//!
//! Dibs runs no server, ever. That refusal defines the product
//! (`10-product/non-goals-and-refusals.md` §11.1, whose *"What would change our
//! mind"* field reads **Nothing**), and it is the reason this module exists at
//! all: two Macs reach the same clipboard history by both reading and writing
//! one folder that a sync provider the user already pays for — iCloud Drive,
//! Dropbox, Google Drive, Syncthing — happens to replicate.
//!
//! # THE LAYOUT
//!
//! ```text
//! <nest root>/
//!   devices/<device-uuid>/log-NNNNNN.dibs        append-only, sealed, exclusive
//!   devices/<device-uuid>/snapshot-NNNNNN.dibs   one per compaction, exclusive
//!   devices/<device-uuid>/keys-NNNNNN.dibs       one per key epoch, exclusive
//!   devices/<device-uuid>/blobs/<name>.dibs      this Mac's copy, content-named, exclusive
//!   devices/<device-uuid>/registry.dibs          self-assertion, rename(2)
//!   devices/<device-uuid>/retired.dibs           "Erase synced data" was chosen here, exclusive
//! ```
//!
//! **EVERY PATH HAS ONE WRITER, FOLDERS INCLUDED** (providers.md R15, the
//! orchestrator's ruling 5 of 2026-10-30). Everything a Mac writes is under its
//! own `devices/<device-uuid>/`; the one folder two Macs share is `devices/`,
//! made by the Mac that starts the Nest and never by one that joins
//! (`backend::local_folder::LocalFolder::as_joiner`). Shared `blobs/` and
//! `meta/devices/` folders, which every Mac created, were what a provider
//! duplicates when two Macs create one name before either sees the other's —
//! iCloud's `blobs 2`, Google Drive's two folders — hiding a Mac's objects from
//! a strict reader; a copy a provider makes now is said (`providers`). An image
//! is published by a Mac only while no other Mac's copy of it is in the folder,
//! so a clip copied on two Macs stores it twice only when each sent before it
//! saw the other's, once in each Mac's folder, and a reader takes either.
//!
//! **ONE FILE PER DEVICE for the registry, and the plural matters.** The
//! design originally put the device registry at one shared `meta/devices.json.dibs`
//! that every device rewrote. That was a P0: a shared key on a provider with no
//! conditional write is a *lost update*, not a conflict to resolve, and
//! `DIBS-M69:68` concedes that *"a `LocalFolder` provider gives us none"* to
//! stand on. The fix was to stop having a shared file. The registry is read as
//! the **union over single-author files** ([`devices::read_registry`]), so every
//! object in the Nest now has exactly one writer and `DIBS-M56` criterion 5's
//! census — *the number of prefixes at which two devices may write the same key
//! with different bytes* — is **0** rather than 1.
//!
//! Three further invariants that the rest of this module exists to keep:
//!
//! * **Every object is written by exactly one device, and a sealed segment is
//!   never rewritten.** Enforced as a guard, not a convention: [`publish`]
//!   refuses a key outside [`keys::writable_prefixes`] *before any byte reaches
//!   the backend* (`DIBS-M56` criterion 2), and publishes a sealed object by an
//!   EXCLUSIVE publish, which fails `EEXIST`, rather than `rename(2)`, which
//!   replaces silently (`DIBS-M58` criterion 6) — `renamex_np(RENAME_EXCL)` since
//!   0.4.0's providers work, not `link(2)`, or the next rung of
//!   `backend::local_folder::PublishMethod` where a volume lacks it.
//! * **The SQLite database is never synced.** Each Mac's clip rows are derived by
//!   applying the merged state (`apply`, through `store_history`); what is stored for
//!   sync is the LATTICE, in migration 10's `sync_*` tables (`persist`), sealed with
//!   a key derived from the Nest's secret. The engine never writes `clips` itself.
//! * **The device id is derived and stored nowhere.** See
//!   [`devices::derive_device_id`] — this is the other P0 and the comment there
//!   is the one worth reading.
//!
//! # PORTABILITY IS A PROPERTY OF THIS DIRECTORY
//!
//! The sync engine is the most portable component in Dibs: it is logic over
//! bytes and files, with no pasteboard, no AppKit, no Accessibility and no
//! window. **Nothing under `src/sync/` names a platform API or a
//! `#[cfg(target_os)]` but the one impure directory, `backend/`**, and that is
//! deliberate rather than incidental — it is what lets the whole engine be
//! tested in a Linux container, and it is what the product needs if it is ever
//! to run on Windows or Linux. `backend/local_folder.rs` names four system
//! calls per OS, macOS and Linux both (providers.md R9–R12): the exclusive
//! rename that publishes (`renamex_np` / `renameat2`), `statfs` and `pathconf`
//! for the volume, `O_NOFOLLOW`, and the File Provider ignore attribute.
//!
//! Three things are genuinely not portable, and all three are behind a trait
//! with a fake:
//!
//! | Seam | Trait | Fake | Real |
//! |---|---|---|---|
//! | the object store | [`backend::Nest`] | [`backend::fake::FakeNest`] | [`backend::local_folder::LocalFolder`] |
//! | the hardware id | [`HostIdentity`] | [`backend::fake::FakeHostIdentity`] | **not in this module** — see below |
//! | the secret store | [`SyncSecrets`] | [`backend::fake::MemorySyncSecrets`] | **not in this module** — see below |
//!
//! The brief for this wave said two things are not portable. There are three,
//! and the third — the hardware id — is the least portable thing in the whole
//! design: `DIBS-M69:229` reads it from `ioreg -rd1 -c IOPlatformExpertDevice`,
//! a macOS subprocess with no `std` analogue, where Windows has `MachineGuid`
//! or `Win32_ComputerSystemProduct.UUID` and Linux has `/etc/machine-id` or
//! DMI. `DIBS-M69:231` wants it as one additive method on the platform trait in
//! `src/platform/mod.rs`. That file is orchestrator-owned, so the trait is
//! declared here and the macOS implementation is **requested rather than
//! written** — see the handback. The same is true of [`SyncSecrets`]: the real
//! implementation belongs with `crate::secrets`, whose `keyring` dependency is
//! selected with `features = ["apple-native"]` in an orchestrator-owned
//! `Cargo.toml`, so a Windows or Linux build links no credential store at all.
//! That one line, not the API, is the cross-platform defect in the secret half.
//!
//! # WHAT S2 AND S3 ADDED, AND WHERE IT LIVES
//!
//! | Concern | Module |
//! |---|---|
//! | one shared secret, authenticated encryption, recovery code | [`crypto`] |
//! | record payloads: bytes to [`merge::Record`] and back | [`codec`] |
//! | the lattice, the outbox, the counter and the resume points at rest, encrypted | [`persist`] |
//! | what this Mac may publish: secret clips never leave it | [`local`] |
//! | the pull, the publish, iCloud placeholders, the give-up policy, the status | [`engine`] |
//! | what sync carries: the settings that never sync, the ignored-apps pair, file references | [`local`] |
//! | clips made from other clips, and what they inherit | [`derived`] |
//! | what this Mac keeps of a clip every Mac deleted: stamps, no text | [`prune`] |
//!
//! # WHAT IS STILL NOT HERE
//!
//! No group rule (boards and snippets arrive as items — [`merge::ItemKey`] — so they need a
//! collection name, not a record kind). No tombstone pruning (deferred by the ruling of
//! 2026-10-28; [`prune`] empties what a tombstone covers, and keeps the tombstone). No Keychain
//! call — the trait is [`SyncSecrets`] and its macOS half is a proposed edit outside this
//! directory — and no pasteboard read.
//!
//! **No segment compaction, and that is a decision (stream S3, 2026-10-29), not an omission.** The
//! ruling allowed it "only if it's cheap and provably safe", and it is neither yet. Rewriting this
//! Mac's logs as a snapshot without what an erase covered, and deleting the logs, needs three things
//! this design does not have:
//!
//! * **An order the folder keeps.** iCloud Drive does not deliver a new file before a deletion, so a
//!   Mac — above all one joining for the first time — can see the logs gone before the snapshot has
//!   arrived, and read neither. If the dropped records' tombstone sat in those logs, erased clips that
//!   another Mac's log still names come back on that Mac until the snapshot lands. Closing it needs
//!   the snapshot acknowledged by every registered Mac before a log is removed — a per-object
//!   read receipt the registry (a wall-clock `last_read_at`) cannot be.
//! * **A horizon.** A record may be dropped only when everything it could change is dominated by a
//!   tombstone every future reader will see; that tombstone may be in another Mac's log, which that
//!   Mac may retire on its own. `DIBS-M64`'s horizon is that rule, and it is not designed.
//! * **Blob reference counts across Macs.** A blob this Mac published may not have reached the other
//!   Macs yet; deleting it on a local judgement starves them.
//!
//! So the encrypted copies stay in the folder until "Erase synced data", and the Erase sheet says
//! so (`src/surfaces/sync/syncText.ts`'s `eraseSyncText`). What this Mac keeps LOCALLY of an erased
//! clip is pruned — that half is cheap and is proved ([`prune`]).

pub mod apply;
pub mod backend;
pub mod codec;
pub mod commands;
pub mod crypto;
pub mod derived;
pub mod devices;
pub mod engine;
pub mod intake;
pub mod keys;
pub mod local;
pub mod merge;
pub mod persist;
pub mod prune;
pub mod providers;
pub mod publish;
pub mod record;
pub mod service;
pub mod store_history;

use std::fmt;

use thiserror::Error;

/// A device's identity *as it appears in a Nest key* — the 36-character,
/// lowercase, hyphenated UUID form.
///
/// # Why a third name for the same idea
///
/// Three types in this module mean "which device", and they are different
/// things rather than a duplication to be cleaned up:
///
/// * [`record::DeviceId`] is `[u8; 16]` — the raw bytes the segment header
///   carries, because a 36-character string in a fixed-width binary header
///   would cost 20 bytes per segment for nothing.
/// * [`merge::DeviceId`] is a `String` — the merge compares device ids to break
///   a tie between two equal field stamps (`DIBS-M65` criterion 4) and needs
///   only that an id be stable and comparable.
/// * `DeviceUuid` is the *key* form: it goes into a path.
///
/// **The two orderings agree, and that is load-bearing rather than
/// incidental.** `DIBS-M65` criterion 4's tie-break is decided by comparing
/// device ids, and the two Macs must agree on who wins. Lowercase hex with
/// hyphens at fixed positions is a monotone encoding of the underlying bytes:
/// byte-order and string-order are the same order. If either side ever switched
/// to uppercase hex, or to Base64, or to a form without fixed-position
/// separators, two Macs would start disagreeing about who won a tie — silently,
/// on a field the user cannot see. [`DeviceUuid::parse`] rejects uppercase for
/// exactly this reason, and
/// `a_device_uuid_orders_the_same_way_as_its_bytes_which_the_tie_break_needs`
/// asserts the equivalence rather than trusting it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceUuid(String);

impl DeviceUuid {
    /// Parse a canonical device uuid.
    ///
    /// Rejects anything that is not exactly 36 characters of lowercase hex with
    /// hyphens at offsets 8, 13, 18 and 23. **The lowercase rule is not
    /// cosmetic.** Design §16.3 rules every name emitted into the Nest
    /// lowercase, and the reason is a filesystem property a container gets
    /// backwards: on a case-insensitive volume such as APFS, two names
    /// differing only in case are *one object*, and the first write's bytes are
    /// gone with no error — while on a case-sensitive CI filesystem they are
    /// two objects and nothing ever fails. A mixed-case uuid reaching a key is
    /// therefore a bug that cannot be caught in the place it is cheapest to
    /// catch, so it is refused at the type.
    pub fn parse(raw: &str) -> Result<Self, SyncError> {
        let bytes = raw.as_bytes();
        if bytes.len() != 36 {
            return Err(SyncError::MalformedDeviceUuid {
                got: raw.to_string(),
                why: "a device uuid is 36 characters",
            });
        }
        for (i, b) in bytes.iter().enumerate() {
            let ok = match i {
                8 | 13 | 18 | 23 => *b == b'-',
                _ => b.is_ascii_digit() || (b'a'..=b'f').contains(b),
            };
            if !ok {
                return Err(SyncError::MalformedDeviceUuid {
                    got: raw.to_string(),
                    why: if b.is_ascii_uppercase() {
                        "a device uuid is lowercase; an uppercase name collides \
                         with its own lowercase twin on a case-insensitive volume"
                    } else {
                        "a device uuid is lowercase hex with hyphens at 8, 13, 18 and 23"
                    },
                });
            }
        }
        Ok(Self(raw.to_string()))
    }

    /// The canonical string. This is what goes into a key.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The 16 raw bytes, for [`record::DeviceId`] and the segment header.
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        let mut nibbles = self.0.bytes().filter(|b| *b != b'-');
        for byte in out.iter_mut() {
            // Neither `unwrap_or` can be reached: `parse` has already
            // established exactly 32 hex digits. They are `unwrap_or` rather
            // than `expect` so that loosening `parse` one day produces a wrong
            // byte rather than a panic in a sync loop.
            let hi = nibbles.next().map(hex_value).unwrap_or(0);
            let lo = nibbles.next().map(hex_value).unwrap_or(0);
            *byte = (hi << 4) | lo;
        }
        out
    }

    /// Render 16 raw bytes as a canonical device uuid.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        let h = hex::encode(bytes);
        Self(format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        ))
    }

    /// The form [`merge`] compares. Separate method rather than a `Deref` so
    /// the conversion is visible at every call site.
    pub fn as_merge_id(&self) -> merge::DeviceId {
        self.0.clone()
    }

    /// The form [`record`] frames.
    pub fn as_record_id(&self) -> record::DeviceId {
        record::DeviceId(self.to_bytes())
    }
}

fn hex_value(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => 0,
    }
}

impl fmt::Display for DeviceUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A device uuid is public, so it prints in full. Contrast
/// [`crypto::NestKey`], which does not.
impl fmt::Debug for DeviceUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceUuid({})", self.0)
    }
}

/// Where this machine's hardware fingerprint comes from.
///
/// One method, because the thing behind it is one subprocess on macOS, one
/// registry read on Windows and one file read on Linux, and nothing in this
/// module should know which.
///
/// # `hardware_id()` returning an error must FAIL, never fall back
///
/// `DIBS-M69:236` states this and it is a correctness property rather than an
/// error-handling preference. A device that silently invents a random id on a
/// failed read abandons its own log prefix: it publishes `log-000000.dibs` into
/// a fresh `devices/<new-uuid>/`, and does it again on the next launch, so the
/// Nest fills with one-segment ghost devices while the user's real history sits
/// in a prefix nothing claims. The honest outcome is `DIBS-M72`'s
/// `DeviceIdentityConflict`, which lists *"this device's own hardware id is
/// unreadable"* among its causes — not a new device.
///
/// There is deliberately **no default implementation**. A default would be the
/// fallback this doc comment forbids.
pub trait HostIdentity: Send + Sync {
    /// A stable fingerprint of this physical machine.
    ///
    /// The value is never shown to a user and never written into the Nest in
    /// clear: it is one of two inputs to [`devices::derive_device_id`], whose
    /// digest is what the folder sees.
    fn hardware_id(&self) -> Result<String, SyncError>;

    /// Which user account on the machine this is: two accounts on one Mac are two devices, each
    /// with its own folder in the Nest and its own registry entry (the final hunt's item 6). Never
    /// shown, never written in clear: it goes into [`devices::derive_device_id_for`]'s keyed digest
    /// with the hardware id. Empty where there is no notion of one.
    fn account_id(&self) -> String {
        String::new()
    }
}

/// The Keychain service the Nest's secret is saved under: the bundle id's, as the API keys' is
/// (`secrets::SERVICE`), with `.sync`. Here rather than beside the Keychain calls because the
/// words Dibs shows when the Keychain refuses the key name it too (`service::keychain_refused`),
/// and the first launch of 0.5.1 moves the key here from its old name (`bridge_0_5_0::OLD_KEYCHAIN`).
pub const KEYCHAIN_SERVICE: &str = "com.ataiva.dibs.sync";

/// Where the Nest's secret lives.
///
/// The real implementation is the macOS Keychain, outside this directory (it needs Security.framework
/// and the architecture test keeps native imports in `platform/macos/`). It tries a SYNCHRONIZABLE
/// iCloud Keychain item first — which reaches the user's other Macs with no typing — and falls back
/// to a login-keychain item on this Mac, telling the caller which one it got: a self-signed build
/// has no `keychain-access-groups` entitlement, and without one the data-protection keychain refuses
/// a synchronizable item (`errSecMissingEntitlement`, -34018). The recovery code covers the rest.
///
/// Stored as the recovery code's text, so the one string a person might ever read out of Keychain
/// Access is the one they would type.
pub trait SyncSecrets: Send + Sync {
    /// The stored secret, or `None` if sync has never been turned on here.
    fn load_key(&self) -> Result<Option<crypto::NestKey>, SyncError>;
    /// Store the secret, replacing any existing one, and say where it went.
    fn store_key(&self, key: &crypto::NestKey) -> Result<KeyStorage, SyncError>;
    /// Forget the secret: leaving the Nest.
    fn delete_key(&self) -> Result<(), SyncError>;
}

/// Where [`SyncSecrets::store_key`] put the secret, which decides what Settings › Sync tells the
/// user to do on their next Mac.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStorage {
    /// A synchronizable iCloud Keychain item: the user's other Macs receive it on their own.
    ICloudKeychain,
    /// This Mac only: the other Macs need the recovery code typed.
    ThisMac,
}

/// Everything this module can refuse to do.
///
/// Flat rather than nested-per-submodule, because the thing a caller does with
/// one of these is put it on a status surface, and `DIBS-M72`'s ten-variant
/// `SyncStatus` is the vocabulary for that — not this enum.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SyncError {
    #[error("{got:?} is not a device uuid: {why}")]
    MalformedDeviceUuid { got: String, why: &'static str },

    #[error("segment counter {got} is above the ceiling of {ceiling}")]
    SegmentCounterTooLarge { got: u32, ceiling: u32 },

    #[error("{got:?} is not a usable blob name: {why}")]
    MalformedBlobName { got: String, why: &'static str },

    /// `DIBS-M56` criterion 2: a write outside this device's own prefixes,
    /// refused before any byte reaches the backend.
    #[error("this device may not write {key:?}: {why}")]
    NotOurKey { key: String, why: &'static str },

    /// `DIBS-M72`'s tenth variant. A sealed key under this device's own prefix
    /// holding bytes this device did not write means two devices believe they
    /// own one uuid.
    #[error("device identity conflict at {key:?}: it already holds different bytes")]
    DeviceIdentityConflict { key: String },

    /// Two different plaintexts under one content-derived name. Reachable since the Nest is sealed
    /// with a shared secret: `publish` opens the existing blob and compares plaintexts, and only a
    /// writer putting the wrong bytes under a name derived from other content gets here.
    #[error("blob collision at {key:?}: the name is content-derived and the content differs")]
    BlobCollision { key: String },

    /// `DIBS-M71` criterion 2. Carries which of the five reasons it is.
    #[error("“{path}” can't be the sync folder: {reason}")]
    UnusableNestFolder {
        path: String,
        reason: NestFolderReason,
    },

    /// `DIBS-M69` criterion 4: one unreadable registry file is not an empty
    /// registry. Names the path.
    #[error("the device registry file {key:?} could not be read: {why}")]
    UnreadableRegistryEntry { key: String, why: String },

    #[error("the hardware id could not be read: {0}")]
    HardwareIdUnreadable(String),

    #[error("the Nest could not be reached: {0}")]
    Backend(#[from] backend::NestError),

    #[error("the secret store could not be reached: {0}")]
    SecretStore(String),

    /// Sealing or opening failed. The sentence is `CryptoError`'s, and carries no key material.
    #[error("{0}")]
    Crypto(crypto::CryptoError),
}

/// Which of `DIBS-M71` criterion 2's five rejections this is.
///
/// A named reason rather than one sentence, because criterion 2's second clause
/// requires each rejection to say **which** of the five it is, and because the
/// last two are the ones a builder omits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NestFolderReason {
    /// The empty string.
    Empty,
    /// Nothing is there.
    Missing,
    /// Something is there and it is not a directory.
    NotADirectory,
    /// Inside the app's own support directory — a folder a reinstall deletes.
    InsideAppSupport,
    /// The directory holding `settings.json` — a replicating folder writing
    /// into the file the settings store renames into place.
    HoldsSettingsJson,
    /// There but not writable. Not one of criterion 2's five; criterion 2's
    /// accept clause says *"an existing **writable** directory"*, so the
    /// negation needs a name.
    NotWritable,
}

impl fmt::Display for NestFolderReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "no folder was chosen",
            Self::Missing => "that folder does not exist",
            Self::NotADirectory => "that path is a file, not a folder",
            Self::InsideAppSupport => {
                "that folder is inside Dibs's own support directory, which a reinstall deletes"
            }
            Self::HoldsSettingsJson => {
                "that folder holds Dibs's settings.json, so syncing it would overwrite \
                 Dibs's own configuration"
            }
            Self::NotWritable => "that folder is not writable",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_uuid_round_trips_through_its_bytes() {
        let raw = "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d";
        let uuid = DeviceUuid::parse(raw).expect("canonical uuid");
        assert_eq!(uuid.as_str(), raw);
        assert_eq!(DeviceUuid::from_bytes(uuid.to_bytes()).as_str(), raw);
        assert_eq!(uuid.as_record_id().0, uuid.to_bytes());
        assert_eq!(uuid.as_merge_id(), raw);
    }

    #[test]
    fn an_uppercase_device_uuid_is_refused_and_the_reason_names_the_collision() {
        let err = DeviceUuid::parse("3F2B1C0D-4E5F-8A7B-9C8D-0E1F2A3B4C5D")
            .expect_err("uppercase must be refused");
        let SyncError::MalformedDeviceUuid { why, .. } = err else {
            panic!("expected MalformedDeviceUuid, got {err:?}");
        };
        // The reason has to mention the case-insensitive volume, because that
        // is the whole argument: the failure this refusal prevents is silent.
        assert!(
            why.contains("case-insensitive"),
            "the rejection must say why lowercase matters, got {why:?}"
        );
    }

    #[test]
    fn a_malformed_device_uuid_is_refused_whatever_is_wrong_with_it() {
        for bad in [
            "",
            "3f2b1c0d4e5f8a7b9c8d0e1f2a3b4c5d",          // no hyphens
            "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5",       // short
            "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5dd",     // long
            "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5g",      // not hex
            "3f2b1c0d_4e5f_8a7b_9c8d_0e1f2a3b4c5d",      // wrong separator
            "../../etc/passwd--------------------",      // a path, at the right length
        ] {
            assert!(
                DeviceUuid::parse(bad).is_err(),
                "{bad:?} must not parse as a device uuid"
            );
        }
        // Positive control: the refusals above are not refusing everything.
        assert!(DeviceUuid::parse("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d").is_ok());
    }

    #[test]
    fn a_device_uuid_orders_the_same_way_as_its_bytes_which_the_tie_break_needs() {
        // DIBS-M65 criterion 4 breaks an equal field stamp on the device id, and
        // the merge compares the string form while the segment header carries
        // the byte form. If those two orderings ever disagreed, two Macs would
        // resolve the same tie differently — on a field the user cannot see.
        let mut pairs = Vec::new();
        for seed in 0u8..64 {
            let mut bytes = [0u8; 16];
            for (i, b) in bytes.iter_mut().enumerate() {
                // A spread that exercises the 0x0f/0x10 and 0x7f/0x80
                // boundaries, where a signed or a non-monotone encoding breaks.
                *b = seed.wrapping_mul(37).wrapping_add((i as u8).wrapping_mul(53));
            }
            pairs.push(DeviceUuid::from_bytes(bytes));
        }
        for a in &pairs {
            for b in &pairs {
                assert_eq!(
                    a.as_str().cmp(b.as_str()),
                    a.to_bytes().cmp(&b.to_bytes()),
                    "string order and byte order disagree for {a} vs {b}"
                );
            }
        }
        // Positive control: the comparison above can fail. If every pair were
        // equal the assertion would be vacuous.
        assert!(
            pairs.iter().any(|a| pairs.iter().any(|b| a != b)),
            "the fixture must contain distinct uuids or the loop proves nothing"
        );
    }

    #[test]
    fn a_device_uuid_prints_in_full_because_it_is_public() {
        let uuid = DeviceUuid::parse("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d").expect("canonical");
        assert!(format!("{uuid:?}").contains("3f2b1c0d"));
        assert_eq!(format!("{uuid}"), "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d");
    }

    #[test]
    fn every_nest_folder_reason_says_something_a_user_could_act_on() {
        // DIBS-M71 criterion 4's third clause forbids offering "turn the Nest
        // off" as the remedy for a bad folder: that is the feature being
        // abandoned under another name, and it is a defect class this project
        // has already paid for. The reasons are the sentences a surface will
        // render, so the refusal is asserted here where the strings live.
        for reason in [
            NestFolderReason::Empty,
            NestFolderReason::Missing,
            NestFolderReason::NotADirectory,
            NestFolderReason::InsideAppSupport,
            NestFolderReason::HoldsSettingsJson,
            NestFolderReason::NotWritable,
        ] {
            let sentence = reason.to_string();
            assert!(!sentence.is_empty(), "{reason:?} has no sentence");
            let lower = sentence.to_lowercase();
            for forbidden in ["turn off", "turn sync off", "disable"] {
                assert!(
                    !lower.contains(forbidden),
                    "{reason:?} offers {forbidden:?} as a remedy: {sentence:?}"
                );
            }
        }
    }
}
