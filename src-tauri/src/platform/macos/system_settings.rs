//! The Mac's half of System Settings from the field (`settings_panes/`): the user's language,
//! the facts a pane's predicates name, an administrator's list, opening a pane, a declared
//! type's icon — and the three verbs of `settings_panes::extras`.
//!
//! **Nothing here prompts, spawns or scripts.** Each call and what it costs:
//!
//! | Call | API | Asks for |
//! |---|---|---|
//! | the language a pane is named in | `+[NSBundle preferredLocalizationsFromArray:forPreferences:]` with `NSLocale.preferredLanguages` | nothing |
//! | `powersource.battery` | IOKit power sources (`IOPSCopyPowerSourcesInfo`) | nothing |
//! | `device.trackpad`, `device.mouse` | IOKit registry **properties** of `IOHIDDevice` services — no device is opened, so no Input Monitoring | nothing (measured on macOS 26.7.1, as `ioreg` reads them) |
//! | `user.isguest` | `getpwuid_r` | nothing |
//! | a pane's own preference, `DisabledSystemSettings` | `NSUserDefaults` on the domain the plist names | nothing (cfprefsd, not a container) |
//! | an Apple Account | `NSFileManager.ubiquityIdentityToken` | nothing; measured `nil` for an app without iCloud entitlements, which is read as *unknown* |
//! | open a pane | `-[NSWorkspace openURL:]` with a URL `settings_panes::ids` wrote | nothing (one measured open) |
//! | open a third-party `.prefPane` | `openURLs:withApplicationAtURL:…` with System Settings, its completion handler's error reported | unverified: no third-party pane on the measuring Mac |
//! | a declared type's icon | `UTType` + `-[NSWorkspace iconForContentType:]` | nothing |
//! | Keep Awake | `IOPMAssertionCreateWithName`, `IOPMAssertionRelease` | nothing |
//! | Wi‑Fi on/off | CoreWLAN `-[CWInterface setPower:error:]` | nothing, unless Wi‑Fi's "require administrator" option is on |
//! | Start Screen Saver | `NSWorkspace` opens `ScreenSaverEngine.app` | nothing |
//!
//! **Never read**: System Settings' group container (TCC-protected), System Settings by Apple
//! Events (Automation), or the Wi‑Fi network's name (Location).
//!
//! Every call runs inside its own autorelease pool: they run on the catalogue's thread and on the
//! runtime's long-lived workers, where nothing else would ever drain what AppKit autoreleases.

use std::ffi::{c_char, c_void, CStr};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::autoreleasepool;
use objc2::AnyThread as _;
use block2::RcBlock;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_core_wlan::CWWiFiClient;
use objc2_foundation::{NSArray, NSBundle, NSError, NSFileManager, NSLocale, NSString, NSUserDefaults, NSURL};
use objc2_uniform_type_identifiers::UTType;

use crate::settings_panes::extras::Extras;
use crate::settings_panes::facts::Facts;
use crate::settings_panes::host::{OpenTarget, SettingsHost};
use crate::settings_panes::ids::SCHEME;

/// System Settings' bundle id, which opens a `.prefPane` as a document.
const SETTINGS_APP: &str = "com.apple.systempreferences";
const SCREEN_SAVER: &str = "/System/Library/CoreServices/ScreenSaverEngine.app";
const SYSTEM_VERSION: &str = "/System/Library/CoreServices/SystemVersion.plist";
/// How long a third-party pane's open is waited for before it is taken to be under way.
const PREF_PANE_ANSWER: std::time::Duration = std::time::Duration::from_secs(10);

/// The real host.
#[derive(Default)]
pub struct MacSettingsHost;

impl SettingsHost for MacSettingsHost {
    fn localization(&self, available: &[String]) -> Option<String> {
        if available.is_empty() {
            return None;
        }
        autoreleasepool(|_| {
            let offered: Vec<_> = available.iter().map(|a| NSString::from_str(a)).collect();
            let offered = NSArray::from_retained_slice(&offered);
            // The user's languages, passed in, rather than `nil`: with `nil` a bundle is matched to
            // *Dibs's* own localization (English only) — the "mixed localizations" rule — and a
            // German user's panes would be named in English.
            let preferred = NSLocale::preferredLanguages();
            let chosen = NSBundle::preferredLocalizationsFromArray_forPreferences(&offered, Some(&preferred));
            chosen.firstObject().map(|s| s.to_string())
        })
    }

    fn languages(&self) -> Vec<String> {
        autoreleasepool(|_| NSLocale::preferredLanguages().iter().map(|s| s.to_string()).collect())
    }

    fn facts(&self) -> Facts {
        let (trackpad, mouse) = pointing_devices();
        Facts { battery: has_internal_battery(), trackpad, mouse, cddvd: None, guest: is_guest() }
    }

    fn preference(&self, domain: &str, key: &str) -> Option<bool> {
        autoreleasepool(|_| {
            let defaults = suite(domain)?;
            let key = NSString::from_str(key);
            // Unset is NO — what an `== YES` predicate reads it as.
            Some(defaults.objectForKey(&key).is_some() && defaults.boolForKey(&key))
        })
    }

    fn disabled(&self) -> Vec<String> {
        autoreleasepool(|_| {
            let Some(defaults) = suite(SETTINGS_APP) else { return Vec::new() };
            let mut out = Vec::new();
            for key in ["DisabledSystemSettings", "DisabledPreferencePanes"] {
                if let Some(ids) = defaults.stringArrayForKey(&NSString::from_str(key)) {
                    out.extend(ids.iter().map(|s| s.to_string()).take(512));
                }
            }
            out
        })
    }

    fn signed_in(&self) -> Option<bool> {
        // A token is a yes. No token is not a no: an app without iCloud entitlements is answered
        // `nil` whoever is signed in (measured), so it is "cannot tell".
        autoreleasepool(|_| NSFileManager::defaultManager().ubiquityIdentityToken().map(|_| true))
    }

    fn open(&self, target: &OpenTarget) -> Result<(), String> {
        autoreleasepool(|_| open_in_pool(target))
    }

    fn type_icon_png(&self, uti: &str, edge: u32) -> Option<Vec<u8>> {
        autoreleasepool(|_| {
            let kind = UTType::typeWithIdentifier(&NSString::from_str(uti))?;
            let icon = NSWorkspace::sharedWorkspace().iconForContentType(&kind);
            super::bundles::image_png(&icon, edge)
        })
    }

    fn os_build(&self) -> Option<String> {
        let bytes = crate::settings_panes::read::bounded(std::path::Path::new(SYSTEM_VERSION), 64 * 1024)?;
        let value = crate::settings_panes::read::plist_bounded(&bytes, 10_000)?;
        value.as_dictionary()?.get("ProductBuildVersion")?.as_string().map(str::to_owned)
    }
}

fn open_in_pool(target: &OpenTarget) -> Result<(), String> {
    let workspace = NSWorkspace::sharedWorkspace();
    match target {
        OpenTarget::Url(url) => {
            // Checked again here, at the last step, whatever built it.
            if !url.starts_with(SCHEME) {
                return Err("that is not a System Settings pane".into());
            }
            let parsed = NSURL::URLWithString(&NSString::from_str(url)).ok_or("that pane's link is not a valid URL")?;
            if workspace.openURL(&parsed) {
                Ok(())
            } else {
                Err("System Settings would not open that pane.".into())
            }
        }
        OpenTarget::PrefPane(path) => {
            if path.extension().is_none_or(|e| e != "prefPane") || !path.is_dir() {
                return Err("That pane isn't on this Mac any more.".into());
            }
            let app = workspace
                .URLForApplicationWithBundleIdentifier(&NSString::from_str(SETTINGS_APP))
                .ok_or("System Settings is not on this Mac")?;
            let file = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let files = NSArray::from_retained_slice(&[file]);
            // The open's own answer, so a pane System Settings refuses is said where the user is
            // looking rather than dropped (re-check #16): the handler runs on a queue of AppKit's,
            // and is waited for here a while — a launch that is slow but working is not an error.
            let (said, heard) = std::sync::mpsc::channel::<Option<String>>();
            let handler = RcBlock::new(move |_app: *mut NSRunningApplication, error: *mut NSError| {
                // SAFETY: AppKit hands a valid NSError or null, alive for the handler's call.
                let refusal = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
                let _ = said.send(refusal);
            });
            workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
                &files,
                &app,
                &NSWorkspaceOpenConfiguration::configuration(),
                Some(&handler),
            );
            match heard.recv_timeout(PREF_PANE_ANSWER) {
                Ok(Some(refusal)) => Err(format!("System Settings would not open that pane: {refusal}")),
                Ok(None) | Err(_) => Ok(()),
            }
        }
    }
}

fn suite(domain: &str) -> Option<objc2::rc::Retained<NSUserDefaults>> {
    NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&NSString::from_str(domain)))
}

/// The real verbs' native half.
#[derive(Default)]
pub struct MacExtras;

impl Extras for MacExtras {
    fn wifi_power(&self) -> Option<bool> {
        // SAFETY: CoreWLAN's shared client and its default interface take no arguments; a Mac
        // without Wi‑Fi answers `None`.
        autoreleasepool(|_| unsafe { CWWiFiClient::sharedWiFiClient().interface().map(|i| i.powerOn()) })
    }

    fn set_wifi_power(&self, on: bool) -> Result<(), String> {
        // SAFETY: as above; `setPower:error:` takes a BOOL and reports through its NSError.
        autoreleasepool(|_| unsafe {
            let interface = CWWiFiClient::sharedWiFiClient().interface().ok_or("this Mac has no Wi‑Fi interface")?;
            interface.setPower_error(on).map_err(|e| e.localizedDescription().to_string())
        })
    }

    fn hold_awake(&self) -> Result<u32, String> {
        let kind = CFString::from_static_string("PreventUserIdleDisplaySleep");
        let name = CFString::from_static_string("Dibs: Keep Awake");
        let mut id: u32 = 0;
        // SAFETY: two valid CFStrings, the documented level (`kIOPMAssertionLevelOn`), and an
        // out-pointer to a live u32.
        let status = unsafe { IOPMAssertionCreateWithName(kind.as_concrete_TypeRef(), ASSERTION_LEVEL_ON, name.as_concrete_TypeRef(), &mut id) };
        if status == 0 && id != 0 {
            Ok(id)
        } else {
            Err(format!("IOKit error {status:#x}"))
        }
    }

    fn release_awake(&self, assertion: u32) -> Result<(), String> {
        // SAFETY: an id this process created; a stale one is answered with an error, not UB.
        let status = unsafe { IOPMAssertionRelease(assertion) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("IOKit error {status:#x}"))
        }
    }

    fn start_screen_saver(&self) -> Result<(), String> {
        if !std::path::Path::new(SCREEN_SAVER).is_dir() {
            return Err("this Mac has no screen saver engine".into());
        }
        autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(SCREEN_SAVER));
            if NSWorkspace::sharedWorkspace().openURL(&url) {
                Ok(())
            } else {
                Err("macOS would not start the screen saver".into())
            }
        })
    }
}

// ─── IOKit ───────────────────────────────────────────────────────────────────

#[allow(non_camel_case_types)]
type io_object_t = u32;
const ASSERTION_LEVEL_ON: u32 = 255;

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingServices(main_port: u32, matching: *const c_void, existing: *mut io_object_t) -> i32;
    fn IOIteratorNext(iterator: io_object_t) -> io_object_t;
    fn IORegistryEntryCreateCFProperty(entry: io_object_t, key: CFStringRef, allocator: *const c_void, options: u32) -> CFTypeRef;
    fn IOObjectRelease(object: io_object_t) -> i32;
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
    fn IOPSGetPowerSourceDescription(blob: CFTypeRef, source: CFTypeRef) -> CFDictionaryRef;
    fn IOPMAssertionCreateWithName(kind: CFStringRef, level: u32, name: CFStringRef, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

/// Whether one of the power sources is an internal battery.
fn has_internal_battery() -> Option<bool> {
    // SAFETY: both copies are released by their wrappers; the description is borrowed from the
    // blob (the Get rule), which outlives the loop.
    unsafe {
        let blob = IOPSCopyPowerSourcesInfo();
        if blob.is_null() {
            return None;
        }
        let blob = CFType::wrap_under_create_rule(blob);
        let list = IOPSCopyPowerSourcesList(blob.as_CFTypeRef());
        if list.is_null() {
            return None;
        }
        let list: CFArray<CFType> = CFArray::wrap_under_create_rule(list);
        let kind = CFString::from_static_string("Type");
        for source in list.iter() {
            let description = IOPSGetPowerSourceDescription(blob.as_CFTypeRef(), source.as_CFTypeRef());
            if description.is_null() {
                continue;
            }
            let description: CFDictionary<CFString, CFType> = CFDictionary::wrap_under_get_rule(description);
            if description.find(&kind).and_then(|v| v.downcast::<CFString>()).is_some_and(|t| t == "InternalBattery") {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// `(trackpad, mouse)` from the HID devices' registry properties: a trackpad is a device whose
/// usages include Digitizer › Touch Pad (13, 5); a mouse is one with Generic Desktop › Mouse
/// (1, 2) that is neither built in nor a touch pad. Measured on macOS 26.7.1, a MacBook with a
/// Bluetooth mouse: (true, true) — the built-in trackpad reports (1, 2) too, and is excluded as
/// built in and as a touch pad.
fn pointing_devices() -> (Option<bool>, Option<bool>) {
    let mut trackpad = false;
    let mut mouse = false;
    let read = for_each_service(c"IOHIDDevice", |entry| {
        let usages = usages(entry);
        let touch_pad = usages.contains(&(13, 5));
        trackpad |= touch_pad;
        let built_in = property(entry, "Built-In").and_then(|v| v.downcast::<CFBoolean>()).is_some_and(bool::from);
        mouse |= usages.contains(&(1, 2)) && !touch_pad && !built_in;
    });
    if !read {
        return (None, None);
    }
    (Some(trackpad), Some(mouse))
}

/// A HID device's (usage page, usage) pairs: its primary one and every `DeviceUsagePairs` entry.
fn usages(entry: io_object_t) -> Vec<(i64, i64)> {
    let number = |value: Option<CFType>| value.and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_i64());
    let mut out = Vec::new();
    if let (Some(page), Some(usage)) = (number(property(entry, "PrimaryUsagePage")), number(property(entry, "PrimaryUsage"))) {
        out.push((page, usage));
    }
    let Some(pairs) = property(entry, "DeviceUsagePairs").and_then(|v| v.downcast::<CFArray>()) else { return out };
    // SAFETY: the registry's array, rewrapped with its element type, under the Get rule.
    let pairs: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(pairs.as_concrete_TypeRef()) };
    let (page_key, usage_key) = (CFString::from_static_string("DeviceUsagePage"), CFString::from_static_string("DeviceUsage"));
    for pair in pairs.iter().take(64) {
        let Some(pair) = pair.downcast::<CFDictionary>() else { continue };
        // SAFETY: an untyped CFDictionary from the registry, rewrapped to be read by CFString keys.
        let pair: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(pair.as_concrete_TypeRef()) };
        let page = number(pair.find(&page_key).map(|v| (*v).clone()));
        let usage = number(pair.find(&usage_key).map(|v| (*v).clone()));
        if let (Some(page), Some(usage)) = (page, usage) {
            out.push((page, usage));
        }
    }
    out
}

/// One registry property, copied.
fn property(entry: io_object_t, key: &'static str) -> Option<CFType> {
    let key = CFString::from_static_string(key);
    // SAFETY: a live registry entry and a valid key; the copy is released by its wrapper.
    unsafe {
        let value = IORegistryEntryCreateCFProperty(entry, key.as_concrete_TypeRef(), std::ptr::null(), 0);
        (!value.is_null()).then(|| CFType::wrap_under_create_rule(value))
    }
}

/// Calls `each` with every service of `class`; `false` when the registry could not be asked.
fn for_each_service(class: &CStr, mut each: impl FnMut(io_object_t)) -> bool {
    // SAFETY: `IOServiceGetMatchingServices` consumes the matching dictionary; each object the
    // iterator hands out, and the iterator itself, is released here. At most 4,096 are looked at.
    unsafe {
        let matching = IOServiceMatching(class.as_ptr());
        if matching.is_null() {
            return false;
        }
        let mut iterator: io_object_t = 0;
        if IOServiceGetMatchingServices(0, matching, &mut iterator) != 0 {
            return false;
        }
        for _ in 0..4_096 {
            let entry = IOIteratorNext(iterator);
            if entry == 0 {
                break;
            }
            each(entry);
            IOObjectRelease(entry);
        }
        IOObjectRelease(iterator);
        true
    }
}

/// Whether this is the Guest account.
fn is_guest() -> Option<bool> {
    let mut buffer = vec![0 as c_char; 4096];
    // SAFETY: `passwd` is plain old data; `getpwuid_r` fills it, pointing into `buffer`, which
    // outlives every read of it below.
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(libc::getuid(), &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found) != 0 || found.is_null() || entry.pw_name.is_null() {
            return None;
        }
        Some(CStr::from_ptr(entry.pw_name).to_bytes() == b"Guest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The readers answer, and the FFI declarations are right: a wrong signature regresses as a
    /// crash or a permanent `None`. Values depend on the Mac, so only the shape is asserted —
    /// `tests/settings_panes_this_mac.rs` checks what they mean on the measuring Mac.
    #[test]
    fn every_fact_reader_answers_without_a_prompt() {
        let facts = MacSettingsHost.facts();
        assert!(facts.battery.is_some(), "IOKit's power sources always answer");
        assert!(facts.trackpad.is_some() && facts.mouse.is_some(), "the HID registry always answers");
        assert_eq!(facts.guest, Some(false), "tests do not run as Guest");
        assert!(MacSettingsHost.os_build().is_some_and(|b| !b.is_empty()));
        assert!(!MacSettingsHost.languages().is_empty());
    }

    #[test]
    fn a_url_that_is_not_system_settings_is_refused_at_the_last_step() {
        let err = MacSettingsHost.open(&OpenTarget::Url("https://example.com".into())).unwrap_err();
        assert!(err.contains("not a System Settings pane"));
        let err = MacSettingsHost.open(&OpenTarget::PrefPane("/tmp/not-a-pane.txt".into())).unwrap_err();
        assert!(err.contains("isn't on this Mac"));
    }

    /// The one Keep Awake assertion a test may make: made, released, and refused a second release.
    #[test]
    fn a_keep_awake_assertion_is_made_and_released() {
        let id = MacExtras.hold_awake().expect("IOKit makes an assertion with no privileges");
        MacExtras.release_awake(id).expect("and releases it");
        assert!(MacExtras.release_awake(id).is_err(), "a released assertion is gone");
    }
}
