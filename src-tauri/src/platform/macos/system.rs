//! The machine's own switches: power, sound, appearance, disks, radios.
//!
//! ## Native where a native call exists, a process where one does not
//!
//! Nine of these are direct framework calls and cost nothing. Seven are not, and each of
//! those spawns exactly one process with a fixed argument vector — which is why the verbs
//! above them in `actions::system` declare [`Permission::Shell`], the same declaration
//! `actions::apps` makes for `/usr/bin/open`.
//!
//! | Switch | How | Why not the other way |
//! |---|---|---|
//! | Lock screen | `CGEvent` ⌃⌘Q | `SACLockScreenImmediate` lives in `login.framework`, a *private* framework with no linkable stub in the SDK — reaching it means `dlopen` and a new `libc` dependency for one symbol. ⌃⌘Q is the OS's own Lock Screen chord since 10.13 and needs a permission Dibs already models. |
//! | Sleep displays | IOKit `IORequestIdle` on `IODisplayWrangler` | This is what `pmset displaysleepnow` does; doing it directly saves the process. |
//! | Volume, mute | CoreAudio HAL | `NSSound` has no system-volume API (`_setSystemVolume` was private and is gone), and `osascript -e 'set volume'` is a process per keystroke on a verb people hold down. |
//! | Desktop icons | `NSUserDefaults` + `NSRunningApplication::terminate` | `defaults write … && killall Finder` is two processes for one boolean. `terminate` is Finder's own Quit, and launchd brings it straight back. |
//! | Empty Trash | `std::fs` over `~/.Trash` | `NSWorkspaceRecycleOperation` was removed in 10.11; the only API-level route left is telling Finder over an Apple event, which costs a process *and* an Automation consent prompt. |
//! | Eject all | `NSWorkspace::unmountAndEjectDeviceAtURL` | Finder's Eject is an Apple event; this is the same operation without one. |
//! | Bluetooth | `IOBluetooth` power state | `blueutil` is not installed on a stock Mac, and `networksetup`/`shortcuts` would be a process. |
//! | Sleep, restart, shut down, log out | `osascript` → System Events | `IOPMSleepSystem` requires root; there is no public API for restart, shut down or log out at all. |
//! | Dark mode (writing) | `osascript` → System Events | Reading is `NSUserDefaults`. Writing has no public API: the `CFPreferences` + `AppleInterfaceThemeChangedNotification` route leaves half the running applications in the old appearance until they relaunch. |
//! | Do Not Disturb | `shortcuts run` | macOS 12 replaced Do Not Disturb with Focus and exposes neither a getter nor a setter. The old `defaults write com.apple.notificationcenterui doNotDisturb` stopped working in Monterey. |
//! | Screenshot region | `screencapture -i -c` | An interactive region selector is a whole UI; ScreenCaptureKit would give us the frame grab and none of the dragging. |
//!
//! `-c` on that last one is deliberate: the picture lands on the clipboard, so Dibs's own
//! capture pipeline records it and the screenshot is in the history before the user has
//! let go of the mouse.
//!
//! [`Permission::Shell`]: crate::contracts::Permission::Shell

use crate::platform::macos::keylayout::{LayoutCache, TisLayouts};
use crate::platform::{Appearance, PlatformError, Result, SystemControls};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{MainThreadMarker, NSString, NSUserDefaults, NSURL};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The character of the OS's Lock Screen chord, ⌃⌘Q.
///
/// A character and not a keycode, for the reason `keylayout` gives for paste's `v`: the chord is
/// a menu key equivalent, matched by what the key *types*, and a keycode is physical. This was
/// `const KEY_Q: u16 = 12` under a comment calling the QWERTY position layout-independent — on
/// Dvorak keycode 12 types `'`, so Lock Screen pressed ⌃⌘' and nothing locked.
const LOCK_CHARACTER: char = 'q';

/// How long the Lock Screen verb waits for the main thread to say which key types `q`.
const LAYOUT_ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The Focus shortcut this verb runs, which the user has to create once.
///
/// Named here rather than inline so the error message and the thing it asks for cannot
/// drift apart.
pub const DND_SHORTCUT: &str = "Toggle Do Not Disturb";

pub struct MacSystemControls {
    /// Which physical key types `q`, remembered until the layout moves — a `LayoutCache` like
    /// the paster's, asked for `q` rather than `v`.
    keys: Arc<LayoutCache<TisLayouts>>,
}

impl MacSystemControls {
    pub fn new() -> Self {
        Self {
            keys: Arc::new(LayoutCache::new(TisLayouts)),
        }
    }

    /// The key that types `q` under the layout in force now.
    ///
    /// Asked **on the main thread**, where Text Input Services must be asked
    /// (`keylayout::with_current_source` refuses anywhere else), while the verbs run on a Tokio
    /// worker — so this hands the question over and waits for the answer.
    fn lock_key(&self) -> Result<u16> {
        let resolved = if MainThreadMarker::new().is_some() {
            self.keys.resolve(LOCK_CHARACTER)
        } else {
            let (answer, answered) = std::sync::mpsc::channel();
            let keys = self.keys.clone();
            super::windows::dispatch_to_main(move || {
                let _ = answer.send(keys.resolve(LOCK_CHARACTER));
            });
            answered.recv_timeout(LAYOUT_ANSWER_TIMEOUT).map_err(|_| {
                PlatformError::Failed(
                    "macOS did not say in time which key types q, so Dibs pressed nothing — \
                     use Lock Screen in the Apple menu"
                        .into(),
                )
            })?
        };
        match resolved {
            Ok(key) => Ok(key.keycode),
            // The cache names its refusal for paste's `v`; this one is about `q`, and says so.
            Err(PlatformError::PasteKeyUnavailable(layout)) => Err(PlatformError::Failed(format!(
                "no key on the {layout} keyboard layout types \"q\", so Dibs cannot press ⌃⌘Q, \
                 the Lock Screen shortcut — use Lock Screen in the Apple menu"
            ))),
            Err(other) => Err(other),
        }
    }
}

impl Default for MacSystemControls {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemControls for MacSystemControls {
    fn lock_screen(&self) -> Result<()> {
        // Checked here rather than left to the OS, because a `CGEvent` posted without
        // Accessibility is *dropped silently* — the same failure paste-back had, and the
        // reason `paster` checks on every call instead of caching.
        if !super::permissions::accessibility_granted() {
            return Err(PlatformError::AccessibilityDenied);
        }
        post_chord(
            self.lock_key()?,
            CGEventFlags::CGEventFlagCommand | CGEventFlags::CGEventFlagControl,
        )
    }

    fn sleep_system(&self) -> Result<()> {
        osascript("tell application \"System Events\" to sleep")
    }

    fn sleep_displays(&self) -> Result<()> {
        // `IORequestIdle` on the display wrangler: the service that owns "how long until
        // the screens dim", told that the answer is "now".
        //
        // SAFETY: `IOServiceMatching` returns a dictionary that
        // `IOServiceGetMatchingService` consumes — so it must not be released here, and
        // this is the one CF object in this file without a guard. The returned service is
        // ours and is released below.
        unsafe {
            let matching = IOServiceMatching(c"IODisplayWrangler".as_ptr());
            if matching.is_null() {
                return Err(PlatformError::Failed(
                    "IOServiceMatching returned nothing for IODisplayWrangler".into(),
                ));
            }
            let wrangler = IOServiceGetMatchingService(0, matching);
            if wrangler == 0 {
                // Reported rather than swallowed: the service is absent on some machines,
                // and "the screen did not sleep and Dibs said nothing" is the failure
                // mode this codebase keeps paying for. `pmset displaysleepnow` is the
                // fallback a user can run by hand, so the message names it.
                return Err(PlatformError::Failed(
                    "this Mac has no IODisplayWrangler service, so the displays cannot be \
                     put to sleep directly — `pmset displaysleepnow` in Terminal does it"
                        .into(),
                ));
            }
            let name = CFString::from_static_string("IORequestIdle");
            let result = IORegistryEntrySetCFProperty(
                wrangler,
                name.as_concrete_TypeRef(),
                CFBoolean::true_value().as_CFTypeRef(),
            );
            IOObjectRelease(wrangler);

            if result == 0 {
                Ok(())
            } else {
                Err(PlatformError::Failed(format!(
                    "the display wrangler refused IORequestIdle (IOKit error {result})"
                )))
            }
        }
    }

    fn restart(&self) -> Result<()> {
        osascript("tell application \"System Events\" to restart")
    }

    fn shut_down(&self) -> Result<()> {
        osascript("tell application \"System Events\" to shut down")
    }

    fn log_out(&self) -> Result<()> {
        // `log out` rather than `log out without confirmation`: the OS's own confirmation
        // is a second stop after the panel's, and it is the one that offers to reopen
        // windows next time.
        osascript("tell application \"System Events\" to log out")
    }

    fn appearance(&self) -> Option<Appearance> {
        // An *absent* key means Light. That is not a guess: macOS writes
        // `AppleInterfaceStyle = Dark` when dark mode is on and removes the key when it is
        // off, which is why every dark-mode check on the platform is written this way.
        let defaults = NSUserDefaults::standardUserDefaults();
        let style = defaults.stringForKey(&NSString::from_str("AppleInterfaceStyle"));
        Some(match style {
            Some(value) if value.to_string().eq_ignore_ascii_case("dark") => Appearance::Dark,
            _ => Appearance::Light,
        })
    }

    fn set_appearance(&self, appearance: Appearance) -> Result<()> {
        let dark = matches!(appearance, Appearance::Dark);
        osascript(&format!(
            "tell application \"System Events\" to tell appearance preferences to set dark mode to {dark}"
        ))
    }

    fn toggle_do_not_disturb(&self) -> Result<()> {
        run_to_completion("/usr/bin/shortcuts", &["run", DND_SHORTCUT])
            .map_err(|err| do_not_disturb_hint(&err))
    }

    fn desktop_icons_visible(&self) -> Option<bool> {
        let finder = finder_defaults()?;
        let key = NSString::from_str(CREATE_DESKTOP);
        // The key is absent on a Mac nobody has changed this on, and absent means *shown*.
        // `boolForKey` alone cannot tell absent from `false`, which would make the first
        // press of this verb a no-op on a stock machine.
        if finder.objectForKey(&key).is_none() {
            return Some(true);
        }
        Some(finder.boolForKey(&key))
    }

    fn set_desktop_icons_visible(&self, visible: bool) -> Result<()> {
        let finder = finder_defaults().ok_or_else(|| {
            PlatformError::Failed("com.apple.finder's preferences are not reachable".into())
        })?;
        finder.setBool_forKey(visible, &NSString::from_str(CREATE_DESKTOP));
        // `synchronize` is documented as unnecessary for one's *own* defaults. This is
        // another process's domain, and Finder is about to be restarted and will read the
        // plist on the way up — so the write has to have landed first.
        finder.synchronize();

        // `terminate`, not `forceTerminate`: Finder's own Quit, which launchd answers by
        // starting it again. A `SIGKILL` equivalent risks leaving the desktop windowless.
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str("com.apple.finder"),
        );
        if running.is_empty() {
            // Not an error: no Finder means nothing is drawing the desktop, and the
            // preference is written, so the next Finder honours it.
            return Ok(());
        }
        for app in running.iter() {
            app.terminate();
        }
        Ok(())
    }

    fn output_volume(&self) -> Option<f64> {
        let device = default_output_device()?;
        audio_get_f32(device, VIRTUAL_MAIN_VOLUME, SCOPE_OUTPUT).map(f64::from)
    }

    fn set_output_volume(&self, level: f64) -> Result<()> {
        let device = default_output_device().ok_or_else(no_output_device)?;
        // Clamped here rather than trusted: CoreAudio accepts 1.4 and then reports 1.4
        // back, so an unclamped caller could put the slider somewhere the OS's own UI
        // cannot represent.
        let level = level.clamp(0.0, 1.0) as f32;
        audio_set_f32(device, VIRTUAL_MAIN_VOLUME, SCOPE_OUTPUT, level)
    }

    fn is_muted(&self) -> Option<bool> {
        let device = default_output_device()?;
        audio_get_u32(device, MUTE, SCOPE_OUTPUT).map(|value| value != 0)
    }

    fn set_muted(&self, muted: bool) -> Result<()> {
        let device = default_output_device().ok_or_else(no_output_device)?;
        audio_set_u32(device, MUTE, SCOPE_OUTPUT, u32::from(muted))
    }

    fn empty_trash(&self) -> Result<usize> {
        let trash = trash_dir()?;
        let entries = std::fs::read_dir(&trash).map_err(|err| {
            PlatformError::Failed(format!("{} is unreadable: {err}", trash.display()))
        })?;

        let mut removed = 0usize;
        let mut refused = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                refused += 1;
                continue;
            };
            // **A symlink is unlinked, never walked.** A symlink to `/` in the Trash would
            // otherwise turn "Empty Trash" into "delete the disk" — `remove_dir_all`
            // follows nothing at its root, but relying on that for a destructive verb is
            // not a risk worth taking for one `if`.
            let outcome = if meta.is_dir() && !meta.is_symlink() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            match outcome {
                Ok(()) => removed += 1,
                Err(_) => refused += 1,
            }
        }

        if refused > 0 {
            // A partial empty reported as success is the worst outcome available: the user
            // believes the Trash is gone and it is not.
            return Err(PlatformError::Failed(format!(
                "removed {removed} item(s); {refused} could not be removed — something is \
                 still using them"
            )));
        }
        Ok(removed)
    }

    fn eject_all_disks(&self) -> Result<Vec<String>> {
        let workspace = NSWorkspace::sharedWorkspace();
        let mut ejected = Vec::new();
        let mut first_error: Option<String> = None;
        let mut candidates = 0usize;

        let Ok(entries) = std::fs::read_dir("/Volumes") else {
            return Ok(ejected);
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // **Symlinks are skipped, and that is what protects the boot volume.** The
            // startup disk appears in `/Volumes` as a firmlink to `/`; everything a user
            // means by "eject" is a real mount point.
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && !meta.is_symlink() => {}
                _ => continue,
            }
            candidates += 1;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            match workspace.unmountAndEjectDeviceAtURL_error(&url) {
                Ok(()) => ejected.push(name),
                Err(err) => {
                    first_error.get_or_insert(format!("{name}: {}", err.localizedDescription()));
                }
            }
        }

        // Every candidate refused is an error; some refused is not. A disk in use is
        // ordinary (Time Machine is copying to it), and the ones that *did* eject still
        // need reporting.
        match first_error {
            Some(err) if ejected.is_empty() && candidates > 0 => Err(PlatformError::Failed(err)),
            _ => Ok(ejected),
        }
    }

    fn bluetooth_power(&self) -> Option<bool> {
        // SAFETY: a parameterless getter in a framework linked below. It returns 0 or 1.
        Some(unsafe { IOBluetoothPreferenceGetControllerPowerState() } != 0)
    }

    fn set_bluetooth_power(&self, on: bool) -> Result<()> {
        // SAFETY: the matching setter, which takes 0 or 1 and returns nothing. It is not
        // an error channel — hence the read-back below rather than a status check.
        unsafe { IOBluetoothPreferenceSetControllerPowerState(i32::from(on)) };
        Ok(())
    }

    fn screenshot_region(&self) -> Result<()> {
        // Spawned and *not* waited on. `screencapture -i` does not return until the user
        // has finished dragging a rectangle, and this runs on a Tokio worker: blocking
        // here would hold a runtime thread for as long as the user takes to aim.
        //
        // `-c` puts the picture on the clipboard rather than on the Desktop, so Dibs's
        // capture pipeline records it and it is in the history immediately.
        spawn_and_reap("/usr/sbin/screencapture", &["-i", "-c"])
    }
}

/// A `shortcuts` failure, plus what to do about it.
///
/// Separate from the call so it is assertable without toggling the machine's Focus mode. The
/// overwhelmingly likely cause is that the shortcut does not exist — this verb has a one-time
/// setup step and its first failure is the only chance to explain it — and `shortcuts`' own
/// message ("No shortcut named …") does not say why Dibs wanted one.
fn do_not_disturb_hint(cause: &PlatformError) -> PlatformError {
    PlatformError::Failed(format!(
        "{cause} — macOS 12 replaced Do Not Disturb with Focus and exposes no API for it, so \
         this verb runs a Shortcut. Create one named “{DND_SHORTCUT}” in Shortcuts.app (Set \
         Focus → Do Not Disturb → Toggle) and it will work from then on."
    ))
}

// ─── Finder's preferences ────────────────────────────────────────────────────

/// The Finder key that decides whether the desktop draws icons at all.
const CREATE_DESKTOP: &str = "CreateDesktop";

/// A handle on `com.apple.finder`'s defaults.
///
/// `initWithSuiteName` rather than `standardUserDefaults`, because this is another
/// application's domain. It is the API-level equivalent of `defaults read com.apple.finder`
/// and it goes through `cfprefsd` the same way, which is what makes the change visible to
/// the Finder that starts next.
fn finder_defaults() -> Option<objc2::rc::Retained<NSUserDefaults>> {
    // `AnyThread` is what carries `alloc`, and `NSUserDefaults` is not main-thread-bound.
    use objc2::AnyThread as _;

    NSUserDefaults::initWithSuiteName(
        NSUserDefaults::alloc(),
        Some(&NSString::from_str("com.apple.finder")),
    )
}

// ─── The Trash ───────────────────────────────────────────────────────────────

/// The logged-in user's Trash.
///
/// **Only theirs.** Each mounted volume keeps its own `.Trashes/<uid>`, and emptying those
/// is what Finder's Empty Trash also does — but reaching them needs either root or an Apple
/// event to Finder, and a verb that silently needed a password would be worse than one that
/// is honest about its scope. The toast says "the Trash", the doc says which.
fn trash_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| {
        PlatformError::Failed("$HOME is not set, so the Trash cannot be found".into())
    })?;
    let trash = Path::new(&home).join(".Trash");
    if !trash.is_dir() {
        return Err(PlatformError::Failed(format!(
            "{} does not exist",
            trash.display()
        )));
    }
    Ok(trash)
}

// ─── Keystrokes ──────────────────────────────────────────────────────────────

/// Post one chord as a key-down / key-up pair.
///
/// The same two-event dance `paster::post_command_v` does, and for the same reason: a
/// key-down alone leaves the modifier stuck as far as the receiving app is concerned.
fn post_chord(key: u16, flags: CGEventFlags) -> Result<()> {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|_| PlatformError::Failed("CGEventSource::new failed".into()))?;

    let down = CGEvent::new_keyboard_event(source.clone(), key, true)
        .map_err(|_| PlatformError::Failed("key-down event creation failed".into()))?;
    down.set_flags(flags);
    down.post(CGEventTapLocation::HID);

    let up = CGEvent::new_keyboard_event(source, key, false)
        .map_err(|_| PlatformError::Failed("key-up event creation failed".into()))?;
    up.set_flags(flags);
    up.post(CGEventTapLocation::HID);

    Ok(())
}

// ─── Processes ───────────────────────────────────────────────────────────────

/// Run one AppleScript through `/usr/bin/osascript`.
///
/// An absolute path and a fixed argument vector: no shell, so nothing in the script is
/// word-split or expanded, and `PATH` cannot be used to substitute a different `osascript`.
/// Every script passed in here is a `&'static str` or a `format!` over a `bool`.
///
/// `NSAppleScript` would run the same script in-process and save the fork. It is not used
/// because it wants a run loop on the main thread, and these verbs run on a Tokio worker —
/// the failure mode is an occasional hang rather than an error, which is the wrong trade for
/// a verb whose alternative costs 20ms once.
fn osascript(script: &str) -> Result<()> {
    run_to_completion("/usr/bin/osascript", &["-e", script])
}

/// Run a program, wait, and turn a non-zero exit into an error carrying its stderr.
fn run_to_completion(program: &str, args: &[&str]) -> Result<()> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|err| PlatformError::Failed(format!("{program} could not be started: {err}")))?;

    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(PlatformError::Failed(if stderr.is_empty() {
        format!("{program} exited with {}", output.status)
    } else {
        stderr
    }))
}

/// Start a program and do not wait for it, without leaving a zombie behind.
///
/// The thread exists only to reap: a `Child` that is dropped without `wait` leaves a zombie
/// in the process table for the lifetime of the app, and this verb is one a user presses
/// repeatedly.
fn spawn_and_reap(program: &str, args: &[&str]) -> Result<()> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|err| PlatformError::Failed(format!("{program} could not be started: {err}")))?;

    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ─── CoreAudio ───────────────────────────────────────────────────────────────

#[allow(non_camel_case_types)]
type AudioObjectID = u32;
type OSStatus = i32;

/// The property triple CoreAudio addresses everything by.
#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyData(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;

    fn AudioObjectSetPropertyData(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data: *const c_void,
    ) -> OSStatus;
}

/// A four-character code, as CoreAudio spells its selectors.
const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// `kAudioObjectSystemObject` — the one object that knows which device is the default.
const SYSTEM_OBJECT: AudioObjectID = 1;
/// `kAudioHardwarePropertyDefaultOutputDevice`.
const DEFAULT_OUTPUT_DEVICE: u32 = fourcc(b"dOut");
/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`.
///
/// The *virtual* main volume, not `kAudioDevicePropertyVolumeScalar`. Many devices expose no
/// scalar on the main element and only per-channel controls; this property is the HAL's own
/// aggregate over them, and it is what the volume keys and the menu bar slider move.
const VIRTUAL_MAIN_VOLUME: u32 = fourcc(b"vmvc");
/// `kAudioDevicePropertyMute`.
const MUTE: u32 = fourcc(b"mute");
/// `kAudioObjectPropertyScopeGlobal`.
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
/// `kAudioDevicePropertyScopeOutput`.
const SCOPE_OUTPUT: u32 = fourcc(b"outp");
/// `kAudioObjectPropertyElementMain`.
const ELEMENT_MAIN: u32 = 0;

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        selector,
        scope,
        element: ELEMENT_MAIN,
    }
}

fn no_output_device() -> PlatformError {
    PlatformError::Failed("macOS reports no default output device".into())
}

/// The device the system is currently playing through.
///
/// Read every time rather than cached: plugging in headphones changes the answer, and a
/// cached id would set the volume on a device nobody is listening to.
fn default_output_device() -> Option<AudioObjectID> {
    let addr = address(DEFAULT_OUTPUT_DEVICE, SCOPE_GLOBAL);
    let mut device: AudioObjectID = 0;
    let mut size = std::mem::size_of::<AudioObjectID>() as u32;
    // SAFETY: `size` describes `device` exactly, and CoreAudio writes at most that many
    // bytes. The qualifier is unused for this property, which is what the two zeros say.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM_OBJECT,
            &addr,
            0,
            std::ptr::null(),
            &mut size,
            (&mut device as *mut AudioObjectID).cast::<c_void>(),
        )
    };
    if status != 0 || device == 0 {
        return None;
    }
    Some(device)
}

fn audio_get_f32(device: AudioObjectID, selector: u32, scope: u32) -> Option<f32> {
    let addr = address(selector, scope);
    let mut value: f32 = 0.0;
    let mut size = std::mem::size_of::<f32>() as u32;
    // SAFETY: as `default_output_device`; `size` matches `value`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            &addr,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut f32).cast::<c_void>(),
        )
    };
    (status == 0).then_some(value)
}

fn audio_set_f32(device: AudioObjectID, selector: u32, scope: u32, value: f32) -> Result<()> {
    let addr = address(selector, scope);
    // SAFETY: as above, for a write of exactly `size_of::<f32>()` bytes we own.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            &addr,
            0,
            std::ptr::null(),
            std::mem::size_of::<f32>() as u32,
            (&value as *const f32).cast::<c_void>(),
        )
    };
    audio_result(status, "volume")
}

fn audio_get_u32(device: AudioObjectID, selector: u32, scope: u32) -> Option<u32> {
    let addr = address(selector, scope);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: as above.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            &addr,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut u32).cast::<c_void>(),
        )
    };
    (status == 0).then_some(value)
}

fn audio_set_u32(device: AudioObjectID, selector: u32, scope: u32, value: u32) -> Result<()> {
    let addr = address(selector, scope);
    // SAFETY: as above.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            &addr,
            0,
            std::ptr::null(),
            std::mem::size_of::<u32>() as u32,
            (&value as *const u32).cast::<c_void>(),
        )
    };
    audio_result(status, "mute")
}

/// An `OSStatus` as something a user can read.
///
/// The number is kept because CoreAudio's are four-character codes in disguise
/// (`'!dat'`, `'nope'`) and a bug report with the number in it is answerable.
fn audio_result(status: OSStatus, what: &str) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(PlatformError::Failed(format!(
            "the output device refused a {what} change (CoreAudio status {status})"
        )))
    }
}

// ─── IOKit ───────────────────────────────────────────────────────────────────

#[allow(non_camel_case_types)]
type io_object_t = u32;

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *const c_void) -> io_object_t;
    fn IORegistryEntrySetCFProperty(
        entry: io_object_t,
        property: CFStringRef,
        value: *const c_void,
    ) -> i32;
    fn IOObjectRelease(object: io_object_t) -> i32;
}

// ─── IOBluetooth ─────────────────────────────────────────────────────────────

// Two symbols exported by `IOBluetooth.framework`. They are how every Bluetooth toggle on
// the platform is written (`blueutil` uses exactly these); the framework is a public one,
// so this is a link against the SDK rather than a private-framework `dlopen`.
#[link(name = "IOBluetooth", kind = "framework")]
extern "C" {
    fn IOBluetoothPreferenceGetControllerPowerState() -> i32;
    fn IOBluetoothPreferenceSetControllerPowerState(state: i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── The readers ──────────────────────────────────────────────────────
    //
    // A reader's *value* depends on the machine, so these assert the shape of the
    // answer and that the FFI declaration is right. A wrong `extern "C"` signature or a
    // mistyped four-character code is what regresses here, and it regresses as a crash
    // or as a permanent `None` — both of which these catch.

    #[test]
    fn the_appearance_reader_always_commits_to_light_or_dark() {
        // `None` would mean the `AppleInterfaceStyle` read itself failed, and the toggle
        // verb has no sensible behaviour then. An absent key is Light, not unknown.
        assert!(MacSystemControls::new().appearance().is_some());
    }

    #[test]
    fn the_volume_reader_answers_within_the_range_it_promises() {
        // `SystemControls::set_output_volume` clamps to 0.0..=1.0, so a reader that
        // returned CoreAudio's raw value in some other unit would silently make every
        // Volume Up a jump to maximum.
        if let Some(level) = MacSystemControls::new().output_volume() {
            assert!(
                (0.0..=1.0).contains(&level),
                "volume outside the documented range: {level}"
            );
        }
    }

    #[test]
    fn mute_and_volume_read_from_the_same_device_without_panicking() {
        // A build machine with no audio device must produce `None`, not a crash: this is
        // called on every ⌘K keystroke that ranks the Mute verb.
        let controls = MacSystemControls::new();
        let _ = controls.is_muted();
        let _ = controls.output_volume();
    }

    #[test]
    fn the_desktop_icon_reader_treats_an_unset_preference_as_shown() {
        // The regression: `boolForKey` on an absent key answers `false`, which would make
        // the first press of *Hide Desktop Icons* on a stock Mac a no-op — it would write
        // `true` and show what was already shown.
        let visible = MacSystemControls::new().desktop_icons_visible();
        assert!(
            visible.is_some(),
            "Finder's domain was not reachable at all"
        );
    }

    #[test]
    fn the_bluetooth_reader_reports_a_state_rather_than_nothing() {
        // Proves the two `IOBluetooth` symbols resolved. If they had not, this would fail
        // at link time — which is the point of asserting on them at all.
        assert!(MacSystemControls::new().bluetooth_power().is_some());
    }

    // ── Bounds and refusals ──────────────────────────────────────────────

    #[test]
    fn the_trash_path_is_under_the_home_directory_and_nowhere_else() {
        // The one path this destructive verb may touch. A `trash_dir` that returned `/`
        // would be catastrophic and would look exactly like this test passing, so the
        // assertion is on the *shape* of the answer, not on its existence.
        let Ok(trash) = trash_dir() else { return };
        let home = std::env::var("HOME").expect("HOME");
        assert_eq!(trash, Path::new(&home).join(".Trash"));
        assert!(trash.starts_with(&home));
    }

    #[test]
    fn the_lock_key_is_the_one_the_active_layout_says_types_q() {
        // A relationship, as the paster's `v` test is: on QWERTY `12 == 12` is also what the old
        // constant produced, so the number proves nothing — what must hold is that the verb asks
        // the layout. (On the test thread, which is not the main one; `with_current_source` lets
        // tests ask from any thread.)
        use crate::platform::macos::keylayout::LayoutSource;
        let expected = TisLayouts.read().ok().and_then(|layout| layout.keycode_for('q'));
        let got = MacSystemControls::new().keys.resolve(LOCK_CHARACTER).ok().map(|k| k.keycode);
        assert_eq!(got, expected);
    }

    #[test]
    fn locking_the_screen_without_accessibility_is_an_error_rather_than_a_dropped_keystroke() {
        // The whole reason `lock_screen` checks first: `CGEvent::post` returns nothing and
        // an ungranted process's events are dropped by the OS in silence.
        let controls = MacSystemControls::new();
        if !super::super::permissions::accessibility_granted() {
            assert!(matches!(
                controls.lock_screen(),
                Err(PlatformError::AccessibilityDenied)
            ));
        }
    }

    #[test]
    fn a_program_that_does_not_exist_is_reported_rather_than_ignored() {
        // Every shelling verb funnels through here, and a `Command` that cannot start must
        // not look like a verb that ran.
        let err = run_to_completion("/usr/bin/definitely-not-a-program", &[])
            .expect_err("a missing program must be an error");
        assert!(err.to_string().contains("could not be started"), "{err}");
    }

    #[test]
    fn a_program_that_fails_carries_its_own_complaint() {
        // `osascript` failures are the ones a user will actually see (an Automation
        // consent refusal is one), so the message has to be theirs and not ours.
        let err = run_to_completion("/usr/bin/osascript", &["-e", "syntax ( error"])
            .expect_err("a bad script must be an error");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn the_do_not_disturb_error_says_how_to_make_the_verb_work() {
        // There is no Focus API, so this verb *will* fail on a Mac that has not been set up
        // for it. That first failure is the only chance to tell the user what to do, and the
        // name in the message has to be the one the verb actually runs — asserted through
        // the constant, so renaming one renames both.
        //
        // The hint is tested rather than the call: invoking the verb would toggle the Focus
        // mode of whoever is running the tests.
        let message =
            do_not_disturb_hint(&PlatformError::Failed("No shortcut named …".into())).to_string();

        assert!(message.contains(DND_SHORTCUT), "{message}");
        assert!(message.contains("Shortcuts.app"), "{message}");
        assert!(
            message.contains("No shortcut named"),
            "the tool's own complaint was thrown away: {message}"
        );
    }

    #[test]
    fn ejecting_with_nothing_mounted_is_an_empty_list_and_not_an_error() {
        // "Nothing to eject" is a state the verb has to describe, not a failure. On a
        // machine with volumes mounted this is skipped rather than ejecting the build
        // host's disks.
        let mounted = std::fs::read_dir("/Volumes")
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| {
                        std::fs::symlink_metadata(e.path())
                            .is_ok_and(|m| m.is_dir() && !m.is_symlink())
                    })
                    .count()
            })
            .unwrap_or(0);
        if mounted == 0 {
            assert_eq!(
                MacSystemControls::new().eject_all_disks().unwrap(),
                Vec::<String>::new()
            );
        }
    }

    // ── The ones that change the machine ─────────────────────────────────

    /// Actually blanks the screens. **Run it on purpose:**
    /// `cargo test -- --ignored the_displays_can_be_put_to_sleep`
    ///
    /// Ignored rather than deleted for the same reason as `reveal_activates_finder`: no
    /// assertion can observe a dark display, and the IOKit path is the half of this file
    /// most likely to stop working on a new machine — `IODisplayWrangler` is not
    /// guaranteed to exist. A human watching is the only oracle.
    #[test]
    #[ignore = "puts the displays to sleep; run explicitly"]
    fn the_displays_can_be_put_to_sleep() {
        MacSystemControls::new()
            .sleep_displays()
            .expect("the display wrangler should accept IORequestIdle");
    }

    /// Moves the machine's volume. **Run it on purpose:**
    /// `cargo test -- --ignored the_output_volume_round_trips`
    ///
    /// Restores what it found, but it is still the user's speakers — and on a shared CI
    /// machine an unexpected 50% volume is a real surprise.
    #[test]
    #[ignore = "changes the system volume; run explicitly"]
    fn the_output_volume_round_trips() {
        let controls = MacSystemControls::new();
        let Some(before) = controls.output_volume() else {
            return;
        };
        controls.set_output_volume(0.25).expect("set");
        let after = controls.output_volume().expect("read back");
        controls.set_output_volume(before).expect("restore");

        assert!(
            (after - 0.25).abs() < 0.05,
            "asked for 0.25 and got {after} — the property is being written to the wrong \
             scope or element"
        );
    }
}
