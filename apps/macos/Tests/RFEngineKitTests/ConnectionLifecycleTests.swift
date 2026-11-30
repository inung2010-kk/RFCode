import Foundation
import Testing
@testable import RFEngineKit

/// S2b completion criteria 1-2 (GUARD #6 LOW, plan §7): a connection dropped without `close` stops
/// its threads and, when it owns the fds, closes each one only after its thread has ended.
@Suite(.timeLimit(.minutes(1)))
struct ConnectionLifecycleTests {
    /// Both pipes; the connection owns the app ends, the test plays the engine with the other ends.
    final class Pipes {
        let appRead: Int32, appWrite: Int32, engineRead: Int32, engineWrite: Int32
        init() throws {
            var toEngine: [Int32] = [-1, -1], toApp: [Int32] = [-1, -1]
            guard pipe(&toEngine) == 0 else { throw POSIXError(.EMFILE) }
            guard pipe(&toApp) == 0 else { toEngine.forEach { close($0) }; throw POSIXError(.EMFILE) }
            (appRead, appWrite, engineRead, engineWrite) = (toApp[0], toEngine[1], toEngine[0], toApp[1])
            _ = fcntl(engineWrite, F_SETNOSIGPIPE, 1)
            _ = fcntl(engineRead, F_SETFL, fcntl(engineRead, F_GETFL) | O_NONBLOCK)
        }
        deinit { close(engineRead); close(engineWrite) }

        /// The app's read end is closed. Asks kqueue (EV_EOF on the write end) instead of writing:
        /// a written byte would wake a reader stuck in read(2) and hide that it never noticed `stop`.
        var appReadClosed: Bool {
            let queue = kqueue()
            defer { close(queue) }
            var change = kevent(ident: UInt(engineWrite), filter: Int16(EVFILT_WRITE), flags: UInt16(EV_ADD),
                                fflags: 0, data: 0, udata: nil)
            var event = kevent()
            var now = timespec()
            return kevent(queue, &change, 1, &event, 1, &now) == 1 && event.flags & UInt16(EV_EOF) != 0
        }
        /// The app's write end is closed: the engine end reads EOF (after draining what was written).
        var appWriteClosed: Bool {
            var buffer = [UInt8](repeating: 0, count: 65_536)
            while true {
                let count = read(engineRead, &buffer, buffer.count)
                if count == 0 { return true }
                if count < 0 { return false }  // EAGAIN: still open
            }
        }
    }

    func eventually(_ seconds: Double = 2, _ condition: () -> Bool) async throws -> Bool {
        for _ in 0..<Int(seconds * 50) {
            if condition() { return true }
            try await Task.sleep(for: .milliseconds(20))
        }
        return condition()
    }

    @Test func droppedWithoutCloseEndsThreadsAndClosesOwnedFDs() async throws {
        let pipes = try Pipes()
        do {
            let connection = JSONRPCConnection(readFD: pipes.appRead, writeFD: pipes.appWrite, generation: 1, closesFDs: true)
            await connection.start()
            try await Task.sleep(for: .milliseconds(300))  // reader past its first stop check, waiting for data
        }
        // Each fd is closed in its thread object's deinit, so closed fds also mean ended threads.
        #expect(try await eventually { pipes.appReadClosed }, "reader thread still running / read fd open")
        #expect(try await eventually { pipes.appWriteClosed }, "writer thread still running / write fd open")
    }

    /// Without `closesFDs` (FakeEngine, tests) the caller keeps owning the fds.
    @Test func notOwnedFDsStayOpen() async throws {
        let pipes = try Pipes()
        do {
            let connection = JSONRPCConnection(readFD: pipes.appRead, writeFD: pipes.appWrite, generation: 1)
            await connection.start()
            await connection.close()
        }
        try await Task.sleep(for: .milliseconds(300))
        #expect(fcntl(pipes.appRead, F_GETFD) != -1 && fcntl(pipes.appWrite, F_GETFD) != -1)
        close(pipes.appRead); close(pipes.appWrite)
    }

    /// GUARD #30 MEDIUM-1: a caller that keeps its fds (FakeEngine's `Pipe`) may close the read fd while
    /// the connection lives on. The reader must not touch that number again — it may already be another
    /// pipe's, and a read(2) blocked on it keeps that pipe's read end open (seen as a 31 s hang in
    /// writeAfterEngineGoneIsAnErrorNotSIGPIPE). It reads a dup of its own, so the connection keeps working.
    @Test func readerDoesNotUseTheCallersFDNumber() async throws {
        let pipes = try Pipes()
        defer { close(pipes.appWrite) }
        let connection = JSONRPCConnection(readFD: pipes.appRead, writeFD: pipes.appWrite, generation: 1)
        await connection.start()
        try await Task.sleep(for: .milliseconds(150))  // reader waiting in poll(2)
        close(pipes.appRead)
        try await Task.sleep(for: .milliseconds(250))  // two poll ticks
        #expect(await connection.closedBy == nil, "reader went back to the closed number")
        let reply = Task { try await connection.request(.listPresets, timeout: .seconds(3)) }
        var line = Data(), byte: UInt8 = 0
        while byte != 0x0A {
            var ready = pollfd(fd: pipes.engineRead, events: Int16(POLLIN), revents: 0)
            guard poll(&ready, 1, 3000) == 1, read(pipes.engineRead, &byte, 1) == 1 else { break }
            line.append(byte)
        }
        let request = try #require(try JSONSerialization.jsonObject(with: line) as? [String: Any])
        let answer = Data(#"{"jsonrpc":"2.0","id":\#(request["id"] as! Int),"result":"ok"}"#.utf8 + [0x0A])
        _ = answer.withUnsafeBytes { write(pipes.engineWrite, $0.baseAddress, $0.count) }
        #expect(String(decoding: try await reply.value, as: UTF8.self) == #""ok""#)
        await connection.close()
    }

    /// The writer is stuck on a full pipe when the connection goes. Its fd must not be closed under it:
    /// a pipe opened right after (likely reusing the fd number) must never get the old writer's bytes.
    @Test func writeFDIsClosedOnlyAfterWriterEnds() async throws {
        let pipes = try Pipes()
        do {
            let connection = JSONRPCConnection(readFD: pipes.appRead, writeFD: pipes.appWrite, generation: 1, closesFDs: true)
            await connection.start()
            try await connection.notify(.cancel, ["sessionId": String(repeating: "x", count: 512 * 1024)])
            try await Task.sleep(for: .milliseconds(150))  // 64 KiB written, writer waits in poll(2)
        }
        var fresh: [[Int32]] = []
        defer { fresh.joined().forEach { close($0) } }
        for _ in 0..<4 {
            var ends: [Int32] = [-1, -1]
            guard pipe(&ends) == 0 else { break }
            _ = fcntl(ends[0], F_SETFL, fcntl(ends[0], F_GETFL) | O_NONBLOCK)
            fresh.append(ends)
        }
        #expect(try await eventually { pipes.appWriteClosed }, "write fd never closed")
        try await Task.sleep(for: .milliseconds(250))  // two more poll ticks for a stray write
        var byte: UInt8 = 0
        for ends in fresh { #expect(read(ends[0], &byte, 1) == -1 && errno == EAGAIN, "old writer wrote into a new pipe") }
    }
}
