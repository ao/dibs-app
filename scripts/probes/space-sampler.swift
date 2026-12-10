// Run: swiftc -O -o /tmp/space-sampler scripts/probes/space-sampler.swift && /tmp/space-sampler 60
import CoreGraphics
import Foundation
// Samples every 200 ms for N seconds; prints a line whenever the picture changes.
@_silgen_name("CGSMainConnectionID") func CGSMainConnectionID() -> Int32
@_silgen_name("CGSGetActiveSpace") func CGSGetActiveSpace(_ cid: Int32) -> UInt64
@_silgen_name("CGSCopySpacesForWindows") func CGSCopySpacesForWindows(_ cid: Int32, _ mask: Int32, _ wids: CFArray) -> CFArray
let seconds = CommandLine.arguments.count > 1 ? Double(CommandLine.arguments[1]) ?? 120 : 120
let cid = CGSMainConnectionID()
let fmt = DateFormatter(); fmt.dateFormat = "HH:mm:ss.SSS"
var last = ""
let end = Date().addingTimeInterval(seconds)
while Date() < end {
    let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
    var parts: [String] = ["activeSpace=\(CGSGetActiveSpace(cid))"]
    for w in list {
        let owner = w[kCGWindowOwnerName as String] as? String ?? ""
        let layer = w[kCGWindowLayer as String] as? Int ?? 0
        let id = w[kCGWindowNumber as String] as? Int ?? 0
        let on = w[kCGWindowIsOnscreen as String] as? Bool ?? false
        let name = w[kCGWindowName as String] as? String ?? ""
        let isPanel = owner == "Dibs" && layer == 101
        let isGhostty = owner == "Ghostty" && name == "zsh"
        guard isPanel || isGhostty else { continue }
        let spaces = (CGSCopySpacesForWindows(cid, 7, [NSNumber(value: id)] as CFArray) as? [NSNumber] ?? []).map { "\($0)" }.joined(separator: ",")
        parts.append("\(owner)#\(id)\(name.isEmpty ? "" : "(\(name))") on=\(on) spaces=[\(spaces)]")
    }
    let line = parts.joined(separator: " | ")
    if line != last { print("\(fmt.string(from: Date()))  \(line)"); fflush(stdout); last = line }
    Thread.sleep(forTimeInterval: 0.2)
}
print("done")
