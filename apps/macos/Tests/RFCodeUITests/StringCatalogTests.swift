import Foundation
import Testing
@testable import RFCodeUI

@Suite struct StringCatalogTests {
    private func catalog() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Resources/Localizable.xcstrings")
        let object = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        return try #require(object as? [String: Any])
    }

    @Test func sourceLanguageIsEnglish() throws {
        #expect(try catalog()["sourceLanguage"] as? String == "en")
    }

    /// Every title the code passes as a key exists in the catalog with an English value.
    @Test func codeKeysAreInCatalog() throws {
        let strings = try #require(try catalog()["strings"] as? [String: Any])
        let keys = AppCommand.allCases.map(\.titleKey) + SettingsTab.allCases.map(\.titleKey)
            + ["Session", "No Sessions", "Open a Folder to Start", "RF Code works inside a folder you trust."]
        for key in keys {
            let entry = strings[key] as? [String: Any]
            let en = (entry?["localizations"] as? [String: Any])?["en"] as? [String: Any]
            let value = (en?["stringUnit"] as? [String: Any])?["value"] as? String
            #expect(value?.isEmpty == false, "missing: \(key)")
        }
    }
}
