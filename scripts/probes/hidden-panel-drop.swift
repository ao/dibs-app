import AppKit
// Like Dibs's panel: sticky but HIDDEN. Every second, if the window server no longer lists it
// in the active Space, try the repairs exactly as Dibs would before showing, and log the result.
@_silgen_name("CGSMainConnectionID") func CGSMainConnectionID() -> Int32
@_silgen_name("CGSGetActiveSpace") func CGSGetActiveSpace(_ cid: Int32) -> UInt64
@_silgen_name("CGSCopySpacesForWindows") func CGSCopySpacesForWindows(_ cid: Int32, _ mask: Int32, _ wids: CFArray) -> CFArray
let secs = Double(CommandLine.arguments.dropFirst().first ?? "300") ?? 300
let app = NSApplication.shared; app.setActivationPolicy(.accessory); let cid = CGSMainConnectionID()
let want: NSWindow.CollectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary]
var p: NSPanel!; let fmt = ISO8601DateFormatter()
func spaces() -> [UInt64] { ((CGSCopySpacesForWindows(cid, 7, [NSNumber(value: p.windowNumber)] as CFArray) as? [NSNumber]) ?? []).map{$0.uint64Value} }
func log(_ s: String) { print("\(fmt.string(from: Date())) active=\(CGSGetActiveSpace(cid)) in=\(spaces()) onActive=\(p.isOnActiveSpace) visible=\(p.isVisible) \(s)"); fflush(stdout) }
func after(_ t: Double, _ f: @escaping () -> Void) { DispatchQueue.main.asyncAfter(deadline: .now() + t, execute: f) }
var reported = false
func tick() {
  let dropped = !spaces().contains(CGSGetActiveSpace(cid))
  if dropped && !reported {
    reported = true; log("DROPPED while hidden — repair A, as Dibs does it: Default→value while hidden, then show")
    p.collectionBehavior = []; p.collectionBehavior = want; p.orderFrontRegardless()
    after(0.5) {
      let a = p.isOnActiveSpace; log(a ? "repair A WORKED" : "repair A FAILED")
      p.orderOut(nil)
      if a { after(1, tick); return }
      after(0.5) {
        log("repair B: one order-front with MoveToActiveSpace, then back to every Space")
        p.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]; p.orderFrontRegardless()
        after(0.5) {
          log(p.isOnActiveSpace ? "repair B WORKED" : "repair B FAILED")
          p.collectionBehavior = []; p.collectionBehavior = want
          after(0.5) { log("after B, back to every Space (still shown)"); p.orderOut(nil); after(0.5) { log("hidden again"); after(1, tick) } }
        }
      }
    }
  } else { if !dropped { reported = false }; after(1, tick) }
}
class D: NSObject, NSApplicationDelegate { func applicationDidFinishLaunching(_ n: Notification) {
  p = NSPanel(contentRect: NSRect(x: 30, y: 30, width: 90, height: 90), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
  p.backgroundColor = .systemPurple; p.alphaValue = 0.6; p.level = NSWindow.Level(rawValue: 101); p.collectionBehavior = want
  p.orderFrontRegardless()
  after(0.5) { p.orderOut(nil); log("start (hidden, like Dibs between uses)"); tick() }
  after(secs) { log("end"); NSApp.terminate(nil) }
} }
let d = D(); app.delegate = d; app.run()
