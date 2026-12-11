#!/usr/bin/env python3
"""G5-1 npm transitive lock gate (stdlib only).

Checks every resolved direct/transitive/optional package in package-lock.json
against the baseline. New or changed resolutions must have registry metadata:
published >= 168h ago, not deprecated, no advisory, integrity match, no
preinstall/install/postinstall script, and a license.

A missing lock file or missing baseline is INCOMPLETE (exit 2), never an empty
PASS. Registry reads are GET-only and can be cached for offline rechecks. This
tool never installs packages and never runs lifecycle scripts.

Usage examples:
  python3 tools/g5_npm_lock_check.py --lock apps/desktop/ui/package-lock.json \
      --baseline records/package-lock.before.json --cache-dir .g5-npm-cache
  python3 tools/g5_npm_lock_check.py --self-test
"""
import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time
import unicodedata
import urllib.parse
import urllib.request

AGE_SECONDS = 168 * 60 * 60
SCRIPT_KEYS = ("preinstall", "install", "postinstall")
REGISTRY = "https://registry.npmjs.org/"
NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])", re.IGNORECASE)
IGNORE_SCRIPTS_WORD = re.compile(r"(?<!\w)ignore-scripts(?!\w)", re.IGNORECASE)
BARE_INSTALL_LINE = "npm ci --ignore-scripts"
INLINE_INSTALL_LINE = "run: npm ci --ignore-scripts"
INSTALL_EVIDENCE_LINES = (BARE_INSTALL_LINE, INLINE_INSTALL_LINE)
YAML_CACHE_LINE = "cache: npm"
RUN_LITERAL_HEADER = re.compile(r"^(\s*)(?:-\s+)?run:[ ]+\|[ ]*$")
YAML_BLOCK_HEADER = re.compile(
    r"^(\s*)(?:-\s+)?(?:\"([^\"]+)\"|'([^']+)'|([A-Za-z0-9_.-]+))\s*:\s*([>|&*!].*)$"
)
EXPLICIT_IF = re.compile(r"^\s*(?:-\s+)?\?\s*if\b")
CI_DIR_NAMES = (".github", ".circleci", ".buildkite", ".husky", ".devcontainer", ".gitlab")
CI_FILE_NAMES = {
    ".gitlab-ci.yml",
    ".travis.yml",
    "appveyor.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    ".drone.yml",
    ".woodpecker.yml",
    ".cirrus.yml",
    "cloudbuild.yaml",
    "jenkinsfile",
}



def _load(path):
    with open(path, "r", encoding="utf-8") as fh:
        return json.load(fh)


def _safe_key(name, version):
    return urllib.parse.quote(name, safe="@") + "@" + urllib.parse.quote(version, safe=".")


def _cache_path(cache_dir, name, version):
    return Path(cache_dir) / (_safe_key(name, version) + ".json")


def _registry_meta(name, version, cache_dir, fetch):
    key = _safe_key(name, version)
    if cache_dir:
        path = _cache_path(cache_dir, name, version)
        if path.is_file():
            return _load(path), "cache", hashlib.sha256(path.read_bytes()).hexdigest()
    if not fetch:
        return None, "missing", None
    url = REGISTRY + urllib.parse.quote(name, safe="")
    request = urllib.request.Request(url, method="GET", headers={"Accept": "application/json"})
    with urllib.request.urlopen(request, timeout=20) as response:  # GET only
        packument = json.loads(response.read().decode("utf-8"))
    data = dict((packument.get("versions") or {}).get(version) or {})
    if not data:
        return None, "missing", None
    data.setdefault("published", (packument.get("time") or {}).get(version))
    data["license"] = data.get("license") or packument.get("license")
    if cache_dir:
        path = _cache_path(cache_dir, name, version)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(data, sort_keys=True), encoding="utf-8")
    cache_sha = None
    if cache_dir:
        cache_sha = hashlib.sha256(path.read_bytes()).hexdigest()
    return data, "network", cache_sha


def _published_seconds(meta, now):
    value = meta.get("published")
    if not value and isinstance(meta.get("time"), str):
        value = meta["time"]
    if not value and isinstance(meta.get("time"), dict):
        value = meta["time"].get(meta.get("version", ""))
    if not isinstance(value, str):
        return None
    text = value.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    try:
        parsed = datetime.fromisoformat(text)
    except ValueError:
        return None
    if parsed.tzinfo is None:
        return None
    return int(parsed.timestamp())


def _entry_name(path_key, payload):
    name = payload.get("name")
    if name:
        return name
    marker = "node_modules/"
    if marker in path_key:
        tail = path_key.split(marker)[-1]
        parts = tail.split("/")
        if parts and parts[0].startswith("@"):
            return "/".join(parts[:2])
        return parts[0]
    return path_key or "(root)"


def _entries(lock):
    packages = lock.get("packages")
    if not isinstance(packages, dict):
        raise ValueError("package-lock has no packages map (lockfile v2/v3 required)")
    root = packages.get("", {})
    direct = set()
    for field in ("dependencies", "devDependencies", "optionalDependencies"):
        value = root.get(field)
        if isinstance(value, dict):
            direct.update(value)
    result = {}
    for path_key, payload in packages.items():
        if not isinstance(payload, dict) or path_key == "":
            continue
        name = _entry_name(path_key, payload)
        version = payload.get("version")
        if not isinstance(version, str):
            continue
        result[path_key] = {
            "path": path_key,
            "name": name,
            "version": version,
            "resolved": payload.get("resolved"),
            "integrity": payload.get("integrity"),
            "direct": name in direct,
            "optional": bool(payload.get("optional")) or "optionalDependencies" in payload,
            "inBundle": bool(payload.get("inBundle")),
            "bundleDependencies": payload.get("bundleDependencies") or payload.get("bundledDependencies") or [],
            "os": payload.get("os") or [],
        }
    return result


def _diff(before, after):
    added, changed, unchanged = [], [], 0
    for key, entry in after.items():
        old = before.get(key)
        if old is None:
            added.append(entry)
        elif (old.get("name"), old.get("version"), old.get("resolved"), old.get("integrity")) != (
            entry.get("name"),
            entry.get("version"),
            entry.get("resolved"),
            entry.get("integrity"),
        ):
            changed.append(entry)
        else:
            unchanged += 1
    return added, changed, unchanged


def _check_entry(entry, meta, now, campaign_advisory=None, bundle_ok=False, lifecycle_ok=False):
    reasons = []
    if not meta:
        return ["registry metadata missing"], None
    version = meta.get("version")
    if version and version != entry["version"]:
        reasons.append("metadata version mismatch")
    published = _published_seconds(meta, now)
    age_hours = None
    if published is None:
        reasons.append("published time missing")
    else:
        age = now - published
        age_hours = round(age / 3600.0, 1)
        if age < AGE_SECONDS:
            reasons.append("younger than 168h")
    if meta.get("deprecated"):
        reasons.append("deprecated")
    advisories = meta.get("advisories")
    if campaign_advisory is None:
        reasons.append("advisory source missing")
    elif campaign_advisory or (isinstance(advisories, list) and advisories) or (isinstance(advisories, dict) and advisories):
        reasons.append("advisory")
    scripts = meta.get("scripts")
    lifecycle = bool(meta.get("hasInstallScript"))
    if isinstance(scripts, dict):
        lifecycle = lifecycle or any(scripts.get(key) for key in SCRIPT_KEYS)
    if lifecycle and not lifecycle_ok:
        reasons.append("lifecycle script")
    if not meta.get("license"):
        reasons.append("license missing")
    if not bundle_ok:
        dist = meta.get("dist") if isinstance(meta.get("dist"), dict) else {}
        expected = dist.get("integrity")
        if expected and entry.get("integrity") != expected:
            reasons.append("integrity mismatch")
        if not entry.get("integrity"):
            reasons.append("lock integrity missing")
        if not expected:
            reasons.append("registry integrity missing")
        resolved = entry.get("resolved")
        if not isinstance(resolved, str) or not resolved.startswith(REGISTRY):
            reasons.append("non-registry resolved")
    return reasons, age_hours


def _bundle_parent(entry, after, cache_dir, fetch):
    if not entry.get("inBundle"):
        return None, ["inBundle missing"]
    marker = "/node_modules/"
    pos = entry["path"].rfind(marker)
    if pos <= 0:
        return None, ["inBundle path is not nested"]
    parent = after.get(entry["path"][:pos])
    if not parent:
        return None, ["inBundle parent missing"]
    if not parent.get("integrity") or not isinstance(parent.get("resolved"), str) or not parent["resolved"].startswith(REGISTRY):
        return None, ["inBundle parent integrity missing"]
    meta, _source, _cache = _registry_meta(parent["name"], parent["version"], cache_dir, fetch)
    if not meta:
        return None, ["inBundle parent metadata missing"]
    expected = (meta.get("dist") or {}).get("integrity")
    if not expected or expected != parent.get("integrity"):
        return None, ["inBundle parent integrity mismatch"]
    if "bundleDependencies" in meta:
        declared_value = meta.get("bundleDependencies")
    elif "bundledDependencies" in meta:
        declared_value = meta.get("bundledDependencies")
    else:
        declared_value = parent.get("bundleDependencies")
    if declared_value is True:
        # npm allows true: every entry in the parent manifest's dependencies is bundled.
        deps = meta.get("dependencies") or parent.get("dependencies") or {}
        declared = set(deps) if isinstance(deps, dict) else set(deps)
    elif isinstance(declared_value, str):
        declared = {declared_value}
    elif isinstance(declared_value, (list, tuple, set)):
        declared = {str(value) for value in declared_value}
    else:
        declared = set()
    if entry["name"] not in declared:
        return None, ["inBundle child not declared by parent"]
    return parent, []


def _npmrc_values(path):
    values = {}
    if not Path(path).is_file():
        return values
    for raw in Path(path).read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if not line or line[0] in "#;":
            continue
        line = re.split(r"\s+[#;]", line, 1)[0].strip()
        if "=" in line:
            key, value = line.split("=", 1)
        else:
            continue
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
            value = value[1:-1]
        values[key.strip().lower()] = value
    return values


def _allowed_install_line(raw):
    """Return the exact install-evidence command for a line, else None.

    Only the lowercase forms are proof. Leading/trailing whitespace and one
    YAML list marker are ignored; case variants, quotes, comments, extra
    options and connectors are findings.
    """
    line = raw.strip()
    if line[:1] == "-" and (len(line) == 1 or line[1].isspace()):
        line = line[1:].strip()
    if line in INSTALL_EVIDENCE_LINES:
        return line
    return None


def _leading_indent(line):
    if line.startswith("\t"):
        return 10 ** 6
    return len(line) - len(line.lstrip(" "))


def _hidden_character(text):
    """Return (char, line, column) for a forbidden character, else None.

    CR, replacement characters, non-ASCII whitespace and control characters
    other than space, tab and LF are rejected. The text is never normalized.
    """
    line = 1
    column = 1
    for ch in text:
        if ch == "\n":
            line += 1
            column = 1
            continue
        if ch == "\r" or ch == "\ufffd":
            return ch, line, column
        if ch == "\ufeff" and line == 1 and column == 1:
            column += 1
            continue
        if ch in "\u115f\u1160\u3164\uffa0\u2800\u034f":
            return ch, line, column
        if "\ufe00" <= ch <= "\ufe0f" or "\U000e0100" <= ch <= "\U000e01ef":
            return ch, line, column
        if ch not in (" ", "\t") and (
            ch.isspace() or unicodedata.category(ch) in ("Cc", "Cf", "Co", "Cn")
        ):
            return ch, line, column
        column += 1
    return None


def _yaml_meta_character(text):
    """Return (char, line, column) for the first YAML anchor, alias or tag."""
    line = 1
    column = 1
    for ch in text:
        if ch == "\n":
            line += 1
            column = 1
            continue
        if ch in "&*!":
            return ch, line, column
        column += 1
    return None


def _yaml_key(raw):
    """Return (key, key column) for a YAML mapping key line, else (None, None)."""
    match = re.match(
        r"^\s*(?:-\s+)?(?:\"([^\"]+)\"|'([^']+)'|([A-Za-z0-9_.-]+))\s*:",
        raw,
    )
    if not match:
        return None, None
    for group in (1, 2, 3):
        if match.group(group) is not None:
            return match.group(group), match.start(group)
    return None, None


def _yaml_block_content(lines):
    content = [False] * len(lines)
    block_indent = None
    for index, raw in enumerate(lines):
        if block_indent is not None:
            if raw.strip() == "" or _leading_indent(raw) > block_indent:
                content[index] = True
                continue
            block_indent = None
        if YAML_BLOCK_HEADER.match(raw):
            _, key_indent = _yaml_key(raw)
            block_indent = key_indent if key_indent is not None else _leading_indent(raw)
    return content


def _previous_key(lines, content, start, max_indent):
    for index in range(start - 1, -1, -1):
        if content[index]:
            continue
        raw = lines[index]
        if not raw.strip():
            continue
        indent = _leading_indent(raw)
        if indent >= max_indent:
            continue
        key, _ = _yaml_key(raw)
        if key is not None:
            return index, key, indent
    return None, None, None


def _steps_block_context(lines, content, index, steps_indent):
    parent_index, parent_key, parent_indent = _previous_key(lines, content, index, steps_indent)
    if parent_key == "runs":
        valid = True
        job_indent = parent_indent
    else:
        grand_index, grand_key, grand_indent = _previous_key(lines, content, parent_index, parent_indent)
        valid = grand_key == "jobs"
        job_indent = parent_indent
    if not valid:
        return False, False, False
    job_if = False
    job_shell = False
    defaults_indent = None
    defaults_run_indent = None
    for line_index in range(parent_index + 1, len(lines)):
        if content[line_index]:
            continue
        raw = lines[line_index]
        if not raw.strip():
            continue
        indent = _leading_indent(raw)
        if indent <= job_indent:
            break
        key, _ = _yaml_key(raw)
        if indent == steps_indent:
            if key == "if" or EXPLICIT_IF.match(raw):
                job_if = True
            if key == "defaults":
                defaults_indent = indent
                defaults_run_indent = None
            elif key == "steps" or (key is not None and key != "if"):
                defaults_indent = None
                defaults_run_indent = None
        elif defaults_indent is not None and indent > defaults_indent:
            if key == "run":
                defaults_run_indent = indent
            elif key == "shell" and defaults_run_indent is not None and indent > defaults_run_indent:
                job_shell = True
    return True, job_if, job_shell


def _yaml_document_problem(text):
    starts = 0
    seen_content = False
    for raw in text.split("\n"):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if stripped == "---" or stripped.startswith("--- #"):
            if seen_content:
                return "multiple YAML documents are not allowed"
            starts += 1
            if starts > 1:
                return "multiple YAML documents are not allowed"
            continue
        if stripped == "..." or stripped.startswith("... #"):
            return "multiple YAML documents are not allowed"
        seen_content = True
    return None


def _yaml_duplicate_key(lines):
    content = _yaml_block_content(lines)
    scopes = []
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = _leading_indent(raw)
        stripped = raw.lstrip()
        if stripped.startswith("-"):
            while scopes and scopes[-1][0] > indent:
                scopes.pop()
            key, key_indent = _yaml_key(raw)
            if key is not None:
                while scopes and scopes[-1][0] >= key_indent:
                    scopes.pop()
                scopes.append((key_indent, {key}))
            if YAML_BLOCK_HEADER.match(raw):
                _, header_indent = _yaml_key(raw)
                content[index] = False
            continue
        key, key_indent = _yaml_key(raw)
        if key is None:
            continue
        while scopes and scopes[-1][0] > key_indent:
            scopes.pop()
        if scopes and scopes[-1][0] == key_indent:
            if key in scopes[-1][1]:
                return index + 1, key
            scopes[-1][1].add(key)
        else:
            scopes.append((key_indent, {key}))
    return None, None


def _yaml_step_layout(lines):
    """Return layout, if flags, invalid reasons and job flags for CI YAML."""
    layout = [None] * len(lines)
    content = _yaml_block_content(lines)
    step_if = {}
    step_invalid = {}
    step_job_if = {}
    step_job_shell = {}
    step_keys = {}
    steps_indent = None
    step_id = None
    step_indent = None
    step_key_indent = None
    counter = 0
    step_job_if_next = False
    step_job_shell_next = False

    def note_key(step, key, raw):
        if key is not None:
            if key in step_keys[step]:
                step_invalid[step] = "duplicate key in step: " + key
            step_keys[step].add(key)
            if key == "if":
                step_if[step] = True
            if key == "shell":
                step_invalid[step] = "step has a shell: override"
        elif EXPLICIT_IF.match(raw):
            step_if[step] = True

    for index, raw in enumerate(lines):
        if content[index]:
            continue
        if not raw.strip():
            continue
        indent = _leading_indent(raw)
        if steps_indent is not None and (
            indent < steps_indent
            or (indent == steps_indent and not raw.lstrip().startswith("-"))
        ):
            steps_indent = None
            step_id = None
            step_indent = None
            step_key_indent = None
        if steps_indent is None:
            steps_match = re.match(
                r"^(\s*)(?:-\s+)?(?:\"steps\"|'steps'|steps)\s*:\s*(?:#.*)?$",
                raw,
            )
            if steps_match:
                candidate_indent = len(steps_match.group(1))
                valid, job_if, job_shell = _steps_block_context(lines, content, index, candidate_indent)
                step_job_if_next = job_if if valid else False
                step_job_shell_next = job_shell if valid else False
                if valid:
                    steps_indent = candidate_indent
                continue
        if steps_indent is not None and indent >= steps_indent:
            is_dash = raw.lstrip().startswith("-") and indent >= steps_indent
            if is_dash and (step_id is None or indent == step_indent):
                counter += 1
                step_id = counter
                step_indent = indent
                key, key_indent = _yaml_key(raw)
                step_key_indent = key_indent
                step_keys[step_id] = set()
                step_invalid[step_id] = None
                step_job_if[step_id] = step_job_if_next
                step_job_shell[step_id] = step_job_shell_next
                step_if[step_id] = key == "if"
                note_key(step_id, key, raw)
                layout[index] = {"step": step_id, "direct": key is not None, "key": key}
            elif step_id is not None:
                if step_key_indent is None:
                    if raw.lstrip().startswith("#"):
                        continue
                    if indent > step_indent:
                        step_key_indent = indent
                key, key_indent = _yaml_key(raw)
                if step_key_indent is not None and indent == step_key_indent:
                    layout[index] = {"step": step_id, "direct": True, "key": key}
                    note_key(step_id, key, raw)
                elif step_key_indent is not None and indent > step_key_indent:
                    layout[index] = {"step": step_id, "direct": False, "key": key}
                elif step_key_indent is not None and indent > step_indent:
                    layout[index] = {"step": step_id, "direct": False, "key": key, "ambiguous": True}
                else:
                    layout[index] = {"step": step_id, "direct": False, "key": None, "ambiguous": True}
            if YAML_BLOCK_HEADER.match(raw):
                _, key_indent = _yaml_key(raw)
                if key_indent is not None:
                    # Block content is already marked with content[]; keep layout
                    # on the header line only.
                    pass
            continue
    return layout, step_if, step_invalid, step_job_if, step_job_shell


def _has_shebang(path):
    try:
        with path.open("rb") as handle:
            return handle.read(2) == b"#!"
    except OSError:
        return False


def _candidate_name(path, root):
    name = path.name
    lower = name.lower()
    rel_parts = path.relative_to(root).parts
    if any(part in CI_DIR_NAMES for part in rel_parts[:-1]):
        return True
    if (
        name == "package.json"
        or lower in ("makefile", "gnumakefile", ".pre-commit-config.yaml")
        or lower.startswith("makefile.")
        or (lower.startswith("compose") and lower.endswith((".yml", ".yaml")))
        or lower.startswith("docker-compose")
        or lower.endswith((".sh", ".bash", ".zsh", ".mk", ".ps1", ".fish", ".dockerfile"))
    ):
        return True
    if lower.startswith(("dockerfile", "containerfile")) or lower in ("justfile", ".justfile", "jenkinsfile"):
        return True
    if lower.startswith("taskfile.") or lower in CI_FILE_NAMES:
        return True
    if lower in (
        ".bashrc",
        ".bash_profile",
        ".zshrc",
        ".zprofile",
        ".zshenv",
        ".profile",
        ".envrc",
    ):
        return True
    if lower.startswith(("lefthook", ".lefthook")) and lower.endswith((".yml", ".yaml", ".json", ".toml")):
        return True
    if not path.suffix and _has_shebang(path):
        return True
    return False


def _symlink_target_has_candidate(path):
    """Return True when a linked directory reaches a scanned file."""
    if not path.exists():
        return False
    seen = 0
    for dirpath, dirnames, filenames in os.walk(path, followlinks=False):
        current = Path(dirpath)
        depth = len(current.relative_to(path).parts)
        seen += len(dirnames) + len(filenames)
        if seen > 5000 or depth > 10:
            return True
        dirnames[:] = [
            name
            for name in dirnames
            if name not in (".git", "node_modules", "target", "dist", "build", ".venv", "venv")
            and not (current / name).is_symlink()
        ]
        for name in filenames:
            candidate = current / name
            if _candidate_name(candidate, path):
                return True
    return False


def _finding(path, root, line, reason, command=None, character=None, script=None):
    item = {
        "path": path.relative_to(root).as_posix(),
        "line": line,
        "reason": reason,
    }
    if command is not None:
        item["command"] = command.strip()
    if character is not None:
        item["character"] = "U+%04X" % ord(character)
    if script is not None:
        item["script"] = script
    return item


def _install_evidence(repo_root):
    """Fail-closed exact-line scan for npm install evidence.

    A line is evidence only when it is exactly ``npm ci --ignore-scripts`` in a
    scanned shell script, Makefile, justfile or package.json script, inside an
    exact ``run: |`` block in CI YAML, or the exact inline
    ``run: npm ci --ignore-scripts`` whose next non-empty line is not more
    indented than the run key. Every other npm or ignore-scripts line is a
    finding. YAML anchors, aliases and tags fail the whole file, as do CR,
    non-ASCII whitespace and control characters. Word detection is
    case-insensitive; the allowed lines themselves are lowercase only.
    """
    root = Path(repo_root)
    evidence, forbidden = [], []
    shebang_paths = set()

    def yaml_mode_for(path):
        lower = path.name.lower()
        if not lower.endswith((".yml", ".yaml")):
            return False
        parts = path.relative_to(root).parts[:-1]
        return any(part in CI_DIR_NAMES for part in parts) or lower in CI_FILE_NAMES

    def evidence_allowed_for(path, yaml_mode):
        if yaml_mode:
            return ".github" in path.relative_to(root).parts
        parts = path.relative_to(root).parts
        if ".husky" in parts or path in shebang_paths:
            return True
        lower = path.name.lower()
        if lower.endswith((".sh", ".bash", ".zsh", ".mk", ".ps1", ".fish")):
            return True
        if lower in ("makefile", "gnumakefile") or lower.startswith("makefile."):
            return True
        if lower in ("justfile", ".justfile") or lower.startswith("taskfile."):
            return True
        if path.name == "package.json":
            return True
        return lower in (
            ".bashrc",
            ".bash_profile",
            ".zshrc",
            ".zprofile",
            ".zshenv",
            ".profile",
            ".envrc",
        )

    def scan_lines(path, text, script=None, yaml_mode=False, evidence_allowed=True):
        lines = text.split("\n")
        if yaml_mode:
            layout, step_if, step_invalid, step_job_if, step_job_shell = _yaml_step_layout(lines)
        else:
            layout = [None] * len(lines)
            step_if, step_invalid, step_job_if, step_job_shell = {}, {}, {}, {}
        block_kind = None
        block_indent = 0
        with_indent = None

        def step_flags(info):
            if not info or info.get("step") is None:
                return False, None
            step = info["step"]
            condition = bool(step_if.get(step) or step_job_if.get(step))
            invalid = step_invalid.get(step)
            if invalid is None and step_job_shell.get(step):
                invalid = "job sets a defaults.run.shell override"
            return condition, invalid

        for index, raw in enumerate(lines):
            line_number = index + 1
            info = layout[index]
            if block_kind is not None:
                if raw.strip() == "":
                    continue
                if _leading_indent(raw) > block_indent:
                    if block_kind == "run":
                        if raw.strip() == BARE_INSTALL_LINE:
                            if evidence_allowed:
                                evidence.append(
                                    {
                                        "path": path.relative_to(root).as_posix(),
                                        "line": line_number,
                                        "command": BARE_INSTALL_LINE,
                                    }
                                )
                            else:
                                forbidden.append(
                                    _finding(
                                        path,
                                        root,
                                        line_number,
                                        "install line is not in an executable scan target",
                                        raw,
                                        script=script,
                                    )
                                )
                        elif NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "npm inside a run block is not the exact install line",
                                    raw,
                                    script=script,
                                )
                            )
                    elif NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line_number,
                                "npm inside a non-run YAML block",
                                raw,
                                script=script,
                            )
                        )
                    continue
                block_kind = None

            if yaml_mode:
                indent = _leading_indent(raw)
                if with_indent is not None and raw.strip() and indent <= with_indent:
                    with_indent = None
                with_match = re.match(r"^(\s*)(?:-\s+)?(?:\"with\"|'with'|with)\s*:\s*(?:#.*)?$", raw)
                if with_match:
                    with_indent = len(with_match.group(1))
                header = RUN_LITERAL_HEADER.match(raw)
                if header:
                    key_match = re.search(r"(?<![\w-])run(?![\w-])", raw)
                    key_indent = key_match.start() if key_match else len(header.group(1))
                    direct = bool(info and info.get("step") is not None and info.get("direct") and info.get("key") == "run")
                    condition, invalid = step_flags(info)
                    if with_indent is not None and len(header.group(1)) > with_indent:
                        reason = "run block under with: is not executable evidence"
                    elif not direct:
                        reason = "run block is not a direct step key"
                    elif condition:
                        reason = "step or job has an if: condition"
                    elif invalid:
                        reason = invalid
                    else:
                        reason = None
                    if reason:
                        forbidden.append(
                            _finding(path, root, line_number, reason, raw, script=script)
                        )
                        block_kind = "other"
                    else:
                        block_kind = "run"
                    block_indent = key_indent
                    continue
                block = YAML_BLOCK_HEADER.match(raw)
                if block:
                    key = block.group(2) or block.group(3) or block.group(4) or ""
                    value = block.group(5)
                    _, key_indent = _yaml_key(raw)
                    block_indent = key_indent if key_indent is not None else len(block.group(1))
                    direct = bool(info and info.get("step") is not None and info.get("direct") and info.get("key") == "run")
                    condition, invalid = step_flags(info)
                    if key == "run":
                        if not direct:
                            reason = "run block is not a direct step key"
                        elif condition:
                            reason = "step or job has an if: condition"
                        elif invalid:
                            reason = invalid
                        else:
                            reason = "run block header must be exactly run: |"
                        forbidden.append(
                            _finding(path, root, line_number, reason, raw, script=script)
                        )
                    elif with_indent is not None and block_indent > with_indent and value.startswith(">"):
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line_number,
                                "folded block under with: is not allowed",
                                raw,
                                script=script,
                            )
                        )
                    block_kind = "other"
                    continue

            if yaml_mode and info and info.get("step") is not None and not info.get("direct"):
                key, _key_indent = _yaml_key(raw)
                if key == "run":
                    forbidden.append(
                        _finding(
                            path,
                            root,
                            line_number,
                            "run is not a direct step key",
                            raw,
                            script=script,
                        )
                    )
                    continue

            if yaml_mode and raw.strip() == YAML_CACHE_LINE:
                continue
            command = _allowed_install_line(raw)
            if command:
                if not evidence_allowed:
                    continue
                if yaml_mode:
                    if command == INLINE_INSTALL_LINE:
                        direct = bool(info and info.get("step") is not None and info.get("direct") and info.get("key") == "run")
                        condition, invalid = step_flags(info)
                        if not direct:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "inline run is not a direct step key",
                                    raw,
                                    script=script,
                                )
                            )
                            continue
                        if condition:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "step or job has an if: condition",
                                    raw,
                                    script=script,
                                )
                            )
                            continue
                        if invalid:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    invalid,
                                    raw,
                                    script=script,
                                )
                            )
                            continue
                        if with_indent is not None and _leading_indent(raw) > with_indent:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "inline run under with: is not executable evidence",
                                    raw,
                                    script=script,
                                )
                            )
                            continue
                        key_match = re.search(r"(?<![\w-])run(?![\w-])", raw)
                        key_indent = key_match.start() if key_match else _leading_indent(raw)
                        next_indent = None
                        for following in lines[index + 1 :]:
                            if following.strip() == "" and "\t" not in following:
                                continue
                            next_indent = _leading_indent(following)
                            break
                        if next_indent is not None and next_indent > key_indent:
                            forbidden.append(
                                _finding(
                                    path,
                                    root,
                                    line_number,
                                    "inline run line continues on a more indented line",
                                    raw,
                                    script=script,
                                )
                            )
                        else:
                            evidence.append(
                                {
                                    "path": path.relative_to(root).as_posix(),
                                    "line": line_number,
                                    "command": INLINE_INSTALL_LINE,
                                }
                            )
                    else:
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line_number,
                                "bare install line is only evidence inside run: |",
                                raw,
                                script=script,
                            )
                        )
                elif raw.strip() == BARE_INSTALL_LINE:
                    evidence.append(
                        {
                            "path": path.relative_to(root).as_posix(),
                            "line": line_number,
                            "command": BARE_INSTALL_LINE,
                        }
                    )
                else:
                    forbidden.append(
                        _finding(
                            path,
                            root,
                            line_number,
                            "run: form is not executable in this file",
                            raw,
                            script=script,
                        )
                    )
                continue
            if NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(
                    _finding(
                        path,
                        root,
                        line_number,
                        "line is not an exact allowed install line",
                        raw,
                        script=script,
                    )
                )

    candidates = set()
    for dirpath, dirnames, filenames in os.walk(root):
        current = Path(dirpath)
        kept_dirs = []
        for name in dirnames:
            path = current / name
            if path.is_symlink():
                if _candidate_name(path, root) or _symlink_target_has_candidate(path):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue
            kept_dirs.append(name)
        dirnames[:] = [
            name
            for name in kept_dirs
            if name not in (".git", "node_modules", "target", "dist", "build", ".venv", "venv")
        ]
        rel_parts = current.relative_to(root).parts
        for name in filenames:
            path = current / name
            if path.is_symlink():
                if _candidate_name(path, root):
                    forbidden.append(_finding(path, root, 1, "symbolic link reaches a scanned file"))
                continue
            if not _candidate_name(path, root):
                continue
            candidates.add(path)
            if not path.suffix and _has_shebang(path):
                shebang_paths.add(path)
    for path in sorted(candidates):
        try:
            with path.open("r", encoding="utf-8", errors="replace", newline="") as handle:
                text = handle.read()
        except OSError:
            continue
        yaml_mode = yaml_mode_for(path)
        hidden = _hidden_character(text)
        if hidden:
            ch, line, _column = hidden
            forbidden.append(_finding(path, root, line, "hidden or control character", character=ch))
            continue
        if text.startswith("\ufeff"):
            text = text[1:]
        if yaml_mode:
            document_problem = _yaml_document_problem(text)
            if document_problem:
                forbidden.append(_finding(path, root, 1, document_problem))
                continue
            duplicate_line, duplicate_key = _yaml_duplicate_key(text.split("\n"))
            if duplicate_line is not None:
                forbidden.append(
                    _finding(path, root, duplicate_line, "duplicate YAML key: " + duplicate_key)
                )
                continue
            meta = _yaml_meta_character(text)
            if meta:
                ch, line, _column = meta
                forbidden.append(_finding(path, root, line, "YAML anchor, alias or tag is not allowed", character=ch))
                continue
        allowed = evidence_allowed_for(path, yaml_mode)
        if path.name == "package.json":
            try:
                body = json.loads(text)
            except json.JSONDecodeError:
                scan_lines(path, text, yaml_mode=False, evidence_allowed=False)
                continue
            scripts = body.get("scripts") if isinstance(body, dict) else None
            if isinstance(scripts, dict):
                for key, command in scripts.items():
                    if not isinstance(command, str):
                        continue
                    hidden = _hidden_character(command)
                    if hidden:
                        ch, line, _column = hidden
                        forbidden.append(
                            _finding(
                                path,
                                root,
                                line,
                                "hidden or control character in a script",
                                character=ch,
                                script=str(key),
                            )
                        )
                        continue
                    scan_lines(path, command, script=str(key), yaml_mode=False, evidence_allowed=True)
            continue
        scan_lines(path, text, yaml_mode=yaml_mode, evidence_allowed=allowed)
    if forbidden:
        status = "FAIL"
    elif evidence:
        status = "PASS"
    else:
        status = "MISSING"
    return {"status": status, "evidence": evidence, "forbidden": forbidden}


def _lifecycle_allowed(entry, policy, repo_root, install_command):
    if not policy:
        return False, "lifecycle allowlist missing"
    for item in policy.get("allow", []):
        if item.get("name") != entry["name"] or item.get("version") != entry["version"]:
            continue
        if entry.get("integrity") != item.get("integrity"):
            return False, "lifecycle allowlist integrity mismatch"
        if not entry.get("optional") or "darwin" not in (entry.get("os") or []):
            return False, "lifecycle allowlist shape mismatch"
        if install_command != "npm ci --ignore-scripts":
            return False, "install command is not npm ci --ignore-scripts"
        npmrc = Path(repo_root) / "apps/desktop/ui/.npmrc"
        if _npmrc_values(npmrc).get("ignore-scripts", "").lower() != "true":
            return False, "ignore-scripts=true is missing"
        return True, None
    return False, "lifecycle script"


def load_lifecycle_policy(path):
    path = Path(path)
    if not path.is_file():
        return None, None
    default = Path(__file__).resolve().parent / "g5" / "npm-lifecycle-allowlist.json"
    try:
        is_default = path.resolve() == default.resolve()
    except OSError:
        is_default = False
    if not is_default:
        return None, "non-default lifecycle allowlist is not trusted"
    trust_path = path.parent / "trust.json"
    if not trust_path.is_file():
        return None, "lifecycle trust missing"
    try:
        trust = _load(trust_path)
    except (OSError, json.JSONDecodeError):
        return None, "lifecycle trust parse failed"
    if trust.get("lifecycleSha256") != hashlib.sha256(path.read_bytes()).hexdigest():
        return None, "lifecycle allowlist trust mismatch"
    try:
        return _load(path), None
    except (OSError, json.JSONDecodeError):
        return None, "lifecycle allowlist parse failed"


def run(lock_path, baseline_path, cache_dir, fetch, now, initial, advisories=None, lifecycle_policy=None, repo_root=".", install_command=None, require_install_evidence=False):
    result = {
        "schema": "g5-npm-lock-gate/v1",
        "lock": str(lock_path) if lock_path else None,
        "baseline": str(baseline_path) if baseline_path else None,
        "status": "INCOMPLETE",
        "summary": {"resolved": 0, "added": 0, "changed": 0, "unchanged": 0, "failed": 0},
        "entries": [],
    }
    if not lock_path or not Path(lock_path).is_file():
        result["reason"] = "package-lock.json is missing; gate is INCOMPLETE, not a pass"
        return result, 2
    try:
        lock = _load(lock_path)
        after = _entries(lock)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        result["reason"] = "lock parse failed: " + type(exc).__name__
        return result, 2
    if baseline_path:
        if not Path(baseline_path).is_file():
            result["reason"] = "baseline lock is missing; gate is INCOMPLETE"
            return result, 2
        try:
            before = _entries(_load(baseline_path))
        except (OSError, ValueError, json.JSONDecodeError) as exc:
            result["reason"] = "baseline parse failed: " + type(exc).__name__
            return result, 2
    elif initial:
        before = {}
    else:
        result["reason"] = "no baseline; pass --initial only for the first approved lock"
        return result, 2

    added, changed, unchanged = _diff(before, after)
    result["summary"].update(
        {"resolved": len(after), "added": len(added), "changed": len(changed), "unchanged": unchanged}
    )
    failures = 0
    incomplete = False
    lifecycle_exception_used = False
    for entry in sorted(added + changed, key=lambda item: (item["name"], item["version"], item["path"])):
        meta, source, cache_sha = _registry_meta(entry["name"], entry["version"], cache_dir, fetch)
        advisory = advisories.get(entry["name"] + "@" + entry["version"], []) if advisories is not None else None
        bundle_parent = None
        bundle_reasons = []
        bundle_ok = False
        if entry.get("inBundle") and not entry.get("resolved") and not entry.get("integrity"):
            bundle_parent, bundle_reasons = _bundle_parent(entry, after, cache_dir, fetch)
            bundle_ok = not bundle_reasons
        lifecycle_ok = False
        if meta:
            lifecycle = bool(meta.get("hasInstallScript")) or any(
                (meta.get("scripts") or {}).get(key) for key in SCRIPT_KEYS
            )
            if lifecycle:
                lifecycle_ok, policy_reason = _lifecycle_allowed(entry, lifecycle_policy, repo_root, install_command)
                lifecycle_exception_used = lifecycle_exception_used or lifecycle_ok
                if not lifecycle_ok and policy_reason != "lifecycle script":
                    bundle_reasons.append(policy_reason)
        reasons, age_hours = _check_entry(entry, meta, now, advisory, bundle_ok=bundle_ok, lifecycle_ok=lifecycle_ok)
        reasons = bundle_reasons + reasons
        if meta is None or "advisory source missing" in reasons:
            incomplete = True
        if reasons and "advisory source missing" not in reasons:
            failures += 1
        result["entries"].append(
            {
                "path": entry["path"],
                "name": entry["name"],
                "version": entry["version"],
                "direct": entry["direct"],
                "optional": entry["optional"],
                "ageHours": age_hours,
                "metadataSource": source,
                "cacheSha256": cache_sha,
                "integritySha256": hashlib.sha256((entry.get("integrity") or "").encode()).hexdigest()
                if entry.get("integrity")
                else None,
                "inBundle": entry.get("inBundle"),
                "bundleParent": bundle_parent.get("path") if bundle_parent else None,
                "bundleReasons": bundle_reasons,
                "verdict": "FAIL" if reasons else "PASS",
                "reasons": reasons,
            }
        )
    result["summary"]["failed"] = failures
    install_evidence = _install_evidence(repo_root)
    result["installEvidence"] = install_evidence
    if install_evidence["status"] == "FAIL":
        result["status"] = "FAIL"
        result["reason"] = "CI/script install command is not npm ci --ignore-scripts"
        return result, 1
    if require_install_evidence and lifecycle_exception_used and install_evidence["status"] == "MISSING":
        result["status"] = "INCOMPLETE"
        result["reason"] = "no static CI/script evidence for npm ci --ignore-scripts"
        return result, 2
    if incomplete:
        result["status"] = "INCOMPLETE"
        result["reason"] = "registry metadata missing for one or more new/changed entries"
        return result, 2
    result["status"] = "FAIL" if failures else "PASS"
    return result, 1 if failures else 0


def _lock(root_deps, packages):
    root = {"dependencies": root_deps}
    body = {"lockfileVersion": 3, "packages": {"": root, **packages}}
    return body


def _meta(version, published, license="MIT", integrity="sha512-AAAA", **extra):
    body = {
        "version": version,
        "published": published,
        "license": license,
        "scripts": {},
        "dist": {"integrity": integrity},
    }
    body.update(extra)
    return body


def self_test():
    checks = []
    now = int(time.time())
    old = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(now - 200 * 3600)) + "Z"
    young = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(now - 10 * 3600)) + "Z"

    def expect(condition, label):
        checks.append(label)
        if not condition:
            raise RuntimeError(label)

    with tempfile.TemporaryDirectory(prefix="g5-npm-gate-") as directory:
        root = Path(directory)
        cache = root / "cache"
        cache.mkdir()

        def write_lock(name, body):
            path = root / name
            path.write_text(json.dumps(body), encoding="utf-8")
            return path

        def write_meta(name, version, meta):
            path = _cache_path(cache, name, version)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(meta), encoding="utf-8")

        base = write_lock(
            "base.json",
            _lock({"a": "1.0.0"}, {"node_modules/a": {"version": "1.0.0", "resolved": REGISTRY + "a/-/a-1.0.0.tgz", "integrity": "sha512-AAAA"}}),
        )
        good = write_lock(
            "good.json",
            _lock(
                {"a": "1.0.0", "b": "2.0.0"},
                {
                    "node_modules/a": {"version": "1.0.0", "resolved": REGISTRY + "a/-/a-1.0.0.tgz", "integrity": "sha512-AAAA"},
                    "node_modules/b": {
                        "version": "2.0.0",
                        "resolved": REGISTRY + "b/-/b-2.0.0.tgz",
                        "integrity": "sha512-BBBB",
                        "optional": True,
                    },
                },
            ),
        )
        write_meta("b", "2.0.0", _meta("2.0.0", old, integrity="sha512-BBBB"))
        result, rc = run(good, base, cache, False, now, False, {})
        expect(rc == 0 and result["status"] == "PASS", "old transitive + optional passes")
        expect(result["summary"]["added"] == 1, "baseline diff counts only the new optional entry")
        expect(len(result["entries"][0].get("cacheSha256") or "") == 64, "cache integrity hash is recorded")

        write_meta("b", "2.0.0", _meta("2.0.0", young, integrity="sha512-BBBB"))
        result, rc = run(good, base, cache, False, now, False, {})
        expect(rc == 1 and result["status"] == "FAIL", "young transitive fails")

        write_meta("b", "2.0.0", _meta("2.0.0", old, deprecated="bad", integrity="sha512-BBBB"))
        expect(run(good, base, cache, False, now, False, {})[1] == 1, "deprecated fails")

        write_meta("b", "2.0.0", _meta("2.0.0", old, advisories=[{"id": "X"}], integrity="sha512-BBBB"))
        expect(run(good, base, cache, False, now, False, {})[1] == 1, "advisory fails")

        write_meta("b", "2.0.0", _meta("2.0.0", old, scripts={"postinstall": "x"}, integrity="sha512-BBBB"))
        expect(run(good, base, cache, False, now, False, {})[1] == 1, "lifecycle script fails")

        write_meta("b", "2.0.0", _meta("2.0.0", old, integrity="sha512-DIFFERENT"))
        expect(run(good, base, cache, False, now, False, {})[1] == 1, "integrity mismatch fails")

        write_meta("b", "2.0.0", _meta("2.0.0", old, license=None, integrity="sha512-BBBB"))
        expect(run(good, base, cache, False, now, False, {})[1] == 1, "missing license fails")

        result, rc = run(root / "absent.json", base, cache, False, now, False, {})
        expect(rc == 2 and result["status"] == "INCOMPLETE", "missing lock is incomplete")

        result, rc = run(good, root / "absent-baseline.json", cache, False, now, False, {})
        expect(rc == 2 and result["status"] == "INCOMPLETE", "missing baseline is incomplete")

        result, rc = run(good, None, cache, False, now, True, {})
        expect(rc == 2 and result["status"] == "INCOMPLETE", "initial without metadata is incomplete")

        result, rc = run(good, base, cache, False, now, False, None)
        expect(rc == 2 and result["status"] == "INCOMPLETE", "missing advisory source is incomplete")

        # A changed resolution must be checked even when the package name is unchanged.
        changed = write_lock(
            "changed.json",
            _lock(
                {"a": "1.0.1"},
                {"node_modules/a": {"version": "1.0.1", "resolved": REGISTRY + "a/-/a-1.0.1.tgz", "integrity": "sha512-AAAA"}},
            ),
        )
        write_meta("a", "1.0.1", _meta("1.0.1", old, integrity="sha512-AAAA"))
        result, rc = run(changed, base, cache, False, now, False, {})
        expect(rc == 0 and result["summary"]["changed"] == 1, "changed resolution is checked")

        # ISO-8601 fractional seconds and offsets.
        for value in (
            "2026-11-26T13:28:58.438Z",
            "2026-11-26T13:28:58Z",
            "2026-11-26T13:28:58+00:00",
            "2026-11-26T13:28:58.438123+09:00",
        ):
            expect(_published_seconds({"published": value}, now) is not None, "fractional/offset timestamp: " + value)
        for value in ("2026-11-26T13:28:58", "2026-11-26T13:28:58.438", "", "not-a-date"):
            expect(_published_seconds({"published": value}, now) is None, "naive/invalid timestamp rejected: " + value)
        expect(_published_seconds({"time": {"1.0.0": "2026-11-26T13:28:58.438Z"}, "version": "1.0.0"}, now) is not None, "time map timestamp")

        # inBundle: only a declared child of a registry parent with a verified tarball.
        parent_meta = _meta("1.0.0", old, integrity="sha512-PARENT", bundleDependencies=["c"])
        child_meta = _meta("1.0.0", old, integrity="sha512-CHILD")
        write_meta("p", "1.0.0", parent_meta)
        write_meta("c", "1.0.0", child_meta)
        bundle_lock = write_lock(
            "bundle.json",
            _lock(
                {"p": "1.0.0"},
                {
                    "node_modules/p": {
                        "version": "1.0.0",
                        "resolved": REGISTRY + "p/-/p-1.0.0.tgz",
                        "integrity": "sha512-PARENT",
                        "bundleDependencies": ["c"],
                    },
                    "node_modules/p/node_modules/c": {
                        "version": "1.0.0",
                        "inBundle": True,
                        "optional": True,
                    },
                },
            ),
        )
        result, rc = run(bundle_lock, None, cache, False, now, True, {}, lifecycle_policy={})
        expect(rc == 0 and result["status"] == "PASS", "declared inBundle child passes")
        child_entry = next(item for item in result["entries"] if item["name"] == "c")
        expect(child_entry["bundleParent"] == "node_modules/p", "bundle parent is recorded")
        parent_bad_meta = _meta("1.0.0", old, integrity="sha512-WRONG", bundleDependencies=["c"])
        write_meta("p", "1.0.0", parent_bad_meta)
        expect(run(bundle_lock, None, cache, False, now, True, {}, lifecycle_policy={})[1] == 1, "bundle parent integrity mismatch fails")
        write_meta("p", "1.0.0", parent_meta)
        outside_lock = write_lock(
            "bundle-outside.json",
            _lock({}, {"node_modules/c": {"version": "1.0.0", "inBundle": True}}),
        )
        expect(run(outside_lock, None, cache, False, now, True, {}, lifecycle_policy={})[1] == 1, "inBundle outside a nested parent fails")
        undeclared_meta = _meta("1.0.0", old, integrity="sha512-PARENT", bundleDependencies=[])
        write_meta("p", "1.0.0", undeclared_meta)
        expect(run(bundle_lock, None, cache, False, now, True, {}, lifecycle_policy={})[1] == 1, "undeclared inBundle child fails")
        write_meta("p", "1.0.0", parent_meta)

        # Conditional fsevents lifecycle exception.
        fs_integrity = "sha512-5xoDfX+fL7faATnagmWPpbFtwh/R77WmMMqqHGS65C3vvB0YHrgF+B1YmZ3441tMj5n63k0212XNoJwzlhffQw=="
        write_meta("fsevents", "2.3.3", _meta("2.3.3", old, integrity=fs_integrity, scripts={"install": "node-gyp rebuild"}, hasInstallScript=True))
        fs_lock = write_lock(
            "fsevents.json",
            _lock(
                {"fsevents": "2.3.3"},
                {
                    "node_modules/fsevents": {
                        "version": "2.3.3",
                        "resolved": REGISTRY + "fsevents/-/fsevents-2.3.3.tgz",
                        "integrity": fs_integrity,
                        "optional": True,
                        "os": ["darwin"],
                        "hasInstallScript": True,
                    }
                },
            ),
        )
        policy = {
            "allow": [
                {
                    "name": "fsevents",
                    "version": "2.3.3",
                    "integrity": fs_integrity,
                    "optional": True,
                    "os": ["darwin"],
                }
            ]
        }
        npmrc = root / "apps" / "desktop" / "ui" / ".npmrc"
        npmrc.parent.mkdir(parents=True)
        npmrc.write_text("ignore-scripts=true\n", encoding="utf-8")
        expect(run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 0, "exact fsevents exception passes with ignore-scripts proof")
        expect(run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command=None)[1] == 1, "fsevents exception without install proof fails")
        expect(run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root / "missing-npmrc", install_command="npm ci --ignore-scripts")[1] == 1, "fsevents exception without .npmrc fails")
        bad_policy = {"allow": [dict(policy["allow"][0], integrity="sha512-WRONG")]}
        expect(run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=bad_policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1, "fsevents integrity mismatch fails")
        bad_version = write_lock(
            "fsevents-bad.json",
            _lock({}, {"node_modules/fsevents": {"version": "2.3.4", "resolved": REGISTRY + "fsevents/-/fsevents-2.3.4.tgz", "integrity": fs_integrity, "optional": True, "os": ["darwin"], "hasInstallScript": True}}),
        )
        write_meta("fsevents", "2.3.4", _meta("2.3.4", old, integrity=fs_integrity, scripts={"install": "node-gyp rebuild"}, hasInstallScript=True))
        expect(run(bad_version, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1, "fsevents other version fails")

        # bundleDependencies: true means every parent dependency is bundled.
        true_meta = _meta(
            "1.0.0", old, integrity="sha512-PARENT", bundleDependencies=True, dependencies={"c": "1.0.0"}
        )
        write_meta("p", "1.0.0", true_meta)
        result, rc = run(bundle_lock, None, cache, False, now, True, {}, lifecycle_policy={})
        expect(rc == 0, "bundleDependencies true declares every dependency")
        true_empty_meta = _meta("1.0.0", old, integrity="sha512-PARENT", bundleDependencies=True, dependencies={})
        write_meta("p", "1.0.0", true_empty_meta)
        expect(run(bundle_lock, None, cache, False, now, True, {}, lifecycle_policy={})[1] == 1, "bundleDependencies true does not declare an absent dependency")
        write_meta("p", "1.0.0", parent_meta)

        # .npmrc is parsed as ini: comments are ignored and the last assignment wins.
        npmrc.write_text("# ignore-scripts=true\nignore-scripts=false\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "commented true followed by ignore-scripts=false fails",
        )
        npmrc.write_text("ignore-scripts=false\n; ignore-scripts=true\nignore-scripts = true\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 0,
            "last .npmrc assignment wins",
        )
        npmrc.write_text("ignore-scripts: true\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "npm ini colon form is not an assignment",
        )
        npmrc.write_text("ignore-scripts=true\n", encoding="utf-8")

        # A non-default lifecycle allowlist is never trusted without the protected trust file.
        other_allow = root / "elsewhere" / "npm-lifecycle-allowlist.json"
        other_allow.parent.mkdir()
        other_allow.write_text(json.dumps(policy), encoding="utf-8")
        _policy, policy_error = load_lifecycle_policy(other_allow)
        expect(policy_error is not None and "non-default" in policy_error, "non-default lifecycle allowlist is incomplete")

        # Static install evidence: exact-line allowlist with YAML context,
        # hidden-character rejection and case-insensitive word detection.
        evidence_root = root / "evidence-tree"
        evidence_root.mkdir()
        counter = {"n": 0}

        def evidence_fixture(files):
            counter["n"] += 1
            tree = evidence_root / ("case-%02d" % counter["n"])
            for relative, content in files.items():
                target = tree / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                if isinstance(content, bytes):
                    target.write_bytes(content)
                else:
                    target.write_text(content, encoding="utf-8")
            return _install_evidence(tree)

        def expect_evidence(files, status, label):
            found = evidence_fixture(files)
            expect(found["status"] == status, label)
            return found

        inline = (
            "jobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n"
            "      - run: npm ci --ignore-scripts\n"
        )
        block = (
            "jobs:\n  build:\n    steps:\n      - name: Install\n"
            "        run: |\n          npm ci --ignore-scripts\n"
        )
        expect_evidence({".github/workflows/ci.yml": inline}, "PASS", "inline exact run line is evidence")
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  build:\n    steps:\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "list inline exact run line is evidence",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                    "        env:\n          CI: true\n"
                )
            },
            "PASS",
            "inline run with a same-indent env key is evidence",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "# end\n"},
            "PASS",
            "inline run followed by a less indented comment is evidence",
        )
        expect_evidence({".github/workflows/ci.yml": block}, "PASS", "exact run: | block line is evidence")
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "list run: | block line is evidence",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "        npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "run: | content at the run key indent is not a block line",
        )
        expect_evidence({"script/install.sh": "#!/bin/sh\nnpm ci --ignore-scripts\n"}, "PASS", "shell script exact line is evidence")
        expect_evidence({"script/install.bash": "npm ci --ignore-scripts\n"}, "PASS", "bash script exact line is evidence")
        expect_evidence({"script/install.zsh": "npm ci --ignore-scripts\n"}, "PASS", "zsh script exact line is evidence")
        expect_evidence({"Makefile": "install:\n\tnpm ci --ignore-scripts\n"}, "PASS", "Makefile recipe is evidence")
        expect_evidence({"justfile": "install:\n    npm ci --ignore-scripts\n"}, "PASS", "justfile line is evidence")
        expect_evidence({".husky/pre-commit": "npm ci --ignore-scripts\n"}, "PASS", ".husky hook is evidence")
        expect_evidence(
            {"package.json": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts"}})},
            "PASS",
            "package.json exact script is evidence",
        )
        expect_evidence({".github/workflows/ci.yml": "with:\n  cache: npm\n"}, "MISSING", "cache: npm alone is not evidence")
        found = evidence_fixture(
            {".github/workflows/ci.yml": inline + "with:\n  cache: npm\n"}
        )
        expect(found["status"] == "PASS" and len(found["evidence"]) == 1, "cache: npm beside inline evidence passes")
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run: pnpm install\n"
                    "      - run: npm-run-all build\n"
                )
            },
            "MISSING",
            "pnpm and npm-run-all are not the npm word",
        )
        expect_evidence(
            {".github/workflows/ci.yml": "run: npm ci --ignore-scripts --ig=false\n"},
            "FAIL",
            "a lone short option line fails",
        )
        expect_evidence({"script/ci.sh": "npm ci --ignore-scripts --ig=false\n"}, "FAIL", "a lone short option in a shell fails")
        expect_evidence(
            {".github/workflows/ci.yml": inline + "with:\n  cache: 'npm'\n"},
            "FAIL",
            "quoted cache value is not the cache exception",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "with:\n  cache: npm # node\n"},
            "FAIL",
            "cache with a trailing comment is not the cache exception",
        )
        expect_evidence(
            {"script/ci.sh": "npm ci --ignore-scripts\ncache: npm\n"},
            "FAIL",
            "cache: npm is only an exception in YAML",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                    "      - uses: actions/github-script@v7\n"
                    "        with: # inputs\n          command: >\n            --no-ign\n"
                )
            },
            "FAIL",
            "with with a trailing comment still tracks a folded block",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "# npm install\n"},
            "FAIL",
            "a comment mentioning npm is still a finding",
        )
        expect_evidence(
            {".github/workflows/ci.yml": "run:  npm ci --ignore-scripts\n"},
            "FAIL",
            "extra inner whitespace is not the exact line",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "run: --no-ignore-scripts\n"},
            "FAIL",
            "a standalone ignore-scripts line is a finding",
        )

        # L-1: evidence must come from a direct run key of a steps list item.
        step_layout_fail = (
            (
                "env nested run block",
                "jobs:\n  b:\n    steps:\n      - env:\n          FOO: bar\n          run: |\n            npm ci --ignore-scripts\n",
            ),
            (
                "env nested inline run",
                "jobs:\n  b:\n    steps:\n      - env:\n          run: npm ci --ignore-scripts\n",
            ),
            (
                "if false before run",
                "jobs:\n  b:\n    steps:\n      - if: false\n        run: |\n          npm ci --ignore-scripts\n",
            ),
            (
                "if false after run",
                "jobs:\n  b:\n    steps:\n      - run: |\n          npm ci --ignore-scripts\n        if: false\n",
            ),
            (
                "if expression with run",
                "jobs:\n  b:\n    steps:\n      - if: ${{ github.ref == 'refs/heads/main' }}\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "nested run under arbitrary key",
                "jobs:\n  b:\n    steps:\n      - custom:\n          run: |\n            npm ci --ignore-scripts\n",
            ),
            (
                "nested benign run",
                "jobs:\n  b:\n    steps:\n      - env:\n          run: echo hi\n",
            ),
        )
        for label, content in step_layout_fail:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(found["status"] == "FAIL" and not found["evidence"], "step layout fails with no evidence: " + label)

        step_layout_pass = (
            (
                "same-indent steps list",
                "jobs:\n  b:\n    steps:\n    - run: npm ci --ignore-scripts\n",
            ),
            (
                "same-indent steps block",
                "jobs:\n  b:\n    steps:\n    - run: |\n        npm ci --ignore-scripts\n",
            ),
            (
                "direct run with env sibling",
                "jobs:\n  b:\n    steps:\n      - env:\n          FOO: bar\n        run: |\n          npm ci --ignore-scripts\n",
            ),
            (
                "bare dash then run",
                "jobs:\n  b:\n    steps:\n      -\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "deeper bare dash mapping",
                "jobs:\n  b:\n    steps:\n      -\n          run: npm ci --ignore-scripts\n",
            ),
            (
                "composite action",
                "runs:\n  using: composite\n  steps:\n    - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in step_layout_pass:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(found["status"] == "PASS" and len(found["evidence"]) == 1, "step layout passes: " + label)

        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - \"run\": \"npm ci --ignore-scripts\"\n"
                )
            },
            "FAIL",
            "quoted key and value inside a step are not the exact line",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run: \"npm ci --ignore-scripts\"\n"
                )
            },
            "FAIL",
            "quoted value inside a step is not the exact line",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run:  npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "extra inner white space inside a step is not the exact line",
        )

        job_layout_fail = (
            (
                "job if before steps",
                "jobs:\n  b:\n    if: false\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job if after steps",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n    if: false\n",
            ),
            (
                "explicit step if",
                "jobs:\n  b:\n    steps:\n      - ? if\n        : false\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "matrix steps key",
                "jobs:\n  b:\n    strategy:\n      matrix:\n        steps:\n          - run: npm ci --ignore-scripts\n",
            ),
            (
                "step shell override",
                "jobs:\n  b:\n    steps:\n      - shell: bash\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults shell override",
                "jobs:\n  b:\n    defaults:\n      run:\n        shell: bash\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in job_layout_fail:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(found["status"] == "FAIL" and not found["evidence"], "job layout fails with no evidence: " + label)

        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "---\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "a single leading document marker is allowed",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  a:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                    "---\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "multiple YAML documents fail",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "description: first\n---\njobs:\n  b:\n    steps:\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "a separator after content means multiple YAML documents",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "---\n---\njobs:\n  b:\n    steps:\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "two leading document markers fail",
        )
        duplicate_cases = (
            (
                "duplicate step run key",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "duplicate job steps key",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "duplicate top-level jobs key",
                "jobs:\n  a:\n    steps:\n      - run: npm ci --ignore-scripts\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in duplicate_cases:
            expect_evidence({".github/workflows/ci.yml": content}, "FAIL", "duplicate key fails: " + label)
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - name: same\n        run: npm ci --ignore-scripts\n"
                    "      - name: same\n        run: echo hi\n"
                )
            },
            "PASS",
            "the same key in separate steps is not a duplicate",
        )

        # L-1 boundaries: blank, spaces and tab lines between an inline run
        # and a deeper line.
        boundary_cases = (
            (
                "blank line then deeper",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n\n          --no-ign\n",
                "FAIL",
            ),
            (
                "spaces line then deeper",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n   \n          --no-ign\n",
                "FAIL",
            ),
            (
                "tab line then deeper",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n\t\n          --no-ign\n",
                "FAIL",
            ),
            (
                "deeper comment then deeper",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n          # comment\n          --no-ign\n",
                "FAIL",
            ),
            (
                "inline then tab only",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n\t\n",
                "FAIL",
            ),
            (
                "inline then spaces only",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n   \n",
                "PASS",
            ),
            (
                "less indented comment then deeper",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n# comment\n          --no-ign\n",
                "PASS",
            ),
        )
        for label, content, status in boundary_cases:
            expect_evidence({".github/workflows/ci.yml": content}, status, "inline boundary: " + label)

        # L-2: expanded names, shebang scripts and symlinks.
        scope_more_fail = (
            ("Containerfile", {"Containerfile": "FROM node:24\nRUN npm install\n"}),
            ("lowercase containerfile", {"containerfile": "RUN npm install\n"}),
            ("lowercase makefile", {"makefile": "install:\n\tnpm install\n"}),
            ("GNUmakefile", {"GNUmakefile": "install:\n\tnpm install\n"}),
            ("Makefile.local", {"Makefile.local": "install:\n\tnpm install\n"}),
            (".envrc", {".envrc": "npm install\n"}),
            ("lefthook.yml", {"lefthook.yml": "pre-commit:\n  commands:\n    install:\n      run: npm install\n"}),
            ("lefthook-pre-commit.yml", {"lefthook-pre-commit.yml": "run: npm install\n"}),
            ("extensionless shebang", {"script/bootstrap": "#!/bin/sh\nnpm install\n"}),
        )
        for label, files in scope_more_fail:
            expect_evidence(files, "FAIL", "expanded scope fails: " + label)
        expect_evidence({"Containerfile": "FROM node:24\nRUN cargo build\n"}, "MISSING", "Containerfile without npm is fine")
        expect_evidence({"makefile": "install:\n\tcargo build\n"}, "MISSING", "lowercase makefile without npm is fine")
        expect_evidence({"script/bootstrap": "#!/bin/sh\ncargo build\n"}, "MISSING", "shebang script without npm is fine")

        scope_more_names = (
            (".lefthook.yml npm install", {".lefthook.yml": "run: npm install\n"}),
            ("lefthook.json npm install", {"lefthook.json": json.dumps({"run": "npm install"})}),
            ("suffix Dockerfile npm install", {"docker/app.Dockerfile": "RUN npm install\n"}),
            ("compose npm install", {"compose.yml": "services:\n  app:\n    command: npm install\n"}),
            ("docker compose npm install", {"docker-compose.override.yml": "services:\n  app:\n    entrypoint: npm install\n"}),
            ("pre-commit npm install", {".pre-commit-config.yaml": "repos:\n  - repo: local\n    hooks:\n      - id: x\n        entry: npm install\n"}),
            ("gitlab ci include npm install", {".gitlab/ci/build.yml": "run: npm install\n"}),
            ("zshenv npm install", {".zshenv": "npm install\n"}),
            ("profile npm install", {".profile": "npm install\n"}),
            ("powershell npm install", {"script.ps1": "npm install\n"}),
            ("fish npm install", {"script.fish": "npm install\n"}),
        )
        for label, files in scope_more_names:
            expect_evidence(files, "FAIL", "expanded name scope fails: " + label)

        unrelated_link_root = root / "unrelated-link-tree"
        unrelated_link_root.mkdir()
        docs_dir = unrelated_link_root / "docs"
        docs_dir.mkdir()
        (docs_dir / "README.md").write_text("# docs\n", encoding="utf-8")
        os.symlink(docs_dir, unrelated_link_root / "docs-link")
        found = _install_evidence(unrelated_link_root)
        expect(found["status"] == "MISSING", "unrelated directory symlink is ignored")
        readme = unrelated_link_root / "README.md"
        readme.write_text("# readme\n", encoding="utf-8")
        os.symlink(readme, unrelated_link_root / "readme-link")
        found = _install_evidence(unrelated_link_root)
        expect(found["status"] == "MISSING", "unrelated file symlink is ignored")
        linked_candidate_root = root / "linked-candidate-tree"
        linked_candidate_root.mkdir()
        target_dir = linked_candidate_root / "target"
        target_dir.mkdir()
        (target_dir / "install.sh").write_text("npm install\n", encoding="utf-8")
        os.symlink(target_dir, linked_candidate_root / "tools-link")
        found = _install_evidence(linked_candidate_root)
        expect(
            found["status"] == "FAIL" and any("symbolic link" in item["reason"] for item in found["forbidden"]),
            "symlink to a folder containing a scanned file fails",
        )

        link_dir_root = root / "link-dir-tree"
        (link_dir_root / ".github").mkdir(parents=True)
        real_dir = link_dir_root / "real"
        real_dir.mkdir()
        (real_dir / "ci.yml").write_text(inline, encoding="utf-8")
        os.symlink(real_dir, link_dir_root / ".github" / "workflows")
        found = _install_evidence(link_dir_root)
        expect(
            found["status"] == "FAIL" and any("symbolic link" in item["reason"] for item in found["forbidden"]),
            "symlink directory fails",
        )
        link_file_root = root / "link-file-tree"
        (link_file_root / ".github" / "workflows").mkdir(parents=True)
        link_target = link_file_root / "target.yml"
        link_target.write_text(inline, encoding="utf-8")
        os.symlink(link_target, link_file_root / ".github" / "workflows" / "ci.yml")
        found = _install_evidence(link_file_root)
        expect(
            found["status"] == "FAIL" and any("symbolic link" in item["reason"] for item in found["forbidden"]),
            "symlink file fails",
        )

        # L-4: Cf format characters and a BOM at the file start.
        expect_evidence({".github/workflows/ci.yml": "\ufeff" + inline}, "PASS", "BOM at file start is allowed")
        expect_evidence({".github/workflows/ci.yml": inline + "\ufeff\n"}, "FAIL", "BOM not at file start fails")
        expect_evidence({"script/ci.sh": "n\u200bpm install\n"}, "FAIL", "ZWSP inside npm fails the file")
        expect_evidence({"script/ci.sh": "echo \u202e\nnpm ci --ignore-scripts\n"}, "FAIL", "RLO fails the file")
        expect_evidence({"script/ci.sh": "echo \u200d\nnpm ci --ignore-scripts\n"}, "FAIL", "ZWJ fails the file")
        expect_evidence({"script/ci.sh": "npm ci --ignore-scripts\u00ad\n"}, "FAIL", "soft hyphen fails the file")

        for label, char in (
            ("Hangul filler U+115F", "\u115f"),
            ("Hangul filler U+1160", "\u1160"),
            ("Hangul filler U+3164", "\u3164"),
            ("Hangul filler U+FFA0", "\uffa0"),
            ("Braille blank U+2800", "\u2800"),
            ("Combining grapheme joiner U+034F", "\u034f"),
            ("Variation selector U+FE0F", "\ufe0f"),
            ("Variation selector U+E0100", "\U000e0100"),
            ("Private use U+E000", "\ue000"),
            ("Unassigned U+0378", "\u0378"),
        ):
            expect_evidence(
                {"script/ci.sh": "echo " + char + "\nnpm ci --ignore-scripts\n"},
                "FAIL",
                "L-3 character fails: " + label,
            )
        expect_evidence(
            {"script/ci.sh": "echo \U0001f600\nnpm ci --ignore-scripts\n"},
            "PASS",
            "a printable emoji is allowed",
        )

        # L-3: package.json and file-wide hidden characters match the README.
        expect_evidence(
            {"package.json": json.dumps({"description": "bad\u00a0text", "scripts": {"build": "cargo build"}}, ensure_ascii=False)},
            "FAIL",
            "package.json hidden character outside scripts fails",
        )
        expect_evidence(
            {"script/ci.sh": "# 한글\u3000주석\nnpm ci --ignore-scripts\n"},
            "FAIL",
            "U+3000 in a comment fails the file",
        )
        expect_evidence({"script/ci.sh": "echo \ufffd\n"}, "FAIL", "replacement character fails without npm")

        # M-1: YAML joining and non-run blocks must not create evidence.
        m1_cases = (
            (
                "inline continuation --no-ign",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "inline continuation --ig=false",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n          --ig=false\n",
            ),
            (
                "run >2 header",
                "jobs:\n  b:\n    steps:\n      - run: >2\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "run >-2 header",
                "jobs:\n  b:\n    steps:\n      - run: >-2\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "run > with comment",
                "jobs:\n  b:\n    steps:\n      - run: > # fold\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "run |- header",
                "jobs:\n  b:\n    steps:\n      - run: |-\n          --no-ign\n",
            ),
            (
                "run |2 header",
                "jobs:\n  b:\n    steps:\n      - run: |2\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "run : header",
                "jobs:\n  b:\n    steps:\n      - run : >\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "quoted run key",
                "jobs:\n  b:\n    steps:\n      - \"run\": >\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "anchor on run block",
                "jobs:\n  b:\n    steps:\n      - run: &a >\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "tag on run block",
                "jobs:\n  b:\n    steps:\n      - run: !!str >\n          npm ci --ignore-scripts\n          --no-ign\n",
            ),
            (
                "anchor and alias block",
                "jobs:\n  x: &c >\n    npm ci --ignore-scripts\n    --no-ign\n  b:\n    steps:\n      - run: *c\n",
            ),
            (
                "with folded block npm line",
                "jobs:\n  b:\n    steps:\n      - uses: actions/github-script@v7\n        with:\n          command: >\n            npm ci --ignore-scripts\n            --no-ign\n",
            ),
            (
                "with literal block run line",
                "jobs:\n  b:\n    steps:\n      - uses: actions/github-script@v7\n        with:\n          command: |\n            run: npm ci --ignore-scripts\n",
            ),
            (
                "with folded block only option",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n      - uses: actions/github-script@v7\n        with:\n          command: >\n            --no-ign\n",
            ),
            (
                "inline run under with",
                "jobs:\n  b:\n    steps:\n      - uses: actions/github-script@v7\n        with:\n          run: npm ci --ignore-scripts\n",
            ),
            (
                "run block under with",
                "jobs:\n  b:\n    steps:\n      - uses: actions/github-script@v7\n        with:\n          run: |\n            npm ci --ignore-scripts\n",
            ),
        )
        for label, content in m1_cases:
            expect_evidence({".github/workflows/ci.yml": content}, "FAIL", "M-1 fails: " + label)

        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: &a value\n"},
            "FAIL",
            "anchor anywhere fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: *a\n"},
            "FAIL",
            "alias anywhere fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: !tag value\n"},
            "FAIL",
            "tag anywhere fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "if: ${{ !cancelled() }}\n"},
            "FAIL",
            "negation in an if expression fails the file",
        )

        # M-2: hidden and control characters fail the whole file.
        hidden_cases = (
            ("CRLF shell", {"script/ci.sh": b"npm ci --ignore-scripts\r\n"}),
            ("NBSP", {"script/ci.sh": "npm ci --ignore-scripts\u00a0\n"}),
            ("VT", {"script/ci.sh": "npm ci --ignore-scripts\x0b--no-ign\n"}),
            ("FF", {"script/ci.sh": "npm ci --ignore-scripts\x0c; yarn\n"}),
            ("U+0085", {"script/ci.sh": "npm ci --ignore-scripts\u0085\n"}),
            ("U+2028", {"script/ci.sh": "npm ci --ignore-scripts\u2028\n"}),
            ("U+2029", {"script/ci.sh": "npm ci --ignore-scripts\u2029\n"}),
            ("NUL", {"script/ci.sh": "npm ci --ignore-scripts\x00\n"}),
            ("ESC", {"script/ci.sh": "npm ci --ignore-scripts\x1b\n"}),
            ("DEL", {"script/ci.sh": "npm ci --ignore-scripts\x7f\n"}),
            ("NBSP on another line", {"script/ci.sh": "echo ok\u00a0\nnpm ci --ignore-scripts\n"}),
            ("CR on another line", {"script/ci.sh": b"echo ok\rnpm ci --ignore-scripts\n"}),
            ("NBSP in package.json script", {"package.json": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts\u00a0"}})}),
            ("U+2028 in package.json script", {"package.json": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts\u2028"}})}),
        )
        for label, files in hidden_cases:
            expect_evidence(files, "FAIL", "M-2 fails: " + label)
        expect_evidence({"script/ci.sh": "\tnpm ci --ignore-scripts\n"}, "PASS", "tab indentation is allowed")
        expect_evidence({"script/ci.sh": "npm ci --ignore-scripts\u200b\n"}, "FAIL", "ZWSP still breaks the exact line")
        expect_evidence(
            {".github/workflows/ci.yml": "run: npm ci --ignore-scripts\u00a0\n"},
            "FAIL",
            "NBSP in a workflow fails",
        )

        # M-3: npm detection is case-insensitive; the allow line stays lowercase.
        expect_evidence({".github/workflows/ci.yml": "run: NPM install\n"}, "FAIL", "uppercase NPM install fails")
        expect_evidence({".github/workflows/ci.yml": "run: Npm install\n"}, "FAIL", "mixed-case Npm install fails")
        expect_evidence({"script/ci.sh": "NPM install\n"}, "FAIL", "uppercase NPM install in a shell script fails")
        expect_evidence(
            {".github/workflows/ci.yml": "run: npm ci --ignore-scripts --NO-IGN\n"},
            "FAIL",
            "uppercase option is not the allowed lowercase line",
        )
        expect_evidence(
            {".github/workflows/ci.yml": "run: NPM ci --ignore-scripts\n"},
            "FAIL",
            "uppercase command is not the allowed lowercase line",
        )

        # Quoted scalars, flow syntax and additional tokens are findings.
        quoted_flow = (
            ("double-quoted command", 'run: "npm ci --ignore-scripts"'),
            ("single-quoted command", "run: 'npm ci --ignore-scripts'"),
            ("flow mapping", "- {run: npm install}"),
            ("quoted flow value", '- {run: "npm ci --ignore-scripts"}'),
            ("comment attached", "run: npm ci --ignore-scripts # safe"),
            ("connector attached", "run: npm ci --ignore-scripts && npm install"),
            ("prefix option", "run: npm --prefix apps/desktop/ui ci --ignore-scripts"),
            ("short option", "run: npm ci --ignore-scripts --ig=false"),
        )
        for label, line in quoted_flow:
            expect_evidence(
                {".github/workflows/ci.yml": inline + line + "\n"},
                "FAIL",
                "quoted or extra token fails: " + label,
            )

        # Bare lines are only evidence inside an exact run: | block.
        expect_evidence(
            {".github/workflows/ci.yml": "npm ci --ignore-scripts\n"},
            "FAIL",
            "bare line outside run: | fails",
        )
        expect_evidence(
            {"script/ci.sh": "run: npm ci --ignore-scripts\n"},
            "FAIL",
            "run: form in a shell script fails",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          # install\n          npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "comment then exact line in run: | passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          npm ci --ignore-scripts # safe\n          npm install\n"
                )
            },
            "FAIL",
            "comment attached to evidence cannot hide a later command",
        )

        # package.json scripts: any npm line must itself be the exact command.
        expect_evidence(
            {"package.json": json.dumps({"scripts": {"postinstall": "npm install"}})},
            "FAIL",
            "package.json npm install is forbidden",
        )
        expect_evidence(
            {"package.json": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts && npm test"}})},
            "FAIL",
            "package.json connector is forbidden",
        )
        expect_evidence(
            {
                "package.json": json.dumps(
                    {
                        "packageManager": "npm@11.19.1",
                        "engines": {"npm": ">=10"},
                        "scripts": {"build": "cargo build"},
                    }
                )
            },
            "MISSING",
            "package.json non-script fields are not install evidence",
        )

        # LOW scope: more CI and shell inputs are scanned.
        scope_failures = (
            ("Dockerfile npm install", {"Dockerfile": "FROM node:24\nRUN npm install\n"}),
            ("Dockerfile.dev npm install", {"Dockerfile.dev": "RUN npm install\n"}),
            ("devcontainer npm install", {".devcontainer/devcontainer.json": json.dumps({"postCreateCommand": "npm install"})}),
            ("GitLab CI npm install", {".gitlab-ci.yml": "install:\n  script:\n    - npm install\n"}),
            ("CircleCI npm install", {".circleci/config.yml": "jobs:\n  b:\n    steps:\n      - run: npm install\n"}),
            ("Taskfile npm install", {"Taskfile.yml": "tasks:\n  install:\n    cmds:\n      - npm install\n"}),
            ("justfile npm install", {"justfile": "install:\n    npm install\n"}),
            ("husky npm install", {".husky/pre-commit": "npm install\n"}),
            ("bashrc npm install", {".bashrc": "npm install\n"}),
            ("github docs npm install", {".github/ISSUE_TEMPLATE/bug.md": "Run npm install first\n"}),
        )
        for label, files in scope_failures:
            expect_evidence(files, "FAIL", "scope fails: " + label)

        scope_clean = (
            ("Dockerfile without npm", {"Dockerfile": "FROM node:24\nRUN cargo build\n"}),
            ("GitLab CI without npm", {".gitlab-ci.yml": "install:\n  script:\n    - cargo build\n"}),
            ("Taskfile without npm", {"Taskfile.yml": "tasks:\n  build:\n    cmds:\n      - cargo build\n"}),
            ("docs without npm", {".github/ISSUE_TEMPLATE/bug.md": "Run cargo build first\n"}),
        )
        for label, files in scope_clean:
            expect_evidence(files, "MISSING", "scope stays calm: " + label)

        # --require-install-evidence only upgrades MISSING, never a finding.
        proof_root = root / "proof-tree"
        (proof_root / "apps/desktop/ui").mkdir(parents=True)
        (proof_root / "apps/desktop/ui/.npmrc").write_text("ignore-scripts=true\n", encoding="utf-8")
        result, rc = run(
            fs_lock,
            None,
            cache,
            False,
            now,
            True,
            {},
            lifecycle_policy=policy,
            repo_root=proof_root,
            install_command="npm ci --ignore-scripts",
            require_install_evidence=True,
        )
        expect(rc == 2 and result["installEvidence"]["status"] == "MISSING", "required install evidence missing is incomplete")
        (proof_root / ".github" / "workflows").mkdir(parents=True)
        (proof_root / ".github" / "workflows" / "ci.yml").write_text(inline, encoding="utf-8")
        result, rc = run(
            fs_lock,
            None,
            cache,
            False,
            now,
            True,
            {},
            lifecycle_policy=policy,
            repo_root=proof_root,
            install_command="npm ci --ignore-scripts",
            require_install_evidence=True,
        )
        expect(
            rc == 0 and result["installEvidence"]["status"] == "PASS",
            "required install evidence passes when the exact line exists",
        )

    return {"checks": len(checks), "passed": len(checks), "self_test": "PASS"}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--cache-dir", type=Path)
    parser.add_argument("--fetch", action="store_true", help="GET registry metadata and cache it")
    parser.add_argument("--initial", action="store_true", help="first lock; treat every entry as new")
    parser.add_argument("--advisories", type=Path, help="JSON map name@version -> advisory list")
    parser.add_argument("--lifecycle-allowlist", type=Path, default=Path(__file__).resolve().parent / "g5" / "npm-lifecycle-allowlist.json")
    parser.add_argument("--repo-root", type=Path, default=Path("."))
    parser.add_argument("--install-command", help="must be exactly: npm ci --ignore-scripts")
    parser.add_argument("--require-install-evidence", action="store_true", help="require a CI/script line with npm ci --ignore-scripts")
    parser.add_argument("--now", type=int, help="unix time override for deterministic checks")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        result = self_test()
        print(json.dumps(result, indent=2))
        return 0
    now = args.now if args.now is not None else int(time.time())
    advisories = None
    if args.advisories:
        try:
            raw = _load(args.advisories)
            advisories = raw.get("advisories", raw) if isinstance(raw, dict) else {}
        except (OSError, json.JSONDecodeError):
            print(json.dumps({"status": "INCOMPLETE", "reason": "advisories parse failed"}, indent=2))
            return 2
    policy = None
    if args.lifecycle_allowlist:
        policy, policy_error = load_lifecycle_policy(args.lifecycle_allowlist)
        if policy_error:
            print(json.dumps({"status": "INCOMPLETE", "reason": policy_error}, indent=2))
            return 2
    result, rc = run(
        args.lock,
        args.baseline,
        args.cache_dir,
        args.fetch,
        now,
        args.initial,
        advisories,
        lifecycle_policy=policy,
        repo_root=args.repo_root,
        install_command=args.install_command,
        require_install_evidence=args.require_install_evidence,
    )
    print(json.dumps(result, indent=2, sort_keys=True))
    return rc


if __name__ == "__main__":
    sys.exit(main())
