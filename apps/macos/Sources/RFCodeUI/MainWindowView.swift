import AppKit
import SwiftUI
import OSLog

/// Main window: two columns (redesign-a README §5 L1·L2, CEO 12-06). The sidebar lists the project with its
/// sessions; the detail holds the conversation. Sidebar and unified toolbar are system Liquid Glass; the
/// detail is an opaque token surface. The conversation is S6a; the engine turn is S6b.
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
    @State private var columns = NavigationSplitViewVisibility.all
    @State private var sidebarWidth = RFTokens.Metric.sidebarWidth
    @State private var conversation = ConversationModel()
    private let changes: [ChangedFile]
    private let approval: ApprovalRequest?

    public init(project: ProjectState = .noProject, connection: ConnectionSummary = .none, changes: [ChangedFile] = [],
                approval: ApprovalRequest? = nil) {
        self.project = project
        self.connection = connection
        self.changes = changes
        self.approval = approval
    }

    public var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            ShellSidebar(project: project, connection: connection, selection: $selection) { sidebarWidth = $0 }
                .toolbar {
                    // L6 left: the system adds the sidebar toggle; New Session sits beside it.
                    ToolbarItem(placement: .navigation) {
                        Button {} label: { Label("New Session", systemImage: "square.and.pencil") }
                            .disabled(!ShellToolbarItem.newSession.isEnabled(inspectorFits: inspector.fits))
                            .help(Text(verbatim: AppCommand.newSession.shortcut.description))
                    }
                }
        } detail: {
            ShellWorkArea(project: project, session: project.session(selection), conversation: conversation,
                          awaitingApproval: approval != nil)
                .overlay(alignment: .bottom) { 
                    ApprovalBar(request: approval, composerFocused: conversation.composerFocused)
                        .padding(.bottom, ApprovalBar.composerClearance)
                }
                .inspector(isPresented: Binding(get: { inspector.isShown }, set: { inspector.systemSet($0) })) {
                    ShellInspector(changes: changes)
                }
                // L4: one status bar under the conversation and the inspector (not the sidebar).
                .safeAreaInset(edge: .bottom, spacing: 0) { ShellStatusBar(connection: connection) }
                // L6 right: Terminal, Changes. Settings opens from the sidebar row and ⌘, (no toolbar button).
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Button {} label: { Label("Terminal", systemImage: "terminal") }
                            .disabled(!ShellToolbarItem.terminal.isEnabled(inspectorFits: inspector.fits))
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Button { inspector.toggle() } label: {
                            Label("Changes", systemImage: "sidebar.right")
                        }
                        .disabled(!ShellToolbarItem.changes.isEnabled(inspectorFits: inspector.fits))
                        .help(Text("Toggle Inspector (⌥⌘I)"))
                    }
                }
                .focusedSceneValue(\.toggleInspector,
                                   inspector.fits ? InspectorToggle(window: windowID) { inspector.toggle() } : nil)
        }
        // The system owns the sidebar and toolbar material. Keep the content flat.
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: RFTokens.Metric.windowMinWidth, minHeight: 480)
        .reportingWidth { inspector.windowWidth = $0 }
        .onChange(of: sidebarWidth, initial: true) { inspector.sidebarChanged(columns, measured: sidebarWidth) }
        .onChange(of: columns) { inspector.sidebarChanged(columns, measured: sidebarWidth) }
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
    ], approval: ApprovalRequest(kind: .runCommand, target: "swift test"))
}
#endif
