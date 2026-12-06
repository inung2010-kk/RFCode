import SwiftUI

// Redesign A PR 6b-2: read-only diff rows with syntax color (syntax.md §3, §4). Placement in the inspector is
// PR 3 (layout L3, awaiting approval); this is the row model and view only, fed by a unified diff string.

/// One row of a unified diff.
package struct DiffLine: Hashable, Sendable {
    package enum Kind: Hashable, Sendable { case hunk, context, added, deleted }

    package var kind: Kind
    /// Line number in the old file; nil for added rows and hunk headers.
    package var oldNumber: Int?
    /// Line number in the new file; nil for deleted rows and hunk headers.
    package var newNumber: Int?
    /// The code without its leading `+`/`-`/space; for a hunk, the whole `@@ … @@` header.
    package var text: String

    /// Parses the hunks of a unified diff. File headers (`diff`, `index`, `---`, `+++`) and anything before the
    /// first `@@` are skipped; "\ No newline at end of file" is dropped. Numbering follows each hunk header.
    package static func parse(_ diff: String) -> [DiffLine] {
        var out: [DiffLine] = []
        var old = 0, new = 0, inHunk = false
        // `\r\n` is one Character in Swift, so split on any newline rather than "\n".
        for raw in diff.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
            let line = String(raw)
            if line.hasPrefix("@@") {
                guard let (o, n) = hunkStarts(line) else { inHunk = false; continue }
                (old, new, inHunk) = (o, n, true)
                out.append(DiffLine(kind: .hunk, text: line))
                continue
            }
            guard inHunk, let sign = line.first else { continue }
            let body = String(line.dropFirst())
            switch sign {
            case "+": out.append(DiffLine(kind: .added, newNumber: new, text: body)); new += 1
            case "-": out.append(DiffLine(kind: .deleted, oldNumber: old, text: body)); old += 1
            case " ": out.append(DiffLine(kind: .context, oldNumber: old, newNumber: new, text: body)); old += 1; new += 1
            case "\\": continue
            default: inHunk = false  // next file's header
            }
        }
        return out
    }

    /// Largest start line accepted. Diff text comes from the engine or a model (untrusted), so a header must never
    /// crash the parser: with starts capped here, `+= 1` per row can't overflow (GUARD #103 HIGH-1).
    package static let maxStartLine = 10_000_000

    /// `@@ -12,4 +12,6 @@ title` → (12, 12). Counts are optional ("-3 +3"). Malformed or out-of-range → nil.
    private static func hunkStarts(_ header: String) -> (Int, Int)? {
        let parts = header.split(separator: " ")
        guard parts.count >= 3, parts[1].hasPrefix("-"), parts[2].hasPrefix("+"),
              let o = start(parts[1].dropFirst()), let n = start(parts[2].dropFirst()) else { return nil }
        return (o, n)
    }

    /// "12" or "12,4" → 12. Digits only (no sign, no empty parts), at most `maxStartLine`; never traps.
    private static func start(_ range: Substring) -> Int? {
        let fields = range.split(separator: ",", omittingEmptySubsequences: false)
        guard (1...2).contains(fields.count),
              fields.allSatisfy({ !$0.isEmpty && $0.count <= 9 && $0.allSatisfy { ("0"..."9").contains($0) } }),
              let value = fields.first.flatMap({ Int($0) }), value <= maxStartLine else { return nil }
        return value
    }

    /// The `+`/`−` sign shown in the gutter; colored with addInk/deleteInk only (§3.2).
    package var sign: String {
        switch kind {
        case .added: "+"
        case .deleted: "−"
        case .context, .hunk: " "
        }
    }

    package var signColor: Color {
        switch kind {
        case .added: RFTokens.addInk
        case .deleted: RFTokens.deleteInk
        case .context, .hunk: RFTokens.ink3
        }
    }

    /// Row background: diff rows tint `code`; hunk headers sit on `panel` (README §2).
    package var background: Color {
        switch kind {
        case .added: RFTokens.addBackground
        case .deleted: RFTokens.deleteBackground
        case .hunk: RFTokens.panel
        case .context: .clear
        }
    }

    /// VoiceOver prefix so added/deleted never rely on color (§3.3).
    /// Catalog key, shown via `Text(LocalizedStringKey)` like the other app strings.
    package var accessibilityKind: String? {
        switch kind {
        case .added: "Added line"
        case .deleted: "Deleted line"
        case .context, .hunk: nil
        }
    }
}

package enum DiffLineStrings {
    package static let keys = ["Added line", "Deleted line"]
}

/// Read-only diff on an opaque `code` surface. Code text uses syntax colors and `ink` only — never addInk/deleteInk
/// (§3.1). Each row is highlighted on its own, so a block comment spanning rows colors only its first row.
package struct DiffLinesView: View {
    let lines: [DiffLine]
    let language: SyntaxLanguage?
    @Environment(\.colorSchemeContrast) private var contrast

    package init(lines: [DiffLine], language: SyntaxLanguage?) {
        self.lines = lines
        self.language = language
    }

    package var body: some View {
        ScrollView([.horizontal, .vertical]) {
            LazyVStack(alignment: .leading, spacing: 0) {
                // Same text can repeat in a diff; the row index is the identity.
                ForEach(Array(lines.enumerated()), id: \.offset) { _, line in row(line) }
            }
            .font(.system(size: 12, design: .monospaced))
            .textSelection(.enabled)
        }
        .background(RFTokens.code)
    }

    @ViewBuilder private func row(_ line: DiffLine) -> some View {
        if line.kind == .hunk {
            Text(verbatim: line.text)
                .foregroundStyle(RFTokens.ink2)
                .padding(.horizontal, 8).padding(.vertical, 2)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(line.background)
        } else {
            HStack(spacing: 0) {
                gutter(line.oldNumber)
                gutter(line.newNumber)
                Text(verbatim: line.sign).foregroundStyle(line.signColor).frame(width: 16).accessibilityHidden(true)
                Text(SyntaxHighlighter.attributed(SyntaxHighlighter.runs(line.text, language: language),
                                                  increaseContrast: contrast == .increased))
                    .fixedSize()
                    .accessibilityLabel(line.accessibilityKind.map { Text(LocalizedStringKey($0)) } ?? Text(verbatim: ""))
                    .accessibilityValue(Text(verbatim: line.text))
                Spacer(minLength: 0)
            }
            .background(line.background)
        }
    }

    /// Line numbers use ink3 (README §4.3: the mockup's #555 failed contrast).
    private func gutter(_ number: Int?) -> some View {
        Text(verbatim: number.map(String.init) ?? "")
            .foregroundStyle(RFTokens.ink3)
            .frame(width: 40, alignment: .trailing)
            .padding(.trailing, 6)
            .accessibilityHidden(true)
    }
}
