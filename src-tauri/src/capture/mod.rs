//! Clipboard capture — spec §7.1.
//!
//! The pipeline is deliberately split into four modules along the seam that
//! matters most: **what may be captured** is decided before **what is read**.
//!
//! - [`filter`] — the privacy gate. Decides from the *type list and the source
//!   app alone*, so it is structurally incapable of needing clip data.
//! - [`classify`] — turns bytes that survived the gate into a [`ClipKind`] plus
//!   the per-kind `meta` the UI renders from.
//! - [`limits`] — how large a copy may be: which of its types to keep under
//!   `clipboard.maxFlavorBytes`, and whether it can fit `clipboard.maxTotalBytes`
//!   at all. Pure, and decided from lengths before anything is stored.
//! - [`pipeline`] — [`pipeline::capture_once`], spec §7.1 steps 1–8 in order.
//! - [`poller`] — the 200 ms `changeCount` loop that drives it.
//! - [`thumbnail`] — one of the two things here that decode pixels, reached only from
//!   [`classify::extract_meta`] and therefore only after the gate has cleared
//!   the flavor. Its header explains why a decoder on this path is bounded
//!   rather than forbidden.
//! - [`rebuild`] — the other: whether a copy's TIFF is exactly what AppKit rebuilds from the
//!   PNG beside it, so the clip stores the PNG alone, and the paste that puts the rebuild back.
//!   It decodes at step 5b, after the gate and after the dedupe, from bytes the gate cleared.
//!
//! [`ClipKind`]: crate::contracts::ClipKind
//!
//! Why the split is load-bearing: a clipboard manager leaks a password vault by
//! reading pasteboard bytes and *then* deciding whether it was allowed to. Because
//! [`filter::should_capture`] takes only `(&[String], Option<&AppInfo>, &Settings)`,
//! there is no signature through which clip data could reach it, and
//! `tests/privacy.rs` asserts `FakeClipboard::read_call_count() == 0` for every
//! password manager's flavor set.
//!
//! [`AppInfo`]: crate::platform::AppInfo
//! [`Settings`]: crate::settings::Settings

pub mod classify;
pub mod filter;
pub mod limits;
pub mod pipeline;
pub mod poller;
pub mod provenance;
pub mod reach;
pub mod rebuild;
pub mod secrecy;
pub mod thumbnail;

pub use classify::classify;
pub use filter::{should_capture, CaptureDecision, ContentDecision, RejectReason};
pub use pipeline::{capture_change, capture_observed_change, capture_once, record_generated, record_import, CaptureError, CaptureOutcome, Imported};
pub use poller::{CounterObservation, PollerConfig, PollerHandle};
