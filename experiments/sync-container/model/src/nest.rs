//! The Nest layout, the publisher and the reader. This is the only module that touches a
//! filesystem, which is why `merge.rs` can be pure.
//!
//! LAYOUT, from `DIBS-M56` and design §16.1:
//!   devices/<uuid>/log-NNNNNN.age      appended to by exactly one device, ever
//!   devices/<uuid>/snapshot-NNNNNN.age published by exactly one device, ever
//!   blobs/<name>.age                   written by ANY device, write-once, content-addressed
//!   meta/devices.json.age              written by ANY device — the one mutable object in the Nest
//!
//! TWO DELIBERATE DIFFERENCES FROM THE REAL THING, both of which a reader must hold on to:
//!
//!   1. THE FILES ARE NOT ENCRYPTED. The `.age` suffix is kept because the FILENAME SHAPE is part
//!      of what is under test (`DIBS-M56` criterion 7's `log-000042 2.age` conflict copy), but the
//!      bytes inside are the plaintext framing from `framing.rs`. Nothing here says anything about
//!      whether Dibs's crypto is right. `chunk.rs` models the one property of the crypto layer
//!      that changes an acceptance criterion, and nothing else.
//!   2. THE BLOB NAME IS NOT AN HMAC. `DIBS-M61` resolves the design's own contradiction three
//!      statements to one IN FAVOUR OF an HMAC of the content hash under the sync key, not a raw
//!      SHA-256 — "otherwise an observer could confirm whether you copied a known file by hashing
//!      it themselves". This model has no key, so it writes `blobs/<opaque>.age` with a
//!      caller-supplied opaque name and refuses to compute one, so that nobody can copy a raw-hash
//!      filename out of this file.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::framing::{replay, Replay, Stop};
use crate::record::{decode_record, Record, RecordId};

pub const SEGMENT_CEILING: u32 = 999_999;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixEntry {
    pub prefix: String,
    /// `DIBS-M56` criterion 5: exactly one of the three entries carries `true`, and that is the whole
    /// answer to "can another device overwrite my work".
    pub second_writer_possible: bool,
}

/// `DIBS-M56` criterion 5: exactly 3 entries, and `meta/` marked as the one on which a second writer
/// is possible.
pub fn writable_prefixes(device: &str) -> Vec<PrefixEntry> {
    vec![
        PrefixEntry { prefix: format!("devices/{device}/"), second_writer_possible: false },
        PrefixEntry { prefix: "blobs/".to_string(), second_writer_possible: false },
        PrefixEntry { prefix: "meta/".to_string(), second_writer_possible: true },
    ]
}

/// `DIBS-M56` criterion 1 and 4: six digits, zero padded, and a counter at the ceiling is rejected
/// rather than formatted.
pub fn log_key(device: &str, counter: u32) -> Result<String, String> {
    if counter > SEGMENT_CEILING {
        return Err(format!("segment counter {counter} is above the {SEGMENT_CEILING} ceiling"));
    }
    Ok(format!("devices/{device}/log-{counter:06}.age"))
}

pub fn snapshot_key(device: &str, counter: u32) -> Result<String, String> {
    if counter > SEGMENT_CEILING {
        return Err(format!("segment counter {counter} is above the {SEGMENT_CEILING} ceiling"));
    }
    Ok(format!("devices/{device}/snapshot-{counter:06}.age"))
}

pub fn blob_key(opaque_name: &str) -> String {
    format!("blobs/{opaque_name}.age")
}

/// `DIBS-M56` criterion 2: a write outside this device's own prefixes is rejected BEFORE any byte
/// reaches the backend, and the rejection names the key. A convention is something a later caller
/// can bypass; this is a guard.
pub fn guard(device: &str, key: &str) -> Result<(), String> {
    if writable_prefixes(device).iter().any(|p| key.starts_with(&p.prefix)) {
        return Ok(());
    }
    Err(format!("refused to write {key}: outside this device's writable prefixes"))
}

/// `DIBS-M58` criterion 1: the temporary name carries the DEVICE id, because one fixed temporary
/// name in a folder two Macs write would put two writers on one path — the exact thing `DIBS-M56`
/// exists to forbid, reintroduced by the mechanism meant to protect it.
pub fn temp_name(key: &str, device: &str) -> String {
    format!("{key}.{device}.tmp")
}

fn abs(root: &Path, key: &str) -> PathBuf {
    root.join(key)
}

/// Write-then-rename. `DIBS-M58` criteria 2, 3, 4 and 6: one write to a temporary key in the
/// TARGET'S OWN DIRECTORY, then one rename; never a write to the target key.
pub fn publish(root: &Path, device: &str, key: &str, bytes: &[u8]) -> Result<(), String> {
    guard(device, key)?;
    let target = abs(root, key);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = abs(root, &temp_name(key, device));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    fs::rename(&tmp, &target).map_err(|e| format!("rename to {key}: {e}"))?;
    Ok(())
}

/// `DIBS-M56` criterion 3: a blob key that already holds the SAME bytes is not written again and the
/// operation reports success; the same key with DIFFERENT bytes is rejected rather than performed,
/// because overwriting is the one outcome that destroys another device's data.
#[derive(Debug, PartialEq, Eq)]
pub enum BlobWrite {
    Written,
    SkippedIdentical,
}

pub fn publish_blob(root: &Path, device: &str, key: &str, bytes: &[u8]) -> Result<BlobWrite, String> {
    let target = abs(root, key);
    if target.exists() {
        let existing = fs::read(&target).map_err(|e| format!("{key}: {e}"))?;
        if existing == bytes {
            return Ok(BlobWrite::SkippedIdentical);
        }
        return Err(format!(
            "refused to overwrite {key}: it holds {} bytes that differ from the {} offered",
            existing.len(),
            bytes.len()
        ));
    }
    publish(root, device, key, bytes)?;
    Ok(BlobWrite::Written)
}

/// Append to this device's own live segment. An APPEND rather than a publish, because an active log
/// is the one object in the Nest that is written to more than once — which is what creates the
/// truncated tail the format exists to survive. `half_a_record` exists so the harness can leave the
/// file in exactly that state from a real process.
pub fn append(root: &Path, device: &str, counter: u32, bytes: &[u8], truncate_to: Option<usize>) -> Result<usize, String> {
    let key = log_key(device, counter)?;
    guard(device, &key)?;
    let path = abs(root, &key);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let fresh = !path.exists();
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut payload: Vec<u8> = Vec::new();
    if fresh {
        payload.extend_from_slice(&crate::framing::file_header());
    }
    let slice = match truncate_to {
        None => bytes,
        Some(n) => &bytes[..n.min(bytes.len())],
    };
    payload.extend_from_slice(slice);
    f.write_all(&payload).map_err(|e| format!("{}: {e}", path.display()))?;
    f.sync_all().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(payload.len())
}

/// Seal a segment: append the 8-byte trailer that says "this device is finished with this file".
/// PROPOSED BY THIS HARNESS AND BY NO SPEC. It is what lets a reader classify a shortfall as damage
/// rather than as an unarrived tail — see `framing.rs`'s module comment and the byte-identity proof
/// in its tests. A device seals a segment when it rolls to the next one.
pub fn seal_segment(root: &Path, device: &str, counter: u32) -> Result<(), String> {
    let key = log_key(device, counter)?;
    guard(device, &key)?;
    let path = abs(root, &key);
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(crate::framing::SEAL_TRAILER).map_err(|e| format!("{}: {e}", path.display()))?;
    f.sync_all().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------------------------

/// `DIBS-M56` criterion 7's filename discipline, split the way this harness recommends splitting it:
/// an unknown shape is ignored SILENTLY, and a NEAR MISS of a known shape is ignored AND REPORTED,
/// because a near miss means bytes exist that Dibs is choosing not to read. `log-000042 2.age` is
/// an iCloud conflict copy and `.DS_Store` is not, and treating them the same loses records quietly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameShape {
    Log(u32),
    Snapshot(u32),
    Temp,
    NearMiss(String),
    Unknown,
}

pub fn classify(name: &str) -> NameShape {
    if let Some(rest) = name.strip_prefix("log-") {
        if let Some(digits) = rest.strip_suffix(".age") {
            if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
                return NameShape::Log(digits.parse().unwrap_or(0));
            }
        }
        if name.ends_with(".tmp") {
            return NameShape::Temp;
        }
        return NameShape::NearMiss(format!("{name} looks like a log segment and is not one"));
    }
    if let Some(rest) = name.strip_prefix("snapshot-") {
        if let Some(digits) = rest.strip_suffix(".age") {
            if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
                return NameShape::Snapshot(digits.parse().unwrap_or(0));
            }
        }
        if name.ends_with(".tmp") {
            return NameShape::Temp;
        }
        return NameShape::NearMiss(format!("{name} looks like a snapshot and is not one"));
    }
    if name.ends_with(".tmp") {
        return NameShape::Temp;
    }
    if name.ends_with(".age") {
        return NameShape::NearMiss(format!("{name} ends in .age and matches no known shape"));
    }
    NameShape::Unknown
}

#[derive(Debug, Default)]
pub struct Pull {
    pub records: Vec<(RecordId, Record)>,
    /// One line per segment read, with its stop reason. This is the raw material for a status
    /// surface; `DIBS-M72` has eight variants and none of them is a merge outcome.
    pub notes: Vec<String>,
    pub segments_read: usize,
    pub devices_seen: Vec<String>,
}

/// Read every device's log. `resume` maps `"<device>/<segment>"` to the number of records already
/// consumed from it, which is `DIBS-M67`'s resume point — taken from the record COUNT and not from a
/// byte offset, which is criterion 2's whole assertion.
pub fn pull(root: &Path, resume: &mut BTreeMap<String, u32>) -> Pull {
    let mut out = Pull::default();
    let devices_dir = root.join("devices");
    let mut device_names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&devices_dir) {
        for e in entries.flatten() {
            if e.path().is_dir() {
                device_names.push(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    device_names.sort();
    out.devices_seen = device_names.clone();

    for device in &device_names {
        let dir = devices_dir.join(device);
        let mut segments: Vec<(u32, PathBuf)> = Vec::new();
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                match classify(&name) {
                    NameShape::Log(n) => segments.push((n, e.path())),
                    NameShape::Snapshot(_) | NameShape::Temp | NameShape::Unknown => {}
                    NameShape::NearMiss(why) => out
                        .notes
                        .push(format!("IGNORED-AND-REPORTED {device}: {why}")),
                }
            }
        }
        segments.sort();
        for (counter, path) in segments {
            let bytes = match fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    out.notes.push(format!("UNREADABLE {device}/{counter:06}: {e}"));
                    continue;
                }
            };
            let r: Replay = replay(&bytes);
            out.segments_read += 1;
            let key = format!("{device}/{counter:06}");
            let already = *resume.get(&key).unwrap_or(&0);
            for raw in &r.records {
                if raw.ordinal < already {
                    continue;
                }
                let id = RecordId { device: device.clone(), segment: counter, ordinal: raw.ordinal };
                out.records.push((id, decode_record(raw.kind, &raw.payload)));
            }
            // The resume point is the number of WHOLE VERIFIED records, so the record the reader
            // attempted and the file's byte length are both excluded — `DIBS-M67` criterion 2 names
            // both of those as the answers that lose a record permanently.
            resume.insert(key.clone(), r.records.len() as u32);
            out.notes.push(match &r.stop {
                Stop::Clean { sealed } => format!(
                    "OK {key}: {} record(s), {} bytes, sealed={sealed}",
                    r.records.len(),
                    bytes.len()
                ),
                Stop::TruncatedTail { at_offset, missing_bytes } => format!(
                    "NOT-ARRIVED-YET {key}: {} whole record(s), tail at byte {at_offset} short by {missing_bytes}",
                    r.records.len()
                ),
                Stop::AmbiguousShortfall { at_offset, declared, available } => format!(
                    "NOT-ARRIVED-YET(AMBIGUOUS) {key}: {} whole record(s), a record at byte {at_offset} declares {declared} and {available} are here",
                    r.records.len()
                ),
                Stop::Damaged { at_offset, reason } => format!(
                    "DAMAGED {key}: {} whole record(s), then {reason} at byte {at_offset}",
                    r.records.len()
                ),
                Stop::UnsupportedFormat { got } => {
                    format!("FUTURE-DEVICE {key}: format {got} is newer than this build")
                }
            });
        }
    }

    // The junk census. Zotero's knowledge base warns that conflicted copies in a cloud folder
    // "would quickly proliferate"; a reader that ignores unknown names silently accumulates them
    // with nothing to show the user.
    for sub in ["blobs", "meta", ""] {
        let dir = if sub.is_empty() { root.to_path_buf() } else { root.join(sub) };
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if let NameShape::NearMiss(why) = classify(&name) {
                    if sub == "blobs" || sub == "meta" {
                        continue; // blob and registry names are opaque by design
                    }
                    out.notes.push(format!("IGNORED-AND-REPORTED root: {why}"));
                }
            }
        }
    }

    out.notes.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DIBS-M56` criterion 1: six digits, zero padded. Not `log-42.age`, not `log-0000042.age`.
    #[test]
    fn m56_c1_the_key_is_six_digits_zero_padded() {
        let k = log_key("3f2a", 42).unwrap();
        assert_eq!(k, "devices/3f2a/log-000042.age");
        assert!(log_key("3f2a", 1).unwrap().ends_with("log-000001.age"));
        assert_ne!(k, "devices/3f2a/log-42.age");
        assert_ne!(k, "devices/3f2a/log-0000042.age");
    }

    /// `DIBS-M56` criterion 2: a write to another device's prefix is refused and the refusal names
    /// the key.
    #[test]
    fn m56_c2_a_write_into_another_devices_prefix_is_refused_by_name() {
        let err = guard("device-a", "devices/device-b/log-000001.age").unwrap_err();
        assert!(err.contains("devices/device-b/log-000001.age"), "{err}");
        assert!(guard("device-a", "devices/device-a/log-000001.age").is_ok());
        assert!(guard("device-a", "blobs/opaque.age").is_ok());
        assert!(guard("device-a", "meta/devices.json.age").is_ok());
    }

    /// `DIBS-M56` criterion 4: the keys sort as strings in the same order as the counters sort as
    /// integers, and the ceiling is a rejection rather than a seventh digit.
    #[test]
    fn m56_c4_string_order_matches_integer_order_and_the_ceiling_is_refused() {
        let mut keys: Vec<String> = [9u32, 10, 99, 100].iter().map(|c| log_key("d", *c).unwrap()).collect();
        let expected = keys.clone();
        keys.sort();
        assert_eq!(keys, expected);
        assert!(log_key("d", 1_000_000).is_err());
        assert!(log_key("d", 999_999).is_ok());
    }

    /// `DIBS-M56` criterion 5: exactly 3 entries, exactly one of them marked.
    #[test]
    fn m56_c5_the_writable_prefix_set_holds_three_entries_and_names_the_one_exception() {
        let p = writable_prefixes("abc");
        assert_eq!(p.len(), 3);
        let shared: Vec<&PrefixEntry> = p.iter().filter(|e| e.second_writer_possible).collect();
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].prefix, "meta/");
        assert!(!p.iter().any(|e| e.prefix.starts_with("devices/") && e.prefix != "devices/abc/"));
    }

    /// `DIBS-M56` criterion 7, split. The conflict copy is a NEAR MISS and is reported; `.DS_Store`
    /// is unknown and is silent. Both are ignored by the replay.
    #[test]
    fn m56_c7_a_conflict_copy_is_reported_and_a_ds_store_is_not() {
        assert_eq!(classify("log-000042.age"), NameShape::Log(42));
        assert_eq!(classify("snapshot-000007.age"), NameShape::Snapshot(7));
        assert_eq!(classify("log-000042.age.device-a.tmp"), NameShape::Temp);
        assert_eq!(classify(".DS_Store"), NameShape::Unknown);
        assert!(matches!(classify("log-000042 2.age"), NameShape::NearMiss(_)));
        assert!(matches!(
            classify("log-000042.sync-conflict-20261008-120000-ABCDEF.age"),
            NameShape::NearMiss(_)
        ));
        assert!(matches!(classify("log-42.age"), NameShape::NearMiss(_)));
    }

    /// `DIBS-M58` criterion 1: the temporary name carries the device id and sits beside its target.
    #[test]
    fn m58_c1_the_temporary_name_is_per_device_and_in_the_targets_own_directory() {
        let key = "devices/A/log-000007.age";
        let a = temp_name(key, "A");
        let b = temp_name(key, "B");
        assert_eq!(a, "devices/A/log-000007.age.A.tmp");
        assert_ne!(a, b);
        assert_eq!(
            Path::new(&a).parent().unwrap(),
            Path::new(key).parent().unwrap(),
            "a temporary file in another directory is not a rename away from its target"
        );
    }

    /// `DIBS-M56` criterion 3, all three readings separated: skip on identical bytes, reject on
    /// different bytes, write when absent.
    #[test]
    fn m56_c3_a_blob_is_written_once_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!("dibs-sync-model-blob-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let key = blob_key("opaque-name");
        assert_eq!(publish_blob(&root, "A", &key, b"bytes").unwrap(), BlobWrite::Written);
        assert_eq!(publish_blob(&root, "A", &key, b"bytes").unwrap(), BlobWrite::SkippedIdentical);
        let err = publish_blob(&root, "B", &key, b"other").unwrap_err();
        assert!(err.contains("refused to overwrite"), "{err}");
        assert_eq!(fs::read(root.join(&key)).unwrap(), b"bytes");
        let _ = fs::remove_dir_all(&root);
    }
}
