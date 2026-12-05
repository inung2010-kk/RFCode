import Observation
import RFEngineKit
import SwiftUI

/// The ChatGPT plan connection as the screen shows it (SPEC-r2-chatgpt-status §2). Decided in the order
/// locked → signing in → engine state. Signing in is the app's own state (a sign-in request in flight);
/// the engine has no sign-in signal yet.
package enum ChatGPTState: Equatable, Sendable {
    case notConnected, signingIn, ready(limitReached: Bool), error(ChatGPTError), locked

    package static let kind = "codex_app_server"

    /// `list == nil` (no engine yet) can't be chosen either, so it reads as locked.
    package static func resolve(list: ConnectionList?, status: ConnectionStatus?, signingIn: Bool) -> Self {
        guard let list, let row = list.kinds.first(where: { $0.kind == kind }), row.available, row.locked == nil
        else { return .locked }
        let status = status ?? list.active
        if status.code == "connection_locked" { return .locked }
        if signingIn { return .signingIn }
        guard status.kind == kind else { return .notConnected }
        switch status.state {
        case .none: return .notConnected
        case .ready: return .ready(limitReached: false)
        // ADR 0003 §7 `chatgpt_usage_limit` is "ready, limit reached", not an error (SPEC §3).
        case .error: return status.code == "chatgpt_usage_limit" ? .ready(limitReached: true) : .error(ChatGPTError(code: status.code))
        }
    }
}

/// ADR 0003 §7 codes by the fixed text they get (SPEC §4). Codes not listed read "Can’t Connect".
package enum ChatGPTError: Equatable, Sendable {
    case signInFailed, signInAgain, cantConnect

    package init(code: String?) {
        switch code {
        case "chatgpt_consent_declined", "chatgpt_account_mismatch", "chatgpt_client_invalid": self = .signInFailed
        case "chatgpt_signin_required", "chatgpt_auth_expired": self = .signInAgain
        default: self = .cantConnect
        }
    }
}

package enum ChatGPTAction: String, CaseIterable, Sendable {
    case continueWithChatGPT = "Continue with ChatGPT", reopenBrowser = "Reopen Browser", cancel = "Cancel"
    case switchAccount = "Switch Account", manageUsage = "Manage Usage", signOut = "Sign Out…"
    case useAnotherConnection = "Use Another Connection…", tryAgain = "Try Again"

    /// The button title, also its String Catalog key.
    package var titleKey: String { rawValue }

    /// The Blossom mark is drawn only inside "Continue with ChatGPT" (SPEC §1).
    package var showsBlossom: Bool { self == .continueWithChatGPT }
}

/// What sits in the dot's place: only ok, warn and error get a dot; locked gets a lock (SPEC §1, §3).
package enum StatusMark: Equatable, Sendable { case none, lock, dot(StatusTone) }

/// What the settings row, card and status bar show for one state (SPEC §3, §4).
package struct ChatGPTDisplay: Equatable {
    package var mark: StatusMark
    /// Settings row text (also what VoiceOver reads); status bar text, nil when ChatGPT isn't shown there.
    package var rowKey: String, statusBarKey: String?
    /// Card text, or the error box's bold line and explanation (`isAlert`, announced once).
    package var titleKey: String?, detailKey: String?, isAlert = false
    package var actions: [ChatGPTAction] = [], defaultAction: ChatGPTAction?
    /// State text is ink-2 in every state (SPEC-r2 38).
    package let statusInk = RFTokens.ink2
    package static let accessibilityKey = "ChatGPT Plan, %@"

    package init(_ state: ChatGPTState) {
        switch state {
        case .notConnected:
            (mark, rowKey, statusBarKey) = (.none, "Not Connected", "No Connection")
            (titleKey, detailKey) = ("Use your ChatGPT plan",
                                     "Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.")
            (actions, defaultAction) = ([.continueWithChatGPT], .continueWithChatGPT)
        case .signingIn:
            (mark, rowKey, statusBarKey) = (.dot(.warn), "Signing In…", "Signing In…")
            (titleKey, detailKey, actions) = ("Waiting for sign-in in your browser…", nil, [.reopenBrowser, .cancel])
        case .ready(false):
            // The account label after "ChatGPT Plan · " isn't in the contract yet (SPEC §3 row 3).
            (mark, rowKey, statusBarKey, titleKey, detailKey) = (.dot(.ok), "In Use", "ChatGPT Plan", nil, nil)
            actions = [.switchAccount, .manageUsage, .signOut]
        case .ready(true):
            (mark, rowKey, statusBarKey, titleKey, detailKey) = (.dot(.warn), "Usage Limit Reached", "Usage Limit Reached", nil, nil)
            (actions, defaultAction) = ([.manageUsage, .useAnotherConnection], .manageUsage)
        case .error(let error):
            let (short, title, detail, action): (String, String, String, ChatGPTAction) = switch error {
            case .signInFailed: ("Sign-In Failed", "Couldn’t sign in to ChatGPT.", "Try again. Your sessions are kept.", .continueWithChatGPT)
            case .signInAgain: ("Sign In Again", "Sign in again to keep using your ChatGPT plan.", "Your sessions are kept.", .continueWithChatGPT)
            case .cantConnect: ("Can’t Connect", "RF Code couldn’t start the ChatGPT connection.", "Your messages are kept.", .tryAgain)
            }
            (mark, rowKey, statusBarKey, titleKey, detailKey) = (.dot(.error), short, short, title, detail)
            (isAlert, actions, defaultAction) = (true, [action], action)
        case .locked:
            (mark, rowKey, statusBarKey, detailKey) = (.lock, "Not Available", nil, nil)
            titleKey = "ChatGPT plan isn’t available in this version of RF Code."
        }
    }

    /// "Continue with ChatGPT" is shown only when it can be pressed, never greyed out (SPEC §1).
    package func visibleActions(canSignIn: Bool) -> [ChatGPTAction] {
        actions.filter { $0 != .continueWithChatGPT || canSignIn }
    }

    package static let allStates: [ChatGPTState] = [.notConnected, .signingIn, .ready(limitReached: false),
        .ready(limitReached: true), .error(.signInFailed), .error(.signInAgain), .error(.cantConnect), .locked]

    /// String Catalog keys ("Continue with ChatGPT" stays English and isn't a key, SPEC-r2 §2).
    package static let catalogKeys: [String] = allStates.map(ChatGPTDisplay.init)
        .flatMap { [$0.rowKey, $0.statusBarKey, $0.titleKey, $0.detailKey].compactMap(\.self) }
        + ChatGPTAction.allCases.filter { !$0.showsBlossom }.map(\.titleKey) + [accessibilityKey, "Signing in"]
}

/// Reads the ChatGPT row of `_rf/listConnections` and later `_rf/connection` statuses (stale seqs dropped).
@MainActor @Observable
package final class ChatGPTConnectionModel {
    private let client: (any ConnectionClient)?
    package private(set) var list: ConnectionList?
    package private(set) var status: ConnectionStatus?
    /// Set while a sign-in request is in flight. No sign-in request exists until E-C3 lands in the app.
    package private(set) var signingIn = false

    package init(client: (any ConnectionClient)?) { self.client = client }

    package var state: ChatGPTState { .resolve(list: list, status: status, signingIn: signingIn) }
    /// No sign-in request in `ConnectionClient` yet, so "Continue with ChatGPT" stays hidden.
    package var canSignIn: Bool { false }
    /// The card's requests aren't in `ConnectionClient` yet: all disabled (Continue hidden) until E-C3 is wired.
    package func isEnabled(_ action: ChatGPTAction) -> Bool { action == .continueWithChatGPT && canSignIn }

    package func refresh() async {
        guard let client, let new = try? await client.listConnections() else { return }
        list = new
        apply(new.active)
    }

    package func apply(_ new: ConnectionStatus) {
        if let status, new.seq <= status.seq { return }
        status = new
    }
}

/// Dot or lock plus the state text in ink-2. VoiceOver reads "ChatGPT Plan, <state>"; the mark is decorative.
struct ChatGPTStatusLabel: View {
    let display: ChatGPTDisplay

    var body: some View {
        HStack(spacing: 6) {
            switch display.mark {
            case .dot(let tone): StatusDot(tone)
            case .lock: Image(systemName: "lock.fill").foregroundStyle(display.statusInk).accessibilityHidden(true)
            case .none: EmptyView()
            }
            Text(LocalizedStringKey(display.rowKey)).font(.caption).foregroundStyle(display.statusInk)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("ChatGPT Plan, \(Text(LocalizedStringKey(display.rowKey)))"))
    }
}
