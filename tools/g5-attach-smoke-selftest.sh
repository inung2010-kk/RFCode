#!/bin/bash
# Self-test of tools/g5-attach-smoke.sh's guards with synthetic bundles only (GUARD g51-2 M-1/L-2,
# m2 L-1/L-3, m3 L-2). No real RF Code app runs. The fake app ignores TERM (so the smoke must KILL
# it), starts a fake rf-engine child that outlives it, and overwrites the text clipboard; the smoke
# must then stop that child, leave no helper running, and put the clipboard text back.
#
# Usage: tools/g5-attach-smoke-selftest.sh      Exit: 0 all checks pass, 1 a check failed.
# Runs under tools/clipboard-guard.sh itself, so the user's own clipboard text is kept too.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
if [ "${RF_SELFTEST_CLIPBOARD_GUARDED:-}" != 1 ]; then
    RF_SELFTEST_CLIPBOARD_GUARDED=1 exec "$ROOT/tools/clipboard-guard.sh" -- "$ROOT/tools/g5-attach-smoke-selftest.sh"
fi
SMOKE="$ROOT/tools/g5-attach-smoke.sh"
SHIP_ID=$(plutil -extract identifier raw -o - "$ROOT/apps/desktop/ui/src-tauri/tauri.conf.json")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/g5-smoke-selftest.XXXXXX")
WORK=$(cd "$WORK" && pwd -P)
trap 'rm -rf "$WORK"' EXIT
failures=0
check() { # name expected-status actual-status output-file [required-text...]
    local name=$1 want=$2 got=$3 out=$4 text ok=1
    shift 4
    [ "$got" = "$want" ] || ok=0
    for text in "$@"; do grep -qF -- "$text" "$out" || ok=0; done
    if [ $ok = 1 ]; then echo "ok   $name (exit $got)"; else
        echo "FAIL $name (exit $got, want $want)"; sed 's/^/     | /' "$out"; failures=$((failures + 1)); fi
}

cat >"$WORK/app.c" <<'C'
#include <signal.h>
#include <spawn.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
extern char **environ;
int main(int argc, char **argv) {
    (void)argc;
    signal(SIGTERM, SIG_IGN);
    char engine[4096];
    strncpy(engine, argv[0], sizeof engine - 64);
    engine[sizeof engine - 64] = 0;
    char *cut = strstr(engine, "/MacOS/rf-code-tauri");
    if (!cut) return 3;
    strcpy(cut, "/Helpers/rf-engine");
    char *args[] = { engine, NULL };
    pid_t child;
    if (posix_spawn(&child, engine, NULL, NULL, args, environ) != 0) return 4;
    system("printf 'rf-selftest-overwritten' | /usr/bin/pbcopy");
    for (;;) pause();
}
C
cat >"$WORK/engine.c" <<'C'
#include <unistd.h>
int main(void) { for (;;) pause(); }
C
cc -o "$WORK/fake-app" "$WORK/app.c" && cc -o "$WORK/fake-engine" "$WORK/engine.c" || { echo "FAIL: cc"; exit 1; }

bundle() { # dir id
    mkdir -p "$1/Contents/MacOS" "$1/Contents/Helpers"
    cp "$WORK/fake-app" "$1/Contents/MacOS/rf-code-tauri"
    cp "$WORK/fake-engine" "$1/Contents/Helpers/rf-engine"
    plutil -create xml1 "$1/Contents/Info.plist"
    plutil -insert CFBundleIdentifier -string "$2" "$1/Contents/Info.plist"
}

# 1. The shipping id, an id without the test marker, and an unsafe id are refused before launch.
for id in "$SHIP_ID" "$SHIP_ID.swift3.g512" "$SHIP_ID.test.Bad*" "$SHIP_ID.test.a/../b" "$SHIP_ID.testing"; do
    bundle "$WORK/refuse.app" "$id"
    "$SMOKE" "$WORK/refuse.app" 2 >"$WORK/out" 2>&1
    check "refuses bundle id $id" 64 $? "$WORK/out" "REFUSED"
    rm -rf "$WORK/refuse.app"
done

# 2. GUARD m3 L-2: an attachRejected text with an escaped quote fails loudly instead of being cut.
TEST_ID="$SHIP_ID.test.selftest"
bundle "$WORK/Fake.app" "$TEST_ID"
sed 's/^  attachRejected: "\(.*\)",/  attachRejected: "Say \\"no\\", then quit.",/' "$ROOT/apps/desktop/ui/src/strings.ts" >"$WORK/strings.ts"
RF_SMOKE_STRINGS="$WORK/strings.ts" "$SMOKE" "$WORK/Fake.app" 2 >"$WORK/out" 2>&1
check "refuses an escaped attachRejected text" 1 $? "$WORK/out" "escaped character"

# 3. KILL path, orphaned helper, clipboard: the fake app shows no window, so the smoke times out (1).
marker="rf-selftest-marker-$$-$RANDOM"
printf '%s' "$marker" | pbcopy
"$SMOKE" "$WORK/Fake.app" 2 >"$WORK/out" 2>&1
status=$?
check "KILLs an app that ignores TERM" 1 "$status" "$WORK/out" \
    "cleanup: app " "did not stop on TERM; sending KILL" \
    "cleanup: rf-engine children seen: 1" "outlived the app; stopping it" \
    "cleanup: rf-engine processes of this bundle left: 0" \
    "cleanup: test-id paths left in the real ~/Library: 0" \
    "clipboard: restored (text matches the saved text)"
sed 's/^/     | /' "$WORK/out"
left=$(ps -axo comm= | grep -cxF -- "$WORK/Fake.app/Contents/Helpers/rf-engine")
[ "$left" = 0 ] && echo "ok   no fake rf-engine left (ps)" || { echo "FAIL fake rf-engine left: $left"; failures=$((failures + 1)); }
if [ "$(pbpaste -Prefer txt)" = "$marker" ]; then echo "ok   clipboard text equals the marker again"; else
    echo "FAIL clipboard text was not restored"; failures=$((failures + 1)); fi

echo "selftest failures: $failures"
[ $failures = 0 ]
