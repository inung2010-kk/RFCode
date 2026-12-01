import Foundation

/// Reads a pipe on its own thread with read(2) and hands out complete lines. Back-pressure: at most
/// `maxQueuedLines` lines / `maxQueuedBytes` bytes are handed out and not yet `release`d; past that
/// the thread stops reading, so the engine's writes block instead of app memory growing.
/// (`FileHandle.readabilityHandler` + an unbounded stream would grow without limit.)
/// Waits with poll(2) in 100 ms ticks, so after `stop` the thread ends within one tick even if the
/// engine never writes or closes; `finished()` returns once it has. Only then may the owner close `fd`:
/// a thread still running could otherwise read a pipe that reused the number.
package final class PipeReader: @unchecked Sendable {  // mutable state is guarded by `condition`
    package struct ReadFailed: Error { package let errno: Int32 }

    private let fd: Int32
    private let maxLineBytes: Int, maxQueuedLines: Int, maxQueuedBytes: Int
    private let condition = NSCondition()
    private var queuedLines = 0, queuedBytes = 0, stopped = false
    private let exit = ThreadExit()

    package init(fd: Int32, maxLineBytes: Int = Limits.maxLineBytes,
                 maxQueuedLines: Int = Limits.maxQueuedLines, maxQueuedBytes: Int = Limits.maxQueuedBytes) {
        self.fd = fd
        self.maxLineBytes = maxLineBytes
        self.maxQueuedLines = maxQueuedLines
        self.maxQueuedBytes = maxQueuedBytes
    }

    /// Starts the thread. Ends at EOF; throws `LineFramer.LineTooLong` or `ReadFailed`.
    /// Call once; `release` every line after handling it.
    package func lines() -> AsyncThrowingStream<Data, Error> {
        let (stream, continuation) = AsyncThrowingStream.makeStream(of: Data.self)
        let thread = Thread { [self] in
            defer { exit.markEnded() }  // after the last poll/read on `fd`
            guard fd >= 0 else { return continuation.finish(throwing: ReadFailed(errno: EBADF)) }
            var framer = LineFramer(maxLineBytes: maxLineBytes)
            var buffer = [UInt8](repeating: 0, count: Limits.readChunkBytes)
            while true {
                if isStopped { return continuation.finish() }
                var ready = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                let polled = poll(&ready, 1, 100)
                if polled == 0 || (polled < 0 && errno == EINTR) { continue }  // else readable/hang-up/error: read(2) tells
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
        exit.markStarted()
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

    /// The thread hands out nothing more and ends within one poll tick; await `finished()` for that.
    package func stop() {
        condition.withLock {
            stopped = true
            condition.signal()
        }
    }

    /// Returns once the thread has ended (at once if it never started). Call `stop` first.
    package func finished() async { await exit.wait() }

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
