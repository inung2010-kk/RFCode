// G5 attach smoke helper: prints the accessibility text of one process's windows, one per line.
// Reads only the windows of the given pid (never the menu bar, which lists the user's recent items).
// Exit 2 when this process is not trusted for accessibility (the smoke then reports BLOCKED).
import ApplicationServices

guard CommandLine.arguments.count == 2, let pid = pid_t(CommandLine.arguments[1]) else {
    FileHandle.standardError.write("usage: g5-attach-smoke-ax <pid>\n".data(using: .utf8)!)
    exit(64)
}
guard AXIsProcessTrusted() else { exit(2) }

let app = AXUIElementCreateApplication(pid)
var lines: [String] = []

func walk(_ element: AXUIElement, _ depth: Int) {
    if depth > 40 || lines.count > 2000 { return }
    for attribute in [kAXValueAttribute, kAXTitleAttribute, kAXDescriptionAttribute] {
        var value: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success,
           let text = value as? String, !text.isEmpty {
            lines.append(text)
        }
    }
    var children: CFTypeRef?
    if AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children) == .success,
       let list = children as? [AXUIElement] {
        for child in list { walk(child, depth + 1) }
    }
}

var windows: CFTypeRef?
if AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &windows) == .success,
   let list = windows as? [AXUIElement] {
    for window in list { walk(window, 0) }
}
print(lines.joined(separator: "\n"))
