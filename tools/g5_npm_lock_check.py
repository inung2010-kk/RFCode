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
import urllib.parse
import urllib.request

AGE_SECONDS = 168 * 60 * 60
SCRIPT_KEYS = ("preinstall", "install", "postinstall")
REGISTRY = "https://registry.npmjs.org/"
NPM_WORD = re.compile(r"(?<![\w-])npm(?![\w-])")
IGNORE_SCRIPTS_WORD = re.compile(r"(?<!\w)ignore-scripts(?!\w)")
FOLDED_RUN = re.compile(r"^\s*(?:-\s*)?run:\s*>[-+]?\s*$")
SHELL_CONTINUATION = re.compile(r"^\s*(?:&&|\|\||\||;|&)\s*\S")
INSTALL_EVIDENCE_LINES = (
    "npm ci --ignore-scripts",
    "run: npm ci --ignore-scripts",
)
YAML_CACHE_LINE = "cache: npm"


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

    The gate deliberately does not interpret shell or YAML. Only the two exact
    forms are proof; leading/trailing whitespace and one YAML list marker are
    ignored. Quotes, comments, extra options, additional tokens and shell
    connectors are never proof and make the line a finding.
    """
    line = raw.strip()
    if line[:1] == "-" and (len(line) == 1 or line[1].isspace()):
        line = line[1:].strip()
    if line in INSTALL_EVIDENCE_LINES:
        return line
    return None


def _npm_finding(path, root, line_number, raw, script=None, reason=None):
    item = {
        "path": path.relative_to(root).as_posix(),
        "line": line_number,
        "command": raw.strip(),
        "reason": reason or "line is not an exact allowed install line",
    }
    if script is not None:
        item["script"] = script
    return item


def _install_evidence(repo_root):
    """Fail-closed exact-line scan for npm install evidence.

    Every line in a scanned file that contains the word ``npm`` must be
    exactly ``npm ci --ignore-scripts`` or ``run: npm ci --ignore-scripts``,
    ignoring only surrounding whitespace and one YAML list marker. A line that
    contains the standalone token ``ignore-scripts`` is held to the same rule.
    The one non-command exception is the exact YAML key ``cache: npm``.
    Comments, echo text, step names, quoted forms, option variants and
    connectors are findings by design; a false positive is fixed in the
    workflow, never by teaching this gate shell or YAML semantics. Folded
    ``run: >`` headers are rejected because their lines are not standalone.
    """
    root = Path(repo_root)
    evidence, forbidden = [], []

    def scan_lines(path, text, script=None, yaml_mode=False):
        lines = text.splitlines()
        for index, raw in enumerate(lines):
            line_number = index + 1
            if yaml_mode and FOLDED_RUN.match(raw):
                forbidden.append(
                    _npm_finding(
                        path,
                        root,
                        line_number,
                        raw,
                        script,
                        "folded run block is ambiguous; use run: |",
                    )
                )
                continue
            if raw.strip() == YAML_CACHE_LINE:
                continue
            command = _allowed_install_line(raw)
            if command:
                if yaml_mode and command.startswith("run:") and index + 1 < len(lines):
                    if SHELL_CONTINUATION.match(lines[index + 1]):
                        forbidden.append(
                            _npm_finding(
                                path,
                                root,
                                line_number,
                                raw,
                                script,
                                "shell continuation after an exact run line",
                            )
                        )
                        continue
                evidence.append(
                    {
                        "path": path.relative_to(root).as_posix(),
                        "line": line_number,
                        "command": command,
                    }
                )
                continue
            if NPM_WORD.search(raw) or IGNORE_SCRIPTS_WORD.search(raw):
                forbidden.append(_npm_finding(path, root, line_number, raw, script))

    candidates = set()
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [
            name
            for name in dirnames
            if name not in (".git", "node_modules", "target", "dist", "build", ".venv", "venv")
        ]
        current = Path(dirpath)
        in_github = ".github" in current.relative_to(root).parts
        for name in filenames:
            path = current / name
            if in_github:
                candidates.add(path)
            elif name == "package.json" or name == "Makefile" or name.endswith((".sh", ".mk")):
                candidates.add(path)
    for path in sorted(candidates):
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        in_github = ".github" in path.relative_to(root).parts
        if path.name == "package.json" and not in_github:
            try:
                body = json.loads(text)
            except json.JSONDecodeError:
                scan_lines(path, text)
                continue
            scripts = body.get("scripts") if isinstance(body, dict) else None
            if isinstance(scripts, dict):
                for key, command in scripts.items():
                    if isinstance(command, str):
                        scan_lines(path, command, script=str(key))
        elif in_github:
            scan_lines(path, text, yaml_mode=True)
        else:
            scan_lines(path, text)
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

        # Static install evidence: only an exact allow line is proof. Every
        # other line containing the word npm is a finding (fail-closed).
        evidence_root = root / "evidence-tree"
        evidence_root.mkdir()
        counter = {"n": 0}

        def evidence_fixture(files):
            counter["n"] += 1
            tree = evidence_root / ("case-%02d" % counter["n"])
            for relative, content in files.items():
                target = tree / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8")
            return _install_evidence(tree)

        def expect_evidence(files, status, label):
            found = evidence_fixture(files)
            expect(found["status"] == status, label)
            return found

        yaml_block = (
            "jobs:\n  build:\n    steps:\n      - name: Install\n"
            "        run: |\n          npm ci --ignore-scripts\n"
        )
        expect_evidence({".github/workflows/ci.yml": "run: npm ci --ignore-scripts\n"}, "PASS", "exact run line is evidence")
        expect_evidence(
            {".github/workflows/ci.yml": "      - run: npm ci --ignore-scripts\n"},
            "PASS",
            "one YAML list marker around the exact line is allowed",
        )
        expect_evidence(
            {".github/workflows/ci.yml": "\t- run: npm ci --ignore-scripts\t\n"},
            "PASS",
            "surrounding whitespace around the exact line is allowed",
        )
        expect_evidence({".github/workflows/ci.yml": "run: npm ci --ignore-scripts\r\n"}, "PASS", "CRLF line ending is allowed")
        expect_evidence({".github/workflows/ci.yml": yaml_block}, "PASS", "exact line inside a YAML block is evidence")
        expect_evidence(
            {"script/install.sh": "#!/bin/sh\nnpm ci --ignore-scripts\n"},
            "PASS",
            "exact line in a nested shell script is evidence",
        )
        expect_evidence(
            {"package.json": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts"}})},
            "PASS",
            "exact package.json script is evidence",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - uses: actions/setup-node@v4\n"
                    "        with:\n          cache: npm\n"
                )
            },
            "MISSING",
            "exact cache: npm is not a finding but is not evidence",
        )
        found = evidence_fixture(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - uses: actions/setup-node@v4\n"
                    "        with:\n          cache: npm\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            }
        )
        expect(found["status"] == "PASS" and len(found["evidence"]) == 1, "cache: npm beside exact evidence passes")
        expect_evidence(
            {".github/workflows/ci.yml": "run: pnpm install\nrun: npm-run-all build\n"},
            "MISSING",
            "pnpm and npm-run-all are not the npm word",
        )

        # Any extra token, quote, comment or option on the line is a finding,
        # even when an exact evidence line exists in the same file.
        forbidden_lines = (
            ("comment attached", "run: npm ci --ignore-scripts # safe"),
            ("connector attached", "run: npm ci --ignore-scripts && npm install"),
            ("pipe attached", "run: npm ci --ignore-scripts 2>&1 | tee log"),
            ("false value", "run: npm ci --ignore-scripts=false"),
            ("true value", "run: npm ci --ignore-scripts=true"),
            ("separate false value", "run: npm ci --ignore-scripts false"),
            ("double-quoted command", 'run: "npm ci --ignore-scripts"'),
            ("single-quoted command", "run: 'npm ci --ignore-scripts'"),
            ("extra inner space", "run:  npm ci --ignore-scripts"),
            ("prefix option", "run: npm --prefix apps/desktop/ui ci --ignore-scripts"),
            ("clean-install", "run: npm clean-install --ignore-scripts"),
            ("echoed command", "run: echo npm ci --ignore-scripts"),
            ("step name", "name: Install npm deps"),
            ("cache command", "run: npm cache clean --force"),
            ("install command", "run: npm install"),
            ("update command", "run: npm update"),
            ("short abbreviation", "run: npm ci --ig=false"),
            ("short ignore", "run: npm ci --ign=false"),
            ("short ignore 2", "run: npm ci --igno=false"),
            ("short ignore 3", "run: npm ci --ignor=false"),
            ("short no", "run: npm ci --no-ign"),
            ("no- prefix", "run: npm ci --no-ignore-scripts"),
            ("no- prefix with value", "run: npm ci --no-ignore-scripts=true"),
            ("command substitution", "run: $(npm install)"),
            ("backtick substitution", "run: `npm install`"),
            ("quoted cache value", "cache: 'npm'"),
            ("cache with comment", "cache: npm # node"),
            ("comment mentioning npm", "# npm install"),
            ("flow mapping", "- {name: install, run: npm install}"),
            ("quoted key", '"run": npm install'),
            ("anchor", "- &install npm install"),
            ("continuation", "run: echo hi\n        && npm install"),
            ("redirection trick", "true &>/dev/null&npm install"),
            ("pipe to dash", 'echo "npm install" | dash'),
            ("pipe to env bash", 'echo "npm install" | env bash'),
            ("echo dash name", "echo-run npm install"),
            ("with input", "with:\n          command: npm install"),
            ("custom shell", "shell: npm install"),
            ("standalone flag line", "ignore-scripts=false"),
            ("standalone negation line", "--no-ignore-scripts"),
        )
        for label, line in forbidden_lines:
            found = evidence_fixture(
                {".github/workflows/ci.yml": "run: npm ci --ignore-scripts\n" + line + "\n"}
            )
            expect(found["status"] == "FAIL", "exact evidence plus forbidden line fails: " + label)

        # GUARD r6 H-1: line comments must not erase later block lines.
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          # install deps\n          npm install\n"
                )
            },
            "FAIL",
            "H-1 comment line before npm install fails",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          npm ci --ignore-scripts # safe\n"
                    "          npm install --ignore-scripts=false\n"
                )
            },
            "FAIL",
            "H-1 comment attached to evidence cannot hide a later command",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: |\n"
                    "          # install\n          npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "H-1 ordinary comment before exact evidence still passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: >\n"
                    "          npm ci --ignore-scripts\n\n          --no-ignore-scripts\n"
                )
            },
            "FAIL",
            "folded continuation cannot negate ignore-scripts on its own line",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: >\n"
                    "          npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "folded run header is rejected even with an exact line",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run: npm ci --ignore-scripts\n          && sh deploy.sh\n"
                )
            },
            "FAIL",
            "shell continuation after an exact run line is rejected",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run: npm ci --ignore-scripts\n"
                    "        env:\n          CI: true\n"
                )
            },
            "PASS",
            "an env mapping after an exact run line is not a continuation",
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

        # Recursive scripts and Makefiles are scanned line by line.
        expect_evidence({"tools/deploy.sh": "npm install\n"}, "FAIL", "nested shell script is scanned")
        expect_evidence({"Makefile": "install:\n\tnpm install\n"}, "FAIL", "Makefile recipe is scanned")
        expect_evidence({"script/rules.mk": "install:\n\tnpm install\n"}, "FAIL", "nested .mk file is scanned")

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
        (proof_root / ".github" / "workflows" / "ci.yml").write_text(
            "run: npm ci --ignore-scripts\n", encoding="utf-8"
        )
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
