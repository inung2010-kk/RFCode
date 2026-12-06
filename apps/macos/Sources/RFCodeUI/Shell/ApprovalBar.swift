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
/// It is shown only while a request waits; ↩ allows once only then (GUARD #89 LOW-3). The engine wiring is S6.
struct ApprovalBar: View {
    let request: ApprovalRequest?
    var onCopy: () -> Void = {}
    var onDeny: () -> Void = {}
    var onAllowOnce: () -> Void = {}

    /// ↩ is bound to "Allow Once" only while a request waits; with nothing pending there is no bar and no shortcut.
    static func acceptsReturn(_ request: ApprovalRequest?) -> Bool { request != nil }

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
                        .keyboardShortcut(.cancelAction)
                    Button("Allow Once", action: onAllowOnce).buttonStyle(.glassProminent)
                        .keyboardShortcut(Self.acceptsReturn(request) ? .defaultAction : nil)
                }
            }
            .padding(12)
            .accessibilityElement(children: .contain)
        }
    }
}
