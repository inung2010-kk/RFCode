import Foundation
import Testing

/// ko 2/3a: API key entry and connection status, pinned to PIXEL's table
/// (RF-API/design/rfcode-liquid-glass/KO-2-connection-onboarding.md §3–§4). Onboarding (§1–§2) is 2/3b.
@Suite struct ConnectionSettingsKoreanTests {
    static let pairs: [String: String] = [
        "Base URL": "기본 URL",
        "Model": "모델",
        "Save": "저장",
        "Enter a full http or https URL.": "http 또는 https로 시작하는 전체 URL을 입력하세요.",
        "Plain http sends your key unencrypted. Use https unless this is a local server.":
            "http는 키를 암호화하지 않고 보냅니다. 로컬 서버가 아니면 https를 쓰세요.",
        "Send your key over plain http?": "암호화되지 않은 http로 키를 보낼까요?",
        "The key and your prompts travel unencrypted to this address. Anyone on the network path can read them.":
            "키와 프롬프트가 암호화되지 않은 채 이 주소로 갑니다. 네트워크 경로에 있는 누구나 읽을 수 있습니다.",
        "Send over http": "http로 보내기",
        "Sent only within this Mac.": "이 Mac 안에서만 오갑니다.",
        "Your prompts and files go to this endpoint. Its retention policy applies.":
            "프롬프트와 파일은 이 엔드포인트로 갑니다. 그쪽의 보관 정책이 적용됩니다.",
        "Your prompts and files go to the provider you choose. Their policies apply.":
            "프롬프트와 파일은 선택한 공급자에게 갑니다. 공급자의 정책이 적용됩니다.",
        "Saving a key needs the RF Code engine, which isn’t running yet.":
            "키를 저장하려면 RF Code 엔진이 필요한데, 엔진이 아직 실행되지 않았습니다.",
        "Couldn’t connect. Check the details and try again.":
            "연결하지 못했습니다. 입력한 내용을 확인한 뒤 다시 시도하세요.",
        "Connected.": "연결되었습니다.",
        "Connected. The key ends in %@.": "연결되었습니다. 키 끝자리: %@",
        "Connection": "연결",
        "Connection Method": "연결 방식",
        "Connected": "연결됨",
        "Disconnect": "연결 해제",
        "No connection": "연결 없음",
        "Not connected": "연결 안 됨",
        "No model": "모델 없음",
        "Connection error": "연결 오류",
        "The engine reports a connection error (%@).": "엔진이 연결 오류를 알렸습니다(%@).",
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
        for (en, expected) in Self.pairs {
            #expect(ko[en] == expected, "\(en)")
            // A format key keeps exactly its arguments, or the text breaks at run time.
            #expect(expected.components(separatedBy: "%@").count == en.components(separatedBy: "%@").count, "\(en)")
        }
    }

    /// PIXEL §4/§5: keys that differ only in case (1/3 has the Title Case ones) read the same in Korean.
    @Test func caseTwinsMatch() throws {
        let ko = try korean()
        for (upper, lower) in [("No Connection", "No connection"), ("Not Connected", "Not connected")] {
            #expect(ko[upper] != nil && ko[upper] == ko[lower], "\(upper)")
        }
    }

    /// PIXEL §0/§5: no subscription upsell or server-relay wording in any ko value of this part.
    @Test func noForbiddenWords() throws {
        let ko = try korean()
        for en in Self.pairs.keys {
            let value = try #require(ko[en])
            for word in ["구독", "Pro", "Max", "업그레이드", "서버를 거쳐"] { #expect(!value.contains(word), "\(en): \(word)") }
        }
    }

    /// The plain-http warning must still say what leaks: it guards a key on the network.
    @Test func httpWarningKeepsItsMeaning() throws {
        let ko = try korean()
        for en in ["Plain http sends your key unencrypted. Use https unless this is a local server.",
                   "Send your key over plain http?",
                   "The key and your prompts travel unencrypted to this address. Anyone on the network path can read them."] {
            let value = try #require(ko[en])
            #expect(value.contains("암호화") && value.contains("키"), "\(en)")
        }
    }
}
