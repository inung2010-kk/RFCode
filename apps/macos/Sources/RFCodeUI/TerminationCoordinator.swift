import RFEngineKit

/// Decides how `applicationShouldTerminate` answers. Kept free of AppKit so it can be tested.
@MainActor
public final class TerminationCoordinator {
    public enum Decision: Equatable, Sendable {
        /// Nothing to wait for: quit now.
        case now
        /// The engine is shutting down; `reply(true)` is called once it is done.
        case later
    }

    private let shutdown: (any EngineShutdown)?
    private var isShuttingDown = false

    public init(shutdown: (any EngineShutdown)?) {
        self.shutdown = shutdown
    }

    public func shouldTerminate(reply: @escaping @MainActor @Sendable (Bool) -> Void) -> Decision {
        guard let shutdown else { return .now }
        // A second quit request while waiting must not start a second shutdown or reply twice.
        guard !isShuttingDown else { return .later }
        isShuttingDown = true
        Task { @MainActor in
            await shutdown.shutdownForTermination()
            reply(true)
        }
        return .later
    }
}
