#!/bin/bash
# G2-E engine release gate. Builds in a fresh target, proves the synthetic test provider is not in
# the release artifact, and exercises the required-feature/build.rs refusals. No signing or network.
# `--meta` additionally runs the runtime probe against the debug test binary and requires it to fail.
set -euo pipefail

META=${1:-}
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
TEST_BIN="$CARGO_TARGET_DIR/debug/rf-engine-g2-test"
[ -x "$TEST_BIN" ] || fail "debug test binary missing"

# 2. The test binary must not build without its required feature.
if cargo build --locked --offline --bin rf-engine-g2-test >/dev/null 2>&1; then
    fail "test binary built without test-provider"
fi

# 3. The shipped release build succeeds and its actual bin artifact has no test features.
cargo build --locked --offline --release --no-default-features --bin rf-engine \
    --message-format=json >"$TMP/release.json" 2>"$TMP/release.err" || {
    cat "$TMP/release.err" >&2
    fail "release engine did not build"
}
BIN="$CARGO_TARGET_DIR/release/rf-engine"
[ -x "$BIN" ] || fail "release binary missing"
python3 - "$TMP/release.json" <<'PY' || fail "release artifact features are wrong"
import json, sys
seen_bin = False
for line in open(sys.argv[1], encoding="utf-8"):
    try:
        item = json.loads(line)
    except Exception:
        continue
    target = item.get("target", {})
    if item.get("reason") == "compiler-artifact" and target.get("name") == "rf-engine":
        features = item.get("features", [])
        bad = sorted(set(features) & {"test-provider", "dev-unlock", "test-support"})
        kind = target.get("kind", [])
        if bad:
            raise SystemExit(f"release artifact {kind} has test features: {bad}")
        if "bin" in kind:
            seen_bin = True
            print("release bin artifact features:", features)
if not seen_bin:
    raise SystemExit("no rf-engine bin compiler artifact")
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
for needle in '[g2:permission]' '[g4b:simulation]' 'g2-synthetic' 'g4b-simulation.txt' \
    'Simulated tool (no execution)' 'Simulated write (no file changes)' \
    'Simulated approval accepted; no tool executed.'; do
    if strings -a "$BIN" | grep -Fq "$needle"; then
        fail "release binary contains $needle"
    fi
done
echo "OK: release strings contain no synthetic provider marker"

# 6. Runtime probe (G2E-H2): the actual session/new id is used, output is parsed, failures are not
# swallowed, and any synthetic marker fails the gate. HOME is isolated so no saved connection is read.
cat >"$TMP/probe.py" <<'PY'
import json, os, selectors, subprocess, sys, tempfile, time

bin_path, cwd = sys.argv[1], sys.argv[2]
home = tempfile.mkdtemp(prefix="rf-engine-gate-home-")
env = dict(os.environ, HOME=home, RF_G2_SCENARIO="[g2:permission]", RF_ENGINE_TEST_PROVIDER="1")
p = subprocess.Popen(
    [bin_path, "--test-provider"],
    cwd=cwd, env=env,
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    bufsize=0,
)
sel = selectors.DefaultSelector()
sel.register(p.stdout, selectors.EVENT_READ)
deadline = time.monotonic() + 20
buffer = b""

def send(obj):
    try:
        p.stdin.write((json.dumps(obj) + "\n").encode())
        p.stdin.flush()
    except (BrokenPipeError, ValueError) as exc:
        raise SystemExit(f"engine stdin closed: {exc}")

def read_msg():
    global buffer
    while b"\n" not in buffer:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise SystemExit("probe timed out waiting for engine output")
        if not sel.select(remaining):
            raise SystemExit("probe timed out waiting for engine output")
        chunk = os.read(p.stdout.fileno(), 65536)
        if not chunk:
            raise SystemExit("unexpected EOF from engine")
        buffer += chunk
    line, _, buffer = buffer.partition(b"\n")
    try:
        return json.loads(line)
    except Exception:
        raise SystemExit(f"non-JSON engine output: {line!r}")

def read_until(req_id):
    msgs = []
    while True:
        msg = read_msg()
        text = json.dumps(msg)
        for bad in ("session/request_permission", "Simulated approval accepted", "g2-synthetic"):
            if bad in text:
                raise SystemExit(f"synthetic marker {bad!r} in engine output: {text}")
        msgs.append(msg)
        if msg.get("id") == req_id:
            return msgs

try:
    send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1}})
    r0 = read_until(0)[-1]
    if "result" not in r0:
        raise SystemExit(f"initialize failed: {r0}")
    send({"jsonrpc": "2.0", "id": 1, "method": "session/new", "params": {"cwd": cwd}})
    r1 = read_until(1)[-1]
    session_id = r1.get("result", {}).get("sessionId")
    if not isinstance(session_id, str) or not session_id.startswith("s_") or len(session_id) != 34:
        raise SystemExit(f"session/new did not return a real session id: {r1}")
    send({"jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": {
        "sessionId": session_id, "prompt": [{"type": "text", "text": "[g2:permission]"}]
    }})
    msgs = read_until(2)
    last = msgs[-1]
    if last.get("error", {}).get("code") != -32603:
        raise SystemExit(f"release prompt did not fail closed with -32603: {last}")
    if not any(
        m.get("method") == "_rf/error" and m.get("params", {}).get("code") == "no_connection"
        for m in msgs
    ):
        raise SystemExit(f"release prompt did not report no_connection: {msgs}")
finally:
    try:
        p.stdin.close()
    except Exception:
        pass
    try:
        p.wait(timeout=10)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
    try:
        sel.close()
    except Exception:
        pass
    try:
        import shutil
        shutil.rmtree(home)
    except Exception:
        pass
print("probe: release engine refused the prompt without synthetic output")
PY

CWD=$(pwd -P)
python3 "$TMP/probe.py" "$BIN" "$CWD" || fail "release runtime probe failed"
echo "OK: release runtime does not activate the test provider"

if [ "$META" = "--meta" ]; then
    if python3 "$TMP/probe.py" "$TEST_BIN" "$CWD" >"$TMP/meta.out" 2>"$TMP/meta.err"; then
        cat "$TMP/meta.out" >&2
        fail "meta check: runtime probe accepted the test binary (false negative)"
    fi
    echo "OK: meta check rejects rf-engine-g2-test: $(tail -n 1 "$TMP/meta.err")"
fi

echo "check-engine-release: PASS"
