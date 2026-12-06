import Foundation
import Testing
@testable import RFEngineKit

/// ADR 0005 §2.1 on the wire: method names and params exactly as the contract (the engine rejects unknown
/// fields), and §2.3 results decode. Uses the in-memory FakeEngine pipes; no engine process.
@Suite(.timeLimit(.minutes(1))) struct ConnectionContractTests {
    private let status = #"{"seq":3,"kind":"byok","state":"ready","model":"sample-model","keyHint":"0005"}"#

    private func answer(_ engine: FakeEngine, _ result: String) async throws -> [String: Any] {
        let request = try await engine.next()
        let id = try #require(request["id"] as? Int)
        engine.send(#"{"jsonrpc":"2.0","id":\#(id),"result":\#(result)}"#)
        return request
    }

    @Test func setConnectionSendsByokParams() async throws {
        let engine = await FakeEngine()
        let client = EngineConnectionClient(engine.connection)
        async let result = client.setByok(baseURL: "https://api.example.com/v1", model: "sample-model")
        let request = try await answer(engine, status)
        #expect(request["method"] as? String == "_rf/setConnection")
        let params = try #require(request["params"] as? [String: Any])
        #expect(params["kind"] as? String == "byok")
        #expect(params["params"] as? [String: String] == ["baseUrl": "https://api.example.com/v1", "model": "sample-model"])
        #expect(params.count == 2)
        #expect(try await result == ConnectionStatus(seq: 3, kind: "byok", state: .ready, model: "sample-model", keyHint: "0005"))
    }

    @Test func connectKeySendsKindAndSecretOnly() async throws {
        let engine = await FakeEngine()
        let client = EngineConnectionClient(engine.connection)
        async let result = client.connectKey(Redacted("not-a-real-key-SWIFT-0005"))
        let request = try await answer(engine, status)
        #expect(request["method"] as? String == "_rf/connectKey")
        #expect(request["params"] as? [String: String] == ["kind": "byok", "secret": "not-a-real-key-SWIFT-0005"])
        #expect(try await result.keyHint == "0005")
    }

    /// `_rf/login` sends the kind only: no token, no account secret crosses to the engine or back.
    @Test func loginSendsKindOnly() async throws {
        let engine = await FakeEngine()
        let client = EngineConnectionClient(engine.connection)
        async let started = client.login()
        let request = try await answer(engine, "{}")
        #expect(request["method"] as? String == "_rf/login")
        #expect(request["params"] as? [String: String] == ["kind": "codex_app_server"])
        #expect(try await started == nil)

        async let refused = client.login()
        _ = try await answer(engine, #"{"seq":4,"kind":"codex_app_server","state":"error","code":"codex_unavailable"}"#)
        #expect(try await refused?.code == "codex_unavailable")
    }

    @Test func listAndDisconnectDecode() async throws {
        let engine = await FakeEngine()
        let client = EngineConnectionClient(engine.connection)
        async let list = client.listConnections()
        let request = try await answer(engine, #"""
            {"kinds":[{"kind":"byok","available":true,"locked":null,"label":"API Key"},
            {"kind":"claude_code","available":false,"locked":"release_gate","label":"Claude Code"}],
            "active":{"seq":1,"kind":null,"state":"none"}}
            """#.replacingOccurrences(of: "\n", with: ""))
        #expect(request["method"] as? String == "_rf/listConnections")
        let decoded = try await list
        #expect(decoded.kinds.map(\.locked) == [nil, "release_gate"])
        #expect(decoded.active.state == .none)

        async let off = client.disconnect(kind: "byok")
        let second = try await answer(engine, #"{"seq":2,"kind":null,"state":"none"}"#)
        #expect(second["method"] as? String == "_rf/disconnect")
        #expect(second["params"] as? [String: String] == ["kind": "byok"])
        #expect(try await off.seq == 2)
    }

    /// An error status carries its §3 code; a kind the app doesn't know still decodes.
    @Test func errorAndUnknownKindDecode() throws {
        let data = Data(#"{"seq":9,"kind":"future_kind","state":"error","code":"something_new"}"#.utf8)
        let decoded = try JSONDecoder().decode(ConnectionStatus.self, from: data)
        #expect(decoded.state == .error && decoded.code == "something_new" && decoded.kind == "future_kind")
    }

    /// ADR 0005 §2.3: `signedIn` is optional on the wire (older engines, other rows) and reads false when absent.
    @Test func signedInDecodesAndDefaultsToFalse() throws {
        let rows = try JSONDecoder().decode([ConnectionKindInfo].self, from: Data(#"""
            [{"kind":"codex_app_server","available":true,"locked":null,"label":"ChatGPT Plan","signedIn":true},
             {"kind":"byok","available":true,"locked":null,"label":"API Key"},
             {"kind":"codex_app_server","available":true,"label":"ChatGPT Plan","signedIn":false}]
            """#.utf8))
        #expect(rows.map(\.signedIn) == [true, false, false])
        #expect(rows[2].locked == nil)
    }
}
