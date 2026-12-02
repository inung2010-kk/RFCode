import Foundation
import Testing
@testable import RFEngineKit

/// `shutdown()` returns only after both threads ended, so the owner may then close the fds and a pipe
/// that reuses the numbers is never read or written by the old connection. Number reuse is forced with
/// dup2 onto the still-open numbers (never close + hope: other suites run in parallel and grab numbers).
@Suite(.timeLimit(.minutes(1))) struct ConnectionShutdownTests {
    func pipePair() throws -> (read: Int32, write: Int32) {
        var ends: [Int32] = [-1, -1]
        guard pipe(&ends) == 0 else { throw POSIXError(.EMFILE) }
        return (ends[0], ends[1])
    }

    /// Bytes waiting in `fd` within `ms`, read without blocking.
    func pending(_ fd: Int32, ms: Int32 = 300) -> [UInt8] {
        var ready = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        guard poll(&ready, 1, ms) == 1 else { return [] }
        var buffer = [UInt8](repeating: 0, count: 4096)
        let count = read(fd, &buffer, buffer.count)
        return count > 0 ? Array(buffer[..<count]) : []
    }

    @Test func afterShutdownAReusedFdNumberIsNeverReadOrWritten() async throws {
        let toApp = try pipePair(), fromApp = try pipePair()
        defer { [toApp.read, toApp.write, fromApp.read, fromApp.write].forEach { Darwin.close($0) } }
        let connection = JSONRPCConnection(readFD: toApp.read, writeFD: fromApp.write, generation: 1)
        await connection.start()
        // Writer stuck on a full pipe (nobody reads fromApp), reader idle in poll: the worst case.
        let reply = Task { try await connection.request(.prompt, ["p": String(repeating: "a", count: 300_000)]) }
        try await Task.sleep(for: .milliseconds(200))
        let clock = ContinuousClock(), start = clock.now
        await connection.shutdown()
        #expect(clock.now - start < notHung(.seconds(2)), "both threads end within a poll tick")
        await #expect(throws: ConnectionError.engineTerminated) { try await reply.value }

        // The numbers now point at new pipes, as if closed and handed out again.
        let fresh = try pipePair(), sink = try pipePair()
        defer { [fresh.read, fresh.write, sink.read, sink.write].forEach { Darwin.close($0) } }
        #expect(dup2(fresh.read, toApp.read) == toApp.read && dup2(sink.write, fromApp.write) == fromApp.write)
        #expect(write(fresh.write, "x", 1) == 1)
        #expect(pending(toApp.read) == Array("x".utf8), "old reader took a byte from the new pipe")
        #expect(pending(sink.read) == [], "old writer wrote into the new pipe")
    }

    @Test func readerStopsWithinATickWhenTheEngineNeverWritesOrCloses() async throws {
        let ends = try pipePair()
        defer { Darwin.close(ends.read); Darwin.close(ends.write) }
        let reader = PipeReader(fd: ends.read)
        let lines = reader.lines()
        try await Task.sleep(for: .milliseconds(100))
        let clock = ContinuousClock(), start = clock.now
        reader.stop()
        await reader.finished()
        #expect(clock.now - start < notHung(.seconds(1)))
        for try await _ in lines {}  // finished, not thrown
    }

    /// An invalid fd ends the stream at once instead of polling until stop.
    @Test func invalidFdFailsTheReaderAtOnce() async {
        let reader = PipeReader(fd: -1)
        await #expect(throws: PipeReader.ReadFailed.self) { for try await _ in reader.lines() {} }
        await reader.finished()
    }

    @Test func finishedReturnsAtOnceForThreadsNeverStarted() async throws {
        let ends = try pipePair()
        defer { Darwin.close(ends.read); Darwin.close(ends.write) }
        let connection = JSONRPCConnection(readFD: ends.read, writeFD: ends.write, generation: 1)
        await connection.shutdown()
        #expect(await connection.closedBy == .engineTerminated)
    }
}
