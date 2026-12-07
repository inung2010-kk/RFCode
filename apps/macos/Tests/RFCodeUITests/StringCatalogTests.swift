import Foundation
import Testing
@testable import RFCodeUI

@Suite struct StringCatalogTests {
    /// Every title the code passes as a key exists in the English-source catalog.
    @Test func codeKeysAreInCatalog() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let catalog = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        #expect(catalog["sourceLanguage"] as? String == "en")
        let strings = try #require(catalog["strings"] as? [String: Any])
        let keys = AppCommand.allCases.map(\.titleKey) + SettingsTab.allCases.map(\.titleKey)
            + SettingsTab.allCases.map(\.descriptionKey)
            + ["Sessions", "Settings…", "Open Settings (⌘,)"]
            + ["Session", "No Sessions", "Open a Folder to Start", "RF Code works inside a folder you trust."]
            + ["Do you trust the files in “%@”?", "Connection settings in this folder are always ignored.",
               "This folder has settings that can run programs. RF Code won’t start in it until you trust it.",
               "can run commands", "settings", "Show in Finder", "Don’t Trust", "Trust and Open",
               "Always on. This can’t be turned off."]
            + ["RF Code’s engine stopped unexpectedly.", "Your sessions are saved. Restart the engine to continue.",
               "Report Issue…", "Restart Engine", "Restarting the engine…", "Unavailable until the engine restarts."]
            + ShellStrings.keys + ConnectionStrings.keys
            + ConnectionSettingsView.catalogKeys + ChatGPTDisplay.catalogKeys + WorkTableStrings.keys
            + DiffLineStrings.keys + InspectorStrings.keys + ApprovalStrings.keys + ["Terminal"]
        #expect(Set(keys).subtracting(strings.keys).isEmpty, "missing: \(Set(keys).subtracting(strings.keys))")
    }
}
