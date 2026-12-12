#!/bin/bash
# Keeps the user's text clipboard across a test that may copy, cut or paste (GUARD g51-2 L-2).
#
# Usage:
#   tools/clipboard-guard.sh -- <command> [args...]   save, run the command, restore
#   tools/clipboard-guard.sh save                     before a manual ⌘C/⌘V/⌘X check
#   tools/clipboard-guard.sh restore                  after it
#
# Text only (pbpaste/pbcopy). If the clipboard holds no text (for example only an image), nothing is
# saved and it is left as it is: pbcopy could only replace it with empty text. The contents are never
# printed or logged; the result line says only whether the text matches again.
# Exit: the command's status (or 0 for save/restore); 1 when the restored text does not match.
set -u
umask 077

# save/restore (manual checks) share one per-user file; "--" uses its own, so runs can nest.
STORE="${TMPDIR:-/tmp}/rf-clipboard-guard-$(id -u)"

save() {
    rm -f "$STORE.txt" "$STORE.none"
    if pbpaste -Prefer txt >"$STORE.txt" 2>/dev/null && [ -s "$STORE.txt" ]; then
        echo "clipboard: text saved" >&2
    else
        rm -f "$STORE.txt"
        : >"$STORE.none"
        echo "clipboard: no text to save; it will be left as it is" >&2
    fi
}

restore() {
    if [ -f "$STORE.none" ]; then
        rm -f "$STORE.none"
        echo "clipboard: had no text; left as it is" >&2
        return 0
    fi
    if [ ! -f "$STORE.txt" ]; then
        echo "clipboard: nothing was saved" >&2
        return 1
    fi
    pbcopy <"$STORE.txt"
    if pbpaste -Prefer txt | cmp -s - "$STORE.txt"; then
        rm -f "$STORE.txt"
        echo "clipboard: restored (text matches the saved text)" >&2
        return 0
    fi
    rm -f "$STORE.txt"
    echo "clipboard: FAIL, the restored text does not match" >&2
    return 1
}

case "${1:-}" in
    save) save ;;
    restore) restore ;;
    --)
        shift
        [ $# -ge 1 ] || { echo "usage: $0 -- <command> [args...]" >&2; exit 64; }
        STORE=$(mktemp -d "${TMPDIR:-/tmp}/rf-clipboard-guard.XXXXXX")/clip
        save
        "$@"
        status=$?
        restore || status=1
        rmdir "${STORE%/clip}" 2>/dev/null
        exit "$status"
        ;;
    *) echo "usage: $0 save | restore | -- <command> [args...]" >&2; exit 64 ;;
esac
