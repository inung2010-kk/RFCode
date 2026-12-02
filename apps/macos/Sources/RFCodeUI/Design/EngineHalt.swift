import SwiftUI

/// Engine state as the work area shows it (SPEC-r2 §5). Only these two states raise the top
/// banner and turn the composer off; every other error is an inline notice in the conversation.
public enum EngineHalt: Equatable, Sendable {
    /// Crashed. Error banner with "Report Issue…" and "Restart Engine" (default).
    case stopped
    /// Restart in progress. Warning banner with a spinner and no buttons.
    case restarting

    /// The composer is drawn at this opacity while the engine is halted (`.composer.off`).
    public static let composerOpacity: Double = 0.5

    public var tone: NoticeTone {
        switch self {
        case .stopped: .error
        case .restarting: .warning
        }
    }

    public func notice(reportIssue: @escaping () -> Void, restart: @escaping () -> Void) -> Notice {
        switch self {
        case .stopped:
            Notice(
                .error,
                title: "RF Code’s engine stopped unexpectedly.",
                detail: "Your sessions are saved. Restart the engine to continue.",
                secondary: NoticeAction("Report Issue…", perform: reportIssue),
                primary: NoticeAction("Restart Engine", perform: restart)
            )
        case .restarting:
            Notice(.warning, title: "Restarting the engine…", isBusy: true)
        }
    }
}

extension View {
    /// Pins the engine banner above the work area while `halt` is set. Attach it to the work-area
    /// column so the banner spans the column, under the toolbar.
    public func engineBanner(
        _ halt: EngineHalt?,
        reportIssue: @escaping () -> Void,
        restart: @escaping () -> Void
    ) -> some View {
        safeAreaInset(edge: .top, spacing: 0) {
            if let halt {
                NoticeBlock(halt.notice(reportIssue: reportIssue, restart: restart), placement: .banner)
                    .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
    }

    /// Turns the composer off while the engine is halted: no input, 50% opacity. The draft text
    /// stays in place, so nothing the user typed is lost.
    public func composerHalted(_ halt: EngineHalt?) -> some View {
        disabled(halt != nil)
            .opacity(halt == nil ? 1 : EngineHalt.composerOpacity)
            .accessibilityHint(halt == nil ? Text(verbatim: "") : Text("Unavailable until the engine restarts."))
    }
}
