//! The publish ladder, the staging and two Macs' sync on REAL filesystems (providers.md §1d,
//! R9–R13, R29, R36): one 64 MB disk image per filesystem the research measured — APFS, HFS+,
//! FAT32 and exFAT — made, mounted, used, detached and deleted by `scripts/sync-disk-images.sh`, on
//! the Mac. Ignored here: it names a folder on a mounted image through `DIBS_SYNC_IMAGE_DIR`, and
//! `DIBS_SYNC_IMAGE_EXPECT` is the publish method that volume must choose.
//!
//! What each run says, on one line a person can read (`volume: …`), and asserts:
//! * the method the probe chose, and that it is the one the research's measurements predict;
//! * that a published file has ONE directory entry, a taken name is never written over, and no
//!   temporary is left anywhere in the folder;
//! * what the volume does to a modification time (FAT32: 2 s; exFAT: 10 ms; HFS+: 1 s), whether it
//!   gives every file a `._` sidecar, and the mode a 0644 file is shown with;
//! * that two Macs sync over it: clips both ways, and an image as a blob.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dibs_lib::sync::backend::fake::FakeHistory;
use dibs_lib::sync::backend::local_folder::{volume_of, LocalFolder};
use dibs_lib::sync::backend::{Nest, NestError};
use dibs_lib::sync::crypto::NestKey;
use dibs_lib::sync::engine::{Config, Engine, SyncState};
use dibs_lib::sync::local::{LocalChange, LocalClip, LocalFlavor};
use dibs_lib::sync::persist::SyncDb;
use dibs_lib::sync::{devices, keys};
use rusqlite::Connection;

const TEXT: &str = "public.utf8-plain-text";
const PNG: &str = "public.png";

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Disk-image coverage must exercise the identity-bound production walker.
fn anchored(folder: LocalFolder) -> LocalFolder {
    folder.anchor_root().expect("the test Nest anchors")
}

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

struct Mac {
    engine: Engine,
    history: FakeHistory,
    tick: u32,
}

impl Mac {
    fn open(root: &Path, name: &str, key: &NestKey) -> Self {
        let device = devices::derive_device_id(&format!("HW-image-{name}"), key);
        let nest: Arc<dyn Nest> = Arc::new(anchored(LocalFolder::new(root, device.clone())));
        let conn = Connection::open_in_memory().expect("memory");
        SyncDb::create_tables(&conn).expect("tables");
        let mut cfg = Config::new(device, name, "0.4.0");
        cfg.registry_every = 1;
        cfg.missing_wait = std::time::Duration::ZERO;
        Self { engine: Engine::open(conn, Box::new(nest), key.clone(), cfg).expect("opens"), history: FakeHistory::default(), tick: 0 }
    }

    fn round(&mut self) {
        self.tick += 1;
        let now = format!("2026-10-30T10:00:{:02}.000Z", self.tick % 60);
        self.engine.round(&mut self.history, &now).expect("a round");
    }
}

#[test]
#[ignore = "names a folder on a mounted disk image through DIBS_SYNC_IMAGE_DIR; run by scripts/sync-disk-images.sh on a Mac"]
fn publishing_and_syncing_on_the_volume_named_by_dibs_sync_image_dir() {
    let Ok(dir) = std::env::var("DIBS_SYNC_IMAGE_DIR") else { return };
    let root = PathBuf::from(dir).join(format!("run-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("the image is writable");
    let volume = volume_of(&root);
    let key = NestKey::generate().expect("random");
    let device = devices::derive_device_id("HW-image-probe", &key);

    // 1. The contract, by hand, in a folder of its own (its objects are bytes, not sealed): one
    // directory entry, a taken name never written over.
    let contract = root.join("contract");
    std::fs::create_dir_all(&contract).expect("mkdir");
    let nest = anchored(LocalFolder::new(&contract, device.clone()));
    let object = keys::log_key(&device, 0).expect("formats");
    let temp = nest.put_temp(&object, b"first").expect("writes");
    nest.link(&temp, &object).expect("publishes");
    let links = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(contract.join(&object)).expect("stat").nlink()
    };
    let second = nest.put_temp(&object, b"second").expect("writes");
    assert_eq!(nest.link(&second, &object), Err(NestError::AlreadyExists { key: object.clone() }), "a taken name was not refused");
    nest.remove(second.as_str()).expect("removes");
    assert_eq!(nest.get(&object).expect("reads"), b"first", "a published object was written over");
    let method = nest.publish_method().expect("the publish chose a method");
    assert_eq!(links, 1, "the published file has {links} directory entries");

    // 2. What the volume does to a time, a mode and an extended attribute.
    let probe = root.join("mtime-probe");
    std::fs::write(&probe, b"m").expect("write");
    let set = std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_001, 234_567_891);
    std::fs::File::options().write(true).open(&probe).expect("open").set_modified(set).expect("set");
    let got = std::fs::metadata(&probe).expect("stat").modified().expect("mtime");
    let lost_ns = set.duration_since(got).map(|d| d.as_nanos()).unwrap_or(0);
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(contract.join(&object)).expect("stat").permissions().mode() & 0o777
    };
    std::fs::remove_file(&probe).expect("remove");

    // 3. Two Macs over a folder of their own: three clips each way, and an image as a blob.
    let shared = root.join("macs");
    std::fs::create_dir_all(&shared).expect("mkdir");
    let (mut a, mut b) = (Mac::open(&shared, "a", &key), Mac::open(&shared, "b", &key));
    for i in 0..3 {
        a.engine.record(&LocalChange::Captured { clip: clip(&format!("sha-a{i}"), &format!("from a {i}")) }).expect("queues");
        b.engine.record(&LocalChange::Captured { clip: clip(&format!("sha-b{i}"), &format!("from b {i}")) }).expect("queues");
    }
    let png: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let mut image = clip("sha-shot", "screenshot.png");
    image.utis.push(PNG.to_owned());
    image.flavors.push(LocalFlavor { uti: PNG.to_owned(), size: png.len() as u64, inline_hex: Some(hex::encode(&png)), path: None });
    a.engine.record(&LocalChange::Captured { clip: image }).expect("queues");
    for _ in 0..6 {
        a.round();
        b.round();
    }
    let shown = |m: &Mac| m.history.clips.len();
    assert_eq!((shown(&a), shown(&b)), (7, 7), "the two Macs did not converge: {:?} / {:?}", a.engine.status(), b.engine.status());
    assert_eq!(b.history.attached.get(&("sha-shot".to_owned(), PNG.to_owned())), Some(&png), "the image did not arrive");
    assert_eq!(a.engine.status().state, SyncState::Synced, "{:?}", a.engine.status());
    assert_eq!(b.engine.status().state, SyncState::Synced, "{:?}", b.engine.status());

    let mut all = Vec::new();
    files(&root, &mut all);
    // A `._` file is macOS's AppleDouble sidecar, which it makes on FAT and exFAT for every file AND
    // folder it creates (the provenance attribute) — `._staging.tmp` is the staging folder's — and
    // never a temporary.
    let sidecar = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("._"));
    let temporaries: Vec<&PathBuf> = all.iter().filter(|p| !sidecar(p) && p.to_string_lossy().ends_with(".tmp")).collect();
    let sidecars = all.iter().filter(|p| sidecar(p)).count();
    println!(
        "volume: fs={} network={} case_sensitive={:?} method={method:?} links={links} mtime_lost_ns={lost_ns} mode={mode:o} \
         files={} sidecars={sidecars} temporaries={}",
        volume.fs,
        volume.network,
        volume.case_sensitive,
        all.len(),
        temporaries.len()
    );
    let shown: Vec<String> = temporaries.iter().map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string()).collect();
    assert!(temporaries.is_empty(), "temporaries were left in the folder: {shown:?}");
    if let Ok(want) = std::env::var("DIBS_SYNC_IMAGE_EXPECT") {
        assert_eq!(format!("{method:?}"), want, "on {} the probe chose {method:?}", volume.fs);
    }
    std::fs::remove_dir_all(&root).expect("cleans up");
}
