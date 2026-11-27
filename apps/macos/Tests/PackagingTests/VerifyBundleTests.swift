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
        set -e; A="\(dir)/RF Code.app"; mkdir -p "$A/Contents/MacOS" "$A/Contents/Helpers"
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
        #expect(try verify(#"plutil -replace LSMinimumSystemVersion -string 13.0 "$A/Contents/Info.plist"; codesign -f -o runtime -s - "$A" 2>/dev/null"#) == "verify-bundle: minimum macOS")
    }

    @Test func packagingScriptNeverSignsDeep() throws {
        #expect(try run("scripts/verify-bundle.sh --lint scripts/package-app.sh") == 0)
        let bad = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".sh")
        defer { try? FileManager.default.removeItem(at: bad) }
        try "codesign --force --deep -s - x.app\n".write(to: bad, atomically: true, encoding: .utf8)
        #expect(try run("scripts/verify-bundle.sh --lint '\(bad.path)'") != 0)
        try "# codesign --deep in a comment is fine\ncodesign --verify --deep x.app\n".write(to: bad, atomically: true, encoding: .utf8)
        #expect(try run("scripts/verify-bundle.sh --lint '\(bad.path)'") == 0)
    }
}
