import Foundation
import Testing
import RFEngineKit
@testable import RFCodeUI

private let fakeKey = "not-a-real-key-SWIFT-0005"

/// Stands in for the engine (ADR 0005 §2.1), no pipes, no process. Records what it received.
private actor FakeConnectionEngine: ConnectionClient {
    var calls: [String] = []
    var secrets: [String] = []
    var seq = 0
    var refuseSet = false
    var keyState = ConnectionStatus.State.ready

    func refuseSetConnection() { refuseSet = true }
    func keyResult(_ state: ConnectionStatus.State) { keyState = state }

    private func next(_ state: ConnectionStatus.State, code: String? = nil, model: String? = nil,
                      hint: String? = nil) -> ConnectionStatus {
        seq += 1
        return ConnectionStatus(seq: seq, kind: state == .none ? nil : "byok", state: state, code: code, model: model, keyHint: hint)
    }

    func listConnections() async throws -> ConnectionList {
        calls.append("list")
        let rows = [ConnectionKindInfo(kind: "byok", available: true, locked: nil, label: "Sample Endpoint"),
                    ConnectionKindInfo(kind: "claude_code", available: false, locked: "release_gate", label: "Claude Code")]
        return ConnectionList(kinds: rows, active: next(.none))
    }

    func setByok(baseURL: String, model: String) async throws -> ConnectionStatus {
        calls.append("set \(baseURL) \(model)")
        if refuseSet { throw ConnectionError.remote(code: -32000, message: "connection_locked") }
        return next(.none)
    }

    func connectKey(_ secret: Redacted<String>) async throws -> ConnectionStatus {
        calls.append("key")
        secrets.append(String(decoding: try JSONEncoder().encode(secret), as: UTF8.self))
        return keyState == .ready ? next(.ready, model: "sample-model", hint: "0005") : next(.error, code: "storage_failed")
    }

    func disconnect(kind: String) async throws -> ConnectionStatus {
        calls.append("disconnect \(kind)")
        return next(.none)
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1))) struct ByokConnectionModelTests {
    private func filled(_ engine: FakeConnectionEngine) async -> ByokConnectionModel {
        let model = ByokConnectionModel(client: engine)
        await model.refresh()
        model.baseURL = "https://api.example.com/v1"
        model.model = "sample-model"
        model.key.field = fakeKey
        return model
    }

    /// GUARD #62 LOW-1: without an engine nothing can be typed or saved.
    @Test func withoutEngineEverythingIsDisabled() {
        let model = ByokConnectionModel()
        model.baseURL = "https://api.example.com/v1"
        model.model = "m"
        model.key.field = fakeKey
        #expect(!model.canEdit)
        #expect(!model.canSave)
    }

    /// ADR 0005 order: setConnection, then the key once. C3: the field is empty, the key never printable.
    @Test func saveSetsConnectionThenSendsKeyOnce() async {
        let engine = FakeConnectionEngine()
        let model = await filled(engine)
        await model.save()
        #expect(await engine.calls == ["list", "set https://api.example.com/v1 sample-model", "key"])
        #expect(await engine.secrets == ["\"\(fakeKey)\""])
        #expect(model.key.field == "")
        #expect(model.summary == .connected(name: "Sample Endpoint", model: "sample-model"))
        #expect(model.status?.keyHint == "0005")
        #expect(!String(describing: model.key).contains(fakeKey))
        #expect("\(Redacted(fakeKey))" == "<redacted>")
    }

    /// L4: a refused setConnection (e.g. connection_locked) sends no key and leaves the state at none.
    @Test func refusedConnectionSendsNoKeyAndStaysNone() async {
        let engine = FakeConnectionEngine()
        await engine.refuseSetConnection()
        let model = await filled(engine)
        await model.save()
        #expect(await engine.secrets.isEmpty)
        #expect(model.key.field == "")
        #expect(model.summary == .none)
        #expect(model.failure == .requestFailed)
    }

    /// §2.4: an error status maps to `.failed` with its code (error tone).
    @Test func errorStatusMapsToFailed() async {
        let engine = FakeConnectionEngine()
        await engine.keyResult(.error)
        let model = await filled(engine)
        await model.save()
        #expect(model.summary == .failed(name: "Sample Endpoint", code: "storage_failed"))
        #expect(model.summary.tone == .error)
    }

    /// §2.2: a status not newer than the last one is dropped.
    @Test func staleStatusIsIgnored() async {
        let model = await filled(FakeConnectionEngine())
        await model.save()
        model.apply(ConnectionStatus(seq: 1, kind: nil, state: .none))
        #expect(model.summary != .none)
        await model.disconnect()
        #expect(model.summary == .none)
    }

    @Test func urlChecks() {
        let model = ByokConnectionModel()
        model.baseURL = "http://localhost:8080/v1"
        #expect(model.urlIssue == .insecure)
        model.baseURL = "ftp://example.com"
        #expect(model.urlIssue == .invalid)
        model.baseURL = "not a url"
        #expect(model.urlIssue == .invalid)
        model.baseURL = "https://api.example.com/v1"
        #expect(model.urlIssue == nil)
    }
}
