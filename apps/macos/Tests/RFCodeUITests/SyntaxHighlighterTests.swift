import SwiftUI
import Testing
@testable import RFCodeUI

/// Redesign A PR 6b: the light token classifier and its styling (syntax.md §1, §4). No window.
@Suite struct SyntaxHighlighterTests {
    private func roles(_ text: String, _ language: SyntaxLanguage?) -> [(SyntaxRole, String)] {
        SyntaxHighlighter.runs(text, language: language)
            .filter { !$0.text.allSatisfy(\.isWhitespace) }
            .map { ($0.role, $0.text.trimmingCharacters(in: .whitespaces)) }
    }

    private func role(of word: String, in text: String, _ language: SyntaxLanguage) -> SyntaxRole? {
        SyntaxHighlighter.runs(text, language: language).first { $0.text.contains(word) }?.role
    }

    @Test func swiftLine() {
        let text = #"func rename(_ layer: Layer) -> String { return "x" } // done"#
        #expect(role(of: "func", in: text, .swift) == .keyword)
        #expect(role(of: "rename", in: text, .swift) == .function)
        #expect(role(of: "Layer", in: text, .swift) == .type)
        #expect(role(of: "layer", in: text, .swift) == .plain)
        #expect(role(of: "return", in: text, .swift) == .keyword)
        #expect(role(of: "\"x\"", in: text, .swift) == .string)
        #expect(role(of: "// done", in: text, .swift) == .comment)
    }

    @Test func callsAndConstructors() {
        #expect(role(of: "print", in: "print(a)", .swift) == .function)
        #expect(role(of: "print", in: "print (a)", .swift) == .function)
        #expect(role(of: "Foo", in: "Foo(a)", .swift) == .type)
        #expect(role(of: "count", in: "x.count + 1", .swift) == .plain)
        // A declared name is a function even when generics come before "(".
        #expect(role(of: "map", in: "func map<T>(_ f: T)", .swift) == .function)
    }

    @Test func otherLanguages() {
        #expect(role(of: "const", in: "const a = 'q' // c", .typescript) == .keyword)
        #expect(role(of: "'q'", in: "const a = 'q' // c", .typescript) == .string)
        #expect(role(of: "go", in: "fn go() {}", .rust) == .function)
        #expect(role(of: "# c", in: "def go(): # c", .python) == .comment)
        #expect(role(of: "go", in: "def go(): # c", .python) == .function)
        #expect(role(of: "fi", in: "if true; then x; fi", .shell) == .keyword)
    }

    @Test func commentsAndStringsSwallowKeywords() {
        #expect(roles(#"let s = "return // not a comment""#, .swift).map(\.0) == [.keyword, .plain, .string])
        #expect(roles("/* let x */ let", .swift).map(\.0) == [.comment, .keyword])
        #expect(roles(#""a\"b" x"#, .swift).map(\.1) == [#""a\"b""#, "x"])
    }

    /// GUARD #102 LOW-1: Swift `'` is not a string quote; only TS backtick strings run across lines.
    @Test func stringBoundariesByLanguage() {
        #expect(role(of: "a", in: "x = 'a' + b", .swift) == .plain)
        #expect(SyntaxHighlighter.runs("let s = \"a\nb\"", language: .swift).first { $0.text.contains("b") }?.role != .string)
        let ts = SyntaxHighlighter.runs("const s = `a\nb` + c", language: .typescript)
        #expect(ts.first { $0.text.contains("\nb") }?.role == .string)
        #expect(ts.last?.role == .plain)
        #expect(ts.first { $0.text.contains("`") }?.text == "`a\nb`")
    }

    @Test func unterminatedStringStopsAtLineEnd() {
        let runs = SyntaxHighlighter.runs("let s = \"open\nlet t", language: .swift)
        #expect(runs.first { $0.role == .string }?.text == "\"open")
        #expect(runs.map(\.text).joined() == "let s = \"open\nlet t")
        #expect(runs.filter { $0.role == .keyword }.count == 2)
    }

    /// The classifier never changes the text, whatever it's given.
    @Test(arguments: [#"func a() { "x\" }"#, "/* open", "\"", "\\", "é한글 let", "`multi\nline` x", "// x\n", "", "a\n\n"])
    func runsRebuildTheInput(text: String) {
        for language in SyntaxLanguage.allCases + [nil] {
            #expect(SyntaxHighlighter.runs(text, language: language).map(\.text).joined() == text)
        }
    }

    /// §4: unknown language or oversized input → all `ink`, no guessed colors.
    @Test func fallsBackToPlain() {
        #expect(SyntaxHighlighter.runs("func a()", language: nil).map(\.role) == [.plain])
        let big = String(repeating: "let ", count: SyntaxHighlighter.maxLength / 4 + 1)
        #expect(SyntaxHighlighter.runs(big, language: .swift).map(\.role) == [.plain])
    }

    @Test func languageFromTagAndPath() {
        #expect(SyntaxLanguage(path: "Sources/Core/LayerRenamer.swift") == .swift)
        #expect(SyntaxLanguage(path: "engine/src/index.ts") == .typescript)
        #expect(SyntaxLanguage(path: "a.b/Makefile") == nil)
        #expect(SyntaxLanguage(path: "README") == nil)
        #expect(SyntaxLanguage(tag: "Python") == .python)
        #expect(SyntaxLanguage(tag: "json") == nil)
    }

    @Test(arguments: [false, true]) func attributedUsesRoleColorsAndItalics(increaseContrast: Bool) {
        let runs = SyntaxHighlighter.runs("let x // c", language: .swift)
        let text = SyntaxHighlighter.attributed(runs, increaseContrast: increaseContrast)
        #expect(String(text.characters) == "let x // c")
        var start = text.startIndex
        for source in runs {
            let end = text.characters.index(start, offsetBy: source.text.count)
            for run in text[start..<end].runs {
                #expect(run.foregroundColor == source.role.color(increaseContrast: increaseContrast), "\(source.text)")
                #expect((run.inlinePresentationIntent == .emphasized) == (source.role == .comment), "\(source.text)")
            }
            start = end
        }
    }
}
