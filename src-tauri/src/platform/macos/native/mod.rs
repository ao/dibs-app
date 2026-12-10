//! The Swift bridge: the Rust side of `src-tauri/swift/DibsNative/`.
//!
//! FoundationModels (and Translation, next) has no Objective-C face, so `objc2` cannot reach
//! it the way the rest of `platform/macos/` reaches AppKit. `build.rs` compiles the Swift into a
//! static library per architecture with `xcrun swiftc`, links FoundationModels **weakly** — so
//! Dibs still launches on macOS 13–25, where the framework does not exist — and this module is
//! the only Rust that names a symbol from it (`tests/architecture.rs`).
//!
//! Thin on purpose: each function is one call across the C boundary and the parse of what came
//! back. What Dibs *decides* from the answer — Ask on by default where the model is there
//! (`ai::on_device`), when ⌘⇧T translates on the Mac (`translate::route`) — is behind a trait with
//! a fake, like every other native call (AGENTS.md §1.5); this is only the wire:
//!
//! | File | Implements |
//! |---|---|
//! | this one | the availability probe (`Probe.swift`) |
//! | `fm.rs` | `ai::apple::OnDeviceModel` over `FoundationModels.swift`'s start / next / cancel |
//! | `translate.rs` | `translate::Translator` over `Translation.swift` |
//! | `eventkit.rs` | `agenda::store::EventStore` over `EventKit.swift`, and the panel stepping aside for macOS's prompt |

/// EventKit: the calendar and the reminders, for the field's `agenda/`.
pub mod eventkit;
pub mod fm;
pub mod translate;

use serde::Deserialize;

extern "C" {
    /// `Probe.swift`. Writes at most `capacity` bytes of JSON into `buffer`, no terminator, and
    /// returns its length — or, when it would not fit, writes nothing and returns the length
    /// that would have. Swift's `Int` is pointer-sized, which is `isize` here.
    fn dibs_on_device_model_availability(buffer: *mut u8, capacity: isize) -> isize;
}

/// Whether Apple's on-device model can answer on this Mac, in Apple's own terms.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelAvailability {
    pub available: bool,
    /// Why not, when not: `deviceNotEligible`, `appleIntelligenceNotEnabled`, `modelNotReady`,
    /// `osTooOld` (before macOS 26), `notBuilt` (the SDK had no FoundationModels), `unknown`.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Room for any answer `Probe.swift` gives today, with a margin; a longer one is read again
/// at its own length rather than truncated.
const FIRST_TRY: usize = 256;

/// The longest answer believed. The real one is under 64 bytes; a length past this is a broken
/// bridge, and is reported as one rather than allocated.
const LONGEST: usize = 64 * 1024;

/// Ask the Swift side. Cheap — a property read, no model loaded — but a framework call all the
/// same, so the launch makes it off the main thread (`ai::on_device::OnDevice::start`).
///
/// At most two calls: one at [`FIRST_TRY`], and, if the answer was longer, one at its length.
/// An answer that grows between the two, or claims more than [`LONGEST`], is an error.
pub fn on_device_model_availability() -> Result<ModelAvailability, String> {
    let mut buffer = vec![0u8; FIRST_TRY];
    for _ in 0..2 {
        // SAFETY: `buffer` is valid for `buffer.len()` writable bytes for the whole call, and
        // the Swift side writes at most `capacity` of them (its contract above).
        let wanted = unsafe {
            dibs_on_device_model_availability(buffer.as_mut_ptr(), buffer.len() as isize)
        };
        let wanted = usize::try_from(wanted)
            .ok()
            .filter(|&n| n <= LONGEST)
            .ok_or_else(|| format!("the bridge returned an impossible length ({wanted})"))?;
        if wanted <= buffer.len() {
            buffer.truncate(wanted);
            return parse(&buffer);
        }
        buffer.resize(wanted, 0);
    }
    Err("the bridge's answer kept growing".to_string())
}

fn parse(json: &[u8]) -> Result<ModelAvailability, String> {
    serde_json::from_slice(json).map_err(|e| format!("the bridge's answer did not parse: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_answers_with_json_this_side_reads() {
        // Runs the real Swift: on any Mac it links, and its answer parses — `available` with no
        // reason, or a reason when not. A Mac without Apple Intelligence on says why.
        let answer = on_device_model_availability();
        // For whoever runs this with `--nocapture` on a Mac — per architecture, it is the bridge's
        // proof of life. The launch's own line is `ai::on_device`'s.
        println!("on-device model: {answer:?} [{}]", std::env::consts::ARCH);
        let answer = answer.expect("the bridge did not answer");
        if answer.available {
            assert_eq!(answer.reason, None);
        } else {
            assert!(answer.reason.as_deref().is_some_and(|r| !r.is_empty()), "{answer:?}");
        }
    }

    #[test]
    fn every_answer_the_swift_side_can_give_parses() {
        // The shapes `Probe.swift` writes, spelled as it spells them.
        assert_eq!(
            parse(br#"{"available":true}"#),
            Ok(ModelAvailability { available: true, reason: None })
        );
        for reason in ["deviceNotEligible", "appleIntelligenceNotEnabled", "modelNotReady", "osTooOld", "notBuilt", "unknown"] {
            let json = format!(r#"{{"available":false,"reason":"{reason}"}}"#);
            assert_eq!(
                parse(json.as_bytes()),
                Ok(ModelAvailability { available: false, reason: Some(reason.into()) })
            );
        }
        assert!(parse(b"not json").is_err());
    }
}
