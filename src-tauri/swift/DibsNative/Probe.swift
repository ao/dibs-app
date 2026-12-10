// The Swift bridge's first symbol: whether Apple's on-device model can answer on this Mac.
//
// Why Swift at all: FoundationModels (and Translation, next) has no Objective-C face, so
// `objc2` cannot reach it the way `platform/macos/` reaches AppKit. `build.rs` compiles this
// directory with `xcrun swiftc` into a static library per architecture, and
// `platform/macos/native/` is the only Rust that calls into it (`tests/architecture.rs`).
//
// Three rules hold for everything in this directory:
//
// 1. Every Apple API newer than macOS 13 is behind `if #available`, so the symbols are
//    weak-imported, and `build.rs` links the framework with `-weak_framework`: Dibs still
//    launches on macOS 13–25, where FoundationModels.framework does not exist.
// 2. Only the on-device model. Apple's off-device server model is never named here — nothing
//    copied leaves the Mac unless the user picks a cloud provider and gives it a key, and the
//    architecture test refuses that framework's name in these sources.
// 3. The C boundary carries bytes the caller owns: the caller passes a buffer and its length,
//    and gets back how long the answer is. Nothing allocated here crosses it, so there is no
//    second allocator for Rust to free into.

#if canImport(FoundationModels)
import FoundationModels
#endif

/// The availability as one line of JSON: `{"available":true}`, or `{"available":false,
/// "reason":"…"}` with Apple's reason — `deviceNotEligible`, `appleIntelligenceNotEnabled`,
/// `modelNotReady` — or `osTooOld` before macOS 26, `notBuilt` when the SDK had no
/// FoundationModels to compile against, and `unknown` for a reason newer than this file.
private func availabilityJSON() -> String {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        switch SystemLanguageModel.default.availability {
        case .available:
            return #"{"available":true}"#
        case .unavailable(let reason):
            let word: String
            switch reason {
            case .deviceNotEligible: word = "deviceNotEligible"
            case .appleIntelligenceNotEnabled: word = "appleIntelligenceNotEnabled"
            case .modelNotReady: word = "modelNotReady"
            @unknown default: word = "unknown"
            }
            return #"{"available":false,"reason":""# + word + #""}"#
        }
    }
    return #"{"available":false,"reason":"osTooOld"}"#
    #else
    return #"{"available":false,"reason":"notBuilt"}"#
    #endif
}

/// Write the availability's JSON into `buffer` (at most `capacity` bytes, no terminator) and
/// return its length — or, when `capacity` is too small, write nothing and return the length
/// that would have fitted, as `snprintf` does.
@_cdecl("dibs_on_device_model_availability")
public func dibsOnDeviceModelAvailability(_ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int) -> Int {
    let bytes = Array(availabilityJSON().utf8)
    if let buffer, capacity >= bytes.count {
        bytes.withUnsafeBufferPointer { source in
            if let base = source.baseAddress {
                buffer.update(from: base, count: bytes.count)
            }
        }
    }
    return bytes.count
}
