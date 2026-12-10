//! Frontmost application, and the text selected inside it.
//!
//! `frontmost` drives clip source attribution and the app allow/deny lists.
//! `selected_text` and `focused_selection` are what let Ask work on what you are looking at
//! without making you copy it first — the second refusing a password field before it reads.

use crate::platform::{AppInfo, FocusedApp, FocusedSelection};
use std::ffi::c_void;

// Accessibility C API. Declared directly rather than via a wrapper crate,
// because we need exactly five symbols and a whole dependency for that is not
// worth the version-drift risk.
type AXUIElementRef = *mut c_void;
type CFTypeRef = *mut c_void;
type AXError = i32;

const AX_SUCCESS: AXError = 0;

/// How long one Accessibility read of the selection waits for the frontmost app: one second, as
/// `windows::AX_TIMEOUT` does, against the six seconds AX allows by default.
///
/// The read is two messages to the frontmost application, and one that is hung — a beachball —
/// answered neither for six seconds each. Ask reads the selection every time its tab is entered,
/// so that was twelve seconds for the panel to say anything. Set on both elements: on the
/// system-wide one it is also the process's default (`AXUIElementSetMessagingTimeout`'s header),
/// which every other AX read in Dibs wants no longer than this either.
const AX_TIMEOUT: f32 = 1.0;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
}

pub struct MacFocusedApp;

impl MacFocusedApp {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacFocusedApp {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusedApp for MacFocusedApp {
    /// Asked by the capture poller on every tick, five times a second, from a tokio worker
    /// thread with no autorelease pool that ever drains — so the call drains its own, and
    /// copies the two names into `String`s before it does. Defensive rather than a measured
    /// fix: 100,000 calls with no pool kept a flat footprint, unlike `dataForType:`
    /// (`platform::macos::clipboard`'s module docs give the objc2 source and both measurements).
    fn frontmost(&self) -> Option<AppInfo> {
        use objc2::rc::autoreleasepool;
        use objc2_app_kit::NSWorkspace;

        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let app = workspace.frontmostApplication()?;
            Some(AppInfo {
                bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
                name: app.localizedName().map(|s| s.to_string()),
            })
        })
    }

    fn frontmost_process_id(&self) -> Option<i32> {
        use objc2::rc::autoreleasepool;
        use objc2_app_kit::NSWorkspace;

        autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|app| app.processIdentifier())
        })
    }

    /// The frontmost app's selection, decided before it is read: `refuse` is asked about the app
    /// NSWorkspace says is frontmost; then secure keyboard entry on — which a password field turns
    /// on while it has the focus, Terminal's "Secure Keyboard Entry" too — or the focused
    /// element's subrole being `AXSecureTextField` ends it; only then is `AXSelectedText` asked.
    ///
    /// **Read from that app's own Accessibility element** (`AXUIElementCreateApplication(pid)`),
    /// not the system-wide one: while Dibs's panel is up it holds the keyboard without being
    /// the active app, so the system-wide focused element can be Dibs's own field — and the
    /// text read would then not be the text of the app the gate was asked about.
    ///
    /// Ahead of [`Self::selected_text`] in this block on purpose: `tests/architecture.rs` reads
    /// `selected_text`'s body from its signature to the block's end and counts its two
    /// Accessibility reads, each with its timeout set first.
    fn focused_selection(&self, refuse: &dyn Fn(&AppInfo) -> bool) -> FocusedSelection {
        use objc2::rc::autoreleasepool;
        use objc2_app_kit::NSWorkspace;

        let (app, pid) = autoreleasepool(|_| {
            let front = NSWorkspace::sharedWorkspace().frontmostApplication();
            let app = AppInfo {
                bundle_id: front.as_ref().and_then(|a| a.bundleIdentifier()).map(|s| s.to_string()),
                name: front.as_ref().and_then(|a| a.localizedName()).map(|s| s.to_string()),
            };
            (app, front.map(|a| a.processIdentifier()))
        });
        if refuse(&app) {
            return FocusedSelection::Refused(app);
        }
        if super::paster::keyboard_shielded() {
            return FocusedSelection::Secure;
        }
        let Some(focused) = pid.and_then(focused_element_of) else {
            return FocusedSelection::Text { text: None, app };
        };
        if string_attribute(&focused, "AXSubrole").as_deref() == Some("AXSecureTextField") {
            return FocusedSelection::Secure;
        }
        let text = string_attribute(&focused, "AXSelectedText").filter(|text| !text.trim().is_empty());
        FocusedSelection::Text { text, app }
    }

    /// Selected text in the frontmost app, via the Accessibility API.
    ///
    /// Returns `None` when Accessibility is not granted, when the focused
    /// element exposes no selection, or when the application does not implement
    /// the attribute at all — Terminal and many Electron apps do not. Callers
    /// must treat `None` as ordinary rather than as an error: there is no fallback,
    /// and Ask shows no context chip. (This said Ask fell back to a synthetic ⌘C
    /// marked transient; nothing in Dibs has ever sent one.)
    ///
    /// Reads even a secure field's selection, which a password field does not usually expose —
    /// but nothing should rely on that: the Selection row reads through
    /// [`Self::focused_selection`], which refuses one first.
    fn selected_text(&self) -> Option<String> {
        use core_foundation::base::TCFType;
        use core_foundation::string::CFString;

        unsafe {
            let system = AXUIElementCreateSystemWide();
            if system.is_null() {
                return None;
            }
            // `AXUIElementCreateSystemWide` follows the Create Rule, so we own it.
            let system_guard = CFReleaseGuard(system as CFTypeRef);
            AXUIElementSetMessagingTimeout(system, AX_TIMEOUT);

            let focused_attr = CFString::from_static_string("AXFocusedUIElement");
            let mut focused: CFTypeRef = std::ptr::null_mut();
            let err = AXUIElementCopyAttributeValue(
                system_guard.0 as AXUIElementRef,
                focused_attr.as_CFTypeRef() as CFTypeRef,
                &mut focused,
            );
            if err != AX_SUCCESS || focused.is_null() {
                return None;
            }
            let focused_guard = CFReleaseGuard(focused);
            // A new object with the default timeout of its own; see `AX_TIMEOUT`.
            AXUIElementSetMessagingTimeout(focused as AXUIElementRef, AX_TIMEOUT);

            let selected_attr = CFString::from_static_string("AXSelectedText");
            let mut value: CFTypeRef = std::ptr::null_mut();
            let err = AXUIElementCopyAttributeValue(
                focused_guard.0 as AXUIElementRef,
                selected_attr.as_CFTypeRef() as CFTypeRef,
                &mut value,
            );
            if err != AX_SUCCESS || value.is_null() {
                return None;
            }

            // wrap_under_create_rule takes ownership, so no guard here.
            let text = CFString::wrap_under_create_rule(value as _).to_string();

            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        }
    }
}

/// The focused element of the application with `pid`, owned, with [`AX_TIMEOUT`] set on both
/// elements — or `None` when Accessibility is not granted or the app has nothing focused.
fn focused_element_of(pid: i32) -> Option<CFReleaseGuard> {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;

    // SAFETY: plain Accessibility C calls on objects this function creates or is handed under the
    // Create Rule; each is released by its guard on every path.
    unsafe {
        let application = AXUIElementCreateApplication(pid);
        if application.is_null() {
            return None;
        }
        let application_guard = CFReleaseGuard(application as CFTypeRef);
        AXUIElementSetMessagingTimeout(application, AX_TIMEOUT);

        let focused_attr = CFString::from_static_string("AXFocusedUIElement");
        let mut focused: CFTypeRef = std::ptr::null_mut();
        let err = AXUIElementCopyAttributeValue(
            application_guard.0 as AXUIElementRef,
            focused_attr.as_CFTypeRef() as CFTypeRef,
            &mut focused,
        );
        if err != AX_SUCCESS || focused.is_null() {
            return None;
        }
        // A new object with the default timeout of its own; see `AX_TIMEOUT`.
        AXUIElementSetMessagingTimeout(focused as AXUIElementRef, AX_TIMEOUT);
        Some(CFReleaseGuard(focused))
    }
}

/// A string attribute of `element`, or `None` — absent, refused, or not a string at all (checked,
/// not assumed: an app may answer any attribute with any type).
fn string_attribute(element: &CFReleaseGuard, name: &'static str) -> Option<String> {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::CFString;

    let attribute = CFString::from_static_string(name);
    let mut value: CFTypeRef = std::ptr::null_mut();
    // SAFETY: `element` is a live AX element for the guard's lifetime; `value` receives an owned
    // reference (the Create Rule), which `wrap_under_create_rule` takes over.
    unsafe {
        let err = AXUIElementCopyAttributeValue(
            element.0 as AXUIElementRef,
            attribute.as_CFTypeRef() as CFTypeRef,
            &mut value,
        );
        if err != AX_SUCCESS || value.is_null() {
            return None;
        }
        let any = CFType::wrap_under_create_rule(value as _);
        any.downcast_into::<CFString>().map(|text| text.to_string())
    }
}

/// Releases a Core Foundation object on drop.
///
/// Written out because the early returns above are exactly where a hand-placed
/// `CFRelease` gets forgotten, and a leak on every hotkey press adds up.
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

    #[test]
    #[ignore = "depends on the desktop session's frontmost application"]
    fn reports_a_frontmost_application() {
        let f = MacFocusedApp::new();
        let app = f.frontmost().expect("some application must be frontmost");
        assert!(app.bundle_id.is_some() || app.name.is_some());
    }

    #[test]
    fn selected_text_returns_without_panicking_when_permission_is_absent() {
        // Correctness here is "does not panic, does not hang, does not leak".
        // The value depends on Accessibility grants and on what the user has
        // selected, so it cannot be asserted.
        let f = MacFocusedApp::new();
        let _ = f.selected_text();
    }

    #[test]
    fn the_secure_aware_read_returns_without_panicking_and_is_safe_to_repeat() {
        // As above, for the Selection row's read: whatever this desktop has focused — a password
        // field included — it answers, and a leak per call would show under repetition.
        let f = MacFocusedApp::new();
        for _ in 0..100 {
            let _ = f.focused_selection(&|_| false);
        }
        // And a refusal is decided before anything is read: the gate sees the app, nothing more.
        assert!(matches!(f.focused_selection(&|_| true), FocusedSelection::Refused(_)));
    }

    #[test]
    fn selected_text_is_safe_to_call_repeatedly() {
        // A leak per call would only show up under repetition, and this is
        // called on every Ask invocation.
        let f = MacFocusedApp::new();
        for _ in 0..100 {
            let _ = f.selected_text();
        }
    }
}
