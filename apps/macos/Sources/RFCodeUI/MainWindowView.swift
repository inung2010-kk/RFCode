import SwiftUI
import OSLog

/// Main window: three columns (SPEC v2 §2, SPEC-r2 §1). Sidebar and unified toolbar are system
/// Liquid Glass; the middle column and work area are opaque token surfaces with 1 px lines.
/// Sessions and chat arrive in S5–S7; until then only the empty states exist.
public struct MainWindowView: View {
    private static let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Windowing")

    private let project: ProjectState
    private let connection: ConnectionSummary

    public init(project: ProjectState = .noProject, connection: ConnectionSummary = .none) {
        self.project = project
        self.connection = connection
    }

    public var body: some View {
        NavigationSplitView {
            ShellSidebar(connection: connection)
        } content: {
            ShellMiddleColumn(project: project)
        } detail: {
            ShellWorkArea(project: project, connection: connection)
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        SettingsLink {
                            Label("Settings…", systemImage: "gearshape")
                        }
                        .help("Open Settings (⌘,)")
                    }
                }
        }
        // The system owns the sidebar and toolbar material. Keep the content flat.
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: 960, minHeight: 480)
        .onAppear { Self.logger.info("Main window appeared") }
    }
}

#if DEBUG
#Preview("No project") { MainWindowView() }
#Preview("No sessions") {
    MainWindowView(project: .noSessions(folderName: "sample-project"),
                   connection: .connected(name: "Sample API", model: "sample-model"))
}
#endif
