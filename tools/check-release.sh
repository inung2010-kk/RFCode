#!/bin/bash
# Release gate for rf-engine (ADR 0005 §5.1, GUARD3 #68 L2). Builds the release binary and checks that
# the dev-unlock escape hatch is not in it. No signing, no network.
#   RF_APP_BUNDLE=<built .app> tools/check-release.sh
set -euo pipefail
RF_APP_BUNDLE_IN="${RF_APP_BUNDLE:-}"
[ -z "$RF_APP_BUNDLE_IN" ] || [ ! -d "$RF_APP_BUNDLE_IN" ] || RF_APP_BUNDLE="$(cd "$RF_APP_BUNDLE_IN" && pwd -P)"   # before the cd below
cd "$(dirname "$0")/../engine-rust"
fail() { echo "check-release: FAIL: $*" >&2; exit 1; }
[ "$#" -eq 0 ] || { echo "usage: tools/check-release.sh (no options)" >&2; exit 2; }

# Structural source-checking aid only, not standalone evidence of security behavior.
# Keep the desktop v2 protocol-incompatible/browser-zero E2E checks as well.
python3 "$PWD/../tools/check_retired_codex_url.py" --self-test || fail "retired Codex URL self test failed"
python3 "$PWD/../tools/check_retired_codex_url.py" || fail "retired Codex URL opener reconnected"

# 0. The release build must not be steered by the environment (debug_assertions can be set per profile).
for v in CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS CARGO_BUILD_RUSTFLAGS RUSTFLAGS CARGO_ENCODED_RUSTFLAGS; do
    [ -z "${!v:-}" ] || fail "$v is set; release gate builds with a clean environment"
done

# 1. dev-unlock must be off for the release build (cargo metadata, default features).
HOST="$(rustc -vV | sed -n 's/^host: //p')"
meta="$(cargo metadata --format-version 1 --locked --filter-platform "$HOST")" || fail "cargo metadata failed"
python3 -c '
import json,sys
m=json.loads(sys.stdin.read())
n=[x for x in m["resolve"]["nodes"] if x["id"].startswith("path+") and "rf-engine" in x["id"]]
assert len(n)==1, "rf-engine node not found"
f=n[0]["features"]
print("rf-engine resolved features:",f)
sys.exit(1 if "dev-unlock" in f else 0)' <<<"$meta" || fail "dev-unlock feature is enabled in the release resolve"
tree_f="$(cargo tree -p rf-engine -e features --locked --depth 0 --prefix none -f '{f}')"
case ",$tree_f," in *,dev-unlock,*) fail "cargo tree shows dev-unlock";; esac

# 2. Build exactly as shipped: no --features, no debug-assertions override.
cargo build --release --locked --no-default-features --bin rf-engine 2>&1 | tail -1
BIN="$PWD/target/release/rf-engine"; [ -x "$BIN" ] || fail "no release binary"

# 2b. G2-E: the synthetic test provider and its release/build gate.
"$PWD/../tools/check-engine-release.sh"

# 3. ADR 0005 L2: the env name is not in the binary.
n=$(strings -a "$BIN" | grep -c 'RF_ENGINE_DEV_UNLOCK' || true)
[ "$n" -eq 0 ] || fail "RF_ENGINE_DEV_UNLOCK appears $n time(s) in the release binary"
echo "OK: strings RF_ENGINE_DEV_UNLOCK = 0"

# 4. Runtime: with the env set, a locked kind is still refused with connection_locked.
for kind in claude_code codex_app_server; do
    out="$(printf '%s\n' \
        '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}' \
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"_rf/setConnection\",\"params\":{\"kind\":\"$kind\",\"params\":{}}}" \
        | RF_ENGINE_DEV_UNLOCK="$kind" timeout 10 "$BIN" 2>/dev/null || true)"
    line="$(grep '"id":1' <<<"$out" || true)"
    [ -n "$line" ] || fail "$kind: no answer to setConnection"
    if grep -q '"code":"connection_locked"' <<<"$line"; then echo "OK: $kind refused with connection_locked (env set)"
    elif grep -q '"result"' <<<"$line"; then fail "$kind: setConnection succeeded with RF_ENGINE_DEV_UNLOCK set"
    else fail "$kind: unexpected answer: ${line:0:200}"; fi
done
# 5. listConnections: both gated kinds are shown unavailable with locked=release_gate (the app greys the card by this).
lc="$(printf '%s\n' \
    '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}' \
    '{"jsonrpc":"2.0","id":1,"method":"_rf/listConnections","params":{}}' \
    | RF_ENGINE_DEV_UNLOCK=claude_code,codex_app_server timeout 10 "$BIN" 2>/dev/null | grep '"id":1' || true)"
[ -n "$lc" ] || fail "no answer to listConnections"
python3 -c '
import json,sys
k={x["kind"]:x for x in json.loads(sys.stdin.read())["result"]["kinds"]}
bad=[n for n in ("claude_code","codex_app_server") if n not in k or k[n]["available"] is not False or k[n]["locked"]!="release_gate"]
print("listConnections gated rows:",{n:(k[n]["available"],k[n]["locked"]) for n in k if n!="byok"})
sys.exit(1 if bad else 0)' <<<"$lc" || fail "listConnections: claude_code/codex_app_server must be available:false, locked:release_gate"
echo "OK: listConnections shows claude_code and codex_app_server locked (release_gate)"
# 6. presets.json in the app bundle must be byte-identical to the source (GUARD3 #80 LOW-2). Fail-closed:
#    RF_APP_BUNDLE=<built .app> is required; 0 or >1 copies, a symlink, or any hash difference fails.
SRC_PRESETS="$PWD/presets/presets.json"
[ -n "${RF_APP_BUNDLE:-}" ] || fail "RF_APP_BUNDLE is not set: pass the built .app (apps/macos/scripts/package-app.sh output)"
[ -d "$RF_APP_BUNDLE" ] || fail "RF_APP_BUNDLE is not a directory: $RF_APP_BUNDLE"
found="$(find "$RF_APP_BUNDLE" -name presets.json)"
[ -n "$found" ] || fail "no presets.json inside the app bundle"
[ "$(wc -l <<<"$found")" -eq 1 ] || fail "more than one presets.json in the bundle"
[ "$found" = "$RF_APP_BUNDLE/Contents/Resources/presets.json" ] && [ ! -L "$found" ] || fail "presets.json must be a regular file at Contents/Resources: $found"
want="$(shasum -a 256 < "$SRC_PRESETS" | cut -d' ' -f1)"; got="$(shasum -a 256 < "$found" | cut -d' ' -f1)"
[ "$got" = "$want" ] || fail "bundle presets.json sha256 $got differs from source $want"
echo "OK: bundle presets.json sha256 matches source ($want)"
# 7. the terminal name rf-code is never a file or link inside the bundle (the user links it outside, #76 LOW-2).
[ -z "$(find "$RF_APP_BUNDLE" -iname 'rf-code*')" ] || fail "rf-code inside the bundle: $(find "$RF_APP_BUNDLE" -iname 'rf-code*' | head -1)"
echo "OK: no rf-code in the bundle"
# 8. Helpers holds exactly one entry: a regular, executable, non-link file named rf-engine (#76 LOW-2, ADR 0005 §8).
H="$RF_APP_BUNDLE/Contents/Helpers"
[ -d "$H" ] || fail "no Contents/Helpers in the bundle"
[ "$(ls -A "$H")" = "rf-engine" ] || fail "Helpers must contain only rf-engine, found: $(ls -A "$H" | tr '\n' ' ')"
[ -f "$H/rf-engine" ] && [ ! -L "$H/rf-engine" ] && [ -x "$H/rf-engine" ] || fail "Helpers/rf-engine must be a regular executable file"
echo "OK: Helpers contains only rf-engine"
# 9. Liquid Glass rule (redesign-a): tools/glass-lint.sh (same script and fixtures as Maily G8). The meta test
#    runs first so a lint that stopped catching its fixtures cannot pass silently.
TOOLS="$PWD/../tools"
"$TOOLS/glass-selftest.sh" || fail "glass-lint self test failed"
glass="$("$TOOLS/glass-lint.sh" "$PWD/../apps/macos/Sources" 2>&1)" || fail "Liquid Glass lint: $(head -1 <<<"$glass")"
echo "OK: Liquid Glass lint clean (self test passed)"
echo "check-release: PASS"
