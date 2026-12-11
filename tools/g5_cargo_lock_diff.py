#!/usr/bin/env python3
"""G5-1 desktop Cargo.lock diff gate (stdlib only).

Compares a before/after Cargo.lock and combines the after side with a
`cargo metadata --filter-platform aarch64-apple-darwin --locked --offline`
JSON file. Added or changed registry crates must have a checksum, a license,
and resolved features. Advisory data is required when there is a diff; without
it the gate is INCOMPLETE, not PASS.

No cargo build, no target code execution, no network. The caller supplies the
metadata JSON and an optional advisory JSON, so the same evidence can be
rechecked offline.
"""
import argparse
import json
from pathlib import Path
import sys

CRYPTO = {
    "aes-gcm",
    "ctr",
    "ghash",
    "phf",
    "phf_codegen",
    "phf_generator",
    "phf_macros",
    "phf_shared",
    "polyval",
    "rand_core",
    "siphasher",
    "universal-hash",
}


def parse_lock(path):
    packages = []
    current = None
    in_deps = False
    with open(path, "r", encoding="utf-8") as fh:
        for raw in fh:
            line = raw.strip()
            if line == "[[package]]":
                if current:
                    packages.append(current)
                current = {"name": None, "version": None, "source": None, "checksum": None, "dependencies": []}
                in_deps = False
            elif current is not None:
                if line.startswith("name = "):
                    current["name"] = _quoted(line[7:])
                elif line.startswith("version = "):
                    current["version"] = _quoted(line[10:])
                elif line.startswith("source = "):
                    current["source"] = _quoted(line[9:])
                elif line.startswith("checksum = "):
                    current["checksum"] = _quoted(line[11:])
                elif line.startswith("dependencies = ["):
                    in_deps = True
                elif in_deps:
                    if line == "]":
                        in_deps = False
                    elif line.startswith('"'):
                        current["dependencies"].append(_quoted(line))
    if current:
        packages.append(current)
    return [p for p in packages if p["name"] and p["version"]]


def _quoted(text):
    text = text.strip().rstrip(",")
    if len(text) >= 2 and text[0] == '"' and text[-1] == '"':
        return text[1:-1]
    return text


def _key(name, version):
    return name + "@" + version


def _is_registry_source(source):
    return isinstance(source, str) and source.startswith(("registry+", "sparse+"))


def metadata_map(metadata):
    packages = {}
    duplicate_keys = set()

    def new_slot():
        return {
            "license": None,
            "source": None,
            "features": None,
            "features_present": False,
            "features_invalid": False,
            "resolve_present": False,
            "registry_resolve_present": False,
            "source_mismatch": False,
            "node_source": None,
            "duplicate": False,
        }

    for item in metadata.get("packages", []):
        key = _key(item.get("name"), item.get("version"))
        if key in packages:
            duplicate_keys.add(key)
            continue
        slot = new_slot()
        slot["license"] = item.get("license")
        slot["source"] = item.get("source")
        packages[key] = slot
    node_keys = set()
    resolve = metadata.get("resolve") or {}
    for node in resolve.get("nodes", []):
        ident = node.get("id", "")
        # registry+https://...#name@version or path+file:///...#name@version
        if not isinstance(ident, str) or "#" not in ident:
            continue
        frag = ident.rsplit("#", 1)[1]
        if "@" not in frag:
            continue
        name, version = frag.rsplit("@", 1)
        key = name + "@" + version
        if key in node_keys:
            duplicate_keys.add(key)
        node_keys.add(key)
        slot = packages.setdefault(key, new_slot())
        slot["resolve_present"] = True
        if ident.startswith(("registry+", "sparse+")):
            slot["registry_resolve_present"] = True
            node_source = ident.rsplit("#", 1)[0]
            slot["node_source"] = node_source
            source = slot.get("source")
            if _is_registry_source(source) and source != node_source:
                slot["source_mismatch"] = True
            raw_features = node.get("features")
            if isinstance(raw_features, list) and all(isinstance(value, str) for value in raw_features):
                slot["features"] = sorted(raw_features)
                slot["features_present"] = True
            elif isinstance(raw_features, list):
                slot["features_invalid"] = True
            else:
                slot["features"] = None
                slot["features_present"] = False
    for key in duplicate_keys:
        packages.setdefault(key, new_slot())["duplicate"] = True
    return packages


def _changes(before, after):
    before_by_name = {}
    for pkg in before:
        before_by_name.setdefault(pkg["name"], set()).add(pkg["version"])
    after_by_name = {}
    for pkg in after:
        after_by_name.setdefault(pkg["name"], set()).add(pkg["version"])
    added, changed, removed = [], [], []
    for pkg in after:
        versions = before_by_name.get(pkg["name"])
        if versions is None:
            added.append(pkg)
        elif pkg["version"] not in versions:
            changed.append(pkg)
        else:
            old = next(p for p in before if p["name"] == pkg["name"] and p["version"] == pkg["version"])
            if old.get("checksum") != pkg.get("checksum") or old.get("source") != pkg.get("source"):
                changed.append(pkg)
    for pkg in before:
        if pkg["version"] not in after_by_name.get(pkg["name"], set()):
            removed.append(pkg)
    return added, changed, removed


def run(before_path, after_path, metadata_path, advisory_path):
    result = {
        "schema": "g5-cargo-lock-gate/v1",
        "before": str(before_path),
        "after": str(after_path),
        "status": "INCOMPLETE",
        "target": "aarch64-apple-darwin",
        "summary": {"added": 0, "changed": 0, "removed": 0, "cryptoAdded": 0, "failed": 0},
        "entries": [],
        "limitations": [],
    }
    try:
        before = parse_lock(before_path)
        after = parse_lock(after_path)
    except OSError as exc:
        result["reason"] = "lock read failed: " + type(exc).__name__
        return result, 2
    try:
        meta = metadata_map(json.loads(Path(metadata_path).read_text(encoding="utf-8")))
    except (OSError, json.JSONDecodeError) as exc:
        result["reason"] = "metadata read failed: " + type(exc).__name__
        return result, 2
    advisory = None
    if advisory_path:
        try:
            advisory = json.loads(Path(advisory_path).read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            result["reason"] = "advisory read failed: " + type(exc).__name__
            return result, 2
    added, changed, removed = _changes(before, after)
    result["summary"].update(
        {"added": len(added), "changed": len(changed), "removed": len(removed)}
    )
    if (added or changed) and advisory is None:
        result["reason"] = "advisory data is missing for a non-empty lock diff"
        return result, 2

    failures = 0
    for label, packages in (("added", added), ("changed", changed)):
        for pkg in sorted(packages, key=lambda item: (item["name"], item["version"])):
            key = _key(pkg["name"], pkg["version"])
            info = meta.get(key, {})
            reasons = []
            lock_source = pkg.get("source")
            meta_source = info.get("source")
            source = lock_source or meta_source or ""
            registry = source.startswith(("registry+", "sparse+"))
            unsupported = bool(source) and not registry and not source.startswith("path+")
            if lock_source and meta_source and lock_source != meta_source:
                reasons.append("lock source does not match metadata source")
            if unsupported:
                reasons.append("unsupported non-registry source")
            if registry:
                if not pkg.get("checksum"):
                    reasons.append("checksum missing")
                if not info.get("license"):
                    reasons.append("license missing")
                advisories = (advisory or {}).get(key, [])
                if advisories:
                    reasons.append("advisory")
            else:
                if not info.get("license"):
                    reasons.append("license missing")
            features = info.get("features")
            features_present = bool(info.get("features_present"))
            if info.get("duplicate"):
                reasons.append("duplicate name@version in metadata")
            if info.get("source_mismatch"):
                reasons.append("registry source does not match resolve node")
            if registry:
                if not info.get("registry_resolve_present"):
                    reasons.append("resolve node missing")
                elif not features_present:
                    reasons.append(
                        "features entry is not a string"
                        if info.get("features_invalid")
                        else "features missing"
                    )
            if reasons:
                failures += 1
            if pkg["name"] in CRYPTO:
                result["summary"]["cryptoAdded"] += 1
            result["entries"].append(
                {
                    "change": label,
                    "name": pkg["name"],
                    "version": pkg["version"],
                    "source": pkg.get("source"),
                    "checksum": pkg.get("checksum"),
                    "license": info.get("license"),
                    "features": features,
                    "advisory": (advisory or {}).get(key, []),
                    "verdict": "FAIL" if reasons else "PASS",
                    "reasons": reasons,
                }
            )
    result["summary"]["failed"] = failures
    result["status"] = "FAIL" if failures else "PASS"
    return result, 1 if failures else 0


def _lock(packages):
    lines = ["version = 4", ""]
    for pkg in packages:
        lines.append("[[package]]")
        lines.append('name = "%s"' % pkg["name"])
        lines.append('version = "%s"' % pkg["version"])
        if pkg.get("source"):
            lines.append('source = "%s"' % pkg["source"])
        if pkg.get("checksum"):
            lines.append('checksum = "%s"' % pkg["checksum"])
        lines.append("")
    return "\n".join(lines)


def _metadata(packages):
    body = {"packages": [], "resolve": {"nodes": []}}
    for pkg in packages:
        source = pkg.get("source") or "path+file:///repo"
        if "#" in source:
            source = source.split("#", 1)[0]
        ident = "%s#%s@%s" % (source, pkg["name"], pkg["version"])
        body["packages"].append(
            {
                "name": pkg["name"],
                "version": pkg["version"],
                "license": pkg.get("license"),
                "source": pkg.get("source"),
                "id": ident,
            }
        )
        node = {"id": ident}
        if "features" in pkg:
            node["features"] = pkg["features"]
        body["resolve"]["nodes"].append(node)
    return body


def self_test():
    checks = []
    now = "synthetic"
    with __import__("tempfile").TemporaryDirectory(prefix="g5-cargo-gate-") as directory:
        root = Path(directory)

        def expect(condition, label):
            checks.append(label)
            if not condition:
                raise RuntimeError(label)

        def write(name, text):
            path = root / name
            path.write_text(text, encoding="utf-8")
            return path

        base = [{"name": "a", "version": "1.0.0", "source": "registry+x", "checksum": "aaa"}]
        after = [
            {"name": "a", "version": "1.1.0", "source": "registry+x", "checksum": "bbb"},
            {"name": "newcrate", "version": "2.0.0", "source": "registry+x", "checksum": "ccc"},
            {"name": "local", "version": "0.1.0", "source": None, "checksum": None},
        ]
        meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": ["std"]},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": ["default"]},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        before_p = write("before.lock", _lock(base))
        after_p = write("after.lock", _lock(after))
        meta_p = write("meta.json", json.dumps(meta))
        adv_p = write("advisory.json", "{}")
        result, rc = run(before_p, after_p, meta_p, adv_p)
        expect(rc == 0 and result["status"] == "PASS", "valid added/changed crates pass")
        expect(result["summary"]["added"] == 2 and result["summary"]["changed"] == 1, "added/changed counts")
        a_entry = next(item for item in result["entries"] if item["name"] == "a")
        expect(a_entry["features"] == ["std"], "features preserved")

        empty_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": []},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        empty_p = write("meta-empty-features.json", json.dumps(empty_meta))
        result, rc = run(before_p, after_p, empty_p, adv_p)
        expect(rc == 0 and result["status"] == "PASS", "empty features array is valid")
        expect(next(item for item in result["entries"] if item["name"] == "a")["features"] == [], "empty features recorded")

        missing_features_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x"},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x"},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        missing_features_p = write("meta-missing-features.json", json.dumps(missing_features_meta))
        result, rc = run(before_p, after_p, missing_features_p, adv_p)
        expect(
            rc == 1 and any("features missing" in item["reasons"] for item in result["entries"]),
            "missing features key fails",
        )

        no_node_meta = {
            "packages": [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x"},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x"},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None},
            ],
            "resolve": {"nodes": []},
        }
        no_node_p = write("meta-no-node.json", json.dumps(no_node_meta))
        result, rc = run(before_p, after_p, no_node_p, adv_p)
        expect(
            rc == 1 and any("resolve node missing" in item["reasons"] for item in result["entries"]),
            "missing resolve node fails",
        )

        bad_features_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": "std"},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        bad_features_p = write("meta-bad-features.json", json.dumps(bad_features_meta))
        result, rc = run(before_p, after_p, bad_features_p, adv_p)
        expect(
            rc == 1 and any("features missing" in item["reasons"] for item in result["entries"]),
            "non-list features fails",
        )

        # L-5: every features element must be a string.
        mixed_features_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": [1, None]},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        mixed_features_p = write("meta-mixed-features.json", json.dumps(mixed_features_meta))
        result, rc = run(before_p, after_p, mixed_features_p, adv_p)
        expect(
            rc == 1
            and any("features entry is not a string" in item["reasons"] for item in result["entries"]),
            "non-string features elements fail",
        )

        # L-6: duplicate name@version nodes and packages fail. A registry
        # package needs a registry+ resolve node, not a path node.
        common_meta = {
            "packages": [
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x"},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None},
            ],
            "resolve": {"nodes": [
                {"id": "registry+https://example/#newcrate@2.0.0", "features": []},
                {"id": "path+file:///repo#local@0.1.0", "features": []},
            ]},
        }
        duplicate_node_meta = {
            "packages": [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x"},
            ] + common_meta["packages"],
            "resolve": {"nodes": [
                {"id": "registry+https://example/#a@1.1.0", "features": ["std"]},
                {"id": "registry+https://example/#a@1.1.0", "features": []},
            ] + common_meta["resolve"]["nodes"]},
        }
        duplicate_node_p = write("meta-duplicate-node.json", json.dumps(duplicate_node_meta))
        result, rc = run(before_p, after_p, duplicate_node_p, adv_p)
        expect(
            rc == 1
            and any("duplicate name@version in metadata" in item["reasons"] for item in result["entries"]),
            "duplicate resolve nodes fail",
        )
        path_only_node_meta = {
            "packages": [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x"},
            ] + common_meta["packages"],
            "resolve": {"nodes": [
                {"id": "path+file:///repo#a@1.1.0", "features": ["std"]},
            ] + common_meta["resolve"]["nodes"]},
        }
        path_only_node_p = write("meta-path-node.json", json.dumps(path_only_node_meta))
        result, rc = run(before_p, after_p, path_only_node_p, adv_p)
        expect(
            rc == 1
            and any("resolve node missing" in item["reasons"] for item in result["entries"]),
            "a registry package is not filled by a path resolve node",
        )
        duplicate_package_meta = {
            "packages": [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x"},
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "path+file:///repo"},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x"},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None},
            ],
            "resolve": {"nodes": [
                {"id": "registry+https://example/#a@1.1.0", "features": ["std"]},
                {"id": "registry+https://example/#newcrate@2.0.0", "features": []},
                {"id": "path+file:///repo#local@0.1.0", "features": []},
            ]},
        }
        duplicate_package_p = write("meta-duplicate-package.json", json.dumps(duplicate_package_meta))
        result, rc = run(before_p, after_p, duplicate_package_p, adv_p)
        expect(
            rc == 1
            and any("duplicate name@version in metadata" in item["reasons"] for item in result["entries"]),
            "duplicate package entries fail",
        )

        # L-2: a registry package source must match the registry part of the
        # resolve node id.
        mismatched_source_meta = {
            "packages": [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+https://one.example/index"},
            ] + common_meta["packages"],
            "resolve": {"nodes": [
                {"id": "registry+https://two.example/index#a@1.1.0", "features": ["std"]},
            ] + common_meta["resolve"]["nodes"]},
        }
        mismatched_source_p = write("meta-mismatched-source.json", json.dumps(mismatched_source_meta))
        result, rc = run(before_p, after_p, mismatched_source_p, adv_p)
        expect(
            rc == 1
            and any("registry source does not match resolve node" in item["reasons"] for item in result["entries"]),
            "registry source and resolve node source must match",
        )

        # L-3: sparse+ is a registry and gets the registry checks. A git+
        # source is not a registry and fails closed because it cannot be
        # verified with the registry metadata rules.
        sparse_after = _lock(
            after
            + [{"name": "sp", "version": "3.0.0", "source": "sparse+https://reg.example/index", "checksum": "sss"}]
        )
        sparse_p = write("sparse.lock", sparse_after)
        sparse_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": ["std"]},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
                {"name": "sp", "version": "3.0.0", "license": "MIT", "source": "sparse+https://reg.example/index", "features": []},
            ]
        )
        sparse_meta_p = write("meta-sparse.json", json.dumps(sparse_meta))
        result, rc = run(before_p, sparse_p, sparse_meta_p, adv_p)
        expect(rc == 0 and result["status"] == "PASS", "sparse registry source passes with registry checks")
        git_after = _lock(
            after
            + [{"name": "gitdep", "version": "4.0.0", "source": "git+https://example.invalid/repo", "checksum": None}]
        )
        git_p = write("git.lock", git_after)
        git_meta = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": ["std"]},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
                {"name": "gitdep", "version": "4.0.0", "license": "MIT", "source": "git+https://example.invalid/repo", "features": []},
            ]
        )
        git_meta_p = write("meta-git.json", json.dumps(git_meta))
        result, rc = run(before_p, git_p, git_meta_p, adv_p)
        expect(
            rc == 1
            and any("unsupported non-registry source" in item["reasons"] for item in result["entries"]),
            "git source fails closed",
        )

        # L-2 r14: a sparse+ package source must match the resolve node id.
        sparse_after_one = _lock(
            after
            + [{"name": "sp", "version": "5.0.0", "source": "sparse+https://one.example/index", "checksum": "s"}]
        )
        sparse_one_p = write("sparse-one.lock", sparse_after_one)
        sparse_resolve_mismatch = {
            "packages": meta["packages"] + [
                {"name": "sp", "version": "5.0.0", "license": "MIT", "source": "sparse+https://one.example/index"},
            ],
            "resolve": {"nodes": meta["resolve"]["nodes"] + [
                {"id": "sparse+https://two.example/index#sp@5.0.0", "features": []},
            ]},
        }
        sparse_resolve_p = write("meta-sparse-resolve.json", json.dumps(sparse_resolve_mismatch))
        result, rc = run(before_p, sparse_one_p, sparse_resolve_p, adv_p)
        expect(
            rc == 1
            and any("registry source does not match resolve node" in item["reasons"] for item in result["entries"]),
            "sparse package source must match its resolve node",
        )

        # L-1 r14: the Cargo.lock source must match the metadata package source.
        sparse_lock_meta_mismatch = {
            "packages": meta["packages"] + [
                {"name": "sp", "version": "5.0.0", "license": "MIT", "source": "sparse+https://two.example/index"},
            ],
            "resolve": {"nodes": meta["resolve"]["nodes"] + [
                {"id": "sparse+https://two.example/index#sp@5.0.0", "features": []},
            ]},
        }
        sparse_lock_p = write("meta-sparse-lock.json", json.dumps(sparse_lock_meta_mismatch))
        result, rc = run(before_p, sparse_one_p, sparse_lock_p, adv_p)
        expect(
            rc == 1
            and any("lock source does not match metadata source" in item["reasons"] for item in result["entries"]),
            "lock source must match metadata source",
        )

        cookie_before = write(
            "cookie-before.lock",
            _lock([{"name": "cookie", "version": "0.18.4", "source": "registry+x", "checksum": "old"}]),
        )
        cookie_after = write(
            "cookie-after.lock",
            _lock([{"name": "cookie", "version": "0.18.3", "source": "registry+x", "checksum": "new"}]),
        )
        cookie_meta = _metadata(
            [
                {
                    "name": "cookie",
                    "version": "0.18.3",
                    "license": "MIT OR Apache-2.0",
                    "source": "registry+x",
                    "features": [],
                }
            ]
        )
        cookie_meta_p = write("cookie-meta.json", json.dumps(cookie_meta))
        result, rc = run(cookie_before, cookie_after, cookie_meta_p, adv_p)
        expect(rc == 0 and result["entries"][0]["features"] == [], "cookie empty features passes")

        meta_missing = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": None, "source": "registry+x", "features": []},
                {"name": "newcrate", "version": "2.0.0", "license": None, "source": "registry+x", "features": []},
                {"name": "local", "version": "0.1.0", "license": None, "source": None, "features": []},
            ]
        )
        meta_bad = write("meta-bad.json", json.dumps(meta_missing))
        expect(run(before_p, after_p, meta_bad, adv_p)[1] == 1, "missing license fails")

        meta_license = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": ["std"]},
                {"name": "newcrate", "version": "2.0.0", "license": None, "source": "registry+x", "features": ["default"]},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
            ]
        )
        license_p = write("meta-license.json", json.dumps(meta_license))
        expect(run(before_p, after_p, license_p, adv_p)[1] == 1, "missing license alone fails")

        adv_hit = write("advisory-hit.json", json.dumps({"newcrate@2.0.0": ["RUSTSEC-X"]}))
        expect(run(before_p, after_p, meta_p, adv_hit)[1] == 1, "advisory fails")

        no_meta = write("meta-none.json", "{}")
        expect(run(before_p, after_p, no_meta, adv_p)[1] == 1, "empty metadata fails new registry crate")

        expect(run(before_p, after_p, meta_p, None)[1] == 2, "missing advisory file is incomplete")

        same = write("same.lock", _lock(after))
        result, rc = run(after_p, same, meta_p, None)
        expect(rc == 0 and result["summary"]["added"] == 0, "empty diff needs no advisory")

        crypto = _lock(
            [
                {"name": "a", "version": "1.1.0", "source": "registry+x", "checksum": "bbb"},
                {"name": "newcrate", "version": "2.0.0", "source": "registry+x", "checksum": "ccc"},
                {"name": "local", "version": "0.1.0", "source": None, "checksum": None},
                {"name": "aes-gcm", "version": "0.11.1", "source": "registry+x", "checksum": "ddd"},
            ]
        )
        crypto_p = write("crypto.lock", crypto)
        cryptometa = _metadata(
            [
                {"name": "a", "version": "1.1.0", "license": "MIT", "source": "registry+x", "features": ["std"]},
                {"name": "newcrate", "version": "2.0.0", "license": "Apache-2.0", "source": "registry+x", "features": ["default"]},
                {"name": "local", "version": "0.1.0", "license": "MIT", "source": None, "features": []},
                {"name": "aes-gcm", "version": "0.11.1", "license": "MIT OR Apache-2.0", "source": "registry+x", "features": ["aes"]},
            ]
        )
        cryptometa_p = write("crypto-meta.json", json.dumps(cryptometa))
        result, rc = run(before_p, crypto_p, cryptometa_p, adv_p)
        expect(rc == 0 and result["summary"]["cryptoAdded"] == 1, "crypto crate is reported")

        # Path packages are allowed without a checksum but still need provenance/license.
        path_only = _lock([{"name": "pathcrate", "version": "0.1.0", "source": None, "checksum": None}])
        path_p = write("path.lock", path_only)
        path_meta = _metadata([{"name": "pathcrate", "version": "0.1.0", "license": "MIT", "source": None, "features": []}])
        path_meta_p = write("path-meta.json", json.dumps(path_meta))
        result, rc = run(write("empty.lock", _lock([])), path_p, path_meta_p, adv_p)
        expect(rc == 0 and result["summary"]["added"] == 1, "path crate is allowed")

    return {"checks": len(checks), "passed": len(checks), "self_test": "PASS", "fixture": now}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--after", type=Path)
    parser.add_argument("--metadata", type=Path)
    parser.add_argument("--advisory", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        result = self_test()
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0
    missing = [name for name, value in (("before", args.before), ("after", args.after), ("metadata", args.metadata)) if not value]
    if missing:
        print(json.dumps({"status": "INCOMPLETE", "reason": "missing " + ", ".join(missing)}, indent=2))
        return 2
    result, rc = run(args.before, args.after, args.metadata, args.advisory)
    print(json.dumps(result, indent=2, sort_keys=True))
    return rc


if __name__ == "__main__":
    sys.exit(main())
