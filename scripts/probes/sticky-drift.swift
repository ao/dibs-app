// Run: swiftc -O -o /tmp/sticky-drift scripts/probes/sticky-drift.swift && /tmp/sticky-drift  (shows a small green square for ~2 s)
import AppKit
// Can the window server's "every Space" state drift from the NSWindow's collectionBehavior, and does
// re-setting the same value repair it? Clears the sticky tag behind AppKit's back, then tries repairs.
@_silgen_name("CGSMainConnectionID") func CGSMainConnectionID() -> Int32
@_silgen_name("CGSCopySpacesForWindows") func CGSCopySpacesForWindows(_ cid: Int32, _ mask: Int32, _ wids: CFArray) -> CFArray
@_silgen_name("CGSClearWindowTags") func CGSClearWindowTags(_ cid: Int32, _ wid: UInt32, _ tags: UnsafeMutablePointer<UInt64>, _ size: Int32) -> Int32
@_silgen_name("CGSGetWindowTags") func CGSGetWindowTags(_ cid: Int32, _ wid: UInt32, _ tags: UnsafeMutablePointer<UInt64>, _ size: Int32) -> Int32
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let cid = CGSMainConnectionID()
let want: NSWindow.CollectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary]
func state(_ w: NSWindow) -> String {
  var t: UInt64 = 0; _ = CGSGetWindowTags(cid, UInt32(w.windowNumber), &t, 64)
  let s = ((CGSCopySpacesForWindows(cid, 7, [NSNumber(value: w.windowNumber)] as CFArray) as? [NSNumber]) ?? []).map { "\($0)" }.joined(separator: ",")
  return "raw=\(w.collectionBehavior.rawValue) tags=0x\(String(t, radix: 16)) spaces=[\(s)]"
}
var p: NSPanel!
func after(_ s: Double, _ f: @escaping () -> Void) { DispatchQueue.main.asyncAfter(deadline: .now() + s, execute: f) }
class D: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ n: Notification) {
    p = NSPanel(contentRect: NSRect(x: 20, y: 20, width: 40, height: 40), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    p.backgroundColor = .green; p.alphaValue = 0.3; p.level = NSWindow.Level(rawValue: 101); p.collectionBehavior = want
    p.orderFrontRegardless()
    after(0.6) {
      print("1 sticky panel shown:              \(state(p))")
      var sticky: UInt64 = 1 << 11; _ = CGSClearWindowTags(cid, UInt32(p.windowNumber), &sticky, 64)
      p.orderOut(nil); p.orderFrontRegardless()
      after(0.6) {
        print("2 sticky tag cleared behind AppKit: \(state(p))")
        p.collectionBehavior = want; p.orderFrontRegardless()
        after(0.6) {
          print("3 same value set again:             \(state(p))")
          p.collectionBehavior = []; p.collectionBehavior = want; p.orderFrontRegardless()
          after(0.6) {
            print("4 cleared then set:                 \(state(p))")
            NSApp.terminate(nil)
          }
        }
      }
    }
  }
}
let d = D(); app.delegate = d; app.run()
