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
        let map: [Modifier: EventModifiers] = [.control: .control, .option: .option, .shift: .shift, .command: .command]
        return KeyboardShortcut(KeyEquivalent(Character(key)), modifiers: EventModifiers(modifiers.compactMap { map[$0] }))
    }
}

/// Menu items RF Code defines itself (PRD §5-5 menu table). Standard items (About, Settings…,
/// Quit, Close Window, Edit, Window, sidebar toggle) come from SwiftUI and are listed in
/// `systemShortcuts` only so tests can check for collisions.
public enum AppCommand: String, CaseIterable, Sendable {
    case newSession = "New Session"
    case openFolder = "Open Folder…"
    case stopResponse = "Stop Response"
    case toggleInspector = "Toggle Inspector"

    /// String Catalog key (English source text).
    public var titleKey: String { rawValue }

    public var shortcut: ShortcutSpec {
        switch self {
        case .newSession: ShortcutSpec("n", [.command])
        case .openFolder: ShortcutSpec("o", [.command])
        case .stopResponse: ShortcutSpec(".", [.command])
        case .toggleInspector: ShortcutSpec("i", [.option, .command])
        }
    }

    /// Placeholders in S1a. Sessions (S6) and folders (S7) turn them on. The inspector toggle (L3) works now;
    /// the menu still greys it while the window is too narrow (no focused action).
    public var isEnabled: Bool { self == .toggleInspector }

    public static let systemShortcuts: [String: ShortcutSpec] = [
        "Settings…": ShortcutSpec(",", [.command]),
        "Quit": ShortcutSpec("q", [.command]),
        "Hide": ShortcutSpec("h", [.command]),
        "Close Window": ShortcutSpec("w", [.command]),
        "Minimize": ShortcutSpec("m", [.command]),
        "Toggle Sidebar": ShortcutSpec("s", [.control, .command]),
    ]
}

/// The key window's inspector toggle. Equal by window identity so the menu doesn't redraw on every update;
/// the action writes through the window's `@State`, which stays the same storage.
struct InspectorToggle: Equatable {
    let window: UUID
    let action: @MainActor () -> Void
    static func == (a: Self, b: Self) -> Bool { a.window == b.window }
}

extension FocusedValues {
    /// `nil` when there is no window or it is too narrow for the inspector.
    @Entry var toggleInspector: InspectorToggle?
}

public struct RFCodeCommands: Commands {
    @FocusedValue(\.toggleInspector) private var toggleInspector

    public init() {}

    public var body: some Commands {
        CommandGroup(replacing: .newItem) {
            item(.newSession)
            item(.openFolder)
        }
        SidebarCommands()
        CommandGroup(after: .sidebar) {
            Button(LocalizedStringKey(AppCommand.toggleInspector.titleKey)) { toggleInspector?.action() }
                .keyboardShortcut(AppCommand.toggleInspector.shortcut.keyboardShortcut)
                .disabled(toggleInspector == nil)
        }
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
