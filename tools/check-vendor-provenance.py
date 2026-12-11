#!/usr/bin/env python3
"""Verify app-only Free provenance against independently approved acquisition pins.

This is NOT G5-PRO-PUBLIC-ZERO. That separate trusted gate owns the private corpus.
No target-tree code is executed and no file content is printed.
Run this checker and its pinned acquisition file from a reviewed, trusted tool copy;
--root is the untrusted candidate. Never regenerate pins from that candidate.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys


APPROVED_PINS_PATH = Path(__file__).with_name("free-vendor-pins-v1.json")
APPROVED_PINS_SHA256 = "ddf6035913f63adb999e4093935d7919d42c7bf3ad0325f9b011f59ec98108f5"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def strict_json(data):
    def unique(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("duplicate JSON key")
            value[key] = item
        return value
    return json.loads(data, object_pairs_hook=unique)


def load_approved_pins(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file():
        raise ValueError("approved acquisition pins missing or symlinked")
    data = path.read_bytes()
    if digest(data) != APPROVED_PINS_SHA256:
        raise ValueError("approved acquisition pin digest mismatch")
    return strict_json(data)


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


def reverse_patch(final, patch, relative_path):
    """Reverse an exact unified patch, checking both paths, coordinates and counts."""
    result, cursor = [], 0
    source = final.decode("utf-8").splitlines(keepends=True)
    rows = patch.decode("utf-8").splitlines(keepends=True)
    if (len(rows) < 3 or rows[0] != "--- a/" + relative_path + "\n" or
            rows[1] != "+++ b/" + relative_path + "\n"):
        raise ValueError("invalid patch headers")
    i = 2
    while i < len(rows):
        match = re.fullmatch(r"@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@.*\n", rows[i])
        if not match:
            raise ValueError("invalid patch hunk")
        old_count = int(match[2] if match[2] is not None else "1")
        new_count = int(match[4] if match[4] is not None else "1")
        old_start, new_start = int(match[1]), int(match[3])
        if (old_start == 0 and old_count != 0) or (new_start == 0 and new_count != 0):
            raise ValueError("invalid zero patch coordinate")
        old_position = old_start - (1 if old_count else 0)
        start = new_start - (1 if new_count else 0)
        if start < cursor or start > len(source):
            raise ValueError("patch order")
        if old_position != len(result) + start - cursor:
            raise ValueError("patch old coordinate")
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


def verify(root, pins_path=APPROVED_PINS_PATH):
    pins = load_approved_pins(pins_path)
    manifest = strict_json(within(root, "source-manifest.json").read_bytes())
    for key in ("schemaVersion", "licenseUrl", "licenseSnapshotSha256"):
        if manifest.get(key) != pins[key]:
            raise ValueError("acquisition pin mismatch: " + key)
    free_pins = {entry["path"]: entry for entry in pins["files"]}
    rf_owned = set(pins["rfOwnedPaths"])
    expected = set(free_pins) | rf_owned
    seen = set()
    patches = set()
    count = 0
    for entry in manifest["files"]:
        name = entry["path"]
        if name in seen:
            raise ValueError("duplicate source path")
        seen.add(name)
        if entry["tier"] == "RF-owned":
            if name not in rf_owned:
                raise ValueError("unreviewed RF-owned vendor file: " + name)
        elif entry["tier"] == "Free":
            pin = free_pins.get(name)
            if pin is None or any(entry.get(key) != value for key, value in pin.items()):
                raise ValueError("acquisition pin mismatch: " + name)
        else:
            raise ValueError("non-Free vendor source")
        final = within(root, name).read_bytes()
        if digest(final) != entry["finalSha256"]:
            raise ValueError("final digest mismatch: " + name)
        if entry["tier"] == "RF-owned":
            continue
        patch_name = entry["patchPath"]
        if patch_name in patches:
            raise ValueError("shared patch path")
        patches.add(patch_name)
        patch = within(root, patch_name).read_bytes()
        if digest(patch) != entry["patchSha256"]:
            raise ValueError("patch digest mismatch: " + name)
        if digest(reverse_patch(final, patch, name)) != entry["upstreamSha256"]:
            raise ValueError("upstream digest mismatch: " + name)
        count += 1
    actual = {p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()
              and p.suffix in (".ts", ".tsx", ".css")}
    actual_patches = {p.relative_to(root).as_posix() for p in root.rglob("*.patch")}
    if seen != expected or seen != actual or patches != actual_patches:
        raise ValueError("unmanifested or absent source/patch")
    if any(p.is_symlink() for p in root.rglob("*")):
        raise ValueError("vendor symlink")
    return count


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1] /
                        "apps/desktop/ui/src/vendor/chatcn")
    parser.add_argument("--pins", type=Path, default=APPROVED_PINS_PATH,
                        help="trusted acquisition file; must match the checker's fixed SHA-256")
    args = parser.parse_args()
    try:
        count = verify(args.root, args.pins)
    except (ValueError, KeyError, TypeError, OSError, UnicodeError) as error:
        print("Free provenance FAIL:", str(error), file=sys.stderr)
        return 1
    print("Free provenance PASS:", count, "patched files; not a Pro-zero proof")
    return 0


if __name__ == "__main__":
    sys.exit(main())
