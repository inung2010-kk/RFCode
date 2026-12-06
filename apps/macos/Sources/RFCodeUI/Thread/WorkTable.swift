import SwiftUI

// Redesign A §1/§3/§4.8 (docs/design/redesign-a/README.md, PR 4a): the work table inside a conversation.
// View and model only — no engine wiring yet, callers pass finished values. The test result block is PR 4b.

/// One thing the agent did to a file, shown as one 30 pt row: action · path · count.
package struct WorkItem: Identifiable, Hashable, Sendable {
    package enum Action: Hashable, Sendable {
        /// Read `lines` lines of the file.
        case read(lines: Int)
        /// Changed the file: lines added and removed (either may be 0).
        case edited(added: Int, removed: Int)
    }

    package let id: Int
    package let action: Action
    /// Project-relative path, as the engine reports it. Shown in monospace, the leading part elided.
    package let path: String

    package init(id: Int, action: Action, path: String) {
        (self.id, self.action, self.path) = (id, action, path)
    }

    package var actionKey: LocalizedStringKey {
        switch action {
        case .read: "Read"
        case .edited: "Edited"
        }
    }
}

/// The table header counts distinct files: reading then editing one file is still one file.
package struct WorkTableModel: Hashable, Sendable {
    package let items: [WorkItem]

    package init(_ items: [WorkItem]) { self.items = items }

    package var fileCount: Int { Set(items.map(\.path)).count }
    package var isEmpty: Bool { items.isEmpty }
}

package enum WorkTableStrings {
    package static let keys = ["Work", "%lld files", "Read", "Edited", "%lld lines", "%lld lines added", "%lld lines removed"]
}

/// Opaque `work` card with a `line2` edge (README §3); header on `panel`.
package struct WorkTableView: View {
    private let model: WorkTableModel

    package init(_ model: WorkTableModel) { self.model = model }

    package var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Work")
                Spacer()
                Text("\(model.fileCount) files")
            }
            .font(.system(size: 11.5)).foregroundStyle(RFTokens.ink2)
            .padding(.horizontal, 12).padding(.vertical, 7)
            .background(RFTokens.panel)
            ForEach(model.items) { item in
                Divider().overlay(RFTokens.line)
                WorkRow(item: item)
            }
        }
        .background(RFTokens.work)
        .clipShape(.rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline))
    }
}

private struct WorkRow: View {
    let item: WorkItem

    var body: some View {
        HStack(spacing: 10) {
            Text(item.actionKey)
                .font(.system(size: 11.5)).foregroundStyle(RFTokens.ink2)
                .frame(width: 72, alignment: .leading)
            Text(verbatim: item.path)
                .font(.system(size: 12, design: .monospaced)).foregroundStyle(RFTokens.ink)
                .lineLimit(1).truncationMode(.head)
                .frame(maxWidth: .infinity, alignment: .leading)
            count.font(.system(size: 11.5, design: .monospaced))
        }
        .frame(height: 30).padding(.horizontal, 12)
        .accessibilityElement(children: .combine)
    }

    // Sign and color together: color is never the only signal (README §2, §4.8).
    @ViewBuilder private var count: some View {
        switch item.action {
        case let .read(lines):
            Text("\(lines) lines").foregroundStyle(RFTokens.ink2)
        case let .edited(added, removed):
            HStack(spacing: 6) {
                Text(verbatim: "+\(added)").foregroundStyle(RFTokens.addInk)
                    .accessibilityLabel(Text("\(added) lines added"))
                Text(verbatim: "−\(removed)").foregroundStyle(RFTokens.deleteInk)
                    .accessibilityLabel(Text("\(removed) lines removed"))
            }
        }
    }
}
