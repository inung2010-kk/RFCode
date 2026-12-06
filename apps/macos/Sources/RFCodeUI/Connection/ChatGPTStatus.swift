import Observation
import RFEngineKit
import SwiftUI

/// The ChatGPT plan connection as the screen shows it (SPEC-r2-chatgpt-status §2). Decided in the order
/// locked → signing in → engine state → `signedIn`. Signing in is the app's own state (a sign-in request in flight);
/// the engine has no sign-in signal yet.
package enum ChatGPTState: Equatable, Sendable {
    case notConnected, signingIn, ready(limitReached: Bool), error(ChatGPTError), locked
    /// Signed in to ChatGPT while another connection (or none) is active (SPEC §3, #81 LOW-2).
    case signedIn
    /// Before the first `_rf/listConnections` answer: neutral, nothing shown or read (GUARD #81 LOW-1).
    case loading

    package static let kind = "codex_app_server"

    /// `list == nil` (no engine yet) can't be chosen either, so it reads as locked.
    package static func resolve(list: ConnectionList?, status: ConnectionStatus?, signingIn: Bool) -> Self {
        guard let list, let row = list.kinds.first(where: { $0.kind == kind }), row.available, row.locked == nil
        else { return .locked }
        let status = status ?? list.active
        if status.code == "connection_locked" { return .locked }
        if signingIn { return .signingIn }
        guard status.kind == kind, status.state != .none else { return row.signedIn ? .signedIn : .notConnected }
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
    case useAnotherConnection = "Use Another Connection…", tryAgain = "Try Again", useChatGPTPlan = "Use ChatGPT Plan"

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
    package var isLoading = false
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
        case .signedIn:
            // No dot (only the active connection gets one), not in the status bar; names aren't in the contract.
            (mark, rowKey, statusBarKey) = (.none, "Signed In", nil)
            (titleKey, detailKey) = ("Signed in to ChatGPT. Not in use.", nil)
            (actions, defaultAction) = ([.useChatGPTPlan, .signOut], .useChatGPTPlan)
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
        case .loading:
            (mark, rowKey, statusBarKey, titleKey, detailKey, isLoading) = (.none, "", nil, nil, nil, true)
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
        .ready(limitReached: true), .error(.signInFailed), .error(.signInAgain), .error(.cantConnect), .locked, .signedIn]

    /// String Catalog keys ("Continue with ChatGPT" stays English and isn't a key, SPEC-r2 §2).
    package static let catalogKeys: [String] = allStates.map(ChatGPTDisplay.init)
        .flatMap { [$0.rowKey, $0.statusBarKey, $0.titleKey, $0.detailKey].compactMap(\.self) }
        + ChatGPTAction.allCases.filter { !$0.showsBlossom }.map(\.titleKey) + [accessibilityKey, "Signing in"]
}

/// Only the OpenAI authorize page may be opened from an engine-sent URL (ADR 0003 §3). Judged on the parsed
/// URL, no DNS. The URL is never logged or kept: it carries `state` and `code_challenge`.
package enum ChatGPTSignInURL {
    package static func isAllowed(_ text: String) -> Bool {
        // The fixed prefix already rules out other schemes, hosts, ports and userinfo; the parsed host is
        // checked again as ARCH asked, and the URL must parse whole with no fragment.
        guard text.hasPrefix("https://auth.openai.com/api/accounts/authorize?"),
              let url = URLComponents(string: text, encodingInvalidCharacters: false),
              url.host == "auth.openai.com", url.fragment == nil else { return false }
        return true
    }
}

/// Reads the ChatGPT row of `_rf/listConnections` and later `_rf/connection` statuses (stale seqs dropped).
@MainActor @Observable
package final class ChatGPTConnectionModel {
    private let client: (any ConnectionClient)?
    package private(set) var list: ConnectionList?
    package private(set) var status: ConnectionStatus?
    /// Set from "Continue" until a status for the sign-in arrives or the user cancels.
    package private(set) var signingIn = false
    private var loaded = false

    package init(client: (any ConnectionClient)?) { self.client = client }

    package var state: ChatGPTState {
        client != nil && !loaded ? .loading : .resolve(list: list, status: status, signingIn: signingIn)
    }
    /// Continue needs an engine; the state already hides it where it doesn't belong.
    package var canSignIn: Bool { client != nil }
    /// Reopen, switch, use, usage, sign out and retry need `_rf/chatgpt/*` requests and the `openUrl` notice,
    /// which aren't in the app's method list yet (Transport): disabled. Cancel only stops waiting here.
    package func isEnabled(_ action: ChatGPTAction) -> Bool {
        switch action {
        case .continueWithChatGPT: canSignIn && !signingIn
        case .cancel: signingIn
        default: false
        }
    }

    package func refresh() async {
        defer { loaded = true }
        guard let client, let new = try? await client.listConnections() else { return }
        list = new
        apply(new.active)
    }

    /// Starts sign-in. The token stays in the engine (ADR 0003 §2); the app only learns the outcome.
    package func signIn() async {
        guard let client, isEnabled(.continueWithChatGPT) else { return }
        signingIn = true
        do {
            if let refused = try await client.login() { apply(refused) }
        } catch {
            signingIn = false
        }
    }

    package func cancelSignIn() { signingIn = false }

    package func apply(_ new: ConnectionStatus) {
        if let status, new.seq <= status.seq { return }
        status = new
        // Any newer status for ChatGPT, or a refusal that locks it, ends the wait.
        if new.kind == ChatGPTState.kind || new.code == "connection_locked" { signingIn = false }
    }
}

/// Dot or lock plus the state text in ink-2. VoiceOver reads "ChatGPT Plan, <state>"; the mark is decorative.
struct ChatGPTStatusLabel: View {
    let display: ChatGPTDisplay

    var body: some View {
        HStack(spacing: 6) {
            if display.isLoading { ProgressView().controlSize(.mini) }
            switch display.mark {
            case .dot(let tone): StatusDot(tone)
            case .lock: Image(systemName: "lock.fill").foregroundStyle(display.statusInk).accessibilityHidden(true)
            case .none: EmptyView()
            }
            Text(LocalizedStringKey(display.rowKey)).font(.caption).foregroundStyle(display.statusInk)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(display.isLoading ? Text("ChatGPT Plan")
                            : Text("ChatGPT Plan, \(Text(LocalizedStringKey(display.rowKey)))"))
    }
}
