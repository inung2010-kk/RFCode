#!/bin/bash
# G2-E engine release gate. Builds in a fresh target, proves the synthetic test provider is not in
# the release artifact, and exercises the required-feature/build.rs refusals. No signing or network.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT/engine-rust"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/rf-engine-g2-gate.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
export CARGO_TARGET_DIR="$TMP/target"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
fail() { echo "check-engine-release: FAIL: $*" >&2; exit 1; }

# 1. The debug-only test binary must build with its feature.
cargo build --locked --offline --features test-provider --bin rf-engine-g2-test >/dev/null 2>&1 \
    || fail "debug test binary did not build"
[ -x "$CARGO_TARGET_DIR/debug/rf-engine-g2-test" ] || fail "debug test binary missing"

# 2. The test binary must not build without its required feature.
if cargo build --locked --offline --bin rf-engine-g2-test >/dev/null 2>&1; then
    fail "test binary built without test-provider"
fi

# 3. The shipped release build succeeds and its actual artifact has no test features.
cargo build --locked --offline --release --no-default-features --bin rf-engine \
    --message-format=json >"$TMP/release.json" 2>"$TMP/release.err" || {
    cat "$TMP/release.err" >&2
    fail "release engine did not build"
}
BIN="$CARGO_TARGET_DIR/release/rf-engine"
[ -x "$BIN" ] || fail "release binary missing"
python3 - "$TMP/release.json" <<'PY' || fail "release artifact features are wrong"
import json, sys
features = None
for line in open(sys.argv[1], encoding="utf-8"):
    try:
        item = json.loads(line)
    except Exception:
        continue
    if item.get("reason") == "compiler-artifact" and item.get("target", {}).get("name") == "rf-engine":
        features = item.get("features", [])
        break
if features is None:
    raise SystemExit("no rf-engine compiler artifact")
bad = sorted(set(features) & {"test-provider", "dev-unlock", "test-support"})
if bad:
    raise SystemExit(f"release artifact has test features: {bad}")
print("release artifact features:", features)
PY

# 4. Release + test-provider must be refused (build.rs), with and without forced debug assertions.
if cargo build --locked --offline --release --features test-provider --bin rf-engine-g2-test >/dev/null 2>&1; then
    fail "release test binary built"
fi
if RUSTFLAGS="-C debug-assertions=yes" cargo build --locked --offline --release --features test-provider \
    --bin rf-engine-g2-test >/dev/null 2>&1; then
    fail "release test binary built with forced debug assertions"
fi
if cargo build --locked --offline --release --features test-provider --bin rf-engine >/dev/null 2>&1; then
    fail "release engine built with test-provider"
fi

# 5. No synthetic scenario, model or success text is in the release binary.
for needle in '[g2:permission]' 'g2-synthetic' 'Simulated approval accepted; no tool executed.'; do
    if strings -a "$BIN" | grep -Fq "$needle"; then
        fail "release binary contains $needle"
    fi
done
echo "OK: release strings contain no synthetic provider marker"

# 6. Runtime probe: env/argv/RPC cannot activate the test provider in release.
CWD=$(pwd -P)
OUT=$(printf '%s\n' \
    '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}' \
    "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session/new\",\"params\":{\"cwd\":\"$CWD\"}}" \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session/prompt\",\"params\":{\"sessionId\":\"s_00000000000000000000000000000000\",\"prompt\":[{\"type\":\"text\",\"text\":\"[g2:permission]\"}]}}" \
    | RF_G2_SCENARIO='[g2:permission]' RF_ENGINE_TEST_PROVIDER=1 timeout 10 "$BIN" 2>/dev/null || true)
if grep -Fq 'session/request_permission' <<<"$OUT" || grep -Fq 'Simulated approval accepted' <<<"$OUT" || grep -Fq 'g2-synthetic' <<<"$OUT"; then
    fail "release runtime activated synthetic output"
fi
echo "OK: release runtime does not activate the test provider"

echo "check-engine-release: PASS"
