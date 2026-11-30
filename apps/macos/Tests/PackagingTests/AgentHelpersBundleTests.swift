import Foundation
import Testing

/// ADR 0002 §8.2: the Claude Agent helpers in Contents/Helpers. `rf-agent-sidecar` is ours (hardened
/// runtime, `allow-jit` only); `claude` keeps Anthropic's signature, so its Team ID, identifier and five
/// entitlements are pinned exactly. Fixture cases build a small bundle; a fixture `claude` can only be
/// ad-hoc signed, so the passing case and the one-byte case need the real SDK binary
/// (`RF_CLAUDE_BINARY=<node_modules/@anthropic-ai/claude-agent-sdk-darwin-<arch>/claude>`; skipped without).
@Suite struct AgentHelpersBundleTests {
    static let claudeEntitlements = ["com.apple.security.automation.apple-events", "com.apple.security.cs.allow-jit",
        "com.apple.security.cs.allow-unsigned-executable-memory", "com.apple.security.cs.disable-library-validation",
        "com.apple.security.device.audio-input"]
    static let realClaude = ProcessInfo.processInfo.environment["RF_CLAUDE_BINARY"]

    /// Bundle = engine + sidecar + `claude` (real one if `real`, else ad-hoc with `claudeEntitlements`
    /// keys), signed like package-app.sh (claude skipped). `breakIt` then runs; returns verify's line.
    func verify(_ breakIt: String = "", real: Bool = false, claudeKeys: [String] = claudeEntitlements,
                claudeID: String = "com.anthropic.claude-code",
                sidecarEntitlements: String = "packaging/rf-agent-sidecar.entitlements") throws -> String {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let ents = dir.appendingPathComponent("claude.entitlements")
        try PropertyListSerialization.data(fromPropertyList: Dictionary(uniqueKeysWithValues: claudeKeys.map { ($0, true) }),
                                           format: .xml, options: 0).write(to: ents)
        let claude = real
            ? #"cp -c '\#(Self.realClaude ?? "")' "$H/claude""#  // APFS clone: fast, same bytes
            : #"cc -x c - -o "$H/claude" <<<'int main(void){return 0;}'; codesign -f -o runtime -s - -i \#(claudeID) --entitlements '\#(ents.path)' "$H/claude" 2>/dev/null"#
        let script = """
        set -e; A="\(dir.path)/RF Code.app"; H="$A/Contents/Helpers"; mkdir -p "$A/Contents/MacOS" "$H"
        sed -e 's|__APP_NAME__|RF Code|g; s|__BUNDLE_ID__|roadfinancial.co.kr.rfcode|g; s|__VERSION__|0|g; s|__BUILD__|0|g; s|__EXECUTABLE__|RFCode|g' \\
            packaging/Info.json > "$A/Contents/Info.plist"; plutil -convert xml1 "$A/Contents/Info.plist"
        cp /usr/bin/true "$A/Contents/MacOS/RFCode"
        for f in rf-engine rf-agent-sidecar; do cc -x c - -o "$H/$f" <<<'int main(void){return 0;}'; done
        \(claude); chmod 0755 "$H"/*
        codesign -f -o runtime -s - --entitlements packaging/rf-engine.entitlements "$H/rf-engine" 2>/dev/null
        codesign -f -o runtime -s - --entitlements '\(sidecarEntitlements)' "$H/rf-agent-sidecar" 2>/dev/null
        codesign -f -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null
        \(breakIt)
        scripts/verify-bundle.sh "$A" 2>&1 | grep -m1 "^verify-bundle:"
        """
        return try VerifyBundleTests().output(script)
    }

    static let resignApp = #"; codesign -f -o runtime -s - --entitlements packaging/RFCode.entitlements "$A" 2>/dev/null"#

    @Test func adHocClaudeFailsOnTeamID() throws {
        // Everything else matches the table; only Anthropic's Team ID is missing.
        #expect(try verify().hasPrefix("verify-bundle: claude team"))
    }

    @Test func claudeIdentifierIsPinned() throws {
        #expect(try verify(claudeID: "com.example.claude").hasPrefix("verify-bundle: claude identifier"))
    }

    @Test func claudeEntitlementsMustMatchExactly() throws {
        let fewer = Array(Self.claudeEntitlements.dropLast())
        #expect(try verify(claudeKeys: fewer).hasPrefix("verify-bundle: claude entitlements"))
        let more = Self.claudeEntitlements + ["com.apple.security.cs.allow-dyld-environment-variables"]
        #expect(try verify(claudeKeys: more).hasPrefix("verify-bundle: claude entitlements"))
    }

    @Test func sidecarMayHaveOnlyAllowJIT() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let extra = dir.appendingPathComponent("extra.entitlements")
        try PropertyListSerialization.data(fromPropertyList: ["com.apple.security.cs.allow-jit": true,
            "com.apple.security.cs.allow-unsigned-executable-memory": true], format: .xml, options: 0).write(to: extra)
        #expect(try verify(sidecarEntitlements: extra.path) ==
            "verify-bundle: sidecar entitlements: com.apple.security.cs.allow-jit com.apple.security.cs.allow-unsigned-executable-memory")
        #expect(try verify(sidecarEntitlements: "packaging/RFCode.entitlements") == "verify-bundle: sidecar entitlements:")
        #expect(try verify(#"codesign -f -s - --entitlements packaging/rf-agent-sidecar.entitlements "$H/rf-agent-sidecar" 2>/dev/null"# + Self.resignApp)
            .hasPrefix("verify-bundle: no hardened runtime: "))
    }

    @Test func helpersComeAsAPairOfSafeFiles() throws {
        #expect(try verify(#"rm "$H/claude""# + Self.resignApp).hasPrefix("verify-bundle: helper missing or a symlink: ") )
        #expect(try verify(#"rm "$H/rf-agent-sidecar""# + Self.resignApp).contains("rf-agent-sidecar"))
        #expect(try verify(#"rm "$H/claude"; ln -s "$H/rf-engine" "$H/claude""#).hasPrefix("verify-bundle: symlink in bundle"))
        #expect(try verify(#"chmod 0775 "$H/claude""#).hasPrefix("verify-bundle: helper writable by group or others"))
        #expect(try verify(#"chmod 0757 "$H/rf-agent-sidecar""#).hasPrefix("verify-bundle: helper writable by group or others"))
        #expect(try verify(#"chmod -x "$H/claude""#).hasPrefix("verify-bundle: helper not executable"))
    }

    @Test func changedFixtureClaudeFailsItsSignature() throws {
        // Changed after the app was sealed: the app's own strict check reports its subcomponent.
        #expect(try verify(#"printf x >> "$H/claude""#).hasPrefix("verify-bundle: signature: "))
    }

    @Test func withoutAgentTheOldLayoutStillPasses() throws {
        #expect(try verify(#"rm "$H/claude" "$H/rf-agent-sidecar""# + Self.resignApp) == "verify-bundle: ok")
    }

    @Test func unknownHelperFails() throws {
        #expect(try verify(#"cp "$H/rf-engine" "$H/claude-2""# + Self.resignApp).hasPrefix("verify-bundle: unexpected file in Helpers"))
    }
}

/// The real `claude` from the SDK platform package (never executed here: only signed-file checks).
@Suite(.enabled(if: AgentHelpersBundleTests.realClaude != nil))
struct RealClaudeBundleTests {
    let t = AgentHelpersBundleTests()

    @Test func realClaudeBundlePasses() throws {
        #expect(try t.verify(real: true) == "verify-bundle: ok")
    }

    @Test func oneByteChangeInClaudeFails() throws {
        // Flip a byte inside __TEXT,__text: the claude signature fails, and the app seal recorded it too.
        let out = try t.verify("""
            off=$(otool -l "$H/claude" | awk '/sectname __text/{f=1} f&&/offset/{print $2; exit}')
            python3 -c "import sys;f=open(sys.argv[1],'r+b');o=int(sys.argv[2])+64;f.seek(o);b=f.read(1);f.seek(o);f.write(bytes([b[0]^1]))" "$H/claude" "$off"
            """, real: true)
        #expect(out.hasPrefix("verify-bundle: signature: "), "\(out)")
    }

    @Test func swappedClaudeFailsTheAppSeal() throws {
        // Re-signed after sealing (Anthropic's team lost): the app seal no longer matches.
        #expect(try t.verify(#"codesign -f -o runtime -s - "$H/claude" 2>/dev/null"#, real: true)
            .hasPrefix("verify-bundle: signature: "))
        // Re-signed and the app re-sealed around it: the seal matches, claude's own pins catch it.
        #expect(try t.verify(#"codesign -f -o runtime -s - "$H/claude" 2>/dev/null"# + AgentHelpersBundleTests.resignApp,
            real: true).hasPrefix("verify-bundle: claude "))
    }
}
