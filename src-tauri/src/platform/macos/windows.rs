//! Moving another application's window, through the Accessibility API.
//!
//! ## Why this file is so small
//!
//! There is no arithmetic here. "Left half", "cycle to a third", "the next display" and
//! "never off screen" are all in `actions::system`, over the numbers this module reads —
//! the same split `platform::geometry` exists for, and for the same reason: geometry that
//! sits next to an `AXUIElementSetAttributeValue` call can only be tested on a machine with
//! a real window on a real display, so in practice it is not tested at all.
//!
//! ## The permission
//!
//! There is no way to move another app's window without Accessibility, and an ungranted
//! process does not get an error it can ignore — it gets `kAXErrorAPIDisabled` on the first
//! call. Both entry points refuse up front and report [`PlatformError::AccessibilityDenied`],
//! which `actions::system` turns into a sentence naming the switch to flick. A window verb
//! that returned `Ok(())` with nothing moved is the exact failure this codebase has shipped
//! twice in a week; that is why the check is here *and* at the point of effect.
//!
//! ## Two coordinate spaces, one flip
//!
//! The Accessibility API works in **top-left origin, y down, global across displays** —
//! which is already `geometry`'s space, so window frames need no conversion at all. It is
//! `NSScreen` that disagrees: its frames are bottom-left origin. [`flipped`] converts, and
//! it lives here rather than in `geometry` because `geometry`'s module docs put the flip
//! "next to the `NSScreen` call that supplies the primary screen's height" — which is
//! [`screens`], eight lines below it.
//!
//! ## Why the main thread appears at all
//!
//! `NSScreen::screens` is main-thread-only and a `#[tauri::command] async fn` runs on a
//! Tokio worker, so the screen list is fetched through [`on_main_thread`]. The Accessibility
//! calls are **not** hopped: `AXUIElementCopyAttributeValue` blocks until the target
//! application answers, and a hung application must not be able to freeze Dibs's main
//! thread. [`AX_TIMEOUT`] bounds that wait.

use crate::platform::geometry::Rect;
use crate::platform::{PlatformError, Result, WindowSnapshot, Windows};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
use std::ffi::c_void;
use std::time::Duration;

// Accessibility C API. Declared directly rather than through a wrapper crate, following
// `focused_app`: six symbols do not justify a dependency whose version can drift out from
// under the objc2 pin.
type AXUIElementRef = *mut c_void;
type CFTypeRef = *mut c_void;
type AXValueRef = *mut c_void;
type AXError = i32;

const AX_SUCCESS: AXError = 0;
/// `kAXErrorAPIDisabled` — the process is not trusted for Accessibility.
const AX_API_DISABLED: AXError = -25211;
/// `kAXValueTypeCGPoint` / `kAXValueTypeCGSize`.
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;

/// How long one Accessibility call may wait for the target application, in seconds.
///
/// The API's own default is six, which is six seconds of a verb appearing to do nothing if
/// the frontmost app is beachballing. One second is longer than any healthy app takes to
/// answer an attribute read and short enough that the failure reads as a failure.
///
/// **Set on every element this file sends to**, not once. `AXUIElementSetMessagingTimeout`'s
/// own header says it "sets it only for that object, not for other accessibility objects that
/// are equal to it" — only the system-wide element sets it for the process, and that would
/// change it for `focused_app`'s selected-text read too. It used to be set on the application
/// element alone, so the window element kept six seconds: a hung app held *place* — five calls
/// on the window — for half a minute on a Tokio worker (review, 2026-10-26).
const AX_TIMEOUT: f32 = 1.0;

/// How long to wait for the main thread to hand back the screen list.
///
/// Bounded rather than blocking forever: this runs on a Tokio worker, and a main thread that
/// is wedged should produce a verb that says so rather than a task that never completes.
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(3);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXValueCreate(value_type: u32, value: *const c_void) -> AXValueRef;
    fn AXValueGetValue(value: AXValueRef, value_type: u32, out: *mut c_void) -> bool;
}

pub struct MacWindows;

impl MacWindows {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacWindows {
    fn default() -> Self {
        Self::new()
    }
}

impl Windows for MacWindows {
    fn is_permitted(&self) -> bool {
        super::permissions::accessibility_granted()
    }

    fn focused(&self) -> Result<WindowSnapshot> {
        if !self.is_permitted() {
            return Err(PlatformError::AccessibilityDenied);
        }

        let (window, app_name) = focused_window()?;
        let frame = read_frame(window.0 as AXUIElementRef)?;

        let screens = on_main_thread(screens)??;
        let screen = screen_for(frame, &screens)
            .ok_or_else(|| PlatformError::Failed("macOS reported no displays at all".into()))?;

        Ok(WindowSnapshot {
            frame,
            screen,
            screens,
            app: app_name,
        })
    }

    fn place(&self, frame: Rect) -> Result<Rect> {
        // Checked at the point of effect as well as in `focused`, because this is the call
        // that changes something and it is `pub` on a `pub` trait — the same argument
        // `apps::AppAction::run` makes for re-checking its grant.
        if !self.is_permitted() {
            return Err(PlatformError::AccessibilityDenied);
        }

        let (window, _) = focused_window()?;
        let element = window.0 as AXUIElementRef;

        // Position, size, position. Every window manager converges on this order and the
        // reason is the middle step: an application asked to resize while its window is
        // still on the old display can have the new size clamped by *that* screen, and an
        // application asked to move after resizing can refuse the move because the window no
        // longer fits. Writing the origin twice costs one AX round trip and removes both.
        set_position(element, frame)?;
        set_size(element, frame)?;
        set_position(element, frame)?;

        // Read back rather than assume. An application may refuse a size — Calculator has a
        // minimum width, a terminal quantises to whole character cells — and the caller
        // needs the truth to decide whether the window now hangs off the edge of the screen.
        read_frame(element)
    }
}

// ─── Reading and writing one window ──────────────────────────────────────────

/// The frontmost application's focused window, and the application's name.
///
/// The frontmost application is the *user's*, not Dibs: the ⌘K panel is a non-activating
/// `NSPanel`, so it never becomes the active application. That is the same property
/// paste-back depends on.
fn focused_window() -> Result<(CFReleaseGuard, Option<String>)> {
    use objc2_app_kit::NSWorkspace;

    let workspace = NSWorkspace::sharedWorkspace();
    let app = workspace.frontmostApplication().ok_or_else(|| {
        PlatformError::Failed("no application is frontmost, so there is no window to move".into())
    })?;
    let name = app.localizedName().map(|n| n.to_string());
    let pid = app.processIdentifier();

    // SAFETY: `AXUIElementCreateApplication` follows the Create Rule, so the guard owns the
    // element. The pid comes from `NSRunningApplication` and is live as of this instant;
    // an app that quits in between makes the *next* call fail, which is handled.
    unsafe {
        let element = AXUIElementCreateApplication(pid);
        if element.is_null() {
            return Err(PlatformError::Failed(format!(
                "{} could not be inspected",
                name.unwrap_or_else(|| "the frontmost application".into())
            )));
        }
        let app_element = CFReleaseGuard(element as CFTypeRef);
        AXUIElementSetMessagingTimeout(element, AX_TIMEOUT);

        let window = copy_attribute(element, "AXFocusedWindow").map_err(|err| match err {
            PlatformError::Failed(_) => PlatformError::Failed(format!(
                "{} has no focused window — some applications, and the desktop itself, \
                 do not expose one",
                name.clone()
                    .unwrap_or_else(|| "the frontmost application".into())
            )),
            other => other,
        })?;
        drop(app_element);
        // The window element is a new object with the default timeout; see `AX_TIMEOUT`.
        AXUIElementSetMessagingTimeout(window.0 as AXUIElementRef, AX_TIMEOUT);
        Ok((window, name))
    }
}

/// One attribute of an element, as an owned Core Foundation object.
///
/// SAFETY: `element` must be a live `AXUIElementRef`.
unsafe fn copy_attribute(element: AXUIElementRef, attribute: &str) -> Result<CFReleaseGuard> {
    let name = CFString::new(attribute);
    let mut value: CFTypeRef = std::ptr::null_mut();
    let err = AXUIElementCopyAttributeValue(element, name.as_CFTypeRef() as CFTypeRef, &mut value);
    if err == AX_API_DISABLED {
        return Err(PlatformError::AccessibilityDenied);
    }
    if err != AX_SUCCESS || value.is_null() {
        return Err(PlatformError::Failed(format!(
            "the window did not report {attribute} (Accessibility error {err})"
        )));
    }
    Ok(CFReleaseGuard(value))
}

/// A window's frame, in logical points, top-left origin.
fn read_frame(window: AXUIElementRef) -> Result<Rect> {
    // SAFETY: `window` is a live element from `focused_window`. Both `AXValueGetValue`
    // calls are given a pointer to a local of exactly the type the value carries.
    unsafe {
        let position = copy_attribute(window, "AXPosition")?;
        let mut origin = NSPoint::new(0.0, 0.0);
        if !AXValueGetValue(
            position.0 as AXValueRef,
            AX_VALUE_CGPOINT,
            (&mut origin as *mut NSPoint).cast::<c_void>(),
        ) {
            return Err(PlatformError::Failed(
                "the window's position was not a point".into(),
            ));
        }

        let size = copy_attribute(window, "AXSize")?;
        let mut extent = NSSize::new(0.0, 0.0);
        if !AXValueGetValue(
            size.0 as AXValueRef,
            AX_VALUE_CGSIZE,
            (&mut extent as *mut NSSize).cast::<c_void>(),
        ) {
            return Err(PlatformError::Failed(
                "the window's size was not a size".into(),
            ));
        }

        Ok(Rect::new(origin.x, origin.y, extent.width, extent.height))
    }
}

fn set_position(window: AXUIElementRef, frame: Rect) -> Result<()> {
    let point = NSPoint::new(frame.x, frame.y);
    // SAFETY: `AXValueCreate` copies the struct behind the pointer; the guard releases the
    // value it returns, which follows the Create Rule.
    unsafe {
        let value = AXValueCreate(
            AX_VALUE_CGPOINT,
            (&point as *const NSPoint).cast::<c_void>(),
        );
        write_attribute(window, "AXPosition", value)
    }
}

fn set_size(window: AXUIElementRef, frame: Rect) -> Result<()> {
    let size = NSSize::new(frame.width, frame.height);
    // SAFETY: as `set_position`.
    unsafe {
        let value = AXValueCreate(AX_VALUE_CGSIZE, (&size as *const NSSize).cast::<c_void>());
        write_attribute(window, "AXSize", value)
    }
}

/// SAFETY: `value` must be an owned `AXValueRef`; this consumes it.
unsafe fn write_attribute(
    window: AXUIElementRef,
    attribute: &str,
    value: AXValueRef,
) -> Result<()> {
    if value.is_null() {
        return Err(PlatformError::Failed(format!(
            "{attribute} could not be represented as an Accessibility value"
        )));
    }
    let owned = CFReleaseGuard(value);
    let name = CFString::new(attribute);
    let err = AXUIElementSetAttributeValue(window, name.as_CFTypeRef() as CFTypeRef, owned.0);
    match err {
        AX_SUCCESS => Ok(()),
        AX_API_DISABLED => Err(PlatformError::AccessibilityDenied),
        // Not a silent failure: an application is entitled to refuse (a modal sheet, a
        // full-screen window), and the user is entitled to be told it did.
        other => Err(PlatformError::Failed(format!(
            "the application refused to set the window's {attribute} (Accessibility error \
             {other})"
        ))),
    }
}

// ─── Screens ─────────────────────────────────────────────────────────────────

/// Every display's **visible** frame, in logical points, top-left origin.
///
/// `visibleFrame`, never `frame`: it is what excludes the menu bar, the notch (which lives
/// in the menu bar) and the Dock. A window "maximised" to `frame` would sit under all three
/// — the bug already recorded in `geometry` as "i think it's being hidden behind the mac
/// notch", one layer up.
///
/// Must be called on the main thread; [`MacWindows::on_main`] is what guarantees that.
fn screens() -> Result<Vec<Rect>> {
    use objc2_app_kit::NSScreen;

    let mtm = MainThreadMarker::new().ok_or_else(|| {
        PlatformError::Failed("the screen list was read off the main thread".into())
    })?;
    let screens = NSScreen::screens(mtm);
    let primary = screens
        .iter()
        .next()
        .ok_or_else(|| PlatformError::Failed("macOS reported no displays".into()))?
        .frame();
    // `screens()[0]` carries the menu bar and its frame origin is (0, 0) — the anchor of
    // Cocoa's global space, and therefore the height every other frame flips against.
    let primary_max_y = primary.origin.y + primary.size.height;

    Ok(screens
        .iter()
        .map(|screen| flipped(screen.visibleFrame(), primary_max_y))
        .collect())
}

/// Run `work` on the main thread and bring its answer back.
///
/// ## Why not `AppHandle::run_on_main_thread`
///
/// Tauri's version would do, and it would put a `tauri::AppHandle` in this struct purely so
/// that one `NSScreen` call could be made — which also makes every test in this file need a
/// mock Tauri application. libdispatch is the thing Tauri's method wraps, and `MacWindows`
/// stays a unit struct.
///
/// ## Why `async` plus a timeout rather than `dispatch_sync`
///
/// `dispatch_sync_f` would be three lines shorter and would block for as long as the main
/// thread is busy — including while a native menu is being tracked, which is a run loop that
/// does not return until the user lets go. A queued job with a bounded wait turns that into
/// a verb that says the layout is unknown instead of an application that appears to hang.
///
/// The inline branch is not an optimisation either: dispatching to the main queue *from* the
/// main thread and then waiting for the reply would deadlock outright.
fn on_main_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    if MainThreadMarker::new().is_some() {
        return Ok(work());
    }

    let (tx, rx) = std::sync::mpsc::channel();
    dispatch_to_main(move || {
        // A failed send means the receiver gave up on the timeout below and there is nobody
        // left to tell. Deliberately not a panic: this runs on the main thread.
        let _ = tx.send(work());
    });

    rx.recv_timeout(MAIN_THREAD_TIMEOUT).map_err(|_| {
        PlatformError::Failed(
            "the main thread did not answer in time, so the screen layout is unknown".into(),
        )
    })
}

/// Queue `work` on the main thread and return at once — [`on_main_thread`]'s first half, for
/// a caller whose answer arrives later by other means (`save_dialog`, whose user may take a
/// minute).
pub(super) fn dispatch_to_main(work: impl FnOnce() + Send + 'static) {
    let job: Box<MainThreadJob> = Box::new(Box::new(work));

    // SAFETY: the box is leaked into the queue and reclaimed by `run_main_thread_job`, which
    // libdispatch calls exactly once. `dispatch_get_main_queue()` is the address of a
    // process-lifetime global, so the queue cannot outlive its use.
    unsafe {
        dispatch_async_f(
            main_queue(),
            Box::into_raw(job).cast::<c_void>(),
            run_main_thread_job,
        );
    }
}

/// Run `work` on the main thread after `delay`, from the main thread.
///
/// `work` need not be `Send` — it is made on the main thread and runs there, which is what
/// the `MainThreadMarker` stands for — so it can hold AppKit objects (`panel`'s Space repair
/// holds the panel).
pub(super) fn after_on_main(
    _on_main: MainThreadMarker,
    delay: std::time::Duration,
    work: impl FnOnce() + 'static,
) {
    let job: Box<LocalJob> = Box::new(Box::new(work));
    let delta = i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX);

    // SAFETY: as `dispatch_to_main`; the job is reclaimed exactly once by `run_local_job`, on
    // the main queue, which is the thread it was made on.
    unsafe {
        dispatch_after_f(
            dispatch_time(DISPATCH_TIME_NOW, delta),
            main_queue(),
            Box::into_raw(job).cast::<c_void>(),
            run_local_job,
        );
    }
}

/// A job for [`after_on_main`]: made and run on the main thread, so not `Send`.
type LocalJob = Box<dyn FnOnce()>;

/// SAFETY: `context` must be the `Box<LocalJob>` leaked by [`after_on_main`], called at most
/// once, on the main thread.
extern "C" fn run_local_job(context: *mut c_void) {
    let job = unsafe { Box::from_raw(context.cast::<LocalJob>()) };
    job();
}

/// `DISPATCH_TIME_NOW`.
const DISPATCH_TIME_NOW: u64 = 0;

/// The boxed closure a queued job carries. Two boxes: the outer one is what the `void *`
/// points at, the inner one is the fat pointer to the closure itself.
type MainThreadJob = Box<dyn FnOnce() + Send>;

/// SAFETY: `context` must be the `Box<MainThreadJob>` leaked by [`dispatch_to_main`], and this
/// must be called at most once for it.
extern "C" fn run_main_thread_job(context: *mut c_void) {
    let job = unsafe { Box::from_raw(context.cast::<MainThreadJob>()) };
    job();
}

/// An opaque libdispatch object, so an `extern` static can have a sized type.
#[repr(C)]
struct DispatchObject {
    _private: [u8; 0],
}

// `dispatch_get_main_queue()` is a macro over the address of this global, which is why it
// cannot simply be called.
#[link(name = "System", kind = "dylib")]
extern "C" {
    static _dispatch_main_q: DispatchObject;

    fn dispatch_async_f(
        queue: *const DispatchObject,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );

    fn dispatch_after_f(
        when: u64,
        queue: *const DispatchObject,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );

    fn dispatch_time(when: u64, delta: i64) -> u64;
}

fn main_queue() -> *const DispatchObject {
    // SAFETY: taking the address of a process-lifetime global; nothing is read through it
    // here.
    unsafe { &_dispatch_main_q as *const DispatchObject }
}

/// A Cocoa rect (bottom-left origin, y up) as a [`Rect`] (top-left origin, y down).
///
/// A display *above* the primary one has a positive Cocoa y and a **negative** top-left y.
/// That is not a bug to clamp away: it is the coordinate that the Accessibility API accepts
/// and it is why nothing in `geometry` assumes an origin at zero.
pub fn flipped(frame: NSRect, primary_max_y: f64) -> Rect {
    Rect::new(
        frame.origin.x,
        primary_max_y - (frame.origin.y + frame.size.height),
        frame.size.width,
        frame.size.height,
    )
}

/// Which screen a window belongs to.
///
/// The window's **centre**, not its origin: a window straddling two displays belongs to the
/// one it is mostly on, and a window dragged so that only its title bar is on screen has an
/// origin that can be off every display. Falls back to the first screen, because a window
/// on no screen at all still has to be movable back onto one.
pub fn screen_for(window: Rect, screens: &[Rect]) -> Option<Rect> {
    let centre_x = window.x + window.width / 2.0;
    let centre_y = window.y + window.height / 2.0;

    screens
        .iter()
        .find(|screen| {
            centre_x >= screen.x
                && centre_x < screen.right()
                && centre_y >= screen.y
                && centre_y < screen.bottom()
        })
        .or_else(|| screens.first())
        .copied()
}

// ─── Core Foundation ownership ───────────────────────────────────────────────

/// Releases a Core Foundation object on drop.
///
/// A second copy of `focused_app`'s guard, which is private to that module. Duplicated
/// rather than shared because the alternative is a new file in `platform/` for eight lines,
/// and because the early returns above are exactly where a hand-placed `CFRelease` gets
/// forgotten — one per window verb, on a verb people press all day.
struct CFReleaseGuard(CFTypeRef);

impl Drop for CFReleaseGuard {
    fn drop(&mut self) {
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(cf: CFTypeRef);
        }
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    // ── The flip ─────────────────────────────────────────────────────────
    //
    // Pure arithmetic, so it is tested here rather than being ignored: this is the one
    // piece of this file that can be wrong on a *particular desk* rather than on every
    // machine, and a wrong flip is how a window ends up on the display the user is not
    // looking at.

    #[test]
    fn the_primary_screens_visible_frame_starts_below_the_menu_bar() {
        // A 14" MacBook Pro: 1512×982 with a 38-point menu bar, so Cocoa reports the
        // visible frame as origin (0, 0) height 944 — and the top-left space has to put
        // its top edge at 38, not at 0.
        let flipped = flipped(rect(0.0, 0.0, 1512.0, 944.0), 982.0);
        assert_eq!(flipped, Rect::new(0.0, 38.0, 1512.0, 944.0));
    }

    #[test]
    fn a_display_above_the_primary_one_gets_a_negative_top_left_y() {
        // The case that a `.max(0.0)` anywhere in this path would silently break: an
        // external monitor placed above the laptop is at a *negative* y in the
        // Accessibility API's space, and that is the coordinate windows must be given.
        let flipped = flipped(rect(0.0, 982.0, 2560.0, 1415.0), 982.0);

        assert_eq!(flipped.y, -1415.0);
        assert_eq!(
            flipped.bottom(),
            0.0,
            "it should stop where the primary starts"
        );
    }

    #[test]
    fn a_display_to_the_side_keeps_its_x_and_flips_only_y() {
        // Cocoa and the Accessibility API agree about x and disagree about y. Flipping
        // both — or neither — are the two ways this goes wrong.
        let flipped = flipped(rect(1512.0, -100.0, 2560.0, 1440.0), 982.0);

        assert_eq!(flipped.x, 1512.0);
        assert_eq!(flipped.y, 982.0 - 1340.0);
        assert_eq!(flipped.width, 2560.0);
    }

    // ── Which screen a window is on ──────────────────────────────────────

    #[test]
    fn a_window_belongs_to_the_screen_its_centre_is_on() {
        let laptop = Rect::new(0.0, 38.0, 1512.0, 906.0);
        let side = Rect::new(1512.0, 25.0, 2560.0, 1415.0);
        let screens = vec![laptop, side];

        // Mostly on the second display, origin on the first: the centre decides.
        let straddling = Rect::new(1400.0, 300.0, 800.0, 600.0);
        assert_eq!(screen_for(straddling, &screens), Some(side));

        assert_eq!(
            screen_for(Rect::new(100.0, 100.0, 400.0, 300.0), &screens),
            Some(laptop)
        );
    }

    #[test]
    fn a_window_that_is_on_no_screen_still_gets_one() {
        // Reachable in practice: a window left on a display that has since been
        // unplugged. Returning `None` here would mean the verb reported "no screen" for a
        // window the user can see the edge of, instead of moving it back into view.
        let laptop = Rect::new(0.0, 38.0, 1512.0, 906.0);
        let orphan = Rect::new(-4000.0, -4000.0, 400.0, 300.0);

        assert_eq!(screen_for(orphan, &[laptop]), Some(laptop));
    }

    #[test]
    fn no_screens_at_all_is_none_rather_than_a_panic() {
        // `NSScreen::screens` has been observed empty during display reconfiguration.
        assert_eq!(screen_for(Rect::new(0.0, 0.0, 10.0, 10.0), &[]), None);
    }

    // ── The permission ───────────────────────────────────────────────────

    #[test]
    fn reading_the_permission_state_does_not_panic() {
        // The value depends on whether the test runner has been granted Accessibility, so
        // it cannot be asserted. What regresses is the FFI declaration.
        let _ = MacWindows::new().is_permitted();
    }

    #[test]
    fn placing_a_window_without_the_permission_is_refused_before_anything_is_touched() {
        // The bug class this whole module is arranged around: `AXUIElementSetAttributeValue`
        // answers `kAXErrorAPIDisabled` and returns, and a verb that ignored the return
        // value would be a keystroke that does nothing, for ever, with no message.
        let windows = MacWindows::new();
        if !windows.is_permitted() {
            assert!(matches!(
                windows.place(Rect::new(0.0, 0.0, 100.0, 100.0)),
                Err(PlatformError::AccessibilityDenied)
            ));
            assert!(matches!(
                windows.focused(),
                Err(PlatformError::AccessibilityDenied)
            ));
        }
    }

    /// Actually moves the frontmost window. **Run it on purpose:**
    /// `cargo test -- --ignored the_focused_window_can_be_read_and_moved`
    ///
    /// Ignored rather than deleted, following `reveal_activates_finder`: this is the only
    /// thing that can prove the AX round trip works end to end, and no assertion can be made
    /// about a machine with no session, no frontmost app and no Accessibility grant.
    #[test]
    #[ignore = "moves the frontmost application's window; run explicitly"]
    fn the_focused_window_can_be_read_and_moved() {
        let windows = MacWindows::new();
        let before = windows.focused().expect("a focused window");

        let target = Rect::new(before.screen.x + 40.0, before.screen.y + 40.0, 600.0, 400.0);
        let got = windows.place(target).expect("the window should move");

        assert!(
            (got.x - target.x).abs() < 2.0,
            "asked for x {} and got {}",
            target.x,
            got.x
        );
        windows.place(before.frame).expect("put it back");
    }
}
