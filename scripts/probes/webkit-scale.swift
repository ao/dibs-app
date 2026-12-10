import AppKit
import WebKit
// Renders Dibs's panel CSS in transparent non-activating panels, at device scale 1 and 2,
// with each suspect property toggled, then measures how much of each window actually drew.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
struct V { let name: String; let backdrop: Bool; let squircle: Bool; let scale: CGFloat }
let variants: [V] = [
  V(name: "full@2", backdrop: true, squircle: true, scale: 2),
  V(name: "full@1", backdrop: true, squircle: true, scale: 1),
  V(name: "noBackdrop@1", backdrop: false, squircle: true, scale: 1),
  V(name: "noSquircle@1", backdrop: true, squircle: false, scale: 1),
  V(name: "neither@1", backdrop: false, squircle: false, scale: 1),
]
func html(_ v: V) -> String {
  """
  <html><head><style>
  html, body { margin:0; padding:0; height:100%; overflow:hidden; background:transparent; }
  .dibs-root { color: rgb(9 9 11); background: rgb(246 246 248 / 0.86);
    \(v.backdrop ? "backdrop-filter: saturate(180%) blur(20px);" : "")
    border-radius: 16px; border: 1px solid rgb(0 0 0 / 0.08);
    box-shadow: inset 0 1px 0 rgb(0 0 0 / .16), inset 0 -1px 0 rgb(0 0 0 / .10);
    overflow: hidden; height: 100vh; display:flex; flex-direction:column; font: 13px -apple-system; }
  \(v.squircle ? "@supports (corner-shape: squircle) { .dibs-root { corner-shape: squircle; } }" : "")
  input { margin: 8px; }
  </style></head><body><div class="dibs-root"><input placeholder="Search"><div style="padding:8px">\(v.name) row one<br>row two<br>row three</div></div></body></html>
  """
}
var keep: [(V, NSPanel, WKWebView)] = []
class D: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ n: Notification) {
    print("launched"); fflush(stdout)
    for (i, v) in variants.enumerated() {
      let frame = NSRect(x: 200 + i * 290, y: 420, width: 270, height: 200)
      let p = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel, .fullSizeContentView], backing: .buffered, defer: false)
      p.isOpaque = false; p.backgroundColor = .clear; p.level = NSWindow.Level(rawValue: 101); p.hasShadow = true
      let wv = WKWebView(frame: NSRect(origin: .zero, size: frame.size), configuration: WKWebViewConfiguration())
      wv.setValue(false, forKey: "drawsBackground")
      let sel = NSSelectorFromString("_setOverrideDeviceScaleFactor:")
      print("override selector available: \(wv.responds(to: sel))"); fflush(stdout)
      typealias SetScale = @convention(c) (AnyObject, Selector, CGFloat) -> Void
      let setScale = unsafeBitCast(wv.method(for: sel), to: SetScale.self)
      setScale(wv, sel, v.scale)
      wv.loadHTMLString(html(v), baseURL: nil)
      p.contentView = wv
      p.orderFrontRegardless()
      keep.append((v, p, wv))
      print("shown \(v.name)"); fflush(stdout)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 3.0) {
      for (v, _, wv) in keep {
        typealias GetScale = @convention(c) (AnyObject, Selector) -> CGFloat
        let get = NSSelectorFromString("_overrideDeviceScaleFactor")
        let factor = wv.responds(to: get) ? unsafeBitCast(wv.method(for: get), to: GetScale.self)(wv, get) : -1
        print("\(v.name): WebKit renders at \(factor)x")
      }
      fflush(stdout)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 600.0) { NSApp.terminate(nil) }
  }
}
let d = D(); app.delegate = d; app.run()
