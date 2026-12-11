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
    (
        "exact inline line widened to prefix",
        HERE / "g5_npm_lock_check.py",
        '''    if line in INSTALL_EVIDENCE_LINES:
        return line''',
        '''    if INLINE_INSTALL_LINE in line:
        return INLINE_INSTALL_LINE''',
    ),
    (
        "any npm line accepted as evidence",
        HERE / "g5_npm_lock_check.py",
        '''    if line in INSTALL_EVIDENCE_LINES:
        return line
    return None''',
        '''    if NPM_WORD.search(line):
        return INLINE_INSTALL_LINE if line.startswith("run:") else BARE_INSTALL_LINE
    return None''',
    ),
    (
        "quoted exact line accepted",
        HERE / "g5_npm_lock_check.py",
        '''    if line in INSTALL_EVIDENCE_LINES:
        return line''',
        '''    clean = line.replace("'", "").replace('"', "")
    if clean == INLINE_INSTALL_LINE:
        return INLINE_INSTALL_LINE
    if clean == BARE_INSTALL_LINE:
        return BARE_INSTALL_LINE''',
    ),
    (
        "YAML list marker no longer stripped",
        HERE / "g5_npm_lock_check.py",
        '''    if line[:1] == "-" and (len(line) == 1 or line[1].isspace()):
        line = line[1:].strip()''',
        '''    if False:
        line = line[1:].strip()''',
    ),
    (
        "exact cache line exception removed",
        HERE / "g5_npm_lock_check.py",
        '''            if yaml_mode and raw.strip() == YAML_CACHE_LINE:''',
        '''            if False:''',
    ),
    (
        "cache prefix accepted as exception",
        HERE / "g5_npm_lock_check.py",
        '''            if yaml_mode and raw.strip() == YAML_CACHE_LINE:''',
        '''            if yaml_mode and raw.strip().startswith("cache:"):''',
    ),
    (
        "comment lines skipped",
        HERE / "g5_npm_lock_check.py",
        '''            if NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(''',
        '''            if (NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw)) and not raw.strip().startswith("#"):
                forbidden.append(''',
    ),
    (
        "npm word boundary ignored",
        HERE / "g5_npm_lock_check.py",
        '''            if NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(''',
        '''            if "npm" in raw.lower() or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(''',
    ),
    (
        ".github only scanned inside CI dirs",
        HERE / "g5_npm_lock_check.py",
        '''            if in_ci_dir:
                candidates.add(path)''',
        '''            if in_ci_dir and ".github" in rel_parts:
                candidates.add(path)''',
    ),
    (
        "shell and mk files not scanned",
        HERE / "g5_npm_lock_check.py",
        '''            elif (
                name == "package.json"
                or lower in ("makefile", "gnumakefile")
                or lower.startswith("makefile.")
                or lower.endswith((".sh", ".bash", ".zsh", ".mk"))
            ):''',
        '''            elif (
                name == "package.json"
                or lower in ("makefile", "gnumakefile")
                or lower.startswith("makefile.")
            ):''',
    ),
    (
        "Dockerfile and justfile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''            elif lower.startswith(("dockerfile", "containerfile")) or lower in ("justfile", ".justfile", "jenkinsfile"):
                candidates.add(path)''',
        '''            elif False:
                candidates.add(path)''',
    ),
    (
        "package.json scripts not isolated",
        HERE / "g5_npm_lock_check.py",
        '''        if path.name == "package.json":
            try:''',
        '''        if False:
            try:''',
    ),
    (
        "package.json scripts skipped",
        HERE / "g5_npm_lock_check.py",
        '''            if isinstance(scripts, dict):
                for key, command in scripts.items():''',
        '''            if False:
                for key, command in scripts.items():''',
    ),
    (
        "forbidden findings ignored",
        HERE / "g5_npm_lock_check.py",
        '''    if forbidden:
        status = "FAIL"''',
        '''    if False:
        status = "FAIL"''',
    ),
    (
        "inner whitespace normalized",
        HERE / "g5_npm_lock_check.py",
        '''    line = raw.strip()
    if line[:1] == "-" and (len(line) == 1 or line[1].isspace()):''',
        '''    line = " ".join(raw.split())
    if line[:1] == "-" and (len(line) == 1 or line[1].isspace()):''',
    ),
    (
        "standalone ignore-scripts lines ignored",
        HERE / "g5_npm_lock_check.py",
        '''            if NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(
                    _finding(
                        path,
                        root,
                        line_number,
                        "line is not an exact allowed install line",''',
        '''            if NPM_WORD.search(raw):
                forbidden.append(
                    _finding(
                        path,
                        root,
                        line_number,
                        "line is not an exact allowed install line",''',
    ),
    (
        "run block header check widened",
        HERE / "g5_npm_lock_check.py",
        '''RUN_LITERAL_HEADER = re.compile(r"^(\s*)(?:-\s+)?run:[ ]+\|[ ]*$")''',
        '''RUN_LITERAL_HEADER = re.compile(r"^(\s*)(?:-\s+)?run:[ ]+\|.*$")''',
    ),
    (
        "inline continuation accepted",
        HERE / "g5_npm_lock_check.py",
        '''                        if next_indent is not None and next_indent > key_indent:''',
        '''                        if False:''',
    ),
    (
        "with folded block accepted",
        HERE / "g5_npm_lock_check.py",
        '''                    elif with_indent is not None and block_indent > with_indent and value.startswith(">"):''',
        '''                    elif False:''',
    ),
    (
        "nested run block treated as direct",
        HERE / "g5_npm_lock_check.py",
        '''                    elif not direct:
                        reason = "run block is not a direct step key"''',
        '''                    elif False:
                        reason = "run block is not a direct step key"''',
    ),
    (
        "if step run block allowed",
        HERE / "g5_npm_lock_check.py",
        '''                    elif condition:
                        reason = "step has an if: condition"
                    else:
                        reason = None''',
        '''                    elif False:
                        reason = "step has an if: condition"
                    else:
                        reason = None''',
    ),
    (
        "if step inline run allowed",
        HERE / "g5_npm_lock_check.py",
        '''                        if condition:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "step has an if: condition",''',
        '''                        if False:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "step has an if: condition",''',
    ),
    (
        "non-run block content accepted",
        HERE / "g5_npm_lock_check.py",
        '''                    elif NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line_number,
                                "npm inside a non-run YAML block",''',
        '''                    elif False:
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line_number,
                                "npm inside a non-run YAML block",''',
    ),
    (
        "YAML anchor check removed",
        HERE / "g5_npm_lock_check.py",
        '''            meta = _yaml_meta_character(text)
            if meta:''',
        '''            meta = _yaml_meta_character(text)
            if False:''',
    ),
    (
        "hidden character check removed",
        HERE / "g5_npm_lock_check.py",
        '''        hidden = _hidden_character(text)
        if hidden:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue''',
        '''        hidden = _hidden_character(text)
        if False:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue''',
    ),
    (
        "CR accepted",
        HERE / "g5_npm_lock_check.py",
        r'''        if ch == "\r" or ch == "\ufffd":
            return ch, line, column
        if ch == "\ufeff" and line == 1 and column == 1:
            column += 1
            continue
        if ch not in (" ", "\t") and (
            ch.isspace() or unicodedata.category(ch) in ("Cc", "Cf")
        ):''',
        r'''        if ch == "\ufffd":
            return ch, line, column
        if ch == "\ufeff" and line == 1 and column == 1:
            column += 1
            continue
        if ch not in (" ", "\t", "\r") and (
            ch.isspace() or unicodedata.category(ch) in ("Cc", "Cf")
        ):''',
    ),
    (
        "case-insensitive npm word removed",
        HERE / "g5_npm_lock_check.py",
        '''NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])", re.IGNORECASE)''',
        '''NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])")''',
    ),
    (
        "Containerfile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''            elif lower.startswith(("dockerfile", "containerfile")) or lower in ("justfile", ".justfile", "jenkinsfile"):''',
        '''            elif lower.startswith("dockerfile") or lower in ("justfile", ".justfile", "jenkinsfile"):''',
    ),
    (
        "lowercase makefile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''                or lower in ("makefile", "gnumakefile")''',
        '''                or lower in ("gnumakefile",)''',
    ),
    (
        "shebang script not scanned",
        HERE / "g5_npm_lock_check.py",
        '''            elif not path.suffix and _has_shebang(path):''',
        '''            elif False:''',
    ),
    (
        "symlink directory accepted",
        HERE / "g5_npm_lock_check.py",
        '''        for name in list(dirnames):
            path = current / name
            if path.is_symlink():
                forbidden.append(_finding(path, root, 1, "symbolic link is not allowed"))
                dirnames.remove(name)''',
        '''        for name in list(dirnames):
            path = current / name
            if False:
                forbidden.append(_finding(path, root, 1, "symbolic link is not allowed"))
                dirnames.remove(name)''',
    ),
    (
        "symlink file accepted",
        HERE / "g5_npm_lock_check.py",
        '''        for name in filenames:
            path = current / name
            if path.is_symlink():
                forbidden.append(_finding(path, root, 1, "symbolic link is not allowed"))
                continue''',
        '''        for name in filenames:
            path = current / name
            if False:
                forbidden.append(_finding(path, root, 1, "symbolic link is not allowed"))
                continue''',
    ),
    (
        "Cf characters accepted",
        HERE / "g5_npm_lock_check.py",
        '''unicodedata.category(ch) in ("Cc", "Cf")''',
        '''unicodedata.category(ch) == "Cc"''',
    ),
    (
        "BOM at file start rejected",
        HERE / "g5_npm_lock_check.py",
        r'''        if ch == "\ufeff" and line == 1 and column == 1:''',
        '''        if False:''',
    ),
    (
        "BOM away from start allowed",
        HERE / "g5_npm_lock_check.py",
        r'''        if ch == "\ufeff" and line == 1 and column == 1:''',
        r'''        if ch == "\ufeff":''',
    ),
    (
        "package.json whole-text hidden check skipped",
        HERE / "g5_npm_lock_check.py",
        '''        hidden = _hidden_character(text)
        if hidden:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue''',
        '''        hidden = None if path.name == "package.json" else _hidden_character(text)
        if hidden:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue''',
    ),
    (
        "blank line stops inline lookahead",
        HERE / "g5_npm_lock_check.py",
        r'''                            if following.strip() == "" and "\t" not in following:
                                continue''',
        r'''                            if following.strip() == "":
                                break''',
    ),
    (
        "tab-only line skipped in lookahead",
        HERE / "g5_npm_lock_check.py",
        r'''                            if following.strip() == "" and "\t" not in following:
                                continue''',
        r'''                            if following.strip() == "":
                                continue''',
    ),
    (
        "nested benign run accepted",
        HERE / "g5_npm_lock_check.py",
        '''            if yaml_mode and info and info.get("step") is not None and not info.get("direct"):
                key, _key_indent = _yaml_key(raw)
                if key == "run":''',
        '''            if False:
                key, _key_indent = _yaml_key(raw)
                if key == "run":''',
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
