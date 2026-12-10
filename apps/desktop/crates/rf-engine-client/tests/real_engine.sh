#!/bin/sh
# G2-B real-engine check. Builds the engine in its own isolated cache/target, then runs the
# ignored client tests against those binaries. No network, account, Keychain or provider call.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../../../.." && pwd)
ENGINE="$ROOT/engine-rust"
: "${RF_ENGINE_CARGO_HOME:?set RF_ENGINE_CARGO_HOME to an isolated Cargo home for engine-rust}"
: "${RF_CLIENT_CARGO_HOME:?set RF_CLIENT_CARGO_HOME to an isolated Cargo home for apps/desktop}"
ENGINE_TARGET=${RF_ENGINE_TARGET_DIR:-/tmp/forge2-g2-engine-target}
CLIENT_TARGET=${RF_CLIENT_TARGET_DIR:-/tmp/forge2-g2-client-target}

cd "$ENGINE"
CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" cargo build --release --locked --offline
CARGO_HOME="$RF_ENGINE_CARGO_HOME" CARGO_TARGET_DIR="$ENGINE_TARGET" \
    cargo build --release --locked --offline --example slow_engine

cd "$ROOT/apps/desktop"
RF_ENGINE_REAL_BINARY="$ENGINE_TARGET/release/rf-engine" \
RF_ENGINE_SLOW_BINARY="$ENGINE_TARGET/release/examples/slow_engine" \
CARGO_HOME="$RF_CLIENT_CARGO_HOME" CARGO_TARGET_DIR="$CLIENT_TARGET" \
    cargo test --locked --offline --test real_engine -- --ignored --test-threads=1
