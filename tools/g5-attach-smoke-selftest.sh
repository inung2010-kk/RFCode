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
#include <sys/stat.h>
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
    /* Like a helper that ignores HOME: one folder under the account's real Library (test id only). */
    const char *real = getenv("RF_SELFTEST_REAL_WRITE");
    if (real && *real) mkdir(real, 0700);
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
# GUARD g51-3 L-1: run with HOME pointing at a temp folder; the smoke must still check the account's
# own Library (getpwnam via ~user here, the user record via dscl in the smoke).
# The fake app also makes the test id's Caches folder in the account's real Library, as a helper that
# ignores HOME would: the smoke must report that write and delete it, though the caller's HOME is a
# temp folder (a smoke that trusted HOME would look in caller-home/Library and say "none").
mkdir -p "$WORK/caller-home/Library"
ACCOUNT_LIBRARY="$(eval "echo ~$(id -un)")/Library"
REAL_WRITE="$ACCOUNT_LIBRARY/Caches/$TEST_ID"
[ -e "$REAL_WRITE" ] && { echo "FAIL: $REAL_WRITE exists before the run"; exit 1; }
trap 'rm -rf "$WORK"; [ -d "$REAL_WRITE" ] && rmdir "$REAL_WRITE"' EXIT
HOME="$WORK/caller-home" RF_SELFTEST_REAL_WRITE="$REAL_WRITE" "$SMOKE" "$WORK/Fake.app" 2 >"$WORK/out" 2>&1
status=$?
check "KILLs an app that ignores TERM" 1 "$status" "$WORK/out" \
    "real ~/Library: $ACCOUNT_LIBRARY (from the user record)" \
    "note: the caller's HOME is not the account home folder" \
    "FAIL: the run wrote under the real ~/Library for $TEST_ID:" "  ~/Library/Caches/$TEST_ID" \
    "cleanup: app " "did not stop on TERM; sending KILL" \
    "cleanup: rf-engine children seen: 1" "outlived the app; stopping it" \
    "cleanup: rf-engine processes of this bundle left: 0" \
    "cleanup: test-id paths left in the real ~/Library: 0" \
    "clipboard: restored (text matches the saved text)"
sed 's/^/     | /' "$WORK/out"
if [ -e "$REAL_WRITE" ]; then echo "FAIL real ~/Library/Caches/$TEST_ID left after the smoke"; failures=$((failures + 1))
else echo "ok   the write to the real ~/Library was caught and deleted (ls)"; fi
left=$(ps -axo comm= | grep -cxF -- "$WORK/Fake.app/Contents/Helpers/rf-engine")
[ "$left" = 0 ] && echo "ok   no fake rf-engine left (ps)" || { echo "FAIL fake rf-engine left: $left"; failures=$((failures + 1)); }
if [ "$(pbpaste -Prefer txt)" = "$marker" ]; then echo "ok   clipboard text equals the marker again"; else
    echo "FAIL clipboard text was not restored"; failures=$((failures + 1)); fi

# 4. GUARD g51-3 M-2/L-2: tools/clipboard-guard.sh with fake pbcopy/pbpaste (a file stands in for
# the clipboard, so the real one is never touched here). Stopped by TERM, HUP or INT, it must put the
# saved text back, stop its command, and leave no store folder behind.
GUARD="$ROOT/tools/clipboard-guard.sh"
FAKEBIN="$WORK/fakebin"
GTMP="$WORK/guard-tmp"
CLIP="$WORK/fake-clipboard"
mkdir -p "$FAKEBIN" "$GTMP"
printf '#!/bin/sh\ncat >"%s.new" && mv "%s.new" "%s"\n' "$CLIP" "$CLIP" "$CLIP" >"$FAKEBIN/pbcopy"
printf '#!/bin/sh\ncat "%s" 2>/dev/null\n' "$CLIP" >"$FAKEBIN/pbpaste"
chmod 755 "$FAKEBIN/pbcopy" "$FAKEBIN/pbpaste"
# Signals back at their defaults: a background job of this script starts with INT ignored, and bash
# cannot trap a signal that was ignored when it started.
DEFAULT_SIGNALS='$SIG{$_} = "DEFAULT" for qw(INT TERM HUP); exec @ARGV or exit 127'
fake_guard() { # args...
    PATH="$FAKEBIN:$PATH" TMPDIR="$GTMP" /usr/bin/perl -e "$DEFAULT_SIGNALS" "$GUARD" "$@"
}
gcheck() { # name ok(0/1) detail
    if [ "$2" = 1 ]; then echo "ok   $1"; else echo "FAIL $1: $3"; failures=$((failures + 1)); fi
}
for pair in TERM:15 HUP:1 INT:2; do
    sig=${pair%%:*} num=${pair##*:}
    original="rf-fake-original-$sig-$RANDOM"
    printf '%s' "$original" >"$CLIP"
    # Started directly (not through the fake_guard function) so $! is the guard itself.
    PATH="$FAKEBIN:$PATH" TMPDIR="$GTMP" /usr/bin/perl -e "$DEFAULT_SIGNALS" "$GUARD" \
        -- /bin/sh -c 'printf rf-fake-overwritten | pbcopy; exec sleep 30' >"$WORK/out" 2>&1 &
    gpid=$!
    n=0
    until [ "$(cat "$CLIP")" = rf-fake-overwritten ] || [ $n -ge 100 ]; do sleep 0.1; n=$((n + 1)); done
    cmd=$(pgrep -P "$gpid" | head -1)
    kill -"$sig" "$gpid"
    wait "$gpid"
    status=$?
    left=$(find "$GTMP" -mindepth 1 | wc -l | tr -d ' ')
    alive=0
    [ -n "$cmd" ] && kill -0 "$cmd" 2>/dev/null && { alive=1; kill -KILL "$cmd" 2>/dev/null; }
    ok=1 why=
    [ "$status" = $((128 + num)) ] || { ok=0 why="$why exit $status;"; }
    [ "$(cat "$CLIP")" = "$original" ] || { ok=0 why="$why clipboard not restored;"; }
    [ "$left" = 0 ] || { ok=0 why="$why $left file(s) left in the temp folder;"; }
    [ -n "$cmd" ] && [ $alive = 0 ] || { ok=0 why="$why command not stopped;"; }
    grep -qF "clipboard: restored (text matches the saved text)" "$WORK/out" || { ok=0 why="$why no restore line;"; }
    gcheck "guard stopped by $sig: clipboard restored, command stopped, no file left (exit $status)" $ok "$why"
    [ $ok = 1 ] || sed 's/^/     | /' "$WORK/out"
    rm -rf "$GTMP"; mkdir -p "$GTMP"
done

# Manual save/restore: a new mktemp folder each time, removed by restore; restore takes only that folder.
printf 'rf-fake-manual' >"$CLIP"
store=$(fake_guard save 2>/dev/null)
mode=$(stat -f '%Lp' "$store" 2>/dev/null)
printf 'rf-fake-overwritten' | PATH="$FAKEBIN:$PATH" pbcopy
fake_guard restore "$store" >"$WORK/out" 2>&1
status=$?
ok=1 why=
case "$store" in "$(cd "$GTMP" && pwd -P)"/rf-clipboard-guard.??????) ;; *) ok=0 why="store folder is not a fresh mktemp folder;" ;; esac
[ "$mode" = 700 ] || { ok=0 why="$why mode $mode;"; }
[ "$status" = 0 ] && [ "$(cat "$CLIP")" = rf-fake-manual ] || { ok=0 why="$why not restored (exit $status);"; }
[ ! -e "$store" ] || { ok=0 why="$why store folder left;"; }
gcheck "manual save/restore uses a 0700 mktemp folder and removes it" $ok "$why"
mkdir -p "$WORK/not-a-store"
for bad in "$GTMP" "$WORK/not-a-store" "/tmp" "$GTMP/rf-clipboard-guard.absent"; do
    fake_guard restore "$bad" >"$WORK/out" 2>&1
    status=$?
    ok=0
    [ "$status" = 64 ] && { [ -e "$bad" ] || [ "$bad" = "$GTMP/rf-clipboard-guard.absent" ]; } && ok=1
    gcheck "restore refuses a folder save did not make: $bad (exit $status)" $ok "want exit 64 and the folder kept"
done

echo "selftest failures: $failures"
[ $failures = 0 ]
