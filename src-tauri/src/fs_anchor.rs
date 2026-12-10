//! One audited way to use files beneath a folder the user chose.
//!
//! [`Anchor::open`] resolves an intentional symlink once, remembers only the canonical path and
//! its filesystem identity, and closes the descriptor before returning. Every later operation
//! opens that canonical root again with `O_NOFOLLOW`, compares its identity, and then walks each
//! child component by descriptor. A replaced root or parent is refused rather than followed.
//!
//! The decision functions are pure. The rest of this module supplies the shared descriptor
//! primitives used by file reads, vault writes, sync storage, and exports; consumers compose
//! [`Directory`] and [`Leaf`] for their own shape-specific walks.

use std::ffi::{CStr, CString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `SF_DATALESS`, from macOS `<sys/stat.h>`.
#[cfg(target_os = "macos")]
const SF_DATALESS: u32 = 0x4000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    Regular,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
}

fn unsigned<T: Copy + TryInto<u64>>(value: T) -> u64 {
    value.try_into().unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub identity: Identity,
    pub kind: EntryKind,
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// Inode-change time (`ctime`), which changes for a same-length in-place rewrite even when a
    /// filesystem's modification timestamp is too coarse to distinguish the two versions.
    pub changed: Option<SystemTime>,
    pub links: u64,
    /// Platform file flags from the checked inode (`SF_DATALESS` on macOS); zero elsewhere.
    pub flags: u32,
}

fn timestamp(seconds: i64, nanos: i64) -> Option<SystemTime> {
    u64::try_from(seconds)
        .ok()
        .and_then(|seconds| u32::try_from(nanos).ok().map(|nanos| UNIX_EPOCH + Duration::new(seconds, nanos)))
}

impl Facts {
    pub fn from_metadata(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                identity: Identity { device: metadata.dev(), inode: metadata.ino() },
                kind: if metadata.is_dir() {
                    EntryKind::Directory
                } else if metadata.is_file() {
                    EntryKind::Regular
                } else {
                    EntryKind::Other
                },
                len: metadata.len(),
                modified: metadata.modified().ok(),
                changed: timestamp(metadata.ctime(), metadata.ctime_nsec()),
                links: metadata.nlink(),
                flags: {
                    #[cfg(target_os = "macos")]
                    {
                        use std::os::macos::fs::MetadataExt;
                        metadata.st_flags()
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        0
                    }
                },
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                identity: Identity { device: 0, inode: 0 },
                kind: if metadata.is_dir() {
                    EntryKind::Directory
                } else if metadata.is_file() {
                    EntryKind::Regular
                } else {
                    EntryKind::Other
                },
                len: metadata.len(),
                modified: metadata.modified().ok(),
                changed: metadata.created().ok(),
                links: 1,
                flags: 0,
            }
        }
    }

    #[cfg(unix)]
    fn from_stat(stat: &libc::stat) -> Self {
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR => EntryKind::Directory,
            libc::S_IFREG => EntryKind::Regular,
            _ => EntryKind::Other,
        };
        let modified = timestamp(stat.st_mtime, stat.st_mtime_nsec);
        let changed = timestamp(stat.st_ctime, stat.st_ctime_nsec);
        Self {
            identity: Identity { device: unsigned(stat.st_dev), inode: unsigned(stat.st_ino) },
            kind,
            len: u64::try_from(stat.st_size).unwrap_or(0),
            modified,
            changed,
            links: unsigned(stat.st_nlink),
            flags: {
                #[cfg(target_os = "macos")]
                {
                    stat.st_flags
                }
                #[cfg(not(target_os = "macos"))]
                {
                    0
                }
            },
        }
    }

    /// Whether the checked inode is a File Provider placeholder whose bytes are not local.
    pub fn is_dataless(self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.flags & SF_DATALESS != 0
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = self;
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the selected item was replaced after Dibs checked it; select it again")]
    RootChanged,
    #[error("the selected location is not a folder")]
    RootNotDirectory,
    #[error("a checked path changed to a link or a file; nothing was read or written; select the item again")]
    UnsafeAncestor,
    #[error("the selected file changed after Dibs checked it; try again")]
    FileChanged,
    #[error("that item is not a regular file")]
    NotRegular,
}

/// Why a bounded anchored read refused its candidate.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("that file is larger than Dibs reads in one piece")]
    TooLarge,
    #[error("that file is in the cloud and is not downloaded on this Mac")]
    NotDownloaded,
    #[error("that file changed while Dibs was reading it; try again")]
    ChangedWhileReading,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Decide whether a freshly opened root is still the directory selected earlier.
pub fn decide_root(expected: Facts, actual: Facts) -> Result<(), Refusal> {
    if actual.kind != EntryKind::Directory {
        return Err(Refusal::RootNotDirectory);
    }
    if expected.identity != actual.identity {
        return Err(Refusal::RootChanged);
    }
    Ok(())
}

/// Decide whether the regular file opened for use is the one checked immediately beforehand.
pub fn decide_file(checked: Option<Facts>, actual: Facts) -> Result<(), Refusal> {
    if actual.kind != EntryKind::Regular {
        return Err(Refusal::NotRegular);
    }
    if checked.is_some_and(|checked| {
        checked.kind != EntryKind::Regular
            || checked.identity != actual.identity
            || checked.len != actual.len
            || checked.modified != actual.modified
            || checked.changed != actual.changed
    }) {
        return Err(Refusal::FileChanged);
    }
    Ok(())
}

fn refused(refusal: Refusal) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, refusal)
}

fn map_walk_error(error: io::Error) -> io::Error {
    #[cfg(unix)]
    if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
        return refused(Refusal::UnsafeAncestor);
    }
    error
}

pub(crate) fn same_file_version(before: Facts, after: Facts) -> bool {
    before.kind == EntryKind::Regular
        && after.kind == EntryKind::Regular
        && before.identity == after.identity
        && before.len == after.len
        && before.modified == after.modified
        && before.changed == after.changed
}

pub(crate) const STABLE_READ_ATTEMPTS: usize = 2;

/// Read from a freshly opened descriptor, then prove that the inode version did not change while
/// bytes were consumed. One retry handles an ordinary editor's atomic or in-place save; a second
/// overlap is reported instead of returning bytes assembled from two versions.
fn read_stable(
    mut open: impl FnMut() -> Result<(File, Facts), ReadError>,
    read_limit: u64,
    mut read_to_end: impl FnMut(&mut dyn Read, &mut Vec<u8>) -> Result<(), ReadError>,
) -> Result<(Vec<u8>, Facts), ReadError> {
    for attempt in 0..STABLE_READ_ATTEMPTS {
        let (mut file, before) = open()?;
        let mut bytes = Vec::new();
        {
            let mut reader = (&mut file).take(read_limit);
            read_to_end(&mut reader, &mut bytes)?;
        }
        let after = Facts::from_metadata(&file.metadata()?);
        if same_file_version(before, after) {
            return Ok((bytes, after));
        }
        if attempt + 1 == STABLE_READ_ATTEMPTS {
            return Err(ReadError::ChangedWhileReading);
        }
    }
    unreachable!("the stable-read loop always returns")
}

/// Decision 5's ownership boundary. A local filesystem with working ownership reports a
/// meaningful Unix owner, so a directory another account swapped in between `mkdirat` and
/// `openat` is never promoted to export authority. An ownership-disabled volume supplies no
/// account separation; network filesystems and those volumes rely on their own access control.
#[cfg(any(test, target_os = "macos"))]
fn local_owner_required(flags: u64, local_flag: u64, ignore_ownership_flag: u64) -> bool {
    flags & local_flag != 0 && flags & ignore_ownership_flag == 0
}

#[cfg(unix)]
fn validate_private_directory(requires_owner: bool, owner: u32, current_user: u32, mode: u32) -> io::Result<()> {
    if requires_owner && owner != current_user {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the new export folder is owned by another account",
        ));
    }
    if requires_owner && mode & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the new export folder is accessible to another account",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn descriptor_is_network(file: &File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns a live descriptor and `stat` is a valid zeroed out-parameter.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: the descriptor and out-pointer remain valid for the call.
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "macos")]
    return Ok(stat.f_flags & (libc::MNT_LOCAL as u32) == 0);
    #[cfg(target_os = "linux")]
    return Ok(matches!(stat.f_type as u64, 0x517B | 0xFF53_4D42 | 0xFE53_4D42 | 0x6969));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(false)
}

#[cfg(not(unix))]
pub fn descriptor_is_network(_file: &File) -> io::Result<bool> {
    Ok(false)
}

#[cfg(target_os = "macos")]
fn descriptor_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;

    let mut path = vec![0 as libc::c_char; libc::PATH_MAX as usize];
    // SAFETY: `file` owns a live descriptor and `path` has the PATH_MAX bytes F_GETPATH requires.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful F_GETPATH writes a NUL-terminated path into the provided buffer.
    let bytes = unsafe { CStr::from_ptr(path.as_ptr()) }.to_bytes().to_vec();
    Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

#[cfg(unix)]
fn descriptor_is_case_sensitive(file: &File) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: `file` owns a live descriptor; `_PC_CASE_SENSITIVE` asks the mounted volume.
        let value = unsafe { libc::fpathconf(file.as_raw_fd(), libc::_PC_CASE_SENSITIVE) };
        if value < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(value == 1)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = file;
        Ok(true)
    }
}

#[cfg(not(unix))]
fn descriptor_is_case_sensitive(_file: &File) -> io::Result<bool> {
    Ok(true)
}

#[cfg(unix)]
fn descriptor_requires_local_owner(file: &File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns a live descriptor and `stat` is a valid zeroed out-parameter.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: the descriptor and out-pointer remain valid for the call.
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "macos")]
    return Ok(local_owner_required(
        u64::from(stat.f_flags),
        u64::from(libc::MNT_LOCAL as u32),
        u64::from(libc::MNT_IGNORE_OWNERSHIP as u32),
    ));
    #[cfg(target_os = "linux")]
    return Ok(!matches!(stat.f_type as u64, 0x517B | 0xFF53_4D42 | 0xFE53_4D42 | 0x6969));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(true)
}

#[cfg(unix)]
fn validate_created_directory(file: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    let requires_owner = descriptor_requires_local_owner(file)?;
    // SAFETY: `geteuid` reads process credentials and takes no pointers.
    let current_user = unsafe { libc::geteuid() };
    validate_private_directory(requires_owner, metadata.uid(), current_user, metadata.mode())
}

/// A canonical user-chosen directory and its identity. It owns no descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    root: PathBuf,
    identity: Identity,
}

/// A regular file version returned with bytes: identity, length, mtime and ctime under the same
/// anchor. `unchanged` is the cheap final check used immediately before an authorised send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadStamp {
    anchor: Anchor,
    relative: PathBuf,
    facts: Facts,
    source: Option<PathBuf>,
}

impl ReadStamp {
    pub(crate) fn new(anchor: Anchor, relative: PathBuf, facts: Facts) -> Self {
        Self { anchor, relative, facts, source: None }
    }

    fn from_selected(selected: &CheckedFile, source: PathBuf, facts: Facts) -> Self {
        Self {
            anchor: selected.anchor.clone(),
            relative: selected.relative.clone(),
            facts,
            source: Some(source),
        }
    }

    pub fn unchanged(&self) -> io::Result<bool> {
        let current = match &self.source {
            Some(source) => {
                let selected = CheckedFile::check(source)?;
                selected.anchor.open_regular(&selected.relative, None)?.1
            }
            None => self.anchor.open_regular(&self.relative, None)?.1,
        };
        Ok(same_file_version(self.facts, current))
    }
}

impl Anchor {
    pub fn open(chosen: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(chosen)?;
        let checked = Facts::from_metadata(&fs::symlink_metadata(&root)?);
        if checked.kind != EntryKind::Directory {
            return Err(refused(Refusal::RootNotDirectory));
        }
        let anchor = Self { root, identity: checked.identity };
        let opened = anchor.open_root()?;
        drop(opened);
        Ok(anchor)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn facts(&self) -> Facts {
        Facts {
            identity: self.identity,
            kind: EntryKind::Directory,
            len: 0,
            modified: None,
            changed: None,
            links: 1,
            flags: 0,
        }
    }

    pub(crate) fn case_sensitive(&self) -> io::Result<bool> {
        descriptor_is_case_sensitive(&self.open_root()?.file)
    }

    /// The spelling of an existing relative file as its opened descriptors report it. macOS
    /// filesystems may open a stale case or normalization spelling, so the pathname supplied by
    /// the caller is not authority for privacy rules.
    pub(crate) fn opened_relative_path(&self, relative: &Path) -> io::Result<PathBuf> {
        drop(safe_components(relative)?);
        #[cfg(target_os = "macos")]
        {
            let root = self.open_root()?;
            let (file, _) = self.open_regular(relative, None)?;
            let root_path = descriptor_path(root.file())?;
            let file_path = descriptor_path(&file)?;
            let on_disk = file_path.strip_prefix(&root_path).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the opened file is no longer inside the selected folder",
                )
            })?;
            drop(safe_components(on_disk)?);
            Ok(on_disk.to_path_buf())
        }
        #[cfg(not(target_os = "macos"))]
        {
            drop(self.open_regular(relative, None)?);
            Ok(relative.to_path_buf())
        }
    }

    /// Open and re-check the selected root for one operation. The returned descriptor is short
    /// lived: callers keep it only through that operation or one atomic batch.
    pub fn open_root(&self) -> io::Result<Directory> {
        #[cfg(unix)]
        let file = open_path_no_follow(&self.root, libc::O_RDONLY | libc::O_DIRECTORY)?;
        #[cfg(not(unix))]
        let file = File::open(&self.root)?;
        let actual = Facts::from_metadata(&file.metadata()?);
        decide_root(self.facts(), actual).map_err(refused)?;
        Ok(Directory { file })
    }

    pub fn directory(&self, relative: &Path, create: bool, mode: u32) -> io::Result<Directory> {
        let mut directory = self.open_root()?;
        for component in safe_components(relative)? {
            let leaf = directory.leaf_os(&component)?;
            match leaf.open_directory() {
                Ok(next) => directory = next,
                Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                    match leaf.mkdir(mode) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                    directory = leaf.open_directory()?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(directory)
    }

    pub fn leaf(&self, relative: &Path, create_parents: bool, mode: u32) -> io::Result<Leaf> {
        let components = safe_components(relative)?;
        let Some((name, parents)) = components.split_last() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"));
        };
        let mut directory = self.open_root()?;
        for component in parents {
            let leaf = directory.leaf_os(component)?;
            match leaf.open_directory() {
                Ok(next) => directory = next,
                Err(error) if create_parents && error.kind() == io::ErrorKind::NotFound => {
                    match leaf.mkdir(mode) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                    directory = leaf.open_directory()?;
                }
                Err(error) => return Err(error),
            }
        }
        directory.leaf_os(name)
    }

    pub fn open_regular(&self, relative: &Path, checked: Option<Facts>) -> io::Result<(File, Facts)> {
        self.leaf(relative, false, 0)?.open_regular(checked)
    }

    /// Background, plan, preview and sync read: no followed component, no placeholder
    /// materialisation, a byte cap, and one retry when a benign writer overlaps the read.
    pub fn read_bounded(&self, relative: &Path, at_most: u64) -> Result<Vec<u8>, ReadError> {
        self.read_bounded_versioned(relative, at_most).map(|(bytes, _)| bytes)
    }

    pub fn read_bounded_versioned(
        &self,
        relative: &Path,
        at_most: u64,
    ) -> Result<(Vec<u8>, Facts), ReadError> {
        let checked = self.inspect(relative)?;
        self.read_bounded_checked_versioned(relative, checked, at_most)
    }

    /// The background reader after the caller has made a decision from `checked`. A retry takes
    /// fresh facts, because the first attempt proved that its version did not stay stable.
    pub fn read_bounded_checked(&self, relative: &Path, checked: Facts, at_most: u64) -> Result<Vec<u8>, ReadError> {
        self.read_bounded_checked_versioned(relative, checked, at_most)
            .map(|(bytes, _)| bytes)
    }

    fn read_bounded_checked_versioned(
        &self,
        relative: &Path,
        checked: Facts,
        at_most: u64,
    ) -> Result<(Vec<u8>, Facts), ReadError> {
        #[cfg(target_os = "macos")]
        let policy = crate::platform::macos::dataless::MacDatalessFilePolicy;
        #[cfg(not(target_os = "macos"))]
        let policy = crate::platform::PortableDatalessFilePolicy;
        self.read_bounded_checked_versioned_with_policy(relative, checked, at_most, &policy)
    }

    pub(crate) fn read_bounded_checked_with_policy(
        &self,
        relative: &Path,
        checked: Facts,
        at_most: u64,
        policy: &dyn crate::platform::DatalessFilePolicy,
    ) -> Result<Vec<u8>, ReadError> {
        self.read_bounded_checked_versioned_with_policy(relative, checked, at_most, policy)
            .map(|(bytes, _)| bytes)
    }

    fn read_bounded_checked_versioned_with_policy(
        &self,
        relative: &Path,
        checked: Facts,
        at_most: u64,
        policy: &dyn crate::platform::DatalessFilePolicy,
    ) -> Result<(Vec<u8>, Facts), ReadError> {
        let mut first = Some(checked);
        let (bytes, facts) = read_stable(
            || {
                let checked = match first.take() {
                    Some(checked) => checked,
                    None => self.inspect(relative)?,
                };
                if checked.kind != EntryKind::Regular {
                    return Err(ReadError::Io(refused(Refusal::NotRegular)));
                }
                if checked.len > at_most {
                    return Err(ReadError::TooLarge);
                }
                if checked.is_dataless() {
                    return Err(ReadError::NotDownloaded);
                }
                let (file, actual) = self.open_regular(relative, Some(checked))?;
                if actual.len > at_most {
                    return Err(ReadError::TooLarge);
                }
                if actual.is_dataless() {
                    return Err(ReadError::NotDownloaded);
                }
                Ok((file, actual))
            },
            at_most.saturating_add(1),
            |reader, bytes| {
                policy.read_to_end(reader, bytes).map(|_| ()).map_err(|error| {
                    #[cfg(unix)]
                    if error.raw_os_error() == Some(libc::EDEADLK) {
                        return ReadError::NotDownloaded;
                    }
                    ReadError::Io(error)
                })
            },
        )?;
        if bytes.len() as u64 > at_most {
            return Err(ReadError::TooLarge);
        }
        Ok((bytes, facts))
    }

    /// Read a vault file named by the command the user is executing. The descriptor walk and cap
    /// stay strict, but normal I/O may materialise a cloud placeholder because that named file is
    /// what the user asked Dibs to use.
    pub fn read_user_named_bounded(&self, relative: &Path, at_most: u64) -> Result<Vec<u8>, ReadError> {
        self.read_user_named_bounded_versioned(relative, at_most)
            .map(|(bytes, _)| bytes)
    }

    pub fn read_user_named_bounded_versioned(
        &self,
        relative: &Path,
        at_most: u64,
    ) -> Result<(Vec<u8>, Facts), ReadError> {
        let was_dataless = std::cell::Cell::new(false);
        let (bytes, facts) = read_stable(
            || {
                let checked = self.inspect(relative)?;
                if checked.kind != EntryKind::Regular {
                    return Err(ReadError::Io(refused(Refusal::NotRegular)));
                }
                if checked.len > at_most {
                    return Err(ReadError::TooLarge);
                }
                let (file, actual) = self.open_regular(relative, Some(checked))?;
                was_dataless.set(actual.is_dataless());
                Ok((file, actual))
            },
            at_most.saturating_add(1),
            |reader, bytes| {
                reader.read_to_end(bytes).map(|_| ()).map_err(|error| {
                    if was_dataless.get() {
                        ReadError::NotDownloaded
                    } else {
                        ReadError::Io(error)
                    }
                })
            },
        )?;
        if bytes.len() as u64 > at_most {
            return Err(ReadError::TooLarge);
        }
        Ok((bytes, facts))
    }

    pub fn open_append(&self, relative: &Path) -> io::Result<(File, Facts)> {
        self.leaf(relative, false, 0)?.open_append()
    }

    pub fn create_new(&self, relative: &Path, parents: bool, mode: u32) -> io::Result<File> {
        self.leaf(relative, parents, 0o777)?.create_new(mode)
    }

    pub fn inspect(&self, relative: &Path) -> io::Result<Facts> {
        self.leaf(relative, false, 0)?.inspect()
    }

    pub fn entries(&self, relative: &Path) -> io::Result<Vec<Entry>> {
        self.directory(relative, false, 0)?.entries()
    }

    /// Enumerate at most `limit` names. `None` means another name existed, so callers can refuse
    /// without reading or stating the rest of an attacker-controlled directory.
    pub fn entries_bounded(&self, relative: &Path, limit: usize) -> io::Result<Option<EntryBatch>> {
        self.directory(relative, false, 0)?.entries_bounded(limit)
    }

    /// Bind the directory just created below this anchor. `created_facts` came from a descriptor
    /// opened immediately after `mkdirat`; the descriptor opened here must still name that exact
    /// directory, and it must still be empty before any history bytes are written.
    pub fn created_child(&self, relative: &Path, created: &Leaf, created_facts: Facts) -> io::Result<Self> {
        let root = self.root.join(relative);
        let directory = created.open_directory().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("the new export folder {} could not be anchored: {error}", root.display()),
            )
        })?;
        Self::from_created_directory(root, directory, created_facts)
    }

    /// Create and bind one child in a parent that grants search and write but not directory reads,
    /// as a Drop Box does. `mkdirat` and the following `openat` use the same held parent descriptor.
    #[cfg(unix)]
    pub fn create_child_at(parent: &Path, relative: &Path, mode: u32) -> io::Result<Self> {
        let components = safe_components(relative)?;
        if components.len() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a created child must have one path component",
            ));
        }
        let root = fs::canonicalize(parent)?;
        let expected = Facts::from_metadata(&fs::symlink_metadata(&root)?);
        let file = open_search_directory_no_follow(&root)?;
        let actual = Facts::from_metadata(&file.metadata()?);
        decide_root(expected, actual).map_err(refused)?;
        let directory = Directory { file };
        let leaf = directory.leaf_os(&components[0])?;
        let created_facts = leaf.mkdir_tracked(mode)?;
        let bound = (|| {
            let child = leaf.open_directory().map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("the new export folder {} could not be anchored: {error}", root.join(relative).display()),
                )
            })?;
            Self::from_created_directory(root.join(relative), child, created_facts)
        })();
        match bound {
            Ok(anchor) => Ok(anchor),
            Err(error) => Err(cleanup_created_directory(&leaf, error)),
        }
    }

    #[cfg(unix)]
    fn from_created_directory(root: PathBuf, directory: Directory, created_facts: Facts) -> io::Result<Self> {
        let facts = Facts::from_metadata(&directory.file.metadata()?);
        if facts.kind != EntryKind::Directory {
            return Err(refused(Refusal::RootNotDirectory));
        }
        if facts.identity != created_facts.identity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the new export folder {} was replaced before Dibs could use it", root.display()),
            ));
        }
        if !directory.names()?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the new export folder {} was replaced before Dibs could use it", root.display()),
            ));
        }
        let anchor = Self { root, identity: facts.identity };
        drop(directory);
        drop(anchor.open_root()?);
        Ok(anchor)
    }

    /// Remove every entry beneath this anchor by descriptor. Links and special entries are
    /// unlinked as entries and never opened.
    pub fn clear(&self) -> io::Result<()> {
        fn clear_directory(directory: &Directory) -> io::Result<()> {
            #[cfg(unix)]
            for name in directory.names()? {
                let leaf = directory.leaf_cstr(&name)?;
                if leaf.inspect()?.kind == EntryKind::Directory {
                    let child = leaf.open_directory()?;
                    clear_directory(&child)?;
                    leaf.remove_directory()?;
                } else {
                    leaf.unlink()?;
                }
            }
            #[cfg(not(unix))]
            let _ = directory;
            Ok(())
        }
        clear_directory(&self.open_root()?)
    }
}

#[cfg(unix)]
fn cleanup_created_directory(leaf: &Leaf, error: io::Error) -> io::Error {
    match leaf.remove_directory() {
        Ok(()) => error,
        Err(cleanup) if cleanup.kind() == io::ErrorKind::NotFound => error,
        Err(cleanup) => io::Error::new(
            error.kind(),
            format!("{error}; the empty export folder could not be removed: {cleanup}"),
        ),
    }
}

/// A selected file, represented by its canonical parent anchor, leaf, and checked identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedFile {
    anchor: Anchor,
    relative: PathBuf,
    canonical: PathBuf,
    facts: Facts,
}

impl CheckedFile {
    pub fn check(path: &Path) -> io::Result<Self> {
        let canonical = fs::canonicalize(path)?;
        let metadata = fs::metadata(&canonical)?;
        Self::from_canonical(canonical, &metadata)
    }

    /// Build from a canonical path and the metadata already checked by a consumer. This keeps
    /// file-row disk accounting in its one home without duplicating the walker.
    pub fn from_canonical(canonical: PathBuf, metadata: &Metadata) -> io::Result<Self> {
        let facts = Facts::from_metadata(metadata);
        if facts.kind != EntryKind::Regular {
            return Err(refused(Refusal::NotRegular));
        }
        let parent = canonical
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the file has no parent folder"))?;
        let relative = canonical
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the file has no name"))?
            .into();
        Ok(Self { anchor: Anchor::open(parent)?, relative, canonical, facts })
    }

    pub fn open(&self) -> io::Result<File> {
        self.anchor.open_regular(&self.relative, Some(self.facts)).map(|(file, _)| file)
    }

    pub fn canonical(&self) -> &Path {
        &self.canonical
    }

    pub fn facts(&self) -> Facts {
        self.facts
    }
}

/// Read one configuration file after resolving its complete path once. This is deliberately
/// different from a background tree walk: users commonly symlink `.obsidian` or one plugin folder
/// to shared settings. The resolved file still has to remain one bounded regular inode while read.
pub fn read_config_bounded(path: &Path, at_most: u64) -> Result<Vec<u8>, ReadError> {
    read_config_bounded_versioned(path, at_most).map(|(bytes, _)| bytes)
}

fn read_config_bounded_versioned(path: &Path, at_most: u64) -> Result<(Vec<u8>, ReadStamp), ReadError> {
    let selected = CheckedFile::check(path)?;
    let mut first = Some(selected.facts);
    let (bytes, facts) = read_stable(
        || {
            let checked = match first.take() {
                Some(checked) => checked,
                None => selected.anchor.inspect(&selected.relative)?,
            };
            if checked.kind != EntryKind::Regular {
                return Err(ReadError::Io(refused(Refusal::NotRegular)));
            }
            if checked.len > at_most {
                return Err(ReadError::TooLarge);
            }
            selected
                .anchor
                .open_regular(&selected.relative, Some(checked))
                .map_err(ReadError::from)
        },
        at_most.saturating_add(1),
        |reader, bytes| reader.read_to_end(bytes).map(|_| ()).map_err(ReadError::from),
    )?;
    if bytes.len() as u64 > at_most {
        return Err(ReadError::TooLarge);
    }
    let stamp = ReadStamp::from_selected(&selected, path.to_path_buf(), facts);
    Ok((bytes, stamp))
}

/// Read intentional symlinked configuration below an already-selected root. The config path may
/// resolve once, but the selected root must have the same identity before and after that read.
pub fn read_config_bounded_anchored(
    anchor: &Anchor,
    relative: &Path,
    at_most: u64,
) -> Result<Vec<u8>, ReadError> {
    read_config_bounded_anchored_versioned(anchor, relative, at_most).map(|(bytes, _)| bytes)
}

pub fn read_config_bounded_anchored_versioned(
    anchor: &Anchor,
    relative: &Path,
    at_most: u64,
) -> Result<(Vec<u8>, ReadStamp), ReadError> {
    drop(safe_components(relative)?);
    drop(anchor.open_root()?);
    let result = read_config_bounded_versioned(&anchor.root().join(relative), at_most);
    let root_after = anchor.open_root();
    match (result, root_after) {
        (_, Err(error)) => Err(ReadError::Io(error)),
        (result, Ok(root)) => {
            drop(root);
            result
        }
    }
}

/// One descriptor reached by the audited walk. It exists only for an operation or short batch.
#[derive(Debug)]
pub struct Directory {
    file: File,
}

impl Directory {
    pub fn from_file(file: File) -> Self {
        Self { file }
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn into_file(self) -> File {
        self.file
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self { file: self.file.try_clone()? })
    }

    pub fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    pub fn leaf(&self, name: &str) -> io::Result<Leaf> {
        self.leaf_os(name.as_ref())
    }

    fn leaf_os(&self, name: &std::ffi::OsStr) -> io::Result<Leaf> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = CString::new(name.as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path component contains NUL"))?;
            Ok(Leaf { directory: self.file.try_clone()?, name })
        }
        #[cfg(not(unix))]
        {
            let _ = name;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    #[cfg(unix)]
    pub(crate) fn leaf_cstr(&self, name: &CStr) -> io::Result<Leaf> {
        Ok(Leaf { directory: self.file.try_clone()?, name: name.to_owned() })
    }

    #[cfg(unix)]
    pub fn names(&self) -> io::Result<Vec<CString>> {
        self.names_bounded_with(usize::MAX, || {}).map(|(names, _)| names)
    }

    #[cfg(unix)]
    fn names_bounded_with(
        &self,
        limit: usize,
        mut saw_name: impl FnMut(),
    ) -> io::Result<(Vec<CString>, bool)> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // A dup would share the original descriptor's directory offset. Opening `.` relative to
        // it creates a new open-file description, so every listing starts at the beginning and
        // leaves this Directory and its clones untouched.
        let descriptor = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if descriptor < 0 {
            return Err(map_walk_error(io::Error::last_os_error()));
        }
        let opened = unsafe { File::from_raw_fd(descriptor) };
        let stream = unsafe { libc::fdopendir(opened.as_raw_fd()) };
        if stream.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::mem::forget(opened);
        let mut names = Vec::new();
        let mut over_limit = false;
        let mut read_error = None;
        loop {
            clear_errno();
            let entry = unsafe { libc::readdir(stream) };
            if entry.is_null() {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(0) {
                    read_error = Some(error);
                }
                break;
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            saw_name();
            if names.len() == limit {
                over_limit = true;
                break;
            }
            names.push(name.to_owned());
        }
        let close_result = unsafe { libc::closedir(stream) };
        if let Some(error) = read_error {
            return Err(error);
        }
        if close_result == 0 { Ok((names, over_limit)) } else { Err(io::Error::last_os_error()) }
    }

    pub fn entries(&self) -> io::Result<Vec<Entry>> {
        #[cfg(unix)]
        {
            self.entries_from_names(self.names()?)
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    #[cfg(unix)]
    fn entries_from_names(&self, names: Vec<CString>) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for name in names {
            let facts = match self.leaf_cstr(&name)?.inspect() {
                Ok(facts) => facts,
                // `readdir` is a snapshot of names, not a promise that each one still exists.
                // Sync clients rename temporaries constantly; a vanished neighbour does not make
                // the directory, or every stable object in it, disappear.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            entries.push(Entry { name: String::from_utf8_lossy(name.to_bytes()).into_owned(), facts });
        }
        Ok(entries)
    }

    #[cfg(all(test, unix))]
    fn entries_after_names(&self, after_names: impl FnOnce()) -> io::Result<Vec<Entry>> {
        let names = self.names()?;
        after_names();
        self.entries_from_names(names)
    }

    pub fn entries_bounded(&self, limit: usize) -> io::Result<Option<EntryBatch>> {
        self.entries_bounded_with(limit, || {})
    }

    fn entries_bounded_with(
        &self,
        limit: usize,
        mut saw_name: impl FnMut(),
    ) -> io::Result<Option<EntryBatch>> {
        #[cfg(unix)]
        {
            let (names, over_limit) = self.names_bounded_with(limit, &mut saw_name)?;
            if over_limit {
                return Ok(None);
            }
            let scanned = names.len();
            self.entries_from_names(names)
                .map(|entries| Some(EntryBatch { entries, scanned }))
        }
        #[cfg(not(unix))]
        {
            let _ = (limit, &mut saw_name);
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryBatch {
    pub entries: Vec<Entry>,
    /// Names consumed from the directory stream, including entries that vanished before `fstatat`.
    pub scanned: usize,
}

pub struct Leaf {
    #[cfg(unix)]
    directory: File,
    #[cfg(unix)]
    name: CString,
}

impl Leaf {
    pub fn parent(&self) -> &File {
        #[cfg(unix)]
        return &self.directory;
        #[cfg(not(unix))]
        panic!("descriptor-relative files require Unix")
    }

    pub fn open_directory(&self) -> io::Result<Directory> {
        #[cfg(unix)]
        {
            let file = self.open_raw(libc::O_RDONLY | libc::O_DIRECTORY)?;
            let facts = Facts::from_metadata(&file.metadata()?);
            if facts.kind != EntryKind::Directory {
                return Err(refused(Refusal::UnsafeAncestor));
            }
            Ok(Directory { file })
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn open_regular(&self, checked: Option<Facts>) -> io::Result<(File, Facts)> {
        #[cfg(unix)]
        {
            let file = self.open_raw(libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY)?;
            let facts = Facts::from_metadata(&file.metadata()?);
            decide_file(checked, facts).map_err(refused)?;
            Ok((file, facts))
        }
        #[cfg(not(unix))]
        {
            let _ = checked;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn open_append(&self) -> io::Result<(File, Facts)> {
        #[cfg(unix)]
        {
            let file = self.open_raw(libc::O_RDWR | libc::O_APPEND | libc::O_NONBLOCK | libc::O_NOCTTY)?;
            let facts = Facts::from_metadata(&file.metadata()?);
            decide_file(None, facts).map_err(refused)?;
            Ok((file, facts))
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn open_write(&self) -> io::Result<(File, Facts)> {
        #[cfg(unix)]
        {
            let file = self.open_raw(libc::O_WRONLY | libc::O_NONBLOCK | libc::O_NOCTTY)?;
            let facts = Facts::from_metadata(&file.metadata()?);
            decide_file(None, facts).map_err(refused)?;
            Ok((file, facts))
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn create_new(&self, mode: u32) -> io::Result<File> {
        #[cfg(unix)]
        {
            let file = self.open_raw_mode(
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NONBLOCK | libc::O_NOCTTY,
                mode,
            )?;
            let facts = Facts::from_metadata(&file.metadata()?);
            decide_file(None, facts).map_err(refused)?;
            Ok(file)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn inspect(&self) -> io::Result<Facts> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            let result = unsafe {
                libc::fstatat(
                    self.directory.as_raw_fd(),
                    self.name.as_ptr(),
                    &mut stat,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if result == 0 { Ok(Facts::from_stat(&stat)) } else { Err(map_walk_error(io::Error::last_os_error())) }
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn exists(&self) -> io::Result<bool> {
        match self.inspect() {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn mkdir(&self, mode: u32) -> io::Result<()> {
        self.mkdir_tracked(mode).map(drop)
    }

    /// Create this directory, open it from the same held parent, and take its identity from that
    /// descriptor. `mkdirat` reports no identity. On a local volume the descriptor must belong to
    /// this account and expose no group or other permissions, closing the only cross-account race
    /// between creation and opening; network volumes keep their own access-control semantics.
    pub fn mkdir_tracked(&self, mode: u32) -> io::Result<Facts> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let private = mode & 0o077 == 0;
            #[cfg(target_os = "macos")]
            let mode = u16::try_from(mode)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a directory mode does not fit macOS"))?;
            let result = unsafe { libc::mkdirat(self.directory.as_raw_fd(), self.name.as_ptr(), mode) };
            if result != 0 {
                return Err(map_walk_error(io::Error::last_os_error()));
            }
            let opened = self.open_directory().and_then(|directory| {
                if private {
                    validate_created_directory(&directory.file)?;
                }
                let metadata = directory.file.metadata()?;
                Ok(Facts::from_metadata(&metadata))
            });
            match opened {
                Ok(facts) => Ok(facts),
                Err(error) => {
                    let _ = self.remove_directory();
                    Err(error)
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn unlink(&self) -> io::Result<()> {
        self.unlink_with(0)
    }

    pub fn sync_parent(&self) -> io::Result<()> {
        #[cfg(unix)]
        return self.directory.sync_all();
        #[cfg(not(unix))]
        Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
    }

    pub fn remove_directory(&self) -> io::Result<()> {
        #[cfg(unix)]
        return self.unlink_with(libc::AT_REMOVEDIR);
        #[cfg(not(unix))]
        Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
    }

    pub fn rename_to(&self, destination: &Leaf) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let result = unsafe {
                libc::renameat(
                    self.directory.as_raw_fd(),
                    self.name.as_ptr(),
                    destination.directory.as_raw_fd(),
                    destination.name.as_ptr(),
                )
            };
            if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        }
        #[cfg(not(unix))]
        {
            let _ = destination;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    pub fn rename_exclusive_to(&self, destination: &Leaf) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        let result = {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::renameatx_np(
                    self.directory.as_raw_fd(),
                    self.name.as_ptr(),
                    destination.directory.as_raw_fd(),
                    destination.name.as_ptr(),
                    libc::RENAME_EXCL,
                )
            }
        };
        #[cfg(target_os = "linux")]
        let result = {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::renameat2(
                    self.directory.as_raw_fd(),
                    self.name.as_ptr(),
                    destination.directory.as_raw_fd(),
                    destination.name.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            }
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let result = -1;
        if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    pub fn hard_link_to(&self, destination: &Leaf) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let result = unsafe {
                libc::linkat(
                    self.directory.as_raw_fd(),
                    self.name.as_ptr(),
                    destination.directory.as_raw_fd(),
                    destination.name.as_ptr(),
                    0,
                )
            };
            if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        }
        #[cfg(not(unix))]
        {
            let _ = destination;
            Err(io::Error::new(io::ErrorKind::Unsupported, "descriptor-relative files require Unix"))
        }
    }

    #[cfg(unix)]
    fn open_raw(&self, flags: libc::c_int) -> io::Result<File> {
        self.open_raw_mode(flags, 0)
    }

    #[cfg(unix)]
    fn open_raw_mode(&self, flags: libc::c_int, mode: u32) -> io::Result<File> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let descriptor = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                self.name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                mode,
            )
        };
        if descriptor < 0 {
            Err(map_walk_error(io::Error::last_os_error()))
        } else {
            Ok(unsafe { File::from_raw_fd(descriptor) })
        }
    }

    #[cfg(unix)]
    fn unlink_with(&self, flags: libc::c_int) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let result = unsafe { libc::unlinkat(self.directory.as_raw_fd(), self.name.as_ptr(), flags) };
        if result == 0 { Ok(()) } else { Err(map_walk_error(io::Error::last_os_error())) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub facts: Facts,
}

fn safe_components(path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) if !name.is_empty() => out.push(name.to_owned()),
            Component::CurDir => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path must stay beneath the chosen folder",
                ));
            }
        }
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn clear_errno() {
    // SAFETY: libc exposes this thread's errno slot; writing zero is the documented way to
    // distinguish readdir EOF from an error after it returns null.
    unsafe { *libc::__errno_location() = 0 };
}

#[cfg(target_os = "macos")]
fn clear_errno() {
    // SAFETY: as above; Darwin names the thread-local accessor `__error`.
    unsafe { *libc::__error() = 0 };
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn clear_errno() {
    // Dibs ships this descriptor walker on macOS and exercises it on Linux builders. Keep other
    // Unix targets compiling without pretending their libc errno accessor has either spelling.
}

#[cfg(unix)]
fn open_search_directory_no_follow(path: &Path) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path contains NUL"))?;
    #[cfg(target_os = "macos")]
    let access = libc::O_SEARCH;
    #[cfg(target_os = "linux")]
    let access = libc::O_PATH | libc::O_DIRECTORY;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let access = libc::O_RDONLY | libc::O_DIRECTORY;
    // SAFETY: `path` is NUL-terminated and remains alive for the call. The returned descriptor is
    // owned by `File`; these flags grant directory search only and refuse a final symlink.
    let descriptor = unsafe { libc::open(path.as_ptr(), access | libc::O_CLOEXEC | libc::O_NOFOLLOW) };
    if descriptor < 0 {
        Err(map_walk_error(io::Error::last_os_error()))
    } else {
        Ok(unsafe { File::from_raw_fd(descriptor) })
    }
}

#[cfg(unix)]
fn open_path_no_follow(path: &Path, flags: libc::c_int) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    options.custom_flags(flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    options.open(path).map_err(map_walk_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn root_and_file_decisions_are_pure_and_name_the_refusal() {
        let root = Facts {
            identity: Identity { device: 1, inode: 2 },
            kind: EntryKind::Directory,
            len: 0,
            modified: None,
            changed: None,
            links: 1,
            flags: 0,
        };
        let replacement = Facts { identity: Identity { device: 1, inode: 3 }, ..root };
        assert_eq!(decide_root(root, replacement), Err(Refusal::RootChanged));
        let file = Facts { kind: EntryKind::Regular, len: 4, ..root };
        assert_eq!(decide_file(Some(file), Facts { len: 5, ..file }), Err(Refusal::FileChanged));
        assert_eq!(
            Refusal::RootChanged.to_string(),
            "the selected item was replaced after Dibs checked it; select it again"
        );
        assert_eq!(
            Refusal::UnsafeAncestor.to_string(),
            "a checked path changed to a link or a file; nothing was read or written; select the item again"
        );
    }

    #[test]
    fn only_a_local_volume_with_working_ownership_requires_this_accounts_owner() {
        const LOCAL: u64 = 1;
        const IGNORE_OWNERSHIP: u64 = 2;
        assert!(local_owner_required(LOCAL, LOCAL, IGNORE_OWNERSHIP));
        assert!(!local_owner_required(LOCAL | IGNORE_OWNERSHIP, LOCAL, IGNORE_OWNERSHIP));
        assert!(!local_owner_required(0, LOCAL, IGNORE_OWNERSHIP));
    }

    #[test]
    fn a_private_local_export_refuses_foreign_ownership_and_open_permissions() {
        assert!(validate_private_directory(true, 501, 501, 0o700).is_ok());
        let foreign = validate_private_directory(true, 502, 501, 0o700).unwrap_err();
        assert!(foreign.to_string().contains("owned by another account"), "{foreign}");
        let open = validate_private_directory(true, 501, 501, 0o755).unwrap_err();
        assert!(open.to_string().contains("accessible to another account"), "{open}");

        // An ownership-disabled volume gives no account separation. R9G-6 is accepted here
        // explicitly; network and ownership-disabled filesystems must supply their own controls.
        assert!(validate_private_directory(false, 502, 501, 0o755).is_ok());
    }

    #[test]
    #[ignore = "owner: automatically accept a remounted Nest only after choosing a durable volume identity stronger than inode equality"]
    fn owner_may_choose_to_accept_the_same_inode_after_a_volume_remount() {
        // A changed st_dev can be a legitimate replug, but the same inode number on another
        // filesystem can also be an unrelated replacement. This desired convenience stays red
        // until the product has a durable volume UUID that distinguishes those states.
        let selected = Facts {
            identity: Identity { device: 41, inode: 9 },
            kind: EntryKind::Directory,
            len: 0,
            modified: None,
            changed: None,
            links: 1,
            flags: 0,
        };
        let remounted = Facts {
            identity: Identity { device: 52, inode: 9 },
            ..selected
        };

        assert_eq!(decide_root(selected, remounted), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn an_anchor_accepts_a_chosen_symlink_but_never_a_later_root_or_parent_link() {
        let holder = tempfile::tempdir().unwrap();
        let root = holder.path().join("root");
        let linked = holder.path().join("linked");
        let outside = holder.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder/file"), b"inside").unwrap();
        fs::write(outside.join("file"), b"outside").unwrap();
        std::os::unix::fs::symlink(&root, &linked).unwrap();
        let anchor = Anchor::open(&linked).unwrap();
        let (mut file, _) = anchor.open_regular(Path::new("folder/file"), None).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"inside");

        fs::rename(root.join("folder"), root.join("folder-old")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("folder")).unwrap();
        let parent_error = anchor.open_regular(Path::new("folder/file"), None).unwrap_err();
        assert!(parent_error.to_string().contains("changed to a link or a file"), "{parent_error}");

        fs::rename(&root, holder.path().join("root-old")).unwrap();
        fs::create_dir(&root).unwrap();
        let root_error = anchor.open_root().unwrap_err();
        assert!(root_error.to_string().contains("select it again"), "{root_error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_replaced_by_a_regular_file_maps_enotdir_to_the_same_visible_refusal() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("folder/file"), b"inside").unwrap();
        let anchor = Anchor::open(root.path()).unwrap();
        fs::remove_file(root.path().join("folder/file")).unwrap();
        fs::remove_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("folder"), b"not a directory").unwrap();

        let error = anchor.open_regular(Path::new("folder/file"), None).unwrap_err();

        assert!(error.to_string().contains("changed to a link or a file"), "{error}");
        assert!(error.to_string().contains("nothing was read or written"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_vanishes_after_readdir_does_not_hide_stable_neighbours() {
        // Sync clients rename temporary files while a Nest listing is in progress. One stale
        // readdir name is not evidence that the directory or its stable objects disappeared.
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("stable-a"), b"a").unwrap();
        fs::write(root.path().join("vanishes"), b"gone").unwrap();
        fs::write(root.path().join("stable-b"), b"b").unwrap();
        let directory = Anchor::open(root.path()).unwrap().open_root().unwrap();

        let entries = directory
            .entries_after_names(|| fs::remove_file(root.path().join("vanishes")).unwrap())
            .expect("a stale name is skipped");
        let names: std::collections::BTreeSet<_> = entries.into_iter().map(|entry| entry.name).collect();

        assert_eq!(names, ["stable-a".to_owned(), "stable-b".to_owned()].into_iter().collect());
    }

    #[cfg(unix)]
    #[test]
    fn every_directory_listing_starts_at_the_beginning() {
        // `dup` shares a directory offset. A helper that feeds `fdopendir` a dup silently makes
        // the second listing, and every clone after the first, look empty.
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("one"), b"1").unwrap();
        fs::write(root.path().join("two"), b"2").unwrap();
        let directory = Anchor::open(root.path()).unwrap().open_root().unwrap();
        let clone = directory.try_clone().unwrap();
        let names = |directory: &Directory| -> std::collections::BTreeSet<_> {
            directory
                .names()
                .unwrap()
                .into_iter()
                .map(|name| String::from_utf8_lossy(name.as_bytes()).into_owned())
                .collect()
        };
        let expected: std::collections::BTreeSet<_> =
            ["one".to_owned(), "two".to_owned()].into_iter().collect();

        assert_eq!(names(&directory), expected);
        assert_eq!(names(&directory), expected, "a second listing inherited EOF");
        assert_eq!(names(&clone), expected, "a cloned Directory inherited EOF");
    }

    #[cfg(unix)]
    #[test]
    fn a_bounded_listing_stops_after_the_first_name_past_its_limit() {
        // The limit bounds the syscalls and allocations, not merely the number returned after a
        // full scan. One extra name proves the directory is too large; the rest stay untouched.
        let root = tempfile::tempdir().unwrap();
        for index in 0..20 {
            fs::write(root.path().join(format!("entry-{index:02}")), b"x").unwrap();
        }
        let directory = Anchor::open(root.path()).unwrap().open_root().unwrap();
        let mut names_seen = 0;

        let result = directory.entries_bounded_with(10, || names_seen += 1).unwrap();

        assert!(result.is_none(), "twenty entries fit beneath a limit of ten");
        assert_eq!(names_seen, 11, "the listing read past the first name that proves the limit");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_before_read_and_a_grown_checked_file_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("pipe");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let anchor = Anchor::open(root.path()).unwrap();
        let fifo_error = anchor.open_regular(Path::new("pipe"), None).unwrap_err();
        assert!(fifo_error.to_string().contains("not a regular file"), "{fifo_error}");

        fs::write(root.path().join("file"), b"one").unwrap();
        let checked = anchor.inspect(Path::new("file")).unwrap();
        fs::OpenOptions::new().append(true).open(root.path().join("file")).unwrap().write_all(b" two").unwrap();
        let grown_error = anchor.open_regular(Path::new("file"), Some(checked)).unwrap_err();
        assert!(grown_error.to_string().contains("changed after Dibs checked"), "{grown_error}");
    }

    #[derive(Debug)]
    struct SameLengthEditsDuringRead {
        path: PathBuf,
        replacements: Vec<&'static [u8]>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::platform::DatalessFilePolicy for SameLengthEditsDuringRead {
        fn read_to_end(&self, reader: &mut dyn Read, bytes: &mut Vec<u8>) -> io::Result<usize> {
            use std::sync::atomic::Ordering;

            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let start = bytes.len();
            if let Some(replacement) = self.replacements.get(call) {
                let mut first_half = [0; 4];
                let read = reader.read(&mut first_half)?;
                bytes.extend_from_slice(&first_half[..read]);
                fs::write(&self.path, replacement)?;
            }
            reader.read_to_end(bytes)?;
            Ok(bytes.len() - start)
        }
    }

    #[test]
    fn a_same_length_edit_during_a_read_is_retried_once() {
        // R15G-4: an editor can rewrite the held inode without changing its length. Returning the
        // first half of the old note and the second half of the new one would invent note text.
        use std::sync::atomic::Ordering;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note.md");
        fs::write(&path, b"AAAA1111").unwrap();
        let anchor = Anchor::open(root.path()).unwrap();
        let policy = SameLengthEditsDuringRead {
            path,
            replacements: vec![b"BBBB2222"],
            calls: std::sync::atomic::AtomicUsize::new(0),
        };

        let bytes = anchor
            .read_bounded_checked_with_policy(
                Path::new("note.md"),
                anchor.inspect(Path::new("note.md")).unwrap(),
                8,
                &policy,
            )
            .unwrap();

        assert_eq!(bytes, b"BBBB2222", "the reader returned bytes from two versions");
        assert_eq!(policy.calls.load(Ordering::SeqCst), 2, "the changed read was not retried exactly once");
    }

    #[test]
    fn two_same_length_edits_are_reported_after_one_retry() {
        // The retry is bounded: a note that changes through both attempts reaches the caller rather
        // than becoming a torn index, template, config value, or Ask attachment.
        use std::sync::atomic::Ordering;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note.md");
        fs::write(&path, b"AAAA1111").unwrap();
        let anchor = Anchor::open(root.path()).unwrap();
        let policy = SameLengthEditsDuringRead {
            path,
            replacements: vec![b"BBBB2222", b"CCCC3333"],
            calls: std::sync::atomic::AtomicUsize::new(0),
        };

        let error = anchor
            .read_bounded_checked_with_policy(
                Path::new("note.md"),
                anchor.inspect(Path::new("note.md")).unwrap(),
                8,
                &policy,
            )
            .unwrap_err();

        assert!(error.to_string().contains("changed while Dibs was reading"), "{error}");
        assert_eq!(policy.calls.load(Ordering::SeqCst), 2, "the unstable read was retried more than once");
    }

    #[test]
    fn a_user_named_read_may_materialise_the_file_that_background_work_refuses() {
        // Review-15's three-reader amendment: only the explicit command reader omits the
        // materialisation-off policy. The fake's EDEADLK makes the distinction visible on Linux.
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("note.md"), b"cloud bytes").unwrap();
        let anchor = Anchor::open(root.path()).unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();
        policy.fail_next_read();
        let checked = anchor.inspect(Path::new("note.md")).unwrap();

        assert!(matches!(
            anchor.read_bounded_checked_with_policy(Path::new("note.md"), checked, 64, &policy),
            Err(ReadError::NotDownloaded)
        ));
        assert_eq!(anchor.read_user_named_bounded(Path::new("note.md"), 64).unwrap(), b"cloud bytes");
        assert_eq!(policy.read_count(), 1, "the user-named read installed the background policy");
    }

    #[cfg(target_os = "linux")]
    fn descriptors_under(path: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|entry| fs::read_link(entry.path()).ok())
            .filter(|target| target.starts_with(path))
            .count()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_anchor_and_completed_operations_retain_no_descriptor() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file"), b"bytes").unwrap();
        let canonical = root.path().canonicalize().unwrap();
        let anchor = Anchor::open(root.path()).unwrap();
        assert_eq!(descriptors_under(&canonical), 0);
        drop(anchor.open_regular(Path::new("file"), None).unwrap());
        assert_eq!(descriptors_under(&canonical), 0);
    }
}
