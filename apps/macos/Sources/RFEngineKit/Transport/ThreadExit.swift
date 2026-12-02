import Foundation

/// "This worker thread has made its last system call on its fd." Waiting is async (a continuation,
/// never a blocked thread), so `JSONRPCConnection.shutdown` does not hold a cooperative-pool thread.
/// A thread that was never started counts as ended.
package final class ThreadExit: @unchecked Sendable {  // mutable state is guarded by `lock`
    private let lock = NSLock()
    private var started = false, ended = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    /// Call right before `Thread.start()`.
    func markStarted() { lock.withLock { started = true } }

    /// Call as the thread's last action (after its last read/write/poll on the fd).
    func markEnded() {
        let resumed = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            ended = true
            defer { waiters = [] }
            return waiters
        }
        resumed.forEach { $0.resume() }
    }

    var hasEnded: Bool { lock.withLock { ended || !started } }

    func wait() async {
        await withCheckedContinuation { continuation in
            let done = lock.withLock {
                if ended || !started { return true }
                waiters.append(continuation)
                return false
            }
            if done { continuation.resume() }
        }
    }
}
