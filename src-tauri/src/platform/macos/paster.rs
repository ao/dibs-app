//! Paste-back: a synthetic ⌘V delivered to whichever application had focus.
//!
//! Requires the Accessibility permission, which macOS grants per *code
//! signature*. See the P0 plan's Task 16 for why development needs a stable
//! signing identity.
//!
//! The `V` in that ⌘V is **derived from the active keyboard layout**, never assumed —
//! [`super::keylayout`] holds the mechanism and the evidence. This file used to carry
//! `const KEY_V: u16 = 9` with a comment claiming a physical keycode made it
//! layout-independent; it is the opposite, and on Dvorak that constant made the product's
//! primary verb press ⌘K.

use crate::platform::macos::keylayout::{LayoutCache, TisLayouts};
use crate::platform::{HeldModifiers, PasteKey, Paster, PlatformError, Result};
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

/// The character whose key we press with ⌘ held. Paste is ⌘V in every application that
/// implements Cocoa's `paste:`, and it is the *character* that is fixed — which key types it
/// is the layout's business.
const PASTE_CHARACTER: char = 'v';

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

// `IsSecureEventInputEnabled` lives in HIToolbox, reached through the Carbon umbrella — a
// different framework from `AXIsProcessTrusted` above, which is why it is a second `#[link]`
// block rather than another line in the first.
//
// It takes no arguments and returns whether *any* application on the system has turned secure
// keyboard entry on. That hides key events from observers (the double-tap monitor), and it does
// NOT stop a synthetic ⌘V reaching the focused app — measured 2026-10-26, see
// `MacPaster::post_command_v`. (A plain comment, not a doc comment: rustdoc does not document
// extern blocks and `-D warnings` refuses one.)
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

// The modifier keys the keyboard is holding now, from the HID system — the hardware's state, not
// any application's view of it. `core-graphics` 0.24 does not bind it. `CGEventSourceStateID` is
// the crate's own `#[repr(C)]` enum, the type its `CGEventSourceCreate` binding passes; the
// answer is `CGEventFlags`, a `uint64_t`, taken as one and wrapped on the Rust side.
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceFlagsState(state_id: CGEventSourceStateID) -> u64;
}

/// `NX_DEVICELCMDKEYMASK` (`IOLLEvent.h`): *which* ⌘ is down — the left one. A ⌘V typed on a
/// keyboard carries it beside the device-independent `CGEventFlagCommand`; some applications read
/// the device bits and do not take a ⌘V without them for one, and other clipboard managers set this
/// bit on their own paste for that reason. `CGEventFlags` names only the device-independent bits.
const LEFT_COMMAND_KEY: CGEventFlags = CGEventFlags::from_bits_retain(0x0000_0008);

/// ⇧ and ⌥, which change what ⌘V means. ⌃ is read on its own (`HeldModifiers::control`); ⌘ is
/// on the keystroke anyway; Caps Lock (`AlphaShift`) is a state rather than a key held, and fn
/// changes nothing about a letter.
const SHIFT_OR_OPTION: CGEventFlags =
    CGEventFlags::CGEventFlagShift.union(CGEventFlags::CGEventFlagAlternate);

/// Whether any application has secure keyboard entry on right now. The paste path reads it once
/// while posting ⌘V, only to log it; Settings' double-tap status asks here directly
/// (`double_tap::keyboard_protected`), because a shielded keyboard hides its taps.
pub fn keyboard_shielded() -> bool {
    // SAFETY: a Carbon query with no arguments and no preconditions.
    unsafe { IsSecureEventInputEnabled() }
}

pub struct MacPaster {
    /// Which physical key types `v`, remembered until the layout moves under us.
    keys: LayoutCache<TisLayouts>,
}

impl MacPaster {
    pub fn new() -> Self {
        Self {
            keys: LayoutCache::new(TisLayouts),
        }
    }

    /// Whether the system has turned secure keyboard entry on, **now** — read once while a
    /// keystroke is being posted, so a paste that goes missing in the field can be matched
    /// against it.
    pub fn secure_input_enabled(&self) -> bool {
        keyboard_shielded()
    }

    fn post_command_v(&self) -> Result<()> {
        // Check every time rather than caching: the user can revoke the grant in
        // System Settings while we are running, and a silently-dropped keystroke
        // is the worst possible failure mode here.
        if !self.is_permitted() {
            return Err(PlatformError::AccessibilityDenied);
        }

        // Secure keyboard entry (a password field, a terminal's "Secure Keyboard Entry",
        // Ghostty's automatic one at a password prompt) is NOT a reason to refuse. It stops
        // other processes *observing* keystrokes; it does not stop a synthetic ⌘V reaching the
        // focused app. Measured 2026-10-26 with two processes — a key panel holding
        // `EnableSecureEventInput` and a second process posting ⌘V exactly as below: the
        // key-down and key-up both arrived. Until 0.1.8 this returned a refusal here and told
        // the user to press ⌘V themselves, which protected nothing: the user had chosen the
        // clip, and it was already on the clipboard. Logged so a paste that goes missing can
        // be matched against it.
        if self.secure_input_enabled() {
            tracing::info!("secure keyboard entry is on; posting ⌘V as usual");
        }

        // Resolved before any event exists, because a layout with no `v` means there is no
        // keystroke to send. Refusing here — visibly, by name — is the point: the caller
        // turns this into the toast the user reads (§1.1).
        let key = self.paste_key()?;

        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|_| PlatformError::Failed("CGEventSource::new failed".into()))?;

        // The chord's flags and nothing else, set outright on both events: ⌘, and which ⌘. That
        // decides what the events *say*; it cannot stop a key the user is still holding from
        // reaching the app beside them, which is why the caller first waits, briefly, for the
        // keyboard to let go (`ipc::commands::press_step`, ⇧ from ⇧↵ being the case).
        let flags = CGEventFlags::CGEventFlagCommand | LEFT_COMMAND_KEY;

        let down = CGEvent::new_keyboard_event(source.clone(), key.keycode, true)
            .map_err(|_| PlatformError::Failed("key-down event creation failed".into()))?;
        down.set_flags(flags);
        down.post(CGEventTapLocation::HID);

        let up = CGEvent::new_keyboard_event(source, key.keycode, false)
            .map_err(|_| PlatformError::Failed("key-up event creation failed".into()))?;
        up.set_flags(flags);
        up.post(CGEventTapLocation::HID);

        Ok(())
    }
}

impl Default for MacPaster {
    fn default() -> Self {
        Self::new()
    }
}

impl Paster for MacPaster {
    fn paste(&self) -> Result<()> {
        self.post_command_v()
    }

    /// Delivers the keystroke only.
    ///
    /// "Without formatting" is achieved by writing a plain-text-only flavor set
    /// to the clipboard first; that is the caller's job, because only the caller
    /// knows which clip is being pasted.
    fn paste_plain(&self) -> Result<()> {
        self.post_command_v()
    }

    fn is_permitted(&self) -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    fn paste_key(&self) -> Result<PasteKey> {
        self.keys.resolve(PASTE_CHARACTER)
    }

    fn held_modifiers(&self) -> HeldModifiers {
        // SAFETY: a CoreGraphics query with no preconditions; it reads the HID system's state.
        let held = unsafe { CGEventSourceFlagsState(CGEventSourceStateID::HIDSystemState) };
        let held = CGEventFlags::from_bits_retain(held);
        HeldModifiers {
            control: held.contains(CGEventFlags::CGEventFlagControl),
            shift_or_option: held.intersects(SHIFT_OR_OPTION),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::macos::keylayout::LayoutSource;

    #[test]
    fn reports_permission_state_without_panicking() {
        // The value depends on whether the test runner has been granted
        // Accessibility, so it cannot be asserted. What regresses in practice is
        // the FFI declaration itself — this catches that.
        let p = MacPaster::new();
        let _ = p.is_permitted();
    }

    #[test]
    fn paste_is_refused_when_permission_is_absent() {
        let p = MacPaster::new();
        if !p.is_permitted() {
            assert!(matches!(
                p.paste(),
                Err(PlatformError::AccessibilityDenied)
            ));
        }
    }

    #[test]
    fn reports_held_modifiers_without_panicking() {
        // Whatever the keyboard is doing while the tests run, the read must be safe — and a
        // symbol CoreGraphics does not export fails here, at link time, rather than on a paste.
        let _ = MacPaster::new().held_modifiers();
    }

    #[test]
    fn the_posted_command_carries_the_left_command_key_bit_and_no_other_modifier() {
        let flags = CGEventFlags::CGEventFlagCommand | LEFT_COMMAND_KEY;
        assert_eq!(flags.bits(), 0x0010_0008);
        assert!(!flags.intersects(SHIFT_OR_OPTION | CGEventFlags::CGEventFlagControl));
    }

    #[test]
    fn reports_secure_input_state_without_panicking() {
        // Same shape and same reason as the grant test above: the value depends on whether
        // anything on this machine has secure keyboard entry on, so it cannot be asserted.
        // What regresses in practice is the FFI declaration — a symbol that is not exported
        // by the framework it is linked against fails at link time, which is what this
        // catches. Measured: renaming the extern to `IsSecureEventInputEnabledXX` makes
        // `rustc` refuse with "Undefined symbol".
        let p = MacPaster::new();
        let _ = p.secure_input_enabled();
    }

    /// The `native` tier of the decision in `post_command_v`: secure keyboard entry does not
    /// stop paste-back.
    ///
    /// What a human runs on a signed build with the grant present: Ghostty or Terminal with
    /// Secure Keyboard Entry on, open Dibs, press ↵ on a text clip. Expect the clip typed
    /// into the terminal, and no message.
    #[test]
    #[ignore = "needs a desktop session with the Accessibility grant PRESENT and secure keyboard entry on in another app; run by hand on a signed build"]
    fn a_real_terminal_with_secure_entry_on_still_receives_the_paste() {
        let p = MacPaster::new();
        assert!(p.is_permitted(), "this needs the grant present");
        assert!(
            p.secure_input_enabled(),
            "turn secure keyboard entry on in another application first, or this asserts \
             nothing"
        );
        p.paste().expect("secure keyboard entry must not refuse the paste");
    }

    #[test]
    fn the_key_it_would_press_is_the_one_the_active_layout_names() {
        // The wiring, asserted as a relationship rather than as a number: whatever this
        // machine's layout says about `v`, that is what the paster would post. The
        // derivation itself is pinned by `keylayout`'s two-layout tests, because on a QWERTY
        // machine `9 == 9` is also what the old constant produced — this one would go red
        // the moment the paster stopped asking.
        let expected = TisLayouts.read().ok().and_then(|l| l.keycode_for('v'));
        let got = MacPaster::new().paste_key().ok().map(|k| k.keycode);

        assert_eq!(got, expected);
    }
}
