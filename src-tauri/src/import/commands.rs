//! Settings › Storage's import commands, and the one-transfer-at-a-time rule import and export share.
//!
//! Every command is `async`, and everything that reads a file or the store runs in
//! `spawn_blocking`: an import of a large history is seconds of SQLite, and on the main thread it
//! is a frozen app (bug class 6). The folder chooser blocks the thread that asks, so it is asked
//! from a thread of its own (`vault::commands::vault_choose_folder`'s pattern).

use super::item::{ImportSource, ReadItem};
use super::run::{self, Ctx, ImportReport, Imports, TransferProgress};
use super::sources::{self, FoundSource};
use super::{clipy, flycut, maccy, ImportError};
use crate::ipc::commands::AppState;
use crate::ipc::events;
use crate::platform::FolderDialog;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;
use tauri::{AppHandle, Manager, State};
use ts_rs::TS;

/// One import or export at a time, and the Stop button's flag.
pub struct Transfers {
    busy: AtomicBool,
    cancel: AtomicBool,
    dialog: Option<Arc<dyn FolderDialog>>,
}

/// The transfer in flight; dropping it lets the next one start, however this one ended.
pub struct InFlight<'a>(&'a Transfers);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

impl Transfers {
    pub fn new(dialog: Option<Arc<dyn FolderDialog>>) -> Self {
        Self { busy: AtomicBool::new(false), cancel: AtomicBool::new(false), dialog }
    }

    /// Take the one transfer, or [`ImportError::Busy`] while another holds it — a second click,
    /// or an export started during an import.
    pub fn begin(&self) -> Result<InFlight<'_>, ImportError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(ImportError::Busy);
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(InFlight(self))
    }

    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }

    pub fn dialog(&self) -> Option<Arc<dyn FolderDialog>> {
        self.dialog.clone()
    }
}

/// A failure the row says in a sentence of its own (`transferCopy`), logged first with what it was
/// (review N2): the screen never shows the detail, so the log is the one place left to say why.
/// `detail` is the system's or the store's own complaint — an error's kind, SQLite's message, the
/// folder Dibs itself keeps — never a clip's content.
pub(crate) fn logged(what: &str, detail: impl std::fmt::Display) -> String {
    let detail = detail.to_string();
    tracing::warn!("{what}: {detail}");
    detail
}

/// A blocking task that ended without an answer, logged as having panicked or been cancelled —
/// never with the panic's message, which can quote what it was working on (a `str` slice's panic
/// prints the string), and here that is someone's clipboard history (COMMON rule 8). The panic
/// hook writes the message itself, redacted (`diagnostics::panic_report`). The row is told only
/// that it stopped, and says so in its own words.
pub(crate) fn unjoined(what: &str, e: &tauri::Error) -> String {
    let how = match e {
        tauri::Error::JoinError(e) if e.is_panic() => "panicked",
        tauri::Error::JoinError(_) => "was cancelled",
        _ => "ended without an answer",
    };
    tracing::error!("{what} {how}");
    "stopped".to_owned()
}

/// Dibs's own folder (`data_dir::current`), checked as `shortcuts::deliver::history_folder`
/// checks it — whose message speaks of a shortcut, which is not what failed here — and logged
/// under `what` when it is not there.
pub(crate) fn own_folder(app: &AppHandle, what: &str) -> Result<PathBuf, String> {
    match crate::data_dir::current(app) {
        Ok(dir) if dir.is_absolute() => Ok(dir),
        Ok(dir) => Err(logged(what, format!("Dibs's own folder came back as {dir:?}, not a full path"))),
        Err(e) => Err(logged(what, format!("Dibs could not find its own folder: {e}"))),
    }
}

/// An import's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ImportOutcome {
    Done { report: ImportReport },
    /// macOS refused the read; the row offers to choose `folder`, which macOS then lets Dibs read.
    NotPermitted { folder: String },
}

/// What Undo this import removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct UndoneImport {
    pub clips: u32,
    pub snippets: u32,
    /// `clipboard.keepDeletedForDays`, for the sentence that says how long they can come back.
    pub keep_days: u32,
}

/// Read `source` — from `file`, or from where it keeps its history — and import it. The Flycut and
/// Maccy files, and Clipy's folder, are opened only here, after the click.
pub fn read_and_import(
    source: ImportSource,
    home: &Path,
    chosen: Option<&Path>,
    ctx: &Ctx<'_>,
    progress: &mut dyn FnMut(TransferProgress),
    cancel: &AtomicBool,
) -> Result<Imports, ImportError> {
    let gate = run::cleared(ctx.settings);
    let candidates = match chosen {
        Some(folder) => vec![sources::in_folder(folder, source)],
        None => sources::locations(home, source),
    };
    // The first that is there; a later one (Flycut's App Store build, in its container) only when
    // the one before it is not.
    let mut last = ImportError::NotFound;
    for path in candidates {
        let attempt = match source {
            ImportSource::Maccy => maccy::open(&path).and_then(|m| {
                let total = m.count()?;
                let items = m.items(&gate)?;
                Ok(run::import(source, Some(total), items, Vec::new(), ctx, progress, cancel))
            }),
            ImportSource::Clipy => clipy::open(&path).and_then(|c| {
                let total = c.count()?;
                let snippets = c.snippets()?;
                let items = c.items(&gate)?;
                Ok(run::import(source, Some(total), items, snippets, ctx, progress, cancel))
            }),
            ImportSource::Flycut => flycut::open(&path).map(|f| {
                let items: Box<dyn Iterator<Item = ReadItem>> = Box::new(f.items(&gate));
                run::import(source, Some(f.count()), items, Vec::new(), ctx, progress, cancel)
            }),
        };
        match attempt {
            Err(ImportError::NotFound) => continue,
            Err(e) => last = e,
            ok => return ok,
        }
        break;
    }
    Err(last)
}

/// An import records what it brings as a copy would, so it is refused while capture is paused
/// (`tray::paused_in`), as Ask's `{selection}` read is (ruling 150). The pause is the user's —
/// whose tooltip says nothing new is recorded while it is on — or the settings safe mode's, which
/// pauses because `clipboard.ignoredApps` and `clipboard.ignoredRegexps` read as empty defaults
/// there: an import then brought in every item from the apps and patterns the user had excluded,
/// and counted none as ignored (finding F4-2). Asked before [`Transfers::begin`], so a refusal
/// holds nothing.
pub(crate) fn refuse_while_paused(settings: &crate::settings::Settings) -> Result<(), ImportError> {
    if crate::tray::paused_in(settings) {
        return Err(ImportError::Paused);
    }
    Ok(())
}

/// Tell sync of each snippet in `ids` as it is now — published while it is there, taken off once it
/// is not (`sync::service::snippet_changed` reads a deleted one as gone) — as the panel's own create
/// and delete do (`snippets::commands::tell_sync`). An import and its undo make and remove snippets
/// in the store, which tells sync nothing: imported snippets reached no other Mac until a full
/// reconcile, and an undo left a published one on every other Mac (finding F3-3).
fn tell_snippets(app: &AppHandle, store: &crate::store::Store, ids: &[String]) {
    for id in ids {
        crate::sync::service::tell(app, || crate::sync::service::snippet_changed(store, id));
    }
}

/// The sources on this Mac (`sources::found`): never a look inside another app's container.
#[tauri::command]
pub async fn import_sources(app: AppHandle) -> Result<Vec<FoundSource>, String> {
    const WHAT: &str = "looking for other clipboard managers failed";
    let home = app.path().home_dir().map_err(|e| logged(WHAT, e))?;
    tauri::async_runtime::spawn_blocking(move || {
        let installed = crate::actions::apps::installed_apps(&crate::actions::apps::default_search_paths())
            .into_iter()
            .map(|app| app.bundle_id)
            .collect();
        sources::found(&home, &installed, &|path| std::fs::symlink_metadata(path).is_ok())
    })
    .await
    .map_err(|e| unjoined("looking for other clipboard managers", &e))
}

/// Import from `source`, or from the `folder` the user chose after macOS refused. Never while
/// capture is paused; one at a time; progress as `transfer:progress`; the panel told with
/// `history:imported`, and sync with each clip and each snippet.
#[tauri::command]
pub async fn import_from(
    app: AppHandle,
    state: State<'_, AppState>,
    transfers: State<'_, Arc<Transfers>>,
    source: ImportSource,
    folder: Option<String>,
) -> Result<ImportOutcome, String> {
    refuse_while_paused(&state.settings).map_err(|e| e.kind().to_owned())?;
    let in_flight = transfers.begin().map_err(|e| e.kind().to_owned())?;
    let not_started = format!("the import from {} did not start", source.name());
    let home = app.path().home_dir().map_err(|e| logged(&not_started, e))?;
    let data_dir = own_folder(&app, &not_started)?;
    let chosen = match folder {
        Some(folder) if Path::new(&folder).is_absolute() => Some(PathBuf::from(folder)),
        Some(_) => return Err(ImportError::NotFound.kind().to_owned()),
        None => None,
    };
    let (store, settings, clipboard) = (state.store.clone(), state.settings.clone(), state.clipboard.clone());
    let shared = transfers.inner().clone();
    let emitter = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let app_names: HashMap<String, String> =
            crate::actions::apps::installed_apps(&crate::actions::apps::default_search_paths())
                .into_iter()
                .map(|app| (app.bundle_id, app.name))
                .collect();
        let batch = uuid::Uuid::now_v7().to_string();
        let ctx = Ctx {
            store: &store,
            settings: &settings,
            app_data_dir: &data_dir,
            rebuild: clipboard.as_ref(),
            app_names: &app_names,
            now: SystemTime::now(),
            batch: &batch,
        };
        let mut progress = |p: TransferProgress| events::emit(&emitter, events::DibsEvent::TRANSFER_PROGRESS, p);
        read_and_import(source, &home, chosen.as_deref(), &ctx, &mut progress, shared.cancel_flag())
    })
    .await
    .map_err(|e| unjoined(&format!("the import from {}", source.name()), &e))?;
    drop(in_flight);
    match result {
        Ok(imports) => {
            crate::sync::service::imported(&app, &imports.added_ids).await;
            tell_snippets(&app, &state.store, &imports.added_snippets);
            events::emit_history_imported(&app, imports.report.added, 0);
            Ok(ImportOutcome::Done { report: imports.report })
        }
        Err(ImportError::NotPermitted { folder }) => {
            Ok(ImportOutcome::NotPermitted { folder: folder.to_string_lossy().into_owned() })
        }
        Err(e) => {
            tracing::warn!("the import from {} did not start: {e}", source.name());
            Err(e.kind().to_owned())
        }
    }
}

/// "Choose Maccy's folder…": the system's folder chooser, opened on `start`. A folder the user picks
/// there is one macOS lets Dibs read. `None` when they cancel.
#[tauri::command]
pub async fn import_choose_folder(
    transfers: State<'_, Arc<Transfers>>,
    source: ImportSource,
    start: Option<String>,
) -> Result<Option<String>, String> {
    let failed = format!("choosing {}'s folder failed", source.name());
    let dialog = transfers.dialog().ok_or_else(|| logged(&failed, "choosing a folder needs macOS"))?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let message = format!("Choose {}'s folder so macOS lets Dibs read it", source.name());
    std::thread::Builder::new()
        .name("dibs-choose-import".into())
        .spawn(move || {
            let _ = tx.send(dialog.ask_from(&message, "Allow", start.as_deref().map(Path::new)));
        })
        .map_err(|e| logged(&failed, format!("could not show the folder chooser: {e}")))?;
    let answer = rx.await.map_err(|_| logged(&failed, "the folder chooser closed without an answer"))?;
    Ok(answer.map_err(|e| logged(&failed, e))?.map(|p| p.to_string_lossy().into_owned()))
}

/// Undo this import: its clips into the delete window — one batch, so ⌘Z in the panel puts them
/// back — and its snippets into theirs, each removal told to sync. Clips that were here before it,
/// and hidden ones, stay.
#[tauri::command]
pub async fn undo_import(
    app: AppHandle,
    state: State<'_, AppState>,
    transfers: State<'_, Arc<Transfers>>,
    batch: String,
) -> Result<UndoneImport, String> {
    let in_flight = transfers.begin().map_err(|e| e.kind().to_owned())?;
    let store = state.store.clone();
    let keep_days = crate::store::trash::keep_days(&state.settings);
    let (discarded, snippets, undone) = tauri::async_runtime::spawn_blocking(move || {
        let (discarded, snippets) = crate::store::transfer::undo_import(&store, &batch, SystemTime::now())?;
        let ids: Vec<String> = discarded.removed_ids().cloned().collect();
        // Held rows keep their hash, so what sync is told is read after, as a Clear's tombstones are.
        let undone = crate::sync::service::rows_of(&store, &ids);
        Ok::<_, crate::store::StoreError>((discarded, snippets, undone))
    })
    .await
    .map_err(|e| unjoined("undoing the import", &e))?
    .map_err(|e| logged("undoing the import failed", e))?;
    drop(in_flight);
    crate::sync::service::import_undone(&app, undone);
    tell_snippets(&app, &state.store, &snippets);
    for id in discarded.removed_ids() {
        events::emit_clip_removed(&app, id);
    }
    let removed = u32::try_from(discarded.removed()).unwrap_or(u32::MAX);
    events::emit_history_imported(&app, 0, removed);
    Ok(UndoneImport { clips: removed, snippets: u32::try_from(snippets.len()).unwrap_or(u32::MAX), keep_days })
}

/// The Stop button: the transfer stops before its next item, keeping what it has done.
#[tauri::command]
pub async fn transfer_cancel(transfers: State<'_, Arc<Transfers>>) -> Result<(), String> {
    transfers.cancel_flag().store(true, Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeClipboard;
    use crate::settings::Settings;
    use crate::store::{clips, trash, Store};

    #[test]
    fn a_second_transfer_while_one_runs_is_refused_and_says_why() {
        // A double-click on Import, or Export while an import runs: two writers into one history.
        let transfers = Transfers::new(None);
        let first = transfers.begin().unwrap();

        assert_eq!(transfers.begin().err(), Some(ImportError::Busy));
        assert_eq!(ImportError::Busy.kind(), "busy");
        drop(first);
        assert!(transfers.begin().is_ok(), "the transfer that ended still held the flag");
    }

    #[test]
    fn a_failure_the_row_says_in_its_own_words_is_logged_with_what_it_was() {
        // Review N2: the row shows "The import couldn't be undone" and never the detail (M11), so
        // an undo that met a locked database left no line anywhere saying so.
        let (detail, log) = crate::diagnostics::test_logs::capture(tracing::Level::WARN, || {
            logged("undoing the import failed", "database is locked")
        });

        assert_eq!(detail, "database is locked");
        assert!(log.contains("undoing the import failed: database is locked"), "{log}");
    }

    #[test]
    fn a_task_that_panicked_is_logged_as_one_and_its_message_reaches_neither_the_log_nor_the_row() {
        // A panic's message can quote what it was working on — a `str` slice's names the string —
        // and here that is an imported clip. It was the row's error text, sent to the webview.
        let task = tauri::async_runtime::spawn_blocking(|| -> u32 { panic!("byte index 3 is not a char boundary of `hunter2`") });
        let e = tauri::async_runtime::block_on(task).unwrap_err();

        let (told, log) =
            crate::diagnostics::test_logs::capture(tracing::Level::WARN, || unjoined("the import from Maccy", &e));

        assert!(log.contains("the import from Maccy panicked"), "{log}");
        assert!(!log.contains("hunter2"), "{log}");
        assert!(!told.contains("hunter2"), "{told}");
    }

    /// A command's body in this file above its tests, whitespace folded, up to the next ` fn ` after
    /// its own signature — so the literals in the test asking cannot satisfy it (as
    /// `ipc::commands`' tests read `ask_send`).
    fn command_body(signature: &str) -> String {
        let src = include_str!("commands.rs");
        let production = &src[..src.find("#[cfg(test)]\nmod tests {").expect("the tests module")];
        let flat = production.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = flat.find(signature).unwrap_or_else(|| panic!("{signature} is gone"));
        let rest = &flat[start..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        rest[..end].to_owned()
    }

    #[test]
    fn an_import_is_refused_while_capture_is_paused_and_in_the_settings_safe_mode() {
        // Finding F4-2. The safe mode reads `clipboard.ignoredApps` and `ignoredRegexps` as the
        // schema's empty lists and pauses capture to protect them; an import ran anyway and brought
        // in every item from the apps the user had excluded, counting none as ignored.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        assert_eq!(refuse_while_paused(&settings), Ok(()), "capture records as shipped, and so does an import");
        settings.set(crate::tray::KEY_CAPTURE_PAUSED, serde_json::json!(true)).unwrap();
        assert_eq!(refuse_while_paused(&settings), Err(ImportError::Paused), "the pause says nothing new is recorded");
        assert_eq!(ImportError::Paused.kind(), "paused");
        settings.set(crate::tray::KEY_CAPTURE_PAUSED, serde_json::json!(false)).unwrap();
        assert_eq!(refuse_while_paused(&settings), Ok(()), "resumed, an import runs again");

        let safe = tempfile::tempdir().unwrap();
        std::fs::write(safe.path().join("settings.json"), br#"{"clipboard.ignoredApps": ["com.example.bank"],}"#).unwrap();
        let unreadable = Settings::load(safe.path());
        assert!(unreadable.unreadable().is_some(), "the premise: the safe mode");
        assert_eq!(refuse_while_paused(&unreadable), Err(ImportError::Paused), "the excluded apps are not known");
    }

    #[test]
    fn import_from_asks_about_the_pause_before_it_takes_the_transfer() {
        // Before `begin`, so a refusal neither holds the one transfer nor reads a file.
        let body = command_body("pub async fn import_from(");
        let refusal = body.find("refuse_while_paused(&state.settings)").expect("import_from does not ask about the pause");
        let begin = body.find("transfers.begin()").expect("no begin in import_from");
        let read = body.find("read_and_import(").expect("no read in import_from");
        assert!(refusal < begin && begin < read, "the pause is asked after the import has started");
    }

    #[test]
    fn import_from_and_undo_import_tell_sync_of_every_snippet_they_make_or_remove() {
        // Finding F3-3: only the clips were told. The ids are the run's (`run`'s test of
        // `added_snippets`) and the store's undo (`undoing_an_import_removes_its_snippets_too`).
        let imported = command_body("pub async fn import_from(");
        let told = imported.find("tell_snippets(&app, &state.store, &imports.added_snippets);").expect("import_from does not tell sync of its snippets");
        assert!(told > imported.find("Ok(imports) =>").expect("no success arm"), "told before the import answered");
        let undone = command_body("pub async fn undo_import(");
        assert!(
            undone.contains("tell_snippets(&app, &state.store, &snippets);"),
            "undo_import does not tell sync of the snippets it removed"
        );
    }

    #[test]
    fn what_sync_hears_of_an_imported_snippet_is_it_and_after_undo_its_removal() {
        // What `tell_snippets` builds for each id: the snippet as imported, then — once Undo this
        // import has deleted it — nothing, which `sync::local` publishes as the removal.
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        let dir = sources::locations(home.path(), ImportSource::Clipy).remove(0);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = clipy::fixture::create(
            &dir.join("sqlite.db"),
            &[clipy::fixture::V1, clipy::fixture::V2, clipy::fixture::V3, clipy::fixture::V4],
        );
        conn.execute_batch(
            r#"INSERT INTO "snippetFolders" ("id", "title", "index") VALUES ('f', 'F', 0);
               INSERT INTO "snippets" ("id", "folderID", "title", "content", "index") VALUES ('s', 'f', 'Sig', 'Best', 0);"#,
        )
        .unwrap();
        drop(conn);
        let done = w.import(ImportSource::Clipy, home.path(), None, "b3").unwrap();
        let [id] = done.added_snippets.as_slice() else { panic!("one snippet: {:?}", done.added_snippets) };

        let published = crate::sync::service::snippet_changed(&w.store, id);
        assert!(
            matches!(&published, Some(crate::sync::local::LocalChange::SnippetChanged { now: Some(now), .. }) if now.body == "Best"),
            "{published:?}"
        );
        let (_, removed) = crate::store::transfer::undo_import(&w.store, "b3", SystemTime::now()).unwrap();
        assert_eq!(removed, std::slice::from_ref(id));
        let taken_off = crate::sync::service::snippet_changed(&w.store, id);
        assert!(
            matches!(&taken_off, Some(crate::sync::local::LocalChange::SnippetChanged { now: None, .. })),
            "{taken_off:?}"
        );
    }

    #[test]
    fn a_new_transfer_starts_uncancelled() {
        let transfers = Transfers::new(None);
        transfers.cancel_flag().store(true, Ordering::SeqCst);

        let _in_flight = transfers.begin().unwrap();

        assert!(!transfers.cancel_flag().load(Ordering::SeqCst), "a Stop for the last import stopped this one");
    }

    struct World {
        store: Store,
        settings: Settings,
        dir: tempfile::TempDir,
        rebuild: FakeClipboard,
        names: HashMap<String, String>,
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
            }
        }

        fn import(&self, source: ImportSource, home: &Path, chosen: Option<&Path>, batch: &str) -> Result<Imports, ImportError> {
            let ctx = Ctx {
                store: &self.store,
                settings: &self.settings,
                app_data_dir: self.dir.path(),
                rebuild: &self.rebuild,
                app_names: &self.names,
                now: SystemTime::now(),
                batch,
            };
            read_and_import(source, home, chosen, &ctx, &mut |_| {}, &AtomicBool::new(false))
        }
    }

    /// A Maccy store where Maccy keeps it, under `home`.
    fn maccy_at(home: &Path, texts: &[&str]) -> PathBuf {
        let file = sources::locations(home, ImportSource::Maccy).remove(0);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let conn = maccy::fixture::create(&file, maccy::fixture::ITEMS);
        for (pk, text) in texts.iter().enumerate() {
            maccy::fixture::item(&conn, pk as i64 + 1, 7e8, 7e8 + pk as f64, 1, None, None, &[("public.utf8-plain-text", text.as_bytes())]);
        }
        file
    }

    #[test]
    fn a_read_macos_refuses_asks_for_the_folder() {
        // "Don't Allow" on macOS's prompt is an `EPERM` on the file. Silently "nothing found", the
        // user had no way forward; the row offers the folder chooser instead.
        use std::os::unix::fs::PermissionsExt;
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        let file = maccy_at(home.path(), &["x"]);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();

        let refused = w.import(ImportSource::Maccy, home.path(), None, "b1").err();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(refused, Some(ImportError::NotPermitted { folder: file.parent().unwrap().to_path_buf() }));
        let chosen = w.import(ImportSource::Maccy, home.path(), Some(file.parent().unwrap()), "b1").unwrap();
        assert_eq!(chosen.report.added, 1, "the chosen folder is read");
    }

    #[test]
    fn a_source_that_is_not_there_says_so() {
        let w = World::new();
        let home = tempfile::tempdir().unwrap();

        for source in ImportSource::ALL {
            assert_eq!(w.import(source, home.path(), None, "b1").err(), Some(ImportError::NotFound), "{source:?}");
        }
    }

    #[test]
    fn undoing_an_import_holds_its_clips_in_the_delete_window_and_cmd_z_puts_them_back() {
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        maccy_at(home.path(), &["one", "two", "three"]);
        let added = w.import(ImportSource::Maccy, home.path(), None, "b1").unwrap().added_ids;
        assert_eq!(added.len(), 3);

        let (discarded, _) = crate::store::transfer::undo_import(&w.store, "b1", SystemTime::now()).unwrap();

        assert_eq!(discarded.held.len(), 3, "into the window, not erased");
        assert_eq!(clips::count(&w.store).unwrap(), 0);
        let policy = clips::EvictionPolicy::from_settings(&w.settings);
        let undone = trash::undo(&w.store, trash::keep_days(&w.settings), &policy, SystemTime::now()).unwrap();
        let mut back = undone.restored_ids.clone();
        back.sort();
        let mut added = added;
        added.sort();
        assert_eq!(back, added, "⌘Z put back something other than the import");
    }

    #[test]
    fn undoing_an_import_leaves_clips_that_were_here_before_and_hidden_ones() {
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        let before = clips::insert(
            &w.store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: "here-before".into(),
                preview_text: "here before".into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: clips::FlavorBytes::Inline(b"here before".to_vec()),
                }],
                copied_at: "2026-01-01T00:00:00Z".into(),
            },
        )
        .unwrap();
        maccy_at(home.path(), &["one", "hidden since"]);
        let added = w.import(ImportSource::Maccy, home.path(), None, "b1").unwrap().added_ids;
        let hidden = added
            .iter()
            .find(|id| clips::get(&w.store, id).unwrap().unwrap().preview_text == "hidden since")
            .unwrap()
            .clone();
        clips::set_secret(&w.store, &hidden, true).unwrap();

        let (discarded, _) = crate::store::transfer::undo_import(&w.store, "b1", SystemTime::now()).unwrap();

        assert_eq!(discarded.removed(), 1);
        assert!(clips::get(&w.store, &before.id).unwrap().is_some(), "a clip from before the import went");
        assert!(clips::get(&w.store, &hidden).unwrap().is_some(), "a hidden clip was erased past any ⌘Z");
    }

    #[test]
    fn undoing_twice_removes_nothing_the_second_time() {
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        maccy_at(home.path(), &["one"]);
        w.import(ImportSource::Maccy, home.path(), None, "b1").unwrap();

        crate::store::transfer::undo_import(&w.store, "b1", SystemTime::now()).unwrap();
        let (again, snippets) = crate::store::transfer::undo_import(&w.store, "b1", SystemTime::now()).unwrap();

        assert_eq!(again.removed(), 0);
        assert!(snippets.is_empty());
    }

    #[test]
    fn undoing_an_import_removes_its_snippets_too() {
        let w = World::new();
        let home = tempfile::tempdir().unwrap();
        let dir = sources::locations(home.path(), ImportSource::Clipy).remove(0);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = clipy::fixture::create(
            &dir.join("sqlite.db"),
            &[clipy::fixture::V1, clipy::fixture::V2, clipy::fixture::V3, clipy::fixture::V4],
        );
        conn.execute_batch(
            r#"INSERT INTO "snippetFolders" ("id", "title", "index") VALUES ('f', 'F', 0);
               INSERT INTO "snippets" ("id", "folderID", "title", "content", "index") VALUES ('s', 'f', 'Sig', 'Best', 0);"#,
        )
        .unwrap();
        drop(conn);
        let kept = crate::store::snippets::create(&w.store, "mine", "Mine").unwrap();
        let done = w.import(ImportSource::Clipy, home.path(), None, "b2").unwrap();
        assert_eq!(done.report.snippets_added, 1);

        let (_, snippets) = crate::store::transfer::undo_import(&w.store, "b2", SystemTime::now()).unwrap();

        assert_eq!(snippets.len(), 1);
        let left = crate::store::snippets::list(&w.store).unwrap();
        assert_eq!(left.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [kept.id]);
    }
}
