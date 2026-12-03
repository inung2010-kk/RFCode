import SwiftUI

/// What the shell shows about the model connection (SPEC-r2 §1–2). The connection flow (R-D3) and the
/// engine set this; until then the app always starts with `.none`.
public enum ConnectionSummary: Equatable, Sendable {
    /// First launch, or "Later" on S1: "No connection" with a neutral dot, model "—".
    case none
    case connected(name: String, model: String?)
    case restarting(name: String)
    case stopped(name: String)
    /// The engine reports the connection in error (ADR 0005 §2.4); `code` is its §3 code.
    case failed(name: String, code: String)

    /// Sidebar footer and status bar title.
    var title: Text {
        switch self {
        case .none: Text("No connection")
        case .connected(let name, _), .restarting(let name), .stopped(let name), .failed(let name, _): Text(verbatim: name)
        }
    }

    /// Sidebar footer secondary text.
    var detail: LocalizedStringKey {
        switch self {
        case .none: "Not connected"
        case .connected: "Connected"
        case .restarting: "Restarting"
        case .stopped: "Engine stopped"
        case .failed: "Connection error"
        }
    }

    /// `nil`: no colored dot (neutral ink-3 dot keeps the row aligned).
    var tone: StatusTone? {
        switch self {
        case .none: nil
        case .connected: .ok
        case .restarting: .warn
        case .stopped, .failed: .error
        }
    }

    var model: String? {
        if case .connected(_, let model) = self { return model }
        return nil
    }
}

/// String Catalog keys the shell uses, so the catalog test covers them.
enum ShellStrings {
    static let keys = [
        "No connection", "Not connected", "Connected", "Restarting", "Engine stopped", "Connection error",
        "Projects", "No projects yet", "No project open.", "Sessions, files, and changes appear here.",
        "No Session Selected", "Start a new session, or pick one from the list.", "No model", "Status",
    ]
}

/// The middle column's content before sessions exist (S5–S7 add real rows).
public enum ProjectState: Equatable, Sendable {
    /// No folder open: "No project open." in the middle column, "Open a Folder to Start" in the work area.
    case noProject
    /// A folder is open but has no sessions: centered "No Sessions" with a "New Session ⌘N" button.
    case noSessions(folderName: String)
}
