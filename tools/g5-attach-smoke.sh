#!/bin/bash
# G5 real-app attach smoke (GUARD BUG-G51-1 M-1). Launches an unsigned debug bundle and reads its
# window through accessibility until the no-folder screen appears. This runs the whole real path:
# WebKit + isolation iframe (AES-GCM) + Tauri custom protocol parse/decrypt + rf_ui_attach + snapshot.
#
# Usage: tools/g5-attach-smoke.sh <RFCode.app> [timeout-seconds]
#   The bundle must be Contents/MacOS/rf-code-tauri + Contents/Helpers/rf-engine with a test
#   identifier. The app runs with HOME set to an empty temp folder, so its Application Support data
#   starts empty (the no-folder screen) and never touches the real one (GUARD m2 L-1). WebKit may
#   still keep its own cache under the real ~/Library for that test identifier.
# Exit: 0 PASS, 1 FAIL (error screen, no UI, or early exit), 2 BLOCKED (no accessibility trust or
#   no window server), 64 usage. Nothing here runs codex or codesign, reads HOME files, or uses the
#   network. Needs a logged-in, unlocked GUI session and Accessibility permission for the caller.
set -u

APP=${1:-}
LIMIT=${2:-20}
if [ -z "$APP" ] || [ ! -x "$APP/Contents/MacOS/rf-code-tauri" ] || [ ! -f "$APP/Contents/Helpers/rf-engine" ]; then
    echo "usage: $0 <RFCode.app> [timeout-seconds]" >&2
    exit 64
fi
case "$LIMIT" in '' | *[!0-9]*) echo "timeout must be whole seconds" >&2; exit 64 ;; esac

ROOT=$(cd "$(dirname "$0")/.." && pwd)
STRINGS="$ROOT/apps/desktop/ui/src/strings.ts"
# Screen texts, kept in sync with the UI strings (the smoke refuses to run when they drift).
READY_1="Open a folder to start."
READY_2="Conversations are kept on this Mac only."
ERROR_TEXT="RF Code did not receive a response. The action may still be in progress."
# The refused-attach text (BUG-G51-1 m3) is read by key, so a PIXEL wording change needs no edit here.
REJECT_TEXT=$(sed -n 's/^  attachRejected: "\([^"]*\)",.*/\1/p' "$STRINGS")
if [ -z "$REJECT_TEXT" ]; then
    echo "FAIL: attachRejected is not in strings.ts" >&2
    exit 1
fi
for text in "$READY_1" "$READY_2" "$ERROR_TEXT"; do
    if ! grep -qF -- "\"$text\"" "$STRINGS"; then
        echo "FAIL: smoke text is not in strings.ts: $text" >&2
        exit 1
    fi
done

WORK=$(mktemp -d "${TMPDIR:-/tmp}/g5-attach-smoke.XXXXXX")
APP_PID=""
cleanup() {
    if [ -n "$APP_PID" ] && kill -0 "$APP_PID" 2>/dev/null; then
        kill -TERM "$APP_PID" 2>/dev/null
        for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$APP_PID" 2>/dev/null || break; sleep 0.2; done
        kill -KILL "$APP_PID" 2>/dev/null
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

if ! xcrun swiftc -O -o "$WORK/ax" "$ROOT/tools/g5-attach-smoke-ax.swift" 2>"$WORK/swiftc.log"; then
    echo "BLOCKED: cannot build the accessibility helper (Xcode command line tools)" >&2
    cat "$WORK/swiftc.log" >&2
    exit 2
fi

mkdir "$WORK/home"
HOME="$WORK/home" "$APP/Contents/MacOS/rf-code-tauri" >"$WORK/app.log" 2>&1 &
APP_PID=$!
disown "$APP_PID" 2>/dev/null
echo "launched pid $APP_PID: $APP"

started=$(date +%s)
last=""
while :; do
    if ! kill -0 "$APP_PID" 2>/dev/null; then
        echo "FAIL: the app exited before the first screen" >&2
        tail -20 "$WORK/app.log" >&2
        exit 1
    fi
    "$WORK/ax" "$APP_PID" >"$WORK/screen.txt" 2>/dev/null
    rc=$?
    if [ $rc -eq 2 ]; then
        echo "BLOCKED: this process has no Accessibility permission" >&2
        exit 2
    fi
    if grep -qxF -- "$REJECT_TEXT" "$WORK/screen.txt"; then
        echo "FAIL: initial attach was refused; the window shows: $REJECT_TEXT" >&2
        exit 1
    fi
    if grep -qxF -- "$ERROR_TEXT" "$WORK/screen.txt"; then
        echo "FAIL: initial attach failed; the window shows: $ERROR_TEXT" >&2
        exit 1
    fi
    if grep -qxF -- "$READY_1" "$WORK/screen.txt" && grep -qxF -- "$READY_2" "$WORK/screen.txt"; then
        echo "PASS: no-folder screen after $(( $(date +%s) - started ))s"
        exit 0
    fi
    last=$(tr '\n' '|' <"$WORK/screen.txt")
    if [ $(( $(date +%s) - started )) -ge "$LIMIT" ]; then
        echo "FAIL: no-folder screen did not appear within ${LIMIT}s; last window text: ${last:-<none>}" >&2
        exit 1
    fi
    sleep 0.5
done
