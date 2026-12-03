import AppKit
import SwiftUI
import OSLog

/// Main window: three columns (SPEC v2 §2, SPEC-r2 §1). Sidebar and unified toolbar are system
/// Liquid Glass; the middle column and work area are opaque token surfaces with 1 px lines.
/// Sessions and chat arrive in S5–S7; until then only the empty states exist.
public struct MainWindowView: View {
    private static let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Windowing")

    private let project: ProjectState
    private let connection: ConnectionSummary
    /// S1 is shown until it is answered once with Continue or Later (Quit leaves it for next launch).
    @AppStorage(ConnectionMethod.onboardingDoneKey) private var onboardingDone = false
    @AppStorage(ConnectionMethod.storageKey) private var methodRaw = ""
    @Environment(\.openSettings) private var openSettings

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
        .sheet(isPresented: showsOnboarding) {
            OnboardingSheet(onContinue: { method in
                methodRaw = method.rawValue
                onboardingDone = true
                // The chosen method's form opens in Settings > Connection (S2 and sign-in come later).
                openSettings()
            }, onLater: {
                onboardingDone = true
            }, onQuit: {
                NSApplication.shared.terminate(nil)
            })
            .interactiveDismissDisabled()
        }
        .onAppear { Self.logger.info("Main window appeared") }
    }

    private var showsOnboarding: Binding<Bool> {
        Binding(get: { !onboardingDone && connection == .none }, set: { if !$0 { onboardingDone = true } })
    }
}

#if DEBUG
#Preview("No project") { MainWindowView() }
#Preview("No sessions") {
    MainWindowView(project: .noSessions(folderName: "sample-project"),
                   connection: .connected(name: "Sample API", model: "sample-model"))
}
#endif
