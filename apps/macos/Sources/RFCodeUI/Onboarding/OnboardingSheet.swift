import SwiftUI

/// S1: the first-run sheet (SPEC-r2 §2, r2/shots/onboarding-*). Three methods side by side, nothing
/// preselected. [Quit] left; [Later] and the default button right. Later closes the sheet without a
/// connection (CEO-DECISIONS 5): the window then shows "No connection".
public struct OnboardingSheet: View {
    /// What the default button is for the current choice.
    enum PrimaryAction: Equatable {
        case continueDisabled, continueWith(ConnectionMethod), continueWithChatGPT
    }

    static func primaryAction(for choice: ConnectionMethod?) -> PrimaryAction {
        switch choice {
        case nil: .continueDisabled
        case .chatGPT: .continueWithChatGPT
        case let method?: method.isAvailable ? .continueWith(method) : .continueDisabled
        }
    }

    @State private var choice: ConnectionMethod?
    private let onContinue: (ConnectionMethod) -> Void
    private let onLater: () -> Void
    private let onQuit: () -> Void

    public init(onContinue: @escaping (ConnectionMethod) -> Void, onLater: @escaping () -> Void,
                onQuit: @escaping () -> Void) {
        self.onContinue = onContinue
        self.onLater = onLater
        self.onQuit = onQuit
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Connect RF Code to a Model").font(.title3.weight(.semibold))
                Text("Choose how RF Code reaches a model. You can change this anytime in Settings.")
                    .foregroundStyle(RFTokens.ink2)
            }
            HStack(alignment: .top, spacing: 10) {
                ForEach(ConnectionMethod.allCases) { method in
                    MethodCard(method: method, isSelected: choice == method, detailKey: method.summaryKey) {
                        choice = method
                    }
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            VStack(alignment: .leading, spacing: 4) {
                Text(LocalizedStringKey(choice?.nextStepKey ?? "Choose one to continue."))
                Text("Your prompts and files go to the provider you choose. Their policies apply.")
            }
            .font(.caption)
            .foregroundStyle(RFTokens.ink2)
            HStack {
                Button("Quit", action: onQuit)
                Spacer()
                Button("Later", action: onLater).keyboardShortcut(.cancelAction)
                primaryButton
            }
            .controlSize(.large)
            .padding(.top, 4)
        }
        .padding(22)
        .frame(width: 700)
    }

    @ViewBuilder private var primaryButton: some View {
        switch Self.primaryAction(for: choice) {
        case .continueWithChatGPT:
            ContinueWithChatGPTButton { onContinue(.chatGPT) }.keyboardShortcut(.defaultAction)
        case .continueWith(let method):
            Button("Continue") { onContinue(method) }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut(.defaultAction)
        case .continueDisabled:
            Button("Continue") {}.buttonStyle(.borderedProminent).disabled(true)
        }
    }
}

#if DEBUG
#Preview { OnboardingSheet(onContinue: { _ in }, onLater: {}, onQuit: {}) }
#endif
