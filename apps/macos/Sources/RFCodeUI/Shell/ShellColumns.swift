import SwiftUI

/// Sidebar: projects list on system Liquid Glass (NavigationSplitView owns the material), with the
/// connection and Settings rows pinned to the bottom (r2 `nav-foot`).
struct ShellSidebar: View {
    let connection: ConnectionSummary

    var body: some View {
        List {
            Section("Projects") {
                Text("No projects yet")
                    .foregroundStyle(.secondary)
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
        .navigationSplitViewColumnWidth(min: 200, ideal: RFTokens.Metric.sidebarWidth, max: 320)
    }
}

/// Middle column: sessions, files and changes of the open project (opaque `panel` surface).
struct ShellMiddleColumn: View {
    let project: ProjectState

    var body: some View {
        Group {
            switch project {
            case .noProject:
                VStack(spacing: 2) {
                    Text("No project open.")
                    Text("Sessions, files, and changes appear here.")
                }
                .font(.callout)
                .foregroundStyle(RFTokens.ink2)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .padding(.top, 48)
            case .noSessions:
                ContentUnavailableView {
                    Label("No Sessions", systemImage: "bubble.left.and.bubble.right")
                } actions: {
                    CommandButton(.newSession)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(RFTokens.panel)
        .navigationTitle(title)
        .navigationSplitViewColumnWidth(
            min: RFTokens.Metric.middleMinWidth, ideal: RFTokens.Metric.middleWidth, max: 420)
    }

    private var title: String {
        if case .noSessions(let folderName) = project { return folderName }
        return "RF Code"
    }
}

/// Work area before a session is selected (opaque `work` surface) with the status bar under it.
struct ShellWorkArea: View {
    let project: ProjectState
    let connection: ConnectionSummary

    var body: some View {
        Group {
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
                    Label("No Session Selected", systemImage: "doc.text")
                } description: {
                    Text("Start a new session, or pick one from the list.")
                } actions: {
                    CommandButton(.newSession, prominent: true)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(RFTokens.work)
        .safeAreaInset(edge: .bottom, spacing: 0) { ShellStatusBar(connection: connection) }
        .navigationSplitViewColumnWidth(min: RFTokens.Metric.workMinWidth, ideal: 640)
    }
}

/// 24 pt bar under the work area: connection dot and name, current model ("—" when none).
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
