import Foundation
import Testing
@testable import RFCodeUI

/// Connection methods (SPEC-r2 §2, connection-methods mock, RFCODE-RELEASE-GATES.md).
@Suite @MainActor struct ConnectionMethodTests {
    @Test func threeMethodsInMockOrder() {
        #expect(ConnectionMethod.allCases.map(\.titleKey) == ["API Key", "ChatGPT Plan", "Installed Claude Code"])
    }

    /// Claude Code is shown as "Coming Soon" and can't be chosen until the engine release gate closes.
    @Test func claudeCodeIsClosedUntilTheReleaseGate() {
        #expect(!ConnectionMethod.claudeCode.isAvailable)
        #expect(ConnectionMethod.apiKey.isAvailable && ConnectionMethod.chatGPT.isAvailable)
        #expect(ConnectionMethod.stored("claudeCode") == nil)
        #expect(ConnectionMethod.stored("apiKey") == .apiKey)
        #expect(ConnectionMethod.stored("") == nil)
    }

    /// No preselection: Continue stays disabled until a method is chosen; ChatGPT swaps in its own button.
    @Test func onboardingDefaultButtonFollowsTheChoice() {
        #expect(OnboardingSheet.primaryAction(for: nil) == .continueDisabled)
        #expect(OnboardingSheet.primaryAction(for: .apiKey) == .continueWith(.apiKey))
        #expect(OnboardingSheet.primaryAction(for: .chatGPT) == .continueWithChatGPT)
        #expect(OnboardingSheet.primaryAction(for: .claudeCode) == .continueDisabled)
    }

    /// The placeholder sentence is gone from Settings and the catalog.
    @Test func settingsNoLongerSaysFutureUpdate() throws {
        #expect(SettingsTab.connection.descriptionKey == "Choose how RF Code reaches a model. You can change this anytime.")
        let catalog = try String(contentsOf: Self.resources.appendingPathComponent("Localizable.xcstrings"), encoding: .utf8)
        #expect(!catalog.contains("Provider connections will be available in a future update."))
    }

    /// Both Blossom marks ship as the original SVGs (light uses White on black, dark uses Black on white).
    @Test func blossomMarksArePresent() throws {
        for variant in ["Black", "White"] {
            let svg = try String(contentsOf: Self.resources.appendingPathComponent("Brand/OAI_OpenAI-Blossom_\(variant).svg"),
                                 encoding: .utf8)
            #expect(svg.hasPrefix("<svg width=\"716\" height=\"716\""))
            #expect(ContinueWithChatGPTButton.blossom(variant) != nil)
        }
    }

    private static var resources: URL {
        URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../Resources").standardizedFileURL
    }
}
