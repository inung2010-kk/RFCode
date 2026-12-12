#!/bin/bash
# Keeps the user's text clipboard across a test that may copy, cut or paste (GUARD g51-2 L-2).
#
# Usage:
#   tools/clipboard-guard.sh -- <command> [args...]   save, run the command, restore
#   tools/clipboard-guard.sh save                     before a manual ⌘C/⌘V/⌘X check; prints the
#                                                     store folder on stdout
#   tools/clipboard-guard.sh restore <store-folder>   after it, with the folder that save printed
#
# Text only (pbpaste/pbcopy). If the clipboard holds no text (for example only an image), nothing is
# saved and it is left as it is: pbcopy could only replace it with empty text. Rich text or images
# that sat next to the text are not kept (a documented limit). The contents are never printed or
# logged; the result line says only whether the text matches again.
#
# The saved text lives in a new mktemp folder (mode 0700) and is removed after the restore.
# GUARD g51-3 M-2: in "--" mode a trap restores the clipboard and removes that folder on normal exit
# and on INT, TERM or HUP; the command first gets TERM (KILL after 10 s) so its own cleanup runs.
# Exit: the command's status (128+n after signal n, or 0 for save/restore); 1 when the restored text
# does not match; 64 usage.
set -u
umask 077

STORE_PREFIX=rf-clipboard-guard
new_store() {
    local dir
    dir=$(mktemp -d "${TMPDIR:-/tmp}/$STORE_PREFIX.XXXXXX") || return 1
    chmod 700 "$dir" || return 1
    (cd "$dir" && pwd -P)
}

save() { # store-folder
    rm -f "$1/clip.txt" "$1/none"
    if pbpaste -Prefer txt >"$1/clip.txt" 2>/dev/null && [ -s "$1/clip.txt" ]; then
        echo "clipboard: text saved" >&2
    else
        rm -f "$1/clip.txt"
        : >"$1/none"
        echo "clipboard: no text to save; it will be left as it is" >&2
    fi
}

restore() { # store-folder
    local ok=1
    if [ -f "$1/none" ]; then
        echo "clipboard: had no text; left as it is" >&2
        ok=0
    elif [ ! -f "$1/clip.txt" ]; then
        echo "clipboard: nothing was saved" >&2
    else
        pbcopy <"$1/clip.txt"
        if pbpaste -Prefer txt | cmp -s - "$1/clip.txt"; then
            echo "clipboard: restored (text matches the saved text)" >&2
            ok=0
        else
            echo "clipboard: FAIL, the restored text does not match" >&2
        fi
    fi
    rm -rf -- "$1"
    return $ok
}

# A restore folder must be one this tool made: a direct child of the temp folder, ours, mode 0700.
valid_store() { # folder
    local dir parent
    [ -d "$1" ] && [ ! -L "$1" ] || return 1
    dir=$(cd "$1" && pwd -P) || return 1
    parent=$(cd "${TMPDIR:-/tmp}" && pwd -P) || return 1
    case "$dir" in "$parent/$STORE_PREFIX."??????) ;; *) return 1 ;; esac
    [ "$(stat -f '%u %Lp' "$dir")" = "$(id -u) 700" ]
}

case "${1:-}" in
    save)
        [ $# -eq 1 ] || { echo "usage: $0 save" >&2; exit 64; }
        STORE=$(new_store) || { echo "clipboard: FAIL, no temp folder" >&2; exit 1; }
        save "$STORE"
        echo "$STORE"
        ;;
    restore)
        [ $# -eq 2 ] || { echo "usage: $0 restore <store-folder printed by save>" >&2; exit 64; }
        valid_store "$2" || { echo "clipboard: REFUSED, not a store folder made by save" >&2; exit 64; }
        restore "$2"
        ;;
    --)
        shift
        [ $# -ge 1 ] || { echo "usage: $0 -- <command> [args...]" >&2; exit 64; }
        STORE=$(new_store) || { echo "clipboard: FAIL, no temp folder" >&2; exit 1; }
        rc=0 child= finished=0
        finish() {
            [ "$finished" = 1 ] && return 0
            finished=1
            restore "$STORE" || { [ "$rc" = 0 ] && rc=1; }
            return 0
        }
        on_signal() { # signal-number
            trap '' INT TERM HUP
            if [ -n "$child" ] && kill -0 "$child" 2>/dev/null; then
                kill -TERM "$child" 2>/dev/null
                local n=0
                while kill -0 "$child" 2>/dev/null && [ $n -lt 100 ]; do sleep 0.1; n=$((n + 1)); done
                kill -0 "$child" 2>/dev/null && { echo "clipboard-guard: command did not stop on TERM; sending KILL" >&2; kill -KILL "$child" 2>/dev/null; }
                wait "$child" 2>/dev/null
            fi
            rc=$((128 + $1))
            finish
            exit "$rc"
        }
        trap 'finish; exit "$rc"' EXIT
        trap 'on_signal 2' INT
        trap 'on_signal 15' TERM
        trap 'on_signal 1' HUP
        save "$STORE"
        # In the background so a trapped signal is handled at once; stdin stays the caller's.
        "$@" <&0 &
        child=$!
        wait "$child"
        rc=$?
        child=
        finish
        exit "$rc"
        ;;
    *) echo "usage: $0 save | restore <store-folder> | -- <command> [args...]" >&2; exit 64 ;;
esac
