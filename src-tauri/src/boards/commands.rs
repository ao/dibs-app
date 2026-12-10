//! The panel's board commands. Each is accepted from the clipboard panel's page alone
//! (`require_panel`), the only surface that draws boards.
//!
//! Every write refreshes the [`BoardIndex`] the "Remove from board…" verb reads, so the verb list
//! is right the next time ⌘K opens.
//!
//! **Every one runs off the main thread** (`#[tauri::command(async)]`): a synchronous command runs
//! inline on it (tauri-macros 2.6), and these read up to a full board — its 1,000 clips, and for
//! sync its 1,000 members — which froze the panel for the length of the read, on every ⌥⌘↓ held
//! down (bug hunt 040 #6). `the_board_commands_run_off_the_main_thread` holds each attribute.
//!
//! **Every one answers, even when it panics** (`ipc::answered`): the panel sends them one at a time
//! (`boardsIpc.ts`), and a command that never answered held every board command after it.

use std::sync::Arc;
use std::time::SystemTime;

use tauri::State;

use super::index::BoardIndex;
use crate::contracts::Clip;
use crate::ipc::answered::answered;
use crate::ipc::commands::{require_panel, AppState};
use crate::store::boards::{self, BoardAddOutcome, BoardMove, BoardRef, BoardSummary, DeletedBoard, Direction, RemovedMember};
use crate::store::Store;

fn said<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Tell sync these boards changed: each is read as it is now and published as what changed
/// (`sync::service::board_changed`, `sync::local::narrow`).
fn tell_sync<'a>(webview: &tauri::Webview, state: &AppState, ids: impl IntoIterator<Item = &'a str>) {
    use tauri::Manager;
    for id in ids {
        crate::sync::service::tell(webview.app_handle(), || crate::sync::service::board_changed(&state.store, id));
    }
}

/// Every live board, in the user's order.
#[tauri::command(async)]
pub fn boards_list(webview: tauri::Webview, state: State<'_, AppState>) -> Result<Vec<BoardSummary>, String> {
    answered("boards_list", || {
        require_panel(webview.label())?;
        boards::list(&state.store).map_err(said)
    })
}

#[tauri::command(async)]
pub fn board_create(webview: tauri::Webview, state: State<'_, AppState>, name: String) -> Result<BoardSummary, String> {
    answered("board_create", || {
        require_panel(webview.label())?;
        let made = boards::create(&state.store, &name).map_err(said)?;
        tell_sync(&webview, &state, [made.id.as_str()]);
        Ok(made)
    })
}

#[tauri::command(async)]
pub fn board_rename(webview: tauri::Webview, state: State<'_, AppState>, id: String, name: String) -> Result<BoardSummary, String> {
    answered("board_rename", || {
        require_panel(webview.label())?;
        let renamed = boards::rename(&state.store, &id, &name).map_err(said)?;
        tell_sync(&webview, &state, [id.as_str()]);
        Ok(renamed)
    })
}

/// ⌥⌘↑ / ⌥⌘↓ on a board. `false` at an end of the list.
#[tauri::command(async)]
pub fn board_move(webview: tauri::Webview, state: State<'_, AppState>, id: String, direction: Direction) -> Result<bool, String> {
    answered("board_move", || {
        require_panel(webview.label())?;
        let moved = boards::move_board_reporting(&state.store, &id, direction).map_err(said)?;
        let changed = changed_by_move(&state.store, &id, moved).map_err(said)?;
        tell_sync(&webview, &state, changed.iter().map(String::as_str));
        Ok(moved != BoardMove::AtTheEnd)
    })
}

/// The boards a move changed, for sync: the one that moved — or, when there was no room between
/// its new neighbours and the list was given fresh keys, every board; and none at an end of the
/// list. Each is read whole to be told (`sync::service::board_changed`, a read per member), so
/// telling all 64 of every move was up to 64,000 member reads a press (bug hunt 040 #6).
fn changed_by_move(store: &Store, id: &str, moved: BoardMove) -> crate::store::Result<Vec<String>> {
    Ok(match moved {
        BoardMove::AtTheEnd => Vec::new(),
        BoardMove::Moved => vec![id.to_owned()],
        BoardMove::Respread => boards::list(store)?.into_iter().map(|b| b.id).collect(),
    })
}

/// ⌥⌫ on a board: the board, and no clip.
#[tauri::command(async)]
pub fn board_delete(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    index: State<'_, Arc<BoardIndex>>,
    id: String,
) -> Result<DeletedBoard, String> {
    answered("board_delete", || {
        require_panel(webview.label())?;
        let deleted = boards::delete(&state.store, &id, SystemTime::now()).map_err(said)?;
        index.refresh(&state.store);
        tell_sync(&webview, &state, [id.as_str()]);
        Ok(deleted)
    })
}

/// ⌘Z in the boards list.
#[tauri::command(async)]
pub fn board_undo_delete(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    index: State<'_, Arc<BoardIndex>>,
) -> Result<BoardSummary, String> {
    answered("board_undo_delete", || {
        require_panel(webview.label())?;
        let back = boards::undo_delete(&state.store).map_err(said)?;
        index.refresh(&state.store);
        tell_sync(&webview, &state, [back.id.as_str()]);
        Ok(back)
    })
}

/// A board's clips, in its order.
#[tauri::command(async)]
pub fn board_clips(webview: tauri::Webview, state: State<'_, AppState>, id: String) -> Result<Vec<Clip>, String> {
    answered("board_clips", || {
        require_panel(webview.label())?;
        boards::clips(&state.store, &id).map_err(said)
    })
}

/// "Add to board…": the clips, at the top, in the order given.
#[tauri::command(async)]
pub fn board_add(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    index: State<'_, Arc<BoardIndex>>,
    board_id: String,
    clip_ids: Vec<String>,
) -> Result<BoardAddOutcome, String> {
    answered("board_add", || {
        require_panel(webview.label())?;
        let added = boards::add(&state.store, &board_id, &clip_ids).map_err(said)?;
        index.refresh(&state.store);
        tell_sync(&webview, &state, [board_id.as_str()]);
        Ok(added)
    })
}

/// ⌥⌫ inside a board: off the board, still in the history. What ⌘Z needs to put it back.
#[tauri::command(async)]
pub fn board_remove(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    index: State<'_, Arc<BoardIndex>>,
    board_id: String,
    clip_id: String,
) -> Result<Option<RemovedMember>, String> {
    answered("board_remove", || {
        require_panel(webview.label())?;
        let removed = boards::remove(&state.store, &board_id, &clip_id).map_err(said)?;
        index.refresh(&state.store);
        tell_sync(&webview, &state, [board_id.as_str()]);
        Ok(removed)
    })
}

/// ⌘Z inside a board.
#[tauri::command(async)]
pub fn board_restore_member(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    index: State<'_, Arc<BoardIndex>>,
    member: RemovedMember,
) -> Result<BoardSummary, String> {
    answered("board_restore_member", || {
        require_panel(webview.label())?;
        let board = boards::restore_member(&state.store, &member).map_err(said)?;
        index.refresh(&state.store);
        tell_sync(&webview, &state, [member.board_id.as_str()]);
        Ok(board)
    })
}

/// ⌥⌘↑ / ⌥⌘↓ on a clip inside a board.
#[tauri::command(async)]
pub fn board_move_clip(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    board_id: String,
    clip_id: String,
    direction: Direction,
) -> Result<bool, String> {
    answered("board_move_clip", || {
        require_panel(webview.label())?;
        let moved = boards::move_clip(&state.store, &board_id, &clip_id, direction).map_err(said)?;
        tell_sync(&webview, &state, [board_id.as_str()]);
        Ok(moved)
    })
}

/// The boards a clip is on: the preview pane's line, and what "Remove from board…" lists.
#[tauri::command(async)]
pub fn boards_for_clip(webview: tauri::Webview, state: State<'_, AppState>, clip_id: String) -> Result<Vec<BoardRef>, String> {
    answered("boards_for_clip", || {
        require_panel(webview.label())?;
        boards::boards_for_clip(&state.store, &clip_id).map_err(said)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bug hunt 040 #6: at the cap of 64 boards, a move tells sync of one board, not 64.
    #[test]
    fn a_move_tells_sync_of_the_board_that_moved_and_of_every_board_only_after_a_respread() {
        let s = Store::open_in_memory().unwrap();
        let ids: Vec<String> = (0..boards::MAX_BOARDS).map(|i| boards::create(&s, &format!("Board {i}")).unwrap().id).collect();
        let moved = boards::move_board_reporting(&s, &ids[10], Direction::Down).unwrap();
        assert_eq!(changed_by_move(&s, &ids[10], moved).unwrap(), [ids[10].clone()]);
        let at_end = boards::move_board_reporting(&s, &ids[0], Direction::Up).unwrap();
        assert!(changed_by_move(&s, &ids[0], at_end).unwrap().is_empty(), "nothing moved, so nothing is told");
        s.conn().execute("UPDATE boards SET position = 'V'", []).unwrap();
        let spread = boards::move_board_reporting(&s, &ids[20], Direction::Up).unwrap();
        assert_eq!(changed_by_move(&s, &ids[20], spread).unwrap().len(), boards::MAX_BOARDS, "a respread changed every key");
    }

    /// A synchronous command runs on the main thread; every board command reads the store, and
    /// some read a whole board. Read from the attribute above each, as `tests/architecture.rs`
    /// holds the delete window's commands.
    #[test]
    fn the_board_commands_run_off_the_main_thread() {
        let source = include_str!("commands.rs");
        let body = &source[..source.find("#[cfg(test)]").unwrap()];
        let mut seen = 0;
        for (at, _) in body.match_indices("\npub fn ") {
            let name = body[at + 8..].split('(').next().unwrap();
            let attribute = body[..at].rfind("#[tauri::command").map(|i| &body[i..at]).unwrap_or_else(|| panic!("`{name}` has no command attribute"));
            assert!(attribute.starts_with("#[tauri::command(async)]"), "`{name}` runs on the main thread");
            seen += 1;
        }
        assert_eq!(seen, 12, "the probe found {seen} commands, not the twelve there are");
    }
}
