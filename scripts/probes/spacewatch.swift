// Run: swiftc -O -o /tmp/spacewatch scripts/probes/spacewatch.swift && /tmp/spacewatch 8 /tmp/spacewatch.log
import CoreGraphics
import Foundation
// spacewatch HOURS LOGFILE — every 3 s, record the active Space, all user Spaces, and the Spaces of
// Dibs's clipboard panel; write a line only when something changes. Read-only.
@_silgen_name("CGSMainConnectionID") func CGSMainConnectionID() -> Int32
@_silgen_name("CGSGetActiveSpace") func CGSGetActiveSpace(_ cid: Int32) -> UInt64
@_silgen_name("CGSCopySpacesForWindows") func CGSCopySpacesForWindows(_ cid: Int32, _ mask: Int32, _ wids: CFArray) -> CFArray
@_silgen_name("CGSCopyManagedDisplaySpaces") func CGSCopyManagedDisplaySpaces(_ cid: Int32) -> CFArray
let hours = Double(CommandLine.arguments.dropFirst().first ?? "8") ?? 8
let out = CommandLine.arguments.count > 2 ? CommandLine.arguments[2] : "/tmp/dibs-spacewatch.log"
FileManager.default.createFile(atPath: out, contents: nil)
let h = FileHandle(forWritingAtPath: out)!
let cid = CGSMainConnectionID(); let fmt = ISO8601DateFormatter(); var last = ""
let end = Date().addingTimeInterval(hours * 3600)
while Date() < end {
  var all: [String] = []
  for d in (CGSCopyManagedDisplaySpaces(cid) as? [[String: Any]]) ?? [] {
    for sp in (d["Spaces"] as? [[String: Any]]) ?? [] {
      let id = (sp["ManagedSpaceID"] as? NSNumber)?.stringValue ?? "?"; let type = (sp["type"] as? NSNumber)?.intValue ?? -1
      all.append(type == 4 ? "\(id)fs" : id)
    }
  }
  var panel = "none"
  for w in (CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]]) ?? [] {
    guard (w[kCGWindowOwnerName as String] as? String) == "Dibs", (w[kCGWindowName as String] as? String) == "Dibs",
          let id = w[kCGWindowNumber as String] as? Int else { continue }
    let s = ((CGSCopySpacesForWindows(cid, 7, [NSNumber(value: id)] as CFArray) as? [NSNumber]) ?? []).map { $0.stringValue }
    panel = "#\(id) on=\(w[kCGWindowIsOnscreen as String] as? Bool ?? false) in=[\(s.joined(separator: ","))]"
  }
  let line = "active=\(CGSGetActiveSpace(cid)) spaces=[\(all.joined(separator: ","))] panel \(panel)"
  if line != last { h.write("\(fmt.string(from: Date())) \(line)\n".data(using: .utf8)!); last = line }
  Thread.sleep(forTimeInterval: 3)
}
