import SwiftUI

/// Tone of a notice block (SPEC-r2 §1 `.ntc`): error = red edge, warning = amber edge.
public enum NoticeTone: Sendable, CaseIterable {
    case error
    case warning

    /// Same colors as the status dots, so a notice and the title badge always agree.
    public var statusTone: StatusTone {
        switch self {
        case .error: .error
        case .warning: .warn
        }
    }
}

/// A button in a notice. At most two per notice; the primary one sits on the right and is the
/// only accent button in the block (SPEC-r2 §1).
public struct NoticeAction {
    public let title: LocalizedStringKey
    public let perform: () -> Void

    public init(_ title: LocalizedStringKey, perform: @escaping () -> Void) {
        self.title = title
        self.perform = perform
    }
}

/// What a notice says: an icon, one bold line (what happened) and one secondary line (what to do).
/// Buttons are two named slots so a notice can never carry more than two, or put the default on
/// the left.
public struct Notice {
    public let tone: NoticeTone
    public let systemImage: String
    public let title: LocalizedStringKey
    public let detail: LocalizedStringKey?
    public let secondary: NoticeAction?
    public let primary: NoticeAction?
    /// Shows a spinner in place of the icon (engine restarting).
    public let isBusy: Bool

    public init(
        _ tone: NoticeTone,
        systemImage: String = "exclamationmark.triangle",
        title: LocalizedStringKey,
        detail: LocalizedStringKey? = nil,
        secondary: NoticeAction? = nil,
        primary: NoticeAction? = nil,
        isBusy: Bool = false
    ) {
        self.tone = tone
        self.systemImage = systemImage
        self.title = title
        self.detail = detail
        self.secondary = secondary
        self.primary = primary
        self.isBusy = isBusy
    }

    /// Buttons in reading order (left to right). The primary is always last.
    public var actions: [NoticeAction] { [secondary, primary].compactMap(\.self) }
}

/// Where a notice is drawn. Inline notices live in the conversation; only the engine banner is
/// pinned to the top of the work area (SPEC-r2 §1, §5).
public enum NoticePlacement: Sendable {
    case inline
    case banner
}

public struct NoticeBlock: View {
    private let notice: Notice
    private let placement: NoticePlacement

    public init(_ notice: Notice, placement: NoticePlacement = .inline) {
        self.notice = notice
        self.placement = placement
    }

    public var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Group {
                if notice.isBusy {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: notice.systemImage)
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(notice.tone.statusTone.color)
                        .accessibilityHidden(true)
                }
            }
            .frame(width: 15, height: 15)
            .padding(.top, 1)
            VStack(alignment: .leading, spacing: 2) {
                Text(notice.title).bold().foregroundStyle(RFTokens.ink)
                if let detail = notice.detail {
                    Text(detail).foregroundStyle(RFTokens.ink2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            if !notice.actions.isEmpty {
                HStack(spacing: 6) {
                    if let secondary = notice.secondary {
                        Button(secondary.title, action: secondary.perform)
                            .buttonStyle(.bordered)
                    }
                    if let primary = notice.primary {
                        Button(primary.title, action: primary.perform)
                            .buttonStyle(.borderedProminent)
                    }
                }
                .controlSize(.regular)
                .frame(maxHeight: .infinity, alignment: .center)
            }
        }
        .font(.callout)
        .padding(.vertical, 10)
        .padding(.leading, placement == .banner ? 16 : 12)
        .padding(.trailing, placement == .banner ? 16 : 12)
        .background(placement == .banner ? RFTokens.work : RFTokens.raise)
        .overlay(alignment: .leading) {
            notice.tone.statusTone.color.frame(width: 3)
        }
        .clipShape(.rect(cornerRadius: placement == .banner ? 0 : 8))
        .overlay { border }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(notice.title))
    }

    @ViewBuilder private var border: some View {
        switch placement {
        case .inline:
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline)
        case .banner:
            VStack {
                Spacer()
                RFTokens.line.frame(height: RFTokens.Metric.hairline)
            }
        }
    }
}
