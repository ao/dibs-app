import AppKit
import WebKit
// onex [seconds]: switch the main display to a 1x (non-Retina) mode for the session, show test
// panels with Dibs's styles at true 1x, then switch back. Session-only: logout also restores.
let seconds = CommandLine.arguments.count > 1 ? Double(CommandLine.arguments[1]) ?? 120 : 120
let display = CGMainDisplayID()
let original = CGDisplayCopyDisplayMode(display)!
func setMode(_ m: CGDisplayMode) {
  var cfg: CGDisplayConfigRef?
  CGBeginDisplayConfiguration(&cfg)
  CGConfigureDisplayWithDisplayMode(cfg, display, m, nil)
  CGCompleteDisplayConfiguration(cfg, .forSession)
}
func restore() { setMode(original); print("restored \(original.width)x\(original.height)"); fflush(stdout) }
for s in [SIGINT, SIGTERM, SIGHUP] { signal(s) { _ in restore(); exit(0) } }
let opts = [kCGDisplayShowDuplicateLowResolutionModes as String: true] as CFDictionary
let modes = (CGDisplayCopyAllDisplayModes(display, opts) as? [CGDisplayMode]) ?? []
let oneXMode: CGDisplayMode = {
  guard let m = modes.filter({ $0.pixelWidth == $0.width && $0.width == 1920 && $0.height == 1200 && $0.isUsableForDesktopGUI() })
    .max(by: { $0.refreshRate < $1.refreshRate }) else { print("no 1920x1200 1x mode"); exit(1) }
  return m
}()

struct V { let name: String; let css: String }
let base = "color: rgb(9 9 11); background: rgb(246 246 248 / 0.86); border-radius: 16px; border: 1px solid rgb(0 0 0 / 0.08); box-shadow: inset 0 1px 0 rgb(0 0 0 / .16); overflow: hidden; height: 100vh; font: 13px -apple-system;"
let blur = "backdrop-filter: saturate(180%) blur(20px);"
let squircle = "@supports (corner-shape: squircle) { .r { corner-shape: squircle; } }"
let variants = [
  V(name: "1 full", css: ".r { \(base) \(blur) } \(squircle)"),
  V(name: "2 no blur", css: ".r { \(base) } \(squircle)"),
  V(name: "3 no squircle", css: ".r { \(base) \(blur) }"),
  V(name: "4 neither", css: ".r { \(base) }"),
  V(name: "5 full, opaque page", css: "html, body { background: white !important; } .r { \(base) \(blur) } \(squircle)"),
  V(name: "6 plain text", css: ".r { font: 13px -apple-system; }"),
]
var keep: [AnyObject] = []
class D: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ n: Notification) {
    setMode(oneXMode)
    print("switched to 1920x1200 at 1x for \(Int(seconds)) s — now open Dibs (tap ⌘ twice)"); fflush(stdout)
    DispatchQueue.main.asyncAfter(deadline: .now() + 2.0) {
      let screen = NSScreen.main!.frame
      for (i, v) in variants.enumerated() {
        let frame = NSRect(x: screen.minX + 60 + CGFloat(i % 3) * 300, y: screen.minY + 80 + CGFloat(i / 3) * 230, width: 280, height: 200)
        let p = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel, .fullSizeContentView], backing: .buffered, defer: false)
        p.isOpaque = false; p.backgroundColor = .clear; p.level = NSWindow.Level(rawValue: 101); p.hasShadow = true
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary]
        let wv = WKWebView(frame: NSRect(origin: .zero, size: frame.size), configuration: WKWebViewConfiguration())
        wv.setValue(false, forKey: "drawsBackground")
        wv.loadHTMLString("<html><head><style>html,body{margin:0;height:100%;overflow:hidden;background:transparent} \(v.css)</style></head><body><div class='r'><input placeholder='Search' style='margin:8px'><div style='padding:8px'>\(v.name)<br>row two<br>row three</div></div></body></html>", baseURL: nil)
        p.contentView = wv
        p.orderFrontRegardless()
        keep.append(p); keep.append(wv)
      }
      print("panels shown at scale \(NSScreen.main!.backingScaleFactor)"); fflush(stdout)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { restore(); NSApp.terminate(nil) }
  }
}
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let d = D(); app.delegate = d; app.run()
