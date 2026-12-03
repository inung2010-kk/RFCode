import SwiftUI

/// Status shared by the sidebar project row, session rows, the status bar and the work-area title
/// badge (SPEC-r2 §1). Idle has no dot. Color is never the only signal: the badge always shows text.
public enum StatusTone: Sendable, CaseIterable {
    /// Running, connected.
    case ok
    /// Waiting for approval, restarting.
    case warn
    /// Error, engine stopped.
    case error

    public var color: Color {
        switch self {
        case .ok: RFTokens.adaptive(light: 0x1F883D, dark: 0x3FB950)
        case .warn: RFTokens.adaptive(light: 0x9A6700, dark: 0xD9A441)
        case .error: RFTokens.adaptive(light: 0xCF222E, dark: 0xF0645A)
        }
    }
}

/// The 6 pt status dot. Decorative: the text next to it carries the meaning for VoiceOver.
/// Only ok, warn and error have a dot. Idle and "No connection" draw nothing and keep no space for it
/// (SPEC-r2 §2, confirmed 12-02 after GUARD #49), so the text starts at the leading edge.
public struct StatusDot: View {
    private let tone: StatusTone

    public init(_ tone: StatusTone) { self.tone = tone }

    public var body: some View {
        Circle()
            .fill(tone.color)
            .frame(width: RFTokens.Metric.statusDot, height: RFTokens.Metric.statusDot)
            .accessibilityHidden(true)
    }
}

/// Dot plus a short label ("Running", "Waiting", "Error"). Idle shows the label alone.
public struct StatusBadge: View {
    private let tone: StatusTone?
    private let title: LocalizedStringKey

    public init(_ title: LocalizedStringKey, tone: StatusTone?) {
        self.title = title
        self.tone = tone
    }

    public var body: some View {
        HStack(spacing: 6) {
            if let tone { StatusDot(tone) }
            Text(title)
                .font(.caption)
                .foregroundStyle(RFTokens.ink2)
                .lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }
}
