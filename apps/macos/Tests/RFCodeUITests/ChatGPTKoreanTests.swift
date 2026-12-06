import Foundation
import Testing
@testable import RFCodeUI

/// ko text for the ChatGPT plan states, pinned to SPEC-r2-chatgpt-status §3–§4 (characters as written there).
@Suite struct ChatGPTKoreanTests {
    private func catalog() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try #require(root["strings"] as? [String: Any])
    }

    private func ko(_ key: String, in strings: [String: Any]) -> String? {
        let entry = strings[key] as? [String: Any]
        let unit = ((entry?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"] as? [String: Any]
        return unit?["state"] as? String == "translated" ? unit?["value"] as? String : nil
    }

    /// Every en/ko pair the spec writes out for the five states (+ usage limit), incl. PIXEL's 12-05 card and browser text.
    static let spec: [String: String] = [
        "Not Connected": "연결 안 됨", "No Connection": "연결 없음", "Use your ChatGPT plan": "내 ChatGPT 요금제 사용",
        "Signing In…": "로그인 중…", "Waiting for sign-in in your browser…": "브라우저에서 로그인을 기다리는 중…",
        "Reopen Browser": "브라우저 다시 열기", "Cancel": "취소", "In Use": "사용 중",
        "Usage Limit Reached": "사용 한도 도달", "Use Another Connection…": "다른 연결 사용…",
        "Sign-In Failed": "로그인 실패", "Couldn’t sign in to ChatGPT.": "ChatGPT에 로그인하지 못했습니다.",
        "Try again. Your sessions are kept.": "다시 시도해 주세요. 세션은 그대로 있습니다.",
        "Sign In Again": "다시 로그인 필요", "Sign in again to keep using your ChatGPT plan.": "ChatGPT 요금제를 계속 쓰려면 다시 로그인하세요.",
        "Your sessions are kept.": "세션은 그대로 있습니다.", "Can’t Connect": "연결 불가",
        "RF Code couldn’t start the ChatGPT connection.": "RF Code가 ChatGPT 연결을 시작하지 못했습니다.",
        "Your messages are kept.": "보낸 메시지는 남아 있습니다.", "Try Again": "다시 시도",
        "Not Available": "사용할 수 없음",
        "Sign in to use Codex models with the limits of your ChatGPT plan. Your RF Code license is separate.":
            "로그인하면 ChatGPT 요금제의 사용 한도 안에서 Codex 모델을 쓸 수 있습니다. RF Code 라이선스와는 별개입니다.",
        "Sign-in opens in your default browser.": "기본 브라우저에서 로그인 페이지가 열립니다.",
        "ChatGPT plan isn’t available in this version of RF Code.": "이 버전의 RF Code에서는 ChatGPT 요금제를 쓸 수 없습니다.",
    ]

    @Test func specTextIsVerbatim() throws {
        let strings = try catalog()
        for (en, expected) in Self.spec { #expect(ko(en, in: strings) == expected, "\(en)") }
    }

    @Test func everyStateStringHasKorean() throws {
        let strings = try catalog()
        for state in ChatGPTDisplay.allStates {
            let display = ChatGPTDisplay(state)
            let shown = [display.rowKey, display.statusBarKey, display.titleKey, display.detailKey].compactMap(\.self)
                + display.actions.filter { !$0.showsBlossom }.map(\.titleKey)
            for key in shown { #expect(ko(key, in: strings) != nil, "\(state): \(key)") }
        }
        for key in ChatGPTDisplay.catalogKeys { #expect(ko(key, in: strings) != nil, "\(key)") }
        // The Blossom button keeps its English brand text (SPEC-r2 §2); it isn't a catalog key.
        #expect(strings["Continue with ChatGPT"] == nil)
    }

    @Test func voiceOverFormatKeepsItsArgument() throws {
        #expect(ko(ChatGPTDisplay.accessibilityKey, in: try catalog()) == "ChatGPT 요금제, %@")
    }

    @Test func appDeclaresKorean() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../packaging/Info.json").standardizedFileURL
        let info = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        #expect(info["CFBundleLocalizations"] as? [String] == ["en", "ko"])
        #expect(info["CFBundleDevelopmentRegion"] as? String == "en")
    }
}
