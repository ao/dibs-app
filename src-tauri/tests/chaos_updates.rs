//! Chaos for the updater's own half: the swap that puts a verified download where the running
//! copy is (`updates::swap_in`). The network half — `latest.json`, the download, its minisign
//! check — is tauri-plugin-updater's, reached only through an `AppHandle` on macOS
//! (`updates/macos.rs`), and is in `docs/superpowers/chaos-native-checklist.md` for a Mac.
//!
//! The promise here is the one that matters most to a user: **whatever goes wrong, there is a
//! working copy of Dibs where they keep it.** Every failure must leave the running copy in place,
//! byte for byte, and the new one where it was.

mod chaos;

use dibs_lib::updates::swap_in;
use std::path::{Path, PathBuf};

/// A bundle that knows its version, which is all the swap is asked to preserve.
fn bundle(at: &Path, version: &str) {
    std::fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
    std::fs::write(at.join("Contents/Info.plist"), version).unwrap();
    std::fs::write(at.join("Contents/MacOS/Dibs"), format!("#!/bin/sh\necho {version}\n")).unwrap();
}

fn version_of(at: &Path) -> Option<String> {
    std::fs::read_to_string(at.join("Contents/Info.plist")).ok()
}

/// Each step of the swap failing in turn — no room for the previous copy, the previous copy's
/// slot taken, the download gone before it could be moved in — must leave the running copy
/// where it was and the download where it was.
///
/// Against stab-fix-updater's swap (e87419a): one atomic exchange (`renamex_np(RENAME_SWAP)` on
/// macOS, `renameat2(RENAME_EXCHANGE)` here), then the old copy renamed to `previous`. So the
/// slot being taken is the case that exercises the way back — the exchange is made and then
/// undone — and the other two fail before anything moves.
#[test]
fn a_swap_that_fails_at_any_step_leaves_the_running_copy_where_it_was() {
    type Breaks = fn(&Path, &Path, &Path);
    let cases: [(&str, Breaks); 3] = [
        ("the previous copy's folder cannot be made", |_, _, previous| {
            // A file where its parent directory has to go.
            let parent = previous.parent().unwrap();
            std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
            std::fs::write(parent, b"in the way").unwrap();
        }),
        ("the previous copy's slot is a folder with something in it", |_, _, previous| {
            std::fs::create_dir_all(previous.join("someone else's")).unwrap();
        }),
        ("the download is gone", |new_app, _, _| {
            std::fs::remove_dir_all(new_app).unwrap();
        }),
    ];
    for (what, breaks) in cases {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("Applications/Dibs.app");
        let new_app = root.path().join("scratch/unpacked/Dibs.app");
        let previous: PathBuf = root.path().join("support/previous-version.noindex/x/Dibs.app");
        bundle(&target, "0.1.9");
        bundle(&new_app, "0.2.0");
        breaks(&new_app, &target, &previous);

        let swapped = swap_in(&new_app, &target, &previous);

        assert!(swapped.is_err(), "{what}: the swap reported success");
        assert_eq!(version_of(&target).as_deref(), Some("0.1.9"), "{what}: the running copy is not where it was");
        if new_app.exists() {
            assert_eq!(version_of(&new_app).as_deref(), Some("0.2.0"), "{what}: the download was damaged");
        }
    }
}

/// A download unpacked on another volume than the copy it replaces. With two renames, the second
/// crossed devices and failed after the first had moved the running copy aside — the one point
/// in that swap where Applications was empty — and the copy had to be put back. With the atomic
/// exchange, the exchange itself is what crosses devices (`EXDEV`), so it is refused before
/// anything moves, and Applications is never empty.
#[test]
#[ignore = "needs a second filesystem: DIBS_CHAOS_TINY (scripts/chaos.sh sets it on the EC2 builder)"]
fn a_download_on_another_volume_is_refused_before_the_running_copy_moves() {
    let Some(tiny) = chaos::tiny_dir("updates") else { return };
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("Applications/Dibs.app");
    let previous = root.path().join("support/previous-version.noindex/x/Dibs.app");
    let new_app = tiny.join("Dibs.app");
    bundle(&target, "0.1.9");
    bundle(&new_app, "0.2.0");

    let err = swap_in(&new_app, &target, &previous).expect_err("a rename across devices succeeded");

    assert!(err.contains("nothing was changed"), "{err}");
    assert_eq!(version_of(&target).as_deref(), Some("0.1.9"));
    assert_eq!(version_of(&new_app).as_deref(), Some("0.2.0"));
    let _ = std::fs::remove_dir_all(&tiny);
}

/// The ordinary swap, for contrast: the new copy is where the old one was, and the old one is
/// kept whole as the handover's fallback.
#[test]
fn a_swap_that_succeeds_keeps_the_previous_copy_whole() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("Applications/Dibs.app");
    let new_app = root.path().join("scratch/Dibs.app");
    let previous = root.path().join("support/previous-version.noindex/x/Dibs.app");
    bundle(&target, "0.1.9");
    bundle(&new_app, "0.2.0");

    swap_in(&new_app, &target, &previous).unwrap();

    assert_eq!(version_of(&target).as_deref(), Some("0.2.0"));
    assert_eq!(version_of(&previous).as_deref(), Some("0.1.9"));
    assert!(previous.join("Contents/MacOS/Dibs").is_file());
}
