#!/bin/bash
# G5 real-app attach smoke (GUARD BUG-G51-1 M-1). Launches an unsigned debug bundle and reads its
# window through accessibility until the no-folder screen appears. This runs the whole real path:
# WebKit + isolation iframe (AES-GCM) + Tauri custom protocol parse/decrypt + rf_ui_attach + snapshot.
#
# Usage: tools/g5-attach-smoke.sh <RFCode.app> [timeout-seconds]
#   The bundle must be Contents/MacOS/rf-code-tauri + Contents/Helpers/rf-engine, and its
#   CFBundleIdentifier must be a test id: "<shipping id>.test.<suffix>" (lowercase letters, digits,
#   "-" and "."). The shipping id and any id without the ".test." marker are refused (exit 64).
#
# Isolation (GUARD g51-2 M-1, m2 L-1):
#   - The app runs with HOME and CFFIXED_USER_HOME set to an empty temp folder. HOME moves the
#     Tauri app data folder; CFFIXED_USER_HOME moves the CoreFoundation home, which is where WebKit
#     puts its WebKit/<id> and Caches/<id> folders (with HOME alone they land in the real ~/Library).
#   - As a check, the paths under the real ~/Library that carry this test id (and only those) are
#     listed before and after the run. Any of them written by the run is a FAIL. On exit they are
#     deleted by exact path (no globs), and one still there afterwards is a FAIL.
#   - Only the app this script started is signalled, and only rf-engine helpers that were its own
#     children; each is checked by start time and path first, so a reused pid is never signalled.
#     After the app stops (TERM, then KILL), a helper left behind is stopped the same way, and a
#     helper of this bundle still running at the end is a FAIL (GUARD m2 L-3).
#   - The run is wrapped by tools/clipboard-guard.sh: the text clipboard is saved and restored.
#
# Exit: 0 PASS, 1 FAIL (error screen, no UI, early exit, or an isolation check failed), 2 BLOCKED
#   (no accessibility trust or no window server), 64 usage or refused bundle. Nothing here runs
#   codex or codesign or uses the network. It reads no file under HOME; it only checks whether the
#   test-id paths above exist and deletes them. That Library is the account home's, from the user
#   record (dscl), not the caller's $HOME (GUARD g51-3 L-1). Needs a logged-in, unlocked GUI session and
#   Accessibility permission for the caller.
set -u

APP=${1:-}
LIMIT=${2:-20}
if [ -z "$APP" ] || [ ! -x "$APP/Contents/MacOS/rf-code-tauri" ] || [ ! -f "$APP/Contents/Helpers/rf-engine" ]; then
    echo "usage: $0 <RFCode.app> [timeout-seconds]" >&2
    exit 64
fi
case "$LIMIT" in '' | *[!0-9]*) echo "timeout must be whole seconds" >&2; exit 64 ;; esac

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
# GUARD g51-2 L-2: run once more under the clipboard guard (saves and restores the text clipboard).
if [ "${RF_SMOKE_CLIPBOARD_GUARDED:-}" != 1 ]; then
    RF_SMOKE_CLIPBOARD_GUARDED=1 exec "$ROOT/tools/clipboard-guard.sh" -- "$ROOT/tools/g5-attach-smoke.sh" "$@"
fi

APP=$(cd "$APP" && pwd -P)
APP_EXE="$APP/Contents/MacOS/rf-code-tauri"
ENGINE_EXE="$APP/Contents/Helpers/rf-engine"

# Test bundle only (GUARD g51-2 M-1 1, m2 L-1).
SHIP_ID=$(plutil -extract identifier raw -o - "$ROOT/apps/desktop/ui/src-tauri/tauri.conf.json" 2>/dev/null)
ID=$(plutil -extract CFBundleIdentifier raw -o - "$APP/Contents/Info.plist" 2>/dev/null)
if [ -z "$SHIP_ID" ] || [ -z "$ID" ]; then
    echo "REFUSED: cannot read the shipping id or the bundle id" >&2
    exit 64
fi
if [ "$ID" = "$SHIP_ID" ]; then
    echo "REFUSED: $ID is the shipping id; use a test bundle ($SHIP_ID.test.<suffix>)" >&2
    exit 64
fi
SUFFIX=${ID#"$SHIP_ID.test."}
if [ "$SUFFIX" = "$ID" ] || ! [[ "$SUFFIX" =~ ^[a-z0-9][a-z0-9-]*(\.[a-z0-9][a-z0-9-]*)*$ ]] || [ ${#ID} -gt 200 ]; then
    echo "REFUSED: $ID has no test marker; use $SHIP_ID.test.<suffix>" >&2
    exit 64
fi

STRINGS=${RF_SMOKE_STRINGS:-"$ROOT/apps/desktop/ui/src/strings.ts"}
# Screen texts, kept in sync with the UI strings (the smoke refuses to run when they drift).
READY_1="Open a folder to start."
READY_2="Conversations are kept on this Mac only."
ERROR_TEXT="RF Code did not receive a response. The action may still be in progress."
# The refused-attach text (BUG-G51-1 m3) is read by key, so a PIXEL wording change needs no edit here.
# GUARD m3 L-2: one line, a whole JSON-style string; a text with an escape (\" or \n) is refused
# instead of being cut short, and the result must appear verbatim in strings.ts.
if [ "$(grep -c -- '^  attachRejected: ' "$STRINGS")" != 1 ]; then
    echo "FAIL: attachRejected is not in strings.ts exactly once" >&2
    exit 1
fi
REJECT_TEXT=$(sed -nE 's/^  attachRejected: "(([^"\\]|\\.)*)",.*/\1/p' "$STRINGS")
case "$REJECT_TEXT" in
    '') echo "FAIL: attachRejected is not a one-line string in strings.ts" >&2; exit 1 ;;
    *\\*) echo "FAIL: attachRejected has an escaped character; the smoke reads plain text only" >&2; exit 1 ;;
esac
for text in "$READY_1" "$READY_2" "$ERROR_TEXT" "$REJECT_TEXT"; do
    if ! grep -qF -- "\"$text\"" "$STRINGS"; then
        echo "FAIL: smoke text is not in strings.ts: $text" >&2
        exit 1
    fi
done

# GUARD g51-3 L-1: "the real ~/Library" is the Library of this account's home folder as the user
# record (Directory Services) has it, never the caller's $HOME: a caller with HOME set to a temp
# folder would otherwise check the wrong folder and hide writes to the real one.
ACCOUNT_HOME=$(dscl . -read "/Users/$(id -un)" NFSHomeDirectory 2>/dev/null \
    | awk 'NR == 1 { sub(/^NFSHomeDirectory:[ ]?/, ""); if ($0 != "") print; next } { sub(/^ /, ""); print }')
case "$ACCOUNT_HOME" in
    /?*) ;;
    *) echo "REFUSED: cannot read this account's home folder from the user record" >&2; exit 64 ;;
esac
if [ "$(printf '%s\n' "$ACCOUNT_HOME" | wc -l | tr -d ' ')" != 1 ] || [ ! -d "$ACCOUNT_HOME/Library" ]; then
    echo "REFUSED: the account home folder from the user record has no Library folder" >&2
    exit 64
fi
REAL_LIBRARY="$ACCOUNT_HOME/Library"
echo "real ~/Library: $REAL_LIBRARY (from the user record)"
if [ "${HOME:-}" != "$ACCOUNT_HOME" ]; then
    echo "note: the caller's HOME is not the account home folder; it is not used for these checks"
fi
# The real ~/Library paths of this test id only. Exact names: no glob ever reaches rm.
TEST_PATHS=(
    "WebKit/$ID"
    "Caches/$ID"
    "HTTPStorages/$ID"
    "HTTPStorages/$ID.binarycookies"
    "Saved Application State/$ID.savedState"
    "Preferences/$ID.plist"
    "Application Support/$ID"
)
present_paths() {
    local p
    for p in "${TEST_PATHS[@]}"; do
        if [ -e "$REAL_LIBRARY/$p" ] || [ -L "$REAL_LIBRARY/$p" ]; then echo "$p"; fi
    done
}
delete_paths() {
    local p
    for p in "${TEST_PATHS[@]}"; do
        if [ -e "$REAL_LIBRARY/$p" ] || [ -L "$REAL_LIBRARY/$p" ]; then
            rm -rf -- "${REAL_LIBRARY:?}/$p" && echo "cleanup: deleted ~/Library/$p"
        fi
    done
}

# Process identity: pid + start time + executable path, read just before any signal.
proc_start() { ps -o lstart= -p "$1" 2>/dev/null; }
same_proc() { # pid start exe
    [ -n "$2" ] && [ "$(proc_start "$1")" = "$2" ] && [ "$(ps -o comm= -p "$1" 2>/dev/null)" = "$3" ]
}
ENGINES=()   # "pid|start" of rf-engine helpers seen as direct children of APP_PID
note_engines() {
    local child start entry known
    [ -n "$APP_PID" ] && same_proc "$APP_PID" "$APP_START" "$APP_EXE" || return 0
    for child in $(pgrep -P "$APP_PID" 2>/dev/null); do
        [ "$(ps -o comm= -p "$child" 2>/dev/null)" = "$ENGINE_EXE" ] || continue
        start=$(proc_start "$child")
        [ -n "$start" ] || continue
        known=0
        for entry in "${ENGINES[@]+"${ENGINES[@]}"}"; do [ "$entry" = "$child|$start" ] && known=1; done
        [ $known = 1 ] || ENGINES+=("$child|$start")
    done
}
stop_proc() { # pid start exe label
    local i
    same_proc "$1" "$2" "$3" || return 0
    kill -TERM "$1" 2>/dev/null
    for i in 1 2 3 4 5 6 7 8 9 10; do same_proc "$1" "$2" "$3" || return 0; sleep 0.2; done
    echo "cleanup: $4 $1 did not stop on TERM; sending KILL"
    kill -KILL "$1" 2>/dev/null
    for i in 1 2 3 4 5 6 7 8 9 10; do same_proc "$1" "$2" "$3" || return 0; sleep 0.2; done
}

WORK=$(mktemp -d "${TMPDIR:-/tmp}/g5-attach-smoke.XXXXXX")
APP_PID=""
APP_START=""
cleanup() {
    local status=$? entry pid start left written
    if [ -n "$APP_PID" ]; then
        note_engines
        stop_proc "$APP_PID" "$APP_START" "$APP_EXE" "app"
        for entry in "${ENGINES[@]+"${ENGINES[@]}"}"; do
            pid=${entry%%|*}
            start=${entry#*|}
            if same_proc "$pid" "$start" "$ENGINE_EXE"; then
                echo "cleanup: rf-engine $pid outlived the app; stopping it"
                stop_proc "$pid" "$start" "$ENGINE_EXE" "rf-engine"
            fi
        done
        echo "cleanup: rf-engine children seen: ${#ENGINES[@]}"
        left=$(ps -axo comm= | grep -cxF -- "$ENGINE_EXE")
        echo "cleanup: rf-engine processes of this bundle left: $left"
        if [ "$left" != 0 ]; then
            echo "FAIL: an rf-engine helper of this bundle is still running" >&2
            status=1
        fi
        written=$(present_paths)
        if [ -n "$written" ]; then
            echo "FAIL: the run wrote under the real ~/Library for $ID:" >&2
            echo "$written" | sed 's/^/  ~\/Library\//' >&2
            status=1
        else
            echo "cleanup: real ~/Library paths written for $ID: none"
        fi
        if [ -d "$WORK/home/Library" ]; then
            echo "cleanup: temp home Library (where the app wrote instead):"
            (cd "$WORK/home/Library" && find . -mindepth 1 -maxdepth 2 | LC_ALL=C sort | sed 's/^\.\//  /')
        fi
    fi
    delete_paths
    left=$(present_paths)
    if [ -n "$left" ]; then
        echo "FAIL: test-id paths still in the real ~/Library after cleanup:" >&2
        echo "$left" | sed 's/^/  ~\/Library\//' >&2
        status=1
    else
        echo "cleanup: test-id paths left in the real ~/Library: 0"
    fi
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT

before=$(present_paths)
if [ -n "$before" ]; then
    echo "note: test-id paths from an earlier run (deleted before this run):"
    echo "$before" | sed 's/^/  ~\/Library\//'
    delete_paths
else
    echo "before: real ~/Library paths for $ID: none"
fi

if ! xcrun swiftc -O -o "$WORK/ax" "$ROOT/tools/g5-attach-smoke-ax.swift" 2>"$WORK/swiftc.log"; then
    echo "BLOCKED: cannot build the accessibility helper (Xcode command line tools)" >&2
    cat "$WORK/swiftc.log" >&2
    exit 2
fi

mkdir "$WORK/home"
HOME="$WORK/home" CFFIXED_USER_HOME="$WORK/home" "$APP_EXE" >"$WORK/app.log" 2>&1 &
APP_PID=$!
APP_START=$(proc_start "$APP_PID")
disown "$APP_PID" 2>/dev/null
echo "launched pid $APP_PID ($ID): $APP"

started=$(date +%s)
last=""
while :; do
    note_engines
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
