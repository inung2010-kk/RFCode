import SwiftUI

/// Settings > Connection (connection-methods mock): the three methods on top, the chosen method's
/// section below. Replaces the "future update" placeholder. No real provider is called here: saving a
/// key and ChatGPT sign-in are wired when the engine side lands, until then their buttons are disabled.
struct ConnectionSettingsView: View {
    /// String Catalog keys used only here, so the catalog test covers them.
    nonisolated static let catalogKeys = [
        "Connection Method", "Choose how RF Code reaches a model. You can change this anytime.",
        "API Key Connection", "Base URL", "Model", "Stored in your Keychain after you save.",
        "Check the connection to choose a model.", "Save", "Saving a key needs the RF Code engine, which isn’t running yet.",
        "Your prompts and files go to this endpoint. Its retention policy applies.", "Use your ChatGPT plan",
        "Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.",
        "Sign-in opens in your default browser.", "ChatGPT sign-in arrives with the Codex connection.",
        "Tools", "Tool requests ask in RF Code", "Commands and file changes wait for your approval here.", "Always On",
    ]

    @AppStorage(ConnectionMethod.storageKey) private var methodRaw = ""
    @State private var baseURL = ""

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
            case .apiKey: apiKeySection
            case .chatGPT:
                chatGPTSection
                toolLockSection
            case .claudeCode, nil: EmptyView()
            }
        }
        .formStyle(.grouped)
    }

    private var apiKeySection: some View {
        Section {
            TextField("Base URL", text: $baseURL, prompt: Text(verbatim: "https://api.example.com/v1"))
            // Holds nothing until saving is wired through KeyEntryModel (no key is kept in this view).
            SecureField("API Key", text: .constant(""), prompt: Text(verbatim: "sk-…"))
                .disabled(true)
            Picker("Model", selection: .constant("")) {
                Text("Check the connection to choose a model.").tag("")
            }
            .disabled(true)
            HStack {
                Text("Saving a key needs the RF Code engine, which isn’t running yet.")
                    .font(.caption).foregroundStyle(RFTokens.ink2)
                Spacer()
                Button("Save") {}.disabled(true)
            }
        } header: {
            Text("API Key Connection")
        } footer: {
            VStack(alignment: .leading, spacing: 2) {
                Text("Stored in your Keychain after you save.")
                Text("Your prompts and files go to this endpoint. Its retention policy applies.")
            }
            .font(.caption).foregroundStyle(RFTokens.ink2)
        }
    }

    private var chatGPTSection: some View {
        Section {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Use your ChatGPT plan").fontWeight(.semibold)
                    Text("Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.")
                        .font(.callout).foregroundStyle(RFTokens.ink2)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 8)
                ContinueWithChatGPTButton(action: nil)
                    .help("ChatGPT sign-in arrives with the Codex connection.")
            }
        } header: {
            Text("ChatGPT Plan")
        } footer: {
            Text("Sign-in opens in your default browser.").font(.caption).foregroundStyle(RFTokens.ink2)
        }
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
