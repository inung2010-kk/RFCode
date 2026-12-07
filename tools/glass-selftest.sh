#!/bin/bash
# Meta test for glass-lint.sh: every fixture in glass-fixtures/fail must be rejected, every one in pass accepted.
# Identical in RFCode and Maily. Exit 0 only if all fixtures behave; an empty fixture set fails.
set -u
here="$(cd "$(dirname "$0")" && pwd)"; t="$(mktemp -d)"; trap 'rm -rf "$t"' EXIT
n=0; bad=0
for kind in fail pass; do
  for f in "$here"/glass-fixtures/$kind/*.swift; do
    [ -f "$f" ] || continue
    rm -rf "$t/s"; mkdir "$t/s"; cp "$f" "$t/s/"; "$here/glass-lint.sh" "$t/s" >/dev/null 2>&1; rc=$?
    n=$((n+1))
    if { [ $kind = fail ] && [ $rc -ne 1 ]; } || { [ $kind = pass ] && [ $rc -ne 0 ]; }; then echo "glass-selftest: $kind/$(basename "$f") gave rc=$rc"; bad=$((bad+1)); fi
  done
done
# Unreadable file -> rc 2 (not clean). chmod is undone by the trap even if the test aborts.
rm -rf "$t/s"; mkdir "$t/s"; echo 'let ok = 1' > "$t/s/u.swift"; trap 'chmod 644 "$t/s/u.swift" 2>/dev/null; rm -rf "$t"' EXIT
if [ "$(id -u)" -ne 0 ]; then
  chmod 000 "$t/s/u.swift"; "$here/glass-lint.sh" "$t/s" >/dev/null 2>&1; rc=$?; chmod 644 "$t/s/u.swift"; n=$((n+1))
  [ $rc -eq 2 ] || { echo "glass-selftest: unreadable file gave rc=$rc (want 2)"; bad=$((bad+1)); }
fi
[ "$n" -ge 20 ] || { echo "glass-selftest: only $n fixtures found"; exit 1; }
[ "$bad" -eq 0 ] || exit 1
echo "glass-selftest: $n fixtures ok"
