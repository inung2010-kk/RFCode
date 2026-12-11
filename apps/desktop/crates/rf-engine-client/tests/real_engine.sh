#!/bin/sh
# G2-E real-engine check. Builds the release engine and the debug-only synthetic test engine in
# isolated caches/targets, then runs the ignored client tests. No network, account, Keychain,
# provider or real tool is touched.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../../../.." && pwd)
# G4-A: RF_ENGINE_SRC builds another engine tree (read only, e.g. FORGE2's branch before ATLAS
# integrates it); the default is this checkout's engine-rust.
ENGINE=${RF_ENGINE_SRC:-"$ROOT/engine-rust"}
: "${RF_ENGINE_CARGO_HOME:?set RF_ENGINE_CARGO_HOME to an isolated Cargo home for engine-rust}"
: "${RF_CLIENT_CARGO_HOME:?set RF_CLIENT_CARGO_HOME to an isolated Cargo home for apps/desktop}"
# G2E-L3: never default to a shared /tmp path. Explicit dirs are kept; implicit ones are private
# mktemp dirs and are removed on exit.
ENGINE_TARGET=${RF_ENGINE_TARGET_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/rf-g2e-engine.XXXXXX")}
CLIENT_TARGET=${RF_CLIENT_TARGET_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/rf-g2e-client.XXXXXX")}
cleanup() {
    [ -n "${RF_ENGINE_TARGET_DIR:-}" ] || rm -rf "$ENGINE_TARGET"
    [ -n "${RF_CLIENT_TARGET_DIR:-}" ] || rm -rf "$CLIENT_TARGET"
}
trap cleanup EXIT

cd "$ENGINE"
CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" \
    cargo build --release --locked --offline --no-default-features --bin rf-engine
CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" \
    cargo build --locked --offline --features test-provider --bin rf-engine-g2-test

cd "$ROOT/apps/desktop"
RF_ENGINE_REAL_BINARY="$ENGINE_TARGET/release/rf-engine" \
RF_ENGINE_G2_TEST_BINARY="$ENGINE_TARGET/debug/rf-engine-g2-test" \
CARGO_HOME="$RF_CLIENT_CARGO_HOME" CARGO_TARGET_DIR="$CLIENT_TARGET" \
    cargo test --locked --offline --test real_engine -- --ignored --test-threads=1
