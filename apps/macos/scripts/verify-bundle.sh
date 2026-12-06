#!/bin/bash
# Checks a built RF Code.app (S1b). Used by package-app.sh and Tests/PackagingTests.
#   scripts/verify-bundle.sh <app>         bundle layout, signatures, entitlements
#   scripts/verify-bundle.sh --lint <sh>   a packaging script never signs with --deep
set -euo pipefail

fail() { echo "verify-bundle: $*" >&2; exit 1; }
FORBIDDEN=(com.apple.security.cs.allow-dyld-environment-variables
           com.apple.security.get-task-allow
           com.apple.security.cs.disable-library-validation)

ENGINE_ENTITLEMENTS="com.apple.security.cs.allow-jit"  # exact list; change with rf-engine.entitlements + GUARD
APP_ENTITLEMENTS=""

lint() {
    # Join `\` continuations, drop comments; then codesign may appear only in the one-line sign_inner
    # definition, and --deep nowhere. (Backstop: the entitlement allow-list below catches a deep re-sign.)
    local src calls
    src="$(sed -e ':a' -e '/\\$/N; s/\\\n//; ta' "$1" | sed -E 's/(^|[[:space:]])#.*//')"
    calls="$(grep -E '(^|[^[:alnum:]_-])codesign([^[:alnum:]_-]|$)' <<<"$src" || true)"
    [[ -z "$calls" || "$calls" == "sign_inner() {"*"codesign --force"* && "$(wc -l <<<"$calls")" -eq 1 ]] \
        || fail "$1: codesign outside sign_inner: $calls"
    ! grep -q -e '--deep' <<<"$(grep -v '\[\[ "$a" != --deep \]\]' <<<"$src")" || fail "$1 uses --deep"
}

# Entitlement keys of signed code, sorted, space-separated ("" if none).
keys() {
    codesign -d --entitlements - --xml "$1" 2>/dev/null | /usr/bin/python3 -c \
        'import plistlib,sys;d=sys.stdin.buffer.read();print(" ".join(sorted(plistlib.loads(d))) if d.strip() else "")'
}

if [[ "${1:-}" == "--lint" ]]; then lint "$2"; exit 0; fi

APP="${1:?usage: verify-bundle.sh <app>}"
BUNDLE_ID="${BUNDLE_ID:-roadfinancial.co.kr.rfcode}"
ARCH="${ARCH:-$(uname -m)}"
PLIST="$APP/Contents/Info.plist"
ENGINE="$APP/Contents/Helpers/rf-engine"

[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PLIST")" == "$BUNDLE_ID" ]] || fail "bundle ID"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$PLIST")" == "27.0" ]] || fail "minimum macOS"
! grep -q '__[A-Z_]*__' "$PLIST" || fail "unreplaced placeholder in Info.plist"
EXE="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$PLIST")"
[[ -f "$EXE" && -x "$EXE" ]] || fail "app executable"

# Engine: a regular, executable file inside Contents/Helpers (not a link out of the bundle).
[[ -f "$ENGINE" && ! -L "$ENGINE" ]] || fail "engine missing or a symlink: $ENGINE"
[[ -x "$ENGINE" ]] || fail "engine not executable"
[[ -z "$(find "$APP" -type l)" ]] || fail "symlink in bundle: $(find "$APP" -type l | head -1)"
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
[[ "$(keys "$ENGINE")" == "$ENGINE_ENTITLEMENTS" ]] || fail "engine entitlements: $(keys "$ENGINE")"
[[ "$(keys "$APP")" == "$APP_ENTITLEMENTS" ]] || fail "app entitlements: $(keys "$APP")"

# Nothing extra: Helpers = rf-engine, MacOS = the executable, no symlinks anywhere.
[[ "$(ls -A "$APP/Contents/Helpers")" == "rf-engine" ]] || fail "unexpected file in Helpers: $(ls -A "$APP/Contents/Helpers" | tr '\n' ' ')"
[[ "$(ls -A "$APP/Contents/MacOS")" == "$(basename "$EXE")" ]] || fail "unexpected file in MacOS: $(ls -A "$APP/Contents/MacOS" | tr '\n' ' ')"
# presets.json is byte-identical to the source; the executable name rf-code never appears in the bundle (#76 LOW-2).
SRC_PRESETS="$(dirname "$0")/../../../engine-rust/presets/presets.json"
[[ -f "$APP/Contents/Resources/presets.json" && ! -L "$APP/Contents/Resources/presets.json" ]] || fail "presets.json missing from Resources"
[[ "$(shasum -a 256 < "$APP/Contents/Resources/presets.json")" == "$(shasum -a 256 < "$SRC_PRESETS")" ]] || fail "presets.json differs from engine-rust/presets/presets.json"
[[ -z "$(find "$APP" -iname 'rf-code*')" ]] || fail "rf-code inside the bundle: $(find "$APP" -iname 'rf-code*' | head -1)"
codesign --verify --strict --deep "$APP" 2>&1 || fail "nested signatures"
lint "$(dirname "$0")/package-app.sh"
echo "verify-bundle: ok"
