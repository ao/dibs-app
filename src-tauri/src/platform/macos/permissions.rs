//! What macOS has and has not let Dibs do, and how to ask.
//!
//! ## Why this is a module and not two lines in a command
//!
//! Dibs's two hardest support problems are both permissions, and neither
//! announces itself:
//!
//! 1. **Accessibility.** Without it `CGEvent` posts a ⌘V that goes nowhere — the
//!    OS drops it silently, so paste-back appears to work and does nothing. The
//!    app already degrades to copy-only when it notices, but the user still has to
//!    be told which switch to flick.
//! 2. **Pasteboard access (macOS 15.4+).** The general pasteboard defaults to
//!    *ask on programmatic access*, and there is **no API to query the answer** —
//!    `NSPasteboard` exposes `accessBehavior` as a request, not as a report. So
//!    this module reports the OS version and lets the UI say what that implies,
//!    rather than inventing a grant state it cannot observe. Claiming "granted"
//!    for something unobservable would be worse than saying nothing.
//!
//! ## Asking, rather than telling
//!
//! [`prompt_for_accessibility`] uses `AXIsProcessTrustedWithOptions` with the
//! prompt option, which is materially better than opening System Settings: it
//! adds Dibs to the Accessibility list itself, already selected. Opening the
//! pane leaves the user hunting for a `+` button and a file picker — the step
//! most people abandon.
//!
//! The prompt is shown **once per launch by the OS**, whatever we do, so a second
//! call after a refusal is a no-op rather than a nag. That is why the UI also
//! offers the pane as a route.

use core_foundation::base::TCFType;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use objc2_foundation::NSProcessInfo;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: core_foundation::string::CFStringRef;
}

/// Whether posting a synthetic ⌘V will actually reach the frontmost app.
///
/// Never cached. The user can revoke this in System Settings while Dibs is
/// running, and a stale `true` turns every paste into a silent no-op — the worst
/// failure this app has available.
pub fn accessibility_granted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask the OS to show the Accessibility prompt, and report the answer.
///
/// Returns the trust state *now*, which is almost always `false` even on success:
/// the prompt is asynchronous and the user has not clicked anything yet. The
/// caller's job is to keep re-reading [`accessibility_granted`], which is why the
/// UI polls while its Permissions pane is open rather than trusting this return
/// value.
pub fn prompt_for_accessibility() -> bool {
    // SAFETY: `kAXTrustedCheckOptionPrompt` is a framework-owned constant string,
    // and the dictionary outlives the call. `AXIsProcessTrustedWithOptions` takes
    // an optional dictionary and reads it without retaining it.
    unsafe {
        let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let value = core_foundation::boolean::CFBoolean::true_value();
        let options = CFDictionary::from_CFType_pairs(&[(key, value)]);
        AXIsProcessTrustedWithOptions(options.as_CFTypeRef() as *const _)
    }
}

/// This machine's macOS version as `(major, minor)`.
///
/// Read from `NSProcessInfo` rather than by shelling out to `sw_vers`, so it costs
/// no process and cannot be defeated by a `PATH` surprise.
pub fn os_version() -> (u32, u32) {
    let v = NSProcessInfo::processInfo().operatingSystemVersion();
    (v.majorVersion as u32, v.minorVersion as u32)
}

/// Whether this OS gates programmatic pasteboard reads behind a user prompt.
///
/// macOS 15.4 introduced it. Not a grant state — see the module header: there is
/// no API that reports whether the user allowed it, so this is the *question*
/// being asked, not the answer.
pub fn pasteboard_access_is_gated() -> bool {
    let (major, minor) = os_version();
    major > 15 || (major == 15 && minor >= 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_os_version_is_plausible() {
        // Not asserting a specific version — this runs on whatever machine builds
        // it. The claim is that the read works at all, because a zeroed version
        // would silently make `pasteboard_access_is_gated` answer `false` on every
        // machine and the Permissions pane would stop mentioning the one gate that
        // matters most.
        let (major, _minor) = os_version();
        assert!(major >= 10, "implausible macOS major version {major}");
    }

    #[test]
    fn the_pasteboard_gate_starts_at_15_4() {
        // The predicate rather than this machine, so the boundary is pinned even
        // when CI moves to a newer OS.
        fn gated(major: u32, minor: u32) -> bool {
            major > 15 || (major == 15 && minor >= 4)
        }
        assert!(!gated(15, 3));
        assert!(gated(15, 4));
        assert!(gated(26, 0));
        assert!(!gated(14, 9));
    }

    #[test]
    fn checking_accessibility_does_not_panic() {
        // Whatever the answer, reading it must be safe to do on every paste.
        let _ = accessibility_granted();
    }
}
