import Foundation
import SwiftUI
import Testing
@testable import RFCodeUI

/// Redesign A PR 4: the work table and (PR 4a) (README §1, §3, §4.8). No engine.
@Suite struct WorkTableTests {
    private let items = [
        WorkItem(id: 0, action: .read(lines: 48), path: "Sources/Core/LayerRenamer.swift"),
        WorkItem(id: 1, action: .read(lines: 112), path: "Sources/Tokens/Tokens.swift"),
        WorkItem(id: 2, action: .edited(added: 14, removed: 4), path: "Sources/Core/LayerRenamer.swift"),
        WorkItem(id: 3, action: .edited(added: 22, removed: 0), path: "Tests/CoreTests/LayerRenamerTests.swift"),
    ]

    @Test func headerCountsDistinctFiles() {
        #expect(WorkTableModel(items).fileCount == 3)
        #expect(WorkTableModel(items).items.map(\.id) == [0, 1, 2, 3])
        #expect(WorkTableModel([]).isEmpty && WorkTableModel([]).fileCount == 0)
    }

    @Test func actionKeys() {
        #expect(items.map(\.actionKey) == ["Read", "Read", "Edited", "Edited"])
    }

    // MARK: Strings

    private func catalog() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try #require(root["strings"] as? [String: Any])
    }

    private func localization(_ key: String, _ lang: String, in strings: [String: Any]) -> [String: Any]? {
        ((strings[key] as? [String: Any])?["localizations"] as? [String: Any])?[lang] as? [String: Any]
    }

    @Test func everyKeyHasKoreanWithSameArguments() throws {
        let strings = try catalog()
        for key in WorkTableStrings.keys {
            let unit = localization(key, "ko", in: strings)?["stringUnit"] as? [String: Any]
            let value = try #require(unit?["value"] as? String, "\(key)")
            #expect(unit?["state"] as? String == "translated", "\(key)")
            #expect(value.components(separatedBy: "%lld").count == key.components(separatedBy: "%lld").count, "\(key)")
        }
    }

    /// "1 files" never shows: every English count with a noun has a singular form.
    @Test func englishCountsHaveSingular() throws {
        let strings = try catalog()
        for key in ["%lld files", "%lld lines", "%lld lines added", "%lld lines removed"] {
            let plural = (localization(key, "en", in: strings)?["variations"] as? [String: Any])?["plural"] as? [String: Any]
            let one = ((plural?["one"] as? [String: Any])?["stringUnit"] as? [String: Any])?["value"] as? String
            #expect(one != nil && !(one ?? "").contains("files") && !(one ?? "").contains("lines"), "\(key)")
        }
    }
}
