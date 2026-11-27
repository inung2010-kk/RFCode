#!/bin/bash
# Builds "RF Code.app" for local development (S1a): Info.plist, compiled String Catalog, ad-hoc
# signature. The bundled engine, entitlements and packaging checks come in S1b; release
# signing, notarization and DMG are BUILD's (B1).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="${APP_NAME:-RF Code}"
BUNDLE_ID="${BUNDLE_ID:-roadfinancial.co.kr.rfcode}"
VERSION="${VERSION:-0.0.1}"
BUILD_NUMBER="${BUILD_NUMBER:-1}"
CONFIG="${CONFIG:-release}"
OUT="${OUT:-$ROOT/build}"
EXECUTABLE="RFCode"

cd "$ROOT"
swift build -c "$CONFIG" --product "$EXECUTABLE"
BIN="$(swift build -c "$CONFIG" --show-bin-path)/$EXECUTABLE"

APP="$OUT/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/$EXECUTABLE"

sed -e "s|__APP_NAME__|$APP_NAME|g" -e "s|__BUNDLE_ID__|$BUNDLE_ID|g" \
    -e "s|__VERSION__|$VERSION|g" -e "s|__BUILD__|$BUILD_NUMBER|g" \
    -e "s|__EXECUTABLE__|$EXECUTABLE|g" packaging/Info.plist > "$APP/Contents/Info.plist"
plutil -lint -s "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# String Catalog -> <lang>.lproj/Localizable.strings in the main bundle (no SwiftPM resource
# bundle: its accessor falls back to the .build path and a bundle at the .app root breaks signing).
xcrun xcstringstool compile Resources/Localizable.xcstrings --output-directory "$APP/Contents/Resources"
for f in "$APP"/Contents/Resources/*.lproj/*.strings; do plutil -lint -s "$f"; done

codesign --force --sign - --timestamp=none "$APP"

# Checks
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")" == "$BUNDLE_ID" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$APP/Contents/Info.plist")" == "14.0" ]]
[[ -x "$APP/Contents/MacOS/$EXECUTABLE" ]]
[[ -f "$APP/Contents/Resources/en.lproj/Localizable.strings" ]]
! grep -q '__[A-Z_]*__' "$APP/Contents/Info.plist"
codesign --verify --strict "$APP"
echo "built: $APP"
