//! The system save dialog, for *Save image as…* (`actions::save`).
//!
//! ## Why Dibs becomes a regular app for it, and gives the focus back after
//!
//! Dibs's panel is non-activating: it takes the keyboard while the app you were in stays
//! frontmost, which is what lets a paste land back there. `NSSavePanel` is not like that. In an
//! inactive app it draws, but your typing goes on into the app behind it — a name field you
//! could not type in. And an `Accessory` app cannot reliably make itself active at all
//! (`d181da8`, the Settings window that opened behind everything). So while the dialog is up
//! Dibs is a `Regular` app and active, the same route Settings took; when it closes Dibs
//! goes back to `Accessory`, hands activation back to the app that had it, and — once the
//! window server says Dibs is no longer active — makes the panel key again. Leaving Dibs
//! active would point the next paste at Dibs itself, and the paste path refuses that.
//!
//! ## Why at the panel's level and not above it
//!
//! The panel sits at level 101 (`panel::PANEL_LEVEL`), above ordinary windows and modal dialogs
//! alike, so a dialog at its own default level would open underneath the window that asked for
//! it. It goes to 101 as well — ordered front after the panel, so above it — and not 102,
//! because 101 is `NSPopUpMenuWindowLevel`: at 102 the dialog's own menus (the "Where:" pop-up,
//! the sidebar's context menus) would open behind it. While the panel steps aside for another
//! process's dialog (level 0, `native::eventkit::PanelPromptHost`) the dialog is above it all the
//! more, and the panel it hands the keyboard back to is found by identity, not at 101
//! ([`panel_window`]).
//!
//! ## One at a time
//!
//! The dialog is modeless, so the panel under it still takes ↵. A second dialog would see Dibs
//! as the app to give focus back to, and whichever closed first would take the keyboard from the
//! other, so a second request is refused while one is open — and until the first has finished
//! handing the keyboard back ([`Release`]).
//!
//! ## In front of the panel, whatever shows the panel
//!
//! "Ordered front after the panel" holds only until the panel is ordered front again — the chord
//! does that, hiding and showing it, or showing it after a click into the dialog. Then the panel
//! was on top and key, with Dibs still the active `Regular` app: a paste was refused as pasting
//! into Dibs, a second Save as one already open, and the dialog that would end both was under
//! the panel. So the panel's every show ends with [`keep_in_front`]. Refusing the show instead
//! would make the chord a key that silently does nothing (`AGENTS.md` §1.1); bringing back the
//! dialog the user still has to answer is what the press can usefully do.

use crate::platform::{FolderDialog, PlatformError, Result, SaveDialog};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSModalResponse,
    NSModalResponseOK, NSOpenPanel, NSRunningApplication, NSSavePanel, NSWindow,
    NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSString, NSURL};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct MacSaveDialog;

/// The folder chooser (`NSOpenPanel`, folders only), under every rule above: the panel's level,
/// Dibs `Regular` and active while it is up and the keyboard handed back after, and one
/// dialog at a time — the same `OPEN` flag, so a Save and a Choose cannot overlap either.
pub struct MacFolderDialog;

thread_local! {
    /// The dialog on screen, while there is one. Main thread only, as everything that touches it
    /// is.
    static SHOWN: RefCell<Option<Retained<NSSavePanel>>> = const { RefCell::new(None) };
}

/// Put an open save dialog back in front of the panel, with the keyboard — `false` when none is
/// open. See "In front of the panel" above; `panel::show` calls it after every show.
///
/// **Dibs is activated again first** when it is not the active app. It is `Regular` while the
/// dialog is up but need not be active: a click into another app deactivates it, and then the
/// dialog is an ordinary window in an inactive app — an order-front stops at the front of its
/// level's inactive windows, under the panel, and typing goes on into the other app (the module
/// docs' first paragraph). So: activate as `present` does, then order front regardless and make
/// it key (re-check, 2026-10-26).
pub(super) fn keep_in_front() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    // Cloned out first, so nothing AppKit does while ordering it front can meet a borrow.
    let Some(dialog) = SHOWN.with(|shown| shown.borrow().clone()) else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    if !app.isActive() {
        #[allow(deprecated)] // `activate` is macOS 14+; Dibs supports 13.
        app.activateIgnoringOtherApps(true);
    }
    dialog.orderFrontRegardless();
    dialog.makeKeyWindow();
    true
}

/// Whether a dialog is open now, or still handing the keyboard back. See "One at a time" above.
static OPEN: AtomicBool = AtomicBool::new(false);

/// Clears [`OPEN`] when dropped — when the hand-back finishes, not when `ask` returns.
///
/// `ask` returns as soon as the user answers, and the hand-back goes on for up to a second after
/// it (`give_the_panel_the_keyboard_back`). Cleared on return, the guard let a second Save inside
/// that second read Dibs — still the active app — as the one to give the focus back to, while
/// the first hand-back, still polling, made the panel key over the second dialog (review,
/// 2026-10-26). So it travels: into `present`, the completion handler and the hand-back, and drops
/// where that ends, or wherever the chain stops short — no main thread, or a dialog released
/// without answering.
pub(super) struct Release;

/// Take the one-dialog-at-a-time guard, or `None` while a dialog is open or still closing — for
/// the shell's enable alert (`alert.rs`), which shares it so no two of them overlap.
pub(super) fn claim() -> Option<Release> {
    (!OPEN.swap(true, Ordering::SeqCst)).then_some(Release)
}

impl Drop for Release {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
    }
}

impl SaveDialog for MacSaveDialog {
    fn ask(&self, suggested_name: &str) -> Result<Option<PathBuf>> {
        if MainThreadMarker::new().is_some() {
            // The dialog runs on the main thread and this waits for it: asking from there
            // would wait for itself forever.
            return Err(PlatformError::Failed(
                "the save dialog was asked for from the main thread".into(),
            ));
        }
        if OPEN.swap(true, Ordering::SeqCst) {
            return Err(PlatformError::Failed(
                "a save dialog is open or still closing — finish it, or try again in a moment"
                    .into(),
            ));
        }
        let release = Release;

        let (tx, rx) = std::sync::mpsc::channel();
        let name = suggested_name.to_owned();
        super::windows::dispatch_to_main(move || present(&name, tx, release));

        // No timeout: the user may take as long as they like to choose a folder.
        rx.recv().map_err(|_| {
            PlatformError::Failed("the save dialog closed without an answer".into())
        })
    }
}

impl FolderDialog for MacFolderDialog {
    fn ask(&self, message: &str) -> Result<Option<PathBuf>> {
        self.ask_from(message, "Use This Vault", None)
    }

    fn ask_from(&self, message: &str, prompt: &str, start: Option<&std::path::Path>) -> Result<Option<PathBuf>> {
        if MainThreadMarker::new().is_some() {
            return Err(PlatformError::Failed(
                "the folder chooser was asked for from the main thread".into(),
            ));
        }
        if OPEN.swap(true, Ordering::SeqCst) {
            return Err(PlatformError::Failed(
                "a dialog is open or still closing — finish it, or try again in a moment".into(),
            ));
        }
        let release = Release;
        let (tx, rx) = std::sync::mpsc::channel();
        let (message, prompt) = (message.to_owned(), prompt.to_owned());
        let start = start.filter(|s| s.is_dir()).map(std::path::Path::to_path_buf);
        super::windows::dispatch_to_main(move || present_folder(&message, &prompt, start.as_deref(), tx, release));
        rx.recv().map_err(|_| {
            PlatformError::Failed("the folder chooser closed without an answer".into())
        })
    }
}

/// The folder chooser: folders only, one, no new folders made from it; opened on `start` when given.
fn present_folder(message: &str, prompt: &str, start: Option<&std::path::Path>, answer: std::sync::mpsc::Sender<Option<PathBuf>>, release: Release) {
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = answer.send(None);
        return;
    };
    let dialog = NSOpenPanel::openPanel(mtm);
    dialog.setCanChooseFiles(false);
    dialog.setCanChooseDirectories(true);
    dialog.setAllowsMultipleSelection(false);
    dialog.setCanCreateDirectories(false);
    dialog.setMessage(Some(&NSString::from_str(message)));
    dialog.setPrompt(Some(&NSString::from_str(prompt)));
    if let Some(start) = start {
        dialog.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&start.to_string_lossy()))));
    }
    let chosen = dialog.clone();
    show(mtm, Retained::into_super(dialog), answer, release, move |ok| {
        ok.then(|| chosen.URLs().firstObject())
            .flatten()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()))
    });
}

/// Open the dialog and return at once; `answer` hears the outcome when the user decides, and
/// `release` is let go when the keyboard is back where it was.
fn present(name: &str, answer: std::sync::mpsc::Sender<Option<PathBuf>>, release: Release) {
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = answer.send(None);
        return;
    };
    let dialog = NSSavePanel::savePanel(mtm);
    dialog.setNameFieldStringValue(&NSString::from_str(name));
    dialog.setCanCreateDirectories(true);
    dialog.setExtensionHidden(false);
    // The bytes are written as they are, never re-encoded, so the name must keep the format's
    // extension: a PNG saved as `chart.jpg` is a file that lies about itself.
    if let Some(extension) = Path::new(name).extension().and_then(|e| e.to_str()) {
        let types = NSArray::from_retained_slice(&[NSString::from_str(extension)]);
        // `allowedContentTypes` wants `UTType`, a framework this crate does not link for one
        // call; the extension list does the same job on every supported macOS.
        #[allow(deprecated)]
        dialog.setAllowedFileTypes(Some(&types));
        dialog.setAllowsOtherFileTypes(false);
    }
    let shown = dialog.clone();
    show(mtm, dialog, answer, release, move |ok| {
        ok.then(|| shown.URL())
            .flatten()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()))
    });
}

/// What both dialogs share: the level, the Space, `Regular` and active while it is up, the
/// completion handler that answers with `read(ok)`, and the keyboard handed back after.
fn show(
    mtm: MainThreadMarker,
    dialog: Retained<NSSavePanel>,
    answer: std::sync::mpsc::Sender<Option<PathBuf>>,
    release: Release,
    read: impl Fn(bool) -> Option<PathBuf> + 'static,
) {
    let app = NSApplication::sharedApplication(mtm);

    // Who to give the focus back to, and which window to make key again — read before Dibs
    // activates and both answers change. The panel is the key window when the verb ran from it;
    // the visible window at the panel's level is the fallback, should AppKit not report one.
    let previous: Option<Retained<NSRunningApplication>> =
        NSWorkspace::sharedWorkspace().frontmostApplication();
    let ours = NSRunningApplication::currentApplication();
    let panel: Option<Retained<NSWindow>> = app.keyWindow().or_else(|| panel_window(&app));

    dialog.setLevel(super::panel::PANEL_LEVEL as isize);
    // Opened over a full-screen app, it has to come to that Space rather than the desktop's.
    dialog.setCollectionBehavior(
        NSWindowCollectionBehavior::MoveToActiveSpace
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );

    let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)] // `activate` is macOS 14+; Dibs supports 13.
    app.activateIgnoringOtherApps(true);

    // A `Cell` because the block is `Fn`: it is called once, and takes the guard out when it is.
    let release = std::cell::Cell::new(Some(release));
    let handler = RcBlock::new(move |response: NSModalResponse| {
        SHOWN.with(|open| *open.borrow_mut() = None);
        let release = release.take();
        let chosen = read(response == NSModalResponseOK);
        let _ = answer.send(chosen);

        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        match previous
            .as_ref()
            .filter(|app| app.processIdentifier() != ours.processIdentifier())
        {
            Some(previous) => {
                previous.activateWithOptions(NSApplicationActivationOptions::empty());
                give_the_panel_the_keyboard_back(mtm, panel.clone(), 0, release);
            }
            None => {
                // Nobody to hand activation to; at least do not stay the active app.
                app.deactivate();
                give_the_panel_the_keyboard_back(mtm, panel.clone(), 0, release);
            }
        }
    });
    // Recorded before `begin`, not after: the handler clears it, and were it ever to run inside
    // `begin` a slot filled afterwards would keep a finished dialog for `keep_in_front` to raise.
    SHOWN.with(|open| *open.borrow_mut() = Some(dialog.clone()));
    dialog.beginWithCompletionHandler(&handler);
}

/// Make the panel key again once Dibs is no longer the active app.
///
/// Not at once: activation is asynchronous, and a panel made key while Dibs is still active
/// loses the keyboard a moment later when the other app's activation lands. Polled every 50 ms
/// for up to a second, holding `release` until it is done.
pub(super) fn give_the_panel_the_keyboard_back(
    mtm: MainThreadMarker,
    panel: Option<Retained<NSWindow>>,
    polls: u32,
    release: Option<Release>,
) {
    const POLL: Duration = Duration::from_millis(50);
    const MAX_POLLS: u32 = 20;

    let app = NSApplication::sharedApplication(mtm);
    if app.isActive() && polls < MAX_POLLS {
        super::windows::after_on_main(mtm, POLL, move || {
            give_the_panel_the_keyboard_back(mtm, panel, polls + 1, release)
        });
        return;
    }
    if app.isActive() {
        tracing::warn!(
            "Dibs is still the active app a second after its dialog closed; a paste now \
             would be refused as pasting into Dibs itself"
        );
    }
    if let Some(panel) = panel.as_ref().filter(|panel| panel.isVisible()) {
        panel.makeKeyAndOrderFront(None);
    }
    // Only now may another Save begin.
    drop(release);
}

/// The panel — the hub — when AppKit reports no key window: the window whose number the panel's
/// last show recorded (`panel::PANEL_WINDOW`), **at whatever level and whether or not it is on
/// screen**. It was the visible window at the panel's level, 101: while the panel stepped aside for
/// another process's dialog (level 0, `native::eventkit::PanelPromptHost`) that found nothing, or
/// an alert of Dibs's at 101, and *Save image as…* gave the keyboard back to the wrong window.
/// Callers that hand it the keyboard check it is on screen (`give_the_panel_the_keyboard_back`).
pub(super) fn panel_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
    let windows: Vec<Retained<NSWindow>> = app.windows().iter().collect();
    let seen: Vec<WindowSeen> =
        windows.iter().map(|w| WindowSeen { number: w.windowNumber(), visible: w.isVisible(), level: w.level() }).collect();
    let recorded = super::panel::PANEL_WINDOW.load(std::sync::atomic::Ordering::SeqCst);
    which_is_the_panel(&seen, recorded).and_then(|at| windows.into_iter().nth(at))
}

/// One of the app's windows, as far as finding the panel among them needs. `visible` and `level`
/// are kept to say, in the test, what the lookup no longer reads.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(super) struct WindowSeen {
    pub number: isize,
    pub visible: bool,
    pub level: isize,
}

/// Which of `windows` is the panel: the one numbered `recorded`, by identity — never by its level
/// or by being on screen, both of which the step aside and a hide change. `None` before the first
/// show (`recorded` 0) and when no window has the number now.
pub(super) fn which_is_the_panel(windows: &[WindowSeen], recorded: isize) -> Option<usize> {
    if recorded <= 0 {
        return None;
    }
    windows.iter().position(|w| w.number == recorded)
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    const PANEL: isize = 9;

    fn window(number: isize, visible: bool, level: isize) -> WindowSeen {
        WindowSeen { number, visible, level }
    }

    #[test]
    fn the_panel_is_found_by_the_number_its_show_recorded_at_any_level() {
        let own = super::super::panel::PANEL_LEVEL as isize;
        // Stepped aside for a shortcut's question: the panel at 0, and an alert of Dibs's at the
        // panel's own level. The old rule — the visible window at 101 — took the alert.
        let aside = [window(5, true, own), window(PANEL, true, 0)];
        assert_eq!(which_is_the_panel(&aside, PANEL), Some(1), "Save image as… gave the keyboard back to the wrong window");
        // At its own level, alone: found as before.
        assert_eq!(which_is_the_panel(&[window(PANEL, true, own)], PANEL), Some(0));
        // Hidden: still the panel, for the step aside to set its level; the callers that hand it the
        // keyboard check it is on screen.
        assert_eq!(which_is_the_panel(&[window(PANEL, false, 0)], PANEL), Some(0));
        // Never shown, or a number no window has now: no panel, never a guess by level.
        assert_eq!(which_is_the_panel(&[window(5, true, own)], 0), None);
        assert_eq!(which_is_the_panel(&[window(5, true, own)], PANEL), None);
    }
}
