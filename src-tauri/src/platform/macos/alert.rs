//! "Turn on shell commands?" — an `NSAlert` of Dibs's own, in front of the panel and with the
//! keyboard, for `shell::Shell::enable` (`MacAlertConfirmer`).
//!
//! The steps and why they come in that order are `platform::in_front`'s, which tests them; this
//! is only AppKit doing each one. The alert is outside the webview, so nothing the panel's page
//! does can answer it, and `set_setting` refuses `shell.enabled` (`shell::refuses_setting`) — so
//! the page can neither fake the yes nor skip the question.
//!
//! **One dialog at a time, with *Save image as…* and the vault's folder chooser** — the same
//! guard (`save_dialog::claim`), held until the panel has the keyboard back; a second request
//! while one is open is a no.
//!
//! **Compiled only on a Mac.** Checked against `objc2-app-kit` 0.3.2's `NSAlert`
//! (`new(mtm)`, `setMessageText`, `setInformativeText`, `setAlertStyle(NSAlertStyle::Warning)`,
//! `addButtonWithTitle -> Retained<NSButton>` behind `NSButton`/`NSControl`/`NSResponder`/
//! `NSView`, `layout`, `window -> Retained<NSWindow>`, `runModal -> NSModalResponse` and
//! `NSAlertFirstButtonReturn` = 1000 behind `NSApplication`).

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationActivationOptions,
    NSApplicationActivationPolicy, NSRunningApplication, NSWindow, NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSString};

use crate::platform::in_front::{confirm_in_front, Alert, AlertHost};

/// The shell's enable dialog, as an in-process alert above the panel.
pub struct MacAlertConfirmer;

impl crate::shell::Confirmer for MacAlertConfirmer {
    fn confirm(&self, title: &str, message: &str, ok: &str) -> bool {
        if MainThreadMarker::new().is_some() {
            // The alert runs on the main thread and this waits for it.
            tracing::warn!("shell: the enable dialog was asked for from the main thread; that is a no");
            return false;
        }
        let Some(release) = super::save_dialog::claim() else {
            tracing::info!("shell: another dialog is open or closing; the enable dialog is a no for now");
            return false;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let (title, message, ok) = (title.to_owned(), message.to_owned(), ok.to_owned());
        super::windows::dispatch_to_main(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                let _ = tx.send(false);
                return;
            };
            let host = AppKitHost {
                mtm,
                previous: RefCell::new(None),
                panel: RefCell::new(None),
                release: Cell::new(Some(release)),
            };
            let yes = confirm_in_front(&host, &title, &message, &ok, super::panel::PANEL_LEVEL);
            let _ = tx.send(yes);
        });
        rx.recv().unwrap_or(false)
    }
}

/// Each step of `in_front::confirm_in_front`, on the main thread.
struct AppKitHost {
    mtm: MainThreadMarker,
    /// The app that was frontmost, to hand activation back to.
    previous: RefCell<Option<Retained<NSRunningApplication>>>,
    /// The window that had the keyboard — the panel, when `!` asked.
    panel: RefCell<Option<Retained<NSWindow>>>,
    /// The one-dialog-at-a-time guard, let go when the keyboard is back.
    release: Cell<Option<super::save_dialog::Release>>,
}

impl AlertHost for AppKitHost {
    fn frontmost_app(&self) -> Option<i32> {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication();
        let pid = app.as_ref().map(|app| app.processIdentifier());
        *self.previous.borrow_mut() = app;
        pid
    }

    fn this_app(&self) -> i32 {
        NSRunningApplication::currentApplication().processIdentifier()
    }

    fn remember_key_window(&self) {
        let app = NSApplication::sharedApplication(self.mtm);
        *self.panel.borrow_mut() = app.keyWindow().or_else(|| super::save_dialog::panel_window(&app));
    }

    fn become_regular_and_active(&self) {
        let app = NSApplication::sharedApplication(self.mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)] // `activate` is macOS 14+; Dibs supports 13.
        app.activateIgnoringOtherApps(true);
    }

    fn run_alert(&self, alert: &Alert<'_>) -> Option<usize> {
        let dialog = NSAlert::new(self.mtm);
        dialog.setMessageText(&NSString::from_str(alert.title));
        dialog.setInformativeText(&NSString::from_str(alert.message));
        dialog.setAlertStyle(NSAlertStyle::Warning);
        // Added first, so it is the default (↵); titled "Cancel", so ⎋ presses it too.
        for title in alert.buttons {
            let _ = dialog.addButtonWithTitle(&NSString::from_str(title));
        }
        // The window exists once laid out; its level and Space are set before it is shown.
        dialog.layout();
        let window = dialog.window();
        window.setLevel(alert.level as isize);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::MoveToActiveSpace | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let response = dialog.runModal();
        let index = response - NSAlertFirstButtonReturn;
        (0..alert.buttons.len() as isize).contains(&index).then_some(index as usize)
    }

    fn become_accessory(&self) {
        let app = NSApplication::sharedApplication(self.mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }

    fn activate(&self, pid: i32) {
        if let Some(previous) = self.previous.borrow().as_ref().filter(|app| app.processIdentifier() == pid) {
            previous.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }

    fn deactivate(&self) {
        NSApplication::sharedApplication(self.mtm).deactivate();
    }

    fn give_the_keyboard_back(&self) {
        super::save_dialog::give_the_panel_the_keyboard_back(self.mtm, self.panel.borrow_mut().take(), 0, self.release.take());
    }
}
