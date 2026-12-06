import SwiftUI
import Testing
@testable import RFCodeUI

/// Redesign A PR 6b-2: diff row model and the §3 color split. No window.
@Suite struct DiffLinesTests {
    static let sample = """
    diff --git a/A.swift b/A.swift
    index 1111111..2222222 100644
    --- a/A.swift
    +++ b/A.swift
    @@ -10,3 +10,4 @@ struct A {
         let a = 1
    -    func old() {}
    +    func new() {}
    +    // added
         let b = 2
    \\ No newline at end of file
    """

    @Test func parsesKindsAndNumbers() {
        let lines = DiffLine.parse(Self.sample)
        #expect(lines.map(\.kind) == [.hunk, .context, .deleted, .added, .added, .context])
        #expect(lines.map(\.oldNumber) == [nil, 10, 11, nil, nil, 12])
        #expect(lines.map(\.newNumber) == [nil, 10, nil, 11, 12, 13])
        #expect(lines[2].text == "    func old() {}")
        #expect(lines[0].text == "@@ -10,3 +10,4 @@ struct A {")
    }

    @Test func secondHunkAndFileRestartNumbering() {
        let diff = "@@ -1 +1 @@\n-a\n+b\n@@ -40,2 +41,2 @@\n x\ndiff --git a/B b/B\n--- a/B\n+++ b/B\n@@ -5 +5 @@\n-y"
        let lines = DiffLine.parse(diff)
        #expect(lines.map(\.kind) == [.hunk, .deleted, .added, .hunk, .context, .hunk, .deleted])
        #expect(lines[4].oldNumber == 40 && lines[4].newNumber == 41)
        #expect(lines[6].oldNumber == 5)
    }

    @Test func ignoresGarbageAndBadHeaders() {
        #expect(DiffLine.parse("").isEmpty)
        #expect(DiffLine.parse("+not in a hunk\n-nor this").isEmpty)
        #expect(DiffLine.parse("@@ nonsense @@\n+x").isEmpty)
        // A bad header after a good hunk ends that hunk; its rows aren't misnumbered under the old one.
        #expect(DiffLine.parse("@@ -1 +1 @@\n+a\n@@ bad @@\n+b").map(\.text) == ["@@ -1 +1 @@", "a"])
        #expect(DiffLine.parse("@@ -1 +1 @@\r\n+x\r").map(\.text) == ["@@ -1 +1 @@", "x"])
    }

    /// GUARD #103 HIGH-1: untrusted headers never trap — empty starts, missing numbers, or starts near Int.max.
    @Test(arguments: ["@@ - + @@\n+a", "@@ -1 + @@\n+a", "@@ -,1 +1 @@\n+a",
                      "@@ -1 +9223372036854775807 @@\n+a\n+b", "@@ -9223372036854775807 +1 @@\n-a\n-b",
                      "@@ -1 +10000001 @@\n+a", "@@ -+1 +1 @@\n+a", "@@ -1, +1 @@\n+a",
                      "@@ -1,2,3 +1 @@\n+a", "@@ -99999999999999999999 +1 @@\n+a", "@@ -１ +1 @@\n+a"])
    func malformedHeadersAreSkippedWithoutCrashing(diff: String) {
        #expect(DiffLine.parse(diff).isEmpty)
    }

    @Test func largestAcceptedStartStillCounts() {
        let lines = DiffLine.parse("@@ -10000000 +10000000 @@\n-a\n+b\n c")
        #expect(lines.map(\.oldNumber) == [nil, 10_000_000, nil, 10_000_001])
        #expect(lines.map(\.newNumber) == [nil, nil, 10_000_000, 10_000_001])
        // A good hunk after a bad one is still read.
        #expect(DiffLine.parse("@@ - + @@\n+x\n@@ -1 +1 @@\n+y").map(\.text) == ["@@ -1 +1 @@", "y"])
    }

    /// §3: the sign carries add/delete color; code text never uses addInk/deleteInk.
    @Test(arguments: [false, true]) func diffInkOnlyOnTheSign(dark: Bool) throws {
        let lines = DiffLine.parse(Self.sample)
        #expect(lines.map(\.sign) == [" ", " ", "−", "+", "+", " "])
        #expect(lines[2].signColor == RFTokens.deleteInk && lines[3].signColor == RFTokens.addInk)
        #expect(lines[1].signColor == RFTokens.ink3)
        let diffInks = [RFTokens.addInk, RFTokens.deleteInk]
        for line in lines where line.kind != .hunk {
            for run in SyntaxHighlighter.runs(line.text, language: .swift) {
                for ic in [false, true] {
                    #expect(!diffInks.contains(run.role.color(increaseContrast: ic)), "\(run.text)")
                }
            }
        }
    }

    @Test func backgroundsAndVoiceOver() {
        let lines = DiffLine.parse(Self.sample)
        #expect(lines.map(\.background) == [RFTokens.panel, .clear, RFTokens.deleteBackground, RFTokens.addBackground,
                                             RFTokens.addBackground, .clear])
        #expect(lines.map(\.accessibilityKind) == [nil, nil, "Deleted line", "Added line", "Added line", nil])
    }

    @Test func koreanVoiceOverText() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: [String: Any]])
        func ko(_ key: String) -> String? {
            (((strings[key]?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"]
                as? [String: Any])?["value"] as? String
        }
        #expect(ko("Added line") == "추가된 줄")
        #expect(ko("Deleted line") == "삭제된 줄")
    }
}
