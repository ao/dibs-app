//! Sync's IPC surface: what Settings › Sync, the footer and the notes banner call.
//!
//! Every command is `async` — a round reads and writes a synced folder, which on iCloud Drive can
//! take seconds, and a synchronous command would freeze the window while it did. The filesystem
//! work itself runs on a named, dedicated thread; no dataless-file policy can leak onto Tauri's
//! shared async workers. Each returns the status view the UI renders (`src/surfaces/sync/types.ts`), so a press is answered with what is
//! now true rather than with a guess.
//!
//! One command returns key material, `sync_recovery_code`, and it is the one the user asked for:
//! Settings shows it on "Show recovery code" and nowhere else. AGENTS.md §1.4 forbids sending a
//! secret to the webview; this is the deliberate exception that rule's own reason allows — the
//! recovery code exists to be read by the person — and it is never logged, cached or returned by
//! any other command.
//!
//! THE CODE NEVER REACHES THE CLIPBOARD HISTORY (sync-security #9). Settings' code cannot be
//! selected, and ⌘C on it copies nothing; its Copy button is `ipc::commands::sync_copy_recovery_code`
//! — outside `sync/`, which names nothing but what it syncs (`tests/sync_scope.rs`) — which writes it
//! as Dibs's own write (`self_write`, so capture skips it) and marked concealed (so other clipboard
//! managers skip it too). And capture refuses any copy that IS a recovery code
//! (`capture::filter::passes_content_filters`), however it got onto the pasteboard.
//!
//! FROM THE PANEL ONLY (the final round's L7). Every command takes the webview it was called from
//! and refuses any but the clipboard panel's — where Settings › Sync, the footer and the banner are
//! — by the shell's own rule (`ipc::commands::require_panel`). The Ask window has the same
//! capabilities, draws a model's output, and has no business asking for the recovery code, erasing
//! the synced copy, joining or moving it. `tests/architecture.rs` holds every `sync_*` command to it.

use std::sync::Arc;

use tauri::{State, Webview};

use super::service::{FolderCheck, FolderChoice, SyncService, SyncStatusView};
use crate::store::clips;

/// The event a round's status goes out on.
pub const SYNC_STATUS_EVENT: &str = "sync:status";

/// The shell's own gate (`ipc::commands::require_panel`), the same test of the same label, said for
/// sync: here because `sync/` names nothing beyond what it syncs (`tests/sync_scope.rs`), and held
/// to the shell's by `tests/architecture.rs`.
pub(crate) fn require_panel(label: &str) -> Result<(), String> {
    if label == crate::contracts::SurfaceId::Clipboard.label() {
        Ok(())
    } else {
        Err("Sync answers only the clipboard panel's Settings › Sync.".into())
    }
}

pub(crate) async fn on_sync_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("dibs-sync-command".into())
        .spawn(move || {
            let _ = send.send(work());
        })
        .map_err(|error| format!("Sync could not start its file worker: {error}"))?;
    receive.await.map_err(|_| "Sync's file worker stopped before it answered.".to_owned())
}

#[tauri::command(async)]
pub async fn sync_status(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.view()).await
}

#[tauri::command(async)]
pub async fn sync_set_enabled(webview: Webview, sync: State<'_, Arc<SyncService>>, enabled: bool) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.set_enabled(enabled)).await?
}

/// The provider picker's cloud folders, by name (stream FX-P's item 6).
#[tauri::command(async)]
pub async fn sync_folder_choices(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<Vec<FolderChoice>, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.folder_choices()).await
}

/// What syncing through `path` would do, or why it cannot: the picker's "Other folder…".
#[tauri::command(async)]
pub async fn sync_check_folder(webview: Webview, sync: State<'_, Arc<SyncService>>, path: String) -> Result<FolderCheck, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.check_folder(&path)).await?
}

#[tauri::command(async)]
pub async fn sync_choose_folder(webview: Webview, sync: State<'_, Arc<SyncService>>, start: Option<String>) -> Result<Option<String>, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.choose_folder(start.as_deref())).await?
}

/// Move to `path` (`None`: iCloud Drive's default). Where other Macs sync with this one, or this
/// Mac's copy is in the folder, it is refused until `confirmed` — Settings › Sync asks first, naming
/// their folder, or whether to `remove_copy` (the final round's L15, the re-check's #3,
/// `SyncService::move_folder_with`).
#[tauri::command(async)]
pub async fn sync_set_folder(
    webview: Webview,
    sync: State<'_, Arc<SyncService>>,
    path: Option<String>,
    confirmed: Option<bool>,
    remove_copy: Option<bool>,
) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || {
        sync.move_folder_with(
            path.as_deref().filter(|p| !p.trim().is_empty()),
            confirmed.unwrap_or(false),
            remove_copy.unwrap_or(false),
        )
    })
    .await?
}

#[tauri::command(async)]
pub async fn sync_recovery_code(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<String, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.recovery_code()).await?
}

#[tauri::command(async)]
pub async fn sync_join(
    webview: Webview,
    sync: State<'_, Arc<SyncService>>,
    code: String,
    through: Option<bool>,
    folder: Option<String>,
) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || {
        // `through`: "Join through Dropbox", after a join named the cloud folder the code opens (#2);
        // `folder`: the folder "Find it…" chose in macOS's window (P2).
        match folder {
            Some(folder) => sync.join_in_folder(&code, &folder),
            None if through.unwrap_or(false) => sync.join_through(&code),
            None => sync.join(&code),
        }
    })
    .await?
}

/// "Sync through Dropbox", or "Find it…" with `path`: sync through the folder this Mac's key opens
/// in when it opens nothing here (`SyncService::follow_key`, P1).
#[tauri::command(async)]
pub async fn sync_follow_key(webview: Webview, sync: State<'_, Arc<SyncService>>, path: Option<String>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.follow_key(path.as_deref())).await?
}

/// "Sync now", and "Try again" on a Keychain that refused the key (`SyncService::sync_now`).
#[tauri::command(async)]
pub async fn sync_now(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.sync_now(&clips::now_iso8601())).await
}

#[tauri::command(async)]
pub async fn sync_pause(webview: Webview, sync: State<'_, Arc<SyncService>>, paused: bool) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.pause(paused)).await
}

#[tauri::command(async)]
pub async fn sync_erase_synced_data(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.erase_synced_data(&clips::now_iso8601())).await?
}

#[tauri::command(async)]
pub async fn sync_dismiss_note(webview: Webview, sync: State<'_, Arc<SyncService>>, id: String) -> Result<(), String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.dismiss_note(&id)).await
}

/// "Try again" on an erase the other Macs were not told of (`SyncService::retry_erase`): refused,
/// with why, while it is still not sent (the final round's L19).
#[tauri::command(async)]
pub async fn sync_retry_erase(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.retry_erase()).await?
}

/// "A Mac was lost…" (`SyncService::lost_mac`): the old code retired, a new synced copy started.
/// Settings asks for the new code next, with `sync_recovery_code`.
#[tauri::command(async)]
pub async fn sync_lost_mac(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.lost_mac(&clips::now_iso8601())).await?
}

/// "Start a new synced copy here" (`SyncService::start_here`): the way out when the folder holds a
/// Nest this Mac cannot join.
#[tauri::command(async)]
pub async fn sync_start_here(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.start_here()).await?
}

/// "Forget that Mac" (`SyncService::forget_mac`): the way out of the stop for a Mac whose files have
/// all gone from the folder, `device` being the id its problem names.
#[tauri::command(async)]
pub async fn sync_forget_mac(webview: Webview, sync: State<'_, Arc<SyncService>>, device: String) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.forget_mac(&device)).await?
}

/// Whether this Mac holds a sync key, read now: Settings › Sync with sync off.
#[tauri::command(async)]
pub async fn sync_check_key(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.check_key()).await
}

/// "Remove the copy", which turning the backup off asks on a Mac alone (`SyncService::remove_copy`,
/// the orchestrator's ruling 6).
#[tauri::command(async)]
pub async fn sync_remove_copy(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.remove_copy(&clips::now_iso8601())).await?
}

/// About how many bytes of this Mac's history a join sends (`SyncService::upload_size`).
#[tauri::command(async)]
pub async fn sync_upload_size(webview: Webview, sync: State<'_, Arc<SyncService>>) -> Result<u64, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.upload_size()).await?
}

/// "OK" on a Mac that left this folder (`SyncService::dismiss_left`).
#[tauri::command(async)]
pub async fn sync_dismiss_left(webview: Webview, sync: State<'_, Arc<SyncService>>, device: String) -> Result<SyncStatusView, String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    on_sync_thread(move || sync.dismiss_left(&device)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sync_file_work_never_runs_on_the_callers_async_worker() {
        let caller = std::thread::current().id();
        let (worker, name) = on_sync_thread(|| {
            (
                std::thread::current().id(),
                std::thread::current().name().unwrap_or_default().to_owned(),
            )
        })
        .await
        .unwrap();

        assert_ne!(worker, caller, "sync file work stayed on the caller's shared async worker");
        assert_eq!(name, "dibs-sync-command");
    }
}
