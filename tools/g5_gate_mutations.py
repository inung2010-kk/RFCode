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
        "package.json scripts not isolated",
        HERE / "g5_npm_lock_check.py",
        '''        if path.name.casefold() == "package.json":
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
        "case-insensitive npm word removed",
        HERE / "g5_npm_lock_check.py",
        '''NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])", re.IGNORECASE)''',
        '''NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])")''',
    ),
    (
        "BOM at file start rejected",
        HERE / "g5_npm_lock_check.py",
        r'''        if codepoint == 0xFEFF and line == 1 and column == 1:''',
        '''        if False:''',
    ),
    (
        "BOM away from start allowed",
        HERE / "g5_npm_lock_check.py",
        r'''        if codepoint == 0xFEFF and line == 1 and column == 1:''',
        r'''        if codepoint == 0xFEFF:''',
    ),
    (
        "package.json whole-text hidden check skipped",
        HERE / "g5_npm_lock_check.py",
        '''        hidden = _hidden_character(text)
        if hidden:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue''',
        '''        hidden = None if path.name.casefold() == "package.json" else _hidden_character(text)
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
    (
        "empty features rejected",
        HERE / "g5_cargo_lock_diff.py",
        '''                elif not features_present:''',
        '''                elif not features:''',
    ),
    (
        "missing features accepted",
        HERE / "g5_cargo_lock_diff.py",
        '''                elif not features_present:''',
        '''                elif False:''',
    ),
    (
        "missing resolve node accepted",
        HERE / "g5_cargo_lock_diff.py",
        '''                if not info.get("registry_resolve_present"):''',
        '''                if False:''',
    ),
    (
        "non-list features accepted",
        HERE / "g5_cargo_lock_diff.py",
        '''            if isinstance(raw_features, list) and all(isinstance(value, str) for value in raw_features):''',
        '''            if True:''',
    ),
    (
        ".github only scanned inside CI dirs",
        HERE / "g5_npm_lock_check.py",
        '''    if any(_is_ci_dir_part(part) for part in rel_parts):
        return True''',
        '''    if False:
        return True''',
    ),
    (
        "shell and mk files not scanned",
        HERE / "g5_npm_lock_check.py",
        '''        or lower.endswith((".sh", ".bash", ".zsh", ".mk", ".ps1", ".fish", ".dockerfile"))''',
        '''        or lower.endswith((".ps1", ".fish", ".dockerfile"))''',
    ),
    (
        "Dockerfile and justfile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''    if lower.startswith(("dockerfile", "containerfile")) or lower in ("justfile", ".justfile", "jenkinsfile"):
        return True''',
        '''    if False:
        return True''',
    ),
    (
        "if step run block allowed",
        HERE / "g5_npm_lock_check.py",
        '''                    elif condition:
                        reason = "step or job has an if: condition"
                    elif invalid:''',
        '''                    elif False:
                        reason = "step or job has an if: condition"
                    elif invalid:''',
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
                                    "step or job has an if: condition",''',
        '''                        if False:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "step or job has an if: condition",''',
    ),
    (
        "control characters accepted",
        HERE / "g5_npm_lock_check.py",
        '''        if codepoint < 0x20 and codepoint != 0x09:''',
        '''        if False:''',
    ),
    (
        "Containerfile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''    if lower.startswith(("dockerfile", "containerfile")) or lower in ("justfile", ".justfile", "jenkinsfile"):''',
        '''    if lower.startswith("dockerfile") or lower in ("justfile", ".justfile", "jenkinsfile"):''',
    ),
    (
        "lowercase makefile not scanned",
        HERE / "g5_npm_lock_check.py",
        '''        or lower in ("makefile", "gnumakefile", ".pre-commit-config.yaml", "action.yml", "action.yaml")''',
        '''        or lower in ("gnumakefile", ".pre-commit-config.yaml", "action.yml", "action.yaml")''',
    ),
    (
        "shebang script not scanned",
        HERE / "g5_npm_lock_check.py",
        '''    if not Path(name).suffix and _has_shebang(real_path):
        return True''',
        '''    if False:
        return True''',
    ),
    (
        "symlink directory accepted",
        HERE / "g5_npm_lock_check.py",
        '''            if path.is_symlink():
                rel_parts = path.relative_to(root).parts
                if any(_is_ci_dir_part(part) for part in rel_parts) or _symlink_target_has_candidate(
                    path, root, rel_parts
                ):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue''',
        '''            if False:
                rel_parts = path.relative_to(root).parts
                if any(_is_ci_dir_part(part) for part in rel_parts) or _symlink_target_has_candidate(
                    path, root, rel_parts
                ):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue''',
    ),
    (
        "symlink file accepted",
        HERE / "g5_npm_lock_check.py",
        '''            if path.is_symlink():
                if _candidate_name(path, root):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue''',
        '''            if False:
                if _candidate_name(path, root):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue''',
    ),
    (
        "Cf characters accepted",
        HERE / "g5_npm_lock_check.py",
        '''        if _in_ranges(codepoint, _FORMAT_TABLE, _FORMAT_STARTS):''',
        '''        if False:''',
    ),
    (
        "same-indent steps rejected",
        HERE / "g5_npm_lock_check.py",
        '''        if steps_indent is not None and (
            indent < steps_indent
            or (indent == steps_indent and not raw.lstrip().startswith("-"))
        ):''',
        '''        if steps_indent is not None and indent <= steps_indent:''',
    ),
    (
        "job if ignored",
        HERE / "g5_npm_lock_check.py",
        '''                if key == "if" or EXPLICIT_IF.match(raw):
                    job_if = True''',
        '''                if False:
                    job_if = True''',
    ),
    (
        "matrix steps accepted",
        HERE / "g5_npm_lock_check.py",
        '''        valid = grand_key == "jobs" and grand_indent == 0''',
        '''        valid = True''',
    ),
    (
        "step shell ignored",
        HERE / "g5_npm_lock_check.py",
        '''            if key == "shell" and not _shell_line_allowed(raw):
                step_invalid[step] = "step has a non-bash shell: override"''',
        '''            if False:
                step_invalid[step] = "step has a non-bash shell: override"''',
    ),
    (
        "job defaults shell ignored",
        HERE / "g5_npm_lock_check.py",
        '''            elif key == "shell" and defaults_run_indent is not None and indent > defaults_run_indent:
                if not _shell_line_allowed(raw):
                    job_shell = True''',
        '''            elif key == "shell" and defaults_run_indent is not None and indent > defaults_run_indent:
                if False:
                    job_shell = True''',
    ),
    (
        "multiple documents accepted",
        HERE / "g5_npm_lock_check.py",
        '''            if starts > 1:
                return "multiple YAML documents are not allowed"''',
        '''            if False:
                return "multiple YAML documents are not allowed"''',
    ),
    (
        "duplicate keys accepted",
        HERE / "g5_npm_lock_check.py",
        '''            if key in scopes[-1][1]:
                return index + 1, key''',
        '''            if False:
                return index + 1, key''',
    ),
    (
        "Hangul fillers accepted",
        HERE / "g5_npm_lock_check.py",
        r'''        if ch in "\u115f\u1160\u3164\uffa0\u2800\u034f":''',
        r'''        if False:''',
    ),
    (
        "variation selectors accepted",
        HERE / "g5_npm_lock_check.py",
        '''        if 0xFE00 <= codepoint <= 0xFE0F or 0xE0100 <= codepoint <= 0xE01EF:''',
        '''        if False:''',
    ),
    (
        "private use accepted",
        HERE / "g5_npm_lock_check.py",
        '''        if _in_ranges(codepoint, _PRIVATE_TABLE, _PRIVATE_STARTS):''',
        '''        if False:''',
    ),
    (
        "unassigned accepted",
        HERE / "g5_npm_lock_check.py",
        '''        if _in_ranges(codepoint, _UNASSIGNED_TABLE, _UNASSIGNED_STARTS):''',
        '''        if False:''',
    ),
    (
        "symlink target not inspected",
        HERE / "g5_npm_lock_check.py",
        '''                if any(_is_ci_dir_part(part) for part in rel_parts) or _symlink_target_has_candidate(
                    path, root, rel_parts
                ):''',
        '''                if any(_is_ci_dir_part(part) for part in rel_parts):''',
    ),
    (
        "unrelated symlinks rejected",
        HERE / "g5_npm_lock_check.py",
        '''                if any(_is_ci_dir_part(part) for part in rel_parts) or _symlink_target_has_candidate(
                    path, root, rel_parts
                ):''',
        '''                if True:''',
    ),
    (
        "workflow defaults shell ignored",
        HERE / "g5_npm_lock_check.py",
        '''                step_job_shell_next = (job_shell or top_shell) if valid else False''',
        '''                step_job_shell_next = job_shell if valid else False''',
    ),
    (
        "compact step if treated as job if",
        HERE / "g5_npm_lock_check.py",
        '''            if not is_item:
                if key == "if" or EXPLICIT_IF.match(raw):
                    job_if = True''',
        '''            if True:
                if key == "if" or EXPLICIT_IF.match(raw):
                    job_if = True''',
    ),
    (
        "nested jobs indent accepted",
        HERE / "g5_npm_lock_check.py",
        '''        valid = grand_key == "jobs" and grand_indent == 0''',
        '''        valid = grand_key == "jobs"''',
    ),
    (
        "runs accepted outside action files",
        HERE / "g5_npm_lock_check.py",
        '''        grand_index, grand_key, grand_indent = _previous_key(lines, content, parent_index, parent_indent)
        valid = grand_key == "jobs" and grand_indent == 0''',
        '''        grand_index, grand_key, grand_indent = _previous_key(lines, content, parent_index, parent_indent)
        valid = grand_key == "jobs" or parent_key == "runs"''',
    ),
    (
        "block scalar content scanned as documents",
        HERE / "g5_npm_lock_check.py",
        '''    for index, raw in enumerate(lines):
        if content[index]:
            continue
        stripped = raw.strip()''',
        '''    for index, raw in enumerate(lines):
        stripped = raw.strip()''',
    ),
    (
        "cargo duplicate nodes accepted",
        HERE / "g5_cargo_lock_diff.py",
        '''            if info.get("duplicate"):''',
        '''            if False:''',
    ),
    (
        "cargo path node fills a registry package",
        HERE / "g5_cargo_lock_diff.py",
        '''                if not info.get("registry_resolve_present"):''',
        '''                if not info.get("resolve_present"):''',
    ),
    (
        "cargo non-string features accepted",
        HERE / "g5_cargo_lock_diff.py",
        '''            if isinstance(raw_features, list) and all(isinstance(value, str) for value in raw_features):''',
        '''            if isinstance(raw_features, list) and True:''',
    ),
    (
        "CI folder casefold removed",
        HERE / "g5_npm_lock_check.py",
        '''    folded = part.casefold()''',
        '''    folded = part''',
    ),
    (
        "explicit YAML key check removed",
        HERE / "g5_npm_lock_check.py",
        '''        if EXPLICIT_KEY.match(raw):
            return index + 1''',
        '''        if False:
            return index + 1''',
    ),
    (
        "previous key guard removed",
        HERE / "g5_npm_lock_check.py",
        '''    if start is None or max_indent is None:
        return None, None, None''',
        '''    if False:
        return None, None, None''',
    ),
    (
        "candidate file name casefold removed",
        HERE / "g5_npm_lock_check.py",
        '''    lower = name.casefold()''',
        '''    lower = name''',
    ),
    (
        ".github evidence casefold restored",
        HERE / "g5_npm_lock_check.py",
        '''            return (bool(parts) and parts[0] == ".github") or path.name in (''',
        '''            return any(part == ".github" for part in parts) or path.name in (''',
    ),
    (
        ".husky evidence casefold restored",
        HERE / "g5_npm_lock_check.py",
        '''        if (bool(parts) and parts[0] == ".husky") or path in shebang_paths:''',
        '''        if any(part == ".husky" for part in parts) or path in shebang_paths:''',
    ),
    (
        "package.json evidence casefold restored",
        HERE / "g5_npm_lock_check.py",
        '''        if path.name == "package.json":''',
        '''        if path.name.casefold() == "package.json":''',
    ),
    (
        "cargo registry source match removed",
        HERE / "g5_cargo_lock_diff.py",
        '''            if _is_registry_source(source) and source != node_source:''',
        '''            if False:''',
    ),
    (
        "escaped quoted key check removed",
        HERE / "g5_npm_lock_check.py",
        '''            if quoted_line is not None:''',
        '''            if False:''',
    ),
    (
        "nested explicit key dashes narrowed",
        HERE / "g5_npm_lock_check.py",
        '''EXPLICIT_KEY = re.compile(r"^\s*(?:-\s+)*\?(?:\s|$)")''',
        '''EXPLICIT_KEY = re.compile(r"^\s*(?:-\s+)?\?(?:\s|$)")''',
    ),
    (
        "cargo unsupported source check removed",
        HERE / "g5_cargo_lock_diff.py",
        '''            if unsupported:
                reasons.append("unsupported non-registry source")''',
        '''            if False:
                reasons.append("unsupported non-registry source")''',
    ),
    (
        "cargo sparse registry not recognized",
        HERE / "g5_cargo_lock_diff.py",
        '''        if ident.startswith(("registry+", "sparse+")):''',
        '''        if ident.startswith("registry+"):''',
    ),
    (
        "step flow subtree check removed",
        HERE / "g5_npm_lock_check.py",
        '''            step_flow_line = _yaml_step_flow_problem(lines, layout)
            if step_flow_line is not None:''',
        '''            step_flow_line = None
            if step_flow_line is not None:''',
    ),
    (
        "step flow subtree filter removed",
        HERE / "g5_npm_lock_check.py",
        '''        info = layout[index]
        if not info or info.get("step") is None:
            continue''',
        '''        info = layout[index] or {"step": 0}
        if not info or info.get("step") is None:
            continue''',
    ),
    (
        "jobs steps runs flow key check removed",
        HERE / "g5_npm_lock_check.py",
        '''            if key in ("steps", "jobs", "runs"):
                return index + 1''',
        '''            if False:
                return index + 1''',
    ),
    (
        "job name flow ancestry removed",
        HERE / "g5_npm_lock_check.py",
        '''            if parents and parents[-1] == "jobs":
                return index + 1''',
        '''            if False:
                return index + 1''',
    ),
    (
        "flow comment line skip removed",
        HERE / "g5_npm_lock_check.py",
        '''    text = raw.lstrip(" \\t")
    if text.startswith("#"):
        return False''',
        '''    text = raw.lstrip(" \\t")
    if False:
        return False''',
    ),
    (
        "quoted key flow parsing removed",
        HERE / "g5_npm_lock_check.py",
        '''    if text[:1] in ("\\"", "'"):''',
        '''    if False:''',
    ),
    (
        "unclosed quoted scalar check removed",
        HERE / "g5_npm_lock_check.py",
        '''            quote_line = _yaml_multiline_quote_line(text.split("\\n"))
            if quote_line is not None:''',
        '''            quote_line = None
            if quote_line is not None:''',
    ),
    (
        "quote after flow comma not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index == 0 or previous in " \\t[{:-":''',
    ),
    (
        "quote after dash not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index == 0 or previous in " \\t[{,:":''',
    ),
    (
        "quote after flow bracket not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index == 0 or previous in " \\t,:-":''',
    ),
    (
        "quote after colon not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index == 0 or previous in " \\t[{,-":''',
    ),
    (
        "quote after tab not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index == 0 or previous in " [{,:-":''',
    ),
    (
        "quote at line start not a start",
        HERE / "g5_npm_lock_check.py",
        '''            if index == 0 or (previous and previous in " \\t[{,:-"):''',
        '''            if index > 0 and previous in " \\t[{,:-":''',
    ),
    (
        "next-line dash loop narrowed",
        HERE / "g5_npm_lock_check.py",
        '''        while text[:1] == "-" and (len(text) == 1 or text[1].isspace()):
            text = text[1:].lstrip(" \\t")
            if not text or text.startswith("#"):
                return False''',
        '''        if text[:1] == "-" and (len(text) == 1 or text[1].isspace()):
            text = text[1:].lstrip(" \\t")
            if not text or text.startswith("#"):
                return False''',
    ),
    (
        "flow mid-key quote hides the flow start",
        HERE / "g5_npm_lock_check.py",
        '''    index = 0
    while index < length:
        ch = text[index]
        if ch == ":" and (index + 1 == length or text[index + 1] in " \\t"):''',
        '''    index = 0
    while index < length:
        ch = text[index]
        if ch in "\\"'":
            return False
        if ch == ":" and (index + 1 == length or text[index + 1] in " \\t"):''',
    ),
    (
        "flow colon separator ignores following space",
        HERE / "g5_npm_lock_check.py",
        '''        if ch == ":" and (index + 1 == length or text[index + 1] in " \\t"):''',
        '''        if ch == ":":''',
    ),
    (
        "meta characters anywhere restored",
        HERE / "g5_npm_lock_check.py",
        '''        if expect_value:''',
        '''        if True:''',
    ),
    (
        "workflow defaults flow check removed",
        HERE / "g5_npm_lock_check.py",
        '''            if _flow_value_start(nested_raw) or _next_line_starts_flow(lines, content, line_index):
                return True''',
        '''            if False:
                return True''',
    ),
    (
        "job defaults flow check removed",
        HERE / "g5_npm_lock_check.py",
        '''            if _flow_value_start(raw) or _next_line_starts_flow(lines, content, line_index):
                job_shell = True''',
        '''            if False:
                job_shell = True''',
    ),
    (
        "meta comma continuation removed",
        HERE / "g5_npm_lock_check.py",
        '''        if ch == "," and flow_depth:
            index += 1
            expect_value = True
            continue
        if flow_depth and ch in "]}":''',
        '''        if False:
            index += 1
            expect_value = True
            continue
        if flow_depth and ch in "]}":''',
    ),
    (
        "scalar continuation check removed",
        HERE / "g5_npm_lock_check.py",
        '''            continuation_line = _yaml_scalar_continuation_line(text.split("\\n"))
            if continuation_line is not None:''',
        '''            continuation_line = None
            if continuation_line is not None:''',
    ),
    (
        "meta comma outside flow restored",
        HERE / "g5_npm_lock_check.py",
        '''        if ch == "," and flow_depth:
            index += 1
            expect_value = True
            continue
        if flow_depth and ch in "]}":''',
        '''        if ch == ",":
            index += 1
            expect_value = True
            continue
        if flow_depth and ch in "]}":''',
    ),
    (
        "meta flow depth not carried",
        HERE / "g5_npm_lock_check.py",
        '''        ch, column, flow_depth = _line_meta_character(raw, flow_depth)''',
        '''        ch, column, _depth = _line_meta_character(raw, 0)''',
    ),
    (
        "quoted key colon value start narrowed",
        HERE / "g5_npm_lock_check.py",
        '''                if probe < length and text[probe] == ":":''',
        '''                if probe > index and text[probe] == ":":''',
    ),
    (
        "block scalar content meta check restored",
        HERE / "g5_npm_lock_check.py",
        '''    for index, raw in enumerate(lines):
        if content[index]:
            continue
        ch, column, flow_depth = _line_meta_character(raw, flow_depth)''',
        '''    for index, raw in enumerate(lines):
        if False:
            continue
        ch, column, flow_depth = _line_meta_character(raw, flow_depth)''',
    ),
    (
        "cargo lock source comparison removed",
        HERE / "g5_cargo_lock_diff.py",
        '''            if lock_source and meta_source and lock_source != meta_source:''',
        '''            if False:''',
    ),
    (
        "cargo sparse registry helper narrowed",
        HERE / "g5_cargo_lock_diff.py",
        '''def _is_registry_source(source):
    return isinstance(source, str) and source.startswith(("registry+", "sparse+"))''',
        '''def _is_registry_source(source):
    return isinstance(source, str) and source.startswith("registry+")''',
    ),
    (
        "startup env denylist removed",
        HERE / "g5_npm_lock_check.py",
        '''    if folded in ENV_STARTUP_NAMES or folded.startswith(ENV_STARTUP_PREFIXES):
        return "environment variable changes process startup: " + name''',
        '''    if False:
        return "environment variable changes process startup: " + name''',
    ),
    (
        "startup env name casing ignored",
        HERE / "g5_npm_lock_check.py",
        '''    folded = name.casefold()''',
        '''    folded = name''',
    ),
    (
        "env non-mapping check removed",
        HERE / "g5_npm_lock_check.py",
        '''    if value:
        return "env value must be a plain block mapping"''',
        '''    if False:
        return "env value must be a plain block mapping"''',
    ),
    (
        "NODE_OPTIONS danger check removed",
        HERE / "g5_npm_lock_check.py",
        '''        if "${{" in value or "\\\\" in value or ENV_NODE_OPTIONS_DANGER.search(value):''',
        '''        if False:''',
    ),
    (
        "step env level detection removed",
        HERE / "g5_npm_lock_check.py",
        '''        is_step_env = "steps" in parents''',
        '''        is_step_env = False''',
    ),
    (
        "shell continuation rule removed",
        HERE / "g5_npm_lock_check.py",
        '''        if key == "shell" and any(
            parent in ("steps", "runs", "defaults") for parent in parents
        ):''',
        '''        if False and key == "shell" and any(
            parent in ("steps", "runs", "defaults") for parent in parents
        ):''',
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
