//! Reading a file's contents for a verb — Copy contents, SHA-256, Ask about it — and the rule
//! that governs every such read: **a placeholder is never read without the user's OK.**
//!
//! A file in OneDrive or iCloud whose bytes are not on this Mac (`SF_DATALESS`) is downloaded by
//! the first read of it. So each read here takes a [`Download`]: `Refuse` (the default, what
//! every verb starts with) answers [`ReadError::NotHere`], which the panel turns into "it is in
//! OneDrive, not on this Mac — download it?", and only the user's yes comes back as `Allow`.
//!
//! Only regular files are read, through [`super::disk::checked_regular`] and
//! [`super::disk::open_checked_regular`] (no FIFO, no device, never a blocking `open`), and never
//! more than the caller's limit.

use std::io::Read;
use std::path::Path;

/// Whether a read may download a placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Download {
    #[default]
    Refuse,
    /// The user said yes to downloading this file.
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// Its bytes are in the cloud. `cloud` names it, for the question the panel asks.
    #[error("{}", not_here(.cloud))]
    NotHere { cloud: Option<String> },
    #[error("That is not a file.")]
    NotAFile,
    #[error("That file is not text.")]
    NotText,
    #[error("That file changed while Dibs was reading it. Try again.")]
    ChangedWhileReading,
    #[error("That file could not be read: {0}")]
    Io(String),
}

fn not_here(cloud: &Option<String>) -> String {
    match cloud {
        Some(cloud) => format!("That file is in {cloud} and not on this Mac — reading it downloads it."),
        None => "That file is not on this Mac — reading it downloads it.".to_owned(),
    }
}

/// What was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    /// Less than the whole file.
    pub truncated: bool,
}

/// Open `path` to read, under the placeholder rule: a regular file, and not a placeholder unless
/// `download` allows it.
pub fn open(path: &Path, home: &Path, download: Download) -> Result<std::fs::File, ReadError> {
    open_with(path, home, download, || {}, crate::vault::scan::is_dataless)
}

fn open_with(
    path: &Path,
    home: &Path,
    download: Download,
    before_open: impl FnOnce(),
    is_dataless: impl Fn(&std::fs::Metadata) -> bool,
) -> Result<std::fs::File, ReadError> {
    open_with_facts(path, home, download, before_open, is_dataless).map(|(file, _)| file)
}

fn open_with_facts(
    path: &Path,
    home: &Path,
    download: Download,
    before_open: impl FnOnce(),
    is_dataless: impl Fn(&std::fs::Metadata) -> bool,
) -> Result<(std::fs::File, crate::fs_anchor::Facts), ReadError> {
    let canonical = super::disk::canonicalize(path).map_err(|e| ReadError::Io(e.to_string()))?;
    let meta = super::disk::metadata(&canonical).map_err(|e| ReadError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    if is_dataless(&meta) && download == Download::Refuse {
        return Err(ReadError::NotHere { cloud: super::cloud::cloud_of(path, home).map(|c| c.friendly()) });
    }
    let checked = super::disk::checked_regular(canonical, &meta)
        .map_err(|e| ReadError::Io(e.to_string()))?;
    before_open();
    let file = super::disk::open_checked_regular(&checked)
        .map_err(|e| ReadError::Io(e.to_string()))?;
    // The path can be replaced after its metadata check. Judge the descriptor actually opened,
    // before its first read; otherwise a raced-in File Provider placeholder downloads despite the
    // default refusal.
    let opened = file.metadata().map_err(|e| ReadError::Io(e.kind().to_string()))?;
    if is_dataless(&opened) && download == Download::Refuse {
        return Err(ReadError::NotHere { cloud: super::cloud::cloud_of(path, home).map(|c| c.friendly()) });
    }
    Ok((file, crate::fs_anchor::Facts::from_metadata(&opened)))
}

/// Run one reader against a stable descriptor version. The callback is a test seam placed after
/// bytes are consumed and before the second `fstat`; production passes a no-op.
fn stable_with<T>(
    path: &Path,
    home: &Path,
    download: Download,
    mut read: impl FnMut(&mut std::fs::File) -> Result<T, ReadError>,
    mut after_read: impl FnMut(),
) -> Result<T, ReadError> {
    for attempt in 0..crate::fs_anchor::STABLE_READ_ATTEMPTS {
        let (mut file, before) = open_with_facts(
            path,
            home,
            download,
            || {},
            crate::vault::scan::is_dataless,
        )?;
        let value = read(&mut file)?;
        after_read();
        let after = file
            .metadata()
            .map(|metadata| crate::fs_anchor::Facts::from_metadata(&metadata))
            .map_err(|error| ReadError::Io(error.kind().to_string()))?;
        if crate::fs_anchor::same_file_version(before, after) {
            return Ok(value);
        }
        if attempt + 1 == crate::fs_anchor::STABLE_READ_ATTEMPTS {
            return Err(ReadError::ChangedWhileReading);
        }
    }
    unreachable!("the stable-read loop always returns")
}

/// At most `max_bytes` of `path`, as UTF-8 text. A file with a NUL in what was read is not
/// text; a cut that splits a character ends before it.
pub fn text(path: &Path, home: &Path, max_bytes: usize, download: Download) -> Result<Text, ReadError> {
    text_with(path, home, max_bytes, download, || {})
}

fn text_with(
    path: &Path,
    home: &Path,
    max_bytes: usize,
    download: Download,
    after_read: impl FnMut(),
) -> Result<Text, ReadError> {
    let mut bytes = stable_with(
        path,
        home,
        download,
        |file| {
            let mut bytes = Vec::new();
            file.take(max_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| ReadError::Io(error.kind().to_string()))?;
            Ok(bytes)
        },
        after_read,
    )?;
    let truncated = bytes.len() > max_bytes;
    bytes.truncate(max_bytes);
    if bytes.contains(&0) {
        return Err(ReadError::NotText);
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let valid = error.utf8_error().valid_up_to();
            // Only a character cut short at the end is forgiven; bad bytes inside are not text.
            if error.utf8_error().error_len().is_some() {
                return Err(ReadError::NotText);
            }
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).map_err(|_| ReadError::NotText)?
        }
    };
    Ok(Text { text, truncated })
}

/// The SHA-256 of the whole of `path`, streamed, as lower-case hex.
pub fn sha256(path: &Path, home: &Path, download: Download) -> Result<String, ReadError> {
    sha256_with(path, home, download, || {})
}

fn sha256_with(
    path: &Path,
    home: &Path,
    download: Download,
    after_read: impl FnMut(),
) -> Result<String, ReadError> {
    use sha2::{Digest, Sha256};
    stable_with(
        path,
        home,
        download,
        |file| {
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = file.read(&mut buf).map_err(|error| ReadError::Io(error.kind().to_string()))?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        },
        after_read,
    )
}

/// The bytes of a small file (an image for text recognition), at most `max_bytes`; `None` past it.
pub fn bytes(path: &Path, home: &Path, max_bytes: u64, download: Download) -> Result<Option<Vec<u8>>, ReadError> {
    bytes_with(path, home, max_bytes, download, || {})
}

fn bytes_with(
    path: &Path,
    home: &Path,
    max_bytes: u64,
    download: Download,
    after_read: impl FnMut(),
) -> Result<Option<Vec<u8>>, ReadError> {
    stable_with(
        path,
        home,
        download,
        |file| {
            let mut out = Vec::new();
            file.take(max_bytes + 1)
                .read_to_end(&mut out)
                .map_err(|error| ReadError::Io(error.kind().to_string()))?;
            Ok((out.len() as u64 <= max_bytes).then_some(out))
        },
        after_read,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_read_up_to_its_limit_and_a_split_character_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "café au lait").unwrap();
        let got = text(&file, dir.path(), 4, Download::Refuse).unwrap();
        // `caf` and half of `é`: the half is dropped.
        assert_eq!(got, Text { text: "caf".into(), truncated: true });
        assert_eq!(text(&file, dir.path(), 100, Download::Refuse).unwrap().text, "café au lait");
    }

    #[test]
    fn a_binary_or_a_folder_is_not_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), [0x89, b'P', b'N', b'G', 0, 1]).unwrap();
        std::fs::write(dir.path().join("b.bin"), [b'a', 0xFF, b'b']).unwrap();
        assert_eq!(text(&dir.path().join("a.bin"), dir.path(), 100, Download::Refuse), Err(ReadError::NotText));
        assert_eq!(text(&dir.path().join("b.bin"), dir.path(), 100, Download::Refuse), Err(ReadError::NotText));
        assert_eq!(text(dir.path(), dir.path(), 100, Download::Refuse), Err(ReadError::NotAFile));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_read_follows_a_symlink_that_was_part_of_the_checked_path() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        let linked = dir.path().join("linked.txt");
        std::fs::write(&outside, "outside bytes").unwrap();
        std::os::unix::fs::symlink(&outside, &linked).unwrap();

        assert_eq!(text(&linked, dir.path(), 100, Download::Refuse).unwrap().text, "outside bytes");
        assert_eq!(bytes(&linked, dir.path(), 100, Download::Refuse).unwrap(), Some(b"outside bytes".to_vec()));
        assert_eq!(
            sha256(&linked, dir.path(), Download::Refuse).unwrap(),
            sha256(&outside, dir.path(), Download::Refuse).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_becomes_a_placeholder_after_path_metadata_is_refused_before_read() {
        // Linux has no SF_DATALESS, so the injected predicate changes its answer between the path
        // metadata and descriptor metadata. The inode stays the same: this reaches the post-open
        // dataless check instead of passing on an earlier identity refusal.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        std::fs::write(&path, "cloud bytes").unwrap();
        let observations = std::cell::Cell::new(0);

        let result = open_with(
            &path,
            dir.path(),
            Download::Refuse,
            || {},
            |_| {
                let seen = observations.get();
                observations.set(seen + 1);
                seen == 1
            },
        );

        assert_eq!(observations.get(), 2, "the opened descriptor was not checked again");
        assert!(
            matches!(result, Err(ReadError::NotHere { .. })),
            "a placeholder discovered on the opened descriptor must be refused: {result:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_swapped_in_after_metadata_is_refused_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        std::fs::write(&path, "checked").unwrap();
        let swap = || {
            std::fs::remove_file(&path).unwrap();
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        };

        let result = open_with(&path, dir.path(), Download::Refuse, swap, |_| false);

        assert!(
            matches!(&result, Err(ReadError::Io(message)) if message.contains("not a regular file") || message.contains("changed after Dibs checked")),
            "a raced FIFO must be refused by the nonblocking descriptor open: {result:?}"
        );
    }

    #[test]
    fn the_descriptor_is_checked_for_a_placeholder_again_before_the_first_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        std::fs::write(&path, "bytes still local").unwrap();
        let calls = std::cell::Cell::new(0);

        let result = open_with(&path, dir.path(), Download::Refuse, || {}, |_| {
            calls.set(calls.get() + 1);
            calls.get() == 2
        });

        assert!(matches!(result, Err(ReadError::NotHere { .. })));
        assert_eq!(calls.get(), 2, "both check-time and use-time metadata were judged");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_read_never_follows_a_parent_replaced_after_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("folder");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let path = parent.join("document.txt");
        std::fs::write(&path, "inside").unwrap();
        std::fs::write(outside.join("document.txt"), "outside").unwrap();
        let swap = || {
            std::fs::rename(&parent, dir.path().join("folder-old")).unwrap();
            std::os::unix::fs::symlink(&outside, &parent).unwrap();
        };

        let result = open_with(&path, dir.path(), Download::Refuse, swap, |_| false);

        assert!(
            matches!(&result, Err(ReadError::Io(message)) if message.contains("changed to a link or a file")),
            "the refusal must explain that the checked path changed: {result:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_replaced_after_metadata_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        let replacement = dir.path().join("replacement.txt");
        std::fs::write(&path, "checked").unwrap();
        std::fs::write(&replacement, "replacement").unwrap();
        let swap = || std::fs::rename(&replacement, &path).unwrap();

        let result = open_with(&path, dir.path(), Download::Refuse, swap, |_| false);

        assert!(
            matches!(&result, Err(ReadError::Io(message)) if message.contains("changed after Dibs checked")),
            "the replacement must not be read: {result:?}"
        );
    }

    #[test]
    fn text_sha256_and_bytes_retry_once_then_report_a_file_that_keeps_changing() {
        // Review 16: every user-selected reader must reject bytes assembled across an editor's
        // in-place save. Rewriting after each read deterministically overlaps both attempts.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changing.txt");
        let rewrite = |round: &std::cell::Cell<u8>| {
            let next = round.get() + 1;
            round.set(next);
            std::fs::write(&path, if next == 1 { b"BBBB2222" } else { b"CCCC3333" }).unwrap();
        };

        for reader in ["text", "sha256", "bytes"] {
            std::fs::write(&path, b"AAAA1111").unwrap();
            let rounds = std::cell::Cell::new(0);
            let result = match reader {
                "text" => text_with(&path, dir.path(), 64, Download::Refuse, || rewrite(&rounds)).map(|_| ()),
                "sha256" => sha256_with(&path, dir.path(), Download::Refuse, || rewrite(&rounds)).map(|_| ()),
                "bytes" => bytes_with(&path, dir.path(), 64, Download::Refuse, || rewrite(&rounds)).map(|_| ()),
                _ => unreachable!(),
            };
            assert_eq!(result, Err(ReadError::ChangedWhileReading), "{reader}");
            assert_eq!(rounds.get(), 2, "{reader} did not retry exactly once");
        }
    }

    #[test]
    fn one_overlapping_save_retries_and_returns_the_stable_version() {
        // One ordinary editor save should not turn a safe reader into a refusal. The second
        // attempt returns only the complete post-save version.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changing.txt");
        std::fs::write(&path, b"AAAA1111").unwrap();
        let rounds = std::cell::Cell::new(0);

        let read = text_with(&path, dir.path(), 64, Download::Refuse, || {
            let round = rounds.get();
            rounds.set(round + 1);
            if round == 0 {
                std::fs::write(&path, b"BBBB2222").unwrap();
            }
        })
        .unwrap();

        assert_eq!(read.text, "BBBB2222");
        assert_eq!(rounds.get(), 2, "one overlap gets one retry and no third read");
    }

    #[test]
    fn the_sha256_is_of_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("abc");
        std::fs::write(&file, "abc").unwrap();
        assert_eq!(sha256(&file, dir.path(), Download::Refuse).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// A real OneDrive or iCloud placeholder, on the Mac that has one: listing its folder judges it
    /// without reading it, every verb's read refuses it, and afterwards it is **still** a
    /// placeholder — nothing was downloaded. `#[ignore]`d: it needs a cloud folder with a file in
    /// it whose bytes are not on this Mac (`cargo test -- --ignored a_real_cloud_placeholder`).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs ~/Library/CloudStorage with a file that is not on this Mac"]
    fn a_real_cloud_placeholder_is_listed_and_refused_without_being_downloaded() {
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let mut found = None;
        let roots = crate::files::cloud::roots(&home);
        'search: for root in &roots {
            for entry in walkdir::WalkDir::new(&root.root).max_depth(3).follow_links(false).into_iter().flatten().take(5_000) {
                let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
                if meta.is_file() && crate::vault::scan::is_dataless(&meta) {
                    found = Some(entry.path().to_path_buf());
                    break 'search;
                }
            }
        }
        let Some(file) = found else {
            eprintln!("no placeholder in {} cloud folders; nothing to check", roots.len());
            return;
        };
        eprintln!("placeholder: {}", file.display());
        let parent = file.parent().unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        crate::files::disk::reset();
        let rows = crate::files::complete(parent, &name, &home, 12);
        assert!(rows.iter().any(|r| r.dataless == Some(true)), "{rows:?}");
        assert_eq!(crate::files::disk::counts().opens, 0, "the listing opened the placeholder");
        assert!(matches!(text(&file, &home, 1024, Download::Refuse), Err(ReadError::NotHere { .. })));
        assert!(matches!(sha256(&file, &home, Download::Refuse), Err(ReadError::NotHere { .. })));
        let after = std::fs::symlink_metadata(&file).unwrap();
        assert!(crate::vault::scan::is_dataless(&after), "the placeholder was downloaded");
    }

    /// A Finder alias made by macOS itself (`DIBS_ALIAS_PROBE`, made with `URL.writeBookmarkData`):
    /// told by its bytes or its flags, and ↵ only reveals it.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs DIBS_ALIAS_PROBE naming an alias file macOS made"]
    fn a_real_finder_alias_is_told_and_only_revealed() {
        let Some(alias) = std::env::var_os("DIBS_ALIAS_PROBE").map(std::path::PathBuf::from) else {
            eprintln!("DIBS_ALIAS_PROBE is unset; nothing to check");
            return;
        };
        assert!(crate::files::is_finder_alias(&alias), "{} is not told as an alias", alias.display());
        assert!(crate::files::runs_when_opened(&alias));
    }

    #[test]
    fn the_placeholder_message_names_the_cloud_and_never_the_path() {
        let e = ReadError::NotHere { cloud: Some("OneDrive (contoso.com)".into()) };
        assert_eq!(e.to_string(), "That file is in OneDrive (contoso.com) and not on this Mac — reading it downloads it.");
        assert!(!e.to_string().contains('/'));
    }
}
