import AppKit
import SwiftUI
import Testing
@testable import RFCodeUI

/// SPEC-r2 §1 notice block and §5 engine banner rules.
@MainActor @Suite struct NoticeBlockTests {
    private func action(_ title: LocalizedStringKey, _ log: Log, _ tag: String) -> NoticeAction {
        NoticeAction(title) { log.taps.append(tag) }
    }

    final class Log { var taps: [String] = [] }

    @Test func primaryIsAlwaysTheLastButton() {
        let log = Log()
        let both = Notice(.error, title: "t", secondary: action("a", log, "secondary"), primary: action("b", log, "primary"))
        both.actions.forEach { $0.perform() }
        #expect(log.taps == ["secondary", "primary"])

        let primaryOnly = Notice(.error, title: "t", primary: action("b", log, "p"))
        #expect(primaryOnly.actions.count == 1)
        #expect(Notice(.warning, title: "t").actions.isEmpty)
    }

    @Test func tonesUseTheStatusColors() {
        #expect(NoticeTone.error.statusTone == .error)
        #expect(NoticeTone.warning.statusTone == .warn)
    }

    @Test func stoppedEngineOffersReportAndRestart() {
        let log = Log()
        let notice = EngineHalt.stopped.notice(reportIssue: { log.taps.append("report") }, restart: { log.taps.append("restart") })
        #expect(notice.tone == .error)
        #expect(notice.detail != nil)
        #expect(!notice.isBusy)
        notice.actions.forEach { $0.perform() }
        #expect(log.taps == ["report", "restart"])
    }

    @Test func restartingEngineHasNoButtons() {
        let notice = EngineHalt.restarting.notice(reportIssue: {}, restart: {})
        #expect(notice.tone == .warning)
        #expect(notice.isBusy)
        #expect(notice.actions.isEmpty)
    }

    @Test func composerDimsToHalfWhileHalted() {
        #expect(EngineHalt.composerOpacity == 0.5)
    }

    /// Both placements lay out at a work-area width without collapsing (the text wraps, the
    /// buttons stay on the right).
    @Test(arguments: [NoticePlacement.inline, .banner])
    func layoutHasRoomForTextAndButtons(_ placement: NoticePlacement) {
        let notice = EngineHalt.stopped.notice(reportIssue: {}, restart: {})
        let host = NSHostingView(rootView: NoticeBlock(notice, placement: placement).frame(width: 640))
        let size = host.fittingSize
        #expect(size.width == 640)
        #expect(size.height >= 40 && size.height <= 80, "height \(size.height)")
    }

    /// The composer modifier blocks input only while the engine is halted.
    @Test func haltedComposerRejectsInput() {
        for (halt, enabled) in [(EngineHalt?.none, true), (.stopped, false), (.restarting, false)] {
            let probe = EnabledProbe()
            let host = NSHostingView(rootView: probe.composerHalted(halt))
            host.layout()
            _ = host.fittingSize
            #expect(EnabledProbe.Box.last == enabled, "\(String(describing: halt))")
        }
    }
}

/// Records the `isEnabled` environment it is drawn with.
private struct EnabledProbe: View {
    @MainActor enum Box { static var last: Bool?}
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Box.last = isEnabled
        return Color.clear.frame(width: 10, height: 10)
    }
}
