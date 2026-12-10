//! In-memory doubles for the three seams, and the one rule that governs them.
//!
//! > *"A fake must not accept what production refuses. `FakeBundles` duplicates
//! > the URL scheme allowlist deliberately, because a lenient double lets a
//! > test assert a verb 'works' on input the real thing rejects."*
//! > — `AGENTS.md:97`
//!
//! That rule is the reason this file is longer than a `HashMap` wrapper needs
//! to be, and it binds hardest on one method. **[`FakeNest::link`] must fail
//! [`NestError::AlreadyExists`] when the target key is present.** A `FakeNest`
//! whose `link` overwrote would let `DIBS-M56` criterion 3 and `DIBS-M58`
//! criterion 6 both go green while the real backend destroyed a sealed segment
//! of a user's real history — which is the exact failure both criteria were
//! written to prevent. `a_lenient_link_would_have_let_the_worst_bug_through`
//! asserts the strictness directly, so a future simplification of this file
//! fails a test rather than quietly weakening every test above it.
//!
//! Gated on `any(test, debug_assertions)` where it is declared (`backend/mod.rs`), for the same
//! reason `Secrets::in_memory` is: integration tests under `tests/` link the library *without*
//! `cfg(test)`, so a fake that only exists under `cfg(test)` is a fake they cannot reach — and a
//! release build, which is what a user runs, compiles none of it.
//!
//! # The faults, and why they are the substrate rather than a luxury
//!
//! Several criteria describe states no real folder will produce on demand, and
//! a fake that cannot produce them leaves those criteria untestable:
//!
//! * a key visible to `list` but erroring on `get` — an iCloud `.icloud`
//!   placeholder, i.e. a file evicted to the cloud;
//! * a `get` returning a short prefix — a partially-uploaded file, which is
//!   the state `DIBS-M57`'s whole truncated-tail argument is about;
//! * `list` returning keys in an arbitrary order, and returning the same key
//!   twice — `DIBS-M66`'s commutativity and idempotence;
//! * an unrecognised object in the root — `DIBS-M56` criterion 7's `.DS_Store`
//!   and `log-000042 2.dibs`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::local_folder::FolderProvider;
use super::{Nest, NestError, NestObject, TempKey};
use crate::sync::{crypto::NestKey, HostIdentity, KeyStorage, SyncError, SyncSecrets};

/// One thing a backend did, in the order it did it.
///
/// `DIBS-M58` criterion 6 asserts over a **recorded sequence** — *"the recorded
/// sequence is exactly: one write to a temporary key, then one `link`"*, with
/// *"no `rename` to the target key at any point"* and *"no write to the target
/// key at any point"*. Those are statements about operations, not about final
/// state, so the fake has to remember what it was asked to do and not only
/// what it ended up holding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    List { prefix: String },
    Get { key: String },
    /// A read of at most the first `n` bytes.
    GetPrefix { key: String, n: usize },
    PutTemp { key: String, len: usize },
    Link { from: String, to: String },
    Rename { from: String, to: String },
    Remove { key: String },
}

impl Op {
    /// The key this operation targeted, for a census over a recorded sequence.
    pub fn target(&self) -> &str {
        match self {
            Op::List { prefix } => prefix,
            Op::Get { key } | Op::GetPrefix { key, .. } | Op::PutTemp { key, .. } | Op::Remove { key } => key,
            Op::Link { to, .. } | Op::Rename { to, .. } => to,
        }
    }
}

/// What a fake should do instead of behaving.
#[derive(Debug, Clone, Default)]
pub struct Faults {
    /// Keys that `list` reports and `get` refuses for a reason waiting will not fix.
    pub unreadable: Vec<String>,
    /// Keys that are iCloud placeholders: `list` reports them, `get` says
    /// [`NestError::NotDownloaded`], and each [`Nest::request_download`] brings one closer — the
    /// value is how many requests until the bytes are here. `u32::MAX` never arrives (offline).
    /// A bounded count rather than a clock, so a test of "evicted, then downloaded" is exact.
    pub not_downloaded: BTreeMap<String, u32>,
    /// Keys whose reader reports an overlapping in-place update. The object stays present for a
    /// later stable round.
    pub changed_while_reading: Vec<String>,
    /// Refuse a `put_temp` that would take the bytes written past this many: a full disk.
    pub disk_full_after: Option<usize>,
    /// Keys whose `get` returns only the first N bytes. A partial upload.
    pub truncate_to: BTreeMap<String, usize>,
    /// Reverse every listing, which is the cheapest way to make an
    /// order-dependent caller fail deterministically.
    pub reverse_listings: bool,
    /// Report every listed key twice.
    pub duplicate_listings: bool,
    /// Refuse to read the root at all.
    pub root_unusable: Option<String>,
    /// Let this many more `list` calls through, then refuse every one after: a folder that went
    /// away in the middle of a round, after the pull had already read it.
    pub lists_before_failing: Option<usize>,
    /// Keys whose listing reports this length rather than the bytes held: an iCloud placeholder's
    /// logical size, which a listing shows before a byte of it is on this Mac.
    pub listed_len: BTreeMap<String, u64>,
}

/// An in-memory Nest.
#[derive(Debug, Default)]
pub struct FakeNest {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    objects: BTreeMap<String, Vec<u8>>,
    /// Each object's modification stamp: a counter bumped by every write, which is all a reader
    /// may assume of a real folder's mtime — that it changes when the object does.
    versions: BTreeMap<String, u64>,
    clock: u64,
    ops: Vec<Op>,
    faults: Faults,
    /// Bytes `put_temp` has written, for [`Faults::disk_full_after`].
    written: usize,
    /// Every `request_download`, in order.
    downloads: Vec<String>,
    /// A counter, so two `put_temp` calls for one target key do not collide.
    /// The real backend gets uniqueness from the device uuid plus the
    /// filesystem; the fake has no device uuid to hand, and a colliding
    /// temporary name would be the fake being *more* permissive than
    /// production about something production is careful about.
    temp_counter: u64,
}

impl FakeNest {
    /// An empty Nest.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty Nest that will misbehave in the named ways.
    pub fn with_faults(faults: Faults) -> Self {
        Self {
            state: Mutex::new(State {
                faults,
                ..State::default()
            }),
        }
    }

    /// Put an object there without recording an operation, as a peer's device
    /// would have.
    ///
    /// Named `preload` rather than `put` precisely so that it cannot be
    /// mistaken for the publish path: a test that wants to assert what a
    /// publish *did* must not have used the same door.
    pub fn preload(&self, key: &str, bytes: &[u8]) {
        let mut state = self.lock();
        state.write(key, bytes.to_vec());
    }

    /// The bytes currently at `key`, without recording a `get`.
    pub fn peek(&self, key: &str) -> Option<Vec<u8>> {
        self.lock().objects.get(key).cloned()
    }

    /// How many objects are in the Nest.
    pub fn object_count(&self) -> usize {
        self.lock().objects.len()
    }

    /// Every key, sorted, without recording a `list`.
    pub fn keys(&self) -> Vec<String> {
        self.lock().objects.keys().cloned().collect()
    }

    /// Everything that has been asked of this Nest, in order.
    pub fn ops(&self) -> Vec<Op> {
        self.lock().ops.clone()
    }

    /// Forget the recorded sequence, so a test can assert over one phase.
    pub fn clear_ops(&self) {
        self.lock().ops.clear();
    }

    /// The faults in force now.
    pub fn faults(&self) -> Faults {
        self.lock().faults.clone()
    }

    /// Change the faults mid-run: an upload completes, the disk is freed, the network returns.
    pub fn set_faults(&self, faults: Faults) {
        self.lock().faults = faults;
    }

    /// Every key a download was requested for, in order.
    pub fn downloads_requested(&self) -> Vec<String> {
        self.lock().downloads.clone()
    }

    /// Remove an object as a provider or a person would — no operation recorded.
    pub fn evict(&self, key: &str) {
        let mut state = self.lock();
        state.objects.remove(key);
        state.versions.remove(key);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned mutex here means a test panicked while holding it, and
        // the panic is the interesting failure. Recovering the guard keeps the
        // original assertion message visible instead of replacing it with a
        // second panic about poisoning.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl State {
    fn write(&mut self, key: &str, bytes: Vec<u8>) {
        self.clock += 1;
        self.versions.insert(key.to_string(), self.clock);
        self.objects.insert(key.to_string(), bytes);
    }

    /// The bytes a read of `key` is handed, after the faults: what a real folder would give.
    fn readable(&self, key: &str) -> Result<Vec<u8>, NestError> {
        if let Some(why) = self.faults.root_unusable.clone() {
            return Err(NestError::RootUnusable { why });
        }
        if self.faults.unreadable.iter().any(|k| k == key) {
            return Err(NestError::Unreadable { key: key.to_string(), why: "permission denied".to_string() });
        }
        if self.faults.not_downloaded.get(key).is_some_and(|left| *left > 0) {
            return Err(NestError::NotDownloaded { key: key.to_string() });
        }
        if self.faults.changed_while_reading.iter().any(|changed| changed == key) {
            return Err(NestError::ChangedWhileReading { key: key.to_string() });
        }
        let bytes = self.objects.get(key).ok_or_else(|| NestError::NotFound { key: key.to_string() })?;
        if let Some(n) = self.faults.truncate_to.get(key) {
            return Ok(bytes[..(*n).min(bytes.len())].to_vec());
        }
        Ok(bytes.clone())
    }
}

impl Nest for FakeNest {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        let mut state = self.lock();
        state.ops.push(Op::List {
            prefix: prefix.to_string(),
        });
        if let Some(why) = state.faults.root_unusable.clone() {
            return Err(NestError::RootUnusable { why });
        }
        if let Some(left) = state.faults.lists_before_failing.as_mut() {
            if *left == 0 {
                return Err(NestError::RootUnusable { why: "the folder went away mid-round".into() });
            }
            *left -= 1;
        }
        let mut out: Vec<NestObject> = state
            .objects
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| NestObject {
                modified: state.versions.get(k).copied(),
                key: k.clone(),
                // A partial upload is listed at the length that is there, as a real folder lists it.
                len: state.faults.listed_len.get(k).copied().unwrap_or_else(|| {
                    state.faults.truncate_to.get(k).map_or(v.len(), |n| (*n).min(v.len())) as u64
                }),
            })
            .collect();
        if state.faults.duplicate_listings {
            out.extend(out.clone());
        }
        if state.faults.reverse_listings {
            out.reverse();
        }
        Ok(out)
    }

    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        let mut state = self.lock();
        state.ops.push(Op::Get { key: key.to_string() });
        // A real folder refuses on the length it lists, before reading: so does this, on the
        // length IT lists (a placeholder's logical size included).
        if let Some(len) = state.faults.listed_len.get(key).copied() {
            if len > at_most && state.objects.contains_key(key) {
                return Err(NestError::TooLarge { key: key.to_string(), len });
            }
        }
        let bytes = state.readable(key)?;
        if bytes.len() as u64 > at_most {
            return Err(NestError::TooLarge { key: key.to_string(), len: bytes.len() as u64 });
        }
        Ok(bytes)
    }

    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        let mut state = self.lock();
        state.ops.push(Op::GetPrefix { key: key.to_string(), n });
        let mut bytes = state.readable(key)?;
        bytes.truncate(n);
        Ok(bytes)
    }

    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError> {
        let mut state = self.lock();
        if let Some(why) = state.faults.root_unusable.clone() {
            return Err(NestError::RootUnusable { why });
        }
        if let Some(limit) = state.faults.disk_full_after {
            if state.written + bytes.len() > limit {
                return Err(NestError::DiskFull);
            }
        }
        state.written += bytes.len();
        state.temp_counter += 1;
        let temp = format!("{target_key}.fake-{}.tmp", state.temp_counter);
        state.ops.push(Op::PutTemp {
            key: temp.clone(),
            len: bytes.len(),
        });
        state.write(&temp, bytes.to_vec());
        Ok(TempKey::new(temp))
    }

    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        let mut state = self.lock();
        state.ops.push(Op::Link {
            from: temp.as_str().to_string(),
            to: target_key.to_string(),
        });
        if let Some(why) = state.faults.root_unusable.clone() {
            return Err(NestError::RootUnusable { why });
        }
        // THE STRICTNESS THAT MATTERS. Production's `link(2)` fails EEXIST and
        // leaves the existing object untouched; so does this. A fake that
        // overwrote here would make every publish test green and the product
        // lose history.
        if state.objects.contains_key(target_key) {
            return Err(NestError::AlreadyExists {
                key: target_key.to_string(),
            });
        }
        let bytes = state
            .objects
            .get(temp.as_str())
            .ok_or_else(|| NestError::NotFound {
                key: temp.as_str().to_string(),
            })?
            .clone();
        state.write(target_key, bytes);
        // `link(2)` leaves the source in place; the publisher unlinks it.
        Ok(())
    }

    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        let mut state = self.lock();
        state.ops.push(Op::Rename {
            from: temp.as_str().to_string(),
            to: target_key.to_string(),
        });
        if let Some(why) = state.faults.root_unusable.clone() {
            return Err(NestError::RootUnusable { why });
        }
        let bytes = state
            .objects
            .remove(temp.as_str())
            .ok_or_else(|| NestError::NotFound {
                key: temp.as_str().to_string(),
            })?;
        // Replaces, by design. This is the one primitive that may.
        state.versions.remove(temp.as_str());
        state.write(target_key, bytes);
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), NestError> {
        let mut state = self.lock();
        state.ops.push(Op::Remove {
            key: key.to_string(),
        });
        state.objects.remove(key);
        state.versions.remove(key);
        // Removing something that is not there is not an error: the publisher
        // cleans up its own temporary after a `link`, and a retry of that
        // cleanup must not become a fault the user sees.
        Ok(())
    }

    fn request_download(&self, key: &str) -> Result<(), NestError> {
        let mut state = self.lock();
        state.downloads.push(key.to_string());
        if let Some(left) = state.faults.not_downloaded.get_mut(key) {
            if *left != u32::MAX {
                *left = left.saturating_sub(1);
            }
        }
        Ok(())
    }
}

/// A sync provider a test controls, for a [`super::local_folder::LocalFolder`] over a real
/// directory: placeholders that arrive after a number of download requests, and a folder that
/// refuses hard links.
#[derive(Debug, Default)]
pub struct FakeCloud {
    state: Mutex<CloudState>,
}

#[derive(Debug, Default)]
struct CloudState {
    /// Path → requests until it is downloaded. `u32::MAX` is never.
    placeholders: BTreeMap<PathBuf, u32>,
    requested: Vec<PathBuf>,
    coordinated: BTreeSet<PathBuf>,
    refuse_hard_links: bool,
    /// `ENOTSUP` from the exclusive rename, as exFAT and SMB give it.
    refuse_exclusive_rename: bool,
    /// An exclusive rename that replaces what is there: a volume that ignores the flag.
    exclusive_rename_overwrites: bool,
    /// The folder is on a network volume.
    network: bool,
    /// Every hard link and exclusive rename asked for, in order: `"link"` or `"rename-excl"`.
    calls: Vec<&'static str>,
}

impl FakeCloud {
    pub fn new() -> Self {
        Self::default()
    }

    /// Make `path` a placeholder that arrives after `requests` download requests.
    pub fn evict(&self, path: &Path, requests: u32) {
        self.lock().placeholders.insert(path.to_path_buf(), requests);
    }

    /// Refuse `link(2)` with `ENOTSUP`, as FAT, exFAT and SMB do.
    pub fn refuse_hard_links(&self) {
        self.lock().refuse_hard_links = true;
    }

    /// Refuse the exclusive rename with `ENOTSUP`, as exFAT does (measured) and SMB is reported to.
    pub fn refuse_exclusive_rename(&self) {
        self.lock().refuse_exclusive_rename = true;
    }

    /// An exclusive rename that replaces an existing target: a volume that ignores the flag.
    pub fn exclusive_rename_overwrites(&self) {
        self.lock().exclusive_rename_overwrites = true;
    }

    /// Say the folder is on a network volume.
    pub fn as_network_volume(&self) {
        self.lock().network = true;
    }

    /// The hard links and exclusive renames asked for, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.lock().calls.clone()
    }

    pub fn requested(&self) -> Vec<PathBuf> {
        self.lock().requested.clone()
    }

    /// Every path a write was coordinated for.
    pub fn coordinated(&self) -> BTreeSet<PathBuf> {
        self.lock().coordinated.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CloudState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl FolderProvider for FakeCloud {
    fn is_placeholder(&self, path: &Path) -> bool {
        self.lock().placeholders.get(path).is_some_and(|left| *left > 0)
    }

    fn request_download(&self, path: &Path) -> io::Result<()> {
        let mut state = self.lock();
        state.requested.push(path.to_path_buf());
        if let Some(left) = state.placeholders.get_mut(path) {
            if *left != u32::MAX {
                *left = left.saturating_sub(1);
            }
        }
        Ok(())
    }

    fn coordinate_write(&self, path: &Path, write: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        self.lock().coordinated.insert(path.to_path_buf());
        write()
    }

    fn rename_exclusive(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (refused, overwrites) = {
            let mut state = self.lock();
            state.calls.push("rename-excl");
            (state.refuse_exclusive_rename, state.exclusive_rename_overwrites)
        };
        if refused {
            return Err(io::Error::from_raw_os_error(enotsup()));
        }
        if overwrites {
            return std::fs::rename(from, to);
        }
        super::local_folder::rename_exclusive(from, to)
    }

    #[cfg(unix)]
    fn rename_exclusive_beneath(
        &self,
        from: &crate::fs_anchor::Leaf,
        to: &crate::fs_anchor::Leaf,
    ) -> io::Result<()> {
        let (refused, overwrites) = {
            let mut state = self.lock();
            state.calls.push("rename-excl");
            (state.refuse_exclusive_rename, state.exclusive_rename_overwrites)
        };
        if refused {
            return Err(io::Error::from_raw_os_error(enotsup()));
        }
        if overwrites {
            return from.rename_to(to);
        }
        from.rename_exclusive_to(to)
    }

    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        let refused = {
            let mut state = self.lock();
            state.calls.push("link");
            state.refuse_hard_links
        };
        if refused {
            return Err(io::Error::from_raw_os_error(enotsup()));
        }
        std::fs::hard_link(from, to)
    }

    #[cfg(unix)]
    fn hard_link_beneath(
        &self,
        from: &crate::fs_anchor::Leaf,
        to: &crate::fs_anchor::Leaf,
    ) -> io::Result<()> {
        let refused = {
            let mut state = self.lock();
            state.calls.push("link");
            state.refuse_hard_links
        };
        if refused {
            return Err(io::Error::from_raw_os_error(enotsup()));
        }
        from.hard_link_to(to)
    }

    #[cfg(unix)]
    fn volume_for_directory(&self, path: &Path, _directory: &std::fs::File) -> super::local_folder::Volume {
        self.volume(path)
    }

    fn volume(&self, path: &Path) -> super::local_folder::Volume {
        let network = self.lock().network;
        super::local_folder::Volume { network, ..super::local_folder::volume_of(path) }
    }
}

/// `ENOTSUP`, as the platform numbers it.
fn enotsup() -> i32 {
    #[cfg(unix)]
    {
        libc::ENOTSUP
    }
    #[cfg(not(unix))]
    {
        95
    }
}

/// A hardware id a test chooses.
#[derive(Debug, Clone)]
pub struct FakeHostIdentity {
    answer: Result<String, String>,
    account: String,
}

impl FakeHostIdentity {
    /// A machine whose hardware id reads successfully.
    pub fn new(hardware_id: impl Into<String>) -> Self {
        Self {
            answer: Ok(hardware_id.into()),
            account: String::new(),
        }
    }

    /// The same machine, as another user account on it.
    pub fn with_account(mut self, account: impl Into<String>) -> Self {
        self.account = account.into();
        self
    }

    /// A machine whose hardware id cannot be read.
    ///
    /// Exists so that the *failure* path is testable, because the rule about it
    /// is a correctness property: a device that falls back to a random id
    /// abandons its own log prefix and mints a ghost device on every launch.
    pub fn unreadable(why: impl Into<String>) -> Self {
        Self {
            answer: Err(why.into()),
            account: String::new(),
        }
    }
}

impl HostIdentity for FakeHostIdentity {
    fn hardware_id(&self) -> Result<String, SyncError> {
        self.answer
            .clone()
            .map_err(SyncError::HardwareIdUnreadable)
    }

    fn account_id(&self) -> String {
        self.account.clone()
    }
}

/// A secret store in memory.
///
/// Modelled on `Secrets::in_memory()`. It holds the key and hands it back, and reports the storage
/// a test chose, so the setup flow's two branches — "your other Macs will get it through iCloud
/// Keychain" and "type this code on your other Mac" — are both reachable without a Keychain.
#[derive(Debug)]
pub struct MemorySyncSecrets {
    stored: Mutex<Option<NestKey>>,
    storage: KeyStorage,
    /// A Keychain that refuses every read, as a locked or damaged one does.
    refusing: std::sync::atomic::AtomicBool,
}

impl Default for MemorySyncSecrets {
    fn default() -> Self {
        Self { stored: Mutex::new(None), storage: KeyStorage::ThisMac, refusing: Default::default() }
    }
}

impl MemorySyncSecrets {
    /// An empty store — sync has never been turned on.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty store that reports storing into iCloud Keychain.
    pub fn synchronizable() -> Self {
        Self { storage: KeyStorage::ICloudKeychain, ..Self::default() }
    }

    /// A store that already holds a key.
    pub fn holding(key: NestKey) -> Self {
        Self { stored: Mutex::new(Some(key)), ..Self::default() }
    }

    /// From now on every read fails (`true`), or works again (`false`).
    pub fn refuse_reads(&self, refusing: bool) {
        self.refusing.store(refusing, std::sync::atomic::Ordering::SeqCst);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<NestKey>> {
        self.stored.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SyncSecrets for MemorySyncSecrets {
    fn load_key(&self) -> Result<Option<NestKey>, SyncError> {
        if self.refusing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(SyncError::SecretStore("the Keychain refused the read (-25308)".into()));
        }
        Ok(self.lock().clone())
    }

    fn store_key(&self, key: &NestKey) -> Result<KeyStorage, SyncError> {
        *self.lock() = Some(key.clone());
        Ok(self.storage)
    }

    fn delete_key(&self) -> Result<(), SyncError> {
        *self.lock() = None;
        Ok(())
    }
}

/// A board as [`FakeHistory`] holds it: its name, its key and its members `(hash, key)`.
pub type FakeBoard = (String, String, Vec<(String, String)>);

/// One Mac's clipboard history, in memory: what [`crate::sync::apply::LocalHistory`] writes to, so
/// an engine can be driven end to end — and two of them compared — with no `dibs.db`.
///
/// It applies operations the way the store will: an upsert of a hidden clip keeps no preview but
/// its name, a removal removes, a flavour attaches to the clip it names and to nothing else.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FakeHistory {
    pub clips: BTreeMap<String, crate::sync::apply::AppliedClip>,
    pub notes: BTreeMap<String, (String, String, bool)>,
    pub settings: BTreeMap<String, String>,
    pub notices: Vec<(String, String)>,
    /// Large flavours this history holds, (hash, uti) → bytes: attached after their blob arrived,
    /// or put here by a test as this Mac's own copy (`LocalHistory::flavour_bytes` reads both).
    pub attached: BTreeMap<(String, String), Vec<u8>>,
    /// Files a publish may read, by path, for flavours held on disk.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Refuse every apply, as a store that cannot write would.
    pub refuse: bool,
    /// Boards as applied: id → (name, key, members `(hash, key)` in board order).
    pub boards: BTreeMap<String, FakeBoard>,
    /// Snippets as applied: id → (name, body, hidden).
    pub snippets: BTreeMap<String, (String, String, bool)>,
    /// Clips erased because another Mac erased them, in the order they went.
    pub erased: Vec<String>,
    /// Clips whose flavours may not be published from here — hidden or gone since they were stamped
    /// (`LocalHistory::may_publish`).
    pub unpublishable: BTreeSet<String>,
}

impl crate::sync::apply::LocalHistory for FakeHistory {
    fn apply(&mut self, op: &crate::sync::apply::Apply) -> Result<(), String> {
        use crate::sync::apply::Apply;
        if self.refuse {
            return Err("the store refused the write".to_owned());
        }
        match op {
            // Without what the plan says only to the executor (`shown_again`, `new_here`): they are
            // about this Mac's history of applies, not the clip, and two Macs that converged may
            // have reached it by different applies.
            Apply::UpsertClip(clip) => {
                let clip = crate::sync::apply::AppliedClip { shown_again: false, new_here: false, ..(**clip).clone() };
                self.clips.insert(clip.hash.clone(), clip);
            }
            Apply::AttachFlavor { hash, uti, bytes } => {
                if !self.clips.contains_key(hash) {
                    return Err(format!("no clip {hash} to attach a flavour to"));
                }
                self.attached.insert((hash.clone(), uti.clone()), bytes.clone());
            }
            Apply::RemoveClip { hash } => {
                self.clips.remove(hash);
                self.attached.retain(|(h, _), _| h != hash);
            }
            Apply::UpsertNote { id, title, body, pinned } => {
                self.notes.insert(id.clone(), (title.clone(), body.clone(), *pinned));
            }
            Apply::RemoveNote { id } => {
                self.notes.remove(id);
            }
            // As the app's executor: the title and the pin onto the words this Mac has.
            Apply::UpsertNoteTitle { id, title, pinned } => {
                if let Some(note) = self.notes.get_mut(id) {
                    note.0.clone_from(title);
                    note.2 = *pinned;
                }
            }
            Apply::SetSetting { key, value_json } => {
                // As the app's executor writes it: the pair as its two keys, or not at all.
                for (key, value) in crate::sync::local::settings_to_write(key, value_json)? {
                    self.settings.insert(key, value.to_string());
                }
            }
            Apply::Notice { device_name, erased_at } => {
                self.notices.push((device_name.clone(), erased_at.clone()));
            }
            Apply::EraseClip { hash } => {
                self.clips.remove(hash);
                self.attached.retain(|(h, _), _| h != hash);
                self.erased.push(hash.clone());
            }
            Apply::EraseCopiedBefore { hash, at } => {
                if self.clips.get(hash).is_some_and(|c| c.last_copied_at.as_str() <= at.as_str()) {
                    self.clips.remove(hash);
                    self.attached.retain(|(h, _), _| h != hash);
                    self.erased.push(hash.clone());
                }
            }
            Apply::UpsertBoard(board) => {
                self.boards.insert(board.id.clone(), (board.name.clone(), board.position.clone(), board.members.clone()));
            }
            Apply::RemoveBoard { id } => {
                self.boards.remove(id);
            }
            Apply::UpsertSnippet(snippet) => {
                self.snippets.insert(snippet.id.clone(), (snippet.name.clone(), snippet.body.clone(), snippet.secret));
            }
            Apply::RemoveSnippet { id } => {
                self.snippets.remove(id);
            }
        }
        Ok(())
    }

    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).cloned().or_else(|| std::fs::read(path).ok())
    }

    fn may_publish(&self, hash: &str) -> bool {
        !self.unpublishable.contains(hash)
    }

    fn flavour_bytes(&self, hash: &str, uti: &str) -> Option<Vec<u8>> {
        self.attached.get(&(hash.to_owned(), uti.to_owned())).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AGENTS.md:97, asserted rather than trusted.
    #[test]
    fn a_lenient_link_would_have_let_the_worst_bug_through() {
        let nest = FakeNest::new();
        let sealed = b"a segment holding a month of real history";
        nest.preload("devices/a/log-000043.dibs", sealed);

        let temp = nest
            .put_temp("devices/a/log-000043.dibs", b"a second Mac's first segment")
            .expect("writing a temporary always works");
        let err = nest
            .link(&temp, "devices/a/log-000043.dibs")
            .expect_err("link must fail EEXIST");

        assert_eq!(
            err,
            NestError::AlreadyExists {
                key: "devices/a/log-000043.dibs".to_string()
            }
        );
        assert_eq!(
            nest.peek("devices/a/log-000043.dibs").as_deref(),
            Some(&sealed[..]),
            "the existing object must be byte-identical to before"
        );
    }

    #[test]
    fn rename_replaces_and_that_is_the_one_primitive_that_may() {
        let nest = FakeNest::new();
        nest.preload("meta/devices/a.dibs", b"old self-assertion");
        let temp = nest
            .put_temp("meta/devices/a.dibs", b"new self-assertion")
            .expect("temp");
        nest.rename(&temp, "meta/devices/a.dibs")
            .expect("a device may replace its own file");
        assert_eq!(
            nest.peek("meta/devices/a.dibs").as_deref(),
            Some(&b"new self-assertion"[..])
        );
        // And the temporary is consumed, as `rename(2)` consumes it.
        assert!(nest.peek(temp.as_str()).is_none());
    }

    #[test]
    fn link_leaves_the_temporary_in_place_because_link_does() {
        let nest = FakeNest::new();
        let temp = nest.put_temp("blobs/deadbeef.dibs", b"bytes").expect("temp");
        nest.link(&temp, "blobs/deadbeef.dibs").expect("links");
        assert!(
            nest.peek(temp.as_str()).is_some(),
            "link(2) does not consume its source; a fake that did would hide \
             the publisher's missing cleanup"
        );
    }

    #[test]
    fn two_temporaries_for_one_target_do_not_collide() {
        let nest = FakeNest::new();
        let a = nest.put_temp("blobs/deadbeef.dibs", b"one").expect("temp");
        let b = nest.put_temp("blobs/deadbeef.dibs", b"two").expect("temp");
        assert_ne!(a, b);
        assert_eq!(nest.peek(a.as_str()).as_deref(), Some(&b"one"[..]));
        assert_eq!(nest.peek(b.as_str()).as_deref(), Some(&b"two"[..]));
    }

    #[test]
    fn the_recorded_sequence_is_what_a_criterion_can_assert_over() {
        let nest = FakeNest::new();
        let temp = nest.put_temp("blobs/deadbeef.dibs", b"bytes").expect("temp");
        nest.link(&temp, "blobs/deadbeef.dibs").expect("links");

        let ops = nest.ops();
        assert_eq!(ops.len(), 2);
        assert!(matches!(ops[0], Op::PutTemp { len: 5, .. }));
        assert!(matches!(&ops[1], Op::Link { to, .. } if to == "blobs/deadbeef.dibs"));
        assert_eq!(ops[1].target(), "blobs/deadbeef.dibs");
    }

    #[test]
    fn an_unreadable_key_is_listed_and_refuses_to_be_read() {
        // The iCloud placeholder: present in the directory, not materialised.
        let nest = FakeNest::with_faults(Faults {
            unreadable: vec!["devices/a/log-000001.dibs".to_string()],
            ..Faults::default()
        });
        nest.preload("devices/a/log-000001.dibs", b"bytes");

        let listed = nest.list("devices/").expect("listing works");
        assert_eq!(listed.len(), 1, "it is visible");
        assert!(matches!(
            nest.get("devices/a/log-000001.dibs"),
            Err(NestError::Unreadable { .. })
        ));
    }

    #[test]
    fn a_truncating_get_returns_a_prefix_rather_than_an_error() {
        // A partially-uploaded file. Not an error: this is the state the
        // truncated-tail reader exists for, and a backend that turned it into
        // an error would make "not arrived yet" indistinguishable from damage
        // one layer too early.
        let mut truncate_to = BTreeMap::new();
        truncate_to.insert("blobs/deadbeef.dibs".to_string(), 3);
        let nest = FakeNest::with_faults(Faults {
            truncate_to,
            ..Faults::default()
        });
        nest.preload("blobs/deadbeef.dibs", b"0123456789");
        assert_eq!(
            nest.get("blobs/deadbeef.dibs").expect("a prefix is not an error"),
            b"012"
        );
    }

    #[test]
    fn a_listing_can_be_shuffled_and_duplicated_which_is_what_convergence_needs() {
        let nest = FakeNest::with_faults(Faults {
            reverse_listings: true,
            duplicate_listings: true,
            ..Faults::default()
        });
        nest.preload("devices/a/log-000001.dibs", b"a");
        nest.preload("devices/a/log-000002.dibs", b"b");

        let listed = nest.list("devices/").expect("lists");
        assert_eq!(listed.len(), 4, "two objects, each reported twice");
        assert_eq!(
            listed[0].key, "devices/a/log-000002.dibs",
            "and in an order a caller must not depend on"
        );
    }

    #[test]
    fn an_unusable_root_fails_every_read_rather_than_reporting_an_empty_nest() {
        // The dangerous default: an unreadable folder reported as "no devices"
        // is a mass revocation invented out of an I/O error.
        let nest = FakeNest::with_faults(Faults {
            root_unusable: Some("the volume is not mounted".to_string()),
            ..Faults::default()
        });
        nest.preload("devices/a/log-000001.dibs", b"bytes");
        assert!(matches!(
            nest.list("devices/"),
            Err(NestError::RootUnusable { .. })
        ));
        assert!(matches!(
            nest.get("devices/a/log-000001.dibs"),
            Err(NestError::RootUnusable { .. })
        ));
    }

    #[test]
    fn removing_something_absent_is_not_an_error() {
        let nest = FakeNest::new();
        assert!(nest.remove("blobs/never-existed.dibs").is_ok());
    }

    #[test]
    fn a_missing_key_is_not_found_rather_than_empty() {
        let nest = FakeNest::new();
        assert_eq!(
            nest.get("blobs/deadbeef.dibs"),
            Err(NestError::NotFound {
                key: "blobs/deadbeef.dibs".to_string()
            }),
            "an absent object must not read as zero bytes, which a replay would \
             accept as an empty segment"
        );
    }

    #[test]
    fn a_fake_host_identity_can_fail_and_failure_is_not_a_random_id() {
        assert_eq!(
            FakeHostIdentity::new("HW-1").hardware_id().expect("reads"),
            "HW-1"
        );
        let err = FakeHostIdentity::unreadable("ioreg not found")
            .hardware_id()
            .expect_err("must fail");
        assert!(matches!(err, SyncError::HardwareIdUnreadable(_)));
        // And it fails the same way every time, rather than succeeding with
        // something new — which is the behaviour the real one must not have.
        let fake = FakeHostIdentity::unreadable("ioreg not found");
        assert_eq!(fake.hardware_id(), fake.hardware_id());
    }

    #[test]
    fn the_memory_secret_store_round_trips_and_forgets() {
        let key = NestKey::generate().expect("random");
        let store = MemorySyncSecrets::new();
        assert!(store.load_key().expect("empty read").is_none());
        assert_eq!(store.store_key(&key).expect("stores"), KeyStorage::ThisMac);
        let loaded = store.load_key().expect("reads").expect("present");
        assert_eq!(loaded.key_id(), key.key_id());
        store.delete_key().expect("deletes");
        assert!(store.load_key().expect("reads").is_none());
        assert!(MemorySyncSecrets::holding(key.clone()).load_key().expect("reads").is_some());
        assert_eq!(
            MemorySyncSecrets::synchronizable().store_key(&key).expect("stores"),
            KeyStorage::ICloudKeychain
        );
    }

    #[test]
    fn a_placeholder_arrives_after_a_bounded_number_of_download_requests() {
        let mut not_downloaded = BTreeMap::new();
        not_downloaded.insert("devices/a/log-000001.dibs".to_string(), 2);
        not_downloaded.insert("devices/a/log-000002.dibs".to_string(), u32::MAX);
        let nest = FakeNest::with_faults(Faults { not_downloaded, ..Faults::default() });
        nest.preload("devices/a/log-000001.dibs", b"bytes");
        nest.preload("devices/a/log-000002.dibs", b"offline");
        assert_eq!(nest.list("devices/").expect("lists").len(), 2, "both are visible");
        for _ in 0..2 {
            assert!(matches!(nest.get("devices/a/log-000001.dibs"), Err(NestError::NotDownloaded { .. })));
            nest.request_download("devices/a/log-000001.dibs").expect("asks");
        }
        assert_eq!(nest.get("devices/a/log-000001.dibs").expect("arrived"), b"bytes");
        for _ in 0..10 {
            nest.request_download("devices/a/log-000002.dibs").expect("asks");
        }
        assert!(matches!(nest.get("devices/a/log-000002.dibs"), Err(NestError::NotDownloaded { .. })));
        assert_eq!(nest.downloads_requested().len(), 12);
    }

    #[test]
    fn a_full_disk_refuses_the_temporary_and_writes_nothing() {
        let nest = FakeNest::with_faults(Faults { disk_full_after: Some(10), ..Faults::default() });
        assert!(nest.put_temp("blobs/aa.dibs", b"12345").is_ok());
        assert_eq!(nest.put_temp("blobs/bb.dibs", b"123456"), Err(NestError::DiskFull));
        assert_eq!(nest.object_count(), 1, "the refused write left nothing");
    }
}
