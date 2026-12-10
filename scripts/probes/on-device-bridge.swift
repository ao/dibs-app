// The Swift bridge's entry points, called the way Dibs calls them — from a thread that is not
// the main thread, while the main queue runs — so what they answer on this Mac can be seen
// without building the app. `cargo test` cannot do this for Translation: it finishes on the main
// queue, which a test binary never runs (`platform/macos/native/translate.rs`).
//
//   cd src-tauri && xcrun swiftc -parse-as-library -O ../scripts/probes/on-device-bridge.swift \
//       swift/DibsNative/*.swift -o /tmp/on-device-bridge && /tmp/on-device-bridge
//
// Prints the on-device model's availability, what a generation's start says, whether French →
// English can be translated here, and what a translation attempt answers. Starts nothing that
// outlives it: a generation that does start is cancelled after its first piece.

import Foundation

@main
struct OnDeviceBridgeProbe {
    static func main() {
        Thread.detachNewThread {
            run()
            exit(0)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 90) {
            print("probe: no answer in 90 s")
            exit(1)
        }
        dispatchMain()
    }

    static func text(_ call: (UnsafeMutablePointer<UInt8>, Int) -> Int) -> String {
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        let length = buffer.withUnsafeMutableBufferPointer { call($0.baseAddress!, $0.count) }
        return String(decoding: buffer.prefix(max(0, min(length, buffer.count))), as: UTF8.self)
    }

    static func run() {
        print("availability:", text { dibsOnDeviceModelAvailability($0, $1) })

        let request = Array(#"{"instructions":"Answer in one word.","prompt":"What colour is a clear sky?","maxResponseTokens":16}"#.utf8)
        var error = [UInt8](repeating: 0, count: 1024)
        let handle = request.withUnsafeBufferPointer { req in
            error.withUnsafeMutableBufferPointer { dibsFmStart(req.baseAddress, req.count, $0.baseAddress, $0.count) }
        }
        if handle > 0 {
            print("generation started:", handle)
            for _ in 0..<40 {
                let event = text { dibsFmNext(handle, $0, $1, 500) }
                print("  event:", event)
                if event.contains("\"done\"") || event.contains("\"failed\"") { break }
            }
            dibsFmCancel(handle)
        } else {
            print("generation refused:", String(decoding: error.prefix { $0 != 0 }, as: UTF8.self))
        }

        let fr = Array("fr".utf8), en = Array("en".utf8)
        let pair = fr.withUnsafeBufferPointer { f in en.withUnsafeBufferPointer { e in dibsTranslatePair(f.baseAddress, f.count, e.baseAddress, e.count) } }
        print("fr → en pair:", pair, ["installed", "not downloaded", "unsupported", "before macOS 26", "no framework", "no answer"][Int(pair)])

        let sample = Array("Bonjour tout le monde".utf8)
        print("detected:", text { out, cap in sample.withUnsafeBufferPointer { dibsTranslateDetect($0.baseAddress, $0.count, out, cap) } })

        let run = Array(#"{"text":"Bonjour","source":"fr","target":"en","timeoutSeconds":20}"#.utf8)
        print("translation:", text { out, cap in run.withUnsafeBufferPointer { dibsTranslateRun($0.baseAddress, $0.count, out, cap) } })
    }
}
