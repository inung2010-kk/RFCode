import Foundation
import Testing

/// ko 3/3a: shell, settings, folder trust, engine halt — the keys of PIXEL's KO-2 table §7 that have a line in
/// PIXEL's r2 mockup (RF-API/design/rfcode-liquid-glass/r2/src/r2.js, T(en, ko)), copied verbatim.
/// ko 3/3b: the other 16 §7 keys have no mockup line; `drafted` is SWIFT's text in the same style, pinned here so a
/// PIXEL wording change is a deliberate edit of this table.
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

    static let drafted: [String: String] = [
        "About": "정보",
        "Always On": "항상 켜짐",
        "Always on. This can’t be turned off.": "항상 켜져 있습니다. 끌 수 없습니다.",
        "App preferences will be available in a future update.": "앱 환경설정은 이후 업데이트에서 제공됩니다.",
        "Do you trust the files in “%@”?": "“%@”의 파일을 신뢰하나요?",
        "Folder access controls will appear here when workspaces are available.":
            "작업 공간을 쓸 수 있게 되면 폴더 접근 설정이 여기에 표시됩니다.",
        "Model selection will be available after connecting a provider.":
            "공급자를 연결하면 모델을 고를 수 있습니다.",
        "No project open.": "열린 프로젝트가 없습니다.",
        "Open Settings (⌘,)": "설정 열기 (⌘,)",
        "RF Code is a native macOS workspace for coding with AI.":
            "RF Code는 AI와 함께 코딩하는 macOS 전용 작업 공간입니다.",
        "RF Code works inside a folder you trust.": "RF Code는 사용자가 신뢰한 폴더 안에서만 일합니다.",
        "Restarting": "다시 시작 중",
        "Sessions, files, and changes appear here.": "세션·파일·변경이 여기에 표시됩니다.",
        "Settings…": "설정…",
        "Status": "상태",
        "Unavailable until the engine restarts.": "엔진이 다시 시작될 때까지 쓸 수 없습니다.",
    ]

    private func catalog() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try #require(root["strings"] as? [String: Any])
    }

    private func korean() throws -> [String: String] {
        try catalog().compactMapValues { entry in
            let unit = (((entry as? [String: Any])?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"]
                as? [String: Any]
            return unit?["state"] as? String == "translated" ? unit?["value"] as? String : nil
        }
    }

    @Test func mockupTextIsVerbatim() throws {
        let ko = try korean()
        #expect(Self.fromMockup.count == 28 && Self.drafted.count == 16)
        #expect(Set(Self.fromMockup.keys).isDisjoint(with: Self.drafted.keys))
        for (en, expected) in Self.fromMockup.merging(Self.drafted, uniquingKeysWith: { a, _ in a }) {
            #expect(ko[en] == expected, "\(en)")
            #expect(expected.components(separatedBy: "%@").count == en.components(separatedBy: "%@").count, "\(en)")
        }
    }

    /// With 3/3b every key in the catalog has Korean.
    @Test func catalogIsFullyKorean() throws {
        let ko = try korean()
        let missing = try catalog().keys.filter { ko[$0] == nil }.sorted()
        #expect(missing.isEmpty, "\(missing)")
    }

    /// PIXEL §0/§5: no subscription upsell, server-relay, or Claude sign-in wording (GUARD #101 LOW-1).
    @Test func noForbiddenWords() {
        for value in Array(Self.fromMockup.values) + Array(Self.drafted.values) {
            for word in ["구독", "Pro", "Max", "업그레이드", "서버를 거쳐", "RF API", "claude.ai"] {
                #expect(!value.contains(word), "\(value)")
            }
        }
    }
}
