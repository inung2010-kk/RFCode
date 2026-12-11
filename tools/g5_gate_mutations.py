#!/usr/bin/env python3
"""Mutation checks for the three G5-1 gate tools (stdlib only).

Each mutation is applied to a temporary copy, never to this checkout. A mutation
is KILLED only when the copied tool exits non-zero on its own --self-test.
"""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
MUTATIONS = [
    (
        "npm 168h age check removed",
        HERE / "g5_npm_lock_check.py",
        'AGE_SECONDS = 168 * 60 * 60',
        'AGE_SECONDS = 0',
    ),
    (
        "npm lifecycle script check removed",
        HERE / "g5_npm_lock_check.py",
        '''    if lifecycle and not lifecycle_ok:
        reasons.append("lifecycle script")''',
        '''    if False:
        reasons.append("lifecycle script")''',
    ),
    (
        "npm lifecycle allowlist always accepts",
        HERE / "g5_npm_lock_check.py",
        '''def _lifecycle_allowed(entry, policy, repo_root, install_command):
    if not policy:
        return False, "lifecycle allowlist missing"''',
        '''def _lifecycle_allowed(entry, policy, repo_root, install_command):
    return True, None
    if not policy:
        return False, "lifecycle allowlist missing"''',
    ),
    (
        "inBundle parent checks skipped",
        HERE / "g5_npm_lock_check.py",
        '''            bundle_parent, bundle_reasons = _bundle_parent(entry, after, cache_dir, fetch)
            bundle_ok = not bundle_reasons''',
        '''            bundle_parent, bundle_reasons = None, []
            bundle_ok = True''',
    ),
    (
        "cargo advisory check removed",
        HERE / "g5_cargo_lock_diff.py",
        '''                advisories = (advisory or {}).get(key, [])
                if advisories:
                    reasons.append("advisory")''',
        '''                advisories = (advisory or {}).get(key, [])
                if False:
                    reasons.append("advisory")''',
    ),
    (
        "cargo license check removed",
        HERE / "g5_cargo_lock_diff.py",
        '''                if not pkg.get("checksum"):
                    reasons.append("checksum missing")
                if not info.get("license"):
                    reasons.append("license missing")''',
        '''                if not pkg.get("checksum"):
                    reasons.append("checksum missing")
                if False:
                    reasons.append("license missing")''',
    ),
    (
        "scanner never-public check removed",
        HERE / "g5_pro_public_zero.py",
        '''    for prefix in roots:
        prefix = prefix.strip("/")
        if rel == prefix or rel.startswith(prefix + "/"):
            return True
        if ("/" + prefix + "/") in ("/" + rel):
            return True
    return False''',
        '''    return False''',
    ),
    (
        "scanner trust mismatch ignored",
        HERE / "g5_pro_public_zero.py",
        '''        if trust.get(key) != value:
            return None, "trust mismatch: " + key''',
        '''        if False:
            return None, "trust mismatch: " + key''',
    ),
    (
        "source map embedded scan removed",
        HERE / "g5_pro_public_zero.py",
        '''    if not rel.endswith((".map", ".json")):
        return payloads, findings, limit_hit''',
        '''    if True:
        return payloads, findings, limit_hit''',
    ),
    (
        "candidate bottom-k restored",
        HERE / "g5_pro_public_zero.py",
        '''    cand = set(sig.get("allShingles") or sig.get("shingles") or [])''',
        '''    cand = set(sig.get("shingles") or [])''',
    ),
    (
        "history limit finding removed",
        HERE / "g5_pro_public_zero.py",
        '''            findings.append({"kind": "history_limit", "max": max_objects})''',
        '''            pass''',
    ),
    (
        "inline source map scan removed",
        HERE / "g5_pro_public_zero.py",
        '''    for index, match in enumerate(SOURCE_MAP_RE.finditer(text)):''',
        '''    for index, match in enumerate([]):''',
    ),
    (
        "JS string literal scan removed",
        HERE / "g5_pro_public_zero.py",
        '''    if rel.lower().endswith(TEXT_LITERAL_SUFFIXES):''',
        '''    if False:''',
    ),
    (
        "embedded string limit finding removed",
        HERE / "g5_pro_public_zero.py",
        '''        if limit_hit:
            findings.append(
                {
                    "kind": "embedded_limit",''',
        '''        if False:
            findings.append(
                {
                    "kind": "embedded_limit",''',
    ),
    (
        "bundleDependencies true treated as empty",
        HERE / "g5_npm_lock_check.py",
        '''    if declared_value is True:''',
        '''    if False:''',
    ),
    (
        "npmrc substring check restored",
        HERE / "g5_npm_lock_check.py",
        '''        if _npmrc_values(npmrc).get("ignore-scripts", "").lower() != "true":''',
        '''        if not npmrc.is_file() or "ignore-scripts=true" not in npmrc.read_text(encoding="utf-8", errors="replace"):''',
    ),
    (
        "non-default lifecycle allowlist trusted",
        HERE / "g5_npm_lock_check.py",
        '''    if not is_default:
        return None, "non-default lifecycle allowlist is not trusted"''',
        '''    if False:
        return None, "non-default lifecycle allowlist is not trusted"''',
    ),
    (
        "whole-file unescape payload removed",
        HERE / "g5_pro_public_zero.py",
        '''        add(rel + "::unescaped-whole", unescaped.encode("utf-8", "replace"), charge=False)''',
        '''        pass''',
    ),
    (
        "whole-file payload charged against the 4MiB budget",
        HERE / "g5_pro_public_zero.py",
        '''        add(rel + "::unescaped-whole", unescaped.encode("utf-8", "replace"), charge=False)''',
        '''        add(rel + "::unescaped-whole", unescaped.encode("utf-8", "replace"))''',
    ),
    (
        "sourceMappingURL/data literal skip restored",
        HERE / "g5_pro_public_zero.py",
        '''        for index, raw in enumerate(_js_string_literals(text)):
            value = _js_unescape(raw)''',
        '''        for index, raw in enumerate(_js_string_literals(text)):
            if "sourceMappingURL" in raw or raw.lstrip().startswith("data:"):
                continue
            value = _js_unescape(raw)''',
    ),
    (
        "npm token match narrowed to command start",
        HERE / "g5_npm_lock_check.py",
        '''        for match in re.finditer(r"(?<![\\w-])npm(?![\\w-])", segment):''',
        '''        for match in re.finditer(r"(?:^|[\\s;&|()])npm(?=\\s|$)", segment):''',
    ),
    (
        "ignore-scripts value check removed",
        HERE / "g5_npm_lock_check.py",
        '''def _ignore_scripts_ok(tokens):
    for token in tokens:
        if token == "--no-ignore-scripts" or token.startswith("--ignore-scripts=false"):
            return False
    for index, token in enumerate(tokens):
        if token == "--ignore-scripts=true":
            return True
        if token == "--ignore-scripts":
            if index + 1 < len(tokens) and not tokens[index + 1].startswith("-"):
                return False
            return True
    return False''',
        '''def _ignore_scripts_ok(tokens):
    return "--ignore-scripts" in tokens''',
    ),
    (
        "shell connector split removed",
        HERE / "g5_npm_lock_check.py",
        '''    for segment in re.split(r"&&|\\|\\||;|\\||&|\\n", text):''',
        '''    for segment in [text]:''',
    ),
    (
        "npmrc colon delimiter restored",
        HERE / "g5_npm_lock_check.py",
        '''        if "=" in line:
            key, value = line.split("=", 1)
        else:
            continue''',
        '''        if "=" in line:
            key, value = line.split("=", 1)
        elif ":" in line:
            key, value = line.split(":", 1)
        else:
            continue''',
    ),
]


def main():
    results = []
    with tempfile.TemporaryDirectory(prefix="g5-gate-mutations-") as directory:
        root = Path(directory)
        for label, source, old, new in MUTATIONS:
            target = root / source.name
            text = source.read_text(encoding="utf-8")
            if text.count(old) != 1:
                results.append({"mutation": label, "result": "INVALID", "reason": "old text count != 1"})
                continue
            target.write_text(text.replace(old, new), encoding="utf-8")
            proc = subprocess.run([sys.executable, str(target), "--self-test"], capture_output=True, text=True)
            results.append(
                {
                    "mutation": label,
                    "result": "KILLED" if proc.returncode != 0 else "SURVIVED",
                    "rc": proc.returncode,
                }
            )
    body = {
        "status": "PASS",
        "mutations": results,
        "killed": sum(1 for item in results if item["result"] == "KILLED"),
        "survived": sum(1 for item in results if item["result"] == "SURVIVED"),
        "invalid": sum(1 for item in results if item["result"] == "INVALID"),
    }
    print(json.dumps(body, indent=2, sort_keys=True))
    return 0 if body["survived"] == 0 and body["invalid"] == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
