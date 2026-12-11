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
import calendar
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import urllib.parse
import urllib.request

AGE_SECONDS = 168 * 60 * 60
SCRIPT_KEYS = ("preinstall", "install", "postinstall")
REGISTRY = "https://registry.npmjs.org/"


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
            return _load(path), "cache"
    if not fetch:
        return None, "missing"
    url = REGISTRY + urllib.parse.quote(name, safe="")
    request = urllib.request.Request(url, method="GET", headers={"Accept": "application/json"})
    with urllib.request.urlopen(request, timeout=20) as response:  # GET only
        packument = json.loads(response.read().decode("utf-8"))
    data = dict((packument.get("versions") or {}).get(version) or {})
    if not data:
        return None, "missing"
    data.setdefault("published", (packument.get("time") or {}).get(version))
    data["license"] = data.get("license") or packument.get("license")
    if cache_dir:
        path = _cache_path(cache_dir, name, version)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(data, sort_keys=True), encoding="utf-8")
    return data, "network"


def _published_seconds(meta, now):
    published = meta.get("time") if isinstance(meta.get("time"), dict) else None
    if isinstance(published, str):
        published = published
    elif isinstance(published, dict):
        published = published.get(meta.get("version", ""))
    if not published:
        # npm packument exposes time[version]; a direct version document may use "time" as string.
        published = meta.get("published")
    if not isinstance(published, str):
        return None
    try:
        # ISO-8601 Z or +00:00; timegm handles the common registry format.
        text = published.replace("Z", "+00:00")
        if text.endswith("+00:00"):
            seconds = calendar.timegm(time.strptime(text[:-6], "%Y-%m-%dT%H:%M:%S"))
        else:
            seconds = calendar.timegm(time.strptime(text[:19], "%Y-%m-%dT%H:%M:%S"))
        return int(seconds)
    except (ValueError, OverflowError):
        return None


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


def _check_entry(entry, meta, now, campaign_advisory=None):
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
    if meta.get("hasInstallScript"):
        reasons.append("lifecycle script")
    if isinstance(scripts, dict):
        for key in SCRIPT_KEYS:
            if scripts.get(key):
                reasons.append("lifecycle script")
                break
    if not meta.get("license"):
        reasons.append("license missing")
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


def run(lock_path, baseline_path, cache_dir, fetch, now, initial, advisories=None):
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
    for entry in sorted(added + changed, key=lambda item: (item["name"], item["version"], item["path"])):
        meta, source = _registry_meta(entry["name"], entry["version"], cache_dir, fetch)
        advisory = advisories.get(entry["name"] + "@" + entry["version"], []) if advisories is not None else None
        reasons, age_hours = _check_entry(entry, meta, now, advisory)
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
                "integritySha256": hashlib.sha256((entry.get("integrity") or "").encode()).hexdigest()
                if entry.get("integrity")
                else None,
                "verdict": "FAIL" if reasons else "PASS",
                "reasons": reasons,
            }
        )
    result["summary"]["failed"] = failures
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

    return {"checks": len(checks), "passed": len(checks), "self_test": "PASS"}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--cache-dir", type=Path)
    parser.add_argument("--fetch", action="store_true", help="GET registry metadata and cache it")
    parser.add_argument("--initial", action="store_true", help="first lock; treat every entry as new")
    parser.add_argument("--advisories", type=Path, help="JSON map name@version -> advisory list")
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
    result, rc = run(args.lock, args.baseline, args.cache_dir, args.fetch, now, args.initial, advisories)
    print(json.dumps(result, indent=2, sort_keys=True))
    return rc


if __name__ == "__main__":
    sys.exit(main())
