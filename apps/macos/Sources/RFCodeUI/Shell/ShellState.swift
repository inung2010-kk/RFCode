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
        "Projects", "No projects yet", "No Sessions", "No Session Selected", "Start a new session, or pick one from the list.", "No model", "Status",
    ]
}

/// One session row in the sidebar. S5–S7 fill these from the engine; titles may wrap to two lines.
public struct SessionRow: Identifiable, Equatable, Sendable {
    public let id: String
    public let title: String

    public init(id: String, title: String) {
        self.id = id
        self.title = title
    }
}

/// The open project (L1–L2: two columns; sessions are listed under the project in the sidebar).
public enum ProjectState: Equatable, Sendable {
    /// No folder open: "No projects yet" in the sidebar, "Open a Folder to Start" in the detail.
    case noProject
    /// A folder is open but has no sessions: "No Sessions" under the project, "New Session ⌘N" in the detail.
    case noSessions(folderName: String)
    /// A folder with sessions. The detail shows the selected one, or "No Session Selected".
    case sessions(folderName: String, [SessionRow])

    /// The project row in the sidebar; `nil` when no folder is open.
    var folderName: String? {
        switch self {
        case .noProject: nil
        case .noSessions(let name), .sessions(let name, _): name
        }
    }

    var sessions: [SessionRow] {
        if case .sessions(_, let rows) = self { return rows }
        return []
    }

    /// A selection that no longer names a row (session removed, project switched) shows nothing.
    func session(_ id: SessionRow.ID?) -> SessionRow? {
        guard let id else { return nil }
        return sessions.first { $0.id == id }
    }
}
