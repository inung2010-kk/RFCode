import SwiftUI

enum ApprovalStrings {
    static let keys = ["Edit File", "Run Command", "Copy", "Deny", "Allow Once"]
}

/// What a tool asks to do. The bar always names it (GUARD #89 LOW-3): the file path or the command.
public struct ApprovalRequest: Equatable, Sendable {
    public enum Kind: Equatable, Sendable { case editFile, runCommand }
    public let kind: Kind
    public let target: String

    public init(kind: Kind, target: String) {
        self.kind = kind
        self.target = target
    }

    var titleKey: String {
        switch kind {
        case .editFile: "Edit File"
        case .runCommand: "Run Command"
        }
    }
}

/// The floating approval group (L6, README §3): copy · deny · allow once on system glass over the conversation.
/// It is shown only while a request waits; ↩ allows once only then (GUARD #89 LOW-3). The engine wiring is S6b.
struct ApprovalBar: View {
    let request: ApprovalRequest?
    /// While the composer has focus the bar's keys are off (README §6 S6 rule); the buttons stay clickable.
    var composerFocused = false
    var onCopy: () -> Void = {}
    var onDeny: () -> Void = {}
    var onAllowOnce: () -> Void = {}

    /// Esc denies, ↩ allows once. Both live only inside the bar, and the bar exists only while a request waits
    /// (`if let request`), so with nothing pending neither key is taken (GUARD #125 LOW-1).
    static let denyKey = KeyboardShortcut.cancelAction
    static let allowKey = KeyboardShortcut.defaultAction
    /// The bar floats above the composer, not over it.
    static let composerClearance: CGFloat = 76

    /// The bar's key for `outcome`, only where `ConversationKeys.route` gives that key that outcome.
    static func shortcut(_ outcome: KeyOutcome, composerFocused: Bool) -> KeyboardShortcut? {
        let (key, shortcut) = outcome == .deny ? (ConversationKey.escape, denyKey) : (.returnKey, allowKey)
        let routed = ConversationKeys.route(key, composerFocused: composerFocused, awaitingApproval: true, streaming: false)
        return routed == outcome ? shortcut : nil
    }

    var body: some View {
        if let request {
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(LocalizedStringKey(request.titleKey)).font(.caption).foregroundStyle(.secondary)
                        Text(verbatim: request.target).font(.callout.monospaced()).lineLimit(1).truncationMode(.middle)
                    }
                    .frame(maxWidth: 280, alignment: .leading)
                    .padding(.horizontal, 8)
                    Button("Copy", action: onCopy).buttonStyle(.glass)
                    Button("Deny", action: onDeny).buttonStyle(.glass)
                        .keyboardShortcut(Self.shortcut(.deny, composerFocused: composerFocused))
                    Button("Allow Once", action: onAllowOnce).buttonStyle(.glassProminent)
                        .keyboardShortcut(Self.shortcut(.allowOnce, composerFocused: composerFocused))
                }
            }
            .padding(12)
            .accessibilityElement(children: .contain)
        }
    }
}
