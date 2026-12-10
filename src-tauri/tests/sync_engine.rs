//! The sync engine end to end: several Macs, one Nest, real encryption, real SQLite persistence, and
//! the faults a synced folder actually has.
//!
//! Each "Mac" here is an `Engine` with its own database and a `FakeHistory` standing in for its
//! clipboard store. Everything between them is real: the payload codec, the record framing, the
//! envelope sealed with the Nest's secret, the lattice saved and loaded through `sync_*` tables, the
//! resume points, the give-up policy, the apply plan. The faults are injected at the folder
//! (`FakeNest`'s `Faults`), never by reaching into the engine, and every wait is a bounded number of
//! rounds — no test here reads a clock.
//!
//! The chaos the brief names, one test each: partial writes; a segment truncated mid-upload; evicted
//! (dataless) files; two Macs writing at once to one folder, as two processes over one real
//! directory; a full disk; a wrong key; a tampered segment; a forged one; clock skew; a crash
//! between the durable commit and the publish.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use dibs_lib::sync::apply::AppliedClip;
use dibs_lib::sync::backend::fake::{FakeHistory, FakeNest, Faults, Op};
use dibs_lib::sync::backend::local_folder::LocalFolder;
use dibs_lib::sync::backend::{Nest, NestError, NestObject, TempKey};
use dibs_lib::sync::codec;
use dibs_lib::sync::crypto::{self, NestKey, RecoveryCode};
use dibs_lib::sync::devices;
use dibs_lib::sync::engine::{Admission, Config, Engine, Problem, RoundReport, SyncNote, SyncState};
use dibs_lib::sync::keys::{self, Shape};
use dibs_lib::sync::local::{self, LocalChange, LocalClip, LocalFlavor, Refusal};
use dibs_lib::sync::merge::{differences, Field, Literal, Record};
use dibs_lib::sync::persist::SyncDb;
use dibs_lib::sync::record;
use rusqlite::Connection;

const TEXT: &str = "public.utf8-plain-text";
const PNG: &str = "public.png";

// ---------------------------------------------------------------------------------------------
// Macs
// ---------------------------------------------------------------------------------------------

struct Mac {
    name: &'static str,
    engine: Engine,
    history: FakeHistory,
    tick: u32,
    /// The wall clock this Mac reports, in days from the epoch of the test, so a skewed Mac writes
    /// a skewed string — which no decision may read.
    skew_days: i64,
}

fn config_for(device: dibs_lib::sync::DeviceUuid, name: &str) -> Config {
    let mut cfg = Config::new(device, name, "0.4.0");
    cfg.stall_polls = 3;
    cfg.failure_polls = 2;
    cfg.download_polls = 3;
    cfg.registry_every = 1;
    // The waits for a missing file are rounds alone here, as they were: the time bound has tests
    // of its own, on a clock they turn (`a_vanished_mac_stops_the_round_only_after_the_time_bound`).
    cfg.missing_wait = std::time::Duration::ZERO;
    cfg
}

/// The device id a Mac called `name` has in the Nest of `key`: its hardware id is `HW-<name>`.
fn device_for(name: &str, key: &NestKey) -> dibs_lib::sync::DeviceUuid {
    devices::derive_device_id(&format!("HW-{name}"), key)
}

fn open_mac(name: &'static str, nest: Arc<dyn Nest>, key: &NestKey, conn: Connection, tune: impl FnOnce(&mut Config)) -> Mac {
    let device = device_for(name, key);
    let mut cfg = config_for(device, name);
    tune(&mut cfg);
    let engine = Engine::open(conn, Box::new(nest), key.clone(), cfg).expect("the engine opens");
    Mac { name, engine, history: FakeHistory::default(), tick: 0, skew_days: 0 }
}

fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    SyncDb::create_tables(&conn).expect("tables");
    conn
}

/// Real-folder engine tests use the same root identity binding as production.
fn anchored(folder: LocalFolder) -> LocalFolder {
    folder.anchor_root().expect("the test Nest anchors")
}

/// A Nest whose first log read is refused as a late File Provider eviction. It delegates every
/// other operation so the engine test drives the real round and status assembly.
#[derive(Debug)]
struct EvictOneLogRead {
    inner: Arc<FakeNest>,
    evicted: AtomicBool,
    requests: AtomicUsize,
}

impl EvictOneLogRead {
    fn new(inner: Arc<FakeNest>) -> Self {
        Self { inner, evicted: AtomicBool::new(false), requests: AtomicUsize::new(0) }
    }
}

impl Nest for EvictOneLogRead {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        self.inner.list(prefix)
    }

    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        if key.contains("log-") && !self.evicted.swap(true, Ordering::SeqCst) {
            return Err(NestError::EvictedDuringRead { key: key.to_owned() });
        }
        self.inner.get_bounded(key, at_most)
    }

    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        self.inner.get_prefix(key, n)
    }

    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError> {
        self.inner.put_temp(target_key, bytes)
    }

    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        self.inner.link(temp, target_key)
    }

    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        self.inner.rename(temp, target_key)
    }

    fn remove(&self, key: &str) -> Result<(), NestError> {
        self.inner.remove(key)
    }

    fn request_download(&self, key: &str) -> Result<(), NestError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.inner.request_download(key)
    }

    fn clear_staging(&self) -> Result<(), NestError> {
        self.inner.clear_staging()
    }
}

/// A provider listing taken before a concurrent writer links `hidden`, while every later operation
/// sees it. This drives the real exclusive-create collision path without weakening `FakeNest`.
#[derive(Debug)]
struct HideListedObject {
    inner: Arc<FakeNest>,
    hidden: String,
}

impl Nest for HideListedObject {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        let mut listed = self.inner.list(prefix)?;
        listed.retain(|object| object.key != self.hidden);
        Ok(listed)
    }

    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        self.inner.get_bounded(key, at_most)
    }

    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        self.inner.get_prefix(key, n)
    }

    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError> {
        self.inner.put_temp(target_key, bytes)
    }

    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        self.inner.link(temp, target_key)
    }

    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        self.inner.rename(temp, target_key)
    }

    fn remove(&self, key: &str) -> Result<(), NestError> {
        self.inner.remove(key)
    }

    fn request_download(&self, key: &str) -> Result<(), NestError> {
        self.inner.request_download(key)
    }

    fn clear_staging(&self) -> Result<(), NestError> {
        self.inner.clear_staging()
    }
}

fn file_db(path: &Path) -> Connection {
    let fresh = !path.exists();
    let conn = Connection::open(path).expect("a database file");
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;").expect("pragmas");
    if fresh {
        SyncDb::create_tables(&conn).expect("tables");
    }
    conn
}

fn mac(name: &'static str, nest: &Arc<FakeNest>, key: &NestKey) -> Mac {
    open_mac(name, nest.clone(), key, memory_db(), |_| {})
}

impl Mac {
    fn now(&mut self) -> String {
        self.tick += 1;
        let day = 28 + self.skew_days;
        let (year, day) = if day > 31 { (2027, day - 31) } else if day < 1 { (2025, day + 30) } else { (2026, day) };
        format!("{year}-10-{day:02}T10:{:02}:{:02}.000Z", (self.tick / 60) % 60, self.tick % 60)
    }

    fn did(&self, change: LocalChange) -> Admission {
        self.engine.record(&change).expect("the queue is writable")
    }

    fn sync(&mut self) -> RoundReport {
        let now = self.now();
        let report = self.engine.round(&mut self.history, &now).expect("a round does not fail outright");
        // After every round, what a restart would load is what the engine holds.
        assert_eq!(&self.engine.stored_lattice().expect("loads"), self.engine.lattice(), "{}: the stored lattice drifted", self.name);
        report
    }

    fn device(&self) -> dibs_lib::sync::DeviceUuid {
        self.engine.config().device.clone()
    }
}

/// Every Mac takes rounds until none of them has anything left in flight — bounded, and asserted
/// to settle within the bound.
fn settle(macs: &mut [&mut Mac]) {
    for _ in 0..4 {
        for m in macs.iter_mut() {
            m.sync();
        }
    }
    for m in macs.iter() {
        assert_eq!(m.engine.status().state, SyncState::Synced, "{} did not settle: {:?}", m.name, m.engine.status());
    }
}

fn assert_converged(macs: &[&Mac]) {
    for pair in macs.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let census = differences(&a.engine.view(), &b.engine.view());
        assert!(census.is_empty(), "{} and {} differ: {}", a.name, b.name, census.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; "));
        assert_eq!(a.history.clips, b.history.clips, "{} and {} show different clips", a.name, b.name);
        assert_eq!(a.history.notes, b.history.notes, "{} and {} show different notes", a.name, b.name);
        assert_eq!(a.history.settings, b.history.settings);
    }
}

fn text_clip(hash: &str, id: &str, text: &str) -> LocalClip {
    LocalClip {
        hash: hash.to_owned(),
        id: id.to_owned(),
        utis: vec![TEXT.to_owned()],
        preview: text.chars().take(80).collect(),
        source_bundle_id: "com.apple.Safari".to_owned(),
        source_name: "Safari".to_owned(),
        first_copied_at: "2026-10-28T09:00:00.000Z".to_owned(),
        last_copied_at: "2026-10-28T09:00:00.000Z".to_owned(),
        pinned: false,
        pin_alias: None,
        label: None,
        secret: false,
        flavors: vec![LocalFlavor { uti: TEXT.to_owned(), size: text.len() as u64, inline_hex: Some(hex::encode(text)), path: None }],
        facts: Default::default(),
    }
}

fn copy(m: &Mac, hash: &str, text: &str) {
    assert_eq!(m.did(LocalChange::Captured { clip: text_clip(hash, &format!("{}-{hash}", m.name), text) }), Admission::Queued);
}

fn shown(m: &Mac, hash: &str) -> AppliedClip {
    m.history.clips.get(hash).unwrap_or_else(|| panic!("{} does not show {hash}", m.name)).clone()
}

/// Every object in the Nest, opened with the secret: what anyone with the secret could read.
fn plaintexts(nest: &FakeNest, key: &NestKey) -> Vec<(String, Vec<u8>)> {
    nest.keys()
        .into_iter()
        .filter(|k| keys::recognise(k).is_some())
        .filter_map(|k| {
            let bytes = nest.peek(&k)?;
            crypto::open(key, &k, &bytes).ok().map(|p| (k, p))
        })
        .collect()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn log_keys(nest: &FakeNest, device: &dibs_lib::sync::DeviceUuid) -> Vec<String> {
    nest.keys().into_iter().filter(|k| matches!(keys::recognise(k), Some(Shape::Sealed { device: d, .. }) if &d == device)).collect()
}

// ---------------------------------------------------------------------------------------------
// The ordinary path
// ---------------------------------------------------------------------------------------------

#[test]
fn a_late_cloud_eviction_is_visible_skipped_and_never_requests_a_download() {
    let key = NestKey::generate().expect("random");
    let stored = Arc::new(FakeNest::new());
    let mut studio = mac("studio", &stored, &key);
    copy(&studio, "sha-late-eviction", "kept on the Mac that wrote it");
    studio.sync();

    let evicting = Arc::new(EvictOneLogRead::new(stored));
    let nest: Arc<dyn Nest> = evicting.clone();
    let mut laptop = open_mac("laptop", nest, &key, memory_db(), |_| {});

    let report = laptop.sync();

    assert_eq!(report.evicted_during_read, 1);
    assert_eq!(evicting.requests.load(Ordering::SeqCst), 0, "late eviction asked the provider to download bytes");
    assert!(
        laptop
            .engine
            .status()
            .problems
            .iter()
            .any(|problem| matches!(problem, Problem::EvictedDuringRead { objects: 1 })),
        "the skipped object was invisible: {:?}",
        laptop.engine.status()
    );
    assert_eq!(laptop.engine.status().state, SyncState::Syncing, "a transient skip is not damage");

    laptop.sync();
    assert_eq!(shown(&laptop, "sha-late-eviction").preview_text, "kept on the Mac that wrote it");
}

#[test]
fn an_object_changed_while_reading_stays_pending_and_is_visible_until_the_next_round() {
    // Review 16: an in-place provider update is transient, not damage. The mixed read is refused,
    // the object remains pending, and a later stable round reads the whole version.
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut studio = mac("studio", &nest, &key);
    copy(&studio, "sha-changing", "the stable object arrives next round");
    studio.sync();
    let segment = log_keys(&nest, &studio.device()).into_iter().find(|key| key.contains("/log-")).unwrap();
    nest.set_faults(Faults { changed_while_reading: vec![segment], ..Faults::default() });
    let mut laptop = mac("laptop", &nest, &key);

    let report = laptop.sync();

    assert_eq!(report.changed_while_reading, 1);
    assert!(!laptop.history.clips.contains_key("sha-changing"));
    assert!(laptop.engine.status().problems.iter().any(
        |problem| matches!(problem, Problem::Waiting { count: 1, why } if why.contains("changed while Dibs was reading"))
    ));
    assert_eq!(laptop.engine.status().state, SyncState::Syncing);

    nest.set_faults(Faults::default());
    laptop.sync();
    assert_eq!(shown(&laptop, "sha-changing").preview_text, "the stable object arrives next round");
}

/// The headline: a clip copied on one Mac arrives on the other with its pin, its name and its
/// ⌥-letter; an edit on the second comes back to the first.
#[test]
fn a_clip_copied_on_one_mac_arrives_on_the_other_with_its_pin_name_and_letter() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut studio, mut laptop) = (mac("studio", &nest, &key), mac("laptop", &nest, &key));

    copy(&studio, "sha-token", "sk-live-the-deploy-token");
    studio.did(LocalChange::Pinned { hash: "sha-token".into(), pinned: true, secret: false });
    studio.did(LocalChange::Aliased { hash: "sha-token".into(), letter: Some("t".into()), secret: false });
    studio.sync();
    assert!(!log_keys(&nest, &studio.device()).is_empty(), "the studio published a segment");
    laptop.sync();

    let clip = shown(&laptop, "sha-token");
    assert_eq!(clip.preview_text, "sk-live-the-deploy-token", "derived from the text that travelled");
    assert!(clip.pinned);
    assert_eq!(clip.pin_alias.as_deref(), Some("t"));
    assert_eq!(clip.source_bundle_id, "com.apple.Safari");
    assert_eq!(clip.copy_count, 1);

    laptop.did(LocalChange::Renamed { hash: "sha-token".into(), label: Some("deploy token".into()), secret: false });
    settle(&mut [&mut studio, &mut laptop]);
    assert_eq!(shown(&studio, "sha-token").label.as_deref(), Some("deploy token"));
    assert_converged(&[&studio, &laptop]);

    // Both Macs are in the devices list, each knowing which is itself.
    let devices = &laptop.engine.status().devices;
    assert_eq!(devices.len(), 2, "{devices:?}");
    assert_eq!(devices.iter().filter(|d| d.this_mac).count(), 1);
    assert!(devices.iter().any(|d| d.name == "studio" && !d.this_mac));
}

/// The same bytes copied on two Macs are one clip whose counts add.
#[test]
fn the_same_bytes_copied_on_two_macs_are_one_clip_and_the_counts_add() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-addr", "1 Infinite Loop");
    copy(&a, "sha-addr", "1 Infinite Loop");
    copy(&b, "sha-addr", "1 Infinite Loop");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(shown(&a, "sha-addr").copy_count, 3, "2 here and 1 there");
    assert_converged(&[&a, &b]);
}

/// A delete reaches the other Mac. An EVICTION — the history limit — tells nobody, and a pull that
/// changed nothing about an evicted clip does not bring it back.
#[test]
fn a_delete_reaches_the_other_mac_and_an_eviction_does_not() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-old", "an old clip");
    copy(&a, "sha-gone", "a clip to delete");
    settle(&mut [&mut a, &mut b]);

    // B's history limit evicts sha-old: removed locally, no hook, no record.
    b.history.clips.remove("sha-old");
    a.did(LocalChange::Deleted { hash: "sha-gone".into(), at: "2026-10-28T11:00:00.000Z".into() });
    settle(&mut [&mut a, &mut b]);

    assert!(!b.history.clips.contains_key("sha-gone"), "the delete arrived");
    assert!(!a.history.clips.contains_key("sha-gone"));
    assert!(!b.history.clips.contains_key("sha-old"), "an evicted clip is not resurrected by a pull");
    assert!(a.history.clips.contains_key("sha-old"), "and the eviction told the other Mac nothing");

    // A re-copy elsewhere IS a new event, and brings it back.
    copy(&a, "sha-old", "an old clip");
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-old"));
}

/// The ⌥-letter namespace: a letter set later on another Mac moves, and the Mac that lost it is
/// told — the note the UI shows.
#[test]
fn a_letter_set_later_on_another_mac_moves_and_the_loser_is_told() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    copy(&b, "sha-y", "y");
    settle(&mut [&mut a, &mut b]);
    a.did(LocalChange::Aliased { hash: "sha-x".into(), letter: Some("t".into()), secret: false });
    a.sync();
    b.sync();
    b.did(LocalChange::Aliased { hash: "sha-y".into(), letter: Some("t".into()), secret: false });
    settle(&mut [&mut a, &mut b]);

    assert_eq!(shown(&a, "sha-y").pin_alias.as_deref(), Some("t"));
    assert_eq!(shown(&a, "sha-x").pin_alias, None, "the loser keeps its row and loses only the letter");
    let note = a.engine.status().notes.iter().find(|n| matches!(n, SyncNote::AliasMoved { .. })).cloned();
    let Some(SyncNote::AliasMoved { letter, from_hash, to_hash, id }) = note else {
        panic!("no alias note: {:?}", a.engine.status().notes);
    };
    assert_eq!((letter.as_str(), from_hash.as_str(), to_hash.as_str()), ("t", "sha-x", "sha-y"));
    a.engine.dismiss_note(&id).expect("dismisses");
    a.sync();
    assert!(a.engine.status().notes.iter().all(|n| n.id() != id), "a dismissed note stays dismissed");
    assert_converged(&[&a, &b]);
}

#[test]
fn notes_and_chosen_settings_sync_and_other_settings_stay_here() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("groceries".into()), body: Some("milk".into()), pinned: Some(false) });
    assert_eq!(
        a.did(LocalChange::SettingChanged { key: "appearance.textSize".into(), value_json: "14".into() }),
        Admission::Queued
    );
    assert_eq!(
        a.did(LocalChange::SettingChanged { key: "hotkey.pin".into(), value_json: "\"Cmd+P\"".into() }),
        Admission::KeptHere(Refusal::NeverSyncedSetting("hotkey.pin".into())),
        "a hotkey names this Mac's keyboard, and is never synced (`local::NEVER_SYNCED`)"
    );
    assert_eq!(
        a.did(LocalChange::SettingChanged { key: "vault.path".into(), value_json: "\"/Users/me/vault\"".into() }),
        Admission::KeptHere(Refusal::NeverSyncedSetting("vault.path".into())),
        "a path names this Mac's disk, and is never synced"
    );
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.notes.get("n1"), Some(&("groceries".into(), "milk".into(), false)));
    assert_eq!(b.history.settings.get("appearance.textSize").map(String::as_str), Some("14"));
    assert!(!b.history.settings.contains_key("hotkey.pin"));

    // Edited on both: the title here, the body there. Both survive, because only changed fields
    // are stamped.
    a.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("shopping".into()), body: Some("milk".into()), pinned: Some(false) });
    b.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("groceries".into()), body: Some("milk, eggs".into()), pinned: Some(false) });
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.history.notes["n1"], ("shopping".into(), "milk, eggs".into(), false));
    assert_converged(&[&a, &b]);

    b.did(LocalChange::NoteRemoved { id: "n1".into() });
    settle(&mut [&mut a, &mut b]);
    assert!(a.history.notes.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Privacy: hidden clips never leave the Mac
// ---------------------------------------------------------------------------------------------

#[test]
fn a_hidden_clip_never_reaches_the_nest_in_any_form() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut secret = text_clip("sha-secret-hash", "id-secret", "sk-live-NEVER-LEAVES");
    secret.secret = true;
    secret.label = Some("prod deploy key".into());
    assert_eq!(a.did(LocalChange::Captured { clip: secret.clone() }), Admission::KeptHere(Refusal::Hidden));
    for change in [
        LocalChange::Pinned { hash: secret.hash.clone(), pinned: true, secret: true },
        LocalChange::Renamed { hash: secret.hash.clone(), label: Some("prod deploy key".into()), secret: true },
        LocalChange::Aliased { hash: secret.hash.clone(), letter: Some("k".into()), secret: true },
    ] {
        assert_eq!(a.did(change), Admission::KeptHere(Refusal::Hidden));
    }
    assert_eq!(
        a.did(LocalChange::Hidden { hash: secret.hash.clone(), secret: true, clip: None }),
        Admission::KeptHere(Refusal::NothingToTell),
        "hiding a clip the Nest never had tells the Nest nothing — not even its hash"
    );
    // A concealed type and an excluded app, as a second line behind capture.
    let mut concealed = text_clip("sha-pw", "id-pw", "hunter2-CONCEALED");
    concealed.flavors.push(LocalFlavor { uti: "org.nspasteboard.ConcealedType".into(), size: 0, inline_hex: Some(String::new()), path: None });
    assert!(matches!(a.did(LocalChange::Captured { clip: concealed }), Admission::KeptHere(Refusal::ConcealedType(_))));

    // And an ordinary clip, so the scan below can be seen to find what is there.
    copy(&a, "sha-public", "an ordinary VISIBLE clip");
    a.sync();
    let opened = plaintexts(&nest, &key);
    assert!(opened.iter().any(|(_, p)| contains(p, "an ordinary VISIBLE clip")), "the control: the scan finds text");
    for (k, p) in &opened {
        for needle in ["sk-live-NEVER-LEAVES", "sha-secret-hash", "prod deploy key", "hunter2-CONCEALED", "sha-pw"] {
            assert!(!contains(p, needle), "{needle:?} reached {k}");
        }
    }
    // And nothing outside a sealed object either: every object in the folder is ciphertext.
    for k in nest.keys() {
        let raw = nest.peek(&k).expect("present");
        assert!(!contains(&raw, "VISIBLE"), "{k} holds plaintext");
    }
}

/// 0.5.0 (spec §6 item 2): "clips whose secrecy is uncertain never sync". A copy from a password
/// manager that capture let in (the switch off) and a copy an app marked concealed that an
/// exception let in are neither hidden nor of a concealed type once stored, so nothing above keeps
/// them here — the gate's own rule does, end to end, and the plaintext scan finds neither.
#[test]
fn an_uncertain_secret_never_reaches_the_nest() {
    use dibs_lib::capture::secrecy::Uncertain;
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut from_passwords = text_clip("sha-passwords", "id-passwords", "PASSWORDS-APP-NEVER-LEAVES");
    from_passwords.source_bundle_id = "com.apple.Passwords".into();
    from_passwords.source_name = "Passwords".into();
    assert_eq!(
        a.did(LocalChange::Captured { clip: from_passwords }),
        Admission::KeptHere(Refusal::UncertainSecret(Uncertain::PasswordManager { bundle_id: "com.apple.Passwords".into() }))
    );
    let mut marked = text_clip("sha-private", "id-private", "PRIVATE-WINDOW-NEVER-LEAVES");
    marked.source_bundle_id = "org.mozilla.firefox".into();
    marked.facts.marked_concealed = true;
    assert_eq!(a.did(LocalChange::Captured { clip: marked }), Admission::KeptHere(Refusal::UncertainSecret(Uncertain::MarkedConcealed)));

    copy(&a, "sha-public", "an ordinary VISIBLE clip");
    a.sync();
    let opened = plaintexts(&nest, &key);
    assert!(opened.iter().any(|(_, p)| contains(p, "an ordinary VISIBLE clip")), "the control: the scan finds text");
    for (k, p) in &opened {
        for needle in ["PASSWORDS-APP-NEVER-LEAVES", "sha-passwords", "PRIVATE-WINDOW-NEVER-LEAVES", "sha-private"] {
            assert!(!contains(p, needle), "{needle:?} reached {k}");
        }
    }
}

#[test]
fn hiding_a_synced_clip_tells_the_other_macs_to_hide_it_and_nothing_more() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "a token I later hide");
    settle(&mut [&mut a, &mut b]);
    let before = nest.keys();

    assert_eq!(a.did(LocalChange::Hidden { hash: "sha-x".into(), secret: true, clip: None }), Admission::Queued);
    a.sync();
    let new_segments: Vec<String> = nest.keys().into_iter().filter(|k| !before.contains(k) && k.contains("/log-")).collect();
    assert_eq!(new_segments.len(), 1, "{new_segments:?}");
    let plain = crypto::open(&key, &new_segments[0], &nest.peek(&new_segments[0]).expect("present")).expect("opens");
    let replay = record::replay(&plain);
    let decoded: Vec<Record> = replay.records.iter().map(|r| codec::decode(r).record).collect();
    assert_eq!(decoded.len(), 1, "one record: {decoded:?}");
    assert!(matches!(&decoded[0], Record::FieldEdit(e) if e.field == Field::Secret && e.value == Some(Literal::Bool(true)) && e.hash == "sha-x"));
    assert!(!contains(&plain, "a token"), "and no content");

    b.sync();
    let hidden = shown(&b, "sha-x");
    assert!(hidden.secret, "the other Mac hides its copy");
    assert_eq!(hidden.preview_text, "", "and shows its name, which is none, and never its text");
}

#[test]
fn unhiding_a_clip_that_never_synced_publishes_it_then() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let mut clip = text_clip("sha-late", "id-late", "hidden at first");
    clip.secret = true;
    assert_eq!(a.did(LocalChange::Captured { clip: clip.clone() }), Admission::KeptHere(Refusal::Hidden));
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-late"));
    clip.secret = false;
    assert_eq!(a.did(LocalChange::Hidden { hash: "sha-late".into(), secret: false, clip: Some(clip) }), Admission::Queued);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(shown(&b, "sha-late").preview_text, "hidden at first");
}

// ---------------------------------------------------------------------------------------------
// Content: inline, blobs, and the ceiling
// ---------------------------------------------------------------------------------------------

fn image_clip(hash: &str, bytes: &[u8]) -> LocalClip {
    let mut clip = text_clip(hash, &format!("id-{hash}"), "screenshot.png");
    clip.utis.push(PNG.to_owned());
    clip.flavors.push(LocalFlavor { uti: PNG.to_owned(), size: bytes.len() as u64, inline_hex: Some(hex::encode(bytes)), path: None });
    clip
}

#[test]
fn a_changed_existing_blob_is_not_acknowledged_and_stays_pending() {
    // Review 17: an EEXIST collision is success only after the existing bytes authenticate. The
    // listing happened before a concurrent writer linked this object; if both collision reads
    // overlap its provider rewrite, a later stable round must try the pending blob again.
    let key = NestKey::generate().expect("random");
    let stored = Arc::new(FakeNest::new());
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let device = device_for("a", &key);
    let blob = keys::blob_key(
        &device,
        &local::blob_name_for(&key, "sha-changing-blob", PNG, png.len() as u64),
    )
    .expect("a name");
    stored.preload(&blob, &crypto::seal(&key, &blob, &png).expect("sealed existing blob"));
    stored.set_faults(Faults { changed_while_reading: vec![blob.clone()], ..Faults::default() });
    let nest: Arc<dyn Nest> = Arc::new(HideListedObject { inner: stored.clone(), hidden: blob });
    let mut a = open_mac("a", nest, &key, memory_db(), |cfg| cfg.blob_attempts = 2);
    a.did(LocalChange::Captured { clip: image_clip("sha-changing-blob", &png) });

    for round in 1..=3 {
        let refused = a.sync();
        assert_eq!(
            refused.blobs_published,
            0,
            "round {round}: a read that authenticated nothing was acknowledged"
        );
    }
    stored.set_faults(Faults::default());
    let retried = a.sync();
    assert_eq!(retried.blobs_published, 1, "the changed blob left the pending queue before a stable read");
}

#[test]
fn an_image_travels_as_a_blob_and_attaches_once_icloud_has_it() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    let report = a.sync();
    assert_eq!(report.blobs_published, 1);
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    assert!(nest.peek(&blob).is_some(), "the blob is in the folder");
    assert!(!contains(&nest.peek(&blob).expect("present"), "IHDR"), "as ciphertext");

    // B's copy of the blob is still in iCloud: two download requests until it is here.
    let mut faults = Faults::default();
    faults.not_downloaded.insert(blob.clone(), 2);
    nest.set_faults(faults);
    b.sync();
    assert!(b.history.clips.contains_key("sha-shot"), "the clip is shown at once, with its preview");
    assert!(!b.history.attached.contains_key(&("sha-shot".into(), PNG.into())), "and the image follows");
    assert_eq!(b.engine.status().state, SyncState::Syncing, "and the footer says so");
    b.sync();
    b.sync();
    assert_eq!(b.history.attached.get(&("sha-shot".into(), PNG.into())), Some(&png), "it attached when it arrived");
    assert_eq!(nest.downloads_requested().iter().filter(|k| **k == blob).count(), 2, "asked twice, exactly");
}

#[test]
fn an_image_over_sync_max_blob_bytes_is_said_but_never_sent() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| cfg.policy.max_blob_bytes = 100_000);
    let mut b = mac("b", &nest, &key);
    let png = vec![7u8; 150_000];
    a.did(LocalChange::Captured { clip: image_clip("sha-big", &png) });
    assert_eq!(a.sync().blobs_published, 0);
    assert!(!nest.keys().iter().any(|k| k.contains("/blobs/")), "{:?}", nest.keys());
    b.sync();
    let clip = shown(&b, "sha-big");
    let flavor = clip.flavors.iter().find(|f| f.uti == PNG).expect("the flavour is named");
    assert_eq!((flavor.size, flavor.bytes.is_none()), (150_000, true), "named, sized, not here");
}

// ---------------------------------------------------------------------------------------------
// Chaos
// ---------------------------------------------------------------------------------------------

/// An evicted (dataless) segment: listed, a placeholder on read, downloaded on request, then read.
/// After `download_polls` requests without arrival the status says "waiting for iCloud" — a fact,
/// never a verdict.
#[test]
fn an_evicted_segment_is_downloaded_on_request_and_read_when_it_arrives() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "copied on a");
    a.sync();
    let segment = log_keys(&nest, &a.device()).into_iter().find(|k| k.contains("/log-")).expect("a segment");
    let mut faults = Faults::default();
    faults.not_downloaded.insert(segment.clone(), 5);
    nest.set_faults(faults);

    for round in 1..=3 {
        b.sync();
        assert!(!b.history.clips.contains_key("sha-x"), "round {round}: nothing to read yet");
    }
    assert!(
        b.engine.status().problems.contains(&Problem::WaitingForICloud { objects: 1 }),
        "{:?}",
        b.engine.status().problems
    );
    b.sync();
    b.sync();
    assert!(!b.history.clips.contains_key("sha-x"), "five requests are needed, and five rounds asked");
    b.sync();
    assert!(b.history.clips.contains_key("sha-x"), "read on the round after the fifth request");
    assert_eq!(nest.downloads_requested().iter().filter(|k| **k == segment).count(), 5, "and not asked again");
    assert!(!b.engine.status().problems.iter().any(|p| matches!(p, Problem::WaitingForICloud { .. })));
}

fn a_big_segment(a: &mut Mac, nest: &FakeNest) -> String {
    // Three notes of ~30 KB in one round: one segment of ~90 KB, two 64 KiB chunks.
    for (id, fill) in [("n1", 'a'), ("n2", 'b'), ("n3", 'c')] {
        let body: String = std::iter::repeat_n(fill, 30_000).collect();
        a.did(LocalChange::NoteSaved { id: id.into(), title: Some(format!("note {id}")), body: Some(body), pinned: Some(false) });
    }
    let before = log_keys(nest, &a.device());
    a.sync();
    log_keys(nest, &a.device()).into_iter().find(|k| !before.contains(k) && k.contains("/log-")).expect("one new segment")
}

/// A segment cut short is applied whole or not at all (review item #3). What is missing past the
/// cut may be exactly what changes the meaning of what came before it — the hide of a clip it
/// copies, the delete of a note it saved — and cutting a file short needs no secret.
#[test]
fn a_segment_truncated_mid_upload_applies_nothing_until_it_is_whole() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let segment = a_big_segment(&mut a, &nest);
    assert!(segment.contains("/log-"), "{segment}");
    let whole = nest.peek(&segment).expect("present");
    assert!(whole.len() > crypto::CHUNK_PLAINTEXT_BYTES + crypto::HEADER_BYTES, "two chunks: {}", whole.len());

    // The upload is 80% there: past the first chunk.
    let mut faults = Faults::default();
    faults.truncate_to.insert(segment.clone(), whole.len() * 80 / 100);
    nest.set_faults(faults);
    b.sync();
    assert_eq!(b.engine.status().state, SyncState::Syncing, "a download in flight is not a problem");
    assert!(!b.history.notes.contains_key("n1"), "nothing from a segment cut short is applied, not even its first chunk");
    assert!(b.engine.lattice().items.is_empty(), "nor folded");

    // The rest arrives.
    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.notes["n3"].1.len(), 30_000);
    assert_converged(&[&a, &b]);
}

#[test]
fn a_truncated_segment_that_never_grows_is_given_up_after_a_bounded_number_of_rounds() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let segment = a_big_segment(&mut a, &nest);
    let whole = nest.peek(&segment).expect("present");
    let mut faults = Faults::default();
    faults.truncate_to.insert(segment.clone(), whole.len() * 80 / 100);
    nest.set_faults(faults);

    // Round 1 reads it; rounds 2-4 see it unchanged; stall_polls is 3.
    let mut verdict_at = None;
    for round in 1..=6 {
        b.sync();
        if b.engine.status().problems.iter().any(|p| matches!(p, Problem::Damaged { key, .. } if *key == segment)) {
            verdict_at = Some(round);
            break;
        }
    }
    assert_eq!(verdict_at, Some(4), "given up after exactly stall_polls unchanged rounds");
    assert!(!b.history.notes.contains_key("n1"), "and none of it was applied: what is missing may undo it");
    // A provider that finally delivers it is read again.
    nest.set_faults(Faults::default());
    b.sync();
    b.sync();
    assert_eq!(b.history.notes["n3"].1.len(), 30_000);
    assert!(!b.engine.status().problems.iter().any(|p| matches!(p, Problem::Damaged { .. })), "{:?}", b.engine.status().problems);
}

/// A changed byte needs no secret either, so it is treated as a cut is: the segment is reported and
/// none of it is applied.
#[test]
fn a_tampered_segment_is_rejected_and_none_of_it_is_applied() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let segment = a_big_segment(&mut a, &nest);
    let mut bytes = nest.peek(&segment).expect("present");
    let in_second_chunk = crypto::HEADER_BYTES + crypto::CHUNK_PLAINTEXT_BYTES + crypto::CHUNK_TAG_BYTES + 100;
    bytes[in_second_chunk] ^= 0x20;
    nest.preload(&segment, &bytes);

    b.sync();
    assert!(!b.history.notes.contains_key("n1"), "not even the authentic first chunk: the damage may have taken its undoing");
    assert!(!b.history.notes.get("n3").is_some_and(|n| n.1.len() == 30_000), "no record from the altered chunk");
    b.sync();
    let damaged = b.engine.status().problems.iter().find_map(|p| match p {
        Problem::Damaged { key, why } if *key == segment => Some(why.clone()),
        _ => None,
    });
    assert!(damaged.as_deref().is_some_and(|w| w.contains("part 2")), "named, with the part: {damaged:?}");
    assert_eq!(b.engine.status().state, SyncState::Problem);
}

#[test]
fn a_segment_forged_without_the_secret_is_rejected_and_merges_nothing() {
    let key = NestKey::generate().expect("random");
    let forger = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut b = mac("b", &nest, &key);

    // The forger writes a well-formed segment under a device prefix of their choosing.
    let fake_device = dibs_lib::sync::DeviceUuid::parse("deadbeef-0000-4000-8000-00000000f00d").expect("uuid");
    let object = keys::log_key(&fake_device, 0).expect("formats");
    let insert = Record::Insert(Box::new(dibs_lib::sync::merge::Insert {
        hash: "sha-forged".into(),
        id: "forged".into(),
        copy_count: 1,
        incarnation: 0,
        first_copied_at: "2026-10-28T00:00:00.000Z".into(),
        last_copied_at: "2026-10-28T00:00:00.000Z".into(),
        existence_lamport: 1,
        utis: [TEXT.to_owned()].into_iter().collect(),
        preview: "click this link".into(),
        provenance: Default::default(),
        pinned: true,
        pin_alias: None,
        meta_json: "{}".into(),
    }));
    let plain = record::encode_segment(fake_device.as_record_id(), 0, &[codec::encode(&insert, None).expect("encodes")], true)
        .expect("frames");
    nest.preload(&object, &crypto::seal(&forger, &object, &plain).expect("seals"));
    b.sync();
    assert!(b.history.clips.is_empty(), "nothing merged");
    assert!(b.engine.status().problems.contains(&Problem::WrongKey { objects: 1 }), "{:?}", b.engine.status().problems);

    // Wearing this Nest's key id: it does not authenticate.
    let mut relabelled = crypto::seal(&forger, &object, &plain).expect("seals");
    relabelled[8..16].copy_from_slice(&key.key_id().0);
    nest.preload(&object, &relabelled);
    b.sync();
    b.sync();
    assert!(b.history.clips.is_empty(), "nothing merged");
    assert!(b.engine.view().clips.is_empty() && b.engine.lattice().hashes.is_empty(), "not even into the lattice");
    assert!(b.engine.status().problems.iter().any(|p| matches!(p, Problem::Damaged { key, .. } if *key == object)));
}

#[test]
fn a_mac_holding_another_key_reads_nothing_and_says_which_remedy() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    copy(&a, "sha-x", "x");
    a.sync();
    let mut stranger = mac("stranger", &nest, &NestKey::generate().expect("random"));
    stranger.sync();
    assert!(stranger.history.clips.is_empty());
    assert!(stranger.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { objects } if *objects >= 1)));
    // Typing the right recovery code fixes it — the same Nest, now readable.
    let code = RecoveryCode::parse(&key.expose_recovery_code().expose()).expect("parses");
    let mut joined = mac("joined", &nest, &NestKey::from_recovery_code(&code));
    joined.sync();
    assert!(joined.history.clips.contains_key("sha-x"));
}

#[test]
fn a_full_disk_leaves_nothing_half_written_and_publishes_once_there_is_room() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.sync();
    let before = nest.keys();
    nest.set_faults(Faults { disk_full_after: Some(0), ..Faults::default() });
    copy(&a, "sha-x", "copied while the disk was full");
    a.sync();
    assert!(a.engine.status().problems.contains(&Problem::DiskFull), "{:?}", a.engine.status().problems);
    assert_eq!(nest.keys(), before, "no object and no temporary was left behind");

    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-x"), "published once there was room");
}

/// THE COUNTER RULING, end to end. The engine commits the counter, the records and their segment
/// number durably, then publishes. A crash in between — modelled by a publish that fails and an
/// engine that is dropped — comes back, publishes the SAME records under the SAME number, and
/// issues no stamp twice.
#[test]
fn a_crash_between_the_durable_commit_and_the_publish_republishes_and_reuses_no_stamp() {
    let dir = tempfile::tempdir().expect("scratch");
    let db_path = dir.path().join("dibs.db");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut b = mac("b", &nest, &key);

    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    a.sync();
    nest.set_faults(Faults { disk_full_after: Some(0), ..Faults::default() });
    copy(&a, "sha-x", "before the crash");
    a.sync();
    let device = a.device();
    let stamp_before = a.engine.lattice().hashes["sha-x"].claims.values().map(|c| c.existence_lamport()).max().expect("a claim");
    drop(a); // the crash

    nest.set_faults(Faults::default());
    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    let report = a.sync();
    assert_eq!(report.records_stamped, 0, "nothing was re-stamped: the records were durable");
    assert_eq!(report.segments_published, vec![0], "published under the number committed before the crash");
    copy(&a, "sha-y", "after the crash");
    a.sync();
    let stamp_after = a.engine.lattice().hashes["sha-y"].claims.values().map(|c| c.existence_lamport()).max().expect("a claim");
    assert!(stamp_after > stamp_before, "a stamp after the crash ({stamp_after}) is above the one before ({stamp_before})");

    b.sync();
    b.sync();
    assert!(b.history.clips.contains_key("sha-x") && b.history.clips.contains_key("sha-y"));
    let segments: Vec<String> = log_keys(&nest, &device).into_iter().filter(|k| k.contains("/log-")).collect();
    assert_eq!(segments.len(), 2, "one segment per round, no duplicate: {segments:?}");
}

/// A Mac restored from a backup (Time Machine, a cloned disk on the SAME hardware) comes back with
/// an older database: an older counter, older resume points, an older segment floor. Before it
/// stamps anything it re-reads its own segments — the resume points it lost say they are unread —
/// so its next stamp is above everything it had published, and its next segment number is free.
#[test]
fn a_mac_restored_from_a_backup_stamps_above_what_it_had_already_published() {
    let dir = tempfile::tempdir().expect("scratch");
    let db_path = dir.path().join("dibs.db");
    let backup = dir.path().join("backup.db");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut b = mac("b", &nest, &key);

    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    copy(&a, "sha-x", "x");
    a.sync();
    let device = a.device();
    drop(a);
    std::fs::copy(&db_path, &backup).expect("the backup");

    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    copy(&a, "sha-y", "y");
    a.sync();
    let published_high = a.engine.lattice().hashes["sha-y"].claims.values().map(|c| c.existence_lamport()).max().expect("a claim");
    drop(a);

    // The restore.
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    std::fs::copy(&backup, &db_path).expect("restores");
    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    assert!(!a.engine.lattice().hashes.contains_key("sha-y"), "the fixture really did go back in time");
    a.did(LocalChange::Renamed { hash: "sha-x".into(), label: Some("after the restore".into()), secret: false });
    let report = a.sync();
    assert_eq!(report.segments_published, vec![2], "segments 0 and 1 are taken; the restore re-used neither");
    let rename = a.engine.lattice().hashes["sha-x"].label.stamp.counter;
    assert!(rename > published_high, "the rename at {rename} is above the {published_high} published before the restore");

    b.sync();
    assert_eq!(shown(&b, "sha-x").label.as_deref(), Some("after the restore"));
    assert!(b.history.clips.contains_key("sha-y"), "and nothing published before the restore was lost");
    assert_eq!(log_keys(&nest, &device).iter().filter(|k| k.contains("/log-")).count(), 3);
}

/// A Mac whose counter is a million ahead (busy for years) and whose wall clock is a year off, and
/// one a year behind. Nothing reads the wall clock and the counter only orders, so the same
/// history with the skew and without it reaches the same answer.
///
/// Which edit wins a concurrent rename is decided by who STAMPS later, and stamps are issued at the
/// round, after the pull: the Mac that syncs second wins (`DIBS-M65` open question 2's "the returning
/// device always wins"). That is the same with or without skew, which is what is asserted.
#[test]
fn clock_skew_changes_no_decision() {
    fn scenario(skewed: bool) -> (Option<String>, Vec<(String, AppliedClip)>) {
        let key = NestKey::generate().expect("random");
        let nest = Arc::new(FakeNest::new());
        let conn = memory_db();
        if skewed {
            SyncDb::new(&conn, key.at_rest()).raise_lamport(1_000_000).expect("raises");
        }
        let mut busy = open_mac("busy", nest.clone(), &key, conn, |_| {});
        let mut idle = mac("idle", &nest, &key);
        if skewed {
            busy.skew_days = 400;
            idle.skew_days = -400;
        }
        copy(&idle, "sha-x", "x");
        settle(&mut [&mut busy, &mut idle]);
        busy.did(LocalChange::Renamed { hash: "sha-x".into(), label: Some("busy's".into()), secret: false });
        idle.did(LocalChange::Renamed { hash: "sha-x".into(), label: Some("idle's".into()), secret: false });
        settle(&mut [&mut busy, &mut idle]);
        assert_converged(&[&busy, &idle]);
        let label = shown(&idle, "sha-x").label;
        // Stamps differ with the skew; strip what depends on them, keep what the user sees.
        let shown: Vec<(String, AppliedClip)> = idle
            .history
            .clips
            .iter()
            .map(|(h, c)| (h.clone(), AppliedClip { first_copied_at: String::new(), last_copied_at: String::new(), ..c.clone() }))
            .collect();
        (label, shown)
    }
    let (plain, skewed) = (scenario(false), scenario(true));
    assert_eq!(plain.0.as_deref(), Some("idle's"), "the Mac that synced second wins, by the rule above");
    assert_eq!(plain.0, skewed.0, "the skew changed who won");
    assert_eq!(plain.1.len(), skewed.1.len());
}

/// "Erase everything" on one Mac: the other Macs erase too, and are told who and when.
#[test]
fn erasing_everything_on_one_mac_erases_the_others_and_tells_them_who() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&a, "sha-1", "one");
    copy(&b, "sha-2", "two");
    b.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("kept".into()), body: Some("notes are not history".into()), pinned: Some(false) });
    settle(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(c.history.clips.len(), 2);

    a.did(LocalChange::ErasedEverything { at: "2026-10-28T12:00:00.000Z".into(), device_name: "Studio".into() });
    settle(&mut [&mut a, &mut b, &mut c]);
    for m in [&a, &b, &c] {
        assert!(m.history.clips.is_empty(), "{} still shows clips", m.name);
        assert_eq!(m.history.notes.len(), 1, "{}: notes are not erased", m.name);
    }
    assert_eq!(c.history.notices, vec![("Studio".to_owned(), "2026-10-28T12:00:00.000Z".to_owned())]);
    assert!(c.engine.status().notes.iter().any(|n| matches!(n, SyncNote::HistoryErased { device_name, .. } if device_name == "Studio")));
    // A copy made after the erase is a clip again.
    copy(&b, "sha-3", "after");
    settle(&mut [&mut a, &mut b, &mut c]);
    assert!(a.history.clips.contains_key("sha-3"));
}

/// "Erase synced data": the Nest is retired for every Mac; each removes its own objects; local
/// history stays.
#[test]
fn retiring_the_nest_stops_every_mac_and_each_removes_its_own_objects() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    copy(&b, "sha-2", "two");
    settle(&mut [&mut a, &mut b]);
    let removed = a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    assert!(removed >= 1);
    b.sync();
    assert_eq!(b.engine.status().state, SyncState::Off);
    assert_eq!(b.engine.status().problems, vec![Problem::Retired]);
    assert_eq!(b.history.clips.len(), 2, "local history is untouched");
    let left: Vec<String> = nest.keys().into_iter().filter(|k| keys::recognise(k).is_some()).collect();
    assert_eq!(left, vec![keys::retired_key(&a.device())], "only the statement remains: {left:?}");
}

/// Two Macs writing their first segments at the same time do not collide: each writes only under
/// its own prefix, and a listing in any order with duplicates changes nothing.
#[test]
fn a_shuffled_duplicated_listing_and_two_macs_publishing_in_one_round_converge() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::with_faults(Faults { reverse_listings: true, duplicate_listings: true, ..Faults::default() }));
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    for i in 0..20 {
        copy(&a, &format!("sha-{}", i % 7), &format!("text {}", i % 7));
        copy(&b, &format!("sha-{}", (i + 3) % 9), &format!("text {}", (i + 3) % 9));
        if i % 4 == 0 {
            c.did(LocalChange::Pinned { hash: format!("sha-{}", i % 5), pinned: i % 8 == 0, secret: false });
        }
        if i % 5 == 0 {
            a.sync();
            b.sync();
            c.sync();
        }
    }
    settle(&mut [&mut a, &mut b, &mut c]);
    assert_converged(&[&a, &b, &c]);
}

// ---------------------------------------------------------------------------------------------
// Two processes, one real folder
// ---------------------------------------------------------------------------------------------

/// What one child process does: open the shared folder as its own Mac, and copy, pin and sync in a
/// loop, publishing into the folder while the other child does the same.
fn child_run(dir: &Path, db: &Path, code: &str, role: &str, rounds: u32) {
    let key = NestKey::from_recovery_code(&RecoveryCode::parse(code).expect("the code"));
    let device = device_for(role, &key);
    // Staged beside its database, as the app stages beside `dibs.db` (providers.md R12).
    let nest: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(dir, device.clone())).with_outside_staging(staging_beside(db)));
    let mut cfg = config_for(device, role);
    cfg.segment_records = 8;
    let mut engine = Engine::open(file_db(db), Box::new(nest), key, cfg).expect("opens");
    let mut history = FakeHistory::default();
    for i in 0..rounds {
        let hash = format!("sha-{role}-{}", i % 11);
        engine
            .record(&LocalChange::Captured { clip: text_clip(&hash, &format!("{role}-{i}"), &format!("{role} copied {}", i % 11)) })
            .expect("queues");
        // Both children copy the same shared clip, the case union-by-hash exists for.
        engine.record(&LocalChange::Captured { clip: text_clip("sha-shared", &format!("{role}-shared"), "both copied this") }).expect("queues");
        if i % 3 == 0 {
            engine.record(&LocalChange::Pinned { hash: hash.clone(), pinned: true, secret: false }).expect("queues");
        }
        engine.round(&mut history, &format!("2026-10-28T10:00:{:02}.000Z", i % 60)).expect("a round");
        let problems = &engine.status().problems;
        assert!(problems.is_empty(), "{role} round {i}: {problems:?}");
    }
}

/// The staging folder of the Mac whose database is `db`: beside it, as `sync-staging` is beside
/// `dibs.db` in the app.
fn staging_beside(db: &Path) -> std::path::PathBuf {
    db.with_extension("staging")
}

/// The child half: runs only when the parent below spawns this binary with the environment set.
#[test]
#[ignore = "a child process of two_processes_writing_one_real_folder_at_once_converge"]
fn sync_child_process() {
    let Ok(dir) = std::env::var("DIBS_SYNC_CHILD_DIR") else { return };
    let db = std::env::var("DIBS_SYNC_CHILD_DB").expect("a database");
    let code = std::env::var("DIBS_SYNC_CHILD_CODE").expect("the code");
    let role = std::env::var("DIBS_SYNC_CHILD_ROLE").expect("a role");
    let rounds: u32 = std::env::var("DIBS_SYNC_CHILD_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(30);
    child_run(Path::new(&dir), Path::new(&db), &code, &role, rounds);
}

/// Two child processes copying and syncing into one real directory at the same time, then each
/// reopened and run to quiescence: both reach one history, holding both Macs' clips.
fn two_processes_over(dir: &Path, data: &Path, rounds: u32) -> BTreeMap<String, AppliedClip> {
    let key = NestKey::generate().expect("random");
    let code = key.expose_recovery_code().expose();
    let exe = std::env::current_exe().expect("this test binary");
    let mut children = Vec::new();
    for role in ["alpha", "bravo"] {
        let child = std::process::Command::new(&exe)
            .args(["--exact", "sync_child_process", "--ignored", "--nocapture", "--test-threads=1"])
            .env("DIBS_SYNC_CHILD_DIR", dir)
            .env("DIBS_SYNC_CHILD_DB", data.join(format!("{role}.db")))
            .env("DIBS_SYNC_CHILD_CODE", &code)
            .env("DIBS_SYNC_CHILD_ROLE", role)
            .env("DIBS_SYNC_CHILD_ROUNDS", rounds.to_string())
            // Piped, so `wait_with_output` below has the child's output to report and check —
            // inherited, it had none, and the child's libtest lines landed in this binary's.
            // A few hundred bytes each: neither child can fill a pipe while the other is read.
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawns");
        children.push((role, child));
    }
    for (role, child) in children {
        let out = child.wait_with_output().expect("waits");
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{role} failed:\n{stdout}\n{stderr}");
        // The child's own libtest summary, read here: proof it ran the one test it was started
        // for, and kept out of this binary's output, where a second `test result:` line inside
        // this binary's section is a run the release gate's record cannot read
        // (`scripts/baseline-compare.mjs`'s parseCargoTest checks each section against one summary).
        assert!(stdout.contains("test result: ok. 1 passed"), "{role} did not run sync_child_process:\n{stdout}\n{stderr}");
    }

    // Reopen each as itself and settle. The temporaries of two writers never collided, or a
    // publish above would have failed. Each child's history was in its own process, so the
    // reopened engines forget what they applied and apply everything to a fresh one.
    let mut macs: Vec<Mac> = ["alpha", "bravo"]
        .into_iter()
        .map(|role| {
            let db = data.join(format!("{role}.db"));
            let conn = file_db(&db);
            conn.execute("DELETE FROM sync_applied", []).expect("forgets the applied marks");
            let device = device_for(role, &key);
            let nest: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(dir, device)).with_outside_staging(staging_beside(&db)));
            open_mac(if role == "alpha" { "alpha" } else { "bravo" }, nest, &key, conn, |_| {})
        })
        .collect();
    for _ in 0..4 {
        for m in macs.iter_mut() {
            m.sync();
        }
    }
    let (a, b) = (&macs[0], &macs[1]);
    assert_eq!(a.engine.status().state, SyncState::Synced, "{:?}", a.engine.status());
    assert_eq!(b.engine.status().state, SyncState::Synced, "{:?}", b.engine.status());
    assert_converged(&[a, b]);
    let view = a.engine.view();
    assert!(view.clips.keys().any(|h| h.starts_with("sha-alpha")) && view.clips.keys().any(|h| h.starts_with("sha-bravo")));
    assert_eq!(view.clips["sha-shared"].copy_count(), 2 * u64::from(rounds), "every copy on both Macs counted once");
    // No temporary ever entered the folder (R12), and none was left in either Mac's staging.
    fn files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                files(&entry.path(), out);
            } else {
                out.push(entry.path());
            }
        }
    }
    let mut in_nest = Vec::new();
    files(dir, &mut in_nest);
    assert!(!in_nest.iter().any(|p| p.to_string_lossy().ends_with(".tmp")), "a temporary in the folder: {in_nest:?}");
    for role in ["alpha", "bravo"] {
        let staging = staging_beside(&data.join(format!("{role}.db")));
        let leftovers = std::fs::read_dir(&staging).map(|d| d.count()).unwrap_or(0);
        assert_eq!(leftovers, 0, "no temporary left behind in {}", staging.display());
    }
    a.history.clips.clone()
}

#[test]
fn two_processes_writing_one_real_folder_at_once_converge() {
    let dir = tempfile::tempdir().expect("scratch");
    let data = tempfile::tempdir().expect("scratch");
    let clips = two_processes_over(dir.path(), data.path(), 30);
    assert_eq!(clips.len(), 11 + 11 + 1);
}

/// The same over a folder the environment names — an iCloud Drive folder on a Mac that has it, for
/// the two-Mac test plan's first step (`docs/superpowers/sync-two-mac-test-plan.md`):
///
/// ```sh
/// DIBS_SYNC_TEST_DIR="$HOME/Library/Mobile Documents/com~apple~CloudDocs/Dibs Sync Test" \
///   cargo test --test sync_engine -- --ignored --exact two_processes_over_a_named_folder --nocapture
/// ```
#[test]
#[ignore = "names a real folder through DIBS_SYNC_TEST_DIR; run by hand on a Mac"]
fn two_processes_over_a_named_folder() {
    let dir = std::path::PathBuf::from(std::env::var("DIBS_SYNC_TEST_DIR").expect("DIBS_SYNC_TEST_DIR"));
    let run = dir.join(format!("run-{}", std::process::id()));
    std::fs::create_dir_all(&run).expect("the folder is writable");
    let data = tempfile::tempdir().expect("scratch");
    let clips = two_processes_over(&run, data.path(), 30);
    println!("converged over {}: {} clips", run.display(), clips.len());
}

// ---------------------------------------------------------------------------------------------
// Found by the independent re-check of 2026-10-28, each written to fail first
// ---------------------------------------------------------------------------------------------

fn clip_at(hash: &str, id: &str, text: &str, first: &str, last: &str) -> LocalClip {
    LocalClip { first_copied_at: first.to_owned(), last_copied_at: last.to_owned(), ..text_clip(hash, id, text) }
}

/// A round that read the folder and then failed — the folder went away before the commit — must
/// leave nothing half-known: what it read is read again, and stored, by the next round.
#[test]
fn a_round_that_fails_after_its_pull_loses_nothing_it_read() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let dir = tempfile::tempdir().expect("scratch");
    let mut a = mac("a", &nest, &key);
    copy(&a, "sha-x", "read, then the folder went away");
    a.sync();

    let mut b = open_mac("b", nest.clone(), &key, file_db(&dir.path().join("b.db")), |_| {});
    copy(&b, "sha-mine", "queued on b");
    // The pull's listing goes through; the next one, finding b's segment number, does not.
    nest.set_faults(Faults { lists_before_failing: Some(1), ..Faults::default() });
    let now = b.now();
    let failed = b.engine.round(&mut b.history, &now);
    assert!(failed.is_err() || b.engine.status().state == SyncState::Problem, "{failed:?}");
    assert_eq!(&b.engine.stored_lattice().expect("loads"), b.engine.lattice(), "a failed round keeps memory and disk equal");
    nest.set_faults(Faults::default());
    b.sync();
    drop(b);

    // Restarted: everything b read is still known, and its own clip went out.
    let b = open_mac("b", nest.clone(), &key, file_db(&dir.path().join("b.db")), |_| {});
    assert!(b.engine.view().clips.contains_key("sha-x"), "the clip b read before the failure survived the restart");
    a.sync();
    assert!(a.history.clips.contains_key("sha-mine"));
}

/// Copied, then hidden before the round that would have published it: nothing of it leaves —
/// not its text, not the name it was given in between.
#[test]
fn a_clip_hidden_before_its_first_round_never_leaves_the_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    copy(&a, "sha-fast", "sk-live-hidden-a-second-later");
    a.did(LocalChange::Renamed { hash: "sha-fast".into(), label: Some("prod creds".into()), secret: false });
    a.did(LocalChange::Hidden { hash: "sha-fast".into(), secret: true, clip: None });
    a.sync();
    a.sync();
    for (k, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "sk-live-hidden"), "{k} carries the hidden text");
        assert!(!contains(&plain, "prod creds"), "{k} carries the hidden clip's name");
        assert!(!contains(&plain, "sha-fast"), "{k} names the hidden clip at all");
    }
    let mut b = mac("b", &nest, &key);
    b.sync();
    assert!(!b.history.clips.contains_key("sha-fast"));
}

/// A clip the Nest never had — refused at capture, here from an excluded app — stays refused when
/// it is renamed, pinned, given a letter or deleted: none of those may name it to the other Macs.
#[test]
fn an_edit_or_delete_of_a_clip_the_nest_never_had_stays_on_this_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.exclude_apps.insert("com.example.vault".into());
    });
    let mut clip = text_clip("sha-vault", "id-vault", "a vault entry");
    clip.source_bundle_id = "com.example.vault".into();
    assert!(matches!(a.did(LocalChange::Captured { clip }), Admission::KeptHere(Refusal::ExcludedApp(_))));
    for change in [
        LocalChange::Renamed { hash: "sha-vault".into(), label: Some("prod token".into()), secret: false },
        LocalChange::Pinned { hash: "sha-vault".into(), pinned: true, secret: false },
        LocalChange::Aliased { hash: "sha-vault".into(), letter: Some("v".into()), secret: false },
    ] {
        assert!(matches!(a.did(change), Admission::KeptHere(Refusal::NothingToTell)));
    }
    a.did(LocalChange::Deleted { hash: "sha-vault".into(), at: "2026-10-28T11:00:00.000Z".into() });
    a.sync();
    for (k, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "sha-vault"), "{k} names a clip that never synced");
        assert!(!contains(&plain, "prod token"), "{k} carries its name");
    }
}

/// Settings are applied only where THIS Mac chose to sync them, and a `sync.*` key never is —
/// whatever another Mac, buggy or older, sends.
#[test]
fn a_setting_this_mac_does_not_sync_is_never_applied_from_another() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.synced_settings.insert("sync.enabled".into());
    });
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.synced_settings = ["behavior.pasteAutomatically".to_owned()].into_iter().collect();
    });
    a.did(LocalChange::SettingChanged { key: "appearance.textSize".into(), value_json: "18".into() });
    a.did(LocalChange::SettingChanged { key: "sync.enabled".into(), value_json: "false".into() });
    a.did(LocalChange::SettingChanged { key: "behavior.pasteAutomatically".into(), value_json: "true".into() });
    a.sync();
    b.sync();
    assert_eq!(b.history.settings.get("behavior.pasteAutomatically").map(String::as_str), Some("true"));
    assert!(!b.history.settings.contains_key("appearance.textSize"), "b does not sync text size");
    assert!(!b.history.settings.contains_key("sync.enabled"), "no Mac turns sync off on another");
}

/// A note renamed and renamed back before the round: the Nest ends where the user did.
#[test]
fn a_note_saved_and_saved_back_before_a_round_ends_as_it_was_saved() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let save = |title: &str| LocalChange::NoteSaved { id: "note-1".into(), title: Some(title.into()), body: Some("milk".into()), pinned: Some(false) };
    a.did(save("groceries"));
    settle(&mut [&mut a, &mut b]);
    a.did(save("shopping"));
    a.did(save("groceries"));
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.notes.get("note-1").map(|n| n.0.as_str()), Some("groceries"));
    assert_converged(&[&a, &b]);
}

/// A Mac joining with a history of its own unpins nothing the other Mac pinned: its seed says the
/// clip exists and how often it was copied here, not that it is unpinned.
#[test]
fn a_mac_joining_with_history_unpins_nothing_the_other_mac_pinned() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    copy(&a, "sha-both", "copied on both Macs before they synced");
    a.did(LocalChange::Pinned { hash: "sha-both".into(), pinned: true, secret: false });
    a.did(LocalChange::Renamed { hash: "sha-both".into(), label: Some("shared".into()), secret: false });
    a.sync();

    let mut b = mac("b", &nest, &key);
    b.did(LocalChange::Seeded { clip: text_clip("sha-both", "b-sha-both", "copied on both Macs before they synced"), copies: 1, imported: false });
    settle(&mut [&mut a, &mut b]);
    for m in [&a, &b] {
        let clip = shown(m, "sha-both");
        assert!(clip.pinned, "{} shows it unpinned", m.name);
        assert_eq!(clip.label.as_deref(), Some("shared"), "{}", m.name);
    }
    assert_converged(&[&a, &b]);
}

/// Turning sync on keeps the copy counts a Mac already had: a seed is not one more copy.
#[test]
fn seeding_keeps_the_copy_counts_each_mac_already_had() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.did(LocalChange::Seeded { clip: text_clip("sha-often", "a-often", "copied five times here"), copies: 5, imported: false });
    a.sync();
    assert_eq!(shown(&a, "sha-often").copy_count, 5, "a's own count survived sync starting");
    b.did(LocalChange::Seeded { clip: text_clip("sha-often", "b-often", "copied five times here"), copies: 2, imported: false });
    settle(&mut [&mut a, &mut b]);
    assert_eq!(shown(&a, "sha-often").copy_count, 7);
    assert_eq!(shown(&b, "sha-often").copy_count, 7);
}

/// The new-life ruling holds when the other Mac brought the clip back first: this Mac's re-copy
/// of its old row does not carry the old life's first copy into the new one.
#[test]
fn a_recopy_after_another_mac_brought_a_clip_back_starts_at_this_life() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    a.did(LocalChange::Captured { clip: clip_at("sha-life", "id-life", "back again", "2026-10-28T09:00:00.000Z", "2026-10-28T09:00:00.000Z") });
    settle(&mut [&mut a, &mut b]);
    b.did(LocalChange::Deleted { hash: "sha-life".into(), at: "2026-10-28T10:00:00.000Z".into() });
    settle(&mut [&mut a, &mut b]);
    // Both re-copy their held rows, which keep the first copy of the old life; a first.
    a.did(LocalChange::Captured { clip: clip_at("sha-life", "id-life", "back again", "2026-10-28T09:00:00.000Z", "2026-10-28T10:30:00.000Z") });
    a.sync();
    b.did(LocalChange::Captured { clip: clip_at("sha-life", "id-life", "back again", "2026-10-28T09:00:00.000Z", "2026-10-28T11:00:00.000Z") });
    settle(&mut [&mut a, &mut b]);
    for m in [&a, &b] {
        assert_eq!(shown(m, "sha-life").first_copied_at, "2026-10-28T10:30:00.000Z", "{}", m.name);
    }
}

/// A Mac whose own segments are still in iCloud — reinstalled, its old log evicted — stamps
/// nothing until it has read them: its counter cannot know what it already issued.
#[test]
fn while_this_macs_own_segments_are_still_in_icloud_it_stamps_nothing() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    for i in 0..5 {
        copy(&a, &format!("sha-old-{i}"), &format!("before the reinstall {i}"));
    }
    a.sync();
    let issued = dibs_lib::sync::merge::highest_lattice_stamp(a.engine.lattice());
    let own = log_keys(&nest, &a.device());
    drop(a);

    // The same Mac, a fresh database, its log not downloaded.
    let mut again = mac("a", &nest, &key);
    nest.set_faults(Faults { not_downloaded: own.iter().map(|k| (k.clone(), u32::MAX)).collect(), ..Faults::default() });
    copy(&again, "sha-new", "after the reinstall");
    let report = again.sync();
    assert_eq!(report.records_stamped, 0, "stamped before reading its own log");
    assert!(again.engine.status().pending > 0);
    nest.set_faults(Faults::default());
    let report = again.sync();
    assert!(report.records_stamped > 0);
    let claim = again.engine.lattice().hashes["sha-new"].claims.values().map(|c| c.existence_lamport()).max().expect("a claim");
    assert!(claim > issued, "the new copy is stamped above everything the old install issued ({claim} <= {issued})");
}

/// One blob that never arrives does not keep the others from arriving.
#[test]
fn a_blob_that_never_arrives_does_not_starve_the_others() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), |cfg| cfg.blobs_per_round = 1);
    let shots: Vec<(String, Vec<u8>)> =
        (0..3u8).map(|i| (format!("sha-shot-{i}"), (0..120_000u32).map(|j| ((j + u32::from(i)) % 251) as u8).collect())).collect();
    for (hash, png) in &shots {
        a.did(LocalChange::Captured { clip: image_clip(hash, png) });
    }
    a.sync();
    let mut names: Vec<String> = shots
        .iter()
        .map(|(h, png)| keys::blob_key(&a.device(), &local::blob_name_for(&key, h, PNG, png.len() as u64)).expect("a name"))
        .collect();
    names.sort();
    let stuck = names[0].clone();
    nest.set_faults(Faults { not_downloaded: [(stuck.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    for _ in 0..8 {
        b.sync();
    }
    let attached = b.history.attached.len();
    assert_eq!(attached, 2, "the two blobs that are here attached, one a round, past the one that is not");
}

// ---------------------------------------------------------------------------------------------
// S3: the integrator's rulings of 2026-10-29 on what sync carries
// ---------------------------------------------------------------------------------------------

/// A record for a setting, as a buggy or older build might publish it, sealed with this Nest's key
/// under a device prefix of its own — what no gate on the publishing side can stop.
fn publish_setting_as_another_build(nest: &FakeNest, key: &NestKey, setting: &str, value_json: &str, counter: u64) {
    let device = dibs_lib::sync::DeviceUuid::parse("0bad0b1d-0000-4000-8000-0000000000aa").expect("uuid");
    let object = keys::log_key(&device, counter as u32).expect("formats");
    let edit = Record::ItemEdit(dibs_lib::sync::merge::ItemEdit {
        item: dibs_lib::sync::merge::ItemKey::new(local::SETTINGS, setting),
        field: "value".into(),
        value: Some(value_json.into()),
        counter,
    });
    let plain = record::encode_segment(device.as_record_id(), counter as u32, &[codec::encode(&edit, None).expect("encodes")], true)
        .expect("frames");
    nest.preload(&object, &crypto::seal(key, &object, &plain).expect("seals"));
}

/// Ruling 2: the never-sync list is refused even when the user chose the key, and never applied
/// whatever another build sends. `ai.enabled` and `ai.defaultProvider` above all: a synced value
/// would count as "the user's choice" on the other Mac.
#[test]
fn a_never_synced_setting_is_refused_even_when_chosen_and_never_applied_from_another_build() {
    let never = [
        ("hotkey.pin", "\"Cmd+P\""),
        ("ai.enabled", "false"),
        ("ai.defaultProvider", "\"openai\""),
        ("shell.enabled", "true"),
        ("agenda.enabled", "true"),
        ("shortcuts.enabled", "true"),
        ("clipboard.capturePaused", "true"),
        ("sync.enabled", "false"),
        ("sync.folder", "\"/Volumes/USB\""),
        ("vault.path", "\"/Users/me/vault\""),
        ("launcher.searchPaths", "[\"/Applications\"]"),
        ("general.launchAtLogin", "true"),
    ];
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    // Both Macs CHOSE every one of them — through the policy's own constructor, and then by hand
    // past it, as a stale build's policy might hold them.
    let choose_all = |cfg: &mut Config| {
        cfg.policy.synced_settings = local::Policy::chosen_settings(never.iter().map(|(k, _)| (*k).to_owned()));
        assert!(cfg.policy.synced_settings.is_empty(), "the constructor keeps none of them: {:?}", cfg.policy.synced_settings);
        cfg.policy.synced_settings.extend(never.iter().map(|(k, _)| (*k).to_owned()));
    };
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), choose_all);
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), choose_all);
    for (setting, value) in never {
        assert_eq!(
            a.did(LocalChange::SettingChanged { key: setting.into(), value_json: value.into() }),
            Admission::KeptHere(Refusal::NeverSyncedSetting(setting.into())),
            "{setting} was queued"
        );
    }
    for (n, (setting, value)) in never.iter().enumerate() {
        publish_setting_as_another_build(&nest, &key, setting, value, n as u64 + 1);
    }
    settle(&mut [&mut a, &mut b]);
    for (setting, _) in never {
        assert!(!b.history.settings.contains_key(setting), "{setting} was applied from another build");
        assert!(!a.history.settings.contains_key(setting), "{setting} was applied from another build");
    }
    // Positive control: the same path applies a chosen setting that may sync.
    publish_setting_as_another_build(&nest, &key, "appearance.textSize", "16", 99);
    let mut c = mac("c", &nest, &key);
    c.sync();
    assert_eq!(c.history.settings.get("appearance.textSize").map(String::as_str), Some("16"));
}

/// Ruling 3: the ignored-apps list and its polarity travel as ONE register, so whichever Mac's
/// change wins, both halves come from it — never Studio's list with Air's polarity.
#[test]
fn the_ignored_apps_and_their_polarity_travel_as_one_pair_and_never_change_polarity() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut studio, mut air) = (mac("studio", &nest, &key), mac("air", &nest, &key));
    // A lone half is never published: it travels only inside the pair.
    for half in [local::IGNORED_APPS, local::IGNORED_APPS_INVERTED] {
        assert_eq!(
            studio.did(LocalChange::SettingChanged { key: half.into(), value_json: if half == local::IGNORED_APPS { "[]".into() } else { "false".into() } }),
            Admission::KeptHere(Refusal::NotASyncedSetting(half.into())),
            "{half} travelled alone"
        );
    }
    // Studio: an allowlist of one app. Air, before either has synced: a denylist of another.
    let pair = |apps: &str, inverted: &str| local::ignored_apps_pair(apps, inverted).expect("a whole pair");
    assert_eq!(studio.did(pair(r#"["com.work.vpn"]"#, "true")), Admission::Queued);
    assert_eq!(air.did(pair(r#"["com.spotify.client"]"#, "false")), Admission::Queued);
    settle(&mut [&mut studio, &mut air]);
    let halves = |m: &Mac| {
        (m.history.settings.get(local::IGNORED_APPS).cloned(), m.history.settings.get(local::IGNORED_APPS_INVERTED).cloned())
    };
    let (on_studio, on_air) = (halves(&studio), halves(&air));
    // Both Macs apply the pair that won, and it is ONE Mac's pair whole.
    let studios = (Some(r#"["com.work.vpn"]"#.to_owned()), Some("true".to_owned()));
    let airs = (Some(r#"["com.spotify.client"]"#.to_owned()), Some("false".to_owned()));
    assert_eq!(on_studio, on_air);
    assert!(on_studio == studios || on_studio == airs, "a list that changed polarity: {on_studio:?}");
    let view = studio.engine.view();
    let item = &view.items[&dibs_lib::sync::merge::ItemKey::new(local::SETTINGS, local::IGNORED_APPS_PAIR)];
    assert_eq!(item.fields.len(), 1, "one register for both halves");
    assert_converged(&[&studio, &air]);
    // A pair that is not whole is never applied, not even its good half.
    assert!(local::settings_to_write(local::IGNORED_APPS_PAIR, r#"{"clipboard.ignoredApps":["x"]}"#).is_err());
    assert!(local::settings_to_write(local::IGNORED_APPS_PAIR, r#"{"clipboard.ignoredApps":["x"],"clipboard.ignoredAppsInverted":"yes"}"#).is_err());
}

fn file_clip(hash: &str, path: &str, text: &str) -> LocalClip {
    let url = format!("file://{}", path.replace(' ', "%20"));
    let mut clip = text_clip(hash, &format!("id-{hash}"), text);
    clip.utis.insert(0, "public.file-url".to_owned());
    clip.flavors.insert(0, LocalFlavor { uti: "public.file-url".into(), size: url.len() as u64, inline_hex: Some(hex::encode(&url)), path: None });
    clip.facts.file_paths = vec![path.to_owned()];
    clip
}

/// Ruling 4: a clip that is only a file reference stays here; one that also carries text of its
/// own travels without its file URL; a path copied as text is text.
#[test]
fn a_file_reference_stays_here_and_a_path_copied_as_text_syncs_as_text() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let path = "/Users/me/Clients/Q3 final.pdf";
    // A Finder ⌘C: the URL, and the file's NAME as text.
    let finder = file_clip("sha-finder", path, "Q3 final.pdf");
    assert_eq!(a.did(LocalChange::Captured { clip: finder.clone() }), Admission::KeptHere(Refusal::FileReference));
    assert_eq!(a.did(LocalChange::Seeded { clip: finder, copies: 3, imported: false }), Admission::KeptHere(Refusal::FileReference));
    // "Copy the file": the URL, and the PATH as text.
    let copied = file_clip("sha-copy-file", path, path);
    assert_eq!(a.did(LocalChange::Captured { clip: copied }), Admission::KeptHere(Refusal::FileReference));
    // A file reference that also carries words of its own.
    let worded = file_clip("sha-worded", path, "Here is the Q3 report we discussed on Monday");
    assert_eq!(a.did(LocalChange::Captured { clip: worded }), Admission::Queued);
    // The path, copied as text (Paste as › Path).
    assert_eq!(a.did(LocalChange::Captured { clip: text_clip("sha-path", "id-path", path) }), Admission::Queued);
    // An edit of a reference that stayed here tells the Nest nothing.
    assert_eq!(
        a.did(LocalChange::Pinned { hash: "sha-finder".into(), pinned: true, secret: false }),
        Admission::KeptHere(Refusal::NothingToTell)
    );
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-finder") && !b.history.clips.contains_key("sha-copy-file"));
    assert_eq!(shown(&b, "sha-path").utis, vec![TEXT.to_owned()]);
    let worded = shown(&b, "sha-worded");
    assert_eq!(worded.utis, vec![TEXT.to_owned()], "the file URL did not travel");
    assert!(worded.flavors.iter().all(|f| f.uti != "public.file-url"));
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "file://"), "{object} holds a file URL");
        for kept in ["sha-finder", "sha-copy-file"] {
            assert!(!contains(&plain, kept), "{object} names {kept}, a reference that stays here");
        }
    }
}

/// Ruling 5: a clip made from another inherits its exclusion — a rewrite of a clip from an app
/// excluded from sync, or of a clip kept here, stays here too.
#[test]
fn a_clip_made_from_a_kept_clip_stays_here_and_one_made_from_an_ordinary_clip_syncs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.exclude_apps.insert("com.work.app".into());
    });
    let mut b = mac("b", &nest, &key);
    let derived = |hash: &str, text: &str, apps: &[&str], kept_here: bool| {
        let mut clip = text_clip(hash, &format!("id-{hash}"), text);
        clip.source_bundle_id = "com.ataiva.dibs".into();
        clip.facts.derived = Some(local::Derivation {
            from: vec!["the-source".into()],
            apps: apps.iter().map(|a| (*a).to_owned()).collect(),
            kept_here,
        });
        clip
    };
    assert_eq!(
        a.did(LocalChange::Captured { clip: derived("sha-work-summary", "a summary of the work memo", &["com.work.app"], false) }),
        Admission::KeptHere(Refusal::ExcludedApp("com.work.app".into()))
    );
    assert_eq!(
        a.did(LocalChange::Captured { clip: derived("sha-kept-rewrite", "a rewrite of a kept clip", &[], true) }),
        Admission::KeptHere(Refusal::DerivedFromKeptHere)
    );
    assert_eq!(
        a.did(LocalChange::Captured { clip: derived("sha-plain-rewrite", "a rewrite of an ordinary clip", &["com.apple.Safari"], false) }),
        Admission::Queued
    );
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-plain-rewrite"));
    assert!(!b.history.clips.contains_key("sha-work-summary") && !b.history.clips.contains_key("sha-kept-rewrite"));
}

/// Ruling 7(a): "Erase everything" prunes this Mac's own copies of what it erased — the content
/// cache and the text in the stored lattice — on every Mac, and the tombstone still wins: re-read
/// from the start, or read for the first time by a Mac that joins later, the erased clip stays
/// erased and its text stays gone. Measured where the integration's probe measured it.
#[test]
fn erasing_everything_prunes_every_macs_own_copy_of_the_text_and_the_tombstone_still_wins() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let dir = tempfile::tempdir().expect("scratch");
    let (path_a, path_b) = (dir.path().join("a.db"), dir.path().join("b.db"));
    let mut a = open_mac("a", nest.clone(), &key, file_db(&path_a), |_| {});
    let mut b = open_mac("b", nest.clone(), &key, file_db(&path_b), |_| {});
    copy(&a, "sha-erase", "PROBE-ERASED-TEXT");
    a.did(LocalChange::Renamed { hash: "sha-erase".into(), label: Some("PROBE-ERASED-NAME".into()), secret: false });
    copy(&b, "sha-kept-note-mac", "unrelated");
    b.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("kept".into()), body: Some("notes stay".into()), pinned: Some(false) });
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-erase"));

    a.did(LocalChange::ErasedEverything { at: "2026-10-29T00:00:00.000Z".into(), device_name: "Studio".into() });
    settle(&mut [&mut a, &mut b]);
    assert!(a.history.clips.is_empty() && b.history.clips.is_empty(), "the erase reached both");

    // What each Mac's own database holds of the erased text: nothing, in either table.
    let left_behind = |path: &Path, m: &Mac| {
        let conn = Connection::open(path).expect("the database");
        let content: i64 = conn.query_row("SELECT COUNT(*) FROM sync_content", [], |r| r.get(0)).expect("counts");
        let stored = m.engine.stored_lattice().expect("loads");
        let slot = &stored.hashes["sha-erase"];
        let previews: Vec<String> = slot.claims.values().map(|c| c.preview.value.clone()).collect();
        (content, previews, format!("{:?}", slot.label.value), slot.tombstone.is_some())
    };
    for (path, m) in [(&path_a, &a), (&path_b, &b)] {
        let (content, previews, label, tombstoned) = left_behind(path, m);
        assert_eq!(content, 0, "{}: the erased clips' content is still cached", m.name);
        assert!(previews.iter().all(String::is_empty), "{}: the erased text is still in the lattice", m.name);
        assert!(!label.contains("PROBE"), "{}: the erased name is still in the lattice: {label}", m.name);
        assert!(tombstoned, "{}: the tombstone itself stays", m.name);
    }
    assert_eq!(b.history.notes.len(), 1, "notes are not erased");
    assert_converged(&[&a, &b]);

    // The folder moved: every object is read again from the start. The text comes in with the
    // old records and is pruned out in the same commit; the clip stays erased.
    a.engine.forget_resume_points().expect("forgets");
    a.sync();
    let (content, previews, _, _) = left_behind(&path_a, &a);
    assert_eq!(content, 0);
    assert!(previews.iter().all(String::is_empty));
    assert!(a.history.clips.is_empty() && a.engine.view().clips.is_empty());

    // A Mac that joins later reads the whole Nest, the erased clip's records included.
    let mut late = mac("late", &nest, &key);
    late.sync();
    late.sync();
    assert!(!late.engine.view().clips.contains_key("sha-erase"), "the tombstone did not win on a Mac that joined later");
    assert!(late.engine.lattice().hashes["sha-erase"].claims.values().all(|c| c.preview.value.is_empty()));
    assert_eq!(late.engine.lattice(), a.engine.lattice(), "the late Mac's lattice is the erasing Mac's");
    assert_converged(&[&a, &b, &late]);
}

/// Ruling 7(a)'s other half: a clip copied and erased before any round publishes nothing at all —
/// "Erase everything" takes back what is still queued.
#[test]
fn a_clip_copied_and_erased_before_a_round_never_leaves_the_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-early", "synced before the erase");
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-late", "COPIED-THEN-ERASED");
    a.did(LocalChange::Pinned { hash: "sha-late".into(), pinned: true, secret: false });
    a.did(LocalChange::NoteSaved { id: "n1".into(), title: Some("still sent".into()), body: Some("".into()), pinned: Some(false) });
    a.did(LocalChange::ErasedEverything { at: "2026-10-29T00:00:00.000Z".into(), device_name: "Studio".into() });
    settle(&mut [&mut a, &mut b]);
    for (object, plain) in plaintexts(&nest, &key) {
        assert!(!contains(&plain, "COPIED-THEN-ERASED"), "{object} holds the erased copy");
        assert!(!contains(&plain, "sha-late"), "{object} names the erased copy");
    }
    assert!(b.history.clips.is_empty(), "the clip that had synced is erased there too");
    assert_eq!(b.history.notes.get("n1").map(|n| n.0.as_str()), Some("still sent"), "a note queued before the erase still goes");
}

/// "Erase synced data" removes the large flavours too. A blob has no single writer, so no Mac
/// removes one while the Nest lives; a retired Nest is read by nobody, so the Mac that retires it
/// removes them, and so does each that reads the retirement. Before this, every image and long text
/// stayed sealed in `blobs/` after the user erased the synced data — and the Erase sheet says the
/// encrypted copies go then.
#[test]
fn erasing_synced_data_removes_the_large_flavours_too() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
    b.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let blobs = |nest: &FakeNest| nest.keys().into_iter().filter(|k| matches!(keys::recognise(k), Some(Shape::Blob { .. }))).count();
    assert_eq!(blobs(&nest), 1, "the screenshot travelled as a blob, published by b");
    // A NEW Nest's blob in the same folder — sync turned on again after an earlier erase — which
    // no Mac of this Nest may remove.
    let other = NestKey::generate().expect("random");
    let theirs = keys::blob_key(&devices::derive_device_id("HW-new", &other), &local::blob_name_for(&other, "sha-new-nest", PNG, 3)).expect("a name");
    nest.preload(&theirs, &crypto::seal(&other, &theirs, b"new").expect("seals"));
    // And the screenshot itself was never downloaded to the Mac that erases: it cannot read the
    // blob's header, and removes it by the name its own sync state holds.
    let shot = keys::blob_key(&b.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    nest.set_faults(Faults { not_downloaded: [(shot.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    a.engine.retire("2026-10-29T13:00:00.000Z").expect("retires");
    nest.set_faults(Faults::default());
    assert_eq!(blobs(&nest), 1, "the Mac that retired the Nest removed its blobs, and only its Nest's");
    b.sync();
    let left: Vec<String> = nest.keys().into_iter().filter(|k| keys::recognise(k).is_some()).collect();
    assert_eq!(left, vec![theirs.clone(), keys::retired_key(&a.device())].into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), "only the statement and the other Nest's blob remain: {left:?}");
}

/// Round 2, item 3: "Clear history on quit" — or "Erase everything" with sync off — forgets the
/// erased clips in THIS Mac's sync state too, while the other Macs keep theirs. Nothing of the
/// text stays readable here: not the content cache, not the stored lattice, not the records
/// waiting in the outbox while publishing is blocked, not the changes still queued. What waited in
/// the outbox goes out as stubs, which the other Mac does not show; what had synced stays there.
/// The clip comes back here only for a copy made after the erase, anywhere — a pin elsewhere does
/// not bring it back.
#[test]
fn a_history_erased_on_this_mac_alone_leaves_nothing_of_it_in_sync_and_the_others_keep_theirs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let dir = tempfile::tempdir().expect("scratch");
    let path_a = dir.path().join("a.db");
    let mut a = open_mac("a", nest.clone(), &key, file_db(&path_a), |_| {});
    let mut b = mac("b", &nest, &key);
    copy(&a, "sha-synced", "PROBE-SYNCED-TEXT");
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-synced"));

    // Publishing is blocked: these records wait in the outbox, sealed, with their text.
    nest.set_faults(Faults { disk_full_after: Some(0), ..Faults::default() });
    copy(&a, "sha-blocked", "PROBE-BLOCKED-TEXT");
    a.did(LocalChange::Renamed { hash: "sha-blocked".into(), label: Some("PROBE-BLOCKED-NAME".into()), secret: false });
    // A named clip copied — as a revival of one from the delete window is — so its record
    // carries the name itself, and no rename comes after it.
    let mut named = text_clip("sha-named", "a-sha-named", "PROBE-NAMED-TEXT");
    named.label = Some("PROBE-NAMED-LABEL".into());
    assert_eq!(a.did(LocalChange::Captured { clip: named }), Admission::Queued);
    a.did(LocalChange::Renamed { hash: "sha-synced".into(), label: Some("PROBE-RENAMED-NAME".into()), secret: false });
    a.sync();
    assert!(a.engine.status().problems.contains(&Problem::DiskFull));
    // And this one is still queued, not yet stamped.
    copy(&a, "sha-queued", "PROBE-QUEUED-TEXT");

    let probes = ["PROBE-SYNCED-TEXT", "PROBE-BLOCKED-TEXT", "PROBE-BLOCKED-NAME", "PROBE-NAMED-TEXT", "PROBE-NAMED-LABEL", "PROBE-RENAMED-NAME", "PROBE-QUEUED-TEXT"];
    let left_here = |a: &Mac| -> Vec<String> {
        let conn = Connection::open(&path_a).expect("the database");
        let db = SyncDb::new(&conn, key.at_rest());
        let mut found = Vec::new();
        let content: i64 = conn.query_row("SELECT COUNT(*) FROM sync_content", [], |r| r.get(0)).expect("counts");
        if content > 0 {
            found.push(format!("{content} content rows"));
        }
        for (seq, plain) in db.outbox_entries().expect("the outbox opens") {
            for p in probes {
                if contains(&plain, p) {
                    found.push(format!("outbox {seq}: {p}"));
                }
            }
        }
        for (seq, plain) in db.intents().expect("the queue opens").intents {
            for p in probes {
                if contains(&plain, p) {
                    found.push(format!("intent {seq}: {p}"));
                }
            }
        }
        let lattice = a.engine.stored_lattice().expect("loads");
        for (hash, slot) in &lattice.hashes {
            if slot.claims.values().any(|c| !c.preview.value.is_empty()) {
                found.push(format!("lattice {hash}: a preview"));
            }
            if slot.label.value.as_set().is_some() {
                found.push(format!("lattice {hash}: a name"));
            }
        }
        found
    };
    assert!(!left_here(&a).is_empty(), "the probe finds the text before the erase");

    // The quit: the store's history goes (here, the fake's), then sync's copy of it.
    a.history.clips.clear();
    let forgotten = a.engine.forget_here().expect("forgets");
    assert_eq!(forgotten, 3, "the three clips the lattice held");
    assert_eq!(left_here(&a), Vec::<String>::new(), "left readable on this Mac after the erase");

    // Publishing resumes. What waited goes out as stubs: the other Mac shows nothing new, and
    // keeps what it had.
    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    assert!(a.history.clips.is_empty(), "the erased clips came back here: {:?}", a.history.clips.keys().collect::<Vec<_>>());
    assert_eq!(b.history.clips.keys().cloned().collect::<Vec<_>>(), vec!["sha-synced".to_owned()], "the other Mac shows a stub, or lost its clip");
    assert_eq!(shown(&b, "sha-synced").label, None, "the rename's text reached the other Mac");
    for (object, plain) in plaintexts(&nest, &key) {
        for p in &probes[1..] {
            assert!(!contains(&plain, p), "{object} holds {p}, erased before it was published");
        }
    }
    assert_eq!(left_here(&a), Vec::<String>::new(), "the rounds brought the text back into this Mac's sync state");

    // Read again from the start: the old records bring the text in, and the commit that folds
    // them empties it again.
    a.engine.forget_resume_points().expect("forgets");
    a.sync();
    a.sync();
    assert_eq!(left_here(&a), Vec::<String>::new(), "a re-read brought the text back into this Mac's sync state");
    assert!(a.history.clips.is_empty());

    // A pin on the other Mac is no copy: still erased here.
    b.did(LocalChange::Pinned { hash: "sha-synced".into(), pinned: true, secret: false });
    settle(&mut [&mut a, &mut b]);
    assert!(a.history.clips.is_empty(), "a pin elsewhere brought an erased clip back");

    // A copy after the erase, anywhere, brings it back, with its text.
    copy(&b, "sha-synced", "PROBE-SYNCED-TEXT");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(shown(&a, "sha-synced").preview_text, "PROBE-SYNCED-TEXT", "a new copy did not come back");

    // The stub of the copy erased before it was published names nothing on the other Mac: the
    // same bytes copied there later are an ordinary clip, unnamed and unpinned — an empty name
    // would be a name, and a name pins.
    copy(&b, "sha-blocked", "PROBE-BLOCKED-TEXT");
    copy(&b, "sha-named", "PROBE-NAMED-TEXT");
    settle(&mut [&mut a, &mut b]);
    for hash in ["sha-blocked", "sha-named"] {
        let there = shown(&b, hash);
        assert_eq!((there.label.as_deref(), there.pinned), (None, false), "{hash}: the erased copy's name reached the other Mac");
        assert_eq!(shown(&a, hash).label, None, "{hash}");
    }
}

/// Phase 2, item 5 — THE WINDOW, CLOSED WHEN ICLOUD IS PROMPT. Another Mac reads the file that
/// brought a clip before the file that erased it: iCloud downloads files in any order, and one
/// can stay a placeholder. A clip new here, copied only on a Mac whose later file is still in
/// iCloud, now waits for that file — so when it arrives within `download_polls` requests, the
/// erased clip is never shown there at all. (Round 2 measured it shown whole, and pasteable, in
/// every round the file was away.) Step 6b.10 of `docs/superpowers/sync-two-mac-test-plan.md`.
#[test]
fn an_erase_a_file_behind_its_copy_is_not_preceded_by_the_copy_when_icloud_brings_it_in_time() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-x", "PROBE-WINDOW-TEXT");
    a.sync();
    a.did(LocalChange::ErasedEverything { at: "2026-10-29T00:00:00.000Z".into(), device_name: "Studio".into() });
    a.sync();
    let erase = log_keys(&nest, &a.device()).into_iter().max().expect("the erase's file");
    // Downloaded after two requests: under the config's three.
    nest.set_faults(Faults { not_downloaded: [(erase, 2)].into_iter().collect(), ..Faults::default() });
    for round in 0..5 {
        b.sync();
        assert!(!b.history.clips.contains_key("sha-x"), "round {round}: the erased clip was shown before its erase arrived");
    }
    // And an ordinary copy is not held once nothing is awaited.
    nest.set_faults(Faults::default());
    copy(&a, "sha-y", "copied after");
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-y"));
}

/// The wait is bounded: a later file never downloaded holds the earlier file's clips for
/// `download_polls` requests, then they show — whole, and pasteable — and the footer says a file
/// is awaited; the erase applies in the round its file is read. What round 2 measured, now only
/// past the bound.
#[test]
fn the_wait_for_a_late_file_is_bounded_and_then_the_clip_shows_and_the_footer_says_why() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-x", "PROBE-WINDOW-TEXT");
    a.sync();
    a.did(LocalChange::ErasedEverything { at: "2026-10-29T00:00:00.000Z".into(), device_name: "Studio".into() });
    a.sync();
    let erase = log_keys(&nest, &a.device()).into_iter().max().expect("the erase's file");
    nest.set_faults(Faults { not_downloaded: [(erase, u32::MAX)].into_iter().collect(), ..Faults::default() });
    const AWAY: usize = 10;
    let polls = b.engine.config().download_polls as usize;
    let mut whole = Vec::new();
    for _ in 0..AWAY {
        b.sync();
        whole.push(
            b.history
                .clips
                .get("sha-x")
                .is_some_and(|c| c.flavors.iter().any(|f| f.bytes.as_deref() == Some(b"PROBE-WINDOW-TEXT".as_slice()))),
        );
    }
    let expected: Vec<bool> = (0..AWAY).map(|round| round + 1 >= polls).collect();
    assert_eq!(whole, expected, "held for the first {} rounds and shown whole after", polls - 1);
    assert!(
        b.engine.status().problems.iter().any(|p| matches!(p, Problem::WaitingForICloud { .. })),
        "the footer does not say a file is awaited: {:?}",
        b.engine.status().problems
    );
    nest.set_faults(Faults::default());
    b.sync();
    assert!(!b.history.clips.contains_key("sha-x"), "the erase did not apply in the round its file was read");
}

/// Recheck: the wait is bounded per CLIP, not only per file. A Mac that goes on writing while
/// iCloud is slow to bring each of its files here always has a later file on its way, so a hold
/// that lasted while any later file was awaited kept every clip it copied off this Mac for as long
/// as it went on writing. Each clip now waits at most as long as a file is waited for.
#[test]
fn a_clip_from_a_mac_that_goes_on_writing_while_icloud_lags_still_shows_within_the_bound() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    let polls = b.engine.config().download_polls as usize;
    let rounds = 4 * polls + 4;
    let mut first_shown = None;
    for round in 0..rounds {
        copy(&a, &format!("sha-{round}"), &format!("copied in round {round}"));
        a.sync();
        // Every file of a's takes two requests to come down here: none is given up on, and one
        // is always on its way.
        let newest = log_keys(&nest, &a.device()).into_iter().max().expect("a's newest file");
        let mut faults = nest.faults();
        faults.not_downloaded.entry(newest).or_insert(2);
        nest.set_faults(faults);
        b.sync();
        if first_shown.is_none() && b.history.clips.contains_key("sha-0") {
            first_shown = Some(round);
        }
    }
    // Its file is read in the third round; then it waits at most `polls - 1` rounds more.
    assert!(
        first_shown.is_some_and(|round| round < 2 + polls),
        "a clip copied on a Mac that went on writing was not shown in {rounds} rounds: {first_shown:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Boards and snippets (the boards and snippets design, §5: phase 2)
// ---------------------------------------------------------------------------------------------

fn board_now(name: &str, position: &str, members: &[(&str, &str, bool)]) -> local::BoardNow {
    local::BoardNow {
        name: name.to_owned(),
        position: position.to_owned(),
        members: members.iter().map(|(hash, key, secret)| local::MemberNow { hash: (*hash).to_owned(), position: (*key).to_owned(), secret: *secret }).collect(),
    }
}

/// What a board's hook reports after the user changed it.
fn put_board(m: &Mac, id: &str, name: &str, position: &str, members: &[(&str, &str, bool)]) -> Admission {
    m.did(LocalChange::BoardChanged { id: id.to_owned(), now: Some(board_now(name, position, members)), seed: false })
}

fn put_snippet(m: &Mac, id: &str, name: &str, body: &str, secret: bool) -> Admission {
    m.did(LocalChange::SnippetChanged {
        id: id.to_owned(),
        now: Some(local::SnippetNow { name: name.to_owned(), body: body.to_owned(), secret }),
        seed: false,
    })
}

fn board_of(m: &Mac, id: &str) -> (String, String, Vec<(String, String)>) {
    m.history.boards.get(id).unwrap_or_else(|| panic!("{} has no board {id}", m.name)).clone()
}

fn pairs(members: &[(&str, &str)]) -> Vec<(String, String)> {
    members.iter().map(|(h, k)| ((*h).to_owned(), (*k).to_owned())).collect()
}

/// The headline: a board made on one Mac arrives on the other with its name, its place and its
/// clips in their order; a rename, a move and a clip taken off there come back.
#[test]
fn a_board_made_on_one_mac_arrives_on_the_other_with_its_clips_in_order() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "the invoice address");
    copy(&a, "sha-y", "the VAT number");
    assert_eq!(put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false), ("sha-y", "b", false)]), Admission::Queued);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1"), ("Acme".into(), "M".into(), pairs(&[("sha-x", "a"), ("sha-y", "b")])));

    // On the other Mac: renamed, the VAT number moved to the top, then the address taken off.
    put_board(&b, "board-1", "Acme Ltd", "M", &[("sha-y", "0V", false), ("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&a, "board-1"), ("Acme Ltd".into(), "M".into(), pairs(&[("sha-y", "0V"), ("sha-x", "a")])));
    put_board(&b, "board-1", "Acme Ltd", "M", &[("sha-y", "0V", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&a, "board-1").2, pairs(&[("sha-y", "0V")]), "the clip taken off is still on the board here");
    assert!(a.history.clips.contains_key("sha-x"), "taking a clip off a board deleted it");
    // Unchanged: nothing more to say.
    assert_eq!(put_board(&b, "board-1", "Acme Ltd", "M", &[("sha-y", "0V", false)]), Admission::Unchanged);
    assert_converged(&[&a, &b]);
}

/// What never leaves the Mac (design §3.3, §5.4): a hidden clip's membership, and a membership of
/// a clip the Nest never had — an excluded app's.
#[test]
fn a_hidden_or_excluded_clip_on_a_board_never_leaves_the_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.policy.exclude_apps.insert("com.work.vault".into());
    });
    let mut b = mac("b", &nest, &key);
    copy(&a, "sha-visible", "an ordinary clip");
    let mut hidden = text_clip("sha-hidden", "a-hidden", "PROBE-HIDDEN-TEXT");
    hidden.secret = true;
    assert!(matches!(a.did(LocalChange::Captured { clip: hidden }), Admission::KeptHere(_)));
    let mut excluded = text_clip("sha-excluded", "a-excluded", "PROBE-EXCLUDED-TEXT");
    excluded.source_bundle_id = "com.work.vault".into();
    assert!(matches!(a.did(LocalChange::Captured { clip: excluded }), Admission::KeptHere(_)));
    put_board(&a, "board-1", "Work", "M", &[("sha-visible", "a", false), ("sha-hidden", "b", true), ("sha-excluded", "c", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-visible", "a")]));
    for (object, plain) in plaintexts(&nest, &key) {
        for hash in ["sha-hidden", "sha-excluded"] {
            assert!(!contains(&plain, hash), "{object} names {hash}, which never left this Mac");
        }
    }
    // Hiding a clip already on a synced board leaves its membership as it was.
    put_board(&a, "board-1", "Work", "M", &[("sha-visible", "a", true), ("sha-hidden", "b", true), ("sha-excluded", "c", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-visible", "a")]), "hiding took the clip off the board elsewhere");
}

/// The notes rule (design §5.2): a board deleted on one Mac while the other, not having seen the
/// delete, put a clip on it comes back WHOLE on both. A delete made after seeing that stays.
#[test]
fn a_board_deleted_while_the_other_mac_added_to_it_comes_back_whole() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    copy(&a, "sha-y", "y");
    put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.did(LocalChange::BoardChanged { id: "board-1".into(), now: None, seed: false }), Admission::Queued);
    put_board(&b, "board-1", "Acme", "M", &[("sha-x", "a", false), ("sha-y", "0V", false)]);
    a.sync();
    b.sync();
    settle(&mut [&mut a, &mut b]);
    for m in [&a, &b] {
        assert_eq!(board_of(m, "board-1"), ("Acme".into(), "M".into(), pairs(&[("sha-y", "0V"), ("sha-x", "a")])), "{}", m.name);
    }
    // Deleted again, having seen it: it stays deleted.
    a.did(LocalChange::BoardChanged { id: "board-1".into(), now: None, seed: false });
    settle(&mut [&mut a, &mut b]);
    assert!(!a.history.boards.contains_key("board-1") && !b.history.boards.contains_key("board-1"));
    assert_converged(&[&a, &b]);
}

/// The tombstone rule (design §5.2): a clip deleted leaves every board it was on, on every Mac,
/// and a copy after the delete is not on the board — as a copy after a delete is not pinned. Put
/// back with ⌘Z where the board kept it, it is a member again everywhere.
#[test]
fn a_deleted_clip_leaves_its_boards_and_a_copy_after_the_delete_is_not_on_them() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-x", "a")]));
    a.did(LocalChange::Deleted { hash: "sha-x".into(), at: "2026-10-29T12:00:00.000Z".into() });
    settle(&mut [&mut a, &mut b]);
    assert!(board_of(&a, "board-1").2.is_empty() && board_of(&b, "board-1").2.is_empty(), "the deleted clip is still on a board");
    copy(&b, "sha-x", "x");
    settle(&mut [&mut a, &mut b]);
    assert!(a.history.clips.contains_key("sha-x"), "the copy after the delete arrived");
    assert!(board_of(&a, "board-1").2.is_empty() && board_of(&b, "board-1").2.is_empty(), "a copy after the delete is on the board");
    // ⌘Z on the Mac whose board kept the membership: the hook says it is a member again.
    put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-x", "a")]), "a membership put back is not a member again");
}

/// The suffix rule (design §5.2): two boards — and two snippets — made apart under one name are
/// both kept; the smaller id keeps the name and the other is suffixed, the same on every Mac.
#[test]
fn two_boards_or_snippets_named_alike_on_two_macs_are_both_kept_and_suffixed_alike() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    put_board(&a, "board-2", "acme", "M", &[]);
    put_board(&b, "board-1", "Acme", "N", &[]);
    put_snippet(&a, "snippet-2", "sig", "Best, A", false);
    put_snippet(&b, "snippet-1", "SIG", "Regards, B", false);
    settle(&mut [&mut a, &mut b]);
    for m in [&a, &b] {
        assert_eq!(board_of(m, "board-1").0, "Acme", "{}", m.name);
        assert_eq!(board_of(m, "board-2").0, "acme (2)", "{}", m.name);
        assert_eq!(m.history.snippets["snippet-1"].0, "SIG", "{}", m.name);
        assert_eq!(m.history.snippets["snippet-2"].0, "sig-2", "{}", m.name);
    }
}

/// A snippet travels with its name and body; hidden, it is hidden on every Mac and nothing it says
/// after that leaves — and one hidden before it ever synced never leaves at all (design §5.4).
#[test]
fn a_snippet_travels_and_a_hidden_one_says_nothing_more() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    put_snippet(&a, "snippet-1", "sig", "Best, Sam", false);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.snippets["snippet-1"], ("sig".into(), "Best, Sam".into(), false));
    put_snippet(&a, "snippet-1", "sig", "Best, Sam", true);
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.snippets["snippet-1"].2, "hiding it here did not hide it there");
    put_snippet(&a, "snippet-1", "signature", "PROBE-EDITED-WHILE-HIDDEN", true);
    // Made, then hidden, before any round; and made hidden.
    put_snippet(&a, "snippet-2", "PROBE-NAME-MADE", "PROBE-BODY-MADE", false);
    put_snippet(&a, "snippet-2", "PROBE-NAME-MADE", "PROBE-BODY-MADE", true);
    put_snippet(&a, "snippet-3", "PROBE-NAME-HIDDEN", "PROBE-BODY-HIDDEN", true);
    settle(&mut [&mut a, &mut b]);
    for (object, plain) in plaintexts(&nest, &key) {
        for probe in ["PROBE-EDITED-WHILE-HIDDEN", "PROBE-NAME-MADE", "PROBE-BODY-MADE", "PROBE-NAME-HIDDEN", "PROBE-BODY-HIDDEN", "snippet-2", "snippet-3"] {
            assert!(!contains(&plain, probe), "{object} holds {probe}");
        }
    }
    assert_eq!(b.history.snippets["snippet-1"].0, "sig", "a rename made while hidden left the Mac");
    // Shown again: what it says now goes.
    put_snippet(&a, "snippet-1", "signature", "Best wishes", false);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.history.snippets["snippet-1"], ("signature".into(), "Best wishes".into(), false));
}

/// Seeding on join (design §5.3): a board this Mac had when it joined is published only where the
/// Nest has never heard of it, so joining renames nothing another Mac renamed.
#[test]
fn joining_with_boards_and_snippets_renames_nothing_another_mac_renamed() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    put_board(&a, "board-1", "Acme Ltd", "M", &[]);
    put_snippet(&a, "snippet-1", "sig", "renamed and rewritten on a", false);
    settle(&mut [&mut a, &mut b]);
    // A third Mac that once had the same board and snippet under their old names joins.
    let c = mac("c", &nest, &key);
    let seed = vec![
        LocalChange::BoardChanged { id: "board-1".into(), now: Some(board_now("Acme", "M", &[])), seed: true },
        LocalChange::BoardChanged { id: "board-9".into(), now: Some(board_now("Only on c", "Z", &[])), seed: true },
        LocalChange::SnippetChanged {
            id: "snippet-1".into(),
            now: Some(local::SnippetNow { name: "signature".into(), body: "the old body".into(), secret: false }),
            seed: true,
        },
    ];
    c.engine.seed(&seed).expect("seeds");
    let mut c = c;
    settle(&mut [&mut a, &mut b, &mut c]);
    for m in [&a, &b, &c] {
        assert_eq!(board_of(m, "board-1").0, "Acme Ltd", "{}: joining renamed the board", m.name);
        assert_eq!(m.history.snippets["snippet-1"].1, "renamed and rewritten on a", "{}: joining rewrote the snippet", m.name);
        assert_eq!(board_of(m, "board-9").0, "Only on c", "{}: the joining Mac's own board did not arrive", m.name);
    }
}

/// A board member this Mac evicted before the membership arrived is applied again (design §5.3):
/// a clip on a board is kept, and "an evicted clip stays evicted" would leave it off the board here.
#[test]
fn a_clip_this_mac_evicted_comes_back_when_it_lands_on_a_board() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "an old clip");
    settle(&mut [&mut a, &mut b]);
    // B's history limit takes it: no other Mac is told.
    b.history.clips.remove("sha-x");
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-x"), "an evicted clip came back with nothing changed");
    put_board(&a, "board-1", "Keep", "M", &[("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert!(b.history.clips.contains_key("sha-x"), "a board member this Mac evicted stayed evicted");
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-x", "a")]));
}

/// Phase 2, item 6: a board membership synced in for a clip that never arrived does not outlive
/// an erase on this Mac alone ("Clear history on quit"), nor bring the clip's text back: the clip,
/// arriving after the erase, is not shown, and the board here does not get it back when it is
/// applied again. A clip put on the board after the erase is.
#[test]
fn a_membership_of_a_clip_that_never_arrived_does_not_outlive_an_erase_here() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-x", "PROBE-NEVER-ARRIVED");
    a.sync();
    let copy_file = log_keys(&nest, &a.device()).into_iter().max().expect("the copy's file");
    put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false)]);
    a.sync();
    // The board's file reaches b; the copy's stays in iCloud.
    nest.set_faults(Faults { not_downloaded: [(copy_file, u32::MAX)].into_iter().collect(), ..Faults::default() });
    b.sync();
    assert!(!b.history.clips.contains_key("sha-x"));
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-x", "a")]), "the membership did not arrive first");
    // Clear history on quit on b: the store empties every board (`store::boards::forget`).
    b.history.clips.clear();
    if let Some(board) = b.history.boards.get_mut("board-1") {
        board.2.clear();
    }
    b.engine.forget_here().expect("forgets");
    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-x"), "the erase here let the clip's text come back when it arrived");
    // Renamed on a: the board is applied again on b, without the member b erased.
    put_board(&a, "board-1", "Acme Ltd", "M", &[("sha-x", "a", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1"), ("Acme Ltd".into(), "M".into(), Vec::new()), "the board here got the erased member back");
    // A clip put on the board since is on it.
    copy(&a, "sha-y", "copied after the erase");
    put_board(&a, "board-1", "Acme Ltd", "M", &[("sha-x", "a", false), ("sha-y", "0V", false)]);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-y", "0V")]));
}

/// Phase 2, item 6, the synced erase: "Erase everything" names every clip a board names, arrived
/// or not, so a membership synced in before its clip does not outlive it — and the clip, arriving
/// after, is not shown, on this Mac or the board. (Since the owner's ruling 3 the erase takes the
/// board itself, where `store::boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS` says so.)
#[test]
fn erase_everything_takes_a_membership_of_a_clip_that_never_arrived() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-x", "PROBE-NEVER-ARRIVED");
    a.sync();
    let copy_file = log_keys(&nest, &a.device()).into_iter().max().expect("the copy's file");
    put_board(&a, "board-1", "Acme", "M", &[("sha-x", "a", false)]);
    a.sync();
    nest.set_faults(Faults { not_downloaded: [(copy_file, u32::MAX)].into_iter().collect(), ..Faults::default() });
    b.sync();
    assert_eq!(board_of(&b, "board-1").2, pairs(&[("sha-x", "a")]));
    b.history.clips.clear();
    b.did(LocalChange::ErasedEverything { at: "2026-10-29T18:00:00.000Z".into(), device_name: "Air".into() });
    b.sync();
    nest.set_faults(Faults::default());
    settle(&mut [&mut a, &mut b]);
    assert!(!b.history.clips.contains_key("sha-x"), "the clip a board named came back after the erase");
    assert!(!a.history.clips.contains_key("sha-x"), "the erase did not reach the Mac that had the clip");
    if dibs_lib::store::boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS {
        assert!(board_of(&b, "board-1").2.is_empty() && board_of(&a, "board-1").2.is_empty(), "the membership outlived the erase");
        assert_eq!(board_of(&a, "board-1").0, "Acme", "the board's name was erased");
    } else {
        // The owner's ruling 3: Erase everything takes the boards too, on every Mac — the board,
        // and so the membership, is gone from both.
        assert!(
            !a.history.boards.contains_key("board-1") && !b.history.boards.contains_key("board-1"),
            "the board outlived Erase everything on a Mac"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// FX-T: the folder is not trusted (the 0.4.0 security review, items #1, #3, #4, #7, #13)
// ---------------------------------------------------------------------------------------------

fn damaged_keys(m: &Mac) -> Vec<String> {
    m.engine.status().problems.iter().filter_map(|p| match p {
        Problem::Damaged { key, .. } => Some(key.clone()),
        _ => None,
    }).collect()
}

fn newest_log(nest: &FakeNest, device: &dibs_lib::sync::DeviceUuid) -> String {
    log_keys(nest, device).into_iter().filter(|k| k.contains("/log-")).max().expect("a segment")
}

/// #1: a sparse gigabyte at a recognised key is refused on its listed size, every round, without
/// reading it — and the round goes on. (Before: read whole, every 30 s round, under the service's
/// lock.)
#[test]
fn a_planted_gigabyte_is_never_read() {
    let dir = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let folder = Arc::new(anchored(LocalFolder::new(dir.path(), device_for("b", &key))));
    let planted = keys::retired_key(&dibs_lib::sync::DeviceUuid::parse("deadbeef-0000-4000-8000-00000000f00d").expect("uuid"));
    let path = dir.path().join(&planted);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
    std::fs::File::create(&path).expect("create").set_len(1 << 30).expect("a sparse gigabyte");
    let mut b = open_mac("b", folder.clone(), &key, memory_db(), |_| {});
    for _ in 0..3 {
        b.sync();
    }
    let ceiling = 2 * crypto::sealed_len(crypto::MAX_OBJECT_BYTES);
    assert!(folder.bytes_read() < ceiling, "{} bytes read over three rounds", folder.bytes_read());
    assert!(folder.get(&planted).is_err(), "the gigabyte reads as a sync file");
    assert!(damaged_keys(&b).contains(&planted), "and it is named: {:?}", b.engine.status().problems);
}

/// #1: a registry file or a retirement statement that has not changed is not read again.
#[test]
fn an_unchanged_registry_file_is_read_once() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    a.sync();
    let registry = keys::registry_key(&a.device());
    nest.clear_ops();
    for _ in 0..4 {
        b.sync();
    }
    let gets = nest.ops().iter().filter(|o| matches!(o, dibs_lib::sync::backend::fake::Op::Get { key } if *key == registry)).count();
    assert_eq!(gets, 1, "A's registry file was read {gets} times over four rounds in which it never changed");
}

/// #1: a segment cut short is not read again while its length does not move; it is counted, and
/// given up on, from the listing alone.
#[test]
fn a_stalled_segment_is_not_read_again_until_it_changes() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let segment = a_big_segment(&mut a, &nest);
    let whole = nest.peek(&segment).expect("present");
    nest.set_faults(Faults { truncate_to: [(segment.clone(), whole.len() * 80 / 100)].into_iter().collect(), ..Faults::default() });
    nest.clear_ops();
    for _ in 0..6 {
        b.sync();
    }
    let gets = nest.ops().iter().filter(|o| matches!(o, dibs_lib::sync::backend::fake::Op::Get { key } if *key == segment)).count();
    assert_eq!(gets, 1, "a segment whose length never moved was read {gets} times");
    assert!(damaged_keys(&b).contains(&segment), "and it was given up on: {:?}", b.engine.status().problems);
}

/// #1: an iCloud placeholder listed larger than any sync file of its kind is never asked for — on
/// iCloud, asking downloads it, and a planted one fills the disk.
#[test]
fn a_placeholder_larger_than_its_kind_is_never_downloaded() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut b = mac("b", &nest, &key);
    let stranger = dibs_lib::sync::DeviceUuid::parse("deadbeef-0000-4000-8000-00000000f00d").expect("uuid");
    let planted = [keys::retired_key(&stranger), keys::registry_key(&stranger), keys::log_key(&stranger, 0).expect("formats")];
    for k in &planted {
        nest.preload(k, b"a placeholder");
    }
    nest.set_faults(Faults {
        not_downloaded: planted.iter().map(|k| (k.clone(), u32::MAX)).collect(),
        listed_len: planted.iter().map(|k| (k.clone(), 64 * crypto::MAX_OBJECT_BYTES)).collect(),
        ..Faults::default()
    });
    b.sync();
    b.sync();
    let asked = nest.downloads_requested();
    for k in &planted {
        assert!(!asked.contains(k), "{k} was asked for: {asked:?}");
        assert!(damaged_keys(&b).contains(k), "{k} is not named: {:?}", b.engine.status().problems);
    }
}

/// #3: an attacker deletes the segment that hid a clip. The other Mac cannot know what was in it,
/// but it can know it is missing — the author's registry entry says how many segments it published
/// — and it says so, rather than reporting "Synced" over a hide that never arrived.
#[test]
fn a_deleted_segment_is_reported_rather_than_taken_for_nothing_having_happened() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "a token I hide later");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.did(LocalChange::Hidden { hash: "sha-x".into(), secret: true, clip: None }), Admission::Queued);
    a.sync();
    let hide = newest_log(&nest, &a.device());
    nest.evict(&hide);
    for _ in 0..=3 {
        b.sync();
    }
    let hidden = shown(&b, "sha-x").secret;
    assert!(hidden || damaged_keys(&b).contains(&hide), "B shows the clip and says nothing is missing: {:?}", b.engine.status());
    assert_ne!(b.engine.status().state, SyncState::Synced);
}

/// #3: a segment this Mac had read whole and that is now shorter in the folder is said, though this
/// Mac already has what was in it: a Mac joining later will not.
#[test]
fn a_segment_shorter_than_when_it_was_read_is_reported() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    settle(&mut [&mut a, &mut b]);
    let segment = newest_log(&nest, &a.device());
    let bytes = nest.peek(&segment).expect("present");
    nest.preload(&segment, &bytes[..bytes.len() / 2]);
    b.sync();
    assert!(damaged_keys(&b).contains(&segment), "{:?}", b.engine.status().problems);
}

/// #3 and the rolled-back registry: an older copy of A's registry file put back, with the segment
/// the newer one counted deleted. B has seen the newer copy, so the older one cannot lower what B
/// expects, and the deletion does not hide behind it.
#[test]
fn an_older_registry_file_put_back_does_not_hide_a_deletion() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    a.sync();
    b.sync();
    let registry = keys::registry_key(&a.device());
    let older = nest.peek(&registry).expect("A's registry file");
    copy(&a, "sha-2", "two");
    a.sync();
    b.sync();
    assert!(b.history.clips.contains_key("sha-2"));
    let newest = newest_log(&nest, &a.device());
    nest.preload(&registry, &older);
    nest.evict(&newest);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&newest), "the older registry file hid the deletion: {:?}", b.engine.status().problems);
}

/// #3: a retirement statement this Mac saw listed, and that was removed before it could read it,
/// is said: deleting it is how a folder writer would keep a Mac publishing under a retired key.
#[test]
fn a_retirement_removed_before_this_mac_could_read_it_is_reported() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let statement = keys::retired_key(&a.device());
    nest.set_faults(Faults { not_downloaded: [(statement.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    b.sync();
    nest.evict(&statement);
    nest.set_faults(Faults::default());
    for _ in 0..=3 {
        b.sync();
    }
    let status = b.engine.status();
    assert!(
        status.state == SyncState::Off || !status.problems.is_empty(),
        "B went on as if the Nest were live, and said nothing: {status:?}"
    );
}

/// #7: leaving a Nest and joining it again re-uses no segment number another Mac has read to its
/// end, and issues no stamp the first membership issued — over a fresh database, as a rejoin after
/// another Nest has one.
#[test]
fn leaving_and_rejoining_reuses_no_segment_number_and_no_stamp() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&b, "sha-1", "before leaving");
    b.sync();
    a.sync();
    assert!(a.history.clips.contains_key("sha-1"));
    let issued = dibs_lib::sync::merge::highest_lattice_stamp(b.engine.lattice());
    b.engine.remove_own_objects().expect("leaves");
    drop(b);

    let mut b = mac("b", &nest, &key);
    copy(&b, "sha-2", "after rejoining");
    b.sync();
    a.sync();
    a.sync();
    assert!(a.history.clips.contains_key("sha-2"), "A never read B's new segment: it had the number of one it read before");
    let claim = b.engine.lattice().hashes["sha-2"].claims.values().map(|c| c.existence_lamport()).max().expect("a claim");
    assert!(claim > issued, "the rejoined Mac stamped {claim}, not above the {issued} it issued before");
}

/// #7, attacked: the floor B left behind is deleted too, so B comes back knowing nothing and re-uses
/// segment 0. A cannot read what it already marked read, but it does not stay quiet about it.
#[test]
fn a_mac_that_comes_back_without_its_floor_is_noticed() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&b, "sha-1", "before leaving");
    b.sync();
    a.sync();
    b.engine.remove_own_objects().expect("leaves");
    let device = b.device();
    drop(b);
    for k in nest.keys() {
        if k.contains(device.as_str()) {
            nest.evict(&k);
        }
    }
    let mut b = mac("b", &nest, &key);
    copy(&b, "sha-2", "after rejoining");
    b.sync();
    for _ in 0..=3 {
        a.sync();
    }
    assert!(
        a.history.clips.contains_key("sha-2") || !a.engine.status().problems.is_empty(),
        "A missed B's segment and said nothing: {:?}",
        a.engine.status()
    );
}

/// #7's floor is read from this Mac's own registry entry, so a fresh database waits for that entry
/// while iCloud has not brought it — and only a fresh one: a database that knows what it published
/// goes on, and an evicted entry of its own blocks nothing.
#[test]
fn a_mac_waits_for_its_own_entry_only_over_a_database_that_does_not_know_it() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    copy(&a, "sha-1", "one");
    a.sync();
    let registry = keys::registry_key(&a.device());
    nest.set_faults(Faults { not_downloaded: [(registry.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    copy(&a, "sha-2", "two");
    assert!(a.sync().records_stamped > 0, "a Mac that knows what it published waited for its own entry");
    drop(a);

    let mut again = mac("a", &nest, &key);
    copy(&again, "sha-3", "three");
    assert_eq!(again.sync().records_stamped, 0, "a fresh database stamped before reading the entry that holds its floor");
    nest.set_faults(Faults::default());
    assert!(again.sync().records_stamped > 0, "and it goes on once the entry is here");
}

/// #13: a blob cut short is given up on and named, and a publish of the same content repairs it.
#[test]
fn a_truncated_blob_is_given_up_on_reported_and_repaired_by_a_publish() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    a.sync();
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    let whole = nest.peek(&blob).expect("published");
    nest.preload(&blob, &whole[..56]);
    for _ in 0..6 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&blob), "a truncated blob was waited for silently: {:?}", b.engine.status());
    assert!(!b.history.attached.contains_key(&("sha-shot".into(), PNG.into())));

    let published = dibs_lib::sync::publish::publish(&*nest, &a.device(), &key, &blob, &png).expect("publishes");
    assert_eq!(published, dibs_lib::sync::publish::Published::Repaired, "the cut blob was taken for one still arriving");
    b.sync();
    b.sync();
    assert_eq!(b.history.attached.get(&("sha-shot".into(), PNG.into())), Some(&png), "it attached once repaired");
    assert!(!damaged_keys(&b).contains(&blob), "and the problem went with it: {:?}", b.engine.status().problems);
}

/// The nit on `remove_blobs`: telling this Nest's blobs from another's needs the header, not the
/// whole blob.
#[test]
fn removing_a_retired_nests_blobs_reads_only_their_headers() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    a.sync();
    // A Mac whose own state names none of the blobs: it must look at each one.
    let c = mac("c", &nest, &key);
    nest.clear_ops();
    assert_eq!(c.engine.remove_blobs().expect("removes"), 1);
    let whole_reads = nest.ops().iter().filter(|o| matches!(o, dibs_lib::sync::backend::fake::Op::Get { key } if key.contains("/blobs/"))).count();
    assert_eq!(whole_reads, 0, "a whole blob was read to see its key id");
}

/// #4: a case-only rename of `devices/` (a person tidying, a sync client) never silently stops
/// sync. On a case-insensitive volume — APFS, as a Mac formats it — the folder is the same folder
/// and is read; on a case-sensitive one it is a different folder, and the Mac says so.
#[test]
fn a_case_only_rename_of_the_nests_folders_never_silently_stops_sync() {
    let dir = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let folder = |name: &str| -> Arc<dyn Nest> { Arc::new(anchored(LocalFolder::new(dir.path(), device_for(name, &key)))) };
    let mut a = open_mac("a", folder("a"), &key, memory_db(), |_| {});
    let mut b = open_mac("b", folder("b"), &key, memory_db(), |_| {});
    copy(&a, "sha-1", "before the rename");
    a.sync();
    b.sync();
    assert!(b.history.clips.contains_key("sha-1"));
    std::fs::rename(dir.path().join("devices"), dir.path().join("Devices")).expect("a case-only rename");
    let case_insensitive = dir.path().join("devices").exists();
    copy(&a, "sha-2", "after the rename");
    for _ in 0..3 {
        a.sync();
        b.sync();
    }
    if case_insensitive {
        assert!(b.history.clips.contains_key("sha-2"), "the renamed folder is the same folder here, and was not read");
        assert!(b.engine.status().problems.is_empty(), "{:?}", b.engine.status().problems);
    } else {
        assert!(
            b.engine.status().problems.iter().any(|p| matches!(p, Problem::Damaged { key, .. } if key.starts_with("Devices"))),
            "a folder of Dibs's renamed out of reach and nothing said: {:?}",
            b.engine.status()
        );
    }
}

/// #10's measurement, not a gate: what padding costs over the shapes a folder holds. Every object a
/// run of ordinary traffic leaves in the Nest is opened, and its length compared with what the
/// unpadded `DIBNEST1` envelope would have taken for the same plaintext (56 + n + 16 per 64 KiB chunk).
///
/// ```sh
/// cargo test --test sync_engine -- --ignored --exact padding_overhead_report --nocapture
/// ```
#[test]
#[ignore = "a measurement for the hand-back, not an assertion; run on the EC2 builder"]
fn padding_overhead_report() {
    fn unpadded(n: u64) -> u64 {
        56 + n + 16 * n.div_ceil(crypto::CHUNK_PLAINTEXT_BYTES as u64).max(1)
    }
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    // Text clips one round each, as the service nudges a round per copy: lengths from a PIN to a
    // page, weighted towards the short ones a clipboard mostly holds.
    let lengths = [6usize, 8, 12, 16, 16, 24, 32, 40, 64, 80, 100, 120, 150, 200, 250, 400, 600, 800, 1500, 3000, 8000, 20000];
    for round in 0..200 {
        let len = lengths[round % lengths.len()];
        let text: String = (0..len).map(|i| char::from(b'a' + ((i * 7 + round) % 26) as u8)).collect();
        copy(&a, &format!("sha-{round}"), &text);
        a.sync();
    }
    // A seed: a joining Mac's whole history in one go, 512 records to a segment.
    let mut b = mac("b", &nest, &key);
    let seed: Vec<LocalChange> = (0..2000)
        .map(|i| {
            let len = lengths[i % lengths.len()];
            let text: String = (0..len).map(|j| char::from(b'a' + ((j * 3 + i) % 26) as u8)).collect();
            LocalChange::Captured { clip: text_clip(&format!("sha-seed-{i}"), &format!("b-{i}"), &text) }
        })
        .collect();
    b.engine.seed(&seed).expect("seeds");
    b.sync();
    let mut by_kind: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    for (k, plain) in plaintexts(&nest, &key) {
        let kind = match keys::recognise(&k) {
            Some(Shape::Sealed { device, .. }) if device == b.device() => "segments (a 2000-clip seed)",
            Some(Shape::Sealed { .. }) => "segments (one copy a round)",
            Some(Shape::Registry { .. }) => "registry entries",
            _ => "other",
        };
        let sealed = nest.peek(&k).expect("present").len() as u64;
        assert_eq!(sealed, crypto::sealed_len(plain.len() as u64));
        let e = by_kind.entry(kind).or_default();
        *e = (e.0 + 1, e.1 + unpadded(plain.len() as u64), e.2 + sealed);
    }
    // Blobs: 64 sizes, log-uniform from 32 KiB (the inline ceiling) to 10 MiB (`sync.maxBlobBytes`).
    let mut blobs = (0u64, 0u64, 0u64);
    for i in 0..64u32 {
        let n = (32.0 * 1024.0 * (320.0f64).powf(f64::from(i) / 63.0)) as u64;
        blobs = (blobs.0 + 1, blobs.1 + unpadded(n), blobs.2 + crypto::sealed_len(n));
    }
    by_kind.insert("blobs (32 KiB - 10 MiB, log-uniform)", blobs);
    println!("padding overhead, DIBNEST2 against an unpadded envelope:");
    for (kind, (count, before, after)) in &by_kind {
        println!(
            "  {kind}: {count} objects, {before} -> {after} bytes, +{:.1}% (mean {:.0} -> {:.0} bytes)",
            (*after as f64 / *before as f64 - 1.0) * 100.0,
            *before as f64 / *count as f64,
            *after as f64 / *count as f64
        );
    }
}

// ---------------------------------------------------------------------------------------------
// FX-S2's asks of FX-T: a retirement that cannot be suppressed, Nests set aside, and a reason
// ---------------------------------------------------------------------------------------------

/// A Mac this one has seen, all of whose files are gone from the folder with no retirement
/// statement and no word that it left — the shape of an "Erase synced data" whose statement was
/// deleted — stops this Mac's rounds, after the bounded wait, and says so: it does not go on
/// publishing into a Nest the user may have retired.
#[test]
fn a_mac_whose_files_vanish_without_a_retirement_stops_the_round() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    // The statement, deleted before B ever listed it.
    nest.evict(&keys::retired_key(&a.device()));
    for _ in 0..=3 {
        b.sync();
    }
    copy(&b, "sha-2", "after the erase");
    let report = b.sync();
    assert!(
        report.segments_published.is_empty() && report.records_stamped == 0,
        "B went on publishing into a Nest whose retirement was taken away: {report:?}"
    );
    let gone = a.device().to_string();
    assert!(
        b.engine.status().problems.iter().any(|p| matches!(p, Problem::Vanished { device, .. } if *device == gone)),
        "and did not say so: {:?}",
        b.engine.status().problems
    );
    assert_eq!(b.engine.status().state, SyncState::Problem);
}

/// The other side: a Mac that LEFT — "Join another Mac", or "Start a new copy here" — wrote a
/// sealed floor saying so, and is not taken for one whose retirement was deleted.
#[test]
fn a_mac_that_left_is_not_taken_for_one_whose_retirement_was_deleted() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.remove_own_objects().expect("leaves");
    for _ in 0..=3 {
        b.sync();
    }
    copy(&b, "sha-2", "after A left");
    let report = b.sync();
    assert!(!report.segments_published.is_empty(), "B stopped over a Mac that only left");
    assert!(b.engine.status().problems.is_empty(), "{:?}", b.engine.status().problems);
    assert!(b.engine.status().devices.iter().all(|d| d.this_mac), "a Mac that left is still listed: {:?}", b.engine.status().devices);
}

/// Objects sealed under a key id the service has set aside — a retired Nest, or the one the user
/// started beside — are passed over: not counted as another key's, which would be a problem shown
/// forever, and not read past their header.
#[test]
fn objects_under_a_key_the_service_set_aside_are_ignored_not_counted() {
    let key = NestKey::generate().expect("random");
    let other = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut beside = mac("beside", &nest, &other);
    copy(&beside, "sha-x", "a clip of the Nest beside");
    beside.sync();
    copy(&a, "sha-1", "ours");
    a.sync();
    let theirs: Vec<String> = log_keys(&nest, &beside.device());
    assert!(!theirs.is_empty());
    // Positive control: a Mac not told to set it aside does count it, as before — while no Mac of
    // its Nest says it set it aside.
    let mut c = mac("c", &nest, &key);
    c.sync();
    assert!(c.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })), "{:?}", c.engine.status().problems);
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), |cfg| {
        cfg.set_aside_keys.insert(other.key_id());
    });
    nest.clear_ops();
    for _ in 0..3 {
        b.sync();
    }
    assert!(b.history.clips.contains_key("sha-1"));
    assert!(!b.history.clips.contains_key("sha-x"));
    assert!(
        !b.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })),
        "a Nest set aside is shown as a problem: {:?}",
        b.engine.status().problems
    );
    assert_eq!(b.engine.status().state, SyncState::Synced);
    let whole_reads = nest.ops().iter().filter(|o| matches!(o, dibs_lib::sync::backend::fake::Op::Get { key } if theirs.contains(key))).count();
    assert_eq!(whole_reads, 0, "the set-aside Nest's segments were read whole");
    // And once B's entry tells it (`devices::Tells`), C sets it aside too: a Mac that joins a Nest
    // later never chose what its other Macs did.
    c.sync();
    assert!(!c.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })), "{:?}", c.engine.status().problems);
    assert!(c.engine.set_aside_keys().contains(&other.key_id()));
}

/// "Erase synced data" may say why — "lost", for a Mac that was lost or stolen — and the Macs
/// that read the statement can say what happened.
#[test]
fn a_retirement_carries_its_reason_to_the_macs_that_read_it() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.retire_because("2026-10-28T13:00:00.000Z", Some("lost")).expect("retires");
    b.sync();
    assert_eq!(b.engine.status().state, SyncState::Off);
    let read = b.engine.last_retirement().expect("the statement B read");
    assert_eq!((read.reason.as_deref(), read.by.as_str()), (Some("lost"), "a"));
}

// ---------------------------------------------------------------------------------------------
// The re-check of FX-T (2026-10-30): what the heads must not take for a deletion, and what a
// folder writer must not be able to pass off as one Mac's files
// ---------------------------------------------------------------------------------------------

/// What `SyncService::start` does when the folder setting changed (`moved && seeded`): the resume
/// points go, and this Mac's history is queued for the new folder. The Mac is reopened over its own
/// database, as a restart of the service does.
fn move_to(m: Mac, nest: &Arc<FakeNest>, key: &NestKey, db: &Path, history: &[LocalChange]) -> Mac {
    let name = m.name;
    drop(m);
    let mut m = open_mac(name, nest.clone(), key, file_db(db), |_| {});
    assert!(m.engine.note_folder("the new folder").expect("notes"), "{name}: the folder did not change");
    m.engine.forget_resume_points().expect("forgets");
    m.engine.seed(history).expect("seeds");
    m
}

/// The test plan's 5.7: both Macs choose another folder for the same Nest, one after the other.
/// What each Mac expected of the OLD folder's files is not expected of the new one: before, the
/// heads kept counting the old folder's segments, so the Mac that moved first stopped sending
/// ("every file of that Mac has gone") while the other had not moved yet, and both then reported
/// every segment left behind as missing.
#[test]
fn a_nest_moved_to_another_folder_is_not_taken_for_one_whose_files_were_deleted() {
    let dir = tempfile::tempdir().expect("scratch");
    let db = |name: &str| dir.path().join(format!("{name}.db"));
    let key = NestKey::generate().expect("random");
    let old = Arc::new(FakeNest::new());
    let mut a = open_mac("a", old.clone(), &key, file_db(&db("a")), |_| {});
    let mut b = open_mac("b", old.clone(), &key, file_db(&db("b")), |_| {});
    for m in [&a, &b] {
        assert!(!m.engine.note_folder("the old folder").expect("notes"));
    }
    copy(&a, "sha-1", "one");
    copy(&b, "sha-2", "two");
    settle(&mut [&mut a, &mut b]);
    let history = |m: &str| -> Vec<LocalChange> {
        vec![
            LocalChange::Captured { clip: text_clip("sha-1", &format!("{m}-sha-1"), "one") },
            LocalChange::Captured { clip: text_clip("sha-2", &format!("{m}-sha-2"), "two") },
        ]
    };

    // B moves first. A is still on the old folder for longer than any wait.
    let new = Arc::new(FakeNest::new());
    let mut b = move_to(b, &new, &key, &db("b"), &history("b"));
    for round in 0..6 {
        let report = b.sync();
        assert!(
            b.engine.status().problems.is_empty(),
            "round {round}: B, alone in the new folder, reports {:?}",
            b.engine.status().problems
        );
        if round == 0 {
            assert!(!report.segments_published.is_empty(), "B sent nothing into the new folder");
        }
    }
    copy(&b, "sha-3", "copied after the move");
    assert!(!b.sync().segments_published.is_empty(), "B stopped sending: {:?}", b.engine.status());

    // A follows.
    let mut a = move_to(a, &new, &key, &db("a"), &history("a"));
    for _ in 0..6 {
        a.sync();
        b.sync();
    }
    for m in [&a, &b] {
        assert!(m.engine.status().problems.is_empty(), "{}: {:?}", m.name, m.engine.status().problems);
        assert_eq!(m.engine.status().state, SyncState::Synced, "{}", m.name);
    }
    assert!(a.history.clips.contains_key("sha-3"), "what B copied after the move never reached A");
}


/// `Config::set_aside_keys` passes over a Nest set aside. But a Mac of THIS Nest never writes
/// under another key — its directory is named by this Nest's secret — so a file at one of its
/// counted segment numbers that names another key is not another Nest's: it is that Mac's segment,
/// replaced. Before, it was passed over (set aside) or counted as "another key" (not), and the head
/// counted it as present: a folder writer who put the header of a set-aside Nest's file (public, in
/// every one of that Nest's files) over the segment holding a hide made the hide vanish while B
/// said "Synced".
#[test]
fn a_segment_replaced_by_one_under_another_key_is_not_passed_over() {
    for set_aside in [true, false] {
        let key = NestKey::generate().expect("random");
        let other = NestKey::generate().expect("random");
        let nest = Arc::new(FakeNest::new());
        let mut a = mac("a", &nest, &key);
        let mut b = open_mac("b", nest.clone(), &key, memory_db(), |cfg| {
            if set_aside {
                cfg.set_aside_keys.insert(other.key_id());
            }
        });
        copy(&a, "sha-x", "a token I hide later");
        settle(&mut [&mut a, &mut b]);
        assert_eq!(a.did(LocalChange::Hidden { hash: "sha-x".into(), secret: true, clip: None }), Admission::Queued);
        a.sync();
        let hide = newest_log(&nest, &a.device());
        nest.preload(&hide, &crypto::seal(&other, &hide, b"not this Nest's").expect("sealed"));
        for _ in 0..=3 {
            b.sync();
        }
        assert!(
            shown(&b, "sha-x").secret || damaged_keys(&b).contains(&hide),
            "set aside: {set_aside}: B shows the clip and does not name the replaced segment: {:?}",
            b.engine.status()
        );
        assert_ne!(b.engine.status().state, SyncState::Synced, "set aside: {set_aside}");
    }
}


/// A segment this Mac read whole, replaced by something that is not a sync file at all, of the same
/// length: before, its header was looked at, found not to be one, and the segment skipped as the one
/// read before — so nobody was told that a Mac joining later will not get what it held.
#[test]
fn a_segment_read_whole_and_replaced_by_something_else_is_reported() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-x", "x");
    settle(&mut [&mut a, &mut b]);
    let segment = newest_log(&nest, &a.device());
    let n = nest.peek(&segment).expect("present").len();
    nest.preload(&segment, &vec![0x55u8; n]);
    b.sync();
    b.sync();
    assert!(damaged_keys(&b).contains(&segment), "{:?}", b.engine.status());
}


/// The stop for a Mac whose files all vanished (FX-S2's ask) looked at the folder's listing: a
/// file at the retirement statement's name, at the registry entry's, or at each of its segments'
/// counted as that Mac still being there, whether or not it opened. So a folder writer who deleted
/// the statement and left junk in one of those places — no secret needed — kept B publishing into
/// the retired Nest; junk in the segments' places, of their length, even kept B saying "Synced".
#[test]
fn junk_in_place_of_a_retired_macs_files_does_not_keep_this_mac_publishing() {
    for planted in ["the statement", "the registry entry", "the segments"] {
        let key = NestKey::generate().expect("random");
        let nest = Arc::new(FakeNest::new());
        let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
        copy(&a, "sha-1", "one");
        copy(&a, "sha-0", "zero");
        settle(&mut [&mut a, &mut b]);
        let segments: Vec<(String, usize)> =
            log_keys(&nest, &a.device()).into_iter().map(|k| { let n = nest.peek(&k).expect("present").len(); (k, n) }).collect();
        a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
        let statement = keys::retired_key(&a.device());
        nest.evict(&statement);
        match planted {
            "the statement" => nest.preload(&statement, b"DIBNEST2 not a statement"),
            "the registry entry" => nest.preload(&keys::registry_key(&a.device()), b"DIBNEST2 not an entry"),
            _ => {
                for (k, n) in &segments {
                    nest.preload(k, &vec![0x55u8; *n]);
                }
            }
        }
        for _ in 0..=3 {
            b.sync();
        }
        copy(&b, "sha-2", "after the erase");
        let report = b.sync();
        assert!(
            report.segments_published.is_empty() && report.records_stamped == 0,
            "{planted}: B went on publishing into a Nest whose retirement was taken away: {report:?}, {:?}",
            b.engine.status()
        );
        assert_eq!(b.engine.status().state, SyncState::Problem, "{planted}");
    }
}


/// A Mac restored from a backup, whose own newest files are still in iCloud (a restored Mac's
/// iCloud Drive starts as placeholders), does not know what it last published. Before, it published
/// its registry entry anyway, from the backup — replacing the newer one — and every other Mac said
/// "an older copy of this Mac's sync entry was put back", until that Mac next published.
#[test]
fn a_mac_restored_from_a_backup_does_not_replace_its_newer_entry_with_an_older_one() {
    let dir = tempfile::tempdir().expect("scratch");
    let db_path = dir.path().join("dibs.db");
    let backup = dir.path().join("backup.db");
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut b = mac("b", &nest, &key);
    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    copy(&a, "sha-x", "x");
    a.sync();
    b.sync();
    drop(a);
    std::fs::copy(&db_path, &backup).expect("the backup");
    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    copy(&a, "sha-y", "y");
    a.sync();
    b.sync();
    assert!(b.history.clips.contains_key("sha-y"));
    let device = a.device();
    drop(a);

    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    std::fs::copy(&backup, &db_path).expect("restores");
    let own = [newest_log(&nest, &device), keys::registry_key(&device)];
    nest.set_faults(Faults { not_downloaded: own.iter().map(|k| (k.clone(), 1)).collect(), ..Faults::default() });
    let mut a = open_mac("a", nest.clone(), &key, file_db(&db_path), |_| {});
    for _ in 0..3 {
        a.sync();
        b.sync();
        assert!(b.engine.status().problems.is_empty(), "{:?}", b.engine.status().problems);
    }
}

/// Review item #14's refusal, seen from the round: a publish through a staging directory that is a
/// link (or a file planted at its name, or a volume without hard links) fails — and the round said
/// nothing. Every segment waited in the outbox, the footer said "Syncing" for good, and each queued
/// image was dropped after `blob_attempts` rounds. What the folder refuses reaches the screen now,
/// and nothing queued is dropped for it.
#[test]
#[cfg(unix)]
fn a_publish_the_folder_refuses_is_said_and_drops_nothing() {
    let dir = tempfile::tempdir().expect("scratch");
    let outside = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let staging = dir.path().join(keys::staging_prefix(&device_for("a", &key)).trim_end_matches('/'));
    std::fs::create_dir_all(staging.parent().expect("a parent")).expect("mkdir");
    std::os::unix::fs::symlink(outside.path(), &staging).expect("a link");
    let folder: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(dir.path(), device_for("a", &key))));
    let mut a = open_mac("a", folder, &key, memory_db(), |cfg| cfg.blob_attempts = 2);
    let png: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    copy(&a, "sha-1", "one");
    for _ in 0..4 {
        a.sync();
    }
    assert_eq!(std::fs::read_dir(outside.path()).expect("readable").count(), 0, "a write went outside the Nest");
    assert_eq!(a.engine.status().state, SyncState::Problem, "the refusal was not said: {:?}", a.engine.status());

    // The link removed, everything queued goes out: the image too.
    std::fs::remove_file(&staging).expect("unlink");
    a.sync();
    let mut b = open_mac("b", Arc::new(anchored(LocalFolder::new(dir.path(), device_for("b", &key)))), &key, memory_db(), |_| {});
    b.sync();
    b.sync();
    assert!(b.history.clips.contains_key("sha-1"), "the copy never went out");
    assert_eq!(b.history.attached.get(&("sha-shot".into(), PNG.into())), Some(&png), "the image was dropped while the folder refused it");
}

// ---------------------------------------------------------------------------------------------
// The waits for what is missing are bounded by time, not rounds alone (the 0.4.0 integration)
// ---------------------------------------------------------------------------------------------

/// A wait clock a test turns by hand: what `Engine::set_wait_clock` reads.
#[derive(Clone, Default)]
struct Turned(Arc<std::sync::atomic::AtomicU64>);

impl Turned {
    fn on(&self, m: &mut Mac) {
        let at = self.0.clone();
        m.engine.set_wait_clock(Box::new(move || std::time::Duration::from_secs(at.load(std::sync::atomic::Ordering::SeqCst))));
    }

    fn set_minutes(&self, minutes: u64) {
        self.0.store(minutes * 60, std::sync::atomic::Ordering::SeqCst);
    }

    fn add_seconds(&self, seconds: u64) {
        self.0.fetch_add(seconds, std::sync::atomic::Ordering::SeqCst);
    }
}

/// THIRTY MINUTES, the default, on a clock the test turns.
fn timed(name: &'static str, nest: Arc<dyn Nest>, key: &NestKey, conn: Connection, clock: &Turned) -> Mac {
    let mut m = open_mac(name, nest, key, conn, |cfg| cfg.missing_wait = std::time::Duration::from_secs(30 * 60));
    clock.on(&mut m);
    m
}

fn stopped_for(m: &Mac, gone: &dibs_lib::sync::DeviceUuid) -> bool {
    m.engine.status().problems.iter().any(|p| matches!(p, Problem::Vanished { device, .. } if device == gone.as_str()))
}

/// The service runs a round for every change, so `download_polls` rounds can pass in a minute of
/// copying. A Mac whose files have all gone stops the round only after THIRTY MINUTES on the wait
/// clock, and never in fewer than `download_polls` rounds.
#[test]
fn a_vanished_mac_stops_the_round_only_after_the_time_bound() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let clock = Turned::default();
    let mut a = mac("a", &nest, &key);
    let mut b = timed("b", nest.clone(), &key, memory_db(), &clock);
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    nest.evict(&keys::retired_key(&a.device()));
    // Twenty-five rounds in twenty-five seconds — a burst of copying.
    for i in 0..25 {
        clock.add_seconds(1);
        copy(&b, &format!("sha-burst-{i}"), "copied while iCloud is slow");
        b.sync();
        assert!(!stopped_for(&b, &a.device()), "round {i}: stopped {}s after the files went: {:?}", i + 1, b.engine.status().problems);
    }
    // Past the bound: the round stops, and says so.
    clock.set_minutes(31);
    let report = b.sync();
    assert!(stopped_for(&b, &a.device()), "{:?}", b.engine.status().problems);
    assert!(report.segments_published.is_empty() && report.records_stamped == 0, "{report:?}");
    assert_eq!(b.engine.status().state, SyncState::Problem);
}

/// The rounds are a FLOOR: a wait clock past the bound at the first round does not stop it before
/// `download_polls` rounds have looked.
#[test]
fn a_vanished_mac_is_waited_for_at_least_download_polls_rounds() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let clock = Turned::default();
    let mut a = mac("a", &nest, &key);
    let mut b = timed("b", nest.clone(), &key, memory_db(), &clock);
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    nest.evict(&keys::retired_key(&a.device()));
    let polls = b.engine.config().download_polls;
    for round in 1..polls {
        clock.add_seconds(3600);
        b.sync();
        assert!(!stopped_for(&b, &a.device()), "stopped at round {round} of {polls}");
    }
    clock.add_seconds(3600);
    b.sync();
    assert!(stopped_for(&b, &a.device()), "{:?}", b.engine.status().problems);
}

/// The wait clock is kept with the sync state: a Mac restarted sixteen minutes into the wait stops
/// fifteen minutes later, not thirty — a restart neither starts the wait again nor turns the clock back.
#[test]
fn the_wait_for_a_vanished_mac_counts_across_a_restart() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("b.db");
    let clock = Turned::default();
    let mut a = mac("a", &nest, &key);
    let mut b = timed("b", nest.clone(), &key, file_db(&path), &clock);
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    nest.evict(&keys::retired_key(&a.device()));
    for _ in 0..5 {
        clock.add_seconds(4 * 60);
        b.sync();
    }
    assert!(!stopped_for(&b, &a.device()), "{:?}", b.engine.status().problems);
    drop(b);
    // A new process: its own monotonic clock starts at nothing.
    let again = Turned::default();
    let mut b = timed("b", nest.clone(), &key, file_db(&path), &again);
    for _ in 0..3 {
        again.add_seconds(60);
        b.sync();
    }
    // The wait began at the first round that saw the files gone, four minutes in: 19 minutes now.
    assert!(!stopped_for(&b, &a.device()), "19 minutes: {:?}", b.engine.status().problems);
    again.set_minutes(15);
    b.sync();
    assert!(stopped_for(&b, &a.device()), "31 minutes in all, across the restart: {:?}", b.engine.status().problems);
}

/// The re-check of the 0.4.0 integration: through the thirty minutes before a Mac whose files have
/// all gone is said, this Mac SENDS NOTHING — the wait is for a statement on its way, and sending
/// through it sent this Mac's new clips into the copy the user may have ended (after "A Mac was
/// lost…", to the lost Mac that deleted the statement). It still reads, and when the files are
/// back — they were on their way — what waited goes out.
#[test]
fn a_mac_whose_files_have_all_gone_holds_this_macs_sending_through_the_wait() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let clock = Turned::default();
    let mut a = mac("a", &nest, &key);
    let mut b = timed("b", nest.clone(), &key, memory_db(), &clock);
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let gone = a.device();
    let held: Vec<(String, Vec<u8>)> =
        nest.keys().into_iter().filter(|k| k.contains(gone.as_str())).map(|k| { let bytes = nest.peek(&k).expect("present"); (k, bytes) }).collect();
    assert!(!held.is_empty());
    vanish(&nest, &gone);
    for i in 0..5 {
        clock.add_seconds(60);
        copy(&b, &format!("sha-wait-{i}"), "copied while A's files are gone");
        let report = b.sync();
        assert!(
            report.segments_published.is_empty() && report.records_stamped == 0,
            "round {i}: B sent into a Nest one of whose Macs' files have all gone: {report:?}"
        );
        assert!(!stopped_for(&b, &gone), "round {i}: said before the wait is over: {:?}", b.engine.status().problems);
        assert_eq!(b.engine.status().state, SyncState::Syncing, "round {i}: {:?}", b.engine.status());
    }
    for (k, bytes) in &held {
        nest.preload(k, bytes);
    }
    let report = b.sync();
    assert!(report.records_stamped >= 5 && !report.segments_published.is_empty(), "what waited did not go out: {report:?}");
    a.sync();
    assert!(a.history.clips.contains_key("sha-wait-4"));
}

/// The same bound for one missing segment: named after thirty minutes on the wait clock, not after
/// `download_polls` rounds of copying.
#[test]
fn a_missing_segment_is_named_only_after_the_time_bound() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let clock = Turned::default();
    let mut a = mac("a", &nest, &key);
    let mut b = timed("b", nest.clone(), &key, memory_db(), &clock);
    copy(&a, "sha-x", "one");
    settle(&mut [&mut a, &mut b]);
    copy(&a, "sha-y", "two");
    a.sync();
    let gone = newest_log(&nest, &a.device());
    nest.evict(&gone);
    for i in 0..25 {
        clock.add_seconds(1);
        b.sync();
        assert!(!damaged_keys(&b).contains(&gone), "round {i}: named {}s after it went", i + 1);
    }
    clock.set_minutes(31);
    b.sync();
    assert!(damaged_keys(&b).contains(&gone), "{:?}", b.engine.status().problems);
}

// ---------------------------------------------------------------------------------------------
// "Forget that Mac": the way out of the vanished-Mac stop that is not the end of the Nest
// ---------------------------------------------------------------------------------------------

/// Every file of `device` taken out of the folder, as a person tidying it would: its segments,
/// its registry entry, any statement.
fn vanish(nest: &FakeNest, device: &dibs_lib::sync::DeviceUuid) {
    for k in nest.keys() {
        if k.contains(device.as_str()) {
            nest.evict(&k);
        }
    }
}

fn vanished_for(m: &Mac, gone: &dibs_lib::sync::DeviceUuid) -> bool {
    m.engine.status().problems.iter().any(|p| matches!(p, Problem::Vanished { device, .. } if device == gone.as_str()))
}

/// The stop names the Mac, and "Forget that Mac" on one Mac ends it there and on the others: this
/// Mac writes, sealed under the Nest's secret, that the user confirmed the Mac is gone; each Mac
/// that reads it stops waiting for it, and every Mac syncs again — without "Erase synced data".
#[test]
fn forgetting_a_vanished_mac_resumes_sync_here_and_on_the_other_macs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b, &mut c]);
    let gone = a.device();
    drop(a);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
        c.sync();
    }
    assert!(vanished_for(&b, &gone) && vanished_for(&c, &gone), "{:?}", b.engine.status().problems);
    assert!(
        b.engine.status().problems.iter().any(|p| matches!(p, Problem::Vanished { name, .. } if name == "a")),
        "the stop does not say which Mac: {:?}",
        b.engine.status().problems
    );
    assert_eq!(b.engine.status().state, SyncState::Problem);

    assert!(b.engine.forget_mac(&gone).expect("forgets"), "a Mac this one stopped for");
    copy(&b, "sha-2", "after forgetting");
    let report = b.sync();
    assert!(report.records_stamped > 0 && !report.segments_published.is_empty(), "B did not resume: {report:?}");
    assert!(!vanished_for(&b, &gone), "{:?}", b.engine.status().problems);
    assert_ne!(b.engine.status().state, SyncState::Problem, "{:?}", b.engine.status().problems);

    // C was told, under the secret, and goes on too — and receives what B sent.
    c.sync();
    c.sync();
    assert!(!vanished_for(&c, &gone), "C did not honour B's word: {:?}", c.engine.status().problems);
    assert!(c.history.clips.contains_key("sha-2"));
    copy(&c, "sha-3", "C sends again");
    assert!(c.sync().records_stamped > 0);
    b.sync();
    assert!(b.history.clips.contains_key("sha-3"));
}

/// Only a Mac this one stopped for can be forgotten: a Mac whose files are here is refused, and
/// what is expected of it is unchanged — its deleted segment is still named.
#[test]
fn forget_mac_refuses_a_mac_whose_files_are_here() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    assert!(!b.engine.forget_mac(&a.device()).expect("answers"), "a Mac whose files are here was forgotten");
    copy(&a, "sha-2", "two");
    a.sync();
    let segment = newest_log(&nest, &a.device());
    nest.evict(&segment);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&segment), "{:?}", b.engine.status().problems);
}

/// A forgotten Mac that syncs again — it was only offline while someone tidied the folder — is
/// followed again: its new entry outranks what it was forgotten at.
#[test]
fn a_forgotten_mac_that_syncs_again_is_followed_again() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("a.db");
    let mut a = open_mac("a", nest.clone(), &key, file_db(&path), |_| {});
    let mut b = mac("b", &nest, &key);
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let gone = a.device();
    drop(a);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(b.engine.forget_mac(&gone).expect("forgets"));
    b.sync();
    let mut a = open_mac("a", nest.clone(), &key, file_db(&path), |_| {});
    copy(&a, "sha-back", "after coming back");
    for _ in 0..3 {
        a.sync();
        b.sync();
    }
    assert!(b.history.clips.contains_key("sha-back"), "{:?}", b.engine.status());
    assert!(!vanished_for(&b, &gone));
}

/// The re-check of the 0.4.0 integration: a retirement statement this Mac SAW — listed, on its way
/// from iCloud — and that was then removed before it could be read is no mere absence. It is the
/// one thing the vanished-Mac stop guesses at, seen: this Mac stops sending at once, not after the
/// thirty-minute wait for files on their way, and "Forget that Mac" is refused — forgetting the Mac
/// that retired the Nest would send this Mac's history on into a copy that was meant to end.
#[test]
fn a_retirement_seen_and_then_removed_stops_this_mac_at_once_and_is_never_forgotten() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let statement = keys::retired_key(&a.device());
    nest.set_faults(Faults { not_downloaded: [(statement.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    b.sync();
    nest.evict(&statement);
    nest.set_faults(Faults::default());
    copy(&b, "sha-2", "copied after the erase");
    let report = b.sync();
    assert!(
        report.segments_published.is_empty() && report.records_stamped == 0,
        "B went on publishing into a Nest whose retirement it saw arrive and then go: {report:?}"
    );
    assert_eq!(b.engine.status().state, SyncState::Problem, "{:?}", b.engine.status());
    // Said as the stop it is (C6): nothing is sent or applied until the user chooses.
    assert!(b.engine.status().problems.contains(&Problem::StatementRemoved { key: statement.clone(), stopped: true }), "{:?}", b.engine.status().problems);
    // Past every wait: still stopped, and the stop is not one "Forget that Mac" ends.
    for _ in 0..=3 {
        b.sync();
    }
    assert!(!vanished_for(&b, &a.device()), "B offers to forget the Mac that retired the Nest: {:?}", b.engine.status().problems);
    assert!(!b.engine.forget_mac(&a.device()).expect("answers"), "B forgot the Mac whose retirement it saw");
    let report = b.sync();
    assert!(report.segments_published.is_empty() && report.records_stamped == 0, "{report:?}");
}

/// "Forget that Mac" never while a retirement of this Nest is on its way: the confirmation's
/// advice — if Erase synced data was chosen on another Mac, choose it here instead — is enforced
/// once this Mac has seen such a statement, not left to the user's reading. Here one Mac's files
/// went (it is the one offered), while another Mac's retirement is listed and not yet downloaded.
#[test]
fn forget_mac_is_refused_while_a_retirement_of_this_nest_is_on_its_way() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut d) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("d", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b, &mut d]);
    let gone = d.device();
    drop(d);
    vanish(&nest, &gone);
    let statement = keys::retired_key(&a.device());
    nest.set_faults(Faults { not_downloaded: [(statement.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    a.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    for _ in 0..=3 {
        b.sync();
    }
    assert!(vanished_for(&b, &gone), "the premise: B stopped for D: {:?}", b.engine.status().problems);
    assert!(b.engine.retirement_seen());
    assert!(!b.engine.forget_mac(&gone).expect("answers"), "B forgot a Mac while a retirement of its Nest was on its way");
    copy(&b, "sha-2", "copied while the retirement is on its way");
    let report = b.sync();
    assert!(report.segments_published.is_empty() && report.records_stamped == 0, "{report:?}");
    // And when it arrives, B does what it says.
    nest.set_faults(Faults::default());
    b.sync();
    assert_eq!(b.engine.status().state, SyncState::Off, "{:?}", b.engine.status());
}

/// The other side of `a_retirement_seen_and_then_removed_stops_this_mac_at_once_and_is_never_forgotten`:
/// a statement at the name of a Mac this one never knew in its
/// Nest — another copy's, the old one "A Mac was lost…" left in the folder — that iCloud listed and
/// someone removed before it came down says so, as before, and stops nothing.
#[test]
fn a_statement_of_a_mac_this_one_never_knew_seen_and_removed_stops_nothing() {
    let key = NestKey::generate().expect("random");
    let other = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let mut b = open_mac("b", nest.clone(), &key, memory_db(), |cfg| {
        cfg.set_aside_keys.insert(other.key_id());
    });
    let mut old = mac("old", &nest, &other);
    copy(&old, "sha-old", "the old copy");
    old.sync();
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let statement = keys::retired_key(&old.device());
    nest.set_faults(Faults { not_downloaded: [(statement.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    old.engine.retire("2026-10-28T13:00:00.000Z").expect("retires");
    b.sync();
    nest.evict(&statement);
    nest.set_faults(Faults::default());
    copy(&b, "sha-2", "still syncing");
    let report = b.sync();
    assert!(!report.segments_published.is_empty(), "B stopped over another copy's statement: {:?}", b.engine.status());
    assert!(
        b.engine.status().problems.contains(&Problem::StatementRemoved { key: statement.clone(), stopped: false }),
        "and no longer says it was removed: {:?}",
        b.engine.status().problems
    );
}

/// "Forget that Mac" only for a Mac the LAST round stopped for: a round that could not even list
/// the folder stopped for nothing, and a Mac whose files may be back since is not forgotten on the
/// word of an older round.
#[test]
fn forget_mac_is_refused_after_a_round_that_did_not_stop_for_that_mac() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let gone = a.device();
    drop(a);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(vanished_for(&b, &gone), "the premise: B stopped for A: {:?}", b.engine.status().problems);
    nest.set_faults(Faults { root_unusable: Some("the volume is not mounted".into()), ..Faults::default() });
    b.sync();
    assert!(!b.engine.forget_mac(&gone).expect("answers"), "forgotten on the word of a round before the last");
}

// ---------------------------------------------------------------------------------------------
// "The Mac that made it can send it again" — and it does (the 0.4.0 integration)
// ---------------------------------------------------------------------------------------------

/// Links tried at `blob` since the ops were last cleared: none means nothing was sent there (a
/// repair is two: the link refused, then the one after the removal).
fn publishes_of(nest: &FakeNest, blob: &str) -> usize {
    nest.ops().iter().filter(|o| matches!(o, dibs_lib::sync::backend::fake::Op::Link { to, .. } if to == blob)).count()
}

/// A blob damaged in the folder at its own length — nothing the Mac that made it can see from the
/// listing — is given up on by the Mac that reads it, which TELLS so in its registry entry; the Mac
/// that holds the flavour sends it again, once, and the reader attaches it.
#[test]
fn a_blob_another_mac_gave_up_on_is_sent_again_by_the_mac_that_holds_it() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    // A's store holds the flavour it copied (`LocalHistory::flavour_bytes`).
    a.history.attached.insert(("sha-shot".into(), PNG.into()), png.clone());
    a.sync();
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    let mut damaged = nest.peek(&blob).expect("published");
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x5a;
    nest.preload(&blob, &damaged);
    for _ in 0..6 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&blob), "the premise: B gave up on it: {:?}", b.engine.status().problems);
    nest.clear_ops();
    let sent: usize = (0..3).map(|_| a.sync().blobs_sent_again).sum();
    assert_eq!(sent, 1, "A did not send it again, or sent it again every round");
    assert!(publishes_of(&nest, &blob) > 0);
    for _ in 0..3 {
        b.sync();
    }
    assert_eq!(b.history.attached.get(&("sha-shot".into(), PNG.into())), Some(&png), "B did not attach what A sent again");
    assert!(!damaged_keys(&b).contains(&blob), "{:?}", b.engine.status().problems);
}

/// A blob this Mac published that the folder now lists shorter — cut by a provider, or by hand — is
/// sent again by this Mac's own check, before any other Mac has given up on it.
#[test]
fn a_blob_this_mac_published_and_finds_cut_is_sent_again() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 241) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-cut", &png) });
    a.history.attached.insert(("sha-cut".into(), PNG.into()), png.clone());
    a.sync();
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-cut", PNG, png.len() as u64)).expect("a name");
    let whole = nest.peek(&blob).expect("published");
    nest.preload(&blob, &whole[..whole.len() / 3]);
    a.sync();
    assert_eq!(nest.peek(&blob).map(|b| b.len()), Some(whole.len()), "A left its own blob cut");
    b.sync();
    b.sync();
    assert_eq!(b.history.attached.get(&("sha-cut".into(), PNG.into())), Some(&png));
    assert!(!damaged_keys(&b).contains(&blob), "{:?}", b.engine.status().problems);
}

/// The re-check of the 0.4.0 integration: the Mac that gave up on a blob hides the clip — or
/// deletes it — and its entry, published in that same round, still tells the give-up. The Mac that
/// holds the flavour reads both in one round, and its history is told of the hide only when the
/// round applies, after step 6b: it must not send the image of a clip the Nest now says is hidden.
#[test]
fn a_blob_is_not_sent_again_for_a_clip_another_mac_hid_or_deleted_in_the_same_round() {
    for change in ["hidden", "deleted"] {
        let key = NestKey::generate().expect("random");
        let nest = Arc::new(FakeNest::new());
        let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
        let png: Vec<u8> = (0..200_000u32).map(|i| (i % 233) as u8).collect();
        a.did(LocalChange::Captured { clip: image_clip("sha-pic", &png) });
        a.history.attached.insert(("sha-pic".into(), PNG.into()), png.clone());
        a.sync();
        let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-pic", PNG, png.len() as u64)).expect("a name");
        let mut damaged = nest.peek(&blob).expect("published");
        let middle = damaged.len() / 2;
        damaged[middle] ^= 0x5a;
        nest.preload(&blob, &damaged);
        for _ in 0..6 {
            b.sync();
        }
        assert!(damaged_keys(&b).contains(&blob), "the premise: B gave up on it: {:?}", b.engine.status().problems);
        let did = match change {
            "hidden" => b.did(LocalChange::Hidden { hash: "sha-pic".into(), secret: true, clip: None }),
            _ => b.did(LocalChange::Deleted { hash: "sha-pic".into(), at: "2026-10-28T12:00:00.000Z".into() }),
        };
        assert_eq!(did, Admission::Queued);
        b.sync();
        nest.clear_ops();
        let sent = a.sync().blobs_sent_again + a.sync().blobs_sent_again;
        assert_eq!(sent, 0, "{change}: A sent the image of a clip B had {change} again");
        assert_eq!(publishes_of(&nest, &blob), 0, "{change}: A sent the image of a clip B had {change} again");
    }
}

/// Sent again only as what it is: a Mac whose copy of the clip is hidden now sends nothing.
#[test]
fn a_blob_of_a_clip_hidden_since_is_not_sent_again() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let mut a = mac("a", &nest, &key);
    let png: Vec<u8> = (0..200_000u32).map(|i| (i % 239) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-hid", &png) });
    a.history.attached.insert(("sha-hid".into(), PNG.into()), png.clone());
    a.sync();
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-hid", PNG, png.len() as u64)).expect("a name");
    let whole = nest.peek(&blob).expect("published");
    nest.preload(&blob, &whole[..whole.len() / 3]);
    a.history.unpublishable.insert("sha-hid".into());
    nest.clear_ops();
    assert_eq!(a.sync().blobs_sent_again + a.sync().blobs_sent_again, 0, "a hidden clip's image was sent again");
    assert_eq!(publishes_of(&nest, &blob), 0, "a hidden clip's image was sent again");
}


// ---------------------------------------------------------------------------------------------
// providers.md R15–R17: every path has one writer, folders included (stream FX-P)
// ---------------------------------------------------------------------------------------------

/// R15 (the orchestrator's ruling 5): everything a Mac writes is under its own `devices/<uuid>/` —
/// segments, its registry entry, its blobs, its retirement statement — so no two Macs ever create
/// one path, folders included. Two Macs creating `blobs/` or `meta/devices/` is what makes iCloud
/// Drive rename the newcomer (`blobs 2`) and Google Drive keep two, hiding one Mac's objects from a
/// strict reader. An image a Mac sends is published under its own folder. (One another Mac's copy
/// already covers is not sent at all since the providers re-check, #8: so each Mac copies its own.)
#[test]
fn every_object_two_macs_write_is_under_the_writers_own_folder() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png = |seed: u32| -> Vec<u8> { (0..120_000u32).map(|i| ((i + seed) % 241) as u8).collect() };
    let (png_a, png_b) = (png(0), png(7));
    a.did(LocalChange::Captured { clip: image_clip("sha-shot-a", &png_a) });
    b.did(LocalChange::Captured { clip: image_clip("sha-shot-b", &png_b) });
    copy(&a, "sha-1", "one");
    copy(&b, "sha-2", "two");
    settle(&mut [&mut a, &mut b]);
    let (pa, pb) = (keys::device_prefix(&a.device()), keys::device_prefix(&b.device()));
    let written = || -> Vec<String> { nest.keys().into_iter().filter(|k| !k.ends_with(".tmp")).collect() };
    for (m, hash, bytes) in [(&a, "sha-shot-a", &png_a), (&b, "sha-shot-b", &png_b)] {
        let own = keys::device_prefix(&m.device());
        let name = local::blob_name_for(&key, hash, PNG, bytes.len() as u64);
        assert!(written().iter().any(|k| k.starts_with(&own) && k.contains(&name)), "{} published no copy of the image it copied: {:?}", m.name, written());
    }
    let before = written();
    let now = a.now();
    a.engine.retire(&now).expect("retires");
    let after = written();
    assert!(after.iter().any(|k| k.starts_with(&pa) && k.contains("retired")), "a's retirement statement is not under its folder: {after:?}");
    for k in before.iter().chain(after.iter()) {
        assert!(k.starts_with(&pa) || k.starts_with(&pb), "{k} is outside its writer's own folder");
    }
}

/// R15's other half: a reader takes a blob from whichever Mac has it. Since the providers re-check
/// (#8) one copy is in the folder — B did not send the image A had sent — so when that copy goes, A's
/// evicted or A gone, the Mac that held the image and relied on A's copy sends its own, and a third
/// Mac still gets the image.
#[test]
fn an_image_two_macs_hold_reaches_a_third_from_either() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..120_000u32).map(|i| (i % 239) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    b.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    settle(&mut [&mut a, &mut b]);
    let name = local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64);
    assert_eq!(blob_objects(&nest).len(), 1, "the premise: one copy of the image in the folder");
    for k in nest.keys() {
        if k.contains(&name) {
            nest.evict(&k);
        }
    }
    let mut c = mac("c", &nest, &key);
    for _ in 0..4 {
        a.sync();
        b.sync();
        c.sync();
    }
    assert_eq!(c.history.attached.get(&("sha-shot".into(), PNG.into())), Some(&png), "the image never reached the third Mac: {:?}", c.engine.status());
}

/// R17: a copy a provider made of the devices folder — `devices 2`, as iCloud Drive names the
/// newcomer of two — is said, never silently passed over: it may hold a Mac's history, and nothing in
/// it is read.
#[test]
fn a_copy_of_the_devices_folder_a_provider_made_is_said_and_not_read() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    a.sync();
    for k in nest.keys() {
        if let Some(rest) = k.strip_prefix("devices/") {
            let bytes = nest.peek(&k).expect("present");
            nest.preload(&format!("devices 2/{rest}"), &bytes);
        }
    }
    b.sync();
    b.sync();
    assert!(
        b.engine.status().problems.contains(&Problem::DuplicateFolder { folder: "devices 2".into() }),
        "the copied folder was passed over in silence: {:?}",
        b.engine.status().problems
    );
    assert_eq!(b.history.clips.len(), 1, "the copy's objects were read as more history");
}

// ---------------------------------------------------------------------------------------------
// providers.md R22, R24, R25: what the providers leave in the folder (stream FX-P)
// ---------------------------------------------------------------------------------------------

/// R25: conflict copies a provider made of a blob and a registry entry — Dropbox's "conflicted
/// copy", iCloud's " 2" — are counted and said as information, never read as data, and change
/// nothing: the round is still Synced.
#[test]
fn a_conflict_copy_of_a_blob_or_an_entry_is_counted_never_read_and_harmless() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let png: Vec<u8> = (0..90_000u32).map(|i| (i % 233) as u8).collect();
    b.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    settle(&mut [&mut a, &mut b]);
    let entry = keys::registry_key(&b.device());
    let blob = keys::blob_key(&b.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    for (original, copy) in [
        (&entry, entry.replace("registry.dibs", "registry (Ann's conflicted copy 2026-10-30).dibs")),
        (&blob, blob.replace(".dibs", " 2.dibs")),
    ] {
        nest.preload(&copy, &nest.peek(original).expect("present"));
    }
    nest.clear_ops();
    a.sync();
    let read: Vec<String> = nest.ops().iter().filter(|o| matches!(o, Op::Get { .. } | Op::GetPrefix { .. })).map(|o| o.target().to_owned()).collect();
    assert!(!read.iter().any(|k| k.contains("conflicted copy") || k.contains(" 2.dibs")), "a conflict copy was read: {read:?}");
    assert!(a.engine.status().problems.contains(&Problem::ConflictCopies { count: 2, segments: 0 }), "{:?}", a.engine.status().problems);
    assert_eq!(a.engine.status().state, SyncState::Synced, "harmless copies made the round a problem: {:?}", a.engine.status());
}

/// R25's severity, believed only under the key (the providers re-check's #5): a conflict copy of a
/// sealed segment that OPENS under the Nest's key and DIFFERS from the original means two writers
/// used one uuid. Of this Mac's own, it is the alarm an EEXIST on publish raises; of another Mac's,
/// it is said as two Macs writing as one. One that is the same as the original — Dropbox's
/// "selective sync conflict", a copy a provider made of a file it already had — is a harmless
/// duplicate, said as information; one that does not open is litter anyone could write, and says
/// nothing.
#[test]
fn a_conflict_copy_of_a_segment_alarms_only_when_it_opens_under_the_key_and_differs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    copy(&b, "sha-2", "two");
    settle(&mut [&mut a, &mut b]);
    let own = keys::log_key(&a.device(), 0).expect("a key");
    let copy_of = |k: &str, n: u32| k.replace(".dibs", &format!(".sync-conflict-20261030-12000{n}-ABCDEFG.dibs"));
    // The same file again, and junk under a copy's name: neither is an alarm.
    nest.preload(&copy_of(&own, 1), &nest.peek(&own).expect("present"));
    nest.preload(&own.replace(".dibs", " 2.dibs"), b"not even sealed");
    a.sync();
    assert!(!a.engine.status().problems.iter().any(|p| matches!(p, Problem::IdentityConflict { .. })), "{:?}", a.engine.status().problems);
    assert!(a.engine.status().problems.contains(&Problem::ConflictCopies { count: 1, segments: 0 }), "{:?}", a.engine.status().problems);
    assert_eq!(a.engine.status().state, SyncState::Synced, "{:?}", a.engine.status());
    // A copy only the key could make, saying something else: a second writer.
    let other = crypto::seal(&key, &own, b"a second writer's segment").expect("seals");
    nest.preload(&copy_of(&own, 2), &other);
    a.sync();
    assert!(a.engine.status().problems.contains(&Problem::IdentityConflict { key: own.clone() }), "{:?}", a.engine.status().problems);
    b.sync();
    assert!(b.engine.status().problems.contains(&Problem::ConflictCopies { count: 2, segments: 1 }), "{:?}", b.engine.status().problems);
    assert_eq!(b.engine.status().state, SyncState::Problem);
}

/// P5 (the final re-check's #7): a second writer's copy seen while the original is evicted to the
/// cloud was taken for a duplicate — the original unreadable, so "the same" — and that verdict was
/// kept. Unreadable, the original says nothing yet; once it is read, the copy is the alarm it is.
#[test]
fn a_differing_copy_seen_while_its_original_is_evicted_alarms_once_the_original_reads() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let own = keys::log_key(&a.device(), 0).expect("a key");
    let copy_key = own.replace(".dibs", ".sync-conflict-20261030-120001-ABCDEFG.dibs");
    nest.preload(&copy_key, &crypto::seal(&key, &own, b"a second writer's segment").expect("seals"));
    nest.set_faults(Faults { not_downloaded: [(own.clone(), u32::MAX)].into_iter().collect(), ..Faults::default() });
    a.sync();
    assert!(!a.engine.status().problems.iter().any(|p| matches!(p, Problem::ConflictCopies { .. })), "taken for a duplicate: {:?}", a.engine.status().problems);
    nest.set_faults(Faults::default());
    a.sync();
    assert!(a.engine.status().problems.contains(&Problem::IdentityConflict { key: own.clone() }), "{:?}", a.engine.status().problems);
}

/// R22: Resilio Sync's Selective Sync placeholders are said — this Mac cannot read what they stand
/// for — and never deleted, not even by "Erase synced data": deleting one deletes the real file on
/// every Mac [RS5]. Nor is a `.Conflict` copy [RS3].
#[test]
fn resilio_placeholders_and_conflict_copies_are_said_and_never_deleted() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let placeholder = format!("{}.rsls", keys::log_key(&b.device(), 7).expect("a key"));
    let conflict = keys::log_key(&a.device(), 0).expect("a key").replace(".dibs", ".Conflict.dibs");
    nest.preload(&placeholder, b"");
    nest.preload(&conflict, b"Resilio's copy");
    a.sync();
    assert!(a.engine.status().problems.contains(&Problem::SelectiveSync { count: 1 }), "{:?}", a.engine.status().problems);
    let now = a.now();
    a.engine.retire(&now).expect("retires");
    b.sync();
    assert!(nest.peek(&placeholder).is_some(), "a Resilio placeholder was deleted, and with it the file on every Mac");
    assert!(nest.peek(&conflict).is_some(), "a Resilio .Conflict copy was deleted, and with it the peer's file");
}

/// R24: the litter macOS and the providers leave — `._` sidecars on FAT, `.DS_Store`, Syncthing's
/// and Resilio's temporaries, Dropbox's lock files — is ignored: not read, not a problem.
#[test]
fn the_litter_in_a_folder_is_ignored() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    let dir = keys::device_prefix(&a.device());
    for leaf in ["._log-000000.dibs", ".DS_Store", ".syncthing.log-000009.dibs.tmp", "log-000009.dibs.!sync", "~$x", "Icon\r"] {
        nest.preload(&format!("{dir}{leaf}"), b"litter");
    }
    nest.preload(".DS_Store", b"litter");
    nest.clear_ops();
    b.sync();
    let read: Vec<String> = nest.ops().iter().filter(|o| matches!(o, Op::Get { .. } | Op::GetPrefix { .. })).map(|o| o.target().to_owned()).collect();
    assert!(!read.iter().any(|k| k.contains("litter") || k.contains("._") || k.contains("!sync") || k.ends_with(".tmp")), "litter was read: {read:?}");
    assert!(b.engine.status().problems.is_empty(), "{:?}", b.engine.status().problems);
    assert_eq!(b.engine.status().state, SyncState::Synced);
}

// ---------------------------------------------------------------------------------------------
// providers.md R29: a coarse clock never makes a cache keep what changed (stream FX-P)
// ---------------------------------------------------------------------------------------------

/// FAT32 keeps a file's time to two seconds, rounded down (measured on a disk image). A Mac's
/// registry entry rewritten inside one tick keeps its length (entries are padded) and its stamp, and
/// a reader that trusted the pair kept the entry it had read first: here, the other Mac's last sync,
/// and with it its head and what it tells. The listing no longer vouches for a stamp that young.
#[test]
fn an_entry_rewritten_inside_one_tick_of_a_coarse_clock_is_read_again() {
    let dir = tempfile::tempdir().expect("scratch");
    let key = NestKey::generate().expect("random");
    let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    let clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync> = Arc::new(move || tick + std::time::Duration::from_secs(1));
    let nest_a: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(dir.path(), device_for("a", &key))));
    let nest_b: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(dir.path(), device_for("b", &key))).with_clock(clock));
    let mut a = open_mac("a", nest_a, &key, memory_db(), |_| {});
    let mut b = open_mac("b", nest_b, &key, memory_db(), |_| {});
    let entry = dir.path().join(keys::registry_key(&a.device()));
    let in_one_tick = || std::fs::File::options().write(true).open(&entry).expect("open").set_modified(tick).expect("a stamp");
    copy(&a, "sha-1", "one");
    a.sync();
    in_one_tick();
    b.sync();
    let seen = |b: &Mac, a: &Mac| b.engine.status().devices.iter().find(|d| d.device_id == a.device().as_str()).map(|d| d.last_read_at.clone());
    let first = seen(&b, &a).expect("b lists a");
    a.sync();
    in_one_tick();
    b.sync();
    let second = seen(&b, &a).expect("b lists a");
    assert_ne!(first, second, "b kept a's entry from before it was rewritten, inside one tick of the clock");
}

// ---------------------------------------------------------------------------------------------
// "Forget that Mac", hardened (the final hunt's D1 and D3)
// ---------------------------------------------------------------------------------------------

/// A registry entry for a Mac called `by`, sealed under the Nest's secret — what any holder of the
/// recovery code can write — telling a forget of `of` at `rank`.
fn tell_forget(nest: &FakeNest, key: &NestKey, by: &str, of: &dibs_lib::sync::DeviceUuid, rank: (u64, u32, u32)) {
    let device = device_for(by, key);
    let entry = devices::DeviceEntry {
        device_id: device.to_string(),
        name: by.to_owned(),
        app_version: "0.4.0".to_owned(),
        format: 1,
        joined_at: "2026-10-28T10:00:00.000Z".to_owned(),
        last_read_at: "2026-10-28T10:00:00.000Z".to_owned(),
        head: devices::Head::default(),
        tells: devices::Tells {
            forgotten: vec![devices::Forgotten { device_id: of.to_string(), rank, n: 1 }],
            ..devices::Tells::default()
        },
    };
    let plain = devices::encode_entry(&entry).expect("encodes");
    dibs_lib::sync::publish::publish(nest, &device, key, &keys::registry_key(&device), &plain).expect("publishes");
}

/// Every file of `device` in the folder, as it is now: to put back later.
fn files_of(nest: &FakeNest, device: &dibs_lib::sync::DeviceUuid) -> Vec<(String, Vec<u8>)> {
    nest.keys().into_iter().filter(|k| k.contains(device.as_str())).filter_map(|k| nest.peek(&k).map(|b| (k, b))).collect()
}

/// D1: a forget is honoured only for a Mac with no file in the folder. One told at a rank no head
/// can reach, of a Mac whose files are all here, turned off what the other Macs expect of it — a
/// segment of it deleted from the folder was never named, so a hide or a delete it held was lost
/// without a word.
#[test]
fn a_forget_of_a_mac_whose_files_are_here_turns_nothing_off_whatever_its_rank() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b]);
    tell_forget(&nest, &key, "x", &a.device(), (u64::MAX, u32::MAX, u32::MAX));
    b.sync();
    copy(&a, "sha-2", "two");
    a.sync();
    b.sync();
    let segment = newest_log(&nest, &a.device());
    nest.evict(&segment);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&segment), "a forget of a Mac whose files are here hid a segment taken from it: {:?}", b.engine.status().problems);
}

/// D3: a forgotten Mac that comes back without having published anything — idle, at the very rank
/// it was forgotten at: its files were only out of the folder for a while — is followed again, and
/// what is expected of it is expected again. Before, it stayed forgotten until it next published.
#[test]
fn a_forgotten_mac_that_comes_back_idle_at_the_same_rank_is_expected_again() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    copy(&a, "sha-1", "one");
    copy(&a, "sha-2", "two");
    settle(&mut [&mut a, &mut b]);
    let gone = a.device();
    let saved = files_of(&nest, &gone);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(vanished_for(&b, &gone), "the premise: stopped for the Mac whose files went");
    assert!(b.engine.forget_mac(&gone).expect("forgets"));
    b.sync();

    // Its files come back as they were; it has published nothing since.
    for (k, bytes) in &saved {
        nest.preload(k, bytes);
    }
    b.sync();
    b.sync();
    let segment = newest_log(&nest, &gone);
    nest.evict(&segment);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&segment), "a forgotten Mac that came back is still not expected: {:?}", b.engine.status().problems);
}

/// D3: a Mac that saw a LATER head of the forgotten Mac than the Mac that forgot it honours the
/// forget all the same, while the forgotten Mac has no file in the folder: the head was from before
/// it went, not a sign it came back. Before, that Mac stayed stopped until its own user forgot it too.
#[test]
fn a_mac_that_saw_a_later_head_of_the_forgotten_mac_honours_the_forget() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b, &mut c]);
    // C reads a later head of A than B ever does.
    copy(&a, "sha-2", "two");
    a.sync();
    c.sync();
    let gone = a.device();
    drop(a);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
        c.sync();
    }
    assert!(vanished_for(&b, &gone) && vanished_for(&c, &gone), "the premise: both stopped");
    assert!(b.engine.forget_mac(&gone).expect("forgets"));
    b.sync();
    c.sync();
    c.sync();
    assert!(!vanished_for(&c, &gone), "C ignored the forget because it had seen a later head: {:?}", c.engine.status().problems);
    copy(&c, "sha-3", "C sends again");
    assert!(!c.sync().segments_published.is_empty(), "C did not send again");
}

/// D3: a forget is about one disappearance. A Mac that saw the forgotten Mac back in the folder
/// treats the forget as spent: when that Mac's files go again, a forget still in the entry of a Mac
/// that has not synced since does not stand for the second disappearance — this Mac stops, and asks.
#[test]
fn a_forget_seen_while_the_forgotten_mac_was_back_is_not_honoured_again() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b, &mut c]);
    let gone = a.device();
    let saved = files_of(&nest, &gone);
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
        c.sync();
    }
    assert!(c.engine.forget_mac(&gone).expect("forgets"));
    c.sync();
    drop(c); // C does not sync again: its entry goes on telling the forget.
    b.sync();
    assert!(!vanished_for(&b, &gone), "the premise: B honoured C's forget");

    // A's files come back, and B sees them; then they go again.
    for (k, bytes) in &saved {
        nest.preload(k, bytes);
    }
    b.sync();
    b.sync();
    vanish(&nest, &gone);
    for _ in 0..=3 {
        b.sync();
    }
    assert!(vanished_for(&b, &gone), "a forget spent on one disappearance stood for the next: {:?}", b.engine.status().problems);
}

/// D3, the other half of a spent forget: forgotten again — at the same rank, the Mac having come
/// back idle — the new forget is a new one, and the other Macs honour it.
#[test]
fn a_mac_forgotten_again_at_the_same_rank_is_forgotten_anew_on_the_other_macs() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    copy(&a, "sha-1", "one");
    settle(&mut [&mut a, &mut b, &mut c]);
    let gone = a.device();
    let saved = files_of(&nest, &gone);
    let stop_for_it = |b: &mut Mac, c: &mut Mac| {
        for _ in 0..=3 {
            b.sync();
            c.sync();
        }
    };
    vanish(&nest, &gone);
    stop_for_it(&mut b, &mut c);
    assert!(b.engine.forget_mac(&gone).expect("forgets"));
    b.sync();
    c.sync();
    assert!(!vanished_for(&c, &gone), "the premise: C honoured the first forget");
    for (k, bytes) in &saved {
        nest.preload(k, bytes);
    }
    // C sees A back while B's entry still tells the first forget, so C holds that one spent.
    for _ in 0..2 {
        c.sync();
        b.sync();
    }
    vanish(&nest, &gone);
    stop_for_it(&mut b, &mut c);
    assert!(vanished_for(&b, &gone) && vanished_for(&c, &gone), "the premise: both stopped for the second disappearance");
    assert!(b.engine.forget_mac(&gone).expect("forgets again"));
    b.sync();
    c.sync();
    c.sync();
    assert!(!vanished_for(&c, &gone), "C took the second forget for the first, spent one: {:?}", c.engine.status().problems);
}

// ---------------------------------------------------------------------------------------------
// Blobs: one copy in the folder (the providers re-check, #8), and what sending one again costs (D4)
// ---------------------------------------------------------------------------------------------

fn blob_objects(nest: &FakeNest) -> Vec<String> {
    nest.keys().into_iter().filter(|k| matches!(keys::recognise(k), Some(Shape::Blob { .. }))).collect()
}

/// The providers re-check, #8 (D13): each Mac publishes under its own `devices/<uuid>/blobs/`, so a
/// re-seed — after "A Mac was lost…", an erase and sync on again, a folder change — had every Mac
/// upload its own copy of every image, other Macs' included: N Macs, N copies of up to 10 MiB each.
/// A copy any Mac published is enough: with three Macs and one image copied on A, after the other
/// two seed again there is exactly one blob in the folder, and both of them have the image.
#[test]
fn a_reseed_on_every_mac_uploads_no_second_copy_of_an_image_another_mac_sent() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b, mut c) = (mac("a", &nest, &key), mac("b", &nest, &key), mac("c", &nest, &key));
    let png: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    settle(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(blob_objects(&nest).len(), 1, "the premise: A sent the image once");
    let held = |m: &Mac| m.history.attached.get(&("sha-shot".to_owned(), PNG.to_owned())).is_some_and(|bytes| *bytes == png);
    assert!(held(&b) && held(&c), "the premise: both other Macs have the image");

    // B and C seed again, each from a history that holds the image, over sync state that starts
    // again: what every Mac does after its copy is replaced.
    drop((b, c));
    let (mut b, mut c) = (mac("b", &nest, &key), mac("c", &nest, &key));
    for m in [&b, &c] {
        m.engine.seed(&[LocalChange::Seeded { clip: image_clip("sha-shot", &png), copies: 1, imported: false }]).expect("seeds");
    }
    for _ in 0..4 {
        for m in [&mut a, &mut b, &mut c] {
            m.sync();
        }
    }
    assert_eq!(blob_objects(&nest), vec![keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name")], "a re-seed uploaded another copy of the image");
    assert!(held(&b) && held(&c), "a Mac that seeded again does not have the image");
}

/// D4: step 6b sends a blob again when another Mac tells it gave up on it — and a folder writer, who
/// needs no key, can damage the copy again every time it is sent. Finding which clip it is a flavour
/// of read the content of every clip, each such round: a thousand rounds over a long history, a
/// million decryptions. Now the index is built once a run and kept in step, so the rounds after read
/// no content at all.
#[test]
fn a_blob_damaged_again_every_round_costs_one_read_of_the_history_not_one_a_round() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let history = 60;
    for n in 0..history {
        copy(&a, &format!("sha-{n:03}"), &format!("history {n}"));
    }
    let png: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
    a.history.attached.insert(("sha-shot".to_owned(), PNG.to_owned()), png.clone());
    a.did(LocalChange::Captured { clip: image_clip("sha-shot", &png) });
    a.sync();
    let blob = keys::blob_key(&a.device(), &local::blob_name_for(&key, "sha-shot", PNG, png.len() as u64)).expect("a name");
    let mut damaged = nest.peek(&blob).expect("published");
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x5a;
    nest.preload(&blob, &damaged);
    for _ in 0..6 {
        b.sync();
    }
    assert!(damaged_keys(&b).contains(&blob), "the premise: B gave up on it, and tells so");
    // B syncs no more, so its word stands; the folder writer damages A's copy again each round.
    let (mut read, mut sent, rounds) = (0usize, 0usize, 12);
    for n in 1..=rounds {
        let bytes = nest.peek(&blob).expect("present");
        nest.preload(&blob, &bytes[..bytes.len() - 16 * n]);
        let report = a.sync();
        read += report.contents_read;
        sent += report.blobs_sent_again;
    }
    assert!(sent >= rounds / 3, "the premise: the damaged blob was sent again round after round ({sent} of {rounds})");
    assert!(read <= history + 1 + 1, "finding the blob's clip read {read} content rows over {rounds} rounds, for a history of {}", history + 1);
}

/// Final-upgrade-firstrun #5 (D11): two Macs that each had a snippet `;sig` when one joined keep
/// both — the suffix rule shows one as `;sig-2`, on every Mac — and design §5.2 says "a notice says
/// so once". Nothing said it: `;sig` typed on the joining Mac pasted the other Mac's text. Now each
/// Mac notes the name it shows under a suffix, until the note is dismissed.
#[test]
fn a_snippet_shown_under_a_suffix_after_a_join_is_said_once() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let sig = |id: &str, body: &str| LocalChange::SnippetChanged {
        id: id.to_owned(),
        now: Some(local::SnippetNow { name: "sig".into(), body: body.into(), secret: false }),
        seed: true,
    };
    a.did(sig("snippet-a", "Ann, from the Studio"));
    b.did(sig("snippet-b", "Ann, from the Air"));
    settle(&mut [&mut a, &mut b]);
    let named = |m: &Mac| -> Vec<(String, String, String)> {
        m.engine
            .status()
            .notes
            .iter()
            .filter_map(|n| match n {
                SyncNote::NameTaken { id, name, shown_as, .. } => Some((id.clone(), name.clone(), shown_as.clone())),
                _ => None,
            })
            .collect()
    };
    for m in [&a, &b] {
        let notes = named(m);
        assert_eq!(notes.iter().map(|(_, name, shown)| (name.as_str(), shown.as_str())).collect::<Vec<_>>(), vec![("sig", "sig-2")], "{}: {notes:?}", m.name);
    }
    let (id, _, _) = named(&a).remove(0);
    a.engine.dismiss_note(&id).expect("dismisses");
    copy(&b, "sha-later", "a later change, so the apply runs again");
    settle(&mut [&mut a, &mut b]);
    assert!(named(&a).is_empty(), "the note came back after it was dismissed");

    // A hidden snippet's name is never said, here or anywhere: the one shown under a suffix is
    // hidden by the Mac that made it.
    let pw = |id: &str, secret: bool| LocalChange::SnippetChanged {
        id: id.to_owned(),
        now: Some(local::SnippetNow { name: "pw".into(), body: "hunter2".into(), secret }),
        seed: false,
    };
    a.did(pw("snippet-pw-a", false));
    b.did(pw("snippet-pw-b", false));
    settle(&mut [&mut a, &mut b]);
    b.did(pw("snippet-pw-b", true));
    settle(&mut [&mut a, &mut b]);
    assert!(!named(&a).iter().any(|(_, name, _)| name == "pw"), "a note names a hidden snippet: {:?}", named(&a));
}

/// The final hunt's D2: a Mac tells at most `MAX_TOLD` of the copies it sets aside, and it chose them
/// by key id. Thirty-two ids smaller than a real one — told by a Mac of this Nest, and so set aside
/// everywhere — pushed the real one out of every entry, and a Mac that joined later, never told of
/// it, called that copy's file still in the folder "a different sync key". Now the copies whose
/// files are in the folder, and the ones a Mac set aside on its own word, are told first.
#[test]
fn thirty_two_smaller_ids_never_push_a_real_set_aside_copy_out_of_what_a_mac_tells() {
    let key = NestKey::generate().expect("random");
    let old = std::iter::repeat_with(|| NestKey::generate().expect("random")).find(|k| k.key_id().0[0] != 0).expect("a key");
    let nest = Arc::new(FakeNest::new());
    // The retired copy's file, still in the folder.
    let old_device = device_for("old", &old);
    let old_log = keys::log_key(&old_device, 0).expect("a key");
    nest.preload(&old_log, &crypto::seal(&old, &old_log, b"a segment of the retired copy").expect("seals"));
    // A set it aside itself ("A Mac was lost…" on A).
    let mut a = open_mac("a", nest.clone(), &key, memory_db(), |cfg| {
        cfg.set_aside_keys.insert(old.key_id());
    });
    // Another holder of the code tells thirty-two ids, every one smaller than the real one.
    let x = device_for("x", &key);
    let bogus: Vec<String> = (0..devices::MAX_TOLD as u8).map(|n| crypto::KeyId([0, 0, 0, 0, 0, 0, 0, n]).to_hex()).collect();
    let entry = devices::DeviceEntry {
        device_id: x.to_string(),
        name: "x".to_owned(),
        app_version: "0.4.0".to_owned(),
        format: 1,
        joined_at: "2026-10-28T10:00:00.000Z".to_owned(),
        last_read_at: "2026-10-28T10:00:00.000Z".to_owned(),
        head: devices::Head::default(),
        tells: devices::Tells { set_aside: bogus, ..devices::Tells::default() },
    };
    let plain = devices::encode_entry(&entry).expect("encodes");
    dibs_lib::sync::publish::publish(&*nest, &x, &key, &keys::registry_key(&x), &plain).expect("publishes");
    for _ in 0..3 {
        a.sync();
    }
    assert!(!a.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })), "the premise: A sets the copy aside");

    // A Mac that joins later, which never held the retired key.
    let mut j = mac("j", &nest, &key);
    for _ in 0..3 {
        j.sync();
    }
    assert!(
        !j.engine.status().problems.iter().any(|p| matches!(p, Problem::WrongKey { .. })),
        "a Mac that joined later calls the retired copy's file a different sync key: {:?}",
        j.engine.status().problems
    );
}

/// D14 (the Stickies re-check, #6): a record that would not encode — a note whose escaped JSON is
/// over the 1 MiB a record may hold — was skipped without a word, and the note's other records
/// went: its new title without its body, which the apply then wrote back over this Mac's own note
/// with the body the Nest held. Now that change sends nothing of itself, the round completes, the
/// other changes go, and a note names what was not sent until a later change of it goes.
#[test]
fn a_note_too_large_to_send_sends_nothing_of_itself_is_said_and_the_rest_still_goes() {
    let key = NestKey::generate().expect("random");
    let nest = Arc::new(FakeNest::new());
    let (mut a, mut b) = (mac("a", &nest, &key), mac("b", &nest, &key));
    let save = |title: &str, body: &str| LocalChange::NoteSaved {
        id: "note-big".into(),
        title: Some(title.into()),
        body: Some(body.into()),
        pinned: Some(false),
    };
    a.did(save("Draft", "the first words"));
    settle(&mut [&mut a, &mut b]);
    let draft = ("Draft".to_owned(), "the first words".to_owned(), false);
    assert_eq!(b.history.notes.get("note-big"), Some(&draft), "the premise: the note synced");

    // Saved again with a new title and a body that escapes past what a record may hold.
    let huge = "\"\n".repeat(600_000);
    assert!(serde_json::to_string(&huge).expect("encodes").len() > record::MAX_RECORD_BYTES as usize, "the premise: the body escapes past a record");
    a.did(save("Draft, much longer", &huge));
    copy(&a, "sha-beside", "sent beside it");
    a.did(LocalChange::NoteSaved { id: "note-small".into(), title: Some("Fits".into()), body: Some("fine".into()), pinned: Some(false) });
    let report = a.sync();
    for _ in 0..3 {
        b.sync();
        a.sync();
    }
    assert_eq!(b.history.notes.get("note-big"), Some(&draft), "part of a change that could not be sent reached the other Mac");
    assert_eq!(a.history.notes.get("note-big"), Some(&draft), "this Mac's note was written over from what the Nest held");
    assert!(b.history.clips.contains_key("sha-beside") && b.history.notes.contains_key("note-small"), "the changes beside it did not go");
    let said = a.engine.status().notes.iter().any(|n| matches!(n, SyncNote::NotSent { collection, item, .. } if collection == "notes" && item == "note-big"));
    assert!(said && report.not_sent > 0, "nothing says the note did not sync: {:?}", a.engine.status().notes);

    // Shortened, it goes, and the note is no longer said.
    a.did(save("Draft, shorter", "fits now"));
    for _ in 0..3 {
        a.sync();
        b.sync();
    }
    assert_eq!(b.history.notes.get("note-big").map(|n| n.1.as_str()), Some("fits now"));
    assert!(!a.engine.status().notes.iter().any(|n| matches!(n, SyncNote::NotSent { .. })), "the note is still said after it synced");
}
