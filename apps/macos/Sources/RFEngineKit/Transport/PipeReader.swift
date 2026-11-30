import Foundation

/// Reads a pipe on its own thread with read(2) and hands out complete lines. Back-pressure: at most
/// `maxQueuedLines` lines / `maxQueuedBytes` bytes are handed out and not yet `release`d; past that
/// the thread stops reading, so the engine's writes block instead of app memory growing.
/// (`FileHandle.readabilityHandler` + an unbounded stream would grow without limit.)
/// Waits with poll(2) in 100 ms ticks, so `stop` ends the thread even if the engine never writes or
/// closes. With `closesFD` the fd is closed in deinit, i.e. only after the thread (it holds `self`) ended.
package final class PipeReader: @unchecked Sendable {  // mutable state is guarded by `condition`
    package struct ReadFailed: Error { package let errno: Int32 }

    private let fd: Int32, closesFD: Bool
    private let maxLineBytes: Int, maxQueuedLines: Int, maxQueuedBytes: Int
    private let condition = NSCondition()
    private var queuedLines = 0, queuedBytes = 0, stopped = false

    package init(fd: Int32, maxLineBytes: Int = Limits.maxLineBytes,
                 maxQueuedLines: Int = Limits.maxQueuedLines, maxQueuedBytes: Int = Limits.maxQueuedBytes,
                 closesFD: Bool = false) {
        (self.fd, self.closesFD) = (fd, closesFD)
        self.maxLineBytes = maxLineBytes
        self.maxQueuedLines = maxQueuedLines
        self.maxQueuedBytes = maxQueuedBytes
    }

    deinit {
        if closesFD { Darwin.close(fd) }
    }

    /// Starts the thread. Ends at EOF; throws `LineFramer.LineTooLong` or `ReadFailed`.
    /// Call once; `release` every line after handling it.
    package func lines() -> AsyncThrowingStream<Data, Error> {
        let (stream, continuation) = AsyncThrowingStream.makeStream(of: Data.self)
        let thread = Thread { [self] in
            var framer = LineFramer(maxLineBytes: maxLineBytes)
            var buffer = [UInt8](repeating: 0, count: Limits.readChunkBytes)
            while true {
                var ready = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                if isStopped { return continuation.finish() }
                if poll(&ready, 1, 100) == 0 { continue }  // EINTR / readable / hang-up: read(2) tells
                let count = buffer.withUnsafeMutableBytes { read(fd, $0.baseAddress, $0.count) }
                if count < 0 && errno == EINTR { continue }
                if count < 0 { return continuation.finish(throwing: ReadFailed(errno: errno)) }
                if count == 0 { return continuation.finish() }
                do {
                    for line in try framer.append(buffer[..<count]) {
                        guard waitForRoom(adding: line.count) else { return continuation.finish() }
                        continuation.yield(line)
                    }
                } catch {
                    return continuation.finish(throwing: error)
                }
            }
        }
        thread.name = "RFEngineKit.PipeReader"
        thread.start()
        return stream
    }

    package func release(_ bytes: Int) {
        condition.withLock {
            queuedLines -= 1
            queuedBytes -= bytes
            condition.signal()
        }
    }

    /// The thread hands out nothing more and ends within one poll tick.
    package func stop() {
        condition.withLock {
            stopped = true
            condition.signal()
        }
    }

    private var isStopped: Bool { condition.withLock { stopped } }

    private func waitForRoom(adding bytes: Int) -> Bool {
        condition.withLock {
            while !stopped && (queuedLines >= maxQueuedLines || (queuedLines > 0 && queuedBytes + bytes > maxQueuedBytes)) {
                condition.wait()
            }
            queuedLines += 1
            queuedBytes += bytes
            return !stopped
        }
    }
}
