//! Who is in this Nest: the derived device id, and the registry read as a
//! union over single-author files.
//!
//! Pure. Every function here is a function of its arguments; the one impure
//! input — this machine's hardware fingerprint — arrives as a `&str` that the
//! caller got from [`super::HostIdentity`].
//!
//! # THE DEVICE ID IS DERIVED AND STORED NOWHERE, and this is a P0 fix
//!
//! The design originally proposed *"a UUID v7, generated once on join"*. The
//! word that makes it a defect is **generated once**: generated once means
//! persisted, and persisted means `settings.json` or something beside it.
//! `SettingsStore::persist` writes that file into `app_config_dir()`, beside
//! `dibs.db` — **one directory that Migration Assistant, a Time Machine
//! restore, a cloned APFS volume and a hand-copied Application Support folder
//! all carry verbatim.**
//!
//! Two physical Macs would then own `devices/<same-uuid>/`. Both allocate
//! `log-NNNNNN` from their own local counter. Both publish `log-000043.dibs` to
//! one key — and under a `rename(2)` publish the second one **destroys a sealed
//! segment holding real history**, which is the one object class this design
//! guarantees is immutable. The user sees a month of their clipboard
//! disappear, with no error, caused by restoring a backup.
//!
//! The Keychain is the obvious alternative and does not work:
//! `~/Library/Keychains/login.keychain-db` is *inside the user's home folder*,
//! which is exactly what Migration Assistant carries, so a Keychain-held
//! device id clones as readily as `settings.json` and prevents nothing. A
//! marker file in the Nest claiming `devices/<uuid>/` on first write fails the
//! same way, because the Nest folder is itself restorable and copyable.
//! `DIBS-M68` is right to hold the **user** identity in the Keychain — that
//! identity *should* travel, and has a recovery phrase as its backstop. The
//! device id has the opposite requirement in the same store, and naming that
//! opposition is the point.
//!
//! So: [`derive_device_id`], an HMAC of the hardware id under a key derived from the Nest's
//! SECRET (`crypto::NestKey::device_tag`), recomputed at every launch and written nowhere. A
//! restore onto new hardware yields a different id, so the collision cannot happen. A reinstall
//! on the *same* Mac yields the **same** id, so the device rejoins its own prefix instead of
//! orphaning it and leaving a dead registry entry behind. Keying it by the secret means the folder
//! does not carry a bare hardware fingerprint, which matters for a Nest inside a family iCloud
//! Drive — and that joining a different Nest is a different device, which it should be.
//!
//! **It was a digest of the hardware id and the key's PUBLIC id until 2026-10-29** (the security
//! review's item #11), and the comment above said the same thing about it — wrongly: the key id is
//! in every object's header, so anyone holding the folder and a candidate hardware UUID (an MDM
//! inventory, an analytics feed) could compute which directory was which Mac. Only a holder of the
//! secret can now.
//!
//! The v7-ordering justification was withdrawn rather than reworded, and it is
//! worth knowing why it cost nothing: a digest carries no timestamp and no
//! ordering, nothing in this design depends on device ids being sortable, and
//! `DIBS-M65` criterion 4's tie-break needs only that an id be *stable and
//! comparable* — which a digest is.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::crypto::NestKey;
use super::{DeviceUuid, SyncError};

/// A UUID-shaped digest of this machine and this identity.
///
/// Deterministic: the same two inputs always give the same id, which is
/// required rather than merely convenient, because the id is recomputed at
/// every launch and a device that changed its own id would abandon its log
/// prefix.
///
/// The output is a syntactically valid UUID — version 8 ("custom", RFC 9562)
/// and the RFC 4122 variant — because `DIBS-M69` criterion 1 asserts that the
/// registry entry's `device_id` *parses as a UUID*, and because a value that
/// looks like a uuid but is not one is the kind of thing a later tool rejects
/// at the worst moment. Version 8 is the honest choice: it is the version
/// reserved for exactly this, a uuid whose bits are vendor-defined rather than
/// random or time-based.
///
/// Six of the 128 bits are spent on the version and variant nibbles, leaving
/// 122 bits of the HMAC. At that width a collision between two of a user's Macs
/// is not a thing that happens.
pub fn derive_device_id(hardware_id: &str, key: &NestKey) -> DeviceUuid {
    uuid_of(&key.device_tag(hardware_id))
}

/// The UUID a device tag names.
fn uuid_of(tag: &[u8; 32]) -> DeviceUuid {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&tag[..16]);
    // Version 8, variant RFC 4122.
    bytes[6] = (bytes[6] & 0x0F) | 0x80;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    DeviceUuid::from_bytes(bytes)
}

/// [`derive_device_id`] of this machine AND this user account (the final hunt's item 6): two
/// accounts on one Mac — the owner's spare account in the two-Mac test plan, a family Mac — are two
/// devices, each with its own `devices/<uuid>/` and registry entry, where with the hardware id alone
/// they were one, and each said the other was "writing as this Mac". The same keyed digest, each
/// input length-prefixed (`NestKey::device_tag_for`) — never joined by a character, which an input
/// could hold (`the_derivation_cannot_be_confused_by_moving_the_boundary_between_its_inputs`). An
/// empty `account` is the machine's id alone.
pub fn derive_device_id_for(hardware_id: &str, account: &str, key: &NestKey) -> DeviceUuid {
    if account.is_empty() {
        return derive_device_id(hardware_id, key);
    }
    uuid_of(&key.device_tag_for(hardware_id, account))
}

/// What a device says it has published: its HIGH-WATER MARK, in its registry entry and sealed with
/// the Nest's secret (review item #3, 2026-10-29).
///
/// Before it, a reader read whatever was listed. Deleting a device's newest segment — its hide of a
/// clip, its delete, its erase — or cutting it short needed no secret, and every other Mac carried
/// on as if it had never been written; "Synced", over a hide that never arrived. Now each Mac counts
/// the segments it published and chains them, and a reader that has seen a count expects every
/// segment in it: one that is missing is said (`engine::Problem::Damaged`), and while it is missing
/// the clips only that Mac copied wait, as they do for a segment iCloud has not downloaded yet.
///
/// The registry file is the one object in the Nest a device replaces, so an older copy of it can
/// be put back. A reader keeps the highest head it has seen, by [`Head::rank`], and an older one
/// lowers nothing it expects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    /// The device's Lamport counter when it published this entry. Never lower in a later one: it
    /// is what orders two copies of the file, and what a Mac rejoining over a fresh database stamps
    /// above (review item #7).
    pub lamport: u64,
    /// The first of its log segments the folder still holds: 0, or past the ones it removed when
    /// it left the Nest.
    pub from: u32,
    /// The chain value before segment `from`, as lowercase hex (empty for the start of a chain).
    pub base: String,
    /// How many log segments it has published from `from`: `from + count - 1` is the newest.
    pub count: u32,
    /// The chain through its newest segment (`crypto::NestKey::chain_step`), as lowercase hex.
    pub chain: String,
    /// It has left this Nest: its segments were removed on purpose, and this entry is kept so that
    /// it never re-uses a number another Mac read (review item #7).
    #[serde(default)]
    pub left: bool,
}

impl Head {
    /// One past its newest segment.
    pub fn end(&self) -> u32 {
        self.from.saturating_add(self.count)
    }

    /// Which of two copies of one device's entry is the later: the counter first, then how far it
    /// got, then where its range starts (a Mac that left starts past everything it had).
    pub fn rank(&self) -> (u64, u32, u32) {
        (self.lamport, self.end(), self.from)
    }
}

/// A chain value from its hex form; the empty string, and anything that is not 32 bytes of hex,
/// is the start of a chain.
pub fn chain_bytes(hex_value: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    if let Ok(bytes) = hex::decode(hex_value) {
        if bytes.len() == 32 {
            out.copy_from_slice(&bytes);
        }
    }
    out
}

/// What a device TELLS the other Macs of its Nest beyond what it is (the 0.4.0 integration): sealed
/// with the Nest's secret, as its whole entry is, so only one of the owner's Macs can say any of it,
/// and each Mac's list is its own, so no two Macs write one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tells {
    /// Key ids, as hex, of the synced copies this Mac has SET ASIDE (`engine::Config::set_aside_keys`):
    /// retired, or chosen to sync beside. A Mac that joins this Nest later — which never held the
    /// old key and whose `sync-nests.json` names nothing — sets them aside too, so a lost Mac that
    /// goes on writing under a retired key, or the copy "Start a new synced copy here" started
    /// beside, is never "a different sync key" there. At most [`MAX_TOLD`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<String>,
    /// Macs whose files had all gone from the folder, with no statement and no word that they left,
    /// that this Mac's user confirmed were theirs and are gone ("Forget that Mac",
    /// `engine::Engine::forget_mac`): each at the head this Mac last saw of it. A Mac that reads it
    /// stops waiting for that Mac's files, as for one that left — while it has no file in the
    /// folder, whatever head of it the reader saw. Once it has one again it came back, and is
    /// followed again, and that forget is spent ([`Forgotten`]). At most [`MAX_TOLD`].
    ///
    /// Here, and not as a record in this Mac's log (which `revoked_at` below would have been): the
    /// stop it ends lets no round stamp or publish a segment, and this is the one thing it must.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forgotten: Vec<Forgotten>,
    /// Blob names this Mac GAVE UP ON — cut short, damaged, unreadable — so that whichever Mac holds
    /// the flavour sends it again (`engine::Engine::round`, step 6b): "the Mac that made it can send
    /// it again" made true. At most [`MAX_TOLD`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given_up: Vec<String>,
}

/// One Mac forgotten ([`Tells::forgotten`]): its id, the rank of the last head of it the Mac that
/// forgot it had seen, and which of that Mac's forgets it is (`n`, counted per forgetting Mac).
///
/// A reader honours it only while the forgotten Mac has NO FILE in the folder (the final hunt's
/// D1, D3): a Mac that is there is plainly not gone, whatever a forget says — so a key holder
/// cannot turn off what a reader expects of a Mac that is here by telling a forget at a rank no
/// head reaches. And a forget a reader has seen while that Mac was there again is spent: it never
/// stands for a later disappearance. `n` is what tells a second forget from the first, at the same
/// rank, of a Mac that came back without publishing anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forgotten {
    pub device_id: String,
    pub rank: (u64, u32, u32),
    #[serde(default)]
    pub n: u32,
}

/// The most of any one list in [`Tells`] a Mac writes: an entry stays a few kilobytes at most
/// (`keys::META_MAX_PLAINTEXT` is the ceiling a reader reads).
pub const MAX_TOLD: usize = 32;

/// One device's self-assertion: what it says about itself, and what it [`Tells`] the others.
///
/// **Exactly eight fields.** `DIBS-M69`'s table had an X25519 `public_key` and an Ed25519
/// `signing_key` here; both went with `age`, because the Nest is now sealed with one shared secret
/// (`sync/crypto.rs`) and no device has a key pair of its own to publish. `app_version` and
/// `format` took their places, `head` ([`Head`]) came in with the 0.4.0 security review, and
/// `tells` ([`Tells`]) with its integration. Two
/// fields that a reader might expect are deliberately absent, and both absences are load-bearing:
///
/// * `last_wrote_at` was **dropped**: it is derivable from the last record of
///   that device's newest segment, so storing it is a second source of truth
///   that drifts.
/// * `revoked_at` was **dropped**, and this is the more interesting one. It
///   cannot live in the revoked device's own file — that is the one write a
///   stolen laptop would most want to undo. Revocation is a record in the
///   **revoking** device's log.
///
/// No field names a permission, a role, a scope grant or a second user
/// (`DIBS-M69` criterion 6). This is a list of a user's own machines, not an
/// access-control system; a Nest has exactly one human in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// The derived id. Must equal the filename this entry was read from.
    pub device_id: String,
    /// The user's own words, editable, defaulting to the machine's name. The
    /// *default* is a convenience; the stored value is theirs, because the list
    /// exists to be read by them.
    pub name: String,
    /// The app version this device last ran, as it reports it — so the devices list can say
    /// which Mac is behind, and a newer Mac can tell an older one is still in the Nest.
    pub app_version: String,
    /// The newest Nest format this device writes. A reader that meets a higher number knows a
    /// device from the future is present before it meets one of its segments.
    pub format: u16,
    /// When this device joined, in its own words.
    pub joined_at: String,
    /// When this device last read the Nest, in its own words. A fact a status
    /// surface can turn into a sentence.
    pub last_read_at: String,
    /// What it has published, so a reader can tell a segment deleted from one never written.
    #[serde(default)]
    pub head: Head,
    /// What it tells the other Macs of this Nest ([`Tells`]).
    #[serde(default)]
    pub tells: Tells,
}

/// The result of reading every Mac's `devices/<uuid>/registry.dibs`.
///
/// Two fields rather than a `Result`, because `DIBS-M69` criterion 4 requires
/// **both** halves at once: an error naming the one unreadable file, *and* the
/// other devices still registered. A reader that treated an unreadable
/// registry as *no devices are registered* would have invented a mass
/// revocation out of a truncated file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryRead {
    /// Every device whose file was readable, keyed on its id.
    pub devices: BTreeMap<DeviceUuid, DeviceEntry>,
    /// One error per unreadable file, each naming its key.
    pub unreadable: Vec<SyncError>,
}

impl RegistryRead {
    /// How many devices are registered.
    pub fn len(&self) -> usize {
        self.devices.len()
    }

    /// Whether the registry named no devices at all.
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }
}

/// Read the registry as a **union over single-author files**.
///
/// Takes already-decrypted plaintexts, which is what keeps this function pure:
/// the listing and the decryption happen above, in the caller. There is no
/// merge of conflicting values and there does not need to be, because each file
/// has exactly one author — so the registry is a real join where under a shared
/// file it was a lost update.
///
/// Two ways one file can be bad, both of which degrade exactly that file:
///
/// * its plaintext is not valid JSON;
/// * its `device_id` does not match the filename it was found under — the
///   **misplacement check** that a shared file could not express, and the
///   detection half of two Macs believing they own one uuid. (A file that did
///   not open under the Nest's secret never reaches this function: the caller
///   reports it as damage, which is where a forgery now lands.)
///
/// Idempotent and order-independent: the same file presented twice, or the
/// files presented in any order, give the same registry. `DIBS-M69` criterion 3
/// asserts both.
pub fn read_registry(files: &[(String, Vec<u8>)]) -> RegistryRead {
    let mut out = RegistryRead::default();

    for (key, plaintext) in files {
        let Some(super::keys::Shape::Registry { device }) = super::keys::recognise(key) else {
            // Not a registry file. DIBS-M56 criterion 7: ignored, with no error
            // and no change to the read.
            continue;
        };

        let entry: DeviceEntry = match serde_json::from_slice(plaintext) {
            Ok(entry) => entry,
            Err(e) => {
                out.unreadable.push(SyncError::UnreadableRegistryEntry {
                    key: key.clone(),
                    why: e.to_string(),
                });
                continue;
            }
        };

        if entry.device_id != device.as_str() {
            out.unreadable.push(SyncError::UnreadableRegistryEntry {
                key: key.clone(),
                why: format!(
                    "it describes device {} but was found under {}",
                    entry.device_id, device
                ),
            });
            continue;
        }

        out.devices.insert(device, entry);
    }

    out
}

/// Encode this device's own self-assertion for publication.
pub fn encode_entry(entry: &DeviceEntry) -> Result<Vec<u8>, SyncError> {
    serde_json::to_vec(entry).map_err(|e| SyncError::UnreadableRegistryEntry {
        key: entry.device_id.clone(),
        why: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HW_A: &str = "564D0A12-3456-5678-9ABC-DEF012345678";
    const HW_B: &str = "7E1C5F90-1111-2222-3333-444455556666";

    /// Two Nests' secrets, one each for the whole run.
    fn nest(which: usize) -> &'static NestKey {
        static KEYS: std::sync::OnceLock<[NestKey; 2]> = std::sync::OnceLock::new();
        &KEYS.get_or_init(|| [NestKey::generate().expect("random"), NestKey::generate().expect("random")])[which]
    }

    fn entry(device: &DeviceUuid) -> DeviceEntry {
        DeviceEntry {
            device_id: device.to_string(),
            name: "Studio".to_string(),
            app_version: "0.4.0".to_string(),
            format: 1,
            joined_at: "2026-10-08T09:00:00.000Z".to_string(),
            last_read_at: "2026-10-08T09:30:00.000Z".to_string(),
            head: Head::default(),
            tells: Tells::default(),
        }
    }

    fn file(device: &DeviceUuid, entry: &DeviceEntry) -> (String, Vec<u8>) {
        (
            super::super::keys::registry_key(device),
            encode_entry(entry).expect("fixture encodes"),
        )
    }

    /// THE MIGRATION ASSISTANT P0.
    ///
    /// This is the whole reason the device id is derived rather than stored, so
    /// it is asserted directly rather than inferred from the derivation's
    /// shape. A cloned Application Support directory carries `settings.json`
    /// and `dibs.db` verbatim; a cloned home folder carries the Keychain
    /// verbatim too. So the test gives the restored Mac **everything that
    /// clones** — the same sync identity, down to the byte — and changes only
    /// the one thing a clone cannot carry, the hardware.
    /// The final hunt's item 6: two user accounts on one Mac are two devices; one account is the
    /// same device every time; and no account at all is the machine alone.
    #[test]
    fn two_accounts_on_one_mac_are_two_devices() {
        let key = nest(0);
        let one = derive_device_id_for(HW_A, "uid=501:home=aa", key);
        let two = derive_device_id_for(HW_A, "uid=502:home=bb", key);
        assert_ne!(one, two, "two accounts on one Mac share a device id");
        assert_eq!(one, derive_device_id_for(HW_A, "uid=501:home=aa", key), "an account's id moved");
        assert_eq!(derive_device_id_for(HW_A, "", key), derive_device_id(HW_A, key));
        assert_ne!(derive_device_id_for(HW_A, "uid=501:home=aa", key), derive_device_id_for(HW_B, "uid=501:home=aa", key));
    }

    /// Restored for the release gate (0.3.0 had it; 4aac4d44 removed it when the derivation became
    /// keyed), over the derivation as it is now: the machine's id AND the account's (#10). Moving
    /// the boundary between the two inputs never makes two pairs one — not by sliding a character
    /// across, not by emptying one side into the other, and not with a separator, a NUL included,
    /// inside either: each input is length-prefixed under the HMAC, never joined by a character.
    #[test]
    fn the_derivation_cannot_be_confused_by_moving_the_boundary_between_its_inputs() {
        let key = nest(0);
        let id = |hw: &str, account: &str| derive_device_id_for(hw, account, key);
        assert_ne!(id("ab", "cd"), id("a", "bcd"));
        assert_ne!(id("abc", "d"), id("ab", "cd"));
        // An empty side, either way round — an empty account is the machine's id alone.
        assert_ne!(id("", "abcd"), id("abcd", ""));
        assert_ne!(id("a", ""), id("", "a"));
        // A separator inside one input: a slash, a colon, a NUL — what a joined form would split on.
        assert_ne!(id("a/b", "c"), id("a", "b/c"));
        assert_ne!(id("a:b", "c"), id("a", "b:c"));
        assert_ne!(id("a\u{0}b", "c"), id("a", "b\u{0}c"));
        assert_ne!(id("a\u{0}", "b"), id("a", "\u{0}b"));
        // And the machine's id alone is never an account form under another split.
        assert_ne!(id("a\u{0}b", ""), id("a", "b"));
        assert_eq!(id("ab", "cd"), id("ab", "cd"), "the derivation is deterministic");
    }

    #[test]
    fn a_cloned_settings_directory_does_not_yield_the_same_device_id() {
        // The original Mac.
        let original = derive_device_id(HW_A, nest(0));

        // A restore onto new hardware. Migration Assistant carried the
        // identity, the settings and the database; it could not carry the
        // logic board.
        let restored = derive_device_id(HW_B, nest(0));

        assert_ne!(
            original, restored,
            "two physical Macs must not own one uuid: both would allocate log-NNNNNN \
             from their own counter and the second publish would destroy a sealed \
             segment of real history"
        );

        // And the other half of the same property, which is what makes the
        // derivation usable at all: a reinstall on the SAME Mac rejoins its own
        // prefix rather than orphaning it.
        assert_eq!(
            original,
            derive_device_id(HW_A, nest(0)),
            "the id is recomputed at every launch, so it must be stable"
        );

        // The prefixes really are different — asserted at the key level,
        // because the id is only interesting insofar as it names a folder.
        assert_ne!(
            super::super::keys::device_prefix(&original),
            super::super::keys::device_prefix(&restored)
        );

        // Positive control: this test can fail. A stored id — the design's
        // original proposal — is modelled as a value that survives the clone
        // unchanged, and it collides.
        let stored_id_behaviour = |_hardware: &str| original.clone();
        assert_eq!(
            stored_id_behaviour(HW_A),
            stored_id_behaviour(HW_B),
            "the stored-id design collides, which is the defect being prevented"
        );
    }

    /// Review item #11. The folder shows the key id in every header, and a hardware UUID is the kind
    /// of thing an MDM or an analytics feed holds. Neither may be enough to name a Mac's directory:
    /// the derivation is keyed by the SECRET, which the folder never shows.
    #[test]
    fn the_device_id_cannot_be_computed_from_what_the_folder_shows() {
        use crate::sync::crypto;
        use sha2::{Digest, Sha256};
        let key = crypto::NestKey::generate().expect("random");
        let sealed = crypto::seal(&key, "blobs/aa.dibs", b"anything").expect("sealed");
        let shown = crypto::key_id_of(&sealed).expect("the header names its key").to_hex();
        // What an observer with the folder and a candidate hardware UUID computes: the v1 derivation
        // as it was written, unkeyed, over the two public inputs (its label spelled as 0.5.1 spells
        // the family; the observer knows it either way, since the source is public).
        let observer = {
            let mut hasher = Sha256::new();
            hasher.update(b"dibs/device-id/v1");
            hasher.update((HW_A.len() as u64).to_le_bytes());
            hasher.update(HW_A.as_bytes());
            hasher.update((shown.len() as u64).to_le_bytes());
            hasher.update(shown.as_bytes());
            let digest = hasher.finalize();
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(&digest[..16]);
            bytes[6] = (bytes[6] & 0x0F) | 0x80;
            bytes[8] = (bytes[8] & 0x3F) | 0x80;
            DeviceUuid::from_bytes(bytes)
        };
        let real = derive_device_id(HW_A, &key);
        assert_ne!(real, observer, "anyone with the folder and the hardware UUID can name this Mac's directory");
        // The observer's formula is the derivation as shipped, but for the label's name: run against
        // it (2026-10-29) this test failed with `real == observer`, so the inequality is about the
        // key, not a typo here.
    }

    #[test]
    fn joining_a_different_nest_key_changes_the_device_id() {
        // Not merely a consequence of the construction: it is what keeps the
        // folder from carrying a bare hardware fingerprint, which is the
        // family-iCloud-Drive concern.
        assert_ne!(
            derive_device_id(HW_A, nest(0)),
            derive_device_id(HW_A, nest(1)),
            "the key id is a real input, not decoration"
        );
    }

    #[test]
    fn the_device_id_is_a_valid_uuid_and_a_lowercase_one() {
        let id = derive_device_id(HW_A, nest(0));

        // DIBS-M69 criterion 1: it parses as a UUID. Asserted through the
        // `uuid` crate rather than through our own parser, so the claim is
        // about the format and not about our opinion of it.
        let parsed = uuid::Uuid::parse_str(id.as_str()).expect("parses as a UUID");
        assert_eq!(parsed.get_version_num(), 8, "version 8 is the custom one");
        assert_eq!(
            parsed.get_variant(),
            uuid::Variant::RFC4122,
            "the RFC variant, so other tools accept it"
        );
        assert_eq!(parsed.hyphenated().to_string(), id.as_str());

        assert_eq!(id.as_str(), id.as_str().to_lowercase());
        assert!(DeviceUuid::parse(id.as_str()).is_ok(), "our own parser agrees");
    }

    #[test]
    fn every_hardware_id_names_its_own_device_and_the_secret_is_a_real_input() {
        // The hardware id is length-prefixed under the HMAC, so one that is another plus a suffix
        // is a different Mac, and an empty one is not the same as any other.
        assert_ne!(derive_device_id("ab", nest(0)), derive_device_id("abc", nest(0)));
        assert_ne!(derive_device_id("", nest(0)), derive_device_id("\0", nest(0)));
        assert_ne!(derive_device_id("a/b", nest(0)), derive_device_id("a/b", nest(1)));
        assert_eq!(derive_device_id("a/b", nest(0)), derive_device_id("a/b", nest(0)));
    }

    /// DIBS-M69 criterion 1.
    #[test]
    fn one_device_joining_leaves_one_registry_file_describing_itself() {
        let a = derive_device_id(HW_A, nest(0));
        let e = entry(&a);
        let read = read_registry(&[file(&a, &e)]);

        assert_eq!(read.len(), 1);
        assert!(read.unreadable.is_empty(), "{:?}", read.unreadable);

        let got = read.devices.get(&a).expect("device a is registered");
        assert_eq!(got.device_id, a.to_string(), "its id equals its filename");
        assert!(uuid::Uuid::parse_str(&got.device_id).is_ok());
        assert_eq!(got, &e, "and says what the device said about itself");
    }

    /// DIBS-M69 criterion 2. The byte-identity clause is the one that is
    /// impossible to satisfy by accident.
    #[test]
    fn a_second_device_joining_does_not_touch_the_first_devices_file() {
        let a = derive_device_id(HW_A, nest(0));
        let b = derive_device_id(HW_B, nest(0));
        let ea = entry(&a);
        let mut eb = entry(&b);
        eb.device_id = b.to_string();
        eb.app_version = "0.3.0".to_string();
        eb.name = "Laptop".to_string();

        let a_file_before = file(&a, &ea);
        let read = read_registry(&[a_file_before.clone(), file(&b, &eb)]);

        assert_eq!(read.len(), 2, "the union over the two files holds 2 entries");
        assert!(read.devices.contains_key(&a) && read.devices.contains_key(&b));
        assert_ne!(read.devices[&a].app_version, read.devices[&b].app_version);

        // B's join did not touch A's file at all, because there is no file
        // listing both. Byte-identity of the whole object, not of a field list.
        assert_eq!(file(&a, &ea), a_file_before);
    }

    /// DIBS-M69 criterion 3. Two devices joining without having seen each
    /// other's file, in either order, with either file presented twice.
    #[test]
    fn two_devices_joining_blind_lose_no_registration_in_any_order() {
        let a = derive_device_id(HW_A, nest(0));
        let b = derive_device_id(HW_B, nest(0));
        let c = derive_device_id("7E1C5F90-9999-8888-7777-666655554444", nest(0));

        let mut ea = entry(&a);
        ea.name = "A".into();
        let mut eb = entry(&b);
        eb.device_id = b.to_string();
        eb.name = "B".into();
        let mut ec = entry(&c);
        ec.device_id = c.to_string();
        ec.name = "C".into();

        let fa = file(&a, &ea);
        let fb = file(&b, &eb);
        let fc = file(&c, &ec);

        let orderings: Vec<Vec<(String, Vec<u8>)>> = vec![
            vec![fa.clone(), fb.clone(), fc.clone()],
            vec![fc.clone(), fb.clone(), fa.clone()],
            vec![fb.clone(), fa.clone(), fc.clone()],
            // Either file presented twice.
            vec![fa.clone(), fa.clone(), fb.clone(), fc.clone()],
            vec![fb.clone(), fc.clone(), fb.clone(), fa.clone()],
        ];

        let expected = read_registry(&orderings[0]);
        assert_eq!(expected.len(), 3, "the union holds 3 entries: A, B and C");
        assert_eq!(
            expected.unreadable.len(),
            0,
            "the number of registrations discarded is 0"
        );

        for (i, ordering) in orderings.iter().enumerate() {
            let read = read_registry(ordering);
            assert_eq!(read, expected, "ordering {i} read a different registry");
        }
    }

    /// DIBS-M69 criterion 4. The third and fourth clauses are the dangerous
    /// default: one bad file is not a bad registry.
    #[test]
    fn one_unreadable_registry_file_degrades_only_itself_and_names_itself() {
        let a = derive_device_id(HW_A, nest(0));
        let b = derive_device_id(HW_B, nest(0));
        let bad = derive_device_id("7E1C5F90-DEAD-BEEF-CAFE-000000000000", nest(0));

        let ea = entry(&a);
        let mut eb = entry(&b);
        eb.device_id = b.to_string();

        let bad_key = super::super::keys::registry_key(&bad);
        let read = read_registry(&[
            file(&a, &ea),
            (bad_key.clone(), b"{ not json".to_vec()),
            file(&b, &eb),
        ]);

        assert_eq!(read.unreadable.len(), 1, "exactly one file is bad");
        let SyncError::UnreadableRegistryEntry { key, .. } = &read.unreadable[0] else {
            panic!("expected UnreadableRegistryEntry, got {:?}", read.unreadable[0]);
        };
        assert_eq!(key, &bad_key, "the error names the one unreadable file");

        assert_eq!(read.len(), 2, "the other two devices are still registered");
        assert!(read.devices.contains_key(&a) && read.devices.contains_key(&b));
        assert!(
            !read.devices.contains_key(&bad),
            "and the bad one is not treated as revoked — it is simply unread"
        );
    }

    /// The forgery check the shared file could not express.
    #[test]
    fn a_registry_file_describing_a_device_other_than_its_own_filename_is_refused() {
        let a = derive_device_id(HW_A, nest(0));
        let b = derive_device_id(HW_B, nest(0));

        // A file at A's key that claims to be B. Under a shared file this was
        // unexpressible; under one file per device it is the detection half of
        // two Macs believing they own one uuid.
        let mut forged = entry(&a);
        forged.device_id = b.to_string();
        let read = read_registry(&[(
            super::super::keys::registry_key(&a),
            encode_entry(&forged).expect("encodes"),
        )]);

        assert!(read.is_empty(), "the forged entry is not registered");
        assert_eq!(read.unreadable.len(), 1);
        let SyncError::UnreadableRegistryEntry { why, .. } = &read.unreadable[0] else {
            panic!("expected UnreadableRegistryEntry");
        };
        assert!(
            why.contains(b.as_str()) && why.contains(a.as_str()),
            "the reason must name both the claim and the location, got {why:?}"
        );
    }

    #[test]
    fn a_non_registry_key_in_the_listing_is_ignored_with_no_error() {
        let a = derive_device_id(HW_A, nest(0));
        let e = entry(&a);
        let clean = read_registry(&[file(&a, &e)]);

        let with_junk = read_registry(&[
            ("meta/devices/.DS_Store".to_string(), b"\x00\x01".to_vec()),
            // The struck shared file. If this is ever read again, the P0 is back.
            (
                "meta/devices.json.dibs".to_string(),
                b"{\"devices\":[]}".to_vec(),
            ),
            file(&a, &e),
            (
                "meta/devices/MIXED-case-not-a-uuid.dibs".to_string(),
                b"{}".to_vec(),
            ),
        ]);

        assert_eq!(
            with_junk, clean,
            "DIBS-M56 criterion 7: the read returns exactly what it would have \
             returned without the unrecognised objects, and reports no error"
        );
    }

    #[test]
    fn the_device_entry_has_exactly_eight_fields_and_none_is_a_permission() {
        let a = derive_device_id(HW_A, nest(0));
        let json = serde_json::to_value(entry(&a)).expect("serialises");
        let obj = json.as_object().expect("an object");

        assert_eq!(obj.len(), 8, "eight fields: {obj:?}");
        // No key material of any kind: the Nest's secret is shared and never written here.
        assert!(!obj.contains_key("public_key") && !obj.contains_key("signing_key"));
        for expected in [
            "device_id",
            "name",
            "app_version",
            "format",
            "joined_at",
            "last_read_at",
            "head",
            "tells",
        ] {
            assert!(obj.contains_key(expected), "{expected} is missing");
        }
        // The two dropped fields. Each absence is a decision with a reason.
        assert!(
            !obj.contains_key("last_wrote_at"),
            "derivable from the last record of the newest segment, so storing it \
             is a second source of truth that drifts"
        );
        assert!(
            !obj.contains_key("revoked_at"),
            "it cannot live in the revoked device's own file — that is the one write \
             a stolen laptop would most want to undo"
        );

        // DIBS-M69 criterion 6: a Nest has one human in it.
        for key in obj.keys() {
            let k = key.to_lowercase();
            for forbidden in ["permission", "role", "scope", "grant", "owner", "user", "acl"] {
                assert!(
                    !k.contains(forbidden),
                    "{key} names {forbidden}; this is a list of one person's machines"
                );
            }
        }
    }

    /// The order two copies of one device's entry are told apart by: a copy put back from before
    /// can lower nothing a reader expects (review item #3's rolled-back registry file).
    #[test]
    fn a_later_head_outranks_an_earlier_one_and_a_left_mac_outranks_its_last_entry() {
        let earlier = Head { lamport: 5, from: 0, base: String::new(), count: 2, chain: "aa".repeat(32), left: false };
        let later = Head { lamport: 9, count: 3, chain: "bb".repeat(32), ..earlier.clone() };
        assert!(later.rank() > earlier.rank());
        // The same counter, one more segment: still later.
        let one_more = Head { count: 3, ..earlier.clone() };
        assert!(one_more.rank() > earlier.rank());
        // Leaving keeps the counter and the end, and starts past them.
        let left = Head { from: later.end(), base: later.chain.clone(), count: 0, chain: later.chain.clone(), left: true, ..later.clone() };
        assert_eq!(left.end(), later.end());
        assert!(left.rank() > later.rank());
        // An entry written before heads existed reads as the start of a chain.
        let old: DeviceEntry = serde_json::from_str(
            r#"{"device_id":"x","name":"n","app_version":"0.4.0","format":1,"joined_at":"","last_read_at":""}"#,
        )
        .expect("an entry without a head parses");
        assert_eq!(old.head, Head::default());
        assert_eq!(chain_bytes(&old.head.chain), [0u8; 32]);
        assert_eq!(chain_bytes(&"ab".repeat(32)), [0xab; 32]);
    }

    #[test]
    fn an_entry_round_trips_through_its_encoded_form() {
        let a = derive_device_id(HW_A, nest(0));
        let e = entry(&a);
        let bytes = encode_entry(&e).expect("encodes");
        let back: DeviceEntry = serde_json::from_slice(&bytes).expect("decodes");
        assert_eq!(back, e);
    }
}
