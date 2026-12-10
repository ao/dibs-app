//! One import: each item a reader yields, through the budgets and then the capture pipeline, and a
//! report that says what came and — for everything that did not — why.
//!
//! The pipeline decides what is kept (`capture::record_import`); this decides only what the
//! history has room for (`plan`), puts back each new clip's own first copy, count and pin, and
//! counts. When the pipeline declines an item, the reason is found again by asking the same gate
//! the same question in the pipeline's own order, so every count names the setting responsible.

use super::item::{ImportSource, ReadItem, SourceFlavor, SourceItem, SourceSnippet, Unreadable, MAX_IMPORT_TEXT_BYTES};
use super::plan::{Admit, Budget};
use super::snapshot::{Snapshot, SourceApp};
use crate::capture::classify::UTI_TEXT;
use crate::capture::filter::{self, CaptureDecision, ContentDecision, RejectReason};
use crate::capture::limits::CopyLimits;
use crate::capture::{record_import, CaptureError, CaptureOutcome, Imported};
use crate::platform::{AppInfo, Clipboard};
use crate::settings::Settings;
use crate::snippets::{names, template};
use crate::store::snippets::{self, SnippetError};
use crate::store::{clips, transfer, Store};
use serde::Serialize;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
use ts_rs::TS;

/// What an import brought, and how many of everything else it did not, by reason. Counts only:
/// nothing in it is the other app's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ImportReport {
    pub source: ImportSource,
    /// `meta.imported.batch` on everything this import added — what Undo this import removes.
    pub batch: String,
    /// New clips, pins among them.
    pub added: u32,
    /// Of `added`, how many came in pinned.
    pub pinned: u32,
    /// Already in the history, and left exactly as they were.
    pub already_here: u32,
    pub snippets_added: u32,
    pub snippets_already_here: u32,
    /// Too long for a snippet, or past the snippet limit.
    pub snippets_refused: u32,
    /// Passwords and other concealed copies, and Dibs's own recovery code.
    pub private: u32,
    /// From a password manager (`capture::secrecy::PASSWORD_MANAGERS`), refused while
    /// `clipboard.ignorePasswordManagers` is on, marked or not: Apple's Passwords app marks nothing.
    pub password_managers: u32,
    /// From an app on `clipboard.ignoredApps`.
    pub ignored_apps: u32,
    /// With `clipboard.ignoredAppsInverted` on: from an app not on the list, or from no app the
    /// source named.
    pub outside_allowlist: u32,
    /// Matched `clipboard.ignoredRegexps`.
    pub ignored_patterns: u32,
    /// Of no type in `clipboard.enabledPasteboardTypes`.
    pub types_not_recorded: u32,
    /// Deleted here, and kept deleted.
    pub deleted_here: u32,
    /// Larger than `clipboard.maxFlavorBytes` lets one item be.
    pub too_large: u32,
    /// No room left under `clipboard.historySize` or `clipboard.maxTotalBytes`: the oldest.
    pub no_room: u32,
    /// Older than `clipboard.purgeAfterDays`.
    pub too_old: u32,
    /// Rows the reader could not use.
    pub unreadable: u32,
    /// Stopped by the user before the end.
    pub cancelled: bool,
    /// Stopped by an error before the end. What came before it stays, and Undo removes it.
    pub failed: bool,
    /// `clipboard.keepDeletedForDays`, for Undo's question: how long what it removes waits.
    pub keep_days: u32,
}

impl ImportReport {
    fn new(source: ImportSource, batch: &str, keep_days: u32) -> Self {
        Self {
            source,
            batch: batch.to_owned(),
            added: 0,
            pinned: 0,
            already_here: 0,
            snippets_added: 0,
            snippets_already_here: 0,
            snippets_refused: 0,
            private: 0,
            password_managers: 0,
            ignored_apps: 0,
            outside_allowlist: 0,
            ignored_patterns: 0,
            types_not_recorded: 0,
            deleted_here: 0,
            too_large: 0,
            no_room: 0,
            too_old: 0,
            unreadable: 0,
            cancelled: false,
            failed: false,
            keep_days,
        }
    }
}

/// How far a transfer has got: `done` items of `total`, when the source can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct TransferProgress {
    pub done: u32,
    pub total: Option<u32>,
}

/// One progress event per this many items, and one at the end: often enough to move a counter,
/// rarely enough that a 100,000-item history is 500 events and not 100,000.
pub const PROGRESS_EVERY: u32 = 200;

/// What an import runs against.
pub struct Ctx<'a> {
    pub store: &'a Store,
    pub settings: &'a Settings,
    /// Where the history's blobs go (`data_dir::current`, never a hardcoded folder).
    pub app_data_dir: &'a Path,
    /// The real pasteboard, for the TIFF rebuild check alone ([`Snapshot::rebuild`]).
    pub rebuild: &'a dyn Clipboard,
    /// Bundle id → name, from the apps installed here: Maccy records only the bundle id.
    pub app_names: &'a HashMap<String, String>,
    pub now: SystemTime,
    pub batch: &'a str,
}

pub struct Imports {
    pub report: ImportReport,
    /// The clips added, in order, for sync and for the panel.
    pub added_ids: Vec<String>,
    /// The snippets added, for sync: the store makes them, and only the command can tell sync
    /// (`import::commands::tell_snippets`, finding F3-3).
    pub added_snippets: Vec<String>,
}

/// [`Cleared`](super::item::Cleared) answered by the capture gate (`filter::should_capture`) and the per-type ceiling
/// (`CopyLimits::read_bound`), the two things that decide what a copy's step 4 reads — and for plain
/// text, which capture reads whole, at most [`MAX_IMPORT_TEXT_BYTES`].
pub fn cleared(settings: &Settings) -> impl Fn(&[String], Option<&str>) -> Vec<(String, u64)> + '_ {
    let limits = CopyLimits::from_settings(settings, 0, 0);
    move |types: &[String], bundle_id: Option<&str>| {
        let app = AppInfo { bundle_id: bundle_id.map(str::to_owned), name: None };
        match filter::should_capture(types, Some(&app), settings) {
            CaptureDecision::Capture { utis } => utis
                .iter()
                .map(|uti| {
                    // Text alone has no ceiling in capture; a file gets the import's (review M5).
                    let bound = match uti.as_str() {
                        UTI_TEXT => limits.read_bound(uti).min(MAX_IMPORT_TEXT_BYTES),
                        _ => limits.read_bound(uti),
                    };
                    (uti.clone(), bound)
                })
                .collect(),
            CaptureDecision::Reject(_) => Vec::new(),
        }
    }
}

/// Run one import. Items first, in the reader's order (pins first, then newest first), then
/// snippets. Never an `Err`: an error part-way stops the run with `failed` set, and the report and
/// the ids still say what came before it, so the panel shows it and Undo can remove it.
///
/// **Nor a panic** (finding F3-5). One out of the blocking task lost the report, the batch for Undo
/// and every sync tell, while the clips before it stayed, and the row said "Nothing was imported".
/// So each item is taken inside `catch_unwind`, as the capture poller takes each copy: one that
/// panics is counted unreadable and the import goes on — unless it left the store's lock poisoned,
/// when every later item would panic at the lock, and the import stops there as at an error. A
/// reader that panics on a row is not asked for the next one: the import stops there too. Never
/// with the panic's message, which can quote the item (`commands::unjoined`); the panic hook has
/// written its place, redacted.
#[allow(clippy::too_many_arguments)]
pub fn import(
    source: ImportSource,
    total: Option<u32>,
    mut items: impl Iterator<Item = ReadItem>,
    snippets: Vec<SourceSnippet>,
    ctx: &Ctx<'_>,
    progress: &mut dyn FnMut(TransferProgress),
    cancel: &AtomicBool,
) -> Imports {
    let mut report = ImportReport::new(source, ctx.batch, crate::store::trash::keep_days(ctx.settings));
    let mut added_ids = Vec::new();
    let mut added_snippets = Vec::new();
    let provenance = serde_json::json!({"from": source.key(), "batch": ctx.batch});
    let mut done: u32 = 0;
    let mut told: Option<u32> = None;

    let outcome = (|| -> Result<(), CaptureError> {
        let mut budget = Budget::from(ctx.settings, ctx.store, ctx.now)?;
        // No byte room for one more unpinned item: the rest are only looked for.
        let mut full = false;
        loop {
            let item = match catch_unwind(AssertUnwindSafe(|| items.next())) {
                Ok(Some(item)) => item,
                Ok(None) => break,
                Err(_) => {
                    tracing::error!("the import from {}'s reader panicked after {done} items; it stopped there", source.name());
                    report.unreadable += 1;
                    report.failed = true;
                    return Ok(());
                }
            };
            if cancel.load(Ordering::SeqCst) {
                report.cancelled = true;
                break;
            }
            done = done.saturating_add(1);
            if done % PROGRESS_EVERY == 0 {
                progress(TransferProgress { done, total });
                told = Some(done);
            }
            let item = match item {
                Ok(item) => item,
                Err(Unreadable::TooLarge) => {
                    report.too_large += 1;
                    continue;
                }
                Err(Unreadable::Row) => {
                    report.unreadable += 1;
                    continue;
                }
            };
            // Past the history's room, an item is still looked for: one already here is "already
            // here", and only a new one is "no room" — the report must not send the user to raise a
            // limit for clips that would bring nothing (review I3).
            let no_room = match budget.admit(&item) {
                Admit::TooOld => {
                    report.too_old += 1;
                    continue;
                }
                Admit::NoRoom => true,
                Admit::Try => full && !item.pinned,
            };
            let added_before = added_ids.len();
            let taken = catch_unwind(AssertUnwindSafe(|| -> Result<(), CaptureError> {
                match one(&item, ctx, &provenance, no_room)? {
                    Some(CaptureOutcome::Inserted { clip, .. }) => {
                        // Counted the moment it is in the history: whatever stops the run after
                        // this, sync and Undo this import know of it.
                        report.added += 1;
                        added_ids.push(clip.id.clone());
                        let last = item.last_copied.min(ctx.now);
                        let first = clips::iso8601(item.first_copied.min(last));
                        transfer::restore_history(ctx.store, &clip.id, &first, item.copies)?;
                        if item.pinned {
                            pin(ctx.store, &clip.id, item.pin_letter)?;
                            report.pinned += 1;
                        } else {
                            budget.took_a_place();
                        }
                    }
                    Some(CaptureOutcome::Deduped { .. }) => report.already_here += 1,
                    Some(CaptureOutcome::Refused { refusal }) if refusal.flavor_limit.is_some() => report.too_large += 1,
                    Some(CaptureOutcome::Refused { .. }) => {
                        report.no_room += 1;
                        // Pins come first, so once an unpinned item does not fit, no later one
                        // would: they are only looked for from here on.
                        if !item.pinned {
                            full = true;
                        }
                    }
                    None => why_not(&item, ctx.settings, &mut report),
                }
                Ok(())
            }));
            match taken {
                Ok(taken) => taken?,
                Err(_) => {
                    tracing::error!("the import from {} panicked at item {done}; it was counted unreadable", source.name());
                    // One that was in before the panic is counted already, as added.
                    if added_ids.len() == added_before {
                        report.unreadable += 1;
                    }
                    if ctx.store.is_poisoned() {
                        tracing::error!("the import from {} stopped: the panic left the history's lock poisoned", source.name());
                        report.failed = true;
                        return Ok(());
                    }
                }
            }
        }
        if !report.cancelled {
            bring_snippets(snippets, ctx.store, &provenance, cancel, &mut report, &mut added_snippets)?;
        }
        Ok(())
    })();
    if let Err(e) = outcome {
        // The error's kind, never an item's content: a store error names SQLite's complaint.
        tracing::error!("the import from {} stopped after {done} items: {e}", source.name());
        report.failed = true;
    }
    if told != Some(done) {
        progress(TransferProgress { done, total });
    }
    tracing::info!(
        "imported from {}: {} added ({} pinned), {} already here, {} not brought, {} snippets",
        source.name(),
        report.added,
        report.pinned,
        report.already_here,
        not_brought(&report),
        report.snippets_added
    );
    Imports { report, added_ids, added_snippets }
}

/// Everything counted that was not brought or already here.
fn not_brought(r: &ImportReport) -> u32 {
    r.private
        + r.password_managers
        + r.ignored_apps
        + r.outside_allowlist
        + r.ignored_patterns
        + r.types_not_recorded
        + r.deleted_here
        + r.too_large
        + r.no_room
        + r.too_old
        + r.unreadable
}

/// One item through the pipeline, as the pasteboard it would have been, copied from its own app.
fn one(
    item: &SourceItem,
    ctx: &Ctx<'_>,
    provenance: &serde_json::Value,
    no_room: bool,
) -> Result<Option<CaptureOutcome>, CaptureError> {
    let snapshot = Snapshot { item, rebuild: ctx.rebuild };
    let app = item.app.clone().map(|app| AppInfo {
        name: app.name.or_else(|| app.bundle_id.as_ref().and_then(|id| ctx.app_names.get(id).cloned())),
        bundle_id: app.bundle_id,
    });
    let copied_at = clips::iso8601(item.last_copied.min(ctx.now));
    record_import(
        &snapshot,
        &SourceApp(app),
        ctx.store,
        ctx.settings,
        ctx.app_data_dir,
        &Imported { copied_at: &copied_at, provenance, no_room },
    )
}

/// Pin an imported clip, under its ⌥ letter when no live clip answers to it already.
fn pin(store: &Store, id: &str, letter: Option<char>) -> Result<(), CaptureError> {
    let letter = letter.filter(|c| c.is_alphanumeric()).map(|c| c.to_string());
    match letter {
        Some(letter) if !transfer::alias_taken(store, &letter)? => {
            clips::set_alias(store, id, Some(&letter))?;
        }
        _ => {
            clips::pin_to(store, id, true)?;
        }
    }
    Ok(())
}

/// Why the pipeline declined `item`, asked again of the same gate in the pipeline's own order:
/// the type list and the app (steps 2–3), then the text (step 7). What passes both was declined for
/// having nothing to read, or for being held in the delete window.
fn why_not(item: &SourceItem, settings: &Settings, report: &mut ImportReport) {
    match filter::should_capture(&item.types(), item.app.as_ref(), settings) {
        // Types declared, and not a byte behind any: the pipeline's "nothing to read", not a kind
        // the user turned off.
        CaptureDecision::Reject(RejectReason::NoEnabledType) if nothing_to_read(item.flavors.iter()) => {
            report.unreadable += 1
        }
        CaptureDecision::Reject(reason) => *count_of(&reason, report) += 1,
        CaptureDecision::Capture { utis } => {
            if nothing_to_read(item.flavors.iter().filter(|f| utis.contains(&f.uti))) {
                report.unreadable += 1;
                return;
            }
            let text = item
                .flavors
                .iter()
                .find(|f| f.uti == UTI_TEXT)
                .and_then(|f| f.bytes.as_deref())
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            // Step 7 runs only on text, as in the pipeline.
            if text.is_empty() {
                report.deleted_here += 1;
                return;
            }
            match filter::passes_content_filters(&text, settings) {
                ContentDecision::Reject(reason) => *count_of(&reason, report) += 1,
                ContentDecision::Accept => report.deleted_here += 1,
            }
        }
    }
}

/// The count a refusal for `reason` is reported under. Every reason is named, and none falls
/// through to another's: a reason the gate learns later does not compile here until it has a
/// count whose sentence is true of it (`transferCopy.importSummary`). Until it had one, the password-
/// manager rule's refusals were reported as "kinds Dibs is set not to record" (review I2).
fn count_of<'r>(reason: &RejectReason, report: &'r mut ImportReport) -> &'r mut u32 {
    match reason {
        RejectReason::ConcealedType { .. } | RejectReason::RecoveryCode => &mut report.private,
        RejectReason::PasswordManager { .. } => &mut report.password_managers,
        RejectReason::AppDenied { .. } => &mut report.ignored_apps,
        RejectReason::AppNotAllowed { .. } => &mut report.outside_allowlist,
        RejectReason::NoEnabledType => &mut report.types_not_recorded,
        RejectReason::ContentPattern { .. } => &mut report.ignored_patterns,
    }
}

/// No byte behind any of these flavours: the pipeline's "declared types but held no bytes".
fn nothing_to_read<'a>(mut flavors: impl Iterator<Item = &'a SourceFlavor>) -> bool {
    flavors.all(|f| f.len == 0)
}

/// Snippets, last: each under a free name made from its title, with its braces kept as text — a
/// Clipy snippet has no placeholders, so `{date}` in one is the characters `{date}`. Each one made
/// goes into `added`, as soon as it exists, for sync.
fn bring_snippets(
    snippets: Vec<SourceSnippet>,
    store: &Store,
    provenance: &serde_json::Value,
    cancel: &AtomicBool,
    report: &mut ImportReport,
    added: &mut Vec<String>,
) -> Result<(), CaptureError> {
    let total = snippets.len();
    for (at, snippet) in snippets.into_iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            report.cancelled = true;
            break;
        }
        let body = template::escape(&snippet.body);
        if transfer::snippet_body_exists(store, &body)? {
            report.snippets_already_here += 1;
            continue;
        }
        match snippets::create_from_suggestion(store, &names::suggest(&snippet.title), &body) {
            Ok(made) => {
                added.push(made.id.clone());
                transfer::tag_snippet(store, &made.id, provenance)?;
                report.snippets_added += 1;
            }
            Err(SnippetError::TooMany) => {
                report.snippets_refused += u32::try_from(total - at).unwrap_or(u32::MAX);
                break;
            }
            Err(SnippetError::Store(e)) => return Err(e.into()),
            Err(_) => report.snippets_refused += 1,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::item::{SourceFlavor, Unreadable, MAX_IMPORT_TEXT_BYTES};
    use crate::platform::fake::FakeClipboard;
    use crate::store::search::{self, SearchMode, SortBy};
    use serde_json::json;
    use std::time::Duration;

    const DAY: Duration = Duration::from_secs(86_400);

    struct World {
        store: Store,
        settings: Settings,
        dir: tempfile::TempDir,
        rebuild: FakeClipboard,
        names: HashMap<String, String>,
        now: SystemTime,
    }

    impl World {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                store: Store::open_in_memory().unwrap(),
                settings: Settings::load(dir.path()),
                dir,
                rebuild: FakeClipboard::new(),
                names: HashMap::new(),
                now: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx {
                store: &self.store,
                settings: &self.settings,
                app_data_dir: self.dir.path(),
                rebuild: &self.rebuild,
                app_names: &self.names,
                now: self.now,
                batch: "b1",
            }
        }

        fn run(&self, items: Vec<ReadItem>) -> Imports {
            self.run_with(items, vec![], &AtomicBool::new(false), &mut |_| {})
        }

        fn run_with(
            &self,
            items: Vec<ReadItem>,
            snippets: Vec<SourceSnippet>,
            cancel: &AtomicBool,
            progress: &mut dyn FnMut(TransferProgress),
        ) -> Imports {
            let total = u32::try_from(items.len()).ok();
            import(ImportSource::Maccy, total, items.into_iter(), snippets, &self.ctx(), progress, cancel)
        }

        /// A text item, `days` before now, read as a reader reads one.
        fn text(&self, text: &str, days: u32) -> SourceItem {
            let at = self.now - DAY * days;
            SourceItem {
                flavors: vec![SourceFlavor {
                    uti: UTI_TEXT.into(),
                    len: text.len() as u64,
                    bytes: Some(text.as_bytes().to_vec()),
                }],
                declared: vec![],
                files: vec![],
                app: Some(AppInfo { bundle_id: Some("com.apple.Safari".into()), name: None }),
                first_copied: at,
                last_copied: at,
                copies: 1,
                pinned: false,
                pin_letter: None,
            }
        }
    }

    #[test]
    fn an_import_adds_each_item_once() {
        let w = World::new();
        let done = w.run(vec![Ok(w.text("one", 1)), Ok(w.text("two", 2)), Ok(w.text("three", 3))]);

        assert_eq!(done.report.added, 3);
        assert_eq!(done.added_ids.len(), 3);
        assert_eq!(clips::count(&w.store).unwrap(), 3);
        let clip = clips::get(&w.store, &done.added_ids[0]).unwrap().unwrap();
        assert_eq!(clip.meta["imported"], json!({"from": "maccy", "batch": "b1"}));
        assert_eq!(clip.source.app_name, None, "no installed app named it");
    }

    #[test]
    fn a_second_import_brings_nothing_twice() {
        // After quitting Flycut, raising a budget or a Stop, the user imports again: only what is
        // new may come, and nothing that came the first time is counted again as a copy.
        let w = World::new();
        let items = || vec![Ok(w.text("one", 1)), Ok(w.text("two", 2)), Ok(w.text("three", 3))];
        w.run(items());

        let again = w.run(items());

        assert_eq!(again.report.added, 0);
        assert_eq!(again.report.already_here, 3);
        assert_eq!(clips::count(&w.store).unwrap(), 3);
        for clip in search::search(&w.store, SearchMode::Exact, "", SortBy::LastCopiedAt, 10).unwrap() {
            assert_eq!(clip.copy_count, 1, "a second import counted a copy");
        }
    }

    #[test]
    fn an_item_keeps_when_it_was_first_copied_and_how_often() {
        let mut w = World::new();
        w.names.insert("com.apple.Safari".into(), "Safari".into());
        let mut item = w.text("often", 0);
        item.first_copied = SystemTime::UNIX_EPOCH + Duration::from_secs(1_672_531_200); // 2023-01-01
        item.copies = 7;

        let done = w.run(vec![Ok(item)]);

        let clip = clips::get(&w.store, &done.added_ids[0]).unwrap().unwrap();
        assert_eq!(clip.first_copied_at, "2023-01-01T00:00:00Z");
        assert_eq!(clip.last_copied_at, clips::iso8601(w.now));
        assert_eq!(clip.copy_count, 7);
        assert_eq!(clip.source.app_name.as_deref(), Some("Safari"), "named from the installed apps");
    }

    #[test]
    fn a_pinned_item_comes_in_pinned_with_its_letter_when_the_letter_is_free() {
        let w = World::new();
        let mut first = w.text("pinned j", 1);
        first.pinned = true;
        first.pin_letter = Some('j');
        let done = w.run(vec![Ok(first)]);
        let clip = clips::get(&w.store, &done.added_ids[0]).unwrap().unwrap();
        assert!(clip.pinned);
        assert_eq!(clip.pin_alias.as_deref(), Some("j"));
        assert_eq!(done.report.pinned, 1);

        let mut second = w.text("also j", 1);
        second.pinned = true;
        second.pin_letter = Some('j');
        let done = w.run(vec![Ok(second)]);
        let clip = clips::get(&w.store, &done.added_ids[0]).unwrap().unwrap();
        assert!(clip.pinned);
        assert_eq!(clip.pin_alias, None, "⌥J would have answered to two clips");
    }

    #[test]
    fn a_password_the_source_kept_is_counted_private_and_stored_nowhere() {
        let w = World::new();
        let mut item = w.text("hunter2", 1);
        item.declared = vec!["org.nspasteboard.ConcealedType".into()];

        let done = w.run(vec![Ok(item)]);

        assert_eq!(done.report.private, 1);
        assert_eq!(done.report.added, 0);
        assert!(search::search(&w.store, SearchMode::Exact, "hunter2", SortBy::LastCopiedAt, 10).unwrap().is_empty());
        assert_eq!(clips::count(&w.store).unwrap(), 0);
    }

    #[test]
    fn importing_clipy_never_brings_a_password_it_kept() {
        // Review focus 1. Clipy keeps concealed copies by default; this is its own database, read
        // by its reader with the real gate, run through the real pipeline.
        use crate::import::clipy;
        let w = World::new();
        let source = tempfile::tempdir().unwrap();
        let conn = clipy::fixture::create(
            &source.path().join("sqlite.db"),
            &[clipy::fixture::V1, clipy::fixture::V2, clipy::fixture::V3, clipy::fixture::V4],
        );
        clipy::fixture::history(
            &conn,
            "p",
            r#"["public.utf8-plain-text","org.nspasteboard.ConcealedType"]"#,
            1_700_000_100,
            &[("public.utf8-plain-text", b"hunter2")],
        );
        clipy::fixture::history(&conn, "q", r#"["public.utf8-plain-text"]"#, 1_700_000_000, &[("public.utf8-plain-text", b"plain words")]);
        drop(conn);
        let reader = clipy::open(source.path()).unwrap();
        let gate = cleared(&w.settings);
        let items = reader.items(&gate).unwrap();

        let done = import(ImportSource::Clipy, Some(2), items, vec![], &w.ctx(), &mut |_| {}, &AtomicBool::new(false));

        assert_eq!(done.report.private, 1);
        assert_eq!(done.report.added, 1);
        assert!(search::search(&w.store, SearchMode::Exact, "hunter2", SortBy::LastCopiedAt, 10).unwrap().is_empty());
        assert_eq!(search::search(&w.store, SearchMode::Exact, "plain", SortBy::LastCopiedAt, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_password_is_never_read_out_of_the_source() {
        // §1.3 for a source file: the reader asks the gate with the type list before it reads a
        // byte, so Clipy's concealed copy has nothing to read.
        let w = World::new();
        let gate = cleared(&w.settings);
        let types = vec![UTI_TEXT.to_owned(), "org.nspasteboard.ConcealedType".to_owned()];

        assert!(gate(&types, None).is_empty());
        // Text is read whole by capture (DIBS-065), but a file is not a pasteboard: an import reads
        // at most the cap of it (review M5).
        assert_eq!(gate(&[UTI_TEXT.to_owned()], None), vec![(UTI_TEXT.to_owned(), MAX_IMPORT_TEXT_BYTES)]);
    }

    #[test]
    fn an_item_from_an_ignored_app_is_counted_and_not_brought() {
        let w = World::new();
        w.settings.set("clipboard.ignoredApps", json!(["com.apple.Safari"])).unwrap();

        let done = w.run(vec![Ok(w.text("from Safari", 1))]);

        assert_eq!(done.report.ignored_apps, 1);
        assert_eq!(clips::count(&w.store).unwrap(), 0);
    }

    #[test]
    fn an_item_from_a_password_manager_is_counted_as_one_and_not_brought() {
        // Review I2. Apple's Passwords app marks nothing it copies (FB16674754), so Maccy kept its
        // passwords as plain text, with the app beside them. The gate refuses them (step 3a), and
        // the report said they were "kinds Dibs is set not to record" — false, and it hid the one
        // thing the user most wants to know: that the passwords were kept out.
        let w = World::new();
        w.settings.set(crate::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, json!(true)).unwrap();
        let mut item = w.text("correct horse battery staple", 1);
        item.app = Some(AppInfo { bundle_id: Some("com.apple.Passwords".into()), name: None });
        // As a reader yields it: the gate refused the type list before a byte was read.
        item.flavors[0].bytes = None;

        let done = w.run(vec![Ok(item)]);

        assert_eq!(done.report.password_managers, 1, "{:?}", done.report);
        assert_eq!(done.report.types_not_recorded, 0, "{:?}", done.report);
        assert_eq!(not_brought(&done.report), 1, "{:?}", done.report);
        assert_eq!(clips::count(&w.store).unwrap(), 0);
    }

    #[test]
    fn with_the_app_list_inverted_an_item_from_no_known_app_is_counted_outside_the_allowlist() {
        let w = World::new();
        w.settings.set("clipboard.ignoredAppsInverted", json!(true)).unwrap();
        let mut item = w.text("from nowhere", 1);
        item.app = None;

        let done = w.run(vec![Ok(item)]);

        assert_eq!(done.report.outside_allowlist, 1);
        assert_eq!(clips::count(&w.store).unwrap(), 0);
    }

    #[test]
    fn an_item_matching_an_ignore_pattern_is_counted_as_such() {
        let w = World::new();
        w.settings.set("clipboard.ignoredRegexps", json!(["^secret"])).unwrap();

        let done = w.run(vec![Ok(w.text("secret plans", 1))]);

        assert_eq!(done.report.ignored_patterns, 1);
    }

    #[test]
    fn an_item_of_a_type_dibs_does_not_record_is_counted_as_such() {
        let w = World::new();
        let mut item = w.text("x", 1);
        item.flavors = vec![SourceFlavor { uti: "com.acme.private".into(), len: 3, bytes: Some(b"abc".to_vec()) }];

        let done = w.run(vec![Ok(item)]);

        assert_eq!(done.report.types_not_recorded, 1);
    }

    #[test]
    fn an_item_deleted_here_is_counted_and_stays_deleted() {
        let w = World::new();
        let first = w.run(vec![Ok(w.text("gone", 1))]);
        clips::delete(&w.store, &first.added_ids[0]).unwrap();

        let again = w.run(vec![Ok(w.text("gone", 1))]);

        assert_eq!(again.report.deleted_here, 1);
        assert!(clips::get(&w.store, &first.added_ids[0]).unwrap().is_none());
    }

    #[test]
    fn an_item_too_large_for_one_item_is_counted_as_such() {
        let w = World::new();
        w.settings.set("clipboard.maxFlavorBytes", json!(10)).unwrap();
        let mut item = w.text("x", 1);
        item.flavors = vec![SourceFlavor { uti: "public.png".into(), len: 3_000, bytes: None }];

        let done = w.run(vec![Ok(item)]);

        assert_eq!(done.report.too_large, 1);
    }

    #[test]
    fn an_item_older_than_the_history_keeps_is_left_out_and_counted() {
        let w = World::new();
        w.settings.set("clipboard.purgeAfterDays", json!(30)).unwrap();

        let done = w.run(vec![Ok(w.text("recent", 10)), Ok(w.text("old", 40))]);

        assert_eq!(done.report.too_old, 1);
        assert_eq!(done.report.added, 1);
    }

    #[test]
    fn a_full_history_stops_the_import_and_never_touches_what_was_here() {
        let w = World::new();
        w.settings.set("clipboard.historySize", json!(2)).unwrap();
        let here = w.run(vec![Ok(w.text("here first", 0))]).added_ids[0].clone();

        let done = w.run(vec![Ok(w.text("a", 1)), Ok(w.text("b", 2)), Ok(w.text("c", 3))]);

        assert_eq!(done.report.added, 1);
        assert_eq!(done.report.no_room, 2);
        assert!(clips::get(&w.store, &here).unwrap().is_some());
        assert_eq!(clips::count(&w.store).unwrap(), 2);
    }

    #[test]
    fn importing_again_into_a_full_history_finds_what_is_already_here() {
        // Review I3: with `historySize` reached, the second run said "Your history was full, so the
        // 3 oldest weren't brought — raise Storage's limits", of three clips that were here.
        let w = World::new();
        w.settings.set("clipboard.historySize", json!(3)).unwrap();
        let items = || vec![Ok(w.text("one", 1)), Ok(w.text("two", 2)), Ok(w.text("three", 3))];
        assert_eq!(w.run(items()).report.added, 3);

        let again = w.run(items());

        assert_eq!(again.report.already_here, 3);
        assert_eq!(again.report.no_room, 0);
    }

    #[test]
    fn past_a_full_history_items_already_here_are_counted_as_such_and_the_new_ones_as_no_room() {
        let w = World::new();
        w.settings.set("clipboard.historySize", json!(2)).unwrap();
        w.run(vec![Ok(w.text("old shared", 9))]);

        let done = w.run(vec![Ok(w.text("new a", 1)), Ok(w.text("new b", 2)), Ok(w.text("old shared", 9))]);

        assert_eq!(done.report.added, 1);
        assert_eq!(done.report.no_room, 1);
        assert_eq!(done.report.already_here, 1, "a clip shared with the other app is not 'no room'");
    }

    #[test]
    fn past_a_full_byte_budget_items_already_here_are_counted_as_such() {
        let w = World::new();
        w.run(vec![Ok(w.text("shared", 5))]);
        let held = clips::total_bytes(&w.store).unwrap();
        w.settings.set("clipboard.maxTotalBytes", json!(held + 64)).unwrap();

        let done = w.run(vec![Ok(w.text(&"b".repeat(8 * 1024), 1)), Ok(w.text("shared", 5))]);

        assert_eq!(done.report.no_room, 1);
        assert_eq!(done.report.already_here, 1);
    }

    #[test]
    fn an_item_too_large_to_read_is_counted_too_large() {
        // Review M5: a reader refuses a text past the import's cap unread, and says why.
        let w = World::new();
        let done = w.run(vec![Err(Unreadable::TooLarge), Err(Unreadable::Row)]);

        assert_eq!(done.report.too_large, 1);
        assert_eq!(done.report.unreadable, 1);
    }

    #[test]
    fn a_full_byte_budget_counts_the_oldest_as_no_room_and_evicts_nothing() {
        let w = World::new();
        let here = w.run(vec![Ok(w.text(&"h".repeat(8 * 1024), 0))]).added_ids[0].clone();
        let held = clips::total_bytes(&w.store).unwrap();
        w.settings.set("clipboard.maxTotalBytes", json!(held + 2 * 1024)).unwrap();

        let done = w.run(vec![Ok(w.text("small", 1)), Ok(w.text(&"b".repeat(8 * 1024), 2)), Ok(w.text("c", 3))]);

        assert_eq!(done.report.added, 1);
        assert_eq!(done.report.no_room, 2, "the rest, after the first that did not fit");
        assert!(clips::get(&w.store, &here).unwrap().is_some());
    }

    #[test]
    fn a_cancelled_import_keeps_what_it_added_and_says_so() {
        let w = World::new();
        let cancel = AtomicBool::new(false);
        let items: Vec<ReadItem> = (0..5).map(|i| Ok(w.text(&format!("item {i}"), i))).collect();
        let mut pulled = 0;
        let items = items.into_iter().inspect(|_| {
            pulled += 1;
            if pulled == 3 {
                cancel.store(true, Ordering::SeqCst);
            }
        });

        let done = import(ImportSource::Maccy, Some(5), items, vec![], &w.ctx(), &mut |_| {}, &cancel);

        assert_eq!(done.report.added, 2);
        assert!(done.report.cancelled);
        assert_eq!(clips::count(&w.store).unwrap(), 2);
    }

    /// A pasteboard whose TIFF rebuild panics. Step 5b asks it about a screenshot's PNG and TIFF, so
    /// an item carrying one panics inside the pipeline with the store's lock not held — standing
    /// for any panic in a copy's path.
    struct PanicsOnRebuild;

    impl Clipboard for PanicsOnRebuild {
        fn change_count(&self) -> u64 {
            1
        }
        fn types(&self) -> Vec<String> {
            Vec::new()
        }
        fn read_at_most(&self, _uti: &str, _max_bytes: u64) -> crate::platform::FlavorRead {
            crate::platform::FlavorRead::Absent
        }
        fn replace_contents(&self, _flavors: &[(String, Vec<u8>)]) -> crate::platform::Result<()> {
            Ok(())
        }
        fn tiff_from_png(&self, _png: &[u8], _profile: Option<&[u8]>) -> crate::platform::Result<Vec<u8>> {
            panic!("a rebuild went wrong")
        }
    }

    #[test]
    fn an_item_that_panics_is_counted_unreadable_and_the_import_goes_on_with_its_report() {
        // Finding F3-5: the panic left the blocking task, so the row said "Nothing was imported"
        // while the clips before it stayed, with no Undo and no sync tell for them.
        use crate::capture::rebuild::fixtures::{png, tiff, Spec};
        use crate::capture::rebuild::{UTI_PNG, UTI_TIFF};
        let w = World::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        let mut shot = w.text("", 2);
        shot.flavors = vec![
            SourceFlavor { uti: UTI_PNG.into(), len: png.len() as u64, bytes: Some(png) },
            SourceFlavor { uti: UTI_TIFF.into(), len: tiff.len() as u64, bytes: Some(tiff) },
        ];
        let ctx = Ctx { rebuild: &PanicsOnRebuild, ..w.ctx() };
        let items = vec![Ok(w.text("before", 1)), Ok(shot), Ok(w.text("after", 3))];
        let sig = vec![SourceSnippet { title: "Sig".into(), body: "Best".into() }];

        let done = import(ImportSource::Maccy, Some(3), items.into_iter(), sig, &ctx, &mut |_| {}, &AtomicBool::new(false));

        assert_eq!(done.report.added, 2, "{:?}", done.report);
        assert_eq!(done.report.unreadable, 1, "{:?}", done.report);
        assert!(!done.report.failed, "it went on: {:?}", done.report);
        assert_eq!(done.added_ids.len(), 2, "sync is told of the clips on both sides of it");
        assert_eq!(done.report.snippets_added, 1, "and the snippets after them came");
        assert_eq!(transfer::batch_clips(&w.store, "b1").unwrap().len(), 2, "Undo this import finds them");
    }

    #[test]
    fn a_panic_that_leaves_the_history_s_lock_poisoned_stops_the_import_there() {
        // Every later item would panic at the lock (`Store::conn` refuses a poisoned one), so it
        // stops as at an error, saying so, and what came before it is still reported.
        let w = World::new();
        let store = &w.store;
        let mut pulled = 0;
        let items = vec![Ok(w.text("one", 1)), Ok(w.text("two", 2)), Ok(w.text("three", 3)), Ok(w.text("four", 4))]
            .into_iter()
            .inspect(|_| {
                pulled += 1;
                if pulled == 3 {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let _held = store.conn();
                        panic!("a write went wrong");
                    }));
                }
            });

        let done = import(ImportSource::Maccy, Some(4), items, vec![], &w.ctx(), &mut |_| {}, &AtomicBool::new(false));

        assert_eq!(done.report.added, 2, "{:?}", done.report);
        assert_eq!(done.report.unreadable, 1, "only the item that met the lock: {:?}", done.report);
        assert!(done.report.failed, "{:?}", done.report);
        assert_eq!(done.added_ids.len(), 2);
    }

    #[test]
    fn a_reader_that_panics_on_a_row_stops_the_import_there_and_keeps_its_report() {
        // A reader is not asked again after a panic: its statement may be anywhere.
        let w = World::new();
        let mut rows = vec![w.text("one", 1), w.text("two", 2)].into_iter();
        let items = std::iter::from_fn(move || match rows.next() {
            Some(item) => Some(Ok(item)),
            None => panic!("a row the reader could not decode"),
        });

        let done = import(ImportSource::Maccy, None, items, vec![], &w.ctx(), &mut |_| {}, &AtomicBool::new(false));

        assert_eq!(done.report.added, 2, "{:?}", done.report);
        assert_eq!(done.report.unreadable, 1, "{:?}", done.report);
        assert!(done.report.failed, "{:?}", done.report);
        assert_eq!(done.added_ids.len(), 2);
    }

    #[test]
    fn progress_comes_every_200_items_and_once_at_the_end() {
        let w = World::new();
        let items: Vec<ReadItem> = (0..450).map(|_| Err(Unreadable::Row)).collect();
        let mut seen = Vec::new();

        w.run_with(items, vec![], &AtomicBool::new(false), &mut |p| seen.push(p.done));

        assert_eq!(seen, [200, 400, 450]);
    }

    #[test]
    fn an_item_with_nothing_readable_is_counted_unreadable() {
        let w = World::new();
        let mut empty = w.text("", 1);
        empty.flavors[0].len = 0;
        empty.flavors[0].bytes = Some(vec![]);
        let mut none = w.text("x", 1);
        none.flavors.clear();

        let done = w.run(vec![Ok(empty), Ok(none), Err(Unreadable::Row)]);

        assert_eq!(done.report.unreadable, 3);
        assert_eq!(done.report.types_not_recorded, 0);
    }

    #[test]
    fn snippets_come_in_under_free_names_with_their_braces_kept_as_text() {
        // Clipy's snippets have no placeholders, so its `{date}` is the characters `{date}`.
        // Unescaped, `;sig` asked for a date.
        let w = World::new();
        let sig = || vec![SourceSnippet { title: "Sig".into(), body: "Today {date}".into() }];

        let done = w.run_with(vec![], sig(), &AtomicBool::new(false), &mut |_| {});

        assert_eq!(done.report.snippets_added, 1);
        let listed = snippets::list(&w.store).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "sig");
        let made = snippets::get(&w.store, &listed[0].id).unwrap().unwrap();
        assert_eq!(made.body.as_deref(), Some(template::escape("Today {date}").as_str()));
        let again = w.run_with(vec![], sig(), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(again.report.snippets_already_here, 1);
        assert_eq!(snippets::list(&w.store).unwrap().len(), 1);
    }

    #[test]
    fn the_snippets_an_import_made_are_named_for_sync_and_none_that_was_already_here() {
        // Finding F3-3: the store made them and nothing told sync, so they reached no other Mac
        // until a full reconcile. The command tells sync of exactly these.
        let w = World::new();
        snippets::create(&w.store, "mine", "Already here").unwrap();
        let brought = vec![
            SourceSnippet { title: "Sig".into(), body: "Best".into() },
            SourceSnippet { title: "Mine".into(), body: "Already here".into() },
            SourceSnippet { title: "Addr".into(), body: "1 Main St".into() },
        ];

        let done = w.run_with(vec![], brought, &AtomicBool::new(false), &mut |_| {});

        assert_eq!(done.report.snippets_added, 2);
        let mut made: Vec<String> = snippets::list(&w.store)
            .unwrap()
            .into_iter()
            .filter(|s| s.name != "mine")
            .map(|s| s.id)
            .collect();
        made.sort();
        let mut told = done.added_snippets.clone();
        told.sort();
        assert_eq!(told, made, "sync is told of a snippet other than the ones this import made");
    }

    #[test]
    fn a_snippet_too_long_or_past_the_snippet_limit_is_counted_refused() {
        let w = World::new();
        let long = SourceSnippet { title: "long".into(), body: "x".repeat(snippets::MAX_BODY_CHARS + 1) };
        let done = w.run_with(vec![], vec![long], &AtomicBool::new(false), &mut |_| {});
        assert_eq!(done.report.snippets_refused, 1);

        for i in 0..snippets::MAX_SNIPPETS {
            snippets::create(&w.store, &format!("s{i}"), &format!("body {i}")).unwrap();
        }
        let more: Vec<SourceSnippet> =
            (0..3).map(|i| SourceSnippet { title: format!("more{i}"), body: format!("new {i}") }).collect();
        let done = w.run_with(vec![], more, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(done.report.snippets_refused, 3);
        assert_eq!(done.report.snippets_added, 0);
    }
}
