import RFEngineKit
import SwiftUI

/// Settings > Connection (connection-methods mock): the three methods on top, the chosen method's
/// section below. The API key section talks to the engine through `connectionClient` (ADR 0005); with no
/// engine it stays disabled. ChatGPT sign-in is wired with the Codex connection.
struct ConnectionSettingsView: View {
    /// String Catalog keys used only here, so the catalog test covers them.
    nonisolated static let catalogKeys = [
        "Connection Method", "Choose how RF Code reaches a model. You can change this anytime.",
        "API Key Connection", "Base URL", "Model", "Save", "Disconnect",
        "Saving a key needs the RF Code engine, which isn’t running yet.",
        "Plain http sends your key unencrypted. Use https unless this is a local server.",
        "Enter a full http or https URL.", "Couldn’t connect. Check the details and try again.",
        "Connected. The key ends in %@.", "Sent only within this Mac.", "Send your key over plain http?",
        "Send over http", "The key and your prompts travel unencrypted to this address. Anyone on the network path can read them.", "Connected.", "The engine reports a connection error (%@).",
        "Your prompts and files go to this endpoint. Its retention policy applies.", "Use your ChatGPT plan",
        "Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.",
        "Sign-in opens in your default browser.",
        "Tools", "Tool requests ask in RF Code", "Commands and file changes wait for your approval here.", "Always On",
    ]

    @AppStorage(ConnectionMethod.storageKey) private var methodRaw = ""
    @Environment(\.connectionClient) private var client

    private var method: ConnectionMethod? { ConnectionMethod.stored(methodRaw) }

    var body: some View {
        Form {
            Section {
                HStack(alignment: .top, spacing: 10) {
                    ForEach(ConnectionMethod.allCases) { item in
                        MethodCard(method: item, isSelected: method == item, detailKey: item.subtitleKey) {
                            methodRaw = item.rawValue
                        }
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            } header: {
                Text("Connection Method")
                Text("Choose how RF Code reaches a model. You can change this anytime.")
            }
            switch method {
            case .apiKey: ByokSection(client: client)
            case .chatGPT:
                ChatGPTSection(client: client)
                toolLockSection
            case .claudeCode, nil: EmptyView()
            }
        }
        .formStyle(.grouped)
    }

    /// Fixed on: a lock, not a switch (CEO-DECISIONS 3).
    private var toolLockSection: some View {
        Section("Tools") {
            LabeledContent {
                Label("Always On", systemImage: "lock.fill").foregroundStyle(RFTokens.ink2)
            } label: {
                Text("Tool requests ask in RF Code")
                Text("Commands and file changes wait for your approval here.")
            }
        }
    }
}

extension EnvironmentValues {
    /// The running engine's connection requests; nil until the app starts the engine (S2b).
    @Entry var connectionClient: (any ConnectionClient)? = nil
}

/// API key form (connection-methods mock). Nothing here holds the key: it lives in `KeyEntryModel` only
/// until Save, which empties the field before the request leaves.
private struct ByokSection: View {
    @State private var model: ByokConnectionModel
    @State private var confirmingHTTP = false

    init(client: (any ConnectionClient)?) { _model = State(initialValue: ByokConnectionModel(client: client)) }

    var body: some View {
        @Bindable var model = model
        @Bindable var key = model.key
        Section {
            TextField("Base URL", text: $model.baseURL, prompt: Text(verbatim: "https://api.example.com/v1"))
            if model.isLoopbackHTTP {
                Text("Sent only within this Mac.").font(.caption).foregroundStyle(RFTokens.ink2)
            } else if let issue = model.urlIssue {
                Text(issue == .insecure ? "Plain http sends your key unencrypted. Use https unless this is a local server."
                                        : "Enter a full http or https URL.")
                    .font(.caption).foregroundStyle(issue == .insecure ? StatusTone.warn.color : StatusTone.error.color)
            }
            SecureField("API Key", text: $key.field, prompt: Text(verbatim: "sk-…"))
            TextField("Model", text: $model.model)
            HStack {
                statusLine.font(.caption).foregroundStyle(RFTokens.ink2)
                Spacer()
                if model.summary != .none {
                    Button("Disconnect") { Task { await model.disconnect() } }.disabled(!model.canEdit)
                }
                Button("Save") {
                    if model.needsInsecureConfirmation { confirmingHTTP = true } else { Task { await model.save() } }
                }
                .disabled(!model.canSave)
            }
        } header: {
            Text("API Key Connection")
        } footer: {
            Text("Your prompts and files go to this endpoint. Its retention policy applies.")
                .font(.caption).foregroundStyle(RFTokens.ink2)
        }
        .disabled(!model.canEdit)
        .confirmationDialog("Send your key over plain http?", isPresented: $confirmingHTTP) {
            Button("Cancel", role: .cancel) {}.keyboardShortcut(.defaultAction)
            Button("Send over http", role: .destructive) {
                model.confirmInsecure()
                Task { await model.save() }
            }
        } message: {
            Text("The key and your prompts travel unencrypted to this address. Anyone on the network path can read them.")
        }
        .task { await model.refresh() }
    }

    private var statusLine: Text {
        if !model.hasEngine { return Text("Saving a key needs the RF Code engine, which isn’t running yet.") }
        if model.failure != nil { return Text("Couldn’t connect. Check the details and try again.") }
        switch model.summary {
        case .connected:
            if let hint = model.status?.keyHint, !hint.isEmpty { return Text("Connected. The key ends in \(hint).") }
            return Text("Connected.")
        case .failed(_, let code): return Text("The engine reports a connection error (\(code)).")
        default: return Text(verbatim: "")
        }
    }
}

/// ChatGPT plan card (SPEC-r2-chatgpt-status §3): status row, the card or error box, and only the actions
/// that can be pressed. Locked shows one line and no actions. Sign-in is wired with E-C3.
private struct ChatGPTSection: View {
    @State private var model: ChatGPTConnectionModel

    init(client: (any ConnectionClient)?) { _model = State(initialValue: ChatGPTConnectionModel(client: client)) }

    var body: some View {
        let display = ChatGPTDisplay(model.state)
        Section {
            if model.state == .signingIn {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small).accessibilityLabel(Text("Signing in"))
                    if let title = display.titleKey { Text(LocalizedStringKey(title)) }
                }
            } else if let title = display.titleKey {
                VStack(alignment: .leading, spacing: 3) {
                    Text(LocalizedStringKey(title)).fontWeight(display.isAlert || display.detailKey != nil ? .semibold : .regular)
                    if let detail = display.detailKey {
                        Text(LocalizedStringKey(detail)).font(.callout).foregroundStyle(RFTokens.ink2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            let actions = display.visibleActions(canSignIn: model.canSignIn)
            if !actions.isEmpty {
                HStack {
                    Spacer()
                    ForEach(actions, id: \.self) { action in
                        if action.showsBlossom {
                            ContinueWithChatGPTButton { Task { await model.signIn() } }.disabled(!model.isEnabled(action))
                        } else {
                            Button(LocalizedStringKey(action.titleKey)) { if action == .cancel { model.cancelSignIn() } }
                                .disabled(!model.isEnabled(action))
                                .keyboardShortcut(action == display.defaultAction ? .defaultAction : nil)
                        }
                    }
                }
            }
        } header: {
            HStack {
                Text("ChatGPT Plan")
                Spacer()
                ChatGPTStatusLabel(display: display)
            }
        } footer: {
            if display.actions.contains(.continueWithChatGPT) {
                Text("Sign-in opens in your default browser.").font(.caption).foregroundStyle(RFTokens.ink2)
            }
        }
        .task { await model.refresh() }
        // SPEC §5: read the new state once when it changes (this also announces the error box).
        .onChange(of: model.state) { old, new in
            guard old != .loading else { return }  // the first value isn't a change (GUARD #81 LOW-1)
            AccessibilityNotification.Announcement(String(localized: String.LocalizationValue(ChatGPTDisplay(new).rowKey))).post()
        }
    }
}
