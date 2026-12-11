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
import shlex
import sys
import tempfile
import time
import urllib.parse
import urllib.request

AGE_SECONDS = 168 * 60 * 60
SCRIPT_KEYS = ("preinstall", "install", "postinstall")
REGISTRY = "https://registry.npmjs.org/"
NPM_VALUE_OPTIONS = {
    "--prefix",
    "-C",
    "--registry",
    "--userconfig",
    "--globalconfig",
    "--cache",
    "--workspace",
    "-w",
    "--include",
    "--omit",
    "--loglevel",
    "--tag",
    "--access",
    "--otp",
    "--before",
    "--since",
    "--depth",
    "--scope",
    "--script-shell",
    "--install-strategy",
    "--location",
    "--prefer-dedupe",
}
NPM_BOOLEAN_OPTIONS = {
    "-g",
    "--global",
    "-S",
    "--save",
    "-D",
    "--save-dev",
    "-O",
    "--save-optional",
    "-E",
    "--save-exact",
    "--save-peer",
    "--save-bundle",
    "--no-save",
    "--package-lock-only",
    "--no-package-lock",
    "--ignore-scripts",
    "--foreground-scripts",
    "--no-audit",
    "--no-fund",
    "--dry-run",
    "--json",
    "--long",
    "--parseable",
    "--global-style",
    "--legacy-peer-deps",
    "--strict-peer-deps",
    "--prefer-offline",
    "--prefer-online",
    "--offline",
    "--no-progress",
    "-s",
    "--silent",
    "-q",
    "--quiet",
    "--verbose",
    "--no-color",
    "--color",
    "--unicode",
    "--no-unicode",
    "-y",
    "--yes",
    "-f",
    "--force",
    "--workspaces",
    "--include-workspace-root",
    "--install-links",
    "--no-bin-links",
    "--bin-links",
    "--no-optional",
    "--optional",
}
NPM_INSTALL_SUBCOMMANDS = {"ci", "clean-install", "install", "isntall", "i", "add", "in"}
NPM_NON_INSTALL_SUBCOMMANDS = {
    "access",
    "audit",
    "bin",
    "bugs",
    "c",
    "completion",
    "config",
    "create",
    "dedupe",
    "deprecate",
    "dist-tag",
    "docs",
    "doctor",
    "exec",
    "explain",
    "explore",
    "fund",
    "help",
    "home",
    "hook",
    "info",
    "init",
    "link",
    "list",
    "login",
    "logout",
    "ls",
    "outdated",
    "owner",
    "pack",
    "ping",
    "prefix",
    "profile",
    "prune",
    "publish",
    "query",
    "repo",
    "restart",
    "root",
    "run",
    "search",
    "shrinkwrap",
    "start",
    "stop",
    "team",
    "test",
    "token",
    "unlink",
    "unpublish",
    "update",
    "version",
    "view",
    "whoami",
    "why",
    "x",
}
SHELL_NOISE = str.maketrans({'"': " ", "'": " ", "`": " ", "$": " ", "(": " ", ")": " ", "{": " ", "}": " "})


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


def _strip_shell_comment(line):
    quote = None
    index = 0
    while index < len(line):
        ch = line[index]
        if quote:
            if ch == "\\" and quote != "'":
                index += 2
                continue
            if ch == quote:
                quote = None
            index += 1
            continue
        if ch in "'\"`":
            quote = ch
            index += 1
            continue
        if ch == "#" and (index == 0 or line[index - 1].isspace()):
            return line[:index]
        index += 1
    return line


def _ignore_scripts_ok(tokens):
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
    return False


def _npm_commands(text):
    """Yield (command, (subcommand, tokens)) for every npm token in the text.

    Shell connectors start a new command. Quoting, command substitution and
    backticks are neutralised before tokenization. An npm token that cannot be
    parsed yields a parsed value of None so the caller fails closed instead of
    skipping it.
    """
    text = _strip_shell_comment(text)
    for segment in re.split(r"&&|\|\||;|\||&|\n", text):
        for match in re.finditer(r"(?<![\w-])npm(?![\w-])", segment):
            command = " ".join(segment[match.start() :].strip().split())
            clean = command.translate(SHELL_NOISE)
            try:
                tokens = shlex.split(clean)
            except ValueError:
                yield command, None
                continue
            if not tokens or tokens[0] != "npm":
                yield command, None
                continue
            index = 1
            unknown_option = False
            while index < len(tokens) and tokens[index].startswith("-"):
                token = tokens[index]
                key = token.split("=", 1)[0]
                if key in NPM_VALUE_OPTIONS:
                    if "=" in token:
                        index += 1
                    elif index + 1 < len(tokens):
                        index += 2
                    else:
                        unknown_option = True
                        break
                elif token in NPM_BOOLEAN_OPTIONS:
                    index += 1
                else:
                    unknown_option = True
                    break
            if unknown_option:
                yield command, (None, tokens)
                continue
            subcommand = tokens[index] if index < len(tokens) and not tokens[index].startswith("-") else None
            yield command, (subcommand, tokens)


def _install_evidence(repo_root):
    """Statically check CI, scripts and package.json for npm install commands.

    This is evidence, not execution: the gate never runs npm. A forbidden
    command fails; a declared command with no matching script is recorded as
    missing (the declaration and .npmrc remain the primary proof).
    """
    root = Path(repo_root)
    evidence, forbidden = [], []

    def record(path, line_number, command, parsed):
        item = {"path": path.relative_to(root).as_posix(), "line": line_number, "command": command}
        if parsed is not None:
            subcommand, tokens = parsed
            if subcommand in NPM_NON_INSTALL_SUBCOMMANDS:
                return
            if subcommand in NPM_INSTALL_SUBCOMMANDS:
                if subcommand == "ci" and _ignore_scripts_ok(tokens):
                    evidence.append(item)
                    return
                forbidden.append(item)
                return
            if subcommand is None and any(token in ("--version", "-v", "--help", "-h") for token in tokens):
                return
        forbidden.append(item)

    def scan_text(path, text):
        for line_number, raw in enumerate(text.splitlines(), 1):
            for command, parsed in _npm_commands(raw):
                record(path, line_number, command, parsed)

    candidates = set()
    for pattern in (".github/**/*.yml", ".github/**/*.yaml", "script/*.sh", "scripts/*.sh", "tools/*.sh", "Makefile"):
        for path in root.glob(pattern):
            if path.is_file():
                candidates.add(path)
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [
            name for name in dirnames if name not in (".git", "node_modules", "target", "dist", "build", ".venv", "venv")
        ]
        if "package.json" in filenames:
            candidates.add(Path(dirpath) / "package.json")
    for path in sorted(candidates):
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        if path.name == "package.json":
            try:
                body = json.loads(text)
            except json.JSONDecodeError:
                continue
            scripts = body.get("scripts") if isinstance(body, dict) else None
            if isinstance(scripts, dict):
                for command in scripts.values():
                    if isinstance(command, str):
                        for parsed_command, parsed in _npm_commands(command):
                            record(path, 0, parsed_command, parsed)
        else:
            scan_text(path, text)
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

        # Static install evidence: a forbidden command fails, matching command is recorded.
        workflow = root / ".github" / "workflows"
        workflow.mkdir(parents=True)
        (workflow / "ci.yml").write_text("run: npm ci --ignore-scripts\n", encoding="utf-8")
        result, rc = run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")
        expect(rc == 0 and result["installEvidence"]["status"] == "PASS", "matching CI install command is recorded")
        result, rc = run(
            fs_lock,
            None,
            cache,
            False,
            now,
            True,
            {},
            lifecycle_policy=policy,
            repo_root=root,
            install_command="npm ci --ignore-scripts",
            require_install_evidence=True,
        )
        expect(rc == 0, "required install evidence passes when present")
        (workflow / "ci.yml").write_text("run: npm install\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "npm install in CI contradicts the declaration",
        )
        (workflow / "ci.yml").write_text("run: npm --prefix apps/desktop/ui ci --ignore-scripts\n", encoding="utf-8")
        result, rc = run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")
        expect(rc == 0 and result["installEvidence"]["status"] == "PASS", "npm --prefix ci --ignore-scripts is evidence")
        (workflow / "ci.yml").write_text("run: npm --prefix apps/desktop/ui install --ignore-scripts\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "npm --prefix install is forbidden",
        )
        (workflow / "ci.yml").write_text("run: npm clean-install --ignore-scripts\n", encoding="utf-8")
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "npm clean-install is forbidden",
        )
        (workflow / "ci.yml").write_text(
            "run: npm ci --ignore-scripts\nrun: npm install\n", encoding="utf-8"
        )
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "a forbidden command fails even beside matching evidence",
        )
        (workflow / "ci.yml").write_text("run: npm ci --ignore-scripts\n", encoding="utf-8")
        (root / "package.json").write_text(
            json.dumps({"scripts": {"postinstall": "npm install"}}), encoding="utf-8"
        )
        expect(
            run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
            "package.json npm install is forbidden",
        )
        (root / "package.json").write_text(
            json.dumps({"scripts": {"install:ci": "npm --prefix apps/desktop/ui ci --ignore-scripts"}}),
            encoding="utf-8",
        )
        result, rc = run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")
        expect(rc == 0 and result["installEvidence"]["status"] == "PASS", "package.json matching evidence is recorded")

        # Token-level judgment: a false value, a second command, or an echoed flag is not proof.
        for label, command in (
            ("ignore-scripts=false is not evidence", "npm ci --ignore-scripts=false"),
            ("a second npm install still fails", "npm ci --ignore-scripts && npm install"),
            ("an echoed --ignore-scripts is not evidence", "npm ci && echo --ignore-scripts"),
            ("a semicolon-separated npm install still fails", "npm ci --ignore-scripts; npm install"),
            ("a single & connector still fails", "npm ci & npm install"),
            ("ignore-scripts with a false value still fails", "npm ci --ignore-scripts false"),
            ("double-quoted npm install still fails", 'run: "npm install"'),
            ("single-quoted npm install still fails", "run: 'npm install'"),
            ("command substitution npm install still fails", "$(npm install)"),
            ("backtick npm install still fails", "`npm install`"),
            ("parenthesized npm install still fails", "(npm install)"),
            ("an echoed npm install still fails", 'echo "npm install"'),
        ):
            (workflow / "ci.yml").write_text("run: " + command + "\n", encoding="utf-8")
            expect(
                run(fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts")[1] == 1,
                label,
            )
        for label, command in (
            ("ignore-scripts=true is evidence", "npm ci --ignore-scripts=true"),
            ("a later boolean flag is evidence", "npm ci --ignore-scripts --foreground-scripts"),
        ):
            (workflow / "ci.yml").write_text("run: " + command + "\n", encoding="utf-8")
            result, rc = run(
                fs_lock, None, cache, False, now, True, {}, lifecycle_policy=policy, repo_root=root, install_command="npm ci --ignore-scripts"
            )
            expect(rc == 0 and result["installEvidence"]["status"] == "PASS", label)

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
