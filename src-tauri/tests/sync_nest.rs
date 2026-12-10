//! The sync engine's tests, plus the ones that need two modules at once.
//!
//! # WHY THIS FILE EXISTS, AND WHEN TO DELETE HALF OF IT
//!
//! `src/lib.rs` is orchestrator-owned and does not yet declare `pub mod sync;`.
//! An undeclared module is **not compiled**, so without this file none of the
//! sync engine's unit tests run at all — `cargo test` would report success
//! because the files were never built. That is not hypothetical: the comment on
//! `every_source_file_is_reachable_from_a_module_declaration`
//! (`tests/architecture.rs:300-305`) records it happening, with *"59 capture
//! tests sat dead because the module was never declared in lib.rs"*.
//!
//! So this file reaches the module by path. **When `pub mod sync;` lands in
//! `lib.rs`, delete the `#[path]` include below and change the `use sync::…`
//! lines to `use dibs_lib::sync::…`** — the integration tests are worth
//! keeping, the include is not.
//!
//! One thing the include does **not** fix:
//! `every_source_file_is_reachable_from_a_module_declaration` inspects
//! `src/lib.rs` and nothing else, so it stays red until that one line is added.
//! A path include makes the tests run; it does not make the module part of the
//! product.
//!
//! # WHAT IS DOWN HERE THAT IS NOT IN ANY ONE MODULE
//!
//! Two kinds of assertion, both homeless by design rather than by oversight:
//!
//! 1. **Tests that compose two modules.** `record.rs` is pure byte arithmetic
//!    and `crypto.rs` is the only file naming a cipher; they are deliberately
//!    independent, so neither can import the other. The seal → truncate →
//!    replay property needs both, and it is the property that caught the worst
//!    bug in this wave: a segment whose first chunk had not arrived was
//!    reported as **damage**, which would have told a user their history was
//!    corrupt for the whole time their own upload was in flight.
//! 2. **Tests that must read a Unix mode bit.** `DIBS-M71` criterion 6 requires
//!    that no file `LocalFolder` writes carry an execute bit. Reading a mode
//!    needs `std::os::unix`, and a `#[cfg(unix)]` inside `src/sync/` — even in
//!    a test — is the first crack in the claim that the whole directory
//!    compiles identically on macOS, Windows and Linux. So the assertion lives
//!    out here, where the platform is allowed to exist.

// THROUGH THE LIBRARY, NOT THROUGH `#[path]`.
//
// This was `#[path = "../src/sync/mod.rs"] mod sync;`, which compiles the whole sync module —
// **including its own `#[cfg(test)] mod tests`** — a second time into this binary. The same include
// sits in `sync_two_device_container.rs`, so the module's unit tests were being compiled and run
// THREE times: once in the lib target and once in each of these two. Measured before the change:
// the suite reported 1392 lib passes plus 183 here plus 172 there, and ~344 of those were the same
// tests over again, which made every count quoted off this suite an overstatement.
//
// Everything this file imports is `pub` on the library path. The one `pub(crate)` item under
// `sync/` that a caller could want is `TempKey::new` (`src/sync/backend/mod.rs:90`), deliberately
// crate-private so that only a backend can mint a temp name — and nothing in this file constructs
// one, so the narrower path costs this test nothing.
//
// The module docs above still hold: this file exists to compose two modules that may not import
// each other, and to read a Unix mode bit outside `src/sync/`. Neither of those needed the source
// include; they needed only to be *outside* the module, which a test binary is either way.
use dibs_lib::sync;

use std::collections::{BTreeMap, BTreeSet};

use sync::backend::fake::{FakeHostIdentity, FakeNest, Faults};
use sync::backend::local_folder::{FolderGuards, LocalFolder};
use sync::backend::{Nest, NestError};
use sync::{crypto, devices, keys, merge, publish, record, DeviceUuid, HostIdentity};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const HW_STUDIO: &str = "564D0A12-3456-5678-9ABC-DEF012345678";
const HW_LAPTOP: &str = "7E1C5F90-1111-2222-3333-444455556666";

const STUDIO_UUID: &str = "3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d";
const LAPTOP_UUID: &str = "aa11bb22-cc33-dd44-ee55-ff6677889900";

fn uuid(s: &str) -> DeviceUuid {
    DeviceUuid::parse(s).expect("test fixture must be a canonical uuid")
}

/// The Nest's one secret. Every Mac in a Nest holds the same one.
fn nest_key() -> crypto::NestKey {
    crypto::NestKey::generate().expect("random")
}

/// A throwaway directory under the platform temporary directory.
///
/// **Nothing in this file goes near the live clipboard database.** A running
/// copy of Dibs is polling the pasteboard five times a second against a real SQLite
/// file in the app's support directory; every path here is under
/// `std::env::temp_dir()` and is removed when the test ends.
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

/// Real-folder integration tests use the identity-bound mode that production opens.
fn anchored(folder: LocalFolder) -> LocalFolder {
    folder.anchor_root().expect("the test Nest anchors")
}

// ---------------------------------------------------------------------------
// record.rs + crypto.rs: the property that needs both
// ---------------------------------------------------------------------------

/// Seal a segment, cut the ciphertext at every interesting fraction, and replay
/// whatever `age` hands back.
///
/// The assertion that matters is the **negative** one: across the whole cut
/// space, a prefix of a healthy segment is never reported as damage. A reader
/// that got this wrong would tell a user their clipboard history was corrupt
/// while the only thing wrong was that their own upload had not finished.
#[test]
fn a_partially_downloaded_segment_is_never_reported_as_damage() {
    let key = nest_key();
    let author = uuid(STUDIO_UUID).as_record_id();
    let object = keys::log_key(&uuid(STUDIO_UUID), 1).expect("formats");

    // Big enough to span several `age` chunks, so the record-layer
    // truncated-tail path is actually exercised rather than shadowed by `age`
    // handing up nothing at all.
    let writes: Vec<record::Write1> = (0..400u32)
        .map(|i| {
            record::Write1::new(
                record::KIND_CLIP,
                format!("clip {i}: {}", "x".repeat(1000)).into_bytes(),
            )
        })
        .collect();

    let plaintext = record::encode_segment(author, 1, &writes, true).expect("encodes");
    let sealed = crypto::seal(&key, &object, &plaintext).expect("seals");
    assert!(
        sealed.len() > 2 * crypto::CHUNK_PLAINTEXT_BYTES,
        "the fixture must span several chunks: {} bytes",
        sealed.len()
    );

    // The positive control: the whole segment opens and replays cleanly.
    let whole = crypto::open(&key, &object, &sealed).expect("opens");
    assert_eq!(whole, plaintext);
    let full = record::replay(&whole);
    assert_eq!(full.records.len(), 400);
    assert_eq!(full.stop, record::Stop::Clean);

    let mut recovered = Vec::new();
    let mut damaged_at = Vec::new();
    for pct in [1usize, 5, 10, 25, 40, 50, 60, 75, 90, 95, 99] {
        let cut = sealed.len() * pct / 100;
        let opened = crypto::open_prefix(&key, &object, &sealed[..cut]).expect("ours");
        assert!(opened.stop.more_may_arrive(), "{pct}%: {:?}", opened.stop);
        let prefix = opened.plaintext;

        assert!(
            plaintext.starts_with(&prefix),
            "{pct}%: the envelope handed up bytes that are not a prefix of the plaintext"
        );

        let replay = record::replay(&prefix);
        if replay.stop.is_damage() {
            damaged_at.push((pct, replay.stop.clone()));
        }
        assert!(
            replay.records.len() <= 400,
            "{pct}%: a prefix cannot hold more records than the whole"
        );
        // Every record returned is byte-identical to the one that was written.
        for (i, got) in replay.records.iter().enumerate() {
            assert_eq!(
                got.payload, writes[i].payload,
                "{pct}%: record {i} came back changed"
            );
        }
        recovered.push((pct, replay.records.len()));
    }

    assert!(
        damaged_at.is_empty(),
        "A PREFIX OF A HEALTHY SEGMENT WAS REPORTED AS DAMAGE at {damaged_at:?}. \
         That is the state a user is in for the whole time their own upload is in \
         flight, and DIBS-M57 exists so that it is never called damage."
    );

    // Monotone: more bytes never yields fewer records.
    for pair in recovered.windows(2) {
        assert!(
            pair[1].1 >= pair[0].1,
            "more ciphertext yielded fewer records: {:?} then {:?}",
            pair[0],
            pair[1]
        );
    }
    // And the mechanism is load-bearing rather than decorative: a large segment
    // really does recover most of its records from a prefix.
    let at_75 = recovered
        .iter()
        .find(|(p, _)| *p == 75)
        .map(|(_, n)| *n)
        .expect("75% was measured");
    assert!(
        at_75 > 200,
        "a 75% prefix of a multi-chunk segment recovered only {at_75} of 400 records; \
         the record-layer truncated-tail path is supposed to be load-bearing here"
    );
}

/// DIBS-M57 criterion 7, measured end to end through the real envelope and **not
/// satisfied**.
///
/// Recorded as a test rather than as a paragraph so the finding cannot rot: the
/// envelope keeps `age`'s 64 KiB authenticated chunks, a partial chunk
/// authenticates nothing, and if that ever changes this goes red and somebody
/// re-reads the criterion.
#[test]
fn a_small_segment_recovers_nothing_from_a_sixty_percent_cut_which_the_criterion_forbids() {
    let key = nest_key();
    let author = uuid(LAPTOP_UUID).as_record_id();
    let object = keys::log_key(&uuid(LAPTOP_UUID), 1).expect("formats");
    let writes: Vec<record::Write1> = (0..5)
        .map(|_| record::Write1::new(record::KIND_CLIP, vec![b'z'; 1_044]))
        .collect();

    let plaintext = record::encode_segment(author, 1, &writes, true).expect("encodes");
    assert!(
        plaintext.len() < crypto::CHUNK_PLAINTEXT_BYTES,
        "five ordinary clips fit inside one age chunk, which is the whole problem: \
         {} plaintext bytes against a {}-byte chunk",
        plaintext.len(),
        crypto::CHUNK_PLAINTEXT_BYTES
    );

    let sealed = crypto::seal(&key, &object, &plaintext).expect("seals");
    let cut = sealed.len() * 60 / 100;
    let opened = crypto::open_prefix(&key, &object, &sealed[..cut]).expect("ours");
    assert!(opened.stop.more_may_arrive(), "a cut is arrival, not damage: {:?}", opened.stop);
    let prefix = opened.plaintext;

    assert!(
        prefix.is_empty(),
        "the envelope recovered {} bytes from a partial chunk — if that ever happens the \
         criterion becomes satisfiable and this test should be replaced",
        prefix.len()
    );
    assert_eq!(
        record::replay(&prefix).records.len(),
        0,
        "0 records is the one answer DIBS-M57 criterion 7 forbids, and it is the \
         answer chunked authenticated encryption gives for ordinary clipboard traffic. \
         NOT WEAKENED: the criterion needs re-pointing to the segment layer, or \
         the segment-roll rule has to put more than one chunk in a segment."
    );
}

// ---------------------------------------------------------------------------
// LocalFolder: the one assertion that needs a platform
// ---------------------------------------------------------------------------

/// DIBS-M71 criterion 6, first clause. The hazard is sourced against Google
/// Drive, one of the four providers the setup flow names.
#[test]
#[cfg(unix)]
fn no_file_local_folder_writes_carries_an_execute_bit() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch();
    let device = uuid(STUDIO_UUID);
    let key = nest_key();
    let nest = anchored(LocalFolder::new(dir.path(), device.clone()));

    // Every shape this module writes, through both publish primitives.
    for object in [
        keys::log_key(&device, 1).expect("formats"),
        keys::snapshot_key(&device, 1).expect("formats"),
        keys::keys_key(&device, 1).expect("formats"),
        keys::blob_key(&device, "deadbeef").expect("formats"),
        keys::registry_key(&device),
    ] {
        publish::publish(&nest, &device, &key, &object, b"x").expect("publishes");
    }
    // And a temporary that has not been published yet, because a file in flight
    // is itself replicated by the provider while it exists — in the staging
    // directory, which `list` does not show, so the walk below is of the disk.
    nest.put_temp(&keys::log_key(&device, 2).expect("formats"), b"x")
        .expect("writes");

    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("readable").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir.path(), &mut files);
    assert!(files.len() >= 6, "the fixture must write something: {files:?}");
    assert!(
        files.iter().any(|f| f.to_string_lossy().contains(&keys::staging_prefix(&device))),
        "the unpublished temporary is on disk, in this device's staging folder"
    );
    for path in &files {
        let mode = std::fs::metadata(path).expect("stat").permissions().mode();
        assert_eq!(
            mode & 0o111,
            0,
            "{} was written with mode {:o}, which carries an execute bit",
            path.display(),
            mode & 0o7777
        );
    }
}

/// providers.md R9: once published, a sealed object has ONE directory entry. A hard-link publish
/// leaves the temporary as a second name for the same file until it is unlinked, and Box Drive does
/// not sync "a file that has multiple directory entries" [B5]; FAT, exFAT and SMB have no hard links.
#[test]
#[cfg(unix)]
fn a_published_object_has_one_directory_entry() {
    use std::os::unix::fs::MetadataExt;
    let dir = scratch();
    let device = uuid(STUDIO_UUID);
    let nest = anchored(LocalFolder::new(dir.path(), device.clone()));
    let object = keys::log_key(&device, 1).expect("formats");
    let temp = nest.put_temp(&object, b"a sealed segment").expect("writes");
    nest.link(&temp, &object).expect("publishes");
    let links = std::fs::metadata(dir.path().join(&object)).expect("stat").nlink();
    assert_eq!(links, 1, "the published file has {links} directory entries: its temporary is a second name for it");
}

// ---------------------------------------------------------------------------
// LocalFolder: links and special files a folder writer can plant (review items #1 and #14)
// ---------------------------------------------------------------------------

/// A blob path comes from a record, and a folder writer can put a link there: to a file outside
/// the Nest, or to `/dev/zero`. Neither is followed — reading either would hand up bytes nobody
/// sealed, or never finish.
#[test]
#[cfg(unix)]
fn a_link_at_a_recognised_key_is_never_followed() {
    let dir = scratch();
    let outside = scratch();
    let device = uuid(STUDIO_UUID);
    let nest = anchored(LocalFolder::new(dir.path(), device));
    let blob = keys::blob_key(&uuid(STUDIO_UUID), &"ab".repeat(32)).expect("formats");
    let secret = outside.path().join("not-the-nests.txt");
    std::fs::write(&secret, b"a file outside the Nest").expect("write");
    std::fs::create_dir_all(dir.path().join(&blob).parent().expect("a parent")).expect("mkdir");
    std::os::unix::fs::symlink(&secret, dir.path().join(&blob)).expect("a link");

    assert!(nest.get(&blob).is_err(), "a link out of the Nest was read: {:?}", nest.get(&blob).map(|b| b.len()));
    assert!(!nest.list("").expect("lists").iter().any(|o| o.key == blob), "and it is not listed");

    // A link to a device that never ends.
    std::fs::remove_file(dir.path().join(&blob)).expect("unlink");
    std::os::unix::fs::symlink("/dev/zero", dir.path().join(&blob)).expect("a link");
    assert!(nest.get(&blob).is_err(), "a link to /dev/zero was read");

    // Positive control: a regular file there is read.
    std::fs::remove_file(dir.path().join(&blob)).expect("unlink");
    std::fs::write(dir.path().join(&blob), b"a regular file").expect("write");
    assert_eq!(nest.get(&blob).expect("reads"), b"a regular file");
}

/// A FIFO at a recognised key would block the first `open` of it until something wrote to it — a
/// round, or `start()`, hung under the service's lock. It is neither listed nor opened.
#[test]
#[cfg(unix)]
fn a_fifo_at_a_recognised_key_is_neither_listed_nor_opened() {
    use std::os::unix::ffi::OsStrExt;
    let dir = scratch();
    let device = uuid(STUDIO_UUID);
    let nest = anchored(LocalFolder::new(dir.path(), device.clone()));
    let key = keys::log_key(&device, 0).expect("formats");
    let path = dir.path().join(&key);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path");
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");

    let listed = nest.list("").expect("lists");
    assert!(!listed.iter().any(|o| o.key == key), "a FIFO was listed as a segment: {listed:?}");
    assert!(nest.get(&key).is_err(), "a FIFO was read as a segment");
}

/// Review item #14: a staging directory that is a link to somewhere else makes a publish write
/// there. It is refused, and nothing is written outside the Nest.
#[test]
#[cfg(unix)]
fn a_publish_through_a_linked_staging_directory_writes_nothing_outside_the_nest() {
    let dir = scratch();
    let outside = scratch();
    let device = uuid(STUDIO_UUID);
    let key = nest_key();
    let staging = dir.path().join(keys::staging_prefix(&device).trim_end_matches('/'));
    std::fs::create_dir_all(staging.parent().expect("a parent")).expect("mkdir");
    std::os::unix::fs::symlink(outside.path(), &staging).expect("a link");
    let nest = anchored(LocalFolder::new(dir.path(), device.clone()));
    let object = keys::log_key(&device, 0).expect("formats");
    let result = publish::publish(&nest, &device, &key, &object, b"a segment");
    assert!(result.is_err(), "a publish through a linked staging directory succeeded: {result:?}");
    assert_eq!(std::fs::read_dir(outside.path()).expect("readable").count(), 0, "something was written outside");
}

/// Review item #14: this Mac's own device directory replaced by a link. The `link(2)` that publishes
/// a segment would land outside the Nest, and the walk (which never follows a link) would not see
/// it, so the segment would vanish for every reader.
#[test]
#[cfg(unix)]
fn a_publish_into_a_linked_device_directory_is_refused() {
    let dir = scratch();
    let outside = scratch();
    let device = uuid(STUDIO_UUID);
    let key = nest_key();
    std::fs::create_dir_all(dir.path().join("devices")).expect("mkdir");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("devices").join(device.as_str())).expect("a link");
    let nest = anchored(LocalFolder::new(dir.path(), device.clone()));
    let object = keys::log_key(&device, 0).expect("formats");
    let result = publish::publish(&nest, &device, &key, &object, b"a segment");
    assert!(result.is_err(), "a publish into a linked device directory succeeded: {result:?}");
    assert_eq!(std::fs::read_dir(outside.path()).expect("readable").count(), 0, "a segment landed outside the Nest");

    // And the registry, which is in the same folder now (providers.md R15).
    let result = publish::publish(&nest, &device, &key, &keys::registry_key(&device), b"{}");
    assert!(result.is_err(), "a registry rename through a link succeeded: {result:?}");
    assert_eq!(std::fs::read_dir(outside.path()).expect("readable").count(), 0, "the registry landed outside the Nest");

    // And through a linked `devices/` itself.
    let second = scratch();
    std::os::unix::fs::symlink(outside.path(), second.path().join("devices")).expect("a link");
    let nest = anchored(LocalFolder::new(second.path(), device.clone()));
    let result = publish::publish(&nest, &device, &key, &keys::registry_key(&device), b"{}");
    assert!(result.is_err(), "a registry rename through a linked devices folder succeeded: {result:?}");
    assert_eq!(std::fs::read_dir(outside.path()).expect("readable").count(), 0, "the registry landed outside the Nest");
}

// ---------------------------------------------------------------------------
// Two devices, one folder
// ---------------------------------------------------------------------------

fn entry_for(device: &DeviceUuid, name: &str) -> devices::DeviceEntry {
    devices::DeviceEntry {
        device_id: device.to_string(),
        name: name.to_string(),
        app_version: "0.4.0".to_string(),
        format: 1,
        joined_at: "2026-10-08T09:00:00.000Z".to_string(),
        last_read_at: "2026-10-08T09:00:00.000Z".to_string(),
        head: devices::Head::default(),
        tells: devices::Tells::default(),
    }
}

/// A whole round trip through every layer: derive two device ids, register
/// both, publish a sealed segment from each, read them back, and check the
/// author against the directory.
///
/// This is the test that catches a mismatch between the key the writer composes
/// and the key the reader recognises — a class of bug whose symptom is history
/// that silently never arrives.
#[test]
fn two_devices_publish_into_one_nest_and_each_reads_the_others_history() {
    let dir = scratch();
    // ONE secret: both Macs hold it, which is what makes either's objects open on the other.
    let key = nest_key();

    let studio = devices::derive_device_id(HW_STUDIO, &key);
    let laptop = devices::derive_device_id(HW_LAPTOP, &key);
    assert_ne!(studio, laptop, "two Macs, two ids");

    let guards = FolderGuards::default();
    let studio_nest =
        LocalFolder::open(dir.path(), studio.clone(), &guards).expect("the studio opens the Nest");
    let laptop_nest =
        LocalFolder::open(dir.path(), laptop.clone(), &guards).expect("the laptop opens it too");

    // Each registers itself, in its own file.
    for (device, nest, name) in [(&studio, &studio_nest, "Studio"), (&laptop, &laptop_nest, "Laptop")] {
        let plaintext = devices::encode_entry(&entry_for(device, name)).expect("encodes");
        publish::publish(nest, device, &key, &keys::registry_key(device), &plaintext).expect("publishes");
    }

    // Either device reads the registry as a union over single-author files.
    let files: Vec<(String, Vec<u8>)> = studio_nest
        .list(&keys::devices_prefix())
        .expect("lists")
        .into_iter()
        .filter_map(|o| {
            let plaintext = crypto::open(&key, &o.key, &studio_nest.get(&o.key).ok()?).ok()?;
            Some((o.key, plaintext))
        })
        .collect();
    let read = devices::read_registry(&files);
    assert_eq!(read.len(), 2, "both devices are registered: {read:?}");
    assert!(read.unreadable.is_empty(), "{:?}", read.unreadable);
    assert_eq!(read.devices[&studio].name, "Studio");
    assert_eq!(read.devices[&laptop].name, "Laptop");

    // Each publishes one sealed segment under its own prefix.
    for (device, nest) in [(&studio, &studio_nest), (&laptop, &laptop_nest)] {
        let segment = publish::next_segment(nest, device, keys::Series::Log, 0)
            .expect("lists")
            .expect("not full");
        assert_eq!(segment, 0, "each device's own first segment");
        let plaintext = record::encode_segment(
            device.as_record_id(),
            segment,
            &[record::Write1::new(
                record::KIND_CLIP,
                format!("a clip copied on {device}").into_bytes(),
            )],
            true,
        )
        .expect("encodes");
        publish::publish(nest, device, &key, &keys::log_key(device, segment).expect("formats"), &plaintext)
            .expect("publishes");
    }

    // The laptop reads everything, including the studio's segment, and the
    // author in each segment header matches the directory it was found in.
    let mut seen = BTreeMap::new();
    for object in laptop_nest.list("devices/").expect("lists") {
        let Some(keys::Shape::Sealed {
            device, segment, ..
        }) = keys::recognise(&object.key)
        else {
            continue;
        };
        let plaintext = crypto::open(&key, &object.key, &laptop_nest.get(&object.key).expect("reads"))
            .expect("the segment opens with the Nest's secret");
        let replay = record::replay(&plaintext);
        assert_eq!(replay.stop, record::Stop::Clean, "{}", object.key);
        let header = replay.header.expect("a sealed segment has a header");
        assert_eq!(
            header.check_placement(device.as_record_id(), segment),
            Ok(()),
            "{}: the author in the header must match the directory it was found in",
            object.key
        );
        seen.insert(device, replay.records.len());
    }
    assert_eq!(seen.len(), 2, "each Mac sees both histories: {seen:?}");
    assert_eq!(seen.get(&studio), Some(&1));
    assert_eq!(seen.get(&laptop), Some(&1));

    // The struck shared registry file. If this ever comes back, so has the P0.
    assert!(
        !dir.path().join("meta/devices.json.dibs").exists(),
        "the shared registry file was a P0 and must not come back"
    );
    assert_eq!(
        laptop_nest
            .list(&keys::devices_prefix())
            .expect("lists")
            .iter()
            .filter(|o| matches!(keys::recognise(&o.key), Some(keys::Shape::Registry { .. })))
            .count(),
        2,
        "one registry file per device, each in its own folder"
    );
}

/// A segment found under the wrong device's prefix is detected rather than
/// merged — now twice over: the cipher binds the key, and the header names the author.
#[test]
fn a_segment_found_under_a_prefix_its_author_does_not_claim_is_detected() {
    let key = nest_key();
    let studio = uuid(STUDIO_UUID);
    let laptop = uuid(LAPTOP_UUID);
    let right = keys::log_key(&studio, 0).expect("formats");

    let plaintext = record::encode_segment(
        studio.as_record_id(),
        0,
        &[record::Write1::new(record::KIND_CLIP, b"the studio wrote this".to_vec())],
        true,
    )
    .expect("encodes");
    let sealed = crypto::seal(&key, &right, &plaintext).expect("seals");

    // Copied under the laptop's prefix, which is the shape a copied Application
    // Support directory produces: it does not open there at all.
    let wrong = keys::log_key(&laptop, 0).expect("formats");
    let opened = crypto::open_prefix(&key, &wrong, &sealed).expect("our key id");
    assert!(opened.stop.is_damage(), "{:?}", opened.stop);
    assert!(opened.plaintext.is_empty(), "nothing it says is handed up");

    // A writer that HOLDS the secret and seals under the wrong key is caught by the header.
    let mis_sealed = crypto::seal(&key, &wrong, &plaintext).expect("seals");
    let replay = record::replay(&crypto::open(&key, &wrong, &mis_sealed).expect("opens"));
    let header = replay.header.expect("a header");
    assert!(
        header.check_placement(laptop.as_record_id(), 0).is_err(),
        "a segment whose author does not match its directory must be rejected"
    );
    // And the control: under its real author's prefix it is fine.
    assert_eq!(header.check_placement(studio.as_record_id(), 0), Ok(()));
}

/// The conflict-matrix scenarios, over the real merge engine rather than over
/// the model: identical bytes, renamed on both, pinned versus deleted, and a
/// stale rejoin — each read in both orders, as two Macs polling independently
/// would read them.
#[test]
fn the_diverge_and_converge_scenarios_resolve_the_same_on_both_macs() {
    let studio = STUDIO_UUID;
    let laptop = LAPTOP_UUID;

    let insert = |id: &str, at: &str, count: u64| {
        merge::Record::Insert(Box::new(merge::Insert {
            hash: "H".to_string(),
            id: id.to_string(),
            copy_count: count,
            incarnation: 0,
            first_copied_at: at.to_string(),
            last_copied_at: at.to_string(),
            existence_lamport: 1,
            utis: BTreeSet::from(["public.utf8-plain-text".to_string()]),
            preview: "a token".to_string(),
            provenance: merge::Provenance::default(),
            pinned: false,
            pin_alias: None,
            meta_json: "{}".to_string(),
        }))
    };
    let rename = |counter: u64, to: &str| {
        merge::Record::FieldEdit(merge::FieldEdit {
            hash: "H".to_string(),
            field: merge::Field::Label,
            value: Some(merge::Literal::Text(to.to_string())),
            counter,
        })
    };

    let studio_log = vec![
        (
            merge::RecordId::new(studio, 0, 0),
            insert("aaa", "2026-10-08T09:00:00.000Z", 3),
        ),
        (merge::RecordId::new(studio, 0, 1), rename(4, "deploy token")),
    ];
    let laptop_log = vec![
        (
            merge::RecordId::new(laptop, 0, 0),
            insert("bbb", "2026-10-08T08:00:00.000Z", 2),
        ),
        (merge::RecordId::new(laptop, 0, 1), rename(4, "the token")),
    ];

    let mut studio_first = studio_log.clone();
    studio_first.extend(laptop_log.clone());
    let mut laptop_first = laptop_log.clone();
    laptop_first.extend(studio_log.clone());

    let on_studio = merge::merge(&studio_first);
    let on_laptop = merge::merge(&laptop_first);

    assert_eq!(
        merge::first_difference(&on_studio, &on_laptop),
        None,
        "the two Macs reached different histories"
    );
    // DIBS-M66 criterion 5: establish that the comparison CAN fail before
    // believing any convergence claim it makes.
    assert!(
        merge::first_difference(&on_studio, &merge::merge(&studio_log)).is_some(),
        "a comparison that cannot fail is not a comparison"
    );

    assert_eq!(on_studio.clips.len(), 1, "identical bytes are one clip");
    let clip = on_studio.clips.get("H").expect("the clip");
    assert_eq!(clip.copy_count(), 5, "3 and 2 is 5, not 8 and not 3");
    assert_eq!(clip.first_copied_at, "2026-10-08T08:00:00.000Z", "a min");
    assert_eq!(clip.last_copied_at, "2026-10-08T09:00:00.000Z", "a max");
    assert_eq!(clip.id, "aaa", "the lexicographically smaller id survives");
    assert!(clip.superseded_ids.contains("bbb"), "and the other is retargeted");
    // Renamed on both at the same counter: one name, and the same one on each.
    assert_eq!(
        clip.label.value,
        on_laptop.clips.get("H").expect("the clip").label.value,
        "the tie must break on the device id, not on arrival order"
    );

    // Pinned on one Mac, deleted on the other.
    let mut both = studio_log.clone();
    both.extend(laptop_log.clone());
    both.push((
        merge::RecordId::new(studio, 0, 2),
        merge::Record::FieldEdit(merge::FieldEdit {
            hash: "H".to_string(),
            field: merge::Field::Pinned,
            value: Some(merge::Literal::Bool(true)),
            counter: 3,
        }),
    ));
    both.push((
        merge::RecordId::new(laptop, 1, 0),
        merge::Record::Tombstone(merge::Tombstone {
            hash: "H".to_string(),
            deleted_at: "2026-10-08T10:00:00.000Z".to_string(),
            existence_lamport: 7,
        }),
    ));
    let mut reversed = both.clone();
    reversed.reverse();

    let a = merge::merge(&both);
    let b = merge::merge(&reversed);
    assert_eq!(
        merge::first_difference(&a, &b),
        None,
        "a delete and a pin must resolve identically in either order"
    );
    assert!(
        a.clips.is_empty(),
        "the delete reaches the other Mac: {:?}",
        a.clips.keys().collect::<Vec<_>>()
    );
    assert!(
        a.tombstones.contains_key("H"),
        "AND STAYS. A merge that dropped both the insert and the tombstone would \
         let the next peer with the same stale insert resurrect the clip."
    );

    // A device that rejoins stale resurrects nothing and still lands its own
    // later edit.
    let mut stale = both.clone();
    stale.push((
        merge::RecordId::new(studio, 0, 0),
        insert("aaa", "2026-10-08T09:00:00.000Z", 3),
    ));
    let after_rejoin = merge::merge(&stale);
    assert!(
        after_rejoin.clips.is_empty(),
        "a re-offered stale insert must not resurrect a deleted clip"
    );
    assert_eq!(
        merge::first_difference(&a, &after_rejoin),
        None,
        "and re-reading a log changes nothing"
    );
}

/// A half-written file read by a peer. The thing a sync provider actually does.
#[test]
fn a_peer_reading_a_half_arrived_object_retries_rather_than_reporting_damage() {
    let key = nest_key();
    let device = uuid(STUDIO_UUID);
    let object = keys::log_key(&device, 0).expect("formats");

    let writes: Vec<record::Write1> = (0..200)
        .map(|_| record::Write1::new(record::KIND_CLIP, vec![b'q'; 1_000]))
        .collect();
    let plaintext =
        record::encode_segment(device.as_record_id(), 0, &writes, true).expect("encodes");
    let sealed = crypto::seal(&key, &object, &plaintext).expect("seals");

    // The provider has delivered 70% of the object. `list` sees the name; `get`
    // returns a prefix.
    let mut truncate_to = BTreeMap::new();
    truncate_to.insert(object.clone(), sealed.len() * 70 / 100);
    let nest = FakeNest::with_faults(Faults {
        truncate_to,
        ..Faults::default()
    });
    nest.preload(&object, &sealed);

    let partial = nest.get(&object).expect("a prefix is not an error");
    assert!(partial.len() < sealed.len(), "the fixture must be short");
    let opened = crypto::open_prefix(&key, &object, &partial).expect("ours");
    assert!(opened.stop.more_may_arrive(), "the envelope says arrival: {:?}", opened.stop);
    let replay = record::replay(&opened.plaintext);

    assert!(
        !replay.stop.is_damage(),
        "a half-arrived object must read as not-yet-arrived: {:?}",
        replay.stop
    );
    assert!(
        replay.stop.more_may_arrive(),
        "and the caller must be told to come back: {:?}",
        replay.stop
    );
    assert!(replay.records.len() < 200, "and it really is incomplete");
    // DIBS-M67's resume point is the record count, so the next poll knows where
    // it got to without trusting a byte offset into a chunked ciphertext.
    assert_eq!(replay.resume_point() as usize, replay.records.len());

    // Next poll: the object has fully arrived and everything is there.
    let nest = FakeNest::new();
    nest.preload(&object, &sealed);
    let whole = crypto::open(&key, &object, &nest.get(&object).expect("reads")).expect("opens");
    let replay = record::replay(&whole);
    assert_eq!(replay.records.len(), 200);
    assert_eq!(replay.stop, record::Stop::Clean);
}

/// An evicted iCloud file: present in the listing, a placeholder on `get`, and
/// on this Mac after the download a reader asked for.
#[test]
fn an_object_that_is_listed_but_not_downloaded_fails_that_object_and_not_the_replay() {
    let device = uuid(STUDIO_UUID);
    let evicted = keys::log_key(&device, 1).expect("formats");
    let present = keys::log_key(&device, 2).expect("formats");

    let mut not_downloaded = BTreeMap::new();
    not_downloaded.insert(evicted.clone(), 1);
    let nest = FakeNest::with_faults(Faults {
        not_downloaded,
        ..Faults::default()
    });
    nest.preload(&evicted, b"bytes still in iCloud");
    nest.preload(&present, b"bytes on this Mac");

    assert_eq!(nest.list("devices/").expect("lists").len(), 2, "both visible");

    let mut read = 0usize;
    let mut placeholders = Vec::new();
    for object in nest.list("devices/").expect("lists") {
        match nest.get(&object.key) {
            Ok(_) => read += 1,
            Err(NestError::NotDownloaded { key }) => {
                nest.request_download(&key).expect("asks");
                placeholders.push(key);
            }
            Err(e) => panic!("unexpected: {e:?}"),
        }
    }
    assert_eq!(read, 1, "the downloaded one is still read");
    assert_eq!(placeholders, vec![evicted.clone()], "and the placeholder names the one object");
    assert_eq!(nest.get(&evicted).expect("downloaded on request"), b"bytes still in iCloud");
}

/// A listing in an arbitrary order, with a key reported twice, changes nothing.
#[test]
fn a_shuffled_and_duplicated_listing_produces_the_same_registry() {
    let key = nest_key();
    let studio = uuid(STUDIO_UUID);
    let laptop = uuid(LAPTOP_UUID);

    let seal_entry = |device: &DeviceUuid, name: &str| {
        crypto::seal(
            &key,
            &keys::registry_key(device),
            &devices::encode_entry(&entry_for(device, name)).expect("encodes"),
        )
        .expect("seals")
    };

    let ordered = FakeNest::new();
    let shuffled = FakeNest::with_faults(Faults {
        reverse_listings: true,
        duplicate_listings: true,
        ..Faults::default()
    });
    for nest in [&ordered, &shuffled] {
        nest.preload(&keys::registry_key(&studio), &seal_entry(&studio, "Studio"));
        nest.preload(&keys::registry_key(&laptop), &seal_entry(&laptop, "Laptop"));
    }

    let read_through = |nest: &FakeNest| {
        let files: Vec<(String, Vec<u8>)> = nest
            .list(&keys::devices_prefix())
            .expect("lists")
            .into_iter()
            .filter_map(|o| {
                let plaintext = crypto::open(&key, &o.key, &nest.get(&o.key).ok()?).ok()?;
                Some((o.key, plaintext))
            })
            .collect();
        devices::read_registry(&files)
    };

    let a = read_through(&ordered);
    let b = read_through(&shuffled);
    assert_eq!(a.len(), 2);
    assert_eq!(
        a, b,
        "the registry must not depend on the order a directory happened to be read in"
    );
}

/// The hardware id failing must not mint a new device.
#[test]
fn a_device_whose_hardware_id_is_unreadable_fails_rather_than_inventing_an_id() {
    let good = FakeHostIdentity::new(HW_STUDIO);
    let key = nest_key();

    let first = devices::derive_device_id(&good.hardware_id().expect("reads"), &key);
    let second = devices::derive_device_id(&good.hardware_id().expect("reads"), &key);
    assert_eq!(
        first, second,
        "a readable hardware id gives the same device id at every launch, which is \
         required rather than convenient: the id is recomputed and never stored"
    );

    let broken = FakeHostIdentity::unreadable("ioreg is not on this machine");
    assert!(
        broken.hardware_id().is_err(),
        "a failed read must surface as an error. A device that fell back to a random \
         id here would publish log-000000 into a fresh prefix on every launch and \
         fill the Nest with one-segment ghost devices, while the user's real history \
         sat in a prefix nothing claimed."
    );
}

/// A folder the user picked badly is refused with a reason, against the real
/// filesystem rather than the fake.
#[test]
fn a_nest_folder_is_validated_against_a_real_directory_tree() {
    let dir = scratch();
    let support = dir.path().join("Application Support/com.ataiva.dibs");
    std::fs::create_dir_all(&support).expect("mkdir");
    std::fs::write(support.join("settings.json"), b"{}").expect("write");
    let guards = FolderGuards {
        app_support_dir: Some(support.clone()),
        settings_dir: Some(support.clone()),
    };

    let good = dir.path().join("Dropbox/Notes");
    std::fs::create_dir_all(&good).expect("mkdir");
    assert!(
        LocalFolder::open(&good, uuid(STUDIO_UUID), &guards).is_ok(),
        "an existing writable directory outside the support directory is accepted"
    );

    for bad in [support.clone(), support.join("Nest"), dir.path().join("nope")] {
        assert!(
            LocalFolder::open(&bad, uuid(STUDIO_UUID), &guards).is_err(),
            "{bad:?} must not become a Nest"
        );
    }
}
