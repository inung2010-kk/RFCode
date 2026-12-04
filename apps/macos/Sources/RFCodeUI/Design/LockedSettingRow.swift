import SwiftUI

/// A setting that is always on and can't be changed: a label with a lock instead of a switch
/// (CEO-DECISIONS 3, SPEC-r2 §6). Used for "Ignore connection settings in project folders",
/// the "Always ask" tool approvals (shell, web pages, secret files) and "Tool requests ask in
/// RF Code". There is deliberately no control here, so it can't look switchable.
public struct LockedSettingRow: View {
    private let title: LocalizedStringKey
    private let detail: LocalizedStringKey?

    public init(_ title: LocalizedStringKey, detail: LocalizedStringKey? = nil) {
        self.title = title
        self.detail = detail
    }

    public var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).foregroundStyle(RFTokens.ink)
                if let detail {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(RFTokens.ink3)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Image(systemName: "lock")
                .font(.system(size: 11))
                .foregroundStyle(RFTokens.ink3)
                .frame(width: 14, height: 14)
                .help(Text("Always on. This can’t be turned off."))
        }
        .accessibilityElement(children: .combine)
        .accessibilityValue(Text("Always on. This can’t be turned off."))
    }
}
