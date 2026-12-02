import Foundation

package enum ConnectionError: Error, Equatable {
    /// backlogFull: a bounded queue overflowed; close, never drop silently (like a broken line, §9.1-4).
    case timeout, engineTerminated, lineTooLong, protocolViolation, backlogFull, writeFailed(errno: Int32)
    case remote(code: Int, message: String)
}

/// A request the engine sent us. `responder` answers it once; if it is dropped unanswered, the
/// connection sends the abandon result given at init (S3/S5 supply ACP "reject") — same effect as
/// "UI gone = reject" (ARCH §3.3). Params are passed through untouched (hashes stay the engine's).
package struct IncomingRequest: Sendable {
    package let method: IncomingMethod
    package let params: Data?
    package let responder: Responder
}

package final class Responder: Sendable {
    private let connection: JSONRPCConnection, generation: Int, id: JSONRPCID, method: IncomingMethod
    private let answered = NSLock.Flag()

    init(_ connection: JSONRPCConnection, _ generation: Int, _ id: JSONRPCID, _ method: IncomingMethod) {
        (self.connection, self.generation, self.id, self.method) = (connection, generation, id, method)
    }

    /// false (and nothing sent) if already answered or the connection/generation is gone.
    package func respond(_ result: some Encodable & Sendable) async -> Bool {
        guard answered.claim() else { return false }
        return await connection.reply(generation, ResponseEnvelope(id: id, result: result))
    }

    deinit {
        guard answered.claim() else { return }
        let (connection, generation, id, method) = (connection, generation, id, method)
        Task { await connection.abandoned(generation, id, method) }
    }
}

extension NSLock {
    final class Flag: @unchecked Sendable {  // guarded by `lock`
        private let lock = NSLock()
        private var taken = false
        func claim() -> Bool { lock.withLock { defer { taken = true }; return !taken } }
    }
}

/// One engine run (one generation). Line-delimited JSON-RPC over two fds; ids count from 1.
/// Ends on EOF, an over-long or malformed line, a write error, a full backlog or `close`: then every
/// pending request fails, every responder goes dead and both streams finish. Never reused: restart =
/// new object. Writes go through `LineWriter`, so the actor never blocks on the engine.
/// The fds stay the caller's. Close them only after `shutdown()` has returned: until then the reader
/// or writer thread may still touch the fd numbers, which a new pipe could by then have reused.
package actor JSONRPCConnection {
    package let generation: Int
    package nonisolated let notifications: AsyncStream<(IncomingNotification, Data?)>
    package nonisolated let requests: AsyncStream<IncomingRequest>
    package private(set) var droppedResponses = 0, unknownNotifications: [String: Int] = [:]
    package private(set) var closedBy: ConnectionError?
    /// Most requests ever waiting for an answer at once on this connection (ADR-0001 T1: must stay
    /// below the engine's in-flight cap of 32, or the extra ones get -32001).
    package private(set) var peakPending = 0

    private let writer: LineWriter
    private let reader: PipeReader
    private let abandonResults: [IncomingMethod: Data]
    private let notify: AsyncStream<(IncomingNotification, Data?)>.Continuation
    private let incoming: AsyncStream<IncomingRequest>.Continuation
    private var nextID = 1
    private var pending: [Int: (continuation: CheckedContinuation<Data, Error>, timer: Task<Void, Never>?)] = [:]

    /// `abandonResults`: raw JSON result sent for a responder dropped unanswered.
    /// `maxQueuedWriteBytes`: unsent-bytes cap (tests use a small one, so reaching it costs no seconds of encoding).
    package init(readFD: Int32, writeFD: Int32, generation: Int, abandonResults: [IncomingMethod: Data] = [:],
                 reader: PipeReader? = nil, maxQueuedWriteBytes: Int = Limits.maxQueuedWriteBytes) {
        writer = LineWriter(fd: writeFD, maxQueuedBytes: maxQueuedWriteBytes)
        self.generation = generation
        self.abandonResults = abandonResults
        self.reader = reader ?? PipeReader(fd: readFD)
        (notifications, notify) = AsyncStream.makeStream(bufferingPolicy: .bufferingOldest(Limits.maxQueuedLines))
        (requests, incoming) = AsyncStream.makeStream(bufferingPolicy: .bufferingOldest(Limits.maxQueuedRequests))
    }

    package func start() {
        writer.start { [weak self] failure in Task { await self?.close(.writeFailed(errno: failure)) } }
        let lines = reader.lines()
        Task { [weak self, reader] in  // weak: reading must not keep a dropped connection alive
            do {
                for try await line in lines {
                    reader.release(line.count)
                    guard let connection = self, await connection.receive(line) else { return }
                }
                await self?.close(.engineTerminated)
            } catch {
                await self?.close(error is LineFramer.LineTooLong ? .lineTooLong : .engineTerminated)
            }
        }
    }

    deinit {  // dropped without `shutdown`: still stop both threads (nothing is pending here)
        reader.stop()
        writer.stop()
        notify.finish()
        incoming.finish()
    }

    package func request(_ method: OutgoingMethod, _ params: some Encodable & Sendable = [String: String](),
                         timeout: Duration? = nil) async throws -> Data {
        try Task.checkCancellation()
        if let closedBy { throw closedBy }
        let id = nextID
        nextID += 1
        let line = try JSONRPCMessage.line(RequestEnvelope(id: id, method: method.rawValue, params: params))
        let limit = timeout ?? method.defaultTimeout
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let timer = limit.map { limit in
                    Task { try? await Task.sleep(for: limit); if !Task.isCancelled { fail(id, ConnectionError.timeout) } }
                }
                pending[id] = (continuation, timer)
                peakPending = max(peakPending, pending.count)
                write(line)
            }
        } onCancel: {
            Task { await self.fail(id, CancellationError()) }
        }
    }

    package func notify(_ method: OutgoingNotification, _ params: some Encodable & Sendable) throws {
        if let closedBy { throw closedBy }
        write(try JSONRPCMessage.line(RequestEnvelope(id: nil, method: method.rawValue, params: params)))
    }

    package func close(_ reason: ConnectionError = .engineTerminated) {
        guard closedBy == nil else { return }
        closedBy = reason
        reader.stop()
        writer.stop()
        for entry in pending.values { entry.timer?.cancel(); entry.continuation.resume(throwing: reason) }
        pending.removeAll()
        notify.finish()
        incoming.finish()
    }

    /// `close`, then wait until the reader and writer threads have ended. After this returns, neither
    /// thread touches the fds again, so the owner may close them (S2b `EngineProcess`: always this way).
    package func shutdown(_ reason: ConnectionError = .engineTerminated) async {
        close(reason)
        await reader.finished()
        await writer.finished()
    }

    func reply(_ generation: Int, _ envelope: some Encodable) -> Bool {
        guard generation == self.generation, closedBy == nil, let line = try? JSONRPCMessage.line(envelope) else { return false }
        write(line)
        return closedBy == nil
    }

    func abandoned(_ generation: Int, _ id: JSONRPCID, _ method: IncomingMethod) {
        // Raw result spliced in after a compact re-serialise (so it holds no 0x0A).
        guard generation == self.generation, let raw = abandonResults[method],
              let object = try? JSONSerialization.jsonObject(with: raw, options: .fragmentsAllowed),
              let result = try? JSONSerialization.data(withJSONObject: object, options: [.fragmentsAllowed, .withoutEscapingSlashes]),
              let encodedID = try? JSONEncoder().encode(id) else { return }
        write(Data(#"{"jsonrpc":"2.0","id":"#.utf8) + encodedID + Data(#","result":"#.utf8) + result + Data("}\n".utf8))
    }

    private func fail(_ id: Int, _ error: any Error) {
        settle(id)?.resume(throwing: error)
    }

    /// Takes the pending request and stops its timer (no sleeping timers pile up).
    private func settle(_ id: Int?) -> CheckedContinuation<Data, Error>? {
        guard let id, let entry = pending.removeValue(forKey: id) else { return nil }
        entry.timer?.cancel()
        return entry.continuation
    }

    /// false = connection closed (stop reading).
    private func receive(_ line: Data) -> Bool {
        guard closedBy == nil else { return false }
        guard let message = try? JSONRPCMessage(decoding: line) else {
            close(.protocolViolation)  // plan §3.4 proposal: a broken line means later lines can't be trusted
            return false
        }
        switch message {
        case .response(let id, let result):
            if let continuation = settle(id) { continuation.resume(returning: result) }
            else { droppedResponses += 1 }
        case .error(let id, let code, let text):
            if let continuation = settle(id) {
                continuation.resume(throwing: ConnectionError.remote(code: code, message: text))
            } else { droppedResponses += 1 }
        case .notification(let method, let params):
            guard let known = IncomingNotification(rawValue: method) else { unknownNotifications[method, default: 0] += 1; break }
            if case .dropped = notify.yield((known, params)) { close(.backlogFull) }
        case .request(let id, let method, let params):
            if let known = IncomingMethod(rawValue: method) {
                if case .dropped = incoming.yield(IncomingRequest(method: known, params: params,
                                                                  responder: Responder(self, generation, id, known))) {
                    close(.backlogFull)
                }
            } else if let line = try? JSONRPCMessage.line(ErrorEnvelope(id: id, error: .init(code: -32601, message: "Method not found"))) {
                write(line)
            }
        }
        return closedBy == nil
    }

    /// Queued for the writer thread; past the writer's cap (`maxQueuedWriteBytes`, default
    /// `Limits.maxQueuedWriteBytes`) unsent, the connection closes.
    private func write(_ line: Data) {
        guard closedBy == nil else { return }
        if !writer.enqueue(line) { close(.backlogFull) }
    }
}
