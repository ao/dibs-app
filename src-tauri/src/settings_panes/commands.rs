//! The field's System Settings commands. Each is accepted from the clipboard panel's page alone
//! (`ipc::commands::require_panel`), and each is `async` — off the main thread, as the
//! architecture lint asks of anything that reads files or loops (COMMON.md's bug class 6).
//!
//! **Each takes an opaque id and nothing else.** No command here accepts a URL, a bundle id or a
//! path from the page: Rust looks the id up in its own catalogue (`SettingsPanes::target`).

use std::sync::Arc;

use tauri::State;

use crate::ipc::commands::{copy_owned_text, require_panel, AppState};

use super::{IconSource, SettingsPanes, SettingsPanesReply, SettingsPanesStatus};

/// The panel was shown: start a build if one is due, and say where things stand.
#[tauri::command(async)]
pub fn settings_panes_status(webview: tauri::Webview, panes: State<'_, Arc<SettingsPanes>>) -> Result<SettingsPanesStatus, String> {
    require_panel(webview.label())?;
    Ok(panes.inner().status())
}

/// The rows the field's text names: All's (`scoped` false), `@settings`' (`scoped`), or inside one
/// pane (`pane`, an id from an earlier row). Reads the snapshot only.
#[tauri::command(async)]
pub fn settings_panes_search(
    webview: tauri::Webview,
    panes: State<'_, Arc<SettingsPanes>>,
    query: String,
    scoped: bool,
    pane: Option<String>,
) -> Result<SettingsPanesReply, String> {
    require_panel(webview.label())?;
    Ok(panes.inner().search(&query, scoped, pane.as_deref()))
}

/// ↵ on a row: System Settings at that pane or page — or, with `whole_pane`, at the page's pane.
#[tauri::command(async)]
pub fn settings_panes_open(webview: tauri::Webview, panes: State<'_, Arc<SettingsPanes>>, id: String, whole_pane: Option<bool>) -> Result<(), String> {
    require_panel(webview.label())?;
    if whole_pane == Some(true) {
        panes.open_pane_of(&id)
    } else {
        panes.open(&id)
    }
}

/// ⌘C on a row: its `x-apple.systempreferences:` link on the clipboard, written here — the page
/// never holds it.
#[tauri::command(async)]
pub fn settings_panes_copy_link(webview: tauri::Webview, state: State<'_, AppState>, panes: State<'_, Arc<SettingsPanes>>, id: String) -> Result<(), String> {
    require_panel(webview.label())?;
    let url = panes.link(&id)?;
    copy_owned_text(&state, url)
}

/// A row's icon as a `data:image/png` URL, or `None` for the row's own glyph.
#[tauri::command]
pub async fn settings_panes_icon(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    panes: State<'_, Arc<SettingsPanes>>,
    id: String,
) -> Result<Option<String>, String> {
    require_panel(webview.label())?;
    match panes.icon_source(&id)? {
        IconSource::Bundle(path) => {
            if let Some(known) = state.icons.cached(&path) {
                return Ok(known.map(|url| url.to_string()));
            }
            let icons = state.icons.clone();
            tokio::task::spawn_blocking(move || icons.data_url(&path).map(|u| u.to_string())).await.map_err(|e| e.to_string())
        }
        IconSource::Type(uti) => {
            let panes = panes.inner().clone();
            tokio::task::spawn_blocking(move || panes.type_icon(&uti).map(|u| u.to_string())).await.map_err(|e| e.to_string())
        }
    }
}
