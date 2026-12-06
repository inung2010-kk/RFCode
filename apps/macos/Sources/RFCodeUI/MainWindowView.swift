import AppKit
import SwiftUI
import OSLog

/// Main window: two columns (redesign-a README §5 L1·L2, CEO 12-06). The sidebar lists the project with its
/// sessions; the detail holds the conversation. Sidebar and unified toolbar are system Liquid Glass; the
/// detail is an opaque token surface. Real sessions and chat arrive in S5–S7.
public struct MainWindowView: View {
    private static let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Windowing")

    private let project: ProjectState
    private let connection: ConnectionSummary
    /// S1 is shown until it is answered once with Continue or Later (Quit leaves it for next launch).
    @AppStorage(ConnectionMethod.onboardingDoneKey) private var onboardingDone = false
    @AppStorage(ConnectionMethod.storageKey) private var methodRaw = ""
    @Environment(\.openSettings) private var openSettings
    @State private var selection: SessionRow.ID?
    @State private var inspector = InspectorPresentation()
    @State private var windowID = UUID()
    private let changes: [ChangedFile]

    public init(project: ProjectState = .noProject, connection: ConnectionSummary = .none, changes: [ChangedFile] = []) {
        self.project = project
        self.connection = connection
        self.changes = changes
    }

    public var body: some View {
        NavigationSplitView {
            ShellSidebar(project: project, connection: connection, selection: $selection)
        } detail: {
            ShellWorkArea(project: project, session: project.session(selection))
                .inspector(isPresented: Binding(get: { inspector.isShown }, set: { inspector.setShown($0) })) {
                    ShellInspector(changes: changes)
                }
                // L4: one status bar under the conversation and the inspector (not the sidebar).
                .safeAreaInset(edge: .bottom, spacing: 0) { ShellStatusBar(connection: connection) }
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        SettingsLink {
                            Label("Settings…", systemImage: "gearshape")
                        }
                        .help("Open Settings (⌘,)")
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Button { inspector.toggle() } label: {
                            Label("Changes", systemImage: "sidebar.right")
                        }
                        .disabled(!inspector.fits)
                        .help(Text("Toggle Inspector (⌥⌘I)"))
                    }
                }
                .focusedSceneValue(\.toggleInspector,
                                   inspector.fits ? InspectorToggle(window: windowID) { inspector.toggle() } : nil)
        }
        // The system owns the sidebar and toolbar material. Keep the content flat.
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: RFTokens.Metric.windowMinWidth, minHeight: 480)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { inspector.windowWidth = $0 }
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
#Preview("Sessions") {
    MainWindowView(project: .sessions(folderName: "sample-project", [
        SessionRow(id: "a", title: "Sample session with a title long enough to wrap onto a second line"),
        SessionRow(id: "b", title: "Second sample session"),
    ]), changes: [
        ChangedFile(path: "Sources/Sample.swift", diff: "@@ -1,2 +1,2 @@\n let a = 1\n-let b = 2\n+let b = 3"),
        ChangedFile(path: "README.md", diff: "@@ -1 +1 @@\n-Sample\n+Sample text"),
    ])
}
#endif
