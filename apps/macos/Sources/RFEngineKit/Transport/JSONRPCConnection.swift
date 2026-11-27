import Foundation

package enum ConnectionError: Error, Equatable {
    case timeout, engineTerminated, lineTooLong, protocolViolation, writeFailed(errno: Int32)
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
/// Ends on EOF, an over-long or malformed line, a write error or `close`: then every pending request
/// fails, every responder goes dead and `notifications` finishes. Never reused: restart = new object.
package actor JSONRPCConnection {
    package let generation: Int
    package nonisolated let notifications: AsyncStream<(IncomingNotification, Data?)>
    package nonisolated let requests: AsyncStream<IncomingRequest>
    package private(set) var droppedResponses = 0, unknownNotifications: [String: Int] = [:]
    package private(set) var closedBy: ConnectionError?

    private let writeFD: Int32
    private let reader: PipeReader
    private let abandonResults: [IncomingMethod: Data]
    private let notify: AsyncStream<(IncomingNotification, Data?)>.Continuation
    private let incoming: AsyncStream<IncomingRequest>.Continuation
    private var nextID = 1
    private var pending: [Int: CheckedContinuation<Data, Error>] = [:]

    /// `abandonResults`: raw JSON result sent for a responder dropped unanswered.
    package init(readFD: Int32, writeFD: Int32, generation: Int, abandonResults: [IncomingMethod: Data] = [:],
                 reader: PipeReader? = nil) {
        _ = fcntl(writeFD, F_SETNOSIGPIPE, 1)  // a dead engine gives EPIPE, not a SIGPIPE that kills the app
        self.writeFD = writeFD
        self.generation = generation
        self.abandonResults = abandonResults
        self.reader = reader ?? PipeReader(fd: readFD)
        (notifications, notify) = AsyncStream.makeStream(bufferingPolicy: .bufferingNewest(Limits.maxQueuedLines))
        (requests, incoming) = AsyncStream.makeStream()
    }

    package func start() {
        let lines = reader.lines()
        Task { [reader] in
            do {
                for try await line in lines {
                    reader.release(line.count)
                    guard receive(line) else { return }
                }
                close(.engineTerminated)
            } catch {
                close(error is LineFramer.LineTooLong ? .lineTooLong : .engineTerminated)
            }
        }
    }

    package func request(_ method: OutgoingMethod, _ params: some Encodable & Sendable = [String: String](),
                         timeout: Duration? = nil) async throws -> Data {
        try Task.checkCancellation()
        if let closedBy { throw closedBy }
        let id = nextID
        nextID += 1
        let line = try JSONRPCMessage.line(RequestEnvelope(id: id, method: method.rawValue, params: params))
        if let limit = timeout ?? method.defaultTimeout {
            Task { try? await Task.sleep(for: limit); fail(id, ConnectionError.timeout) }
        }
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                pending[id] = continuation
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
        for continuation in pending.values { continuation.resume(throwing: reason) }
        pending.removeAll()
        notify.finish()
        incoming.finish()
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
        pending.removeValue(forKey: id)?.resume(throwing: error)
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
            if let continuation = id.flatMap({ pending.removeValue(forKey: $0) }) { continuation.resume(returning: result) }
            else { droppedResponses += 1 }
        case .error(let id, let code, let text):
            if let continuation = id.flatMap({ pending.removeValue(forKey: $0) }) {
                continuation.resume(throwing: ConnectionError.remote(code: code, message: text))
            } else { droppedResponses += 1 }
        case .notification(let method, let params):
            if let known = IncomingNotification(rawValue: method) { notify.yield((known, params)) }
            else { unknownNotifications[method, default: 0] += 1 }
        case .request(let id, let method, let params):
            if let known = IncomingMethod(rawValue: method) {
                incoming.yield(IncomingRequest(method: known, params: params, responder: Responder(self, generation, id, known)))
            } else if let line = try? JSONRPCMessage.line(ErrorEnvelope(id: id, error: .init(code: -32601, message: "Method not found"))) {
                write(line)
            }
        }
        return closedBy == nil
    }

    /// Whole line or close: write(2) loop, EINTR retried, EPIPE/other errors close the connection.
    private func write(_ line: Data) {
        guard closedBy == nil else { return }
        let failure: Int32? = line.withUnsafeBytes { bytes in
            var offset = 0
            while offset < bytes.count {
                let count = Darwin.write(writeFD, bytes.baseAddress! + offset, bytes.count - offset)
                if count < 0 { if errno == EINTR { continue }; return errno }
                offset += count
            }
            return nil
        }
        if let failure { close(.writeFailed(errno: failure)) }
    }
}
