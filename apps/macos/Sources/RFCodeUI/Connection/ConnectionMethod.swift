import SwiftUI

/// The three ways RF Code reaches a model (SPEC-r2 §2, connection-methods mock). The first-run sheet (S1)
/// and Settings > Connection use the same names in the same order. Nothing is preselected or marked as
/// recommended (F1, R8).
public enum ConnectionMethod: String, CaseIterable, Identifiable, Sendable {
    case apiKey, chatGPT, claudeCode

    /// UserDefaults key for the method picked in S1 or Settings (a preference, never a secret).
    public static let storageKey = "rf.connection.method"
    /// UserDefaults key set once S1 was answered with Continue or Later.
    public static let onboardingDoneKey = "rf.onboarding.done"

    public var id: String { rawValue }

    var titleKey: String {
        switch self {
        case .apiKey: "API Key"
        case .chatGPT: "ChatGPT Plan"
        case .claudeCode: "Installed Claude Code"
        }
    }

    /// Card text in S1.
    var summaryKey: String {
        switch self {
        case .apiKey: "Use an OpenAI-compatible endpoint with your own key."
        case .chatGPT: "Codex, signed in with your ChatGPT account in your browser."
        case .claudeCode: "Runs the Claude Code already installed on this Mac."
        }
    }

    /// Card text in Settings > Connection.
    var subtitleKey: String {
        switch self {
        case .apiKey: "OpenAI-compatible endpoint"
        case .chatGPT: "Codex, using your ChatGPT plan"
        case .claudeCode: "Runs Claude Code on this Mac"
        }
    }

    /// S1 line under the cards once this method is chosen.
    var nextStepKey: String {
        switch self {
        case .apiKey: "Next: enter a base URL, API key, and model. The key is stored only in your Keychain."
        case .chatGPT: "Your browser opens to sign in with ChatGPT. Your RF Code license is separate."
        case .claudeCode:
            "Next: RF Code looks for Claude Code on this Mac. It doesn’t read or copy its settings or credentials."
        }
    }

    /// Installed Claude Code stays closed ("Coming Soon") until the engine release gate closes
    /// (RF-API/docs/RFCODE-RELEASE-GATES.md, GUARD3 #57 L1: bridge checks on the real stream path).
    public var isAvailable: Bool { self != .claudeCode }

    static func stored(_ raw: String) -> ConnectionMethod? {
        ConnectionMethod(rawValue: raw).flatMap { $0.isAvailable ? $0 : nil }
    }
}

/// String Catalog keys of the connection screens, so the catalog test covers them.
enum ConnectionStrings {
    static let keys = ConnectionMethod.allCases.flatMap { [$0.titleKey, $0.summaryKey, $0.subtitleKey, $0.nextStepKey] }
        + [
            "Connect RF Code to a Model", "Choose how RF Code reaches a model. You can change this anytime in Settings.",
            "Choose one to continue.", "Your prompts and files go to the provider you choose. Their policies apply.",
            "Quit", "Later", "Continue", "Coming Soon",
            "Not available until the Claude Code engine passes its release checks.",
        ]
}
