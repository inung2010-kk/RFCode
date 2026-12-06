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
# BSD grep -z does not span newlines, so the multi-line availability check is done in perl.
b=""; rb=0
while IFS= read -r -d '' f; do
  [ -r "$f" ] || { rb=2; continue; }   # unreadable file must not look clean (fail-closed)
  # One perl, no pipe: checks the raw text (comments and strings count) and then the comment-stripped text
  # (a ')' inside a comment cannot end [^)]* early). rc 0 = found, 1 = clean, anything else = error (-> 2).
  AVAIL="$AVAIL" perl -e 'my $re = qr/$ENV{AVAIL}/; open(my $h, "<", $ARGV[0]) or exit 2; local $/; my $s = <$h>;
    exit 0 if $s =~ $re; (my $c = $s) =~ s{/\*.*?\*/}{ }gs; $c =~ s{//[^\n]*}{ }g; exit($c =~ $re ? 0 : 1)' "$f" 2>/dev/null; r=$?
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
