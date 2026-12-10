//! A command the panel sends in turn answers, even when its body panics.
//!
//! The panel sends each family's commands one at a time — notes, a clip's pin, name and hide,
//! setting writes, boards, snippets (`src/surfaces/clipboard/inTurn.ts`) — each waiting for the one
//! before it to answer. Tauri never answers a command whose body panicked: an async command's body
//! runs inside the task `InvokeResolver::respond_async_serialized` spawns (tauri 2.11), which
//! awaits it with no `catch_unwind`, and release builds unwind (`[profile.release] panic =
//! "unwind"`, for the capture poller's guard). Tokio drops the task, the resolver goes with it, and
//! the invoke's promise in the webview is never settled. So one panic held every later command of
//! its family, until Dibs was quit (ff1's re-check). A synchronous one (`list_notes`, `get_note`,
//! `create_note`) is no better off: it panics on the main thread, out through the webview's own
//! callback, and is wrapped as well.
//!
//! [`answered`] turns the panic into an error answer, which is what the queue waits for. What the
//! body was doing when it panicked is not undone — a store write it made stays made, and a store
//! lock it held stays poisoned (`Store::conn` refuses a poisoned lock by design), so the commands
//! after it answer with this error too rather than act on a connection nobody has audited. That
//! is the honest end: every one answers, and says to reopen Dibs.
//!
//! `tests/architecture.rs` holds every command a queue sends to this: each one's body is one call
//! of [`answered`], under its own name.

/// What the panel is told when a command panicked: it may have done part of what was asked, and
/// reopening Dibs is what clears a poisoned lock.
pub const PANICKED: &str =
    "Dibs hit an internal error and may not have finished it. If it happens again, quit Dibs and open it again.";

/// `body`'s answer, or [`PANICKED`] if it panicked.
///
/// Logged by the command's name and nothing else. A panic's message can quote a clip — an
/// `unwrap()` on an error carrying its text, a slice at a byte inside a character — and the panic
/// hook has already written its place, with the message redacted (`diagnostics`).
///
/// `AssertUnwindSafe`, because nothing the body borrowed is read again as if the panic had not
/// happened: the store's lock is poisoned and refused, and every other piece of state a command
/// touches is behind its own lock or is the database, whose open transaction rolled back as it
/// unwound.
pub fn answered<T>(command: &'static str, body: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(answer) => answer,
        Err(_) => {
            tracing::error!(command, "a command panicked; it was answered with an error");
            Err(PANICKED.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    /// ff1's re-check: a panicking command never answered, so the queue its family is sent through
    /// waited for it until Dibs was quit. Run as Tauri runs an async command — the body in a task
    /// on the runtime, the answer what the task returns — the panic is an answer, not a dead task.
    #[test]
    fn a_command_that_panics_still_answers_with_an_error() {
        fn body() -> Result<u32, String> {
            panic!("a board went missing")
        }
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
        let task = runtime.spawn(async { answered("boards_list", body) });
        let answer = runtime.block_on(task).expect("the task ended with an answer, not a panic");
        assert_eq!(answer, Err(PANICKED.to_owned()));

        // The control, and what Tauri does without it: the same panic, unwrapped, ends the task with
        // nothing to answer.
        let bare = runtime.spawn(async { body() });
        assert!(runtime.block_on(bare).expect_err("the bare body answers").is_panic());

        // An answer, or a refusal, passes through untouched.
        assert_eq!(answered("boards_list", || Ok::<_, String>(7)), Ok(7));
        assert_eq!(answered("boards_list", || Err::<u32, _>("refused".to_owned())), Err("refused".to_owned()));
    }

    /// A panic while the store's lock is held poisons it, and `Store::conn` refuses a poisoned lock
    /// rather than hand on a connection a panicked holder left (`store/mod.rs`). Every command after
    /// it panics there too — and each of them still answers, so nothing waits on them.
    #[test]
    fn the_commands_after_a_panic_that_held_the_store_answer_too() {
        let store = Store::open_in_memory().expect("store");
        let first = answered("board_create", || -> Result<(), String> {
            let _held = store.conn();
            panic!("a write went wrong");
        });
        assert_eq!(first, Err(PANICKED.to_owned()));
        for _ in 0..3 {
            let next = answered("boards_list", || crate::store::boards::list(&store).map_err(|e| e.to_string()));
            assert_eq!(next.map(|boards| boards.len()), Err(PANICKED.to_owned()));
        }
    }
}
