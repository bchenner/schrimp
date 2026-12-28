// The hand of a user on a Mac: reads one command per line, answers each with one line.
import AppKit

let pid = pid_t(CommandLine.arguments[1])!
let source = CGEventSource(stateID: .hidSystemState)
let codes: [String: CGKeyCode] = [
  "Shift": 56, "Control": 59, "Alt": 58, "Meta": 55, "Enter": 36, "Escape": 53, "ArrowLeft": 123, "F5": 96, "Backspace": 51, "Delete": 117,
  "a": 0, "c": 8, "v": 9, "z": 6,
]
let bits: [String: CGEventFlags] = ["Shift": .maskShift, "Control": .maskControl, "Alt": .maskAlternate, "Meta": .maskCommand]
var held: CGEventFlags = []
var at = CGPoint.zero
var clicks: Int64 = 0
var last = (CGPoint.zero, Date.distantPast)

func window() -> [String: Any]? {
  let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
  return all.first { ($0[kCGWindowOwnerPID as String] as? pid_t) == pid && ($0[kCGWindowLayer as String] as? Int) == 0 }
}
func outer() -> CGRect { window().flatMap { CGRect(dictionaryRepresentation: $0[kCGWindowBounds as String] as! CFDictionary) } ?? .zero }
let bar = NSWindow.frameRect(forContentRect: .zero, styleMask: [.titled]).height
func inner() -> CGRect { let o = outer(); return CGRect(x: o.minX, y: o.minY + bar, width: o.width, height: o.height - bar) }
func mouse(_ kind: CGEventType, _ button: Int) {
  let e = CGEvent(mouseEventSource: source, mouseType: kind, mouseCursorPosition: at, mouseButton: CGMouseButton(rawValue: UInt32(button))!)!
  e.setIntegerValueField(.mouseEventClickState, value: clicks)
  e.post(tap: .cghidEventTap)
}
func key(_ name: String, _ down: Bool) -> String {
  guard let code = codes[name] else { return "no such key: \(name)" }
  if let bit = bits[name] { if down { held.insert(bit) } else { held.remove(bit) } }
  let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
  e.flags = held
  e.post(tap: .cghidEventTap)
  return "ok"
}
func run(_ tool: String, _ args: [String]) -> String {
  let p = Process(); p.executableURL = URL(fileURLWithPath: tool); p.arguments = args
  p.standardOutput = FileHandle.nullDevice
  do { try p.run() } catch { return "failed: \(error)" }
  p.waitUntilExit()
  return p.terminationStatus == 0 ? "ok" : "failed: \(tool) \(p.terminationStatus)"
}

for _ in 0..<100 where window() == nil { usleep(100_000) }
NSRunningApplication(processIdentifier: pid)?.activate(options: [])
print(window() == nil ? "no window" : "ok"); fflush(stdout)
while let line = readLine() {
  let parts = line.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
  let rest = parts.count > 1 ? parts[1] : ""
  let n = rest.split(separator: " ").compactMap { Double($0) }
  let scale = NSScreen.main?.backingScaleFactor ?? 1
  var answer = "ok"
  switch parts[0] {
  case "move": let i = inner(); at = CGPoint(x: i.minX + n[0] / scale + 0.25, y: i.minY + n[1] / scale + 0.25); mouse(.mouseMoved, 0)
  case "down": let b = Int(n[0]); clicks = last.0 == at && Date().timeIntervalSince(last.1) < 0.4 ? clicks + 1 : 1; last = (at, Date())
    mouse(b == 0 ? .leftMouseDown : b == 2 ? .rightMouseDown : .otherMouseDown, b == 0 ? 0 : b == 2 ? 1 : 2)
  case "up": let b = Int(n[0]); mouse(b == 0 ? .leftMouseUp : b == 2 ? .rightMouseUp : .otherMouseUp, b == 0 ? 0 : b == 2 ? 1 : 2)
  case "wheel": CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 1, wheel1: Int32(-3 * n[0]), wheel2: 0, wheel3: 0)!.post(tap: .cghidEventTap)
  case "keydown": answer = key(rest, true)
  case "keyup": answer = key(rest, false)
  case "text":
    let units = Array(rest.utf16)
    for down in [true, false] { let e = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)!; e.flags = []; e.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units); e.post(tap: .cghidEventTap) }
  case "size":
    // With the mouse, as a user does it: the edge in the corner.
    let o = outer(); let from = CGPoint(x: o.maxX - 2, y: o.maxY - 2); let i = inner()
    let to = CGPoint(x: from.x + n[0] / scale - i.width, y: from.y + n[1] / scale - i.height)
    clicks = 1; at = from; mouse(.mouseMoved, 0); usleep(200_000); mouse(.leftMouseDown, 0)
    for k in 1...10 { usleep(30_000); at = CGPoint(x: from.x + (to.x - from.x) * Double(k) / 10, y: from.y + (to.y - from.y) * Double(k) / 10); mouse(.leftMouseDragged, 0) }
    usleep(100_000); mouse(.leftMouseUp, 0)
  case "close": let o = outer(); at = CGPoint(x: o.minX + 14, y: o.minY + bar / 2); clicks = 1; mouse(.mouseMoved, 0); usleep(200_000); mouse(.leftMouseDown, 0); usleep(50_000); mouse(.leftMouseUp, 0)
  case "title": answer = window()?[kCGWindowName as String] as? String ?? ""
  case "shot": let i = inner(); let png = rest + ".png"
    answer = run("/usr/sbin/screencapture", ["-x", "-R\(Int(i.minX)),\(Int(i.minY)),\(Int(i.width)),\(Int(i.height))", png])
    if answer == "ok" { answer = run("/usr/bin/sips", ["-s", "format", "bmp", png, "--out", rest]) }
  case "copy": let t = (try? String(contentsOfFile: rest, encoding: .utf8)) ?? ""; NSPasteboard.general.clearContents(); NSPasteboard.general.setString(t, forType: .string)
  case "paste": try? (NSPasteboard.general.string(forType: .string) ?? "").write(toFile: rest, atomically: true, encoding: .utf8)
  default: answer = "unknown: \(line)"
  }
  print(answer); fflush(stdout)
}
