#!/bin/bash
# Checks a built RF Code.app (S1b). Used by package-app.sh and Tests/PackagingTests.
#   scripts/verify-bundle.sh <app>         bundle layout, signatures, entitlements
#   scripts/verify-bundle.sh --lint <sh>   a packaging script never signs with --deep
set -euo pipefail

fail() { echo "verify-bundle: $*" >&2; exit 1; }
FORBIDDEN=(com.apple.security.cs.allow-dyld-environment-variables
           com.apple.security.get-task-allow
           com.apple.security.cs.disable-library-validation)

lint() {
    # Only `codesign --verify --deep` may use --deep.
    if grep -nE '^[^#]*codesign' "$1" | grep -e '--deep' | grep -v -e '--verify'; then
        fail "$1 signs with --deep"
    fi
}

if [[ "${1:-}" == "--lint" ]]; then lint "$2"; exit 0; fi

APP="${1:?usage: verify-bundle.sh <app>}"
BUNDLE_ID="${BUNDLE_ID:-roadfinancial.co.kr.rfcode}"
ARCH="${ARCH:-$(uname -m)}"
PLIST="$APP/Contents/Info.plist"
ENGINE="$APP/Contents/Helpers/rf-engine"

[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PLIST")" == "$BUNDLE_ID" ]] || fail "bundle ID"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$PLIST")" == "14.0" ]] || fail "minimum macOS"
! grep -q '__[A-Z_]*__' "$PLIST" || fail "unreplaced placeholder in Info.plist"
EXE="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$PLIST")"
[[ -f "$EXE" && -x "$EXE" ]] || fail "app executable"

# Engine: a regular, executable file inside Contents/Helpers (not a link out of the bundle).
[[ -f "$ENGINE" && ! -L "$ENGINE" ]] || fail "engine missing or a symlink: $ENGINE"
[[ -x "$ENGINE" ]] || fail "engine not executable"
[[ " $(lipo -archs "$ENGINE") " == *" $ARCH "* ]] || fail "engine lacks $ARCH: $(lipo -archs "$ENGINE")"

for code in "$ENGINE" "$APP"; do
    codesign --verify --strict "$code" 2>&1 || fail "signature: $code"
    # Capture first: `codesign | grep -q` under pipefail fails when grep exits early (SIGPIPE).
    info="$(codesign -dv "$code" 2>&1)"
    grep -q '^CodeDirectory.*flags=.*runtime' <<<"$info" || fail "no hardened runtime: $code"
    ents="$(codesign -d --entitlements - --xml "$code" 2>/dev/null || true)"
    for key in "${FORBIDDEN[@]}"; do
        [[ "$ents" != *"$key"* ]] || fail "forbidden entitlement $key: $code"
    done
done
codesign --verify --strict --deep "$APP" 2>&1 || fail "nested signatures"
lint "$(dirname "$0")/package-app.sh"
echo "verify-bundle: ok"
