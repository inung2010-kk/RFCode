import Foundation

/// Stops the bundled engine (and the shells it started) before the app quits.
///
/// S1a only defines the hook; the engine process and its wait limits arrive in S2.
public protocol EngineShutdown: Sendable {
    /// Returns once the engine has exited or has been killed. Must not throw:
    /// quitting always proceeds afterwards.
    func shutdownForTermination() async
}
