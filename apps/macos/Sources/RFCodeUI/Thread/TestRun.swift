import SwiftUI

// Redesign A §1/§3 (docs/design/redesign-a/README.md, PR 4b): the test result block inside a conversation.
// View and model only — no engine wiring yet, callers pass finished values.

/// A test command the agent ran, and each case's outcome in run order.
package struct TestRunModel: Hashable, Sendable {
    package struct Case: Hashable, Sendable {
        package let name: String
        package let passed: Bool
        package init(_ name: String, passed: Bool) { (self.name, self.passed) = (name, passed) }
    }

    package let command: String
    package let cases: [Case]

    package init(command: String, cases: [Case]) { (self.command, self.cases) = (command, cases) }

    package var passedCount: Int { cases.filter(\.passed).count }
    package var failedCount: Int { cases.count - passedCount }
    /// Any failure makes the whole block an error; an empty run proves nothing, so it is not "ok" either.
    package var tone: StatusTone {
        if failedCount > 0 { return .error }
        return cases.isEmpty ? .warn : .ok
    }
    package var systemImage: String {
        switch tone {
        case .ok: "checkmark"
        case .warn: "exclamationmark.triangle"
        case .error: "xmark"
        }
    }
    /// Failures first, so they are visible without scrolling through a long list of passes.
    package var orderedCases: [Case] { cases.filter { !$0.passed } + cases.filter(\.passed) }
}

package enum TestRunStrings {
    package static let keys = ["%lld passed", "%lld failed", "No tests ran", "Passed", "Failed"]
}

/// Opaque `code` card with a `line2` edge (README §3): icon · command · counts, then one line per case.
package struct TestRunView: View {
    private let model: TestRunModel

    package init(_ model: TestRunModel) { self.model = model }

    package var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: model.systemImage).foregroundStyle(model.tone.color).accessibilityHidden(true)
                Text(verbatim: model.command)
                    .font(.system(size: 12, design: .monospaced)).foregroundStyle(RFTokens.ink)
                    .lineLimit(1).truncationMode(.tail)
                Spacer(minLength: 8)
                summary.font(.system(size: 11.5)).foregroundStyle(RFTokens.ink2)
            }
            .padding(.horizontal, 12).padding(.vertical, 7)
            .accessibilityElement(children: .combine)
            if !model.cases.isEmpty {
                Divider().overlay(RFTokens.line)
                VStack(alignment: .leading, spacing: 2) {
                    // By position: two cases may share a name (parameterized tests), so the name isn't an id.
                    ForEach(Array(model.orderedCases.enumerated()), id: \.offset) { _, item in
                        Text(verbatim: "\(item.passed ? "✓" : "✗") \(item.name)")
                            .foregroundStyle(item.passed ? RFTokens.ink2 : StatusTone.error.color)
                            .accessibilityLabel(Text(item.passed ? "Passed" : "Failed"))
                            .accessibilityValue(Text(verbatim: item.name))
                    }
                }
                .font(.system(size: 11.5, design: .monospaced))
                .textSelection(.enabled)
                .padding(.horizontal, 12).padding(.top, 8).padding(.bottom, 10)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RFTokens.code)
        .clipShape(.rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline))
    }

    @ViewBuilder private var summary: some View {
        if model.cases.isEmpty {
            Text("No tests ran")
        } else if model.failedCount == 0 {
            Text("\(model.passedCount) passed")
        } else {
            HStack(spacing: 4) {
                Text("\(model.failedCount) failed")
                Text(verbatim: "·").accessibilityHidden(true)
                Text("\(model.passedCount) passed")
            }
        }
    }
}
