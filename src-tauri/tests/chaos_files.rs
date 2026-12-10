//! Chaos for the field's file rows (`files/`): what `~` and `/` do when the disk misbehaves under
//! them — a folder of 100 000 entries, symlink loops, FIFOs, a folder deleted mid-browse, a folder
//! that cannot be read, and a disk too full for `places.db`.
//!
//! The promise every test holds them to: **a keystroke costs a bounded number of disk calls,
//! never blocks, never reads a file the user did not choose, and never panics** — whatever is on
//! the disk. The bounds are counts (`files::disk::counts`), never timings: a count is the same on
//! a loaded builder and a quiet Mac.
//!
//! Every random choice is seeded and the seed printed; `DIBS_CHAOS_SEED=<n>` replays a failure.
//! The real full-disk test needs the builder's tmpfs (`DIBS_CHAOS_TINY`) and is `#[ignore]`d.

mod chaos;

use chaos::Rng;
use dibs_lib::files::complete::{self, Budget};
use dibs_lib::files::places_db::PlacesDb;
use dibs_lib::files::{disk, Files, MAX_HITS};
use dibs_lib::platform::fake::FakeBundles;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A home, canonical (macOS's temp folder is behind a symlink), with the field's `Files` on it.
fn world() -> (tempfile::TempDir, PathBuf, Files) {
    let root = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(root.path()).unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(home.join("Library/CloudStorage")).unwrap();
    std::fs::create_dir_all(base.join("Volumes")).unwrap();
    let files = Files::new(Arc::new(FakeBundles::new()), home.clone())
        .with_volumes(base.join("Volumes"), false)
        .with_vault(Box::new(|| None))
        .with_data_dir(base.clone());
    (root, home, files)
}

fn mkfifo(path: &Path) {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
}

/// What one keystroke may cost, at most: the budget's listings and entries, three `stat`s a row,
/// and the few the parse and the places take.
fn assert_bounded(what: &str) -> disk::Counts {
    let c = disk::counts();
    assert!(c.read_dirs <= Budget::KEYSTROKE.read_dirs + 4, "{what}: {c:?}");
    assert!(c.entries <= Budget::KEYSTROKE.entries + 512, "{what}: {c:?}");
    assert!(c.stats <= 3 * 24 + 64, "{what}: {c:?}");
    assert_eq!(c.opens, 0, "{what}: a listing opened a file: {c:?}");
    c
}

#[test]
fn a_folder_of_100_000_entries_costs_a_bounded_keystroke_and_still_finds_a_name_typed_whole() {
    let (_root, home, files) = world();
    let big = home.join("big");
    std::fs::create_dir_all(&big).unwrap();
    for i in 0..100_000u32 {
        std::fs::File::create(big.join(format!("f{i:06}.txt"))).unwrap();
    }
    for (text, _) in [("~/big/", ()), ("~/big/f0999", ()), ("~/big/zz", ()), ("~/b/f", ())] {
        disk::reset();
        let rows = files.search(text, false);
        assert!(rows.len() <= MAX_HITS, "{text}: {} rows", rows.len());
        assert_bounded(text);
    }
    // A name past the entries one keystroke reads is found when typed whole: one `stat`.
    disk::reset();
    let rows = files.search("~/big/f099999.txt", false);
    assert_eq!(rows.first().map(|r| r.name.as_str()), Some("f099999.txt"));
    assert_bounded("the last name, typed whole");
}

#[test]
fn symlink_loops_and_dangling_links_are_listed_never_followed_round() {
    let (_root, home, files) = world();
    let dir = home.join("loops");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&dir, dir.join("self")).unwrap();
    std::os::unix::fs::symlink(dir.join("b"), dir.join("a")).unwrap();
    std::os::unix::fs::symlink(dir.join("a"), dir.join("b")).unwrap();
    std::os::unix::fs::symlink(home.join("nowhere"), dir.join("dangling")).unwrap();
    for text in ["~/loops/", "~/loops/self/self/self/", "~/l/s/s/s/s/", "~/loops/a/"] {
        disk::reset();
        let rows = files.search(text, false);
        assert_bounded(text);
        // A loop is a row that only shows in Finder; it is never opened.
        for row in rows.iter().filter(|r| ["a", "b", "dangling"].contains(&r.name.as_str())) {
            assert!(row.reveals, "{text}: {row:?}");
        }
    }
}

#[test]
fn a_folder_of_fifos_is_listed_without_one_being_opened() {
    let (_root, home, files) = world();
    let dir = home.join("pipes");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..50 {
        mkfifo(&dir.join(format!("pipe{i:02}.pdf")));
    }
    disk::reset();
    let rows = files.search("~/pipes/", false);
    assert_eq!(rows.len(), MAX_HITS);
    assert!(rows.iter().all(|r| r.reveals), "a FIFO is never opened by ↵");
    assert_bounded("a folder of FIFOs");
    // ↵ on one reveals it; it is not opened (which would block until a writer came).
    assert!(files.open(&rows[0].path, false).unwrap());
}

#[test]
fn a_folder_deleted_mid_browse_is_no_rows_and_no_error() {
    let mut rng = Rng::from_env("deleted mid-browse");
    let (_root, home, files) = world();
    for round in 0..chaos::rounds("DIBS_CHAOS_FILES", 20) {
        let dir = home.join(format!("going{round}"));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        for i in 0..rng.range(1, 200) {
            std::fs::write(dir.join(format!("x{i}")), "").unwrap();
        }
        let text = format!("~/going{round}/");
        assert!(!files.search(&text, false).is_empty());
        // Gone between two keystrokes — or while a listing is under way on another thread.
        let doomed = dir.clone();
        let deleter = std::thread::spawn(move || std::fs::remove_dir_all(&doomed));
        let rows = files.search(&format!("{text}x"), false);
        deleter.join().unwrap().unwrap();
        assert!(rows.len() <= MAX_HITS);
        let after = files.search(&format!("{text}x"), false);
        assert!(after.is_empty(), "{after:?}");
        // ↵ on a row that has gone is refused with words, not a panic.
        if let Some(row) = rows.first() {
            assert!(files.open(&row.path, false).is_err());
        }
    }
}

#[test]
fn an_unreadable_folder_is_no_rows_and_its_neighbours_still_list() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, home, files) = world();
    let locked = home.join("locked");
    std::fs::create_dir_all(locked.join("secret")).unwrap();
    std::fs::create_dir_all(home.join("open/inside")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let rows = files.search("~/locked/", false);
    // Root reads anything; a user does not. Either way: no panic and no error.
    let root = unsafe { libc::geteuid() } == 0;
    if !root {
        assert!(rows.iter().all(|r| r.name == "locked" && r.display.ends_with("Dibs cannot read it")), "{rows:?}");
    }
    assert_eq!(files.search("~/open/", false)[0].name, "inside");
    // A fuzzy path through it gives up there, within the budget.
    disk::reset();
    let _ = files.search("~/lo/se/x", false);
    assert_bounded("through a locked folder");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_full_disk_for_places_db_costs_the_often_rows_and_nothing_else() {
    let (root, home, files) = world();
    std::fs::create_dir_all(home.join("Clients")).unwrap();
    // A file capped at a handful of pages is SQLite's full disk, without filling one.
    let db = PlacesDb::open(root.path()).unwrap();
    db.limit_pages(3).unwrap();
    let mut failed = 0;
    for i in 0..2_000 {
        let folder = home.join(format!("Clients/{i:05}-{}", "x".repeat(200)));
        if db.visit(&folder, i).is_err() {
            failed += 1;
        }
    }
    assert!(failed > 0, "the page limit never bit");
    // Still a working sidecar: reads answer, and `~` still lists every place.
    assert!(db.frequent(10, 3_000).is_ok());
    files.visit(&home.join("Clients"));
    let places = files.search("~", false);
    assert!(places.iter().any(|p| p.name == "Home"), "{places:?}");
}

#[test]
#[ignore = "fills a filesystem: needs DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn a_disk_that_fills_under_places_db_never_breaks_the_field() {
    let Some(dir) = chaos::tiny_dir("places") else { return };
    let db = PlacesDb::open(&dir).unwrap();
    // Fill what is left, then go on visiting.
    let filler = dir.join("filler");
    let mut f = std::fs::File::create(&filler).unwrap();
    let chunk = vec![0u8; 1024 * 1024];
    while std::io::Write::write_all(&mut f, &chunk).is_ok() {}
    drop(f);
    let mut failed = 0;
    for i in 0..500 {
        if db.visit(Path::new(&format!("/Users/me/{i:05}-{}", "y".repeat(300))), i).is_err() {
            failed += 1;
        }
    }
    assert!(failed > 0, "the disk never filled");
    assert!(db.frequent(10, 1_000).is_ok());
    let _ = std::fs::remove_file(&filler);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn random_paths_never_panic_and_never_cost_more_than_a_keystroke() {
    let mut rng = Rng::from_env("random paths");
    let (_root, home, files) = world();
    for d in ["src/dibs/docs", "src/mail", "Documents/Clients", "Library/CloudStorage/OneDrive-x/Customers"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    const PIECES: &[&str] = &["~", "/", "~/", "s", "src", "mag", "..", ".", " ", "Lib", "C", "One", "cus", "é", "\u{202e}", "*", "//", "~x"];
    for _ in 0..chaos::rounds("DIBS_CHAOS_FILES", 300) {
        let mut text = String::new();
        for _ in 0..rng.range(1, 8) {
            text.push_str(PIECES[rng.range(0, PIECES.len() as u64) as usize]);
            if rng.range(0, 2) == 0 {
                text.push('/');
            }
        }
        disk::reset();
        let rows = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| files.search(&text, false)))
            .unwrap_or_else(|_| panic!("{text:?} panicked"));
        assert!(rows.len() <= 24, "{text:?}");
        assert_bounded(&text);
    }
    // And the matcher-level budget holds on its own, for any path.
    let mut b = Budget { read_dirs: 3, entries: 100 };
    disk::reset();
    let _ = complete::path(&home.join("s/m/d/x/y"), "q", &home, MAX_HITS, &mut b);
    assert!(disk::counts().read_dirs <= 3);
}
