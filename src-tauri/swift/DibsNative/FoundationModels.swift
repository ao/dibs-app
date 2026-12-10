// Apple's on-device model, streamed to Rust through a pull API: start, next, cancel.
//
// `platform/macos/native/fm.rs` is the only caller; `ai/apple/mod.rs` is the provider over it. The
// three rules in `Probe.swift` hold here too: every API newer than macOS 13 is behind
// `if #available(macOS 26.0, *)` — `tokenCount(for:)` behind 26.4, the release that added it — and
// nothing here is newer than 26 (no macOS 27 API); only the on-device model is ever named; and
// bytes crossing the C boundary are the caller's.
//
// Why a pull API, and not a callback into Rust: a callback would run Rust on a Swift executor
// thread, re-entering the async runtime from a thread it does not own. Here Rust asks, on a thread
// of its own (the blocking pool), and waits at most as long as it says.
//
// How a snapshot crosses: `streamResponse` yields the whole answer so far each time. Each `next`
// hands over only the edit from the last snapshot handed out — keep `base` bytes, then add
// `text` — so a long answer is not copied across the bridge once per word (`ai/apple/differ.rs`
// applies it, and its `encode` is this file's `edit`, in Rust, for the tests).

import Foundation

#if canImport(FoundationModels)
import FoundationModels
#endif

/// One generation: the latest snapshot, how it ended, and the event waiting to be taken.
final class DibsGeneration: @unchecked Sendable {
    private let condition = NSCondition()
    private var snapshot = ""
    /// The snapshot as Rust last received it.
    private var handedOut = ""
    private var fresh = false
    private var finished = false
    private var failure: (kind: String, detail: String)?
    private var cancelled = false
    private var task: Task<Void, Never>?
    /// An event Rust's buffer was too small for, kept for its next call.
    private var unread: [UInt8]?

    func attach(_ task: Task<Void, Never>) {
        condition.lock()
        self.task = task
        let already = cancelled
        condition.unlock()
        if already { task.cancel() }
    }

    func publish(_ text: String) {
        condition.lock()
        snapshot = text
        fresh = true
        condition.broadcast()
        condition.unlock()
    }

    func finish() {
        condition.lock()
        finished = true
        condition.broadcast()
        condition.unlock()
    }

    func fail(_ kind: String, _ detail: String) {
        condition.lock()
        if failure == nil { failure = (kind, detail) }
        condition.broadcast()
        condition.unlock()
    }

    func cancel() {
        condition.lock()
        cancelled = true
        let running = task
        condition.broadcast()
        condition.unlock()
        running?.cancel()
    }

    /// The next event's JSON, waiting up to `wait` seconds for one. Text before an ending is always
    /// handed over first, so an answer that fails part-way keeps what it said.
    func next(wait: TimeInterval) -> [UInt8] {
        condition.lock()
        defer { condition.unlock() }
        if let kept = unread { return kept }
        let deadline = Date().addingTimeInterval(wait)
        while !fresh && !finished && failure == nil && !cancelled {
            if !condition.wait(until: deadline) { break }
        }
        let event: [String: Any]
        if cancelled {
            event = ["kind": "failed", "failure": "cancelled", "detail": ""]
        } else if fresh {
            let (base, text) = edit(from: handedOut, to: snapshot)
            handedOut = snapshot
            fresh = false
            event = ["kind": "snapshot", "base": base, "text": text]
        } else if let failure {
            event = ["kind": "failed", "failure": failure.kind, "detail": failure.detail]
        } else if finished {
            event = ["kind": "done"]
        } else {
            event = ["kind": "pending"]
        }
        let bytes = json(event)
        unread = bytes
        return bytes
    }

    /// The event `next` returned has reached Rust whole.
    func taken() {
        condition.lock()
        unread = nil
        condition.unlock()
    }
}

/// The edit that turns `previous` into `next`: the length in UTF-8 bytes of their common prefix of
/// Unicode scalars, and the rest of `next`. Scalars, so both sides cut at a character boundary.
func edit(from previous: String, to next: String) -> (Int, String) {
    var base = 0
    for (a, b) in zip(previous.unicodeScalars, next.unicodeScalars) {
        if a != b { break }
        base += UTF8.width(a)
    }
    let rest = String(decoding: next.utf8.dropFirst(base), as: UTF8.self)
    return (base, rest)
}

private func json(_ object: [String: Any]) -> [UInt8] {
    guard let data = try? JSONSerialization.data(withJSONObject: object, options: []) else {
        return Array(#"{"kind":"failed","failure":"other","detail":"the bridge could not encode an event"}"#.utf8)
    }
    return [UInt8](data)
}

/// Every generation under way, by the handle Rust holds.
private final class Generations: @unchecked Sendable {
    private let lock = NSLock()
    private var byHandle: [Int64: DibsGeneration] = [:]
    private var last: Int64 = 0

    func add(_ generation: DibsGeneration) -> Int64 {
        lock.lock()
        defer { lock.unlock() }
        last += 1
        byHandle[last] = generation
        return last
    }

    func get(_ handle: Int64) -> DibsGeneration? {
        lock.lock()
        defer { lock.unlock() }
        return byHandle[handle]
    }

    func remove(_ handle: Int64) -> DibsGeneration? {
        lock.lock()
        defer { lock.unlock() }
        return byHandle.removeValue(forKey: handle)
    }
}

private let generations = Generations()

/// Write `bytes` into the caller's buffer if they fit; the length either way (`snprintf`'s rule).
private func hand(_ bytes: [UInt8], to buffer: UnsafeMutablePointer<UInt8>?, capacity: Int) -> Int {
    if let buffer, capacity >= bytes.count {
        bytes.withUnsafeBufferPointer { source in
            if let base = source.baseAddress { buffer.update(from: base, count: bytes.count) }
        }
    }
    return bytes.count
}

#if canImport(FoundationModels)
@available(macOS 26.0, *)
private func failureWord(_ error: LanguageModelSession.GenerationError) -> String {
    switch error {
    case .exceededContextWindowSize: return "exceededContextWindowSize"
    case .assetsUnavailable: return "assetsUnavailable"
    case .guardrailViolation: return "guardrailViolation"
    case .unsupportedGuide: return "unsupportedGuide"
    case .unsupportedLanguageOrLocale: return "unsupportedLanguageOrLocale"
    case .decodingFailure: return "decodingFailure"
    case .rateLimited: return "rateLimited"
    case .concurrentRequests: return "concurrentRequests"
    case .refusal: return "refusal"
    @unknown default: return "other"
    }
}

@available(macOS 26.0, *)
private func unavailableWord(_ reason: SystemLanguageModel.Availability.UnavailableReason) -> String {
    switch reason {
    case .deviceNotEligible: return "deviceNotEligible"
    case .appleIntelligenceNotEnabled: return "appleIntelligenceNotEnabled"
    case .modelNotReady: return "modelNotReady"
    @unknown default: return "unknown"
    }
}
#endif

/// Start a generation from a JSON request — `{"instructions","prompt","maxResponseTokens",
/// "temperature"}` — and return its handle, or 0 with `{"failure","detail"}` written into `error`.
@_cdecl("dibs_fm_start")
public func dibsFmStart(
    _ request: UnsafePointer<UInt8>?,
    _ length: Int,
    _ error: UnsafeMutablePointer<UInt8>?,
    _ errorCapacity: Int
) -> Int64 {
    func refuse(_ kind: String, _ detail: String) -> Int64 {
        _ = hand(json(["failure": kind, "detail": detail]), to: error, capacity: errorCapacity)
        return 0
    }
    guard let request, length >= 0 else { return refuse("other", "no request") }
    let data = Data(bytes: request, count: length)
    guard
        let fields = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
        let instructions = fields["instructions"] as? String,
        let prompt = fields["prompt"] as? String
    else { return refuse("other", "the request did not parse") }
    let maximum = (fields["maxResponseTokens"] as? NSNumber)?.intValue
    let temperature = (fields["temperature"] as? NSNumber)?.doubleValue
    // `false` is the provider's one retry after `rateLimited`: the SDK says a background app is
    // limited and suggests `respond(to:)`, which answers whole — one snapshot, then the end.
    let streamed = (fields["stream"] as? Bool) ?? true

    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        let model = SystemLanguageModel.default
        if case .unavailable(let reason) = model.availability {
            return refuse("unavailable", unavailableWord(reason))
        }
        let generation = DibsGeneration()
        let handle = generations.add(generation)
        let task = Task.detached {
            let session = LanguageModelSession(model: model, instructions: instructions)
            let options = GenerationOptions(temperature: temperature, maximumResponseTokens: maximum)
            do {
                if streamed {
                    for try await snapshot in session.streamResponse(to: prompt, options: options) {
                        if Task.isCancelled { break }
                        generation.publish(snapshot.content)
                    }
                } else {
                    let response = try await session.respond(to: prompt, options: options)
                    if !Task.isCancelled { generation.publish(response.content) }
                }
                if Task.isCancelled {
                    generation.fail("cancelled", "")
                } else {
                    generation.finish()
                }
            } catch let failure as LanguageModelSession.GenerationError {
                generation.fail(failureWord(failure), failure.localizedDescription)
            } catch is CancellationError {
                generation.fail("cancelled", "")
            } catch {
                generation.fail("other", error.localizedDescription)
            }
        }
        generation.attach(task)
        return handle
    }
    return refuse("unavailable", "osTooOld")
    #else
    return refuse("unavailable", "notBuilt")
    #endif
}

/// The next event of generation `handle` as JSON, waiting up to `waitMillis`. Returns its length;
/// when `capacity` is too small nothing is written and the same event is returned next time.
@_cdecl("dibs_fm_next")
public func dibsFmNext(
    _ handle: Int64,
    _ buffer: UnsafeMutablePointer<UInt8>?,
    _ capacity: Int,
    _ waitMillis: Int64
) -> Int {
    guard let generation = generations.get(handle) else {
        return hand(json(["kind": "failed", "failure": "cancelled", "detail": "no such generation"]), to: buffer, capacity: capacity)
    }
    let bytes = generation.next(wait: TimeInterval(max(waitMillis, 0)) / 1000)
    let length = hand(bytes, to: buffer, capacity: capacity)
    if capacity >= length { generation.taken() }
    return length
}

/// Stop generation `handle` and forget it. Idempotent: an unknown handle is ignored.
@_cdecl("dibs_fm_cancel")
public func dibsFmCancel(_ handle: Int64) {
    generations.remove(handle)?.cancel()
}

/// 1 where `dibs_fm_token_count` can answer — macOS 26.4 and later — else 0. An `#available`
/// check and nothing more: Rust asks it once a question, to decide whether to cap the answer
/// (`Apple::complete` — with no cap, how the framework ends the answer says whether it finished).
@_cdecl("dibs_fm_counts_tokens")
public func dibsFmCountsTokens() -> Int32 {
    #if canImport(FoundationModels)
    if #available(macOS 26.4, *) { return 1 }
    #endif
    return 0
}

/// A count handed from the framework's task back to the caller waiting for it.
private final class CountBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Int64 = -1

    func set(_ count: Int64) {
        lock.lock()
        value = count
        lock.unlock()
    }

    func get() -> Int64 {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

/// How many tokens `text` is to the on-device model — `tokenCount(for:)`, macOS 26.4 and later —
/// or -1 where it cannot be asked: an earlier macOS, the model unavailable, or no answer in five
/// seconds. Rust asks only for an answer its estimate puts at its cap (`Apple::reached_the_cap`),
/// on the blocking pool, so the wait is never on the main thread.
@_cdecl("dibs_fm_token_count")
public func dibsFmTokenCount(_ text: UnsafePointer<UInt8>?, _ length: Int) -> Int64 {
    guard let text, length >= 0 else { return -1 }
    let string = String(decoding: UnsafeBufferPointer(start: text, count: length), as: UTF8.self)
    #if canImport(FoundationModels)
    if #available(macOS 26.4, *) {
        let model = SystemLanguageModel.default
        guard case .available = model.availability else { return -1 }
        let counted = CountBox()
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            if let count = try? await model.tokenCount(for: string) { counted.set(Int64(count)) }
            done.signal()
        }
        if done.wait(timeout: .now() + 5) == .timedOut { return -1 }
        return counted.get()
    }
    #endif
    return -1
}
