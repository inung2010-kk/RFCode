import Testing
@testable import RFCodeUI

@Suite struct AppCommandTests {
    /// PRD §5-5 menu table, items this app defines itself.
    @Test func shortcutsMatchPRD() {
        let prd: [AppCommand: String] = [.newSession: "⌘N", .openFolder: "⌘O", .stopResponse: "⌘.",
                                            .toggleInspector: "⌥⌘I"]
        #expect(Set(AppCommand.allCases) == Set(prd.keys))
        for command in AppCommand.allCases {
            #expect(command.shortcut.description == prd[command], "\(command)")
        }
    }

    @Test func placeholdersAreDisabledInS1a() {
        #expect(AppCommand.allCases.filter(\.isEnabled) == [.toggleInspector])
    }

    @Test func noShortcutCollides() {
        let own = AppCommand.allCases.map(\.shortcut)
        #expect(Set(own).count == own.count)
        let system = Set(AppCommand.systemShortcuts.values)
        #expect(own.allSatisfy { !system.contains($0) })
        #expect(AppCommand.systemShortcuts["Settings…"]?.description == "⌘,")
        #expect(AppCommand.systemShortcuts["Quit"]?.description == "⌘Q")
        #expect(AppCommand.systemShortcuts["Close Window"]?.description == "⌘W")
    }

    @Test func modifierOrderFollowsApple() {
        #expect(ShortcutSpec("s", [.command, .option, .shift, .control]).description == "⌃⌥⇧⌘S")
    }

    /// PRD §5-5 S7 tab order.
    @Test func settingsTabsMatchPRD() {
        #expect(SettingsTab.allCases.map(\.titleKey) == ["Connection", "Models", "Permissions", "General", "About"])
    }
}
