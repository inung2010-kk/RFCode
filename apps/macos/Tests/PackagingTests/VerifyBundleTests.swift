import Foundation
import Testing

/// Runs scripts/verify-bundle.sh against a small fixture bundle signed like package-app.sh signs,
/// then breaks one thing at a time. (A real `package-app.sh` run is in the PR's check list: it
/// needs `swift build`, which cannot run inside `swift test`.)
@Suite struct VerifyBundleTests {
    static let root = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().appendingPathComponent("../..").standardizedFileURL.path

    /// Builds the fixture in a temp dir, applies `breakIt` (shell), runs verify-bundle; returns its
    /// output ("verify-bundle: ok" or the first failure), so each case pins the check that fired.
    func verify(_ breakIt: String = "", engineEntitlements: String = "packaging/rf-engine.entitlements") throws -> String {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).path
        defer { try? FileManager.default.removeItem(atPath: dir) }
        let script = """
        set -e; A="\(dir)/RF Code.app"; mkdir -p "$A/Contents/MacOS" "$A/Contents/Helpers" "$A/Contents/Resources"
        cp ../../engine-rust/presets/presets.json "$A/Contents/Resources/presets.json"
        sed -e 's|__APP_NAME__|RF Code|g; s|__BUNDLE_ID__|roadfinancial.co.kr.rfcode|g; s|__VERSION__|0|g; s|__BUILD__|0|g; s|__EXECUTABLE__|RFCode|g' \
            packaging/Info.json > "$A/Contents/Info.plist"; plutil -convert xml1 "$A/Contents/Info.plist"
        cp /usr/bin/true "$A/Contents/MacOS/RFCode"
        echo 'int main(void){return 0;}' | cc -x c - -o "$A/Contents/Helpers/rf-engine"  # host arch, like the engine
        codesign -f -o runtime -s - --entitlements '\(engineEntitlements)' "$A/Contents/Helpers/rf-engine" 2>/dev/null
        codesign -f -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null
        \(breakIt)
        scripts/verify-bundle.sh "$A" 2>&1 | grep -m1 "^verify-bundle:"
        """
        return try output(script)
    }

    func output(_ script: String) throws -> String {
        let pipe = Pipe()
        let p = Process()
        p.standardOutput = pipe
        p.executableURL = URL(fileURLWithPath: "/bin/bash")
        p.arguments = ["-c", script]
        p.currentDirectoryURL = URL(fileURLWithPath: Self.root)
        try p.run()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    func run(_ script: String) throws -> Int32 {
        let p = Process()
        p.arguments = ["-c", script + " >/dev/null 2>&1"]
        p.executableURL = URL(fileURLWithPath: "/bin/bash")
        p.currentDirectoryURL = URL(fileURLWithPath: Self.root)
        try p.run()
        p.waitUntilExit()
        return p.terminationStatus
    }

    @Test func signedFixturePasses() throws {
        #expect(try verify() == "verify-bundle: ok")
    }

    @Test func engineMustBeARegularFileInHelpers() throws {
        #expect(try verify(#"rm "$A/Contents/Helpers/rf-engine""#).contains("engine missing"))
        #expect(try verify(#"rm "$A/Contents/Helpers/rf-engine"; ln -s "$A/Contents/MacOS/RFCode" "$A/Contents/Helpers/rf-engine""#).contains("symlink"))
        #expect(try verify(#"chmod -x "$A/Contents/Helpers/rf-engine""#).contains("not executable"))
    }

    @Test func signaturesAreCheckedInsideOut() throws {
        // Engine changed after signing.
        #expect(try verify(#"printf x >> "$A/Contents/Helpers/rf-engine""#).contains("signature: "))
        // Engine re-signed without the hardened runtime.
        #expect(try verify(#"codesign -f -s - "$A/Contents/Helpers/rf-engine" 2>/dev/null; codesign -f -o runtime -s - "$A" 2>/dev/null"#).contains("no hardened runtime"))
    }

    @Test(arguments: ["com.apple.security.cs.allow-dyld-environment-variables",
                      "com.apple.security.get-task-allow",
                      "com.apple.security.cs.disable-library-validation"])
    func forbiddenEntitlementFails(key: String) throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("bad.entitlements")
        try PropertyListSerialization.data(fromPropertyList: [key: true], format: .xml, options: 0).write(to: file)
        #expect(try verify(engineEntitlements: file.path).contains("forbidden entitlement \(key)"))
    }

    @Test func infoPlistIsChecked() throws {
        #expect(try verify(#"plutil -replace CFBundleIdentifier -string other "$A/Contents/Info.plist"; codesign -f -o runtime -s - "$A" 2>/dev/null"#) == "verify-bundle: bundle ID")
        #expect(try verify(#"plutil -replace LSMinimumSystemVersion -string 26.0 "$A/Contents/Info.plist"; codesign -f -o runtime -s - "$A" 2>/dev/null"#) == "verify-bundle: minimum macOS")
    }

    /// GUARD (가)·(나): entitlements are an exact allow-list, so a deep re-sign or an extra key fails.
    @Test func entitlementsAreAnExactAllowList() throws {
        #expect(try verify(#"codesign -f --deep -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null"#)
            == "verify-bundle: engine entitlements:")  // output is trimmed
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let extra = dir.appendingPathComponent("extra.entitlements")
        try PropertyListSerialization.data(fromPropertyList: ["com.apple.security.cs.allow-jit": true,
            "com.apple.security.cs.allow-unsigned-executable-memory": true,
            "com.apple.security.cs.disable-executable-page-protection": true], format: .xml, options: 0).write(to: extra)
        #expect(try verify(engineEntitlements: extra.path).hasPrefix("verify-bundle: engine entitlements: com.apple.security.cs.allow-jit com.apple"))
        #expect(try verify(#"codesign -f -o runtime -s - --entitlements packaging/rf-engine.entitlements "$A" 2>/dev/null"#)
            == "verify-bundle: app entitlements: com.apple.security.cs.allow-jit")
    }

    /// #80 LOW-2 / #76 LOW-2: Resources/presets.json must equal the source; no rf-code in the bundle. Each case re-signs
    /// the app after the change so the presets/name check itself fires (not the seal check).
    @Test func presetsAndExecutableNameAreChecked() throws {
        let resign = #"; codesign -f -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null"#
        let r = #""$A/Contents/Resources/presets.json""#
        #expect(try verify("rm \(r)" + resign).hasPrefix("verify-bundle: presets.json missing"))
        #expect(try verify("echo ' ' >> \(r)" + resign).hasPrefix("verify-bundle: presets.json differs"))
        #expect(try verify(": > \(r)" + resign).hasPrefix("verify-bundle: presets.json differs"))
        #expect(try verify("rm \(r); ln -s ../../../engine-rust/presets/presets.json \(r)").hasPrefix("verify-bundle: symlink in bundle"))
        #expect(try verify(#"touch "$A/Contents/Resources/rf-code""# + resign).hasPrefix("verify-bundle: rf-code inside the bundle"))
    }

    /// GUARD (다): nothing extra in Helpers or MacOS, no symlinks anywhere.
    @Test func noExtraFilesOrLinks() throws {
        let resign = #"; codesign -f -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null"#
        #expect(try verify(#"cp "$A/Contents/Helpers/rf-engine" "$A/Contents/Helpers/other""# + resign).hasPrefix("verify-bundle: unexpected file in Helpers"))
        #expect(try verify(#"cp /usr/bin/true "$A/Contents/MacOS/extra""# + resign).hasPrefix("verify-bundle: unexpected file in MacOS"))
        #expect(try verify(#"mkdir -p "$A/Contents/Resources"; ln -s /etc "$A/Contents/Resources/l""#).hasPrefix("verify-bundle: symlink in bundle"))  // checked before signatures
    }

    func lint(_ text: String) throws -> Int32 {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".sh")
        defer { try? FileManager.default.removeItem(at: file) }
        try text.write(to: file, atomically: true, encoding: .utf8)
        return try run("scripts/verify-bundle.sh --lint '\(file.path)'")
    }

    @Test func packagingScriptPassesLint() throws {
        #expect(try run("scripts/verify-bundle.sh --lint scripts/package-app.sh") == 0)
    }

    /// GUARD (라) 4 bypasses of the old line grep, plus --deep handed to sign_inner.
    @Test(arguments: ["codesign --force \\\n    --deep -s - x.app\n",
                      "codesign --force --deep -s - x.app  # --verify\n",
                      "D=--deep; codesign $D -s - x.app\n",
                      "codesign --force --deep -s - x.app && codesign --verify x.app\n",
                      "sign_inner() { codesign --force -s - \"$@\"; }\nsign_inner --deep x.app\n"])
    func lintRejects(_ script: String) throws {
        #expect(try lint(script) != 0)
    }

    @Test func lintAllowsCommentsAndTheOneSigner() throws {
        #expect(try lint("# codesign --deep in a comment is fine\nsign_inner() { codesign --force -s - \"$@\"; }\nsign_inner x.app\n") == 0)
    }
}
