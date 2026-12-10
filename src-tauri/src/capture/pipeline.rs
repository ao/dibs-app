//! The capture pipeline — spec §7.1 steps 1–8, in exactly that order.
//!
//! ```text
//! 1. type list only, no data          6. classify what is kept -> ClipKind
//! 2. privacy gate                     7. regexp denylist on the text
//! 3. frontmost app -> app lists       7b. size: keep, shed, or refuse and say so
//! 4. read only the enabled flavors,   7c. a deleted clip's bytes: bring it back
//!    each within its type ceiling     8. persist, then evict — sparing the
//! 5. sha256 the primary flavor -> dedupe   clip this capture just stored
//! ```
//!
//! **5b is just after the dedupe** (`capture::rebuild`): a copy whose TIFF is exactly what AppKit
//! rebuilds from the PNG beside it stores the PNG alone, and is planned again with that TIFF
//! costing nothing. After the dedupe, so a copy already in the history is not checked again; on
//! step 4's bytes, so it reads nothing the gate did not clear.
//!
//! **7c is after every refusal** (`store::trash::revive_as_copied`, DIBS-M55): a clip in the delete
//! window is not in the list, so to the user its bytes copied again are new content, and
//! new content passes the ignore patterns and the size limits before it is recorded.
//!
//! **7b is last of the refusals on purpose** (`capture::limits`). A copy already in
//! the history needs no room — step 5 bumps it — and a copy matching an ignore
//! pattern must stay silent at step 7. A size refusal that ran before either told
//! the user to raise a budget for a pinned clip they had just copied again, and
//! announced an ignored key with its app, time and length.
//!
//! **Steps 1→2 before any data read is the security guarantee of the whole
//! product** (spec §7.1). Everything about this module's shape follows from
//! that: the read at step 4 takes its UTI list from the gate's own verdict, so
//! there is no code path that reads a flavor the gate did not clear.
//!
//! One deliberate departure from a literal reading of the step order: the
//! frontmost application is fetched *before* the gate runs, because the
//! concealed-type exception list is keyed by bundle id (§15.5.5). Asking the
//! window server which app is in front is not a clipboard read, so the
//! guarantee — no pasteboard *data* before the gate — is intact.

use crate::capture::classify::{self, UTI_TEXT};
use crate::capture::filter::{self, CaptureDecision, ContentDecision};
use crate::capture::limits::{self, CaptureRefusal, CopyLimits, CopyPlan};
use crate::capture::poller::CounterObservation;
use crate::capture::provenance;
use crate::capture::rebuild;
use crate::contracts::{Clip, ClipKind, ClipSource, INLINE_BLOB_MAX_BYTES, PREVIEW_TEXT_MAX_BYTES};
use crate::platform::{Clipboard, FileUrls, FlavorRead, FocusedApp};
use crate::settings::Settings;
use crate::store::clips::{self, EvictionPolicy, FlavorBytes, NewClip, NewFlavor};
use crate::store::{trash, Store, StoreError};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Which flavor's bytes are hashed for dedupe, most preferred first.
///
/// Plain text leads on purpose. The same sentence copied from Safari, Notes and
/// Word produces three different rich payloads and one identical plain-text
/// rendition, so hashing the text is what makes "I copied this again" bump a
/// count instead of adding a third indistinguishable row.
///
/// The trade-off is real and accepted: two visually different rich clips whose
/// plain text matches collapse into one, and the first one's formatting is what
/// is kept. A history full of apparent duplicates is the worse outcome — it is
/// the thing users notice every day.
///
/// A fixed list rather than the order in `clipboard.enabledPasteboardTypes`,
/// because reordering that setting would otherwise silently change every future
/// clip's dedupe key.
///
/// **Except that an image is never identified by its caption alone** (see
/// [`identity`]). Text leading the list made a picture's identity whatever text
/// came with it, so two different screenshots carrying the same file name were
/// one clip — the second only bumped the first — and an image whose caption
/// matched a text clip bumped that text clip and was never stored.
pub const PRIMARY_FLAVOR_PREFERENCE: &[&str] = &[
    UTI_TEXT,
    "public.rtf",
    "public.html",
    "public.png",
    "public.jpeg",
    "public.heic",
    "public.heif",
    "public.tiff",
    "com.compuserve.gif",
    "public.file-url",
];

/// What a capture did, and enough for the caller to emit the right event.
///
/// The distinction is the whole point: `clip:added` prepends a row, while
/// `clip:updated` re-sorts one that is already on screen (spec §5.6). A caller
/// that emitted `clip:added` for a dedupe would show the same clip twice.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureOutcome {
    Inserted {
        clip: Clip,
        /// Clips eviction removed to make room, for the caller's
        /// `clip:removed`. They ride along because this is the only moment
        /// anyone knows they are gone: eviction happens inside step 8, and this
        /// module holds no `AppHandle` to emit from (which is exactly what
        /// makes it testable without a Tauri runtime).
        evicted: Vec<String>,
        /// The byte budget's notice, when this capture's pass changed it, so the
        /// caller can say so on screen (`clips::TrimLedger`).
        trim_notice: Option<clips::TrimNotice>,
    },
    Deduped {
        clip: Clip,
    },
    /// The copy is too large for a limit the user set, so nothing was stored — and, unlike
    /// the privacy refusals that are `Ok(None)`, the user has to be told (`TKT-057`): a copy
    /// that disappeared is indistinguishable from a capture that never happened.
    Refused {
        refusal: CaptureRefusal,
    },
}

impl CaptureOutcome {
    /// The clip this capture stored or bumped; `None` for a refusal, which stored nothing.
    pub fn clip(&self) -> Option<&Clip> {
        match self {
            CaptureOutcome::Inserted { clip, .. } | CaptureOutcome::Deduped { clip } => Some(clip),
            CaptureOutcome::Refused { .. } => None,
        }
    }

    pub fn is_inserted(&self) -> bool {
        matches!(self, CaptureOutcome::Inserted { .. })
    }

    /// The event name the caller should emit — kept here so the mapping from
    /// outcome to event lives next to the outcome rather than being re-derived
    /// at every call site.
    pub fn event_name(&self) -> &'static str {
        match self {
            CaptureOutcome::Inserted { .. } => crate::ipc::events::DibsEvent::CLIP_ADDED,
            CaptureOutcome::Deduped { .. } => crate::ipc::events::DibsEvent::CLIP_UPDATED,
            CaptureOutcome::Refused { .. } => crate::ipc::events::DibsEvent::CAPTURE_REFUSED,
        }
    }
}

/// Only genuine failures. A clip that was *refused* is never an error: a privacy
/// refusal is `Ok(None)` — declining to record a password is the pipeline working,
/// and surfacing it as an error would put a warning in the log every time the user
/// touches their password manager — and a size refusal is
/// `Ok(Some(CaptureOutcome::Refused))`, which the user is shown.
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Writing or cleaning up an over-size blob.
    #[error("blob {path}: {source}")]
    Blob {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Shadows `std::result::Result` within this module, so every signature here
/// reads as "either it captured or something genuinely broke" — a refusal is
/// `Ok(None)` or `Ok(Some(Refused))`, never an `Err`.
pub type Result<T> = std::result::Result<T, CaptureError>;

/// Run one capture — spec §7.1.
///
/// Returns `Ok(None)` when there was nothing to record: capture is paused, the
/// privacy gate refused, no enabled flavor was present, every flavor read back
/// empty, the text matched an ignored pattern, or the clipboard changed while it
/// was being read ([`capture_change`]). All six are ordinary.
///
/// **Paused means nothing new is recorded, whichever way it comes in** (F5-4). The
/// poller does not poll while paused; this is every capture that is not the
/// poller's — a shortcut's result kept in the history alone, when the user copied
/// while it ran (`shortcuts::deliver`), among them — and it reads nothing while
/// paused. It asks the stored key, as the poller does each tick
/// ([`tray::paused_in`](crate::tray::paused_in)), not the menu bar's mirror of it,
/// which lags a tick — and so the pause an unreadable settings file starts holds
/// here too.
///
/// Returns [`CaptureOutcome::Refused`] when the copy is too large for a limit the
/// user set (`capture::limits`). That one is not ordinary: the user watched
/// themselves copy it, and they are told why it is not in the history.
///
/// Captures the pasteboard as it is now, so it is safe to call directly from a
/// test or a CLI. The poller calls [`capture_change`] instead, with the
/// `change_count` it saw change and the turn it took before reading it. This takes its
/// own turn the same way, before the count.
pub fn capture_once(
    clipboard: &dyn Clipboard,
    focused_app: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
) -> Result<Option<CaptureOutcome>> {
    if crate::tray::paused_in(settings) {
        return Ok(None);
    }
    let reading = crate::self_write::begin_capture();
    let seen = clipboard.change_count();
    capture_change(clipboard, focused_app, store, settings, app_data_dir, seen, reading)
}

/// [`capture_once`] for the pasteboard state `seen` — the `change_count` a poll saw
/// change ([`poller`](crate::capture::poller)) — and for no other.
///
/// **A copy that lands while this runs is discarded, not recorded under this one's
/// verdict.** Step 1 reads the type list once and the gate decides on it; the bytes
/// come later, and between the two the capture can wait — on a slow source app, or, for a
/// type over the ceiling, on the store lock (a backfill step holds it for up to 250 ms). A
/// password copied from a manager in that window put its plain text behind
/// the type the earlier copy was cleared for, and it was stored and indexed though
/// its own type list carried `ConcealedType`. So the count is read again after the
/// last read of the pasteboard, and if it has moved nothing is stored: the next
/// poll sees the new state and gates it on its own types. The bytes were in memory
/// and are dropped; no ordering of a type list and a data read on a pasteboard
/// that two processes share can avoid that, so the guarantee is about what is
/// kept. Compared against `seen` rather than a count read here, so a copy made
/// between the poll and this call is not captured now and again at the next poll.
///
/// **And Dibs's own paste waits while this reads** (`reading`, the turn the poll took
/// with [`self_write::begin_capture`](crate::self_write::begin_capture) before it read
/// `seen`). The re-check above cannot tell a paste from another application's copy: a
/// paste of Dibs's landing between the reads and the re-check moved the count, the
/// user's copy was dropped, and the next poll skipped the paste as Dibs's own — the copy
/// lost for good (stab-fix-paste c6b6656). So no write begins while `reading` is held, and
/// it is dropped the moment the re-check has passed, before dedupe and the store, so a
/// paste waits for the pasteboard reads and never for SQLite — the pins are read after it, and
/// the one question the reads need answered first is asked with the turn given back
/// ([`Turn::without`]). A return before that drops
/// it too. Handed in rather than taken here: the poll took it before it read `seen`, and a
/// second guard taken here would leave a gap between the two that a waiting paste could
/// win.
pub fn capture_change(
    clipboard: &dyn Clipboard,
    focused_app: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
    seen: u64,
    reading: crate::self_write::CaptureInFlight,
) -> Result<Option<CaptureOutcome>> {
    capture_observed_change(
        clipboard,
        focused_app,
        store,
        settings,
        app_data_dir,
        CounterObservation { count: seen },
        reading,
    )
}

/// [`capture_change`] for the poller's changed counter observation. A lower count is no
/// different from a higher one here: both run the ordinary privacy-first capture and dedupe path.
/// This deliberately prefers a possible extra bump after a counter-only server restart over losing
/// a same-content copy that arrived before the first observation. Dibs's private marker remains on
/// its writes across a counter reset; a state with no exact registration is treated as an ordinary
/// external replay and passes through the same type-list privacy gate and dedupe path.
pub fn capture_observed_change(
    clipboard: &dyn Clipboard,
    focused_app: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
    observation: CounterObservation,
    reading: crate::self_write::CaptureInFlight,
) -> Result<Option<CaptureOutcome>> {
    record(
        clipboard,
        focused_app,
        store,
        settings,
        app_data_dir,
        observation.count,
        Some(reading),
        Arrival::Copied,
    )
}

/// Record flavours that Dibs itself just produced, without routing their metadata through the
/// system pasteboard. The caller holds the secrecy-transition lock from source resolution through
/// this call. No capture turn is needed because `snapshot` is private to this stack frame.
pub fn record_generated(
    flavors: &[(String, Vec<u8>)],
    focused_app: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
    inherited: Option<&crate::sync::derived::Inherited>,
) -> Result<Option<CaptureOutcome>> {
    let snapshot = crate::platform::fake::FakeClipboard::new();
    let borrowed: Vec<(&str, Vec<u8>)> = flavors
        .iter()
        .map(|(uti, bytes)| (uti.as_str(), bytes.clone()))
        .collect();
    snapshot.set_contents(&borrowed);
    let seen = snapshot.change_count();
    record(
        &snapshot,
        focused_app,
        store,
        settings,
        app_data_dir,
        seen,
        None,
        Arrival::Generated(inherited),
    )
}

/// An item another clipboard manager recorded (`import`): when, and where it came from.
pub struct Imported<'a> {
    /// ISO 8601 UTC (`clips::iso8601`): the other app's last copy of it, stored as this clip's
    /// first and last copy until `import::run` puts its own first copy and count back.
    pub copied_at: &'a str,
    /// `meta.imported` — `{"from": …, "batch": …}`, what Undo this import finds its clips by.
    /// Set before the clip's cost is predicted, so the room it is checked against is exact.
    pub provenance: &'a serde_json::Value,
    /// The history has no room left for a new item (`import::plan`): the item is still looked
    /// for — one already here is `Deduped`, so the report can say so — but nothing new is stored.
    pub no_room: bool,
}

/// Record an item another clipboard manager kept, through this pipeline: `snapshot` is a
/// pasteboard holding that item's flavours (`import::snapshot`) and `source` names the app it was
/// copied from. So the privacy gate, the app lists, the per-type ceiling, the ignore patterns, the
/// dedupe identity, thumbnails and metadata are a copy's own — there is no second implementation
/// of any of them to drift.
///
/// What an import does differently is only what it must never do to the history the user already
/// had (§1.2, §1.6: an import must not destroy or reorder anything):
/// - (a) its room is the budget less **everything** held (`clips::total_bytes`), not less the pins,
///   because a copy's room assumes it may evict the rest;
/// - (b) a captioned image stored under its caption is found (`clips::captioned_image_under`), and
///   neither re-keyed nor bumped;
/// - (c) an item already here is `Deduped` into the clip as it is — no bump, so it neither moves to
///   the top nor counts a copy nobody made, however often the import is run;
/// - (d) an item whose clip the user deleted here is `Ok(None)` while that clip is in the delete
///   window: it stays deleted, never revived. Past the window the held row is erased, as a copy's
///   would be (`trash::revive_as_copied`), and the item comes in as new; a hidden clip deleted here
///   was erased at once and left no row, so it comes in as new, not hidden;
/// - (e) the clip's `meta.imported` is [`Imported::provenance`];
/// - (f) it is stamped with [`Imported::copied_at`], the other app's time, not now;
/// - (g) and nothing is evicted after it is stored;
/// - (a′) with [`Imported::no_room`], the item is looked for and never stored: the room is none.
///
/// What a copy does to a row it lands on that an import does too: when the other app's copy
/// carried a concealed marker an exception let in, the row found at (b) or (c) is marked, as a
/// copy's would be (`marked`), so sync keeps it on this Mac. That changes no place, time or count.
///
/// It takes no turn with Dibs's own writes and never reads or mutates their registry
/// (`self_write`): the snapshot is not the system pasteboard, so a paste has nothing to wait for
/// and a colliding synthetic count cannot consume a live registration. A refusal is counted by the
/// caller, never shown as a banner.
pub fn record_import(
    snapshot: &dyn Clipboard,
    source: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
    item: &Imported<'_>,
) -> Result<Option<CaptureOutcome>> {
    let seen = snapshot.change_count();
    record(snapshot, source, store, settings, app_data_dir, seen, None, Arrival::Imported(item))
}

/// How what [`record`] stores arrived: copied just now, or brought from another app's history.
#[derive(Clone, Copy)]
enum Arrival<'a> {
    Copied,
    /// Dibs-produced flavours inserted synchronously. Optional because ordinary output has no
    /// ancestry metadata to add; unknown ancestry is `Some` with `syncKeptHere` set.
    Generated(Option<&'a crate::sync::derived::Inherited>),
    Imported(&'a Imported<'a>),
}

/// The pipeline, for a copy ([`capture_change`], which holds `reading`) or an import
/// ([`record_import`], which holds no turn). Every difference between the two is a `match` on
/// `arrival`, listed on [`record_import`].
#[allow(clippy::too_many_arguments)]
fn record(
    clipboard: &dyn Clipboard,
    focused_app: &dyn FocusedApp,
    store: &Store,
    settings: &Settings,
    app_data_dir: &Path,
    seen: u64,
    reading: Option<crate::self_write::CaptureInFlight>,
    arrival: Arrival<'_>,
) -> Result<Option<CaptureOutcome>> {
    let mut turn = Turn { clipboard, seen, reading };

    // ── Step 1: the type list. No data. ──────────────────────────────────
    let types = clipboard.types();

    // Dibs's private marker is provenance, not a secrecy flavor. An exact change-count
    // registration is consumed before the ordinary gate; every exact entry is a suppress-only
    // copy/paste or partial write and stops here. A marker with no entry is an
    // ordinary replay from another process or clipboard manager, so the type-list gate below
    // decides it; ConcealedType still refuses before any data read.
    match arrival {
        Arrival::Copied
            if crate::self_write::capture_decision(clipboard, seen, &types)
                == crate::self_write::OwnWriteDecision::Refuse =>
        {
            tracing::debug!("Dibs's marked clipboard write was not captured");
            return Ok(None);
        }
        Arrival::Copied | Arrival::Generated(_) | Arrival::Imported(_) => {}
    }

    // Step 3's input, fetched here because step 2 needs it: the concealed-type
    // exception list is keyed by bundle id (§15.5.5). Not a clipboard read.
    let frontmost = focused_app.frontmost();

    // ── Steps 2-4: the gate decides, and its verdict *is* the read list. ──
    let decision = filter::should_capture(&types, frontmost.as_ref(), settings);
    let utis = match &decision {
        CaptureDecision::Capture { utis } => utis,
        CaptureDecision::Reject(reason) => {
            tracing::debug!("clipboard change not captured: {reason}");
            return Ok(None);
        }
    };
    // The gate cleared a type list carrying a concealed marker, so an exception let it in — a
    // Firefox private window's copy, which Dibs cannot tell from a password. The marker is not
    // stored (it is no enabled flavour), so the row says so in `meta`, wherever the copy lands — a
    // new row, a bump, an adopted image or a revival — and sync keeps it on this Mac
    // (`capture::secrecy::Uncertain::MarkedConcealed`).
    let marked_concealed = crate::capture::secrecy::carries_concealed_marker(&types);

    // ── Step 4: read, and only what was cleared. ─────────────────────────
    // Empty flavors are dropped rather than stored: several apps declare a UTI
    // and put nothing behind it, and a zero-byte flavor is a row that can never
    // be pasted.
    //
    // Each read is bounded by the per-type ceiling (`CopyLimits::read_bound`): a
    // type over it arrives as a length with no bytes and is never copied, hashed,
    // decoded or written. Plain text is read whole — it is what the dedupe
    // identity and the ignore patterns are computed on, and DIBS-065 keeps it whole.
    // Not bounded by the room: steps 5 and 7 must see the copy before the room
    // can refuse it. Still strictly after the gate: `utis` is its verdict.
    //
    // **And without the pins.** The bound is the per-type ceiling alone, and the pins are a
    // SQLite read: here, under the turn, a backfill step or a Clear chunk holding the connection
    // kept Dibs's paste — on the main thread — waiting for up to half a second, and past that
    // the paste went ahead and the re-check below dropped the user's copy. They are read once
    // the turn is over (`copy_limits`).
    let read_limits = CopyLimits::from_settings(settings, 0, 0);
    let mut read: Vec<Measured> = Vec::with_capacity(utis.len());
    for uti in utis {
        // A type named twice is read once. A pasteboard should never list one twice, but a
        // list that did used to cost the whole copy: two rows for one `(clip_id, uti)` break
        // `clip_flavors`' primary key, so the insert failed and the copy was not recorded
        // (`tests/chaos_clipboard.rs`).
        if read.iter().any(|(kept, _, _)| kept == uti) {
            continue;
        }
        match clipboard.read_at_most(uti, read_limits.read_bound(uti)) {
            FlavorRead::Absent => {}
            FlavorRead::Bytes(bytes) if bytes.is_empty() => {}
            FlavorRead::Bytes(bytes) => {
                read.push((uti.clone(), bytes.len() as u64, Some(bytes)));
            }
            FlavorRead::TooLarge { bytes } => read.push((uti.clone(), bytes, None)),
        }
    }

    if read.is_empty() {
        tracing::debug!("clipboard declared {} types but held no bytes", utis.len());
        return Ok(None);
    }

    // A copy of several files is an item per file, and a flavour is one item's: the URL
    // just read is the first file's, which is what the clip pastes. Every item's is read
    // here, beside the flavours and as strictly after the gate — only when it cleared the
    // type and the first item had one — and lists the clip's paths (`classify::extract_meta`).
    let file_urls = if read
        .iter()
        .any(|(uti, _, bytes)| uti == classify::UTI_FILE_URL && bytes.is_some())
    {
        clipboard.file_urls(read_limits.read_bound(classify::UTI_FILE_URL))
    } else {
        FileUrls::default()
    };

    // "Take me back" (`recall::source`): the bytes that name the page the copy came from, when a
    // browser put them on the pasteboard. A data read, so strictly after the gate cleared the
    // copy — a concealed one, or one from an ignored app, never reaches here — and before the
    // re-check below, which drops a copy that changed while it was read, page and all. Read here
    // and parsed once the turn is over, so Dibs's own paste never waits on another
    // application's archive. Not a flavour: it is never pasted, only kept in `meta`, and only
    // while `recall.sourceUrls` is on.
    let source_raw = crate::recall::source::read_raw(
        clipboard,
        &types,
        settings,
        frontmost.as_ref().and_then(|app| app.bundle_id.as_deref()),
    );

    let text = plain_text(&read);

    // ── Step 5: hash the primary flavor, and dedupe on it. ───────────────
    let Some(Identity { own, wider, over_ceiling, legacy }) = identity(&read, store, &mut turn)? else {
        return Ok(None);
    };

    // The last read of the pasteboard is behind us (`identity` may make one), so this is
    // where a copy that landed mid-capture is caught — before anything is bumped or stored.
    // See `capture_change`.
    if clipboard.change_count() != seen {
        tracing::debug!("the clipboard changed while it was being read; leaving it to the next poll");
        return Ok(None);
    }
    // The bytes are this copy's: Dibs's own writes may go ahead (see `reading` above).
    drop(turn);
    let source_page = source_raw.and_then(crate::recall::source::RawSource::parse);

    // What the copy costs beyond its flavours, now that its text is known: its row, preview,
    // metadata and index entry (`limits::copy_overhead`) — exact for the text, a bound for the
    // metadata, which step 8 checks exactly once it is built. And the pins, which the room is
    // the budget less: read here, with the turn over, so no paste waits on the history for them.
    // (a) An import may evict nothing, so its room is the budget less everything held.
    let pinned = match arrival {
        Arrival::Copied | Arrival::Generated(_) => clips::pinned_bytes(store)?,
        Arrival::Imported(_) => clips::total_bytes(store)?,
    };
    let copy_limits = {
        let image = read.iter().any(|(uti, _, _)| classify::is_image_uti(uti));
        let files = read.iter().any(|(uti, _, _)| uti == classify::UTI_FILE_URL);
        // What the paths are listed from (`classify::file_meta_paths`), one byte per line more.
        let paths = match (files, file_urls.urls.is_empty()) {
            (false, _) => 0,
            (true, true) => text.len() as u64,
            (true, false) => file_urls.urls.iter().map(|url| url.len() as u64 + 1).sum(),
        };
        let limits = CopyLimits {
            overhead: limits::copy_overhead(&text, image, paths),
            pinned,
            ..read_limits
        };
        // (a′) An import the history has no room for is still looked for — one already here is
        // `Deduped` below — and refused, as having no room, where a new item would be stored.
        match arrival {
            Arrival::Imported(item) if item.no_room => CopyLimits { total: Some(0), pinned: 0, ..limits },
            _ => limits,
        }
    };

    // What to keep, decided from lengths alone — and only *decided* here. It is acted
    // on at step 7b, because two things outrank a size refusal: a copy already in the
    // history needs no room at all (step 5 bumps it), and a copy the user asked never
    // to record must stay silent rather than reach a banner (step 7).
    let plan = {
        let measured: Vec<(&str, u64)> =
            read.iter().map(|(uti, n, _)| (uti.as_str(), *n)).collect();
        limits::plan(&measured, &copy_limits)
    };

    let mut existing = None;
    for candidate in own.iter().chain(wider.iter()).chain(over_ceiling.iter()) {
        existing = clips::find_by_hash(store, candidate)?;
        if existing.is_some() {
            break;
        }
    }

    // A captioned image stored before its picture joined its identity is under its caption's
    // hash. Missed, a hidden one came back as a new row, unhidden and unpinned, with its
    // thumbnail and caption on screen; a named one lost its name, its count and its place in the
    // delete window. So it is looked for by that hash, with the same picture — and re-keyed,
    // and bumped if it is on the list, in one transaction. One in the window is re-keyed only,
    // and step 7c brings it back like any other.
    if existing.is_none() {
        if let (Some(own), Some((caption, at))) = (&own, &legacy) {
            let (uti, _, picture) = &read[*at];
            let picture = picture.as_deref().unwrap_or_default();
            // (b) Found, and left as it is: a held one stays deleted, as (d) leaves any. Marked,
            // as a copy marks the row it lands on, when the other app's copy carried the marker.
            if let Arrival::Imported(_) = arrival {
                if let Some(id) = clips::captioned_image_under(store, caption, uti, picture)? {
                    return match clips::get(store, &id)? {
                        Some(clip) => Ok(Some(CaptureOutcome::Deduped { clip: marked(store, clip, marked_concealed)? })),
                        None => Ok(None),
                    };
                }
            }
            let at_now = clips::now_iso8601();
            if let Some(clip) = clips::adopt_captioned_image(store, caption, own, uti, picture, &at_now)? {
                return Ok(Some(CaptureOutcome::Deduped { clip: marked(store, clip, marked_concealed)? }));
            }
        }
    }

    // The app this copy was made in: what a re-copy names (`provenance::recopied_source`), here
    // and at step 7c's revival.
    let copied = ClipSource {
        bundle_id: frontmost.as_ref().and_then(|a| a.bundle_id.clone()),
        app_name: frontmost.as_ref().and_then(|a| a.name.clone()),
    };
    if let Some(existing) = existing {
        // "Bump copyCount and lastCopiedAt, reorder, do not insert."
        //
        // Note that this happens *before* step 7's regexp filter, as the spec
        // orders it. A pattern added after a clip was stored therefore still
        // bumps that clip's count — which records no new content, since the row
        // already exists. Filtering here instead would silently leave the
        // clipboard's current contents unrepresented in the history.
        //
        // (c) Not for an import: the other app holding it again is not a copy made here. Only
        // the mark, which says what the other app's copy was (`marked_concealed`, above).
        if let Arrival::Imported(_) = arrival {
            return Ok(Some(CaptureOutcome::Deduped { clip: marked(store, existing, marked_concealed)? }));
        }
        // And the app it was copied in this time, unless the clip came from an app whose clips
        // stay on this Mac — a password manager, or one in `sync.excludeApps` — and this one is
        // not, or from a password manager and this one is not one (`provenance::recopied_source`:
        // sync refuses by the stored source and Ask by the password manager, so taking the new app
        // would publish, or hand a provider, what was kept here).
        let at = clips::now_iso8601();
        let source = provenance::recopied_source(&existing.source, &copied, &sync_policy(settings));
        if let Some(clip) = clips::bump_copy(store, &existing.id, &at, source.as_ref())? {
            return Ok(Some(CaptureOutcome::Deduped { clip: marked(store, clip, marked_concealed)? }));
        }
        // The row vanished between the lookup and the update. Fall through and
        // insert it again rather than losing the copy.
        tracing::debug!("clip {} disappeared mid-dedupe; re-inserting", existing.id);
    }

    // ── Step 5b: a TIFF the PNG beside it rebuilds exactly is not stored. ──
    // Planned again with that TIFF costing nothing, which is what it costs the history: a
    // screenshot that fits only without its TIFF keeps it, as a rebuild (`capture::rebuild`).
    let mut rebuilt = rebuild::judge(&read, clipboard);
    let plan = rebuild::replan(&mut rebuilt, &read, &copy_limits, plan);

    // ── Step 6: classify what the plan keeps. ────────────────────────────
    // On the types being stored, not every type declared: `classify` makes any
    // image UTI an `Image`, and a copy whose image was dropped for its size would
    // otherwise be an image clip with no image in it. A refused plan keeps
    // nothing and is not classified; its refusal waits for step 7.
    let kept = match plan {
        CopyPlan::Keep { keep, dropped } => {
            let stored_utis: Vec<String> = utis
                .iter()
                .filter(|uti| !dropped.iter().any(|d| &d.uti == *uti))
                .cloned()
                .collect();
            Ok((keep, dropped, classify::classify(&text, &stored_utis)))
        }
        CopyPlan::Refuse(size) => Err(size),
    };

    // ── Step 7: the regexp denylist, which needs the text. ───────────────
    // Only meaningful when there *is* text; a screenshot cannot match a
    // pattern, and running the check on a synthesized description would let a
    // pattern like /png/ silently drop every image.
    if !text.is_empty() {
        if let ContentDecision::Reject(reason) = filter::passes_content_filters(&text, settings) {
            tracing::debug!("clipboard change not captured: {reason}");
            return Ok(None);
        }
    }

    // ── Step 7b: the size limits. ────────────────────────────────────────
    // Last of the refusals, for the reason the plan waited: by now the copy is
    // new content the user wants recorded, so if it cannot fit they are told.
    // The refusal carries sizes and the app, never content.
    let refuse = |size: limits::SizeRefusal| -> Result<Option<CaptureOutcome>> {
        let refusal = CaptureRefusal::new(
            size,
            clips::now_iso8601(),
            frontmost.as_ref().and_then(|a| a.name.clone()),
        );
        tracing::info!("clipboard change not recorded: {refusal}");
        Ok(Some(CaptureOutcome::Refused { refusal }))
    };
    let (keep, dropped, kind) = match kept {
        Ok(kept) => kept,
        Err(size) => return refuse(size),
    };
    // `plan` only keeps a flavor within the bound it was read under — asserted over a
    // grid in `limits`'s tests — so every kept index has its bytes.
    let flavors: Vec<(String, Vec<u8>)> = keep
        .into_iter()
        .filter_map(|i| {
            let (uti, _, bytes) = &mut read[i];
            debug_assert!(bytes.is_some(), "plan kept {uti}, which was read as too large");
            bytes.take().map(|bytes| (uti.clone(), bytes))
        })
        .collect();
    drop(read);
    // Stored under `own`, never `wider`: `wider` exists only when the history held an
    // unrelated flavour of the right length, so storing it would make this clip's identity
    // depend on that clip (verifier probe F). `own` is `None` only when nothing was read,
    // and a plan that keeps something kept a type with bytes — so this fallback never
    // runs; it makes the invariant cost a hash rather than an `unwrap`.
    let hash = own.unwrap_or_else(|| sha256_hex(&primary_flavor(&flavors).1));

    // The same bytes as a clip the user deleted inside its window (DIBS-M55): that
    // clip comes back — same id, same name — rather than a second row for one
    // `hash`, which is `UNIQUE` and would refuse the insert below. Reported as
    // `Inserted` because for every observer a row has appeared that was not in the
    // list, and evicted for the same reason an insert is: it counts again — sparing
    // the revived clip, for the reason step 8 spares a new one (`TKT-057`).
    //
    // **After step 7, not beside the dedupe in step 5.** A live clip's dedupe runs
    // before the filters on purpose (see above): the row is already in the list, and
    // a copy records nothing new. A held clip is not in the list — to the user this
    // copy is new content — so it must pass the same filters new content does. Above
    // step 7, a clip deleted and then covered by a `clipboard.ignoredRegexps` pattern
    // came back on its next copy, the one thing the pattern was added to stop. And
    // after 7b for the same reason: a copy too large to keep is refused and said so,
    // not let back in because an earlier copy of it was deleted.
    // Before step 8's blob writes, so a revived copy writes no files it would orphan.
    //
    // And within the room, measured on the clip that would come back rather than on this
    // copy's plan: it returns with the flavours it was stored with, which the plan may just
    // have shed to fit, and at the cost it was stored at (`trash::held_copy`). One that cannot
    // fit is refused like any copy that cannot, and stays in the window.
    let keep_days = trash::keep_days(settings);
    // (d) Deleted here, and an import never brings it back. One past its window is not held, and
    // `trash::revive_as_copied` below erases it, as it would for a copy, so the insert does not
    // meet its hash.
    if let Arrival::Imported(_) = arrival {
        if trash::held_copy(store, &hash, keep_days, std::time::SystemTime::now())?.is_some() {
            return Ok(None);
        }
    }
    if let Some(left) = copy_limits.unpinned_room() {
        if let Some(held) = trash::held_copy(store, &hash, keep_days, std::time::SystemTime::now())? {
            if held.cost > left {
                return refuse(limits::SizeRefusal {
                    bytes: held.bytes,
                    flavor_limit: None,
                    total_limit: copy_limits.total,
                    pinned: copy_limits.pinned,
                    overhead: held.cost.saturating_sub(held.bytes),
                });
            }
        }
    }
    // Bumped as step 5 bumps a live clip, the app it was copied in included — or kept, for a clip
    // whose app keeps it on this Mac (`provenance::recopied_source`): a revival is told to sync
    // as a capture is.
    if let Some(clip) = trash::revive_as_copied(
        store,
        &hash,
        &clips::now_iso8601(),
        keep_days,
        std::time::SystemTime::now(),
        |stored| provenance::recopied_source(stored, &copied, &sync_policy(settings)),
        match arrival {
            Arrival::Generated(Some(inherited)) => Some(Box::new(move |meta: &mut serde_json::Value| {
                crate::sync::derived::annotate_meta(meta, inherited);
            }) as Box<dyn FnOnce(&mut serde_json::Value)>),
            Arrival::Copied | Arrival::Generated(None) | Arrival::Imported(_) => None,
        },
    )? {
        let clip = marked(store, clip, marked_concealed)?;
        let evicted = evict_after_storing(store, settings, &clip.id);
        return Ok(Some(CaptureOutcome::Inserted {
            clip,
            trim_notice: evicted.notice,
            evicted: evicted.removed_ids,
        }));
    }

    // ── Step 8: persist, then evict. ─────────────────────────────────────
    let id = clips::new_id();
    let mut meta = classify::extract_meta(kind, &text, &flavors, Some(&file_urls));
    crate::recall::source::annotate(&mut meta, source_page);
    // (e) Where an import came from, before the cost is predicted from `meta`.
    if let (Arrival::Imported(item), Some(map)) = (arrival, meta.as_object_mut()) {
        map.insert("imported".into(), item.provenance.clone());
    }
    // A Dibs-made clip receives its complete ancestry before the one insertion transaction. This
    // replaces the process-local digest hand-off that could lose uncertainty before capture.
    if let Arrival::Generated(Some(inherited)) = arrival {
        crate::sync::derived::annotate_meta(&mut meta, inherited);
    }
    // What the copy came without, where the preview pane can say so. Absent rather
    // than `[]` on an ordinary copy, so every existing row's meta is unchanged.
    if !dropped.is_empty() {
        if let Some(map) = meta.as_object_mut() {
            map.insert(
                "droppedFlavors".into(),
                serde_json::to_value(&dropped).unwrap_or_default(),
            );
        }
    }
    // Absent on an ordinary copy, for the same reason (see `marked_concealed` above).
    if marked_concealed {
        if let Some(map) = meta.as_object_mut() {
            map.insert(crate::capture::secrecy::META_MARKED_CONCEALED.into(), serde_json::Value::Bool(true));
        }
    }
    // After `extract_meta`, which describes the copy by the TIFF when it came first: the clip
    // still pastes one. Then the TIFF leaves what is stored, and `meta` says it is rebuilt —
    // before the cost is predicted, so a rebuilt screenshot is charged its PNG and the entry
    // that says how to rebuild the TIFF, and never the TIFF it does not store (`store::cost`).
    let flavors = rebuild::settle(&rebuilt, &mut meta, flavors);
    let preview = preview_text(kind, &text, &meta);
    // The copy's exact cost, now that its preview and metadata exist and before a file is
    // written: the plan charged an estimate of them (`limits::copy_overhead`), a bound that a
    // copy with more metadata than it allows for could pass. This is the number `insert` will
    // store, so a copy that fits here fits once every other unpinned clip is gone (`TKT-057`).
    if let Some(left) = copy_limits.unpinned_room() {
        let cost = clips::predicted_cost(&preview, &meta, &flavors);
        if cost > left {
            let bytes = flavors.iter().map(|(_, b)| b.len() as u64).sum::<u64>();
            return refuse(limits::SizeRefusal {
                bytes,
                flavor_limit: None,
                total_limit: copy_limits.total,
                pinned: copy_limits.pinned,
                overhead: cost.saturating_sub(bytes),
            });
        }
    }
    // From the first file to the row that names it: until the row commits, nothing names these
    // files, and an erase of everything removing what no row names must wait rather than take
    // them (`Store::blob_lock`).
    let blobs = store.blob_lock();
    let new = NewClip {
        id: id.clone(),
        kind,
        hash,
        preview_text: preview,
        source: ClipSource {
            bundle_id: frontmost.as_ref().and_then(|a| a.bundle_id.clone()),
            app_name: frontmost.as_ref().and_then(|a| a.name.clone()),
        },
        meta,
        flavors: store_flavors(&id, &flavors, app_data_dir)?,
        // (f) An import keeps the other app's time.
        copied_at: match arrival {
            Arrival::Copied | Arrival::Generated(_) => clips::now_iso8601(),
            Arrival::Imported(item) => item.copied_at.to_owned(),
        },
    };

    let clip = match clips::insert(store, &new) {
        Ok(clip) => clip,
        Err(e) => {
            // The blobs were written before the row, so a failed insert has
            // already leaked files. Clean them up now; `clips::sweep_at_launch`
            // is the backstop for the case where even this does not run.
            discard_written_blobs(&new);
            return Err(e.into());
        }
    };
    drop(blobs);

    // Sparing the clip just stored: the walk ranks by timestamp, and a clip stamped
    // while the clock was ahead would otherwise outrank the copy and leave it to be
    // deleted by the pass it triggered (`TKT-057`).
    //
    // (g) An import evicts nothing: its room was the budget less everything held.
    let evicted = match arrival {
        Arrival::Copied | Arrival::Generated(_) => evict_after_storing(store, settings, &id),
        Arrival::Imported(_) => clips::EvictionReport::default(),
    };

    Ok(Some(CaptureOutcome::Inserted {
        clip,
        trim_notice: evicted.notice,
        evicted: evicted.removed_ids,
    }))
}

/// What the sync gate's policy says of a re-copy's source (`provenance::recopied_source`): the
/// one field of it that `sync::local::source_kept_here` reads, `sync.excludeApps`, from the settings.
fn sync_policy(settings: &Settings) -> crate::sync::local::Policy {
    let exclude_apps = settings.get_string_list(crate::sync::service::EXCLUDE_APPS_KEY).unwrap_or_default();
    crate::sync::local::Policy { exclude_apps: exclude_apps.into_iter().collect(), ..Default::default() }
}

/// `clip`, marked as one its app marked concealed when this copy was (`clips::mark_concealed`) —
/// for a copy that landed on a row that already existed. The row as it was if it went meanwhile.
fn marked(store: &Store, clip: Clip, marked_concealed: bool) -> Result<Clip> {
    if !marked_concealed {
        return Ok(clip);
    }
    Ok(clips::mark_concealed(store, &clip.id)?.unwrap_or(clip))
}

/// Step 8's eviction pass, for a copy that is already stored: a pass that fails is logged
/// and handed to the drain, and the capture still reports its clip.
///
/// It was a `?`. The row had committed by then, so a failed pass made the whole capture an
/// `Err`: `lib.rs` logged "capture failed", no `clip:added` went out, and the poller had
/// already moved past the change, so nothing tried again — a copy in the history that the
/// open panel never showed. The budget is not given up on: the drain is woken to run the
/// pass again (`clips::run_drain`), sparing this clip as the capture's own pass would have.
/// A pass that failed part-way reports what it had removed ([`StoreError::EvictionInterrupted`]).
fn evict_after_storing(store: &Store, settings: &Settings, spare: &str) -> clips::EvictionReport {
    match clips::evict_sparing(store, &EvictionPolicy::from_settings(settings), spare) {
        Ok(report) => report,
        Err(e) => {
            tracing::warn!("eviction after a capture failed; the background pass will retry: {e}");
            store.wake_drain();
            // What the pass removed before it failed is gone all the same, so it is reported
            // with the clip — `clip:removed` and the trim notice — not dropped with the error.
            match e {
                StoreError::EvictionInterrupted { done, .. } => *done,
                _ => clips::EvictionReport::default(),
            }
        }
    }
}

/// The flavor whose bytes become the dedupe hash — the first
/// [`PRIMARY_FLAVOR_PREFERENCE`] entry present, or the pasteboard's own first
/// flavor if none of them are.
///
/// Never panics: the caller has already established that `flavors` is non-empty.
fn primary_flavor(flavors: &[(String, Vec<u8>)]) -> &(String, Vec<u8>) {
    &flavors[primary_position(flavors.iter().map(|(uti, _)| uti.as_str())).unwrap_or(0)]
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// The domain tag [`hash_with_image`] starts with, frozen as the bytes 0.5.0 hashed. Every image
/// clip that came with a caption is stored under this hash — `clips.hash` — and its boards point at
/// it (`board_clips.clip_hash`), so a renamed tag would give each such clip a new identity and
/// split it from its boards. It was written under the app's earlier name, which 0.5.1 removed from
/// the source; the bytes stay, spelled only as bytes. The built binary still holds them, so the
/// name check of a built bundle allows exactly these bytes, read from this constant, and nothing
/// else of the earlier name (the 0.5.1 plan's pre-flight F1).
const IMAGE_PAIR_TAG: [u8; 42] = [
    0x6d, 0x61, 0x67, 0x70, 0x69, 0x65, 0x3a, 0x20, 0x61, 0x20, 0x66, 0x6c, 0x61, 0x76,
    0x6f, 0x75, 0x72, 0x20, 0x61, 0x6e, 0x64, 0x20, 0x74, 0x68, 0x65, 0x20, 0x69, 0x6d,
    0x61, 0x67, 0x65, 0x20, 0x62, 0x65, 0x73, 0x69, 0x64, 0x65, 0x20, 0x69, 0x74, 0x00,
];

/// The identity of a copy whose primary flavour came with an image: one hash over both.
///
/// Tagged and length-prefixed, so it is not the hash of any one flavour's bytes — a text
/// clip whose words are this copy's caption cannot share it — and so moving bytes from the
/// primary to the image cannot make two copies one.
fn hash_with_image(primary: &[u8], image: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(IMAGE_PAIR_TAG);
    hasher.update((primary.len() as u64).to_be_bytes());
    hasher.update(primary);
    hasher.update(image);
    hex::encode(hasher.finalize())
}

/// One cleared, non-empty clipboard type as step 4 read it: its UTI, its length,
/// and its bytes — `None` when it was over the per-type ceiling and only measured.
type Measured = (String, u64, Option<Vec<u8>>);

/// The plain-text flavor as a `String`, or empty when there is none.
///
/// Lossy decoding rather than dropping the flavor: an app that puts
/// almost-UTF-8 on the pasteboard should still produce a searchable clip, and
/// `public.utf8-plain-text` is by definition supposed to be UTF-8 anyway. Plain
/// text is never over the read bound, so when it is present its bytes are too.
fn plain_text(read: &[Measured]) -> String {
    read.iter()
        .find(|(uti, _, _)| uti == UTI_TEXT)
        .and_then(|(_, _, bytes)| bytes.as_deref())
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default()
}

/// Where [`PRIMARY_FLAVOR_PREFERENCE`] puts the primary among these UTIs: its
/// first entry present, or the first UTI if none is. `None` only when empty.
fn primary_position<'a>(utis: impl Iterator<Item = &'a str> + Clone) -> Option<usize> {
    PRIMARY_FLAVOR_PREFERENCE
        .iter()
        .find_map(|pref| utis.clone().position(|uti| uti == *pref))
        .or_else(|| utis.clone().next().map(|_| 0))
}

/// A copy's dedupe identities — spec §7.1 step 5's "sha256 the primary flavor".
///
/// Two, because "the primary" has two answers once a type can be over the per-type
/// ceiling, and only one of them may be stored.
struct Identity {
    /// The primary among the types actually read, which is what a new clip is
    /// stored under. Plain text leads the preference and is always read whole, so a
    /// text copy's `own` is its text. `None` only when nothing was read at all, which
    /// `plan` always refuses.
    ///
    /// A copy that also brought an image's bytes is identified by the primary **and**
    /// that image ([`hash_with_image`]), so neither a second picture with the same
    /// caption nor a text clip with that caption's words can claim it.
    ///
    /// **What it depends on, exactly**: the copy's bytes, and which of them were read —
    /// `clipboard.enabledPasteboardTypes` and `clipboard.maxFlavorBytes`. Never the room:
    /// an image read and then shed at step 7b to fit still counts, or one copy would get
    /// a row per budget; that clip is stored as text under the combined hash, and its
    /// `droppedFlavors` says what it came without. It cannot be the bytes alone, because
    /// reading a type the user disabled, or one over the ceiling, is the read those
    /// settings exist to refuse. What lookups can do without that read, they do: an
    /// image over the ceiling is read only when the history holds one of exactly its
    /// type and size ([`Identity::over_ceiling`]), as `wider` is. A disabled image type
    /// is never read at all, so that copy is its caption — the one case one copy gets
    /// two identities, and it takes the user changing which types are recorded.
    own: Option<String>,
    /// The primary among **every** type, when that one was over the ceiling — looked
    /// up, never stored. It finds a clip kept before the ceiling was lowered, under
    /// the hash of a type this copy can no longer keep. Reading it costs a copy past
    /// the ceiling, so it is read only when the history holds a flavour of exactly its
    /// type and length — and that is why it may not be stored: whether it exists
    /// depends on some *other* clip, so a clip stored under it got a second row once
    /// that unrelated clip was deleted (verifier probe F).
    wider: Option<String>,
    /// `own` as it would be had the image over the ceiling been read — looked up, never
    /// stored, and read under `wider`'s guard and for its reason: a captioned picture
    /// kept before the ceiling was lowered is found again, instead of its caption
    /// becoming a second, text-only row.
    over_ceiling: Option<String>,
    /// The hash a captioned image was stored under before its picture joined its
    /// identity — its caption's alone — and where in `read` that picture is. Looked up
    /// last, and only together with the picture's bytes ([`clips::adopt_captioned_image`]):
    /// a caption's hash is also a text clip's. Rows are re-keyed as they are copied again,
    /// never in bulk, because the new key needs each picture read back from its file; until
    /// then a plain copy of an old row's caption still bumps it, as every copy did before.
    legacy: Option<(String, usize)>,
}

/// The copy's [`Identity`] — `None` when the pasteboard moved while the history was asked about
/// a type over the ceiling ([`read_past_the_ceiling`]), which ends the capture.
fn identity(read: &[Measured], store: &Store, turn: &mut Turn<'_>) -> Result<Option<Identity>> {
    let with_bytes: Vec<(usize, &str, &[u8])> = read
        .iter()
        .enumerate()
        .filter_map(|(at, (uti, _, bytes))| bytes.as_deref().map(|b| (at, uti.as_str(), b)))
        .collect();
    let primary = primary_position(with_bytes.iter().map(|(_, uti, _)| *uti)).map(|i| with_bytes[i]);
    let image = preferred_image(with_bytes.iter().map(|(at, uti, _)| (*at, *uti)));

    let (own, legacy, over_ceiling) = match primary {
        None => (None, None, None),
        Some((_, uti, bytes)) if classify::is_image_uti(uti) => (Some(sha256_hex(bytes)), None, None),
        Some((_, _, bytes)) => match image {
            Some(at) => {
                let picture = read[at].2.as_deref().unwrap_or_default();
                (Some(hash_with_image(bytes, picture)), Some((sha256_hex(bytes), at)), None)
            }
            None => {
                let over = preferred_image(
                    read.iter()
                        .enumerate()
                        .filter(|(_, (_, _, bytes))| bytes.is_none())
                        .map(|(at, (uti, _, _))| (at, uti.as_str())),
                );
                let over_ceiling = match over {
                    Some(at) => {
                        let (uti, len, _) = &read[at];
                        let Some(picture) = read_past_the_ceiling(store, turn, uti, *len)? else {
                            return Ok(None);
                        };
                        picture.map(|picture| hash_with_image(bytes, &picture))
                    }
                    None => None,
                };
                (Some(sha256_hex(bytes)), None, over_ceiling)
            }
        },
    };

    // If the overall primary was read, it is also the primary among what was read —
    // the preference order is the same list — so it is `own` and there is no wider one.
    let wider = match primary_position(read.iter().map(|(uti, _, _)| uti.as_str())) {
        Some(at) if read[at].2.is_none() => {
            let (uti, len, _) = &read[at];
            let Some(whole) = read_past_the_ceiling(store, turn, uti, *len)? else {
                return Ok(None);
            };
            whole.map(|bytes| sha256_hex(&bytes))
        }
        _ => None,
    };
    Ok(Some(Identity { own, wider, over_ceiling, legacy }))
}

/// Where in `read` the image is, of these `(position, uti)` pairs: the first by
/// [`PRIMARY_FLAVOR_PREFERENCE`], else the first there is. macOS puts a TIFF ahead of a
/// screenshot's PNG, and the PNG is what step 5b keeps.
fn preferred_image<'a>(among: impl Iterator<Item = (usize, &'a str)>) -> Option<usize> {
    let images: Vec<(usize, &str)> = among.filter(|(_, uti)| classify::is_image_uti(uti)).collect();
    PRIMARY_FLAVOR_PREFERENCE
        .iter()
        .find_map(|pref| images.iter().find(|(_, uti)| uti == pref))
        .or_else(|| images.first())
        .map(|(at, _)| *at)
}

/// A type over the per-type ceiling, read whole — but only when the history holds a flavour of
/// exactly its type and length, so a new oversized type is still measured and never copied out
/// (`clips::has_flavor_of_size`).
///
/// The history is asked with the turn given back ([`Turn::without`]): an unindexed query, which
/// waits for the connection like any other, between two pasteboard reads. `Ok(None)` when the
/// pasteboard moved while it was asked — the copy is left to the next poll, as the re-check
/// leaves one; `Ok(Some(None))` when there is nothing to read past the ceiling for.
fn read_past_the_ceiling(
    store: &Store,
    turn: &mut Turn<'_>,
    uti: &str,
    len: u64,
) -> Result<Option<Option<Vec<u8>>>> {
    let Some(held) = turn.without(|| clips::has_flavor_of_size(store, uti, len)) else {
        tracing::debug!("the clipboard changed while the history was asked; leaving it to the next poll");
        return Ok(None);
    };
    if !held? {
        return Ok(Some(None));
    }
    Ok(Some(match turn.clipboard.read_at_most(uti, u64::MAX) {
        FlavorRead::Bytes(bytes) if bytes.len() as u64 == len => Some(bytes),
        _ => None,
    }))
}

/// The capture's turn with Dibs's own writes (`self_write::begin_capture`), and the pasteboard
/// state it was taken for — held across the pasteboard reads and nothing else.
struct Turn<'a> {
    clipboard: &'a dyn Clipboard,
    seen: u64,
    reading: Option<crate::self_write::CaptureInFlight>,
}

impl Turn<'_> {
    /// `ask` the history with the turn given back, so no paste waits on SQLite for it, then take
    /// the turn again. `None` when the pasteboard moved meanwhile: what this capture read is no
    /// longer what is there, and it ends the way the re-check ends one.
    fn without<T>(&mut self, ask: impl FnOnce() -> T) -> Option<T> {
        // An import holds no turn (`record_import`), and must not take one here.
        let held = self.reading.take().is_some();
        let answer = ask();
        if held {
            self.reading = Some(crate::self_write::begin_capture());
        }
        (self.clipboard.change_count() == self.seen).then_some(answer)
    }
}

/// What the list renders and FTS indexes (spec §5.1).
///
/// Never the full blob: it is capped at [`PREVIEW_TEXT_MAX_BYTES`] so the list
/// stays fast and the index stays small, and the detail pane reads the real
/// flavor from disk instead (§15.5.7).
///
/// Flavor-only clips get a synthesized description rather than an empty string,
/// because an empty preview is an unsearchable, unlabelled row — "PNG image
/// 800×600" is something a user can actually find later.
fn preview_text(kind: ClipKind, text: &str, meta: &serde_json::Value) -> String {
    if !text.trim().is_empty() {
        return truncate_on_char_boundary(text, PREVIEW_TEXT_MAX_BYTES).to_owned();
    }

    match kind {
        ClipKind::Image => {
            let format = meta
                .get("format")
                .and_then(|v| v.as_str())
                .and_then(|uti| uti.rsplit('.').next())
                .unwrap_or("image")
                .to_ascii_uppercase();
            match (meta.get("width").and_then(serde_json::Value::as_u64), meta.get("height").and_then(serde_json::Value::as_u64)) {
                (Some(w), Some(h)) => format!("{format} image {w}×{h}"),
                _ => format!("{format} image"),
            }
        }
        other => other.as_str().to_owned(),
    }
}

/// Truncate to at most `max` **bytes**, never mid-character.
///
/// The cap is a byte cap because it protects the SQLite row and the FTS index,
/// both of which are sized in bytes — but slicing a `String` at a byte offset
/// inside a multi-byte character panics, so the boundary is walked back. Any
/// non-ASCII preview would otherwise be a crash waiting for the right clip.
fn truncate_on_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Decide inline-vs-disk per flavor and write the disk ones.
///
/// The threshold is the frozen [`INLINE_BLOB_MAX_BYTES`]: at or above it, bytes
/// go to a file. Keeping large blobs out of SQLite is half the answer to Maccy's
/// second-biggest complaint (spec §15.1) — the database that grew to 10 GB was
/// storing every screenshot inline.
///
/// **All or nothing on disk.** A write that fails part-way — the disk filling between one
/// blob and the next, or in the middle of one — takes back every file this call wrote,
/// including the one it was writing, before it returns the error. Without that, each failed
/// copy left its files with no row to name them until a later launch's sweep
/// (`clips::sweep_at_launch`) moved them aside, to be deleted a week after that — on the full
/// disk that caused the failure, which is the one place leaked bytes hurt, and in numbers the
/// sweep's mass-delete guard can refuse to move at all. Measured on a 16 MB tmpfs: 130 files
/// left by 400 copies (`tests/chaos_store.rs`).
fn store_flavors(
    id: &str,
    flavors: &[(String, Vec<u8>)],
    app_data_dir: &Path,
) -> Result<Vec<NewFlavor>> {
    let mut out = Vec::with_capacity(flavors.len());

    for (index, (uti, bytes)) in flavors.iter().enumerate() {
        if (bytes.len() as u64) < INLINE_BLOB_MAX_BYTES {
            out.push(NewFlavor {
                uti: uti.clone(),
                bytes: FlavorBytes::Inline(bytes.clone()),
            });
            continue;
        }

        // Owner-only from the moment each exists — `blobs/` and this clip's directory
        // 0700, the file 0600 — because a blob is a copied screenshot or a large paste
        // as a file of its own. `private_files` says what that protects and what it
        // does not.
        let dir = clips::blob_dir_for(app_data_dir, id);
        // Index-prefixed so two flavors cannot collide after sanitising, and
        // UTI-suffixed so a human debugging a blob directory can tell what is
        // in it.
        let path = dir.join(format!("{index}-{}.bin", sanitize(uti)));
        let written = crate::private_files::create_dir_all(&dir)
            .map_err(|source| CaptureError::Blob { path: dir.clone(), source })
            .and_then(|()| {
                crate::private_files::write(&path, bytes)
                    .map_err(|source| CaptureError::Blob { path: path.clone(), source })
            });
        if let Err(e) = written {
            // This file may exist, empty or cut short; the earlier ones are whole.
            let _ = std::fs::remove_file(&path);
            discard_flavor_files(&out);
            let _ = std::fs::remove_dir(&dir);
            return Err(e);
        }

        out.push(NewFlavor {
            uti: uti.clone(),
            bytes: FlavorBytes::OnDisk {
                path,
                byte_size: bytes.len() as u64,
            },
        });
    }

    Ok(out)
}

/// UTIs are dotted reverse-DNS and can contain characters a filesystem treats
/// specially. Everything outside `[A-Za-z0-9]` becomes `-`, which cannot escape
/// the directory and cannot be interpreted as a path.
fn sanitize(uti: &str) -> String {
    uti.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Remove blobs written for a clip whose insert failed, so a failure does not
/// leave bytes on disk that no row will ever point at.
fn discard_written_blobs(new: &NewClip) {
    discard_flavor_files(&new.flavors);
}

/// The files behind `flavors`, and each one's directory once it is empty.
fn discard_flavor_files(flavors: &[NewFlavor]) {
    for flavor in flavors {
        if let FlavorBytes::OnDisk { path, .. } = &flavor.bytes {
            if let Err(e) = std::fs::remove_file(path) {
                tracing::warn!("could not clean up blob {}: {e}", path.display());
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::filter::{
        KEY_ENABLED_TYPES, KEY_IGNORED_APPS, KEY_IGNORED_REGEXPS,
    };
    use crate::capture::thumbnail;
    use crate::platform::fake::{FakeClipboard, FakeFocusedApp};
    use crate::self_write::begin_capture;
    use serde_json::json;

    struct Harness {
        clipboard: FakeClipboard,
        app: FakeFocusedApp,
        store: Store,
        settings: Settings,
        dir: tempfile::TempDir,
        /// Why: the capture turns this harness opens must not run inside a pasteboard-writing test's
        /// window (`self_write::serialise_tests`), or that writer is refused with CAPTURE_BUSY.
        _capture_turns: crate::self_write::SharedCaptureTurns,
    }

    impl Harness {
        fn new() -> Self {
            let capture_turns = crate::self_write::share_capture_turns();
            let dir = tempfile::tempdir().unwrap();
            let settings = Settings::load(dir.path());
            Self {
                _capture_turns: capture_turns,
                clipboard: FakeClipboard::new(),
                app: FakeFocusedApp::with_app("com.apple.Safari", "Safari"),
                store: Store::open_in_memory().unwrap(),
                settings,
                dir,
            }
        }

        fn set(&self, key: &str, value: serde_json::Value) {
            self.settings.set(key, value).unwrap();
        }

        fn capture(&self) -> Option<CaptureOutcome> {
            capture_once(
                &self.clipboard,
                &self.app,
                &self.store,
                &self.settings,
                self.dir.path(),
            )
            .unwrap()
        }
    }

    // ── the happy path ───────────────────────────────────────────────────

    #[test]
    fn a_plain_text_copy_becomes_a_clip_with_its_source_attributed() {
        let h = Harness::new();
        h.clipboard.set_text("hello from Safari");

        let outcome = h.capture().expect("a text copy must be captured");

        let clip = outcome.clip().unwrap();
        assert!(outcome.is_inserted());
        assert_eq!(clip.kind, ClipKind::Text);
        assert_eq!(clip.preview_text, "hello from Safari");
        assert_eq!(clip.copy_count, 1);
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.apple.Safari"));
        assert_eq!(clip.source.app_name.as_deref(), Some("Safari"));
        assert_eq!(clip.flavors.len(), 1);
        assert!(clip.flavors[0].inline);
        // sha256("hello from Safari"), so dedupe keys are reproducible across
        // runs and platforms.
        assert_eq!(clip.hash.len(), 64);
        assert_eq!(clip.hash, sha256_hex(b"hello from Safari"));
    }

    #[test]
    fn the_clip_is_readable_back_out_of_the_store() {
        let h = Harness::new();
        h.clipboard.set_text("persist me");

        let id = h.capture().unwrap().clip().unwrap().id.clone();

        assert_eq!(
            clips::get(&h.store, &id).unwrap().unwrap().preview_text,
            "persist me"
        );
    }

    #[test]
    fn a_finder_copy_of_one_file_lists_its_path_and_not_its_name() {
        // Finder's plain text beside a copied file is the file's name. `filePaths` came from the
        // text, so it was `["Quarterly report.pdf"]`, and Reveal in Finder was handed a relative
        // path that is nowhere. The path is the URL's.
        let h = Harness::new();
        h.clipboard
            .set_files(&["file:///Users/someone/Documents/Quarterly%20report.pdf"], "Quarterly report.pdf");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(clip.kind, ClipKind::File);
        assert_eq!(clip.meta["filePaths"], json!(["/Users/someone/Documents/Quarterly report.pdf"]));
        assert_eq!(clip.preview_text, "Quarterly report.pdf", "the row still shows the name");
    }

    #[test]
    fn a_copy_of_several_files_lists_every_one() {
        // A flavour is one pasteboard item's, and `dataForType:` reads the first, so a copy of
        // three files kept the first and named it by the text. Every item's URL is read now.
        let h = Harness::new();
        h.clipboard.set_files(
            &["file:///Users/someone/One.pdf", "file:///Users/someone/Two%20words.txt", "file:///tmp/three"],
            "One.pdf\nTwo words.txt\nthree",
        );

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(
            clip.meta["filePaths"],
            json!(["/Users/someone/One.pdf", "/Users/someone/Two words.txt", "/tmp/three"])
        );
        assert_eq!(clip.meta["fileCount"], 3);
    }

    #[test]
    fn a_copy_of_more_files_than_the_list_holds_lists_the_first_thousand_and_counts_them_all() {
        // A copy of 50,000 files was 50,000 reads on the capture thread and 50,000 paths in a
        // `meta` that goes to the webview with every list. The list stops at MAX_FILE_URLS; the
        // count is still the copy's.
        let h = Harness::new();
        let urls: Vec<String> = (0..1_500).map(|i| format!("file:///tmp/f{i}")).collect();
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        h.clipboard.set_files(&refs, "f0");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(clip.meta["fileCount"], 1_500);
        assert_eq!(clip.meta["filePaths"].as_array().unwrap().len(), crate::platform::MAX_FILE_URLS);
        assert_eq!(clip.meta["filePaths"][0], "/tmp/f0");
    }

    #[test]
    fn the_file_urls_read_stops_at_the_types_ceiling() {
        // The per-type ceiling bounded one item's URL and none of the rest, so many files read
        // past it. It bounds them all now.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(100));
        let urls: Vec<String> = (0..10).map(|i| format!("file:///tmp/a-file-named-{i:03}")).collect();
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        h.clipboard.set_files(&refs, "a-file-named-000");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        let listed: usize = clip.meta["filePaths"].as_array().unwrap().len();
        assert_eq!(listed, 100 / urls[0].len(), "read past the ceiling, or short of it");
        assert_eq!(clip.meta["fileCount"], 10);
    }

    #[test]
    fn the_file_urls_are_not_read_when_the_file_type_is_not_enabled() {
        // The item-by-item read is a data read like any other, so it waits for the gate: a type
        // the user did not enable is not touched, on any item.
        let h = Harness::new();
        h.set(KEY_ENABLED_TYPES, json!([UTI_TEXT]));
        h.clipboard.set_files(&["file:///Users/someone/One.pdf", "file:///tmp/two"], "One.pdf\ntwo");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(h.clipboard.read_call_count(), 1, "more than the text was read");
        assert_eq!(clip.kind, ClipKind::Text);
    }

    #[test]
    fn classification_runs_on_the_captured_text() {
        let h = Harness::new();
        h.clipboard.set_text("https://example.com/a");

        assert_eq!(h.capture().unwrap().clip().unwrap().kind, ClipKind::Url);
    }

    // ── the privacy ordering ─────────────────────────────────────────────

    #[test]
    fn a_concealed_copy_is_dropped_without_a_single_byte_being_read() {
        // The guarantee, end to end. `read_call_count` is the only assertion
        // that can prove it: a pipeline that read first and filtered afterwards
        // would pass every other test in this file.
        let h = Harness::new();
        h.clipboard.set_concealed("hunter2");

        let outcome = h.capture();

        assert!(outcome.is_none());
        assert_eq!(h.clipboard.read_call_count(), 0, "bytes were read");
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn a_denylisted_app_is_dropped_without_a_single_byte_being_read() {
        let h = Harness::new();
        h.set(KEY_IGNORED_APPS, json!(["com.apple.Safari"]));
        h.clipboard.set_text("secret work in progress");

        assert!(h.capture().is_none());
        assert_eq!(h.clipboard.read_call_count(), 0);
    }

    // ── "Take me back": the page a copy came from (`recall::source`) ─────

    const CHROME_URL: &str = crate::recall::source::UTI_CHROMIUM_SOURCE_URL;

    #[test]
    fn a_copy_from_chrome_keeps_its_page_without_credentials_or_fragment() {
        let h = Harness::new();
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"the words on the page".to_vec()),
            (CHROME_URL, b"https://me:pw@example.com/post?id=7&token=abc#comments".to_vec()),
        ]);
        let clip = h.capture().unwrap().clip().unwrap().clone();
        assert_eq!(clip.meta["sourceUrl"], "https://example.com/post?id=7");
        // The page is metadata, never a flavour: nothing pastes it.
        assert!(clip.flavors.iter().all(|f| f.uti != CHROME_URL));
        let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();
        assert_eq!(stored.meta["sourceUrl"], clip.meta["sourceUrl"]);
    }

    #[test]
    fn a_concealed_copy_carrying_a_page_is_dropped_without_reading_the_page() {
        let h = Harness::new();
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"hunter2".to_vec()),
            (crate::platform::CONCEALED_UTIS[0], Vec::new()),
            (CHROME_URL, b"https://bank.example.com/login".to_vec()),
        ]);
        assert!(h.capture().is_none());
        assert_eq!(h.clipboard.read_call_count(), 0, "bytes were read");
    }

    #[test]
    fn a_concealed_copy_an_exception_lets_through_keeps_no_page_and_reads_none() {
        // Firefox's private windows mark every copy concealed, and an exception lets those
        // copies in (§15.5.5). The copy is the user's choice to keep; the page it came from in a
        // private window is not.
        let h = Harness::new();
        h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["com.apple.Safari"]));
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"copied in private".to_vec()),
            (crate::platform::CONCEALED_UTIS[0], Vec::new()),
            (CHROME_URL, b"https://private.example.com/inbox".to_vec()),
        ]);
        h.clipboard.reset_read_count();
        let clip = h.capture().unwrap().clip().unwrap().clone();
        assert!(clip.meta.get("sourceUrl").is_none(), "a concealed copy kept its page");
        assert_eq!(h.clipboard.read_call_count(), 1, "only the text was read");
    }

    /// A Firefox private window marks every copy concealed, and the exception lets those copies
    /// in (§15.5.5). Dibs cannot tell such a copy from a password a manager marked, so it is
    /// kept on this Mac only — and what says so is this mark in `meta`, since the marker type
    /// itself is never stored (it is not an enabled flavour).
    fn copy_through_the_exception(h: &Harness, text: &str) -> Option<CaptureOutcome> {
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", text.as_bytes().to_vec()),
            (crate::platform::CONCEALED_UTIS[0], Vec::new()),
        ]);
        h.capture()
    }

    #[test]
    fn a_copy_an_exception_lets_in_is_marked_concealed() {
        let h = Harness::new();
        h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["com.apple.Safari"]));

        let clip = copy_through_the_exception(&h, "copied in private").unwrap().clip().unwrap().clone();

        assert_eq!(clip.meta[crate::capture::secrecy::META_MARKED_CONCEALED], json!(true));
        let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();
        assert!(crate::capture::secrecy::marked_concealed(&stored.meta), "the mark was not stored");
    }

    #[test]
    fn an_ordinary_copy_carries_no_concealed_mark() {
        // Absent, not `false`: every row captured before 0.5.0 has no such key, and an ordinary
        // copy must look exactly like them (no database format change in 0.5.0, spec §5.3a).
        let h = Harness::new();
        h.clipboard.set_text("an ordinary copy");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert!(clip.meta.get(crate::capture::secrecy::META_MARKED_CONCEALED).is_none(), "{}", clip.meta);
    }

    #[test]
    fn copying_a_kept_clip_again_through_an_exception_marks_it() {
        // The same text, copied first from an ordinary window and then from a private one: the
        // second copy is a bump of the first row, and that row now holds something an app marked
        // concealed. Missed, the bump returned the row unmarked and sync sent it.
        let h = Harness::new();
        h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["com.apple.Safari"]));
        h.clipboard.set_text("the same words");
        let first = h.capture().unwrap().clip().unwrap().clone();
        assert!(!crate::capture::secrecy::marked_concealed(&first.meta), "the premise: an ordinary copy");

        let second = copy_through_the_exception(&h, "the same words").unwrap();

        assert!(matches!(second, CaptureOutcome::Deduped { .. }), "{second:?}");
        assert_eq!(second.clip().unwrap().id, first.id);
        assert!(crate::capture::secrecy::marked_concealed(&second.clip().unwrap().meta), "the bump returned it unmarked");
        let stored = clips::get(&h.store, &first.id).unwrap().unwrap();
        assert!(crate::capture::secrecy::marked_concealed(&stored.meta), "the mark was not stored");
    }

    #[test]
    fn a_deleted_clip_brought_back_by_a_concealed_copy_is_marked() {
        // Step 7c: the same bytes as a clip in the delete window bring that clip back, same id —
        // and a private window's copy brings it back marked.
        let h = Harness::new();
        h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["com.apple.Safari"]));
        h.clipboard.set_text("marmalade");
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();

        let outcome = copy_through_the_exception(&h, "marmalade").expect("brought back");

        assert!(outcome.is_inserted(), "{outcome:?}");
        assert_eq!(outcome.clip().unwrap().id, id);
        assert!(crate::capture::secrecy::marked_concealed(&outcome.clip().unwrap().meta), "revived unmarked");
        let stored = clips::get(&h.store, &id).unwrap().unwrap();
        assert!(crate::capture::secrecy::marked_concealed(&stored.meta), "the mark was not stored");
    }

    #[test]
    fn a_copy_from_an_ignored_app_keeps_no_page_and_reads_none() {
        let h = Harness::new();
        h.set(KEY_IGNORED_APPS, json!(["com.apple.Safari"]));
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"words".to_vec()),
            (CHROME_URL, b"https://example.com/".to_vec()),
        ]);
        assert!(h.capture().is_none());
        assert_eq!(h.clipboard.read_call_count(), 0);
    }

    #[test]
    fn with_source_urls_off_the_page_is_neither_read_nor_kept() {
        let h = Harness::new();
        h.set(crate::recall::KEY_SOURCE_URLS, json!(false));
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"words".to_vec()),
            (CHROME_URL, b"https://example.com/".to_vec()),
        ]);
        h.clipboard.reset_read_count();
        let clip = h.capture().unwrap().clip().unwrap().clone();
        assert!(clip.meta.get("sourceUrl").is_none());
        assert_eq!(h.clipboard.read_call_count(), 1, "only the text was read");
    }

    #[test]
    fn an_electron_app_s_own_page_is_not_a_place_to_go_back_to() {
        let h = Harness::new();
        h.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"a note".to_vec()),
            (CHROME_URL, b"app://obsidian.md/index.html".to_vec()),
        ]);
        let clip = h.capture().unwrap().clip().unwrap().clone();
        assert!(clip.meta.get("sourceUrl").is_none());
    }

    /// A pasteboard on which a password manager copies at the moment the capture first
    /// reads it — the window between the type list and the bytes, which a wait on the store
    /// lock made 250 ms wide, made to happen every time.
    struct ConcealedMidRead {
        board: FakeClipboard,
        secret: &'static str,
        fired: std::sync::atomic::AtomicBool,
    }

    impl ConcealedMidRead {
        fn after(text: &str, secret: &'static str) -> Self {
            let board = FakeClipboard::new();
            board.set_text(text);
            Self { board, secret, fired: std::sync::atomic::AtomicBool::new(false) }
        }
    }

    impl Clipboard for ConcealedMidRead {
        fn change_count(&self) -> u64 {
            self.board.change_count()
        }
        fn types(&self) -> Vec<String> {
            self.board.types()
        }
        fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
            if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.board.set_concealed(self.secret);
            }
            self.board.read_at_most(uti, max_bytes)
        }
        fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> crate::platform::Result<()> {
            self.board.replace_contents(flavors)
        }
        fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> crate::platform::Result<Vec<u8>> {
            self.board.tiff_from_png(png, profile)
        }
    }

    #[test]
    fn a_password_copied_while_the_capture_reads_is_not_stored_under_the_earlier_copys_types() {
        // The review's race. The gate cleared plain text for an ordinary copy; before its bytes
        // were read a password manager copied, and the read returned the password, which was
        // stored and indexed — its `ConcealedType` was on a type list nobody read. The count
        // moved, so nothing is kept, and the next poll refuses the new state on its own types
        // without reading a byte of it.
        let h = Harness::new();
        let board = ConcealedMidRead::after("an ordinary copy", "hunter2");
        let seen = board.change_count();

        let outcome =
            capture_change(&board, &h.app, &h.store, &h.settings, h.dir.path(), seen, begin_capture()).unwrap();

        assert!(outcome.is_none(), "stored a copy that changed mid-read: {outcome:?}");
        assert_eq!(clips::count(&h.store).unwrap(), 0);

        board.board.reset_read_count();
        let next = capture_change(
            &board,
            &h.app,
            &h.store,
            &h.settings,
            h.dir.path(),
            board.change_count(),
            begin_capture(),
        )
        .unwrap();
        assert!(next.is_none(), "the next poll recorded the password: {next:?}");
        assert_eq!(board.board.read_call_count(), 0, "the concealed state's bytes were read");
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    /// A pasteboard whose first read stops for a while and says it has begun — a capture
    /// waiting on the store's lock, or a slow source app, held open for a paste to land in.
    struct SlowFirstRead {
        board: std::sync::Arc<FakeClipboard>,
        began: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }

    impl Clipboard for SlowFirstRead {
        fn change_count(&self) -> u64 {
            self.board.change_count()
        }
        fn types(&self) -> Vec<String> {
            self.board.types()
        }
        fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
            if let Some(began) = self.began.lock().unwrap().take() {
                began.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            self.board.read_at_most(uti, max_bytes)
        }
        fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> crate::platform::Result<()> {
            self.board.replace_contents(flavors)
        }
        fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> crate::platform::Result<Vec<u8>> {
            self.board.tiff_from_png(png, profile)
        }
    }

    /// Where stab-fix-capture's re-check and stab-fix-paste's write met. A paste of Dibs's
    /// landing between a capture's reads and its re-check moved the count, so the re-check
    /// dropped the user's copy — and the next poll skipped the paste as Dibs's own, so the
    /// copy was never recorded at all. Through the merged pipeline: the paste is asked for
    /// while the capture is reading; it waits for the re-check, the user's copy is stored, and
    /// the paste is still Dibs's to skip. Without the turn the capture takes, the copy is
    /// gone and the paste goes at once.
    #[test]
    fn a_paste_requested_mid_capture_waits_and_the_users_copy_is_kept() {
        let _marks = crate::self_write::serialise_tests();
        let h = Harness::new();
        let board = std::sync::Arc::new(FakeClipboard::new());
        board.set_text("the user's copy");
        let (began, has_begun) = std::sync::mpsc::channel();
        let slow = SlowFirstRead { board: board.clone(), began: std::sync::Mutex::new(Some(began)) };

        let (outcome, waited) = std::thread::scope(|scope| {
            let capture = scope.spawn(|| capture_once(&slow, &h.app, &h.store, &h.settings, h.dir.path()));
            has_begun.recv().unwrap();
            let asked = std::time::Instant::now();
            let paste = [("public.utf8-plain-text".to_owned(), b"Dibs's paste".to_vec())];
            crate::self_write::write(
                &h.store,
                board.as_ref(),
                &paste,
                crate::self_write::WriteProvenance::default(),
            ).unwrap();
            (capture.join().unwrap(), asked.elapsed())
        });

        let clip = outcome.unwrap().and_then(|o| o.clip().cloned()).expect("the user's copy was dropped");
        assert_eq!(clip.preview_text, "the user's copy");
        assert!(waited >= std::time::Duration::from_millis(100), "the paste did not wait: {waited:?}");
        assert_eq!(
            crate::self_write::capture_decision(
                board.as_ref(),
                board.change_count(),
                &board.types(),
            ),
            crate::self_write::OwnWriteDecision::Refuse,
            "Dibs's paste was left for the next poll to record as a copy"
        );
    }

    /// The capture's turn was held while it waited on the history: `pinned_bytes` before its
    /// reads. A backfill step, the drain or a Clear chunk holding the connection kept Dibs's
    /// paste — on the main thread — waiting up to half a second, and past that the paste went
    /// ahead and the re-check dropped the user's copy. The turn spans the pasteboard reads alone.
    #[test]
    fn a_paste_never_waits_on_the_history_behind_a_capture_and_the_copy_is_kept() {
        let _marks = crate::self_write::serialise_tests();
        let h = Harness::new();
        let board = std::sync::Arc::new(FakeClipboard::new());
        board.set_text("the user's copy");

        let (outcome, waited) = std::thread::scope(|scope| {
            // A backfill step's hold on the connection, longer than a paste waits for a capture.
            // It runs on its own worker as production does; holding it on this thread while calling
            // `write` would itself violate decision 8 and trip the debug assertion rather than test
            // the capture thread's ordering.
            let (held, is_held) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let store = &h.store;
            let holder = scope.spawn(move || {
                let busy = store.conn();
                held.send(()).unwrap();
                released.recv().unwrap();
                drop(busy);
            });
            is_held.recv().unwrap();
            let capture = scope.spawn(|| capture_once(board.as_ref(), &h.app, &h.store, &h.settings, h.dir.path()));
            std::thread::sleep(std::time::Duration::from_millis(100));
            let asked = std::time::Instant::now();
            let paste = [("public.utf8-plain-text".to_owned(), b"Dibs's paste".to_vec())];
            crate::self_write::write(
                &h.store,
                board.as_ref(),
                &paste,
                crate::self_write::WriteProvenance::default(),
            ).unwrap();
            let waited = asked.elapsed();
            std::thread::sleep(std::time::Duration::from_millis(600));
            release.send(()).unwrap();
            holder.join().unwrap();
            (capture.join().unwrap(), waited)
        });

        assert!(waited < std::time::Duration::from_millis(250), "the paste waited on the history: {waited:?}");
        let clip = outcome.unwrap().and_then(|o| o.clip().cloned()).expect("the user's copy was dropped");
        assert_eq!(clip.preview_text, "the user's copy");
    }

    /// The one question the reads need the history for — whether to read a type past the ceiling
    /// — is asked with the turn given back, and the copy is still deduped against the clip that
    /// holds that type when nothing moved meanwhile.
    #[test]
    fn the_question_a_read_past_the_ceiling_asks_the_history_holds_no_paste_back() {
        let _marks = crate::self_write::serialise_tests();
        let h = Harness::new();
        let copy = [("public.png", vec![7u8; 2_000]), (UTI_TEXT, b"x".to_vec())];
        h.clipboard.set_contents(&copy);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        h.set(MAX_FLAVOR, json!(1_000));
        h.clipboard.set_contents(&copy);
        // A write to a clipboard of its own: it waits for a capture's turn as any paste does, and
        // moves nothing the capture reads.
        let elsewhere = FakeClipboard::new();

        let (outcome, waited) = std::thread::scope(|scope| {
            let (held, is_held) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let store = &h.store;
            let holder = scope.spawn(move || {
                let busy = store.conn();
                held.send(()).unwrap();
                released.recv().unwrap();
                drop(busy);
            });
            is_held.recv().unwrap();
            let capture = scope.spawn(|| h.capture());
            std::thread::sleep(std::time::Duration::from_millis(100));
            let asked = std::time::Instant::now();
            crate::self_write::write(
                &h.store,
                &elsewhere,
                &[(UTI_TEXT.to_owned(), b"a paste".to_vec())],
                crate::self_write::WriteProvenance::default(),
            ).unwrap();
            let waited = asked.elapsed();
            release.send(()).unwrap();
            holder.join().unwrap();
            (capture.join().unwrap(), waited)
        });

        assert!(waited < std::time::Duration::from_millis(250), "the turn was held while asking the history: {waited:?}");
        deduped_into(outcome, &id);
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn a_copy_made_between_the_poll_and_its_capture_is_recorded_once_by_the_next_poll() {
        // Why the capture compares against the count the poll saw rather than one it reads
        // itself: a count read at the start would capture the later copy now, and the next poll
        // — which saw a count it had not processed — would capture it again, a copy count of 2
        // for one copy.
        let h = Harness::new();
        h.clipboard.set_text("the copy the poll saw");
        let seen = h.clipboard.change_count();
        h.clipboard.set_text("the copy after it");

        let stale =
            capture_change(&h.clipboard, &h.app, &h.store, &h.settings, h.dir.path(), seen, begin_capture())
                .unwrap();
        let next = capture_change(
            &h.clipboard,
            &h.app,
            &h.store,
            &h.settings,
            h.dir.path(),
            h.clipboard.change_count(),
            begin_capture(),
        )
        .unwrap();

        assert!(stale.is_none(), "captured a state the poll had not seen: {stale:?}");
        let clip = next.expect("the next poll records it").clip().unwrap().clone();
        assert_eq!(clip.preview_text, "the copy after it");
        assert_eq!(clip.copy_count, 1);
    }

    #[test]
    fn only_the_enabled_flavors_are_read() {
        // Not just "the disabled flavor is absent from the clip" — it must never
        // have been read. A disabled type is a type the user asked us not to
        // touch.
        let h = Harness::new();
        h.set(KEY_ENABLED_TYPES, json!([UTI_TEXT]));
        h.clipboard.set_contents(&[
            (UTI_TEXT, b"plain".to_vec()),
            ("public.rtf", b"{\\rtf1 rich}".to_vec()),
        ]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(h.clipboard.read_call_count(), 1);
        assert_eq!(clip.flavors.len(), 1);
        assert_eq!(clip.flavors[0].uti, UTI_TEXT);
    }

    #[test]
    fn every_enabled_flavor_present_is_stored() {
        // Flavors as a list is the load-bearing decision behind RTF and HTML
        // round-tripping with formatting intact (spec §5.1).
        let h = Harness::new();
        h.clipboard.set_contents(&[
            ("public.rtf", b"{\\rtf1 rich}".to_vec()),
            ("public.html", b"<p>rich</p>".to_vec()),
            (UTI_TEXT, b"rich".to_vec()),
        ]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        let mut utis: Vec<&str> = clip.flavors.iter().map(|f| f.uti.as_str()).collect();
        utis.sort_unstable();
        assert_eq!(utis, ["public.html", "public.rtf", UTI_TEXT]);
    }

    // ── dedupe ───────────────────────────────────────────────────────────

    #[test]
    fn copying_the_same_text_twice_bumps_the_count_instead_of_inserting() {
        let h = Harness::new();
        h.clipboard.set_text("the same thing");
        let first = h.capture().unwrap();

        h.clipboard.set_text("the same thing");
        let second = h.capture().unwrap();

        assert!(first.is_inserted());
        assert!(matches!(second, CaptureOutcome::Deduped { .. }));
        assert_eq!(second.clip().unwrap().copy_count, 2);
        assert_eq!(second.clip().unwrap().id, first.clip().unwrap().id);
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn a_recopy_in_another_app_names_that_app() {
        // Copied in Safari, copied again in Notes: the row says Notes. Before, the source was
        // written by the first copy only, so it said Safari for ever.
        let h = Harness::new();
        h.clipboard.set_text("hello");
        let first = h.capture().unwrap();

        h.app.set_frontmost("com.apple.Notes", "Notes");
        h.clipboard.set_text("hello");
        let second = h.capture().unwrap();

        assert!(matches!(second, CaptureOutcome::Deduped { .. }));
        let clip = second.clip().unwrap();
        assert_eq!(clip.id, first.clip().unwrap().id);
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.apple.Notes"));
        assert_eq!(clip.source.app_name.as_deref(), Some("Notes"));
        assert_eq!(clips::get(&h.store, &clip.id).unwrap().unwrap().source, clip.source);
    }

    /// What sync's own gate says of `clip` as it is stored: the change a capture is told to sync as
    /// (`sync::service::captured`, which reads the row), through `sync::local::admit` itself, with
    /// this Harness's `sync.excludeApps`. Not a predicate of our own beside the gate: one that asked
    /// only `Policy::excludes_app` stayed green while a re-copy published a password manager's clip,
    /// which the gate refuses for a reason that predicate does not know (review C1).
    fn sync_admits(h: &Harness, clip: &Clip) -> std::result::Result<(), crate::sync::local::Refusal> {
        let exclude = h.settings.get_string_list(crate::sync::service::EXCLUDE_APPS_KEY).unwrap_or_default();
        let policy = crate::sync::local::Policy { exclude_apps: exclude.into_iter().collect(), ..Default::default() };
        let change = crate::sync::service::captured(&h.store, clip).expect("the clip is stored");
        crate::sync::local::admit(&change, &policy, &|_| false)
    }

    fn sync_refuses(h: &Harness, clip: &Clip) -> bool {
        sync_admits(h, clip).is_err()
    }

    /// Whether sync refuses `clip` as a password manager's copy (review MN-5): `UncertainSecret(_)`
    /// would take a private window's mark for it too.
    fn refused_as_a_password_managers(h: &Harness, clip: &Clip) -> bool {
        matches!(
            sync_admits(h, clip),
            Err(crate::sync::local::Refusal::UncertainSecret(crate::capture::secrecy::Uncertain::PasswordManager { .. }))
        )
    }

    #[test]
    fn a_password_managers_clip_recopied_in_notes_stays_out_of_sync() {
        // Review C1. Sync refuses a clip by its stored source for two reasons, an app in
        // `sync.excludeApps` and a password manager (`capture::secrecy`), and a re-copy that kept
        // the source only for the first moved a password manager's clip to Notes, which sync then
        // admitted: the password, published to the Nest. An upgrader's 0.4-era copy from a
        // password manager is the real case — recorded before "Never capture from password
        // managers" existed, so here with it off, and then back on, as it is by default.
        for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
            let h = Harness::new();
            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false));
            h.app.set_frontmost(manager.bundle_id, manager.name);
            h.clipboard.set_text("correct horse battery staple");
            let first = h.capture().unwrap();
            assert!(first.is_inserted(), "{}: the premise, a recorded copy", manager.name);
            assert!(
                refused_as_a_password_managers(&h, first.clip().unwrap()),
                "{}: the premise, sync refuses the first copy",
                manager.name
            );

            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(true));
            h.app.set_frontmost("com.apple.Notes", "Notes");
            h.clipboard.set_text("correct horse battery staple");
            let second = h.capture().unwrap();

            assert!(matches!(second, CaptureOutcome::Deduped { .. }), "{}", manager.name);
            let clip = second.clip().unwrap();
            assert!(
                refused_as_a_password_managers(&h, clip),
                "{}: sync admits the re-copy — the password would be published",
                manager.name
            );
            assert_eq!(clip.source.bundle_id.as_deref(), Some(manager.bundle_id), "{}: the source moved", manager.name);
            // The other readers of the stored source refuse it with it: Ask (`clip_is_uncertain`).
            assert!(crate::capture::secrecy::clip_is_uncertain(clip), "{}: Ask may read it now", manager.name);
        }
    }

    #[test]
    fn a_clip_first_copied_in_an_app_kept_out_of_sync_stays_on_this_mac_when_recopied_elsewhere() {
        // The publish path `capture::provenance` exists for: sync refuses a clip by its stored
        // source, so a vault clip that took Safari's name on a re-copy would be published.
        let h = Harness::new();
        h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!(["com.work.vault"]));
        h.app.set_frontmost("com.work.vault", "Vault");
        h.clipboard.set_text("the vault's line");
        h.capture().unwrap();

        h.app.set_frontmost("com.apple.Safari", "Safari");
        h.clipboard.set_text("the vault's line");
        let second = h.capture().unwrap();

        let clip = second.clip().unwrap();
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.work.vault"));
        assert!(sync_refuses(&h, clip), "the clip must stay out of sync");
    }

    #[test]
    fn a_recopy_from_an_excluded_app_names_it_and_sync_refuses_its_copies_from_then_on() {
        // Review focus 5: the safe direction is taken. The row names the kept-out app, and sync
        // refuses the clip's copies from now on; the earlier copy stays where it went. Its copies,
        // not everything about it (review M4): a pin of it is still told to the other Macs, which
        // have the earlier copy — `sync::local::admit` admits it for a clip the Nest knows.
        let h = Harness::new();
        h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!(["com.work.vault"]));
        h.clipboard.set_text("a shared line");
        let first = h.capture().unwrap();
        assert!(!sync_refuses(&h, first.clip().unwrap()));

        h.app.set_frontmost("com.work.vault", "Vault");
        h.clipboard.set_text("a shared line");
        let second = h.capture().unwrap();

        let clip = second.clip().unwrap();
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.work.vault"));
        assert!(sync_refuses(&h, clip));
        assert!(clips::set_pinned(&h.store, &clip.id, true).unwrap());
        let pinned = crate::sync::service::pinned(&clips::get(&h.store, &clip.id).unwrap().unwrap());
        let policy = crate::sync::local::Policy { exclude_apps: ["com.work.vault".to_owned()].into(), ..Default::default() };
        assert!(crate::sync::local::admit(&pinned, &policy, &|_| true).is_ok(), "a pin of a clip the Nest has is told");
    }

    #[test]
    fn a_generated_result_that_revives_a_deleted_row_gets_this_productions_ancestry() {
        let h = Harness::new();
        h.app.set_frontmost("com.apple.Safari", "Safari");
        h.clipboard.set_text("same output");
        let old_id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &old_id).unwrap();

        h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!(["com.work.vault"]));
        h.app.set_frontmost("com.work.vault", "Vault");
        h.clipboard.set_text("source text");
        let source_id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::mark_concealed(&h.store, &source_id).unwrap();
        h.app.set_frontmost("com.apple.Notes", "Notes");

        let recorded = crate::self_write::record_new_clip(
            &h.store,
            &h.app,
            &h.settings,
            h.dir.path(),
            &[(UTI_TEXT.to_owned(), b"same output".to_vec())],
            crate::self_write::WriteProvenance::from_clips(std::slice::from_ref(&source_id)),
        )
        .unwrap();
        let crate::self_write::NewClipRecord::Kept(recorded) = recorded else {
            panic!("the generated result did not revive the row: {recorded:?}")
        };
        let CaptureOutcome::Inserted { clip, .. } = *recorded else {
            panic!("the generated result did not revive the row")
        };

        assert_eq!(clip.id, old_id);
        assert_eq!(clip.meta[crate::sync::derived::META_DERIVED_FROM], json!([source_id]));
        assert_eq!(clip.meta[crate::sync::derived::META_DERIVED_APPS], json!(["com.work.vault"]));
        assert_eq!(clip.meta[crate::sync::derived::META_KEPT_HERE], json!(true));
        assert_eq!(clip.meta[crate::sync::derived::META_DERIVED_UNCERTAIN], json!(true));
        assert_eq!(clips::get(&h.store, &old_id).unwrap().unwrap().meta, clip.meta);
    }

    #[test]
    fn a_deleted_clip_copied_again_in_another_app_comes_back_naming_it() {
        // Review M1. A copy of a clip in the delete window brings that clip back, "bumped exactly
        // as a dedupe bumps a live one" (`trash::revive`) — and a dedupe names the app the copy
        // was made in. The revival did not: copied in Safari, deleted, copied again in Notes, and
        // the row came back saying Safari.
        let h = Harness::new();
        h.clipboard.set_text("hello again");
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();

        h.app.set_frontmost("com.apple.Notes", "Notes");
        h.clipboard.set_text("hello again");
        let back = h.capture().unwrap();

        assert!(back.is_inserted(), "a revival is an insert to every observer");
        let clip = back.clip().unwrap();
        assert_eq!(clip.id, id, "the same row came back");
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.apple.Notes"));
        assert_eq!(clip.source.app_name.as_deref(), Some("Notes"));
        assert_eq!(clips::get(&h.store, &id).unwrap().unwrap().source, clip.source, "read back, not just returned");
    }

    #[test]
    fn a_deleted_password_managers_clip_copied_again_in_notes_stays_out_of_sync() {
        // M1's revival takes the re-copy's decision with it, kept-here half and all (review C1): a
        // revival is told to sync as a capture is (`sync::service::captured`).
        let h = Harness::new();
        h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false));
        h.app.set_frontmost("com.1password.1password", "1Password");
        h.clipboard.set_text("correct horse battery staple");
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();

        h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(true));
        h.app.set_frontmost("com.apple.Notes", "Notes");
        h.clipboard.set_text("correct horse battery staple");
        let back = h.capture().unwrap();

        let clip = back.clip().unwrap();
        assert_eq!(clip.id, id, "the same row came back");
        assert!(
            refused_as_a_password_managers(&h, clip),
            "sync admits the revived password"
        );
        assert_eq!(clip.source.bundle_id.as_deref(), Some("com.1password.1password"));
    }

    /// What review CR-1 asks of a password manager's clip after a copy in Terminal, an app kept out
    /// of sync: the row, read back, still names the password manager; Ask still may not read it
    /// (`secrecy::clip_is_uncertain`); and sync refuses it as a password manager's — and still
    /// does once Terminal leaves `sync.excludeApps`, the list the user edits.
    fn still_the_password_managers(h: &Harness, id: &str, manager: &crate::capture::secrecy::PasswordManager) {
        use crate::capture::secrecy::Uncertain;
        use crate::sync::local::Refusal;
        let stored = clips::get(&h.store, id).unwrap().unwrap();
        assert_eq!(stored.source.bundle_id.as_deref(), Some(manager.bundle_id), "{}: the source moved", manager.name);
        assert!(crate::capture::secrecy::clip_is_uncertain(&stored), "{}: Ask may read it now", manager.name);
        let as_a_password_managers = |h: &Harness| -> std::result::Result<(), String> {
            match sync_admits(h, &stored) {
                Err(Refusal::UncertainSecret(Uncertain::PasswordManager { .. })) => Ok(()),
                other => Err(format!("{}: {other:?}", manager.name)),
            }
        };
        as_a_password_managers(h).unwrap_or_else(|e| panic!("sync refuses it, but not as a password manager's: {e}"));
        h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!([]));
        as_a_password_managers(h).unwrap_or_else(|e| panic!("Terminal left the list, and sync admits the password: {e}"));
    }

    #[test]
    fn a_password_managers_clip_recopied_in_an_app_kept_out_of_sync_keeps_the_password_manager() {
        // Review CR-1. Terminal is kept out of sync, as a password manager is kept here, but only
        // the password manager keeps the clip from Ask, and only the list is the user's to edit. A
        // re-copy in Terminal took Terminal's name: Ask read the password at once, and sync
        // published it once Terminal left the list.
        for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
            let h = Harness::new();
            h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!(["com.apple.Terminal"]));
            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false));
            h.app.set_frontmost(manager.bundle_id, manager.name);
            h.clipboard.set_text("correct horse battery staple");
            let id = h.capture().unwrap().clip().unwrap().id.clone();

            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(true));
            h.app.set_frontmost("com.apple.Terminal", "Terminal");
            h.clipboard.set_text("correct horse battery staple");
            let second = h.capture().unwrap();

            assert!(matches!(second, CaptureOutcome::Deduped { .. }), "{}: {second:?}", manager.name);
            assert_eq!(second.clip().unwrap().id, id, "{}", manager.name);
            still_the_password_managers(&h, &id, manager);
        }
    }

    #[test]
    fn a_deleted_password_managers_clip_copied_again_in_an_app_kept_out_of_sync_keeps_the_password_manager() {
        // CR-1 on the revival: step 7c asks `provenance::recopied_source` as the dedupe does.
        for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
            let h = Harness::new();
            h.set(crate::sync::service::EXCLUDE_APPS_KEY, json!(["com.apple.Terminal"]));
            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(false));
            h.app.set_frontmost(manager.bundle_id, manager.name);
            h.clipboard.set_text("correct horse battery staple");
            let id = h.capture().unwrap().clip().unwrap().id.clone();
            clips::delete(&h.store, &id).unwrap();

            h.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(true));
            h.app.set_frontmost("com.apple.Terminal", "Terminal");
            h.clipboard.set_text("correct horse battery staple");
            let back = h.capture().unwrap();

            assert!(back.is_inserted(), "{}: a revival is an insert to every observer: {back:?}", manager.name);
            assert_eq!(back.clip().unwrap().id, id, "{}: the same row came back", manager.name);
            still_the_password_managers(&h, &id, manager);
        }
    }

    #[test]
    fn a_private_windows_clip_copied_again_in_notes_stays_kept_here() {
        // Review MN-3. Not every reason a clip stays here is its app: a copy a concealed-type
        // exception let in carries the mark in `meta`, and a re-copy or a revival rewrites only
        // the source. Were either to rewrite `meta` too, a private window's line copied again in
        // Notes would reach the Nest and the AI providers, and nothing else here would fail.
        use crate::capture::secrecy::Uncertain;
        use crate::sync::local::Refusal;
        let h = Harness::new();
        h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["org.mozilla.firefox"]));
        h.app.set_frontmost("org.mozilla.firefox", "Firefox");
        let id = copy_through_the_exception(&h, "copied in private").unwrap().clip().unwrap().id.clone();
        let kept_here = |h: &Harness, why: &str| {
            let stored = clips::get(&h.store, &id).unwrap().unwrap();
            assert_eq!(stored.source.bundle_id.as_deref(), Some("com.apple.Notes"), "{why}: the premise, Notes is named");
            assert!(crate::capture::secrecy::clip_is_uncertain(&stored), "{why}: Ask may read it now");
            let admitted = sync_admits(h, &stored);
            assert!(matches!(admitted, Err(Refusal::UncertainSecret(Uncertain::MarkedConcealed))), "{why}: {admitted:?}");
        };

        h.app.set_frontmost("com.apple.Notes", "Notes");
        h.clipboard.set_text("copied in private");
        let again = h.capture().unwrap();
        assert!(matches!(again, CaptureOutcome::Deduped { .. }), "{again:?}");
        kept_here(&h, "re-copied");

        clips::delete(&h.store, &id).unwrap();
        h.clipboard.set_text("copied in private");
        let back = h.capture().unwrap();
        assert!(back.is_inserted(), "{back:?}");
        assert_eq!(back.clip().unwrap().id, id);
        kept_here(&h, "revived");
    }

    #[test]
    fn a_dedupe_and_an_insert_map_to_different_events() {
        // `clip:added` prepends a row; `clip:updated` re-sorts one already on
        // screen. Emitting the wrong one shows the same clip twice.
        let h = Harness::new();
        h.clipboard.set_text("x");
        let inserted = h.capture().unwrap();
        h.clipboard.set_text("x");
        let deduped = h.capture().unwrap();

        assert_eq!(inserted.event_name(), "clip:added");
        assert_eq!(deduped.event_name(), "clip:updated");
    }

    #[test]
    fn different_text_inserts_a_second_clip() {
        let h = Harness::new();
        h.clipboard.set_text("first");
        h.capture().unwrap();
        h.clipboard.set_text("second");

        assert!(h.capture().unwrap().is_inserted());
        assert_eq!(clips::count(&h.store).unwrap(), 2);
    }

    #[test]
    fn the_same_text_from_two_apps_with_different_rich_flavors_still_dedupes() {
        // Why the primary flavor is plain text: the same sentence out of Safari
        // and out of Word has two different rich payloads and one identical
        // plain-text rendition. Hashing the rich bytes would put an apparent
        // duplicate in the list every time.
        let h = Harness::new();
        h.clipboard.set_contents(&[
            ("public.html", b"<p>quoted</p>".to_vec()),
            (UTI_TEXT, b"quoted".to_vec()),
        ]);
        h.capture().unwrap();

        h.app.set_frontmost("com.microsoft.Word", "Word");
        h.clipboard.set_contents(&[
            ("public.rtf", b"{\\rtf1 quoted}".to_vec()),
            (UTI_TEXT, b"quoted".to_vec()),
        ]);
        let second = h.capture().unwrap();

        assert!(matches!(second, CaptureOutcome::Deduped { .. }));
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn two_images_with_no_text_dedupe_on_the_image_bytes() {
        // With no plain text the preference list falls through to the image
        // flavor, so identical screenshots still collapse.
        let h = Harness::new();
        h.clipboard
            .set_contents(&[("public.png", png_bytes(4, 4))]);
        h.capture().unwrap();
        h.clipboard
            .set_contents(&[("public.png", png_bytes(4, 4))]);

        let second = h.capture().unwrap();

        assert!(matches!(second, CaptureOutcome::Deduped { .. }));
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn two_different_images_with_the_same_caption_are_two_clips() {
        // The review's case. Plain text leads the dedupe preference, so a picture was identified
        // by whatever text came with it: two screenshots carrying one file name were one clip,
        // and the second copy only bumped the first — the picture the user had just copied was
        // nowhere in the history.
        let h = Harness::new();
        h.clipboard.set_contents(&[("public.png", png_bytes(4, 4)), (UTI_TEXT, b"x".to_vec())]);
        let first = h.capture().unwrap();
        h.clipboard.set_contents(&[("public.png", png_bytes(8, 8)), (UTI_TEXT, b"x".to_vec())]);

        let second = h.capture().unwrap();

        assert!(second.is_inserted(), "the second picture was {second:?}");
        assert_ne!(second.clip().unwrap().id, first.clip().unwrap().id);
        assert_eq!(clips::count(&h.store).unwrap(), 2);
    }

    #[test]
    fn an_image_whose_caption_matches_a_text_clip_is_stored_rather_than_bumping_the_text() {
        // `find_by_hash` asks no kind, so an image whose caption was a text clip's words found
        // that text clip, bumped it, and was never stored. Both directions, since the text clip
        // copied again afterwards must bump itself and not the picture.
        let h = Harness::new();
        h.clipboard.set_text("x");
        let text = h.capture().unwrap().clip().unwrap().id.clone();
        h.clipboard.set_contents(&[("public.png", png_bytes(4, 4)), (UTI_TEXT, b"x".to_vec())]);

        let image = h.capture().unwrap();
        h.clipboard.set_text("x");
        let again = h.capture().unwrap();

        assert!(image.is_inserted(), "the picture was {image:?}");
        assert_eq!(image.clip().unwrap().kind, ClipKind::Image);
        assert_eq!(again.clip().unwrap().id, text);
        assert_eq!(again.clip().unwrap().copy_count, 2);
        assert_eq!(clips::count(&h.store).unwrap(), 2);
    }

    /// Renaming this tag would give every image clip a new identity — `clips.hash` — and split it from
    /// its boards (`board_clips.clip_hash`), so it is frozen as the bytes 0.5.0 hashed.
    #[test]
    fn an_image_clip_keeps_the_identity_0_5_0_gave_it() {
        assert_eq!(hash_with_image(b"caption", b"image"), "1ec874b366aa0dc95ad29e360faa2fb2e7f1701e4e71a1879dfb5d7511bde8db");
    }

    /// A captioned image as a build before the picture joined the identity stored it: under
    /// its caption's hash.
    fn captioned_image_from_before(h: &Harness, png: &[u8], caption: &str) -> String {
        let id = clips::new_id();
        clips::insert(
            &h.store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: sha256_hex(caption.as_bytes()),
                preview_text: caption.into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: json!({}),
                flavors: vec![
                    NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(png.to_vec()) },
                    NewFlavor { uti: UTI_TEXT.into(), bytes: FlavorBytes::Inline(caption.as_bytes().to_vec()) },
                ],
                copied_at: "2026-10-01T10:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn a_hidden_captioned_image_from_before_the_identity_changed_is_bumped_and_stays_hidden() {
        // The re-check's privacy case. The old row is under its caption's hash, so the lookup by
        // the new one missed, and the copy became a new row — unhidden, unpinned, its thumbnail
        // and caption on screen — beside the hidden one.
        let h = Harness::new();
        let png = png_bytes(4, 4);
        let id = captioned_image_from_before(&h, &png, "x");
        clips::set_label(&h.store, &id, Some("passport scan")).unwrap();
        clips::set_secret(&h.store, &id, true).unwrap();
        let copy = [("public.png", png), (UTI_TEXT, b"x".to_vec())];

        h.clipboard.set_contents(&copy);
        let clip = deduped_into(h.capture(), &id);

        assert!(clips::is_secret(&clip), "the re-copy unhid it");
        assert!(clip.pinned);
        assert_eq!(clip.copy_count, 2);
        assert_eq!(clips::count(&h.store).unwrap(), 1);
        // Re-keyed: the next copy is an ordinary dedupe.
        h.clipboard.set_contents(&copy);
        assert_eq!(deduped_into(h.capture(), &id).copy_count, 3);
    }

    #[test]
    fn a_deleted_captioned_image_from_before_the_identity_changed_comes_back_by_its_name() {
        // The delete window's half: revived by the key it now has, with its name, rather than a
        // stranger beside it.
        let h = Harness::new();
        let png = png_bytes(4, 4);
        let id = captioned_image_from_before(&h, &png, "x");
        clips::set_label(&h.store, &id, Some("the diagram")).unwrap();
        clips::delete(&h.store, &id).unwrap();

        h.clipboard.set_contents(&[("public.png", png), (UTI_TEXT, b"x".to_vec())]);
        let outcome = h.capture().expect("the copy was recorded");

        assert!(outcome.is_inserted());
        assert_eq!(outcome.clip().unwrap().id, id, "a new row instead of the deleted clip");
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn an_old_captioned_image_is_adopted_only_by_the_same_picture() {
        // The caption's hash is also every text clip's with those words, and another picture's
        // of the same size: the bytes decide.
        let h = Harness::new();
        let id = captioned_image_from_before(&h, &png_bytes(4, 4), "x");

        h.clipboard.set_contents(&[("public.png", png_bytes(5, 5)), (UTI_TEXT, b"x".to_vec())]);
        let other = h.capture().unwrap();

        assert!(other.is_inserted(), "another picture was taken for the old one: {other:?}");
        assert_ne!(other.clip().unwrap().id, id);
        assert_eq!(clips::get(&h.store, &id).unwrap().unwrap().copy_count, 1);
    }

    #[test]
    fn a_captioned_image_now_over_the_type_ceiling_is_deduped_against_the_clip_that_holds_it() {
        // Kept with its picture, then the ceiling was lowered under it. Read only as far as the
        // ceiling allows, the copy was its caption, and became a second, text-only row.
        let h = Harness::new();
        let copy = [("public.png", vec![7u8; 2_000]), (UTI_TEXT, b"x".to_vec())];
        h.clipboard.set_contents(&copy);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        h.set(MAX_FLAVOR, json!(1_000));

        h.clipboard.set_contents(&copy);
        deduped_into(h.capture(), &id);

        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn the_same_captioned_image_copied_again_is_still_one_clip() {
        // The control: the image joined the identity, it did not make every copy new.
        let h = Harness::new();
        let copy = [("public.png", png_bytes(4, 4)), (UTI_TEXT, b"x".to_vec())];
        h.clipboard.set_contents(&copy);
        h.capture().unwrap();
        h.clipboard.set_contents(&copy);

        let second = h.capture().unwrap();

        assert!(matches!(second, CaptureOutcome::Deduped { .. }), "{second:?}");
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    // ── step 7 runs after the read, and persists nothing ─────────────────

    #[test]
    fn text_matching_an_ignored_pattern_is_read_but_never_stored() {
        // Step 7 necessarily sees the bytes — that is why it is step 7 and not
        // part of the gate. What it must guarantee is that nothing reaches the
        // database.
        let h = Harness::new();
        h.set(KEY_IGNORED_REGEXPS, json!([r"^ghp_[A-Za-z0-9]+$"]));
        h.clipboard.set_text("ghp_abcdefghijklmnop");

        assert!(h.capture().is_none());
        assert_eq!(clips::count(&h.store).unwrap(), 0);
        assert!(h.clipboard.read_call_count() > 0, "step 7 needs the text");
    }

    #[test]
    fn an_image_is_not_filtered_by_a_pattern_that_matches_its_description() {
        // The regexps match the clip's *text*, not the synthesized preview. A
        // pattern like /png/ must not silently drop every screenshot.
        let h = Harness::new();
        h.set(KEY_IGNORED_REGEXPS, json!(["PNG"]));
        h.clipboard
            .set_contents(&[("public.png", png_bytes(2, 2))]);

        assert!(h.capture().is_some());
    }

    // ── blobs ────────────────────────────────────────────────────────────

    #[test]
    fn a_blob_at_the_inline_limit_goes_to_disk_and_a_smaller_one_stays_inline() {
        let h = Harness::new();
        let big = vec![7u8; INLINE_BLOB_MAX_BYTES as usize];
        h.clipboard
            .set_contents(&[("public.png", big.clone()), (UTI_TEXT, b"tiny".to_vec())]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        let png = clip.flavors.iter().find(|f| f.uti == "public.png").unwrap();
        let text = clip.flavors.iter().find(|f| f.uti == UTI_TEXT).unwrap();
        assert!(!png.inline, "a blob at the limit belongs on disk");
        assert_eq!(png.byte_size, INLINE_BLOB_MAX_BYTES);
        assert!(text.inline);

        // And the bytes really are there, byte-for-byte.
        let dir = clips::blob_dir_for(h.dir.path(), &clip.id);
        let written: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(written.len(), 1);
        assert_eq!(std::fs::read(written[0].path()).unwrap(), big);
    }

    /// A blob is a copied screenshot or a large paste, as a file of its own — the
    /// most readable thing in the directory. Measured on the user's disk before
    /// this: `blobs/` 0755 and the files inside it 0644.
    #[cfg(unix)]
    #[test]
    fn a_blob_and_both_directories_above_it_are_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let h = Harness::new();
        crate::private_files::assert_the_default_would_be_loose(h.dir.path());
        h.clipboard
            .set_contents(&[("public.png", vec![7u8; INLINE_BLOB_MAX_BYTES as usize])]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        let dir = clips::blob_dir_for(h.dir.path(), &clip.id);
        let file = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
        assert_eq!(mode(&clips::blob_root(h.dir.path())), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&file), 0o600);
    }

    #[test]
    fn a_blob_filename_cannot_escape_its_directory() {
        // UTIs come from whatever app owns the pasteboard, so they are not
        // trusted input for a path.
        assert_eq!(sanitize("../../etc/passwd"), "------etc-passwd");
        assert_eq!(sanitize("public.utf8-plain-text"), "public-utf8-plain-text");
    }

    #[test]
    fn a_deleted_captured_clips_blob_is_erased_when_its_window_ends() {
        // The pipeline and the store have to agree on where blobs live, or
        // eviction cannot clean them up. This is that contract, tested across
        // both modules.
        //
        // It used to be `deleting_a_captured_clip_removes_its_blob_from_disk`,
        // and DIBS-M55 falsified that sentence on purpose: a delete now holds the
        // clip for the user's window, so the erasure that has to find the
        // pipeline's blobs is the window's purge. The contract under test is
        // unchanged — the store's erasure finds the directory the pipeline wrote.
        let h = Harness::new();
        h.clipboard.set_contents(&[(
            "public.png",
            vec![3u8; INLINE_BLOB_MAX_BYTES as usize + 10],
        )]);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        let dir = clips::blob_dir_for(h.dir.path(), &id);
        assert!(dir.exists());

        clips::delete(&h.store, &id).unwrap();
        assert!(dir.exists(), "inside the window the blobs are kept to restore");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(8 * 86_400);
        trash::purge_trash_at(&h.store, 7, later).unwrap();

        assert!(!dir.exists(), "the purge could not find the pipeline's blobs");
    }

    #[test]
    fn copying_a_deleted_clip_again_brings_it_back_as_a_new_row_on_screen() {
        // `hash` is UNIQUE, so before the revive a copy of a held clip's bytes failed
        // its insert and was lost from the history entirely. It must come back — the
        // same clip — and be reported as `Inserted`, because the list does not have
        // it and `clip:updated` would update nothing.
        let h = Harness::new();
        h.clipboard.set_text("marmalade");
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();

        h.clipboard.set_text("marmalade");
        let outcome = h.capture().expect("the second copy was recorded");

        assert!(outcome.is_inserted(), "reported as {outcome:?}");
        assert_eq!(outcome.clip().unwrap().id, id);
        assert_eq!(outcome.clip().unwrap().copy_count, 2);
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn a_deleted_clip_copied_again_after_its_pattern_was_ignored_stays_out() {
        // The user deletes `sk-live-…`, adds `^sk-live-` to the ignored patterns, and the
        // token is copied again. A held clip is not in the list, so to the user this is new
        // content and the pattern applies: the revive used to run before the content filter
        // and brought the token back on that copy. The second key is the control — new
        // content under the same pattern is refused too, so the filter is live.
        let h = Harness::new();
        h.clipboard.set_text("sk-live-ABC123");
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();
        h.set("clipboard.ignoredRegexps", serde_json::json!(["^sk-live-"]));

        h.clipboard.set_text("sk-live-OTHER");
        assert!(h.capture().is_none(), "the pattern is not live");
        h.clipboard.set_text("sk-live-ABC123");
        let again = h.capture();

        assert!(again.is_none(), "an ignored copy brought a deleted clip back: {again:?}");
        assert!(clips::get(&h.store, &id).unwrap().is_none());
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn a_copy_of_a_clip_past_its_window_is_new_content_not_a_revival() {
        // The hourly purge may not have reached a clip whose window ended a minute ago. Its
        // bytes copied again must not bring back the name and the pin the window promised to
        // forget: the old row is erased and the copy is recorded as a stranger.
        let h = Harness::new();
        h.clipboard.set_text("marmalade");
        let old = h.capture().unwrap().clip().unwrap().id.clone();
        clips::set_alias(&h.store, &old, Some("m")).unwrap();
        clips::delete(&h.store, &old).unwrap();
        h.store
            .conn()
            .execute(
                "UPDATE clips SET deleted_at = '2000-01-01T00:00:00.000Z' WHERE id = ?1",
                [&old],
            )
            .unwrap();

        h.clipboard.set_text("marmalade");
        let outcome = h.capture().expect("the copy was recorded");

        assert!(outcome.is_inserted());
        assert_ne!(outcome.clip().unwrap().id, old, "an expired clip was revived");
        assert_eq!(outcome.clip().unwrap().pin_alias, None);
        assert_eq!(outcome.clip().unwrap().copy_count, 1);
        let rows: i64 = h
            .store
            .conn()
            .query_row("SELECT COUNT(*) FROM clips WHERE id = ?1", [&old], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "the expired row outlived the copy that replaced it");
    }

    // ── preview text ─────────────────────────────────────────────────────

    #[test]
    fn a_long_text_preview_is_capped_and_never_split_mid_character() {
        // A byte cap protects the row and the FTS index; slicing a String at a
        // byte offset inside a multi-byte character panics. Every clip
        // containing an emoji would otherwise be a crash waiting to happen.
        let h = Harness::new();
        let long = "é".repeat(PREVIEW_TEXT_MAX_BYTES);
        h.clipboard.set_text(&long);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert!(clip.preview_text.len() <= PREVIEW_TEXT_MAX_BYTES);
        assert!(clip.preview_text.starts_with('é'));
        // The full bytes are still stored; only the preview is truncated
        // (§15.5.7 — the detail pane shows everything).
        assert_eq!(clip.flavors[0].byte_size, long.len() as u64);
    }

    // ── image thumbnails (step 8, strictly after the gate) ───────────────

    #[test]
    fn a_captured_image_carries_a_thumbnail_the_renderer_can_draw() {
        let h = Harness::new();
        h.clipboard
            .set_contents(&[("public.png", thumbnail::png_fixture(200, 150))]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        let url = clip.meta["thumbnail"].as_str().expect("a thumbnail");
        assert!(url.starts_with("data:image/"));
        assert!(
            url.len() <= thumbnail::MAX_DATA_URL_BYTES,
            "a thumbnail of {} bytes went into meta_json",
            url.len()
        );
        // And it survives the round trip through SQLite, which is the only
        // form the UI ever sees.
        let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();
        assert_eq!(stored.meta["thumbnail"], clip.meta["thumbnail"]);
    }

    #[test]
    fn a_concealed_image_is_dropped_before_anything_can_decode_it() {
        // The thumbnail decoder is the first thing in the pipeline that looks at
        // *pixels* rather than at a header, so it is the newest way to get spec
        // §7.1's ordering wrong. It lives inside step 8's `extract_meta`, which
        // is unreachable unless the gate cleared the clip at step 2 — and
        // `read_call_count` is the only assertion that can prove it, exactly as
        // in `tests/privacy.rs`.
        //
        // Every decodable format, not just PNG: the decoder set grew from one to
        // five, and a guarantee tested against one of them is a guarantee that
        // silently narrowed. Each fixture is a *real* file, so "these bytes were
        // never read" is being asserted about bytes that would have decoded.
        for (uti, format) in thumbnail::DECODABLE_FORMATS {
            let h = Harness::new();
            h.clipboard.set_contents(&[
                ("org.nspasteboard.ConcealedType", Vec::new()),
                (*uti, thumbnail::fixture(*format, 64, 64)),
            ]);

            assert!(h.capture().is_none(), "{uti} was captured");
            assert_eq!(
                h.clipboard.read_call_count(),
                0,
                "{uti}: image bytes were read"
            );
            assert_eq!(clips::count(&h.store).unwrap(), 0);
        }
    }

    #[test]
    fn an_image_from_a_denylisted_app_is_never_decoded() {
        // The same guarantee for the other gate at step 3. A decoder is the
        // most expensive thing in the pipeline; running it for a clip that is
        // about to be refused would be both a privacy and a battery bug.
        for (uti, format) in thumbnail::DECODABLE_FORMATS {
            let h = Harness::new();
            h.set(KEY_IGNORED_APPS, json!(["com.apple.Safari"]));
            h.clipboard
                .set_contents(&[(*uti, thumbnail::fixture(*format, 64, 64))]);

            assert!(h.capture().is_none(), "{uti} was captured");
            assert_eq!(h.clipboard.read_call_count(), 0, "{uti}: bytes were read");
        }
    }

    #[test]
    fn a_captured_image_of_any_decodable_format_carries_a_thumbnail() {
        // The complement, and the test that would have caught the reported bug:
        // macOS declares `public.tiff` ahead of PNG, so a screenshot arrived as
        // TIFF and no mark was drawn. Asserted end to end, through SQLite,
        // because `meta_json` is the only form the UI ever sees.
        for (uti, format) in thumbnail::DECODABLE_FORMATS {
            let h = Harness::new();
            h.set(KEY_ENABLED_TYPES, json!([uti]));
            h.clipboard
                .set_contents(&[(*uti, thumbnail::fixture(*format, 200, 150))]);

            let clip = h
                .capture()
                .unwrap_or_else(|| panic!("{uti} was not captured"))
                .clip().unwrap()
                .clone();
            let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();

            let url = stored.meta["thumbnail"]
                .as_str()
                .unwrap_or_else(|| panic!("{uti} stored no thumbnail"));
            assert!(url.starts_with("data:image/"), "{uti}");
            assert!(
                url.len() <= thumbnail::MAX_DATA_URL_BYTES,
                "{uti}: a thumbnail of {} bytes went into meta_json",
                url.len()
            );
            assert_eq!(stored.meta["width"], 200, "{uti}: no dimensions in meta");
            assert_eq!(stored.meta["height"], 150, "{uti}");
        }
    }

    #[test]
    fn an_image_refused_at_step_7_stores_no_thumbnail_because_it_stores_nothing() {
        // Step 7 needs the text, so the bytes are already in memory here. What
        // must still hold is that a refused clip leaves nothing behind — a
        // thumbnail of a screenshot the user's pattern rejected would be a copy
        // of that content, in the database, in base64.
        let h = Harness::new();
        h.set(KEY_IGNORED_REGEXPS, json!(["^internal-only"]));
        h.clipboard.set_contents(&[
            ("public.png", thumbnail::png_fixture(64, 64)),
            (UTI_TEXT, b"internal-only diagram".to_vec()),
        ]);

        assert!(h.capture().is_none());
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn an_image_gets_a_searchable_description_instead_of_an_empty_preview() {
        let h = Harness::new();
        h.clipboard
            .set_contents(&[("public.png", png_bytes(800, 600))]);

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert_eq!(clip.preview_text, "PNG image 800×600");
        assert_eq!(clip.meta["width"], 800);
    }

    // ── nothing to capture ───────────────────────────────────────────────

    #[test]
    fn an_empty_clipboard_captures_nothing() {
        let h = Harness::new();
        assert!(h.capture().is_none());
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn a_declared_flavor_with_no_bytes_behind_it_is_dropped() {
        // Several apps declare a UTI and put nothing behind it. A zero-byte
        // flavor is a row that can never be pasted.
        let h = Harness::new();
        h.clipboard
            .set_contents(&[(UTI_TEXT, Vec::new()), ("public.png", Vec::new())]);

        assert!(h.capture().is_none());
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn a_clip_from_an_unidentifiable_app_is_captured_with_a_null_source() {
        // Wayland, and macOS processes with no bundle id. The clip is still
        // worth keeping; only the attribution is missing.
        let h = Harness::new();
        *h.app.app.lock().unwrap() = None;
        h.clipboard.set_text("from nowhere");

        let clip = h.capture().unwrap().clip().unwrap().clone();

        assert!(clip.source.bundle_id.is_none());
        assert!(clip.source.app_name.is_none());
    }

    /// F5-4: pause means nothing new is recorded, whichever path produced it. A shortcut that
    /// cannot use the clipboard keeps the user's intervening copy and says its result was omitted.
    #[test]
    fn while_capture_is_paused_nothing_is_recorded_whichever_way_it_comes_in() {
        use crate::contracts::ActionResult;
        let h = Harness::new();
        h.set(crate::tray::KEY_CAPTURE_PAUSED, json!(true));
        h.clipboard.set_text("copied while paused");
        assert!(h.capture().is_none(), "a passive capture while paused recorded it");
        assert_eq!(h.clipboard.read_call_count(), 0, "a paused capture read the pasteboard");

        let users = FakeClipboard::new();
        users.set_text("before the run");
        let at_start = users.change_count();
        users.set_text("the user's own copy");
        let (said, recorded) =
            crate::shortcuts::deliver::deliver(ActionResult::NewClip { text: "bonjour".into() }, crate::shortcuts::deliver::DeliveryOrigin::new(Some(at_start), &[]), &users, &h.app, &h.store, &h.settings, Ok(h.dir.path()))
                .expect("delivers");
        assert!(recorded.is_none(), "a Dibs-made clip bypassed pause: {recorded:?}");
        assert_eq!(clips::count(&h.store).unwrap(), 0);
        let ActionResult::Toast { message, .. } = said else { panic!("{said:?}") };
        assert_eq!(message, crate::shortcuts::deliver::PAUSED_NOT_KEPT);
    }

    // ── step 8's eviction ────────────────────────────────────────────────

    #[test]
    fn capture_evicts_beyond_the_history_cap_and_reports_what_it_removed() {
        // The caller needs the ids to emit `clip:removed`, and this is the only
        // moment anyone knows they are gone.
        let h = Harness::new();
        h.set("clipboard.historySize", json!(3));

        let mut evicted_total = Vec::new();
        for i in 0..6 {
            h.clipboard.set_text(&format!("clip {i}"));
            if let Some(CaptureOutcome::Inserted { evicted, .. }) = h.capture() {
                evicted_total.extend(evicted);
            }
        }

        assert_eq!(clips::count(&h.store).unwrap(), 3);
        assert_eq!(evicted_total.len(), 3);
    }

    #[test]
    fn a_capture_the_byte_budget_trims_for_says_how_many_went_and_against_what() {
        // The byte budget ships on and is the one a user never set, so a removal it
        // makes has to reach the screen (`history:trimmed`, `StorageTrimBanner`). The
        // capture is the only place that knows it happened.
        //
        // The older clips carry files, so a budget one byte under the history still has room for
        // the short copy that crosses it.
        let h = Harness::new();
        for i in 0..5 {
            h.clipboard.set_contents(&[("public.png", vec![i as u8; 100_000])]);
            h.capture();
        }
        let budget = clips::total_bytes(&h.store).unwrap() - 1;
        h.set("clipboard.maxTotalBytes", json!(budget));

        h.clipboard.set_text("the copy that crosses the budget");
        let Some(CaptureOutcome::Inserted { trim_notice, evicted, .. }) = h.capture() else {
            panic!("the capture was not inserted");
        };
        let trim = trim_notice.expect("the byte budget removed clips and the capture did not say so");
        assert_eq!(trim.removed, evicted.len());
        assert!(trim.removed >= 1);
        assert_eq!(trim.budget, budget);
        // And it is kept, for a window that was not open to hear it.
        assert_eq!(h.store.trims().current(), Some(trim));

        // Raising the budget is news to the notice (its limit changed); after that, a
        // capture that leaves the notice as it was says nothing more.
        h.set("clipboard.maxTotalBytes", json!(budget * 4));
        h.clipboard.set_text("one more, under the raised budget");
        let Some(CaptureOutcome::Inserted { trim_notice, .. }) = h.capture() else {
            panic!("the capture was not inserted");
        };
        assert_eq!(trim_notice.map(|n| (n.budget, n.over)), Some((budget * 4, false)));
        h.clipboard.set_text("and another");
        let Some(CaptureOutcome::Inserted { trim_notice, .. }) = h.capture() else {
            panic!("the capture was not inserted");
        };
        assert_eq!(trim_notice, None);
    }

    #[test]
    fn a_copy_stored_before_its_eviction_pass_failed_is_still_reported_as_added() {
        // The row commits before the pass runs. A failing pass used to make the capture an
        // `Err`, so `lib.rs` emitted no `clip:added`, and the poller had moved past the change:
        // a copy in the history that the open panel never showed. A trigger that refuses every
        // delete is a pass failing for a reason outside the pipeline, as a full disk would.
        let h = Harness::new();
        h.set("clipboard.historySize", json!(1));
        h.clipboard.set_text("the clip the pass will try to take");
        h.capture().unwrap();
        h.store
            .conn()
            .execute_batch(
                "CREATE TRIGGER refuse_deletes BEFORE DELETE ON clips
                 BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
            )
            .unwrap();
        h.clipboard.set_text("the copy whose pass fails");

        let outcome = capture_once(&h.clipboard, &h.app, &h.store, &h.settings, h.dir.path());

        let (clip, evicted) = match outcome {
            Ok(Some(CaptureOutcome::Inserted { clip, evicted, .. })) => (clip, evicted),
            other => panic!("a stored copy was reported as {other:?}"),
        };
        assert!(evicted.is_empty());
        assert_eq!(clips::get(&h.store, &clip.id).unwrap().unwrap().preview_text, "the copy whose pass fails");
    }

    #[test]
    fn a_capture_whose_eviction_fails_part_way_still_reports_what_it_removed() {
        // Each budget's phase commits on its own. The age phase removed a clip and the count
        // phase then failed; the error threw the first phase's id away, so its row stayed on
        // screen with no `clip:removed`, its files already gone.
        let h = Harness::new();
        h.set("clipboard.purgeAfterDays", json!(1));
        h.set("clipboard.historySize", json!(1));
        let aged = seed_text(&h, "aged", 10, "2000-01-01T00:00:00Z");
        seed_text(&h, "refuse", 10, "2099-01-01T00:00:00Z");
        h.store
            .conn()
            .execute_batch(
                "CREATE TRIGGER refuse_one BEFORE DELETE ON clips WHEN old.hash = 'refuse'
                 BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
            )
            .unwrap();
        h.clipboard.set_text("the copy whose pass fails part-way");

        let evicted = match h.capture() {
            Some(CaptureOutcome::Inserted { evicted, .. }) => evicted,
            other => panic!("a stored copy was reported as {other:?}"),
        };

        assert_eq!(evicted, std::slice::from_ref(&aged), "the age phase's removal was not reported");
        assert!(clips::get(&h.store, &aged).unwrap().is_none(), "the premise: it was removed");
    }

    #[test]
    fn a_pinned_clip_survives_capture_driven_eviction() {
        let h = Harness::new();
        h.set("clipboard.historySize", json!(2));
        h.clipboard.set_text("keep me");
        let pinned = h.capture().unwrap().clip().unwrap().id.clone();
        clips::set_pinned(&h.store, &pinned, true).unwrap();

        for i in 0..5 {
            h.clipboard.set_text(&format!("filler {i}"));
            h.capture();
        }

        assert!(clips::get(&h.store, &pinned).unwrap().is_some());
    }

    // ── size: the per-type ceiling and the total budget (TKT-057) ────────

    const MAX_TOTAL: &str = crate::capture::limits::KEY_MAX_TOTAL_BYTES;
    const MAX_FLAVOR: &str = crate::capture::limits::KEY_MAX_FLAVOR_BYTES;

    fn refusal_of(outcome: Option<CaptureOutcome>) -> CaptureRefusal {
        match outcome {
            Some(CaptureOutcome::Refused { refusal }) => refusal,
            other => panic!("expected a refusal the panel can show, got {other:?}"),
        }
    }

    /// A budget that leaves exactly `room` for a new copy's flavours, as the capture about to run
    /// will reckon it: beside the pins' costs and the copy's own estimated overhead
    /// (`limits::copy_overhead`), in flavour charges (`limits::flavor_charge`: a flavour's bytes
    /// and its row).
    ///
    /// These tests were written in flavour bytes — "100 pinned bytes leave 50 of a 150-byte
    /// budget" — and a clip costs more than its flavours (`store::cost`), so each keeps its
    /// arithmetic relative to what the store holds back.
    fn budget_leaving(h: &Harness, room: u64, text: &str, image: bool) -> u64 {
        clips::pinned_bytes(&h.store).unwrap() + limits::copy_overhead(text, image, 0) + room
    }

    /// A clip whose only flavour is a file of `n` bytes, straight into the store — counted by
    /// the byte budget exactly, where a row's bytes are counted by the page.
    fn seed_file(h: &Harness, hash: &str, n: usize, at: &str) -> String {
        let id = clips::new_id();
        let path = clips::blob_dir_for(h.dir.path(), &id).join("0.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![b'f'; n]).unwrap();
        let new = NewClip {
            id: id.clone(),
            kind: ClipKind::Image,
            hash: hash.into(),
            preview_text: "seeded".into(),
            source: ClipSource {
                bundle_id: None,
                app_name: None,
            },
            meta: json!({}),
            flavors: vec![NewFlavor {
                uti: "public.png".into(),
                bytes: FlavorBytes::OnDisk {
                    path,
                    byte_size: n as u64,
                },
            }],
            copied_at: at.into(),
        };
        clips::insert(&h.store, &new).unwrap();
        id
    }

    /// A copy's types and their bytes, as `clips::predicted_cost` takes them.
    type Flavours = Vec<(String, Vec<u8>)>;

    /// A text clip of exactly `n` bytes, straight into the store.
    fn seed_text(h: &Harness, hash: &str, n: usize, at: &str) -> String {
        let new = NewClip {
            id: clips::new_id(),
            kind: ClipKind::Text,
            hash: hash.into(),
            preview_text: "seeded".into(),
            source: ClipSource {
                bundle_id: None,
                app_name: None,
            },
            meta: json!({}),
            flavors: vec![NewFlavor {
                uti: UTI_TEXT.into(),
                bytes: FlavorBytes::Inline(vec![b's'; n]),
            }],
            copied_at: at.into(),
        };
        clips::insert(&h.store, &new).unwrap();
        new.id
    }

    #[test]
    fn a_copy_larger_than_the_room_the_byte_budget_leaves_is_not_deleted_by_its_own_capture() {
        // TKT-057's fixture: an empty store, a 100-byte budget, 200 bytes of text. Before, the
        // insert succeeded and the eviction pass it triggered deleted it — `Inserted.evicted`
        // held the id the caller had just emitted `clip:added` for, so the row appeared and
        // vanished and nothing was said. Now the copy is refused before anything is stored, and
        // the refusal names the budget that would have kept it.
        //
        // "A 100-byte budget" is now a budget leaving 100 bytes of room (see `budget_leaving`),
        // and the name says so: it was `a_copy_larger_than_the_whole_byte_budget_…`, which a
        // 200-byte copy against a budget that also pays for its row is not. TKT-057's ticket
        // cites the old name.
        let h = Harness::new();
        let copy = "x".repeat(200);
        let budget = budget_leaving(&h, 100, &copy, false);
        h.set(MAX_TOTAL, json!(budget));
        h.clipboard.set_text(&copy);

        let outcome = h.capture();

        if let Some(CaptureOutcome::Inserted { clip, evicted, .. }) = &outcome {
            assert!(
                !evicted.contains(&clip.id),
                "the capture's own clip is in the list it emits clip:removed for"
            );
        }
        let refusal = refusal_of(outcome);
        assert_eq!(refusal.bytes, 200);
        assert_eq!(refusal.total_limit, Some(budget));
        assert_eq!(
            refusal.total_needed,
            Some(budget - 100 + limits::flavor_charge(200)),
            "the remedy carries N, never 0"
        );
        assert_eq!(refusal.app_name.as_deref(), Some("Safari"));
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn the_largest_copy_the_plan_lets_in_still_fits_once_the_rest_of_the_history_is_gone() {
        // INTEGRATION.md's test for the merged cost model. A copy `plan` keeps must fit with
        // every unpinned clip gone — otherwise storing it is TKT-057 again: every other
        // unpinned clip evicted, the total still over, the copy next. So the largest copy the
        // plan admits is taken here — through the production inputs — stored, eviction run to
        // rest, and the history must end inside its budget with the copy and the pin in it.
        let h = Harness::new();
        h.clipboard.set_contents(&[("public.png", vec![1u8; 200_000])]);
        let pin = h.capture().unwrap().clip().unwrap().id.clone();
        clips::set_pinned(&h.store, &pin, true).unwrap();
        for i in 0..30 {
            h.clipboard.set_text(&format!("an ordinary clip of short text, number {i}"));
            h.capture();
        }
        let budget: u64 = 2 * 1024 * 1024;
        h.set(MAX_TOTAL, json!(budget));
        let pinned = clips::pinned_bytes(&h.store).unwrap();
        let overhead = limits::copy_overhead("", true, 0);
        let room = CopyLimits::from_settings(&h.settings, pinned, overhead)
            .room()
            .unwrap();
        // The largest PNG whose charge — its bytes and the row naming its file — is the room.
        let largest = room - crate::store::cost::FILE_FLAVOR_ROW_BYTES;
        assert_eq!(limits::flavor_charge(largest), room, "the premise: exactly at the boundary");

        h.clipboard.set_contents(&[("public.png", vec![2u8; largest as usize])]);
        let id = match h.capture() {
            Some(CaptureOutcome::Inserted { clip, .. }) => clip.id,
            other => panic!("the largest copy the plan admits was not stored: {other:?}"),
        };
        let policy = EvictionPolicy::from_settings(&h.settings);
        for _ in 0..100 {
            let pass = clips::evict_sparing(&h.store, &policy, &id).unwrap();
            if pass.removed_ids.is_empty() && !pass.backlog {
                break;
            }
        }

        assert!(clips::get(&h.store, &id).unwrap().is_some(), "the copy was evicted");
        assert!(clips::get(&h.store, &pin).unwrap().is_some());
        let total = clips::total_bytes(&h.store).unwrap();
        assert!(
            total <= budget,
            "the copy the plan let in left the history {} bytes over its budget with nothing \
             left to evict",
            total - budget
        );
    }

    #[test]
    fn a_deleted_clip_too_large_for_the_room_now_is_refused_rather_than_brought_back() {
        // A re-copy of a held clip's bytes brings that clip back (step 7c) — with the flavours
        // it was stored with, not the ones this copy's plan keeps. The plan sheds the image to
        // fit the room the budget leaves now, and passes; brought back whole, the clip would be
        // over that room, and its own sparing eviction would take every other unpinned clip
        // and still not fit: TKT-057's wipe, through the window. So a held clip that cannot
        // fit is refused like any copy that cannot, and stays in the window.
        let h = Harness::new();
        let text = "a caption for an image";
        let image = vec![3u8; 300_000];
        h.clipboard
            .set_contents(&[(UTI_TEXT, text.as_bytes().to_vec()), ("public.png", image.clone())]);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::delete(&h.store, &id).unwrap();
        seed_text(&h, "other", 40, "2026-10-13T10:00:00Z");
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 1_000, text, true)));

        h.clipboard
            .set_contents(&[(UTI_TEXT, text.as_bytes().to_vec()), ("public.png", image)]);
        let refusal = refusal_of(h.capture());

        assert!(refusal.bytes > 300_000, "the refusal names the clip it would have brought back");
        assert!(clips::get(&h.store, &id).unwrap().is_none(), "the clip came back over the room");
        assert_eq!(crate::store::trash::held(&h.store, "").unwrap().count, 1, "it left the window");
        assert_eq!(clips::count(&h.store).unwrap(), 1, "the history paid for it");
    }

    /// Text a person might copy — words, numbers, punctuation — `n` bytes of it, the same for a
    /// seed. Indexed realistically: many distinct trigrams, unlike a repeated sentence.
    fn prose(n: usize, seed: u64) -> String {
        let words = [
            "marmalade", "jar", "lid", "toast", "kitchen", "orange", "bitter", "seville", "spoon",
            "breakfast", "copper", "pan", "sugar", "peel", "zest", "boil", "set", "wrinkle",
        ];
        let mut x = seed;
        let mut out = String::with_capacity(n + 16);
        while out.len() < n {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            out.push_str(words[(x >> 33) as usize % words.len()]);
            out.push_str(if (x >> 20) % 7 == 0 { ". " } else { " " });
            if (x >> 40) % 13 == 0 {
                out.push_str(&format!("{} ", x % 100_000));
            }
        }
        out.truncate(n);
        out
    }

    #[test]
    fn a_copy_costs_what_the_pipeline_predicted_and_no_more_than_its_plan_charged() {
        // The two numbers the room is judged by, against the one `insert` stores. Step 8's
        // check (`clips::predicted_cost`) must be the stored cost to the byte, or a copy that
        // fits its room could leave the history over once everything else is gone; and the
        // plan's estimate (`limits::copy_overhead` and the flavours' charges) must be at least
        // it for the copies people make, or step 8 would refuse what the plan let through. Over
        // the texts that cost the index most, a text in a file, an image with a real
        // thumbnail, and a file reference.
        fn lcg(seed: u64) -> impl FnMut() -> u64 {
            let mut x = seed;
            move || {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                x >> 33
            }
        }
        let ascii = |n: usize| {
            let mut next = lcg(8);
            (0..n).map(|_| (b' ' + (next() % 95) as u8) as char).collect::<String>()
        };
        let base64 = |n: usize| {
            let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut next = lcg(7);
            (0..n).map(|_| alphabet[(next() % 64) as usize] as char).collect::<String>()
        };
        let cjk = |n: usize| {
            let mut next = lcg(9);
            let mut out = String::new();
            while out.len() < n {
                out.push(char::from_u32(0x4E00 + (next() % 20_000) as u32).unwrap());
            }
            out
        };
        let text = |t: String| vec![(UTI_TEXT.to_string(), t.into_bytes())];
        let copies: Vec<(&str, Flavours)> = vec![
            ("ascii at the index cap, in a file", text(ascii(131_072))),
            ("base64, inline", text(base64(60_000))),
            ("cjk at the index cap", text(cjk(131_072))),
            ("full-width text, folded before it is cut", text("ＡＢＣ１２３".repeat(10_000))),
            ("a short line", text("a short line of text".into())),
            ("prose past the cap", text(prose(400_000, 3))),
            (
                "an image with a thumbnail and a caption",
                vec![
                    (UTI_TEXT.into(), b"a caption".to_vec()),
                    ("public.png".into(), thumbnail::png_fixture(200, 150)),
                ],
            ),
            (
                "a file reference",
                vec![
                    (UTI_TEXT.into(), b"/Users/someone/Documents/Quarterly report.pdf".to_vec()),
                    ("public.file-url".into(), b"file:///Users/someone/Documents/Quarterly%20report.pdf".to_vec()),
                ],
            ),
        ];
        for (name, flavors) in copies {
            let h = Harness::new();
            h.set(KEY_ENABLED_TYPES, json!([UTI_TEXT, "public.png", "public.file-url"]));
            for i in 0..50 {
                h.clipboard.set_text(&format!("an ordinary clip {i}"));
                h.capture();
            }
            let set: Vec<(&str, Vec<u8>)> = flavors.iter().map(|(u, b)| (u.as_str(), b.clone())).collect();
            h.clipboard.set_contents(&set);
            let clip = match h.capture() {
                Some(CaptureOutcome::Inserted { clip, .. }) => clip,
                other => panic!("{name}: not stored: {other:?}"),
            };
            let stored: i64 = h
                .store
                .conn()
                .query_row("SELECT cost FROM clips WHERE id = ?1", [&clip.id], |r| r.get(0))
                .unwrap();
            let stored = stored as u64;

            assert_eq!(
                clips::predicted_cost(&clip.preview_text, &clip.meta, &flavors),
                stored,
                "{name}: step 8 predicted another cost than the one stored"
            );
            let plain = flavors
                .iter()
                .find(|(u, _)| u == UTI_TEXT)
                .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let image = flavors.iter().any(|(u, _)| classify::is_image_uti(u));
            // The pipeline's bound for a file copy: its URLs, one byte per line more.
            let paths = flavors
                .iter()
                .find(|(u, _)| u == classify::UTI_FILE_URL)
                .map_or(0, |(_, url)| url.len() as u64 + 1);
            let charged = limits::copy_overhead(&plain, image, paths)
                + flavors.iter().map(|(_, b)| limits::flavor_charge(b.len() as u64)).sum::<u64>();
            assert!(
                stored <= charged,
                "{name}: costs {stored}, more than the {charged} its plan charged"
            );
        }
    }

    #[test]
    fn a_text_copy_the_plan_lets_in_still_fits_once_the_rest_of_the_history_is_gone() {
        // The verifier's probe, at the merge: a 4.5 MB text copy just under the room the plan
        // computed was let in, the walks took all 300 other clips for it, and the history ended
        // 609 KB over its budget with nothing left to take — TKT-057's wipe, back for text. The
        // room charged the copy its flavour bytes and an average row, and a text copy also writes
        // up to 128 KiB of the search index's content, its trigrams and a 4 KiB preview.
        //
        // The budgets here owe nothing to the plan's estimate: each is what the pin and this copy
        // cost in a store that holds nothing else — measured — plus or minus a slack, swept
        // across the boundary. Whatever the plan admits must end inside its budget once
        // eviction comes to rest, with the copy and the pin still there; and the sweep must both
        // admit and refuse, or it proves nothing.
        let text = prose(4_525_386, 4);
        let pin_image = vec![9u8; 200_000];
        let setup = |h: &Harness| {
            h.clipboard.set_contents(&[("public.png", pin_image.clone())]);
            let pin = h.capture().unwrap().clip().unwrap().id.clone();
            clips::set_pinned(&h.store, &pin, true).unwrap();
            pin
        };
        let alone = {
            let h = Harness::new();
            setup(&h);
            h.clipboard.set_text(&text);
            assert!(h.capture().unwrap().is_inserted(), "stored with no budget");
            clips::total_bytes(&h.store).unwrap()
        };

        let (mut admitted, mut refused) = (0, 0);
        for slack in [-131_072i64, 0, 262_144, 524_288, 1_048_576, 2_097_152] {
            let budget = (alone as i64 + slack) as u64;
            let h = Harness::new();
            let pin = setup(&h);
            for i in 0..300 {
                h.clipboard.set_text(&format!("an ordinary clip of short text, number {i}"));
                h.capture();
            }
            h.set(MAX_TOTAL, json!(budget));
            h.clipboard.set_text(&text);
            match h.capture() {
                Some(CaptureOutcome::Inserted { clip, .. }) => {
                    admitted += 1;
                    let policy = EvictionPolicy::from_settings(&h.settings);
                    for _ in 0..1_000 {
                        let pass = clips::evict_sparing(&h.store, &policy, &clip.id).unwrap();
                        if pass.removed_ids.is_empty() && !pass.backlog {
                            break;
                        }
                    }
                    let total = clips::total_bytes(&h.store).unwrap();
                    assert!(clips::get(&h.store, &clip.id).unwrap().is_some(), "slack {slack}: the copy was evicted");
                    assert!(clips::get(&h.store, &pin).unwrap().is_some());
                    assert!(
                        total <= budget,
                        "slack {slack}: admitted, and the history ended {} bytes over its budget with \
                         {} clips left",
                        total - budget,
                        clips::count(&h.store).unwrap()
                    );
                }
                Some(CaptureOutcome::Refused { .. }) => refused += 1,
                other => panic!("slack {slack}: {other:?}"),
            }
        }
        assert!(admitted > 0 && refused > 0, "the sweep never crossed the boundary: {admitted} admitted, {refused} refused");
    }

    #[test]
    fn a_copy_at_the_exact_admission_boundary_ends_under_budget_with_every_clip_that_fits_kept() {
        // The verifier's boundary probe (round 3): a history of 5,000 clips, three of them
        // pinned, and a budget at exactly the smallest the plan admits a copy at. While the
        // budget measured pages the copy evicted every other unpinned clip and left the history
        // over all the same — +1.0 MB for 128 KiB of random ASCII, +1.1 MB for a 3 MB image, at
        // 5,000 clips — because removing a clip did not give back the pages adding it took.
        // With costs that add: one byte less is refused and evicts nothing; at the boundary the
        // copy is kept, eviction comes to rest under the budget, and what it kept is exactly the
        // pins, the copy and the newest clips the room left over still fits, to the clip.
        fn lcg(seed: u64) -> impl FnMut() -> u64 {
            let mut x = seed;
            move || {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                x >> 33
            }
        }
        let alphabet = |chars: &'static [u8], n: usize, seed: u64| {
            let mut next = lcg(seed);
            (0..n).map(|_| chars[(next() as usize) % chars.len()] as char).collect::<String>()
        };
        let printable: Vec<u8> = (b' '..=b'~').collect();
        let printable: &'static [u8] = Box::leak(printable.into_boxed_slice());
        let b64: &'static [u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let copies: Vec<(&str, Flavours)> = vec![
            ("128 KiB of random printable ASCII", vec![(UTI_TEXT.into(), alphabet(printable, 131_072, 1).into_bytes())]),
            ("60 KB of base64, inline", vec![(UTI_TEXT.into(), alphabet(b64, 60_000, 2).into_bytes())]),
            ("128 KiB of hex", vec![(UTI_TEXT.into(), alphabet(b"0123456789abcdef", 131_072, 3).into_bytes())]),
            ("a 3 MB image", vec![("public.png".into(), alphabet(b64, 3_000_000, 4).into_bytes())]),
        ];
        for (name, flavors) in copies {
            let h = Harness::new();
            let mut next = lcg(11);
            for i in 0..5_000u32 {
                let at = format!("2026-09-{:02}T{:02}:{:02}:{:02}Z", 1 + i / 86_400, (i / 3600) % 24, (i / 60) % 60, i % 60);
                let n = [12, 40, 90, 400, 3_000][(next() % 5) as usize];
                let id = seed_text(&h, &format!("seed{i}"), n, &at);
                if i % 1_700 == 0 {
                    clips::set_pinned(&h.store, &id, true).unwrap();
                }
            }
            let pinned = clips::pinned_bytes(&h.store).unwrap();
            let plain = flavors
                .iter()
                .find(|(u, _)| u == UTI_TEXT)
                .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let image = flavors.iter().any(|(u, _)| classify::is_image_uti(u));
            let budget = pinned
                + limits::copy_overhead(&plain, image, 0)
                + flavors.iter().map(|(_, b)| limits::flavor_charge(b.len() as u64)).sum::<u64>();
            let set: Vec<(&str, Vec<u8>)> = flavors.iter().map(|(u, b)| (u.as_str(), b.clone())).collect();

            h.set(MAX_TOTAL, json!(budget - 1));
            h.clipboard.set_contents(&set);
            refusal_of(h.capture());
            assert_eq!(clips::count(&h.store).unwrap(), 5_000, "{name}: a refused copy evicted the history");

            // The history before the copy, as eviction ranks it: newest first.
            let before: Vec<(String, bool, u64)> = {
                let conn = h.store.conn();
                let mut stmt = conn
                    .prepare("SELECT id, pinned, cost FROM clips ORDER BY last_copied_at DESC, id DESC")
                    .unwrap();
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, i64>(2)? as u64)))
                    .unwrap();
                rows.map(|r| r.unwrap()).collect()
            };

            h.set(MAX_TOTAL, json!(budget));
            h.clipboard.set_contents(&set);
            let copy = match h.capture() {
                Some(CaptureOutcome::Inserted { clip, .. }) => clip.id,
                other => panic!("{name}: not admitted at its boundary: {other:?}"),
            };
            let policy = EvictionPolicy::from_settings(&h.settings);
            for _ in 0..1_000 {
                let pass = clips::evict_sparing(&h.store, &policy, &copy).unwrap();
                if !pass.backlog {
                    break;
                }
            }

            let conn = h.store.conn();
            let copy_cost: i64 =
                conn.query_row("SELECT cost FROM clips WHERE id = ?1", [&copy], |r| r.get(0)).unwrap();
            // Pins and the copy are kept, and the others newest first for as long as their costs
            // fit what is left — the prefix by recency that removing the oldest leaves.
            let mut room = budget - pinned - copy_cost as u64;
            let mut cut = false;
            let mut expected: Vec<String> = Vec::new();
            for (id, pin, cost) in before {
                if pin {
                    expected.push(id);
                } else if !cut && cost <= room {
                    room -= cost;
                    expected.push(id);
                } else {
                    cut = true;
                }
            }
            expected.push(copy.clone());
            expected.sort();
            let mut live: Vec<String> = conn
                .prepare("SELECT id FROM clips WHERE deleted_at IS NULL")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            live.sort();
            drop(conn);
            let total = clips::total_bytes(&h.store).unwrap();
            assert!(total <= budget, "{name}: {} bytes over its budget once eviction came to rest", total - budget);
            assert_eq!(live, expected, "{name}: eviction kept other than the pins, the copy and the newest that fit");
        }
    }

    #[test]
    fn a_copy_whose_metadata_outgrows_the_plans_estimate_is_refused_at_its_exact_cost() {
        // The plan decides before the copy's metadata exists, so it charges a bound for it
        // (`limits::copy_overhead`) — and a file copy whose URL flavour lists no file URL falls
        // back to its text for its paths (`classify::file_meta_paths`): 2,000 one-letter lines
        // are 2,000 paths in `filePaths` at four bytes each, twice the text the bound allows for.
        // Step 8 costs the copy exactly before it writes anything: at the plan's boundary it is
        // refused, naming the budget that really keeps it, and at that budget it is stored at
        // that cost.
        //
        // The URL was `file:///a`, when the paths came from the text whatever the URLs said.
        // They come from the URLs now, and a URL is longer than the path it lists, so only the
        // text's fallback can outgrow the bound.
        let h = Harness::new();
        h.set(KEY_ENABLED_TYPES, json!([UTI_TEXT, classify::UTI_FILE_URL]));
        let text = "a\n".repeat(2_000);
        let set = [(UTI_TEXT, text.as_bytes().to_vec()), (classify::UTI_FILE_URL, b"x-not-a-file:a".to_vec())];
        let estimate = limits::copy_overhead(&text, false, text.len() as u64)
            + set.iter().map(|(_, b)| limits::flavor_charge(b.len() as u64)).sum::<u64>();

        h.set(MAX_TOTAL, json!(estimate));
        h.clipboard.set_contents(&set);
        let refusal = refusal_of(h.capture());
        let needed = refusal.total_needed.expect("a budget that keeps it");
        assert!(needed > estimate, "the premise: the metadata outgrew the estimate");
        assert_eq!(clips::count(&h.store).unwrap(), 0);

        h.set(MAX_TOTAL, json!(needed));
        h.clipboard.set_contents(&set);
        let clip = match h.capture() {
            Some(CaptureOutcome::Inserted { clip, .. }) => clip,
            other => panic!("the budget the refusal named did not keep the copy: {other:?}"),
        };
        assert_eq!(clips::total_bytes(&h.store).unwrap(), needed, "{}", clip.id);
    }

    #[test]
    fn a_refused_copy_leaves_the_rest_of_the_history_alone() {
        // The half of TKT-057 that is worse than losing the copy: the walk deleted every other
        // unpinned clip first, trying to make room the copy could never fit in.
        let h = Harness::new();
        seed_text(&h, "a", 40, "2026-10-13T10:00:00Z");
        seed_text(&h, "b", 40, "2026-10-13T10:00:01Z");
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 150, &"x".repeat(200), false)));
        h.clipboard.set_text(&"x".repeat(200));

        refusal_of(h.capture());

        assert_eq!(clips::count(&h.store).unwrap(), 2, "a refused copy evicted the history");
    }

    #[test]
    fn pins_that_fill_the_budget_refuse_a_copy_rather_than_deleting_it_unseen() {
        // A 100 KB copy fits a budget that leaves it 50 KB to spare beside an unpinned 100 KB
        // clip — eviction would take that clip — and cannot fit once the clip is pinned, because
        // a pin is never evicted. It used to be stored and immediately deleted, on every copy,
        // with nothing on screen. The refusal says how much the pins hold. The control at the end
        // is the point: unpinned, the same copy is stored, so the pin is what refused it.
        let h = Harness::new();
        let pin = seed_file(&h, "pinned", 100_000, "2026-10-13T10:00:00Z");
        clips::set_pinned(&h.store, &pin, true).unwrap();
        let copy = vec![5u8; 100_000];
        let pinned = clips::pinned_bytes(&h.store).unwrap();
        let overhead = limits::copy_overhead("", true, 0);
        let budget = overhead + 100_000 + 50_000;
        h.set(MAX_TOTAL, json!(budget));
        h.clipboard.set_contents(&[("public.png", copy.clone())]);

        let refusal = refusal_of(h.capture());

        assert!(pinned > 100_000, "the pin is charged its file, and its rows");
        assert_eq!(refusal.pinned_bytes, pinned);
        assert_eq!(refusal.total_needed, Some(pinned + overhead + limits::flavor_charge(100_000)));
        assert_eq!(clips::count(&h.store).unwrap(), 1, "only the pin");

        clips::set_pinned(&h.store, &pin, false).unwrap();
        h.clipboard.set_contents(&[("public.png", copy)]);
        assert!(
            matches!(h.capture(), Some(CaptureOutcome::Inserted { .. })),
            "the same copy, the clip unpinned, was refused too — so the pin was not the cause"
        );
    }

    #[test]
    fn a_capture_never_evicts_its_own_clip_even_behind_a_clip_stamped_in_the_future() {
        // The copy fits — 150 KB with room for 160 KB and nothing pinned — so it is stored, and
        // eviction then has to take the 200 KB clip already there. The clip stamped while the
        // clock was ahead ranks *after* the new one, so an unspared walk took the new copy.
        let h = Harness::new();
        let ahead = seed_file(&h, "ahead", 200_000, "2099-01-01T00:00:00Z");
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 160_000, "", true)));
        h.clipboard.set_contents(&[("public.png", vec![b'x'; 150_000])]);

        match h.capture() {
            Some(CaptureOutcome::Inserted { clip, evicted, .. }) => {
                assert!(!evicted.contains(&clip.id), "the copy was evicted by its own capture");
                assert_eq!(evicted, [ahead]);
                assert!(clips::get(&h.store, &clip.id).unwrap().is_some());
            }
            other => panic!("a copy that fits must be stored, got {other:?}"),
        }
    }

    #[test]
    fn an_oversized_tiff_beside_a_png_is_dropped_and_the_clip_says_so() {
        // The redundant-encoding case the ceiling exists for. The PNG is the same image, so the
        // clip still pastes it; the TIFF is recorded as not kept, where the preview pane can
        // say so (AGENTS.md §1.1) rather than nowhere.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(1_000));
        h.clipboard
            .set_contents(&[("public.tiff", vec![7u8; 2_000]), ("public.png", png_bytes(8, 8))]);

        let outcome = h.capture().expect("the PNG is still a copy");
        let clip = outcome.clip().expect("stored");

        let utis: Vec<&str> = clip.flavors.iter().map(|f| f.uti.as_str()).collect();
        assert_eq!(utis, ["public.png"]);
        assert_eq!(
            clip.meta["droppedFlavors"],
            json!([{ "uti": "public.tiff", "bytes": 2_000, "limit": "flavorBytes" }])
        );
        // And it survives the round trip, since `meta_json` is the only form the UI sees.
        let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();
        assert_eq!(stored.meta["droppedFlavors"], clip.meta["droppedFlavors"]);
    }

    #[test]
    fn a_type_over_the_ceiling_is_never_written_to_disk() {
        // Bigger than the inline limit, so storing it would have meant a blob file. Dropped
        // means dropped: not in the row, and not in the blob directory either.
        let h = Harness::new();
        let big = INLINE_BLOB_MAX_BYTES as usize * 2;
        h.set(MAX_FLAVOR, json!(big - 1));
        h.clipboard
            .set_contents(&[("public.tiff", vec![7u8; big]), ("public.png", png_bytes(8, 8))]);

        let id = h.capture().unwrap().clip().unwrap().id.clone();

        let dir = clips::blob_dir_for(h.dir.path(), &id);
        assert!(!dir.exists(), "an over-ceiling type was written to {}", dir.display());
    }

    #[test]
    fn an_over_limit_type_is_measured_and_never_copied_out_of_the_pasteboard() {
        // What makes the ceiling a bound on the Rust heap and not just on disk: a type that is
        // going to be dropped is answered with its length and is never handed to the pipeline,
        // so it is never cloned, hashed or decoded. The transfer from the pasteboard server is
        // unavoidable (`capture::limits`) and is the platform's to free — on macOS the read
        // drains its own autorelease pool so that it is freed (`platform::macos::clipboard`).
        // This test holds the half a fake can see: the copy after the transfer.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(1_000));
        let png = png_bytes(8, 8);
        h.clipboard
            .set_contents(&[("public.tiff", vec![7u8; 50_000]), ("public.png", png.clone())]);

        h.capture().unwrap();

        assert_eq!(
            h.clipboard.bytes_handed_out(),
            png.len() as u64,
            "the over-ceiling TIFF was copied out and then thrown away"
        );
    }

    #[test]
    fn a_copy_whose_only_type_is_over_the_ceiling_is_refused_naming_the_limit() {
        // Dropping the only type and saying nothing would be a copy that silently never
        // happened — the defect TKT-057 is about, reached by a different limit.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(1_000));
        h.clipboard.set_contents(&[("public.png", vec![7u8; 2_000])]);

        let refusal = refusal_of(h.capture());

        assert_eq!(refusal.bytes, 2_000);
        assert_eq!(refusal.flavor_limit, Some(1_000));
        assert_eq!(refusal.total_limit, None);
        assert_eq!(clips::count(&h.store).unwrap(), 0);
    }

    #[test]
    fn plain_text_larger_than_the_type_ceiling_is_kept_whole() {
        // DIBS-065, end to end: the ceiling is per kind, and plain text is the kind it does not
        // touch. Every byte is stored and the flavour's size says so.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(10));
        let long = "é".repeat(100);
        h.clipboard.set_text(&long);

        let outcome = h.capture().expect("text is never refused by the type ceiling");
        let clip = outcome.clip().expect("stored");

        assert_eq!(clip.flavors[0].byte_size, long.len() as u64);
        assert!(clip.meta.get("droppedFlavors").is_none());
    }

    #[test]
    fn a_copy_whose_image_was_dropped_is_classified_by_what_it_kept() {
        // `classify` makes a clip an `Image` if any image UTI is present. Classified on the
        // declared types, a captioned picture whose PNG was over the ceiling would be an image
        // clip with no image in it: no thumbnail, a broken viewer, and a preview that reads
        // "PNG image" over a row that pastes text.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(1_000));
        h.clipboard
            .set_contents(&[("public.png", vec![7u8; 2_000]), (UTI_TEXT, b"a caption".to_vec())]);

        let outcome = h.capture().unwrap();
        let clip = outcome.clip().expect("the caption is still a copy");

        assert_eq!(clip.kind, ClipKind::Text);
        assert_eq!(clip.preview_text, "a caption");
    }

    #[test]
    fn a_copy_within_both_limits_carries_no_dropped_types() {
        // The ordinary case must be untouched: no new key in `meta`, no refusal.
        let h = Harness::new();
        h.clipboard
            .set_contents(&[("public.png", png_bytes(8, 8)), (UTI_TEXT, b"caption".to_vec())]);

        let outcome = h.capture().unwrap();
        let clip = outcome.clip().expect("stored");

        assert_eq!(clip.flavors.len(), 2);
        assert!(clip.meta.get("droppedFlavors").is_none());
    }

    #[test]
    fn a_refusal_maps_to_its_own_event() {
        // Not `clip:added`: there is no clip, and a row-less `clip:added` would be the
        // appear-and-vanish TKT-057 describes.
        let h = Harness::new();
        h.set(MAX_TOTAL, json!(1));
        h.clipboard.set_text("too big for a one-byte budget");

        let outcome = h.capture().unwrap();

        assert_eq!(outcome.event_name(), "capture:refused");
        assert!(outcome.clip().is_none());
    }

    // ── what a size refusal must never overrule ──────────────────────────
    //
    // A copy already in the history needs no room, and a copy the user asked Dibs never to
    // record must stay silent. A first version of the size limits refused before either was
    // checked — its over-room plain text was never read, so there was nothing to hash or
    // match — and the verifier's probes B, B2, C, C2 and E reproduced every case below.

    fn deduped_into(outcome: Option<CaptureOutcome>, id: &str) -> Clip {
        match outcome {
            Some(CaptureOutcome::Deduped { clip }) if clip.id == id => clip,
            other => panic!("a re-copy of {id} was not deduped into it: {other:?}"),
        }
    }

    #[test]
    fn a_recopy_of_a_pinned_clip_is_deduped_even_when_pins_fill_the_budget() {
        // Probe B. The pins leave 50 bytes of room, and the copy is the 100-byte pinned clip
        // itself. Refused, the banner told the user to raise the budget or unpin something, for
        // a copy that needed no room at all.
        let h = Harness::new();
        let body = "x".repeat(100);
        h.clipboard.set_text(&body);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::set_pinned(&h.store, &id, true).unwrap();
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 50, &body, false)));

        h.clipboard.set_text(&body);
        let clip = deduped_into(h.capture(), &id);

        assert_eq!(clip.copy_count, 2);
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }

    #[test]
    fn a_recopy_is_deduped_after_the_budget_has_shrunk_below_it() {
        // Probe B2. Kept under a roomy budget, then pins grew and the budget fell, so the
        // 200-byte copy no longer fits the 190 bytes of room — and it does not have to.
        let h = Harness::new();
        let body = "y".repeat(200);
        h.clipboard.set_text(&body);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        let pin = seed_text(&h, "pinned", 90, "2026-10-13T10:00:00Z");
        clips::set_pinned(&h.store, &pin, true).unwrap();
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 190, &body, false)));

        h.clipboard.set_text(&body);
        deduped_into(h.capture(), &id);
    }

    #[test]
    fn a_recopy_of_a_hidden_clip_is_deduped_and_announces_nothing_about_it() {
        // Probe E. A hidden clip copied again from an app that does not mark it concealed. The
        // banner a refusal draws prints the copy's exact length, which is the one fact the
        // preview pane withholds from a hidden clip.
        let h = Harness::new();
        let secret = "s".repeat(100);
        h.clipboard.set_text(&secret);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        clips::set_secret(&h.store, &id, true).unwrap();
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 50, &secret, false)));
        h.app.set_frontmost("com.apple.Notes", "Notes");

        h.clipboard.set_text(&secret);
        deduped_into(h.capture(), &id);
    }

    #[test]
    fn a_copy_the_user_asked_never_to_record_stays_silent_even_when_it_is_too_large_to_keep() {
        // Probes C and C2. The ignore patterns decide before the size limits do. Refused first,
        // a key matching `^sk-live-` reached the screen with its app, time and exact length, and
        // reached the persistent log at info — for text the user had asked never to record.
        let h = Harness::new();
        h.set(MAX_TOTAL, json!(100));
        h.set("clipboard.ignoredRegexps", json!(["^sk-live-"]));
        let pin = seed_text(&h, "pinned", 100, "2026-10-13T10:00:00Z");
        clips::set_pinned(&h.store, &pin, true).unwrap();
        h.app.set_frontmost("com.example.Vault", "Vault");
        h.clipboard
            .set_text(&format!("sk-live-{}", "0".repeat(2_000)));

        // Through `diagnostics::test_logs`, so "nothing was logged" cannot be true merely
        // because another thread cached these callsites as unwanted.
        let (outcome, text) =
            crate::diagnostics::test_logs::capture(tracing::Level::INFO, || h.capture());

        assert!(outcome.is_none(), "an ignored copy produced {outcome:?}");
        assert_eq!(text, "", "an ignored copy reached the log at info or above");
    }

    #[test]
    fn a_recopy_of_a_stored_image_is_deduped_though_the_room_has_shrunk_below_it() {
        // The same rule with no plain text. The PNG is inside the per-type ceiling, so it is read
        // and hashed whatever room the budget leaves, and it bumps the clip it already is.
        let h = Harness::new();
        let png = vec![7u8; 2_000];
        h.clipboard.set_contents(&[("public.png", png.clone())]);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        let pin = seed_text(&h, "pinned", 1_000, "2026-10-13T10:00:00Z");
        clips::set_pinned(&h.store, &pin, true).unwrap();
        h.set(MAX_TOTAL, json!(budget_leaving(&h, 1_500, "", true)));

        h.clipboard.set_contents(&[("public.png", png)]);
        deduped_into(h.capture(), &id);
    }

    #[test]
    fn a_recopy_of_an_image_now_over_the_type_ceiling_is_deduped_against_the_clip_that_holds_it() {
        // Stored before the ceiling was lowered, copied again after. Every type is over it, so
        // as a new copy this would be refused; the history holds a PNG of exactly this size, so
        // it is read once — to hash, never to store — and bumps that clip.
        let h = Harness::new();
        let png = vec![7u8; 2_000];
        h.clipboard.set_contents(&[("public.png", png.clone())]);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        h.set(MAX_FLAVOR, json!(1_000));

        h.clipboard.set_contents(&[("public.png", png)]);
        deduped_into(h.capture(), &id);
    }

    #[test]
    fn a_type_over_the_ceiling_is_read_to_dedupe_only_when_the_history_holds_one_its_size() {
        // The guard on that read. The PNG would be the dedupe identity but is over the ceiling,
        // and nothing stored is a PNG of its size, so it is never copied out; the TIFF inside
        // the ceiling identifies the copy instead.
        let h = Harness::new();
        h.set(MAX_FLAVOR, json!(1_000));
        h.clipboard
            .set_contents(&[("public.png", vec![7u8; 2_000]), ("public.tiff", vec![9u8; 500])]);

        h.capture().expect("the TIFF is still a copy");

        assert_eq!(h.clipboard.bytes_handed_out(), 500, "the over-ceiling PNG was copied out");
    }

    #[test]
    fn a_clips_identity_does_not_depend_on_an_unrelated_clip_being_in_the_history() {
        // Verifier probe F. The copy's PNG is over the ceiling, and an *unrelated* stored PNG of
        // the same length made the guarded read fire, so the copy was stored under the hash of a
        // PNG it did not keep. Once the unrelated clip was deleted that read no longer fired,
        // the same copy hashed to its TIFF instead, and got a second row. A new clip is now
        // always stored under the hash of what was actually read; the wider hash only looks up.
        let h = Harness::new();
        h.clipboard.set_contents(&[("public.png", vec![1u8; 2_000])]);
        let unrelated = h.capture().unwrap().clip().unwrap().id.clone();
        h.set(MAX_FLAVOR, json!(1_000));
        let copy = [("public.png", vec![2u8; 2_000]), ("public.tiff", vec![9u8; 500])];
        h.clipboard.set_contents(&copy);
        let id = h.capture().unwrap().clip().unwrap().id.clone();
        assert_eq!(clips::delete(&h.store, &unrelated).unwrap().removed(), 1);

        h.clipboard.set_contents(&copy);
        deduped_into(h.capture(), &id);

        assert_eq!(clips::count(&h.store).unwrap(), 1, "the same copy got a second row");
    }

    #[test]
    fn a_stored_flavour_of_the_same_size_but_other_bytes_is_not_a_duplicate() {
        // Size is only the reason to look; the hash is the identity. A different image that
        // happens to be as long as a stored one is still a new copy, and here a refused one.
        let h = Harness::new();
        h.clipboard.set_contents(&[("public.png", vec![7u8; 2_000])]);
        h.capture().unwrap();
        h.set(MAX_FLAVOR, json!(1_000));

        h.clipboard.set_contents(&[("public.png", vec![8u8; 2_000])]);
        let refusal = refusal_of(h.capture());

        assert_eq!(refusal.flavor_limit, Some(1_000));
        assert_eq!(clips::count(&h.store).unwrap(), 1);
    }


    // ── the primary-flavor rule ──────────────────────────────────────────

    #[test]
    fn the_primary_flavor_follows_the_preference_order_not_the_pasteboards() {
        let flavors = vec![
            ("public.png".to_string(), b"png".to_vec()),
            ("public.rtf".to_string(), b"rtf".to_vec()),
            (UTI_TEXT.to_string(), b"text".to_vec()),
        ];

        assert_eq!(primary_flavor(&flavors).0, UTI_TEXT);
    }

    #[test]
    fn an_unrecognised_flavor_can_still_be_primary_when_it_is_all_there_is() {
        // Nothing must be unhashable: a clip with only an app-private UTI that
        // the user explicitly enabled still needs a dedupe key.
        let flavors = vec![("com.acme.custom".to_string(), b"bytes".to_vec())];

        assert_eq!(primary_flavor(&flavors).0, "com.acme.custom");
    }

    #[test]
    fn truncation_leaves_short_strings_untouched() {
        assert_eq!(truncate_on_char_boundary("short", 4096), "short");
        assert_eq!(truncate_on_char_boundary("ééé", 5), "éé");
    }

    #[test]
    fn truncation_is_a_valid_maximal_prefix_at_every_unicode_byte_boundary() {
        for text in [
            "éİı cafe\u{301}",
            "日本語 한글",
            "👨\u{200d}👩\u{200d}👧\u{200d}👦✨",
            "مرحبا بالعالم",
            "ＡＢＣ ｶﾞ",
        ] {
            for max in 0..=text.len() + 2 {
                let cut = truncate_on_char_boundary(text, max);
                assert!(cut.len() <= max, "{text:?} at {max}");
                assert!(text.starts_with(cut), "{text:?} at {max}");
                if cut.len() < text.len() {
                    let next = text[cut.len()..].chars().next().unwrap().len_utf8();
                    assert!(cut.len() + next > max, "{text:?} left a whole character unused at {max}");
                }
            }
        }
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png
    }

    /// `record_import`, the entry another clipboard manager's history comes in by (`import::run`).
    /// Each test is one of the things an import must never do to what the user already had.
    mod import_mode {
        use super::*;

        fn import(h: &Harness, copied_at: &str) -> Option<CaptureOutcome> {
            let provenance = json!({"from": "maccy", "batch": "b1"});
            record_import(
                &h.clipboard,
                &h.app,
                &h.store,
                &h.settings,
                h.dir.path(),
                &Imported { copied_at, provenance: &provenance, no_room: false },
            )
            .unwrap()
        }

        fn import_with_no_room(h: &Harness) -> Option<CaptureOutcome> {
            let provenance = json!({"from": "maccy", "batch": "b1"});
            record_import(
                &h.clipboard,
                &h.app,
                &h.store,
                &h.settings,
                h.dir.path(),
                &Imported { copied_at: "2024-03-01T10:00:00Z", provenance: &provenance, no_room: true },
            )
            .unwrap()
        }

        fn last_copied_at(h: &Harness, id: &str, at: &str) {
            h.store
                .conn()
                .execute("UPDATE clips SET last_copied_at = ?2 WHERE id = ?1", rusqlite::params![id, at])
                .unwrap();
        }

        #[test]
        fn an_imported_item_is_stamped_with_the_time_the_other_app_recorded() {
            // Stamped "now", a year of Maccy's history arrived as one minute's copies, every one
            // newest, ahead of everything the user had copied here.
            let h = Harness::new();
            h.clipboard.set_text("from last spring");

            let clip = import(&h, "2024-03-01T10:00:00Z").unwrap().clip().unwrap().clone();

            assert_eq!(clip.first_copied_at, "2024-03-01T10:00:00Z");
            assert_eq!(clip.last_copied_at, "2024-03-01T10:00:00Z");
        }

        #[test]
        fn an_imported_item_already_here_is_left_exactly_as_it_was() {
            // A bump would move a clip the user copied last month to the top of the list, and
            // count a copy nobody made — once for every time the import is run again.
            let h = Harness::new();
            h.clipboard.set_text("hello");
            let id = h.capture().unwrap().clip().unwrap().id.clone();
            last_copied_at(&h, &id, "2025-01-01T00:00:00Z");

            let clip = deduped_into(import(&h, "2024-03-01T10:00:00Z"), &id);

            assert_eq!(clip.copy_count, 1);
            assert_eq!(clip.last_copied_at, "2025-01-01T00:00:00Z");
            let stored = clips::get(&h.store, &id).unwrap().unwrap();
            assert_eq!(stored.copy_count, 1);
            assert_eq!(stored.last_copied_at, "2025-01-01T00:00:00Z");
        }

        #[test]
        fn an_imported_item_never_brings_back_a_clip_deleted_here() {
            // The user deleted it here on purpose. Maccy still holding it is not a copy, and a
            // revive would put it back on the list with its name and pin.
            let h = Harness::new();
            h.clipboard.set_text("gone");
            let id = h.capture().unwrap().clip().unwrap().id.clone();
            clips::delete(&h.store, &id).unwrap();
            let before = clips::count(&h.store).unwrap();

            assert!(import(&h, "2024-03-01T10:00:00Z").is_none());

            let deleted: Option<String> = h
                .store
                .conn()
                .query_row("SELECT deleted_at FROM clips WHERE id = ?1", [&id], |r| r.get(0))
                .unwrap();
            assert!(deleted.is_some(), "the import brought back a clip deleted here");
            assert_eq!(clips::count(&h.store).unwrap(), before);
        }

        #[test]
        fn an_import_never_evicts_a_clip_that_was_here() {
            // A copy's room is the budget less the pins, because it may evict the rest. An
            // import's is the budget less everything held: it never takes a clip the user had to
            // make room for one they had elsewhere.
            let h = Harness::new();
            h.clipboard.set_text(&"a".repeat(32 * 1024));
            let here = h.capture().unwrap().clip().unwrap().id.clone();
            let held = clips::total_bytes(&h.store).unwrap();
            h.set("clipboard.maxTotalBytes", json!(held + 10));
            h.clipboard.set_text(&"b".repeat(4 * 1024));

            match import(&h, "2024-03-01T10:00:00Z") {
                Some(CaptureOutcome::Refused { refusal }) => assert!(refusal.total_limit.is_some()),
                other => panic!("an import with no room was {other:?}"),
            }
            assert!(clips::get(&h.store, &here).unwrap().is_some(), "the import evicted a clip that was here");

            h.set("clipboard.maxTotalBytes", json!(held + 1024 * 1024));
            match import(&h, "2024-03-01T10:00:00Z") {
                Some(CaptureOutcome::Inserted { evicted, trim_notice, .. }) => {
                    assert!(evicted.is_empty());
                    assert!(trim_notice.is_none());
                }
                other => panic!("an import with room was {other:?}"),
            }
            assert!(clips::get(&h.store, &here).unwrap().is_some());
        }

        #[test]
        fn an_import_past_the_history_count_evicts_nothing_itself() {
            // The count is the caller's to keep (`import::plan`): a pass here would take the
            // oldest clip that was here to make room for one brought from elsewhere.
            let h = Harness::new();
            h.set("clipboard.historySize", json!(1));
            h.clipboard.set_text("here first");
            let here = h.capture().unwrap().clip().unwrap().id.clone();
            h.clipboard.set_text("brought");

            match import(&h, "2027-01-01T00:00:00Z") {
                Some(CaptureOutcome::Inserted { evicted, .. }) => assert!(evicted.is_empty()),
                other => panic!("the import was {other:?}"),
            }
            assert!(clips::get(&h.store, &here).unwrap().is_some(), "the import evicted a clip that was here");
        }

        #[test]
        fn an_import_with_no_room_still_finds_what_is_here_and_stores_nothing_new() {
            // Review I3. Past the history's count, an item already here is "already here", not
            // "no room": the report must not send the user to raise a limit that would bring
            // nothing. And nothing new is stored, whatever the byte budget says.
            let h = Harness::new();
            h.clipboard.set_text("here already");
            let id = h.capture().unwrap().clip().unwrap().id.clone();

            h.clipboard.set_text("here already");
            deduped_into(import_with_no_room(&h), &id);
            h.clipboard.set_text("something new");
            match import_with_no_room(&h) {
                Some(CaptureOutcome::Refused { refusal }) => {
                    assert!(refusal.flavor_limit.is_none());
                    assert!(refusal.total_limit.is_some());
                }
                other => panic!("a new item with no room was {other:?}"),
            }
            assert_eq!(clips::count(&h.store).unwrap(), 1);
        }

        #[test]
        fn an_imported_password_is_dropped_before_a_byte_is_read() {
            // Spec §7.1 for imports: Clipy keeps concealed copies by default, and its type list
            // says so. The gate reads that list, so not a byte of the password is handed over.
            let h = Harness::new();
            h.clipboard.set_concealed("hunter2");

            assert!(import(&h, "2024-03-01T10:00:00Z").is_none());

            assert_eq!(h.clipboard.bytes_handed_out(), 0);
            assert_eq!(clips::count(&h.store).unwrap(), 0);
        }

        #[test]
        fn imports_never_consume_or_mutate_the_system_pasteboard_registry() {
            let _guard = crate::self_write::serialise_tests();
            let h = Harness::new();
            crate::self_write::write(
                &h.store,
                &h.clipboard,
                &[(UTI_TEXT.to_owned(), b"pending real write".to_vec())],
                crate::self_write::WriteProvenance::default(),
            )
            .unwrap();
            let count = h.clipboard.change_count();
            let types = h.clipboard.types();

            let imported = import(&h, "2024-03-01T10:00:00Z");
            assert!(imported.is_some());
            assert_eq!(
                crate::self_write::capture_decision(&h.clipboard, count, &types),
                crate::self_write::OwnWriteDecision::Refuse,
                "record_import consumed the live pasteboard's exact suppression registration"
            );
        }

        #[test]
        fn an_imported_item_carrying_dibs_private_marker_is_recorded_normally() {
            let h = Harness::new();
            h.clipboard.set_contents(&[
                (UTI_TEXT, b"replayed from another clipboard manager".to_vec()),
                (crate::self_write::OWN_WRITE_UTI, Vec::new()),
            ]);

            let Some(CaptureOutcome::Inserted { clip, .. }) = import(&h, "2024-03-01T10:00:00Z")
            else {
                panic!("the imported marked item was dropped")
            };
            assert_eq!(clip.preview_text, "replayed from another clipboard manager");
        }

        #[test]
        fn an_imported_item_from_an_ignored_app_is_not_recorded() {
            let h = Harness::new();
            h.set(KEY_IGNORED_APPS, json!(["com.apple.Passwords"]));
            let app = FakeFocusedApp::with_app("com.apple.Passwords", "Passwords");
            h.clipboard.set_text("a password the other app kept");
            let provenance = json!({"from": "maccy", "batch": "b1"});

            let outcome = record_import(
                &h.clipboard,
                &app,
                &h.store,
                &h.settings,
                h.dir.path(),
                &Imported { copied_at: "2024-03-01T10:00:00Z", provenance: &provenance, no_room: false },
            )
            .unwrap();

            assert!(outcome.is_none());
            assert_eq!(clips::count(&h.store).unwrap(), 0);
        }

        #[test]
        fn an_imported_item_carries_where_it_came_from() {
            // What Undo this import finds its clips by.
            let h = Harness::new();
            h.clipboard.set_text("from Maccy");

            let clip = import(&h, "2024-03-01T10:00:00Z").unwrap().clip().unwrap().clone();

            assert_eq!(clip.meta["imported"], json!({"from": "maccy", "batch": "b1"}));
            let stored = clips::get(&h.store, &clip.id).unwrap().unwrap();
            assert_eq!(stored.meta["imported"], json!({"from": "maccy", "batch": "b1"}));
        }

        #[test]
        fn an_import_never_unhides_a_hidden_clip() {
            let h = Harness::new();
            h.clipboard.set_text("my passport number");
            let id = h.capture().unwrap().clip().unwrap().id.clone();
            clips::set_secret(&h.store, &id, true).unwrap();

            let clip = deduped_into(import(&h, "2024-03-01T10:00:00Z"), &id);

            assert!(clips::is_secret(&clip));
            assert!(clips::is_secret(&clips::get(&h.store, &id).unwrap().unwrap()));
        }

        #[test]
        fn an_import_does_not_re_key_a_captioned_image_stored_under_its_caption() {
            // A copy re-keys such a row and bumps it (`clips::adopt_captioned_image`). An import
            // changes nothing that was here — but it must still find the row, or the picture
            // comes in a second time beside it.
            let h = Harness::new();
            let png = png_bytes(4, 4);
            let id = captioned_image_from_before(&h, &png, "x");
            let hash = clips::get(&h.store, &id).unwrap().unwrap().hash;
            h.clipboard.set_contents(&[("public.png", png), (UTI_TEXT, b"x".to_vec())]);

            let clip = deduped_into(import(&h, "2024-03-01T10:00:00Z"), &id);

            assert_eq!(clip.hash, hash);
            let stored = clips::get(&h.store, &id).unwrap().unwrap();
            assert_eq!(stored.hash, hash, "the import re-keyed a row that was here");
            assert_eq!(stored.copy_count, 1);
            assert_eq!(clips::count(&h.store).unwrap(), 1, "the picture came in twice");
        }

        /// What a copy through `clipboard.concealedTypeExceptions` puts on the pasteboard: the
        /// text, and the marker the exception let in.
        fn concealed_but_excepted(h: &Harness, flavours: &[(&str, Vec<u8>)]) {
            h.set(crate::capture::filter::KEY_CONCEALED_EXCEPTIONS, json!(["com.apple.Safari"]));
            let mut all = flavours.to_vec();
            all.push((crate::platform::CONCEALED_UTIS[0], Vec::new()));
            h.clipboard.set_contents(&all);
        }

        #[test]
        fn an_import_an_exception_let_in_marks_the_clip_already_here_and_moves_nothing() {
            // S-PRIV's rule, for an import: a copy its app marked concealed and an exception let
            // in marks the row it lands on, wherever it lands, so sync keeps that row on this Mac
            // (`capture::secrecy::Uncertain::MarkedConcealed`). Unmarked, the row the import found
            // went on syncing what the other app knew was private. The mark is all that changes:
            // no bump, no new time.
            let h = Harness::new();
            h.clipboard.set_text("the same words");
            let id = h.capture().unwrap().clip().unwrap().id.clone();
            last_copied_at(&h, &id, "2025-01-01T00:00:00Z");
            concealed_but_excepted(&h, &[(UTI_TEXT, b"the same words".to_vec())]);

            let clip = deduped_into(import(&h, "2024-03-01T10:00:00Z"), &id);

            assert!(crate::capture::secrecy::marked_concealed(&clip.meta), "the import returned it unmarked");
            let stored = clips::get(&h.store, &id).unwrap().unwrap();
            assert!(crate::capture::secrecy::marked_concealed(&stored.meta), "the mark was not stored");
            assert_eq!(stored.copy_count, 1);
            assert_eq!(stored.last_copied_at, "2025-01-01T00:00:00Z");
        }

        #[test]
        fn an_import_an_exception_let_in_marks_a_captioned_image_it_finds_and_re_keys_nothing() {
            // The same rule at (b): the picture is found under its caption, left under it, and
            // marked.
            let h = Harness::new();
            let png = png_bytes(4, 4);
            let id = captioned_image_from_before(&h, &png, "x");
            let hash = clips::get(&h.store, &id).unwrap().unwrap().hash;
            concealed_but_excepted(&h, &[("public.png", png), (UTI_TEXT, b"x".to_vec())]);

            let clip = deduped_into(import(&h, "2024-03-01T10:00:00Z"), &id);

            assert!(crate::capture::secrecy::marked_concealed(&clip.meta), "the import returned it unmarked");
            let stored = clips::get(&h.store, &id).unwrap().unwrap();
            assert!(crate::capture::secrecy::marked_concealed(&stored.meta), "the mark was not stored");
            assert_eq!(stored.hash, hash, "the import re-keyed a row that was here");
            assert_eq!(stored.copy_count, 1);
        }

        #[test]
        fn a_copy_still_bumps_and_evicts_as_before() {
            // The control: the import's branches are the import's, and a re-copy is still one.
            let h = Harness::new();
            h.set("clipboard.historySize", json!(1));
            h.clipboard.set_text("again");
            h.capture().unwrap();
            h.clipboard.set_text("again");

            let clip = h.capture().unwrap().clip().unwrap().clone();
            assert_eq!(clip.copy_count, 2);

            h.clipboard.set_text("and something new");
            match h.capture() {
                Some(CaptureOutcome::Inserted { evicted, .. }) => assert_eq!(evicted, vec![clip.id]),
                other => panic!("a new copy past the count was {other:?}"),
            }
        }
    }
}
