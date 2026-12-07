import Foundation
import SwiftUI

/// A reply split into prose and fenced code (no web view, RF-ENGINE-ARCH-v1 §S6). Prose is inline Markdown;
/// links don't open and images don't load (ATLAS 12-08): both stay as their text.
package enum MarkdownBlock: Hashable, Sendable {
    case prose(String)
    case code(String, language: SyntaxLanguage?)

    /// Splits on ``` fence lines. A fence still open at the end (mid-stream) runs to the end as code.
    package static func parse(_ text: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var lines: [Substring] = []
        var fence: SyntaxLanguage?? = nil   // .some while inside a fence; the inner value is its language
        func flush() {
            let body = lines.joined(separator: "\n")
            if let language = fence { blocks.append(.code(body, language: language)) }
            else if !body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { blocks.append(.prose(body)) }
            lines = []
        }
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            guard trimmed.hasPrefix("```") else { lines.append(line); continue }
            if fence != nil {
                flush()
                fence = nil
            } else {
                flush()
                fence = .some(SyntaxLanguage(tag: String(trimmed.dropFirst(3)).trimmingCharacters(in: .whitespaces)))
            }
        }
        flush()
        return blocks
    }

    /// Inline Markdown with links and images removed; unparsable text shows as written. Raw HTML stays literal.
    package static func inline(_ prose: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace,
                                                              failurePolicy: .returnPartiallyParsedIfPossible)
        guard var text = try? AttributedString(markdown: prose, options: options) else { return AttributedString(prose) }
        for run in text.runs where run.link != nil || run.imageURL != nil {
            text[run.range].link = nil
            text[run.range].imageURL = nil
        }
        return text
    }
}

/// One reply on the opaque conversation surface: prose as selectable text, code in `CodeBlockView`.
struct MarkdownView: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(MarkdownBlock.parse(text).enumerated()), id: \.offset) { _, block in
                switch block {
                case .prose(let prose):
                    Text(MarkdownBlock.inline(prose)).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                case .code(let code, let language):
                    CodeBlockView(code: code, language: language)
                }
            }
        }
    }
}
