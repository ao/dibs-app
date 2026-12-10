//! The field's calendar commands.
//!
//! **Every one takes the field's text, never a reminder's fields** (`agenda`'s module docs): the
//! title and the due time are read out of the text here, in Rust, with the Mac's own clock — the
//! webview only supplies its locale and whether its clock is 12-hour, which decide how a bare `5`
//! reads, as they do for the answers row (`answers::Env::current`).

use std::sync::Arc;

use tauri::State;

use crate::answers::Env;
use crate::ipc::commands::{require_panel, AppState};

use super::store::AgendaAccess;
use super::{reads_as_you_type, Agenda, AgendaAnswer, AgendaPreview};

/// The row for the field's text, or nothing. Pure — no EventKit — so it is asked per keystroke:
/// off the main thread, so a keystroke never waits behind the panel's own work, and from the
/// clipboard panel's page alone, as every calendar command is.
#[tauri::command(async)]
pub fn agenda_preview(
    webview: tauri::Webview,
    agenda: State<'_, Arc<Agenda>>,
    text: String,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<Option<AgendaPreview>, String> {
    require_panel(webview.label())?;
    Ok(agenda.preview(&text, &Env::current(locale.as_deref(), hour12)))
}

/// ↵ on a calendar row: the row's text resolved as the row was — `stamp`, from `agenda_preview` —
/// macOS asked the first time, and the read or the write done (`Agenda::run_previewed`).
#[tauri::command]
pub async fn agenda_run(
    webview: tauri::Webview,
    agenda: State<'_, Arc<Agenda>>,
    text: String,
    stamp: super::PreviewStamp,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<AgendaAnswer, String> {
    require_panel(webview.label())?;
    let env = Env::current(locale.as_deref(), hour12);
    agenda.run_previewed(&text, &stamp, &env).await.map_err(|e| e.to_string())
}

/// A read as the user types — only with `agenda.readAsYouType` on, only for a read, only once
/// access was granted. Never asks, never writes; `None` for everything else.
#[tauri::command]
pub async fn agenda_peek(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    agenda: State<'_, Arc<Agenda>>,
    text: String,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<Option<AgendaAnswer>, String> {
    require_panel(webview.label())?;
    if !reads_as_you_type(&state.settings) {
        return Ok(None);
    }
    Ok(agenda.peek(&text, &Env::current(locale.as_deref(), hour12)).await)
}

/// ⌘Z on a reminder just added, within the window.
#[tauri::command]
pub async fn agenda_undo(
    webview: tauri::Webview,
    agenda: State<'_, Arc<Agenda>>,
    token: String,
) -> Result<(), String> {
    require_panel(webview.label())?;
    agenda.undo(&token, &Env::current(None, None)).await.map_err(|e| e.to_string())
}

/// What macOS says about Calendars and Reminders, for the Permissions pane. Never asks.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AgendaAccessReport {
    pub events: AgendaAccess,
    pub reminders: AgendaAccess,
}

#[tauri::command]
pub async fn agenda_access(agenda: State<'_, Arc<Agenda>>) -> Result<AgendaAccessReport, String> {
    let (events, reminders) = agenda.access().await.map_err(|e| e.to_string())?;
    Ok(AgendaAccessReport { events, reminders })
}
