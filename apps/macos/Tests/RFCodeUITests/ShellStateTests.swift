import Testing
@testable import RFCodeUI

/// Shell state mapping (SPEC-r2 §1–2, captures-main-5231332/COMPARE.md).
@Suite struct ShellStateTests {
    @Test func noConnectionHasNoColoredDotAndNoModel() {
        let none = ConnectionSummary.none
        #expect(none.tone == nil)
        #expect(none.model == nil)
        #expect(none.detail == "Not connected")
    }

    @Test func statesMapToStatusTones() {
        #expect(ConnectionSummary.connected(name: "Sample", model: "m").tone == .ok)
        #expect(ConnectionSummary.connected(name: "Sample", model: "m").model == "m")
        #expect(ConnectionSummary.restarting(name: "Sample").tone == .warn)
        #expect(ConnectionSummary.stopped(name: "Sample").tone == .error)
        #expect(ConnectionSummary.stopped(name: "Sample").model == nil)
    }

    /// Empty-state buttons show the menu command's own shortcut (GUARD #49 LOW-4: checks the button,
    /// not only `AppCommand`). Shared actions are checked when S6/S7 enable the commands.
    @Test @MainActor func emptyStateButtonsShowTheMenuShortcut() {
        #expect(CommandButton(.newSession).shortcutText == "⌘N")
        #expect(CommandButton(.openFolder, prominent: true).shortcutText == "⌘O")
        #expect(CommandButton(.newSession).shortcutText == AppCommand.newSession.shortcut.description)
    }

    /// L1·L2·L5: two columns, sidebar 248 pt, still inside the 960 pt minimum window.
    @Test func twoColumnsFitTheMinimumWindowWidth() {
        let m = RFTokens.Metric.self
        #expect(m.sidebarWidth == 248)
        #expect(m.sidebarWidth + m.workMinWidth <= 960)
    }

    @Test func sidebarShowsTheProjectAndItsSessions() {
        #expect(ProjectState.noProject.folderName == nil)
        #expect(ProjectState.noProject.sessions.isEmpty)
        #expect(ProjectState.noSessions(folderName: "p").folderName == "p")
        #expect(ProjectState.noSessions(folderName: "p").sessions.isEmpty)
        let rows = [SessionRow(id: "a", title: "A"), SessionRow(id: "b", title: "B")]
        let project = ProjectState.sessions(folderName: "p", rows)
        #expect(project.folderName == "p")
        #expect(project.sessions.map(\.id) == ["a", "b"])
    }

    /// The detail shows the selected session; a stale or missing selection falls back to the empty state.
    @Test func detailFollowsTheSelection() {
        let project = ProjectState.sessions(folderName: "p", [SessionRow(id: "a", title: "A")])
        #expect(project.session("a")?.title == "A")
        #expect(project.session("gone") == nil)
        #expect(project.session(nil) == nil)
        #expect(ProjectState.noSessions(folderName: "p").session("a") == nil)
    }

    @Test @MainActor func windowTitleIsSessionThenProjectThenApp() {
        let rows = [SessionRow(id: "a", title: "A")]
        #expect(ShellWorkArea(project: .noProject, session: nil, connection: .none).title == "RF Code")
        #expect(ShellWorkArea(project: .noSessions(folderName: "p"), session: nil, connection: .none).title == "p")
        #expect(ShellWorkArea(project: .sessions(folderName: "p", rows), session: rows[0], connection: .none).title == "A")
    }
}
