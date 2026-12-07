import SwiftUI

/// Sidebar: the project with its sessions expanded under it (L1), on system Liquid Glass
/// (NavigationSplitView owns the material), with the connection and Settings rows pinned to the bottom.
struct ShellSidebar: View {
    let project: ProjectState
    let connection: ConnectionSummary
    @Binding var selection: SessionRow.ID?
    /// Reports the column's real width so the inspector folds at the right window width (GUARD #123 LOW-2).
    var onWidth: (CGFloat) -> Void = { _ in }
    @State private var expanded = true

    var body: some View {
        List(selection: $selection) {
            Section("Projects") {
                if let folderName = project.folderName {
                    DisclosureGroup(isExpanded: $expanded) {
                        if project.sessions.isEmpty {
                            Text("No Sessions").foregroundStyle(.secondary)
                        }
                        ForEach(project.sessions) { session in
                            Text(verbatim: session.title)
                                .lineLimit(2)
                                .tag(session.id)
                        }
                    } label: {
                        Label { Text(verbatim: folderName) } icon: { Image(systemName: "folder") }
                    }
                } else {
                    Text("No projects yet")
                        .foregroundStyle(.secondary)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                Divider()
                HStack(spacing: 8) {
                    if let tone = connection.tone { StatusDot(tone) }
                    connection.title.lineLimit(1)
                    Spacer(minLength: 8)
                    Text(connection.detail)
                        .font(.caption)
                        .foregroundStyle(RFTokens.ink2)
                        .lineLimit(1)
                }
                .padding(.horizontal, 10)
                .frame(minHeight: 28)
                .accessibilityElement(children: .combine)
                SettingsLink {
                    Label("Settings…", systemImage: "gearshape")
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .padding(.horizontal, 10)
                .frame(minHeight: 28)
                .help("Open Settings (⌘,)")
            }
            .padding(.horizontal, 6)
            .padding(.bottom, 8)
        }
        .navigationSplitViewColumnWidth(min: RFTokens.Metric.sidebarMinWidth, ideal: RFTokens.Metric.sidebarWidth,
                                        max: RFTokens.Metric.sidebarMaxWidth)
        .reportingWidth(onWidth)
    }
}

/// Detail (L2): the selected session's conversation, or an empty state, on the opaque `work` surface.
/// The status bar sits under this and the inspector (L4, MainWindowView). The conversation is S6a; its engine wiring is S6b.
struct ShellWorkArea: View {
    /// Opaque, never glass or clear (GUARD #120 LOW-2; `ShellSurfaceTests` and check-release hold this).
    static let surface = RFTokens.work

    let project: ProjectState
    let session: SessionRow?
    var conversation = ConversationModel()
    var awaitingApproval = false

    var body: some View {
        content
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Self.surface)
            .navigationTitle(Text(verbatim: title))
            .navigationSplitViewColumnWidth(min: RFTokens.Metric.workMinWidth, ideal: 712)
    }

    /// Window title: the session, else the project, else the app name.
    var title: String { session?.title ?? project.folderName ?? "RF Code" }

    @ViewBuilder private var content: some View {
        if session != nil {
            ConversationView(model: conversation, awaitingApproval: awaitingApproval)
        } else {
            switch project {
            case .noProject:
                ContentUnavailableView {
                    Label("Open a Folder to Start", systemImage: "folder")
                } description: {
                    Text("RF Code works inside a folder you trust.")
                } actions: {
                    CommandButton(.openFolder, prominent: true)
                }
            case .noSessions:
                ContentUnavailableView {
                    Label("No Sessions", systemImage: "bubble.left.and.bubble.right")
                } actions: {
                    CommandButton(.newSession, prominent: true)
                }
            case .sessions:
                ContentUnavailableView {
                    Label("No Session Selected", systemImage: "doc.text")
                } description: {
                    Text("Start a new session, or pick one from the list.")
                } actions: {
                    CommandButton(.newSession, prominent: true)
                }
            }
        }
    }
}

/// 24 pt bar under the conversation and the inspector (L4): connection dot and name, current model ("—" when none).
/// Text is ink-2 (7.39:1 light, 8.25:1 dark on `work`); ink-3 stays for placeholders only (SPEC-r2 §2).
struct ShellStatusBar: View {
    let connection: ConnectionSummary

    var body: some View {
        HStack(spacing: 12) {
            HStack(spacing: 6) {
                if let tone = connection.tone { StatusDot(tone) }
                connection.title
            }
            .accessibilityElement(children: .combine)
            Text(verbatim: connection.model ?? "—")
                .accessibilityLabel(connection.model.map { Text(verbatim: $0) } ?? Text("No model"))
            Spacer(minLength: 0)
        }
        .font(.caption)
        .foregroundStyle(RFTokens.ink2)
        .lineLimit(1)
        .padding(.horizontal, 14)
        .frame(height: RFTokens.Metric.statusBarHeight)
        .background(RFTokens.work)
        .overlay(alignment: .top) {
            RFTokens.line.frame(height: RFTokens.Metric.hairline)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Status")
    }
}

/// An empty-state button that runs the same command as the menu item, with its shortcut shown and
/// the same enabled state (S6/S7 turn the commands on).
struct CommandButton: View {
    private let command: AppCommand
    private let prominent: Bool

    /// The menu item's shortcut, shown inside the button.
    var shortcutText: String { command.shortcut.description }

    init(_ command: AppCommand, prominent: Bool = false) {
        self.command = command
        self.prominent = prominent
    }

    var body: some View {
        let button = Button {} label: {
            HStack(spacing: 6) {
                Text(LocalizedStringKey(command.titleKey))
                Text(verbatim: shortcutText).opacity(0.7)
            }
        }
        .disabled(!command.isEnabled)
        .controlSize(.large)
        if prominent {
            button.buttonStyle(.glassProminent)
        } else {
            button.buttonStyle(.glass)
        }
    }
}
