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
    /// Runs while `setConnection` is in flight (to empty the key field mid-save).
    var duringSet: (@MainActor @Sendable () -> Void)?
    var keyState = ConnectionStatus.State.ready

    func refuseSetConnection() { refuseSet = true }
    func keyResult(_ state: ConnectionStatus.State) { keyState = state }
    func onSet(_ action: @escaping @MainActor @Sendable () -> Void) { duringSet = action }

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
        if let duringSet { await duringSet() }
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

    func login() async throws -> ConnectionStatus? { nil }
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
        await model.disconnect()
        #expect(model.failure == nil) // GUARD #67 LOW-3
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

    /// §2.2: a status not newer than the last one (older or equal seq, GUARD #67 LOW-4) is dropped.
    @Test func staleStatusIsIgnored() async {
        let model = await filled(FakeConnectionEngine())
        await model.save()
        model.apply(ConnectionStatus(seq: 1, kind: nil, state: .none))
        model.apply(ConnectionStatus(seq: model.status?.seq ?? 0, kind: nil, state: .none))
        #expect(model.summary != .none)
        await model.disconnect()
        #expect(model.summary == .none)
    }

    /// GUARD #67 MEDIUM-1 (RF-ENGINE-ARCH §3.6): remote http sends nothing until confirmed; editing the URL
    /// withdraws the confirmation; a loopback literal needs none.
    @Test func remoteHTTPNeedsConfirmation() async {
        let engine = FakeConnectionEngine()
        let model = await filled(engine)
        model.baseURL = "http://api.example.com/v1"
        await model.save()
        #expect(await engine.calls == ["list"])
        model.confirmInsecure()
        model.baseURL = "http://api.example.com/v2"
        #expect(model.needsInsecureConfirmation)
        model.confirmInsecure()
        await model.save()
        #expect(await engine.calls == ["list", "set http://api.example.com/v2 sample-model", "key"])

        let local = await filled(FakeConnectionEngine())
        local.baseURL = "http://127.0.0.1:8080/v1"
        #expect(!local.needsInsecureConfirmation)
    }

    /// GUARD #67 LOW-1/2 (RF-ENGINE-ARCH §3.6): only strict dotted-decimal 127/8 and ::1 skip the
    /// confirmation. Private and public IPs, names, short/hex/zero-padded/signed/escaped forms all ask.
    @Test func onlyStrictLoopbackLiteralsSkipConfirmation() {
        let model = ByokConnectionModel(client: FakeConnectionEngine())
        for host in ["127.0.0.1", "127.255.255.254", "127.0.0.0", "[::1]"] {
            model.baseURL = "http://\(host):8080/v1"
            #expect(model.isLoopbackHTTP && model.urlIssue == nil, "\(host)")
        }
        for host in ["10.0.0.5", "192.168.0.2", "128.0.0.1", "126.0.0.1", "localhost", "127.1", "0x7f.0.0.1",
                     "127.0.0.01", "0127.0.0.1", "127.+0.0.1", "127.0.0.256", "%31%32%37.0.0.1",
                     "[::ffff:127.0.0.1]", "127.0.0.1.example.com"] {
            model.baseURL = "http://\(host)/v1"
            #expect(!model.isLoopbackHTTP && model.urlIssue != nil, "\(host)")
        }
    }

    /// GUARD #67 LOW-3: a successful refresh clears an earlier failure.
    @Test func refreshClearsFailure() async {
        let engine = FakeConnectionEngine()
        await engine.refuseSetConnection()
        let model = await filled(engine)
        await model.save()
        #expect(model.failure == .requestFailed)
        await model.refresh()
        #expect(model.failure == nil)
    }

    /// GUARD #67 LOW-3: if the key field is emptied while setConnection is in flight, no key is sent
    /// and the save is reported as failed.
    @Test func keyEmptiedDuringSaveSendsNoKey() async {
        let engine = FakeConnectionEngine()
        let model = await filled(engine)
        await engine.onSet { [weak model] in model?.key.field = "" }
        await model.save()
        #expect(await engine.secrets.isEmpty)
        #expect(model.failure == .requestFailed)
    }

    @Test func urlChecks() {
        let model = ByokConnectionModel(client: FakeConnectionEngine())
        (model.baseURL, model.model, model.key.field) = ("   ", "m", fakeKey)
        #expect(!model.canSave) // GUARD #67 LOW-2
        model.baseURL = "http://localhost:8080/v1"
        #expect(model.urlIssue == .insecure)
        model.baseURL = "http://127.0.0.1:8080/v1"
        #expect(model.urlIssue == nil && model.isLoopbackHTTP)
        model.baseURL = "http://[::1]:8080/v1"
        #expect(model.urlIssue == nil && model.isLoopbackHTTP)
        model.baseURL = "http://127.example.com/v1"
        #expect(model.urlIssue == .insecure && !model.isLoopbackHTTP)
        model.baseURL = "ftp://example.com"
        #expect(model.urlIssue == .invalid)
        model.baseURL = "not a url"
        #expect(model.urlIssue == .invalid)
        model.baseURL = "https://api.example.com/v1"
        #expect(model.urlIssue == nil)
    }
}
