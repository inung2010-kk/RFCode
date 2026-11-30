import Foundation

/// Writes queued lines on its own thread, so the connection actor never blocks in write(2) when
/// the engine stops reading. The fd is made non-blocking and waited on with poll(2) in 100 ms ticks,
/// so `stop` frees a writer stuck on a full pipe. At most `maxQueuedBytes` may wait.
/// With `closesFD` the fd is closed in deinit, which only runs once the thread (it holds `self`) has
/// ended: never closed under a running write, so a reused fd number is never written to.
package final class LineWriter: @unchecked Sendable {  // mutable state is guarded by `condition`
    private let fd: Int32, maxQueuedBytes: Int, closesFD: Bool
    private let condition = NSCondition()
    private var queue: [Data] = [], queuedBytes = 0, stopped = false

    package init(fd: Int32, maxQueuedBytes: Int = Limits.maxQueuedWriteBytes, closesFD: Bool = false) {
        _ = fcntl(fd, F_SETNOSIGPIPE, 1)  // a dead engine gives EPIPE, not a SIGPIPE that kills the app
        _ = fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK)
        (self.fd, self.maxQueuedBytes, self.closesFD) = (fd, maxQueuedBytes, closesFD)
    }

    deinit {
        if closesFD { Darwin.close(fd) }
    }

    /// Starts the thread. `onError(errno)` is called once if a write fails; the writer then stops.
    package func start(onError: @escaping @Sendable (Int32) -> Void) {
        let thread = Thread { [self] in
            while let line = nextLine() {
                if let failure = writeAll(line) { return failure == 0 ? () : onError(failure) }
                condition.withLock { queue.removeFirst(); queuedBytes -= line.count }
            }
        }
        thread.name = "RFEngineKit.LineWriter"
        thread.start()
    }

    /// false = the queue would exceed `maxQueuedBytes` (nothing queued) or the writer is stopped.
    package func enqueue(_ line: Data) -> Bool {
        condition.withLock {
            guard !stopped, queuedBytes + line.count <= maxQueuedBytes else { return false }
            queue.append(line)
            queuedBytes += line.count
            condition.signal()
            return true
        }
    }

    /// Drops what is queued; a write in progress gives up within one poll tick.
    package func stop() {
        condition.withLock { stopped = true; condition.signal() }
    }

    private var isStopped: Bool { condition.withLock { stopped } }

    private func nextLine() -> Data? {
        condition.withLock {
            while queue.isEmpty && !stopped { condition.wait() }
            return stopped ? nil : queue[0]
        }
    }

    /// nil = written, 0 = stopped, else errno.
    private func writeAll(_ line: Data) -> Int32? {
        line.withUnsafeBytes { bytes in
            var offset = 0
            while offset < bytes.count {
                let count = Darwin.write(fd, bytes.baseAddress! + offset, bytes.count - offset)
                if count >= 0 { offset += count; continue }
                switch errno {
                case EINTR: continue
                case EAGAIN:
                    if isStopped { return 0 }
                    var ready = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                    _ = poll(&ready, 1, 100)
                case let failure: return failure
                }
            }
            return nil
        }
    }
}

extension Limits {
    package static let maxQueuedWriteBytes = 2 * maxLineBytes
    package static let maxQueuedRequests = 64
}
