import Foundation
import Testing
@testable import RFEngineKit

/// The S2 transport against a REAL engine process (Rust `engine-rust`, or the Bun build: same wire
/// contract, `engine/protocol-examples`). Needs `RF_ENGINE_BINARY=<rf-engine>`; skipped without it.
/// Checks the consumer side of the Rust switch: handshake, errors, backpressure, EOF exit, restart.
@Suite(.enabled(if: ProcessInfo.processInfo.environment["RF_ENGINE_BINARY"] != nil), .timeLimit(.minutes(1)))
struct RealEngineConnectionTests {
    /// One spawned engine: own pipes (no Foundation.Process, so every pipe end is released exactly once).
    /// GUARD #12 LOW: on every path (spawn failure, timeout, test failure) all pipe fds are closed
    /// and the child is reaped — deinit kills and waits for a child nobody waited for.
    final class Engine: @unchecked Sendable {  // `reaped`/`inputOpen` are guarded by `lock`
        let pid: pid_t, connection: JSONRPCConnection
        let ends: [PipeEnd]  // all four pipe ends this process held, to check none stays open in this process
        private let toEngine: Int32, fromEngine: Int32
        private let lock = NSLock()
        private var reaped = false, inputOpen = true

        init(generation: Int = 1, variable: String = "RF_ENGINE_BINARY") async throws {
            var input: [Int32] = [-1, -1], output: [Int32] = [-1, -1]
            guard pipe(&input) == 0 else { throw POSIXError(.EMFILE) }
            guard pipe(&output) == 0 else { input.forEach { Darwin.close($0) }; throw POSIXError(.EMFILE) }
            ends = (input + output).compactMap(PipeEnd.init(fd:))
            var actions: posix_spawn_file_actions_t?
            posix_spawn_file_actions_init(&actions)
            defer { posix_spawn_file_actions_destroy(&actions) }
            posix_spawn_file_actions_adddup2(&actions, input[0], 0)
            posix_spawn_file_actions_adddup2(&actions, output[1], 1)
            posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0)
            for fd in input + output { posix_spawn_file_actions_addclose(&actions, fd) }
            // Only fds 0-2 reach the child. Without this, an engine spawned at the same time inherits
            // the other one's pipe ends and neither sees EOF (found here; S2b EngineProcess needs it too).
            var attr: posix_spawnattr_t?
            posix_spawnattr_init(&attr)
            defer { posix_spawnattr_destroy(&attr) }
            posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT))
            let path = ProcessInfo.processInfo.environment[variable]!
            var child: pid_t = 0
            let argv: [UnsafeMutablePointer<CChar>?] = [strdup(path), nil]
            let envp: [UnsafeMutablePointer<CChar>?] = [strdup("PATH=/usr/bin:/bin"), nil]
            defer { argv.forEach { free($0) }; envp.forEach { free($0) } }
            let rc = posix_spawn(&child, path, &actions, &attr, argv, envp)
            Darwin.close(input[0]); Darwin.close(output[1])
            guard rc == 0 else {
                Darwin.close(input[1]); Darwin.close(output[0])
                throw POSIXError(POSIXErrorCode(rawValue: rc) ?? .ENOENT)
            }
            pid = child
            (toEngine, fromEngine) = (input[1], output[0])
            // JSONRPCConnection closes neither fd: input[1] is released by endInput/deinit, output[0] by deinit.
            connection = JSONRPCConnection(readFD: output[0], writeFD: input[1], generation: generation)
            await connection.start()
        }

        deinit {
            endInput()
            if !lock.withLock({ reaped }) { kill(pid, SIGKILL); var status: Int32 = 0; waitpid(pid, &status, 0) }
            release(fromEngine, O_RDONLY)  // child is gone, so the reader thread reads EOF
        }

        /// Gives up the pipe end without freeing its fd number: the number now points at /dev/null.
        /// A plain close lets another suite's next pipe take the number while this connection's reader
        /// or writer thread has not yet made its last read(2)/write(2) on it; that thread would then
        /// read or write the other test's pipe (seen as a 30 s timeout in writeAfterEngineGone…).
        private func release(_ fd: Int32, _ mode: Int32) {
            let null = open("/dev/null", mode)
            _ = dup2(null, fd)
            Darwin.close(null)
        }

        /// Engine exit status, or nil if it did not exit within `seconds` (then it is killed and reaped).
        func exitStatus(within seconds: Double = 5) async throws -> Int32? {
            for _ in 0..<Int(seconds * 20) {
                var status: Int32 = 0
                if waitpid(pid, &status, WNOHANG) == pid { lock.withLock { reaped = true }; return status }
                try await Task.sleep(for: .milliseconds(50))
            }
            kill(pid, SIGKILL)
            var status: Int32 = 0
            if waitpid(pid, &status, 0) == pid { lock.withLock { reaped = true } }
            return nil
        }

        /// stdin EOF, the way the app ends a session. The writer end is released here (once) only.
        func endInput() {
            if lock.withLock({ defer { inputOpen = false }; return inputOpen }) { release(toEngine, O_WRONLY) }
        }
    }

    struct InitializeParams: Encodable, Sendable {
        let protocolVersion = 1
        let clientInfo = ["name": "rf-code-mac", "title": "RF Code", "version": "0.1.0"]
    }

    func object(_ data: Data) throws -> [String: Any] {
        try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    func remoteCode(_ body: () async throws -> Data) async -> Int? {
        do { _ = try await body(); return nil } catch let ConnectionError.remote(code, _) { return code } catch { return nil }
    }

    @Test func initializeMatchesTheContract() async throws {
        let engine = try await Engine()
        let result = try object(try await engine.connection.request(.initialize, InitializeParams()))
        #expect(result["protocolVersion"] as? Int == 1)
        #expect((result["agentInfo"] as? [String: Any])?["name"] as? String == "rf-engine")
        // Capabilities stay false until their milestone (protocol-examples/initialize.json).
        let caps = try #require(result["agentCapabilities"] as? [String: Any])
        #expect(caps["loadSession"] as? Bool == false)
        #expect((result["authMethods"] as? [Any])?.isEmpty == true)
        #expect(await remoteCode { try await engine.connection.request(.initialize, InitializeParams()) } == -32600)
        engine.endInput()
        #expect(try await engine.exitStatus() == 0, "stdin EOF must end the engine with 0")
    }

    @Test func requestBeforeInitializeIsRefused() async throws {
        let engine = try await Engine()
        #expect(await remoteCode { try await engine.connection.request(.newSession, ["cwd": "/tmp/project"]) } == -32002)
        #expect(await remoteCode { try await engine.connection.request(.initialize) } == -32602)
        engine.endInput()
        #expect(try await engine.exitStatus() == 0)
    }

    /// 2,000 requests in flight at once: both pipes fill, neither side may deadlock or lose a reply.
    @Test func manyRequestsInFlightAllGetAnswered() async throws {
        let engine = try await Engine()
        _ = try await engine.connection.request(.initialize, InitializeParams())
        let codes = await withTaskGroup(of: Int?.self) { group in
            for _ in 0..<2000 {
                group.addTask { await remoteCode { try await engine.connection.request(.listPresets) } }
            }
            return await group.reduce(into: [Int?]()) { $0.append($1) }
        }
        #expect(codes.count == 2000 && codes.allSatisfy { $0 == -32601 }, "E1 has no _rf/listPresets yet")
        engine.endInput()
        #expect(try await engine.exitStatus() == 0)
    }

    /// Engine dies mid-request: the pending request fails at once, and a new generation works.
    @Test func killedEngineFailsPendingAndANewOneStarts() async throws {
        let first = try await Engine(generation: 1)
        _ = try await first.connection.request(.initialize, InitializeParams())
        kill(first.pid, SIGKILL)
        #expect(try await first.exitStatus() != nil)
        try await Task.sleep(for: .milliseconds(200))  // stdout EOF reaches the reader thread
        // Closed by the reader's EOF (engineTerminated); never a 5 s timeout.
        await #expect(throws: ConnectionError.engineTerminated) {
            try await first.connection.request(.listSessions, timeout: .seconds(5))
        }
        #expect(await first.connection.closedBy == .engineTerminated)
        first.endInput()
        let second = try await Engine(generation: 2)
        let result = try object(try await second.connection.request(.initialize, InitializeParams()))
        #expect(result["protocolVersion"] as? Int == 1)
        second.endInput()
        #expect(try await second.exitStatus() == 0)
    }

    /// GUARD #12 LOW: engines that end on every path leave no fd and no zombie behind.
    /// An end counts as leaked only if the same fd number still points at the same pipe end, so fds
    /// other suites open and close at the same time cannot fail or hide it.
    @Test func enginesLeaveNoFdOrZombie() async throws {
        var pids: [pid_t] = [], ends: [PipeEnd] = []
        do {
            let ended = try await Engine()
            _ = try await ended.connection.request(.initialize, InitializeParams())
            ended.endInput()
            #expect(try await ended.exitStatus() == 0)
            await ended.connection.close()
            let dropped = try await Engine()  // never ended: deinit kills and reaps it
            await dropped.connection.close()
            pids = [ended.pid, dropped.pid]
            ends = ended.ends + dropped.ends
            #expect(ends.count == 8)
            #expect(dropped.ends.contains { $0.isOpen }, "the check can see an open end")
        }
        for pid in pids { #expect(waitpid(pid, nil, WNOHANG) == -1 && errno == ECHILD, "pid \(pid) not reaped") }
        #expect(ends.filter { $0.isOpen }.map { $0.fd } == [], "engine pipe fds still open")
    }
}

/// One pipe end held by this process: fd number plus (device, inode) of what it pointed at.
struct PipeEnd {
    let fd: Int32, device: Int32, inode: UInt64
    init?(fd: Int32) {
        guard let id = Self.identity(fd) else { return nil }
        (self.fd, device, inode) = (fd, id.0, id.1)
    }
    var isOpen: Bool { Self.identity(fd).map { $0 == (device, inode) } ?? false }
    static func identity(_ fd: Int32) -> (Int32, UInt64)? {
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFIFO else { return nil }
        return (info.st_dev, info.st_ino)
    }
}

/// Against the test-only `engine-rust/examples/slow_engine` (the real stdio loop and limits, plus a
/// `session/prompt` that holds its slot until `session/cancel`). Needs `RF_ENGINE_SLOW_BINARY`.
@Suite(.enabled(if: ProcessInfo.processInfo.environment["RF_ENGINE_SLOW_BINARY"] != nil), .timeLimit(.minutes(1)))
struct RealEngineBusyTests {
    typealias Engine = RealEngineConnectionTests.Engine
    let inFlightCap = 32  // engine-rust io::Limits::default().in_flight (ADR-0001 T1)

    func slowEngine() async throws -> Engine {
        let engine = try await Engine(variable: "RF_ENGINE_SLOW_BINARY")
        _ = try await engine.connection.request(.initialize, RealEngineConnectionTests.InitializeParams())
        return engine
    }

    /// Fails the test (instead of hanging) if `body` takes longer than `seconds`. Does not wait for a
    /// body that never ends (a task group would, at its end), so a missing failure path fails fast.
    func within<T: Sendable>(_ seconds: Double, _ body: @escaping @Sendable () async throws -> T) async throws -> T {
        let once = Once()
        return try await withCheckedThrowingContinuation { (done: CheckedContinuation<T, Error>) in
            let work = Task {
                do {
                    let value = try await body()
                    if once.claim() { done.resume(returning: value) }
                } catch {
                    if once.claim() { done.resume(throwing: error) }
                }
            }
            Task {
                try? await Task.sleep(for: .seconds(seconds))
                guard once.claim() else { return }
                work.cancel()
                done.resume(throwing: TimedOut(seconds: seconds))
            }
        }
    }

    struct TimedOut: Error { let seconds: Double }

    final class Once: @unchecked Sendable {  // guarded by `lock`
        private let lock = NSLock()
        private var taken = false
        func claim() -> Bool { lock.withLock { defer { taken = true }; return !taken } }
    }

    func waitUntil(_ condition: @Sendable () async -> Bool) async throws {
        for _ in 0..<100 where !(await condition()) { try await Task.sleep(for: .milliseconds(20)) }
    }

    /// ADR-0001 amend 1 against the real loop: 33rd request gets -32001 at once, only it fails,
    /// the connection stays up, the held ones finish after cancel, later requests still work.
    @Test func serverBusyFromRealEngineIsAPlainFailure() async throws {
        let engine = try await slowEngine()
        let connection = engine.connection
        let held = (0..<inFlightCap).map { _ in Task { try await connection.request(.prompt, ["sessionId": "s"]) } }
        try await Task.sleep(for: .milliseconds(300))  // all 32 reach the engine and hold a slot
        let refused: Int? = try await within(2) {
            do { _ = try await connection.request(.prompt, ["sessionId": "t"]); return nil }
            catch let ConnectionError.remote(code, _) { return code }
        }
        #expect(refused == -32001)
        #expect(await connection.closedBy == nil, "busy must not drop the engine")
        try await connection.notify(.cancel, ["sessionId": "s"])
        for task in held {
            let result = try await within(5) { try await task.value }
            #expect(String(decoding: result, as: UTF8.self).contains("cancelled"))
        }
        let after: Int? = try await within(2) {
            do { _ = try await connection.request(.listSessions); return nil }
            catch let ConnectionError.remote(code, _) { return code }
        }
        #expect(after == -32601, "a slot is free again; the method itself is not in this engine")
        engine.endInput()
        #expect(try await engine.exitStatus() == 0)
    }

    /// GUARD #12 LOW: requests already waiting when the engine dies fail with engineTerminated at once
    /// (prompts have no timeout, so without this they would hang forever).
    @Test func killWhileRequestsArePendingFailsThemAtOnce() async throws {
        let engine = try await slowEngine()
        let connection = engine.connection
        let pending = (0..<5).map { _ in Task { try await connection.request(.prompt, ["sessionId": "s"]) } }
        try await Task.sleep(for: .milliseconds(300))
        kill(engine.pid, SIGKILL)
        for task in pending {
            let error: ConnectionError? = try await within(2) {
                do { _ = try await task.value; return nil } catch let error as ConnectionError { return error }
            }
            #expect(error == .engineTerminated)
        }
        #expect(try await engine.exitStatus() != nil)
        try await waitUntil { await connection.closedBy != nil }
        #expect(await connection.closedBy == .engineTerminated)
    }
}
