import Foundation
import Testing

/// Measured checks on the REAL engine binary (B1 conditions, GUARD MEDIUM-1/-2 of the engine design):
/// signed like package-app.sh signs it, the engine must refuse DYLD injection and must not run after a
/// one-byte change to its JS bundle. Needs `RF_ENGINE_BINARY=<engine/dist/rf-engine>`; skipped without
/// it (the engine is not in this package). CI release stage sets it and must not skip.
@Suite(.enabled(if: ProcessInfo.processInfo.environment["RF_ENGINE_BINARY"] != nil))
struct EngineHardeningTests {
    static let engine = ProcessInfo.processInfo.environment["RF_ENGINE_BINARY"] ?? ""
    static let root = VerifyBundleTests.root

    /// Runs `body` in a temp dir with `$E` = engine copy signed with packaging/rf-engine.entitlements
    /// (hardened runtime) and `$M` = one `initialize` line. Returns trimmed stdout.
    func shell(_ body: String) throws -> String {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).path
        defer { try? FileManager.default.removeItem(atPath: dir) }
        let ents = Self.root + "/packaging/rf-engine.entitlements"
        let script = """
        set -u; mkdir -p "\(dir)"; cd "\(dir)"; E="$PWD/rf-engine"; cp '\(Self.engine)' "$E"
        codesign -f -o runtime -s - --entitlements '\(ents)' "$E" 2>/dev/null || { echo sign-failed; exit; }
        M='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}'
        \(body)
        """
        return try VerifyBundleTests().output(script)
    }

    /// A dylib whose constructor writes "loaded" to $MARK; run `$1` with it injected; print the result.
    static let injector = """
        printf '#include <stdio.h>\\n#include <stdlib.h>\\n__attribute__((constructor)) static void c(void)\
        {FILE*f=fopen(getenv("MARK"),"w");if(f){fputs("loaded",f);fclose(f);}}\\n' > inj.c
        cc -dynamiclib inj.c -o inj.dylib
        # No /usr/bin/timeout here: as a platform binary it drops DYLD_* before exec'ing the engine.
        inject() { rm -f mark; echo "$M" | MARK="$PWD/mark" DYLD_INSERT_LIBRARIES="$PWD/inj.dylib" \
            "$1" >/dev/null 2>&1 & p=$!; (sleep 20; kill -9 $p) >/dev/null 2>&1 & w=$!
            wait $p; kill $w 2>/dev/null; cat mark 2>/dev/null || echo not-loaded; }
        """

    @Test func signedEngineStillAnswersInitialize() throws {
        let out = try shell(#"echo "$M" | timeout 20 "$E" 2>/dev/null | head -c 200"#)
        #expect(out.contains(#""id":1,"result""#))
    }

    @Test func dyldInjectionIsRefused() throws {
        let out = try shell(Self.injector + """

            echo "engine=$(inject "$E")"
            cp "$E" plain; codesign -f -s - plain 2>/dev/null   # control: same binary, no hardened runtime
            echo "control=$(inject ./plain)"
            """)
        #expect(out.contains("engine=not-loaded"))
        #expect(out.contains("control=loaded"), "control must load the dylib, or the test proves nothing")
    }

    @Test func oneByteChangeInEngineIsRejected() throws {
        // Bun: the JS bundle sits in the __BUN segment. Rust (no bundle): the code in __TEXT,__text.
        // Both are inside the signed Mach-O, so either change must fail verify and be killed.
        let out = try shell("""
            off=$(otool -l "$E" | awk '/sectname __bun/{f=1} f&&/offset/{print $2; exit}')
            [ -n "$off" ] || off=$(otool -l "$E" | awk '/sectname __text/{f=1} f&&/offset/{print $2; exit}')
            [ -n "$off" ] || { echo no-section; exit; }
            python3 -c "import sys;f=open(sys.argv[1],'r+b');o=int(sys.argv[2])+64;f.seek(o);b=f.read(1);f.seek(o);f.write(bytes([b[0]^1]))" "$E" "$off"
            codesign --verify --strict "$E" >/dev/null 2>&1 && echo verify=pass || echo verify=fail
            echo "$M" | timeout 20 "$E" >/dev/null 2>&1; echo "run=$?"
            """)
        #expect(out.contains("verify=fail"))
        #expect(out.contains("run=137"), "kernel must kill (SIGKILL) the changed engine: \(out)")
    }

    @Test func engineEntitlementsAreOnlyAllowJIT() throws {
        let out = try shell(#"codesign -d --entitlements - --xml "$E" 2>/dev/null; echo"#)
        #expect(out.contains("com.apple.security.cs.allow-jit"))
        for key in ["allow-dyld-environment-variables", "get-task-allow", "disable-library-validation",
                    "allow-unsigned-executable-memory"] {
            #expect(!out.contains(key), "\(key)")
        }
    }
}
