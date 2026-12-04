import SwiftUI

/// The small key label drawn after a button title or a menu item (SPEC-r2 `.k`), e.g.
/// "Don't Trust esc" or "⌘O". It is a hint only; the real key binding is the button's
/// `keyboardShortcut`, and VoiceOver reads the shortcut from there, so the hint is hidden from it.
public struct KeyHint: View {
    private let text: String

    public init(_ text: String) {
        self.text = text
    }

    public init(_ shortcut: ShortcutSpec) {
        self.text = shortcut.description
    }

    public var body: some View {
        Text(verbatim: text)
            .font(.system(size: 11))
            .opacity(0.7)
            .accessibilityHidden(true)
    }
}

extension KeyHint {
    /// Wording for keys that have no symbol in menus. Lowercase "esc" matches the design.
    public static let escape = "esc"
    public static let returnKey = "↩"
}
