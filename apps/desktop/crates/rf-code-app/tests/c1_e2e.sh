#!/bin/sh
# G4-C1-R1 E2E (r3 §5.3): a C1 engine child <-> EngineClient <-> AppState, run as the ignored
# tests in src/c1_e2e.rs. RF_C1_E2E_ENGINE=fake (default) builds the app-side Codex CLI fake
# (examples/fake_engine.rs); =real builds engine-rust rf-engine-c1-test (RF_ENGINE_SRC for a
# FORGE2 branch). No network, account, Keychain, browser, real CLI or real provider is touched.
#
# RF_C1_E2E_WORK must be an empty (or missing) directory outside the temp folder: the folder
# policy refuses /tmp, /var and /private, so HOME and the project folder live there. It keeps
# only the engine's stdin/stdout copies and the wrapper; HOME and the project must stay empty.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../../../.." && pwd)
# Structural source-checking aid only, not standalone evidence of security behavior.
# The direct v2 protocol-incompatible/browser-zero E2E tests below remain required.
python3 "$ROOT/tools/check_retired_codex_url.py" --self-test
python3 "$ROOT/tools/check_retired_codex_url.py"
# RF_ENGINE_SRC builds another engine tree (read only, e.g. a FORGE2 branch before integration).
ENGINE=${RF_ENGINE_SRC:-"$ROOT/engine-rust"}
: "${RF_CLIENT_CARGO_HOME:?set RF_CLIENT_CARGO_HOME to an isolated Cargo home for apps/desktop}"
: "${RF_C1_E2E_WORK:?set RF_C1_E2E_WORK to an empty directory outside the temp folder}"
ENGINE_TARGET=${RF_ENGINE_TARGET_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/rf-c1e2e-engine.XXXXXX")}
CLIENT_TARGET=${RF_CLIENT_TARGET_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/rf-c1e2e-client.XXXXXX")}
cleanup() {
    [ -n "${RF_ENGINE_TARGET_DIR:-}" ] || rm -rf "$ENGINE_TARGET"
    [ -n "${RF_CLIENT_TARGET_DIR:-}" ] || rm -rf "$CLIENT_TARGET"
}
trap cleanup EXIT

WORK=$RF_C1_E2E_WORK
mkdir -p "$WORK"
WORK=$(CDPATH= cd -- "$WORK" && pwd -P)
if [ -n "$(ls -A "$WORK")" ]; then
    echo "c1_e2e: $WORK is not empty" >&2
    exit 2
fi
mkdir "$WORK/home" "$WORK/project" "$WORK/bin"

case "${RF_C1_E2E_ENGINE:-fake}" in
fake)
    cd "$ROOT/apps/desktop"
    CARGO_HOME="$RF_CLIENT_CARGO_HOME" CARGO_TARGET_DIR="$CLIENT_TARGET" \
        cargo build --locked --offline -p rf-code-app --example fake_engine
    REAL="$CLIENT_TARGET/debug/examples/fake_engine"
    ;;
real)
    : "${RF_ENGINE_CARGO_HOME:?set RF_ENGINE_CARGO_HOME to an isolated Cargo home for engine-rust}"
    cd "$ENGINE"
    CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" \
        cargo build --locked --offline --features test-provider --bin rf-engine-c1-test
    REAL="$ENGINE_TARGET/debug/rf-engine-c1-test"
    ;;
*)
    echo "c1_e2e: RF_C1_E2E_ENGINE must be fake or real" >&2
    exit 2
    ;;
esac

# The client starts its helper with a cleared environment; this wrapper gives the engine the empty
# work-area HOME and copies its stdin and stdout (the raw wire) to logs for the checks.
cat > "$WORK/bin/rf-engine" <<EOF
#!/bin/sh
HOME='$WORK/home'
export HOME
/usr/bin/tee -a '$WORK/stdin.log' | '$REAL' | /usr/bin/tee -a '$WORK/stdout.log'
EOF
chmod 755 "$WORK/bin/rf-engine"
: > "$WORK/stdout.log"
: > "$WORK/stdin.log"

cd "$ROOT/apps/desktop"
RF_C1_E2E_HELPER="$WORK/bin/rf-engine" \
RF_C1_E2E_HOME="$WORK/home" \
RF_C1_E2E_PROJECT="$WORK/project" \
RF_C1_E2E_STDOUT="$WORK/stdout.log" \
RF_C1_E2E_STDIN="$WORK/stdin.log" \
RF_C1_E2E_ENGINE="${RF_C1_E2E_ENGINE:-fake}" \
CARGO_HOME="$RF_CLIENT_CARGO_HOME" CARGO_TARGET_DIR="$CLIENT_TARGET" \
    cargo test --locked --offline -p rf-code-app --bin rf-code-app c1_e2e -- --ignored --test-threads=1
