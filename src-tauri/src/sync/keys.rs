//! The Nest's key namespace: the only module that composes a remote key.
//!
//! `DIBS-M56` criterion 6 is a lint over the source — *"every such site is
//! inside one module, and no other module concatenates a device id into a
//! path"* — and this is that module. Everything here is a pure function of its
//! arguments: no I/O, no clock, no randomness. The layout is the most purely
//! testable part of the sync engine, which is worth saying because the brief
//! for this wave listed it among the things that go *behind* the backend seam.
//! It does not: `DIBS-M56`'s criteria 1, 4, 5 and 7 are all string work.
//!
//! # The shapes, and what a reader must ignore
//!
//! ```text
//! devices/<uuid>/log-NNNNNN.dibs        sealed · exclusive · only <uuid> writes it
//! devices/<uuid>/snapshot-NNNNNN.dibs   sealed · exclusive · only <uuid> writes it
//! devices/<uuid>/keys-NNNNNN.dibs       sealed · exclusive · only <uuid> writes it
//! devices/<uuid>/blobs/<name>.dibs      sealed · exclusive · only <uuid> writes it: its own copy
//! devices/<uuid>/registry.dibs          mutable · rename(2) · only <uuid> writes it
//! devices/<uuid>/retired.dibs           sealed · exclusive · only <uuid> writes it
//! devices/<uuid>/staging.tmp/           publishes in flight, when not staged outside; not read
//! ```
//!
//! # EVERY PATH HAS ONE WRITER, FOLDERS INCLUDED (providers.md R15, the orchestrator's ruling 5)
//!
//! Until 0.4.0's providers work `blobs/` and `meta/devices/` were shared folders that every Mac
//! created, and a blob any Mac could write. When two Macs create one new name before either sees the
//! other's, iCloud Drive renames the newcomer (`blobs 2`) [A8][A21] and Google Drive keeps two
//! [G8]: a strict reader then misses everything in the copy, and nothing errors. Now everything a
//! Mac writes is under its own `devices/<uuid>/`, its blobs too — a Mac publishes an image only
//! while no other Mac's copy of it is in the folder (`engine::Engine::round`, step 6), so a clip
//! copied on two Macs stores it twice only when each sent before seeing the other's, and a reader
//! takes either — so the one folder two Macs share is `devices/` itself, which only the Mac that
//! starts the Nest makes
//! (`local_folder::LocalFolder::as_joiner` keeps any other from making it).
//!
//! `DIBS-M56` criterion 5's census is then two prefixes, both this device's own — its folder, and
//! its registry entry inside it, the one key published by `rename(2)` — and no prefix with a second
//! writer at all, where before `blobs/` had one and relied on its names being content-derived.
//!
//! # Six digits, and why the ceiling is a rejection rather than a format
//!
//! `log-000042.dibs` is the design's own width. Six zero-padded digits make a
//! lexicographic listing equal a numeric ordering, which is what lets a reader
//! resume by comparing strings instead of parsing every name. The cost is a
//! ceiling of 999,999 segments per device, and the cost of *exceeding* it is
//! that the ordering silently inverts for every reader at once: add
//! `log-1000000.dibs` beside `log-999999.dibs` and the 999,999th segment sorts
//! **last**, so the future segment is read first and nothing errors. So
//! [`format_segment`] refuses 1,000,000 rather than formatting it.

use std::fmt;

use super::{crypto, DeviceUuid, SyncError};

/// The zero-padded width of a segment counter in a key.
pub const SEGMENT_DIGITS: usize = 6;

/// The highest segment counter that can be formatted at [`SEGMENT_DIGITS`].
pub const MAX_SEGMENT: u32 = 999_999;

/// The suffix every Nest object carries. Everything in the Nest is encrypted.
pub const OBJECT_SUFFIX: &str = ".dibs";

/// The suffix a publish in flight carries, and which every reader ignores.
pub const TEMP_SUFFIX: &str = ".tmp";

/// Which of the three sealed series a key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Series {
    /// `log-NNNNNN.dibs` — an append-only run of records.
    Log,
    /// `snapshot-NNNNNN.dibs` — one per compaction.
    Snapshot,
    /// `keys-NNNNNN.dibs` — one per key epoch.
    Keys,
}

impl Series {
    /// The filename stem, which is also the only place these three strings
    /// appear.
    pub fn stem(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Snapshot => "snapshot",
            Self::Keys => "keys",
        }
    }

    /// Every series, so a census cannot forget one.
    pub fn all() -> [Series; 3] {
        [Self::Log, Self::Snapshot, Self::Keys]
    }
}

impl fmt::Display for Series {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.stem())
    }
}

/// How a key is published, and the distinction is the whole of `DIBS-M58`'s
/// amendment: **`rename(2)` replaces silently; `link(2)` fails `EEXIST`.**
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Publish {
    /// A sealed object. `link(2)`, so a second writer cannot destroy history.
    Link,
    /// A device's own self-assertion, which it is entitled to replace.
    Rename,
}

/// What a key in the Nest turns out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// One of the three sealed per-device series.
    Sealed {
        device: DeviceUuid,
        series: Series,
        segment: u32,
    },
    /// A content-named blob, in the folder of the Mac that published this copy of it.
    Blob { device: DeviceUuid, name: String },
    /// A device's own registry file.
    Registry { device: DeviceUuid },
    /// A device's statement that this Nest is retired: "Erase synced data" was chosen on it. One
    /// file per device, like the registry, so no two devices write one key.
    Retired { device: DeviceUuid },
}

impl Shape {
    /// How an object of this shape is published.
    pub fn publish(&self) -> Publish {
        match self {
            Self::Sealed { .. } | Self::Blob { .. } | Self::Retired { .. } => Publish::Link,
            Self::Registry { .. } => Publish::Rename,
        }
    }

    /// The device that exclusively owns this key: every shape has one (providers.md R15).
    pub fn exclusive_owner(&self) -> Option<&DeviceUuid> {
        match self {
            Self::Sealed { device, .. } | Self::Blob { device, .. } | Self::Registry { device } | Self::Retired { device } => Some(device),
        }
    }
}

/// Format a segment counter at the contract width.
///
/// Refuses anything above [`MAX_SEGMENT`]. See the module header for why the
/// ceiling is a rejection.
pub fn format_segment(counter: u32) -> Result<String, SyncError> {
    if counter > MAX_SEGMENT {
        return Err(SyncError::SegmentCounterTooLarge {
            got: counter,
            ceiling: MAX_SEGMENT,
        });
    }
    Ok(format!("{counter:0SEGMENT_DIGITS$}"))
}

/// The one folder of the Nest that every Mac writes into: each Mac's own folder is in it.
pub const DEVICES_FOLDER: &str = "devices";

/// A Mac's own folder of blobs, in its device folder.
pub const BLOBS_FOLDER: &str = "blobs";

/// `devices/`: the prefix of everything any Mac writes.
pub fn devices_prefix() -> String {
    format!("{DEVICES_FOLDER}/")
}

/// The prefix under which one device's sealed objects live.
pub fn device_prefix(device: &DeviceUuid) -> String {
    format!("devices/{device}/")
}

/// The folder a publish stages its temporaries in when they cannot be staged outside the Nest — a
/// Nest on another volume than this Mac's data folder (providers.md R12). A folder whose name ends
/// `.tmp` is one iCloud Drive and Box Drive do not upload [A18][B5]; the walk never enters it.
pub const STAGING_FOLDER: &str = "staging.tmp";

/// The longest key, relative to the Nest's root, that Dibs writes: a blob's temporary staged
/// inside the Nest, `devices/<36>/staging.tmp/<64 hex>.dibs.<36>.<20-digit nonce>.tmp`
/// (providers.md R6). What a folder's path budget is checked against; a test holds every key to it.
pub const LONGEST_KEY: usize =
    8 + 36 + 1 + STAGING_FOLDER.len() + 1 + 64 + OBJECT_SUFFIX.len() + 1 + 36 + 1 + 20 + TEMP_SUFFIX.len();

/// `devices/<uuid>/staging.tmp/`: inside this device's own prefix, so no two Macs ever create it
/// (R15), and never listed (`local_folder`'s walk enters only Dibs's shapes).
pub fn staging_prefix(device: &DeviceUuid) -> String {
    format!("{}{STAGING_FOLDER}/", device_prefix(device))
}

/// The prefix under which one device's own copies of blobs live.
pub fn blob_prefix(device: &DeviceUuid) -> String {
    format!("{}{BLOBS_FOLDER}/", device_prefix(device))
}

/// A key in one of the three sealed per-device series.
pub fn sealed_key(device: &DeviceUuid, series: Series, segment: u32) -> Result<String, SyncError> {
    Ok(format!(
        "{}{}-{}{}",
        device_prefix(device),
        series.stem(),
        format_segment(segment)?,
        OBJECT_SUFFIX
    ))
}

/// The key of `device`'s object in `series` at `segment`, without validating either.
///
/// For [`super::merge::RecordId::new`], whose fixtures name devices `aaa` and `bbb` rather than
/// uuids, and which must not panic on a segment above the ceiling. It is here and not there so that
/// this module stays the one place a device id is concatenated into a path (`DIBS-M56` criterion 6).
/// A key this composes for a real device is the key [`sealed_key`] composes.
pub fn object_key(device: &str, series: Series, segment: u32) -> String {
    format!(
        "devices/{device}/{}-{segment:0SEGMENT_DIGITS$}{OBJECT_SUFFIX}",
        series.stem()
    )
}

/// The device whose prefix `key` is under — the text between `devices/` and the next `/` — or
/// `None` for a key outside `devices/`. Not validated: the merge reads the author of a record it
/// was handed, and a key that does not name a real device was declined by [`recognise`] long before
/// a record from it could be.
pub fn device_of(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("devices/")?;
    rest.split_once('/').map(|(device, _)| device)
}

/// `devices/<uuid>/log-NNNNNN.dibs`.
pub fn log_key(device: &DeviceUuid, segment: u32) -> Result<String, SyncError> {
    sealed_key(device, Series::Log, segment)
}

/// `devices/<uuid>/snapshot-NNNNNN.dibs`.
pub fn snapshot_key(device: &DeviceUuid, segment: u32) -> Result<String, SyncError> {
    sealed_key(device, Series::Snapshot, segment)
}

/// `devices/<uuid>/keys-NNNNNN.dibs`.
pub fn keys_key(device: &DeviceUuid, segment: u32) -> Result<String, SyncError> {
    sealed_key(device, Series::Keys, segment)
}

/// The leaf of a device's registry entry in its folder.
const REGISTRY_LEAF: &str = "registry";

/// The leaf of a device's retirement statement in its folder.
const RETIRED_LEAF: &str = "retired";

/// `devices/<uuid>/registry.dibs` — the device's own self-assertion.
///
/// **One file per device.** Not `meta/devices.json.dibs`: a shared key on a
/// provider with no conditional write is a lost update. And in the device's own
/// folder, not a shared `meta/devices/` that every Mac made (R15).
pub fn registry_key(device: &DeviceUuid) -> String {
    format!("{}{REGISTRY_LEAF}{OBJECT_SUFFIX}", device_prefix(device))
}

/// `devices/<uuid>/retired.dibs` — this device's statement that the Nest is retired.
pub fn retired_key(device: &DeviceUuid) -> String {
    format!("{}{RETIRED_LEAF}{OBJECT_SUFFIX}", device_prefix(device))
}

/// `devices/<uuid>/blobs/<name>.dibs`: `device`'s copy of the blob `name`.
///
/// Validates the name rather than deriving it. The derivation —
/// `HMAC-SHA256(k_name, content_hash)` per `DIBS-M61` — needs the `hmac` crate,
/// which is in `Cargo.lock` transitively via `age` but not in
/// `[dependencies]`, and `Cargo.toml` is orchestrator-owned. So this is the
/// half that needs no crate: a name is accepted only if it is lowercase hex of
/// an even, non-zero length, which is what every derivation under
/// consideration produces and is the property the lowercase rule needs.
pub fn blob_key(device: &DeviceUuid, name: &str) -> Result<String, SyncError> {
    blob_name(name)?;
    Ok(format!("{}{name}{OBJECT_SUFFIX}", blob_prefix(device)))
}

/// Whether `name` is one a blob may have.
fn blob_name(name: &str) -> Result<(), SyncError> {
    if name.is_empty() {
        return Err(SyncError::MalformedBlobName {
            got: name.to_string(),
            why: "a blob name is not empty",
        });
    }
    if name.len() % 2 != 0 {
        return Err(SyncError::MalformedBlobName {
            got: name.to_string(),
            why: "a blob name is hex, so its length is even",
        });
    }
    for b in name.bytes() {
        if !(b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(SyncError::MalformedBlobName {
                got: name.to_string(),
                why: if b.is_ascii_uppercase() {
                    "a blob name is lowercase; an uppercase name collides with its own \
                     lowercase twin on a case-insensitive volume"
                } else {
                    "a blob name is lowercase hex"
                },
            });
        }
    }
    Ok(())
}

/// The temporary key a publish writes before it links or renames.
///
/// `<key>.<device-uuid>.<nonce>.tmp`, beside the object it will become. Three
/// properties, each of which `DIBS-M58` makes a criterion:
///
/// * **inside the Nest root**, so the link or rename stays on one filesystem
///   and does not degrade to a copy;
/// * **a name a reader ignores**, because the Nest root is listed by every
///   peer and a temporary file is itself replicated while it exists;
/// * **unique per writer**, which is the one that matters here.
///   `settings.json.tmp` is a single filename guarded by a `Mutex`
///   (`src/settings/store.rs:192`), and two Dibs processes on two Macs share
///   no mutex. One fixed temporary name in a shared folder is the single place
///   this mechanism could break the exclusive-path property it exists to
///   protect. The device uuid is what makes it unique, and it is a better
///   choice than a random suffix because a sweep can then tell its own
///   leftovers from a peer's — and sweeping a peer's temporary file would be
///   one device deleting another's object while that device may still be
///   mid-write.
///
/// # The nonce is a departure from the proposed name, and here is why
///
/// `DIBS-M58:69` proposes exactly `<key>.<device-uuid>.tmp`. That name is unique
/// per *writer* and not per *publish*: two publishes of one target key from one
/// device — a retry after a failure, or a second attempt while the first is
/// still in flight — collide on it, and the collision is between a live write
/// and a live write rather than against a stale leftover, so neither
/// `create_new` nor a sweep resolves it. The uuid still carries the attribution
/// the sweep needs ([`temp_owner`]); the nonce makes the name unique per
/// attempt. Flagged as a deviation rather than slipped in.
pub fn temp_key(target_key: &str, device: &DeviceUuid, nonce: u64) -> String {
    format!("{target_key}.{device}.{nonce}{TEMP_SUFFIX}")
}

/// Which device left this temporary file behind, if it is one.
///
/// `DIBS-M58` criterion 5 requires that a leftover temporary be swept **and only
/// by its owner**, because sweeping a peer's temporary file would be one device
/// deleting another device's object while that device may still be mid-write —
/// `DIBS-M56`'s exclusive-path property broken by a tidy-up. Attribution is the
/// half of that rule that needs no clock; the 1-hour age floor does, and the
/// sweep is therefore not in this wave.
pub fn temp_owner(key: &str) -> Option<DeviceUuid> {
    let body = key.strip_suffix(TEMP_SUFFIX)?;
    // `<target>.<uuid>.<nonce>` — drop the nonce, then read the uuid.
    let (body, _nonce) = body.rsplit_once('.')?;
    let (_target, uuid) = body.rsplit_once('.')?;
    DeviceUuid::parse(uuid).ok()
}

/// Recognise a key, or decline to.
///
/// `None` means "not one of ours", and `DIBS-M56` criterion 7 requires that such
/// an object be **ignored** — no error, and a replay that returns exactly what
/// it would have returned without it. The three cases worth naming, because
/// they are the ones that actually appear in a synced folder:
///
/// * `.DS_Store`, which the Finder writes into any folder a user opens;
/// * `log-000042 2.dibs`, an iCloud conflict copy — Alfred's own documentation
///   warns its folder-sync users that *"you may encounter a file conflict the
///   sync service is unable to resolve"*;
/// * a leftover `.tmp` from a publish that died.
///
/// **Recognition is case-sensitive**, deliberately. A key emitted by Dibs is
/// always lowercase, so a mixed-case sibling is something a user or a sync
/// daemon manufactured — and the safe thing to do with it is to let it fall
/// into this function's `None` branch rather than to alias it onto a real
/// object.
pub fn recognise(key: &str) -> Option<Shape> {
    if key.ends_with(TEMP_SUFFIX) {
        return None;
    }
    let body = key.strip_suffix(OBJECT_SUFFIX)?;
    let rest = body.strip_prefix(&devices_prefix())?;
    let (device, leaf) = rest.split_once('/')?;
    let device = DeviceUuid::parse(device).ok()?;

    if let Some(name) = leaf.strip_prefix(&format!("{BLOBS_FOLDER}/")) {
        if name.contains('/') {
            return None;
        }
        // Validated by the same function that writes one, so a name the writer would refuse is
        // also a name the reader declines.
        return blob_name(name).ok().map(|()| Shape::Blob { device, name: name.to_string() });
    }
    // A nested path under a device prefix is not a shape we emit.
    if leaf.contains('/') {
        return None;
    }
    match leaf {
        REGISTRY_LEAF => return Some(Shape::Registry { device }),
        RETIRED_LEAF => return Some(Shape::Retired { device }),
        _ => {}
    }
    for series in Series::all() {
        if let Some(digits) = leaf.strip_prefix(&format!("{}-", series.stem())) {
            // Exactly six digits. `"000042 2"` fails on the length, which
            // is how the iCloud conflict copy is declined; `"42"` fails
            // too, so an unpadded name written by some other tool is not
            // mistaken for segment 42.
            if digits.len() != SEGMENT_DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let segment: u32 = digits.parse().ok()?;
            return Some(Shape::Sealed { device, series, segment });
        }
    }
    None
}

/// The longest copy [`is_recovery_code_text`] reads: 28 characters and six separators of up to
/// twelve bytes each.
const RECOVERY_CODE_TEXT_MAX: usize = 28 + 6 * 12;

/// Whether `text`, as copied, is a Dibs recovery code — what capture refuses to record
/// (sync-security #9), however the code reached the pasteboard: the Nest's secret in a clipboard
/// history would be in `dibs.db` in the clear, and published into the Nest it opens.
///
/// The whole copy, trimmed: seven groups of four, as Settings shows it, separated by any run of
/// dashes and white space — "7KQ2-…", "7KQ2 - …", a group to a line — whose checksum holds
/// (`crypto::RecoveryCode::parse`, which a join reads the same way). So an ordinary token of that
/// shape is taken for a code once in 4,096, and a sentence containing a code is not refused — only
/// the code alone, which is what Copy, a double-click or ⌘A ⌘C on it makes.
pub fn is_recovery_code_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.len() > RECOVERY_CODE_TEXT_MAX {
        return false;
    }
    let groups: Vec<&str> = trimmed.split(|c: char| c == '-' || c.is_whitespace()).filter(|g| !g.is_empty()).collect();
    groups.len() == 7
        && groups.iter().all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_alphanumeric()))
        && super::crypto::RecoveryCode::parse(trimmed).is_ok()
}

/// What [`recognise`] makes of `key` with its letters lowered, for a key it does NOT recognise as
/// it is — an object of Dibs's whose folder was renamed by case on a case-sensitive volume
/// (`Devices/…`; the 0.4.0 security review's item #4). For REPORTING it, never for reading it:
/// recognition stays case-sensitive, for the reason [`recognise`] gives. (On a case-insensitive
/// volume the backend lists such a folder under its lowercase name, which is the same folder.)
pub fn recognise_folded(key: &str) -> Option<Shape> {
    if recognise(key).is_some() {
        return None;
    }
    recognise(&key.to_ascii_lowercase())
}

/// The most plaintext a registry entry or a retirement statement holds: each is a few hundred bytes
/// of JSON.
pub const META_MAX_PLAINTEXT: u64 = 16 * 1024;

/// The longest object of this shape a reader reads (review item #1). Anything listed longer is
/// refused on its listed length — never read, and on iCloud never downloaded.
pub fn ceiling(shape: &Shape) -> u64 {
    match shape {
        Shape::Registry { .. } | Shape::Retired { .. } => crypto::sealed_len(META_MAX_PLAINTEXT),
        Shape::Sealed { .. } | Shape::Blob { .. } => crypto::max_sealed_len(),
    }
}

/// One prefix this device may write, and everything a census needs to know
/// about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritablePrefix {
    /// The prefix itself.
    pub prefix: String,
    /// How objects under it are published.
    pub publish: Publish,
    /// Whether a device other than this one may also write a key under it. False for every
    /// entry since providers.md R15: blobs too are each Mac's own.
    pub second_writer_possible: bool,
    /// Whether two devices may write the same key under it with **different
    /// bytes**. This is `DIBS-M56` criterion 5's predicate and it is false for
    /// every entry — by exclusivity for two of them and by content-addressing
    /// for the third.
    pub differing_bytes_possible: bool,
}

/// The complete set of prefixes this device may write. Exactly two, both its own: its folder —
/// segments, blobs and its retirement statement, every one published exclusively — and its registry
/// entry inside it, which it replaces by `rename(2)`.
///
/// `DIBS-M56` criterion 5. The count is the assertion, and so is the fact that
/// no entry names another device's prefix: §16.1's argument that *"no two
/// devices ever write the same path"* is now true with no exception — no
/// folder either (providers.md R15).
pub fn writable_prefixes(own: &DeviceUuid) -> Vec<WritablePrefix> {
    vec![
        WritablePrefix {
            prefix: device_prefix(own),
            publish: Publish::Link,
            second_writer_possible: false,
            differing_bytes_possible: false,
        },
        WritablePrefix {
            // The device's own registry file: this device may replace its own self-assertion.
            prefix: registry_key(own),
            publish: Publish::Rename,
            second_writer_possible: false,
            differing_bytes_possible: false,
        },
    ]
}

/// Whether this device may write `key`, and why not if it may not.
///
/// `DIBS-M56` criterion 2 asserts this as a **guard** rather than a convention,
/// and the distinction is the point: a convention is something a later caller
/// can bypass. The same objection is made in the M4 plan about a different
/// rule — *"a filter is something someone can forget to apply"*.
pub fn check_writable(key: &str, own: &DeviceUuid) -> Result<Shape, SyncError> {
    let Some(shape) = recognise(key) else {
        return Err(SyncError::NotOurKey {
            key: key.to_string(),
            why: "it is not a key shape this device writes",
        });
    };
    match shape.exclusive_owner() {
        Some(owner) if owner != own => Err(SyncError::NotOurKey {
            key: key.to_string(),
            why: "it is under another device's exclusive prefix",
        }),
        _ => Ok(shape),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uuid(s: &str) -> DeviceUuid {
        DeviceUuid::parse(s).expect("test fixture must be a canonical uuid")
    }

    fn device_a() -> DeviceUuid {
        uuid("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d")
    }

    fn device_b() -> DeviceUuid {
        uuid("aa11bb22-cc33-dd44-ee55-ff6677889900")
    }

    /// DIBS-M56 criterion 1. The two negative clauses are the criterion: both
    /// `log-42.dibs` and `log-0000042.dibs` sort differently from the design's own
    /// example, and nothing but a test states the width.
    #[test]
    fn a_log_key_is_six_zero_padded_digits_and_neither_fewer_nor_more() {
        let a = device_a();
        assert_eq!(
            log_key(&a, 42).expect("42 formats"),
            "devices/3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d/log-000042.dibs"
        );
        assert!(log_key(&a, 1).expect("1 formats").ends_with("log-000001.dibs"));

        let forty_two = log_key(&a, 42).expect("42 formats");
        assert!(
            !forty_two.ends_with("log-42.dibs"),
            "an unpadded formatter sorts wrongly"
        );
        assert!(
            !forty_two.ends_with("log-0000042.dibs"),
            "a seven-wide formatter inverts the ordering"
        );

        assert!(snapshot_key(&a, 39)
            .expect("39 formats")
            .ends_with("snapshot-000039.dibs"));
        assert!(keys_key(&a, 0)
            .expect("0 formats")
            .ends_with("keys-000000.dibs"));
    }

    /// DIBS-M56 criterion 4, both clauses. The second one — the rejection — is
    /// the interesting half: a seventh digit appearing in one name inverts the
    /// ordering for every reader at once, and does it silently.
    #[test]
    fn sorting_keys_as_strings_is_sorting_counters_as_integers_up_to_the_ceiling() {
        let a = device_a();
        let counters = [0u32, 1, 9, 10, 42, 99, 100, 999, 1_000, 99_999, MAX_SEGMENT];

        let mut keyed: Vec<(String, u32)> = counters
            .iter()
            .map(|c| (log_key(&a, *c).expect("within the ceiling"), *c))
            .collect();
        keyed.sort_by(|l, r| l.0.cmp(&r.0));
        let by_string: Vec<u32> = keyed.iter().map(|(_, c)| *c).collect();

        let mut by_number = counters.to_vec();
        by_number.sort_unstable();

        assert_eq!(
            by_string, by_number,
            "lexicographic order must equal numeric order"
        );

        // The ceiling is a rejection, not a format.
        let err = log_key(&a, 1_000_000).expect_err("1,000,000 must be refused");
        assert_eq!(
            err,
            SyncError::SegmentCounterTooLarge {
                got: 1_000_000,
                ceiling: 999_999
            }
        );
        assert!(format_segment(MAX_SEGMENT).is_ok(), "999,999 is the last one");
        assert!(format_segment(MAX_SEGMENT + 1).is_err());

        // And the measurement that justifies the rejection: a seventh digit
        // really does sort the future segment first. This is asserted rather
        // than asserted-about, so the rationale cannot rot.
        let mut with_overflow = vec!["log-999999.dibs".to_string(), "log-1000000.dibs".to_string()];
        with_overflow.sort();
        assert_eq!(
            with_overflow,
            vec!["log-1000000.dibs".to_string(), "log-999999.dibs".to_string()],
            "a seventh digit sorts BEFORE the six-digit names, so 999999 is read last"
        );
    }

    /// DIBS-M56 criterion 5, with providers.md R15: two prefixes, both this device's own.
    #[test]
    fn the_writable_prefix_census_holds_two_entries_both_this_devices() {
        let a = device_a();
        let b = device_b();
        let prefixes = writable_prefixes(&a);

        assert_eq!(prefixes.len(), 2, "this device's folder, and its registry entry in it");
        assert_eq!(prefixes.iter().filter(|p| p.differing_bytes_possible).count(), 0, "no prefix admits two devices writing one key with different bytes");
        assert_eq!(prefixes.iter().filter(|p| p.second_writer_possible).count(), 0, "no prefix admits a second writer: blobs are each Mac's own");
        assert_eq!(prefixes.iter().filter(|p| p.publish == Publish::Rename).count(), 1, "exactly one prefix publishes by rename(2)");
        let renamed = prefixes.iter().find(|p| p.publish == Publish::Rename).expect("just counted one");
        assert_eq!(renamed.prefix, registry_key(&a), "and it is this device's own registry file");
        for p in &prefixes {
            assert!(!p.prefix.contains(b.as_str()), "{:?} names another device", p.prefix);
            assert!(p.prefix.starts_with(&device_prefix(&a)), "{:?} is not this device's", p.prefix);
        }
        assert!(retired_key(&a).starts_with(&prefixes[0].prefix), "its retirement statement is in its own folder");
    }

    /// providers.md R15 (the orchestrator's ruling 5): every path a Mac writes — its segments, its
    /// registry entry, its retirement statement, its staging folder — is under its own
    /// `devices/<uuid>/`, and so is every prefix it may write. Two Macs creating one new name is
    /// what makes iCloud Drive rename the newcomer (`blobs 2`) and Google Drive keep two; the only
    /// folder two Macs share is `devices/` itself.
    #[test]
    fn every_path_a_mac_writes_is_under_its_own_folder() {
        for own in [device_a(), device_b()] {
            let prefix = device_prefix(&own);
            let written = [
                log_key(&own, 1).expect("formats"),
                snapshot_key(&own, 1).expect("formats"),
                keys_key(&own, 1).expect("formats"),
                registry_key(&own),
                retired_key(&own),
                blob_key(&own, "deadbeef").expect("formats"),
                blob_prefix(&own),
                staging_prefix(&own),
            ];
            for key in written {
                assert!(key.starts_with(&prefix), "{key} is not under {prefix}");
            }
            for p in writable_prefixes(&own) {
                assert!(p.prefix.starts_with(&prefix), "{} is a prefix another Mac writes under too", p.prefix);
                assert!(!p.second_writer_possible, "{} admits a second writer", p.prefix);
            }
            assert!(prefix.starts_with(&devices_prefix()));
        }
    }

    /// R6: no key Dibs writes — a temporary staged in the Nest included, at the largest nonce — is
    /// longer than [`LONGEST_KEY`], which a folder's path budget is checked against; and one is it.
    #[test]
    fn no_key_is_longer_than_the_path_budget_assumes() {
        let a = device_a();
        let blob = blob_key(&a, &"ab".repeat(32)).expect("formats");
        let leaf = blob.rsplit('/').next().expect("a leaf");
        let temp = format!("{}{}", staging_prefix(&a), temp_key(leaf, &a, u64::MAX));
        for key in [log_key(&a, MAX_SEGMENT).expect("formats"), registry_key(&a), retired_key(&a), blob.clone(), temp.clone()] {
            assert!(key.len() <= LONGEST_KEY, "{key} is {} long", key.len());
        }
        assert_eq!(temp.len(), LONGEST_KEY);
    }

    /// DIBS-M56 criterion 2. Rejected, and the rejection names the key.
    #[test]
    fn a_write_under_another_devices_prefix_is_refused_and_the_error_names_the_key() {
        let a = device_a();
        let b = device_b();

        let theirs = log_key(&b, 1).expect("formats");
        let err = check_writable(&theirs, &a).expect_err("another device's prefix is refused");
        let SyncError::NotOurKey { key, .. } = &err else {
            panic!("expected NotOurKey, got {err:?}");
        };
        assert_eq!(key, &theirs, "the rejection names the key");

        let their_registry = registry_key(&b);
        assert!(
            matches!(
                check_writable(&their_registry, &a),
                Err(SyncError::NotOurKey { .. })
            ),
            "another device's registry file is refused too"
        );

        // Positive control: our own keys and a blob are allowed.
        assert!(check_writable(&log_key(&a, 1).expect("formats"), &a).is_ok());
        assert!(check_writable(&registry_key(&a), &a).is_ok());
        assert!(check_writable(&blob_key(&a, "deadbeef").expect("formats"), &a).is_ok());
        assert!(
            matches!(check_writable(&blob_key(&b, "deadbeef").expect("formats"), &a), Err(SyncError::NotOurKey { .. })),
            "another device's copy of a blob is refused too: each Mac writes its own (R15)"
        );
    }

    /// DIBS-M56 criterion 7. The three objects named are the three that actually
    /// turn up in a synced folder.
    #[test]
    fn an_unrecognised_key_is_declined_rather_than_treated_as_damage() {
        let a = device_a();
        let prefix = device_prefix(&a);

        for unrecognised in [
            ".DS_Store".to_string(),
            format!("{prefix}.DS_Store"),
            // The iCloud conflict copy. This is the one worth naming.
            format!("{prefix}log-000042 2.dibs"),
            format!("{prefix}log-000042 (2).dibs"),
            // A leftover temporary name.
            temp_key(&log_key(&a, 42).expect("formats"), &a, 1),
            // Unpadded, so written by something that is not us.
            format!("{prefix}log-42.dibs"),
            format!("{prefix}log-0000042.dibs"),
            // Not encrypted, so not ours.
            format!("{prefix}log-000042"),
            format!("{prefix}log-000042.json"),
            // The struck shared registry file. If this ever parses again, the
            // P0 has come back.
            "meta/devices.json.dibs".to_string(),
            // Case variants, which a user or a daemon can manufacture.
            format!("devices/{}/LOG-000042.dibs", a.as_str().to_uppercase()),
            "blobs/DEADBEEF.dibs".to_string(),
            // Paths that try to climb out.
            format!("{prefix}../../log-000042.dibs"),
            "devices/../blobs/deadbeef.dibs".to_string(),
            // Nested where we emit nothing nested.
            format!("{prefix}sub/log-000042.dibs"),
            "blobs/sub/deadbeef.dibs".to_string(),
            "meta/devices/sub/x.dibs".to_string(),
            // The shared shapes before providers.md R15: nothing reads them now.
            "blobs/deadbeef.dibs".to_string(),
            format!("meta/devices/{a}.dibs"),
            format!("meta/retired/{a}.dibs"),
            // A copy of a folder a provider made (R17) is not Dibs's folder.
            format!("devices 2/{a}/log-000042.dibs"),
            format!("{prefix}blobs 2/deadbeef.dibs"),
            format!("{prefix}registry 2.dibs"),
            // The staging folder's contents.
            format!("{prefix}staging.tmp/log-000042.dibs"),
        ] {
            assert!(
                recognise(&unrecognised).is_none(),
                "{unrecognised:?} must not be recognised as a Nest object"
            );
        }

        // Positive control: the four shapes we do emit are all recognised, so
        // the declines above are not a function that declines everything.
        let log = log_key(&a, 42).expect("formats");
        assert_eq!(
            recognise(&log),
            Some(Shape::Sealed {
                device: a.clone(),
                series: Series::Log,
                segment: 42
            })
        );
        assert!(matches!(
            recognise(&snapshot_key(&a, 39).expect("formats")),
            Some(Shape::Sealed {
                series: Series::Snapshot,
                segment: 39,
                ..
            })
        ));
        assert!(matches!(
            recognise(&keys_key(&a, 7).expect("formats")),
            Some(Shape::Sealed {
                series: Series::Keys,
                segment: 7,
                ..
            })
        ));
        assert_eq!(
            recognise(&blob_key(&a, "deadbeef").expect("formats")),
            Some(Shape::Blob {
                device: a.clone(),
                name: "deadbeef".to_string()
            })
        );
        assert_eq!(
            recognise(&registry_key(&a)),
            Some(Shape::Registry { device: a.clone() })
        );
    }

    /// The case-folded recogniser finds an object of Dibs's under a renamed folder, and nothing
    /// that is recognised as it is or is not Dibs's in any case.
    #[test]
    fn a_folder_renamed_by_case_is_found_by_the_folded_recogniser_only() {
        let a = device_a();
        let log = log_key(&a, 42).expect("formats");
        assert_eq!(recognise_folded(&log), None, "recognised as it is: nothing to fold");
        let renamed = log.replacen("devices/", "Devices/", 1);
        assert_eq!(recognise(&renamed), None, "recognition stays case-sensitive");
        assert_eq!(recognise_folded(&renamed), recognise(&log));
        assert!(recognise_folded("devices/aa11bb22-cc33-dd44-ee55-ff6677889900/Retired.dibs").is_some());
        assert!(recognise_folded(&format!("{}Blobs/deadbeef.dibs", device_prefix(&a))).is_some());
        assert_eq!(recognise_folded("Junk/thing.dibs"), None);
        assert_eq!(recognise_folded(&format!("{}log-000042 2.dibs", device_prefix(&a)).replace("devices", "Devices")), None);
        // And the ceilings: a registry entry is small, a segment or a blob is at most the largest object.
        assert!(ceiling(&Shape::Registry { device: a.clone() }) < 64 * 1024);
        assert_eq!(ceiling(&Shape::Blob { device: a.clone(), name: "aa".into() }), crypto::max_sealed_len());
    }

    /// Every key Dibs emits round-trips through the recogniser. Written as a
    /// sweep rather than as five examples, because the failure mode is a shape
    /// the writer can produce and the reader declines — which presents as
    /// history that silently never arrives.
    #[test]
    fn every_key_this_module_can_write_is_recognised_by_this_module() {
        let a = device_a();
        let mut checked = 0usize;
        for series in Series::all() {
            for segment in [0u32, 1, 9, 10, 42, 999, 1_000, 99_999, MAX_SEGMENT] {
                let key = sealed_key(&a, series, segment).expect("within the ceiling");
                assert_eq!(
                    recognise(&key),
                    Some(Shape::Sealed {
                        device: a.clone(),
                        series,
                        segment
                    }),
                    "{key} did not round-trip"
                );
                checked += 1;
            }
        }
        assert_eq!(checked, 27, "three series by nine counters");
        // And the other three shapes.
        assert_eq!(recognise(&registry_key(&a)), Some(Shape::Registry { device: a.clone() }));
        assert_eq!(recognise(&retired_key(&a)), Some(Shape::Retired { device: a.clone() }));
        let name = "ab".repeat(32);
        assert_eq!(recognise(&blob_key(&a, &name).expect("formats")), Some(Shape::Blob { device: a.clone(), name }));
    }

    #[test]
    fn a_blob_name_is_lowercase_hex_and_anything_else_is_refused() {
        assert_eq!(
            blob_key(&device_a(), "deadbeef").expect("formats"),
            "devices/3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d/blobs/deadbeef.dibs"
        );
        // A full SHA-256-shaped name, which is what the HMAC derivation will
        // produce.
        let long = "a".repeat(64);
        assert_eq!(blob_key(&device_a(), &long).expect("formats"), format!("{}blobs/{long}.dibs", device_prefix(&device_a())));

        for bad in ["", "DEADBEEF", "deadbee", "dead beef", "deadbeeg", "../x", "dead/beef"] {
            assert!(
                blob_key(&device_a(), bad).is_err(),
                "{bad:?} must not become a blob key"
            );
        }
        // The uppercase rejection has to say why, for the same reason the
        // device uuid's does.
        let err = blob_key(&device_a(), "DEADBEEF").expect_err("uppercase refused");
        let SyncError::MalformedBlobName { why, .. } = err else {
            panic!("expected MalformedBlobName");
        };
        assert!(why.contains("case-insensitive"), "got {why:?}");
    }

    #[test]
    fn a_temporary_key_sits_beside_its_target_and_carries_the_writers_uuid() {
        let a = device_a();
        let target = log_key(&a, 42).expect("formats");
        let temp = temp_key(&target, &a, 7);

        assert_eq!(temp, format!("{target}.{a}.7.tmp"));
        assert!(
            temp.starts_with(&device_prefix(&a)),
            "the temporary name must be inside the Nest root, beside its target, \
             or the link stops being atomic"
        );
        assert_ne!(
            temp,
            temp_key(&target, &device_b(), 7),
            "two devices publishing one key must not collide on the temporary name: \
             two Dibs processes on two Macs share no mutex"
        );
        assert_ne!(
            temp,
            temp_key(&target, &a, 8),
            "and neither must two attempts by one device"
        );
        assert!(
            recognise(&temp).is_none(),
            "a reader must ignore a publish in flight"
        );
    }

    /// DIBS-M58 criterion 5's attribution half: a leftover temporary is swept
    /// only by its owner, because sweeping a peer's would be one device
    /// deleting another's object while that device may still be mid-write.
    #[test]
    fn a_leftover_temporary_names_the_device_that_left_it() {
        let a = device_a();
        let b = device_b();
        let target = log_key(&a, 42).expect("formats");

        assert_eq!(temp_owner(&temp_key(&target, &a, 3)).as_ref(), Some(&a));
        assert_eq!(temp_owner(&temp_key(&target, &b, 3)).as_ref(), Some(&b));
        assert_ne!(
            temp_owner(&temp_key(&target, &b, 3)).as_ref(),
            Some(&a),
            "a device must not mistake a peer's leftover for its own"
        );

        // Things that are not ours, or not temporaries at all.
        for not_ours in [
            target.as_str(),
            ".DS_Store",
            "something.tmp",
            "a.b.tmp",
            "devices/a/log-000042.dibs.not-a-uuid.1.tmp",
        ] {
            assert_eq!(
                temp_owner(not_ours),
                None,
                "{not_ours:?} must not be attributed to a device"
            );
        }
    }

    #[test]
    fn the_registry_is_one_file_per_device_and_not_a_shared_one() {
        let a = device_a();
        let b = device_b();
        assert_eq!(
            registry_key(&a),
            "devices/3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d/registry.dibs"
        );
        assert_ne!(
            registry_key(&a),
            registry_key(&b),
            "two devices must not share a registry key — a shared key on a provider \
             with no conditional write is a lost update, not a conflict to resolve"
        );
        assert_eq!(registry_key(&a).matches(".dibs").count(), 1);
        // The registry is the one shape published by rename, and the only one.
        assert_eq!(
            recognise(&registry_key(&a))
                .expect("recognised")
                .publish(),
            Publish::Rename
        );
        for series in Series::all() {
            assert_eq!(
                recognise(&sealed_key(&a, series, 1).expect("formats"))
                    .expect("recognised")
                    .publish(),
                Publish::Link,
                "{series} is sealed and must be published by link(2)"
            );
        }
        assert_eq!(
            recognise(&blob_key(&a, "deadbeef").expect("formats"))
                .expect("recognised")
                .publish(),
            Publish::Link
        );
    }

    /// providers.md R15: every shape has one owner now, a blob's copy too — the Mac whose folder it
    /// is in.
    #[test]
    fn every_shape_has_one_owner() {
        let a = device_a();
        for key in [log_key(&a, 1).expect("formats"), registry_key(&a), retired_key(&a), blob_key(&a, "deadbeef").expect("formats")] {
            assert_eq!(recognise(&key).expect("recognised").exclusive_owner(), Some(&a), "{key}");
        }
    }
}
