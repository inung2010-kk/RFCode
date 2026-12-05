import RFEngineKit
import SwiftUI
import Testing
@testable import RFCodeUI

/// Stand-in engine for the ChatGPT row (no real account, no real engine).
private actor FakeChatGPTEngine: ConnectionClient {
    let row: ConnectionKindInfo
    let active: ConnectionStatus

    init(available: Bool = true, locked: String? = nil, active: ConnectionStatus = .chatGPT(.none)) {
        row = ConnectionKindInfo(kind: "codex_app_server", available: available, locked: locked, label: "ChatGPT Plan")
        self.active = active
    }

    func listConnections() async throws -> ConnectionList { ConnectionList(kinds: [row], active: active) }
    func setByok(baseURL: String, model: String) async throws -> ConnectionStatus { active }
    func connectKey(_ secret: Redacted<String>) async throws -> ConnectionStatus { active }
    func disconnect(kind: String) async throws -> ConnectionStatus { active }
}

extension ConnectionStatus {
    fileprivate static func chatGPT(_ state: State, code: String? = nil, seq: Int = 1) -> ConnectionStatus {
        ConnectionStatus(seq: seq, kind: state == .none ? nil : "codex_app_server", state: state, code: code, model: nil, keyHint: nil)
    }
}

@Suite @MainActor struct ChatGPTStatusTests {
    private func list(locked: String? = nil, available: Bool = true, active: ConnectionStatus = .chatGPT(.none)) -> ConnectionList {
        ConnectionList(kinds: [ConnectionKindInfo(kind: "codex_app_server", available: available, locked: locked, label: "ChatGPT Plan")],
                       active: active)
    }

    // MARK: 1. Engine values → screen state (SPEC §2), order locked → signing in → state.

    @Test func resolvesTheFiveStates() {
        #expect(ChatGPTState.resolve(list: list(), status: nil, signingIn: false) == .notConnected)
        #expect(ChatGPTState.resolve(list: list(), status: nil, signingIn: true) == .signingIn)
        #expect(ChatGPTState.resolve(list: list(active: .chatGPT(.ready)), status: nil, signingIn: false) == .ready(limitReached: false))
        #expect(ChatGPTState.resolve(list: list(active: .chatGPT(.error, code: "chatgpt_usage_limit")), status: nil, signingIn: false)
            == .ready(limitReached: true))
        #expect(ChatGPTState.resolve(list: list(active: .chatGPT(.error, code: "codex_unavailable")), status: nil, signingIn: false)
            == .error(.cantConnect))
        #expect(ChatGPTState.resolve(list: list(locked: "release_gate", available: false), status: nil, signingIn: false) == .locked)
    }

    @Test func lockedWinsOverSigningInAndState() {
        let gated = list(locked: "release_gate", active: .chatGPT(.ready))
        #expect(ChatGPTState.resolve(list: gated, status: nil, signingIn: true) == .locked)
        #expect(ChatGPTState.resolve(list: list(), status: .chatGPT(.error, code: "connection_locked"), signingIn: true) == .locked)
        #expect(ChatGPTState.resolve(list: nil, status: .chatGPT(.ready), signingIn: true) == .locked)
        #expect(ChatGPTState.resolve(list: list(active: .chatGPT(.ready)), status: nil, signingIn: true) == .signingIn)
    }

    @Test func anotherActiveConnectionReadsNotConnected() {
        let byok = ConnectionStatus(seq: 1, kind: "byok", state: .ready, code: nil, model: "m", keyHint: "0005")
        #expect(ChatGPTState.resolve(list: list(active: byok), status: nil, signingIn: false) == .notConnected)
    }

    @Test func errorCodesMapToFixedText() {
        for code in ["chatgpt_consent_declined", "chatgpt_account_mismatch", "chatgpt_client_invalid"] {
            #expect(ChatGPTError(code: code) == .signInFailed)
        }
        for code in ["chatgpt_signin_required", "chatgpt_auth_expired"] { #expect(ChatGPTError(code: code) == .signInAgain) }
        for code in ["codex_unavailable", "codex_version_unsupported", "chatgpt_not_eligible", "x_unknown", nil] {
            #expect(ChatGPTError(code: code) == .cantConnect)
        }
    }

    // MARK: 2-3. Text, actions, default action (SPEC §3, §4; en text verbatim).

    @Test func textAndActionsPerState() {
        typealias Row = (ChatGPTState, String, String?, String?, String?, [ChatGPTAction], ChatGPTAction?)
        let rows: [Row] = [
            (.notConnected, "Not Connected", "No Connection", "Use your ChatGPT plan",
             "Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.",
             [.continueWithChatGPT], .continueWithChatGPT),
            (.signingIn, "Signing In…", "Signing In…", "Waiting for sign-in in your browser…", nil, [.reopenBrowser, .cancel], nil),
            (.ready(limitReached: false), "In Use", "ChatGPT Plan", nil, nil, [.switchAccount, .manageUsage, .signOut], nil),
            (.ready(limitReached: true), "Usage Limit Reached", "Usage Limit Reached", nil, nil,
             [.manageUsage, .useAnotherConnection], .manageUsage),
            (.error(.signInFailed), "Sign-In Failed", "Sign-In Failed", "Couldn’t sign in to ChatGPT.",
             "Try again. Your sessions are kept.", [.continueWithChatGPT], .continueWithChatGPT),
            (.error(.signInAgain), "Sign In Again", "Sign In Again", "Sign in again to keep using your ChatGPT plan.",
             "Your sessions are kept.", [.continueWithChatGPT], .continueWithChatGPT),
            (.error(.cantConnect), "Can’t Connect", "Can’t Connect", "RF Code couldn’t start the ChatGPT connection.",
             "Your messages are kept.", [.tryAgain], .tryAgain),
            (.locked, "Not Available", nil, "ChatGPT plan isn’t available in this version of RF Code.", nil, [], nil),
        ]
        #expect(rows.count == ChatGPTDisplay.allStates.count)
        for (state, row, bar, title, detail, actions, defaultAction) in rows {
            let display = ChatGPTDisplay(state)
            #expect(display.rowKey == row, "\(state)")
            #expect(display.statusBarKey == bar, "\(state)")
            #expect(display.titleKey == title, "\(state)")
            #expect(display.detailKey == detail, "\(state)")
            #expect(display.actions == actions, "\(state)")
            #expect(display.defaultAction == defaultAction, "\(state)")
            let isError: Bool = if case .error = state { true } else { false }
            #expect(display.isAlert == isError, "\(state)")
            #expect(!(display.statusBarKey ?? "").contains("_"), "no engine codes on screen")
        }
        #expect(ChatGPTAction.allCases.map(\.titleKey) == ["Continue with ChatGPT", "Reopen Browser", "Cancel", "Switch Account",
                                                           "Manage Usage", "Sign Out…", "Use Another Connection…", "Try Again"])
    }

    @Test func continueIsHiddenWhenItCantBePressed() {
        for state in ChatGPTDisplay.allStates {
            let display = ChatGPTDisplay(state)
            #expect(!display.visibleActions(canSignIn: false).contains(.continueWithChatGPT))
            #expect(display.visibleActions(canSignIn: true) == display.actions)
        }
        let model = ChatGPTConnectionModel(client: nil)
        #expect(!model.canSignIn)
        #expect(ChatGPTAction.allCases.allSatisfy { !model.isEnabled($0) })
    }

    // MARK: 4-5. Marks, ink, Blossom, VoiceOver (SPEC §1, §5).

    @Test func marksInkAndBlossom() {
        let marks: [StatusMark] = ChatGPTDisplay.allStates.map { ChatGPTDisplay($0).mark }
        #expect(marks == [.none, .dot(.warn), .dot(.ok), .dot(.warn), .dot(.error), .dot(.error), .dot(.error), .lock])
        #expect(ChatGPTDisplay.allStates.allSatisfy { ChatGPTDisplay($0).statusInk == RFTokens.ink2 })
        var light = EnvironmentValues(), dark = EnvironmentValues()
        (light.colorScheme, dark.colorScheme) = (.light, .dark)
        let ink = RFTokens.ink2
        #expect(ink.resolve(in: light) != ink.resolve(in: dark))
        #expect(ChatGPTAction.allCases.filter(\.showsBlossom) == [.continueWithChatGPT])
        #expect(ChatGPTDisplay.accessibilityKey == "ChatGPT Plan, %@")
        #expect(ChatGPTDisplay.catalogKeys.contains("Signing in"))
        #expect(!ChatGPTDisplay.catalogKeys.contains("Continue with ChatGPT"))
    }

    // MARK: Model against the fake engine.

    @Test func modelReadsTheEngine() async {
        let gated = ChatGPTConnectionModel(client: FakeChatGPTEngine(available: false, locked: "release_gate"))
        #expect(gated.state == .locked)
        await gated.refresh()
        #expect(gated.state == .locked)

        let model = ChatGPTConnectionModel(client: FakeChatGPTEngine())
        await model.refresh()
        #expect(model.state == .notConnected)
        model.apply(.chatGPT(.ready, seq: 3))
        #expect(model.state == .ready(limitReached: false))
        model.apply(.chatGPT(.error, code: "chatgpt_auth_expired", seq: 3))
        #expect(model.state == .ready(limitReached: false), "equal seq dropped")
        model.apply(.chatGPT(.error, code: "chatgpt_auth_expired", seq: 4))
        #expect(model.state == .error(.signInAgain))
    }
}
