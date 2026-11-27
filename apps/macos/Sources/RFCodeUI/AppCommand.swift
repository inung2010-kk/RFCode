import SwiftUI

/// A key equivalent as data, so the menu table can be compared with the PRD in tests.
public struct ShortcutSpec: Hashable, Sendable, CustomStringConvertible {
    public enum Modifier: String, CaseIterable, Sendable { case control = "⌃", option = "⌥", shift = "⇧", command = "⌘" }

    public let key: String
    public let modifiers: Set<Modifier>

    public init(_ key: String, _ modifiers: Set<Modifier>) {
        self.key = key
        self.modifiers = modifiers
    }

    /// PRD notation, e.g. "⌥⌘S" (modifiers in Apple's order ⌃⌥⇧⌘).
    public var description: String {
        Modifier.allCases.filter(modifiers.contains).map(\.rawValue).joined() + key.uppercased()
    }

    var keyboardShortcut: KeyboardShortcut {
        var flags: EventModifiers = []
        if modifiers.contains(.control) { flags.insert(.control) }
        if modifiers.contains(.option) { flags.insert(.option) }
        if modifiers.contains(.shift) { flags.insert(.shift) }
        if modifiers.contains(.command) { flags.insert(.command) }
        return KeyboardShortcut(KeyEquivalent(Character(key)), modifiers: flags)
    }
}

/// Menu items RF Code defines itself (PRD §5-5 menu table). Standard items (About, Settings…,
/// Quit, Close Window, Edit, Window, sidebar toggle) come from SwiftUI and are listed in
/// `systemShortcuts` only so tests can check for collisions.
public enum AppCommand: String, CaseIterable, Sendable {
    case newSession
    case openFolder
    case stopResponse

    /// String Catalog key (English source text).
    public var titleKey: String {
        switch self {
        case .newSession: "New Session"
        case .openFolder: "Open Folder…"
        case .stopResponse: "Stop Response"
        }
    }

    public var shortcut: ShortcutSpec {
        switch self {
        case .newSession: ShortcutSpec("n", [.command])
        case .openFolder: ShortcutSpec("o", [.command])
        case .stopResponse: ShortcutSpec(".", [.command])
        }
    }

    /// Placeholders in S1a. Sessions (S6) and folders (S7) turn them on.
    public var isEnabled: Bool { false }

    public static let systemShortcuts: [String: ShortcutSpec] = [
        "Settings…": ShortcutSpec(",", [.command]),
        "Quit": ShortcutSpec("q", [.command]),
        "Hide": ShortcutSpec("h", [.command]),
        "Close Window": ShortcutSpec("w", [.command]),
        "Minimize": ShortcutSpec("m", [.command]),
        "Toggle Sidebar": ShortcutSpec("s", [.control, .command]),
    ]
}

public struct RFCodeCommands: Commands {
    public init() {}

    public var body: some Commands {
        CommandGroup(replacing: .newItem) {
            item(.newSession)
            item(.openFolder)
        }
        SidebarCommands()
        CommandMenu("Session") {
            item(.stopResponse)
        }
    }

    private func item(_ command: AppCommand) -> some View {
        Button(LocalizedStringKey(command.titleKey)) {}
            .keyboardShortcut(command.shortcut.keyboardShortcut)
            .disabled(!command.isEnabled)
    }
}
