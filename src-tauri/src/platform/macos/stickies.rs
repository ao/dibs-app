//! A sticky's window, in AppKit: its frame in points, its level, which Spaces it is on, and coming
//! front without taking the keyboard (`stickies/`).
//!
//! Every function here runs on the main thread and says nothing when it is not on it: the callers
//! are window events, which AppKit delivers there, and `run_on_main_thread` closures.
//!
//! ## Ordinary windows, not panels
//!
//! A sticky is a plain `NSWindow`, not the hub's non-activating `NSPanel`. A panel is what lets the
//! hub take the keyboard without leaving the app the user is pasting into; a sticky is a place the
//! user goes to type, and Apple's Stickies are ordinary windows for the same reason. It also keeps
//! a window that is closed and destroyed many times a day out of `tauri-nspanel`'s class swizzling,
//! which the hub's two panels — made once and never closed — are the only users of. The cost is
//! said where it shows: clicking into a sticky makes Dibs the active app until the user clicks
//! back, and a paste from the hub in that moment is refused as "into Dibs itself"
//! (`ipc::commands::frontmost_is_ourselves`).

use crate::platform::geometry::Rect;
use objc2_app_kit::{NSScreen, NSWindow, NSWindowCollectionBehavior};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

/// `NSFloatingWindowLevel`: over every app's ordinary windows, under menus and the hub's panel
/// (`panel::PANEL_LEVEL`, 101), so summoning Dibs still puts the hub on top of its own stickies.
const ON_TOP_LEVEL: isize = 3;
/// `NSNormalWindowLevel`.
const NORMAL_LEVEL: isize = 0;

/// Every sticky's window title (`stickies::commands::build_window`): never drawn — a sticky has no
/// title bar — and how AppKit's key window is told to be a sticky's rather than the hub's.
pub const STICKY_TITLE: &str = "Dibs sticky";

/// Whether `window` is a sticky's.
pub fn is_sticky(window: &NSWindow) -> bool {
    window.title().to_string() == STICKY_TITLE
}

/// The `NSWindow` behind a Tauri window, on the main thread.
fn ns_window(window: &tauri::WebviewWindow, _mtm: MainThreadMarker) -> Option<&NSWindow> {
    let raw = window.ns_window().ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: Tauri hands out the window's own `NSWindow*`, alive as long as `window` is; it is
    // only touched here, on the main thread (`_mtm`).
    Some(unsafe { &*(raw as *const NSWindow) })
}

/// The top of the primary display in Cocoa's space — what every frame flips against.
fn primary_max_y(mtm: MainThreadMarker) -> Option<f64> {
    let screens = NSScreen::screens(mtm);
    let primary = screens.iter().next()?.frame();
    Some(primary.origin.y + primary.size.height)
}

/// Every display as `(frame, visibleFrame)` in top-left points, primary first — the shape
/// `stickies::place_on_screen` takes. Empty off the main thread.
pub fn screens() -> Vec<(Rect, Rect)> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let Some(top) = primary_max_y(mtm) else {
        return Vec::new();
    };
    NSScreen::screens(mtm)
        .iter()
        .map(|screen| {
            (
                super::windows::flipped(screen.frame(), top),
                super::windows::flipped(screen.visibleFrame(), top),
            )
        })
        .collect()
}

/// The visible frame of the display under the pointer, else the primary's: where a new sticky goes.
pub fn screen_for_new() -> Option<Rect> {
    use objc2_app_kit::NSEvent;

    let all = screens();
    let mtm = MainThreadMarker::new()?;
    let top = primary_max_y(mtm)?;
    let pointer = NSEvent::mouseLocation();
    let (x, y) = (pointer.x, top - pointer.y);
    let frames: Vec<Rect> = all.iter().map(|(full, _)| *full).collect();
    let index = crate::platform::geometry::screen_under(x, y, &frames).unwrap_or(0);
    all.get(index).or_else(|| all.first()).map(|(_, visible)| *visible)
}

/// The window's frame in top-left points.
pub fn frame_of(window: &tauri::WebviewWindow) -> Option<Rect> {
    let mtm = MainThreadMarker::new()?;
    let ns = ns_window(window, mtm)?;
    Some(super::windows::flipped(ns.frame(), primary_max_y(mtm)?))
}

/// Put the window at `rect` (top-left points) now — not through tao's setters, which queue the
/// change on the main queue and leave the window at its old frame until it runs
/// (`panel::MacPanel::reposition` measured it).
pub fn set_frame(window: &tauri::WebviewWindow, rect: Rect) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let (Some(ns), Some(top)) = (ns_window(window, mtm), primary_max_y(mtm)) else {
        return;
    };
    let cocoa = NSRect::new(
        NSPoint::new(rect.x, top - (rect.y + rect.height)),
        NSSize::new(rect.width, rect.height),
    );
    ns.setFrame_display(cocoa, true);
}

/// The level and the Spaces, as the sticky's two switches say.
///
/// **Cleared, then set**, as the hub's panel does on every show (`panel::assert_space_flags`): the
/// window server was measured losing "every Space" while AppKit still reported it, and AppKit does
/// not forward a value it thinks is unchanged — so the real value goes in after `Default`, a change
/// every time. `FullScreenAuxiliary` lets an every-Space sticky stay over another app's full-screen
/// window; `Stationary` keeps it still while the Spaces slide. Off, it is an ordinary window on the
/// Space it is on.
pub fn apply_flags(window: &tauri::WebviewWindow, on_top: bool, all_spaces: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(ns) = ns_window(window, mtm) else {
        return;
    };
    ns.setLevel(if on_top { ON_TOP_LEVEL } else { NORMAL_LEVEL });
    ns.setCollectionBehavior(NSWindowCollectionBehavior::Default);
    let behaviour = if all_spaces {
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
    } else {
        NSWindowCollectionBehavior::Managed | NSWindowCollectionBehavior::FullScreenAuxiliary
    };
    ns.setCollectionBehavior(behaviour);
}

/// Bring the window front **without** the keyboard and without activating Dibs — a sticky
/// reopened at launch, or shown again from the menu bar, must not take the typing from the app the
/// user is in. `orderFrontRegardless`, because Dibs is usually not the active app and a plain
/// `orderFront:` from an inactive app does not move a window in front of the active one's.
pub fn order_front(window: &tauri::WebviewWindow) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if let Some(ns) = ns_window(window, mtm) {
        ns.orderFrontRegardless();
    }
}

/// Whether Dibs's key window now is one of its panels — the hub — rather than a window of another
/// kind (Settings) or none at all (another app in front). A sticky that loses the keyboard to the
/// hub is still where the user was typing; to anything else, it is not (`commands::paste_target`).
pub fn key_window_is_panel() -> bool {
    use objc2::ClassType as _;
    use objc2_foundation::NSObjectProtocol as _;
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    objc2_app_kit::NSApplication::sharedApplication(mtm)
        .keyWindow()
        .is_some_and(|window| window.isKindOfClass(objc2_app_kit::NSPanel::class()))
}

/// Call `changed` on the main thread whenever the displays change
/// (`NSApplicationDidChangeScreenParametersNotification`), for the life of the process — as the
/// hub's panel follows them (`panel::follow_display_changes`). A sticky left on a display that is
/// gone would otherwise stay there, on no screen, until the next launch (re-check #10).
pub fn on_display_change(changed: impl Fn() + 'static) {
    use block2::RcBlock;
    use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
    use std::ptr::NonNull;

    let block = RcBlock::new(move |_: NonNull<NSNotification>| changed());
    // SAFETY: the name is AppKit's own constant and there is no object to match; the main queue
    // runs the block, on the main thread, where every sticky window is touched.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    // Kept for the life of the process; nothing removes it.
    std::mem::forget(observer);
}

/// Whether the window is on screen.
pub fn is_visible(window: &tauri::WebviewWindow) -> bool {
    MainThreadMarker::new()
        .and_then(|mtm| ns_window(window, mtm).map(|ns| ns.isVisible()))
        .unwrap_or(false)
}

/// Take it off screen; it keeps its place and its webview.
pub fn order_out(window: &tauri::WebviewWindow) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if let Some(ns) = ns_window(window, mtm) {
        ns.orderOut(None);
    }
}

// Deliberately no unit tests, like `panel.rs`: every function needs a window server. The manual
// checklist in the stream's hand-back covers each one.
