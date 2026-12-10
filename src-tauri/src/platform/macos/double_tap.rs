//! Watches the keyboard for ⌘ tapped twice, and calls back when it happens.
//!
//! The rules live in `hotkeys::double_tap`; this file only feeds them. It uses AppKit's
//! event monitors, which observe and cannot change or swallow anything — the cheapest
//! way to watch modifier keys, and the only one that needs no permission beyond the
//! Accessibility grant paste-back already asks for. (A Core Graphics event tap would
//! need Input Monitoring as well, a second and more alarming prompt.)
//!
//! Two monitors, because AppKit splits the stream: the *global* one sees what is sent to
//! every other application, and the *local* one what is sent to Dibs itself, so a
//! double-tap with the panel open — to close it — and typing in the panel are both seen.
//!
//! # Only once Accessibility is granted
//!
//! Without the grant, AppKit delivers no key events to a global monitor. Modifier
//! changes alone would then be a hazard, not a feature: ⌘C then ⌘V is two quick ⌘
//! presses, and only the C and the V say it was not a double-tap. So nothing is
//! installed until the grant is there — polled every few seconds, so granting it in
//! System Settings switches double-tap on without a relaunch — and the callback is not
//! made if the grant has since been revoked.
//!
//! # What can blind it
//!
//! Secure keyboard entry (a password field, a terminal's "Secure Keyboard Entry") stops
//! the system passing key events to observers (Apple TN2150). The chord is a Carbon
//! hotkey and still works there, which is why double-tap is offered in addition to it.
//! A pair the shield was up for is not acted on, so ⌘C⌘V in a secure terminal — two ⌘ changes
//! with the C and the V hidden — cannot open Dibs; the first one is logged, once.
//!
//! The system also takes some chords before any application, monitors included: ⌘Tab, ⌘Space,
//! ⌘`. So each modifier change is read with the HID system's key-down counter and the time of
//! its newest key-down, both counted where the hardware's events enter, and a pair a key went
//! down inside is a chord (`hotkeys::double_tap`'s module docs).

use crate::hotkeys::double_tap::{DoubleTap, Input, Keyboard, Tapped};
use block2::RcBlock;
use core_graphics::event::CGEventType;
use core_graphics::event_source::CGEventSourceStateID;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::AppHandle;

/// How often to read the Accessibility grant: for double-tap while it is missing, and for the
/// webview's banner always (`start`).
const GRANT_POLL: Duration = Duration::from_secs(3);

// How many keys have gone down, counted by the HID system — where the hardware's events enter,
// before a system shortcut or another app's hotkey takes them. `core-graphics` 0.24 does not bind
// it. The state id is the crate's own `#[repr(C)]` enum, as its `CGEventSourceCreate` binding
// passes; the event type goes as the `uint32_t` it is.
// Its sibling answers how long ago the newest of them went down, as a `CFTimeInterval` (a
// double, in seconds).
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCounterForEventType(state_id: CGEventSourceStateID, event_type: u32) -> u32;
    fn CGEventSourceSecondsSinceLastEventType(state_id: CGEventSourceStateID, event_type: u32)
        -> f64;
}

/// What the system says about the keyboard now: the key-down count, when the newest key went
/// down, and the shield.
///
/// The time is put on `NSEvent::timestamp`'s clock — seconds of uptime, not counting sleep — by
/// subtracting it from `CLOCK_UPTIME_RAW`, which is that clock (it is `mach_absolute_time`, which
/// event timestamps are taken from), read in the same breath.
fn keyboard_now() -> Keyboard {
    let key_down = CGEventType::KeyDown as u32;
    // SAFETY: CoreGraphics queries with no preconditions.
    let (key_downs, since) = unsafe {
        (
            CGEventSourceCounterForEventType(CGEventSourceStateID::HIDSystemState, key_down),
            CGEventSourceSecondsSinceLastEventType(CGEventSourceStateID::HIDSystemState, key_down),
        )
    };
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid timespec for the call to fill.
    let clock = unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut now) };
    let uptime = Duration::new(
        now.tv_sec.max(0) as u64,
        now.tv_nsec.clamp(0, 999_999_999) as u32,
    );
    let last_key_down = (clock == 0 && since.is_finite() && since >= 0.0)
        .then(|| uptime.checked_sub(Duration::from_secs_f64(since)))
        .flatten();
    Keyboard {
        key_downs: u64::from(key_downs),
        last_key_down,
        shielded: keyboard_protected(),
    }
}

/// Whether the one log line about a double-tap the shield hid has been written.
static SHIELD_NOTED: AtomicBool = AtomicBool::new(false);

/// Whether both monitors are installed — what Settings shows as "on" (`double_tap_status`).
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Whether the monitors are installed and seeing taps (when nothing is protecting the keyboard).
pub fn is_watching() -> bool {
    WATCHING.load(Ordering::Relaxed)
}

/// Whether some application has secure keyboard entry on right now — a password field, or a
/// terminal's "Secure Keyboard Entry" — which hides key events from every observer, these
/// monitors included. The chord, a Carbon hotkey, is not affected.
///
/// Read through the paste path's reader, not a second one: two readers of the shield could
/// disagree, and the paste path's log line is what a missing paste is matched against
/// (`tests/architecture.rs`).
pub fn keyboard_protected() -> bool {
    super::paster::keyboard_shielded()
}

/// Start watching, now if Accessibility is granted, otherwise as soon as it is — and tell the
/// webview whenever the grant changes.
///
/// `on_double_tap` runs on the main thread, after the event that completed the
/// double-tap has been dispatched — never from inside AppKit's monitor callback.
///
/// The grant poll runs for the life of the process, not just until the grant first lands: it is
/// also what emits `perm:accessibility-changed` (`ipc::events::GrantWatch`), and a grant can be
/// given, revoked and given again while Dibs runs. One `AXIsProcessTrusted` every few seconds.
pub fn start(app: AppHandle, on_double_tap: Arc<dyn Fn() + Send + Sync>) {
    std::thread::Builder::new()
        .name("accessibility-grant".into())
        .spawn(move || {
            let mut grant =
                crate::ipc::events::GrantWatch::new(super::permissions::accessibility_granted());
            let mut on_double_tap = Some(on_double_tap);
            loop {
                if grant.granted() {
                    // Once: the monitors stay for the life of the process (see `install`).
                    if let Some(on_double_tap) = on_double_tap.take() {
                        let main = app.clone();
                        if let Err(e) = app.run_on_main_thread(move || install(main, on_double_tap))
                        {
                            tracing::warn!(
                                "double-tap ⌘: could not reach the main thread to start: {e}"
                            );
                        }
                    }
                }
                std::thread::sleep(GRANT_POLL);
                if let Some(granted) = grant.observe(super::permissions::accessibility_granted()) {
                    let now = if granted { "granted" } else { "off" };
                    tracing::info!("Accessibility is now {now}");
                    crate::ipc::events::emit_accessibility_changed(&app, granted);
                }
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| tracing::warn!("the Accessibility grant poll could not start: {e}"));
}

/// The modifier change or other input an event stands for.
///
/// The keyboard's counter and shield are read for modifier changes only: they are what the rules
/// compare, and every other key and click in every application passes through here.
fn input_of(event: &NSEvent) -> Input {
    if event.r#type() != NSEventType::FlagsChanged {
        return Input::Other;
    }
    let flags = event.modifierFlags();
    Input::Modifiers {
        command: flags.contains(NSEventModifierFlags::Command),
        others: flags.intersects(
            NSEventModifierFlags::Shift
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Function,
        ),
        keyboard: keyboard_now(),
    }
}

/// Install both monitors. Main thread only — AppKit's monitors are main-thread API.
///
/// Installed once, for the life of the process: the setting is read when a double-tap
/// fires (in the caller), so switching it off needs nothing removed here.
fn install(app: AppHandle, on_double_tap: Arc<dyn Fn() + Send + Sync>) {
    let rules = Arc::new(Mutex::new(DoubleTap::new()));

    // Called from both monitors, on the main thread, for every event they see.
    let observe: Arc<dyn Fn(&NSEvent)> = {
        let rules = rules.clone();
        Arc::new(move |event: &NSEvent| {
            // `timestamp` is seconds since the system started — a clock that only moves
            // forward, which is all the rules ask of one.
            let at = Duration::from_secs_f64(event.timestamp().max(0.0));
            let tapped = rules
                .lock()
                .map(|mut rules| rules.feed(input_of(event), at))
                .unwrap_or(Tapped::No);
            if tapped == Tapped::Shielded && !SHIELD_NOTED.swap(true, Ordering::Relaxed) {
                // Once, so a "double-tap does nothing" report has its cause in the log.
                tracing::info!(
                    "a double-tap ⌘ was not acted on because an application has secure keyboard \
                     entry on (a password field, or a terminal's Secure Keyboard Entry); the \
                     chord still opens Dibs. Said once per launch"
                );
            }
            // `Twice` already means no key went down inside the pair and the shield was never
            // up for it: the rules read both.
            if tapped == Tapped::Twice && super::permissions::accessibility_granted() {
                // Deferred to the event loop rather than run here: showing a panel from
                // inside an event monitor would make it key in the middle of AppKit
                // dispatching the event that completed the tap.
                let on_double_tap = on_double_tap.clone();
                let _ = app.run_on_main_thread(move || on_double_tap());
            }
        })
    };

    let mask = NSEventMask::FlagsChanged
        | NSEventMask::KeyDown
        | NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown
        | NSEventMask::ScrollWheel;

    let global = {
        let observe = observe.clone();
        RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a valid event for the duration of the call.
            observe(unsafe { event.as_ref() });
        })
    };
    let local = {
        let observe = observe.clone();
        RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: as above.
            observe(unsafe { event.as_ref() });
            // Returned unchanged: watching, never swallowing. Typing in the panel must
            // still reach the panel.
            event.as_ptr()
        })
    };

    let global_monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global);
    // SAFETY: the block returns the event it was given, which is a valid pointer.
    let local_monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) };

    match (global_monitor, local_monitor) {
        (Some(global_monitor), Some(local_monitor)) => {
            // Kept for the life of the process (see above). Forgetting the handles leaves
            // the monitors registered; nothing ever removes them.
            std::mem::forget(global_monitor);
            std::mem::forget(local_monitor);
            WATCHING.store(true, Ordering::Relaxed);
            tracing::info!("double-tap ⌘ is watching (Accessibility is granted)");
        }
        (global_monitor, local_monitor) => {
            // A monitor AppKit refused leaves the other half blind to some keys, which is
            // the false-positive hazard the grant check exists to avoid: remove whichever
            // one did install and run without double-tap.
            for monitor in [global_monitor, local_monitor].into_iter().flatten() {
                // SAFETY: a monitor object returned by addGlobal/LocalMonitor above.
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
            tracing::warn!("double-tap ⌘ is off: AppKit refused an event monitor");
        }
    }
}
