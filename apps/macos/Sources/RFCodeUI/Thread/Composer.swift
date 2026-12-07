import SwiftUI

/// The composer under the conversation: an opaque `raise` card (D-OS27). ↩ sends, ⇧↩ breaks the line,
/// ⌘. stops a reply. Keys go through `ConversationKeys.route`, so a waiting approval never takes ↩ or Esc here.
struct Composer: View {
    static let surface = RFTokens.raise
    static let stopKey = KeyboardShortcut(".", modifiers: .command)

    @Bindable var model: ConversationModel
    let awaitingApproval: Bool
    var focus: FocusState<Bool>.Binding
    var onSend: (_ turn: Int, _ prompt: String) -> Void

    var body: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextEditor(text: $model.draft)
                .font(.body)
                .scrollContentBackground(.hidden)
                .frame(minHeight: 22, maxHeight: 160)
                .fixedSize(horizontal: false, vertical: true)
                .focused(focus)
                .accessibilityLabel(Text("Message"))
                .overlay(alignment: .topLeading) {
                    if model.draft.isEmpty {
                        Text("Ask RF Code to change, explain, or run something…")
                            .foregroundStyle(RFTokens.ink2).padding(.leading, 5).allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }
                .onKeyPress(keys: [.return]) { press in
                    handle(press.modifiers.contains(.shift) ? .shiftReturn : .returnKey)
                }
            if model.isStreaming || awaitingApproval {
                Button("Stop Response", systemImage: "stop.fill", action: model.stop)
                    .labelStyle(.iconOnly)
                    .keyboardShortcut(Self.stopKey)
                    .help(Text("Stop Response"))
            } else {
                Button("Send", systemImage: "arrow.up", action: send)
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderedProminent)
                    .disabled(!model.canSend)
                    .help(Text("Send"))
            }
        }
        .padding(10)
        .background(Self.surface, in: .rect(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline))
        .padding(.horizontal, 20).padding(.bottom, 16)
    }

    private func handle(_ key: ConversationKey) -> KeyPress.Result {
        switch ConversationKeys.route(key, composerFocused: true, awaitingApproval: awaitingApproval,
                                      streaming: model.isStreaming) {
        case .send: send(); return .handled
        case .swallow: return .handled
        default: return .ignored
        }
    }

    private func send() {
        if let turn = model.send() { onSend(turn.turn, turn.prompt) }
    }
}
