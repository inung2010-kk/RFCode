import Foundation
import Testing

/// ko 2/3b: onboarding and connection method, pinned to PIXEL's table
/// (RF-API/design/rfcode-liquid-glass/KO-2-connection-onboarding.md §1–§2). §3–§4 are in ConnectionSettingsKoreanTests.
@Suite struct OnboardingKoreanTests {
    static let pairs: [String: String] = [
        "Connect RF Code to a Model": "RF Code를 모델에 연결",
        "Choose how RF Code reaches a model. You can change this anytime in Settings.":
            "RF Code가 모델에 연결하는 방법을 고릅니다. 설정에서 언제든 바꿀 수 있습니다.",
        "Choose how RF Code reaches a model. You can change this anytime.":
            "RF Code가 모델에 연결하는 방법을 고릅니다. 언제든 바꿀 수 있습니다.",
        "Choose one to continue.": "하나를 고르면 계속할 수 있습니다.",
        "Next: enter a base URL, API key, and model. The key is stored only in your Keychain.":
            "다음: 기본 URL, API 키, 모델을 입력합니다. 키는 키체인에만 저장됩니다.",
        "Next: RF Code looks for Claude Code on this Mac. It doesn’t read or copy its settings or credentials.":
            "다음: 이 Mac에서 Claude Code를 찾습니다. Claude Code 설정이나 자격 증명은 읽거나 복사하지 않습니다.",
        "Your browser opens to sign in with ChatGPT. Your RF Code license is separate.":
            "브라우저가 열려 ChatGPT로 로그인합니다. RF Code 라이선스와는 별개입니다.",
        "Continue": "계속",
        "Later": "나중에",
        "Quit": "종료",
        "API Key": "API 키",
        "API Key Connection": "API 키로 연결",
        "Use an OpenAI-compatible endpoint with your own key.": "OpenAI 호환 엔드포인트에 내 키로 연결합니다.",
        "OpenAI-compatible endpoint": "OpenAI 호환 엔드포인트",
        "Codex, using your ChatGPT plan": "Codex, 내 ChatGPT 요금제 사용",
        "Codex, signed in with your ChatGPT account in your browser.":
            "Codex. 브라우저에서 내 ChatGPT 계정으로 로그인합니다.",
        "Installed Claude Code": "설치된 Claude Code",
        "Runs Claude Code on this Mac": "이 Mac에서 Claude Code 실행",
        "Runs the Claude Code already installed on this Mac.":
            "이 Mac에 이미 설치된 Claude Code를 실행합니다.",
        "Not available until the Claude Code engine passes its release checks.":
            "출시 점검을 마칠 때까지 Claude Code 연결은 쓸 수 없습니다.",
        "Coming Soon": "준비 중",
        "Tool requests ask in RF Code": "도구 요청은 RF Code에서 확인",
        "Commands and file changes wait for your approval here.":
            "명령과 파일 변경은 여기서 승인을 받은 뒤 실행됩니다.",
    ]

    private func korean() throws -> [String: String] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        return strings.compactMapValues { entry in
            let unit = (((entry as? [String: Any])?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"]
                as? [String: Any]
            return unit?["state"] as? String == "translated" ? unit?["value"] as? String : nil
        }
    }

    @Test func tableTextIsVerbatim() throws {
        let ko = try korean()
        #expect(Self.pairs.count == 23)
        for (en, expected) in Self.pairs {
            #expect(ko[en] == expected, "\(en)")
            #expect(expected.components(separatedBy: "%@").count == en.components(separatedBy: "%@").count, "\(en)")
            #expect(expected.components(separatedBy: "%lld").count == en.components(separatedBy: "%lld").count, "\(en)")
        }
    }

    /// PIXEL §0/§5: no subscription upsell or server-relay wording.
    @Test func noForbiddenWords() throws {
        let ko = try korean()
        for en in Self.pairs.keys {
            let value = try #require(ko[en])
            for word in ["구독", "Pro", "Max", "업그레이드", "서버를 거쳐"] { #expect(!value.contains(word), "\(en): \(word)") }
        }
    }
}
