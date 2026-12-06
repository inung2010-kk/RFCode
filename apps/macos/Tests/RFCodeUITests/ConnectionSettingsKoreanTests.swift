import Foundation
import Testing
@testable import RFCodeUI

/// ko 2/3a: the API key connection settings. Shared shell words ("Model", "Connected") belong to 3/3.
@Suite struct ConnectionSettingsKoreanTests {
    static let keys = [
        "API Key", "API Key Connection", "Always On", "Base URL", "Connection Method", "Save", "Disconnect",
        "Choose how RF Code reaches a model. You can change this anytime.",
        "Commands and file changes wait for your approval here.", "Tool requests ask in RF Code", "Tools",
        "Connected.", "Connected. The key ends in %@.", "Couldn’t connect. Check the details and try again.",
        "Enter a full http or https URL.", "Saving a key needs the RF Code engine, which isn’t running yet.",
        "Plain http sends your key unencrypted. Use https unless this is a local server.",
        "Send your key over plain http?", "Send over http", "Sent only within this Mac.",
        "The key and your prompts travel unencrypted to this address. Anyone on the network path can read them.",
        "The engine reports a connection error (%@).",
        "Your prompts and files go to this endpoint. Its retention policy applies.",
    ]

    private func korean() throws -> [String: String] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        return strings.compactMapValues { entry in
            let unit = (((entry as? [String: Any])?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"]
                as? [String: Any]
            return unit?["state"] as? String == "translated" ? unit?["value"] as? String : nil
        }
    }

    @Test func everySettingsStringHasKorean() throws {
        let ko = try korean()
        for key in Self.keys {
            let value = ko[key]
            #expect(value?.isEmpty == false, "\(key)")
            #expect(value != key, "\(key) left in English")
            // A format key keeps exactly its arguments, or the text breaks at run time.
            #expect(value?.components(separatedBy: "%@").count == key.components(separatedBy: "%@").count, "\(key)")
        }
    }

    /// The plain-http warning must still say what leaks and how: it guards a key on the network.
    @Test func httpWarningKeepsItsMeaning() throws {
        let ko = try korean()
        for key in ["Plain http sends your key unencrypted. Use https unless this is a local server.",
                    "Send your key over plain http?",
                    "The key and your prompts travel unencrypted to this address. Anyone on the network path can read them."] {
            let value = try #require(ko[key])
            #expect(value.contains("http") || value.contains("암호화"), "\(key)")
            #expect(value.contains("키"), "\(key)")
        }
    }
}
