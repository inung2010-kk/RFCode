import SwiftUI

// Redesign A PR 6b (docs/design/redesign-a/syntax.md §4): a light token classifier for code text. No external
// dependency, no grammar files. It only splits text into SyntaxRole runs; it never changes the text.
// Unknown language, oversized input, or anything it can't classify → `.plain` (ink), never a guessed color.

/// Languages the classifier knows. Anything else is shown in `ink` only.
package enum SyntaxLanguage: Hashable, Sendable, CaseIterable {
    case swift, typescript, rust, python, shell

    /// From a file extension ("swift", "ts") or a Markdown fence tag ("swift", "typescript", "sh").
    package init?(tag: String) {
        switch tag.lowercased() {
        case "swift": self = .swift
        case "ts", "tsx", "typescript", "js", "jsx", "mjs", "cjs", "javascript": self = .typescript
        case "rs", "rust": self = .rust
        case "py", "python": self = .python
        case "sh", "bash", "zsh", "shell": self = .shell
        default: return nil
        }
    }

    /// From a project-relative path; `nil` when the extension isn't known.
    package init?(path: String) {
        guard let dot = path.lastIndex(of: "."), !path[dot...].contains("/") else { return nil }
        self.init(tag: String(path[path.index(after: dot)...]))
    }

    var keywords: Set<String> {
        switch self {
        case .swift: [
            "actor", "any", "as", "async", "await", "break", "case", "catch", "class", "continue", "default", "defer",
            "do", "else", "enum", "extension", "false", "fileprivate", "for", "func", "guard", "if", "import", "in",
            "init", "inout", "internal", "is", "let", "nil", "open", "package", "private", "protocol", "public",
            "repeat", "return", "self", "Self", "some", "static", "struct", "super", "switch", "throw", "throws",
            "true", "try", "typealias", "var", "where", "while"]
        case .typescript: [
            "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do",
            "else", "enum", "export", "extends", "false", "finally", "for", "from", "function", "if", "implements",
            "import", "in", "instanceof", "interface", "let", "new", "null", "of", "private", "public", "readonly",
            "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined",
            "var", "void", "while", "yield"]
        case .rust: [
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false",
            "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
            "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while"]
        case .python: [
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
            "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None",
            "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with", "yield"]
        case .shell: [
            "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local",
            "return", "then", "until", "while"]
        }
    }

    /// The keyword after which the next identifier is a declared function name.
    var functionIntroducers: Set<String> {
        switch self {
        case .swift: ["func"]
        case .typescript: ["function"]
        case .rust: ["fn"]
        case .python: ["def"]
        case .shell: ["function"]
        }
    }

    var lineComment: String { self == .python || self == .shell ? "#" : "//" }
    var hasBlockComments: Bool { self != .python && self != .shell }
    /// Quote characters that open a string. Swift and Rust use `'` for other things (lifetimes, chars), so not there.
    var quotes: Set<Character> {
        switch self {
        case .swift: ["\""]
        case .rust: ["\""]
        case .typescript: ["\"", "'", "`"]
        case .python, .shell: ["\"", "'"]
        }
    }
    /// Swift/Rust/TS/Python types are capitalized by convention; shell has no types.
    var capitalizedIsType: Bool { self != .shell }
}

/// One classified piece of the input. Concatenating every `text` gives back the input exactly.
package struct SyntaxRun: Hashable, Sendable {
    package var role: SyntaxRole
    package var text: String
}

package enum SyntaxHighlighter {
    /// Bigger inputs are shown in `ink` rather than stalling the main thread on a huge paste.
    package static let maxLength = 100_000

    package static func runs(_ text: String, language: SyntaxLanguage?) -> [SyntaxRun] {
        guard let language, !text.isEmpty, text.utf16.count <= maxLength else {
            return text.isEmpty ? [] : [SyntaxRun(role: .plain, text: text)]
        }
        let chars = Array(text)
        var out: [SyntaxRun] = []
        var i = 0
        var expectFunctionName = false

        func emit(_ role: SyntaxRole, _ end: Int) {
            let piece = String(chars[i..<end])
            if let last = out.last, last.role == role { out[out.count - 1].text += piece } else { out.append(.init(role: role, text: piece)) }
            i = end
        }
        func starts(_ s: String, at k: Int) -> Bool {
            let p = Array(s)
            return k + p.count <= chars.count && Array(chars[k..<(k + p.count)]) == p
        }

        while i < chars.count {
            let c = chars[i]
            if starts(language.lineComment, at: i) {
                var j = i
                while j < chars.count, chars[j] != "\n" { j += 1 }
                emit(.comment, j)
            } else if language.hasBlockComments, starts("/*", at: i) {
                var j = i + 2
                while j < chars.count, !starts("*/", at: j) { j += 1 }
                emit(.comment, min(j + 2, chars.count))
            } else if language.quotes.contains(c) {
                // Ends at the matching quote; a backslash escapes one character. Unterminated: stop at line end
                // (backtick strings may span lines).
                var j = i + 1
                while j < chars.count, chars[j] != c, c == "`" || chars[j] != "\n" { j += chars[j] == "\\" ? 2 : 1 }
                emit(.string, j < chars.count && chars[j] == c ? j + 1 : min(j, chars.count))
            } else if c.isLetter || c == "_" {
                var j = i
                while j < chars.count, chars[j].isLetter || chars[j].isNumber || chars[j] == "_" { j += 1 }
                let word = String(chars[i..<j])
                var k = j
                while k < chars.count, chars[k] == " " { k += 1 }
                let role: SyntaxRole
                if language.keywords.contains(word) {
                    role = .keyword
                } else if expectFunctionName || (k < chars.count && chars[k] == "(") {
                    role = word.first!.isUppercase && language.capitalizedIsType ? .type : .function
                } else if word.first!.isUppercase && language.capitalizedIsType {
                    role = .type
                } else {
                    role = .plain
                }
                expectFunctionName = language.functionIntroducers.contains(word)
                emit(role, j)
            } else {
                // Numbers, operators, brackets, whitespace: plain. Whitespace keeps a pending `func` name.
                if !c.isWhitespace { expectFunctionName = false }
                emit(.plain, i + 1)
            }
        }
        return out
    }

    /// Styled text for a run list. Increase Contrast → every run is `ink`; comments stay italic (§4).
    package static func attributed(_ runs: [SyntaxRun], increaseContrast: Bool) -> AttributedString {
        var result = AttributedString()
        for run in runs {
            var piece = AttributedString(run.text)
            piece.foregroundColor = run.role.color(increaseContrast: increaseContrast)
            if run.role.isItalic { piece.inlinePresentationIntent = .emphasized }
            result += piece
        }
        return result
    }
}

/// A code block inside a conversation (syntax.md §4): opaque `code` card, SF Mono, selectable, colored by role.
package struct CodeBlockView: View {
    let code: String
    let language: SyntaxLanguage?
    @Environment(\.colorSchemeContrast) private var contrast

    package init(code: String, language: SyntaxLanguage?) {
        self.code = code
        self.language = language
    }

    package var body: some View {
        ScrollView(.horizontal) {
            Text(SyntaxHighlighter.attributed(SyntaxHighlighter.runs(code, language: language),
                                              increaseContrast: contrast == .increased))
                .font(.system(size: 12, design: .monospaced))
                .fixedSize(horizontal: true, vertical: false)
                .textSelection(.enabled)
                .padding(12)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RFTokens.code)
        .clipShape(.rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline))
    }
}
