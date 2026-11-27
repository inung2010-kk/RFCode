import Foundation
import Testing
@testable import RFEngineKit

/// In-memory "engine": two pipes, no process. The test writes engine lines and reads app lines.
final class FakeEngine: Sendable {
    let toApp = Pipe(), fromApp = Pipe()
    let connection: JSONRPCConnection

    init(generation: Int = 1, abandon: [IncomingMethod: Data] = [:]) async {
        connection = JSONRPCConnection(readFD: toApp.fileHandleForReading.fileDescriptor,
                                       writeFD: fromApp.fileHandleForWriting.fileDescriptor,
                                       generation: generation, abandonResults: abandon)
        await connection.start()
    }

    func send(_ text: String) { toApp.fileHandleForWriting.write(Data((text + "\n").utf8)) }
    func endOfFile() { try? toApp.fileHandleForWriting.close() }

    struct NoLine: Error {}

    /// Next line the app wrote, as a JSON object. Fails after 5 s without a byte (a missing reply
    /// must fail the test, not hang it — a blocked read(2) ignores Swift Testing's time limit).
    func next() throws -> [String: Any] {
        let fd = fromApp.fileHandleForReading.fileDescriptor
        var line = Data(), byte: UInt8 = 0
        while true {
            var ready = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            guard poll(&ready, 1, 5000) == 1, read(fd, &byte, 1) == 1 else { throw NoLine() }
            if byte == 0x0A { break }
            line.append(byte)
        }
        return try #require(try JSONSerialization.jsonObject(with: line) as? [String: Any])
    }
}

func settle() async throws { try await Task.sleep(for: .milliseconds(50)) }

@Suite(.timeLimit(.minutes(1)))  // a hung read fails the test instead of the CI job
struct JSONRPCConnectionTests {
    @Test func outOfOrderResponsesMatchTheirRequests() async throws {
        let engine = await FakeEngine()
        let first = Task { try await engine.connection.request(.listPresets) }
        let second = Task { try await engine.connection.request(.listSessions) }
        let a = try engine.next(), b = try engine.next()
        #expect(a["id"] as? Int != b["id"] as? Int && a["jsonrpc"] as? String == "2.0")
        for (request, value) in [(b, "B"), (a, "A")] {
            engine.send(#"{"jsonrpc":"2.0","id":\#(request["id"] as! Int),"result":"\#(value)\#(request["method"] as! String)"}"#)
        }
        // Each reply carries its request's method name, so matching is checked whatever the send order.
        #expect(String(decoding: try await first.value, as: UTF8.self).hasSuffix(#"_rf/listPresets""#))
        #expect(String(decoding: try await second.value, as: UTF8.self).hasSuffix(#"_rf/listSessions""#))
    }

    @Test func remoteErrorIsThrown() async throws {
        let engine = await FakeEngine()
        let reply = Task { try await engine.connection.request(.initialize) }
        let id = try engine.next()["id"] as! Int
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"error":{"code":-32602,"message":"bad"}}"#)
        await #expect(throws: ConnectionError.remote(code: -32602, message: "bad")) { try await reply.value }
    }

    @Test func timeoutThenLateResponseIsDroppedAndCounted() async throws {
        let engine = await FakeEngine()
        let reply = Task { try await engine.connection.request(.listPresets, timeout: .milliseconds(50)) }
        let id = try engine.next()["id"] as! Int
        Task { try await Task.sleep(for: .seconds(5)); reply.cancel() }  // no timeout fired -> Cancellation, fails
        await #expect(throws: ConnectionError.timeout) { try await reply.value }
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"result":1}"#)
        engine.send(#"{"jsonrpc":"2.0","id":999,"result":1}"#)
        try await settle()
        #expect(await engine.connection.droppedResponses == 2)
    }

    @Test func cancellationFailsThePendingRequest() async throws {
        let engine = await FakeEngine()
        let task = Task { try await engine.connection.request(.prompt) }
        _ = try engine.next()
        task.cancel()
        await #expect(throws: CancellationError.self) { try await task.value }
    }

    @Test func unknownNotificationIsCountedNotPassedOn() async throws {
        let engine = await FakeEngine()
        engine.send(#"{"jsonrpc":"2.0","method":"_rf/future","params":{"secret":"x"}}"#)
        engine.send(#"{"jsonrpc":"2.0","method":"session/update","params":{"n":1}}"#)
        var iterator = engine.connection.notifications.makeAsyncIterator()
        let first = await iterator.next()
        #expect(first?.0 == .update && first?.1 == Data(#"{"n":1}"#.utf8))
        #expect(await engine.connection.unknownNotifications == ["_rf/future": 1])
    }

    @Test func incomingRequestAnsweredOnceAndUnknownGets32601() async throws {
        let engine = await FakeEngine()
        engine.send(#"{"jsonrpc":"2.0","id":7,"method":"fs/write_text_file","params":{}}"#)
        let refusal = try engine.next()
        #expect(refusal["id"] as? Int == 7 && (refusal["error"] as? [String: Any])?["code"] as? Int == -32601)
        engine.send(#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"h":"abc"}}"#)
        var requests = engine.connection.requests.makeAsyncIterator()
        let request = try #require(await requests.next())
        #expect(request.method == .requestPermission && request.params == Data(#"{"h":"abc"}"#.utf8))
        #expect(await request.responder.respond(["outcome": "ok"]))
        #expect(await !request.responder.respond(["outcome": "again"]))
        let answer = try engine.next()
        #expect(answer["id"] as? String == "p1" && (answer["result"] as? [String: String]) == ["outcome": "ok"])
    }

    @Test func droppedResponderSendsTheAbandonResult() async throws {
        let engine = await FakeEngine(abandon: [.requestPermission: Data(#"{"outcome":"reject"}"#.utf8)])
        engine.send(#"{"jsonrpc":"2.0","id":5,"method":"session/request_permission"}"#)
        var requests = engine.connection.requests.makeAsyncIterator()
        _ = await requests.next()  // dropped unanswered
        let answer = try engine.next()
        #expect(answer["id"] as? Int == 5 && (answer["result"] as? [String: String]) == ["outcome": "reject"])
    }

    @Test func responderOfAnotherGenerationSendsNothing() async throws {
        let engine = await FakeEngine(generation: 2)
        let stale = Responder(engine.connection, 1, .int(9), .requestPermission)
        #expect(await !stale.respond(["outcome": "ok"]))
    }

    @Test(arguments: ["eof", "malformed", "tooLong"])
    func disconnectFailsEverythingPending(_ cause: String) async throws {
        let engine = await FakeEngine()
        engine.send(#"{"jsonrpc":"2.0","id":"p","method":"session/request_permission"}"#)
        var requests = engine.connection.requests.makeAsyncIterator()
        let held = try #require(await requests.next())
        let reply = Task { try await engine.connection.request(.prompt) }
        _ = try engine.next()
        switch cause {
        case "eof": engine.endOfFile()
        case "malformed": engine.send("{oops")
        default: engine.send(String(repeating: "x", count: Limits.maxLineBytes + 1))
        }
        let expected: ConnectionError = cause == "eof" ? .engineTerminated : cause == "malformed" ? .protocolViolation : .lineTooLong
        await #expect(throws: expected) { try await reply.value }
        #expect(await !held.responder.respond(["outcome": "ok"]))
        #expect(await requests.next() == nil)
        await #expect(throws: expected) { try await engine.connection.request(.listPresets) }
    }

    @Test func writeAfterEngineGoneIsAnErrorNotSIGPIPE() async throws {
        let engine = await FakeEngine()
        try engine.fromApp.fileHandleForReading.close()
        await #expect(throws: ConnectionError.writeFailed(errno: EPIPE)) { try await engine.connection.request(.listPresets) }
    }
}
