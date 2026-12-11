#!/usr/bin/env python3
"""Verify app-only Free provenance using reversible patch bytes, without an upstream corpus.

This is NOT G5-PRO-PUBLIC-ZERO. That separate trusted gate owns the private corpus.
No target-tree code is executed and no file content is printed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys


def digest(data):
    return hashlib.sha256(data).hexdigest()


def within(root, relative):
    path = Path(relative)
    if path.is_absolute() or ".." in path.parts:
        raise ValueError("unsafe manifest path")
    candidate = root / path
    if candidate.is_symlink() or not candidate.is_file():
        raise ValueError("missing or symlink file")
    if not candidate.resolve().is_relative_to(root.resolve()):
        raise ValueError("manifest path escaped")
    return candidate


def reverse_patch(final, patch):
    """Reverse the exact unified patch, validating all new/context lines and counts."""
    result, cursor = [], 0
    source = final.decode("utf-8").splitlines(keepends=True)
    rows = patch.decode("utf-8").splitlines(keepends=True)
    if len(rows) < 3 or not rows[0].startswith("--- a/") or not rows[1].startswith("+++ b/"):
        raise ValueError("invalid patch headers")
    i = 2
    while i < len(rows):
        match = re.fullmatch(r"@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@.*\n", rows[i])
        if not match:
            raise ValueError("invalid patch hunk")
        old_count = int(match[2] if match[2] is not None else "1")
        new_count = int(match[4] if match[4] is not None else "1")
        start = int(match[3]) - (1 if new_count else 0)
        if start < cursor or start > len(source):
            raise ValueError("patch order")
        result.extend(source[cursor:start])
        cursor = start
        seen_old = seen_new = 0
        i += 1
        while i < len(rows) and not rows[i].startswith("@@ "):
            row = rows[i]
            if row[:1] not in (" ", "+", "-"):
                raise ValueError("invalid patch line")
            if row[0] in " +":
                if cursor >= len(source) or source[cursor] != row[1:]:
                    raise ValueError("patch does not reproduce final")
                cursor += 1
                seen_new += 1
            if row[0] in " -":
                result.append(row[1:])
                seen_old += 1
            i += 1
        if (seen_old, seen_new) != (old_count, new_count):
            raise ValueError("patch hunk counts")
    result.extend(source[cursor:])
    return "".join(result).encode("utf-8")


RF_OWNED = {"lib/rf-contract.ts", "lib/utils.ts", "lib/literal-match.tsx", "hooks/use-renderer-activity.ts", "styles.css"}


def verify(root):
    manifest = json.loads((root / "source-manifest.json").read_text())
    seen = set()
    patches = set()
    count = 0
    for entry in manifest["files"]:
        name = entry["path"]
        if name in seen:
            raise ValueError("duplicate source path")
        seen.add(name)
        final = within(root, name).read_bytes()
        if digest(final) != entry["finalSha256"]:
            raise ValueError("final digest mismatch: " + name)
        if entry["tier"] == "RF-owned":
            if name not in RF_OWNED:
                raise ValueError("unreviewed RF-owned vendor file: " + name)
            continue
        if entry["tier"] != "Free":
            raise ValueError("non-Free vendor source")
        patch_name = entry["patchPath"]
        if patch_name in patches:
            raise ValueError("shared patch path")
        patches.add(patch_name)
        patch = within(root, patch_name).read_bytes()
        if digest(patch) != entry["patchSha256"]:
            raise ValueError("patch digest mismatch: " + name)
        if digest(reverse_patch(final, patch)) != entry["upstreamSha256"]:
            raise ValueError("upstream digest mismatch: " + name)
        count += 1
    actual = {p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()
              and p.suffix in (".ts", ".tsx", ".css")}
    actual_patches = {p.relative_to(root).as_posix() for p in root.rglob("*.patch")}
    if seen != actual or patches != actual_patches:
        raise ValueError("unmanifested or absent source/patch")
    if any(p.is_symlink() for p in root.rglob("*")):
        raise ValueError("vendor symlink")
    return count


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1] /
                        "apps/desktop/ui/src/vendor/chatcn")
    args = parser.parse_args()
    try:
        count = verify(args.root)
    except (ValueError, KeyError, OSError, UnicodeError) as error:
        print("Free provenance FAIL:", str(error), file=sys.stderr)
        return 1
    print("Free provenance PASS:", count, "patched files; not a Pro-zero proof")
    return 0


if __name__ == "__main__":
    sys.exit(main())
