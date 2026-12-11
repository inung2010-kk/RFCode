#!/bin/sh
# CI entry point; pins and offline cache are supplied by the caller. No install or GUI actions.
set -eu
python3 -I tools/check-g5-native-boundary.py . --self-test
cd apps/desktop
cargo test --locked --offline -p rf-ui-core -p rf-native-review -p rf-native-review-macos -p rf-code-tauri --lib
cargo clippy --locked --offline -p rf-ui-core -p rf-native-review -p rf-native-review-macos -p rf-code-tauri --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
