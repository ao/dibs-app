//! The field's Shortcuts commands. Each is accepted from the clipboard panel's page alone —
//! `ipc::commands::require_panel`, as the shell's are — because each either runs something or
//! writes to the clipboard, and neither Ask's page (which draws model output) nor Settings' has a
//! reason to.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};
use ts_rs::TS;

use crate::ipc::commands::{copy_owned_text, paste_owned_text, require_panel, AppState};

use super::catalog::ShortcutsStatus;
use super::matching::Scope;
use super::{ShortcutEvent, ShortcutRunRequest, ShortcutStarted, Shortcuts};

/// The Shortcuts as verbs on a clip, for `list_actions` and `run_action` — or no verbs where
/// the service is not managed (a build with no Shortcuts), rather than a command that fails.
pub fn verbs(webview: &tauri::Webview) -> Verbs {
    use tauri::Manager;
    Verbs(webview.try_state::<Arc<Shortcuts>>().map(|s| super::catalog::ShortcutVerbs(s.inner().clone())))
}

/// [`verbs`]' answer: the service's verbs, when there is one.
pub struct Verbs(Option<super::catalog::ShortcutVerbs>);

impl crate::actions::ActionSource for Verbs {
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn crate::actions::Action>>> {
        match &self.0 {
            Some(verbs) => verbs.candidates(filter),
            None => crate::actions::no_candidates(),
        }
    }

    fn get(&self, id: &str) -> Option<Arc<dyn crate::actions::Action>> {
        self.0.as_ref()?.get(id)
    }

    fn grants(&self) -> crate::actions::Grants {
        self.0.as_ref().map(|verbs| verbs.grants()).unwrap_or_default()
    }
}

/// One shortcut row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShortcutRow {
    /// The identifier — what ↵ sends back.
    pub id: String,
    pub name: String,
    /// What follows the name in the field, when the field holds the whole name and more: what ↵
    /// hands the shortcut.
    pub input: Option<String>,
}

/// The library's state — and, when it is stale, a new listing started off this call. The panel
/// asks when it is shown, which is the one moment a listing is worth starting: never on a
/// keystroke (`catalog`'s module docs).
#[tauri::command(async)]
pub fn shortcuts_status(shortcuts: State<'_, Arc<Shortcuts>>) -> ShortcutsStatus {
    drop(shortcuts.catalog().refresh_if_stale());
    shortcuts.catalog().status()
}

/// The shortcuts `query` names: All's rule, or `@shortcuts`' with `scoped`. Reads the cache only,
/// and off the main thread, as it is asked per keystroke.
#[tauri::command(async)]
pub fn shortcuts_search(
    webview: tauri::Webview,
    shortcuts: State<'_, Arc<Shortcuts>>,
    query: String,
    scoped: bool,
) -> Result<Vec<ShortcutRow>, String> {
    require_panel(webview.label())?;
    let scope = if scoped { Scope::Scoped } else { Scope::All };
    Ok(shortcuts
        .catalog()
        .search(&query, scope)
        .into_iter()
        .map(|m| ShortcutRow { id: m.shortcut.id, name: m.shortcut.name, input: m.input })
        .collect())
}

/// ↵ on a shortcut row. Returns once it has started; how it ended goes to `on_event`.
#[tauri::command]
pub async fn shortcuts_run(
    webview: tauri::Webview,
    shortcuts: State<'_, Arc<Shortcuts>>,
    request: ShortcutRunRequest,
    on_event: tauri::ipc::Channel<ShortcutEvent>,
) -> Result<ShortcutStarted, String> {
    require_panel(webview.label())?;
    let sink: super::Sink = Arc::new(move |event| {
        // A panel that went away (a reload) dropped the channel; the run ends all the same.
        let _ = on_event.send(event);
    });
    shortcuts.inner().start(request, sink).await.map_err(|e| e.to_string())
}

/// ⌘. on a running shortcut.
#[tauri::command]
pub fn shortcuts_cancel(webview: tauri::Webview, shortcuts: State<'_, Arc<Shortcuts>>, run_id: String) -> Result<(), String> {
    require_panel(webview.label())?;
    shortcuts.cancel(&run_id).map_err(|e| e.to_string())
}

/// ⌘. with no field run going: every shortcut running on a clip stopped (`Shortcuts::stop_verbs`),
/// and the names of those stopped — none when nothing was running on a clip.
#[tauri::command]
pub fn shortcuts_stop_verbs(webview: tauri::Webview, shortcuts: State<'_, Arc<Shortcuts>>) -> Result<Vec<String>, String> {
    require_panel(webview.label())?;
    Ok(shortcuts.stop_verbs())
}

/// ↵ on the card: the output Rust kept for `run_id`, pasted where the user was typing.
#[tauri::command]
pub async fn shortcuts_paste(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shortcuts: State<'_, Arc<Shortcuts>>,
    run_id: String,
) -> Result<(), String> {
    require_panel(webview.label())?;
    let text = shortcuts.output(&run_id).map_err(|e| e.to_string())?;
    paste_owned_text(&app, &state, text).await
}

/// ⌘C on the card: the same text, on the clipboard as Dibs's own write.
#[tauri::command(async)]
pub fn shortcuts_copy(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shortcuts: State<'_, Arc<Shortcuts>>,
    run_id: String,
) -> Result<(), String> {
    require_panel(webview.label())?;
    let text = shortcuts.output(&run_id).map_err(|e| e.to_string())?;
    copy_owned_text(&state, text)
}
