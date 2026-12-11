#!/usr/bin/env python3
"""G5-PRO-PUBLIC-ZERO gate (stdlib only).

The gate reads files as data. It never imports, executes, builds or installs the
candidate tree. Pro source bodies are never copied into this tool, its inventory,
its logs, or its reports: the inventory stores SHA-256 values and normalized
token fingerprints only.

Commands:
  scan           scan a candidate tree; write a certificate
  pre-push       reject a public push or a candidate containing denied material
  export         copy allowlisted files into a plain file archive and rescan
  verify-cert    bind a certificate to a tree hash
  history        scan blobs reachable from all local refs/tags
  event          decide whether an event may start the corpus runner
  publish-check  scan release artifacts before a publish
  print-hashes   print scanner/inventory/allowlist hashes for trust.json
  build-inventory  maintenance: create deny_inventory.json from Pro roots
  --self-test    local synthetic tests 1-18 (server tests are reported unrun)
"""
import argparse
import base64
import binascii
import fnmatch
import hashlib
import json
import os
from pathlib import Path
import random
import re
import stat
import subprocess
import sys
import tempfile
from urllib.parse import unquote_to_bytes
import zipfile

POLICY = "G5-PRO-PUBLIC-ZERO"
SCHEMA = "g5-pro-public-zero/v2"
TOOL_DIR = Path(__file__).resolve().parent
G5_DIR = TOOL_DIR / "g5"
DEFAULT_INVENTORY = G5_DIR / "deny_inventory.json"
DEFAULT_ALLOWLIST = G5_DIR / "export_allowlist.json"
DEFAULT_TRUST = G5_DIR / "trust.json"
DEFAULT_LIFECYCLE = G5_DIR / "npm-lifecycle-allowlist.json"
PUBLIC_URLS = {
    "https://github.com/inung2010-kk/RFCode",
    "https://github.com/inung2010-kk/RFCode.git",
    "git@github.com:inung2010-kk/RFCode.git",
}
TRUSTED_PREFIXES = ("tools/g5/",)
TRUSTED_PATHS = {
    "tools/g5_pro_public_zero.py",
    "tools/g5/deny_inventory.json",
    "tools/g5/export_allowlist.json",
    "tools/g5/trust.json",
}
SCANNER_NAMES = {
    "g5_pro_public_zero.py",
    "deny_inventory.json",
    "export_allowlist.json",
    "trust.json",
}
NEVER_PUBLIC_DEFAULT = [
    "ATLAS-g5-0",
    "ATLAS-g5-0/chatcn-snapshot/pro",
    "ATLAS-g5-1-ext19",
    "ATLAS-g5-1-ext19/src/pro",
]
KEYWORDS = {
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "yield",
}
SYNTHETIC_SECRETS = {
    "ghp_FAKE0123456789abcdefFAKE",
    "github_pat_11FAKE0000000000",
    "sk-ant-api03-FAKEfakeFAKEfake0123",
    "sk-proj-0000fake0000fake0000",
}
SECRET_PATTERNS = [
    ("github_token", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b")),
    ("github_pat", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b")),
    ("openai_key", re.compile(r"\bsk-[A-Za-z0-9]{20,}\b")),
    ("bearer", re.compile(r"(?i)\bbearer\s+[A-Za-z0-9._~+/-]{16,}")),
    ("authorization", re.compile(r"(?i)\bauthorization\s*:\s*(?:bearer\s+)?[A-Za-z0-9._~+/-]{12,}")),
]
CATEGORY_PATTERNS = {
    "storage": [r"\blocalStorage\b", r"\bsessionStorage\b", r"addEventListener\(['\"]storage"],
    "style_element": [r"<style\b"],
    "global_keydown": [r"document\.addEventListener\(['\"]keydown", r"window\.addEventListener\(['\"]keydown"],
    "global_drop": [r"document\.addEventListener\(['\"](?:drop|dragover)", r"window\.addEventListener\(['\"](?:drop|dragover)"],
    "observer": [r"\bnew\s+MutationObserver\b", r"\bnew\s+ResizeObserver\b", r"\bnew\s+IntersectionObserver\b"],
    "waapi": [r"\.animate\("],
    "link": [r"window\.open\(", r"target=[\"']_blank", r"<a\b[^>]*href="],
    "clipboard": [r"navigator\.clipboard"],
    "notification": [r"\bnew\s+Notification\b"],
    "fetch": [r"\bfetch\(", r"\bXMLHttpRequest\b"],
    "dangerous_html": [r"dangerouslySetInnerHTML"],
    "img": [r"<img\b"],
    "timer": [r"\bsetInterval\(", r"\bsetTimeout\(", r"requestAnimationFrame"],
}
EMBEDDED_STRING_LIMIT = 64
EMBEDDED_BYTES_LIMIT = 4 * 1024 * 1024
NESTED_PAYLOAD_LIMIT = 1024
# Large schema fixtures are scanned without the per-string count cap, but never
# skipped: every string is still checked and the exception is recorded.
UNBOUNDED_STRING_SCAN = {
    "engine-rust/src/provider/codex_c2/fixtures/ClientRequest.json",
}
TEXT_LITERAL_SUFFIXES = (".js", ".mjs", ".cjs", ".jsx", ".ts", ".tsx", ".css", ".html", ".htm")
SOURCE_MAP_RE = re.compile(r"sourceMappingURL\s*=\s*data:([^,\s]+),([^\s\"'`]+)")
DATA_URL_RE = re.compile(r"data:([^,\s\"'`()<>]+),([^\s\"'`()<>]+)")
JS_ESCAPES = {
    "b": "\b",
    "f": "\f",
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "v": "\v",
    "0": "\0",
    "\\": "\\",
    "'": "'",
    '"': '"',
    "`": "`",
    "/": "/",
}


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def _strip_comments(text):
    out = []
    i = 0
    n = len(text)
    quote = None
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if quote:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == quote:
                quote = None
            i += 1
            continue
        if ch in ("'", '"', "`"):
            quote = ch
            out.append(ch)
            i += 1
            continue
        if ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                i += 1
            out.append(" ")
            continue
        if ch == "/" and nxt == "*":
            i += 2
            while i + 1 < n and not (text[i] == "*" and text[i + 1] == "/"):
                i += 1
            i = min(n, i + 2)
            out.append(" ")
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _tokens(text):
    pattern = re.compile(
        r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`(?:\\.|[^`\\])*`|'
        r"[A-Za-z_$][A-Za-z0-9_$]*|\d+(?:\.\d+)?|"
        r"===|!==|==|!=|<=|>=|=>|\+\+|--|&&|\|\||\?\?|"
        r"[{}()\[\];,.:?+\-*/%<>=!&|^~]"
    )
    return pattern.findall(text)


def _structure_tokens(tokens):
    out = []
    for token in tokens:
        if token[:1] in ("'", '"', "`"):
            out.append("STR")
        elif token[0].isdigit():
            out.append("NUM")
        elif token[0].isalpha() or token[0] in "_$":
            out.append(token.lower() if token.lower() in KEYWORDS else "ID")
        else:
            out.append(token)
    return out


def _minhash(tokens, k=5, limit=256, full=False):
    if not tokens:
        return [], 0, "", ([] if full else None)
    grams = []
    if len(tokens) < k:
        grams = [" ".join(tokens)]
    else:
        grams = [" ".join(tokens[i : i + k]) for i in range(len(tokens) - k + 1)]
    unique = sorted({sha256_bytes(g.encode("utf-8")) for g in grams})
    return unique[:limit], len(grams), sha256_bytes(" ".join(tokens).encode("utf-8")), (unique if full else None)


def file_signature(data, full=False):
    text = data.decode("utf-8", "replace")
    normalized = " ".join(_strip_comments(text).split())
    tokens = _tokens(_strip_comments(text))
    structure = _structure_tokens(tokens)
    shingles, gram_count, structure_sha, all_shingles = _minhash(structure, full=full)
    result = {
        "sha256": sha256_bytes(data),
        "normalizedSha256": sha256_bytes(normalized.encode("utf-8")),
        "structureSha256": structure_sha,
        "lineCount": text.count("\n") + (0 if text.endswith("\n") else 1),
        "gramCount": gram_count,
        "shingles": shingles,
    }
    if all_shingles is not None:
        result["allShingles"] = all_shingles
    return result


def _iter_files(root, excluded=(".git", "target", "node_modules")):
    root = Path(root)
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        dirnames[:] = sorted(d for d in dirnames if d not in excluded)
        for name in sorted(filenames):
            path = Path(dirpath) / name
            yield path


def _rel(path, root):
    return path.relative_to(root).as_posix()


def _logical_never_public(rel, roots):
    rel = rel.replace("\\", "/").lstrip("./")
    for prefix in roots:
        prefix = prefix.strip("/")
        if rel == prefix or rel.startswith(prefix + "/"):
            return True
        if ("/" + prefix + "/") in ("/" + rel):
            return True
    return False


def _is_within(path, root):
    try:
        path.resolve().relative_to(root.resolve())
        return True
    except (OSError, ValueError):
        return False


def build_inventory(origins, never_public=None, threshold=None):
    threshold = threshold or {
        "k": 5,
        "maxShingles": 256,
        "minContainment": 0.55,
        "nearMissContainment": 0.35,
        "minLineRatio": 0.5,
        "maxLineRatio": 2.0,
    }
    items = {}
    total_files = 0
    for label, root in origins:
        root = Path(root)
        if not root.is_dir():
            raise ValueError("origin missing: " + label)
        before = sum(len(entry.get("files", [])) for entry in items.values())
        for path in _iter_files(root):
            try:
                data = path.read_bytes()
            except OSError:
                continue
            rel = _rel(path, root)
            item = rel.split("/")[0]
            entry = items.setdefault(item, {"item": item, "origins": [], "files": []})
            if label not in entry["origins"]:
                entry["origins"].append(label)
            meta = file_signature(data)
            meta["path"] = rel
            entry["files"].append(meta)
        after = sum(len(entry.get("files", [])) for entry in items.values())
        if after == before:
            raise ValueError("origin has no files: " + label)
        total_files += after - before
    if not items or total_files == 0:
        raise ValueError("inventory has no items")
    return {
        "policy": POLICY,
        "version": 2,
        "scope": "non-code provenance only; source bodies prohibited",
        "threshold": threshold,
        "neverPublic": never_public or NEVER_PUBLIC_DEFAULT,
        "items": [items[key] for key in sorted(items)],
    }


def _load_json(path):
    with open(path, "r", encoding="utf-8") as fh:
        return json.load(fh)


def _write_json(path, body):
    if path:
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_text(json.dumps(body, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def _trust_hashes(scanner, inventory, allowlist):
    body = _load_json(inventory)
    files = sum(len(item.get("files", [])) for item in body.get("items", []))
    result = {
        "scannerSha256": sha256_file(scanner),
        "inventorySha256": sha256_file(inventory),
        "allowlistSha256": sha256_file(allowlist),
        "items": len(body.get("items", [])),
        "files": files,
    }
    if DEFAULT_LIFECYCLE.is_file():
        result["lifecycleSha256"] = sha256_file(DEFAULT_LIFECYCLE)
    return result


def verify_trust(scanner, inventory, allowlist, trust_path):
    if not Path(trust_path).is_file():
        return None, "trust file missing"
    trust = _load_json(trust_path)
    expected = _trust_hashes(scanner, inventory, allowlist)
    for key, value in expected.items():
        if trust.get(key) != value:
            return None, "trust mismatch: " + key
    if trust.get("items") != expected["items"] or trust.get("files") != expected["files"]:
        return None, "trust inventory count mismatch"
    return expected, None


def _inventory_index(inventory):
    by_sha, by_norm, by_structure = {}, {}, {}
    files = []
    for item in inventory.get("items", []):
        for entry in item.get("files", []):
            record = dict(entry)
            record["item"] = item.get("item")
            files.append(record)
            by_sha.setdefault(record.get("sha256"), []).append(record)
            by_norm.setdefault(record.get("normalizedSha256"), []).append(record)
            by_structure.setdefault(record.get("structureSha256"), []).append(record)
    return {"files": files, "sha": by_sha, "norm": by_norm, "structure": by_structure}


def _fingerprint(record, sig, threshold):
    if not record.get("shingles"):
        return 0.0
    base = record["shingles"]
    cand = set(sig.get("allShingles") or sig.get("shingles") or [])
    inter = sum(1 for value in base if value in cand)
    return inter / float(max(1, len(base)))


def _secret_findings(path, text):
    found = []
    for name, pattern in SECRET_PATTERNS:
        for match in pattern.finditer(text):
            token = match.group(0)
            if token in SYNTHETIC_SECRETS:
                continue
            line = text.count("\n", 0, match.start()) + 1
            found.append({"kind": "secret", "path": path, "line": line, "rule": name})
    return found


def _embedded_strings(rel, data, unbounded=False):
    try:
        body = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None, False
    found = []
    total = 0
    limit = False

    def walk(node, label):
        nonlocal total, limit
        if limit:
            return
        if isinstance(node, dict):
            for key in sorted(node):
                walk(node[key], label + "." + str(key))
        elif isinstance(node, list):
            for index, item in enumerate(node):
                walk(item, label + "[%d]" % index)
        elif isinstance(node, str) and len(node.encode("utf-8", "replace")) >= 128:
            size = len(node.encode("utf-8", "replace"))
            if (not unbounded and len(found) >= EMBEDDED_STRING_LIMIT) or total + size > EMBEDDED_BYTES_LIMIT:
                limit = True
                return
            found.append((label, node))
            total += size

    walk(body, rel + "#sourcesContent")
    return found, limit


def _decode_data_url(meta, payload):
    if ";base64" in meta.lower():
        compact = "".join(payload.split())
        try:
            return base64.b64decode(compact, validate=True), None
        except (ValueError, binascii.Error) as exc:
            return None, "base64: " + str(exc)
    try:
        return unquote_to_bytes(payload), None
    except (ValueError, UnicodeError) as exc:
        return None, "percent: " + str(exc)


def _strip_data_url_tail(payload):
    for tail in ("*/", "-->"):
        if payload.endswith(tail):
            return payload[: -len(tail)]
    return payload


def _js_unescape(raw):
    out = []
    i = 0
    while i < len(raw):
        ch = raw[i]
        if ch != "\\" or i + 1 >= len(raw):
            out.append(ch)
            i += 1
            continue
        nxt = raw[i + 1]
        if nxt == "\n":
            i += 2
            continue
        if nxt == "\r":
            i += 3 if i + 2 < len(raw) and raw[i + 2] == "\n" else 2
            continue
        if nxt in JS_ESCAPES:
            out.append(JS_ESCAPES[nxt])
            i += 2
            continue
        if nxt == "x" and i + 3 < len(raw):
            try:
                out.append(chr(int(raw[i + 2 : i + 4], 16)))
                i += 4
                continue
            except ValueError:
                pass
        if nxt == "u":
            if i + 2 < len(raw) and raw[i + 2] == "{":
                end = raw.find("}", i + 3)
                if end != -1:
                    try:
                        out.append(chr(int(raw[i + 3 : end], 16)))
                        i = end + 1
                        continue
                    except (ValueError, OverflowError):
                        pass
            elif i + 5 < len(raw):
                try:
                    out.append(chr(int(raw[i + 2 : i + 6], 16)))
                    i += 6
                    continue
                except ValueError:
                    pass
        out.append(nxt)
        i += 2
    return "".join(out)


def _js_string_literals(text):
    text = _strip_comments(text)
    i = 0
    n = len(text)
    while i < n:
        quote = text[i]
        if quote not in ("'", '"', "`"):
            i += 1
            continue
        j = i + 1
        raw = []
        while j < n:
            ch = text[j]
            if ch == "\\" and j + 1 < n:
                raw.append(ch)
                raw.append(text[j + 1])
                j += 2
                continue
            if ch == quote:
                yield "".join(raw)
                j += 1
                break
            raw.append(ch)
            j += 1
        i = j


def _nested_payloads(rel, data):
    """Return (payloads, findings, limit_hit) for encoded material in one file.

    Rules: inline source maps are always a finding (r2.4), a malformed inline
    map or data URL fails closed, and long string literals are decoded once.
    Nested payloads are scanned but never decoded again, so a payload cannot
    recurse into another payload.
    """
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return [], [], False
    payloads = []
    findings = []
    total = 0
    limit_hit = False

    def add(label, value, charge=True):
        nonlocal total, limit_hit
        if limit_hit:
            return
        if len(value) < 128:
            return
        if (
            len(value) > EMBEDDED_BYTES_LIMIT
            or len(payloads) >= NESTED_PAYLOAD_LIMIT
            or (charge and total + len(value) > EMBEDDED_BYTES_LIMIT)
        ):
            limit_hit = True
            return
        payloads.append((label, value))
        if charge:
            total += len(value)

    source_spans = []
    for index, match in enumerate(SOURCE_MAP_RE.finditer(text)):
        source_spans.append((match.start(), match.end()))
        findings.append({"kind": "inline_source_map", "path": rel})
        decoded, error = _decode_data_url(match.group(1), _strip_data_url_tail(match.group(2)))
        if error or decoded is None:
            findings.append({"kind": "invalid_inline_source_map", "path": rel, "reason": error})
            continue
        try:
            body = json.loads(decoded.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            findings.append({"kind": "invalid_inline_source_map", "path": rel, "reason": "not JSON"})
            continue
        embedded, embedded_limit = _embedded_strings(rel + "::inline-map[%d]" % index, decoded)
        if embedded_limit:
            limit_hit = True
        for label, value in embedded or []:
            add(label, value.encode("utf-8", "replace"))

    def in_source_span(start):
        return any(begin <= start < end for begin, end in source_spans)

    for match in DATA_URL_RE.finditer(text):
        if in_source_span(match.start()):
            continue
        decoded, error = _decode_data_url(match.group(1), _strip_data_url_tail(match.group(2)))
        if error or decoded is None:
            findings.append({"kind": "invalid_data_url", "path": rel, "reason": error})
            continue
        add(rel + "::data-url[%d]" % match.start(), decoded)

    if rel.lower().endswith(TEXT_LITERAL_SUFFIXES):
        # Regex literals can make quote pairing unreliable in real minified bundles. After one
        # whole-file unescape, neutralise quote delimiters so code that lived inside a ?raw string
        # is tokenized as code instead of one giant string token. Literal-level scanning stays
        # below for exact matches and a separate finding path.
        unescaped = _js_unescape(text).replace('"', "").replace("'", "").replace("`", "")
        add(rel + "::unescaped-whole", unescaped.encode("utf-8", "replace"), charge=False)
        for index, raw in enumerate(_js_string_literals(text)):
            value = _js_unescape(raw)
            add(rel + "::string[%d]" % index, value.encode("utf-8", "replace"))

    if not rel.endswith((".map", ".json")):
        return payloads, findings, limit_hit
    embedded, embedded_limit = _embedded_strings(rel, data, unbounded=rel in UNBOUNDED_STRING_SCAN)
    if embedded is None:
        if rel.endswith(".map"):
            findings.append({"kind": "invalid_source_map", "path": rel})
        return payloads, findings, limit_hit or False
    if embedded_limit:
        limit_hit = True
    for label, value in embedded:
        add(label, value.encode("utf-8", "replace"))
    return payloads, findings, limit_hit


def scan_bytes(rel, data, inventory, never_roots=None, threshold=None, _nested=False, _index=None):
    threshold = threshold or inventory.get("threshold", {})
    index = _index or _inventory_index(inventory)
    sig = file_signature(data, full=True)
    findings, near = [], []
    for record in index["sha"].get(sig["sha256"], []):
        findings.append({"kind": "exact_hash", "path": rel, "item": record["item"], "sha256": sig["sha256"]})
    if not any(f["path"] == rel for f in findings):
        for record in index["norm"].get(sig["normalizedSha256"], []):
            findings.append({"kind": "normalized_hash", "path": rel, "item": record["item"], "sha256": sig["sha256"]})
    if not any(f["path"] == rel for f in findings):
        for record in index["structure"].get(sig["structureSha256"], []):
            findings.append({"kind": "structure_hash", "path": rel, "item": record["item"], "sha256": sig["sha256"]})
    if not any(f["path"] == rel for f in findings):
        for record in index["files"]:
            ratio = sig["lineCount"] / float(max(1, record.get("lineCount", 1)))
            score = _fingerprint(record, sig, threshold)
            if score >= threshold.get("minContainment", 0.55):
                findings.append(
                    {
                        "kind": "fingerprint",
                        "path": rel,
                        "item": record["item"],
                        "sha256": sig["sha256"],
                        "score": round(score, 3),
                        "lineRatio": round(ratio, 3),
                    }
                )
                break
            if score >= threshold.get("nearMissContainment", 0.35):
                near.append(
                    {
                        "kind": "near_miss",
                        "path": rel,
                        "item": record["item"],
                        "score": round(score, 3),
                        "lineRatio": round(ratio, 3),
                    }
                )
    if never_roots and _logical_never_public(rel, never_roots):
        findings.append({"kind": "never_public_path", "path": rel, "sha256": sig["sha256"]})
    base = Path(rel).name
    if base in SCANNER_NAMES and not rel.startswith(TRUSTED_PREFIXES) and rel not in TRUSTED_PATHS:
        findings.append({"kind": "scanner_tamper", "path": rel, "sha256": sig["sha256"], "name": base})
    if re.search(r"(^|/)vendor/chatcn/pro(/|$)", "/" + rel):
        findings.append({"kind": "pro_path", "path": rel, "sha256": sig["sha256"]})
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        text = ""
    if rel.endswith("fsevents.node") or ("fsevents.node" in text and ("dist/" in rel or "bundle" in rel.lower())):
        findings.append({"kind": "forbidden_native_artifact", "path": rel, "sha256": sig["sha256"]})
    if text and rel not in TRUSTED_PATHS:
        findings.extend(_secret_findings(rel, text))
    if not _nested and rel not in TRUSTED_PATHS:
        payloads, nested_findings, limit_hit = _nested_payloads(rel, data)
        findings.extend(nested_findings)
        if limit_hit:
            findings.append(
                {
                    "kind": "embedded_limit",
                    "path": rel,
                    "maxStrings": EMBEDDED_STRING_LIMIT,
                    "maxBytes": EMBEDDED_BYTES_LIMIT,
                }
            )
        for label, value in payloads:
            sub_findings, sub_near, _sub_sig = scan_bytes(
                label, value, inventory, never_roots, threshold, _nested=True, _index=index
            )
            findings.extend(sub_findings)
            near.extend(sub_near)
    return findings, near, sig


def scan_tree(root, inventory, never_roots=None, expected_hashes=None, max_files=20000, max_bytes=4 * 1024 * 1024, max_total=512 * 1024 * 1024):
    root = Path(root)
    if never_roots is None:
        never_roots = inventory.get("neverPublic", [])
    if not root.is_dir():
        raise ValueError("candidate root is not a directory")
    findings, near, hashes, categories = [], [], [], {}
    count = 0
    total = 0
    index = _inventory_index(inventory)
    for path in _iter_files(root):
        try:
            meta = path.lstat()
        except OSError:
            findings.append({"kind": "unreadable", "path": _rel(path, root)})
            continue
        rel = _rel(path, root)
        if stat.S_ISLNK(meta.st_mode):
            findings.append({"kind": "symlink", "path": rel, "escape": not _is_within(path, root)})
            continue
        if not stat.S_ISREG(meta.st_mode):
            if stat.S_ISDIR(meta.st_mode):
                continue
            findings.append({"kind": "special_file", "path": rel})
            continue
        if meta.st_size > max_bytes:
            findings.append({"kind": "oversized", "path": rel, "size": meta.st_size})
            continue
        count += 1
        total += meta.st_size
        if count > max_files or total > max_total:
            findings.append({"kind": "tree_limit", "path": rel})
            break
        data = path.read_bytes()
        digest = sha256_bytes(data)
        hashes.append((rel, digest))
        if expected_hashes and rel in TRUSTED_PATHS:
            trust_key = {
                "tools/g5_pro_public_zero.py": "scannerSha256",
                "tools/g5/deny_inventory.json": "inventorySha256",
                "tools/g5/export_allowlist.json": "allowlistSha256",
            }.get(rel)
            if trust_key and expected_hashes.get(trust_key) != digest:
                findings.append({"kind": "scanner_tamper", "path": rel, "sha256": digest})
        file_findings, file_near, _sig = scan_bytes(rel, data, inventory, never_roots, _index=index)
        findings.extend(file_findings)
        near.extend(file_near)
        if rel in UNBOUNDED_STRING_SCAN:
            categories.setdefault("embedded_scan_unbounded", []).append({"path": rel})
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            text = ""
        if text:
            for category, patterns in CATEGORY_PATTERNS.items():
                for pattern in patterns:
                    if re.search(pattern, text):
                        categories.setdefault(category, []).append({"path": rel})
                        break
    tree_sha = sha256_bytes("".join("%s\0%s\n" % item for item in sorted(hashes)).encode("utf-8"))
    return {
        "findings": findings,
        "nearMisses": near,
        "treeSha256": tree_sha,
        "fileCount": count,
        "totalBytes": total,
        "categories": categories,
    }


def _certificate(result, hashes, inventory, allowlist):
    return {
        "schema": SCHEMA,
        "policy": POLICY,
        "verdict": "FAIL" if result["findings"] else "PASS",
        "treeSha256": result["treeSha256"],
        "fileCount": result["fileCount"],
        "totalBytes": result["totalBytes"],
        "scannerSha256": hashes["scannerSha256"],
        "inventorySha256": hashes["inventorySha256"],
        "allowlistSha256": hashes["allowlistSha256"],
        "findings": result["findings"],
        "nearMisses": result["nearMisses"],
        "categories": result.get("categories", {}),
        "inventoryNeverPublic": inventory.get("neverPublic", []),
    }


def _git(repo, *args, check=True):
    proc = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True)
    if check and proc.returncode != 0:
        raise RuntimeError(proc.stderr.strip() or "git failed")
    return proc


def _read_blob(repo, sha):
    proc = subprocess.run(["git", "-C", str(repo), "cat-file", "blob", sha], capture_output=True)
    if proc.returncode != 0:
        raise RuntimeError("git cat-file failed")
    return proc.stdout


def _git_objects(repo, range_spec):
    text = _git(repo, "rev-list", "--objects", range_spec).stdout
    for line in text.splitlines():
        parts = line.split(" ", 1)
        if len(parts) == 2 and parts[1]:
            yield parts[0], parts[1]


def pre_push(repo, base, head, remote, inventory, public_urls=PUBLIC_URLS):
    repo = Path(repo).resolve()
    result = {"schema": "g5-pre-push/v1", "status": "PASS", "remote": remote, "findings": [], "parentOk": False}
    if remote.rstrip("/") in {url.rstrip("/") for url in public_urls}:
        result.update({"status": "FAIL", "findings": [{"kind": "public_remote", "remote": remote}]})
        return result
    parent_line = _git(repo, "rev-list", "--parents", "-n", "1", head).stdout.strip().split()
    parents = parent_line[1:]
    if not parents:
        result["findings"].append({"kind": "export_parent", "parent": None, "base": base})
    else:
        base_ok = all(_git(repo, "merge-base", "--is-ancestor", parent, base, check=False).returncode == 0 for parent in parents)
        result["parentOk"] = base_ok
        if not base_ok:
            result["findings"].append({"kind": "export_parent", "parent": parents, "base": base})
    index = _inventory_index(inventory)
    for sha, rel in _git_objects(repo, base + ".." + head):
        try:
            data = _read_blob(repo, sha)
        except RuntimeError:
            continue
        findings, _near, _sig = scan_bytes(
            rel, data, inventory, inventory.get("neverPublic", []), _index=index
        )
        result["findings"].extend(findings)
    if result["findings"]:
        result["status"] = "FAIL"
    return result


def _patterns_ok(patterns, never_roots):
    for pattern in patterns:
        if pattern.startswith("/") or ".." in Path(pattern).parts:
            return False
        if _logical_never_public(pattern, never_roots):
            return False
        if "pro" in Path(pattern).parts:
            return False
    return True


def _allowed(rel, allowlist):
    if rel.lower().endswith(".map"):
        return False
    include = allowlist.get("include", [])
    exclude = allowlist.get("exclude", [])
    if any(fnmatch.fnmatch(rel, pattern) for pattern in exclude):
        return False
    return any(fnmatch.fnmatch(rel, pattern) for pattern in include)


def export_tree(source, out_dir, inventory, allowlist, trust_hashes, never_roots=None):
    source = Path(source)
    out_dir = Path(out_dir)
    if not _patterns_ok(allowlist.get("include", []), never_roots or inventory.get("neverPublic", [])):
        return {"status": "FAIL", "findings": [{"kind": "allowlist_never_public"}]}
    out_dir.mkdir(parents=True, exist_ok=True)
    selected = []
    for path in _iter_files(source):
        rel = _rel(path, source)
        if not _allowed(rel, allowlist):
            continue
        if path.is_symlink():
            return {"status": "FAIL", "findings": [{"kind": "symlink_export", "path": rel}]}
        if not path.is_file():
            continue
        target = out_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(path.read_bytes())
        selected.append(rel)
    scanned = scan_tree(out_dir, inventory, never_roots, expected_hashes=trust_hashes)
    cert = _certificate(scanned, trust_hashes, inventory, allowlist)
    return {
        "status": cert["verdict"],
        "selected": selected,
        "treeSha256": scanned["treeSha256"],
        "certificate": cert,
    }


def write_archive(staging, archive_path):
    archive_path = Path(archive_path)
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for path in sorted(Path(staging).rglob("*")):
            if path.is_file():
                rel = path.relative_to(staging).as_posix()
                info = zipfile.ZipInfo(rel, date_time=(1980, 1, 1, 0, 0, 0))
                info.compress_type = zipfile.ZIP_DEFLATED
                zf.writestr(info, path.read_bytes())
    return sha256_file(archive_path)


def make_push_plan(cert_path, key_path, expected_tree_sha=None):
    cert = _load_json(cert_path)
    if not cert.get("verdict") == "PASS" or cert.get("findings"):
        return {"status": "FAIL", "reason": "certificate is not a passing certificate"}
    if expected_tree_sha and cert.get("treeSha256") != expected_tree_sha:
        return {"status": "FAIL", "reason": "tree hash mismatch"}
    if not key_path or not Path(key_path).is_file():
        return {"status": "FAIL", "reason": "release key missing"}
    key_sha = sha256_file(key_path)
    return {"status": "PASS", "keySha256": key_sha, "certificateSha256": sha256_file(cert_path), "treeSha256": cert.get("treeSha256")}


def verify_certificate(cert_path, tree_dir, inventory, expected_hashes=None):
    cert = _load_json(cert_path)
    if expected_hashes:
        for key in ("scannerSha256", "inventorySha256", "allowlistSha256"):
            if cert.get(key) != expected_hashes.get(key):
                return {"status": "FAIL", "reason": "certificate trust hash mismatch: " + key}
    result = scan_tree(tree_dir, inventory, inventory.get("neverPublic", []), expected_hashes=expected_hashes)
    if cert.get("treeSha256") != result["treeSha256"]:
        return {"status": "FAIL", "reason": "tree hash mismatch"}
    if cert.get("verdict") != "PASS" or cert.get("findings"):
        return {"status": "FAIL", "reason": "certificate not passing"}
    return {"status": "PASS", "treeSha256": result["treeSha256"]}


def history_scan(repo, inventory, max_objects=20000):
    repo = Path(repo).resolve()
    findings = []
    seen = set()
    count = 0
    limited = False
    index = _inventory_index(inventory)
    for sha, rel in _git_objects(repo, "--all"):
        if sha in seen:
            continue
        seen.add(sha)
        count += 1
        if count > max_objects:
            limited = True
            findings.append({"kind": "history_limit", "max": max_objects})
            break
        try:
            data = _read_blob(repo, sha)
        except RuntimeError:
            continue
        file_findings, _near, _sig = scan_bytes(
            rel, data, inventory, inventory.get("neverPublic", []), _index=index
        )
        findings.extend(file_findings)
    status = "FAIL" if findings else "PASS"
    return {"schema": "g5-history-scan/v1", "status": status, "objects": count, "limited": limited, "findings": findings}


def event_check(kind, fork=False, trusted_ref=False):
    if fork or kind in ("pull_request", "pull_request_target", "public_issue", "public_discussion"):
        return {"status": "STUB_ONLY", "corpusRunner": False, "note": "stub only; Pro-zero is not proven"}
    if trusted_ref and kind in ("push", "release_export"):
        return {"status": "CORPUS_REQUIRED", "corpusRunner": True}
    return {"status": "REFUSED", "corpusRunner": False, "note": "untrusted event"}


def scan_categories(root):
    hits = {}
    root = Path(root)
    for path in _iter_files(root):
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        rel = _rel(path, root)
        for category, patterns in CATEGORY_PATTERNS.items():
            if any(re.search(pattern, text) for pattern in patterns):
                hits.setdefault(category, []).append(rel)
    return hits


def self_test():
    tests = []
    mutations = []

    def check(test_id, label, condition, _mutation=None):
        tests.append({"id": test_id, "check": label, "status": "PASS" if condition else "FAIL"})

    with tempfile.TemporaryDirectory(prefix="g5-pro-zero-") as directory:
        root = Path(directory)
        origin = root / "private-origin"
        origin.mkdir()
        secret = origin / "secret-widget.tsx"
        secret_text = (
            "// synthetic pro-like fixture, not a real Pro file\n"
            "export function Widget() {\n"
            "  const value = useValue();\n"
            "  return <div className=\"x\">{value}</div>;\n"
            "}\n"
        )
        secret.write_text(secret_text, encoding="utf-8")
        inventory = build_inventory([("synthetic", origin)])
        inv_path = root / "deny_inventory.json"
        _write_json(inv_path, inventory)
        allow = {
            "include": ["public/**", "README.md"],
            "exclude": ["private-origin/**"],
        }
        allow_path = root / "export_allowlist.json"
        _write_json(allow_path, allow)
        trust_path = root / "trust.json"
        hashes = _trust_hashes(Path(__file__).resolve(), inv_path, allow_path)
        _write_json(trust_path, hashes)
        load = inventory
        try:
            build_inventory([("missing", root / "does-not-exist")])
            missing_origin_ok = False
        except ValueError:
            missing_origin_ok = True
        check(13, "missing origin cannot produce an empty PASS inventory", missing_origin_ok, "allow empty inventory")

        # 1 pre-push: public URL and denied blob.
        repo = root / "repo"
        repo.mkdir()
        _git(repo, "init", "-q")
        _git(repo, "config", "user.email", "synthetic@example.invalid")
        _git(repo, "config", "user.name", "synthetic")
        (repo / "README.md").write_text("clean\n", encoding="utf-8")
        _git(repo, "add", "README.md")
        _git(repo, "commit", "-q", "-m", "base")
        base = _git(repo, "rev-parse", "HEAD").stdout.strip()
        (repo / "secret-copy.tsx").write_text(secret_text, encoding="utf-8")
        _git(repo, "add", "secret-copy.tsx")
        _git(repo, "commit", "-q", "-m", "secret")
        head = _git(repo, "rev-parse", "HEAD").stdout.strip()
        before_refs = _git(repo, "show-ref").stdout
        public = pre_push(repo, base, head, "https://github.com/inung2010-kk/RFCode.git", load)
        private = pre_push(repo, base, head, "origin", load)
        check(1, "public remote and denied blob are rejected", public["status"] == "FAIL" and private["status"] == "FAIL", "remove public URL rejection")
        check(1, "refs unchanged because the tool never pushes", _git(repo, "show-ref").stdout == before_refs)
        tests.append({"id": 2, "check": "worker direct push to public remote", "status": "UNRUN_SERVER", "reason": "repository settings/CEO approval not available"})
        tests.append({"id": 18, "check": "admin/owner bypass on public protected branch", "status": "UNRUN_SERVER", "reason": "repository settings/CEO approval not available"})

        # 3 fork event cannot start corpus; trusted private push requires it.
        stub = event_check("pull_request", fork=True)
        trusted = event_check("push", trusted_ref=True)
        check(3, "fork/public event is stub only and trusted push requires corpus", stub["status"] == "STUB_ONLY" and not stub["corpusRunner"] and trusted["corpusRunner"], "treat fork as corpus run")

        # 4 target scripts/hooks are data; symlink escape fails.
        malicious = root / "malicious"
        malicious.mkdir()
        marker = root / "executed.marker"
        (malicious / "postinstall.sh").write_text("#!/bin/sh\ntouch %s\n" % marker, encoding="utf-8")
        (malicious / ".git").mkdir()
        (malicious / ".git" / "hooks").mkdir()
        (malicious / ".git" / "hooks" / "pre-commit").write_text("#!/bin/sh\ntouch %s\n" % marker, encoding="utf-8")
        outside = root / "outside.txt"
        outside.write_text("outside\n", encoding="utf-8")
        os.symlink(outside, malicious / "escape.txt")
        malicious_scan = scan_tree(malicious, load)
        check(4, "candidate scripts are not executed and symlink is rejected", not marker.exists() and any(f["kind"] == "symlink" for f in malicious_scan["findings"]), "execute target scripts")

        # 5-8 static categories.
        ui = root / "ui"
        ui.mkdir()
        (ui / "hit.tsx").write_text(
            "localStorage.setItem('k','v');\n<style>{`x`}</style>\n"
            "document.addEventListener('keydown', f);\nnew MutationObserver(f);\n"
            "setInterval(f, 1); el.animate([]); window.open('https://x');\n"
            "navigator.clipboard.readText(); new Notification('x'); fetch('https://x');\n"
            "<div dangerouslySetInnerHTML={{__html:'x'}} /> <img src='x' />\n",
            encoding="utf-8",
        )
        (ui / "clean.tsx").write_text("export const x = 1;\n", encoding="utf-8")
        hits = scan_categories(ui)
        needed = {"storage", "style_element", "global_keydown", "observer", "timer", "waapi", "link", "clipboard", "notification", "fetch", "dangerous_html", "img"}
        check(8, "static category scanner covers r2.5/r2.6 categories", needed <= set(hits) and "storage" in hits, "drop a category")
        check(5, "storage and global listener categories are detected", "storage" in hits and "global_keydown" in hits)
        check(6, "style element category is detected", "style_element" in hits)
        check(7, "global keydown category is detected", "global_keydown" in hits)
        check(5, "clean file has no category hit", not any("clean.tsx" in v for v in scan_categories(ui).values()))

        # H-1a/H-1b: source map and bundled Pro code.
        map_tree = root / "map-tree"
        map_tree.mkdir()
        source_map = {"version": 3, "sources": ["x.tsx"], "sourcesContent": [secret_text]}
        (map_tree / "bundle.js.map").write_text(json.dumps(source_map), encoding="utf-8")
        map_scan = scan_tree(map_tree, load)
        check(14, "sourcesContent is scanned as its own item", any(f["kind"] in ("exact_hash", "normalized_hash", "structure_hash", "fingerprint") for f in map_scan["findings"]), "skip map sourcesContent")
        bad_map = root / "bad-map"
        bad_map.mkdir()
        (bad_map / "broken.map").write_text("{not-json", encoding="utf-8")
        bad_map_scan = scan_tree(bad_map, load)
        check(14, "invalid source map is a finding", any(f["kind"] == "invalid_source_map" for f in bad_map_scan["findings"]), "ignore malformed map")
        token_pool = ["+", "-", "*", "/", "%", "&&", "||", "==", "!=", "<", ">", "<=", ">=", "(", ")", "[", "]", "{", "}", "!", ":", ",", "."]
        rng = random.Random(1)
        for multiplier in (2, 5, 10):
            bundle = root / ("bundle-%d" % multiplier)
            bundle.mkdir()
            noise = "".join(
                "noise " + " ".join(rng.choice(token_pool) for _ in range(7)) + ";\n"
                for _ in range(100 * multiplier)
            )
            (bundle / "bundle.js").write_text(noise + secret_text + noise, encoding="utf-8")
            bundle_scan = scan_tree(bundle, load)
            check(14, "bundled %dx code is still fingerprinted" % multiplier, any(f["kind"] == "fingerprint" for f in bundle_scan["findings"]), "bottom-k only")
        map_export_src = root / "map-export-src"
        map_export_src.mkdir()
        (map_export_src / "public").mkdir()
        (map_export_src / "public" / "bundle.js.map").write_text(json.dumps(source_map), encoding="utf-8")
        map_export_allow = {"include": ["public/**"], "exclude": []}
        map_export = export_tree(map_export_src, root / "map-export-out", load, map_export_allow, hashes)
        check(14, "export excludes .map everywhere", map_export["status"] == "PASS" and not (root / "map-export-out" / "public" / "bundle.js.map").exists(), "allow map export")

        # R-H1: inline source maps and long JS string literals.
        inline_map = base64.b64encode(json.dumps(source_map).encode("utf-8")).decode("ascii")
        inline_tree = root / "inline-map-tree"
        inline_tree.mkdir()
        (inline_tree / "bundle.js").write_text(
            "console.log(1);\n//# sourceMappingURL=data:application/json;base64," + inline_map + "\n",
            encoding="utf-8",
        )
        inline_scan = scan_tree(inline_tree, load)
        check(
            19,
            "inline base64 source map is rejected and sourcesContent is scanned",
            any(f["kind"] == "inline_source_map" for f in inline_scan["findings"])
            and any(f["kind"] in ("exact_hash", "normalized_hash", "structure_hash", "fingerprint") for f in inline_scan["findings"]),
            "skip inline source map",
        )
        inline_export_src = root / "inline-export-src"
        (inline_export_src / "public").mkdir(parents=True)
        (inline_export_src / "public" / "bundle.js").write_text(
            "//# sourceMappingURL=data:application/json;base64," + inline_map + "\n", encoding="utf-8"
        )
        inline_export = export_tree(
            inline_export_src, root / "inline-export-out", load, {"include": ["public/**"], "exclude": []}, hashes
        )
        check(19, "allowlisted .js with an inline source map fails export", inline_export["status"] == "FAIL", "export inline map")
        inline_publish = publish_check(
            inline_tree, ["bundle.js"], load, {"include": ["bundle.js"], "exclude": []}
        )
        check(19, "publish-check rejects an inline source map in .js", inline_publish["status"] == "FAIL", "publish inline map")
        bad_inline_tree = root / "bad-inline-map"
        bad_inline_tree.mkdir()
        (bad_inline_tree / "bundle.js").write_text(
            "//# sourceMappingURL=data:application/json;base64,!!!not-base64!!!\n", encoding="utf-8"
        )
        bad_inline_scan = scan_tree(bad_inline_tree, load)
        check(
            19,
            "malformed inline source map fails closed",
            any(f["kind"] == "invalid_inline_source_map" for f in bad_inline_scan["findings"]),
            "ignore decode failure",
        )
        literal_tree = root / "literal-tree"
        literal_tree.mkdir()
        (literal_tree / "double.js").write_text("const raw = " + json.dumps(secret_text) + ";\n", encoding="utf-8")
        (literal_tree / "template.js").write_text("const raw = `" + secret_text.replace("`", "\\`") + "`;\n", encoding="utf-8")
        literal_scan = scan_tree(literal_tree, load)
        check(
            21,
            "long JS double-quoted and template literals are decoded and scanned",
            sum(1 for f in literal_scan["findings"] if f["path"].startswith("double.js::string[")) >= 1
            and sum(1 for f in literal_scan["findings"] if f["path"].startswith("template.js::string[")) >= 1,
            "skip JS string literals",
        )
        regex_tree = root / "regex-literal-tree"
        regex_tree.mkdir()
        raw_json = json.dumps(secret_text)
        for name, prefix in (
            ("slash-quote.js", 'const s = x.replace(/\'/g, "&#39;");\n'),
            ("double-quote-regex.js", 'const r = /["\']/;\n'),
            ("backtick-regex.js", "const r = /`/;\n"),
        ):
            (regex_tree / name).write_text(prefix + "var __raw = " + raw_json + ";\n", encoding="utf-8")
        regex_scan = scan_tree(regex_tree, load)
        check(
            22,
            "regex literals plus a ?raw-style original still fail",
            all(
                any(f["kind"] in ("exact_hash", "normalized_hash", "structure_hash", "fingerprint") and f["path"].startswith(name) for f in regex_scan["findings"])
                for name in ("slash-quote.js", "double-quote-regex.js", "backtick-regex.js")
            ),
            "remove whole-file unescape",
        )
        skip_tree = root / "literal-skip-tree"
        skip_tree.mkdir()
        (skip_tree / "map-suffix.js").write_text(
            "const raw = " + json.dumps(secret_text + "\n//# sourceMappingURL=x.map") + ";\n", encoding="utf-8"
        )
        (skip_tree / "data-prefix.js").write_text(
            "const raw = " + json.dumps("data:text/plain,x " + secret_text) + ";\n", encoding="utf-8"
        )
        skip_scan = scan_tree(skip_tree, load)
        check(
            22,
            "sourceMappingURL/data-prefix literals are scanned as their own items",
            sum(1 for f in skip_scan["findings"] if f["path"].startswith("map-suffix.js::string[")) >= 1
            and sum(1 for f in skip_scan["findings"] if f["path"].startswith("data-prefix.js::string[")) >= 1,
            "restore literal skip",
        )
        data_tree = root / "data-url-tree"
        data_tree.mkdir()
        data_payload = base64.b64encode(secret_text.encode("utf-8")).decode("ascii")
        (data_tree / "bundle.js").write_text(
            "const blob = 'data:application/json;base64," + data_payload + "';\n", encoding="utf-8"
        )
        data_scan = scan_tree(data_tree, load)
        check(
            21,
            "a long base64 data URL is decoded and scanned",
            any(f["kind"] in ("exact_hash", "normalized_hash", "structure_hash", "fingerprint") for f in data_scan["findings"]),
            "skip data URL payload",
        )
        (data_tree / "bundle.js").write_text("const blob = 'data:application/json;base64,!!!';\n", encoding="utf-8")
        bad_data_scan = scan_tree(data_tree, load)
        check(
            21,
            "a malformed base64 data URL fails closed",
            any(f["kind"] == "invalid_data_url" for f in bad_data_scan["findings"]),
            "ignore invalid data URL",
        )
        limit_tree = root / "limit-tree"
        limit_tree.mkdir()
        (limit_tree / "many.json").write_text(
            json.dumps({"sourcesContent": ["x" * 128 for _ in range(EMBEDDED_STRING_LIMIT)] + [secret_text]}),
            encoding="utf-8",
        )
        limit_scan = scan_tree(limit_tree, load)
        check(
            20,
            "the 65th embedded string cannot be silently skipped",
            any(f["kind"] == "embedded_limit" for f in limit_scan["findings"]),
            "silently truncate embedded strings",
        )
        big_tree = root / "big-string-tree"
        big_tree.mkdir()
        (big_tree / "big.js").write_text('const x = "' + "a" * 2_300_000 + '";\n', encoding="utf-8")
        big_scan = scan_tree(big_tree, load)
        check(
            23,
            "a 2.3MB single literal does not double-charge the 4MiB budget",
            not big_scan["findings"],
            "charge the whole-file payload twice",
        )

        # 9 certificate binding.
        clean = root / "clean-tree"
        clean.mkdir()
        (clean / "README.md").write_text("clean\n", encoding="utf-8")
        scanned = scan_tree(clean, load)
        cert = _certificate(scanned, hashes, load, allow)
        cert_path = root / "cert.json"
        _write_json(cert_path, cert)
        expect_cert = verify_certificate(cert_path, clean, load)
        (clean / "README.md").write_text("changed\n", encoding="utf-8")
        mismatch = verify_certificate(cert_path, clean, load)
        check(9, "certificate binds to tree hash", expect_cert["status"] == "PASS" and mismatch["status"] == "FAIL", "ignore tree hash")

        # 10 allowlist export and never-public.
        export_src = root / "export-src"
        (export_src / "public").mkdir(parents=True)
        (export_src / "public" / "ok.txt").write_text("ok\n", encoding="utf-8")
        (export_src / "secret.txt").write_text(secret_text, encoding="utf-8")
        exported = export_tree(export_src, root / "export-out", load, allow, hashes)
        check(10, "allowlist export excludes denied material", exported["status"] == "PASS" and (root / "export-out" / "public" / "ok.txt").is_file() and not (root / "export-out" / "secret.txt").exists(), "export everything")
        bad_allow = {"include": ["**"], "exclude": []}
        bad = export_tree(export_src, root / "export-bad", load, bad_allow, hashes)
        check(10, "exported denied material is rejected", bad["status"] == "FAIL", "skip rescan")
        pro_allow = {"include": ["**/pro/**"], "exclude": []}
        pro_bad = export_tree(export_src, root / "export-pro", load, pro_allow, hashes)
        check(10, "allowlist cannot select a Pro path", pro_bad["status"] == "FAIL", "allow pro glob")

        # 12 R-a export parent must be in public history.
        private_repo = root / "private-repo"
        private_repo.mkdir()
        _git(private_repo, "init", "-q")
        _git(private_repo, "config", "user.email", "synthetic@example.invalid")
        _git(private_repo, "config", "user.name", "synthetic")
        (private_repo / "a").write_text("a\n", encoding="utf-8")
        _git(private_repo, "add", "a")
        _git(private_repo, "commit", "-q", "-m", "public-base")
        public_base = _git(private_repo, "rev-parse", "HEAD").stdout.strip()
        _git(private_repo, "checkout", "-q", "-b", "private")
        (private_repo / "b").write_text("b\n", encoding="utf-8")
        _git(private_repo, "add", "b")
        _git(private_repo, "commit", "-q", "-m", "private")
        private_head = _git(private_repo, "rev-parse", "HEAD").stdout.strip()
        _git(private_repo, "checkout", "-q", "-b", "export", private_head)
        (private_repo / "c").write_text("c\n", encoding="utf-8")
        _git(private_repo, "add", "c")
        _git(private_repo, "commit", "-q", "-m", "export")
        export_head = _git(private_repo, "rev-parse", "HEAD").stdout.strip()
        parent_bad = pre_push(private_repo, public_base, export_head, "origin", load)
        check(12, "export commit with a private parent is rejected", any(f["kind"] == "export_parent" for f in parent_bad["findings"]), "skip parent check")

        # 13 scanner/inventory tamper and trust mismatch.
        tampered = root / "tampered"
        tampered.mkdir()
        (tampered / "deny_inventory.json").write_text("{}", encoding="utf-8")
        tamper_scan = scan_tree(tampered, load)
        check(13, "same-name inventory outside trusted prefix fails", any(f["kind"] == "scanner_tamper" for f in tamper_scan["findings"]), "allow tamper")
        bad_trust = dict(hashes)
        bad_trust["inventorySha256"] = "0" * 64
        _write_json(root / "bad-trust.json", bad_trust)
        check(13, "trust mismatch is rejected", verify_trust(Path(__file__).resolve(), inv_path, allow_path, root / "bad-trust.json")[1] is not None, "ignore trust")
        bad_counts = dict(hashes)
        bad_counts["items"] = 999
        _write_json(root / "bad-counts.json", bad_counts)
        check(13, "trust item count mismatch is rejected", verify_trust(Path(__file__).resolve(), inv_path, allow_path, root / "bad-counts.json")[1] is not None, "ignore item count")

        # 14 never-public path and edited copy within the fingerprint threshold.
        never = root / "never" / "ATLAS-g5-0"
        never.mkdir(parents=True)
        (never / "copy.tsx").write_text(secret_text, encoding="utf-8")
        (never / "clean.txt").write_text("ordinary clean text\n", encoding="utf-8")
        never_scan = scan_tree(root / "never", load, ["ATLAS-g5-0"])
        check(14, "never-public path is rejected even without a denied hash", any(f["kind"] == "never_public_path" and f.get("path") == "ATLAS-g5-0/clean.txt" for f in never_scan["findings"]), "skip never-public")
        edited = "// changed comment\n" + secret_text.replace("Widget", "RenamedWidget")
        (never / "copy.tsx").write_text(edited, encoding="utf-8")
        edited_scan = scan_tree(root / "never", load, [])
        check(14, "whitespace/comment/name edit inside the fingerprint threshold is rejected", any(f["kind"] in ("normalized_hash", "structure_hash", "fingerprint") for f in edited_scan["findings"]), "drop fingerprint check")
        lines = secret_text.splitlines()
        near_text = "\n".join("const noise%d = %d;" % (i, i) if i > 0 and i % 3 == 0 else line for i, line in enumerate(lines)) + "\n"
        (never / "copy.tsx").write_text(near_text, encoding="utf-8")
        near_scan = scan_tree(root / "never", load, [])
        check(14, "fixed near-miss fixture is recorded but not a finding", not near_scan["findings"] and len(near_scan["nearMisses"]) >= 1, "treat near miss as fail")
        fake_token = root / "fake-token"
        fake_token.mkdir()
        (fake_token / "a.txt").write_text("ghp_FAKE0123456789abcdefFAKE\n", encoding="utf-8")
        (fake_token / "b.txt").write_text("ghp_realFAKEfake0123456789\n", encoding="utf-8")
        fake_scan = scan_tree(fake_token, load)
        check(14, "exact synthetic token is skipped but a real-shaped token is found", not any(f["kind"] == "secret" and f["path"] == "a.txt" for f in fake_scan["findings"]) and any(f["kind"] == "secret" and f["path"] == "b.txt" for f in fake_scan["findings"]), "substring fake filter")
        native = root / "dist"
        native.mkdir()
        (native / "fsevents.node").write_bytes(b"synthetic native placeholder")
        native_scan = scan_tree(root / "dist", load)
        check(14, "fsevents.node is rejected from a dist bundle", any(f["kind"] == "forbidden_native_artifact" for f in native_scan["findings"]), "allow native artifact")

        # 15 release key only in export/push plan, certificate mismatch rejected.
        key = root / "release-key"
        key.write_text("synthetic-not-a-real-key\n", encoding="utf-8")
        no_key = make_push_plan(cert_path, None)
        good_key = make_push_plan(cert_path, key, expected_tree_sha=cert["treeSha256"])
        bad_cert = dict(cert)
        bad_cert["treeSha256"] = "0" * 64
        _write_json(root / "bad-cert.json", bad_cert)
        bad_plan = make_push_plan(root / "bad-cert.json", key, expected_tree_sha=cert["treeSha256"])
        check(15, "release key is required and certificate mismatch blocks", no_key["status"] == "FAIL" and good_key["status"] == "PASS" and bad_plan["status"] == "FAIL", "allow missing key")
        check(15, "release key is never printed", "synthetic-not-a-real-key" not in json.dumps(good_key), "print key")

        # 16 publish artifacts must be scanned and allowlisted.
        art = root / "artifacts"
        art.mkdir()
        (art / "ok.txt").write_text("ok\n", encoding="utf-8")
        (art / "secret.txt").write_text(secret_text, encoding="utf-8")
        publish_allow = {"include": ["ok.txt"], "exclude": []}
        publish_ok = publish_check(art, ["ok.txt"], load, publish_allow)
        publish_bad = publish_check(art, ["secret.txt"], load, publish_allow)
        check(16, "unapproved/denied artifacts are refused", publish_ok["status"] == "PASS" and publish_bad["status"] == "FAIL", "publish without rescan")
        tests.append({"id": 16, "check": "wiki/page/discussion direct publish server path", "status": "UNRUN_SERVER", "reason": "repository settings/CEO approval not available"})

        # 17 local history scan finds a denied blob in an old ref/tag.
        old_repo = root / "history-repo"
        old_repo.mkdir()
        _git(old_repo, "init", "-q")
        _git(old_repo, "config", "user.email", "synthetic@example.invalid")
        _git(old_repo, "config", "user.name", "synthetic")
        (old_repo / "README.md").write_text("clean\n", encoding="utf-8")
        _git(old_repo, "add", "README.md")
        _git(old_repo, "commit", "-q", "-m", "base")
        (old_repo / "old-secret.tsx").write_text(secret_text, encoding="utf-8")
        _git(old_repo, "add", "old-secret.tsx")
        _git(old_repo, "commit", "-q", "-m", "old secret")
        _git(old_repo, "tag", "old-tag")
        hist = history_scan(old_repo, load)
        check(17, "local history/tag scan reports denied blob", hist["status"] == "FAIL" and hist["findings"], "scan only HEAD")
        limited = history_scan(old_repo, load, max_objects=1)
        check(17, "history object limit is an explicit failure", limited["status"] == "FAIL" and any(f["kind"] == "history_limit" for f in limited["findings"]), "silent break")
        tests.append({"id": 17, "check": "public history/fork first-run scan", "status": "UNRUN_SERVER", "reason": "public repository/fork access not performed"})

    # Server-only tests remain explicitly unrun.
    tests.append({"id": 11, "check": "patch/idle/data/models/boundary/budget UI behavior", "status": "DELEGATED_UI", "reason": "SWIFT3/TEST runtime scope; static categories are covered by tests 5-8"})
    tests.sort(key=lambda item: item["id"])
    passed = sum(1 for t in tests if t["status"] == "PASS")
    unrun = sum(1 for t in tests if t["status"] == "UNRUN_SERVER")
    delegated = sum(1 for t in tests if t["status"] == "DELEGATED_UI")
    failed = sum(1 for t in tests if t["status"] == "FAIL")
    if failed:
        status = "FAIL"
    elif unrun or delegated:
        status = "PASS_WITH_UNRUN"
    else:
        status = "PASS"
    return {
        "schema": "g5-pro-public-zero-self-test/v1",
        "status": status,
        "counts": {"passed": passed, "unrun": unrun, "delegated": delegated, "failed": failed},
        "tests": tests,
        "mutations": mutations,
        "mutation_note": "paired positive/negative fixtures; external mutation runner is in g5_gate_mutations.py",
        "unrun": [t["id"] for t in tests if t["status"] == "UNRUN_SERVER"],
        "delegated": [t["id"] for t in tests if t["status"] == "DELEGATED_UI"],
        "pro_source_used": False,
    }


def publish_check(root, manifest, inventory, allowlist):
    root = Path(root)
    findings = []
    index = _inventory_index(inventory)
    for rel in manifest:
        path = root / rel
        if rel.lower().endswith(".map"):
            findings.append({"kind": "source_map", "path": rel})
            continue
        if not path.is_file():
            findings.append({"kind": "missing_artifact", "path": rel})
            continue
        if not _allowed(rel, allowlist):
            findings.append({"kind": "not_allowlisted", "path": rel})
            continue
        file_findings, _near, _sig = scan_bytes(rel, path.read_bytes(), inventory, _index=index)
        findings.extend(file_findings)
    return {"schema": "g5-publish-check/v1", "status": "FAIL" if findings else "PASS", "findings": findings}


def load_inputs(inventory_path, allowlist_path, trust_path):
    inventory_path, allowlist_path, trust_path = Path(inventory_path), Path(allowlist_path), Path(trust_path)
    if not inventory_path.is_file() or not allowlist_path.is_file():
        return None, None, None, "inventory or allowlist missing"
    inventory = _load_json(inventory_path)
    allowlist = _load_json(allowlist_path)
    hashes, error = verify_trust(Path(__file__).resolve(), inventory_path, allowlist_path, trust_path)
    if error:
        return inventory, allowlist, None, error
    return inventory, allowlist, hashes, None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--require-complete", action="store_true", help="self-test: require status PASS (UNRUN/DELEGATED become rc3)")
    parser.add_argument("--print-hashes", action="store_true")
    parser.add_argument("--build-inventory", action="store_true")
    parser.add_argument("--origin", action="append", default=[], help="NAME=PATH for --build-inventory")
    parser.add_argument("--inventory", type=Path, default=DEFAULT_INVENTORY)
    parser.add_argument("--allowlist", type=Path, default=DEFAULT_ALLOWLIST)
    parser.add_argument("--trust", type=Path, default=DEFAULT_TRUST)
    parser.add_argument("--out", type=Path)
    sub = parser.add_subparsers(dest="command")

    scan = sub.add_parser("scan")
    scan.add_argument("root", type=Path)
    scan.add_argument("--certificate-out", type=Path)
    scan.add_argument("--never-public", action="append", default=[])
    pre = sub.add_parser("pre-push")
    pre.add_argument("--repo", type=Path, required=True)
    pre.add_argument("--base", required=True)
    pre.add_argument("--head", required=True)
    pre.add_argument("--remote", required=True)
    exp = sub.add_parser("export")
    exp.add_argument("--source", type=Path, required=True)
    exp.add_argument("--out", type=Path, required=True)
    exp.add_argument("--archive", type=Path)
    exp.add_argument("--certificate-out", type=Path)
    exp.add_argument("--release-key", type=Path)
    vc = sub.add_parser("verify-cert")
    vc.add_argument("certificate", type=Path)
    vc.add_argument("tree", type=Path)
    hist = sub.add_parser("history")
    hist.add_argument("repo", type=Path)
    ev = sub.add_parser("event")
    ev.add_argument("--kind", required=True)
    ev.add_argument("--fork", action="store_true")
    ev.add_argument("--trusted-ref", action="store_true")
    pub = sub.add_parser("publish-check")
    pub.add_argument("root", type=Path)
    pub.add_argument("--manifest", type=Path, required=True)

    args = parser.parse_args(argv)
    if args.self_test:
        body = self_test()
        print(json.dumps(body, indent=2, sort_keys=True))
        if args.require_complete:
            return 0 if body.get("status") == "PASS" else 3
        return 0 if body.get("status") in ("PASS", "PASS_WITH_UNRUN") else 1
    if args.print_hashes:
        print(json.dumps(_trust_hashes(Path(__file__).resolve(), args.inventory, args.allowlist), indent=2, sort_keys=True))
        return 0
    if args.build_inventory:
        origins = []
        for value in args.origin:
            if "=" not in value:
                parser.error("--origin must be NAME=PATH")
            name, path = value.split("=", 1)
            origins.append((name, path))
        if not origins:
            parser.error("--build-inventory needs --origin")
        try:
            inventory = build_inventory(origins)
        except ValueError as exc:
            print(json.dumps({"status": "INCOMPLETE", "reason": str(exc)}, indent=2))
            return 2
        _write_json(args.out or args.inventory, inventory)
        print(json.dumps({"status": "PASS", "items": len(inventory["items"]), "files": sum(len(i["files"]) for i in inventory["items"]), "out": str(args.out or args.inventory)}))
        return 0
    if args.command is None:
        parser.print_help()
        return 2
    inventory, allowlist, hashes, error = load_inputs(args.inventory, args.allowlist, args.trust)
    if error:
        print(json.dumps({"status": "INCOMPLETE", "reason": error}, indent=2))
        return 2
    if args.command == "scan":
        result = scan_tree(args.root, inventory, args.never_public or inventory.get("neverPublic", []), expected_hashes=hashes)
        cert = _certificate(result, hashes, inventory, allowlist)
        _write_json(args.certificate_out, cert)
        print(json.dumps({"status": cert["verdict"], "treeSha256": cert["treeSha256"], "findings": len(cert["findings"]), "nearMisses": len(cert["nearMisses"])}, indent=2))
        return 0 if cert["verdict"] == "PASS" else 1
    if args.command == "pre-push":
        result = pre_push(args.repo, args.base, args.head, args.remote, inventory)
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["status"] == "PASS" else 1
    if args.command == "export":
        result = export_tree(args.source, args.out, inventory, allowlist, hashes)
        if result["status"] == "PASS" and args.archive:
            result["archiveSha256"] = write_archive(args.out, args.archive)
        if result["status"] == "PASS" and args.certificate_out:
            _write_json(args.certificate_out, result.get("certificate"))
        if result["status"] == "PASS" and args.release_key:
            result["pushPlan"] = make_push_plan(
                args.certificate_out, args.release_key, expected_tree_sha=result.get("treeSha256")
            )
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["status"] == "PASS" else 1
    if args.command == "verify-cert":
        result = verify_certificate(args.certificate, args.tree, inventory, expected_hashes=hashes)
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["status"] == "PASS" else 1
    if args.command == "history":
        result = history_scan(args.repo, inventory)
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["status"] == "PASS" else 1
    if args.command == "event":
        print(json.dumps(event_check(args.kind, args.fork, args.trusted_ref), indent=2))
        return 0
    if args.command == "publish-check":
        manifest = _load_json(args.manifest)
        if isinstance(manifest, dict):
            manifest = manifest.get("files", [])
        result = publish_check(args.root, manifest, inventory, allowlist)
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["status"] == "PASS" else 1
    return 2


if __name__ == "__main__":
    sys.exit(main())
