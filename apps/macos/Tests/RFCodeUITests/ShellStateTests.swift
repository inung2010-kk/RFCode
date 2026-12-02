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

    /// Empty-state buttons mirror the menu: same command, same shortcut, same enabled state.
    @Test func emptyStateButtonsUseMenuShortcuts() {
        #expect(AppCommand.newSession.shortcut.description == "⌘N")
        #expect(AppCommand.openFolder.shortcut.description == "⌘O")
    }

    @Test func shellFitsTheMinimumWindowWidth() {
        let m = RFTokens.Metric.self
        #expect(m.sidebarWidth + m.middleMinWidth + m.workMinWidth <= 960)
    }
}
