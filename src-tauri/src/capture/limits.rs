//! How large a copy may be — decided from sizes, before a byte is stored.
//!
//! Two limits, and they answer different questions:
//!
//! | Setting | Bounds | Fires when | Then |
//! |---|---|---|---|
//! | `clipboard.maxFlavorBytes` | one clipboard type of one copy | that type is larger than it | the type is not kept; the copy keeps its others |
//! | `clipboard.maxTotalBytes` | the whole history | the copy cannot fit even with every unpinned clip gone | types are shed largest-first; a copy that still cannot fit is refused, and the user is told |
//!
//! **Plain text is never cut and never shed** (`DIBS-065`, *"a copy of any size is kept in
//! full"*). Its rendition is the one a paste reproduces, so keeping part of it would be a
//! corrupted copy that looks like a successful one. The per-type ceiling therefore does not
//! apply to it at all, and the only thing that can stop it is the user's own total budget —
//! in which case the copy is refused **whole**, never truncated.
//!
//! ## Why a copy is refused rather than stored and then evicted (`TKT-057`)
//!
//! Before this module, a copy larger than `clipboard.maxTotalBytes` was inserted and then
//! deleted by the eviction pass its own capture triggered — after that pass had deleted every
//! other unpinned clip trying to make room. The row appeared and vanished, nothing was said, and
//! the only remedy was setting the budget to `0`. Three shapes were on the table:
//!
//! - **Exempt the newest.** Keeps the copy, but only by deleting the rest of the history to make
//!   room it still does not fit in — and the next copy evicts it anyway, because it is then the
//!   oldest unpinned clip. Data loss moved one copy later, with the history wiped first.
//! - **Keep today's behaviour and say so.** Still deletes everything; telling the user does not
//!   give them their clips back.
//! - **Refuse up front, and say so.** Chosen. Nothing is deleted, the user is told before they go
//!   looking, and the message carries the budget that would have kept it.
//!
//! "Up front" means before anything is stored or evicted — and **after** the copy has been
//! deduped and checked against `clipboard.ignoredRegexps`. A copy already in the history needs
//! no room (it bumps the clip it is), and a copy the user asked never to record must stay
//! silent; a refusal that ran first overruled both, telling the user to raise a budget for a
//! pinned clip they had just copied again, and announcing a matched key with its app, time and
//! length. So [`plan`] is pure and decides early, and the pipeline acts on its refusal last.
//!
//! "Fits" is measured in the byte budget's own measure, a clip's cost (`store::cost`): the copy's
//! cost must fit the **room**, the budget less what pinned clips cost it, because eviction never
//! removes a pin (`DIBS-080`) and so that part of the budget can never be freed for a new copy.
//! Costs add, so a copy that fits the room fits once every other unpinned clip is gone — exactly,
//! which no margin made true while the budget measured pages. A history whose pins alone exceed
//! the budget used to delete every new copy silently; it now refuses each one and says why.
//!
//! The plan decides from lengths, before the copy's preview and metadata exist, so it charges
//! the copy an estimate of those ([`copy_overhead`]) — exact for the text, an upper bound for the
//! metadata. The pipeline checks the copy's exact cost once they are built and before anything
//! is written (`store::clips::predicted_cost`), and refuses one the estimate let through.
//!
//! ## What "before a byte is stored" can and cannot mean on macOS
//!
//! `NSPasteboard` has no way to ask how large a type is without fetching it: `types` returns
//! names, `NSPasteboardItem` offers only `dataForType:`/`stringForType:`/`propertyListForType:`,
//! and `detectMetadataForTypes:` (macOS 15.4) reports a content type and nothing about size. So
//! the transfer from the pasteboard server — and, for promised data, the source app encoding it
//! — is the price of learning the number. What [`crate::platform::Clipboard::read_at_most`]
//! avoids is everything after it: copying the bytes into Rust, hashing, decoding a thumbnail and
//! writing a blob. An over-limit type is measured, then dropped.
//!
//! The decision is the pure [`plan`], so every rule above is a unit test with no pasteboard.

use crate::capture::classify::UTI_TEXT;
use crate::contracts::{INLINE_BLOB_MAX_BYTES, PREVIEW_TEXT_MAX_BYTES};
use crate::settings::Settings;
use crate::store::{clips, cost};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, Mutex};
use ts_rs::TS;

/// `clipboard.maxFlavorBytes` — the per-type ceiling.
pub const KEY_MAX_FLAVOR_BYTES: &str = "clipboard.maxFlavorBytes";
/// `clipboard.maxTotalBytes` — the history's total budget, owned by `DIBS-079`.
pub const KEY_MAX_TOTAL_BYTES: &str = "clipboard.maxTotalBytes";

/// Whether a clipboard type is exempt from the per-type ceiling, and therefore never shed.
///
/// Only the plain text. Rich text (`public.rtf`, `public.html`) is a *formatting* of the same
/// characters, and a 300 MB RTF beside its plain text loses the formatting and keeps every
/// character — which is what `DIBS-065` promises. Exempting it too would leave a whole web page's
/// HTML unbounded, which is the stall this module exists to prevent.
pub fn is_kept_whole(uti: &str) -> bool {
    uti == UTI_TEXT
}

/// The limits one copy is measured against, resolved once per capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyLimits {
    /// `clipboard.maxFlavorBytes`. `None` is the setting's `0`, "no limit".
    pub per_flavor: Option<u64>,
    /// `clipboard.maxTotalBytes`. `None` is the setting's `0`, "unlimited".
    pub total: Option<u64>,
    /// What pinned clips and clips on boards cost the budget, which no eviction pass can free
    /// (`store::clips::pinned_bytes`).
    pub pinned: u64,
    /// What the copy costs beyond its flavours' own charges ([`flavor_charge`]) — its row,
    /// preview, metadata and index entry ([`copy_overhead`]). Once every other unpinned clip is
    /// gone these are still there, so they are no room.
    pub overhead: u64,
}

impl CopyLimits {
    /// Neither limit — what a `0` in both settings means.
    pub const UNLIMITED: Self = Self {
        per_flavor: None,
        total: None,
        pinned: 0,
        overhead: 0,
    };

    /// Read both settings. `pinned` comes from the store, because only it knows
    /// (`store::clips::pinned_bytes`), and `overhead` from the copy ([`copy_overhead`]).
    ///
    /// A negative or absent value is "no limit", the same `.max(0)` the eviction policy applies,
    /// so a hand-edited `settings.json` cannot wrap into a tiny ceiling.
    pub fn from_settings(settings: &Settings, pinned: u64, overhead: u64) -> Self {
        let limit = |key| {
            let value = settings.get_i64(key).unwrap_or(0);
            (value > 0).then_some(value as u64)
        };
        Self {
            per_flavor: limit(KEY_MAX_FLAVOR_BYTES),
            total: limit(KEY_MAX_TOTAL_BYTES),
            pinned,
            overhead,
        }
    }

    /// What a new copy's flavours may cost at most ([`flavor_charge`]): the budget less what
    /// eviction can never free — the pins, and the copy's own overhead.
    ///
    /// Saturating, so pins larger than the whole budget leave **no** room rather than wrapping
    /// into an enormous amount of it.
    pub fn room(&self) -> Option<u64> {
        self.unpinned_room()
            .map(|left| left.saturating_sub(self.overhead))
    }

    /// What a whole clip may cost at most: the budget less the pins. A copy whose exact cost
    /// fits this fits once every other unpinned clip is gone, because costs add.
    pub fn unpinned_room(&self) -> Option<u64> {
        self.total.map(|total| total.saturating_sub(self.pinned))
    }

    /// The most bytes of `uti` worth copying out of the pasteboard: the per-type ceiling, and
    /// for plain text no bound at all.
    ///
    /// Only the ceiling, never the room. Whether a copy fits the room is decided *after* it has
    /// been deduped and checked against the ignore patterns, and both of those need bytes: a
    /// re-copy of a clip already in the history needs no room and must bump that clip, and a
    /// copy matching `clipboard.ignoredRegexps` must stay silent rather than reach a size
    /// banner. Bounding the read by the room left both with nothing to hash or match, so a
    /// pinned clip copied again was refused with a remedy for bytes it did not need, and an
    /// ignored key was announced with its app, time and length.
    ///
    /// Plain text is read whole because it is the type the identity and the patterns are both
    /// computed on, and `DIBS-065` keeps it whole anyway. Any other type over the ceiling is
    /// dropped by [`plan`] whatever else happens, so reading it would be a copy made to be
    /// thrown away — the one exception is the dedupe identity, which the pipeline reads only
    /// when the history already holds a flavour of exactly that type and length.
    pub fn read_bound(&self, uti: &str) -> u64 {
        if is_kept_whole(uti) {
            u64::MAX
        } else {
            self.per_flavor.unwrap_or(u64::MAX)
        }
    }
}

/// One flavour's cost to the byte budget (`store::cost::flavor`): its bytes and the row that holds
/// them or names their file, which [`INLINE_BLOB_MAX_BYTES`] decides as
/// `capture::pipeline::store_flavors` does.
pub fn flavor_charge(bytes: u64) -> u64 {
    cost::flavor(bytes, bytes >= INLINE_BLOB_MAX_BYTES)
}

/// What a copy costs beyond its flavours' own charges, estimated from what the plan knows — its
/// text, and whether it carries an image or files — before its preview and metadata are built.
///
/// The preview and the index's body are the text's, exactly as `clips::insert` will store them
/// (`clips::index_body_len`), so a text copy's estimate is exact but for its metadata. The
/// metadata is bounded: [`META_GUESS_BYTES`] for the fields every copy gets, the largest
/// thumbnail (`thumbnail::MAX_DATA_URL_BYTES`) for an image, and `paths` for files: the bytes
/// `classify` lists their paths from — the file URLs, or the text for a copy with none
/// (`classify::file_meta_paths`), and 0 for a copy with no files. A URL is at least seven bytes
/// longer than the path it decodes to, which pays for the path's quotes and comma in the list.
/// A copy with no text gets a synthesized preview of at most [`PREVIEW_GUESS_BYTES`], which is
/// its index body too.
///
/// It was the text for files, when the paths were listed from the text. They are listed from the
/// URLs now, and Finder's text is the files' names, so the text would have been an estimate
/// below what it bounds.
///
/// High rather than low on purpose: a copy the estimate refuses a few kilobytes early is told the
/// budget that keeps it, and a copy it lets in late is caught by the pipeline's exact check.
pub fn copy_overhead(text: &str, image: bool, paths: u64) -> u64 {
    let (preview, body) = if text.trim().is_empty() {
        (PREVIEW_GUESS_BYTES, PREVIEW_GUESS_BYTES)
    } else {
        let mut end = text.len().min(PREVIEW_TEXT_MAX_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        (end as u64, clips::index_body_len("{}", Some(text.as_bytes()), ""))
    };
    let thumbnail = if image {
        crate::capture::thumbnail::MAX_DATA_URL_BYTES as u64
    } else {
        0
    };
    let meta = META_GUESS_BYTES.saturating_add(thumbnail).saturating_add(paths);
    cost::clip(preview, meta, [], body)
}

/// The metadata every copy is stored with, at most — `charCount`, `lineCount`, a link's host, an
/// image's format and dimensions, `richFlavors`, `droppedFlavors`, and a screenshot's
/// `rebuiltFlavors` (about 280 bytes: two digests) or `rebuildRefused` (`capture::rebuild`) —
/// besides a thumbnail and file paths, which [`copy_overhead`] adds for the copies that have them.
pub const META_GUESS_BYTES: u64 = 512;

/// The synthesized preview of a copy with no text — "TIFF image 2880×1800", "file" — at most.
pub const PREVIEW_GUESS_BYTES: u64 = 64;

/// Which limit a type or a copy ran into. The setting it names is the one the user can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum SizeLimit {
    /// `clipboard.maxFlavorBytes`.
    FlavorBytes,
    /// `clipboard.maxTotalBytes`.
    TotalBytes,
}

impl SizeLimit {
    pub fn setting_key(self) -> &'static str {
        match self {
            SizeLimit::FlavorBytes => KEY_MAX_FLAVOR_BYTES,
            SizeLimit::TotalBytes => KEY_MAX_TOTAL_BYTES,
        }
    }
}

/// One clipboard type a stored clip came without, recorded in its `meta.droppedFlavors`.
///
/// On the clip rather than in a banner, because the copy *was* recorded: the row is in the list
/// and pastes, and the place to say what it is missing is the preview pane that already lists
/// its types. A banner per trimmed screenshot would be noise; a silent trim would be §1.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DroppedFlavor {
    pub uti: String,
    /// Its length when it was measured. `number` rather than ts-rs's `bigint` for the reason
    /// `DatabaseRecovery::bytes` gives: serde writes a JSON number.
    #[ts(type = "number")]
    pub bytes: u64,
    pub limit: SizeLimit,
}

/// Why a whole copy was refused — sizes only. Never content: nothing here was read as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeRefusal {
    /// The smallest form of the copy Dibs could have kept: its plain text if it has one,
    /// since that is never cut, and otherwise its smallest type.
    pub bytes: u64,
    /// The per-type ceiling, when every type the copy came in is over it.
    pub flavor_limit: Option<u64>,
    /// The total budget, when even the smallest form cannot fit in the room it leaves.
    pub total_limit: Option<u64>,
    /// What pinned clips hold of that budget.
    pub pinned: u64,
    /// What the copy would have cost beyond its `bytes` — so `pinned + overhead + bytes` is the
    /// smallest budget that keeps it.
    pub overhead: u64,
}

/// What to do with one copy, given every type's measured length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyPlan {
    /// Store the types at these indices of the measured list, in order. Every other index is in
    /// `dropped`, with the limit that took it.
    Keep {
        keep: Vec<usize>,
        dropped: Vec<DroppedFlavor>,
    },
    /// Store nothing, and tell the user.
    Refuse(SizeRefusal),
}

/// Decide which of a copy's types to keep — the whole judgement, pure.
///
/// `measured` is `(uti, length)` for every non-empty type the gate cleared, in pasteboard order.
/// Empty input keeps nothing and refuses nothing; the caller has already decided that is "no
/// copy".
pub fn plan(measured: &[(&str, u64)], limits: &CopyLimits) -> CopyPlan {
    let size_of = |i: usize| measured[i].1;
    // What the room is measured in: a flavour's bytes and its row (`store::cost`).
    let charge_of = |i: usize| flavor_charge(measured[i].1);
    let mut keep: Vec<usize> = Vec::with_capacity(measured.len());
    let mut dropped = Vec::new();

    // 1. The per-type ceiling. Plain text is exempt, so it can never be what empties `keep`.
    for (i, &(uti, bytes)) in measured.iter().enumerate() {
        if !is_kept_whole(uti) && limits.per_flavor.is_some_and(|ceiling| bytes > ceiling) {
            dropped.push(DroppedFlavor {
                uti: uti.to_owned(),
                bytes,
                limit: SizeLimit::FlavorBytes,
            });
        } else {
            keep.push(i);
        }
    }

    if keep.is_empty() && !measured.is_empty() {
        // Every type was over the ceiling. The smallest is the remedy's number — and it may not
        // fit the budget either, in which case the user is told both, not one at a time.
        let smallest = measured.iter().map(|&(_, n)| n).min().unwrap_or(0);
        let charge = flavor_charge(smallest);
        let budget_too = limits.room().is_some_and(|room| charge > room);
        return CopyPlan::Refuse(SizeRefusal {
            bytes: smallest,
            flavor_limit: limits.per_flavor,
            total_limit: if budget_too { limits.total } else { None },
            pinned: limits.pinned,
            overhead: limits.overhead.saturating_add(charge - smallest),
        });
    }

    // 2. The room. Shed the largest sheddable type until the copy fits; plain text is never
    //    shed, and neither is a copy's last type, because an empty row is not a kept copy.
    if let Some(room) = limits.room() {
        let mut size = keep
            .iter()
            .fold(0u64, |sum, &i| sum.saturating_add(size_of(i)));
        let mut charge = keep
            .iter()
            .fold(0u64, |sum, &i| sum.saturating_add(charge_of(i)));
        while charge > room && keep.len() > 1 {
            let Some(at) = keep
                .iter()
                .enumerate()
                .filter(|&(_, &i)| !is_kept_whole(measured[i].0))
                .max_by_key(|&(_, &i)| size_of(i))
                .map(|(at, _)| at)
            else {
                break;
            };
            let i = keep.remove(at);
            size = size.saturating_sub(size_of(i));
            charge = charge.saturating_sub(charge_of(i));
            dropped.push(DroppedFlavor {
                uti: measured[i].0.to_owned(),
                bytes: size_of(i),
                limit: SizeLimit::TotalBytes,
            });
        }

        if charge > room {
            // What is left is the smallest form of the copy: the plain text alone, or the one
            // type largest-first shedding stopped at, which is therefore the smallest.
            return CopyPlan::Refuse(SizeRefusal {
                bytes: size,
                flavor_limit: None,
                total_limit: limits.total,
                pinned: limits.pinned,
                overhead: limits.overhead.saturating_add(charge - size),
            });
        }
    }

    CopyPlan::Keep { keep, dropped }
}

/// A refused copy, as the panel's banner draws it.
///
/// Carried to the webview the way `HotkeyConflict` is (`AGENTS.md` §1.1): a Rust struct, one
/// command, one banner. A copy that disappeared is indistinguishable from a capture that never
/// happened, so the log is not enough — and the banner has to work when the panel is opened
/// minutes later, which is why it names the time and the app rather than saying "your last copy".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct CaptureRefusal {
    /// Its place in this session's refusals, assigned by [`LastRefusal::record`] — `0` until
    /// then. The identity dismissal is keyed on, rather than `at`: `at` has second precision
    /// (`clips::now_iso8601`), so two copies refused in one second shared it, and dismissing
    /// the first would have cleared the second unseen.
    #[ts(type = "number")]
    pub id: u64,
    /// When the copy was refused, ISO 8601 UTC, for the banner to name.
    pub at: String,
    /// The app it was copied from, when the platform could say.
    pub app_name: Option<String>,
    /// [`SizeRefusal::bytes`].
    #[ts(type = "number")]
    pub bytes: u64,
    /// [`SizeRefusal::flavor_limit`]: set when every type was over `clipboard.maxFlavorBytes`.
    /// Raising that setting to at least `bytes` is the remedy.
    #[ts(type = "number | null")]
    pub flavor_limit: Option<u64>,
    /// [`SizeRefusal::total_limit`]: set when the copy could not fit in `clipboard.maxTotalBytes`.
    #[ts(type = "number | null")]
    pub total_limit: Option<u64>,
    /// What pinned clips hold of the budget, so the banner can say why a budget larger than the
    /// copy still could not take it.
    #[ts(type = "number")]
    pub pinned_bytes: u64,
    /// The smallest `clipboard.maxTotalBytes` that would have kept it — `pinned_bytes + bytes`
    /// and the copy's own overhead (`CopyLimits::overhead`), without which a budget raised to
    /// the number named would still refuse it.
    /// Computed here so the number the banner tells the user to type has one home (`TKT-057`
    /// criterion 4: the remedy carries N, and is never "set the budget to 0").
    #[ts(type = "number | null")]
    pub total_needed: Option<u64>,
}

impl CaptureRefusal {
    pub fn new(refusal: SizeRefusal, at: String, app_name: Option<String>) -> Self {
        Self {
            id: 0,
            at,
            app_name,
            bytes: refusal.bytes,
            flavor_limit: refusal.flavor_limit,
            total_limit: refusal.total_limit,
            pinned_bytes: refusal.pinned,
            total_needed: refusal.total_limit.map(|_| {
                refusal
                    .pinned
                    .saturating_add(refusal.overhead)
                    .saturating_add(refusal.bytes)
            }),
        }
    }
}

/// The log line. Sizes and settings only: a refused copy's bytes were never read as text, and
/// the app name is already in every stored clip's attribution.
impl fmt::Display for CaptureRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a copy needing {} bytes was refused", self.bytes)?;
        if let Some(limit) = self.flavor_limit {
            write!(f, "; every type is over {KEY_MAX_FLAVOR_BYTES} = {limit}")?;
        }
        if let (Some(limit), Some(needed)) = (self.total_limit, self.total_needed) {
            write!(
                f,
                "; it cannot fit {KEY_MAX_TOTAL_BYTES} = {limit} with {} pinned or on boards (needs {needed})",
                self.pinned_bytes
            )?;
        }
        Ok(())
    }
}

/// The refusal waiting for the panel, if any — managed state, read by `capture_refusal`.
///
/// One slot rather than a list: two refused copies have the same remedy, and the newer one is
/// the one the user is about to go looking for.
#[derive(Debug, Clone, Default)]
pub struct LastRefusal(Arc<Mutex<RefusalSlot>>);

/// The slot, and the last id handed out — one lock, so an id and the refusal it names are
/// always written together.
#[derive(Debug, Default)]
struct RefusalSlot {
    last_id: u64,
    shown: Option<CaptureRefusal>,
}

impl LastRefusal {
    /// Hold `refusal` for the panel, stamped with the next id, and return it as stamped — the
    /// form the `capture:refused` event must carry, so the banner it draws dismisses this one.
    pub fn record(&self, refusal: CaptureRefusal) -> CaptureRefusal {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.last_id += 1;
        let stamped = CaptureRefusal {
            id: slot.last_id,
            ..refusal
        };
        slot.shown = Some(stamped.clone());
        stamped
    }

    pub fn get(&self) -> Option<CaptureRefusal> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).shown.clone()
    }

    /// Clear the refusal the user dismissed — **only** if it is still the one shown.
    ///
    /// Keyed on the id, because a copy can be refused between the banner rendering and the
    /// click: clearing unconditionally would dismiss a refusal the user never saw.
    pub fn dismiss(&self, id: u64) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.shown.as_ref().is_some_and(|r| r.id == id) {
            slot.shown = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "public.png";
    const TIFF: &str = "public.tiff";
    const RTF: &str = "public.rtf";
    const MB: u64 = 1_000_000;

    fn limits(per_flavor: Option<u64>, total: Option<u64>, pinned: u64) -> CopyLimits {
        CopyLimits {
            per_flavor,
            total,
            pinned,
            overhead: 0,
        }
    }

    fn kept<'a>(measured: &[(&'a str, u64)], plan: &CopyPlan) -> Vec<&'a str> {
        match plan {
            CopyPlan::Keep { keep, .. } => keep.iter().map(|&i| measured[i].0).collect(),
            CopyPlan::Refuse(r) => panic!("expected a keep, got a refusal: {r:?}"),
        }
    }

    fn dropped(plan: &CopyPlan) -> Vec<(String, SizeLimit)> {
        match plan {
            CopyPlan::Keep { dropped, .. } => {
                dropped.iter().map(|d| (d.uti.clone(), d.limit)).collect()
            }
            CopyPlan::Refuse(r) => panic!("expected a keep, got a refusal: {r:?}"),
        }
    }

    fn refusal(plan: &CopyPlan) -> SizeRefusal {
        match plan {
            CopyPlan::Refuse(r) => *r,
            CopyPlan::Keep { .. } => panic!("expected a refusal, got {plan:?}"),
        }
    }

    // ── the per-type ceiling ─────────────────────────────────────────────

    #[test]
    fn a_type_over_the_ceiling_is_dropped_and_the_copy_keeps_its_others() {
        // The redundant-encoding case: a screenshot's uncompressed TIFF beside its PNG. The PNG
        // is the same picture, so the copy is still a copy of it; only the oversized encoding is
        // shed, and the drop is recorded so the preview pane can say so.
        let measured = [(TIFF, 300 * MB), (PNG, 20 * MB)];
        let plan = plan(&measured, &limits(Some(256 * MB), None, 0));

        assert_eq!(kept(&measured, &plan), [PNG]);
        assert_eq!(dropped(&plan), [(TIFF.to_owned(), SizeLimit::FlavorBytes)]);
    }

    #[test]
    fn plain_text_over_the_ceiling_is_kept_whole() {
        // DIBS-065: a copy of any size is kept in full. The ceiling is per *kind*, and plain text
        // is the kind it does not touch — the RTF beside it goes, the characters stay.
        let measured = [(UTI_TEXT, 900 * MB), (RTF, 1_200 * MB)];
        let plan = plan(&measured, &limits(Some(256 * MB), None, 0));

        assert_eq!(kept(&measured, &plan), [UTI_TEXT]);
        assert_eq!(dropped(&plan), [(RTF.to_owned(), SizeLimit::FlavorBytes)]);
    }

    #[test]
    fn a_copy_whose_every_type_is_over_the_ceiling_is_refused_naming_the_smallest() {
        // Dropping every type and storing an empty row would be a clip that can never be pasted;
        // dropping them and saying nothing would be a copy that silently never happened. The
        // smallest type is the number the remedy needs: a ceiling at least that large keeps it.
        let measured = [(TIFF, 900 * MB), (PNG, 400 * MB)];
        let r = refusal(&plan(&measured, &limits(Some(256 * MB), None, 0)));

        assert_eq!(r.bytes, 400 * MB);
        assert_eq!(r.flavor_limit, Some(256 * MB));
        assert_eq!(
            r.total_limit, None,
            "no budget is set, so it is not a reason"
        );
    }

    #[test]
    fn a_type_exactly_at_the_ceiling_is_kept() {
        // The setting reads "maximum size": a type of exactly that size is within it.
        let measured = [(PNG, 256 * MB)];
        let plan = plan(&measured, &limits(Some(256 * MB), None, 0));

        assert_eq!(kept(&measured, &plan), [PNG]);
    }

    #[test]
    fn no_ceiling_keeps_every_type() {
        // `0` in the setting is "no limit", resolved to `None` by `from_settings`.
        let measured = [(TIFF, 5_000 * MB), (PNG, 900 * MB)];
        let plan = plan(&measured, &CopyLimits::UNLIMITED);

        assert_eq!(kept(&measured, &plan), [TIFF, PNG]);
        assert!(dropped(&plan).is_empty());
    }

    // ── the total budget (TKT-057) ───────────────────────────────────────

    #[test]
    fn plain_text_larger_than_the_room_is_refused_whole_and_never_cut() {
        // TKT-057's fixture, in sizes: 200 bytes of text against a 100-byte budget. Storing it
        // means evicting it; cutting it to fit would be the fragment DIBS-065 forbids. The copy
        // is refused whole, and the refusal carries the text's size.
        let measured = [(UTI_TEXT, 200)];
        let r = refusal(&plan(&measured, &limits(None, Some(100), 0)));

        assert_eq!(r.bytes, 200);
        assert_eq!(r.total_limit, Some(100));
        assert_eq!(r.flavor_limit, None);
    }

    #[test]
    fn types_are_shed_largest_first_until_the_copy_fits_the_room() {
        // The copy can be kept by giving up its largest *redundant* types, which is better than
        // refusing it: the text and the PNG still paste. Largest first, so the fewest types are
        // lost.
        let measured = [
            (UTI_TEXT, 10 * MB),
            (TIFF, 150 * MB),
            (PNG, 30 * MB),
            (RTF, 90 * MB),
        ];
        let plan = plan(&measured, &limits(None, Some(200 * MB), 0));

        assert_eq!(kept(&measured, &plan), [UTI_TEXT, PNG, RTF]);
        assert_eq!(dropped(&plan), [(TIFF.to_owned(), SizeLimit::TotalBytes)]);
    }

    #[test]
    fn the_room_leaves_out_the_copys_own_place_in_the_history_and_the_remedy_counts_it() {
        // A copy stored costs its row, preview, metadata and index entry as well as its
        // flavours, and each flavour its row (`store::cost`) — none of which eviction can free
        // once every other unpinned clip is gone. So the room is the budget less the pins less
        // that overhead, measured in flavour charges, and the number the banner tells the user
        // to type is one that really keeps the copy: exactly, not one byte more.
        let limits = CopyLimits {
            per_flavor: None,
            total: Some(1_000),
            pinned: 300,
            overhead: 100,
        };
        assert_eq!(limits.room(), Some(600));
        assert_eq!(flavor_charge(530), 600, "the premise: 530 bytes inline and their row");
        assert!(matches!(plan(&[("public.png", 530)], &limits), CopyPlan::Keep { .. }));
        assert!(matches!(plan(&[("public.png", 531)], &limits), CopyPlan::Refuse(_)), "one byte over");

        let CopyPlan::Refuse(size) = plan(&[("public.png", 580)], &limits) else {
            panic!("a copy past the room was kept");
        };
        let refusal = CaptureRefusal::new(size, "2026-10-13T10:00:00Z".into(), None);
        assert_eq!(refusal.bytes, 580, "the copy's own size, not its charge");
        assert_eq!(refusal.total_needed, Some(300 + 100 + flavor_charge(580)));
        let raised = CopyLimits {
            total: refusal.total_needed,
            ..limits
        };
        assert!(
            matches!(plan(&[("public.png", 580)], &raised), CopyPlan::Keep { .. }),
            "the remedy the banner names does not keep the copy"
        );
        let short = CopyLimits {
            total: refusal.total_needed.map(|n| n - 1),
            ..limits
        };
        assert!(matches!(plan(&[("public.png", 580)], &short), CopyPlan::Refuse(_)), "nor less");
    }

    #[test]
    fn pinned_bytes_shrink_the_room_a_new_copy_can_have() {
        // Eviction never removes a pin, so a 150-byte copy against a 200-byte budget with 100
        // bytes pinned cannot fit: storing it would delete every other clip and then itself.
        let measured = [(UTI_TEXT, 150)];
        let r = refusal(&plan(&measured, &limits(None, Some(200), 100)));

        assert_eq!(r.bytes, 150);
        assert_eq!(r.pinned, 100);
        assert_eq!(r.total_limit, Some(200));
    }

    #[test]
    fn pins_larger_than_the_whole_budget_leave_no_room_rather_than_wrapping() {
        // `total - pinned` in unsigned arithmetic would wrap to ~18 EB of room and accept
        // everything — the same silent self-eviction, now on every copy.
        let l = limits(None, Some(100), 300);

        assert_eq!(l.room(), Some(0));
        assert!(matches!(plan(&[(UTI_TEXT, 1)], &l), CopyPlan::Refuse(_)));
    }

    #[test]
    fn a_copy_that_fits_the_room_is_kept_untouched() {
        // 90 bytes and two flavour rows, in a room of 300.
        let measured = [(UTI_TEXT, 50), (PNG, 40)];
        let plan = plan(&measured, &limits(Some(1_000), Some(400), 100));

        assert_eq!(kept(&measured, &plan), [UTI_TEXT, PNG]);
        assert!(dropped(&plan).is_empty());
    }

    #[test]
    fn an_image_only_copy_too_big_for_the_room_is_refused_naming_its_smallest_type() {
        let measured = [(TIFF, 900), (PNG, 300)];
        let r = refusal(&plan(&measured, &limits(None, Some(250), 0)));

        assert_eq!(r.bytes, 300);
        assert_eq!(r.total_limit, Some(250));
        assert_eq!(r.flavor_limit, None);
    }

    #[test]
    fn both_limits_are_named_when_both_stand_in_the_way() {
        // Naming one would send the user to raise it, copy again, and be refused by the other.
        let measured = [(PNG, 400 * MB)];
        let r = refusal(&plan(&measured, &limits(Some(256 * MB), Some(300 * MB), 0)));

        assert_eq!(r.flavor_limit, Some(256 * MB));
        assert_eq!(r.total_limit, Some(300 * MB));
        assert_eq!(r.bytes, 400 * MB);
    }

    // ── invariants ───────────────────────────────────────────────────────

    #[test]
    fn nothing_kept_is_larger_than_the_bound_it_was_read_under() {
        // The pipeline reads each type with `read_at_most(uti, read_bound(uti))`, so a type over
        // its bound arrives as a length with **no bytes**. If `plan` ever kept one, the pipeline
        // would have nothing to store for it. Asserted over a grid rather than one example,
        // because the shedding loop is where a fencepost would hide.
        let sizes = [0u64, 1, 99, 100, 101, 150, 199, 200, 201, 400];
        let limit_options = [None, Some(100u64), Some(200)];
        for &text in &sizes {
            for &tiff in &sizes {
                for &png in &sizes {
                    for per_flavor in limit_options {
                        for total in limit_options {
                            for pinned in [0u64, 50, 250] {
                                let l = limits(per_flavor, total, pinned);
                                let measured: Vec<(&str, u64)> =
                                    [(UTI_TEXT, text), (TIFF, tiff), (PNG, png)]
                                        .into_iter()
                                        .filter(|&(_, n)| n > 0)
                                        .collect();
                                if let CopyPlan::Keep { keep, dropped } = plan(&measured, &l) {
                                    let mut total_kept = 0u64;
                                    for &i in &keep {
                                        let (uti, n) = measured[i];
                                        assert!(
                                            n <= l.read_bound(uti),
                                            "{l:?} kept {uti} of {n} over its bound {}",
                                            l.read_bound(uti)
                                        );
                                        total_kept += n;
                                    }
                                    if let Some(room) = l.room() {
                                        assert!(total_kept <= room, "{l:?} kept {total_kept}");
                                    }
                                    assert_eq!(
                                        keep.len() + dropped.len(),
                                        measured.len(),
                                        "every type is either kept or recorded as dropped"
                                    );
                                    if !measured.is_empty() {
                                        assert!(!keep.is_empty(), "{l:?} kept an empty clip");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_read_bound_is_the_type_ceiling_alone_and_plain_text_is_read_whole() {
        // The room is deliberately not part of it: a copy is deduped and checked against the
        // ignore patterns before it is measured against the room, and both need its bytes. A
        // 5-byte room under a 10-byte ceiling still reads a 10-byte PNG, and plain text — the
        // identity and the thing the patterns match — is read whatever its length.
        let l = limits(Some(10), Some(5), 0);

        assert_eq!(l.read_bound(UTI_TEXT), u64::MAX);
        for uti in [
            PNG,
            TIFF,
            RTF,
            "public.html",
            "public.file-url",
            "com.acme.private",
        ] {
            assert_eq!(l.read_bound(uti), 10, "{uti}");
        }
    }

    // ── the shipped defaults ─────────────────────────────────────────────

    fn shipped_default(key: &str) -> u64 {
        crate::settings::SCHEMA
            .iter()
            .find(|def| def.key == key)
            .unwrap_or_else(|| panic!("{key} is not in the schema"))
            .default
            .as_u64()
            .unwrap_or_else(|| panic!("{key}'s default is not a non-negative integer"))
    }

    #[test]
    fn the_default_ceiling_still_keeps_a_full_6k_screenshot_uncompressed() {
        // The thumbnailer's pixel budget was raised to a 6K frame because a full-screen grab on
        // this machine is 6016×3384, and a budget that excluded it read as "image did not paste"
        // (`thumbnail::MAX_SOURCE_PIXELS`). A byte ceiling that shed that same grab's TIFF would
        // repeat the mistake one module over. Eight bytes a pixel — 16-bit RGBA, the same width
        // the decoder's own allocation limit allows for — so a wide-colour grab fits too.
        let ceiling = shipped_default(KEY_MAX_FLAVOR_BYTES);
        let full_6k_tiff = crate::capture::thumbnail::MAX_SOURCE_PIXELS * 8;

        assert!(
            ceiling >= full_6k_tiff,
            "the default ceiling ({ceiling}) would drop an uncompressed 6K screenshot \
             ({full_6k_tiff} bytes)"
        );
    }

    #[test]
    fn the_default_ceiling_is_at_most_an_eighth_of_the_default_budget() {
        // So no single type of one copy can take more than an eighth of a default history —
        // otherwise the per-type ceiling would never fire before the total budget did, and it
        // would be a setting that bounds nothing.
        let ceiling = shipped_default(KEY_MAX_FLAVOR_BYTES);
        let budget = shipped_default(KEY_MAX_TOTAL_BYTES);

        assert!(ceiling > 0, "0 is 'no limit', which is not a default");
        assert!(
            ceiling.saturating_mul(8) <= budget,
            "a {ceiling}-byte type is more than an eighth of the {budget}-byte budget"
        );
    }

    // ── the refusal the panel shows ──────────────────────────────────────

    #[test]
    fn the_refusal_carries_the_budget_that_would_have_kept_the_copy() {
        // TKT-057 criterion 4: the remedy names N, and N is never "0".
        let r = CaptureRefusal::new(
            SizeRefusal {
                bytes: 150,
                flavor_limit: None,
                total_limit: Some(200),
                pinned: 100,
                overhead: 0,
            },
            "2026-10-13T12:00:00.000Z".into(),
            Some("Photos".into()),
        );

        assert_eq!(r.total_needed, Some(250));
    }

    #[test]
    fn a_refusal_names_no_budget_when_the_budget_was_not_the_reason() {
        let r = CaptureRefusal::new(
            SizeRefusal {
                bytes: 400,
                flavor_limit: Some(256),
                total_limit: None,
                pinned: 0,
                overhead: 0,
            },
            "t".into(),
            None,
        );

        assert_eq!(r.total_needed, None);
    }

    #[test]
    fn the_refusal_log_line_is_sizes_and_settings_only() {
        let r = CaptureRefusal::new(
            SizeRefusal {
                bytes: 150,
                flavor_limit: Some(100),
                total_limit: Some(200),
                pinned: 100,
                overhead: 0,
            },
            "t".into(),
            Some("Photos".into()),
        );
        let line = r.to_string();

        assert!(line.contains("150"), "{line}");
        assert!(line.contains(KEY_MAX_FLAVOR_BYTES), "{line}");
        assert!(line.contains(KEY_MAX_TOTAL_BYTES), "{line}");
        assert!(line.contains("250"), "the remedy's number: {line}");
    }

    #[test]
    fn dismissing_a_refusal_does_not_clear_a_newer_one_refused_in_the_same_second() {
        // The banner sends back the id it drew. A copy refused between the render and the
        // click must survive the click, or it is a refusal the user was never shown. Both are
        // stamped in the same second on purpose: `at` has second precision, and when it was
        // the dismissal key the second refusal was cleared with the first.
        let slot = LastRefusal::default();
        let refused = || {
            CaptureRefusal::new(
                SizeRefusal {
                    bytes: 1,
                    flavor_limit: None,
                    total_limit: Some(0),
                    pinned: 0,
                    overhead: 0,
                },
                "2026-10-13T12:00:00Z".into(),
                None,
            )
        };
        let old = slot.record(refused());
        let new = slot.record(refused());
        assert_eq!(old.at, new.at, "the fixture must share a second");
        assert!(new.id > old.id, "ids are handed out in order");

        slot.dismiss(old.id);
        assert_eq!(slot.get(), Some(new.clone()), "a newer refusal was cleared unseen");

        slot.dismiss(new.id);
        assert_eq!(slot.get(), None);
    }
}
