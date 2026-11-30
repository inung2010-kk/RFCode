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
# Claude Agent helpers (ADR 0002 §8.2). Both or neither. The sidecar is ours; `claude` keeps Anthropic's
# signature untouched (never re-signed), so its entitlements and Team ID are pinned here, exactly.
SIDECAR_ENTITLEMENTS="com.apple.security.cs.allow-jit"
CLAUDE_ENTITLEMENTS="com.apple.security.automation.apple-events com.apple.security.cs.allow-jit \
com.apple.security.cs.allow-unsigned-executable-memory com.apple.security.cs.disable-library-validation \
com.apple.security.device.audio-input"
CLAUDE_TEAM="Q6L2SF6YDW"
CLAUDE_IDENTIFIER="com.anthropic.claude-code"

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
SIDECAR="$APP/Contents/Helpers/rf-agent-sidecar"
CLAUDE="$APP/Contents/Helpers/claude"

[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PLIST")" == "$BUNDLE_ID" ]] || fail "bundle ID"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$PLIST")" == "14.0" ]] || fail "minimum macOS"
! grep -q '__[A-Z_]*__' "$PLIST" || fail "unreplaced placeholder in Info.plist"
EXE="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$PLIST")"
[[ -f "$EXE" && -x "$EXE" ]] || fail "app executable"

# Engine: a regular, executable file inside Contents/Helpers (not a link out of the bundle).
[[ -f "$ENGINE" && ! -L "$ENGINE" ]] || fail "engine missing or a symlink: $ENGINE"
[[ -x "$ENGINE" ]] || fail "engine not executable"
[[ -z "$(find "$APP" -type l)" ]] || fail "symlink in bundle: $(find "$APP" -type l | head -1)"
[[ " $(lipo -archs "$ENGINE") " == *" $ARCH "* ]] || fail "engine lacks $ARCH: $(lipo -archs "$ENGINE")"

# Helpers: a regular, executable file of this arch, writable by its owner only.
helper() {
    [[ -f "$1" && ! -L "$1" ]] || fail "helper missing or a symlink: $1"
    [[ -x "$1" ]] || fail "helper not executable: $1"
    [[ -z "$(find "$1" -perm +022)" ]] || fail "helper writable by group or others: $1"
    [[ " $(lipo -archs "$1") " == *" $ARCH "* ]] || fail "helper lacks $ARCH: $1"
}
AGENT=0
if [[ -e "$SIDECAR" || -e "$CLAUDE" || -L "$SIDECAR" || -L "$CLAUDE" ]]; then
    AGENT=1; helper "$SIDECAR"; helper "$CLAUDE"
fi

CODE=("$ENGINE"); [[ $AGENT == 1 ]] && CODE+=("$SIDECAR")
for code in "${CODE[@]}" "$APP"; do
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
[[ $AGENT == 0 || "$(keys "$SIDECAR")" == "$SIDECAR_ENTITLEMENTS" ]] || fail "sidecar entitlements: $(keys "$SIDECAR")"
[[ "$(keys "$APP")" == "$APP_ENTITLEMENTS" ]] || fail "app entitlements: $(keys "$APP")"

# Nothing extra: Helpers = rf-engine (+ claude, rf-agent-sidecar), MacOS = the executable, no symlinks anywhere.
HELPERS="rf-engine"; [[ $AGENT == 1 ]] && HELPERS="claude rf-agent-sidecar rf-engine"
[[ "$(ls -A "$APP/Contents/Helpers" | LC_ALL=C sort | tr '\n' ' ')" == "$HELPERS " ]] || fail "unexpected file in Helpers: $(ls -A "$APP/Contents/Helpers" | tr '\n' ' ')"
[[ "$(ls -A "$APP/Contents/MacOS")" == "$(basename "$EXE")" ]] || fail "unexpected file in MacOS: $(ls -A "$APP/Contents/MacOS" | tr '\n' ' ')"
# claude: Anthropic's signature, kept as shipped (checked last so the fixture tests reach the rest).
if [[ $AGENT == 1 ]]; then
    codesign --verify --strict "$CLAUDE" 2>&1 || fail "signature: $CLAUDE"
    info="$(codesign -dv "$CLAUDE" 2>&1)"
    grep -q '^CodeDirectory.*flags=.*runtime' <<<"$info" || fail "no hardened runtime: $CLAUDE"
    [[ "$(keys "$CLAUDE")" == "$CLAUDE_ENTITLEMENTS" ]] || fail "claude entitlements: $(keys "$CLAUDE")"
    grep -qx "Identifier=$CLAUDE_IDENTIFIER" <<<"$info" || fail "claude identifier: $(grep '^Identifier=' <<<"$info")"
    grep -qx "TeamIdentifier=$CLAUDE_TEAM" <<<"$info" || fail "claude team: $(grep '^TeamIdentifier=' <<<"$info")"
fi
codesign --verify --strict --deep "$APP" 2>&1 || fail "nested signatures"
lint "$(dirname "$0")/package-app.sh"
echo "verify-bundle: ok"
