import SwiftUI

/// Settings tabs in PRD §5-5 S7 order. Contents arrive in later PRs.
public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case connection = "Connection", models = "Models", permissions = "Permissions", general = "General", about = "About"

    public var id: String { rawValue }
    /// String Catalog key (English source text).
    public var titleKey: String { rawValue }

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
