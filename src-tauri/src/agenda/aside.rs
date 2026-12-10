//! The panel stepping aside for another process's dialog — macOS's permission prompt, a shortcut's
//! own "Choose from Menu" — and coming back: the rule, apart from AppKit, so it is a test.
//!
//! The panel sits at `NSPopUpMenuWindowLevel` (101), above ordinary windows *and* system dialogs,
//! so a dialog of someone else's opens behind it (`platform/macos/native/eventkit.rs` has the
//! measurement). [`StepAside`] lowers it for as long as one may be up.
//!
//! **Nested**: a prompt and a run, or two runs, can overlap. The last to come back raises the
//! panel; one in between changes nothing.
//!
//! **Every step aside lowers the panel**, not only the first: a show while one is aside used to put
//! the panel back at its own level (`panel.rs` sets it on every show), and a second run then found
//! the count above zero, lowered nothing, and asked its question behind the panel (bug hunt 030,
//! mini #4). And **a show while one is aside keeps the panel below** ([`level_for_show`]), so a
//! hide and a show over an open prompt do not cover it (I8).
//!
//! **Undone by a guard** ([`Aside`]): a panic or an early return between the two halves used to
//! leave the count above zero, and the panel lowered, for the rest of the session.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::PromptHost;

/// Where the panel's level is set. The real one hops to the main thread and waits
/// (`eventkit::PanelPromptHost`); a test's records a number.
pub trait PanelLevel: Send + Sync {
    fn set(&self, level: isize);
}

/// Steps the panel aside and back, counting how many are aside.
pub struct StepAside<L> {
    /// How many are aside now. Held across `level.set`, so two callers' moves reach the panel in
    /// the order they were made.
    depth: Mutex<usize>,
    /// The same count, for a show on the main thread to read without the lock — which the main
    /// thread must never wait on, since `level.set` waits on the main thread while holding it.
    shown: &'static AtomicUsize,
    level: L,
    /// The panel's own level, and the one it steps down to.
    own: isize,
    below: isize,
}

impl<L: PanelLevel> StepAside<L> {
    pub fn new(level: L, shown: &'static AtomicUsize, own: isize, below: isize) -> Self {
        Self { depth: Mutex::new(0), shown, level, own, below }
    }

    /// How many are aside now.
    pub fn depth(&self) -> usize {
        self.shown.load(Ordering::SeqCst)
    }
}

/// The level a show puts the panel at, given how many are aside: below other processes' dialogs
/// while one may be up, its own otherwise.
pub fn level_for_show(aside: &AtomicUsize, own: isize, below: isize) -> isize {
    if aside.load(Ordering::SeqCst) > 0 {
        below
    } else {
        own
    }
}

impl<L: PanelLevel> PromptHost for StepAside<L> {
    fn before_prompt(&self) {
        let mut depth = self.depth.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *depth += 1;
        self.shown.store(*depth, Ordering::SeqCst);
        // Every time, not only the first: a show since may have put the panel back up.
        self.level.set(self.below);
    }

    fn after_prompt(&self) {
        let mut depth = self.depth.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *depth = depth.saturating_sub(1);
        self.shown.store(*depth, Ordering::SeqCst);
        if *depth == 0 {
            self.level.set(self.own);
        }
    }
}

/// One step aside, undone when this is dropped — at the end of the prompt or the run, in a panic,
/// or on an early return.
pub struct Aside {
    host: Option<Arc<dyn PromptHost>>,
    /// Whether the step back is handed to a blocking thread rather than made here: the host waits
    /// on the main thread, which an async worker must not do.
    offload: bool,
}

impl Aside {
    /// Step aside on this thread, which may block — the EventKit thread.
    pub fn here(host: Arc<dyn PromptHost>) -> Self {
        host.before_prompt();
        Self { host: Some(host), offload: false }
    }

    /// Step aside from async code: both halves off the async workers. A future dropped while it
    /// steps aside still steps back — the guard is made on the blocking thread, and dropped there
    /// with the task's output if nobody is left to take it.
    pub async fn step(host: Arc<dyn PromptHost>) -> Self {
        let made = tauri::async_runtime::spawn_blocking(move || {
            host.before_prompt();
            Self { host: Some(host), offload: true }
        })
        .await;
        // A host that panicked stepping aside stepped nothing aside to undo.
        made.unwrap_or(Self { host: None, offload: true })
    }

    /// Step back now, and wait until the panel has moved.
    pub async fn back(mut self) {
        if let Some(host) = self.host.take() {
            let _ = tauri::async_runtime::spawn_blocking(move || host.after_prompt()).await;
        }
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        let Some(host) = self.host.take() else { return };
        if self.offload {
            // Not waited for: a drop cannot await, and the panel moving a moment later is the
            // whole of what is lost.
            drop(tauri::async_runtime::spawn_blocking(move || host.after_prompt()));
        } else {
            host.after_prompt();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicIsize;
    use std::sync::Arc;

    const OWN: isize = 101;
    const BELOW: isize = 0;

    /// A panel that is only its level.
    #[derive(Clone, Default)]
    struct Panel(Arc<AtomicIsize>);

    impl Panel {
        fn level(&self) -> isize {
            self.0.load(Ordering::SeqCst)
        }
        /// What `MacPanel::show` does to the level: hidden and shown again, mid-run.
        fn reshow(&self, aside: &AtomicUsize) {
            self.0.store(level_for_show(aside, OWN, BELOW), Ordering::SeqCst);
        }
    }

    impl PanelLevel for Panel {
        fn set(&self, level: isize) {
            self.0.store(level, Ordering::SeqCst);
        }
    }

    fn host() -> (StepAside<Panel>, Panel, &'static AtomicUsize) {
        let panel = Panel::default();
        panel.0.store(OWN, Ordering::SeqCst);
        let shown: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(0)));
        (StepAside::new(panel.clone(), shown, OWN, BELOW), panel, shown)
    }

    #[test]
    fn a_second_run_after_the_panel_was_shown_again_still_has_it_below_its_dialog() {
        // Run A is going; the panel is hidden and shown again (back to 101, `assert_space_flags`);
        // run B starts. Its "Choose from Menu" must not open behind the panel.
        let (aside, panel, shown) = host();
        aside.before_prompt();
        assert_eq!(panel.level(), BELOW);
        panel.reshow(shown);
        aside.before_prompt();
        assert_eq!(panel.level(), BELOW, "run B's dialog opened behind the panel");
        aside.after_prompt();
        assert_eq!(panel.level(), BELOW, "the panel came back while run A could still ask");
        aside.after_prompt();
        assert_eq!(panel.level(), OWN);
    }

    #[test]
    fn a_show_while_a_prompt_is_up_keeps_the_panel_below_it_until_the_prompt_ends() {
        let (aside, panel, shown) = host();
        aside.before_prompt();
        panel.reshow(shown);
        assert_eq!(panel.level(), BELOW, "a show put the panel back over the prompt");
        aside.after_prompt();
        assert_eq!(panel.level(), OWN);
        panel.reshow(shown);
        assert_eq!(panel.level(), OWN, "a show with nothing aside left the panel lowered");
    }

    #[test]
    fn a_guard_steps_back_however_its_owner_ends() {
        let (aside, panel, shown) = host();
        let aside: Arc<dyn PromptHost> = Arc::new(aside);
        {
            let _one = Aside::here(aside.clone());
            assert_eq!(panel.level(), BELOW);
        }
        assert_eq!((panel.level(), shown.load(Ordering::SeqCst)), (OWN, 0));
        // A panic between the halves: the guard is dropped as it unwinds.
        let host = aside.clone();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = Aside::here(host);
            panic!("the prompt threw");
        }));
        assert!(unwound.is_err());
        assert_eq!((panel.level(), shown.load(Ordering::SeqCst)), (OWN, 0), "a panic left the panel lowered");
    }

    #[tokio::test]
    async fn a_guard_made_from_async_code_steps_back_when_dropped_too() {
        let (aside, panel, shown) = host();
        let aside: Arc<dyn PromptHost> = Arc::new(aside);
        let guard = Aside::step(aside.clone()).await;
        assert_eq!(panel.level(), BELOW);
        guard.back().await;
        assert_eq!((panel.level(), shown.load(Ordering::SeqCst)), (OWN, 0));
        let dropped = Aside::step(aside).await;
        drop(dropped);
        for _ in 0..10_000 {
            if shown.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert_eq!((panel.level(), shown.load(Ordering::SeqCst)), (OWN, 0), "a dropped guard left the panel lowered");
    }

    #[test]
    fn a_return_that_was_never_a_step_aside_changes_nothing_below_zero() {
        let (aside, panel, shown) = host();
        aside.after_prompt();
        assert_eq!((panel.level(), shown.load(Ordering::SeqCst)), (OWN, 0));
        aside.before_prompt();
        assert_eq!(panel.level(), BELOW);
    }
}
