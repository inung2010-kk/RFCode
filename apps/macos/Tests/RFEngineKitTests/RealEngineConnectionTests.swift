import Foundation
import Testing
@testable import RFEngineKit

/// The S2 transport against a REAL engine process (Rust `engine-rust`, or the Bun build: same wire
/// contract, `engine/protocol-examples`). Needs `RF_ENGINE_BINARY=<rf-engine>`; skipped without it.
/// Checks the consumer side of the Rust switch: handshake, errors, backpressure, EOF exit, restart.
@Suite(.enabled(if: ProcessInfo.processInfo.environment["RF_ENGINE_BINARY"] != nil), .timeLimit(.minutes(1)))
struct RealEngineConnectionTests {
    /// One spawned engine: own pipes (no Foundation.Process, so every fd is closed exactly once).
    final class Engine: Sendable {
        let pid: pid_t, connection: JSONRPCConnection
        private let toEngine: Int32

        init(generation: Int = 1) async throws {
            var input: [Int32] = [0, 0], output: [Int32] = [0, 0]
            guard pipe(&input) == 0, pipe(&output) == 0 else { throw POSIXError(.EMFILE) }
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
            let path = ProcessInfo.processInfo.environment["RF_ENGINE_BINARY"]!
            var child: pid_t = 0
            let argv: [UnsafeMutablePointer<CChar>?] = [strdup(path), nil]
            let envp: [UnsafeMutablePointer<CChar>?] = [strdup("PATH=/usr/bin:/bin"), nil]
            defer { argv.forEach { free($0) }; envp.forEach { free($0) } }
            let rc = posix_spawn(&child, path, &actions, &attr, argv, envp)
            Darwin.close(input[0]); Darwin.close(output[1])
            guard rc == 0 else { throw POSIXError(POSIXErrorCode(rawValue: rc) ?? .ENOENT) }
            pid = child
            toEngine = input[1]
            connection = JSONRPCConnection(readFD: output[0], writeFD: input[1], generation: generation)
            await connection.start()
        }

        /// Engine exit status, or nil if it did not exit within `seconds`.
        func exitStatus(within seconds: Double = 5) async throws -> Int32? {
            for _ in 0..<Int(seconds * 20) {
                var status: Int32 = 0
                if waitpid(pid, &status, WNOHANG) == pid { return status }
                try await Task.sleep(for: .milliseconds(50))
            }
            kill(pid, SIGKILL)
            return nil
        }

        /// stdin EOF, the way the app ends a session. The writer fd is closed here only.
        func endInput() { Darwin.close(toEngine) }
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
}
