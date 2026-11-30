#!/bin/bash
# Builds build/"RF Code.app" for development: app + engine in Contents/Helpers, compiled String
# Catalog, development signature inside-out (engine, then app; never --deep), then
# scripts/verify-bundle.sh. Release signing, timestamp, notarization and DMG are BUILD's (B1).
#
#   scripts/package-app.sh [--engine <rf-engine>] [--allow-stub] [--agent <rf-agent-sidecar> <claude>]
#     --engine      engine binary to bundle (default: ../../engine/dist/rf-engine, `bun run build`)
#     --allow-stub  no engine yet: bundle TestSupport/rf-stub-engine instead (layout checks only)
#     --agent       Claude Agent helpers (ADR 0002 §8): our sidecar (signed here) and the SDK's
#                   `claude` (copied as is, keeps Anthropic's signature; never re-signed or changed)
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
SIDECAR=""; CLAUDE=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --engine) ENGINE="$2"; shift 2 ;;
        --allow-stub) STUB=1; shift ;;
        --agent) SIDECAR="$2"; CLAUDE="$3"; shift 3 ;;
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

for f in ${SIDECAR:+"$SIDECAR" "$CLAUDE"}; do
    [[ -f "$f" && ! -L "$f" ]] || { echo "agent helper not found: $f" >&2; exit 66; }
done

APP="$OUT/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp "$BIN_DIR/$EXECUTABLE" "$APP/Contents/MacOS/$EXECUTABLE"
cp "$ENGINE" "$APP/Contents/Helpers/rf-engine"
chmod 0755 "$APP/Contents/Helpers/rf-engine"
if [[ -n "$SIDECAR" ]]; then
    cp "$SIDECAR" "$APP/Contents/Helpers/rf-agent-sidecar"
    cp -p "$CLAUDE" "$APP/Contents/Helpers/claude"   # bytes and signature untouched
    chmod 0755 "$APP/Contents/Helpers/rf-agent-sidecar" "$APP/Contents/Helpers/claude"
fi

sed -e "s|__APP_NAME__|$APP_NAME|g" -e "s|__BUNDLE_ID__|$BUNDLE_ID|g" \
    -e "s|__VERSION__|$VERSION|g" -e "s|__BUILD__|$BUILD_NUMBER|g" \
    -e "s|__EXECUTABLE__|$EXECUTABLE|g" packaging/Info.json > "$APP/Contents/Info.plist"
plutil -convert xml1 "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# String Catalog -> <lang>.lproj in the main bundle (no SwiftPM resource bundle: its accessor falls
# back to the .build path and a bundle at the .app root breaks signing). Keys only for now.
xcrun xcstringstool compile Resources/Localizable.xcstrings --output-directory "$APP/Contents/Resources"

# presets.json + SHA-256 check: added when the engine ships presets (method to be fixed with FORGE).

# The only codesign call in this script (verify-bundle.sh --lint enforces it). Refuses --deep:
# it would replace the engine's entitlements with the app's.
sign_inner() { for a in "$@"; do [[ "$a" != --deep ]] || exit 70; done; codesign --force --options runtime --timestamp=none -s "$SIGN_ID" "$@"; }

# Inside-out: engine (and sidecar) first, then the app. `claude` is skipped: the app seal records its
# Anthropic signature, so a swapped or changed `claude` fails verify-bundle's checks.
sign_inner --entitlements packaging/rf-engine.entitlements "$APP/Contents/Helpers/rf-engine"
[[ -z "$SIDECAR" ]] || sign_inner --entitlements packaging/rf-agent-sidecar.entitlements "$APP/Contents/Helpers/rf-agent-sidecar"
sign_inner --entitlements packaging/RFCode.entitlements "$APP"

BUNDLE_ID="$BUNDLE_ID" scripts/verify-bundle.sh "$APP"
echo "built: $APP"
