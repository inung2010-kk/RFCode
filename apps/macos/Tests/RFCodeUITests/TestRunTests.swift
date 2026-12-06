import Foundation
import Testing
@testable import RFCodeUI

/// Redesign A PR 4b: the test result block model (README §1, §3). No engine.
@Suite struct TestRunTests {
    @Test func allPassedIsOk() {
        let run = TestRunModel(command: "swift test --filter LayerRenamerTests",
                               cases: ["a", "b", "c", "d"].map { .init($0, passed: true) })
        #expect(run.passedCount == 4 && run.failedCount == 0)
        #expect(run.tone == .ok && run.systemImage == "checkmark")
    }

    @Test func anyFailureIsErrorAndListedFirst() {
        let run = TestRunModel(command: "swift test", cases: [.init("a", passed: true), .init("b", passed: false),
                                                              .init("c", passed: true), .init("d", passed: false)])
        #expect(run.passedCount == 2 && run.failedCount == 2)
        #expect(run.tone == .error && run.systemImage == "xmark")
        #expect(run.orderedCases.map(\.name) == ["b", "d", "a", "c"])
    }

    @Test func emptyRunIsNotOk() {
        let run = TestRunModel(command: "swift test --filter Nothing", cases: [])
        #expect(run.tone == .warn && run.systemImage == "exclamationmark.triangle")
    }

    /// Every key exists and its Korean keeps the count argument.
    @Test func everyKeyIsInCatalogWithKorean() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        for key in TestRunStrings.keys {
            let unit = (((strings[key] as? [String: Any])?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"]
                as? [String: Any]
            let value = try #require(unit?["value"] as? String, "\(key)")
            #expect(value.components(separatedBy: "%lld").count == key.components(separatedBy: "%lld").count, "\(key)")
        }
    }
}
