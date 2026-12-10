// On-device translation for ⌘⇧T: Apple's Translation framework, with languages the user has
// already downloaded, and the NaturalLanguage recogniser to tell what language a text is in.
//
// `platform/macos/native/translate.rs` is the only caller; `translate/mod.rs` decides when this
// is used. The rules in `Probe.swift` hold: Translation is linked weakly (it does not exist before
// macOS 15), `TranslationSession(installedSource:target:)` is macOS 26's and behind
// `if #available(macOS 26.0, *)`, nothing here is newer than 26, and the caller owns every buffer.
//
// The framework is async; the C boundary is not. Each call runs the async work on a detached task
// and waits for it on a semaphore, with a deadline, on the caller's thread — Rust's blocking pool
// or a thread of its own, never the main thread.

import Foundation
import NaturalLanguage

#if canImport(Translation)
import Translation
#endif

/// A result handed from a task to the thread waiting for it.
private final class Box<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T?

    func set(_ new: T) {
        lock.lock()
        value = new
        lock.unlock()
    }

    func get() -> T? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

private func string(_ pointer: UnsafePointer<UInt8>?, _ length: Int) -> String? {
    guard let pointer, length >= 0 else { return nil }
    return String(decoding: UnsafeBufferPointer(start: pointer, count: length), as: UTF8.self)
}

private func write(_ bytes: [UInt8], to buffer: UnsafeMutablePointer<UInt8>?, capacity: Int) -> Int {
    if let buffer, capacity >= bytes.count {
        bytes.withUnsafeBufferPointer { source in
            if let base = source.baseAddress { buffer.update(from: base, count: bytes.count) }
        }
    }
    return bytes.count
}

/// The language of a text as a BCP-47 code (`fr`, `zh-Hans`), written into `buffer`; its length,
/// or 0 when it cannot be told. NaturalLanguage, which every macOS that Dibs runs on has.
@_cdecl("dibs_translate_detect")
public func dibsTranslateDetect(
    _ text: UnsafePointer<UInt8>?,
    _ length: Int,
    _ buffer: UnsafeMutablePointer<UInt8>?,
    _ capacity: Int
) -> Int {
    guard let text = string(text, length), !text.isEmpty else { return 0 }
    let recognizer = NLLanguageRecognizer()
    // The first few thousand characters say as much as the whole, and cost far less.
    recognizer.processString(String(text.prefix(4_000)))
    guard let language = recognizer.dominantLanguage, language != .undetermined else { return 0 }
    return write(Array(language.rawValue.utf8), to: buffer, capacity: capacity)
}

/// Whether `source` can be translated into `target` here: 0 both downloaded, 1 supported but not
/// downloaded, 2 not a pair this Mac translates, 3 before macOS 26, 4 no Translation framework,
/// 5 no answer within the deadline. The framework finishes on the main queue, so this must never
/// be called from the main thread — it would wait for itself.
@_cdecl("dibs_translate_pair")
public func dibsTranslatePair(
    _ source: UnsafePointer<UInt8>?,
    _ sourceLength: Int,
    _ target: UnsafePointer<UInt8>?,
    _ targetLength: Int
) -> Int32 {
    #if canImport(Translation)
    if #available(macOS 26.0, *) {
        guard let source = string(source, sourceLength), let target = string(target, targetLength) else { return 2 }
        let from = Locale.Language(identifier: source)
        let into = Locale.Language(identifier: target)
        let answer = Box<LanguageAvailability.Status>()
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            answer.set(await LanguageAvailability().status(from: from, to: into))
            done.signal()
        }
        if done.wait(timeout: .now() + 10) == .timedOut { return 5 }
        switch answer.get() {
        case .installed: return 0
        case .supported: return 1
        case .unsupported: return 2
        case .none: return 2
        @unknown default: return 2
        }
    }
    return 3
    #else
    return 4
    #endif
}

/// Translate, from a JSON request — `{"text","source","target","timeoutSeconds"}` — writing
/// `{"text":…}` or `{"error":…,"kind":…}` into `buffer`. Returns the length; when `capacity` is too
/// small nothing is written, and the caller asks again with room for that length.
@_cdecl("dibs_translate_run")
public func dibsTranslateRun(
    _ request: UnsafePointer<UInt8>?,
    _ length: Int,
    _ buffer: UnsafeMutablePointer<UInt8>?,
    _ capacity: Int
) -> Int {
    func answer(_ object: [String: Any]) -> Int {
        let data = (try? JSONSerialization.data(withJSONObject: object, options: [])) ?? Data()
        return write([UInt8](data), to: buffer, capacity: capacity)
    }
    guard
        let request,
        let fields = (try? JSONSerialization.jsonObject(with: Data(bytes: request, count: max(length, 0)))) as? [String: Any],
        let text = fields["text"] as? String,
        let source = fields["source"] as? String,
        let target = fields["target"] as? String
    else { return answer(["error": "the request did not parse", "kind": "other"]) }
    let timeout = (fields["timeoutSeconds"] as? NSNumber)?.doubleValue ?? 30

    #if canImport(Translation)
    if #available(macOS 26.0, *) {
        let from = Locale.Language(identifier: source)
        let into = Locale.Language(identifier: target)
        let result = Box<Result<String, Error>>()
        let done = DispatchSemaphore(value: 0)
        let session = TranslationSession(installedSource: from, target: into)
        Task.detached {
            do {
                let response = try await session.translate(text)
                result.set(.success(response.targetText))
            } catch {
                result.set(.failure(error))
            }
            done.signal()
        }
        if done.wait(timeout: .now() + timeout) == .timedOut {
            session.cancel()
            return answer(["error": "Translation took longer than \(Int(timeout)) seconds.", "kind": "timeout"])
        }
        switch result.get() {
        case .success(let translated): return answer(["text": translated])
        case .failure(let error):
            let kind: String
            if TranslationError.notInstalled ~= error {
                kind = "notInstalled"
            } else if TranslationError.unsupportedLanguagePairing ~= error
                || TranslationError.unsupportedSourceLanguage ~= error
                || TranslationError.unsupportedTargetLanguage ~= error {
                kind = "unsupported"
            } else if TranslationError.nothingToTranslate ~= error {
                kind = "empty"
            } else {
                kind = "other"
            }
            return answer(["error": error.localizedDescription, "kind": kind])
        case .none: return answer(["error": "Translation did not answer.", "kind": "other"])
        }
    }
    return answer(["error": "On-device translation needs macOS 26.", "kind": "osTooOld"])
    #else
    return answer(["error": "This build of Dibs has no on-device translation.", "kind": "notBuilt"])
    #endif
}
