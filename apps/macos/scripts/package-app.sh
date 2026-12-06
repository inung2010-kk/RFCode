#!/bin/bash
# Builds build/"RF Code.app" for development: app + engine in Contents/Helpers, compiled String
# Catalog, development signature inside-out (engine, then app; never --deep), then
# scripts/verify-bundle.sh. Release signing, timestamp, notarization and DMG are BUILD's (B1).
#
#   scripts/package-app.sh [--engine <rf-engine>] [--allow-stub]
#     --engine      engine binary to bundle (default: ../../engine/dist/rf-engine, `bun run build`)
#     --allow-stub  no engine yet: bundle TestSupport/rf-stub-engine instead (layout checks only)
# Build-time input only: the app never takes an engine path at run time.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="${APP_NAME:-RF Code}"
BUNDLE_ID="${BUNDLE_ID:-roadfinancial.co.kr.rfcode}"
VERSION="${VERSION:-0.0.1}"
BUILD_NUMBER="${BUILD_NUMBER:-1}"
CONFIG="${CONFIG:-release}"
SIGN_ID="${SIGN_ID:--}"   # ad-hoc by default
OUT="${OUT:-$ROOT/build}"
EXECUTABLE="RFCode"
ENGINE="$ROOT/../../engine/dist/rf-engine"
STUB=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --engine) ENGINE="$2"; shift 2 ;;
        --allow-stub) STUB=1; shift ;;
        *) echo "unknown option: $1" >&2; exit 64 ;;
    esac
done

cd "$ROOT"
swift build -c "$CONFIG" --product "$EXECUTABLE"
BIN_DIR="$(swift build -c "$CONFIG" --show-bin-path)"
if [[ $STUB == 1 ]]; then
    swift build -c "$CONFIG" --product rf-stub-engine
    ENGINE="$BIN_DIR/rf-stub-engine"
    echo "warning: bundling rf-stub-engine (--allow-stub): not a working engine" >&2
fi
[[ -f "$ENGINE" && ! -L "$ENGINE" ]] || { echo "engine not found: $ENGINE (bun run build in engine/, or --allow-stub)" >&2; exit 66; }

APP="$OUT/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp "$BIN_DIR/$EXECUTABLE" "$APP/Contents/MacOS/$EXECUTABLE"
cp "$ENGINE" "$APP/Contents/Helpers/rf-engine"
chmod 0755 "$APP/Contents/Helpers/rf-engine"

sed -e "s|__APP_NAME__|$APP_NAME|g" -e "s|__BUNDLE_ID__|$BUNDLE_ID|g" \
    -e "s|__VERSION__|$VERSION|g" -e "s|__BUILD__|$BUILD_NUMBER|g" \
    -e "s|__EXECUTABLE__|$EXECUTABLE|g" packaging/Info.json > "$APP/Contents/Info.plist"
plutil -convert xml1 "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# String Catalog -> <lang>.lproj in the main bundle (no SwiftPM resource bundle: its accessor falls
# back to the .build path and a bundle at the .app root breaks signing). Keys only for now.
xcrun xcstringstool compile Resources/Localizable.xcstrings --output-directory "$APP/Contents/Resources"
# Approved OpenAI Blossom marks for "Continue with ChatGPT", copied unmodified (SPEC-r2 §2).
cp Resources/Brand/OAI_OpenAI-Blossom_Black.svg Resources/Brand/OAI_OpenAI-Blossom_White.svg "$APP/Contents/Resources/"

# presets.json: the engine reads Contents/Resources/presets.json by its own realpath and checks it against the
# hash it embeds (presets.rs). Copied unmodified; verify-bundle.sh and tools/check-release.sh compare SHA-256.
cp "$ROOT/../../engine-rust/presets/presets.json" "$APP/Contents/Resources/presets.json"

# The only codesign call in this script (verify-bundle.sh --lint enforces it). Refuses --deep:
# it would replace the engine's entitlements with the app's.
sign_inner() { for a in "$@"; do [[ "$a" != --deep ]] || exit 70; done; codesign --force --options runtime --timestamp=none -s "$SIGN_ID" "$@"; }

# Inside-out: engine first, then the app.
sign_inner --entitlements packaging/rf-engine.entitlements "$APP/Contents/Helpers/rf-engine"
sign_inner --entitlements packaging/RFCode.entitlements "$APP"

BUNDLE_ID="$BUNDLE_ID" scripts/verify-bundle.sh "$APP"
echo "built: $APP"
