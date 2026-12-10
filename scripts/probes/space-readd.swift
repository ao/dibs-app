// Run: swiftc -O -o /tmp/space-readd scripts/probes/space-readd.swift && /tmp/space-readd
import AppKit
// Simulates macOS dropping a HIDDEN sticky panel from a full-screen Space (CGSRemoveWindowsFromSpaces),
// then tries repairs in order and reports which one puts it back. The panel is alpha 0 throughout.
@_silgen_name("CGSMainConnectionID") func CGSMainConnectionID() -> Int32
@_silgen_name("CGSGetActiveSpace") func CGSGetActiveSpace(_ cid: Int32) -> UInt64
@_silgen_name("CGSCopySpacesForWindows") func CGSCopySpacesForWindows(_ cid: Int32, _ mask: Int32, _ wids: CFArray) -> CFArray
@_silgen_name("CGSCopyManagedDisplaySpaces") func CGSCopyManagedDisplaySpaces(_ cid: Int32) -> CFArray
@_silgen_name("CGSAddWindowsToSpaces") func CGSAddWindowsToSpaces(_ cid: Int32, _ wids: CFArray, _ spaces: CFArray)
@_silgen_name("CGSRemoveWindowsFromSpaces") func CGSRemoveWindowsFromSpaces(_ cid: Int32, _ wids: CFArray, _ spaces: CFArray)
@_silgen_name("CGSGetWindowTags") func CGSGetWindowTags(_ cid: Int32, _ wid: UInt32, _ tags: UnsafeMutablePointer<UInt64>, _ size: Int32) -> Int32
let app = NSApplication.shared; app.setActivationPolicy(.accessory); let cid = CGSMainConnectionID()
typealias B = NSWindow.CollectionBehavior
let want: B = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary]
var p: NSPanel!
func spaces() -> [UInt64] { ((CGSCopySpacesForWindows(cid, 7, [NSNumber(value: p.windowNumber)] as CFArray) as? [NSNumber]) ?? []).map{$0.uint64Value}.sorted() }
func fsSpaces() -> [UInt64] {
  var out: [UInt64] = []
  for d in (CGSCopyManagedDisplaySpaces(cid) as? [[String: Any]]) ?? [] { for sp in (d["Spaces"] as? [[String: Any]]) ?? [] {
    if (sp["type"] as? NSNumber)?.intValue == 4, let id = (sp["ManagedSpaceID"] as? NSNumber)?.uint64Value { out.append(id) } } }
  return out
}
func st(_ l: String) { var t: UInt64 = 0; _ = CGSGetWindowTags(cid, UInt32(p.windowNumber), &t, 64); print("\(l): active=\(CGSGetActiveSpace(cid)) in=\(spaces()) sticky=\(t & (1<<11) != 0) visible=\(p.isVisible)"); fflush(stdout) }
func after(_ t: Double, _ f: @escaping () -> Void) { DispatchQueue.main.asyncAfter(deadline: .now() + t, execute: f) }
func clearThenSet() { p.collectionBehavior = []; p.collectionBehavior = want }
final class D: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ n: Notification) {
    p = NSPanel(contentRect: NSRect(x: 100, y: 100, width: 200, height: 100), styleMask: [.nonactivatingPanel, .borderless], backing: .buffered, defer: false)
    p.level = NSWindow.Level(rawValue: 101); p.collectionBehavior = want; p.alphaValue = 0; p.ignoresMouseEvents = true
    p.orderFrontRegardless()
    after(0.6) {
      p.orderOut(nil)
      let active = CGSGetActiveSpace(cid)
      let ts = [NSNumber(value: active)] as CFArray
      let wid = [NSNumber(value: p.windowNumber)] as CFArray
      func drop() { CGSRemoveWindowsFromSpaces(cid, wid, ts) }
      drop()
      after(0.4) { st("1 dropped from the ACTIVE Space \(active)")
        // R0 exactly as 0.1.8 does it: hide, MoveToActiveSpace, order front + key, read at once, flags back at once.
        p.orderOut(nil); p.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]; p.orderFrontRegardless(); p.makeKey()
        print("   read at once: onActive=\(p.isOnActiveSpace)"); clearThenSet()
        after(0.4) { st("2 R0 immediate (field sequence)"); p.orderOut(nil); clearThenSet()
          after(0.4) { st("2b hidden again"); drop()
            after(0.4) { st("3 dropped again")
              p.orderOut(nil); p.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]; p.orderFrontRegardless(); p.makeKey()
              after(0.3) { print("   read after 0.3 s: onActive=\(p.isOnActiveSpace)"); clearThenSet()
                after(0.4) { st("4 R0 with 0.3 s before the flags go back"); p.orderOut(nil)
                  after(0.4) { st("4b hidden again"); drop()
                    after(0.4) { st("5 dropped again")
                      CGSAddWindowsToSpaces(cid, wid, ts)
                      after(0.4) { st("6 R3 CGSAddWindowsToSpaces(active) while hidden"); p.orderFrontRegardless()
                        after(0.4) { st("6b then shown: onActive=\(p.isOnActiveSpace)"); exit(0) }
                      }
                    }
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}
let d = D(); app.delegate = d; app.run()
