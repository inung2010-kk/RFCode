import SwiftUI

/// Settings tabs in PRD §5-5 S7 order. Contents arrive in later PRs.
public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case connection, models, permissions, general, about

    public var id: String { rawValue }

    public var titleKey: String {
        switch self {
        case .connection: "Connection"
        case .models: "Models"
        case .permissions: "Permissions"
        case .general: "General"
        case .about: "About"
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
    public init() {}

    public var body: some View {
        TabView {
            ForEach(SettingsTab.allCases) { tab in
                ContentUnavailableView(LocalizedStringKey(tab.titleKey), systemImage: tab.systemImage)
                    .tabItem { Label(LocalizedStringKey(tab.titleKey), systemImage: tab.systemImage) }
                    .tag(tab)
            }
        }
        .frame(width: 520, height: 360)
    }
}
