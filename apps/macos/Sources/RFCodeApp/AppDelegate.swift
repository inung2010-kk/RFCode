import AppKit
import RFCodeUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    /// No engine yet (S1a). S2 passes the engine process here.
    private let termination = TerminationCoordinator(shutdown: nil)

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let decision = termination.shouldTerminate { ok in
            NSApplication.shared.reply(toApplicationShouldTerminate: ok)
        }
        switch decision {
        case .now: return .terminateNow
        case .later: return .terminateLater
        }
    }
}
