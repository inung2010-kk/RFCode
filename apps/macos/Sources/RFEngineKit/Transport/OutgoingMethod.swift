/// Methods the app may send (ARCH §2.5). Closed lists: no API sends a method by string, so the app
/// cannot reach anything outside the engine's allow list either (double defence). Changes need
/// SWIFT (lead) review.
package enum OutgoingMethod: String, CaseIterable, Sendable {
    case initialize
    case newSession = "session/new", loadSession = "session/load", prompt = "session/prompt"
    case listConnections = "_rf/listConnections", listPresets = "_rf/listPresets"
    case setConnection = "_rf/setConnection", setModel = "_rf/setModel", listSessions = "_rf/listSessions"
    case login = "_rf/login", connectKey = "_rf/connectKey", disconnect = "_rf/disconnect"
    case setAutoApprove = "_rf/setAutoApprove"

    /// nil = no limit: a prompt streams until it ends or the user cancels.
    package var defaultTimeout: Duration? {
        switch self {
        case .initialize: Limits.initializeTimeout
        case .prompt: nil
        default: Limits.requestTimeout
        }
    }
}

package enum OutgoingNotification: String, CaseIterable, Sendable {
    case cancel = "session/cancel"
}

/// Requests the engine may send. Anything else is answered with -32601 at once.
package enum IncomingMethod: String, CaseIterable, Sendable {
    case requestPermission = "session/request_permission"
}

/// Notifications passed on to S3. Unknown ones are only counted (method name not kept).
package enum IncomingNotification: String, CaseIterable, Sendable {
    case update = "session/update", accounts = "_rf/accounts", auth = "_rf/auth", error = "_rf/error"
}

/// Transport limits in one place. [estimates] — S2b measures and fixes them (plan §3.7, decision 8).
package enum Limits {
    package static let maxLineBytes = 8 << 20
    package static let maxQueuedLines = 1024
    package static let maxQueuedBytes = 32 << 20
    package static let readChunkBytes = 64 << 10
    package static let initializeTimeout: Duration = .seconds(10)
    package static let requestTimeout: Duration = .seconds(30)
}
