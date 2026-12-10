//! Sync through every provider, end to end over the folder backend (stream FX-P2, and the providers
//! re-check, whose findings are not published): a torn write of this Mac's own on a share, a
//! conflict copy nobody with the key made, a folder macOS will not let this Mac list. Several began
//! as the re-check's probes, inverted.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dibs_lib::sync::backend::fake::FakeHistory;
use dibs_lib::sync::backend::local_folder::{FolderProvider, LocalFolder, Volume};
use dibs_lib::sync::backend::{Nest, NestError, NestObject, TempKey};
use dibs_lib::sync::crypto::NestKey;
use dibs_lib::sync::engine::{Config, Engine, Problem};
use dibs_lib::sync::local::{LocalChange, LocalClip, LocalFlavor};
use dibs_lib::sync::persist::SyncDb;
use dibs_lib::sync::{devices, keys, DeviceUuid};
use rusqlite::Connection;

const TEXT: &str = "public.utf8-plain-text";

fn clip(hash: &str, text: &str) -> LocalClip {
    LocalClip {
        hash: hash.to_owned(),
        id: format!("id-{hash}"),
        utis: vec![TEXT.to_owned()],
        preview: text.to_owned(),
        source_bundle_id: "com.apple.TextEdit".to_owned(),
        source_name: "TextEdit".to_owned(),
        first_copied_at: "2026-10-30T09:00:00.000Z".to_owned(),
        last_copied_at: "2026-10-30T09:00:00.000Z".to_owned(),
        pinned: false,
        pin_alias: None,
        label: None,
        secret: false,
        flavors: vec![LocalFlavor { uti: TEXT.to_owned(), size: text.len() as u64, inline_hex: Some(hex::encode(text)), path: None }],
        facts: Default::default(),
    }
}

/// Real-folder provider tests use the same root identity binding as production.
fn anchored(folder: LocalFolder) -> LocalFolder {
    folder.anchor_root().expect("the test Nest anchors")
}

/// A share with no exclusive rename and no hard links: R10 step 3, `CreateExclusive`.
#[derive(Debug)]
struct Smb;
impl FolderProvider for Smb {
    fn rename_exclusive(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    #[cfg(unix)]
    fn rename_exclusive_beneath(
        &self,
        _: &dibs_lib::fs_anchor::Leaf,
        _: &dibs_lib::fs_anchor::Leaf,
    ) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    #[cfg(unix)]
    fn hard_link_beneath(
        &self,
        _: &dibs_lib::fs_anchor::Leaf,
        _: &dibs_lib::fs_anchor::Leaf,
    ) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    #[cfg(unix)]
    fn volume_for_directory(&self, _: &Path, _: &std::fs::File) -> Volume {
        Volume { fs: "smbfs".into(), network: true, mount: None, case_sensitive: Some(false) }
    }
    fn volume(&self, _: &Path) -> Volume {
        Volume { fs: "smbfs".into(), network: true, mount: None, case_sensitive: Some(false) }
    }
}

/// LocalFolder, but the next publish of one of `device`'s log segments is cut off part-way the way
/// a dropped SMB connection or a killed process cuts `CreateExclusive`'s copy: the final name
/// holds half the bytes and the clean-up never ran.
struct Crashy {
    inner: LocalFolder,
    root: PathBuf,
    device: DeviceUuid,
    crash_next_log: AtomicBool,
}

impl Nest for Crashy {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        self.inner.list(prefix)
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
        if target_key.starts_with(&keys::device_prefix(&self.device)) && target_key.contains("/log-") && self.crash_next_log.swap(false, Ordering::SeqCst) {
            let bytes = self.inner.get(temp.as_str()).expect("the temporary reads");
            std::fs::write(self.root.join(target_key), &bytes[..bytes.len() / 2]).expect("half of it");
            return Err(NestError::Io { why: "the connection to the server was lost".into() });
        }
        self.inner.link(temp, target_key)
    }
    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        self.inner.rename(temp, target_key)
    }
    fn remove(&self, key: &str) -> Result<(), NestError> {
        self.inner.remove(key)
    }
}

struct Mac {
    engine: Engine,
    history: FakeHistory,
    tick: u32,
}

impl Mac {
    fn open(nest: Box<dyn Nest>, device: DeviceUuid, name: &str, key: &NestKey) -> Self {
        let conn = Connection::open_in_memory().expect("memory");
        SyncDb::create_tables(&conn).expect("tables");
        let mut cfg = Config::new(device, name, "0.4.0");
        cfg.registry_every = 1;
        cfg.missing_wait = std::time::Duration::ZERO;
        Self { engine: Engine::open(conn, nest, key.clone(), cfg).expect("opens"), history: FakeHistory::default(), tick: 0 }
    }

    fn round(&mut self) {
        self.tick += 1;
        let now = format!("2026-10-30T10:{:02}:{:02}.000Z", self.tick / 60, self.tick % 60);
        let _ = self.engine.round(&mut self.history, &now);
    }
}

/// Finding #3 (HIGH): on a share (`CreateExclusive`) a Wi-Fi drop, a sleep or a quit mid-copy leaves
/// part of a segment at this Mac's own key. Every retry met it — EEXIST, then "has not finished
/// arriving" — and this Mac never published again. A torn object of this Mac's own, that is not a
/// placeholder, is its own write: removed and published again, so the other Mac gets every clip.
#[test]
fn a_torn_write_of_this_macs_own_on_a_share_is_published_again() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().to_path_buf();
    let key = NestKey::generate().expect("random");
    let (da, db) = (devices::derive_device_id("HW-A", &key), devices::derive_device_id("HW-B", &key));
    let crashy = Arc::new(Crashy {
        inner: anchored(LocalFolder::with_provider(&root, da.clone(), Arc::new(Smb))),
        root: root.clone(),
        device: da.clone(),
        crash_next_log: AtomicBool::new(false),
    });
    let mut a = Mac::open(Box::new(crashy.clone()), da.clone(), "a", &key);
    let mut b = Mac::open(Box::new(anchored(LocalFolder::with_provider(&root, db.clone(), Arc::new(Smb)))), db, "b", &key);
    a.engine.record(&LocalChange::Captured { clip: clip("sha-1", "first") }).expect("queues");
    for _ in 0..3 {
        a.round();
        b.round();
    }
    assert_eq!(b.history.clips.len(), 1, "the first clip did not arrive: {:?}", b.engine.status());
    // The connection drops while the next segment is being copied.
    crashy.crash_next_log.store(true, Ordering::SeqCst);
    a.engine.record(&LocalChange::Captured { clip: clip("sha-2", "second") }).expect("queues");
    for _ in 0..3 {
        a.round();
        b.round();
    }
    a.engine.record(&LocalChange::Captured { clip: clip("sha-3", "third") }).expect("queues");
    for _ in 0..8 {
        a.round();
        b.round();
    }
    assert_eq!(b.history.clips.len(), 3, "A stopped publishing after one torn write: {:?} / {:?}", a.engine.status(), b.engine.status());
    assert_eq!(a.engine.status().pending, 0, "{:?}", a.engine.status());
    assert!(!a.engine.status().problems.iter().any(|p| matches!(p, Problem::Damaged { .. } | Problem::IdentityConflict { .. })), "{:?}", a.engine.status());
}

/// Finding #5 (MED): a conflict-copy alarm trusted a file name, so anyone who can write the folder —
/// no key needed — made this Mac say another copy of Dibs writes as it. Junk under a copy's name
/// is litter now: no alarm, nothing counted, and this Mac goes on syncing.
#[test]
fn junk_under_a_conflict_copys_name_raises_no_alarm() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().to_path_buf();
    let key = NestKey::generate().expect("random");
    let da = devices::derive_device_id("HW-A", &key);
    let mut a = Mac::open(Box::new(anchored(LocalFolder::new(&root, da.clone()))), da.clone(), "a", &key);
    a.engine.record(&LocalChange::Captured { clip: clip("sha-1", "first") }).expect("queues");
    a.round();
    a.round();
    let planted = root.join(keys::device_prefix(&da)).join("log-000000 2.dibs");
    std::fs::write(&planted, b"not even sealed").expect("planted");
    a.round();
    a.round();
    let problems = a.engine.status().problems.clone();
    assert!(!problems.iter().any(|p| matches!(p, Problem::IdentityConflict { .. } | Problem::ConflictCopies { .. })), "{problems:?}");
}

/// Finding #4 (MED-HIGH): a folder this Mac may not list read as an empty one — "Syncing", no
/// problem — and after twenty rounds and thirty minutes every other Mac was "gone", with Forget
/// offered. A root, or a `devices/`, this Mac may not list is a problem that says so (R35); only a
/// folder below one Mac's is passed over.
#[test]
fn a_folder_this_mac_may_not_list_is_said_never_read_as_empty() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().join("nest");
    std::fs::create_dir_all(&root).expect("mkdir");
    let key = NestKey::generate().expect("random");
    let (da, db) = (devices::derive_device_id("HW-A", &key), devices::derive_device_id("HW-B", &key));
    let mut a = Mac::open(Box::new(anchored(LocalFolder::new(&root, da.clone()))), da, "a", &key);
    let mut b = Mac::open(Box::new(anchored(LocalFolder::new(&root, db.clone()))), db, "b", &key);
    a.engine.record(&LocalChange::Captured { clip: clip("sha-1", "first") }).expect("queues");
    for _ in 0..3 {
        a.round();
        b.round();
    }
    assert_eq!(b.history.clips.len(), 1);
    for unlistable in [root.clone(), root.join(keys::DEVICES_FOLDER)] {
        // stat works, readdir does not: a File Provider grant refused, a permission changed.
        std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o311)).expect("chmod");
        b.round();
        let status = b.engine.status().clone();
        std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
        assert!(status.problems.contains(&Problem::NotPermitted { privacy: false }), "{unlistable:?} read as empty: {status:?}");
        assert_eq!(status.state, dibs_lib::sync::engine::SyncState::Problem, "{status:?}");
        b.round();
        assert!(!b.engine.status().problems.iter().any(|p| matches!(p, Problem::NotPermitted { .. })), "{:?}", b.engine.status());
    }
}

/// Finding #15 (LOW): a crash leaves encrypted temporaries in this Mac's `devices/<uuid>/staging.tmp/`
/// on a drive or a share, and leaving the synced copy, or erasing it, left them there — though the
/// erase sheet says this Mac removes its own files. Anyone with the code could still read them.
/// Leaving and erasing remove them, and the folder; another Mac's staging folder stays.
#[test]
fn leaving_or_erasing_removes_this_macs_staging_folder_and_no_other() {
    for erase in [false, true] {
        let dir = tempfile::tempdir().expect("scratch");
        let root = dir.path().to_path_buf();
        let key = NestKey::generate().expect("random");
        let (da, db) = (devices::derive_device_id("HW-A", &key), devices::derive_device_id("HW-B", &key));
        let mut a = Mac::open(Box::new(anchored(LocalFolder::new(&root, da.clone()))), da.clone(), "a", &key);
        let mut b = Mac::open(Box::new(anchored(LocalFolder::new(&root, db.clone()))), db.clone(), "b", &key);
        a.engine.record(&LocalChange::Captured { clip: clip("sha-1", "first") }).expect("queues");
        for _ in 0..2 {
            a.round();
            b.round();
        }
        let own = root.join(keys::staging_prefix(&da));
        let peers = root.join(keys::staging_prefix(&db));
        for staging in [&own, &peers] {
            std::fs::create_dir_all(staging).expect("mkdir");
            std::fs::write(staging.join("log-000009.dibs.left-by-a-crash.7.tmp"), b"sealed bytes").expect("planted");
        }
        if erase {
            a.engine.retire("2026-10-30T12:00:00.000Z").expect("erases");
        } else {
            a.engine.remove_own_objects().expect("leaves");
        }
        assert!(!own.exists(), "this Mac's staging folder stayed after it {}", if erase { "erased" } else { "left" });
        assert!(peers.join("log-000009.dibs.left-by-a-crash.7.tmp").exists(), "another Mac's staging folder was touched");
    }
}

/// LocalFolder, counting the bytes read of every key with `of` in it.
struct Counting {
    inner: LocalFolder,
    of: &'static str,
    read: std::sync::atomic::AtomicU64,
}

impl Counting {
    fn count(&self, key: &str, got: &Result<Vec<u8>, NestError>) {
        if key.contains(self.of) {
            if let Ok(bytes) = got {
                self.read.fetch_add(bytes.len() as u64, Ordering::SeqCst);
            }
        }
    }
}

impl Nest for Counting {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        self.inner.list(prefix)
    }
    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        let got = self.inner.get_bounded(key, at_most);
        self.count(key, &got);
        got
    }
    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        let got = self.inner.get_prefix(key, n);
        self.count(key, &got);
        got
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
}

/// P4 (the final re-check's #6): verifying a conflict copy read it whole — a planted sparse 64 MiB
/// copy cost 192 MiB over three rounds. The header comes first, and junk is litter after it: under
/// 1 KiB read in all. A copy of a Mac this Nest does not know is not read at all.
#[test]
fn a_huge_junk_conflict_copy_costs_its_header_and_a_stranger_s_costs_nothing() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().to_path_buf();
    let key = NestKey::generate().expect("random");
    let da = devices::derive_device_id("HW-A", &key);
    let counting = Arc::new(Counting { inner: anchored(LocalFolder::new(&root, da.clone())), of: " 2.dibs", read: std::sync::atomic::AtomicU64::new(0) });
    let mut a = Mac::open(Box::new(counting.clone()), da.clone(), "a", &key);
    a.engine.record(&LocalChange::Captured { clip: clip("sha-1", "first") }).expect("queues");
    a.round();
    a.round();
    let junk = root.join(keys::device_prefix(&da)).join("log-000000 2.dibs");
    std::fs::File::create(&junk).and_then(|f| f.set_len(64 * 1024 * 1024)).expect("a sparse 64 MiB copy");
    let stranger = devices::derive_device_id("HW-NOBODY", &key);
    let theirs = root.join(keys::device_prefix(&stranger));
    std::fs::create_dir_all(&theirs).expect("a folder no registry names");
    std::fs::File::create(theirs.join("log-000000 2.dibs")).and_then(|f| f.set_len(64 * 1024 * 1024)).expect("another");
    for _ in 0..3 {
        a.round();
    }
    let read = counting.read.load(Ordering::SeqCst);
    assert!(read < 1024, "{read} bytes of junk copies were read");
    assert!(!a.engine.status().problems.iter().any(|p| matches!(p, Problem::IdentityConflict { .. })), "{:?}", a.engine.status());
}
