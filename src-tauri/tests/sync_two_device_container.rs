//! Two processes, one folder: the container lane's device driver.
//!
//! Every test here is `#[ignore]`d and env-driven, because each one is **one
//! phase of a multi-process scenario** rather than a self-contained assertion.
//! They are not part of the local gate and must not be: a `#[test]` that needs
//! `DIBS_NEST` to point at a shared volume is a step in a script, not a unit
//! test. The script is
//! `experiments/sync-container/real-engine-on-linux.sh`.
//!
//! ```text
//!   docker run -v nest:/nest -e DIBS_ROLE=setup   … -- --ignored setup
//!   docker run -v nest:/nest -e DIBS_ROLE=studio  … -- --ignored device
//!   docker run -v nest:/nest -e DIBS_ROLE=laptop  … -- --ignored device
//!   docker run -v nest:/nest                        … -- --ignored verify
//! ```
//!
//! # What this proves that the single-process tests cannot
//!
//! `tests/sync_nest.rs` already drives two `LocalFolder` handles over one
//! directory, and that catches a key-composition mismatch. It cannot catch
//! anything that depends on **two operating-system processes** with no shared
//! memory, no shared mutex and no shared allocator: the `link(2)` `EEXIST` that
//! two publishers race for, a temporary filename two writers could collide on,
//! and the ordering a second process sees when the first is still mid-write.
//! `DIBS-M58`'s whole argument for a per-writer temporary name is about exactly
//! this — two of the app's processes on two Macs share no mutex — and a
//! single-process test cannot falsify it.
//!
//! # One secret, as the product has
//!
//! The Nest is sealed with ONE shared secret every one of the user's Macs holds
//! (`sync/crypto.rs`), so this lane mints one and both "devices" use it. **The
//! secret is written to a file in a throwaway container volume, as its recovery
//! code**, which stands in for the Keychain; `SyncSecrets` is the seam a real
//! build goes through and there is no Keychain in a Linux container.
//!
//! # The container writes nothing
//!
//! `DIBS_NEST` is a path inside a Docker volume. The repository is mounted
//! read-only, and the script checks `git status --porcelain` after every run.

// Through the library rather than `#[path]`, for the reason written out at length in
// `sync_nest.rs`: the source include compiled the sync module's own `#[cfg(test)] mod tests` into
// this binary as well, so the module's unit tests ran three times across the suite and every count
// quoted off it was an overstatement. Measured here: this target reported 172 passes before the
// change and reports its own handful after.
use dibs_lib::sync;

use std::collections::BTreeSet;
use std::path::PathBuf;

use sync::backend::local_folder::{FolderGuards, LocalFolder};
use sync::backend::Nest;
use sync::{codec, crypto, devices, keys, merge, publish, record, DeviceUuid};

/// Where the shared Nest is mounted.
fn nest_root() -> PathBuf {
    PathBuf::from(
        std::env::var("DIBS_NEST").expect("DIBS_NEST must name the shared volume's Nest root"),
    )
}

/// The Keychain stand-in: a file beside the Nest, not inside it.
///
/// Beside rather than inside on purpose. The Nest is replicated to every peer;
/// an identity inside it would be the private half travelling through the very
/// folder it exists to protect.
fn identity_path() -> PathBuf {
    PathBuf::from(
        std::env::var("DIBS_IDENTITY").expect("DIBS_IDENTITY must name the identity file"),
    )
}

fn role() -> String {
    std::env::var("DIBS_ROLE").unwrap_or_else(|_| "verify".to_string())
}

/// This container's stand-in for `ioreg -rd1 -c IOPlatformExpertDevice`.
///
/// Supplied by the script rather than read, because the whole point of the
/// derived device id is that it comes from the **hardware** — and two
/// containers on one host share a hardware id, which would collapse the
/// scenario into one device. The seam that makes this substitutable is
/// `sync::HostIdentity`.
fn hardware_id() -> String {
    std::env::var("DIBS_HARDWARE_ID").expect("DIBS_HARDWARE_ID must name this 'machine'")
}

fn load_identity() -> crypto::NestKey {
    let raw = std::fs::read_to_string(identity_path()).expect("the identity file must exist");
    let code = crypto::RecoveryCode::parse(raw.trim()).expect("a valid recovery code");
    crypto::NestKey::from_recovery_code(&code)
}

fn open_nest(device: DeviceUuid) -> LocalFolder {
    let root = nest_root();
    std::fs::create_dir_all(&root).expect("the volume is writable");
    LocalFolder::open(&root, device, &FolderGuards::default()).expect("the Nest root is usable")
}

/// Phase 1, run once: mint the user identity.
#[test]
#[ignore = "container lane: needs DIBS_IDENTITY and a shared volume"]
fn setup() {
    assert_eq!(role(), "setup", "wrong phase for this role");
    let key = crypto::NestKey::generate().expect("random");
    std::fs::write(identity_path(), key.expose_recovery_code().expose()).expect("writes the code");
    std::fs::create_dir_all(nest_root()).expect("creates the Nest root");
    // The key id is public and safe to print; the secret is not, and `NestKey`'s `Display`
    // refuses to.
    println!("key id: {}", key.key_id());
    println!("secret: {key}");
}

/// Phase 2, run once per "device": register, publish, and read.
///
/// Each device writes **only** under its own prefix, so the two containers can
/// run in either order or at the same time.
#[test]
#[ignore = "container lane: needs DIBS_ROLE, DIBS_HARDWARE_ID and a shared volume"]
fn device() {
    let identity = load_identity();
    let me = devices::derive_device_id(&hardware_id(), &identity);
    let nest = open_nest(me.clone());
    let role = role();
    println!("role={role} device_id={me}");

    // Register, by replacing this device's own self-assertion.
    let entry = devices::DeviceEntry {
        device_id: me.to_string(),
        name: role.clone(),
        app_version: "0.4.0".to_string(),
        format: 1,
        joined_at: "2026-10-08T09:00:00.000Z".to_string(),
        last_read_at: "2026-10-08T09:00:00.000Z".to_string(),
        head: devices::Head::default(),
        tells: devices::Tells::default(),
    };
    let plaintext = devices::encode_entry(&entry).expect("encodes");
    publish::publish(&nest, &me, &identity, &keys::registry_key(&me), &plaintext).expect("registers");

    // Publish one sealed log segment carrying this device's own clips, through
    // the real payload codec.
    let segment = publish::next_segment(&nest, &me, keys::Series::Log, 0)
        .expect("lists the Nest")
        .expect("the series is not full");
    let writes: Vec<record::Write1> = clips_for(&role)
        .iter()
        .map(|p| codec::encode(&record_for(p), None).expect("encodes"))
        .collect();
    let plaintext = record::encode_segment(me.as_record_id(), segment, &writes, true)
        .expect("encodes the segment");
    let key = keys::log_key(&me, segment).expect("formats the key");
    let published = publish::publish(&nest, &me, &identity, &key, &plaintext).expect("publishes the segment");
    println!("published {key} -> {published:?}");

    // And read everything that has arrived so far, which may be only our own.
    // A device that read nothing is still a device that worked; the ordering
    // between the two containers is the script's business, not this test's.
    let (segments, records) = read_all(&nest, &identity);
    println!("read {segments} segment(s), {records} record(s)");
    assert!(segments >= 1, "a device must at least read back its own segment");
}

/// THE MIGRATION ASSISTANT P0, as two real processes.
///
/// Run with the **same** `DIBS_HARDWARE_ID` as a device that has already
/// published, and with `DIBS_FORCE_SEGMENT` naming a segment number that
/// already exists. That is the state a cloned Mac is in: same hardware
/// fingerprint, same identity, same derived device id, and a local counter that
/// does not know what the Nest already holds.
///
/// Forced rather than raced, because a race is timing-dependent and this
/// property is not. `publish::next_segment` reads the Nest rather than local
/// state, so a *sequential* second run of the same device correctly allocates
/// the next number and never collides — which is the feature working, and is
/// why this phase has to construct the collision deliberately. The state being
/// tested is two processes that have each computed the same segment number
/// before either published.
#[test]
#[ignore = "container lane: needs a volume a device has already published to"]
fn clone_collision() {
    let identity = load_identity();
    let me = devices::derive_device_id(&hardware_id(), &identity);
    let nest = open_nest(me.clone());

    let segment: u32 = std::env::var("DIBS_FORCE_SEGMENT")
        .expect("DIBS_FORCE_SEGMENT must name an existing segment")
        .parse()
        .expect("a segment number");
    let key = keys::log_key(&me, segment).expect("formats");

    let before = nest
        .get(&key)
        .expect("the fixture requires that this key already hold a sealed segment");
    println!("colliding on {key} ({} bytes already there)", before.len());

    // A different PLAINTEXT under the same key: what a cloned Mac publishes.
    // `publish` opens what is there and compares plaintexts, which is how it
    // tells this from the same device resuming its own interrupted publish.
    let plaintext = record::encode_segment(
        me.as_record_id(),
        segment,
        &[record::Write1::new(
            record::KIND_CLIP,
            b"a clip the cloned Mac copied".to_vec(),
        )],
        true,
    )
    .expect("encodes");

    let outcome = publish::publish(&nest, &me, &identity, &key, &plaintext);
    println!("outcome: {outcome:?}");

    match outcome {
        Err(sync::SyncError::DeviceIdentityConflict { key: named }) => {
            assert_eq!(named, key, "the conflict must name the key");
        }
        other => panic!(
            "expected DeviceIdentityConflict, got {other:?}. Under a rename(2) publish this \
             would have reported success and destroyed a sealed segment of real history."
        ),
    }

    assert_eq!(
        nest.get(&key).expect("still readable"),
        before,
        "THE SEALED SEGMENT MUST BE BYTE-IDENTICAL TO BEFORE"
    );
    // And no leftover temporary in the user's folder.
    let leftovers: Vec<String> = nest
        .list("devices/")
        .expect("lists")
        .into_iter()
        .map(|o| o.key)
        .filter(|k| k.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "a refused publish left temporary files behind: {leftovers:?}"
    );
    println!("verified: the segment survived and no temporary was left behind");
}

/// Phase 3, run last: read both devices' logs and assert the merge.
#[test]
#[ignore = "container lane: needs a shared volume both devices have written to"]
fn verify() {
    let identity = load_identity();
    // The verifier is a third "machine" and derives a third device id, which it
    // never publishes under. That it can read everything without publishing is
    // itself the assertion that a reader needs no write access.
    let reader = devices::derive_device_id("VERIFIER", &identity);
    let nest = open_nest(reader);

    // Both devices registered, in two single-author files.
    let files: Vec<(String, Vec<u8>)> = nest
        .list(&keys::devices_prefix())
        .expect("lists")
        .into_iter()
        .filter(|o| matches!(keys::recognise(&o.key), Some(keys::Shape::Registry { .. })))
        .filter_map(|o| {
            let plaintext = crypto::open(&identity, &o.key, &nest.get(&o.key).ok()?).ok()?;
            Some((o.key, plaintext))
        })
        .collect();
    let registry = devices::read_registry(&files);
    assert_eq!(
        registry.len(),
        2,
        "both devices must be registered, one file each: {registry:?}"
    );
    assert!(registry.unreadable.is_empty(), "{:?}", registry.unreadable);
    assert!(
        !nest_root().join("meta/devices.json.dibs").exists(),
        "the struck shared registry file must not exist"
    );

    // Every segment replays cleanly and sits under the prefix its author
    // claims.
    let mut by_device: Vec<(DeviceUuid, Vec<merge::Record>)> = Vec::new();
    for object in nest.list("devices/").expect("lists") {
        let Some(keys::Shape::Sealed {
            device,
            series: keys::Series::Log,
            segment,
        }) = keys::recognise(&object.key)
        else {
            continue;
        };
        let plaintext =
            crypto::open(&identity, &object.key, &nest.get(&object.key).expect("reads")).expect("opens");
        let replay = record::replay(&plaintext);
        assert_eq!(
            replay.stop,
            record::Stop::Clean,
            "{} did not replay cleanly",
            object.key
        );
        let header = replay.header.expect("a sealed segment carries a header");
        assert_eq!(
            header.check_placement(device.as_record_id(), segment),
            Ok(()),
            "{}: author does not match the directory it was found in",
            object.key
        );
        by_device.push((device, replay.records.iter().map(|r| codec::decode(r).record).collect()));
    }
    assert_eq!(
        by_device.len(),
        2,
        "two devices published, so two log segments: {:?}",
        by_device.iter().map(|(d, _)| d.to_string()).collect::<Vec<_>>()
    );

    // THE CONVERGENCE ASSERTION. Build the record set in both arrival orders
    // and require the same resolved state — which is what two Macs polling
    // independently actually produce.
    let mut records = Vec::new();
    for (device, decoded) in &by_device {
        for (ordinal, record) in decoded.iter().enumerate() {
            records.push((merge::RecordId::new(device.as_str(), 0, ordinal as u32), record.clone()));
        }
    }
    let forwards = merge::merge(&records);
    records.reverse();
    let backwards = merge::merge(&records);

    assert_eq!(
        merge::first_difference(&forwards, &backwards),
        None,
        "the two arrival orders reached different histories"
    );
    // DIBS-M66 criterion 5: establish the comparison can fail before believing
    // the agreement it just reported.
    assert!(
        merge::first_difference(&forwards, &merge::merge(&records[..1])).is_some(),
        "a comparison that cannot fail is not a comparison"
    );

    // Identical bytes copied on both devices are ONE clip whose counts sum.
    let shared = forwards
        .clips
        .get("shared-hash")
        .expect("the clip both devices copied");
    assert_eq!(
        shared.copy_count(),
        3,
        "2 on one device and 1 on the other is 3, not 6 and not 2"
    );
    assert_eq!(shared.first_copied_at, "2026-10-08T08:00:00.000Z", "a min");
    assert_eq!(shared.last_copied_at, "2026-10-08T09:30:00.000Z", "a max");
    // Renamed on both at an equal stamp: one name, and both orders agree on it.
    assert_eq!(
        shared.label.value,
        backwards
            .clips
            .get("shared-hash")
            .expect("the clip")
            .label
            .value,
        "an equal stamp must break on the device id, not on arrival order"
    );
    // Each device's own clip survives too.
    assert!(forwards.clips.contains_key("studio-only"));
    assert!(forwards.clips.contains_key("laptop-only"));
    assert_eq!(forwards.clips.len(), 3);

    println!("verified: {} clips, convergent in both orders", forwards.clips.len());
}

// ---------------------------------------------------------------------------
// The scenario's data. Deliberately tiny and declarative.
// ---------------------------------------------------------------------------

/// What each role copies. The first entry is the same **content hash** on both
/// devices, which is the diverge-and-converge case; the second is that device's
/// own.
fn clips_for(role: &str) -> Vec<String> {
    match role {
        "studio" => vec![
            "shared-hash|2|2026-10-08T09:30:00.000Z|deploy token|studio".to_string(),
            "studio-only|1|2026-10-08T09:00:00.000Z||studio".to_string(),
        ],
        "laptop" => vec![
            "shared-hash|1|2026-10-08T08:00:00.000Z|the token|laptop".to_string(),
            "laptop-only|1|2026-10-08T08:30:00.000Z||laptop".to_string(),
        ],
        other => panic!("unknown role {other:?}: expected studio or laptop"),
    }
}

/// One of the scenario's lines as the merge record a capture would publish. The bytes on the wire
/// are the real codec's (`sync/codec.rs`).
fn record_for(payload: &str) -> merge::Record {
    let parts: Vec<&str> = payload.split('|').collect();
    let (hash, count, at, label, device) = (
        parts[0],
        parts[1].parse::<u64>().expect("a count"),
        parts[2],
        parts[3],
        parts[4],
    );
    let _ = device;
    merge::Record::Insert(Box::new(merge::Insert {
        hash: hash.to_string(),
        // The id is per-device, which is what DIBS-M62 criterion 4 resolves.
        id: format!("{hash}-{}", &parts[4][..3]),
        copy_count: count,
        incarnation: 0,
        first_copied_at: at.to_string(),
        last_copied_at: at.to_string(),
        existence_lamport: 1,
        utis: BTreeSet::from(["public.utf8-plain-text".to_string()]),
        preview: label.to_string(),
        provenance: merge::Provenance::default(),
        pinned: false,
        pin_alias: None,
        meta_json: if label.is_empty() {
            "{}".to_string()
        } else {
            format!("{{\"label\":\"{label}\"}}")
        },
    }))
}

/// Read every log segment this reader can open, returning (segments, records).
fn read_all(nest: &LocalFolder, identity: &crypto::NestKey) -> (usize, usize) {
    let mut segments = 0usize;
    let mut records = 0usize;
    for object in nest.list("devices/").expect("lists") {
        if !matches!(
            keys::recognise(&object.key),
            Some(keys::Shape::Sealed {
                series: keys::Series::Log,
                ..
            })
        ) {
            continue;
        }
        let Ok(bytes) = nest.get(&object.key) else {
            continue;
        };
        // A peer's segment that is still arriving is not an error, and a
        // segment sealed to a key we do not hold is not one either.
        let Ok(plaintext) = crypto::open(identity, &object.key, &bytes) else {
            continue;
        };
        let replay = record::replay(&plaintext);
        if replay.stop.is_damage() {
            panic!("{} reported damage: {:?}", object.key, replay.stop);
        }
        segments += 1;
        records += replay.records.len();
    }
    (segments, records)
}
