import Foundation
import Testing
@testable import RFEngineKit

/// Every FakeEngine lives until the test process ends, so its pipe fds are never closed and reused.
/// A finished test's reader thread can still sit in read(2) on its fd; once that number is reused by a
/// later test's pipe, the stale thread steals that test's lines (it fails NoLine or hangs).
private let retainedLock = NSLock()
nonisolated(unsafe) private var retainedEngines: [FakeEngine] = []

/// In-memory "engine": two pipes, no process. The test writes engine lines and reads app lines.
final class FakeEngine: Sendable {
    let toApp = Pipe(), fromApp = Pipe()
    let connection: JSONRPCConnection

    init(generation: Int = 1, abandon: [IncomingMethod: Data] = [:],
         writeCap: Int = Limits.maxQueuedWriteBytes) async {
        connection = JSONRPCConnection(readFD: toApp.fileHandleForReading.fileDescriptor,
                                       writeFD: fromApp.fileHandleForWriting.fileDescriptor,
                                       generation: generation, abandonResults: abandon, maxQueuedWriteBytes: writeCap)
        await connection.start()
        retainedLock.withLock { retainedEngines.append(self) }
    }

    func send(_ text: String) { toApp.fileHandleForWriting.write(Data((text + "\n").utf8)) }
    func endOfFile() { try? toApp.fileHandleForWriting.close() }

    /// Writes on a thread of its own (blocks while the app is not reading); stops at the first error.
    func sendInBackground(_ data: Data) {
        let handle = toApp.fileHandleForWriting
        _ = fcntl(handle.fileDescriptor, F_SETNOSIGPIPE, 1)
        Thread { try? handle.write(contentsOf: data) }.start()
    }

    struct NoLine: Error {}

    /// Next line the app wrote, as a JSON object. Fails after 5 s without a byte (a missing reply
    /// must fail the test, not hang it — a blocked read(2) ignores Swift Testing's time limit).
    /// The wait runs on a thread of its own: blocking a cooperative-pool thread for up to 5 s starves the
    /// connection actor that would write the line, once enough tests run in parallel (all fail NoLine).
    func next() async throws -> [String: Any] {
        let fd = fromApp.fileHandleForReading.fileDescriptor
        let line: Data = try await withCheckedThrowingContinuation { done in
            Thread {
                var line = Data(), byte: UInt8 = 0
                while true {
                    var ready = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                    guard poll(&ready, 1, 5000) == 1, read(fd, &byte, 1) == 1 else { return done.resume(throwing: NoLine()) }
                    if byte == 0x0A { break }
                    line.append(byte)
                }
                done.resume(returning: line)
            }.start()
        }
        return try #require(try JSONSerialization.jsonObject(with: line) as? [String: Any])
    }
}

func settle() async throws { try await Task.sleep(for: .milliseconds(50)) }

/// Upper bound for "this finishes, it does not hang" checks. The bug each guards against is a hang (a
/// blocked actor or thread never returns), so any finite bound catches it. With
/// LIBDISPATCH_COOPERATIVE_POOL_STRICT=1 the whole parallel run shares one pool thread, and the other
/// tests' ordinary work (encoding, string building) adds seconds of queueing that says nothing about
/// the code under test (GUARD #41 MEDIUM-1), so the bound widens there; normal runs keep the tight one.
func notHung(_ normal: Duration) -> Duration {
    ProcessInfo.processInfo.environment["LIBDISPATCH_COOPERATIVE_POOL_STRICT"] == "1" ? .seconds(15) : normal
}

@Suite(.timeLimit(.minutes(1)))  // a hung read fails the test instead of the CI job
struct JSONRPCConnectionTests {
    @Test func outOfOrderResponsesMatchTheirRequests() async throws {
        let engine = await FakeEngine()
        let first = Task { try await engine.connection.request(.listPresets) }
        let second = Task { try await engine.connection.request(.listSessions) }
        let a = try await engine.next()
        let b = try await engine.next()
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
        let id = try await engine.next()["id"] as! Int
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"error":{"code":-32602,"message":"bad"}}"#)
        await #expect(throws: ConnectionError.remote(code: -32602, message: "bad")) { try await reply.value }
    }

    /// ADR-0001 T1: the connection records the most requests ever waiting at once; answers do not lower it.
    @Test func peakPendingCountsRequestsWaitingAtOnce() async throws {
        let engine = await FakeEngine()
        #expect(await engine.connection.peakPending == 0)
        let replies = (0..<3).map { _ in Task { try await engine.connection.request(.listPresets) } }
        var ids: [Int] = []
        for _ in 0..<3 { ids.append(try await engine.next()["id"] as! Int) }
        #expect(await engine.connection.peakPending == 3)
        for id in ids { engine.send(#"{"jsonrpc":"2.0","id":\#(id),"result":1}"#) }
        for reply in replies { _ = try await reply.value }
        let later = Task { try await engine.connection.request(.listSessions) }
        engine.send(#"{"jsonrpc":"2.0","id":\#(try await engine.next()["id"] as! Int),"result":1}"#)
        _ = try await later.value
        #expect(await engine.connection.peakPending == 3)
    }

    /// ADR-0001 amend 1: over the engine's in-flight cap a request gets -32001 "Server busy" at once.
    /// The app treats it as one failed request: no retry, the connection and other requests go on.
    @Test func serverBusyFailsOnlyThatRequestWithoutRetry() async throws {
        let engine = await FakeEngine()
        let slow = Task { try await engine.connection.request(.listPresets) }
        let slowID = try await engine.next()["id"] as! Int
        let refused = Task { try await engine.connection.request(.listSessions) }
        let refusedID = try await engine.next()["id"] as! Int
        engine.send(#"{"jsonrpc":"2.0","id":\#(refusedID),"error":{"code":-32001,"message":"Server busy"}}"#)
        await #expect(throws: ConnectionError.remote(code: -32001, message: "Server busy")) { try await refused.value }
        #expect(await engine.connection.closedBy == nil, "busy is not a reason to drop the engine")
        // The next line the app writes is a new request with a new id, not a resend of the refused one.
        let after = Task { try await engine.connection.request(.listSessions) }
        let next = try await engine.next()
        #expect(next["method"] as? String == "_rf/listSessions" && next["id"] as? Int != refusedID)
        engine.send(#"{"jsonrpc":"2.0","id":\#(next["id"] as! Int),"result":"ok"}"#)
        engine.send(#"{"jsonrpc":"2.0","id":\#(slowID),"result":"done"}"#)
        #expect(String(decoding: try await after.value, as: UTF8.self) == #""ok""#)
        #expect(String(decoding: try await slow.value, as: UTF8.self) == #""done""#)
    }

    @Test func timeoutThenLateResponseIsDroppedAndCounted() async throws {
        let engine = await FakeEngine()
        let reply = Task { try await engine.connection.request(.listPresets, timeout: .milliseconds(50)) }
        let id = try await engine.next()["id"] as! Int
        _ = Task { try await Task.sleep(for: .seconds(5)); reply.cancel() }  // no timeout fired -> Cancellation, fails
        await #expect(throws: ConnectionError.timeout) { try await reply.value }
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"result":1}"#)
        engine.send(#"{"jsonrpc":"2.0","id":999,"result":1}"#)
        try await settle()
        #expect(await engine.connection.droppedResponses == 2)
    }

    @Test func cancellationFailsThePendingRequest() async throws {
        let engine = await FakeEngine()
        let task = Task { try await engine.connection.request(.prompt) }
        _ = try await engine.next()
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
        let refusal = try await engine.next()
        #expect(refusal["id"] as? Int == 7 && (refusal["error"] as? [String: Any])?["code"] as? Int == -32601)
        engine.send(#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"h":"abc"}}"#)
        var requests = engine.connection.requests.makeAsyncIterator()
        let request = try #require(await requests.next())
        #expect(request.method == .requestPermission && request.params == Data(#"{"h":"abc"}"#.utf8))
        #expect(await request.responder.respond(["outcome": "ok"]))
        #expect(await !request.responder.respond(["outcome": "again"]))
        let answer = try await engine.next()
        #expect(answer["id"] as? String == "p1" && (answer["result"] as? [String: String]) == ["outcome": "ok"])
    }

    @Test func droppedResponderSendsTheAbandonResult() async throws {
        let engine = await FakeEngine(abandon: [.requestPermission: Data(#"{"outcome":"reject"}"#.utf8)])
        engine.send(#"{"jsonrpc":"2.0","id":5,"method":"session/request_permission"}"#)
        var requests = engine.connection.requests.makeAsyncIterator()
        _ = await requests.next()  // dropped unanswered
        let answer = try await engine.next()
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
        _ = try await engine.next()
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

    // GUARD #6 HIGH-1: the engine not reading must not stall the actor (timeouts, receive, close).
    static let big = String(repeating: "a", count: 200_000)  // > the 64 KB pipe buffer

    @Test func engineNotReadingStillTimesOutAndStaysResponsive() async throws {
        let engine = await FakeEngine()
        let clock = ContinuousClock(), start = clock.now
        await #expect(throws: ConnectionError.timeout) {
            try await engine.connection.request(.listPresets, ["p": Self.big], timeout: .milliseconds(200))
        }
        #expect(clock.now - start < notHung(.seconds(2)))
        #expect(await engine.connection.closedBy == nil)  // actor answers while the writer is stuck
    }

    @Test func closeWhileEngineNotReadingFailsPending() async throws {
        let engine = await FakeEngine()
        let reply = Task { try await engine.connection.request(.prompt, ["p": Self.big]) }
        try await settle()
        await engine.connection.close()
        await #expect(throws: ConnectionError.engineTerminated) { try await reply.value }
    }

    @Test func bothSidesWritingAMegabyteDoNotDeadlock() async throws {
        let engine = await FakeEngine()
        let update = #"{"jsonrpc":"2.0","method":"session/update","params":{"t":""# + String(repeating: "u", count: 1000) + "\"}}\n"
        engine.sendInBackground(Data(String(repeating: update, count: 1000).utf8))
        let reply = Task { try await engine.connection.request(.prompt, ["p": String(repeating: "b", count: 1 << 20)]) }
        var received = 0
        for await _ in engine.connection.notifications { received += 1; if received == 1000 { break } }
        let id = try await engine.next()["id"] as! Int  // the 1 MB request arrived whole
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"result":1}"#)
        #expect(try await reply.value == Data("1".utf8) && received == 1000)
    }

    // GUARD #6 MEDIUM-1: a slow consumer means every notification arrives or the connection closes.
    @Test func notificationBacklogClosesInsteadOfDropping() async throws {
        let engine = await FakeEngine()
        engine.sendInBackground(Data(String(repeating: #"{"jsonrpc":"2.0","method":"session/update","params":{}}"# + "\n", count: 3000).utf8))
        try await Task.sleep(for: .milliseconds(500))
        var received = 0
        for await _ in engine.connection.notifications { received += 1 }
        #expect(await engine.connection.closedBy == .backlogFull && received == Limits.maxQueuedLines)
        // The fd is not closed to free the blocked background writer: the stopped PipeReader can still
        // be in read(2) on it, and would then read the next test's pipe once that number is reused.
        // The writer thread stays blocked until the test process ends.
    }

    @Test func unsentBytesOverTheCapCloseTheConnection() async throws {
        // Small cap, same ratio as the real one (3 x 0.45 cap > cap). With the real 16 MB cap, building and
        // encoding 3 x 7 MB took 1-2 s of one pool thread: under LIBDISPATCH_COOPERATIVE_POOL_STRICT=1 that
        // starved engineNotReadingStillTimesOut's 2 s bound (GUARD #41 MEDIUM-1; the cap logic is size-free).
        let cap = 256 << 10
        let engine = await FakeEngine(writeCap: cap)  // never reads
        let chunk = String(repeating: "c", count: cap * 9 / 20)
        let replies = (0..<3).map { _ in Task { try await engine.connection.request(.prompt, ["p": chunk]) } }
        _ = Task { try await Task.sleep(for: .seconds(5)); replies.forEach { $0.cancel() } }  // no cap -> fails
        for reply in replies { await #expect(throws: ConnectionError.backlogFull) { try await reply.value } }
        #expect(await engine.connection.closedBy == .backlogFull)
    }
}
