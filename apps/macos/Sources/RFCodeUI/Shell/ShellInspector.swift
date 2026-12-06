import SwiftUI

enum InspectorStrings {
    static let keys = ["Toggle Inspector", "Changes", "Toggle Inspector (⌥⌘I)", "No Changes"]
}

/// One changed file for the inspector. S5–S7 fill these from the engine; until then previews use fake data.
public struct ChangedFile: Identifiable, Equatable, Sendable {
    public var id: String { path }
    public let path: String
    public let diff: String

    public init(path: String, diff: String) {
        self.path = path
        self.diff = diff
    }

    var name: String { path.split(separator: "/").last.map(String.init) ?? path }
}

/// Whether the inspector shows (L3). The person's choice (⌥⌘I, toolbar) is kept; a window narrower than
/// `inspectorFoldWidth` only folds it, and it comes back when the window is wide enough again.
struct InspectorPresentation: Equatable {
    var wanted = true
    var windowWidth: CGFloat = RFTokens.Metric.inspectorFoldWidth

    var fits: Bool { windowWidth >= RFTokens.Metric.inspectorFoldWidth }
    var isShown: Bool { wanted && fits }

    /// The binding for `.inspector`. Showing it while folded is ignored (there is no room); hiding it is a choice.
    mutating func setShown(_ shown: Bool) {
        if shown && !fits { return }
        wanted = shown
    }

    mutating func toggle() { setShown(!isShown) }
}

/// L3 inspector: file tabs on `panel` and a read-only diff on `code`. Opaque, never glass (README §3).
struct ShellInspector: View {
    static let surface = RFTokens.code

    let changes: [ChangedFile]
    @State private var selected: ChangedFile.ID?

    /// The tab shown: the chosen one, else the first; a stale choice falls back to the first.
    static func current(_ changes: [ChangedFile], selected: ChangedFile.ID?) -> ChangedFile? {
        changes.first { $0.id == selected } ?? changes.first
    }

    var body: some View {
        VStack(spacing: 0) {
            if let file = Self.current(changes, selected: selected) {
                ScrollView(.horizontal) {
                    HStack(spacing: 2) {
                        ForEach(changes) { change in
                            Button { selected = change.id } label: {
                                Text(verbatim: change.name).lineLimit(1)
                                    .padding(.horizontal, 10).padding(.vertical, 5)
                                    .background(change.id == file.id ? RFTokens.work : .clear, in: .rect(cornerRadius: 6))
                            }
                            .buttonStyle(.plain)
                            .help(Text(verbatim: change.path))
                            .accessibilityAddTraits(change.id == file.id ? .isSelected : [])
                        }
                    }
                    .padding(6)
                }
                .scrollIndicators(.never)
                .background(RFTokens.panel)
                .overlay(alignment: .bottom) { RFTokens.line.frame(height: RFTokens.Metric.hairline) }
                DiffLinesView(lines: DiffLine.parse(file.diff), language: SyntaxLanguage(path: file.path))
            } else {
                ContentUnavailableView("No Changes", systemImage: "doc.on.doc")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(Self.surface)
        .inspectorColumnWidth(min: RFTokens.Metric.inspectorMinWidth, ideal: RFTokens.Metric.inspectorWidth,
                              max: RFTokens.Metric.inspectorMaxWidth)
        .accessibilityLabel(Text("Changes"))
    }
}
