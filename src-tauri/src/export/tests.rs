use super::*;
use crate::contracts::ClipSource;
use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};
use std::time::Duration;

struct World {
    store: Store,
    data: tempfile::TempDir,
    parent: tempfile::TempDir,
}

const NOW: u64 = 1_793_000_000; // 2026-10-26T…Z

impl World {
    fn new() -> Self {
        Self {
            store: Store::open_in_memory().unwrap(),
            data: tempfile::tempdir().unwrap(),
            parent: tempfile::tempdir().unwrap(),
        }
    }

    fn clip(&self, kind: ClipKind, preview: &str, flavors: Vec<NewFlavor>, at: &str) -> String {
        let id = clips::new_id();
        clips::insert(
            &self.store,
            &NewClip {
                id: id.clone(),
                kind,
                hash: format!("{id}-hash"),
                preview_text: preview.into(),
                source: ClipSource { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()) },
                meta: json!({}),
                flavors,
                copied_at: at.into(),
            },
        )
        .unwrap();
        id
    }

    fn text(&self, text: &str) -> String {
        self.clip(
            ClipKind::Text,
            text,
            vec![NewFlavor { uti: "public.utf8-plain-text".into(), bytes: FlavorBytes::Inline(text.as_bytes().to_vec()) }],
            "2026-10-25T09:30:00Z",
        )
    }

    fn run(&self) -> Result<ExportReport, ExportError> {
        self.run_with(&mut |after, limit| transfer::export_page(&self.store, after, limit), None)
    }

    fn run_with(
        &self,
        pages: &mut Pages<'_>,
        fail_after: Option<u32>,
    ) -> Result<ExportReport, ExportError> {
        export_with(
            &self.store,
            self.data.path(),
            self.parent.path(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(NOW),
            &jiff::tz::TimeZone::UTC,
            &mut |_| {},
            &AtomicBool::new(false),
            pages,
            fail_after,
        )
    }
}

/// Every file under `dir`, as (path relative to it, bytes).
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(dir).into_iter().flatten() {
        if entry.file_type().is_file() {
            let rel = entry.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned();
            out.push((rel, std::fs::read(entry.path()).unwrap()));
        }
    }
    out.sort();
    out
}

fn index(report: &ExportReport) -> Value {
    serde_json::from_slice(&std::fs::read(Path::new(&report.folder).join("index.json")).unwrap()).unwrap()
}

#[test]
fn every_live_clip_is_written_once_and_listed_in_the_index() {
    let w = World::new();
    w.text("invoice number 42");
    w.text("second thing");

    let report = w.run().unwrap();

    assert_eq!(report.clips, 2);
    assert!(report.folder.ends_with("Dibs export 2026-10-26 07.33"), "{}", report.folder);
    let written = files(Path::new(&report.folder));
    let texts: Vec<&(String, Vec<u8>)> = written.iter().filter(|(p, _)| p.starts_with("clips/2026-10/")).collect();
    assert_eq!(texts.len(), 2);
    assert!(texts.iter().any(|(p, b)| p.ends_with("2026-10-25 09.30 invoice number 42.txt") && b == b"invoice number 42"));
    let index = index(&report);
    assert_eq!(index["format"], "dibs-export");
    assert_eq!(index["version"], 1);
    let listed = index["clips"].as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0]["app"], "Safari");
    assert_eq!(listed[0]["copies"], 1);
    assert!(listed.iter().all(|c| c.get("preview").is_none() && c.get("text").is_none()), "the index carries no content");
    assert!(written.iter().any(|(p, _)| p == "README.txt"));
}

#[test]
fn a_hidden_clip_is_counted_and_its_text_is_in_no_exported_file() {
    // DIBS-111: hiding a clip is the user saying its text must stop being shown. An export is a
    // folder anyone with the Mac can open, and a sync service may upload.
    let w = World::new();
    w.text("visible words");
    let hidden = w.text("passport 987654321");
    clips::set_secret(&w.store, &hidden, true).unwrap();

    let report = w.run().unwrap();

    assert_eq!(report.hidden_clips, 1);
    assert_eq!(report.clips, 1);
    for (path, bytes) in files(Path::new(&report.folder)) {
        assert!(!String::from_utf8_lossy(&bytes).contains("987654321"), "the hidden clip's text is in {path}");
        assert!(!path.contains("passport"), "the hidden clip's text names {path}");
    }
}

#[test]
fn a_clip_whose_metadata_cannot_be_read_is_left_out_as_hidden() {
    // Review I1: `row_to_clip` reads damaged `meta_json` as `{}`, so `is_secret` said "shown" of a
    // clip the user may have hidden. "I cannot tell" must not resolve to "publish it"
    // (`clips::may_index_contents`).
    let w = World::new();
    w.text("visible words");
    let damaged = w.text("passport 987654321");
    clips::set_secret(&w.store, &damaged, true).unwrap();
    w.store.conn().execute("UPDATE clips SET meta_json = '{not json' WHERE id = ?1", [&damaged]).unwrap();

    let report = w.run().unwrap();

    assert_eq!(report.hidden_clips, 1);
    assert_eq!(report.clips, 1);
    for (path, bytes) in files(Path::new(&report.folder)) {
        assert!(!String::from_utf8_lossy(&bytes).contains("987654321"), "the damaged hidden clip is in {path}");
        assert!(!path.contains("passport"), "the damaged hidden clip names {path}");
    }
}

#[test]
fn a_clip_hidden_after_its_page_was_read_is_left_out_as_hidden() {
    // Finding F3-6: the page's check is up to 500 clips old by the time a clip is written, and ⌥S
    // on a password in the list while the export ran wrote it to a file named by its first words.
    let w = World::new();
    w.text("visible words");
    let hidden_since = w.text("passport 987654321");

    let report = w
        .run_with(
            &mut |after, limit| {
                let page = transfer::export_page(&w.store, after, limit);
                // The page as read says "shown"; the user hides it before it is written.
                if after.is_none() {
                    clips::set_secret(&w.store, &hidden_since, true).unwrap();
                }
                page
            },
            None,
        )
        .unwrap();

    assert_eq!(report.hidden_clips, 1, "{report:?}");
    assert_eq!(report.clips, 1, "{report:?}");
    for (path, bytes) in files(Path::new(&report.folder)) {
        assert!(!String::from_utf8_lossy(&bytes).contains("987654321"), "the clip hidden since is in {path}");
        assert!(!path.contains("passport"), "the clip hidden since names {path}");
    }
    assert_eq!(index(&report)["clips"].as_array().unwrap().len(), 1);
}

#[test]
fn a_hidden_snippet_is_counted_and_never_written() {
    let w = World::new();
    snippets::create(&w.store, "sig", "Best wishes").unwrap();
    let pin = snippets::create(&w.store, "pin", "4821-secret").unwrap();
    snippets::set_secret(&w.store, &pin.id, true).unwrap();

    let report = w.run().unwrap();

    assert_eq!(report.snippets, 1);
    assert_eq!(report.hidden_snippets, 1);
    let written = files(Path::new(&report.folder));
    assert!(written.iter().any(|(p, b)| p == "snippets/sig.txt" && b == b"Best wishes"));
    for (path, bytes) in &written {
        assert!(!String::from_utf8_lossy(bytes).contains("4821-secret"), "the hidden snippet is in {path}");
    }
}

#[test]
fn a_clip_in_the_delete_window_is_not_exported() {
    let w = World::new();
    w.text("kept");
    let gone = w.text("deleted words");
    clips::delete(&w.store, &gone).unwrap();

    let report = w.run().unwrap();

    assert_eq!(report.clips, 1);
    for (_, bytes) in files(Path::new(&report.folder)) {
        assert!(!String::from_utf8_lossy(&bytes).contains("deleted words"));
    }
}

#[test]
fn an_image_clip_is_written_as_its_picture() {
    let w = World::new();
    let png = b"\x89PNG\r\n\x1a\n not really a picture".to_vec();
    // One inline, one in a file, as the history stores them by size.
    let big = vec![7u8; (crate::contracts::INLINE_BLOB_MAX_BYTES + 10) as usize];
    let blob_dir = clips::blob_root(w.data.path());
    std::fs::create_dir_all(&blob_dir).unwrap();
    let blob = blob_dir.join("big.png");
    std::fs::write(&blob, &big).unwrap();
    w.clip(
        ClipKind::Image,
        "PNG image 4×4",
        vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(png.clone()) }],
        "2026-10-25T09:30:00Z",
    );
    w.clip(
        ClipKind::Image,
        "PNG image 8×8",
        vec![NewFlavor {
            uti: "public.png".into(),
            bytes: FlavorBytes::OnDisk { path: blob.clone(), byte_size: big.len() as u64 },
        }],
        "2026-10-24T09:30:00Z",
    );

    let report = w.run().unwrap();

    let written = files(Path::new(&report.folder));
    let pngs: Vec<&Vec<u8>> = written.iter().filter(|(p, _)| p.ends_with(".png")).map(|(_, b)| b).collect();
    assert_eq!(pngs.len(), 2);
    assert!(pngs.contains(&&png));
    assert!(pngs.contains(&&big), "the picture in a file was not copied");
    assert_eq!(report.clips, 2);
}

#[cfg(unix)]
#[test]
fn a_fifo_in_the_blob_folder_is_refused_without_waiting_for_a_writer() {
    use std::os::unix::ffi::OsStrExt;
    let w = World::new();
    let blobs = clips::blob_root(w.data.path());
    std::fs::create_dir_all(&blobs).unwrap();
    let fifo = blobs.join("pipe.png");
    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
    w.clip(
        ClipKind::Image,
        "PNG image",
        vec![NewFlavor {
            uti: "public.png".into(),
            bytes: FlavorBytes::OnDisk { path: fifo, byte_size: 1 },
        }],
        "2026-10-25T09:30:00Z",
    );

    let report = w.run().unwrap();

    assert_eq!(report.unreadable, 1);
    assert_eq!(report.clips, 0);
}

#[test]
fn a_blob_outside_the_history_folder_is_never_copied() {
    // A row naming `/etc/master.passwd`, or anything outside the history, is not followed.
    let w = World::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("x.png");
    std::fs::write(&outside, b"not the history's").unwrap();
    w.clip(
        ClipKind::Image,
        "PNG image",
        vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::OnDisk { path: outside, byte_size: 17 } }],
        "2026-10-25T09:30:00Z",
    );

    let report = w.run().unwrap();

    assert_eq!(report.unreadable, 1);
    assert!(files(Path::new(&report.folder)).iter().all(|(_, b)| b != b"not the history's"));
}

#[test]
fn a_file_clip_lists_its_paths() {
    let w = World::new();
    let id = clips::new_id();
    clips::insert(
        &w.store,
        &NewClip {
            id,
            kind: ClipKind::File,
            hash: "files".into(),
            preview_text: "One.pdf".into(),
            source: ClipSource { bundle_id: None, app_name: None },
            meta: json!({"filePaths": ["/Users/someone/One.pdf", "/Users/someone/Two.txt"]}),
            flavors: vec![NewFlavor { uti: "public.file-url".into(), bytes: FlavorBytes::Inline(b"file:///Users/someone/One.pdf".to_vec()) }],
            copied_at: "2026-10-25T09:30:00Z".into(),
        },
    )
    .unwrap();

    let report = w.run().unwrap();

    let written = files(Path::new(&report.folder));
    let list = written.iter().find(|(p, _)| p.ends_with(".txt") && p.starts_with("clips/")).unwrap();
    assert_eq!(list.1, b"/Users/someone/One.pdf\n/Users/someone/Two.txt");
}

#[test]
fn notes_are_written_as_markdown_under_their_titles() {
    let w = World::new();
    let a = notes::create_with(&w.store, "Shopping", "- eggs\n- milk").unwrap();
    notes::create_with(&w.store, "shopping", "- bread").unwrap();
    notes::create_with(&w.store, "a/b: c", "odd title").unwrap();
    let _ = a;

    let report = w.run().unwrap();

    assert_eq!(report.notes, 3);
    let written = files(Path::new(&report.folder));
    let notes: Vec<&String> = written.iter().map(|(p, _)| p).filter(|p| p.starts_with("notes/")).collect();
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert!(notes.iter().any(|p| p.as_str() == "notes/a-b- c.md"));
    assert!(written.iter().any(|(p, b)| p.starts_with("notes/") && b == b"- eggs\n- milk"));
}

#[cfg(unix)]
#[test]
fn replacing_the_export_folder_with_a_link_writes_nothing_outside_it() {
    let w = World::new();
    w.text("must stay in the export");
    let outside = tempfile::tempdir().unwrap();
    let mut swapped = false;

    let result = w.run_with(
        &mut |after, limit| {
            if !swapped {
                let root = std::fs::read_dir(w.parent.path())
                    .unwrap()
                    .flatten()
                    .find(|entry| entry.file_type().unwrap().is_dir())
                    .unwrap()
                    .path();
                let detached = w.parent.path().join("detached-export");
                std::fs::rename(&root, &detached).unwrap();
                std::os::unix::fs::symlink(outside.path(), &root).unwrap();
                swapped = true;
            }
            transfer::export_page(&w.store, after, limit)
        },
        None,
    );

    assert!(result.is_err() || result.as_ref().is_ok_and(|report| report.failed.is_some()));
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        0,
        "the export followed its replaced root into another folder"
    );
}

#[cfg(unix)]
#[test]
fn an_export_succeeds_in_a_write_only_drop_box() {
    // A Drop Box grants write and search but not directory reads. Creating a private child needs
    // no parent listing, and every content write can anchor that child afterward.
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    w.text("kept in the drop box");
    std::fs::set_permissions(w.parent.path(), std::fs::Permissions::from_mode(0o333)).unwrap();

    let result = w.run();

    std::fs::set_permissions(w.parent.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let report = result.expect("write and search permission are enough to export");
    assert_eq!(report.clips, 1);
    assert!(Path::new(&report.folder).join("index.json").is_file());
}

#[cfg(unix)]
#[test]
fn an_exported_history_is_not_readable_by_group_or_everyone() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    w.text("private history");

    let report = w.run().unwrap();

    let root_mode = std::fs::metadata(&report.folder).unwrap().permissions().mode() & 0o777;
    let index_mode = std::fs::metadata(Path::new(&report.folder).join("index.json")).unwrap().permissions().mode() & 0o777;
    assert_eq!(root_mode & 0o077, 0, "another account can enter the history folder");
    assert_eq!(index_mode & 0o077, 0, "another account can read the export index");
}

#[cfg(unix)]
#[test]
fn an_export_never_adopts_a_directory_swapped_in_after_mkdir() {
    // A shared-folder writer can move the just-created child aside before Dibs opens it. The
    // pre-populated replacement must not become authority for clipboard, note, or snippet files.
    let parent = tempfile::tempdir().unwrap();
    let actor = parent.path().join("actor-directory");
    let detached = parent.path().join("detached-export");
    std::fs::create_dir(&actor).unwrap();
    std::fs::write(actor.join("owned-by-other-writer"), b"keep").unwrap();
    let anchor = Anchor::open(parent.path()).unwrap();
    let mut swap = |created: &Path| {
        std::fs::rename(created, &detached).unwrap();
        std::fs::rename(&actor, created).unwrap();
    };

    let result = make_folder_beneath_with(&anchor, "Dibs export race", &mut swap);

    assert!(result.is_err(), "the replacement directory became export authority");
    assert_eq!(std::fs::read(parent.path().join("Dibs export race/owned-by-other-writer")).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn an_export_rejects_and_removes_an_empty_directory_swapped_in_after_mkdir() {
    // Review r7 #3: owner and emptiness do not prove this is the directory `mkdirat` created.
    // Identity must reject an empty replacement, and refusal must not leave that empty name behind.
    let parent = tempfile::tempdir().unwrap();
    let actor = parent.path().join("actor-directory");
    let detached = parent.path().join("detached-export");
    std::fs::create_dir(&actor).unwrap();
    let anchor = Anchor::open(parent.path()).unwrap();
    let mut swap = |created: &Path| {
        std::fs::rename(created, &detached).unwrap();
        std::fs::rename(&actor, created).unwrap();
    };

    let result = make_folder_beneath_with(&anchor, "Dibs export empty race", &mut swap);

    assert!(result.is_err(), "the empty replacement directory became export authority");
    assert!(!parent.path().join("Dibs export empty race").exists(), "the refused empty folder was left behind");
    assert!(detached.is_dir(), "cleanup touched the directory Dibs originally created after it moved");
}

#[test]
fn an_export_never_overwrites_a_folder_already_there() {
    let w = World::new();
    w.text("x");
    let first = w.run().unwrap();
    std::fs::write(Path::new(&first.folder).join("mine.txt"), b"the user's own file").unwrap();

    let second = w.run().unwrap();

    assert_eq!(second.folder, format!("{} 2", first.folder));
    assert_eq!(std::fs::read(Path::new(&first.folder).join("mine.txt")).unwrap(), b"the user's own file");
}

#[test]
fn a_failed_export_leaves_nothing_behind() {
    let w = World::new();
    for i in 0..10 {
        w.text(&format!("clip {i}"));
    }

    let failed = w.run_with(&mut |after, limit| transfer::export_page(&w.store, after, limit), Some(3));

    assert_eq!(failed.err().map(|e| e.kind()), Some("writeFailed"));
    assert_eq!(std::fs::read_dir(w.parent.path()).unwrap().count(), 0, "a half-written export was left");
}

/// Makes `dir` read-only, and back: a folder made inside it can no longer be removed from it, as one
/// on a stick pulled mid-export cannot. Unix permissions, so not as root (which `cargo test` is not).
#[cfg(unix)]
fn lock(dir: &Path, locked: bool) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(if locked { 0o555 } else { 0o755 })).unwrap();
}

#[cfg(unix)]
#[test]
fn a_failed_export_whose_folder_cannot_be_removed_says_where_it_is() {
    // Finding F3-9: the row said "Nothing was left behind" of a partial folder still on the stick.
    let w = World::new();
    for i in 0..10 {
        w.text(&format!("clip {i}"));
    }

    let report = w.run_with(
        &mut |after, limit| {
            lock(w.parent.path(), true);
            transfer::export_page(&w.store, after, limit)
        },
        Some(3),
    );
    lock(w.parent.path(), false);

    let report = report.expect("a failure that left its folder is said in the report, with the folder");
    assert_eq!(report.failed.as_deref(), Some("writeFailed"));
    assert!(Path::new(&report.folder).is_dir(), "the folder named is not there: {}", report.folder);
    assert_eq!(Path::new(&report.folder).parent(), Some(w.parent.path()));
}

#[cfg(unix)]
#[test]
fn a_stopped_export_whose_folder_cannot_be_removed_says_where_it_is() {
    let w = World::new();
    w.text("x");
    let cancel = AtomicBool::new(false);

    let report = export_with(
        &w.store,
        w.data.path(),
        w.parent.path(),
        SystemTime::UNIX_EPOCH + Duration::from_secs(NOW),
        &jiff::tz::TimeZone::UTC,
        &mut |_| {},
        &cancel,
        &mut |after, limit| {
            lock(w.parent.path(), true);
            cancel.store(true, Ordering::SeqCst);
            transfer::export_page(&w.store, after, limit)
        },
        None,
    );
    lock(w.parent.path(), false);

    let report = report.unwrap();
    assert!(report.cancelled);
    assert_eq!(report.failed, None);
    assert!(Path::new(&report.folder).is_dir(), "the folder named is not there: {:?}", report.folder);
}

#[test]
fn a_stopped_export_leaves_nothing_behind_and_says_so() {
    let w = World::new();
    w.text("x");
    let cancel = AtomicBool::new(true);

    let report = export_with(
        &w.store,
        w.data.path(),
        w.parent.path(),
        SystemTime::UNIX_EPOCH + Duration::from_secs(NOW),
        &jiff::tz::TimeZone::UTC,
        &mut |_| {},
        &cancel,
        &mut |after, limit| transfer::export_page(&w.store, after, limit),
        None,
    )
    .unwrap();

    assert!(report.cancelled);
    assert!(report.folder.is_empty());
    assert_eq!(report.failed, None);
    assert_eq!(std::fs::read_dir(w.parent.path()).unwrap().count(), 0);
}

#[test]
fn an_export_of_five_thousand_clips_reads_them_a_page_at_a_time() {
    // Bug class 8: a million-clip history read whole is the whole history in memory at once.
    let w = World::new();
    for i in 0..5_000 {
        w.text(&format!("clip {i}"));
    }
    let mut calls = 0;

    let report = w
        .run_with(
            &mut |after, limit| {
                calls += 1;
                assert_eq!(limit, PAGE);
                transfer::export_page(&w.store, after, limit)
            },
            None,
        )
        .unwrap();

    assert_eq!(calls, 5_000 / PAGE + 1, "a page per {PAGE}, and one to find the end");
    assert_eq!(report.clips + report.unreadable, 5_000);
}
