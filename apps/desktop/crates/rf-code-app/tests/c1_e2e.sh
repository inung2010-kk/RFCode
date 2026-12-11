#!/bin/sh
# G4C1-H1 regression (GUARD3 G4-C1 §6-1): real rf-engine-c1-test <-> EngineClient <-> AppState <->
# open_url, run as the ignored tests in src/c1_e2e.rs. Builds the debug-only synthetic engine in an
# isolated cache/target. No network, account, Keychain, browser or real provider is touched.
#
# RF_C1_E2E_WORK must be an empty (or missing) directory outside the temp folder: the folder
# policy refuses /tmp, /var and /private, so HOME and the project folder live there. It keeps
# only the engine's stdout copy and the wrapper; HOME and the project must stay empty.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../../../.." && pwd)
# RF_ENGINE_SRC builds another engine tree (read only, e.g. a FORGE2 branch before integration).
ENGINE=${RF_ENGINE_SRC:-"$ROOT/engine-rust"}
: "${RF_ENGINE_CARGO_HOME:?set RF_ENGINE_CARGO_HOME to an isolated Cargo home for engine-rust}"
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

cd "$ENGINE"
CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" \
    cargo build --locked --offline --features test-provider --bin rf-engine-c1-test
REAL="$ENGINE_TARGET/debug/rf-engine-c1-test"

# The client starts its helper with a cleared environment; this wrapper gives the engine the empty
# work-area HOME and copies its stdout (the raw wire) to a log for the canary check.
cat > "$WORK/bin/rf-engine" <<EOF
#!/bin/sh
HOME='$WORK/home'
export HOME
'$REAL' | /usr/bin/tee -a '$WORK/stdout.log'
EOF
chmod 755 "$WORK/bin/rf-engine"
: > "$WORK/stdout.log"

cd "$ROOT/apps/desktop"
RF_C1_E2E_HELPER="$WORK/bin/rf-engine" \
RF_C1_E2E_HOME="$WORK/home" \
RF_C1_E2E_PROJECT="$WORK/project" \
RF_C1_E2E_STDOUT="$WORK/stdout.log" \
CARGO_HOME="$RF_CLIENT_CARGO_HOME" CARGO_TARGET_DIR="$CLIENT_TARGET" \
    cargo test --locked --offline -p rf-code-app --bin rf-code-app c1_e2e -- --ignored --test-threads=1
