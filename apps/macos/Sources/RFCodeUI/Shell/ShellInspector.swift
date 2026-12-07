import SwiftUI

enum InspectorStrings {
    static let keys = ["Toggle Inspector", "Changes", "Toggle Inspector (⌥⌘I)", "No Changes"]
}

extension View {
    /// Hands this view's width on as it changes. Used for the window and the sidebar (inspector folding).
    func reportingWidth(_ action: @escaping (CGFloat) -> Void) -> some View {
        onGeometryChange(for: CGFloat.self) { $0.size.width } action: { action($0) }
    }
}

/// L6 toolbar buttons and when they work (GUARD #125 LOW-3). New Session turns on with S6, Terminal with S7.
enum ShellToolbarItem: CaseIterable {
    case newSession, terminal, changes

    func isEnabled(inspectorFits: Bool) -> Bool {
        switch self {
        case .newSession: AppCommand.newSession.isEnabled
        case .terminal: false
        case .changes: inspectorFits
        }
    }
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

/// Whether the inspector shows (L3). The person's choice (`wanted`) changes only through `toggle()` (⌥⌘I,
/// toolbar). A window too narrow for sidebar + conversation + inspector folds it; it comes back when there is room.
struct InspectorPresentation: Equatable {
    var wanted = true
    var windowWidth: CGFloat = RFTokens.Metric.inspectorFoldWidth
    /// The sidebar as it is now (measured; 0 while hidden), not the 248 pt default (GUARD #123 LOW-2).
    var sidebarWidth: CGFloat = RFTokens.Metric.sidebarWidth

    var foldWidth: CGFloat { sidebarWidth + RFTokens.Metric.workMinWidth + RFTokens.Metric.inspectorMinWidth }
    var fits: Bool { windowWidth >= foldWidth }
    var isShown: Bool { wanted && fits }

    /// The sidebar wiring in one place (GUARD #125 LOW-2): measured width, or none while the sidebar is hidden.
    mutating func sidebarChanged(_ columns: NavigationSplitViewVisibility, measured: CGFloat) {
        sidebarWidth = columns == .detailOnly ? 0 : measured
    }

    mutating func toggle() {
        guard fits else { return }
        wanted = !isShown
    }

    /// The `.inspector` binding's setter. The system may write `false` when it runs out of room; that is not the
    /// person's choice, so it never clears `wanted`. Only a `true` with room counts.
    mutating func systemSet(_ shown: Bool) {
        if shown && fits { wanted = true }
    }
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
