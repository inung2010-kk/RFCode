import SwiftUI

/// The conversation (L2) on the opaque `work` surface, never see-through (D-OS27): messages, then the composer.
/// While a reply streams the list follows the bottom; scrolling up stops that until the user is back at the end.
struct ConversationView: View {
    static let surface = RFTokens.work
    /// The user's own messages sit in `raise` cards (README §1 token table).
    static let userSurface = RFTokens.raise
    /// How close to the end still counts as "at the bottom", in points.
    static let followSlack: CGFloat = 24

    let model: ConversationModel
    let awaitingApproval: Bool
    var onSend: (_ turn: Int, _ prompt: String) -> Void = { _, _ in }
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var following = true
    @FocusState private var composerFocus: Bool

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 16) {
                    ForEach(model.messages) { message in row(message) }
                }
                .padding(20)
            }
            .scrollPosition($position)
            .onScrollGeometryChange(for: Bool.self) { geometry in
                Self.isNearBottom(contentHeight: geometry.contentSize.height, offsetY: geometry.contentOffset.y,
                                  containerHeight: geometry.containerSize.height)
            } action: { _, atBottom in following = atBottom }
            .onChange(of: model.messages) { if following { position.scrollTo(edge: .bottom) } }
            Composer(model: model, awaitingApproval: awaitingApproval, focus: $composerFocus, onSend: onSend)
        }
        .background(Self.surface)
        .onChange(of: composerFocus) { model.composerFocused = composerFocus }
    }

    static func isNearBottom(contentHeight: CGFloat, offsetY: CGFloat, containerHeight: CGFloat) -> Bool {
        contentHeight - offsetY - containerHeight <= followSlack
    }

    @ViewBuilder private func row(_ message: ChatMessage) -> some View {
        switch message.role {
        case .user:
            Text(verbatim: message.text)
                .textSelection(.enabled)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Self.userSurface, in: .rect(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RFTokens.line, lineWidth: RFTokens.Metric.hairline))
                .frame(maxWidth: .infinity, alignment: .trailing)
        case .agent:
            MarkdownView(text: message.text)
        }
    }
}
