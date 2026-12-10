//! Settings › Storage's Export…: a folder chosen in the system's chooser, then the export, off the
//! main thread, one transfer at a time with any import (`import::commands::Transfers`).

use super::ExportReport;
use crate::import::commands::{logged, own_folder, unjoined, Transfers};
use crate::import::TransferProgress;
use crate::ipc::commands::AppState;
use crate::ipc::events;
use std::sync::Arc;
use std::time::SystemTime;
use tauri::{AppHandle, Manager, State};

/// Ask where, then export there. `None` when the user cancels the chooser: nothing was made.
#[tauri::command]
pub async fn export_history(
    app: AppHandle,
    state: State<'_, AppState>,
    transfers: State<'_, Arc<Transfers>>,
) -> Result<Option<ExportReport>, String> {
    const NOT_STARTED: &str = "the export did not start";
    let in_flight = transfers.begin().map_err(|e| e.kind().to_owned())?;
    let dialog = transfers.dialog().ok_or_else(|| logged(NOT_STARTED, "choosing a folder needs macOS"))?;
    let documents = app.path().document_dir().ok();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("dibs-choose-export".into())
        .spawn(move || {
            let _ = tx.send(dialog.ask_from("Choose where to put the export", "Export Here", documents.as_deref()));
        })
        .map_err(|e| logged(NOT_STARTED, format!("could not show the folder chooser: {e}")))?;
    let answer = rx.await.map_err(|_| logged(NOT_STARTED, "the folder chooser closed without an answer"))?;
    let Some(parent) = answer.map_err(|e| logged(NOT_STARTED, e))? else {
        return Ok(None);
    };
    let data_dir = own_folder(&app, NOT_STARTED)?;
    let store = state.store.clone();
    let shared = transfers.inner().clone();
    let emitter = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut progress = |p: TransferProgress| events::emit(&emitter, events::DibsEvent::TRANSFER_PROGRESS, p);
        super::export(&store, &data_dir, &parent, SystemTime::now(), &mut progress, shared.cancel_flag())
    })
    .await
    .map_err(|e| unjoined("the export", &e))?;
    drop(in_flight);
    result.map(Some).map_err(|e| e.kind().to_owned())
}
