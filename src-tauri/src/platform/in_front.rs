//! A native confirmation in front of the panel, and the keyboard handed back after — the order
//! of the steps, here so it is tested on every platform; `platform/macos/alert.rs` is the AppKit
//! host (`MacAlertConfirmer`).
//!
//! ## Why this is not `osascript` any more
//!
//! "Turn on shell commands?" was a `display alert` in an `osascript` of its own. That process is
//! an ordinary app: its alert is a window at the normal modal level, and the panel sits at 101
//! (`NSPopUpMenuWindowLevel`), above ordinary windows and modal dialogs alike — so the alert
//! opened **behind** the panel that asked for it (the owner's report, 2026-10-28). Over a
//! full-screen app it was worse: activating another app there switches Spaces.
//!
//! So the alert is Dibs's own, in process, and drawn the way *Save image as…* already is
//! (`save_dialog.rs`, whose reasons hold here):
//!
//! 1. **Before anything moves,** who was frontmost and which window had the keyboard are read —
//!    activating Dibs changes both answers.
//! 2. **Dibs becomes a `Regular` app and active,** because an `Accessory` app cannot reliably
//!    make itself active, and an alert in an inactive app draws but does not get the keys.
//! 3. **The alert runs one level above the panel** ([`ABOVE_PANEL`]), on the Space it was asked
//!    from (`MoveToActiveSpace | FullScreenAuxiliary`), so it is in front over any app,
//!    full-screen ones included, whatever orders the panel front meanwhile. One above and not at
//!    the panel's own level: the alert has no pop-up menus to keep in front of it, which is
//!    what kept the save dialog at 101.
//! 4. **Cancel is the first button, so it is the default** — ↵ and ⎋ both say no; a ↵ still
//!    held from the panel cannot say yes. The alert is modal: nothing in the panel acts while
//!    it is up.
//! 5. **After, yes or no,** Dibs goes back to `Accessory`, hands activation back to the app
//!    that had it (or deactivates, when that was Dibs), and makes the panel key again once the
//!    window server says Dibs is no longer active — so the field has the keyboard, and the
//!    next paste is not refused as a paste into Dibs.

/// The button that says no — first, and so the default.
pub const CANCEL: &str = "Cancel";

/// How far above the panel's level the alert is drawn.
pub const ABOVE_PANEL: i64 = 1;

/// One alert, as the host is asked to run it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert<'a> {
    pub title: &'a str,
    pub message: &'a str,
    /// In the order they are added; the first is the default (↵).
    pub buttons: [&'a str; 2],
    /// Its window level: above the panel's.
    pub level: i64,
}

impl Alert<'_> {
    /// Which of [`Self::buttons`] says yes.
    pub const YES: usize = 1;
}

/// What the confirmation needs from the platform, in the order [`confirm_in_front`] calls it.
pub trait AlertHost {
    /// The process that is frontmost now — the one to hand activation back to.
    fn frontmost_app(&self) -> Option<i32>;
    /// Dibs's own process.
    fn this_app(&self) -> i32;
    /// Remember the window that has the keyboard now, to give it back after.
    fn remember_key_window(&self);
    /// `Regular`, and active.
    fn become_regular_and_active(&self);
    /// Run `alert`, modal, and say which button was chosen (an index into its buttons; `None`
    /// when it closed without one).
    fn run_alert(&self, alert: &Alert<'_>) -> Option<usize>;
    /// Back to `Accessory`.
    fn become_accessory(&self);
    /// Hand activation to `pid`.
    fn activate(&self, pid: i32);
    /// Stop being the active app, when there is nobody to hand activation to.
    fn deactivate(&self);
    /// Make the remembered window key again, once Dibs is no longer active.
    fn give_the_keyboard_back(&self);
}

/// Ask `title` / `message` with Cancel and `ok`, in front of the panel at `panel_level`, and put
/// everything back after. `true` only when `ok` was chosen.
pub fn confirm_in_front(host: &dyn AlertHost, title: &str, message: &str, ok: &str, panel_level: i64) -> bool {
    let previous = host.frontmost_app();
    let ours = host.this_app();
    host.remember_key_window();
    host.become_regular_and_active();
    let chosen = host.run_alert(&Alert {
        title,
        message,
        buttons: [CANCEL, ok],
        level: panel_level + ABOVE_PANEL,
    });
    host.become_accessory();
    match previous.filter(|pid| *pid != ours) {
        Some(pid) => host.activate(pid),
        None => host.deactivate(),
    }
    host.give_the_keyboard_back();
    chosen == Some(Alert::YES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PANEL_LEVEL: i64 = 101;

    /// The alert as the host was asked to draw it: title, message, buttons, level.
    type Drawn = (String, String, [String; 2], i64);

    struct Recorder {
        frontmost: Option<i32>,
        ours: i32,
        answer: Option<usize>,
        log: RefCell<Vec<String>>,
        alert: RefCell<Option<Drawn>>,
    }

    impl Recorder {
        fn new(frontmost: Option<i32>, answer: Option<usize>) -> Self {
            Self { frontmost, ours: 7, answer, log: RefCell::new(Vec::new()), alert: RefCell::new(None) }
        }
        fn note(&self, step: &str) {
            self.log.borrow_mut().push(step.to_owned());
        }
        fn steps(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
    }

    impl AlertHost for Recorder {
        fn frontmost_app(&self) -> Option<i32> {
            self.note("frontmost");
            self.frontmost
        }
        fn this_app(&self) -> i32 {
            self.ours
        }
        fn remember_key_window(&self) {
            self.note("remember key window");
        }
        fn become_regular_and_active(&self) {
            self.note("regular and active");
        }
        fn run_alert(&self, alert: &Alert<'_>) -> Option<usize> {
            self.note("alert");
            *self.alert.borrow_mut() = Some((
                alert.title.to_owned(),
                alert.message.to_owned(),
                alert.buttons.map(str::to_owned),
                alert.level,
            ));
            self.answer
        }
        fn become_accessory(&self) {
            self.note("accessory");
        }
        fn activate(&self, pid: i32) {
            self.note(&format!("activate {pid}"));
        }
        fn deactivate(&self) {
            self.note("deactivate");
        }
        fn give_the_keyboard_back(&self) {
            self.note("keyboard back");
        }
    }

    #[test]
    fn reads_who_was_in_front_before_dibs_activates_and_hands_it_back_after() {
        let host = Recorder::new(Some(42), Some(Alert::YES));
        assert!(confirm_in_front(&host, "Turn on?", "Commands run as you.", "Turn On", PANEL_LEVEL));
        assert_eq!(
            host.steps(),
            [
                "frontmost",
                "remember key window",
                "regular and active",
                "alert",
                "accessory",
                "activate 42",
                "keyboard back",
            ]
        );
    }

    #[test]
    fn is_drawn_above_the_panel_with_cancel_first_so_it_is_the_default() {
        let host = Recorder::new(Some(42), Some(0));
        confirm_in_front(&host, "Turn on?", "Commands run as you.", "Turn On", PANEL_LEVEL);
        let (title, message, buttons, level) = host.alert.borrow().clone().unwrap();
        assert_eq!((title.as_str(), message.as_str()), ("Turn on?", "Commands run as you."));
        assert_eq!(buttons, ["Cancel".to_owned(), "Turn On".to_owned()]);
        assert!(level > PANEL_LEVEL, "the alert must be in front of the panel, not behind it");
    }

    #[test]
    fn says_no_for_cancel_and_for_an_alert_that_closed_without_an_answer_and_restores_everything_either_way() {
        for answer in [Some(0), None] {
            let host = Recorder::new(Some(42), answer);
            assert!(!confirm_in_front(&host, "t", "m", "Turn On", PANEL_LEVEL));
            let steps = host.steps();
            assert_eq!(steps[steps.len() - 3..], ["accessory".to_owned(), "activate 42".to_owned(), "keyboard back".to_owned()]);
        }
    }

    #[test]
    fn deactivates_rather_than_reactivating_itself_when_dibs_was_frontmost_or_nobody_was() {
        for frontmost in [Some(7), None] {
            let host = Recorder::new(frontmost, Some(Alert::YES));
            assert!(confirm_in_front(&host, "t", "m", "Turn On", PANEL_LEVEL));
            assert!(host.steps().contains(&"deactivate".to_owned()));
            assert!(!host.steps().iter().any(|s| s.starts_with("activate")));
        }
    }
}
