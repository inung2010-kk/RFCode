import Foundation
import Observation
import RFEngineKit

/// The state behind an API key `SecureField` (plan §5, S4). Provider-neutral: the same rules hold for an
/// OpenAI-compatible key and the Claude Agent key (Agent SDK WO: API key only). Which request carries the
/// key is injected as `send`, so this type does not depend on the S3 `EngineClient` or on ADR-0002.
///
/// Rules (plan §5):
/// 1. The app keeps no copy: the field is emptied before `send` runs, and nothing else holds the key.
/// 2. Sent once. A failure (time-out, lost connection, rejection) never resends; the user types it again.
/// 3. Errors are not shown: any failure becomes `.failed`, the error text (which may echo the key or the
///    provider's raw reply) is dropped here.
/// 4. `print`, `dump`, the debugger summary and `Mirror` show no field content.
/// Limit (reported to GUARD as is): Swift `String` may leave copies (SecureField binding, encoder buffers);
/// clearing the field cannot guarantee the bytes are gone from memory.
@MainActor @Observable
package final class KeyEntryModel {
    package enum State: Equatable, Sendable {
        case idle, sending
        /// `hint` is what the engine returns (e.g. last 4 characters) [PIXEL decides the display].
        case stored(hint: String)
        case failed
    }

    /// Bound to the `SecureField`.
    package var field = ""
    package private(set) var state = State.idle
    @ObservationIgnored private let send: @Sendable (Redacted<String>) async throws -> String

    package init(send: @escaping @Sendable (Redacted<String>) async throws -> String) {
        self.send = send
    }

    /// No-op while a key is on its way. Returns once the engine answered or the send failed.
    package func submit() async {
        guard state != .sending else { return }
        let key = field.trimmingCharacters(in: .whitespacesAndNewlines)
        field = ""
        guard !key.isEmpty else { return }
        state = .sending
        do {
            state = .stored(hint: try await send(Redacted(key)))
        } catch {
            state = .failed
        }
    }
}

extension KeyEntryModel: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    package nonisolated var description: String { "KeyEntryModel(<redacted>)" }
    package nonisolated var debugDescription: String { description }
    package nonisolated var customMirror: Mirror { Mirror(self, children: [], displayStyle: .class) }
}
