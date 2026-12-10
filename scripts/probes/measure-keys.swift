// measure-keys.swift — the keys for Dibs's published numbers (`docs/numbers.md`): it posts the
// panel's chord, a word typed a key at a time, or a named key, and prints when it posted each one.
//
//   swift scripts/probes/measure-keys.swift summon              ⌘⌃V, the shipped panel chord
//   swift scripts/probes/measure-keys.swift type panel 400      p a n e l, 400 ms apart
//   swift scripts/probes/measure-keys.swift key down 2000 8     ↓ 2,000 times, 8 ms apart
//   swift scripts/probes/measure-keys.swift key escape          ⎋ once
//
// Each key prints one line on stdout, `{"event":"posted","key":"v","mods":"cmd+ctrl","wallMs":…}`,
// and nothing else is printed there: `scripts/measure-app.mjs` parses it (`parseProbe`).
//
// - **At the HID tap** (`.cghidEventTap`): the point where a key from the keyboard enters the
//   system, so it reaches the Carbon hot key that summons the panel and then the panel's key
//   window by the route a real press takes. A key posted to a process would skip both.
// - **The time is taken before the post**, with `Date()` — the wall clock `Date.now()` and Rust's
//   marks read — so "end to end" includes everything after the key left this process, and never
//   less: the harness fails the run if an end-to-end time comes out shorter than the in-page one.
// - **ANSI key codes for a–z**, so the run requires the U.S. input source (the harness checks it):
//   on another layout the same code is another character.
// - **Spare account only.** It types into whatever has focus. Terminal (its host) needs
//   Accessibility to post at all, and the probe says so and exits 2 rather than posting nothing.
import ApplicationServices
import Foundation

let letters: [Character: CGKeyCode] = [
  "a": 0x00, "s": 0x01, "d": 0x02, "f": 0x03, "h": 0x04, "g": 0x05, "z": 0x06, "x": 0x07, "c": 0x08,
  "v": 0x09, "b": 0x0B, "q": 0x0C, "w": 0x0D, "e": 0x0E, "r": 0x0F, "y": 0x10, "t": 0x11, "o": 0x1F,
  "u": 0x20, "i": 0x22, "p": 0x23, "l": 0x25, "j": 0x26, "k": 0x28, "n": 0x2D, "m": 0x2E,
]
let named: [String: CGKeyCode] = ["escape": 0x35, "down": 0x7D, "delete": 0x33]

func fail(_ message: String, _ code: Int32) -> Never {
  FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
  exit(code)
}

guard AXIsProcessTrusted() else {
  fail("Terminal needs Accessibility to post keys: System Settings › Privacy & Security › Accessibility", 2)
}
let source = CGEventSource(stateID: .hidSystemState)

/// Print the line, then post the key down and up.
func post(_ code: CGKeyCode, _ label: String, _ flags: CGEventFlags, _ mods: String) {
  let wallMs = Date().timeIntervalSince1970 * 1000
  print("{\"event\":\"posted\",\"key\":\"\(label)\",\"mods\":\"\(mods)\",\"wallMs\":\(wallMs)}")
  fflush(stdout)
  for down in [true, false] {
    guard let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else {
      fail("could not make a key event", 1)
    }
    event.flags = flags
    event.post(tap: .cghidEventTap)
    if down { usleep(8_000) }
  }
}

func number(_ text: String?, _ fallback: Int) -> Int {
  guard let text = text else { return fallback }
  guard let value = Int(text), value >= 0 else { fail("not a whole number: \(text)", 64) }
  return value
}

let args = Array(CommandLine.arguments.dropFirst())
switch args.first {
case "summon":
  post(letters["v"]!, "v", [.maskCommand, .maskControl], "cmd+ctrl")
case "type" where args.count >= 2:
  let gap = number(args.count > 2 ? args[2] : nil, 400)
  for (index, char) in args[1].enumerated() {
    guard let code = letters[char] else { fail("only a–z can be typed: \(char)", 64) }
    if index > 0 { usleep(useconds_t(gap * 1000)) }
    post(code, String(char), [], "")
  }
case "key" where args.count >= 2:
  guard let code = named[args[1]] else { fail("a key is one of: \(named.keys.sorted().joined(separator: ", "))", 64) }
  let count = number(args.count > 2 ? args[2] : nil, 1)
  let gap = number(args.count > 3 ? args[3] : nil, 8)
  for index in 0..<count {
    if index > 0 { usleep(useconds_t(gap * 1000)) }
    post(code, args[1], [], "")
  }
default:
  fail("usage: measure-keys.swift summon | type <a–z word> [gap-ms] | key <escape|down|delete> [count] [gap-ms]", 64)
}
