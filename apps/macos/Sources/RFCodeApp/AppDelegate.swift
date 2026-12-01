import AppKit
import RFCodeUI
import OSLog

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    /// No engine yet (S1a). S2 passes the engine process here.
    private let termination = TerminationCoordinator(shutdown: nil)
    private let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Lifecycle")

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if DEBUG
        // Process-local visual checks; never changes the user's system appearance.
        let arguments = ProcessInfo.processInfo.arguments
        if let index = arguments.firstIndex(of: "--rf-ui-appearance"),
           arguments.indices.contains(index + 1) {
            switch arguments[index + 1] {
            case "light": NSApp.appearance = NSAppearance(named: .aqua)
            case "dark": NSApp.appearance = NSAppearance(named: .darkAqua)
            default: break
            }
        }
        #endif
        logger.info("Application launched")
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        logger.info("Application termination requested")
        let decision = termination.shouldTerminate { ok in
            NSApplication.shared.reply(toApplicationShouldTerminate: ok)
        }
        switch decision {
        case .now: return .terminateNow
        case .later: return .terminateLater
        }
    }
}
