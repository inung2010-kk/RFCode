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

    @Test func shellFitsTheMinimumWindowWidth() {
        let m = RFTokens.Metric.self
        #expect(m.sidebarWidth + m.middleMinWidth + m.workMinWidth <= 960)
    }
}
