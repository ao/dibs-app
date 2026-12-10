//! Writing into the vault, only on an explicit user action.
//!
//! Dibs deliberately supports only two changes to notes another application may have open:
//!
//! | Change | How | What it cannot do |
//! |---|---|---|
//! | **Append on a local volume** | one full-length `O_APPEND` write (retrying only `EINTR` before any bytes), `fsync` | overwrite a byte another writer already wrote; a short write is reported with its partial block left in place |
//! | **Create** | `O_CREAT | O_EXCL` | replace a file that appeared since Dibs looked; the open fails instead |
//!
//! SMB and NFS do not provide that local-volume `O_APPEND` guarantee: a client may write at its
//! cached EOF while another client has extended the note. Dibs says exactly what that means on
//! screen: “This vault is on a volume macOS does not mark as local. Some such filesystems,
//! including SMB and NFS, can place an append at a cached end while another computer saves. Dibs
//! does not lock notes. If more than one computer can edit this vault, use only one at a time.”
//!
//! Dibs does not rewrite the middle of a note. An editor may keep the old descriptor across any
//! pathname replacement, and POSIX has no compare-and-swap for file contents. A heading insert can
//! therefore delete a concurrent save however carefully names are exchanged. An Obsidian plugin
//! can add that capability later because the editor itself owns the change.
//!
//! Every open is descriptor-relative and `O_NOFOLLOW` through [`crate::fs_anchor`]. A sync tool may
//! replace a note after an append opens it; after writing, Dibs compares the held inode with the
//! pathname and appends again to the replacement unless that replacement already contains the
//! append.

use crate::fs_anchor::{Anchor, EntryKind, Facts, ReadError, ReadStamp};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("that path is not a note inside the vault")]
    OutsideVault,
    #[error("that note does not exist")]
    Missing,
    #[error("a note with that name already exists")]
    Exists,
    #[error("the note kept changing while Dibs was writing to it — nothing was written; try again")]
    KeptChanging,
    #[error(
        "the vault interrupted Dibs's note check {attempts} times — nothing was written; reconnect the drive or share, then try again"
    )]
    ValidationInterrupted { attempts: usize },
    #[error("the note is larger than Dibs reads in one piece (1 MiB)")]
    TooLarge,
    #[error("that note is in the cloud and is not downloaded on this Mac")]
    NotDownloaded,
    #[error("that note is not plain text Dibs can read")]
    NotText,
    #[error(
        "Dibs wrote the text to the file it opened, but the note was moved or deleted before Dibs could confirm its name; check the vault before trying again"
    )]
    AppendLocationChanged,
    #[error(
        "Dibs wrote the text to the file it opened, but could not confirm where it is now: {0}; check the note and any moved copy before trying again"
    )]
    AppendStatusUnknown(String),
    #[error(
        "the note was replaced after Dibs opened it. Dibs added the text to a copy of the old note that is no longer at that name, and left the non-text replacement unchanged; check that copy before trying again"
    )]
    ReplacedNotTextWithCopy,
    #[error(
        "the note was replaced after Dibs opened it. The text was not added to the note, and Dibs left the non-text replacement unchanged; make it UTF-8 plain text, then try again"
    )]
    ReplacedNotText,
    #[error(
        "Dibs created {rel}, but only part of the note may have been written: {why}; check that file before trying again"
    )]
    CreateIncomplete { rel: String, why: String },
    #[error("{0}")]
    Refused(String),
    #[error("could not write to the vault: {0}")]
    Io(#[from] io::Error),
}

pub type Result<T> = std::result::Result<T, WriteError>;

/// A note inside a vault, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    /// `/`-separated, from the root.
    pub rel: String,
    pub path: PathBuf,
    anchor: Anchor,
}

impl Target {
    /// Resolve a vault-relative path, refusing anything except a plain `.md` path beneath the
    /// selected vault with no link, dot folder, absolute component or `..` on the way.
    pub fn resolve(root: &Path, rel: &str) -> Result<Self> {
        let anchor = Anchor::open(root).map_err(Self::anchor_error)?;
        Self::from_anchor(anchor, rel)
    }

    /// Resolve beneath an already-selected root, preserving the identity that authorised this
    /// operation even if the root's pathname is replaced or remounted.
    pub(crate) fn resolve_anchored(anchor: &Anchor, rel: &str) -> Result<Self> {
        Self::from_anchor(anchor.clone(), rel)
    }

    /// Re-walk without re-resolving the selected root. A replacement at that pathname never becomes
    /// the authority merely because an append retries.
    fn refresh(&self) -> Result<Self> {
        Self::from_anchor(self.anchor.clone(), &self.rel)
    }

    fn from_anchor(anchor: Anchor, rel: &str) -> Result<Self> {
        let rel = rel.trim().trim_start_matches('/');
        if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || !super::scan::is_markdown(rel) {
            return Err(WriteError::OutsideVault);
        }
        let root = anchor.root().to_path_buf();
        let parts: Vec<&str> = rel.split('/').collect();
        for part in &parts {
            let mut components = Path::new(part).components();
            let normal = matches!((components.next(), components.next()), (Some(Component::Normal(_)), None));
            if !normal || part.starts_with('.') || part.trim().is_empty() {
                return Err(WriteError::OutsideVault);
            }
        }
        let mut walked = PathBuf::new();
        for (i, part) in parts.iter().enumerate() {
            walked.push(part);
            match anchor.inspect(&walked) {
                Ok(facts) if i + 1 < parts.len() && facts.kind != EntryKind::Directory => {
                    return Err(WriteError::OutsideVault);
                }
                Ok(facts) if i + 1 == parts.len() && facts.kind != EntryKind::Regular => {
                    return Err(WriteError::OutsideVault);
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                    return Err(WriteError::Refused(error.to_string()));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let path = root.join(parts.join("/"));
        Ok(Self { root, rel: parts.join("/"), path, anchor })
    }

    fn anchor_error(error: io::Error) -> WriteError {
        if error.kind() == io::ErrorKind::InvalidInput {
            WriteError::Refused(error.to_string())
        } else {
            WriteError::Io(error)
        }
    }

    fn read_error(error: ReadError) -> WriteError {
        match error {
            ReadError::TooLarge => WriteError::TooLarge,
            ReadError::NotDownloaded => WriteError::NotDownloaded,
            ReadError::ChangedWhileReading => WriteError::Refused(error.to_string()),
            ReadError::Io(error) => map_open(error),
        }
    }

    pub(crate) fn inspect(&self) -> Result<Facts> {
        self.anchor.inspect(Path::new(&self.rel)).map_err(Self::anchor_error)
    }

    pub(crate) fn read_bounded(&self, at_most: u64) -> Result<Vec<u8>> {
        self.anchor.read_bounded(Path::new(&self.rel), at_most).map_err(Self::read_error)
    }

    pub(crate) fn read_user_named_bounded(&self, at_most: u64) -> Result<Vec<u8>> {
        self.anchor
            .read_user_named_bounded(Path::new(&self.rel), at_most)
            .map_err(Self::read_error)
    }

    pub(crate) fn read_user_named_bounded_versioned(&self, at_most: u64) -> Result<(Vec<u8>, ReadStamp)> {
        self.anchor
            .read_user_named_bounded_versioned(Path::new(&self.rel), at_most)
            .map(|(bytes, facts)| {
                let stamp = ReadStamp::new(self.anchor.clone(), PathBuf::from(&self.rel), facts);
                (bytes, stamp)
            })
            .map_err(Self::read_error)
    }

    pub(crate) fn read_bounded_checked(&self, checked: Facts, at_most: u64) -> Result<Vec<u8>> {
        self.anchor
            .read_bounded_checked(Path::new(&self.rel), checked, at_most)
            .map_err(Self::read_error)
    }

    pub(crate) fn read_bounded_checked_with_policy(
        &self,
        checked: Facts,
        at_most: u64,
        policy: &dyn crate::platform::DatalessFilePolicy,
    ) -> Result<Vec<u8>> {
        self.anchor
            .read_bounded_checked_with_policy(Path::new(&self.rel), checked, at_most, policy)
            .map_err(Self::read_error)
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// `rel` as the opened file descriptor spells it. On macOS this comes from `F_GETPATH`; on
    /// case-sensitive systems an already-openable relative path has only one spelling.
    pub fn on_disk_rel(&self) -> Result<String> {
        let path = self
            .anchor
            .opened_relative_path(Path::new(&self.rel))
            .map_err(Self::anchor_error)?;
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| WriteError::Refused("the opened note's path is not text".to_owned()))
    }

    fn create_parent(&self) -> Result<()> {
        self.create_parent_with_hook(None)
    }

    fn create_parent_with_hook(&self, before_create: Option<&dyn Fn()>) -> Result<()> {
        if let Some(hook) = before_create {
            hook();
        }
        let parent = Path::new(&self.rel).parent().unwrap_or_else(|| Path::new(""));
        self.anchor.directory(parent, true, 0o777).map(drop).map_err(Self::anchor_error)
    }
}

/// What a write did, for the toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub rel: String,
    pub created: bool,
}

/// Test seams at the two append interleavings. `None` in the app.
#[derive(Default)]
pub struct Hooks<'a> {
    /// After path validation, before the append opens its descriptor.
    pub before_append_open: Option<&'a dyn Fn()>,
    /// After the existing bytes and append block are prepared, before final descriptor validation.
    pub before_append_write: Option<&'a dyn Fn()>,
}

fn map_open(error: io::Error) -> WriteError {
    if error.kind() == io::ErrorKind::NotFound {
        WriteError::Missing
    } else if error.kind() == io::ErrorKind::AlreadyExists {
        WriteError::Exists
    } else if error.kind() == io::ErrorKind::InvalidInput {
        WriteError::Refused(error.to_string())
    } else {
        WriteError::Io(error)
    }
}

fn open_append_beneath(target: &Target) -> Result<File> {
    target.anchor.open_append(Path::new(&target.rel)).map(|(file, _)| file).map_err(map_open)
}

fn create_beneath(target: &Target) -> Result<File> {
    target.anchor.create_new(Path::new(&target.rel), false, 0o666).map_err(map_open)
}

fn line_ending(text: &[u8]) -> &'static str {
    match text.iter().position(|b| *b == b'\n') {
        Some(i) if i > 0 && text[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn with_eol(text: &str, eol: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    if eol == "\n" { lf } else { lf.replace('\n', eol) }
}

/// `text` as a block after `existing`, in the note's own line endings.
fn block(text: &str, existing: &[u8]) -> String {
    let eol = line_ending(existing);
    let body = with_eol(text.trim_end_matches(['\n', '\r']), eol);
    let blank_line = format!("{eol}{eol}");
    let lead = if existing.is_empty() {
        if body.starts_with("---") { eol } else { "" }
    } else if existing.ends_with(blank_line.as_bytes()) {
        ""
    } else if existing.ends_with(b"\n") {
        eol
    } else {
        blank_line.as_str()
    };
    let mut out = String::with_capacity(body.len() + 6);
    out.push_str(lead);
    out.push_str(&body);
    out.push_str(eol);
    out
}

fn read_existing(file: &mut File, len: u64) -> Result<Vec<u8>> {
    if len > super::scan::MAX_NOTE_BYTES {
        return Err(WriteError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(len as usize);
    // One byte past the cap catches growth after metadata without allocating for a hostile size.
    file.take(super::scan::MAX_NOTE_BYTES + 1).read_to_end(&mut bytes)?;
    validate_text(&bytes)?;
    Ok(bytes)
}

fn validate_text(bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > super::scan::MAX_NOTE_BYTES {
        return Err(WriteError::TooLarge);
    }
    // Indexing may use a lossy preview so one malformed sync object cannot stop the vault pass.
    // A write has a stricter boundary: never modify bytes Dibs cannot interpret as plain text.
    if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
        return Err(WriteError::NotText);
    }
    Ok(())
}

const MAX_VALIDATION_INTERRUPTS: usize = 8;

fn reread_existing<'a, R: Read + Seek>(file: &mut R, buffer: &'a mut [u8]) -> Result<&'a [u8]> {
    file.rewind()?;
    let mut len = 0;
    let mut interruptions = 0;
    while len < buffer.len() {
        match file.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(read) => {
                len += read;
                interruptions = 0;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                interruptions += 1;
                if interruptions == MAX_VALIDATION_INTERRUPTS {
                    return Err(WriteError::ValidationInterrupted { attempts: interruptions });
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    let bytes = &buffer[..len];
    validate_text(bytes)?;
    Ok(bytes)
}

fn append_block(writer: &mut dyn Write, bytes: &[u8]) -> io::Result<()> {
    loop {
        match writer.write(bytes) {
            Ok(n) if n == bytes.len() => return Ok(()),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!("the vault accepted none of the {} append bytes", bytes.len()),
                ));
            }
            Ok(n) if n < bytes.len() => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!(
                        "the vault appended {n} of {} bytes; that partial block remains at the end of the note",
                        bytes.len()
                    ),
                ));
            }
            Ok(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "the vault write reported more bytes than it was given")),
            // A write interrupted before it reports any bytes has not split the block. Retrying a
            // short success would: another O_APPEND writer can land between the two calls (R10A-3).
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn after_successful_append(error: WriteError) -> WriteError {
    match error {
        WriteError::Missing => WriteError::AppendLocationChanged,
        other => WriteError::AppendStatusUnknown(other.to_string()),
    }
}

/// Append `text` with `O_APPEND`. Existing bytes are never rewritten.
pub fn append(target: &Target, text: &str, hooks: &Hooks<'_>) -> Result<Written> {
    #[cfg(target_os = "macos")]
    let policy = crate::platform::macos::dataless::MacDatalessFilePolicy;
    #[cfg(not(target_os = "macos"))]
    let policy = crate::platform::PortableDatalessFilePolicy;
    append_with_policy(target, text, hooks, &policy)
}

fn append_with_policy(
    target: &Target,
    text: &str,
    hooks: &Hooks<'_>,
    replacement_policy: &dyn crate::platform::DatalessFilePolicy,
) -> Result<Written> {
    let mut wrote_any = false;
    for _ in 0..3 {
        let current = target
            .refresh()
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?;
        if let Some(hook) = hooks.before_append_open {
            hook();
        }
        let mut file = open_append_beneath(&current)
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?;
        if !file
            .metadata()
            .map_err(WriteError::from)
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?
            .is_file()
        {
            let error = WriteError::OutsideVault;
            return Err(if wrote_any { after_successful_append(error) } else { error });
        }
        let len = file
            .metadata()
            .map_err(WriteError::from)
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?
            .len();
        // This is the descriptor for the note the command named. Normal read I/O is deliberate:
        // a File Provider download is allowed here, unlike the later check of a replacement inode.
        let existing = read_existing(&mut file, len)
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?;
        let bytes = block(text, &existing).into_bytes();
        // Allocate the whole bounded re-read before the last interleaving. The review-12 threat
        // model permits only final held-descriptor validation and one O_APPEND write afterwards.
        let mut validation = vec![0; (super::scan::MAX_NOTE_BYTES + 1) as usize];
        if let Some(hook) = hooks.before_append_write {
            hook();
        }
        let current = reread_existing(&mut file, &mut validation)
            .map_err(|error| if wrote_any { after_successful_append(error) } else { error })?;
        if current != existing {
            let error = WriteError::KeptChanging;
            return Err(if wrote_any { after_successful_append(error) } else { error });
        }
        append_block(&mut file, &bytes)?;
        wrote_any = true;
        file.sync_data()
            .map_err(WriteError::from)
            .map_err(after_successful_append)?;
        let held = Facts::from_metadata(
            &file
                .metadata()
                .map_err(WriteError::from)
                .map_err(after_successful_append)?,
        );
        let ours = held.identity;
        let now_target = target.refresh().map_err(after_successful_append)?;
        match now_target.anchor.inspect(Path::new(&now_target.rel)) {
            Ok(now) if now.identity == ours => return Ok(Written { rel: target.rel.clone(), created: false }),
            Ok(_) => {
                let facts = now_target.inspect().map_err(after_successful_append)?;
                let now = match now_target.read_bounded_checked_with_policy(
                    facts,
                    super::scan::MAX_NOTE_BYTES,
                    replacement_policy,
                ) {
                    Ok(now) => now,
                    Err(WriteError::NotText) if held.links > 0 => {
                        return Err(WriteError::ReplacedNotTextWithCopy);
                    }
                    Err(WriteError::NotText) => return Err(WriteError::ReplacedNotText),
                    Err(error) => return Err(after_successful_append(error)),
                };
                if let Err(error) = validate_text(&now) {
                    return Err(match error {
                        WriteError::NotText if held.links > 0 => WriteError::ReplacedNotTextWithCopy,
                        WriteError::NotText => WriteError::ReplacedNotText,
                        other => after_successful_append(other),
                    });
                }
                if now.ends_with(&bytes) {
                    return Ok(Written { rel: target.rel.clone(), created: false });
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(WriteError::AppendLocationChanged);
            }
            Err(error) => return Err(after_successful_append(error.into())),
        }
    }
    if wrote_any {
        Err(WriteError::AppendStatusUnknown(
            "the note kept changing while Dibs tried to confirm its name".into(),
        ))
    } else {
        Err(WriteError::KeptChanging)
    }
}

fn create_incomplete(rel: &str, error: io::Error) -> WriteError {
    WriteError::CreateIncomplete { rel: rel.to_owned(), why: error.to_string() }
}

fn write_new_contents(writer: &mut dyn Write, contents: &[u8], rel: &str) -> Result<()> {
    writer.write_all(contents).map_err(|error| create_incomplete(rel, error))
}

fn write_and_sync_new_contents<W: Write>(
    writer: &mut W,
    contents: &[u8],
    rel: &str,
    sync: impl FnOnce(&mut W) -> io::Result<()>,
) -> Result<()> {
    write_new_contents(writer, contents, rel)?;
    sync(writer).map_err(|error| create_incomplete(rel, error))
}

/// Create a new note holding exactly `contents`, refusing if anything is already there.
pub fn create(target: &Target, contents: &str) -> Result<Written> {
    create_with_hook(target, contents, None)
}

fn create_with_hook(target: &Target, contents: &str, before_open: Option<&dyn Fn()>) -> Result<Written> {
    target.create_parent()?;
    let current = target.refresh()?;
    if let Some(hook) = before_open {
        hook();
    }
    let mut file = create_beneath(&current)?;
    write_and_sync_new_contents(&mut file, contents.as_bytes(), &target.rel, |file| file.sync_all())?;
    sync_dir(target);
    Ok(Written { rel: target.rel.clone(), created: true })
}

/// Create `rel`, or `rel 1`, `rel 2`, …, and never overwrite.
pub fn create_numbered(root: &Path, rel: &str, contents: &str) -> Result<Written> {
    let stem = rel.strip_suffix(".md").unwrap_or(rel);
    for n in 0..100 {
        let candidate = if n == 0 { format!("{stem}.md") } else { format!("{stem} {n}.md") };
        let target = Target::resolve(root, &candidate)?;
        match create(&target, contents) {
            Err(WriteError::Exists) => continue,
            other => return other,
        }
    }
    Err(WriteError::Exists)
}

fn sync_dir(target: &Target) {
    let parent = Path::new(&target.rel).parent().unwrap_or_else(|| Path::new(""));
    if let Ok(directory) = target.anchor.directory(parent, false, 0) {
        let _ = directory.sync_all();
    }
}

/// The most bytes a file stem may take: 255 for the name, less `.md` and room for a ` 99`.
pub const MAX_STEM_BYTES: usize = 240;

/// A file name for a note titled `title`, following Obsidian's filename restrictions.
pub fn file_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if matches!(c, '*' | '"' | '\\' | '/' | '<' | '>' | ':' | '|' | '?' | '#' | '^' | '[' | ']') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_start_matches('.').trim();
    let mut cut = String::new();
    for c in trimmed.chars().take(120) {
        if cut.len() + c.len_utf8() > MAX_STEM_BYTES {
            break;
        }
        cut.push(c);
    }
    let cut = cut.trim().to_owned();
    if cut.is_empty() { "Untitled".to_owned() } else { cut }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};

    fn vault() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn note(root: &Path, rel: &str, body: &str) -> Target {
        let target = Target::resolve(root, rel).unwrap();
        fs::create_dir_all(target.path.parent().unwrap()).unwrap();
        fs::write(&target.path, body).unwrap();
        Target::resolve(root, rel).unwrap()
    }

    fn read(target: &Target) -> String {
        fs::read_to_string(&target.path).unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_path_typed_in_another_case_is_spelled_as_the_opened_descriptor_spells_it() {
        let v = vault();
        note(v.path(), "Projects/Plan.md", "x");
        let typed = Target::resolve(v.path(), "projects/plan.md").unwrap();
        assert_eq!(typed.on_disk_rel().unwrap(), "Projects/Plan.md");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_openable_path_keeps_its_spelling_on_a_case_sensitive_volume() {
        let v = vault();
        let exact = note(v.path(), "Projects/Plan.md", "x");
        assert_eq!(exact.on_disk_rel().unwrap(), "Projects/Plan.md");
        assert!(Target::resolve(v.path(), "projects/plan.md").unwrap().on_disk_rel().is_err());
    }

    #[test]
    fn resolve_refuses_every_way_out_of_the_vault() {
        let v = vault();
        fs::create_dir_all(v.path().join(".obsidian")).unwrap();
        for bad in ["../x.md", "a/../../x.md", "/etc/passwd", ".obsidian/app.md", "x.txt", "", "a\\b.md", "a/./b.md", "a//b.md", "a\0.md"] {
            assert!(Target::resolve(v.path(), bad).is_err(), "{bad:?} was accepted");
        }
        #[cfg(unix)]
        {
            let outside = vault();
            fs::write(outside.path().join("secret.md"), "s").unwrap();
            std::os::unix::fs::symlink(outside.path(), v.path().join("out")).unwrap();
            std::os::unix::fs::symlink(outside.path().join("secret.md"), v.path().join("link.md")).unwrap();
            assert!(Target::resolve(v.path(), "out/secret.md").is_err());
            assert!(Target::resolve(v.path(), "link.md").is_err());
        }
        assert_eq!(Target::resolve(v.path(), "/Daily/2026-10-27.md").unwrap().rel, "Daily/2026-10-27.md");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_vault_root_can_append_and_create_without_following_later_links() {
        let holder = vault();
        let real = holder.path().join("real-vault");
        let linked = holder.path().join("chosen-vault");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let existing = note(&linked, "existing.md", "before");
        append(&existing, "after", &Hooks::default()).unwrap();
        let fresh = Target::resolve(&linked, "folder/new.md").unwrap();
        create(&fresh, "new note").unwrap();
        assert_eq!(fs::read_to_string(real.join("existing.md")).unwrap(), "before\n\nafter\n");
        assert_eq!(fs::read_to_string(real.join("folder/new.md")).unwrap(), "new note");
    }

    #[test]
    fn append_adds_a_block_and_never_touches_existing_bytes() {
        let v = vault();
        let target = note(v.path(), "a.md", "line one");
        append(&target, "clip text\n", &Hooks::default()).unwrap();
        assert_eq!(read(&target), "line one\n\nclip text\n");
        append(&target, "second", &Hooks::default()).unwrap();
        assert_eq!(read(&target), "line one\n\nclip text\n\nsecond\n");
        let empty = note(v.path(), "e.md", "");
        append(&empty, "first", &Hooks::default()).unwrap();
        assert_eq!(read(&empty), "first\n");
        assert!(matches!(append(&Target::resolve(v.path(), "missing.md").unwrap(), "x", &Hooks::default()), Err(WriteError::Missing)));
    }

    fn assert_existing_note_remains_appendable(name: &str, existing: &str, expected: &str) {
        let v = vault();
        let target = note(v.path(), name, existing);

        append(&target, "added 😀", &Hooks::default()).unwrap();

        assert_eq!(read(&target), expected);
    }

    #[test]
    fn a_bom_note_remains_appendable() {
        // R11A-5: U+FEFF is valid UTF-8 and often marks a Windows-authored note. A plain-text
        // refusal must not mistake the encoding marker for malformed Markdown.
        assert_existing_note_remains_appendable(
            "bom.md",
            "\u{feff}# Note\n",
            "\u{feff}# Note\n\nadded 😀\n",
        );
    }

    #[test]
    fn a_crlf_note_remains_appendable() {
        // R11A-5: preserve the note's existing Windows line ending rather than refusing it.
        assert_existing_note_remains_appendable(
            "crlf.md",
            "# Note\r\n",
            "# Note\r\n\r\nadded 😀\r\n",
        );
    }

    #[test]
    fn a_multibyte_note_remains_appendable() {
        // R11A-5: valid non-ASCII UTF-8 is ordinary note text, not a malformed file.
        assert_existing_note_remains_appendable(
            "multibyte.md",
            "# Café 東京 😀\n",
            "# Café 東京 😀\n\nadded 😀\n",
        );
    }

    #[test]
    fn a_frontmatter_note_remains_appendable() {
        // R11A-5: YAML front matter is ordinary Markdown content and remains untouched at the
        // beginning while the new block lands at the end.
        assert_existing_note_remains_appendable(
            "frontmatter.md",
            "---\ntags: [kept]\n---\n# Note\n",
            "---\ntags: [kept]\n---\n# Note\n\nadded 😀\n",
        );
    }

    #[test]
    fn an_append_refuses_a_concurrent_change_after_building_its_block() {
        // R12A-3: an editor can append after Dibs reads the held note and constructs its block.
        // The final descriptor validation must refuse instead of modifying that changed note.
        let v = vault();
        let original = "start\ncontent another app already saved\n";
        let target = note(v.path(), "a.md", original);
        let other = || {
            let mut file = OpenOptions::new().append(true).open(&target.path).unwrap();
            file.write_all(b"their edit\n").unwrap();
        };

        let error = append(
            &target,
            "mine",
            &Hooks { before_append_write: Some(&other), ..Hooks::default() },
        )
        .unwrap_err();

        assert!(matches!(error, WriteError::KeptChanging), "{error}");
        assert_eq!(read(&target), format!("{original}their edit\n"));
    }

    #[test]
    fn an_oversized_note_is_refused_before_append() {
        let v = vault();
        let target = note(v.path(), "large.md", "keep");
        let file = OpenOptions::new().write(true).open(&target.path).unwrap();
        file.set_len(super::super::scan::MAX_NOTE_BYTES + 1).unwrap();
        drop(file);
        let before = fs::metadata(&target.path).unwrap().len();

        let error = append(&target, "must not be written", &Hooks::default()).unwrap_err();

        assert!(matches!(error, WriteError::TooLarge), "{error}");
        assert_eq!(fs::metadata(&target.path).unwrap().len(), before, "a refused append changed the note");
    }

    #[test]
    fn an_append_revalidates_the_held_descriptor_after_a_concurrent_change() {
        // R11G P1: an editor can change the already-open inode after Dibs first reads it. The
        // append must validate that same descriptor after the last test interleaving, immediately
        // before the write it authorises.
        let cases = [
            ("invalid-after-open.md", b"changed after open\xff".to_vec(), false),
            ("nul-after-open.md", b"changed after open\0text".to_vec(), false),
            (
                "too-large-after-open.md",
                vec![b'x'; super::super::scan::MAX_NOTE_BYTES as usize + 1],
                true,
            ),
        ];
        for (name, changed, too_large) in cases {
            let v = vault();
            let target = note(v.path(), name, "valid before the append opens");
            let path = target.path.clone();
            let change = || fs::write(&path, &changed).unwrap();

            let error = append(
                &target,
                "must not be written",
                &Hooks { before_append_write: Some(&change), ..Hooks::default() },
            )
            .unwrap_err();

            if too_large {
                assert!(matches!(error, WriteError::TooLarge), "{name}: {error}");
            } else {
                assert!(matches!(error, WriteError::NotText), "{name}: {error}");
            }
            assert_eq!(fs::read(&path).unwrap(), changed, "a stale validation authorised an append to {name}");
        }
    }

    #[test]
    fn an_append_refuses_invalid_utf8_and_nul_without_changing_the_note() {
        // R10A-4: indexing can discover malformed Markdown lossily, but writing must not modify a
        // file Dibs cannot interpret as plain text.
        let v = vault();
        for (name, bytes) in [("invalid.md", b"keep\xff".as_slice()), ("nul.md", b"keep\0text".as_slice())] {
            let path = v.path().join(name);
            fs::write(&path, bytes).unwrap();
            let target = Target::resolve(v.path(), name).unwrap();
            let before = fs::read(&path).unwrap();

            let error = append(&target, "must not be written", &Hooks::default()).unwrap_err();

            assert!(matches!(error, WriteError::NotText), "{name}: {error}");
            assert_eq!(error.to_string(), "that note is not plain text Dibs can read");
            assert_eq!(fs::read(&path).unwrap(), before, "a refused append changed {name}");
        }
    }

    struct ShortThenErrorWriter {
        accepted: Vec<u8>,
        wrote_once: bool,
    }

    impl Write for ShortThenErrorWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.wrote_once {
                return Err(io::Error::from_raw_os_error(libc::ENOSPC));
            }
            self.wrote_once = true;
            let len = bytes.len().min(3);
            self.accepted.extend_from_slice(&bytes[..len]);
            Ok(len)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failed_create_says_that_a_partial_note_remains() {
        // R13A-3: write_all can leave its successful prefix in the new file before ENOSPC. The
        // failure must name that file so the next attempt does not silently create a numbered one.
        let mut writer = ShortThenErrorWriter { accepted: Vec::new(), wrote_once: false };

        let error = write_new_contents(&mut writer, b"complete note", "Plans/New.md").unwrap_err();

        assert_eq!(writer.accepted, b"com");
        assert_eq!(
            error.to_string(),
            "Dibs created Plans/New.md, but only part of the note may have been written: No space left on device (os error 28); check that file before trying again"
        );
    }

    #[test]
    fn a_failed_create_fsync_says_that_the_named_note_remains() {
        // R14A-5: fsync can fail after every byte reached the new pathname. A retry must not make
        // a numbered duplicate without first telling the user which uncertain file remains.
        let mut writer = Vec::new();

        let error = write_and_sync_new_contents(&mut writer, b"complete note", "Plans/New.md", |_| {
            Err(io::Error::from_raw_os_error(libc::ENOSPC))
        })
        .unwrap_err();

        assert_eq!(writer, b"complete note");
        assert_eq!(
            error.to_string(),
            "Dibs created Plans/New.md, but only part of the note may have been written: No space left on device (os error 28); check that file before trying again"
        );
    }

    struct InterruptOnceReader {
        bytes: &'static [u8],
        position: usize,
        interrupted: bool,
    }

    impl Read for InterruptOnceReader {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let remaining = &self.bytes[self.position..];
            let len = remaining.len().min(output.len());
            output[..len].copy_from_slice(&remaining[..len]);
            self.position += len;
            Ok(len)
        }
    }

    impl Seek for InterruptOnceReader {
        fn seek(&mut self, position: std::io::SeekFrom) -> io::Result<u64> {
            match position {
                std::io::SeekFrom::Start(0) => {
                    self.position = 0;
                    Ok(0)
                }
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "test reader only rewinds")),
            }
        }
    }

    #[test]
    fn an_interrupted_final_validation_read_is_retried() {
        // R13A-2: network filesystem reads can return EINTR. The final validation still has to
        // compare the complete held note rather than turn a harmless signal into a refusal.
        let mut reader = InterruptOnceReader { bytes: b"stable note", position: 0, interrupted: false };
        let mut buffer = [0; 32];

        let reread = reread_existing(&mut reader, &mut buffer).unwrap();

        assert!(reader.interrupted);
        assert_eq!(reread, b"stable note");
    }

    struct RepeatedlyInterruptedReader {
        interruptions_left: usize,
        reads: usize,
    }

    impl Read for RepeatedlyInterruptedReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.interruptions_left > 0 {
                self.interruptions_left -= 1;
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(0)
            }
        }
    }

    impl Seek for RepeatedlyInterruptedReader {
        fn seek(&mut self, position: std::io::SeekFrom) -> io::Result<u64> {
            match position {
                std::io::SeekFrom::Start(0) => Ok(0),
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "test reader only rewinds")),
            }
        }
    }

    #[test]
    fn repeated_interrupted_validation_reads_stop_with_a_visible_refusal() {
        // R14A-4: a disconnected share can return EINTR without progress forever. The bound is a
        // count, not time, and its message tells the user that no append happened and what to fix.
        let mut reader = RepeatedlyInterruptedReader { interruptions_left: 9, reads: 0 };
        let mut buffer = [0; 32];

        let error = reread_existing(&mut reader, &mut buffer).unwrap_err();

        assert_eq!(reader.reads, MAX_VALIDATION_INTERRUPTS);
        assert_eq!(
            error.to_string(),
            "the vault interrupted Dibs's note check 8 times — nothing was written; reconnect the drive or share, then try again"
        );
    }

    struct InterruptOnceWriter {
        accepted: Vec<u8>,
        interrupted: bool,
    }

    impl Write for InterruptOnceWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.accepted.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct InterleavingShortWriter {
        accepted: Vec<u8>,
        writes: usize,
    }

    impl Write for InterleavingShortWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.writes > 1 {
                self.accepted.extend_from_slice(b"THEIRS");
            }
            let n = bytes.len().min(3);
            self.accepted.extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_short_append_is_not_split_around_another_writers_append() {
        // R10A-3: retrying the remainder after a short O_APPEND write let another editor's block
        // land in the middle of Dibs's block, then reported the split block as a success.
        let mut writer = InterleavingShortWriter { accepted: Vec::new(), writes: 0 };

        let error = append_block(&mut writer, b"abcdef").unwrap_err().to_string();

        assert_eq!(writer.writes, 1, "Dibs issued another append after its block was already split");
        assert_eq!(writer.accepted, b"abc");
        assert!(error.contains("3 of 6"), "{error}");
        assert!(error.contains("partial block remains at the end"), "{error}");
    }

    #[test]
    fn an_interrupted_append_before_any_bytes_is_retried() {
        let mut writer = InterruptOnceWriter { accepted: Vec::new(), interrupted: false };

        append_block(&mut writer, b"abcdef").unwrap();

        assert!(writer.interrupted);
        assert_eq!(writer.accepted, b"abcdef");
    }

    #[test]
    fn a_note_renamed_during_an_append_says_where_the_text_went() {
        // R13A-1: rename preserves the held inode, so the append lands under the new name. Saying
        // the original note does not exist invites a retry that duplicates the user's text.
        let v = vault();
        let target = note(v.path(), "a.md", "old\n");
        let moved = v.path().join("b.md");
        let rename = || fs::rename(&target.path, &moved).unwrap();

        let error = append(
            &target,
            "mine",
            &Hooks { before_append_write: Some(&rename), ..Hooks::default() },
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "Dibs wrote the text to the file it opened, but the note was moved or deleted before Dibs could confirm its name; check the vault before trying again"
        );
        assert_eq!(fs::read_to_string(moved).unwrap(), "old\n\nmine\n");
    }

    #[test]
    fn a_syncthing_style_replace_mid_append_is_appended_again_to_the_new_file() {
        let v = vault();
        let target = note(v.path(), "a.md", "old version\n");
        let done = std::cell::Cell::new(false);
        let replace = || {
            if done.replace(true) {
                return;
            }
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, "remote version\n").unwrap();
            fs::rename(&temporary, &target.path).unwrap();
        };
        append(&target, "mine", &Hooks { before_append_write: Some(&replace), ..Hooks::default() }).unwrap();
        assert_eq!(read(&target), "remote version\n\nmine\n");
    }

    #[test]
    fn an_evicted_replacement_is_not_downloaded_after_the_append() {
        // A2: the command named the descriptor Dibs opened, not a new inode a sync client moved to
        // that pathname. The safety check is background work and must keep materialisation off.
        let v = vault();
        let target = note(v.path(), "a.md", "old version\n");
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();
        let replace = || {
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, "cloud replacement\n").unwrap();
            fs::rename(&temporary, &target.path).unwrap();
            policy.fail_next_read();
        };

        let error = append_with_policy(
            &target,
            "mine",
            &Hooks { before_append_write: Some(&replace), ..Hooks::default() },
            &policy,
        )
        .unwrap_err();

        assert!(matches!(error, WriteError::AppendStatusUnknown(_)), "{error}");
        assert!(error.to_string().contains("not downloaded"), "{error}");
        assert_eq!(policy.read_count(), 1, "the replacement bypassed the background read policy");
        assert_eq!(read(&target), "cloud replacement\n", "the replacement was changed after its read was refused");
    }

    #[test]
    fn a_non_text_replacement_reports_that_the_append_is_not_in_the_note() {
        // R12A-4: a same-filesystem rename unlinks the held inode. Once append returns and closes
        // its descriptor, only the replacement has a pathname, so the message must not promise an
        // "old copy" the user cannot open.
        let v = vault();
        let target = note(v.path(), "a.md", "old version\n");
        let replacement = b"replacement from another editor\xff";
        let replace = || {
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, replacement).unwrap();
            fs::rename(&temporary, &target.path).unwrap();
        };

        let error = append(
            &target,
            "mine",
            &Hooks { before_append_write: Some(&replace), ..Hooks::default() },
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "the note was replaced after Dibs opened it. The text was not added to the note, and Dibs left the non-text replacement unchanged; make it UTF-8 plain text, then try again"
        );
        assert_eq!(fs::read(&target.path).unwrap(), replacement);
        let entries: Vec<_> = fs::read_dir(v.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, ["a.md"], "the message must describe the only note the user can open");
    }

    #[cfg(unix)]
    #[test]
    fn a_non_text_replacement_with_an_old_copy_says_where_the_append_landed() {
        // R13A-4: a sync client may retain the old inode under a conflict name. The append is in
        // that openable copy, so the replacement warning must not say the text was not added.
        let v = vault();
        let target = note(v.path(), "a.md", "old version\n");
        let old_copy = v.path().join("a conflict.md");
        fs::hard_link(&target.path, &old_copy).unwrap();
        let replacement = b"replacement from another editor\xff";
        let replace = || {
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, replacement).unwrap();
            fs::rename(&temporary, &target.path).unwrap();
        };

        let error = append(
            &target,
            "mine",
            &Hooks { before_append_write: Some(&replace), ..Hooks::default() },
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "the note was replaced after Dibs opened it. Dibs added the text to a copy of the old note that is no longer at that name, and left the non-text replacement unchanged; check that copy before trying again"
        );
        assert_eq!(fs::read(&target.path).unwrap(), replacement);
        assert_eq!(fs::read_to_string(old_copy).unwrap(), "old version\n\nmine\n");
    }

    #[test]
    fn a_replace_that_already_holds_the_append_is_not_appended_twice() {
        let v = vault();
        let target = note(v.path(), "a.md", "old\n");
        let done = std::cell::Cell::new(false);
        let replace = || {
            if done.replace(true) {
                return;
            }
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, "old\n\nmine\n").unwrap();
            fs::rename(&temporary, &target.path).unwrap();
        };
        append(&target, "mine", &Hooks { before_append_write: Some(&replace), ..Hooks::default() }).unwrap();
        assert_eq!(read(&target), "old\n\nmine\n");
    }

    #[test]
    fn a_replacement_that_mentions_the_text_but_lacks_the_exact_suffix_is_appended() {
        let v = vault();
        let target = note(v.path(), "a.md", "old\n");
        let done = std::cell::Cell::new(false);
        let replace = || {
            if done.replace(true) {
                return;
            }
            let temporary = v.path().join(".syncthing.a.md.tmp");
            fs::write(&temporary, "remote version mentions mine in its body\n").unwrap();
            fs::rename(&temporary, &target.path).unwrap();
        };

        append(&target, "mine", &Hooks { before_append_write: Some(&replace), ..Hooks::default() }).unwrap();

        assert_eq!(read(&target), "remote version mentions mine in its body\n\nmine\n");
    }

    #[test]
    fn create_refuses_a_file_that_is_already_there() {
        let v = vault();
        let existing = note(v.path(), "Inbox/n.md", "keep me");
        assert!(matches!(create(&existing, "replacement"), Err(WriteError::Exists)));
        assert_eq!(read(&existing), "keep me");
        let fresh = Target::resolve(v.path(), "New/Deep/n.md").unwrap();
        create(&fresh, "hello").unwrap();
        assert_eq!(read(&fresh), "hello");
        assert_eq!(create_numbered(v.path(), "Inbox/n.md", "dup").unwrap().rel, "Inbox/n 1.md");
        assert_eq!(create_numbered(v.path(), "Inbox/n.md", "dup").unwrap().rel, "Inbox/n 2.md");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_note_uses_the_same_mode_as_an_ordinary_new_file() {
        use std::os::unix::fs::PermissionsExt;
        let v = vault();
        let ordinary = v.path().join("ordinary");
        OpenOptions::new().write(true).create_new(true).open(&ordinary).unwrap();
        let target = Target::resolve(v.path(), "note.md").unwrap();
        create(&target, "hello").unwrap();
        assert_eq!(
            fs::metadata(&target.path).unwrap().permissions().mode() & 0o777,
            fs::metadata(ordinary).unwrap().permissions().mode() & 0o777,
        );
    }

    #[cfg(unix)]
    #[test]
    fn making_a_missing_parent_never_follows_an_ancestor_replaced_by_a_link() {
        let v = vault();
        let outside = vault();
        fs::create_dir(v.path().join("folder")).unwrap();
        let target = Target::resolve(v.path(), "folder/deep/new.md").unwrap();
        let swap = || {
            fs::rename(v.path().join("folder"), v.path().join("folder-old")).unwrap();
            std::os::unix::fs::symlink(outside.path(), v.path().join("folder")).unwrap();
        };
        let _ = target.create_parent_with_hook(Some(&swap));
        assert!(!outside.path().join("deep").exists());
    }

    #[test]
    fn a_clip_starting_with_dashes_never_becomes_frontmatter() {
        let v = vault();
        let target = note(v.path(), "e.md", "");
        append(&target, "---\nnot: frontmatter\n---", &Hooks::default()).unwrap();
        assert_eq!(read(&target), "\n---\nnot: frontmatter\n---\n");
    }

    #[cfg(unix)]
    #[test]
    fn an_append_never_follows_a_symlink_raced_in_after_resolve() {
        let v = vault();
        let outside = vault();
        fs::write(outside.path().join("secret.md"), "keep").unwrap();
        let target = note(v.path(), "a.md", "x");
        fs::remove_file(&target.path).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.md"), &target.path).unwrap();
        assert!(append(&target, "written through", &Hooks::default()).is_err());
        assert_eq!(fs::read_to_string(outside.path().join("secret.md")).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn an_append_never_opens_through_a_parent_replaced_after_validation() {
        let v = vault();
        let outside = vault();
        fs::create_dir(v.path().join("folder")).unwrap();
        let target = note(v.path(), "folder/a.md", "inside");
        fs::write(outside.path().join("a.md"), "outside secret").unwrap();
        let swap = || {
            fs::rename(v.path().join("folder"), v.path().join("folder-old")).unwrap();
            std::os::unix::fs::symlink(outside.path(), v.path().join("folder")).unwrap();
        };
        assert!(append(&target, "must not leave the vault", &Hooks { before_append_open: Some(&swap), ..Hooks::default() }).is_err());
        assert_eq!(fs::read_to_string(outside.path().join("a.md")).unwrap(), "outside secret");
        assert_eq!(fs::read_to_string(v.path().join("folder-old/a.md")).unwrap(), "inside");
    }

    #[cfg(unix)]
    #[test]
    fn a_create_never_opens_through_a_parent_replaced_after_validation() {
        let v = vault();
        let outside = vault();
        fs::create_dir(v.path().join("folder")).unwrap();
        let target = Target::resolve(v.path(), "folder/new.md").unwrap();
        let swap = || {
            fs::rename(v.path().join("folder"), v.path().join("folder-old")).unwrap();
            std::os::unix::fs::symlink(outside.path(), v.path().join("folder")).unwrap();
        };
        assert!(create_with_hook(&target, "must stay inside", Some(&swap)).is_err());
        assert!(!outside.path().join("new.md").exists());
        assert!(!v.path().join("folder-old/new.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_append_never_retries_through_a_parent_replaced_by_a_link() {
        let v = vault();
        let outside = vault();
        fs::create_dir(v.path().join("folder")).unwrap();
        let target = note(v.path(), "folder/a.md", "inside");
        fs::write(outside.path().join("a.md"), "outside secret").unwrap();
        let swapped = std::sync::atomic::AtomicBool::new(false);
        let swap = || {
            if !swapped.swap(true, std::sync::atomic::Ordering::SeqCst) {
                fs::rename(v.path().join("folder"), v.path().join("folder-old")).unwrap();
                std::os::unix::fs::symlink(outside.path(), v.path().join("folder")).unwrap();
            }
        };
        assert!(append(&target, "must not leave the vault", &Hooks { before_append_write: Some(&swap), ..Hooks::default() }).is_err());
        assert_eq!(fs::read_to_string(outside.path().join("a.md")).unwrap(), "outside secret");
    }

    #[test]
    fn file_stems_fit_a_file_names_bytes() {
        let stem = file_stem(&"é".repeat(200));
        assert!(stem.len() <= MAX_STEM_BYTES && stem.len() + " 99.md".len() <= 255);
        assert!(file_stem(&"😀".repeat(100)).len() <= MAX_STEM_BYTES);
    }

    #[test]
    fn file_stems_are_names_obsidian_accepts() {
        assert_eq!(file_stem("Deploy runbook"), "Deploy runbook");
        assert_eq!(file_stem("a/b: c?"), "a b c");
        assert_eq!(file_stem("  ..hidden"), "hidden");
        assert_eq!(file_stem("[[]]#^"), "Untitled");
        assert_eq!(file_stem(&"x".repeat(300)).chars().count(), 120);
    }
}
