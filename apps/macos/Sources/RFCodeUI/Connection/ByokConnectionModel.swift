import Foundation
import Observation
import RFEngineKit

/// Settings > Connection > API Key, over ADR 0005 (`_rf/setConnection` then `_rf/connectKey`).
/// Without an engine (`client == nil`, today's app) every field is disabled: nothing typed here could
/// go anywhere (GUARD #62 LOW-1). The key goes through `KeyEntryModel`, so the field is empty before
/// the request leaves and the app never keeps it (ADR 0005 §4.1, C3).
@MainActor @Observable
package final class ByokConnectionModel {
    package enum URLIssue: Equatable { case invalid, insecure }
    package enum Failure: Equatable {
        /// The engine answered the request with a JSON-RPC error (e.g. `connection_locked`), or it timed out.
        case requestFailed
    }

    /// Editing the URL withdraws an earlier http confirmation (GUARD #67 MEDIUM-1).
    package var baseURL = "" { didSet { if baseURL != oldValue { insecureConfirmed = false } } }
    /// The user accepted sending the key over plain http to this exact `baseURL` (RF-ENGINE-ARCH §3.6).
    package private(set) var insecureConfirmed = false
    package var model = ""
    package let key: KeyEntryModel
    package private(set) var status: ConnectionStatus?
    package private(set) var failure: Failure?
    package private(set) var isBusy = false
    @ObservationIgnored private let client: (any ConnectionClient)?
    @ObservationIgnored private var label = "API Key"

    package init(client: (any ConnectionClient)? = nil) {
        self.client = client
        let box = StatusBox()
        key = KeyEntryModel { secret in
            guard let client else { throw ConnectionError.engineTerminated }
            let status = try await client.connectKey(secret)
            await box.deliver(status)
            return status.keyHint ?? ""
        }
        box.model = self
    }

    package var hasEngine: Bool { client != nil }
    package var canEdit: Bool { client != nil && !isBusy }

    private var trimmedURL: String { baseURL.trimmingCharacters(in: .whitespaces) }

    /// http to a literal loopback address (127.0.0.0/8, ::1) never leaves this Mac and needs no confirmation.
    /// `localhost` is a name that can be remapped, so it is treated like any other http host. Decided on the
    /// host text alone, no DNS (RF-ENGINE-ARCH §3.6): strict dotted decimal only, so `127.1`, hex, leading
    /// zeros, signs, percent-escapes and `::ffff:127.0.0.1` all ask first.
    package var isLoopbackHTTP: Bool {
        guard let url = URL(string: trimmedURL), url.scheme?.lowercased() == "http",
              let host = url.host(percentEncoded: true) else { return false }
        if host == "::1" || host == "[::1]" { return true }
        let octets = host.split(separator: ".", omittingEmptySubsequences: false)
        return octets.count == 4 && octets.allSatisfy(Self.isDecimalOctet) && octets[0] == "127"
    }

    /// 0-255 written as plain ASCII digits, without a leading zero (GUARD #67 LOW-2).
    private static func isDecimalOctet(_ text: Substring) -> Bool {
        guard (1...3).contains(text.count), text.allSatisfy({ ("0"..."9").contains($0) }),
              text == "0" || text.first != "0", let value = Int(text) else { return false }
        return value <= 255
    }

    /// Other http is allowed but must be confirmed before the key is sent; anything not http(s) is refused.
    package var urlIssue: URLIssue? {
        guard !trimmedURL.isEmpty else { return nil }
        guard let url = URL(string: trimmedURL), let scheme = url.scheme?.lowercased(), url.host() != nil else { return .invalid }
        switch scheme {
        case "https": return nil
        case "http": return isLoopbackHTTP ? nil : .insecure
        default: return .invalid
        }
    }

    package var canSave: Bool {
        canEdit && !trimmedURL.isEmpty && urlIssue != .invalid && !model.trimmingCharacters(in: .whitespaces).isEmpty
            && !key.field.isEmpty
    }

    /// Save must ask first: plain http to a host that isn't a loopback literal, not yet confirmed.
    package var needsInsecureConfirmation: Bool { urlIssue == .insecure && !insecureConfirmed }

    package func confirmInsecure() { if urlIssue == .insecure { insecureConfirmed = true } }

    /// What the shell shows (ADR 0005 §2.4 mapping).
    package var summary: ConnectionSummary {
        guard let status, status.kind == "byok" else { return .none }
        switch status.state {
        case .none: return .none
        case .ready: return .connected(name: label, model: status.model)
        case .error: return .failed(name: label, code: status.code ?? "")
        }
    }

    /// Engine start or Settings opening: take the engine's current state (resets `seq`, §2.2).
    package func refresh() async {
        guard let client else { return }
        do {
            let list = try await client.listConnections()
            if let row = list.kinds.first(where: { $0.kind == "byok" }) { label = row.label }
            status = nil
            apply(list.active)
            failure = nil
        } catch {
            failure = .requestFailed
        }
    }

    /// Choose BYOK with this endpoint and model, then send the key once. A failed `setConnection` sends no key.
    package func save() async {
        guard canSave, !needsInsecureConfirmation, let client else { return }
        isBusy = true
        failure = nil
        defer { isBusy = false }
        do {
            apply(try await client.setByok(baseURL: trimmedURL,
                                           model: model.trimmingCharacters(in: .whitespaces)))
        } catch {
            key.field = ""
            failure = .requestFailed
            return
        }
        guard !key.field.isEmpty else { failure = .requestFailed; return }
        await key.submit()
        if key.state == .failed { failure = .requestFailed }
    }

    package func disconnect() async {
        guard let client else { return }
        do { apply(try await client.disconnect(kind: "byok")); failure = nil } catch { failure = .requestFailed }
    }

    /// Drops anything not newer than what was last applied (requests and, later, `_rf/connection`).
    package func apply(_ new: ConnectionStatus) {
        if let status, new.seq <= status.seq { return }
        status = new
    }
}

/// Lets the key sender reach the model without capturing `self` before init ends.
@MainActor private final class StatusBox {
    weak var model: ByokConnectionModel?
    func deliver(_ status: ConnectionStatus) { model?.apply(status) }
}
