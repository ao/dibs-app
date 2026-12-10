//! The object store seam: one trait, one real implementation, one fake.
//!
//! This is the only part of the sync engine that touches a filesystem, and the
//! directory boundary is the one the repository already uses for native code:
//! `tests/architecture.rs:32` walks `src/` and excludes `platform/macos/`, and
//! a purity lint over `src/sync/` should walk recursively and exclude exactly
//! `src/sync/backend/`. Everything above this directory is pure because *all*
//! I/O goes through [`Nest`] — and a trait call is not a forbidden symbol.
//!
//! # Why the trait has seven methods and not four
//!
//! The design's `SyncBackend` is `list` / `get` / `put` / `delete`, and the
//! design concedes in the same breath that four is not enough: *"A fifth
//! method, or a `put_exclusive`, is the honest shape; a `put` that silently
//! overwrites is the shape that cost a sealed segment."*
//!
//! Each departure is forced by a criterion rather than by taste:
//!
//! * **`put_temp` + `link` instead of `put`.** `DIBS-M58` criterion 6 fixes the
//!   recorded sequence as *one write to a temporary key, then one `link` of
//!   that temporary key to the target key*, with no `rename` and no write to
//!   the target key at any point, and requires that *given a target key that
//!   already exists, the `link` fails with `EEXIST` and the existing object is
//!   byte-identical to before*. A single `put` cannot express a two-step
//!   sequence and cannot fail `EEXIST`. The criterion's own note is the
//!   clearest statement of why this matters: *"The cheapest implementation of a
//!   publish is `backend.put(target, bytes)`, which passes every criterion
//!   above except this one, and this criterion is the one that fails if
//!   somebody later simplifies the publish path."*
//! * **`rename` as well as `link`.** `DIBS-M56` criterion 5 requires that
//!   exactly **one** prefix publish by `rename(2)` rather than `link(2)`, and
//!   that it be this device's own registry file. A trait with only one publish
//!   primitive cannot distinguish the four sealed namespaces from the one
//!   mutable one, so the census could not be asserted.
//! * **[`TempKey`] is minted by the backend, not supplied by the caller.** The
//!   temporary name has to be unique per writer, and any randomness or process
//!   identity it needs belongs behind the seam rather than in the pure half.
//!
//! What is **not** here: no `exists`. A publisher that finds its target key
//! occupied has to compare *bytes* to tell "I am resuming my own interrupted
//! publish" from "another device owns my uuid", and `get` is what does that; an
//! `exists` that only answers yes or no would be a method with no caller. And
//! no ranged `get_from`: `DIBS-M67`'s resume point is a **record count**, not a
//! byte offset, and — the part that is easy to miss — the envelope is chunked,
//! so a byte offset into *ciphertext* is only a valid resume point at a
//! 64-KiB-plus-tag boundary. What there IS (the 0.4.0 security review, item
//! #1) is a bound on every read — [`Nest::get_bounded`], with [`Nest::get`] at
//! the longest a sync file can be — and [`Nest::get_prefix`], which reads a
//! header from the start and nothing past it.
//!
//! # Synchronous, not `async`
//!
//! `async-trait` is in `Cargo.lock` transitively but is not in
//! `[dependencies]`, and `Cargo.toml` is orchestrator-owned. Native `async fn`
//! in traits is stable at this crate's `rust-version` but is not
//! `dyn`-compatible, and the fake has to be injectable as a `dyn Nest`. A
//! folder on a local disk is blocking anyway, and `tokio` is already present
//! with `rt-multi-thread`, so wrapping a call in `spawn_blocking` later costs
//! nothing and changes no signature here.

// Test builds only (the review's nit, 2026-10-29): a Nest in memory, a secret store that forgets
// the key on quit and a hardware id a test chooses must not be reachable from the app a user runs.
// `debug_assertions` as well as `test`, as `Secrets::in_memory` is gated, because the integration
// tests under `tests/` link the library without `cfg(test)`; a release build has neither.
#[cfg(any(test, debug_assertions))]
pub mod fake;
pub mod local_folder;

use thiserror::Error;

/// One object in the Nest, as a listing sees it.
///
/// Neither the length nor the modification time decides whether an object has fully arrived — a
/// sync provider's mtime is whatever it felt like writing; that is the envelope's and the seal
/// trailer's to say. What they decide is whether to READ it (review item #1): an object listed
/// longer than any of its kind is refused unread, and one whose length and stamp are what they were
/// last round is not read again.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NestObject {
    /// The key, relative to the Nest root, with forward slashes.
    pub key: String,
    /// The object's current length in bytes. For an iCloud placeholder, the length it will have.
    pub len: u64,
    /// When it last changed, as the folder says, in nanoseconds since the epoch — or `None` where
    /// the folder cannot say, and where the stamp is too young to vouch for anything: inside one
    /// tick of a coarse clock (FAT32's two seconds) two writes share it (providers.md R29). Only ever
    /// compared with itself, and `None` is never "unchanged".
    pub modified: Option<u64>,
}

/// A temporary key a publish has written and not yet published.
///
/// Opaque on purpose: a caller that could construct one could choose the name,
/// and the name's uniqueness is a property the backend owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempKey(String);

impl TempKey {
    /// For the backends in this directory, which are the only things entitled
    /// to mint one.
    pub(crate) fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// The key, for a backend that needs to act on it and for an assertion
    /// that needs to read it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Everything a Nest backend can refuse to do.
///
/// Typed rather than stringly, because the publisher branches on
/// [`NestError::AlreadyExists`] as its normal path — a blob that a peer has
/// already published is the *ordinary* outcome of a pull, and `DIBS-M58`
/// criterion 6's last-but-two clause requires that the number of such outcomes
/// *reported to the user as a fault* be **0**.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NestError {
    #[error("{key:?} is not in the Nest")]
    NotFound { key: String },

    /// `EEXIST`. The publish primitive's whole point.
    #[error("{key:?} already exists")]
    AlreadyExists { key: String },

    /// Present in a listing but unreadable for a reason waiting will not fix: permissions, an I/O
    /// error the disk reported, or something that is not a regular file — a link, a FIFO — which
    /// is never followed or opened.
    #[error("{key:?} is in the Nest but could not be read: {why}")]
    Unreadable { key: String, why: String },

    /// Longer than the reader asked for at most: refused before a byte of it was read.
    #[error("{key:?} is {len} bytes, more than a sync file of its kind can be")]
    TooLarge { key: String, len: u64 },

    /// Present in a listing and not on this Mac yet: an iCloud Drive file evicted to the cloud
    /// ("Optimize Mac Storage") or not downloaded since a peer wrote it. Its bytes are a dataless
    /// placeholder, and reading it would block until the download finishes — or fail offline.
    ///
    /// The ORDINARY state of a peer's object on iCloud, not a fault. The reader asks for a download
    /// ([`Nest::request_download`]) and reads it on a later poll; see `sync/engine.rs` for how many.
    #[error("{key:?} is in iCloud and not downloaded to this Mac yet")]
    NotDownloaded { key: String },

    /// The opened file became dataless after its final descriptor check. The macOS thread policy
    /// refused the read with `EDEADLK`, so no bytes were downloaded. Unlike [`Self::NotDownloaded`],
    /// the engine does not ask the provider to materialise it; it skips the object for this round.
    #[error("{key:?} was evicted from this Mac while Dibs was reading it")]
    EvictedDuringRead { key: String },

    /// A sync client rewrote the opened inode while Dibs consumed it. The engine leaves the
    /// object pending and reports the transient state, then reads it again next round.
    #[error("{key:?} changed while Dibs was reading it; Dibs will try again next round")]
    ChangedWhileReading { key: String },

    /// The disk is full. Said separately because the remedy is the user's, and because a publish
    /// that fails this way must leave nothing half-written behind.
    #[error("there is no room left on the disk holding the Nest")]
    DiskFull,

    /// The Nest root itself is gone or unreadable — `DIBS-M72`'s
    /// `FolderMissing` and `FolderUnreadable` are built from this.
    #[error("the Nest root is unusable: {why}")]
    RootUnusable { why: String },

    #[error("the Nest could not be written: {why}")]
    Io { why: String },

    /// The folder, or its `devices/`, may not be listed (providers.md R35): read as empty, every
    /// other Mac would look gone. `privacy`: `EPERM`, Privacy & Security's refusal (Files &
    /// Folders, a File Provider's grant); otherwise `EACCES`, the folder's own permissions.
    #[error("macOS does not let Dibs list the sync folder")]
    NotPermitted { privacy: bool },
}

/// Where the Nest's objects live.
///
/// Keys are relative paths under a root, with forward slashes, in the shapes
/// [`super::keys`] composes. An implementation must treat a key it does not
/// recognise as data rather than as a command: `list` returns it and the caller
/// declines it.
pub trait Nest: Send + Sync {
    /// Every object whose key starts with `prefix`.
    ///
    /// Order is **not** specified, and callers must not depend on one. A real
    /// `read_dir` returns entries in whatever order the filesystem feels like,
    /// which is why the merge is required to be commutative and why
    /// [`fake::FakeNest`] can be told to shuffle.
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError>;

    /// The whole object, if it is no longer than `at_most` bytes; [`NestError::TooLarge`] before a
    /// byte is read if it is. Never follows a link and never opens anything but a regular file.
    ///
    /// May return a short prefix of an object that is still arriving — that is
    /// not an error, it is the state `DIBS-M57`'s truncated-tail reader exists
    /// for, and a reader must report it as *not arrived yet* rather than as
    /// damage.
    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError>;

    /// At most the first `n` bytes of the object: a header, to see whose it is or whether it was
    /// replaced, without the rest.
    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError>;

    /// The whole object, bounded by the longest a sync file can be (`crypto::max_sealed_len`).
    fn get(&self, key: &str) -> Result<Vec<u8>, NestError> {
        self.get_bounded(key, super::crypto::max_sealed_len())
    }

    /// Write `bytes` to a temporary key beside `target_key`, and return it.
    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError>;

    /// The EXCLUSIVE publish: a temporary key becomes a target that must not exist. Named for
    /// `link(2)`, which it was; the folder backend publishes by `renamex_np(RENAME_EXCL)` now, or
    /// the next rung of its ladder where a volume lacks that (`local_folder::PublishMethod`), and
    /// never leaves a second name for the file. A temporary that was published may be consumed by
    /// it; removing one that is gone is not an error.
    ///
    /// **Fails [`NestError::AlreadyExists`] if the target is present, and
    /// leaves the existing object untouched.** This is the one behaviour that
    /// stands between two Macs that believe they own one uuid and the
    /// destruction of a sealed segment holding real history.
    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError>;

    /// `rename(2)`: publish a temporary key over a target that may exist.
    ///
    /// For exactly one key — this device's own `meta/devices/<uuid>.dibs`, which
    /// it is entitled to replace because it is the only writer. Every other
    /// namespace uses [`Nest::link`].
    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError>;

    /// Remove an object. Used to clean up this device's own leftover
    /// temporaries and its own objects, and — the one exception — to replace a
    /// blob that does not open (`publish::Published::Repaired`).
    fn remove(&self, key: &str) -> Result<(), NestError>;

    /// Ask the provider to bring an object that is not on this Mac yet down to it, without waiting.
    ///
    /// For iCloud Drive this is `startDownloadingUbiquitousItemAtURL:`, which returns at once; the
    /// object is read on a later poll. A folder with no such notion — Dropbox, Syncthing, a plain
    /// directory — answers `Ok(())` and never reports [`NestError::NotDownloaded`] in the first
    /// place, which is why the default does nothing.
    fn request_download(&self, _key: &str) -> Result<(), NestError> {
        Ok(())
    }

    /// Remove what this device left in its own staging folder in the Nest, and the folder: what
    /// leaving or erasing does with its sealed objects (the providers re-check's #15). A folder with
    /// no such thing does nothing, which is why the default does nothing.
    fn clear_staging(&self) -> Result<(), NestError> {
        Ok(())
    }
}

/// One Nest shared by several holders — the engines of a test that puts two Macs on one folder, or
/// an app that hands the same folder to the engine and to Settings › Sync.
impl<T: Nest + ?Sized> Nest for std::sync::Arc<T> {
    fn list(&self, prefix: &str) -> Result<Vec<NestObject>, NestError> {
        (**self).list(prefix)
    }
    fn get_bounded(&self, key: &str, at_most: u64) -> Result<Vec<u8>, NestError> {
        (**self).get_bounded(key, at_most)
    }
    fn get_prefix(&self, key: &str, n: usize) -> Result<Vec<u8>, NestError> {
        (**self).get_prefix(key, n)
    }
    fn put_temp(&self, target_key: &str, bytes: &[u8]) -> Result<TempKey, NestError> {
        (**self).put_temp(target_key, bytes)
    }
    fn link(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        (**self).link(temp, target_key)
    }
    fn rename(&self, temp: &TempKey, target_key: &str) -> Result<(), NestError> {
        (**self).rename(temp, target_key)
    }
    fn remove(&self, key: &str) -> Result<(), NestError> {
        (**self).remove(key)
    }
    fn request_download(&self, key: &str) -> Result<(), NestError> {
        (**self).request_download(key)
    }
    fn clear_staging(&self) -> Result<(), NestError> {
        (**self).clear_staging()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_already_exists_error_names_the_key_it_refused() {
        // The publisher branches on this variant as its normal path, so the
        // key has to survive into the message.
        let e = NestError::AlreadyExists {
            key: "blobs/deadbeef.dibs".to_string(),
        };
        assert!(e.to_string().contains("blobs/deadbeef.dibs"));
    }

    /// The doubles — a Nest in memory, a secret store that forgets the key on quit, a hardware id a
    /// test chooses — are never compiled into the app a user runs: the first wiring commit that
    /// reached for one would hold the user's identity in RAM.
    #[test]
    fn the_fakes_are_not_compiled_into_a_release_build() {
        let source = include_str!("mod.rs");
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        let at = lines.iter().position(|l| *l == "pub mod fake;").expect("the fake module is declared here");
        let gate = lines[..at].iter().rev().find(|l| !l.starts_with("//")).copied().unwrap_or_default();
        assert!(
            gate.starts_with("#[cfg(") && gate.contains("test") && !gate.contains("not("),
            "`pub mod fake;` must be gated to test builds, not {gate:?}"
        );
    }

    #[test]
    fn a_nest_object_sorts_by_key() {
        let mut objects = [
            NestObject {
                key: "devices/a/log-000002.dibs".to_string(),
                len: 10,
                modified: None,
            },
            NestObject {
                key: "devices/a/log-000001.dibs".to_string(),
                len: 99,
                modified: Some(1),
            },
        ];
        objects.sort();
        assert_eq!(objects[0].key, "devices/a/log-000001.dibs");
    }
}
