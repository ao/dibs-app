//! `LocalFolder`: the one shipped [`Nest`] implementation, and the only file
//! in `src/sync/` that names `std::fs`.
//!
//! `DIBS-M71` criterion 5: the number of backends reachable from any
//! user-facing control is exactly **1** and its name is `LocalFolder`. A
//! chooser with one option is a control that cannot do anything, so there is
//! no backend picker and `S3Compatible` is phase two for a user who has not
//! asked.
//!
//! # Portable, with its platform calls named
//!
//! Every production operation beneath the Nest uses [`crate::fs_anchor`]: the selected root is
//! resolved once, only its `(device, inode)` is retained, and each read, list, create, publish or
//! remove opens and verifies it for that short operation. During construction, `new` and
//! `with_provider` hold configuration without authority until `anchor_root` succeeds; production
//! and every real-folder test make that transition before using the Nest. Shape-specific sync
//! walks compose the shared [`Directory`] and [`Leaf`] primitives. This file keeps only provider
//! and volume calls that have no portable spelling: capability probing, [`volume_of`] (`statfs`,
//! `pathconf`) and the File Provider ignore attribute on an in-Nest staging folder.
//!
//! # PUBLISHING WITHOUT A HARD LINK (providers.md R9–R13, the orchestrator's ruling 5)
//!
//! A sealed object is published by an EXCLUSIVE RENAME of a whole temporary: atomic, `EEXIST` on an
//! existing name like `link(2)`, and — unlike a hard link — never two directory entries for one
//! file, which Box Drive refuses to sync [B5]; FAT, exFAT and SMB have no hard links at all
//! (measured, [N1]). Where the volume lacks it, the ladder of [`PublishMethod`] steps down, chosen
//! once per folder by a probe in the staging folder: a hard link then an unlink; on a network share
//! the final name created `O_EXCL`; on a local drive a check then a rename under a lock. Never a
//! plain `rename(2)`, which replaces silently. Measured on disk images of each filesystem by
//! `tests/sync_disk_images.rs`.
//!
//! And the temporary is STAGED OUTSIDE the Nest whenever this Mac's own folder for it is on the
//! Nest's volume (R12) — iCloud Drive and every `~/Library/CloudStorage` provider — so no `.tmp`
//! ever enters a folder Dropbox, Google Drive or Syncthing would upload. A Nest on another volume
//! stages inside, in this device's own `devices/<uuid>/staging.tmp/` (never at the root, which
//! every Mac would make: R15), marked for File Providers to ignore.
//!
//! # THE FOLDER IS NOT TRUSTED (the 0.4.0 security review, items #1, #4 and #14)
//!
//! Anyone who can write the folder — a shared Dropbox or OneDrive folder's other members, a NAS, a
//! sync client gone wrong — can put anything in it. Nobody without the secret can make an object
//! that OPENS (`sync/crypto.rs`), so what is left is what a file can do to a reader before it is
//! opened, and to a writer:
//!
//! * **No link is followed**, anywhere below the production root: not a blob whose path came from
//!   a record, not a directory on the way to one, not the staging directory a publish writes into,
//!   not this Mac's own device directory. Reads and mutations walk each component from the verified
//!   root with `openat`; leaf opens use `O_NOFOLLOW`. The path-only construction state is used only
//!   while configuration is assembled before `anchor_root`, never by an engine or real-folder test.
//! * **Nothing but a regular file is opened.** A FIFO's `open` waits for a writer; a device never
//!   ends. Neither is listed, both are refused on their `lstat`, and the open is `O_NONBLOCK` with
//!   its `fstat` checked, for one swapped in between.
//! * **Every read is bounded** ([`Nest::get_bounded`]), refused on the file's length before a byte
//!   is read; a sparse gigabyte at a retirement statement's name costs one `lstat`.
//! * **The walk enters only Dibs's own shapes** — `devices/<dir>/` and `devices/<dir>/blobs/`,
//!   and a provider's copy of either (`devices 2`, R17), listed under the copy's name for the engine
//!   to report — never a staging folder, and refuses a folder of more than [`MAX_LISTED_ENTRIES`].
//! * **A case-only rename** (`devices` → `Devices`) on a case-insensitive volume is the same
//!   directory, and is listed under Dibs's own lowercase name, so nothing stops; on a
//!   case-sensitive volume it is another directory, listed under its own name, which the engine
//!   recognises case-insensitively and reports rather than reading.
//!
//! What this file does **not** get to assume, measured rather than argued: that a volume has hard
//! links or an exclusive rename (exFAT has neither; FAT32 has the rename and no links), or that
//! either works inside a File Provider domain (providers.md §4, items 1–2: step 1 of the two-Mac
//! test plan measures it with a real provider and its web page).
//!
//! # No execute bit, ever
//!
//! `DIBS-M71` criterion 6 requires that no file `LocalFolder` writes carry an
//! execute bit, and the hazard is sourced against Google Drive — one of the
//! four providers the setup flow names. This file satisfies it **by
//! construction rather than by chmod**: [`std::fs::File::create`] and
//! `OpenOptions::create_new` never set an execute bit on any platform, so there
//! is no mode manipulation here. The assertion lives in
//! `src-tauri/tests/sync_nest.rs`, where reading a Unix mode bit is allowed, as do
//! the tests that plant links and FIFOs: the platform stays out of this file's
//! own tests.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::{Nest, NestError, NestObject, TempKey};
use crate::fs_anchor::{Anchor, Directory, Leaf};
use crate::sync::{keys, DeviceUuid, NestFolderReason, SyncError};

/// The most entries one listing walks before it refuses the folder: far past any Nest (a heavy
/// user's year is tens of thousands of segments and images), and short of a folder someone filled.
pub const MAX_LISTED_ENTRIES: usize = 1_000_000;

/// What a sync provider knows about a file that a filesystem does not say — the one part of a
/// folder transport that is iCloud's and not POSIX's.
///
/// A trait so the folder stays portable and so the faults are testable:
/// [`crate::sync::backend::fake::FakeCloud`] makes placeholders on demand and refuses any rung of
/// the publish ladder. The macOS implementation for a cloud folder is
/// `platform::macos::sync_support::ICloudFolder`: `SF_DATALESS` from `stat`, and a download asked
/// for the way the provider allows.
pub trait FolderProvider: Send + Sync + fmt::Debug {
    /// Whether the file is a placeholder whose bytes are not on this Mac (APFS "dataless").
    /// Path-only setup scans use this before a Nest has an identity anchor.
    fn is_placeholder(&self, _path: &Path) -> bool {
        false
    }

    /// The anchored form used by a running Nest. The production macOS decision reads `facts`,
    /// which came from the held-parent walk; fakes may keep path-keyed state.
    fn is_placeholder_checked(&self, path: &Path, _facts: crate::fs_anchor::Facts) -> bool {
        self.is_placeholder(path)
    }

    /// Ask for a path discovered during setup to be downloaded, and return without waiting.
    fn request_download(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Ask for the already-opened, anchored file to be downloaded. The production provider reads
    /// the descriptor, rather than resolving the pathname on its background worker.
    fn request_download_file(&self, path: &Path, _file: fs::File) -> io::Result<()> {
        self.request_download(path)
    }

    /// Run `write` as a coordinated write of `path`: on iCloud Drive, inside an `NSFileCoordinator`
    /// write so the sync daemon does not read the file mid-write. A plain folder just writes.
    fn coordinate_write(&self, _path: &Path, write: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        write()
    }

    /// `renamex_np(RENAME_EXCL)` on macOS, `renameat2(RENAME_NOREPLACE)` on Linux: `from` becomes
    /// `to` in one step, or `AlreadyExists` and nothing moves. `ENOTSUP` (exFAT, measured) or
    /// `EINVAL` where the volume has no such rename.
    fn rename_exclusive(&self, from: &Path, to: &Path) -> io::Result<()> {
        rename_exclusive(from, to)
    }

    /// The same capability probe and publish operation beneath held parent descriptors. The fake
    /// provider overrides this too: otherwise anchored tests would silently exercise the builder's
    /// filesystem capabilities instead of the provider behavior they name.
    #[cfg(unix)]
    fn rename_exclusive_beneath(&self, from: &Leaf, to: &Leaf) -> io::Result<()> {
        from.rename_exclusive_to(to)
    }

    /// `link(2)`.
    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::hard_link(from, to)
    }

    /// `linkat(2)` beneath held parent descriptors.
    #[cfg(unix)]
    fn hard_link_beneath(&self, from: &Leaf, to: &Leaf) -> io::Result<()> {
        from.hard_link_to(to)
    }

    /// What volume the held directory is on. Anchored probes use this instead of trusting the
    /// mutable path shown to the user. The path remains available to provider fakes and diagnostics.
    #[cfg(unix)]
    fn volume_for_directory(&self, _path: &Path, directory: &fs::File) -> Volume {
        volume_of_file(directory)
    }

    /// What volume `path` is on.
    fn volume(&self, path: &Path) -> Volume {
        volume_of(path)
    }

    /// Whether the service carrying the folder has taken `path` (the final round's L9): on iCloud
    /// Drive and the File Provider services, what macOS says of the file's upload — done, still to
    /// come, or refused and why (a full iCloud storage plan, say). A plain folder knows nothing.
    fn upload_state(&self, _path: &Path) -> UploadState {
        UploadState::Unknown
    }
}

/// What the service carrying a folder says of one file's upload ([`FolderProvider::upload_state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadState {
    /// Nothing to say: a plain folder, or a file the provider does not know.
    Unknown,
    /// Taken, in full.
    Uploaded,
    /// Not taken yet, and nothing refused.
    Pending,
    /// Refused, in the provider's own words.
    Refused(String),
}

/// `EDQUOT`: over a quota — a share's, a provider volume's.
fn is_over_quota(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EDQUOT)
}

/// How a whole temporary becomes a published object: providers.md R9–R10's ladder, chosen once per
/// folder by a probe in the staging folder ([`LocalFolder::publish_method`]). Never a plain
/// `rename(2)`, which replaces silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishMethod {
    /// `renamex_np(RENAME_EXCL)`: atomic, refuses an existing name, and never two directory entries
    /// for one file. APFS, HFS+ and FAT32 (measured).
    ExclusiveRename,
    /// `link(2)`, then the temporary unlinked: where the volume has hard links and no exclusive
    /// rename. Never where hard links are refused for the provider (Box Drive skips a file with two
    /// directory entries [B5]).
    LinkThenUnlink,
    /// Neither, on a network volume (SMB [N1]): the final name created with `O_CREAT | O_EXCL`,
    /// which the server enforces [N8], then written and synced. A reader can see it while it grows,
    /// which is a segment or a blob "still arriving" (R13), never one read as whole.
    CreateExclusive,
    /// Neither, on a local volume (exFAT, measured): checked, then renamed, under a lock this
    /// process holds. A drive is mounted on one Mac at a time.
    CheckThenRename,
}

impl PublishMethod {
    /// What it is, for diagnostics and for the folder check's sentence.
    pub fn describe(self) -> &'static str {
        match self {
            Self::ExclusiveRename => "an exclusive rename",
            Self::LinkThenUnlink => "a hard link",
            Self::CreateExclusive => "creating each file under a name no other file has",
            Self::CheckThenRename => "a rename checked under a lock",
        }
    }
}

/// What a folder's volume is, as `statfs` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Volume {
    /// `f_fstypename` on macOS (`apfs`, `hfs`, `msdos`, `exfat`, `smbfs`…); empty where unknown.
    pub fs: String,
    /// A network volume: SMB, AFP, NFS, WebDAV — not `MNT_LOCAL`.
    pub network: bool,
    /// Where it is mounted (`/Volumes/<name>` for a drive), where known.
    pub mount: Option<PathBuf>,
    /// `pathconf(_PC_CASE_SENSITIVE)`, where the system says.
    pub case_sensitive: Option<bool>,
}

/// `from` to `to`, refusing an existing `to`, by the kernel — or an `Unsupported` error where the
/// system has no such rename.
pub fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let a = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
        let b = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a path"))?;
        #[cfg(target_os = "macos")]
        // SAFETY: two NUL-terminated paths that outlive the call; `RENAME_EXCL` is `renamex_np`'s
        // documented "fail if the target exists".
        let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(target_os = "linux")]
        // SAFETY: two NUL-terminated paths that outlive the call, relative to the working directory
        // only if relative; `RENAME_NOREPLACE` fails if the target exists.
        let rc = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (from, to);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// The volume `path` is on, from `statfs` (and `pathconf` for case). Nothing is written.
pub fn volume_of(path: &Path) -> Volume {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return Volume::default() };
        // SAFETY: a zeroed `statfs` is a valid out-parameter; the call fills it.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: a NUL-terminated path and a valid out-pointer.
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return Volume::default();
        }
        let text = |field: &[libc::c_char]| -> String {
            let bytes: Vec<u8> = field.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let fs = text(&st.f_fstypename);
        let network = st.f_flags & (libc::MNT_LOCAL as u32) == 0 || matches!(fs.as_str(), "smbfs" | "afpfs" | "nfs" | "webdav" | "cifs");
        // SAFETY: a NUL-terminated path.
        let case = unsafe { libc::pathconf(c.as_ptr(), libc::_PC_CASE_SENSITIVE) };
        Volume { fs, network, mount: Some(PathBuf::from(text(&st.f_mntonname))), case_sensitive: (case >= 0).then_some(case == 1) }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return Volume::default() };
        // SAFETY: as above.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return Volume::default();
        }
        // The magic numbers of `statfs(2)`.
        let (fs, network) = match st.f_type as u64 {
            0xEF53 => ("ext4", false),
            0x0102_1994 => ("tmpfs", false),
            0x9123_683E => ("btrfs", false),
            0x5846_5342 => ("xfs", false),
            0x4d44 => ("msdos", false),
            0x2011_BAB0 => ("exfat", false),
            0x517B | 0xFF53_4D42 | 0xFE53_4D42 => ("smbfs", true),
            0x6969 => ("nfs", true),
            _ => ("", false),
        };
        let case_sensitive = Some(!matches!(fs, "msdos" | "exfat"));
        Volume { fs: fs.to_owned(), network, mount: None, case_sensitive }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        Volume::default()
    }
}

/// The volume an already-open directory is on. This is the authority for anchored operations:
/// `fstatfs` cannot be redirected by replacing the path after the descriptor was acquired.
#[cfg(unix)]
pub fn volume_of_file(file: &fs::File) -> Volume {
    use std::os::fd::AsRawFd;

    #[cfg(target_os = "macos")]
    {
        // SAFETY: a zeroed `statfs` is a valid out-parameter; `file` owns a live descriptor.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor and out-pointer remain valid for the call.
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut st) } != 0 {
            return Volume { network: true, ..Volume::default() };
        }
        let text = |field: &[libc::c_char]| -> String {
            let bytes: Vec<u8> = field.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let fs = text(&st.f_fstypename);
        let network = st.f_flags & (libc::MNT_LOCAL as u32) == 0
            || matches!(fs.as_str(), "smbfs" | "afpfs" | "nfs" | "webdav" | "cifs");
        // SAFETY: `file` owns a live directory descriptor.
        let case = unsafe { libc::fpathconf(file.as_raw_fd(), libc::_PC_CASE_SENSITIVE) };
        Volume {
            fs,
            network,
            mount: Some(PathBuf::from(text(&st.f_mntonname))),
            case_sensitive: (case >= 0).then_some(case == 1),
        }
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: a zeroed `statfs` is a valid out-parameter; `file` owns a live descriptor.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor and out-pointer remain valid for the call.
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut st) } != 0 {
            return Volume { network: true, ..Volume::default() };
        }
        let (fs, network) = match st.f_type as u64 {
            0xEF53 => ("ext4", false),
            0x0102_1994 => ("tmpfs", false),
            0x9123_683E => ("btrfs", false),
            0x5846_5342 => ("xfs", false),
            0x4d44 => ("msdos", false),
            0x2011_BAB0 => ("exfat", false),
            0x517B | 0xFF53_4D42 | 0xFE53_4D42 => ("smbfs", true),
            0x6969 => ("nfs", true),
            // An unknown descriptor must not select the non-exclusive local fallback.
            _ => ("", true),
        };
        let case_sensitive = (!fs.is_empty()).then_some(!matches!(fs, "msdos" | "exfat"));
        Volume { fs: fs.to_owned(), network, mount: None, case_sensitive }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = file;
        Volume { network: true, ..Volume::default() }
    }
}

/// A folder with no provider behind it that needs telling anything: a local disk, Dropbox,
/// Syncthing, Google Drive's mirrored mode. Never a placeholder, never coordinated.
#[derive(Debug, Default, Clone, Copy)]
pub struct PlainFolder;

impl FolderProvider for PlainFolder {}

/// A Nest in a folder on this machine.
pub struct LocalFolder {
    root: PathBuf,
    /// The directory identity validated for this backend. It stores no descriptor: every
    /// operation opens and re-verifies the root, then closes it so a drive can be ejected.
    root_anchor: Option<Anchor>,
    device: DeviceUuid,
    /// Makes a temporary name unique per publish attempt as well as per
    /// writer. See [`keys::temp_key`].
    nonce: AtomicU64,
    provider: Arc<dyn FolderProvider>,
    /// The platform's thread policy around the final read. On macOS it makes an eviction after the
    /// descriptor check fail closed instead of materialising the file.
    dataless_file_policy: Arc<dyn crate::platform::DatalessFilePolicy>,
    /// Every byte a read handed up, for a test that asserts what a round cost.
    bytes_read: AtomicU64,
    /// [`MAX_LISTED_ENTRIES`], or lower in a test.
    entry_limit: usize,
    /// A folder of this Mac's own, outside the Nest, to stage temporaries in when it is on the
    /// Nest's volume (R12) — so no `.tmp` ever enters a folder Dropbox, Google Drive or Syncthing
    /// would upload. `None`: staged inside, in this device's `staging.tmp/`.
    outside_staging: Option<PathBuf>,
    /// Whether a hard link may publish here at all (not on Box Drive, [B5]).
    links_allowed: bool,
    /// Whether this Mac may make the Nest's one shared folder, `devices/`: the Mac that started the
    /// Nest may; one that joined it never does (R8, R15).
    makes_skeleton: bool,
    /// Where temporaries are staged, decided at the first `put_temp` (the Nest may not exist
    /// before then).
    staged: Mutex<Option<Staged>>,
    /// How this folder publishes, decided by the first publish's probe ([`PublishMethod`]).
    method: Mutex<Option<PublishMethod>>,
    /// The wall clock a listing judges a stamp's age by ([`LocalFolder::with_clock`]).
    clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>,
}

impl fmt::Debug for LocalFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalFolder").field("root", &self.root).field("device", &self.device).finish_non_exhaustive()
    }
}

/// Where a temporary is written.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Staged {
    /// This Mac's own folder outside the Nest, on the Nest's volume.
    Outside(PathBuf),
    /// `devices/<uuid>/staging.tmp/`, inside the Nest.
    Inside,
}

/// Why a Mac that joined cannot publish yet: the shared folder is not on this Mac.
const SKELETON_NOT_HERE: &str = "the sync folder's “devices” folder is not on this Mac yet, and only the Mac that set up sync makes it; \
     the app that syncs the folder may still be bringing it from your other Mac";

/// Held for a check-then-rename publish ([`PublishMethod::CheckThenRename`]): the check and the
/// rename are one step for every publish this process makes.
static CHECKED_RENAME: Mutex<()> = Mutex::new(());

/// How old a listed stamp must be before a listing gives it (R29): FAT32's two-second tick and a
/// second of disagreement between clocks.
const STAMP_SETTLES: std::time::Duration = std::time::Duration::from_secs(3);

/// An earlier run's temporary in the outside staging is swept once it is this old (R30: the hour
/// `DIBS-M58` asks for, plus FAT's two seconds).
const STALE_TEMPORARY: std::time::Duration = std::time::Duration::from_secs(3600 + 2);

/// R30: how old an earlier run's temporary must be before it is swept. FAT32 and exFAT keep local
/// time, and macOS caches the offset, so a stamp there can jump an hour: two hours and two seconds.
fn stale_after(volume: &Volume) -> std::time::Duration {
    if matches!(volume.fs.as_str(), "msdos" | "exfat") {
        STALE_TEMPORARY + std::time::Duration::from_secs(3600)
    } else {
        STALE_TEMPORARY
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A read the provider could not satisfy yet (R18): `ETIMEDOUT` (offline, or slow), `EDEADLK` (this
/// process may not materialise a placeholder). "Not downloaded yet", retried — never damage.
fn not_on_this_mac_yet(e: &io::Error) -> bool {
    #[cfg(unix)]
    {
        e.kind() == io::ErrorKind::TimedOut || e.raw_os_error().is_some_and(|n| n == libc::ETIMEDOUT || n == libc::EDEADLK)
    }
    #[cfg(not(unix))]
    {
        e.kind() == io::ErrorKind::TimedOut
    }
}

/// The volume has no such operation: what the ladder steps down on.
fn unsupported(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        // Compared as numbers: on Linux `ENOTSUP` and `EOPNOTSUPP` are one.
        e.raw_os_error().is_some_and(|n| [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS].contains(&n))
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The volume refuses a hard link here: unsupported, not permitted (some File Provider domains), or
/// across devices.
fn link_refused(e: &io::Error) -> bool {
    if unsupported(e) || e.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    {
        matches!(e.raw_os_error(), Some(libc::EXDEV | libc::EMLINK))
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Whether two existing paths are on one volume: where a temporary written in one can be renamed
/// into the other.
pub fn same_volume_as(a: &Path, b: &Path) -> bool {
    same_volume(a, b)
}

/// Whether two existing paths are on one volume.
fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((fs::metadata(a), fs::metadata(b)), (Ok(a), Ok(b)) if a.dev() == b.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// The process a temporary's name says wrote it: the high bits of its nonce
/// ([`LocalFolder::next_nonce`]), from `<leaf>.<uuid>.<nonce>.tmp`.
fn temporary_writer(name: &str) -> Option<u64> {
    let body = name.strip_suffix(keys::TEMP_SUFFIX)?;
    let (_, nonce) = body.rsplit_once('.')?;
    nonce.parse::<u64>().ok().map(|n| n >> 24)
}

impl LocalFolder {
    /// Configure a folder that has already passed setup validation. Call [`Self::anchor_root`]
    /// before giving it to an engine; [`Self::open`] and the production service do so.
    pub fn new(root: impl Into<PathBuf>, device: DeviceUuid) -> Self {
        Self::with_provider(root, device, Arc::new(PlainFolder))
    }

    /// Configure a Nest in a folder a sync provider manages. The provider is retained while
    /// [`Self::anchor_root`] binds content operations to the selected directory.
    pub fn with_provider(
        root: impl Into<PathBuf>,
        device: DeviceUuid,
        provider: Arc<dyn FolderProvider>,
    ) -> Self {
        Self {
            root: root.into(),
            root_anchor: None,
            device,
            nonce: AtomicU64::new(0),
            provider,
            dataless_file_policy: {
                #[cfg(target_os = "macos")]
                {
                    Arc::new(crate::platform::macos::dataless::MacDatalessFilePolicy)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Arc::new(crate::platform::PortableDatalessFilePolicy)
                }
            },
            bytes_read: AtomicU64::new(0),
            entry_limit: MAX_LISTED_ENTRIES,
            outside_staging: None,
            links_allowed: true,
            makes_skeleton: true,
            staged: Mutex::new(None),
            method: Mutex::new(None),
            clock: Arc::new(std::time::SystemTime::now),
        }
    }

    /// Bind later operations to the folder this process checked. The selected path is resolved
    /// once so a user-selected link works, but only identity is retained between operations.
    pub fn anchor_root(mut self) -> Result<Self, NestError> {
        let anchor = Anchor::open(&self.root).map_err(|error| self.root_error(&error))?;
        self.root_anchor = Some(anchor);
        Ok(self)
    }

    /// The clock a listing judges a stamp's age by: the system's, or a test's.
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// The platform policy used for final reads. Linux tests inject the fake that returns the same
    /// `EDEADLK` macOS returns for a late-evicted dataless file.
    pub fn with_dataless_file_policy(
        mut self,
        policy: Arc<dyn crate::platform::DatalessFilePolicy>,
    ) -> Self {
        self.dataless_file_policy = policy;
        self
    }

    /// A lower limit on what a listing walks than [`MAX_LISTED_ENTRIES`] — for a test, which cannot
    /// make a million files.
    pub fn with_entry_limit(mut self, limit: usize) -> Self {
        self.entry_limit = limit.min(MAX_LISTED_ENTRIES);
        self
    }

    /// Stage temporaries in `dir` — a folder of this Mac's own, beside `dibs.db` — whenever it is
    /// on the Nest's volume (R12); inside the Nest otherwise.
    pub fn with_outside_staging(mut self, dir: impl Into<PathBuf>) -> Self {
        self.outside_staging = Some(dir.into());
        self
    }

    /// A Mac that JOINED this Nest: it never makes the shared `devices/` folder (R8, R15) — the
    /// Mac that started the Nest made it, and the provider brings it. Its own folder inside, it makes.
    pub fn as_joiner(mut self) -> Self {
        self.makes_skeleton = false;
        self
    }

    /// Never publish by hard link here: Box Drive does not sync a file with two directory entries.
    pub fn without_hard_links(mut self) -> Self {
        self.links_allowed = false;
        self
    }

    /// How this folder publishes, once a publish has asked (R10's "record the chosen step").
    pub fn publish_method(&self) -> Option<PublishMethod> {
        *lock(&self.method)
    }

    /// Whether temporaries are staged outside the Nest — known once one has been written.
    pub fn stages_outside(&self) -> Option<bool> {
        lock(&self.staged).as_ref().map(|s| matches!(s, Staged::Outside(_)))
    }

    /// Where temporaries go (R12): this Mac's own folder when it is on the Nest's volume — iCloud
    /// Drive and every `~/Library/CloudStorage` provider on the boot volume — so no `.tmp` ever
    /// enters a folder Dropbox, Google Drive or Syncthing would upload; otherwise (a drive, a share,
    /// a provider on an external disk) inside, in this device's own `staging.tmp/`. Decided once
    /// the Nest exists, and an earlier run's leftovers in either are swept then (R30).
    fn staging(&self) -> Result<Staged, NestError> {
        let mut slot = lock(&self.staged);
        if let Some(staged) = slot.clone() {
            return Ok(staged);
        }
        let decided = match &self.outside_staging {
            Some(dir) if self.root.is_dir() => {
                fs::create_dir_all(dir).map_err(|e| Self::io("the staging folder", &e))?;
                if same_volume(dir, &self.root) {
                    sweep_stale_temporaries(dir, STALE_TEMPORARY, None);
                    Staged::Outside(dir.clone())
                } else {
                    Staged::Inside
                }
            }
            // The Nest is not there yet: nothing is decided, and the write that asked fails below.
            Some(_) => return Ok(Staged::Inside),
            None => Staged::Inside,
        };
        if matches!(decided, Staged::Inside) && self.root.is_dir() {
            let floor = stale_after(&self.provider.volume(&self.root));
            if self.root_anchor.is_none() {
                let own = self.root.join(keys::staging_prefix(&self.device));
                if fs::symlink_metadata(&own).is_ok_and(|m| m.file_type().is_dir()) {
                    sweep_stale_temporaries(&own, floor, Some(&self.device));
                }
            } else {
                #[cfg(unix)]
                {
                    let key = keys::staging_prefix(&self.device);
                    let key = key.trim_end_matches('/');
                    if let Ok(staging) = self.leaf_beneath(key, false) {
                        if let Ok(directory) = staging.open_directory() {
                            sweep_stale_temporaries_beneath(directory.file(), floor, Some(&self.device));
                        }
                    }
                }
            }
        }
        *slot = Some(decided.clone());
        Ok(decided)
    }

    /// A temporary key's path: in the outside staging when it is this device's and staged there,
    /// otherwise under the root like any key.
    fn staged_path(&self, key: &str) -> Option<PathBuf> {
        let name = key.strip_prefix(&keys::staging_prefix(&self.device))?;
        let usable = !name.is_empty() && !name.contains('/') && !name.contains('\\') && !name.contains('\0') && name != "." && name != "..";
        match (lock(&self.staged).as_ref(), usable) {
            (Some(Staged::Outside(dir)), true) => Some(dir.join(name)),
            _ => None,
        }
    }

    /// The path of a temporary this folder minted, for a publish: outside, or under the root with
    /// no link on the way.
    #[cfg(not(unix))]
    fn temp_source(&self, temp: &TempKey) -> Result<PathBuf, NestError> {
        if let Some(path) = self.staged_path(temp.as_str()) {
            return Ok(path);
        }
        let from = self.path_for(temp.as_str())?;
        if let Some(crooked) = self.crooked_parent(temp.as_str()) {
            return Err(NestError::Io { why: refusal(&crooked) });
        }
        Ok(from)
    }

    /// How this folder publishes: probed once, in the folder its temporaries are staged in — the
    /// Nest's own volume either way — and remembered (R10–R11). The probe's names are temporaries
    /// of this device's, in the staging folder, which no reader looks at, and they are removed.
    fn method_in(&self, staging_dir: &Path, anchored: Option<&fs::File>) -> io::Result<PublishMethod> {
        let mut slot = lock(&self.method);
        if let Some(method) = *slot {
            return Ok(method);
        }
        #[cfg(unix)]
        let method = match anchored {
            Some(directory) => probe_publish_beneath(
                directory,
                staging_dir,
                self.provider.as_ref(),
                self.links_allowed,
            )?,
            None => self.probe(staging_dir)?,
        };
        #[cfg(not(unix))]
        let method = {
            let _ = anchored;
            self.probe(staging_dir)?
        };
        tracing::info!("the sync folder publishes by {}", method.describe());
        *slot = Some(method);
        Ok(method)
    }

    fn probe(&self, dir: &Path) -> io::Result<PublishMethod> {
        probe_publish(dir, self.provider.as_ref(), self.links_allowed)
    }

    /// Publish the whole temporary at `from` as `to`, which must not exist: [`PublishMethod`]'s
    /// rungs, each refusing an existing `to` with `AlreadyExists` and leaving it untouched, and each
    /// leaving no second name for the file. `from` stays only when the publish fails.
    #[cfg(not(unix))]
    fn publish_exclusive(&self, from: &Path, to: &Path) -> io::Result<()> {
        let staging_dir = from.parent().unwrap_or(&self.root);
        match self.method_in(staging_dir, None)? {
            PublishMethod::ExclusiveRename => self.provider.rename_exclusive(from, to),
            PublishMethod::LinkThenUnlink => {
                self.provider.hard_link(from, to)?;
                let _ = fs::remove_file(from);
                Ok(())
            }
            PublishMethod::CreateExclusive => {
                // `O_CREAT | O_EXCL`, which an SMB server enforces (`FILE_CREATE`) [N8].
                let mut out = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
                let copied = fs::File::open(from).and_then(|mut source| io::copy(&mut source, &mut out)).and_then(|_| out.sync_all());
                if let Err(e) = copied {
                    // The name this publish created a moment ago, half-written: its own, removed.
                    drop(out);
                    let _ = fs::remove_file(to);
                    return Err(e);
                }
                let _ = fs::remove_file(from);
                Ok(())
            }
            PublishMethod::CheckThenRename => {
                let _one = lock(&CHECKED_RENAME);
                if fs::symlink_metadata(to).is_ok() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                fs::rename(from, to)
            }
        }
    }

    /// The Unix publish ladder, with the final filesystem operation relative to held parent
    /// descriptors. The provider probe still chooses the volume's supported rung; none of the
    /// rungs can be redirected by replacing the selected root pathname afterwards.
    #[cfg(unix)]
    fn publish_exclusive_beneath(
        &self,
        from: &RelativeLeaf,
        to: &RelativeLeaf,
        staging_dir: &Path,
    ) -> io::Result<()> {
        let anchored_probe = self.root_anchor.as_ref().map(|_| from.parent());
        match self.method_in(staging_dir, anchored_probe)? {
            PublishMethod::ExclusiveRename => self.provider.rename_exclusive_beneath(from, to),
            PublishMethod::LinkThenUnlink => {
                self.provider.hard_link_beneath(from, to)?;
                let _ = remove_file_at(from);
                Ok(())
            }
            PublishMethod::CreateExclusive => {
                let mut out = create_file_at(to)?;
                let copied = open_read_at(from)
                    .and_then(|mut source| io::copy(&mut source, &mut out))
                    .and_then(|_| out.sync_all());
                if let Err(error) = copied {
                    drop(out);
                    let _ = remove_file_at(to);
                    return Err(error);
                }
                let _ = remove_file_at(from);
                Ok(())
            }
            PublishMethod::CheckThenRename => {
                let _one = lock(&CHECKED_RENAME);
                if exists_at(to)? {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                rename_file_at(from, to)
            }
        }
    }

    /// How many bytes reads have handed up so far.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }

    /// Open a folder as a Nest, validating it first.
    pub fn open(
        root: impl AsRef<Path>,
        device: DeviceUuid,
        guards: &FolderGuards,
    ) -> Result<Self, SyncError> {
        let root = root.as_ref();
        validate_folder(root, guards)?;
        Self::new(root.to_path_buf(), device)
            .anchor_root()
            .map_err(SyncError::Backend)
    }

    /// The root, for a caller that needs to show it to a user.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The nonce that makes a temporary name unique per **publish attempt** and
    /// per **process**.
    ///
    /// # This is the second version, and the first one was wrong
    ///
    /// The nonce started as a bare in-process counter, which made the name
    /// unique per (device, attempt-within-this-process). **A container run
    /// found that insufficient.** Two Dibs processes holding the same device
    /// id — which is the Migration-Assistant case this whole design exists to
    /// survive — both start their counter at 0, so both mint
    /// `…log-000000.dibs.<uuid>.0.tmp` and the second one's `create_new` fails
    /// on the *temporary* key. The publish then fails for the wrong reason: a
    /// backend I/O error about a temporary file, instead of the
    /// [`crate::sync::SyncError::DeviceIdentityConflict`] that names the actual
    /// problem and that `DIBS-M72` exists to report.
    ///
    /// `DIBS-M58:66` states the requirement: two of the app's processes on two
    /// Macs share no mutex, so one fixed temporary name in a shared folder is
    /// the one place `DIBS-M56`'s exclusive-path property could be broken by
    /// this row's own mechanism — and a per-process counter is a fixed name
    /// once you have two processes.
    ///
    /// `std::process::id()` is `std` on all three targets, so this costs no
    /// `#[cfg]`. It is impure, which is exactly why it is in this file: this
    /// directory is the one the purity walk excludes.
    ///
    /// Not collision-*proof*: two machines can run the same pid. But the
    /// remaining collision is between two devices that already believe they own
    /// one uuid, and in that case distinct temporary names are what let the
    /// `link(2)` fail `EEXIST` and the conflict be reported, instead of the
    /// publish dying on a temporary file.
    fn next_nonce(&self) -> u64 {
        let counter = self.nonce.fetch_add(1, Ordering::Relaxed);
        (u64::from(std::process::id()) << 24) | (counter & 0x00FF_FFFF)
    }

    /// Resolve a key to a path, refusing anything that could escape the root.
    ///
    /// Keys come from [`keys`], which composes only safe shapes — but this is a
    /// `pub` type whose `&str` argument any caller can supply, and "the only
    /// caller is careful" is the kind of claim that stops being true in a year.
    /// So the check is here, where the path is built, rather than relied upon
    /// upstream.
    fn path_for(&self, key: &str) -> Result<PathBuf, NestError> {
        if key.is_empty() {
            return Err(NestError::Io {
                why: "an empty key".to_string(),
            });
        }
        let mut path = self.root.clone();
        for segment in key.split('/') {
            let bad = segment.is_empty()
                || segment == "."
                || segment == ".."
                || segment.contains('\\')
                || segment.contains('\0')
                // A Windows drive-relative or UNC fragment, which `Path::push`
                // would treat as absolute and silently replace the root with.
                || segment.contains(':');
            if bad {
                return Err(NestError::Io {
                    why: format!("{key:?} is not a usable key"),
                });
            }
            path.push(segment);
        }
        Ok(path)
    }

    fn root_error(&self, error: &io::Error) -> NestError {
        if error.kind() == io::ErrorKind::NotFound {
            return NestError::RootUnusable {
                why: format!("{} could not be opened: {error}", self.root.display()),
            };
        }
        listing_refused(error, true).unwrap_or_else(|| NestError::RootUnusable {
            why: format!("{} could not be opened: {error}", self.root.display()),
        })
    }

    /// A fresh descriptor for the root this instance validated. It is closed when the operation
    /// returns, so an idle sync engine never keeps a drive or share busy.
    fn read_root(&self) -> Result<fs::File, NestError> {
        let opened = match &self.root_anchor {
            Some(anchor) => anchor.open_root().map(crate::fs_anchor::Directory::into_file),
            None => open_no_follow(&self.root),
        }
        .map_err(|error| self.root_error(&error))?;
        if !opened.metadata().map_err(|error| self.root_error(&error))?.is_dir() {
            return Err(NestError::RootUnusable {
                why: format!("{} is not a directory", self.root.display()),
            });
        }
        Ok(opened)
    }

    fn io(key: &str, e: &io::Error) -> NestError {
        // ENOSPC is 28 on macOS and Linux; Windows says ERROR_DISK_FULL (112) or
        // ERROR_HANDLE_DISK_FULL (39). `ErrorKind::StorageFull` would say it portably and is
        // newer than this crate's MSRV.
        // EDQUOT too — 69 on macOS, 122 on Linux — the "disk" a quota'd share or a provider's
        // volume says is full (the final round's L9): the remedy is the same, room.
        if matches!(e.raw_os_error(), Some(28) | Some(39) | Some(112)) || is_over_quota(e) {
            return NestError::DiskFull;
        }
        if not_on_this_mac_yet(e) {
            return NestError::NotDownloaded { key: key.to_string() };
        }
        match e.kind() {
            io::ErrorKind::NotFound => NestError::NotFound {
                key: key.to_string(),
            },
            io::ErrorKind::AlreadyExists => NestError::AlreadyExists {
                key: key.to_string(),
            },
            io::ErrorKind::PermissionDenied => NestError::Unreadable {
                key: key.to_string(),
                why: e.to_string(),
            },
            _ => NestError::Io { why: e.to_string() },
        }
    }

    fn read_io(key: &str, error: &io::Error) -> NestError {
        #[cfg(unix)]
        if error.raw_os_error() == Some(libc::EDEADLK) {
            return NestError::EvictedDuringRead { key: key.to_owned() };
        }
        Self::io(key, error)
    }

    /// The first directory between the root and `key`'s object that is not a real directory — a
    /// link, or a file — if there is one. A directory that does not exist ends the check: nothing
    /// below it exists either.
    fn crooked_parent(&self, key: &str) -> Option<PathBuf> {
        let mut dir = self.root.clone();
        let parts: Vec<&str> = key.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir.push(part);
            match fs::symlink_metadata(&dir) {
                Ok(m) if m.file_type().is_dir() => {}
                Ok(_) => return Some(dir),
                Err(_) => return None,
            }
        }
        None
    }

    /// `key`'s path, for a READ: refused as unreadable if a directory on the way is a link.
    fn read_path(&self, key: &str) -> Result<PathBuf, NestError> {
        if let Some(path) = self.staged_path(key) {
            return Ok(path);
        }
        let path = self.path_for(key)?;
        // The path-only mode uses this as a preliminary diagnostic. Anchored operations authorize
        // nothing with it: their component walk starts from the retained root identity below.
        if self.root_anchor.is_none() {
            if let Some(crooked) = self.crooked_parent(key) {
                return Err(NestError::Unreadable { key: key.to_owned(), why: refusal(&crooked) });
            }
        }
        Ok(path)
    }

    /// A leaf and its held parent directory, reached from the selected root without reopening a
    /// pathname. Every mutating syscall uses this pair so replacing the root after its identity
    /// check cannot redirect the eventual create, rename, link, or unlink.
    #[cfg(unix)]
    fn leaf_beneath(&self, key: &str, create_parents: bool) -> Result<RelativeLeaf, NestError> {
        self.path_for(key)?;
        let mut directory = self.read_root()?;
        let parts: Vec<&str> = key.split('/').collect();
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(NestError::Io { why: "an empty key".to_owned() });
        };
        for (index, part) in parents.iter().enumerate() {
            let name = std::ffi::CString::new(part.as_bytes())
                .map_err(|_| NestError::Io { why: "a NUL in a sync key".to_owned() })?;
            match open_directory_at(&directory, &name) {
                Ok(next) => directory = next,
                Err(error) if error.kind() == io::ErrorKind::NotFound && create_parents => {
                    if index == 0 && *part == keys::DEVICES_FOLDER && !self.makes_skeleton {
                        return Err(NestError::Io { why: SKELETON_NOT_HERE.to_owned() });
                    }
                    match make_directory_at(&directory, &name) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(Self::io(key, &error)),
                    }
                    directory = open_directory_at(&directory, &name)
                        .map_err(|error| Self::io(key, &error))?;
                }
                Err(error) => return Err(Self::io(key, &error)),
            }
        }
        Directory::from_file(directory).leaf(leaf).map_err(|error| Self::io(key, &error))
    }

    /// Make the directories `rel` names under the root, one at a time, refusing any that is a link
    /// or a file (review item #14). `create_dir_all` follows a link, so a staging directory or this
    /// Mac's device directory replaced by one made a publish write outside the Nest.
    fn ensure_dirs(&self, rel: &str) -> Result<PathBuf, NestError> {
        #[cfg(unix)]
        {
            if !rel.is_empty() {
                // Add a dummy leaf so `leaf_beneath` creates every component in `rel` as a parent.
                let key = format!("{}/.directory-check", rel.trim_end_matches('/'));
                let _ = self.leaf_beneath(&key, true)?;
            } else {
                let _ = self.read_root()?;
            }
            Ok(self.root.join(rel))
        }
        #[cfg(not(unix))]
        {
            let mut dir = self.root.clone();
            for (i, part) in rel.split('/').filter(|p| !p.is_empty()).enumerate() {
                dir.push(part);
                match fs::symlink_metadata(&dir) {
                    Ok(m) if m.file_type().is_dir() => continue,
                    Ok(_) => return Err(NestError::Io { why: refusal(&dir) }),
                    // The Nest's one shared folder is the starting Mac's to make (R8, R15): made here too,
                    // the provider would keep both, as `devices 2`.
                    Err(e) if e.kind() == io::ErrorKind::NotFound && i == 0 && part == keys::DEVICES_FOLDER && !self.makes_skeleton => {
                        return Err(NestError::Io { why: SKELETON_NOT_HERE.to_owned() })
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(&dir) {
                        Ok(()) => {}
                        // Made by someone else between the two calls: whatever it is must be a directory.
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            if !fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir()) {
                                return Err(NestError::Io { why: refusal(&dir) });
                            }
                        }
                        Err(e) => return Err(Self::io(rel, &e)),
                    },
                    Err(e) => return Err(Self::io(rel, &e)),
                }
            }
            Ok(dir)
        }
    }

    /// The parent directory of `key`, as a path relative to the root.
    #[cfg(not(unix))]
    fn parent_of(key: &str) -> &str {
        key.rsplit_once('/').map_or("", |(parent, _)| parent)
    }

    /// The entries of one directory: regular files and real directories, never a link, a FIFO, a
    /// socket or a device. Each name is Dibs's lowercase one where the volume is case-insensitive
    /// and the lowercase name reaches the same entry (review item #4); otherwise its own.
    fn entries(&self, dir: &Path, budget: &mut usize) -> Result<Vec<(String, PathBuf, Option<crate::fs_anchor::Facts>)>, NestError> {
        self.entries_of(dir, budget, false)
    }

    /// [`Self::entries`]; `strict` for the root and its `devices/`, which may not be passed over: a
    /// listing refused there would read as a folder with no Mac in it (the providers re-check's #4).
    fn entries_of(
        &self,
        dir: &Path,
        budget: &mut usize,
        strict: bool,
    ) -> Result<Vec<(String, PathBuf, Option<crate::fs_anchor::Facts>)>, NestError> {
        let relative = dir.strip_prefix(&self.root).unwrap_or_else(|_| Path::new(""));
        let found: Vec<(String, PathBuf, crate::fs_anchor::Facts)> = if let Some(anchor) = &self.root_anchor {
            match anchor.entries_bounded(relative, *budget) {
                Ok(Some(batch)) => {
                    *budget -= batch.scanned;
                    batch
                        .entries
                        .into_iter()
                        .filter(|entry| {
                            matches!(entry.facts.kind, crate::fs_anchor::EntryKind::Directory | crate::fs_anchor::EntryKind::Regular)
                        })
                        .map(|entry| {
                            let path = dir.join(&entry.name);
                            (entry.name, path, entry.facts)
                        })
                        .collect()
                }
                Ok(None) => {
                    return Err(NestError::Io {
                        why: format!(
                            "the sync folder holds more than {} entries, more than any Nest; nothing in it was read",
                            self.entry_limit
                        ),
                    });
                }
                Err(error) => match listing_refused(&error, strict) {
                    Some(refused) => return Err(refused),
                    None => return Ok(Vec::new()),
                },
            }
        } else {
            let read = match fs::read_dir(dir) {
                Ok(read) => read,
                Err(error) => match listing_refused(&error, strict) {
                    Some(refused) => return Err(refused),
                    None => return Ok(Vec::new()),
                },
            };
            read.flatten()
                .filter_map(|entry| {
                    let kind = entry.file_type().ok()?;
                    if kind.is_symlink() || !(kind.is_dir() || kind.is_file()) {
                        return None;
                    }
                    let metadata = fs::symlink_metadata(entry.path()).ok()?;
                    let facts = crate::fs_anchor::Facts::from_metadata(&metadata);
                    Some((entry.file_name().to_string_lossy().into_owned(), entry.path(), facts))
                })
                .collect()
        };
        let mut bounded = Vec::with_capacity(found.len());
        for entry in found {
            // The anchored enumerator spends budget per name as it reads it, including links,
            // special entries, and names that vanish before inspection. The path-only setup mode
            // keeps its legacy accounting here.
            if self.root_anchor.is_none() {
                if *budget == 0 {
                    return Err(NestError::Io {
                        why: format!(
                            "the sync folder holds more than {} entries, more than any Nest; nothing in it was read",
                            self.entry_limit
                        ),
                    });
                }
                *budget -= 1;
            }
            bounded.push(entry);
        }
        let names: BTreeSet<String> = bounded.iter().map(|(name, _, _)| name.clone()).collect();
        let mut out = Vec::with_capacity(bounded.len());
        for (name, path, facts) in bounded {
            let lower = name.to_ascii_lowercase();
            let lowercase_exists = if lower == name || names.contains(&lower) {
                false
            } else if let Some(anchor) = &self.root_anchor {
                anchor.inspect(&relative.join(&lower)).is_ok()
            } else {
                fs::symlink_metadata(dir.join(&lower)).is_ok()
            };
            let name = if lowercase_exists { lower } else { name };
            let metadata = (facts.kind == crate::fs_anchor::EntryKind::Regular).then_some(facts);
            out.push((name, path, metadata));
        }
        Ok(out)
    }

    /// Every object in the shapes Dibs writes, and the files beside them. Shape-bounded, so a
    /// directory planted anywhere else is never entered (review item #1).
    fn walk(&self) -> Result<Vec<NestObject>, NestError> {
        // R29: a stamp is given only once it is older than the coarsest clock a volume keeps — FAT32
        // rounds down to two seconds (measured), HFS+ and the providers' APIs to one — because two
        // writes inside one tick share it, and a reader that trusted an unchanged length and stamp
        // kept what it read before the second. Younger, or in the future: no stamp, read again.
        let now = (self.clock)();
        let object = |key: String, facts: &crate::fs_anchor::Facts| -> NestObject {
            let modified = facts
                .modified
                .filter(|at| now.duration_since(*at).is_ok_and(|age| age >= STAMP_SETTLES))
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
            NestObject { key, len: facts.len, modified }
        };
        let mut budget = self.entry_limit;
        let mut out = Vec::new();
        // The files in `dir`, as `prefix/<name>`; its directories are not entered.
        let files = |dir: &Path, prefix: &str, budget: &mut usize, out: &mut Vec<NestObject>| -> Result<(), NestError> {
            for (name, _, meta) in self.entries(dir, budget)? {
                if let Some(meta) = meta {
                    out.push(object(format!("{prefix}/{name}"), &meta));
                }
            }
            Ok(())
        };
        for (top, top_path, meta) in self.entries_of(&self.root, &mut budget, true)? {
            if let Some(meta) = meta {
                // A stray file at the root — a `.DS_Store` — is reported, and declined above.
                out.push(object(top, &meta));
                continue;
            }
            // `devices/`, the one folder of Dibs's at the root (providers.md R15), chosen
            // case-insensitively — a renamed `Devices` on a case-sensitive volume is still walked,
            // under its own name, for the engine to report — and a copy of it a provider made
            // (`devices 2`, R17), walked under the copy's name for the engine to report, never read.
            let lower = top.to_ascii_lowercase();
            let of = |name: &str| crate::sync::providers::duplicate_of(name).map(str::to_ascii_lowercase);
            if lower != keys::DEVICES_FOLDER && of(&lower).as_deref() != Some(keys::DEVICES_FOLDER) {
                continue;
            }
            for (device, device_path, meta) in self.entries_of(&top_path, &mut budget, lower == keys::DEVICES_FOLDER)? {
                let prefix = format!("{top}/{device}");
                let Some(meta) = meta else {
                    // A device's folder: its files, and its `blobs/` (or a copy of that); never its
                    // staging folder, nor anything else.
                    for (leaf, leaf_path, meta) in self.entries(&device_path, &mut budget)? {
                        match meta {
                            Some(meta) => out.push(object(format!("{prefix}/{leaf}"), &meta)),
                            None => {
                                let lower = leaf.to_ascii_lowercase();
                                if lower == keys::BLOBS_FOLDER || of(&lower).as_deref() == Some(keys::BLOBS_FOLDER) {
                                    files(&leaf_path, &format!("{prefix}/{leaf}"), &mut budget, &mut out)?;
                                }
                            }
                        }
                    }
                    continue;
                };
                out.push(object(prefix, &meta));
            }
        }
        Ok(out)
    }

    /// Open `path` for reading, never through a link at its last component and never waiting on a
    /// FIFO, and refuse it unless what was opened is a regular file no longer than `at_most`.
    fn open_regular(
        &self,
        key: &str,
        path: &Path,
        checked: Option<crate::fs_anchor::Facts>,
        at_most: u64,
    ) -> Result<(fs::File, crate::fs_anchor::Facts), NestError> {
        let opened = if self.staged_path(key).is_some() {
            // Outside staging is Dibs's private folder, not the untrusted Nest tree.
            open_no_follow(path).and_then(|file| {
                let facts = crate::fs_anchor::Facts::from_metadata(&file.metadata()?);
                Ok((file, facts))
            })
        } else if let Some(anchor) = &self.root_anchor {
            anchor.open_regular(Path::new(key), checked)
        } else {
            let root = self.read_root()?;
            #[cfg(unix)]
            let file = open_key_no_follow(&root, key);
            #[cfg(not(unix))]
            let file = {
                let _ = root;
                open_key_no_follow(&self.root, key)
            };
            file.and_then(|file| {
                let facts = crate::fs_anchor::Facts::from_metadata(&file.metadata()?);
                Ok((file, facts))
            })
        };
        let (file, facts) = opened.map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => NestError::NotFound { key: key.to_owned() },
            // A placeholder evicted between the `lstat` and the open, or offline (R18).
            _ if not_on_this_mac_yet(&e) => NestError::NotDownloaded { key: key.to_owned() },
            _ => NestError::Unreadable { key: key.to_owned(), why: e.to_string() },
        })?;
        if facts.kind != crate::fs_anchor::EntryKind::Regular {
            return Err(NestError::Unreadable { key: key.to_owned(), why: "it is not a regular file".into() });
        }
        if facts.len > at_most {
            return Err(NestError::TooLarge { key: key.to_owned(), len: facts.len });
        }
        // File Providers may evict after `before_read`. Check the facts from the descriptor that
        // would be read, so an `SF_DATALESS` file goes to the capped materializer instead of
        // downloading synchronously on this sync-round thread.
        // The platform read policy covers eviction after this `fstat`: macOS returns `EDEADLK`
        // instead of materialising, and the engine skips that object for this round without asking
        // for a download.
        if self.provider.is_placeholder_checked(path, facts) {
            return Err(NestError::NotDownloaded { key: key.to_owned() });
        }
        Ok((file, facts))
    }

    fn read_stable_with(
        &self,
        key: &str,
        at_most: u64,
        read_at_most: u64,
        mut after_read: impl FnMut(),
    ) -> Result<Vec<u8>, NestError> {
        for attempt in 0..crate::fs_anchor::STABLE_READ_ATTEMPTS {
            let (path, checked) = self.before_read(key, at_most)?;
            let (mut file, before) = self.open_regular(key, &path, checked, at_most)?;
            let capacity = before.len.min(read_at_most).min(usize::MAX as u64) as usize;
            let mut bytes = Vec::with_capacity(capacity);
            let mut reader = (&mut file).take(read_at_most);
            self.dataless_file_policy
                .read_to_end(&mut reader, &mut bytes)
                .map_err(|error| Self::read_io(key, &error))?;
            self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            after_read();
            let after = file
                .metadata()
                .map(|metadata| crate::fs_anchor::Facts::from_metadata(&metadata))
                .map_err(|error| Self::read_io(key, &error))?;
            if crate::fs_anchor::same_file_version(before, after) {
                return Ok(bytes);
            }
            if attempt + 1 == crate::fs_anchor::STABLE_READ_ATTEMPTS {
                return Err(NestError::ChangedWhileReading { key: key.to_owned() });
            }
        }
        unreachable!("the stable-read loop always returns")
    }

    fn get_bounded_with(
        &self,
        key: &str,
        at_most: u64,
        after_read: impl FnMut(),
    ) -> Result<Vec<u8>, NestError> {
        let bytes = self.read_stable_with(key, at_most, at_most.saturating_add(1), after_read)?;
        if bytes.len() as u64 > at_most {
            return Err(NestError::TooLarge { key: key.to_owned(), len: bytes.len() as u64 });
        }
        Ok(bytes)
    }

    fn get_prefix_with(
        &self,
        key: &str,
        n: usize,
        after_read: impl FnMut(),
    ) -> Result<Vec<u8>, NestError> {
        self.read_stable_with(key, u64::MAX, n as u64, after_read)
    }

    /// The checks every read makes before it opens anything: the path, the directories on the way,
    /// what the `lstat` says is there, its length, and whether it is a placeholder.
    fn before_read(
        &self,
        key: &str,
        at_most: u64,
    ) -> Result<(PathBuf, Option<crate::fs_anchor::Facts>), NestError> {
        let path = self.read_path(key)?;
        let facts = if self.staged_path(key).is_none() {
            if let Some(anchor) = &self.root_anchor {
                anchor.inspect(Path::new(key)).map_err(|error| Self::io(key, &error))?
            } else {
                crate::fs_anchor::Facts::from_metadata(
                    &fs::symlink_metadata(&path).map_err(|error| Self::io(key, &error))?,
                )
            }
        } else {
            crate::fs_anchor::Facts::from_metadata(
                &fs::symlink_metadata(&path).map_err(|error| Self::io(key, &error))?,
            )
        };
        if facts.kind != crate::fs_anchor::EntryKind::Regular {
            return Err(NestError::Unreadable { key: key.to_owned(), why: "it is not a regular file".into() });
        }
        // Refused on the length the folder lists — for an iCloud placeholder, the length it would
        // download to — before anything is read or asked for.
        if facts.len > at_most {
            return Err(NestError::TooLarge { key: key.to_owned(), len: facts.len });
        }
        // ASKED BEFORE READING. A read of a dataless file blocks this thread until iCloud has
        // downloaded it, or fails when offline — so the poll loop would stall on the first evicted
        // segment. A placeholder is reported, a download requested by the caller, and the object
        // read on a later poll.
        if self.provider.is_placeholder_checked(&path, facts) {
            return Err(NestError::NotDownloaded { key: key.to_string() });
        }
        Ok((path, Some(facts)))
    }
}

#[cfg(unix)]
fn probe_publish_beneath(
    directory: &fs::File,
    shown_path: &Path,
    provider: &dyn FolderProvider,
    links_allowed: bool,
) -> io::Result<PublishMethod> {
    static PROBES: AtomicU64 = AtomicU64::new(0);
    let n = PROBES.fetch_add(1, Ordering::Relaxed);
    let leaf = |what: &str| -> io::Result<RelativeLeaf> {
        Directory::from_file(directory.try_clone()?).leaf(&format!(
            "probe-{what}.{}.{n}{}",
            std::process::id(),
            keys::TEMP_SUFFIX
        ))
    };
    let (a, b, c, d) = (leaf("a")?, leaf("b")?, leaf("c")?, leaf("d")?);
    let found = (|| -> io::Result<PublishMethod> {
        drop(create_file_at(&a)?);
        drop(create_file_at(&c)?);
        match provider.rename_exclusive_beneath(&a, &b) {
            Ok(()) => match provider.rename_exclusive_beneath(&c, &b) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Ok(PublishMethod::ExclusiveRename);
                }
                // It replaced `b`: this volume ignored the flag, so never trust this rung.
                Ok(()) => {}
                Err(error) if unsupported(&error) => {}
                Err(error) => return Err(error),
            },
            Err(error) if unsupported(&error) => {}
            Err(error) => return Err(error),
        }
        if links_allowed {
            let source = [&a, &b, &c]
                .into_iter()
                .find(|candidate| exists_at(candidate).unwrap_or(false))
                .unwrap_or(&b);
            match provider.hard_link_beneath(source, &d) {
                Ok(()) => return Ok(PublishMethod::LinkThenUnlink),
                Err(error) if link_refused(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(if provider.volume_for_directory(shown_path, directory).network {
            PublishMethod::CreateExclusive
        } else {
            PublishMethod::CheckThenRename
        })
    })();
    for path in [&a, &b, &c, &d] {
        let _ = remove_file_at(path);
    }
    found
}

/// The publish method `dir`'s volume allows (R10–R11): probed in `dir` — a folder on that volume
/// this Mac may write, its staging folder — with temporaries' names no reader looks at, removed
/// after. What [`LocalFolder::publish_method`] records, and what checking a folder before it is
/// chosen says will happen there (`SyncService::check_folder`).
pub fn probe_publish(dir: &Path, provider: &dyn FolderProvider, links_allowed: bool) -> io::Result<PublishMethod> {
    static PROBES: AtomicU64 = AtomicU64::new(0);
    let n = PROBES.fetch_add(1, Ordering::Relaxed);
    let name = |what: &str| dir.join(format!("probe-{what}.{}.{n}{}", std::process::id(), keys::TEMP_SUFFIX));
    let (a, b, c, d) = (name("a"), name("b"), name("c"), name("d"));
    let made = |p: &Path| fs::OpenOptions::new().write(true).create_new(true).open(p).map(drop);
    let found = (|| -> io::Result<PublishMethod> {
        made(&a)?;
        made(&c)?;
        match provider.rename_exclusive(&a, &b) {
            Ok(()) => match provider.rename_exclusive(&c, &b) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(PublishMethod::ExclusiveRename),
                // It replaced `b`: this volume ignores the flag, and its "exclusive" rename
                // would destroy a sealed segment. Never used here.
                Ok(()) => {}
                Err(e) if unsupported(&e) => {}
                Err(e) => return Err(e),
            },
            Err(e) if unsupported(&e) => {}
            Err(e) => return Err(e),
        }
        if links_allowed {
            let source = [&a, &b, &c].into_iter().find(|p| p.exists()).cloned().unwrap_or_else(|| b.clone());
            match provider.hard_link(&source, &d) {
                Ok(()) => return Ok(PublishMethod::LinkThenUnlink),
                Err(e) if link_refused(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(if provider.volume(dir).network { PublishMethod::CreateExclusive } else { PublishMethod::CheckThenRename })
    })();
    for p in [&a, &b, &c, &d] {
        let _ = fs::remove_file(p);
    }
    found
}

#[cfg(unix)]
fn sweep_stale_temporaries_beneath(
    directory: &fs::File,
    floor: std::time::Duration,
    owner: Option<&DeviceUuid>,
) {
    let ours = u64::from(std::process::id());
    let now = std::time::SystemTime::now();
    for name in names_at(directory).into_iter().flatten() {
        let text = String::from_utf8_lossy(name.as_bytes());
        if temporary_writer(&text).is_none_or(|writer| writer == ours) {
            continue;
        }
        let probe = text.starts_with("probe-");
        if owner.is_some_and(|device| !probe && keys::temp_owner(&text).as_ref() != Some(device)) {
            continue;
        }
        let Ok(parent) = directory.try_clone() else { continue };
        let Ok(leaf) = Directory::from_file(parent).leaf_cstr(&name) else { continue };
        let old = open_read_at(&leaf)
            .ok()
            .and_then(|file| file.metadata().ok())
            .filter(fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok())
            .is_some_and(|at| now.duration_since(at).is_ok_and(|age| age >= floor));
        if old {
            let _ = remove_file_at(&leaf);
        }
    }
}

/// R30, DIBS-M58 c5: an earlier run's temporaries in a staging folder of this Mac's — over `floor`
/// old and written by another process — are removed. This process's own are never touched: a
/// publish of this run may be writing one. In the Nest (`owner`), only this device's: a peer's
/// temporary is the peer's to sweep, and an hour is far longer than any write of this device's.
fn sweep_stale_temporaries(dir: &Path, floor: std::time::Duration, owner: Option<&DeviceUuid>) {
    let ours = u64::from(std::process::id());
    let now = std::time::SystemTime::now();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if temporary_writer(&name).is_none_or(|writer| writer == ours) {
            continue;
        }
        // In the Nest only this device's own — its temporaries, and the publish probes that run in
        // its own staging folder (`probe_publish`'s names, #12) — never a peer's.
        let probe = name.starts_with("probe-");
        if owner.is_some_and(|device| !probe && keys::temp_owner(&name).as_ref() != Some(device)) {
            continue;
        }
        // `DirEntry::metadata` does not follow a link: one planted here is not a file, and stays.
        let old = entry
            .metadata()
            .ok()
            .filter(fs::Metadata::is_file)
            .and_then(|m| m.modified().ok())
            .is_some_and(|at| now.duration_since(at).is_ok_and(|age| age >= floor));
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A staging folder inside the Nest is marked for every File Provider to ignore —
/// `com.apple.fileprovider.ignore#P`, which Dropbox documents [D10] — so a provider on an external
/// drive does not upload a temporary. On the folder only, never on a file: the attribute travels
/// with a file, and one moved into place would be deleted from the server and every other Mac.
fn ignore_for_file_providers(dir: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return };
        let name = c"com.apple.fileprovider.ignore#P";
        let value = b"1";
        // SAFETY: a NUL-terminated path and name, and a buffer of `value.len()` bytes; no flags
        // (`XATTR_NOFOLLOW` is not needed: `ensure_dirs` made or checked a real folder).
        let _ = unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
    }
    #[cfg(not(target_os = "macos"))]
    let _ = dir;
}

/// Why a path a reader or a writer met is refused.
fn refusal(path: &Path) -> String {
    format!("{} is a link or a file where a folder belongs, and Dibs follows no link in the sync folder", path.display())
}

/// Open for reading with `O_NOFOLLOW | O_NONBLOCK` where there is such a thing: a link at the last
/// component fails rather than being followed, and a FIFO swapped in after the `lstat` opens without
/// waiting for a writer (and is refused on its `fstat`). A regular file's reads are unaffected by
/// `O_NONBLOCK`.
fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

/// One leaf name held relative to its already-validated parent directory.
#[cfg(unix)]
type RelativeLeaf = Leaf;

#[cfg(unix)]
fn open_directory_at(directory: &fs::File, name: &std::ffi::CStr) -> io::Result<fs::File> {
    Directory::from_file(directory.try_clone()?)
        .leaf_cstr(name)?
        .open_directory()
        .map(Directory::into_file)
}

#[cfg(unix)]
fn make_directory_at(directory: &fs::File, name: &std::ffi::CStr) -> io::Result<()> {
    Directory::from_file(directory.try_clone()?).leaf_cstr(name)?.mkdir(0o777)
}

#[cfg(unix)]
fn create_file_at(leaf: &RelativeLeaf) -> io::Result<fs::File> {
    leaf.create_new(0o666)
}

#[cfg(unix)]
fn remove_file_at(leaf: &RelativeLeaf) -> io::Result<()> {
    leaf.unlink()
}

#[cfg(unix)]
fn leaf_for_path(path: &Path) -> io::Result<RelativeLeaf> {
    let parent = path.parent().ok_or_else(|| io::Error::other("a path with no parent"))?;
    let name = path.file_name().ok_or_else(|| io::Error::other("a path with no file name"))?;
    Anchor::open(parent)?.leaf(Path::new(name), false, 0)
}

#[cfg(unix)]
fn open_read_at(leaf: &RelativeLeaf) -> io::Result<fs::File> {
    leaf.open_regular(None).map(|(file, _)| file)
}

#[cfg(unix)]
fn rename_file_at(from: &RelativeLeaf, to: &RelativeLeaf) -> io::Result<()> {
    from.rename_to(to)
}

#[cfg(unix)]
fn exists_at(leaf: &RelativeLeaf) -> io::Result<bool> {
    leaf.exists()
}

#[cfg(unix)]
fn names_at(directory: &fs::File) -> io::Result<Vec<std::ffi::CString>> {
    Directory::from_file(directory.try_clone()?).names()
}

/// Open `key` relative to an already-open root, refusing a link at every directory component.
/// Path-level `lstat` checks alone leave a gap where a folder writer can replace a parent with a
/// link before the final `open`; `openat` keeps each accepted directory as the next authority.
#[cfg(unix)]
fn open_key_no_follow(root: &fs::File, key: &str) -> io::Result<fs::File> {
    let mut directory = Directory::from_file(root.try_clone()?);
    let parts: Vec<&str> = key.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        let leaf = directory.leaf(part)?;
        if index + 1 == parts.len() {
            return leaf.open_regular(None).map(|(file, _)| file);
        }
        directory = leaf.open_directory()?;
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, "an empty sync key"))
}

#[cfg(not(unix))]
fn open_key_no_follow(root: &Path, key: &str) -> io::Result<fs::File> {
    open_no_follow(&root.join(key))
}

/// The first `n` bytes of the regular file at `path`, never through a link at its last component
/// and never from a FIFO or a device: for a reader outside [`LocalFolder`] that has only a path
/// (`service::owners_of`, which reads registry headers before any engine exists).
pub fn read_prefix_no_follow(path: &Path, n: usize) -> io::Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let policy = crate::platform::macos::dataless::MacDatalessFilePolicy;
    #[cfg(not(target_os = "macos"))]
    let policy = crate::platform::PortableDatalessFilePolicy;
    read_prefix_no_follow_with_policy(path, n, &policy)
}

fn read_prefix_no_follow_with_policy(
    path: &Path,
    n: usize,
    policy: &dyn crate::platform::DatalessFilePolicy,
) -> io::Result<Vec<u8>> {
    read_prefix_no_follow_with_policy_and_hook(path, n, policy, || {})
}

fn read_prefix_no_follow_with_policy_and_hook(
    path: &Path,
    n: usize,
    policy: &dyn crate::platform::DatalessFilePolicy,
    mut after_read: impl FnMut(),
) -> io::Result<Vec<u8>> {
    let parent = path.parent().ok_or_else(|| io::Error::other("a path with no parent"))?;
    let name = path.file_name().ok_or_else(|| io::Error::other("a path with no file name"))?;
    for attempt in 0..crate::fs_anchor::STABLE_READ_ATTEMPTS {
        let anchor = Anchor::open(parent)?;
        let relative = Path::new(name);
        let checked = anchor.inspect(relative)?;
        let (mut file, before) = anchor.open_regular(relative, Some(checked))?;
        let mut out = Vec::with_capacity(n);
        let mut reader = (&mut file).take(n as u64);
        policy.read_to_end(&mut reader, &mut out)?;
        after_read();
        let after = crate::fs_anchor::Facts::from_metadata(&file.metadata()?);
        if crate::fs_anchor::same_file_version(before, after) {
            return Ok(out);
        }
        if attempt + 1 == crate::fs_anchor::STABLE_READ_ATTEMPTS {
            return Err(io::Error::other("the file changed while reading; try again"));
        }
    }
    unreachable!("the stable-read loop always returns")
}

impl Nest for LocalFolder {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        // Refuse a pathname that no longer names the directory opened and validated for this
        // backend. Without this, every path-based walk below could silently enumerate a replacement.
        let _root = self.read_root()?;
        if !self.root.is_dir() {
            return Err(NestError::RootUnusable {
                why: format!("{} is not a directory", self.root.display()),
            });
        }
        let mut all = self.walk()?;
        all.retain(|o| o.key.starts_with(prefix));
        Ok(all)
    }

    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        self.get_bounded_with(key, at_most, || {})
    }

    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        self.get_prefix_with(key, n, || {})
    }

    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError> {
        // Mutations begin from the same selected-root identity as reads. Without this check,
        // replacing the root pathname after `open` redirected staging into the replacement tree.
        let _root = self.read_root()?;
        // The TARGET is validated here and not only at the link: the temporary's own name is the
        // target's last component only, so without this a key that tries to leave the root would be
        // written somewhere before being refused.
        self.path_for(target_key)?;
        // `<leaf>.<uuid>.<nonce>.tmp` in the staging folder: unique per device, process and attempt,
        // and `keys::temp_owner` reads its owner from it. The leaf alone, not the whole key
        // flattened, so a temporary inside the Nest stays well under Box Drive's 255 characters
        // (R6): within one device's staging no two targets share a leaf.
        let leaf = target_key.rsplit('/').next().unwrap_or(target_key);
        let temp = format!("{}{}", keys::staging_prefix(&self.device), keys::temp_key(leaf, &self.device, self.next_nonce()));
        let staged = self.staging()?;
        let path = match &staged {
            Staged::Outside(dir) => dir.join(temp.rsplit('/').next().unwrap_or(&temp)),
            Staged::Inside => {
                let path = self.path_for(&temp)?;
                // Never through a link: a staging folder that is one would take this write outside.
                let dir = self.ensure_dirs(&keys::staging_prefix(&self.device))?;
                // Only where extended attributes are the volume's own: a File Provider on an external
                // disk needs APFS [D17][B12], and on FAT and exFAT the attribute would be a `._` file
                // beside the folder (measured: `tests/sync_disk_images.rs`).
                if matches!(self.provider.volume(&dir).fs.as_str(), "apfs" | "hfs") {
                    ignore_for_file_providers(&dir);
                }
                path
            }
        };
        #[cfg(unix)]
        let anchored = if matches!(staged, Staged::Inside) {
            Some(self.leaf_beneath(&temp, false)?)
        } else {
            None
        };
        let result = self.provider.coordinate_write(&path, &mut || {
            // `create_new`, not `create`: if this name is somehow taken, the right
            // outcome is a reported failure rather than overwriting whatever is
            // there. A stale leftover with this exact name would need the same
            // device, the same target and the same nonce within one process run.
            // (`O_CREAT | O_EXCL` also refuses a link planted at the name.)
            #[cfg(unix)]
            let mut file = match &anchored {
                Some(leaf) => create_file_at(leaf)?,
                None => fs::OpenOptions::new().write(true).create_new(true).open(&path)?,
            };
            #[cfg(not(unix))]
            let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            use std::io::Write;
            file.write_all(bytes)?;
            // Flushed and synced before the publish, because the publish is the
            // moment the object becomes visible to a peer and a peer that sees
            // a name must be able to read bytes. On macOS `sync_all` is
            // `F_FULLFSYNC`, which is what survives a power cut.
            file.flush()?;
            file.sync_all()
        });
        if let Err(e) = result {
            // A write that failed part-way — the disk filled, the volume went away — leaves a
            // fragment. It is under a name no reader looks at, and it is removed here rather than
            // left for a sweep, because a full disk is exactly when its bytes matter.
            #[cfg(unix)]
            match &anchored {
                Some(leaf) => { let _ = remove_file_at(leaf); }
                None => { let _ = fs::remove_file(&path); }
            }
            #[cfg(not(unix))]
            let _ = fs::remove_file(&path);
            return Err(Self::io(&temp, &e));
        }
        Ok(TempKey::new(temp))
    }

    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        #[cfg(unix)]
        {
            let from_path = self
                .staged_path(temp.as_str())
                .map_or_else(|| self.path_for(temp.as_str()), Ok)?;
            let from = match self.staged_path(temp.as_str()) {
                Some(path) => leaf_for_path(&path).map_err(|error| Self::io(temp.as_str(), &error))?,
                None => self.leaf_beneath(temp.as_str(), false)?,
            };
            let to = self.leaf_beneath(target_key, true)?;
            let staging_dir = from_path.parent().unwrap_or(&self.root);
            self.publish_exclusive_beneath(&from, &to, staging_dir)
                .map_err(|error| Self::io(target_key, &error))?;
            let _ = to.sync_parent();
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _root = self.read_root()?;
            let from = self.temp_source(temp)?;
            let to = self.path_for(target_key)?;
            // The directories on the way, made one at a time and never through a link: a publish into a
            // linked device directory lands outside the Nest, where no walk sees it.
            let parent = self.ensure_dirs(Self::parent_of(target_key))?;
            self.publish_exclusive(&from, &to).map_err(|e| Self::io(target_key, &e))?;
            // The link itself is a directory entry; syncing the directory is what makes it survive a
            // power cut. Best effort: Windows cannot open a directory as a file, and a failure here
            // leaves a published object that may need publishing again, never a damaged one.
            if let Ok(dir) = fs::File::open(&parent) {
                let _ = dir.sync_all();
            }
            Ok(())
        }
    }

    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        #[cfg(unix)]
        {
            let from = match self.staged_path(temp.as_str()) {
                Some(path) => leaf_for_path(&path).map_err(|error| Self::io(temp.as_str(), &error))?,
                None => self.leaf_beneath(temp.as_str(), false)?,
            };
            let to = self.leaf_beneath(target_key, true)?;
            // `renameat(2)` replaces a link at `to` rather than writing through it, while both
            // names remain bound to the directories selected above.
            rename_file_at(&from, &to).map_err(|error| Self::io(target_key, &error))
        }
        #[cfg(not(unix))]
        {
            let _root = self.read_root()?;
            let from = self.temp_source(temp)?;
            let to = self.path_for(target_key)?;
            self.ensure_dirs(Self::parent_of(target_key))?;
            fs::rename(&from, &to).map_err(|e| Self::io(target_key, &e))
        }
    }

    fn remove(&self, key: &str) -> Result<(), NestError> {
        if let Some(path) = self.staged_path(key) {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Self::io(key, &e)),
                _ => Ok(()),
            };
        }
        #[cfg(unix)]
        {
            let leaf = self.leaf_beneath(key, false)?;
            match remove_file_at(&leaf) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(Self::io(key, &error)),
            }
        }
        #[cfg(not(unix))]
        {
            let _root = self.read_root()?;
            let path = self.path_for(key)?;
            // Never through a linked directory: that would remove a file outside the Nest.
            if let Some(crooked) = self.crooked_parent(key) {
                return Err(NestError::Io { why: refusal(&crooked) });
            }
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                // Already gone is the desired state.
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(Self::io(key, &e)),
            }
        }
    }

    fn request_download(&self, key: &str) -> Result<(), NestError> {
        // Never for a link, a special file, or something longer than any sync file: a request
        // materialises bytes. The provider receives the descriptor opened beneath the anchor, so
        // replacing a pathname after this check cannot redirect the background read.
        let path = self.read_path(key)?;
        let facts = if self.staged_path(key).is_none() {
            if let Some(anchor) = &self.root_anchor {
                anchor.inspect(Path::new(key)).map_err(|error| Self::io(key, &error))?
            } else {
                crate::fs_anchor::Facts::from_metadata(
                    &fs::symlink_metadata(&path).map_err(|error| Self::io(key, &error))?,
                )
            }
        } else {
            crate::fs_anchor::Facts::from_metadata(
                &fs::symlink_metadata(&path).map_err(|error| Self::io(key, &error))?,
            )
        };
        if facts.kind != crate::fs_anchor::EntryKind::Regular {
            return Err(NestError::Unreadable { key: key.to_owned(), why: "it is not a regular file".into() });
        }
        let limit = crate::sync::crypto::max_sealed_len();
        if facts.len > limit {
            return Err(NestError::TooLarge { key: key.to_owned(), len: facts.len });
        }
        let (file, _) = self.open_regular(key, &path, Some(facts), limit)?;
        self.provider.request_download_file(&path, file).map_err(|error| Self::io(key, &error))
    }

    /// This device's `devices/<uuid>/staging.tmp/`: its regular files — temporaries and probes a
    /// crashed run left — then the folder. Never through a link, and never another device's.
    fn clear_staging(&self) -> Result<(), NestError> {
        #[cfg(unix)]
        {
            let key = keys::staging_prefix(&self.device);
            let key = key.trim_end_matches('/');
            let staging = match self.leaf_beneath(key, false) {
                Ok(leaf) => leaf,
                Err(NestError::NotFound { .. }) => return Ok(()),
                Err(error) => return Err(error),
            };
            let directory = match staging.open_directory() {
                Ok(directory) => directory,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Ok(()),
            };
            for name in directory.names().map_err(|error| Self::io(key, &error))? {
                let leaf = directory.leaf_cstr(&name).map_err(|error| Self::io(key, &error))?;
                if open_read_at(&leaf).is_ok_and(|file| file.metadata().is_ok_and(|meta| meta.is_file())) {
                    let _ = remove_file_at(&leaf);
                }
            }
            if let Err(error) = staging.remove_directory() {
                if error.kind() != io::ErrorKind::NotFound {
                    // As before, a non-empty staging folder is left for a later sweep.
                }
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _root = self.read_root()?;
            let dir = self.root.join(keys::staging_prefix(&self.device));
            if !fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir()) {
                return Ok(());
            }
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|t| t.is_file()) {
                    let _ = fs::remove_file(entry.path());
                }
            }
            let _ = fs::remove_dir(&dir);
            Ok(())
        }
    }
}

/// The two directories a Nest must not be, supplied rather than discovered.
///
/// `app_config_dir()` is a Tauri call and `settings.json`'s location is the
/// settings store's business; neither belongs in a portable module, and both
/// are known to the caller that is already holding an `AppHandle`. Passing them
/// in keeps [`validate_folder`] a pure function of its arguments apart from the
/// filesystem probes it has to make, and it is what lets the whole of
/// `DIBS-M71` criterion 2 be tested in a temporary directory.
#[derive(Debug, Clone, Default)]
pub struct FolderGuards {
    /// Dibs's own support directory — a folder a reinstall deletes.
    pub app_support_dir: Option<PathBuf>,
    /// The directory holding `settings.json`.
    pub settings_dir: Option<PathBuf>,
}

/// Whether a folder can be a Nest, and which reason it cannot.
///
/// `DIBS-M71` criterion 2's five rejections, plus one the criterion implies
/// without naming. Each rejection says **which** one it is, because
/// criterion 4 requires the surface to tell the user the reason and name the
/// folder — and forbids offering "turn the Nest off" as the remedy.
///
/// The last two of the five are the ones a builder omits, and they are the two
/// that actually destroy something:
///
/// * a Nest **inside** the app's own support directory is a folder a reinstall
///   deletes, so the user's synced history goes with the app;
/// * a Nest **containing** `settings.json` is a replicating folder writing into
///   the file the settings store renames into place — a sync daemon and
///   Dibs's own configuration writer fighting over one path.
pub fn validate_folder(path: &Path, guards: &FolderGuards) -> Result<(), SyncError> {
    validate_folder_with(path, guards, true, false)
}

/// [`validate_folder`] that writes nothing there: what checking a folder before it is chosen asks
/// (the providers re-check's #12). A probe file in a cloud folder is a file its provider uploads, so
/// writability is asked of the system (`access(2)`, which weighs ACLs too) instead.
pub fn validate_folder_unwritten(path: &Path, guards: &FolderGuards) -> Result<(), SyncError> {
    validate_folder_with(path, guards, false, false)
}

/// [`validate_folder_unwritten`] of the folder a Nest is to be MADE in (the final re-check's P9): it
/// is not the Nest, so a `settings.json` of the user's in it — in a whole Dropbox, say — is no
/// reason to refuse; the Nest inside it holds none. Dibs's own support folder still is.
pub fn validate_parent_of_nest(path: &Path, guards: &FolderGuards) -> Result<(), SyncError> {
    validate_folder_with(path, guards, false, true)
}

fn validate_folder_with(path: &Path, guards: &FolderGuards, probe: bool, parent: bool) -> Result<(), SyncError> {
    let shown = path.display().to_string();
    let reject = |reason: NestFolderReason| {
        Err(SyncError::UnusableNestFolder {
            path: shown.clone(),
            reason,
        })
    };

    if shown.is_empty() || path.as_os_str().is_empty() {
        return reject(NestFolderReason::Empty);
    }

    let Ok(meta) = fs::metadata(path) else {
        return reject(NestFolderReason::Missing);
    };
    if !meta.is_dir() {
        return reject(NestFolderReason::NotADirectory);
    }

    // Canonicalise both sides before comparing, so `/tmp/x/../x` and a symlink
    // through the support directory are both caught. A comparison of
    // uncanonicalised strings is the version of this check that passes a test
    // and fails a user.
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

    // THE SETTINGS CHECK RUNS FIRST, AND THE ORDER IS A FINDING RATHER THAN A
    // PREFERENCE.
    //
    // `DIBS-M71` criterion 2 lists *"a path inside the app's own support
    // directory"* and *"the directory holding `settings.json`"* as two of five
    // rejections, and requires that each rejection name **which** of the five
    // it is. On a real machine those two cases are **the same directory**:
    // `SettingsStore::persist` writes `settings.json` into `app_config_dir()`,
    // beside `dibs.db`. So a product that passes its honest guards — the same
    // path for both — can only ever report one of the two reasons for that
    // directory, and the criterion's five-distinct-reasons requirement is
    // unsatisfiable on the natural reading unless the order is chosen
    // deliberately. The spec does not notice this.
    //
    // Settings first, because when both apply the settings reason names a
    // concrete immediate harm — a sync daemon and Dibs's own configuration
    // writer fighting over one file, across machines, silently — where the
    // support-directory reason names a category of future harm. A
    // *subdirectory* of the support directory holds no `settings.json`, so it
    // still reports `InsideAppSupport`, and both reasons stay reachable.
    if let Some(settings_dir) = guards.settings_dir.as_ref().filter(|_| !parent) {
        let settings_dir = fs::canonicalize(settings_dir).unwrap_or_else(|_| settings_dir.clone());
        if resolved == settings_dir {
            return reject(NestFolderReason::HoldsSettingsJson);
        }
    }
    // And independently of what the caller declared: a folder that actually
    // holds a `settings.json` is refused. The guard above catches the directory
    // we know about; this catches a second installation's, or a copy, which the
    // caller cannot know about and which fails the same way.
    if !parent && resolved.join("settings.json").exists() {
        return reject(NestFolderReason::HoldsSettingsJson);
    }

    if let Some(support) = &guards.app_support_dir {
        let support = fs::canonicalize(support).unwrap_or_else(|_| support.clone());
        if resolved == support || resolved.starts_with(&support) {
            return reject(NestFolderReason::InsideAppSupport);
        }
    }

    if !probe {
        return if writable(&resolved) { Ok(()) } else { reject(NestFolderReason::NotWritable) };
    }

    // Writability, probed rather than inferred from mode bits — which is both
    // portable and the only honest test, since an ACL can contradict a mode.
    let probe = resolved.join(".dibs-write-probe.tmp");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // Someone else's probe, or ours from a crashed run. The folder is
            // evidently writable.
        }
        Err(_) => return reject(NestFolderReason::NotWritable),
    }

    Ok(())
}

/// What a failed listing of a directory says: nothing below a Mac's own folder (`strict` off),
/// where one unreadable directory must not make the whole history unreadable; at the root and its
/// `devices/`, every error but "not there yet" — a refusal said as one (R35), any other failure as
/// the folder's (the final re-check's P6) — because an empty listing there reads as every other Mac
/// gone.
fn listing_refused(e: &io::Error, strict: bool) -> Option<NestError> {
    if !strict || e.kind() == io::ErrorKind::NotFound {
        return None;
    }
    if e.raw_os_error() == Some(libc::EPERM) {
        return Some(NestError::NotPermitted { privacy: true });
    }
    if e.kind() == io::ErrorKind::PermissionDenied {
        return Some(NestError::NotPermitted { privacy: false });
    }
    Some(NestError::RootUnusable { why: format!("it could not be listed ({e})") })
}

/// Whether this process may make files in `dir`, as the system says (`access(2)` with `W_OK`).
fn writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: a NUL-terminated path; `access` reads it and nothing else.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::keys;

    fn device() -> DeviceUuid {
        DeviceUuid::parse("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d").expect("canonical")
    }

    fn other_device() -> DeviceUuid {
        DeviceUuid::parse("aa11bb22-cc33-dd44-ee55-ff6677889900").expect("canonical")
    }

    /// Every test here writes into a fresh throwaway directory under the
    /// platform temporary directory. **Nothing in this file ever touches the
    /// live clipboard database** at the app's support directory, which is
    /// polled five times a second by a running copy of Dibs.
    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temporary directory")
    }

    /// Filesystem tests exercise the same identity-bound mode as every production engine. A
    /// path-only fixture made the anchored implementation's listing regressions invisible.
    fn anchored(folder: LocalFolder) -> LocalFolder {
        folder.anchor_root().expect("the test Nest anchors")
    }

    #[test]
    fn every_nest_reader_retries_once_then_reports_an_object_that_keeps_changing() {
        // Review 16: a sync client can rewrite one inode in place. Each reader must reject a
        // mixed version and leave the object for the next round, not hand torn bytes upward.
        let dir = scratch();
        let key = keys::registry_key(&device());
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let rewrite = |round: &std::cell::Cell<u8>| {
            let next = round.get() + 1;
            round.set(next);
            fs::write(&path, if next == 1 { b"BBBB2222" } else { b"CCCC3333" }).unwrap();
        };

        for reader in ["get_bounded", "get_prefix", "read_prefix_no_follow"] {
            fs::write(&path, b"AAAA1111").unwrap();
            let rounds = std::cell::Cell::new(0);
            let changed = match reader {
                "get_bounded" => nest.get_bounded_with(&key, 64, || rewrite(&rounds)).unwrap_err(),
                "get_prefix" => nest.get_prefix_with(&key, 64, || rewrite(&rounds)).unwrap_err(),
                "read_prefix_no_follow" => {
                    let policy = crate::platform::PortableDatalessFilePolicy;
                    let error = read_prefix_no_follow_with_policy_and_hook(&path, 64, &policy, || rewrite(&rounds)).unwrap_err();
                    assert!(error.to_string().contains("changed while reading"), "{error}");
                    NestError::ChangedWhileReading { key: key.clone() }
                }
                _ => unreachable!(),
            };
            assert_eq!(changed, NestError::ChangedWhileReading { key: key.clone() }, "{reader}");
            assert_eq!(rounds.get(), 2, "{reader} did not retry exactly once");
        }
    }

    #[test]
    fn setup_and_maintenance_reads_use_the_late_eviction_policy() {
        let dir = scratch();
        let path = dir.path().join("registry.dibs");
        fs::write(&path, b"header and body").unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let bytes = read_prefix_no_follow_with_policy(&path, 6, &policy).unwrap();

        assert_eq!(bytes, b"header");
        assert_eq!(policy.read_count(), 1, "the direct registry/header reader bypassed the policy");
        assert!(!policy.active_on_current_thread(), "the maintenance read leaked into the next sync operation");

        policy.fail_next_read();
        let error = read_prefix_no_follow_with_policy(&path, 6, &policy).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EDEADLK));
        assert!(!policy.active_on_current_thread(), "a refused read leaked into the next sync round");
    }

    /// The final round's L9: a write refused over a quota — a share's, a provider volume's — is a
    /// full disk, said as one with its remedy, never a damaged file.
    #[test]
    fn a_write_over_its_quota_is_a_full_disk() {
        assert_eq!(LocalFolder::io("k", &io::Error::from_raw_os_error(libc::EDQUOT)), NestError::DiskFull);
        assert_eq!(LocalFolder::io("k", &io::Error::from_raw_os_error(libc::ENOSPC)), NestError::DiskFull);
        assert_ne!(LocalFolder::io("k", &io::Error::from_raw_os_error(libc::EACCES)), NestError::DiskFull);
    }

    #[test]
    fn an_object_round_trips_through_a_real_folder() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::log_key(&device(), 42).expect("formats");

        let temp = nest.put_temp(&key, b"segment bytes").expect("writes");
        assert!(
            temp.as_str().ends_with(".tmp"),
            "a publish in flight must carry a name readers ignore"
        );
        nest.link(&temp, &key).expect("links");
        nest.remove(temp.as_str()).expect("sweeps its own temporary");

        assert_eq!(nest.get(&key).expect("reads"), b"segment bytes");
        let listed = nest.list("devices/").expect("lists");
        assert_eq!(listed.len(), 1, "the temporary is gone: {listed:?}");
        assert_eq!(listed[0].key, key);
        assert_eq!(listed[0].len, 13);
    }

    /// DIBS-M58 criterion 6's mechanism, against the real filesystem rather
    /// than against the fake. This is the assertion that the fake's strictness
    /// is not a fiction.
    #[test]
    fn linking_over_an_existing_sealed_segment_fails_and_leaves_it_untouched() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::log_key(&device(), 43).expect("formats");

        let first = nest.put_temp(&key, b"a month of real history").expect("writes");
        nest.link(&first, &key).expect("the first publish wins");

        let second = nest
            .put_temp(&key, b"a second Mac's first segment")
            .expect("writes");
        let err = nest.link(&second, &key).expect_err("link must fail EEXIST");
        assert_eq!(
            err,
            NestError::AlreadyExists { key: key.clone() },
            "std::fs::hard_link reports AlreadyExists on every platform"
        );

        assert_eq!(
            nest.get(&key).expect("reads"),
            b"a month of real history",
            "the existing object must be byte-identical to before"
        );
    }

    #[test]
    fn rename_replaces_which_is_why_only_the_registry_uses_it() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::registry_key(&device());

        let first = nest.put_temp(&key, b"old").expect("writes");
        nest.rename(&first, &key).expect("renames");
        let second = nest.put_temp(&key, b"new").expect("writes");
        nest.rename(&second, &key).expect("a device replaces its own file");

        assert_eq!(nest.get(&key).expect("reads"), b"new");
        // The measurement that justifies the link/rename split: rename really
        // does replace silently, with no error anywhere.
        assert_eq!(nest.list("devices/").expect("lists").len(), 1);
    }

    #[test]
    fn two_publishes_of_one_key_do_not_collide_on_the_temporary_name() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::log_key(&device(), 1).expect("formats");

        let a = nest.put_temp(&key, b"first attempt").expect("writes");
        let b = nest.put_temp(&key, b"second attempt").expect("writes");
        assert_ne!(a, b);
        assert_eq!(nest.get(a.as_str()).expect("reads"), b"first attempt");
        assert_eq!(nest.get(b.as_str()).expect("reads"), b"second attempt");

        // Both are attributable to this device, which is what a sweep needs.
        assert_eq!(keys::temp_owner(a.as_str()).as_ref(), Some(&device()));
        assert_eq!(keys::temp_owner(b.as_str()).as_ref(), Some(&device()));
        assert_ne!(keys::temp_owner(a.as_str()).as_ref(), Some(&other_device()));
    }

    /// The temporary name must be unique per **process**, not merely per
    /// attempt — and this test exists because a mutation proved the stronger
    /// property was untested.
    ///
    /// The nonce began as a bare in-process counter. A container run with two
    /// processes holding one device id showed that both mint
    /// `…<uuid>.0.tmp`, so the second one's `create_new` fails on the
    /// *temporary* key and the publish dies with a backend I/O error instead of
    /// the `DeviceIdentityConflict` that names the real problem. Reverting the
    /// fix left every test green, because no single-process test can see it.
    ///
    /// So the property is asserted directly: the nonce's high bits carry this
    /// process's id. A test cannot fork a second process to collide with, but
    /// it can check that the name is a function of something a second process
    /// would differ on.
    #[test]
    fn a_temporary_name_is_unique_per_process_and_not_merely_per_attempt() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::log_key(&device(), 1).expect("formats");

        let temp = nest.put_temp(&key, b"x").expect("writes");
        // `<target>.<uuid>.<nonce>.tmp`
        let nonce: u64 = temp
            .as_str()
            .strip_suffix(".tmp")
            .and_then(|s| s.rsplit('.').next())
            .expect("the name carries a nonce")
            .parse()
            .expect("the nonce is a number");

        assert_eq!(
            nonce >> 24,
            u64::from(std::process::id()),
            "the nonce must carry this process's id, or two processes sharing one \
             device id mint the same temporary name"
        );
        assert_ne!(
            nonce, 0,
            "a bare counter starting at 0 is what two processes collide on"
        );

        // And it is still unique per attempt within this process.
        let second = nest.put_temp(&key, b"y").expect("writes");
        assert_ne!(temp, second);
        // And still attributable to this device, which is what a sweep needs.
        assert_eq!(keys::temp_owner(temp.as_str()).as_ref(), Some(&device()));
    }

    #[test]
    fn a_listing_reports_unrecognised_objects_rather_than_hiding_them() {
        // The backend's job is to report what is there; declining an
        // unrecognised key is the caller's, through `keys::recognise`. A
        // backend that filtered would make DIBS-M56 criterion 7 untestable from
        // above and would hide a `.DS_Store` from the one place that can say
        // "ignored, with no error".
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let prefix = keys::device_prefix(&device());

        for junk in [".DS_Store", "log-000042 2.dibs", "log-42.dibs"] {
            let path = dir.path().join(prefix.trim_end_matches('/')).join(junk);
            fs::create_dir_all(path.parent().expect("has a parent")).expect("mkdir");
            fs::write(&path, b"junk").expect("write");
        }
        let key = keys::log_key(&device(), 42).expect("formats");
        let temp = nest.put_temp(&key, b"real").expect("writes");
        nest.link(&temp, &key).expect("links");
        nest.remove(temp.as_str()).expect("sweeps");

        let listed = nest.list("").expect("lists");
        assert_eq!(listed.len(), 4, "everything is reported: {listed:?}");
        let recognised: Vec<_> = listed
            .iter()
            .filter(|o| keys::recognise(&o.key).is_some())
            .collect();
        assert_eq!(recognised.len(), 1, "and exactly one of them is ours");
        assert_eq!(recognised[0].key, key);
    }

    /// Review item #1: a folder writer can plant directories anywhere in the Nest. The walk descends
    /// only into the shapes Dibs writes — `devices/<uuid>/` and `devices/<uuid>/blobs/` — so a
    /// planted tree costs nothing to list.
    #[test]
    fn a_listing_does_not_walk_directories_dibs_never_writes() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let planted = [
            "junk/deep/deeper/x.dibs".to_string(),
            format!("{}sub/log-000001.dibs", keys::device_prefix(&device())),
            "meta/other/y.dibs".to_string(),
            "blobs/sub/aa.dibs".to_string(),
            format!("{}z.dibs", keys::staging_prefix(&device())),
            format!("{}sub/aa.dibs", keys::blob_prefix(&device())),
            // The shared shapes before providers.md R15 are nobody's now.
            "blobs/aa.dibs".to_string(),
            format!("meta/devices/{}.dibs", device()),
        ];
        for key in &planted {
            let path = dir.path().join(key);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(&path, b"planted").expect("write");
        }
        let real = keys::log_key(&device(), 0).expect("formats");
        let temp = nest.put_temp(&real, b"ours").expect("writes");
        nest.link(&temp, &real).expect("links");
        nest.remove(temp.as_str()).expect("sweeps");

        let listed: Vec<String> = nest.list("").expect("lists").into_iter().map(|o| o.key).collect();
        for key in &planted {
            assert!(!listed.contains(key), "{key} was walked into: {listed:?}");
        }
        assert!(listed.contains(&real), "and the real object is still listed: {listed:?}");
    }

    /// R15, R17: the walk lists a device's blobs, and what is in a provider's copy of `devices/` or
    /// of a device's `blobs/`, under the copy's name — for the engine to say, never to read.
    #[test]
    fn a_listing_names_the_blobs_and_what_is_in_a_copied_folder() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let blob = keys::blob_key(&device(), "aa").expect("formats");
        let copied = [format!("devices 2/{}/log-000001.dibs", device()), format!("{}blobs 2/bb.dibs", keys::device_prefix(&device()))];
        for key in copied.iter().chain(std::iter::once(&blob)) {
            let path = dir.path().join(key);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(&path, b"x").expect("write");
        }
        let listed: Vec<String> = nest.list("").expect("lists").into_iter().map(|o| o.key).collect();
        for key in copied.iter().chain(std::iter::once(&blob)) {
            assert!(listed.contains(key), "{key} was not listed: {listed:?}");
        }
    }

    /// A folder holding more entries than any Nest could is refused, rather than walked every round.
    #[test]
    fn a_listing_of_more_entries_than_the_limit_is_refused() {
        let dir = scratch();
        let blobs = keys::blob_prefix(&device());
        fs::create_dir_all(dir.path().join(&blobs)).expect("mkdir");
        for i in 0..20 {
            fs::write(dir.path().join(format!("{blobs}{i:02x}.dibs")), b"x").expect("write");
        }
        let nest = anchored(LocalFolder::new(dir.path(), device())).with_entry_limit(10);
        assert!(nest.list("").is_err(), "twenty entries past a limit of ten were listed");
        // Positive control: under the limit, the same folder lists.
        let roomy = anchored(LocalFolder::new(dir.path(), device())).with_entry_limit(100);
        assert_eq!(roomy.list(&blobs).expect("lists").len(), 20);
    }

    /// Review item #1: a sparse gigabyte planted at a recognised key is refused on its size, before
    /// a byte of it is read.
    #[test]
    fn an_object_larger_than_any_sync_file_is_refused_unread() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::retired_key(&other_device());
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::File::create(&path).expect("create").set_len(1 << 30).expect("a sparse gigabyte");
        assert!(nest.get(&key).is_err(), "a gigabyte was handed up as a sync file");
        assert_eq!(nest.bytes_read(), 0, "and it was refused on its size, not after reading it");
    }

    #[test]
    fn a_key_that_tries_to_leave_the_root_is_refused() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let outside = dir.path().parent().map(|p| p.join("escaped.dibs"));

        for bad in [
            "../escaped.dibs",
            "devices/../../escaped.dibs",
            "./escaped.dibs",
            "devices//log.dibs",
            "",
            "devices/a\\b.dibs",
            "C:/escaped.dibs",
        ] {
            assert!(
                nest.get(bad).is_err(),
                "{bad:?} must not resolve to a readable path"
            );
            assert!(
                nest.put_temp(bad, b"x").is_err() || !matches!(bad, "../escaped.dibs"),
                "{bad:?} must not be writable"
            );
        }
        if let Some(outside) = outside {
            assert!(
                !outside.exists(),
                "nothing was written outside the Nest root"
            );
        }

        // Positive control: a well-formed key works, so the refusals above are
        // not a function that refuses everything.
        let ok = keys::blob_key(&device(), "deadbeef").expect("formats");
        let temp = nest.put_temp(&ok, b"x").expect("a real key writes");
        nest.link(&temp, &ok).expect("and links");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn opening_a_sync_folder_keeps_no_descriptor_between_operations() {
        // Review-whole W2: one descriptor held for the engine's lifetime prevents a removable
        // volume or share from ejecting. The identity is durable data; descriptors are acquired
        // only for one operation and closed before it returns.
        let dir = scratch();
        let canonical = dir.path().canonicalize().unwrap();
        let open_here = || {
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|entry| fs::read_link(entry.path()).ok())
                .filter(|target| target.starts_with(&canonical))
                .count()
        };

        let nest = LocalFolder::open(dir.path(), device(), &FolderGuards::default()).unwrap();
        let after_open = open_here();
        let _ = nest.list("").unwrap();
        let after_operation = open_here();

        assert_eq!(after_open, 0, "opening the Nest retained a directory descriptor");
        assert_eq!(after_operation, 0, "a completed operation retained a directory descriptor");
    }

    #[cfg(unix)]
    #[test]
    fn a_sync_root_replaced_after_open_is_never_read_listed_written_or_removed() {
        // Component-by-component openat is only safe when its first descriptor is the directory
        // the user chose. Reopening the root pathname follows a replacement link into another tree.
        let parent = scratch();
        let root = parent.path().join("Nest");
        let outside = parent.path().join("Other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let key = keys::log_key(&device(), 0).unwrap();
        for (base, bytes) in [(&root, b"chosen".as_slice()), (&outside, b"substituted".as_slice())] {
            let path = base.join(&key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let nest = LocalFolder::open(&root, device(), &FolderGuards::default()).unwrap();
        fs::rename(&root, parent.path().join("Nest-old")).unwrap();
        std::os::unix::fs::symlink(&outside, &root).unwrap();

        assert!(nest.get_bounded(&key, 64).is_err(), "the substituted root supplied object bytes");
        assert!(nest.list("").is_err(), "the substituted root supplied a listing");
        assert!(nest.put_temp(&key, b"new bytes").is_err(), "a temporary was written through the substituted root");
        assert!(nest.remove(&key).is_err(), "an object was removed through the substituted root");
        assert_eq!(fs::read(outside.join(&key)).unwrap(), b"substituted", "the replacement tree's object changed");
        assert_eq!(files_under(&outside), vec![PathBuf::from(&key)], "a temporary was left in the replacement tree");
    }

    #[test]
    fn a_missing_object_is_not_found_and_a_missing_root_is_unusable() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        assert_eq!(
            nest.get("blobs/deadbeef.dibs"),
            Err(NestError::NotFound {
                key: "blobs/deadbeef.dibs".to_string()
            })
        );

        let gone = LocalFolder::new(dir.path().join("not-there"), device()).anchor_root();
        assert!(matches!(gone, Err(NestError::RootUnusable { .. })));
    }

    /// DIBS-M71 criterion 2: all five rejections, each naming which one it is,
    /// plus the accept clause.
    ///
    /// The guards are configured the way the product will configure them —
    /// **one path for both**, because `settings.json` lives in
    /// `app_config_dir()` beside `dibs.db`. That is what makes two of the
    /// five reasons collide on one directory, and it is why `validate_folder`
    /// checks them in the order it does. A fixture that gave the two guards
    /// different paths would pass without exercising the collision at all.
    #[test]
    fn five_kinds_of_folder_are_refused_and_each_rejection_says_which() {
        let dir = scratch();
        let support = dir.path().join("Application Support/com.ataiva.dibs");
        fs::create_dir_all(&support).expect("mkdir");
        let settings_dir = support.clone();
        fs::write(settings_dir.join("settings.json"), b"{}").expect("write");

        let guards = FolderGuards {
            app_support_dir: Some(support.clone()),
            settings_dir: Some(settings_dir.clone()),
        };

        let a_file = dir.path().join("a-file");
        fs::write(&a_file, b"not a folder").expect("write");
        let inside_support = support.join("Nest");
        fs::create_dir_all(&inside_support).expect("mkdir");

        let cases: Vec<(PathBuf, NestFolderReason)> = vec![
            (PathBuf::from(""), NestFolderReason::Empty),
            (
                dir.path().join("does-not-exist"),
                NestFolderReason::Missing,
            ),
            (a_file, NestFolderReason::NotADirectory),
            // A SUBDIRECTORY of the support directory, which holds no
            // settings.json of its own.
            (inside_support, NestFolderReason::InsideAppSupport),
            // The support directory itself, which is also the directory
            // holding settings.json. See the note on validate_folder.
            (settings_dir, NestFolderReason::HoldsSettingsJson),
        ];

        assert_eq!(cases.len(), 5, "the criterion names five");
        let mut reasons = std::collections::BTreeSet::new();
        for (path, expected) in cases {
            let Err(err) = validate_folder(&path, &guards) else {
                panic!("{path:?} was accepted and must have been refused");
            };
            let SyncError::UnusableNestFolder { reason, path: named } = err else {
                panic!("expected UnusableNestFolder for {path:?}");
            };
            assert_eq!(
                reason, expected,
                "{path:?} was refused for the wrong reason"
            );
            if !path.as_os_str().is_empty() {
                assert_eq!(
                    named,
                    path.display().to_string(),
                    "the rejection must name the folder"
                );
            }
            reasons.insert(format!("{reason:?}"));
        }
        assert_eq!(
            reasons.len(),
            5,
            "five distinct reasons, so no two cases collapse into one message"
        );

        // The accept clause: an existing writable directory outside the
        // support directory.
        let good = dir.path().join("Dropbox/Notes");
        fs::create_dir_all(&good).expect("mkdir");
        validate_folder(&good, &guards).expect("a real folder is accepted");
    }

    #[test]
    fn a_folder_holding_someone_elses_settings_json_is_refused_without_a_guard() {
        // The guard catches the directory the caller knows about. This catches
        // a second installation's, or a copy, which the caller cannot know
        // about and which fails in exactly the same way.
        let dir = scratch();
        let candidate = dir.path().join("Nest");
        fs::create_dir_all(&candidate).expect("mkdir");
        fs::write(candidate.join("settings.json"), b"{}").expect("write");

        let err = validate_folder(&candidate, &FolderGuards::default())
            .expect_err("refused with no guards configured");
        assert!(matches!(
            err,
            SyncError::UnusableNestFolder {
                reason: NestFolderReason::HoldsSettingsJson,
                ..
            }
        ));
    }

    #[test]
    fn a_folder_reached_through_a_relative_path_into_the_support_directory_is_still_refused() {
        // Canonicalisation, which is the difference between a check that
        // passes a test and a check that protects a user.
        let dir = scratch();
        let support = dir.path().join("support");
        let nest_inside = support.join("Nest");
        fs::create_dir_all(&nest_inside).expect("mkdir");
        let guards = FolderGuards {
            app_support_dir: Some(support.clone()),
            settings_dir: None,
        };

        let roundabout = support.join("..").join("support").join("Nest");
        let err = validate_folder(&roundabout, &guards)
            .expect_err("a roundabout path into the support directory is still inside it");
        assert!(matches!(
            err,
            SyncError::UnusableNestFolder {
                reason: NestFolderReason::InsideAppSupport,
                ..
            }
        ));
    }

    // -----------------------------------------------------------------------------------------
    // Publishing without hard links (providers.md R9–R12)
    // -----------------------------------------------------------------------------------------

    use crate::sync::backend::fake::FakeCloud;

    /// Every file under `dir`, recursively, as paths relative to it.
    fn files_under(dir: &Path) -> Vec<PathBuf> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, base, out);
                } else {
                    out.push(path.strip_prefix(base).map(Path::to_path_buf).unwrap_or(path));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    /// The contract of every rung of the ladder: a publish to a free name lands whole and its
    /// temporary is gone; onto a taken name it fails `AlreadyExists` and the object there is, byte
    /// for byte, what it was. Never a plain `rename(2)`, which would have replaced it.
    fn exclusive_publish_holds(nest: &LocalFolder) {
        let key = keys::log_key(&device(), 7).expect("formats");
        let first = nest.put_temp(&key, b"a month of real history").expect("writes");
        nest.link(&first, &key).expect("the first publish lands");
        assert!(matches!(nest.get(first.as_str()), Err(NestError::NotFound { .. })), "its temporary was left beside it");
        let second = nest.put_temp(&key, b"a second Mac's first segment").expect("writes");
        assert_eq!(nest.link(&second, &key), Err(NestError::AlreadyExists { key: key.clone() }));
        assert_eq!(nest.get(&key).expect("reads"), b"a month of real history", "the existing object was replaced");
        // What a publisher does after `EEXIST`: remove its own temporary.
        nest.remove(second.as_str()).expect("removes");
        let listed: Vec<String> = nest.list("").expect("lists").into_iter().map(|o| o.key).collect();
        assert_eq!(listed, vec![key], "one object, and nothing else");
    }

    /// R9: a publish consumes its temporary — one directory entry for the file, at once — where a
    /// hard link leaves a second name until it is unlinked (Box Drive skips such a file [B5]); and
    /// on a volume with an exclusive rename no hard link is made at all.
    #[test]
    fn a_publish_consumes_its_temporary_rather_than_linking_a_second_name() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone()));
        exclusive_publish_holds(&nest);
        assert!(!cloud.calls().contains(&"link"), "a hard link was made where the exclusive rename works: {:?}", cloud.calls());
        assert_eq!(nest.publish_method(), Some(PublishMethod::ExclusiveRename));
    }

    #[cfg(unix)]
    #[test]
    fn an_anchored_probe_classifies_the_descriptor_not_its_mutable_path() {
        #[derive(Debug)]
        struct DisagreeingVolume;

        impl FolderProvider for DisagreeingVolume {
            fn rename_exclusive_beneath(&self, _from: &Leaf, _to: &Leaf) -> io::Result<()> {
                Err(io::Error::from_raw_os_error(libc::ENOTSUP))
            }

            fn hard_link_beneath(&self, _from: &Leaf, _to: &Leaf) -> io::Result<()> {
                Err(io::Error::from_raw_os_error(libc::ENOTSUP))
            }

            fn volume_for_directory(&self, _path: &Path, _directory: &fs::File) -> Volume {
                Volume { network: true, ..Volume::default() }
            }

            fn volume(&self, _path: &Path) -> Volume {
                Volume { network: false, ..Volume::default() }
            }
        }

        let directory = scratch();
        let held = fs::File::open(directory.path()).unwrap();
        let method = probe_publish_beneath(
            &held,
            Path::new("/a/replaced/local/path"),
            &DisagreeingVolume,
            true,
        )
        .unwrap();

        assert_eq!(method, PublishMethod::CreateExclusive, "a network descriptor was classified from its replaced local path");
    }

    /// R10, rung 2: no exclusive rename, but hard links — published by a link, the temporary
    /// unlinked, an existing object never replaced.
    #[test]
    fn without_an_exclusive_rename_a_hard_link_publishes_and_never_replaces() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        cloud.refuse_exclusive_rename();
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone()));
        exclusive_publish_holds(&nest);
        assert_eq!(nest.publish_method(), Some(PublishMethod::LinkThenUnlink));
    }

    /// R10, rung 3 on a local volume: neither (exFAT, measured) — checked, then renamed, under this
    /// process's lock; an existing object never replaced.
    #[test]
    fn with_neither_on_a_local_volume_a_checked_rename_publishes_and_never_replaces() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        cloud.refuse_exclusive_rename();
        cloud.refuse_hard_links();
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone()));
        exclusive_publish_holds(&nest);
        assert_eq!(nest.publish_method(), Some(PublishMethod::CheckThenRename));
    }

    /// R10, rung 3 on a network volume (SMB): the final name created with `O_EXCL`, which the server
    /// enforces; an existing object never replaced.
    #[test]
    fn with_neither_on_a_network_volume_the_name_is_created_exclusively_and_never_replaced() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        cloud.refuse_exclusive_rename();
        cloud.refuse_hard_links();
        cloud.as_network_volume();
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone()));
        exclusive_publish_holds(&nest);
        assert_eq!(nest.publish_method(), Some(PublishMethod::CreateExclusive));
    }

    /// R10: never a hard link where the provider is one that skips multi-link files (Box Drive),
    /// even on a volume that has them.
    #[test]
    fn where_the_provider_skips_linked_files_no_hard_link_is_made() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        cloud.refuse_exclusive_rename();
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone())).without_hard_links();
        exclusive_publish_holds(&nest);
        assert!(!cloud.calls().contains(&"link"), "a hard link was made for a provider that skips them: {:?}", cloud.calls());
        assert_eq!(nest.publish_method(), Some(PublishMethod::CheckThenRename));
    }

    /// R11: a volume whose "exclusive" rename replaces what is there is caught by the probe, and
    /// never trusted with a publish.
    #[test]
    fn a_volume_that_ignores_the_exclusive_flag_is_not_trusted_with_it() {
        let dir = scratch();
        let cloud = Arc::new(FakeCloud::new());
        cloud.exclusive_rename_overwrites();
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), cloud.clone()));
        exclusive_publish_holds(&nest);
        assert_eq!(nest.publish_method(), Some(PublishMethod::LinkThenUnlink));
    }

    /// R12: with a staging folder of this Mac's own on the Nest's volume, a temporary is never in the
    /// Nest — not while it is written, not after it is published, the probe's included — so no
    /// provider uploads one; a registry's rename comes from there too.
    #[test]
    fn with_staging_outside_the_nest_no_temporary_is_ever_in_it() {
        let nest_dir = scratch();
        let data = scratch();
        let staging = data.path().join("sync-staging");
        let nest = anchored(LocalFolder::new(nest_dir.path(), device())).with_outside_staging(&staging);
        let key = keys::log_key(&device(), 1).expect("formats");
        let registry = keys::registry_key(&device());
        let temp = nest.put_temp(&key, b"a segment").expect("writes");
        let entry = nest.put_temp(&registry, b"an entry").expect("writes");
        assert!(files_under(nest_dir.path()).is_empty(), "a temporary was written into the Nest: {:?}", files_under(nest_dir.path()));
        assert_eq!(files_under(&staging).len(), 2, "the temporaries are in the outside staging: {:?}", files_under(&staging));
        nest.link(&temp, &key).expect("publishes");
        nest.rename(&entry, &registry).expect("publishes");
        // As `publish` does after a link.
        nest.remove(temp.as_str()).expect("removes");
        let mut published = vec![PathBuf::from(&key), PathBuf::from(&registry)];
        published.sort();
        assert_eq!(files_under(nest_dir.path()), published, "the Nest holds the two objects and nothing else");
        assert!(files_under(&staging).is_empty(), "something was left in the staging: {:?}", files_under(&staging));
        assert_eq!(nest.get(&key).expect("reads"), b"a segment");
        assert_eq!(nest.get(&registry).expect("reads"), b"an entry");
    }

    /// R12, the other side: a Nest on another volume stages inside it, in this device's own
    /// `staging.tmp/` — never at the Nest's root, where every Mac would make the same folder (R15) —
    /// and the probe leaves nothing there.
    #[test]
    fn staged_inside_the_nest_the_temporaries_are_in_this_devices_own_staging_folder() {
        let dir = scratch();
        let nest = anchored(LocalFolder::new(dir.path(), device()));
        let key = keys::log_key(&device(), 1).expect("formats");
        let temp = nest.put_temp(&key, b"a segment").expect("writes");
        assert!(temp.as_str().starts_with(&keys::staging_prefix(&device())), "{temp:?}");
        nest.link(&temp, &key).expect("publishes");
        let on_disk = files_under(dir.path());
        assert_eq!(on_disk, vec![PathBuf::from(&key)], "the staging folder is not empty, or something is at the root");
    }

    /// R30: a temporary an earlier run left in the outside staging — over an hour old, from another
    /// process — is swept; this process's own, and a recent one, are not.
    #[test]
    fn an_earlier_runs_temporary_is_swept_from_the_outside_staging_and_no_other() {
        let nest_dir = scratch();
        let data = scratch();
        let staging = data.path().join("sync-staging");
        fs::create_dir_all(&staging).expect("mkdir");
        let ours = u64::from(std::process::id()) << 24;
        let theirs = u64::from(std::process::id().wrapping_add(1)) << 24;
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
        let plant = |nonce: u64, at: Option<std::time::SystemTime>| {
            let path = staging.join(keys::temp_key("log-000009.dibs", &device(), nonce));
            fs::write(&path, b"left").expect("write");
            if let Some(at) = at {
                fs::File::options().write(true).open(&path).expect("open").set_modified(at).expect("mtime");
            }
            path
        };
        let stale = plant(theirs | 1, Some(old));
        let own = plant(ours | 99, Some(old));
        let recent = plant(theirs | 2, None);
        let nest = anchored(LocalFolder::new(nest_dir.path(), device())).with_outside_staging(&staging);
        let key = keys::log_key(&device(), 1).expect("formats");
        let temp = nest.put_temp(&key, b"x").expect("writes");
        nest.link(&temp, &key).expect("publishes");
        assert!(!stale.exists(), "an earlier run's temporary was left");
        assert!(own.exists(), "this process's own temporary was swept");
        assert!(recent.exists(), "a temporary under an hour old was swept");
    }

    /// R30, DIBS-M58 c5: staged inside the Nest (a drive, a share), an earlier run's temporary of
    /// THIS device, over the age floor, is swept when this run first stages — by its owner only:
    /// another device's, this process's own and a young one stay.
    #[test]
    fn an_earlier_runs_temporary_is_swept_from_this_devices_own_staging_in_the_nest_and_no_other() {
        let nest_dir = scratch();
        let staging = nest_dir.path().join(keys::staging_prefix(&device()));
        fs::create_dir_all(&staging).expect("mkdir");
        let ours = u64::from(std::process::id()) << 24;
        let theirs = u64::from(std::process::id().wrapping_add(1)) << 24;
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
        let plant = |name: String, at: Option<std::time::SystemTime>| {
            let path = staging.join(name);
            fs::write(&path, b"left").expect("write");
            if let Some(at) = at {
                fs::File::options().write(true).open(&path).expect("open").set_modified(at).expect("mtime");
            }
            path
        };
        let stale = plant(keys::temp_key("log-000009.dibs", &device(), theirs | 1), Some(old));
        let own = plant(keys::temp_key("log-000009.dibs", &device(), ours | 99), Some(old));
        let recent = plant(keys::temp_key("log-000009.dibs", &device(), theirs | 2), None);
        let peers = plant(keys::temp_key("log-000009.dibs", &other_device(), theirs | 3), Some(old));
        let not_a_temporary = plant("notes.txt".to_owned(), Some(old));
        // A publish probe a crashed run left (the providers re-check's #12): this device's folder
        // holds only its own, so it is swept too.
        let probe = plant(format!("probe-a.{}.0{}", std::process::id().wrapping_add(1), keys::TEMP_SUFFIX), Some(old));
        let nest = anchored(LocalFolder::new(nest_dir.path(), device()));
        let key = keys::log_key(&device(), 1).expect("formats");
        let temp = nest.put_temp(&key, b"x").expect("writes");
        nest.link(&temp, &key).expect("publishes");
        assert!(!stale.exists(), "an earlier run's temporary of this device was left in its staging folder");
        assert!(own.exists(), "this process's own temporary was swept");
        assert!(recent.exists(), "a temporary under the age floor was swept");
        assert!(peers.exists(), "another device's temporary was swept");
        assert!(not_a_temporary.exists(), "a file that is not a temporary was swept");
        assert!(!probe.exists(), "an earlier run's publish probe was left in this device's staging folder");
    }

    /// R30: on FAT32 and exFAT, which keep local time, a stamp can jump an hour when the time zone
    /// does; the age floor there is two hours and two seconds.
    #[test]
    fn the_age_floor_is_two_hours_where_a_volume_keeps_local_time() {
        let local = |fs: &str| Volume { fs: fs.to_owned(), ..Volume::default() };
        assert_eq!(stale_after(&local("apfs")), std::time::Duration::from_secs(3600 + 2));
        assert_eq!(stale_after(&local("msdos")), std::time::Duration::from_secs(2 * 3600 + 2));
        assert_eq!(stale_after(&local("exfat")), std::time::Duration::from_secs(2 * 3600 + 2));
    }

    /// P6 (the final re-check's #14): at the root and its `devices/`, every listing error is an error
    /// — EIO, ETIMEDOUT, ENOTCONN, EDEADLK as well as a refusal — never an empty folder, in which
    /// every other Mac would look gone. A `devices/` not there yet is empty; below a Mac's own
    /// folder, an unreadable directory is still passed over.
    #[test]
    fn a_root_or_devices_listing_that_fails_in_any_way_is_an_error() {
        for errno in [libc::EIO, libc::ETIMEDOUT, libc::ENOTCONN, libc::EDEADLK, libc::ENOTDIR] {
            let refused = listing_refused(&io::Error::from_raw_os_error(errno), true);
            assert!(matches!(refused, Some(NestError::RootUnusable { .. })), "errno {errno}: {refused:?}");
        }
        assert_eq!(listing_refused(&io::Error::from_raw_os_error(libc::EPERM), true), Some(NestError::NotPermitted { privacy: true }));
        assert_eq!(listing_refused(&io::Error::from_raw_os_error(libc::EACCES), true), Some(NestError::NotPermitted { privacy: false }));
        assert_eq!(listing_refused(&io::Error::from(io::ErrorKind::NotFound), true), None);
        assert_eq!(listing_refused(&io::Error::from_raw_os_error(libc::EIO), false), None);
    }

    /// R8, R15: a Mac that joined a Nest never makes its shared `devices/` folder — the one a
    /// provider duplicates (`devices 2`) when two Macs make it before either sees the other's. Once
    /// the provider has brought it, the joiner makes its own folder inside.
    #[test]
    fn a_mac_that_joined_never_makes_the_shared_devices_folder() {
        for outside in [false, true] {
            let dir = scratch();
            let data = scratch();
            let mut nest = anchored(LocalFolder::new(dir.path(), device())).as_joiner();
            if outside {
                nest = nest.with_outside_staging(data.path().join("staging"));
            }
            let key = keys::log_key(&device(), 1).expect("formats");
            let published = nest.put_temp(&key, b"x").and_then(|t| nest.link(&t, &key));
            assert!(published.is_err(), "a joiner published into a Nest whose devices folder is not here (outside staging: {outside})");
            assert!(!dir.path().join(keys::DEVICES_FOLDER).exists(), "a joiner made the shared devices folder (outside staging: {outside})");
            fs::create_dir(dir.path().join(keys::DEVICES_FOLDER)).expect("mkdir");
            let temp = nest.put_temp(&key, b"x").expect("writes");
            nest.link(&temp, &key).expect("publishes once the folder is here");
            assert_eq!(nest.get(&key).expect("reads"), b"x");
        }
    }

    /// R18: a read of a File Provider's placeholder that cannot finish yet — `ETIMEDOUT` offline,
    /// `EDEADLK` where this process may not materialise it — is "not downloaded yet", asked for again
    /// on a later round, and never named as damage.
    #[test]
    #[cfg(unix)]
    fn a_read_the_provider_cannot_satisfy_yet_is_not_downloaded_never_damage() {
        for errno in [libc::ETIMEDOUT, libc::EDEADLK] {
            let e = io::Error::from_raw_os_error(errno);
            assert_eq!(LocalFolder::io("devices/x/log-000001.dibs", &e), NestError::NotDownloaded { key: "devices/x/log-000001.dibs".into() }, "{e}");
            assert!(not_on_this_mac_yet(&e));
        }
        assert!(!not_on_this_mac_yet(&io::Error::from(io::ErrorKind::PermissionDenied)));
    }

    /// R29: a listing never vouches for a stamp younger than the coarsest clock a volume keeps —
    /// FAT32 rounds down to two seconds (measured), HFS+ and the providers' APIs to one — because two
    /// writes inside one tick share a stamp. Such an object is listed with no stamp, which makes a
    /// reader look again; once the tick has passed, its stamp is given.
    #[test]
    fn a_stamp_younger_than_the_coarsest_clock_is_not_vouched_for() {
        let dir = scratch();
        let now = Arc::new(Mutex::new(std::time::SystemTime::now()));
        let clock = now.clone();
        let nest = anchored(LocalFolder::new(dir.path(), device())).with_clock(Arc::new(move || *clock.lock().expect("the clock")));
        let key = keys::registry_key(&device());
        let temp = nest.put_temp(&key, b"an entry").expect("writes");
        nest.rename(&temp, &key).expect("publishes");
        let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        fs::File::options().write(true).open(dir.path().join(&key)).expect("open").set_modified(tick).expect("a stamp");
        let stamp = |nest: &LocalFolder| nest.list("").expect("lists").into_iter().find(|o| o.key == key).expect("listed").modified;
        *now.lock().expect("the clock") = tick + std::time::Duration::from_secs(1);
        assert_eq!(stamp(&nest), None, "a stamp one second old was vouched for");
        *now.lock().expect("the clock") = tick + std::time::Duration::from_secs(10);
        assert_eq!(stamp(&nest), Some(1_800_000_000 * 1_000_000_000));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_evicted_between_the_check_and_open_is_not_read_on_the_sync_thread() {
        #[derive(Debug, Default)]
        struct EvictsAfterFirstCheck {
            checks: AtomicU64,
        }

        impl FolderProvider for EvictsAfterFirstCheck {
            fn is_placeholder_checked(&self, _path: &Path, _facts: crate::fs_anchor::Facts) -> bool {
                self.checks.fetch_add(1, Ordering::SeqCst) > 0
            }
        }

        let dir = scratch();
        let key = keys::log_key(&device(), 1).unwrap();
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"would synchronously materialise").unwrap();
        let provider = Arc::new(EvictsAfterFirstCheck::default());
        let nest = anchored(LocalFolder::with_provider(dir.path(), device(), provider.clone()));

        let result = nest.get_bounded(&key, 64);

        assert_eq!(result, Err(NestError::NotDownloaded { key }));
        assert_eq!(provider.checks.load(Ordering::SeqCst), 2, "placeholder state was not rechecked on the opened file");
        assert_eq!(nest.bytes_read(), 0, "an evicted file was read on the sync thread");
    }

    #[cfg(unix)]
    #[test]
    fn an_eviction_after_the_open_fails_closed_without_reading_bytes() {
        let dir = scratch();
        let key = keys::log_key(&device(), 1).unwrap();
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"would synchronously materialise").unwrap();
        let policy = Arc::new(crate::platform::fake::FakeDatalessFilePolicy::default());
        policy.fail_next_read();
        let nest = anchored(LocalFolder::new(dir.path(), device()).with_dataless_file_policy(policy.clone()));

        let result = nest.get_bounded(&key, 64);

        assert_eq!(result, Err(NestError::EvictedDuringRead { key: key.clone() }));
        assert_eq!(policy.read_count(), 1, "the sync read did not pass through the platform policy");
        assert!(!policy.active_on_current_thread(), "the refused round changed the next round's directory policy");
        assert_eq!(nest.bytes_read(), 0, "a late-evicted file handed bytes to the sync round");

        assert_eq!(nest.get_bounded(&key, 64).unwrap(), b"would synchronously materialise");
        assert_eq!(policy.read_count(), 2);
        assert!(!policy.active_on_current_thread(), "the successful round changed the next round's directory policy");
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_replaced_after_the_size_check_is_not_followed_by_the_open() {
        let dir = scratch();
        let outside = scratch();
        let device = device();
        let key = keys::log_key(&device, 1).expect("formats");
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, b"inside").expect("write");
        let nest = anchored(LocalFolder::new(dir.path(), device.clone()));
        let (checked_path, checked_facts) = nest.before_read(&key, 64).expect("the regular file passes the size check");

        let outside_path = outside.path().join(device.as_str()).join("log-000001.dibs");
        fs::create_dir_all(outside_path.parent().expect("parent")).expect("mkdir");
        fs::write(&outside_path, b"outside secret").expect("write");
        fs::rename(dir.path().join("devices"), dir.path().join("devices-real")).expect("moves parent");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("devices")).expect("swaps parent");

        assert!(
            nest.open_regular(&key, &checked_path, checked_facts, 64).is_err(),
            "the final open followed the parent link to the outside file"
        );
        assert_eq!(fs::read(&outside_path).unwrap(), b"outside secret");
    }

    #[cfg(unix)]
    #[test]
    fn a_download_request_keeps_the_anchored_file_when_its_parent_is_replaced() {
        #[derive(Debug)]
        struct SwappingDownloader {
            root: PathBuf,
            outside: PathBuf,
            read: Arc<Mutex<Vec<u8>>>,
        }

        impl FolderProvider for SwappingDownloader {
            fn request_download_file(&self, _path: &Path, mut file: fs::File) -> io::Result<()> {
                fs::rename(self.root.join("devices"), self.root.join("devices-old"))?;
                std::os::unix::fs::symlink(&self.outside, self.root.join("devices"))?;
                file.read_to_end(&mut lock(&self.read))?;
                Ok(())
            }
        }

        let holder = scratch();
        let root = holder.path().join("Nest");
        let outside = holder.path().join("Outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let key = keys::log_key(&device(), 1).unwrap();
        let relative = key.strip_prefix("devices/").unwrap();
        let inside_path = root.join(&key);
        let outside_path = outside.join(relative);
        fs::create_dir_all(inside_path.parent().unwrap()).unwrap();
        fs::create_dir_all(outside_path.parent().unwrap()).unwrap();
        fs::write(&inside_path, b"anchored").unwrap();
        fs::write(&outside_path, b"outside").unwrap();
        let read = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(SwappingDownloader {
            root: root.clone(),
            outside: outside.clone(),
            read: read.clone(),
        });
        let nest = anchored(LocalFolder::with_provider(&root, device(), provider));

        nest.request_download(&key).unwrap();

        assert_eq!(&*lock(&read), b"anchored");
        assert_eq!(fs::read(outside_path).unwrap(), b"outside");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_swapped_in_after_the_sync_size_check_is_refused_without_blocking() {
        use std::os::unix::ffi::OsStrExt;
        let dir = scratch();
        let key = keys::log_key(&device(), 1).unwrap();
        let path = dir.path().join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"inside").unwrap();
        let nest = LocalFolder::open(dir.path(), device(), &FolderGuards::default()).unwrap();
        let (checked_path, checked_facts) = nest.before_read(&key, 64).unwrap();
        fs::remove_file(&path).unwrap();
        let fifo = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

        let result = nest.open_regular(&key, &checked_path, checked_facts, 64);

        assert!(matches!(result, Err(NestError::Unreadable { .. })), "{result:?}");
    }

    #[cfg(unix)]
    #[test]
    fn open_keeps_the_path_the_user_chose_while_operations_use_its_anchor() {
        // A Finder-selected symlink and macOS's `/var` spelling are user-facing facts. Resolving
        // them for authority must not replace the path Settings shows back to the user.
        let holder = scratch();
        let actual = holder.path().join("actual-nest");
        let chosen = holder.path().join("chosen-nest");
        fs::create_dir(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, &chosen).unwrap();

        let nest = LocalFolder::open(&chosen, device(), &FolderGuards::default()).unwrap();

        assert_eq!(nest.root(), chosen);
        assert!(nest.list("").unwrap().is_empty(), "the preserved spelling still uses the anchored directory");
    }

    #[test]
    fn open_validates_before_it_returns_a_usable_nest() {
        let dir = scratch();
        let guards = FolderGuards::default();

        assert!(
            LocalFolder::open(dir.path().join("not-there"), device(), &guards).is_err(),
            "a folder that is not there must not become a Nest"
        );

        let nest = LocalFolder::open(dir.path(), device(), &guards).expect("a real folder opens");
        assert_eq!(nest.root(), dir.path());
    }
}
