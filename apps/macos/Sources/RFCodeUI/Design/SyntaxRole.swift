import SwiftUI

/// What a run of code text is, for coloring (docs/design/redesign-a/syntax.md §1, §4).
/// A tokenizer (not chosen yet — SWIFT and ARCH decide, §5) produces these; views only map them to a style.
package enum SyntaxRole: CaseIterable, Hashable, Sendable {
    case keyword, string, function, type, comment
    /// Identifiers, numbers, operators, brackets — and everything when the language is unknown or tokenizing
    /// failed: no guessed colors (§4).
    case plain

    /// The color for this run. With Increase Contrast on, every run is `ink`; comments keep only the italics.
    package func color(increaseContrast: Bool) -> Color {
        if increaseContrast { return RFTokens.ink }
        switch self {
        case .keyword: return RFTokens.syntaxKeyword
        case .string: return RFTokens.syntaxString
        case .function: return RFTokens.syntaxFunction
        case .type: return RFTokens.syntaxType
        case .comment: return RFTokens.syntaxComment
        case .plain: return RFTokens.ink
        }
    }

    /// Comments are italic in every mode; weight never changes (keeps line height and column alignment, §4).
    package var isItalic: Bool { self == .comment }
}

package extension Text {
    /// Styles one run of code text. The caller sets the SF Mono font for the whole block.
    func syntax(_ role: SyntaxRole, increaseContrast: Bool) -> Text {
        foregroundStyle(role.color(increaseContrast: increaseContrast)).italic(role.isItalic)
    }
}
