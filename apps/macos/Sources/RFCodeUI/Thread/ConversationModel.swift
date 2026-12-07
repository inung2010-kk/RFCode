import Foundation
import Observation

// S6a (RF-ENGINE-ARCH-v1 §S6): the conversation and its composer, view and model only. The engine wiring
// (session/prompt, agent_message_chunk, session/cancel) is S6b; tool progress (_rf/work) is #91 W1.

enum ConversationStrings {
    static let keys = ["Send", "Message", "Ask RF Code to change, explain, or run something…"]
}

/// One turn's text in the conversation: what the user sent, or what the agent streamed back.
package struct ChatMessage: Identifiable, Hashable, Sendable {
    package enum Role: Hashable, Sendable { case user, agent }
    package let id: Int
    package let role: Role
    package var text: String
}

/// The open session's messages, its draft, and whether a reply is streaming. Chunks carry the turn they belong
/// to, so a chunk that arrives after Stop, or for an older turn, is dropped.
@MainActor @Observable package final class ConversationModel {
    package private(set) var messages: [ChatMessage] = []
    package private(set) var isStreaming = false
    package var draft = ""
    /// Mirrors the composer's focus so the approval bar can turn its keys off (README §6 S6 rule).
    package internal(set) var composerFocused = false
    private var turn = 0
    private var replyIndex: Int?

    package init(messages: [ChatMessage] = []) { self.messages = messages }

    /// Whitespace-only drafts don't send, and nothing sends while a reply streams.
    package var canSend: Bool { !isStreaming && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// Moves the draft into the conversation and starts a turn. Returns the turn and the prompt for the engine.
    @discardableResult package func send() -> (turn: Int, prompt: String)? {
        guard canSend else { return nil }
        let prompt = draft
        draft = ""
        turn += 1
        replyIndex = nil
        messages.append(ChatMessage(id: messages.count, role: .user, text: prompt))
        isStreaming = true
        return (turn, prompt)
    }

    /// Appends one streamed chunk to this turn's reply, in arrival order.
    package func receive(_ chunk: String, turn: Int) {
        guard isStreaming, turn == self.turn else { return }
        if let replyIndex {
            messages[replyIndex].text += chunk
        } else {
            replyIndex = messages.count
            messages.append(ChatMessage(id: messages.count, role: .agent, text: chunk))
        }
    }

    /// The engine ended the turn.
    package func finish(turn: Int) {
        guard turn == self.turn else { return }
        isStreaming = false
    }

    /// Stop Response: ends the turn here at once; the text so far stays, later chunks are dropped.
    package func stop() { isStreaming = false }
}

/// Keys the conversation reacts to (README §6 S6 merge rule, ATLAS 12-08).
package enum ConversationKey: Hashable, Sendable, CaseIterable { case returnKey, shiftReturn, escape, commandPeriod }

package enum KeyOutcome: Hashable, Sendable {
    case send, allowOnce, deny, stop
    /// The composer takes the key and does nothing (↩ while a reply streams or a request waits).
    case swallow
    /// Not ours: the system handles it (⇧↩ inserts a line break, Esc in the composer).
    case pass
}

package enum ConversationKeys {
    /// While the composer has focus the approval keys are off, so a waiting request can't take the composer's ↩
    /// or Esc; the approval buttons stay clickable. Outside the composer, ↩ allows once and Esc denies.
    package static func route(_ key: ConversationKey, composerFocused: Bool, awaitingApproval: Bool,
                               streaming: Bool) -> KeyOutcome {
        switch key {
        case .commandPeriod: return streaming || awaitingApproval ? .stop : .pass
        case .shiftReturn: return .pass
        case .returnKey where composerFocused: return streaming || awaitingApproval ? .swallow : .send
        case .returnKey: return awaitingApproval ? .allowOnce : .pass
        case .escape: return awaitingApproval && !composerFocused ? .deny : .pass
        }
    }
}
