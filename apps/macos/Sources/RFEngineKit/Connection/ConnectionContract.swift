import Foundation

/// ADR 0005 §2.3 `Status`: what the engine says about the active connection. The engine is the only
/// source of truth; the app draws these values and nothing else.
package struct ConnectionStatus: Decodable, Equatable, Sendable {
    package enum State: String, Decodable, Sendable { case none, ready, error }

    /// Grows across the whole engine run; anything not newer than the last one seen is stale (§2.2).
    package let seq: Int
    /// `byok`, `codex_app_server`, `claude_code`, or nil when nothing is connected. Kept as text so a
    /// kind the app doesn't know yet doesn't break decoding.
    package let kind: String?
    package let state: State
    /// Only with `state == .error` (§3). Unknown codes are shown as a general error.
    package let code: String?
    package let model: String?
    /// BYOK only: the key's last 4 characters, absent for keys under 12 characters.
    package let keyHint: String?

    package init(seq: Int, kind: String?, state: State, code: String? = nil, model: String? = nil, keyHint: String? = nil) {
        (self.seq, self.kind, self.state, self.code, self.model, self.keyHint) = (seq, kind, state, code, model, keyHint)
    }
}

/// ADR 0005 §2.3 `Kind`: one row of `_rf/listConnections`.
package struct ConnectionKindInfo: Decodable, Equatable, Sendable {
    package let kind: String
    package let available: Bool
    /// `release_gate` or `unsupported_platform`; nil when the kind can be chosen.
    package let locked: String?
    package let label: String
    /// ADR 0005 §2.3 (#81 LOW-2): ChatGPT has a signed-in account, active or not. Only on an unlocked
    /// `codex_app_server` row; absent (older engine, other rows) reads false. No name, mail or token.
    package let signedIn: Bool

    package init(kind: String, available: Bool, locked: String?, label: String, signedIn: Bool = false) {
        (self.kind, self.available, self.locked, self.label, self.signedIn) = (kind, available, locked, label, signedIn)
    }

    private enum CodingKeys: String, CodingKey { case kind, available, locked, label, signedIn }

    package init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(kind: c.decode(String.self, forKey: .kind), available: c.decode(Bool.self, forKey: .available),
                      locked: c.decodeIfPresent(String.self, forKey: .locked), label: c.decode(String.self, forKey: .label),
                      signedIn: c.decodeIfPresent(Bool.self, forKey: .signedIn) ?? false)
    }
}

package struct ConnectionList: Decodable, Equatable, Sendable {
    package let kinds: [ConnectionKindInfo]
    package let active: ConnectionStatus

    package init(kinds: [ConnectionKindInfo], active: ConnectionStatus) { (self.kinds, self.active) = (kinds, active) }
}

/// The connection requests of ADR 0005 §2.1 the app sends today (BYOK). The settings screen talks to this,
/// so tests can stand in a fake engine without pipes.
package protocol ConnectionClient: Sendable {
    func listConnections() async throws -> ConnectionList
    func setByok(baseURL: String, model: String) async throws -> ConnectionStatus
    /// Sends the key once (§4.1). The caller has already emptied its field.
    func connectKey(_ secret: Redacted<String>) async throws -> ConnectionStatus
    func disconnect(kind: String) async throws -> ConnectionStatus
    /// `_rf/login` for ChatGPT (ADR 0005 §2.1). Result `{}`: the end arrives as `_rf/connection`. An engine
    /// that refuses at once answers with a `Status` instead, returned here. No token ever reaches the app.
    func login() async throws -> ConnectionStatus?
}

/// `ConnectionClient` over the engine's JSON-RPC connection. Params match ADR 0005 §2.1 exactly; the
/// engine rejects unknown fields, so nothing else is added.
package struct EngineConnectionClient: ConnectionClient {
    private let connection: JSONRPCConnection

    package init(_ connection: JSONRPCConnection) { self.connection = connection }

    private struct ByokParams: Encodable, Sendable { let baseUrl: String, model: String }
    private struct SetConnection: Encodable, Sendable { let kind = "byok", params: ByokParams }
    private struct ConnectKey: Encodable, Sendable { let kind = "byok", secret: Redacted<String> }
    private struct Disconnect: Encodable, Sendable { let kind: String }
    private struct Login: Encodable, Sendable { let kind = "codex_app_server" }

    package func listConnections() async throws -> ConnectionList {
        try decode(await connection.request(.listConnections))
    }

    package func setByok(baseURL: String, model: String) async throws -> ConnectionStatus {
        try decode(await connection.request(.setConnection, SetConnection(params: ByokParams(baseUrl: baseURL, model: model))))
    }

    package func connectKey(_ secret: Redacted<String>) async throws -> ConnectionStatus {
        try decode(await connection.request(.connectKey, ConnectKey(secret: secret)))
    }

    package func disconnect(kind: String) async throws -> ConnectionStatus {
        try decode(await connection.request(.disconnect, Disconnect(kind: kind)))
    }

    package func login() async throws -> ConnectionStatus? {
        let data = try await connection.request(.login, Login())
        return try? JSONDecoder().decode(ConnectionStatus.self, from: data)
    }

    private func decode<T: Decodable>(_ data: Data) throws -> T { try JSONDecoder().decode(T.self, from: data) }
}
