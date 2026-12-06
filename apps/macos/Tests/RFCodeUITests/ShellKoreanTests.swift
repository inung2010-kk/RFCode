import Foundation
import Testing

/// ko 3/3a: shell, settings, folder trust, engine halt — the keys of PIXEL's KO-2 table §7 that have a line in
/// PIXEL's r2 mockup (RF-API/design/rfcode-liquid-glass/r2/src/r2.js, T(en, ko)), copied verbatim.
/// The other 16 §7 keys have no mockup line; they follow in 3/3b after PIXEL confirms the drafts.
@Suite struct ShellKoreanTests {
    static let fromMockup: [String: String] = [
        "Connection settings in this folder are always ignored.": "이 폴더의 연결 설정은 언제나 무시됩니다.",
        "Don’t Trust": "신뢰 안 함",
        "Engine stopped": "엔진 멈춤",
        "General": "일반",
        "Models": "모델",
        "New Session": "새 세션",
        "No Session Selected": "선택된 세션 없음",
        "No Sessions": "세션 없음",
        "No projects yet": "아직 프로젝트 없음",
        "Open Folder…": "폴더 열기…",
        "Open a Folder to Start": "시작하려면 폴더를 여세요",
        "Permissions": "권한",
        "Projects": "프로젝트",
        "RF Code’s engine stopped unexpectedly.": "RF Code 엔진이 예기치 않게 멈췄습니다.",
        "Report Issue…": "문제 신고…",
        "Restart Engine": "엔진 다시 시작",
        "Restarting the engine…": "엔진을 다시 시작하는 중…",
        "Session": "세션",
        "Sessions": "세션",
        "Show in Finder": "Finder에서 보기",
        "Start a new session, or pick one from the list.": "새 세션을 시작하거나 목록에서 고르세요.",
        "Stop Response": "응답 중단",
        "This folder has settings that can run programs. RF Code won’t start in it until you trust it.":
            "이 폴더에는 프로그램을 실행할 수 있는 설정이 있습니다. 신뢰하기 전에는 이 폴더에서 시작하지 않습니다.",
        "Tools": "도구",
        "Trust and Open": "신뢰하고 열기",
        "Your sessions are saved. Restart the engine to continue.":
            "세션은 저장되어 있습니다. 엔진을 다시 시작하면 이어서 할 수 있습니다.",
        "can run commands": "명령 실행 가능",
        "settings": "설정",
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

    @Test func mockupTextIsVerbatim() throws {
        let ko = try korean()
        #expect(Self.fromMockup.count == 28)
        for (en, expected) in Self.fromMockup {
            #expect(ko[en] == expected, "\(en)")
            #expect(expected.components(separatedBy: "%@").count == en.components(separatedBy: "%@").count, "\(en)")
        }
    }

    /// PIXEL §0/§5: no subscription upsell or server-relay wording.
    @Test func noForbiddenWords() {
        for value in Self.fromMockup.values {
            for word in ["구독", "Pro", "Max", "업그레이드", "서버를 거쳐"] { #expect(!value.contains(word), "\(value)") }
        }
    }
}
