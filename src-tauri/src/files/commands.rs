//! `files_op` — the second step of the file verbs, and the keys that act on a file row
//! without the ⌘K list (⌘Y, ⌘T, ⌥↵, → into a folder).
//!
//! **One command with a tagged request** rather than a dozen: every one of them is the same
//! boundary — a path from the panel's page, checked again here before anything is touched — so
//! one door is one place to read the rules, and one line in `lib.rs` and one arm in the browser
//! mock to keep in step.
//!
//! The rules, for every op:
//!
//! - **From the clipboard panel's page and no other** (`require_panel`, as `files_*` and the
//!   shell are): Ask's page draws model output, which must never be able to point a verb at the
//!   disk.
//! - **Every path checked** with `FileNoun::from_wire` — absolute, no `..`, there, not Dibs's
//!   own — and by the op's own rule ([`super::guard`]).
//! - **Nothing overwritten, nothing deleted** ([`super::ops`]); the Trash only with the native
//!   question answered yes (`file.trash`, `actions::fileverbs`).
//! - **A placeholder read only with the user's yes**: `runDownloading` is that yes, for one verb
//!   on one path. A move out of a cloud is a read too, even on one disk: renaming a placeholder
//!   out of its File Provider downloads it.
//! - **The vault guarded from above** (`guard::holds_vault`): never renamed or moved, nor a folder
//!   holding it, and no note moved into or out of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::State;
use ts_rs::TS;

use super::paste_as::{PasteChoice, PasteForm};
use super::system::AppChoice;
use crate::actions::fileverbs::FileDeps;
use crate::contracts::{ActionResult, Permission};

/// What the panel asks. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum FileOp {
    /// → went into this folder: remember it for `~`'s "often" rows.
    Visit { path: String },
    /// ⌘Y — or, while Quick Look is up, the row the cursor moved to.
    QuickLook { path: String },
    /// ⌘Y again, ⎋, or the panel going away.
    QuickLookClose,
    /// ⌘T.
    Terminal { path: String },
    /// ⌥↵ — the forms to choose from.
    PasteForms { path: String },
    /// One of them, pasted where the user was typing.
    PasteAs { path: String, form: PasteForm },
    /// *Move to…* / *Copy to…*, into the folder the field browsed to — `into` a path, or the
    /// field's own text (`~/Documents/`), read as the field reads it (`files::field_path`). `row`
    /// is the folder row under the cursor, for a field that names no folder ([`destination`]).
    Transfer {
        path: String,
        into: String,
        copy: bool,
        #[ts(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<String>,
    },
    /// *Rename…*.
    Rename { path: String, name: String },
    /// *Open with…* — the applications to choose from.
    OpenWithApps { path: String },
    /// One of them.
    OpenWith { path: String, app: String },
    /// The user said yes to downloading a placeholder: run `verb` on it.
    RunDownloading { path: String, verb: String },
}

/// What came of it. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum FileOpResult {
    /// Done. `message` for a toast; `path` where it is now (a move, a rename); `close` when the
    /// user has been sent somewhere else (a terminal, an app) and the window should go.
    Done {
        message: Option<String>,
        path: Option<String>,
        close: bool,
    },
    Forms {
        forms: Vec<PasteChoice>,
    },
    Apps {
        apps: Vec<AppChoice>,
    },
    /// A verb's own result, from `runDownloading`.
    Action {
        result: ActionResult,
    },
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Applications that run what they are handed rather than show it: terminals, script runners,
/// installers. *Open with…* never gives them a file that would run.
const RUNNERS: &[&str] = &[
    "terminal", "iterm", "iterm2", "ghostty", "kitty", "alacritty", "wezterm", "warp", "hyper", "tabby", "rio",
    "script editor", "automator", "installer", "shortcuts", "python launcher", "jar launcher", "java launcher",
    "archive utility", "diskimagemounter", "system events", "osascript", "applet launcher", "keka",
];

fn runs_things(app_name: &str) -> bool {
    let name = app_name.to_ascii_lowercase();
    RUNNERS.iter().any(|r| name == *r || name.starts_with(&format!("{r} ")))
}

/// Only the clipboard panel's page.
fn require_panel(label: &str) -> Result<(), String> {
    if label == crate::contracts::SurfaceId::Clipboard.label() {
        Ok(())
    } else {
        Err("That runs only from the clipboard panel.".into())
    }
}

/// Whether Quick Look of the folder at `path` would download something: it is a placeholder
/// itself (its listing is not on this Mac), or a package with one in it — Quick Look of a Keynote
/// deck reads the files inside it. A package is looked into only where placeholders can be
/// (`ops::may_hold_placeholders`): Quick Look follows the cursor, and walking every app of
/// `/Applications` on the way down, to an answer that can only be no, made each one wait.
pub fn quick_look_reads_placeholders(path: &Path, own: &[PathBuf], home: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| crate::vault::scan::is_dataless(&m))
        || (super::is_package(path) && super::ops::may_hold_placeholders(path, home) && super::ops::reads_placeholders(path, own, home))
}

/// The cloud a move from `from` into `into` takes it out of — `None` when it stays in its cloud
/// (or was in none). Judged where each really is, iCloud's Desktop & Documents included.
fn leaves_its_cloud(from: &Path, into: &Path, home: &Path) -> Option<super::cloud::Cloud> {
    let src = super::cloud::cloud_of_entry(from, home)?;
    let name = from.file_name().unwrap_or_default();
    let dst = super::cloud::cloud_of_entry(&into.join(name), home);
    let same = dst.as_ref().is_some_and(|d| d.provider == src.provider && d.account == src.account);
    (!same).then_some(src)
}

/// The folder a move or a copy goes into, from what the panel sent (the owner's ruling on the
/// hunt's 11): the field's text when it names a folder that is there (`~/Documents/`, read as the
/// field reads it — [`super::field_path`]), whatever row is under the cursor; otherwise the
/// folder row under the cursor (`row`) — a field still being guessed at, `~/s/di/`, lists
/// folders it does not name, and ↵ on one went into it in 0.3.0's first build; otherwise why not.
/// A field naming something that is there but refused (a package, Dibs's own folder) is
/// refused after, by `noun` and the folder check: it named that, not the row.
fn destination(into: &str, row: Option<&str>, home: &Path) -> Result<PathBuf, String> {
    let named = super::field_path(into, home);
    if let Some(there) = named.as_ref().filter(|p| super::disk::metadata(p).is_ok_and(|m| m.is_dir())) {
        return Ok(there.clone());
    }
    match row {
        Some(row) => Ok(PathBuf::from(row)),
        None if named.is_some() => Err(format!("No folder is at {} — go into the one you mean with →, then press ↵.", into.trim_end())),
        None => Err(super::guard::Refusal::NotAFolder.to_string()),
    }
}

/// What a move or a copy says it did.
fn transfer_message(copy: bool, from: &Path, placed: &super::ops::Placed, dest: &str) -> String {
    if placed.kept_original {
        let mut message = "Copied there; the original couldn't be put in the Trash.".to_owned();
        if placed.renamed {
            message.push_str(&format!(" It is {} there: a file there had its name.", name_of(&placed.to)));
        }
        return message;
    }
    let verb = if copy { "Copied" } else { "Moved" };
    let mut message = format!("{verb} {} to {dest}", name_of(from));
    if placed.renamed {
        message.push_str(&format!(" as {} — a file there had its name", name_of(&placed.to)));
    }
    if placed.trashed_original {
        message.push_str("; the original, on the other disk, is in the Trash");
    }
    message.push('.');
    message
}

/// The op, judged and done — everything but the paste, which needs the app (`files_op`).
pub fn run(op: &FileOp, deps: &FileDeps) -> Result<FileOpResult, String> {
    let files = &deps.files;
    let own = files.own_folders();
    let noun = |path: &str| super::guard::noun(path, own).map_err(|e| e.to_string());
    match op {
        FileOp::Visit { path } => {
            let n = noun(path)?;
            if n.is_dir {
                files.visit(&n.path);
            }
            Ok(FileOpResult::Done { message: None, path: None, close: false })
        }
        FileOp::QuickLook { path } => {
            let n = noun(path)?;
            // A placeholder is downloaded by Quick Look: the panel is answered with the download
            // sheet ⌘K's Quick Look shows, and comes back through `runDownloading` with
            // `files.quickLook` — for a package in the cloud as for a file, which the panel can
            // tell from its row (`dataless`) and a package it cannot.
            let ask = || Ok(FileOpResult::Action { result: ActionResult::Reveal { view: "files:download:files.quickLook".into() } });
            if !n.is_dir {
                match super::read::open(&n.path, files.home(), super::read::Download::Refuse) {
                    Err(super::read::ReadError::NotHere { .. }) => return ask(),
                    other => drop(other.map_err(|e| e.to_string())?),
                }
            } else if quick_look_reads_placeholders(&n.path, own, files.home()) {
                return ask();
            }
            deps.shell.quick_look(&n.path)?;
            Ok(FileOpResult::Done { message: None, path: None, close: false })
        }
        FileOp::QuickLookClose => {
            deps.shell.close_quick_look();
            Ok(FileOpResult::Done { message: None, path: None, close: false })
        }
        FileOp::Terminal { path } => {
            let n = noun(path)?;
            // A package is a document: its folder is the one it is in.
            let folder = if n.is_dir && !super::is_package(&n.path) {
                n.path.clone()
            } else {
                n.path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"))
            };
            let front = files.frontmost();
            let terminal = crate::shell::terminal::choose(front.as_deref(), |t| deps.shell.installed(t.bundle()));
            deps.runner.run("/usr/bin/open", &super::ops::terminal_argv(&folder, terminal))?;
            Ok(FileOpResult::Done { message: None, path: None, close: true })
        }
        FileOp::PasteForms { path } => {
            let n = noun(path)?;
            Ok(FileOpResult::Forms { forms: super::paste_as::choices(&n.path, files.home(), files.vault_root().as_deref()) })
        }
        FileOp::PasteAs { .. } => Err("Paste is the app's to do.".into()),
        FileOp::Transfer { path, into, copy, row } => {
            let n = noun(path)?;
            let into = destination(into, row.as_deref(), files.home())?;
            let dest = noun(&into.to_string_lossy())?;
            // A package is a document, never a folder to put something in.
            if !dest.is_dir || super::is_package(&dest.path) {
                return Err(super::guard::Refusal::NotAFolder.to_string());
            }
            if n.is_dir && super::guard::holds_dibs_data(&n.path, own) {
                return Err(super::guard::Refusal::DibsData.to_string());
            }
            if !*copy {
                let vault = files.vault_root();
                if super::guard::entry_holds_vault(&n.path, vault.as_deref()) {
                    return Err(super::guard::Refusal::HoldsVault.to_string());
                }
                // The note judged where it is (a link as a link); where it goes, as the move
                // lands it — into a link to the vault is into the vault.
                match (super::guard::entry_in_vault(&n.path, vault.as_deref()), super::guard::in_vault(&dest.path, vault.as_deref())) {
                    (true, true) => return Err(super::guard::Refusal::MoveInVault.to_string()),
                    (true, false) | (false, true) => return Err(super::guard::Refusal::VaultMove.to_string()),
                    (false, false) => {}
                }
            }
            // A copy — and a move to another disk, which is one — reads every byte, so a cloud
            // placeholder (or a folder holding one) would be downloaded: refused with how to do it.
            // A move out of its cloud on the one disk too: the rename out of the File Provider is
            // the download.
            let cross_disk = {
                use std::os::unix::fs::MetadataExt;
                let src = std::fs::symlink_metadata(&n.path).map_err(|e| e.to_string())?;
                let dst = std::fs::metadata(&dest.path).map_err(|e| e.to_string())?;
                src.dev() != dst.dev()
            };
            let leaving = if *copy { None } else { leaves_its_cloud(&n.path, &dest.path, files.home()) };
            if (*copy || cross_disk || leaving.is_some()) && super::ops::reads_placeholders(&n.path, own, files.home()) {
                let how = match (&leaving, *copy) {
                    (_, true) => "copying".to_owned(),
                    (Some(cloud), false) if !cross_disk => format!("moving it out of {}", cloud.friendly()),
                    _ => "moving it to another disk".to_owned(),
                };
                return Err(format!("{} is not all on this Mac — {how} would download it. Download it in Finder first.", name_of(&n.path)));
            }
            let placed = if *copy {
                super::ops::copy_into(&n.path, &dest.path)
            } else {
                let trash = |p: &Path| files.bundles().trash(p).map_err(|e| e.to_string());
                super::ops::move_into(&n.path, &dest.path, &trash)
            }
            .map_err(|e| e.to_string())?;
            let message = transfer_message(*copy, &n.path, &placed, &super::friendly(&dest.path, files.home()));
            Ok(FileOpResult::Done { message: Some(message), path: Some(placed.to.to_string_lossy().into_owned()), close: false })
        }
        FileOp::Rename { path, name } => {
            let n = noun(path)?;
            // `~/Library/Application Support` renamed is Dibs's history moved out from under it.
            if n.is_dir && super::guard::holds_dibs_data(&n.path, own) {
                return Err(super::guard::Refusal::DibsData.to_string());
            }
            let vault = files.vault_root();
            if super::guard::entry_holds_vault(&n.path, vault.as_deref()) {
                return Err(super::guard::Refusal::HoldsVault.to_string());
            }
            if super::guard::entry_in_vault(&n.path, vault.as_deref()) {
                return Err(super::guard::Refusal::InVault.to_string());
            }
            let name = super::guard::valid_name(name)?;
            let to = super::ops::rename(&n.path, name).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => format!("There is already a {name} there."),
                _ => e.to_string(),
            })?;
            Ok(FileOpResult::Done { message: Some(format!("Renamed to {name}.")), path: Some(to.to_string_lossy().into_owned()), close: false })
        }
        FileOp::OpenWithApps { path } => {
            let n = noun(path)?;
            Ok(FileOpResult::Apps { apps: deps.shell.apps_for(&n.path) })
        }
        FileOp::OpenWith { path, app } => {
            let n = noun(path)?;
            // Only an application macOS itself offered for this file — never a path the page made up.
            let offered = deps.shell.apps_for(&n.path);
            let chosen = offered.iter().find(|a| a.path == *app).ok_or("That application does not open this file.")?;
            // A script opens fine in an editor; what must not happen is a terminal or a runner
            // running it, or an alias or an app opening whatever it points at.
            if super::runs_when_opened(&n.path) && (runs_things(&chosen.name) || n.is_dir || super::is_finder_alias(&n.path)) {
                return Err("That would run something, so Dibs only shows it in Finder.".into());
            }
            deps.runner.run("/usr/bin/open", &super::ops::open_with_argv(&n.path, &super::ops::OpenWith::App(Path::new(&chosen.path))))?;
            Ok(FileOpResult::Done { message: None, path: None, close: true })
        }
        FileOp::RunDownloading { .. } => Err("A verb runs through the registry.".into()),
    }
}

fn downloaded_new_clip_failure(message: &str) -> ActionResult {
    ActionResult::Toast {
        message: format!("Neither copied nor kept — {message}"),
        variant: crate::contracts::ToastVariant::Error,
    }
}

fn downloaded_new_clip_copy_outcome(
    history_refusal: Option<crate::self_write::HistoryRefusal>,
    copied: Result<(), String>,
) -> ActionResult {
    let (message, variant) = match (history_refusal, copied) {
        (None, Ok(())) => (
            "Copied and kept in your history.".into(),
            crate::contracts::ToastVariant::Info,
        ),
        (Some(reason), Ok(())) => (
            reason.copied_message().into(),
            crate::contracts::ToastVariant::Info,
        ),
        (None, Err(error)) if crate::self_write::erase_started(&error) => (
            format!("Neither copied nor kept — {error}"),
            crate::contracts::ToastVariant::Error,
        ),
        (None, Err(error)) => (
            format!("Kept in your history, but not copied — {error}"),
            crate::contracts::ToastVariant::Error,
        ),
        (Some(reason), Err(error)) => (
            format!(
                "Neither copied nor kept — {}; the clipboard write failed: {error}",
                reason.reason()
            ),
            crate::contracts::ToastVariant::Error,
        ),
    };
    ActionResult::Toast { message, variant }
}

fn copy_downloaded_without_history(
    store: &crate::store::Store,
    clipboard: &dyn crate::platform::Clipboard,
    flavors: &[(String, Vec<u8>)],
    provenance: crate::self_write::WriteProvenance,
    history_error: &str,
) -> ActionResult {
    let copied = crate::self_write::write(store, clipboard, flavors, provenance);
    let (message, variant) = match copied {
        Ok(()) => (
            format!("Copied, but not kept in your history — {history_error}"),
            crate::contracts::ToastVariant::Info,
        ),
        Err(copy_error) => (
            format!(
                "Neither copied nor kept — {history_error}; the clipboard write failed: {copy_error}"
            ),
            crate::contracts::ToastVariant::Error,
        ),
    };
    ActionResult::Toast { message, variant }
}

/// `files_op`: everything a file row's keys and two-step verbs ask, checked in Rust.
#[tauri::command]
pub async fn files_op(
    app: tauri::AppHandle,
    webview: tauri::Webview,
    state: State<'_, crate::ipc::commands::AppState>,
    deps: State<'_, Arc<FileDeps>>,
    op: FileOp,
) -> Result<FileOpResult, String> {
    require_panel(webview.label())?;
    let deps = deps.inner().clone();
    match &op {
        FileOp::PasteAs { path, form } => {
            let n = super::guard::noun(path, deps.files.own_folders()).map_err(|e| e.to_string())?;
            let flavours = super::paste_as::flavours(*form, &n.path, deps.files.home(), deps.files.vault_root().as_deref());
            crate::ipc::commands::paste_flavours(&app, &state, flavours).await?;
            Ok(FileOpResult::Done { message: None, path: None, close: false })
        }
        FileOp::RunDownloading { path, verb } => {
            if !verb.starts_with("files.") {
                return Err("Only a file verb downloads a file.".into());
            }
            let n = super::guard::noun(path, deps.files.own_folders()).map_err(|e| e.to_string())?;
            let action = state.actions.get(verb).cloned().ok_or_else(|| format!("no action with id '{verb}'"))?;
            // The one grant: this path, for this run — what `fileverbs::download` reads as yes.
            let grants = crate::actions::Grants::none().grant(Permission::Fs(n.path.to_string_lossy().into_owned()));
            let ctx = crate::actions::ActionContext::for_file(n).with_grants(grants);
            let mut result = crate::actions::run_checked(action.as_ref(), &ctx).await.map_err(|e| e.to_string())?;
            if let ActionResult::NewClip { text } = &result {
                let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())];
                let provenance = crate::self_write::WriteProvenance::default();
                let folder = match crate::shortcuts::deliver::history_folder(
                    crate::data_dir::current(&app),
                ) {
                    Ok(folder) => folder,
                    Err(message) => {
                        result = copy_downloaded_without_history(
                            &state.store,
                            state.clipboard.as_ref(),
                            &flavors,
                            provenance,
                            &message,
                        );
                        return Ok(FileOpResult::Action { result });
                    }
                };
                let history = match crate::self_write::record_new_clip(
                    &state.store,
                    state.focused_app.as_ref(),
                    &state.settings,
                    &folder,
                    &flavors,
                    provenance.clone(),
                ) {
                    Ok(history) => history,
                    Err(message) => {
                        result = downloaded_new_clip_failure(&message);
                        return Ok(FileOpResult::Action { result });
                    }
                };
                let copied = crate::self_write::write(
                    &state.store,
                    state.clipboard.as_ref(),
                    &flavors,
                    provenance,
                );
                let history = history.verified_after_clipboard_write(&state.store);
                let history_refusal = match history {
                    crate::self_write::NewClipRecord::Kept(recorded) => {
                        crate::ipc::commands::announce_new_clip(&app, &state.store, *recorded);
                        None
                    }
                    crate::self_write::NewClipRecord::NotKept(reason) => Some(reason),
                };
                result = downloaded_new_clip_copy_outcome(history_refusal, copied);
            }
            Ok(FileOpResult::Action { result })
        }
        _ => tauri::async_runtime::spawn_blocking(move || run(&op, &deps)).await.map_err(|e| e.to_string())?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::system::{FakeRunner, FakeShell};
    use crate::files::Files;
    use crate::platform::fake::{FakeBundles, FakeClipboard};
    use crate::store::Store;

    struct World {
        _root: tempfile::TempDir,
        home: PathBuf,
        deps: FileDeps,
        runner: Arc<FakeRunner>,
    }

    fn world(apps: Vec<AppChoice>) -> World {
        world_with_vault(apps, "Notes")
    }

    fn world_with_vault(apps: Vec<AppChoice>, vault: &str) -> World {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let home = base.join("me");
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        for d in [&own, &home.join("Clients"), &home.join("Archive"), &home.join("Notes")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        std::fs::write(home.join("Clients/Q3.pdf"), "mine").unwrap();
        std::fs::write(home.join("Archive/Q3.pdf"), "theirs").unwrap();
        std::fs::write(home.join("Notes/Plan.md"), "# Plan").unwrap();
        let vault = home.join(vault);
        std::fs::create_dir_all(&vault).unwrap();
        let files = Arc::new(
            Files::new(Arc::new(FakeBundles::new()), home.clone())
                .with_volumes(base.join("Volumes"), false)
                .with_vault(Box::new(move || Some(vault.clone())))
                .with_own_folders(vec![own])
                .with_data_dir(base.clone()),
        );
        let runner = Arc::new(FakeRunner::default());
        let deps = FileDeps {
            files,
            store: Arc::new(crate::store::Store::open_in_memory().unwrap()),
            settings: Arc::new(crate::settings::Settings::load(root.path())),
            clipboard: Arc::new(FakeClipboard::new()),
            focused_app: Arc::new(crate::platform::fake::FakeFocusedApp::new()),
            app_data_dir: base.clone(),
            announce_clip: Arc::new(|_| {}),
            shell: Arc::new(FakeShell { apps, ..FakeShell::default() }),
            runner: runner.clone(),
            recognizer: None,
            vault: None,
            confirmer: Arc::new(crate::actions::fileverbs::Answer(true)),
        };
        World { _root: root, home, deps, runner }
    }

    fn p(w: &World, rel: &str) -> String {
        w.home.join(rel).to_string_lossy().into_owned()
    }

    #[test]
    fn a_downloaded_new_clip_reports_both_history_and_clipboard_outcomes() {
        let ActionResult::Toast { message, variant } = downloaded_new_clip_copy_outcome(
            None,
            Err("the clipboard is busy".into()),
        ) else {
            panic!("copy did not return a toast")
        };
        assert_eq!(message, "Kept in your history, but not copied — the clipboard is busy");
        assert_eq!(variant, crate::contracts::ToastVariant::Error);

        let ActionResult::Toast { message, variant } = downloaded_new_clip_copy_outcome(
            Some(crate::self_write::HistoryRefusal::Paused),
            Err("the clipboard is busy".into()),
        ) else {
            panic!("copy did not return a toast")
        };
        assert_eq!(
            message,
            "Neither copied nor kept — capture is paused; the clipboard write failed: the clipboard is busy"
        );
        assert_eq!(variant, crate::contracts::ToastVariant::Error);
    }

    #[test]
    fn a_downloaded_result_with_no_history_folder_still_copies() {
        use crate::platform::{Clipboard as _, FlavorRead};
        let _serial = crate::self_write::serialise_tests();
        let store = Store::open_in_memory().unwrap();
        let clipboard = FakeClipboard::new();
        let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), b"downloaded text".to_vec())];

        let result = copy_downloaded_without_history(
            &store,
            &clipboard,
            &flavors,
            crate::self_write::WriteProvenance::default(),
            "Dibs could not find its own folder, so the result was not kept: no Application Support folder",
        );

        let ActionResult::Toast { message, variant } = result else {
            panic!("folder failure did not return a toast")
        };
        assert_eq!(
            message,
            "Copied, but not kept in your history — Dibs could not find its own folder, so the result was not kept: no Application Support folder"
        );
        assert_eq!(variant, crate::contracts::ToastVariant::Info);
        assert_eq!(
            clipboard.read_at_most(crate::capture::classify::UTI_TEXT, 1024),
            FlavorRead::Bytes(b"downloaded text".to_vec()),
            "the independent clipboard outcome was skipped"
        );
    }

    #[test]
    fn a_move_into_a_folder_with_that_name_keeps_both_and_says_so() {
        let w = world(vec![]);
        let got = run(&FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: p(&w, "Archive"), copy: false, row: None }, &w.deps).unwrap();
        let FileOpResult::Done { message: Some(message), path: Some(to), .. } = got else { panic!("{got:?}") };
        assert!(message.contains("as Q3 2.pdf"), "{message}");
        assert_eq!(to, p(&w, "Archive/Q3 2.pdf"));
        assert_eq!(std::fs::read_to_string(w.home.join("Archive/Q3.pdf")).unwrap(), "theirs");
    }

    #[test]
    fn every_path_is_checked_again_here() {
        let w = world(vec![]);
        for op in [
            FileOp::Transfer { path: p(&w, "Clients/../Clients/Q3.pdf"), into: p(&w, "Archive"), copy: true, row: None },
            FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: p(&w, "Library/Application Support/com.ataiva.dibs"), copy: true, row: None },
            FileOp::Transfer { path: p(&w, "Library"), into: p(&w, "Archive"), copy: true, row: None },
            FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: p(&w, "Archive/Q3.pdf"), copy: true, row: None },
            FileOp::Rename { path: "relative.pdf".into(), name: "x".into() },
            FileOp::Rename { path: p(&w, "Library/Application Support"), name: "AS".into() },
            FileOp::Rename { path: p(&w, "Library"), name: "Lib".into() },
            FileOp::Rename { path: p(&w, "Clients/Q3.pdf"), name: "../escape.pdf".into() },
        ] {
            assert!(run(&op, &w.deps).is_err(), "{op:?}");
        }
        assert!(!w.home.join("escape.pdf").exists());
        assert!(w.home.join("Library/Application Support/com.ataiva.dibs/dibs.db").exists(), "Dibs's data was moved");
    }

    #[test]
    fn a_rename_inside_the_vault_is_refused_and_outside_it_is_done() {
        let w = world(vec![]);
        let err = run(&FileOp::Rename { path: p(&w, "Notes/Plan.md"), name: "Plan 2.md".into() }, &w.deps).unwrap_err();
        assert_eq!(err, super::super::guard::Refusal::InVault.to_string());
        let ok = run(&FileOp::Rename { path: p(&w, "Clients/Q3.pdf"), name: "Q3 final.pdf".into() }, &w.deps).unwrap();
        assert!(matches!(ok, FileOpResult::Done { path: Some(ref to), .. } if to.ends_with("Q3 final.pdf")));
        let taken = run(&FileOp::Rename { path: p(&w, "Archive/Q3.pdf"), name: "Q3.pdf".into() }, &w.deps);
        assert!(taken.is_ok(), "its own name is no change");
    }

    #[test]
    fn open_with_takes_only_an_application_macos_offered() {
        let apps = vec![AppChoice { name: "Preview".into(), path: "/System/Applications/Preview.app".into(), default: true }];
        let w = world(apps);
        let made_up = FileOp::OpenWith { path: p(&w, "Clients/Q3.pdf"), app: "/tmp/Evil.app".into() };
        assert!(run(&made_up, &w.deps).is_err());
        let offered = FileOp::OpenWith { path: p(&w, "Clients/Q3.pdf"), app: "/System/Applications/Preview.app".into() };
        assert!(matches!(run(&offered, &w.deps).unwrap(), FileOpResult::Done { close: true, .. }));
        assert_eq!(w.runner.ran()[0].1[0], "-a");
    }

    /// O's follow-up: checking a file noun walks every folder above it, and on a network volume
    /// or a cloud folder a `stat` can wait — so `list_actions`, which checks one, must not run on
    /// the main thread. A sync `#[tauri::command]` does; `(async)` puts it on the runtime's pool.
    /// Read from the source, as `tests/ipc_contract.rs` reads the seam.
    #[test]
    fn the_palette_checks_a_file_off_the_main_thread() {
        let source = include_str!("../ipc/commands.rs");
        let at = source.find("pub fn list_actions(").expect("list_actions is declared");
        let before = &source[..at];
        let attribute = before.rfind("#[tauri::command").map(|i| &before[i..]).unwrap_or_default();
        assert!(attribute.starts_with("#[tauri::command(async)]"), "list_actions runs on the main thread: {attribute:?}");
    }

    #[test]
    fn a_script_opens_in_an_editor_and_never_in_a_terminal() {
        use std::os::unix::fs::PermissionsExt;
        let apps = vec![
            AppChoice { name: "Visual Studio Code".into(), path: "/Applications/Visual Studio Code.app".into(), default: false },
            AppChoice { name: "Terminal".into(), path: "/System/Applications/Utilities/Terminal.app".into(), default: true },
        ];
        let w = world(apps);
        let script = w.home.join("Clients/deploy.sh");
        std::fs::write(&script, "#!/bin/sh\necho hi").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = script.to_string_lossy().into_owned();
        let in_terminal = FileOp::OpenWith { path: path.clone(), app: "/System/Applications/Utilities/Terminal.app".into() };
        assert!(run(&in_terminal, &w.deps).is_err());
        let in_editor = FileOp::OpenWith { path, app: "/Applications/Visual Studio Code.app".into() };
        assert!(run(&in_editor, &w.deps).is_ok());
        assert!(runs_things("iTerm") && runs_things("Terminal") && !runs_things("TextEdit"));
    }

    #[test]
    fn the_wire_names_are_the_ones_the_panel_sends() {
        let op: FileOp = serde_json::from_value(serde_json::json!({ "op": "pasteAs", "path": "/x", "form": "markdown" })).unwrap();
        assert_eq!(op, FileOp::PasteAs { path: "/x".into(), form: PasteForm::Markdown });
        let op: FileOp = serde_json::from_value(serde_json::json!({ "op": "runDownloading", "path": "/x", "verb": "files.sha256" })).unwrap();
        assert!(matches!(op, FileOp::RunDownloading { .. }));
        let out = serde_json::to_value(FileOpResult::Done { message: Some("hi".into()), path: None, close: false }).unwrap();
        assert_eq!(out["kind"], "done");
        let close: FileOp = serde_json::from_value(serde_json::json!({ "op": "quickLookClose" })).unwrap();
        assert_eq!(close, FileOp::QuickLookClose);
    }

    /// A folder deeper than the placeholder scan looks, under `at`: where placeholders can be (a
    /// cloud), a folder like that is taken to hold one — the stand-in for a real placeholder, which
    /// only a File Provider can make.
    fn deeper_than_the_scan(at: &Path) {
        let mut deep = at.to_path_buf();
        for i in 0..70 {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(deep).unwrap();
    }

    /// The hunt's 4: a move out of a cloud onto the same disk is one rename — and renaming a
    /// placeholder out of its File Provider downloads it. Asked about as a copy is.
    #[test]
    fn a_move_out_of_a_cloud_is_refused_as_a_copy_is_and_one_inside_it_is_done() {
        let w = world(vec![]);
        let cloud = w.home.join("Library/CloudStorage/OneDrive-contoso.com");
        deeper_than_the_scan(&cloud.join("Deep"));
        std::fs::create_dir_all(cloud.join("Other")).unwrap();
        let out = run(&FileOp::Transfer { path: p(&w, "Library/CloudStorage/OneDrive-contoso.com/Deep"), into: p(&w, "Archive"), copy: false, row: None }, &w.deps);
        assert!(out.as_ref().is_err_and(|e| e.contains("not all on this Mac")), "{out:?}");
        assert!(cloud.join("Deep").exists(), "it was moved out");
        let inside = FileOp::Transfer {
            path: p(&w, "Library/CloudStorage/OneDrive-contoso.com/Deep"),
            into: p(&w, "Library/CloudStorage/OneDrive-contoso.com/Other"),
            copy: false,
            row: None,
        };
        assert!(run(&inside, &w.deps).is_ok(), "a move within the one cloud downloads nothing");
    }

    /// The hunt's 5: the vault was guarded only from inside — so Rename or Move on the folder
    /// holding it (`~/src`) took the whole vault away, and Move on a note broke every `[[link]]`
    /// to it, which is why Rename is refused there.
    #[test]
    fn the_vault_and_a_folder_holding_it_are_never_renamed_or_moved_and_no_note_moves_in_or_out() {
        let w = world_with_vault(vec![], "src/vault");
        std::fs::write(w.home.join("src/vault/Plan.md"), "# Plan").unwrap();
        for op in [
            FileOp::Rename { path: p(&w, "src"), name: "source".into() },
            FileOp::Rename { path: p(&w, "src/vault"), name: "vault 2".into() },
            FileOp::Transfer { path: p(&w, "src"), into: p(&w, "Archive"), copy: false, row: None },
            FileOp::Transfer { path: p(&w, "src/vault"), into: p(&w, "Archive"), copy: false, row: None },
            FileOp::Transfer { path: p(&w, "src/vault/Plan.md"), into: p(&w, "Archive"), copy: false, row: None },
            FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: p(&w, "src/vault"), copy: false, row: None },
        ] {
            assert!(run(&op, &w.deps).is_err(), "{op:?}");
        }
        assert!(w.home.join("src/vault/Plan.md").exists());
        assert!(w.home.join("Clients/Q3.pdf").exists());
        // A copy breaks no link, out of the vault or of the folder holding it.
        let copy = FileOp::Transfer { path: p(&w, "src/vault/Plan.md"), into: p(&w, "Archive"), copy: true, row: None };
        assert!(run(&copy, &w.deps).is_ok());
    }

    /// The re-check of the hunt's 5: the vault was judged through a link to it, so a link to the
    /// vault — or to a folder holding it — could not be renamed or moved, though that moves only
    /// the link. Judged as the link itself now. And a move *within* the vault, refused still, says
    /// so in its own words rather than "into or out of".
    #[test]
    fn a_link_to_the_vault_is_judged_as_a_link_and_a_move_within_the_vault_says_so() {
        let w = world_with_vault(vec![], "src/vault");
        std::fs::write(w.home.join("src/vault/Plan.md"), "# Plan").unwrap();
        std::fs::create_dir_all(w.home.join("src/vault/Projects")).unwrap();
        std::os::unix::fs::symlink(w.home.join("src/vault"), w.home.join("vault-link")).unwrap();
        std::os::unix::fs::symlink(w.home.join("src"), w.home.join("src-link")).unwrap();
        run(&FileOp::Rename { path: p(&w, "vault-link"), name: "notes-link".into() }, &w.deps).unwrap();
        run(&FileOp::Transfer { path: p(&w, "src-link"), into: p(&w, "Archive"), copy: false, row: None }, &w.deps).unwrap();
        assert!(w.home.join("Archive/src-link").is_symlink() && w.home.join("notes-link").is_symlink());
        assert!(w.home.join("src/vault/Plan.md").exists(), "the vault moved");
        let within = FileOp::Transfer { path: p(&w, "src/vault/Plan.md"), into: p(&w, "src/vault/Projects"), copy: false, row: None };
        assert_eq!(run(&within, &w.deps), Err(super::super::guard::Refusal::MoveInVault.to_string()));
        let out = FileOp::Transfer { path: p(&w, "src/vault/Plan.md"), into: p(&w, "Archive"), copy: false, row: None };
        assert_eq!(run(&out, &w.deps), Err(super::super::guard::Refusal::VaultMove.to_string()));
        // Into the vault through a link to it is into the vault.
        let through = FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: p(&w, "notes-link"), copy: false, row: None };
        assert_eq!(run(&through, &w.deps), Err(super::super::guard::Refusal::VaultMove.to_string()));
    }

    /// The hunt's 11: with the field on `~/Archive/`, ↵ means that folder — the panel sends the
    /// field as it reads, and Rust reads it as it listed it.
    #[test]
    fn a_move_goes_into_the_folder_the_field_names() {
        let w = world(vec![]);
        let got = run(&FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: "~/Archive/".into(), copy: false, row: None }, &w.deps).unwrap();
        let FileOpResult::Done { path: Some(to), .. } = got else { panic!("{got:?}") };
        assert_eq!(to, p(&w, "Archive/Q3 2.pdf"));
        // As the field reads it: a `..` is `cd`'s, and a folder not there is said so.
        let climbed = run(&FileOp::Transfer { path: p(&w, "Archive/Q3 2.pdf"), into: "~/Notes/../Clients/".into(), copy: false, row: None }, &w.deps);
        assert!(climbed.is_ok(), "{climbed:?}");
        assert!(run(&FileOp::Transfer { path: p(&w, "Clients/Q3 2.pdf"), into: "~/Nowhere/".into(), copy: false, row: None }, &w.deps).is_err());
    }

    /// The re-check of the hunt's 11, as the owner refined the ruling: a field that names no folder
    /// — `~/Rep/`, still being guessed at — goes into the folder row under the cursor, as 0.3.0's
    /// first build did; with no folder row it says what is wrong; and a field naming a folder that
    /// is there wins over the row.
    #[test]
    fn a_field_that_names_no_folder_goes_into_the_folder_row_under_the_cursor() {
        let w = world(vec![]);
        std::fs::create_dir_all(w.home.join("Reports")).unwrap();
        let copy = |into: &str, row: Option<&str>| {
            run(&FileOp::Transfer { path: p(&w, "Clients/Q3.pdf"), into: into.into(), copy: true, row: row.map(|r| p(&w, r)) }, &w.deps)
        };
        let to = |got: Result<FileOpResult, String>| match got {
            Ok(FileOpResult::Done { path: Some(to), .. }) => to,
            other => panic!("{other:?}"),
        };
        assert_eq!(to(copy("~/Rep/", Some("Reports"))), p(&w, "Reports/Q3.pdf"));
        assert_eq!(to(copy("~/Archive/", Some("Reports"))), p(&w, "Archive/Q3 2.pdf"), "the field names a folder: it wins");
        let said = copy("~/Rep/", None).unwrap_err();
        assert!(said.contains("No folder is at ~/Rep/"), "{said}");
    }

    /// The hunt's 14: ⌘Y checked a file for a placeholder and not a folder — and Quick Look of a
    /// Keynote deck in OneDrive reads the files inside it.
    #[test]
    fn quick_look_of_a_package_in_the_cloud_is_refused_until_downloaded() {
        let w = world(vec![]);
        let deck = w.home.join("Library/CloudStorage/OneDrive-contoso.com/Deck.key");
        deeper_than_the_scan(&deck);
        let out = run(&FileOp::QuickLook { path: deck.to_string_lossy().into_owned() }, &w.deps);
        // The re-check: ⌘Y said so in an error toast, where ⌘K's Quick Look offers the download
        // sheet. Both answer with the sheet now.
        assert_eq!(out, Ok(FileOpResult::Action { result: ActionResult::Reveal { view: "files:download:files.quickLook".into() } }));
    }

    /// The re-check of the hunt's 14: Quick Look follows the cursor, and every package row — each
    /// app in `/Applications` — had up to 200,000 entries walked before it showed, to an answer
    /// that outside a cloud could only be no. No walk there; in a cloud, the package and no more.
    #[test]
    fn quick_look_walks_no_package_outside_a_cloud_and_only_the_package_in_one() {
        let w = world(vec![]);
        let fill = |package: &Path| {
            std::fs::create_dir_all(package.join("Contents")).unwrap();
            for i in 0..30 {
                std::fs::write(package.join(format!("Contents/{i}.dat")), "x").unwrap();
            }
        };
        let app = w.home.join("Apps/Big.app");
        fill(&app);
        crate::files::disk::reset();
        assert!(!quick_look_reads_placeholders(&app, &[], &w.home));
        assert_eq!(crate::files::disk::counts().entries, 0, "a package outside a cloud was walked");
        let deck = w.home.join("Library/CloudStorage/OneDrive-contoso.com/Deck.key");
        fill(&deck);
        crate::files::disk::reset();
        assert!(!quick_look_reads_placeholders(&deck, &[], &w.home));
        assert_eq!(crate::files::disk::counts().entries, 31, "the package's own entries, and nothing else");
    }

    /// The re-check of the re-check: Quick Look's early exit judged Desktop and Documents by the
    /// path's name alone, so a deck in iCloud's Documents reached through a link to it (or typed
    /// `~/documents/`, which the disk takes and the name test does not) was never looked into, and
    /// Quick Look downloaded what was not on this Mac without asking. Where it really is decides,
    /// as it does for a cloud: the deck through the link is looked into as the deck is.
    #[test]
    fn quick_look_looks_into_a_package_in_documents_through_a_link_as_into_the_package_itself() {
        let w = world(vec![]);
        let deck = w.home.join("Documents/Deck.key");
        std::fs::create_dir_all(deck.join("Data")).unwrap();
        for i in 0..5 {
            std::fs::write(deck.join(format!("Data/{i}.png")), "x").unwrap();
        }
        std::os::unix::fs::symlink(w.home.join("Documents"), w.home.join("docs")).unwrap();
        let walked = |path: &Path| {
            crate::files::disk::reset();
            assert!(!quick_look_reads_placeholders(path, &[], &w.home));
            crate::files::disk::counts().entries
        };
        let direct = walked(&deck);
        assert!(direct > 0, "a package in Documents, which iCloud can keep, is looked into");
        assert_eq!(walked(&w.home.join("docs/Deck.key")), direct, "through a link to Documents");
    }

    /// Judging Desktop and Documents where a package really is asked home's own real path too, for
    /// any package outside home as given — a second `realpath` for every app of `/Applications`
    /// Quick Look passed over. Home is asked only for a path that could be in its Desktop or
    /// Documents.
    #[test]
    fn quick_look_of_an_app_outside_home_asks_nothing_of_home() {
        let w = world(vec![]);
        let app = w.home.parent().unwrap().join("Applications/Big.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        crate::files::disk::watch();
        assert!(!quick_look_reads_placeholders(&app, &[], &w.home));
        let asked = crate::files::disk::watched();
        assert!(!asked.contains(&w.home), "{asked:?}");
    }

    /// The hunt's 7: a move between disks whose original the Trash would not take — a read-only
    /// disk image — said "Could not move it there" with the copy made. It is a result, and says
    /// what is true: copied, and the original where it was.
    #[test]
    fn a_move_whose_original_could_not_be_trashed_says_it_was_copied() {
        let kept = super::super::ops::Placed { to: "/Users/me/Archive/Q3.pdf".into(), renamed: false, trashed_original: false, kept_original: true };
        assert_eq!(
            transfer_message(false, Path::new("/Volumes/Image/Q3.pdf"), &kept, "~/Archive"),
            "Copied there; the original couldn't be put in the Trash."
        );
        let renamed = super::super::ops::Placed { to: "/Users/me/Archive/Q3 2.pdf".into(), renamed: true, ..kept };
        let said = transfer_message(false, Path::new("/Volumes/Image/Q3.pdf"), &renamed, "~/Archive");
        assert!(said.starts_with("Copied there; the original couldn't be put in the Trash.") && said.contains("Q3 2.pdf"), "{said}");
        let moved = super::super::ops::Placed { to: "/Users/me/Archive/Q3.pdf".into(), renamed: false, trashed_original: true, kept_original: false };
        assert_eq!(
            transfer_message(false, Path::new("/Volumes/Image/Q3.pdf"), &moved, "~/Archive"),
            "Moved Q3.pdf to ~/Archive; the original, on the other disk, is in the Trash."
        );
    }
}
