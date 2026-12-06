#!/bin/bash
# Liquid Glass lint (identical in RFCode and Maily). Usage: glass-lint.sh <Sources dir>
# Exit 0 = clean, 1 = forbidden pattern found, 2 = usage / missing dir (fail-closed).
# Forbidden: NSVisualEffectView, any Material (.xxxMaterial, the word Material), and any [#@](un)?available(...)
# that names macOS, OSX or macCatalyst - also when the list is split over several lines. Comments count too.
set -u
[ $# -eq 1 ] && [ -d "$1" ] || { echo "glass-lint: usage: glass-lint.sh <Sources dir> (dir missing)" >&2; exit 2; }
[ -n "$(find "$1" -name '*.swift' -print -quit)" ] || { echo "glass-lint: no .swift files under $1 (fail-closed)" >&2; exit 2; }
LINE='NSVisualEffectView|\.(ultraThin|thin|regular|thick|ultraThick)Material\b|\bMaterial\b'
AVAIL='[#@](un)?available[[:space:]]*\([^)]*(macOS|OSX|macCatalyst)'
a="$(grep -rnE "$LINE" "$1" --include='*.swift')"; ra=$?
# BSD grep -z does not span newlines, so join each file into one line first and test that.
b=""; rb=0
while IFS= read -r -d '' f; do
  [ -r "$f" ] || { rb=2; continue; }   # unreadable file must not look clean (fail-closed)
  # Strip /* */ and // comments first (a ')' inside a comment would end the [^)]* early), then join lines.
  perl -0pe 's{/\*.*?\*/}{ }gs; s{//[^\n]*}{ }g; s{\n}{ }g' "$f" 2>/dev/null | grep -qE "$AVAIL"; r=$?
  [ "${PIPESTATUS[0]}" -eq 0 ] || r=2
  [ "$r" -le 1 ] || rb=2
  [ "$r" -ne 0 ] || b="$b$f"$'\n'
done < <(find "$1" -name '*.swift' -print0)
b="${b%$'\n'}"
[ "$ra" -le 1 ] && [ "$rb" -le 1 ] || { echo "glass-lint: grep error (rc $ra/$rb)" >&2; exit 2; }
if [ -n "$a$b" ]; then
  [ -z "$a" ] || echo "$a" | head -3
  [ -z "$b" ] || echo "availability branch naming macOS/OSX/macCatalyst in: $(echo "$b" | head -3 | tr '\n' ' ')"
  exit 1
fi
