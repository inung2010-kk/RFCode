import SwiftUI
import OSLog

/// Settings tabs in PRD §5-5 S7 order. Contents arrive in later PRs.
public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case connection = "Connection", models = "Models", permissions = "Permissions", general = "General", about = "About"

    public var id: String { rawValue }
    /// String Catalog key (English source text).
    public var titleKey: String { rawValue }

    public var descriptionKey: String {
        switch self {
        case .connection: "Choose how RF Code reaches a model. You can change this anytime."
        case .models: "Model selection will be available after connecting a provider."
        case .permissions: "Folder access controls will appear here when workspaces are available."
        case .general: "App preferences will be available in a future update."
        case .about: "RF Code is a native macOS workspace for coding with AI."
        }
    }

    public var systemImage: String {
        switch self {
        case .connection: "network"
        case .models: "cpu"
        case .permissions: "checkmark.shield"
        case .general: "gearshape"
        case .about: "info.circle"
        }
    }
}

public struct SettingsView: View {
    @State private var selection: SettingsTab = .connection
    private static let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Settings")

    public init() {}

    public var body: some View {
        TabView(selection: $selection) {
            ForEach(SettingsTab.allCases) { tab in
                Group {
                    if tab == .connection {
                        ConnectionSettingsView()
                    } else {
                        placeholder(for: tab)
                    }
                }
                .tabItem { Label(LocalizedStringKey(tab.titleKey), systemImage: tab.systemImage) }
                .tag(tab)
            }
        }
        .frame(width: 680, height: 560)
        .onAppear { Self.logger.info("Settings appeared") }
        .onChange(of: selection) { _, tab in
            Self.logger.info("Selected settings tab: \(tab.rawValue, privacy: .public)")
        }
    }

    private func placeholder(for tab: SettingsTab) -> some View {
        ContentUnavailableView {
            Label(LocalizedStringKey(tab.titleKey), systemImage: tab.systemImage)
        } description: {
            Text(LocalizedStringKey(tab.descriptionKey))
        }
    }
}
