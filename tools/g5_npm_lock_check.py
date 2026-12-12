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
import bisect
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
# Environment variables that change how a process starts. They may load code
# before the first command of a step, so any occurrence fails the whole file.
ENV_STARTUP_NAMES = frozenset(
    {
        "bash_env",
        "env",
        "ld_preload",
        "ld_library_path",
        "pythonstartup",
        "perl5opt",
        "rubyopt",
        "node_path",
        "shellopts",
        "prompt_command",
    }
)
ENV_STARTUP_PREFIXES = ("dyld_", "npm_config_")
# NODE_OPTIONS is common for memory tuning, so only its code-loading options
# fail. An expression could expand to one at runtime, so it also fails.
ENV_NODE_OPTIONS_DANGER = re.compile(
    r"(?:^|[\s\"'])(?:"
    r"--require(?:=|[ \t]|$|\"|')"
    r"|-r(?:[^-\s]|[ \t]|$|\"|')"
    r"|--import(?:=|[ \t]|$|\"|')"
    r"|--loader(?:=|[ \t]|$|\"|')"
    r"|--experimental-loader(?:=|[ \t]|$|\"|')"
    r")"
)
EXPLICIT_KEY = re.compile(r"^\s*(?:-\s+)*\?(?:\s|$)")
YAML_QUOTED_KEY = re.compile(
    r"^\s*(?:-\s+)*(\"(?:[^\"\\]|\\.)*\"|'(?:[^']|'')*')\s*:"
)
CI_DIR_NAMES = (".github", ".circleci", ".buildkite", ".husky", ".devcontainer", ".gitlab")


def _is_ci_dir_part(part):
    """True for a CI folder name, compared case-insensitively."""
    folded = part.casefold()
    return any(folded == name for name in CI_DIR_NAMES)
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

# Fixed Unicode 17.0 tables so the character verdict never depends on the
# Python build's bundled Unicode database. Cf, Co and Cn are encoded as
# comma-separated hexadecimal ranges.
_FORMAT_RANGES = (
    "00AD,0600-0605,061C,06DD,070F,0890-0891,08E2,180E,200B-200F,202A-202E,2060-2064,2066-206F,FEFF,F"
    "FF9-FFFB,110BD,110CD,13430-1343F,1BCA0-1BCA3,1D173-1D17A,E0001,E0020-E007F"
)
_PRIVATE_RANGES = "E000-F8FF,F0000-FFFFD,100000-10FFFD"
_UNASSIGNED_RANGES = (
    "0378-0379,0380-0383,038B,038D,03A2,0530,0557-0558,058B-058C,0590,05C8-05CF,05EB-05EE,05F5-05FF,0"
    "70E,074B-074C,07B2-07BF,07FB-07FC,082E-082F,083F,085C-085D,085F,086B-086F,0892-0896,0984,098D-09"
    "8E,0991-0992,09A9,09B1,09B3-09B5,09BA-09BB,09C5-09C6,09C9-09CA,09CF-09D6,09D8-09DB,09DE,09E4-09E"
    "5,09FF-0A00,0A04,0A0B-0A0E,0A11-0A12,0A29,0A31,0A34,0A37,0A3A-0A3B,0A3D,0A43-0A46,0A49-0A4A,0A4E"
    "-0A50,0A52-0A58,0A5D,0A5F-0A65,0A77-0A80,0A84,0A8E,0A92,0AA9,0AB1,0AB4,0ABA-0ABB,0AC6,0ACA,0ACE-"
    "0ACF,0AD1-0ADF,0AE4-0AE5,0AF2-0AF8,0B00,0B04,0B0D-0B0E,0B11-0B12,0B29,0B31,0B34,0B3A-0B3B,0B45-0"
    "B46,0B49-0B4A,0B4E-0B54,0B58-0B5B,0B5E,0B64-0B65,0B78-0B81,0B84,0B8B-0B8D,0B91,0B96-0B98,0B9B,0B"
    "9D,0BA0-0BA2,0BA5-0BA7,0BAB-0BAD,0BBA-0BBD,0BC3-0BC5,0BC9,0BCE-0BCF,0BD1-0BD6,0BD8-0BE5,0BFB-0BF"
    "F,0C0D,0C11,0C29,0C3A-0C3B,0C45,0C49,0C4E-0C54,0C57,0C5B,0C5E-0C5F,0C64-0C65,0C70-0C76,0C8D,0C91"
    ",0CA9,0CB4,0CBA-0CBB,0CC5,0CC9,0CCE-0CD4,0CD7-0CDB,0CDF,0CE4-0CE5,0CF0,0CF4-0CFF,0D0D,0D11,0D45,"
    "0D49,0D50-0D53,0D64-0D65,0D80,0D84,0D97-0D99,0DB2,0DBC,0DBE-0DBF,0DC7-0DC9,0DCB-0DCE,0DD5,0DD7,0"
    "DE0-0DE5,0DF0-0DF1,0DF5-0E00,0E3B-0E3E,0E5C-0E80,0E83,0E85,0E8B,0EA4,0EA6,0EBE-0EBF,0EC5,0EC7,0E"
    "CF,0EDA-0EDB,0EE0-0EFF,0F48,0F6D-0F70,0F98,0FBD,0FCD,0FDB-0FFF,10C6,10C8-10CC,10CE-10CF,1249,124"
    "E-124F,1257,1259,125E-125F,1289,128E-128F,12B1,12B6-12B7,12BF,12C1,12C6-12C7,12D7,1311,1316-1317"
    ",135B-135C,137D-137F,139A-139F,13F6-13F7,13FE-13FF,169D-169F,16F9-16FF,1716-171E,1737-173F,1754-"
    "175F,176D,1771,1774-177F,17DE-17DF,17EA-17EF,17FA-17FF,181A-181F,1879-187F,18AB-18AF,18F6-18FF,1"
    "91F,192C-192F,193C-193F,1941-1943,196E-196F,1975-197F,19AC-19AF,19CA-19CF,19DB-19DD,1A1C-1A1D,1A"
    "5F,1A7D-1A7E,1A8A-1A8F,1A9A-1A9F,1AAE-1AAF,1ADE-1ADF,1AEC-1AFF,1B4D,1BF4-1BFB,1C38-1C3A,1C4A-1C4"
    "C,1C8B-1C8F,1CBB-1CBC,1CC8-1CCF,1CFB-1CFF,1F16-1F17,1F1E-1F1F,1F46-1F47,1F4E-1F4F,1F58,1F5A,1F5C"
    ",1F5E,1F7E-1F7F,1FB5,1FC5,1FD4-1FD5,1FDC,1FF0-1FF1,1FF5,1FFF,2065,2072-2073,208F,209D-209F,20C2-"
    "20CF,20F1-20FF,218C-218F,242A-243F,244B-245F,2B74-2B75,2CF4-2CF8,2D26,2D28-2D2C,2D2E-2D2F,2D68-2"
    "D6E,2D71-2D7E,2D97-2D9F,2DA7,2DAF,2DB7,2DBF,2DC7,2DCF,2DD7,2DDF,2E5E-2E7F,2E9A,2EF4-2EFF,2FD6-2F"
    "EF,3040,3097-3098,3100-3104,3130,318F,31E6-31EE,321F,A48D-A48F,A4C7-A4CF,A62C-A63F,A6F8-A6FF,A7D"
    "D-A7F0,A82D-A82F,A83A-A83F,A878-A87F,A8C6-A8CD,A8DA-A8DF,A954-A95E,A97D-A97F,A9CE,A9DA-A9DD,A9FF"
    ",AA37-AA3F,AA4E-AA4F,AA5A-AA5B,AAC3-AADA,AAF7-AB00,AB07-AB08,AB0F-AB10,AB17-AB1F,AB27,AB2F,AB6C-"
    "AB6F,ABEE-ABEF,ABFA-ABFF,D7A4-D7AF,D7C7-D7CA,D7FC-D7FF,FA6E-FA6F,FADA-FAFF,FB07-FB12,FB18-FB1C,F"
    "B37,FB3D,FB3F,FB42,FB45,FDD0-FDEF,FE1A-FE1F,FE53,FE67,FE6C-FE6F,FE75,FEFD-FEFE,FF00,FFBF-FFC1,FF"
    "C8-FFC9,FFD0-FFD1,FFD8-FFD9,FFDD-FFDF,FFE7,FFEF-FFF8,FFFE-FFFF,1000C,10027,1003B,1003E,1004E-100"
    "4F,1005E-1007F,100FB-100FF,10103-10106,10134-10136,1018F,1019D-1019F,101A1-101CF,101FE-1027F,102"
    "9D-1029F,102D1-102DF,102FC-102FF,10324-1032C,1034B-1034F,1037B-1037F,1039E,103C4-103C7,103D6-103"
    "FF,1049E-1049F,104AA-104AF,104D4-104D7,104FC-104FF,10528-1052F,10564-1056E,1057B,1058B,10593,105"
    "96,105A2,105B2,105BA,105BD-105BF,105F4-105FF,10737-1073F,10756-1075F,10768-1077F,10786,107B1,107"
    "BB-107FF,10806-10807,10809,10836,10839-1083B,1083D-1083E,10856,1089F-108A6,108B0-108DF,108F3,108"
    "F6-108FA,1091C-1091E,1093A-1093E,1095A-1097F,109B8-109BB,109D0-109D1,10A04,10A07-10A0B,10A14,10A"
    "18,10A36-10A37,10A3B-10A3E,10A49-10A4F,10A59-10A5F,10AA0-10ABF,10AE7-10AEA,10AF7-10AFF,10B36-10B"
    "38,10B56-10B57,10B73-10B77,10B92-10B98,10B9D-10BA8,10BB0-10BFF,10C49-10C7F,10CB3-10CBF,10CF3-10C"
    "F9,10D28-10D2F,10D3A-10D3F,10D66-10D68,10D86-10D8D,10D90-10E5F,10E7F,10EAA,10EAE-10EAF,10EB2-10E"
    "C1,10EC8-10ECF,10ED9-10EF9,10F28-10F2F,10F5A-10F6F,10F8A-10FAF,10FCC-10FDF,10FF7-10FFF,1104E-110"
    "51,11076-1107E,110C3-110CC,110CE-110CF,110E9-110EF,110FA-110FF,11135,11148-1114F,11177-1117F,111"
    "E0,111F5-111FF,11212,11242-1127F,11287,11289,1128E,1129E,112AA-112AF,112EB-112EF,112FA-112FF,113"
    "04,1130D-1130E,11311-11312,11329,11331,11334,1133A,11345-11346,11349-1134A,1134E-1134F,11351-113"
    "56,11358-1135C,11364-11365,1136D-1136F,11375-1137F,1138A,1138C-1138D,1138F,113B6,113C1,113C3-113"
    "C4,113C6,113CB,113D6,113D9-113E0,113E3-113FF,1145C,11462-1147F,114C8-114CF,114DA-1157F,115B6-115"
    "B7,115DE-115FF,11645-1164F,1165A-1165F,1166D-1167F,116BA-116BF,116CA-116CF,116E4-116FF,1171B-117"
    "1C,1172C-1172F,11747-117FF,1183C-1189F,118F3-118FE,11907-11908,1190A-1190B,11914,11917,11936,119"
    "39-1193A,11947-1194F,1195A-1199F,119A8-119A9,119D8-119D9,119E5-119FF,11A48-11A4F,11AA3-11AAF,11A"
    "F9-11AFF,11B0A-11B5F,11B68-11BBF,11BE2-11BEF,11BFA-11BFF,11C09,11C37,11C46-11C4F,11C6D-11C6F,11C"
    "90-11C91,11CA8,11CB7-11CFF,11D07,11D0A,11D37-11D39,11D3B,11D3E,11D48-11D4F,11D5A-11D5F,11D66,11D"
    "69,11D8F,11D92,11D99-11D9F,11DAA-11DAF,11DDC-11DDF,11DEA-11EDF,11EF9-11EFF,11F11,11F3B-11F3D,11F"
    "5B-11FAF,11FB1-11FBF,11FF2-11FFE,1239A-123FF,1246F,12475-1247F,12544-12F8F,12FF3-12FFF,13456-134"
    "5F,143FB-143FF,14647-160FF,1613A-167FF,16A39-16A3F,16A5F,16A6A-16A6D,16ABF,16ACA-16ACF,16AEE-16A"
    "EF,16AF6-16AFF,16B46-16B4F,16B5A,16B62,16B78-16B7C,16B90-16D3F,16D7A-16E3F,16E9B-16E9F,16EB9-16E"
    "BA,16ED4-16EFF,16F4B-16F4E,16F88-16F8E,16FA0-16FDF,16FE5-16FEF,16FF7-16FFF,18CD6-18CFE,18D1F-18D"
    "7F,18DF3-1AFEF,1AFF4,1AFFC,1AFFF,1B123-1B131,1B133-1B14F,1B153-1B154,1B156-1B163,1B168-1B16F,1B2"
    "FC-1BBFF,1BC6B-1BC6F,1BC7D-1BC7F,1BC89-1BC8F,1BC9A-1BC9B,1BCA4-1CBFF,1CCFD-1CCFF,1CEB4-1CEB9,1CE"
    "D1-1CEDF,1CEF1-1CEFF,1CF2E-1CF2F,1CF47-1CF4F,1CFC4-1CFFF,1D0F6-1D0FF,1D127-1D128,1D1EB-1D1FF,1D2"
    "46-1D2BF,1D2D4-1D2DF,1D2F4-1D2FF,1D357-1D35F,1D379-1D3FF,1D455,1D49D,1D4A0-1D4A1,1D4A3-1D4A4,1D4"
    "A7-1D4A8,1D4AD,1D4BA,1D4BC,1D4C4,1D506,1D50B-1D50C,1D515,1D51D,1D53A,1D53F,1D545,1D547-1D549,1D5"
    "51,1D6A6-1D6A7,1D7CC-1D7CD,1DA8C-1DA9A,1DAA0,1DAB0-1DEFF,1DF1F-1DF24,1DF2B-1DFFF,1E007,1E019-1E0"
    "1A,1E022,1E025,1E02B-1E02F,1E06E-1E08E,1E090-1E0FF,1E12D-1E12F,1E13E-1E13F,1E14A-1E14D,1E150-1E2"
    "8F,1E2AF-1E2BF,1E2FA-1E2FE,1E300-1E4CF,1E4FA-1E5CF,1E5FB-1E5FE,1E600-1E6BF,1E6DF,1E6F6-1E6FD,1E7"
    "00-1E7DF,1E7E7,1E7EC,1E7EF,1E7FF,1E8C5-1E8C6,1E8D7-1E8FF,1E94C-1E94F,1E95A-1E95D,1E960-1EC70,1EC"
    "B5-1ED00,1ED3E-1EDFF,1EE04,1EE20,1EE23,1EE25-1EE26,1EE28,1EE33,1EE38,1EE3A,1EE3C-1EE41,1EE43-1EE"
    "46,1EE48,1EE4A,1EE4C,1EE50,1EE53,1EE55-1EE56,1EE58,1EE5A,1EE5C,1EE5E,1EE60,1EE63,1EE65-1EE66,1EE"
    "6B,1EE73,1EE78,1EE7D,1EE7F,1EE8A,1EE9C-1EEA0,1EEA4,1EEAA,1EEBC-1EEEF,1EEF2-1EFFF,1F02C-1F02F,1F0"
    "94-1F09F,1F0AF-1F0B0,1F0C0,1F0D0,1F0F6-1F0FF,1F1AE-1F1E5,1F203-1F20F,1F23C-1F23F,1F249-1F24F,1F2"
    "52-1F25F,1F266-1F2FF,1F6D9-1F6DB,1F6ED-1F6EF,1F6FD-1F6FF,1F7DA-1F7DF,1F7EC-1F7EF,1F7F1-1F7FF,1F8"
    "0C-1F80F,1F848-1F84F,1F85A-1F85F,1F888-1F88F,1F8AE-1F8AF,1F8BC-1F8BF,1F8C2-1F8CF,1F8D9-1F8FF,1FA"
    "58-1FA5F,1FA6E-1FA6F,1FA7D-1FA7F,1FA8B-1FA8D,1FAC7,1FAC9-1FACC,1FADD-1FADE,1FAEB-1FAEE,1FAF9-1FA"
    "FF,1FB93,1FBFB-1FFFF,2A6E0-2A6FF,2B81E-2B81F,2CEAE-2CEAF,2EBE1-2EBEF,2EE5E-2F7FF,2FA1E-2FFFF,313"
    "4B-3134F,3347A-E0000,E0002-E001F,E0080-E00FF,E01F0-EFFFF,FFFFE-FFFFF,10FFFE-10FFFF"
)
_NONASCII_SPACES = frozenset(
    (0x00A0, 0x1680, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000) + tuple(range(0x2000, 0x200B))
)


def _parse_ranges(text):
    ranges = []
    for part in text.split(","):
        bounds = part.split("-")
        start = int(bounds[0], 16)
        end = int(bounds[1], 16) if len(bounds) == 2 else start
        ranges.append((start, end))
    return tuple(ranges)


def _in_ranges(codepoint, ranges, starts):
    index = bisect.bisect_right(starts, codepoint) - 1
    return index >= 0 and codepoint <= ranges[index][1]


_FORMAT_TABLE = _parse_ranges(_FORMAT_RANGES)
_PRIVATE_TABLE = _parse_ranges(_PRIVATE_RANGES)
_UNASSIGNED_TABLE = _parse_ranges(_UNASSIGNED_RANGES)
_FORMAT_STARTS = tuple(start for start, _end in _FORMAT_TABLE)
_PRIVATE_STARTS = tuple(start for start, _end in _PRIVATE_TABLE)
_UNASSIGNED_STARTS = tuple(start for start, _end in _UNASSIGNED_TABLE)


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
    other than space, tab and LF are rejected. Format (Cf), private-use (Co)
    and unassigned (Cn) code points use fixed Unicode 17.0 tables, so the
    verdict is the same on every Python build. The text is never normalized.
    """
    line = 1
    column = 1
    for ch in text:
        if ch == "\n":
            line += 1
            column = 1
            continue
        codepoint = ord(ch)
        if ch == "\r" or ch == "\ufffd":
            return ch, line, column
        if codepoint == 0xFEFF and line == 1 and column == 1:
            column += 1
            continue
        if ch in "\u115f\u1160\u3164\uffa0\u2800\u034f":
            return ch, line, column
        if 0xFE00 <= codepoint <= 0xFE0F or 0xE0100 <= codepoint <= 0xE01EF:
            return ch, line, column
        if codepoint < 0x20 and codepoint != 0x09:
            return ch, line, column
        if 0x7F <= codepoint <= 0x9F:
            return ch, line, column
        if ch == " " or ch == "\t":
            column += 1
            continue
        if codepoint in _NONASCII_SPACES:
            return ch, line, column
        if _in_ranges(codepoint, _FORMAT_TABLE, _FORMAT_STARTS):
            return ch, line, column
        if _in_ranges(codepoint, _PRIVATE_TABLE, _PRIVATE_STARTS):
            return ch, line, column
        if _in_ranges(codepoint, _UNASSIGNED_TABLE, _UNASSIGNED_STARTS):
            return ch, line, column
        column += 1
    return None


def _line_meta_character(raw, flow_depth=0):
    """Return (char, column, flow_depth) for a meta character at a value start.

    YAML meta characters are only special at the start of a value: line start
    after indentation and list markers, after a mapping colon, or inside flow
    after ``[``, ``{`` or ``,``. A ``!`` in ``x != y`` or an ``&`` in
    ``make && test`` is ordinary text, not a tag or anchor. The flow depth is
    carried between lines so a comma on a flow continuation line still opens
    a value.
    """
    text = raw.rstrip()
    length = len(text)
    index = 0
    expect_value = True
    while index < length:
        ch = text[index]
        if expect_value:
            if ch in " \t":
                index += 1
                continue
            if ch == "#":
                return None, None, flow_depth
            if ch == "-" and (index + 1 >= length or text[index + 1] in " \t"):
                index += 1
                continue
            if ch in "&*!":
                return ch, index + 1, flow_depth
            if ch in "\"'":
                end = _quoted_token_end(text, index)
                if end is None:
                    return None, None, flow_depth
                index = end
                probe = index
                while probe < length and text[probe] in " \t":
                    probe += 1
                if probe < length and text[probe] == ":":
                    index = probe + 1
                    expect_value = True
                else:
                    expect_value = False
                continue
            if ch in "[{":
                flow_depth += 1
                index += 1
                continue
            if ch in "]}":
                flow_depth = max(0, flow_depth - 1)
                index += 1
                continue
            if ch == "," and flow_depth:
                index += 1
                continue
            expect_value = False
            index += 1
            continue
        if ch == "#" and (index == 0 or text[index - 1] in " \t"):
            return None, None, flow_depth
        if ch == ":" and (index + 1 >= length or text[index + 1] in " \t"):
            index += 1
            expect_value = True
            continue
        if ch == "," and flow_depth:
            index += 1
            expect_value = True
            continue
        if flow_depth and ch in "]}":
            flow_depth = max(0, flow_depth - 1)
            index += 1
            continue
        index += 1
    return None, None, flow_depth


def _yaml_meta_character(text):
    """Return (char, line, column) for the first YAML anchor, alias or tag.

    Only value-start positions count. Lines inside a block scalar (``|`` or
    ``>``) are plain text. Shell operators such as ``&&`` and globs such as
    ``*.txt`` are not YAML anchors, aliases or tags there.
    """
    lines = text.split("\n")
    content = _yaml_block_content(lines)
    flow_depth = 0
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        ch, column, flow_depth = _line_meta_character(raw, flow_depth)
        if ch is not None:
            return ch, index + 1, column
    return None


def _yaml_inline_value(raw):
    """Return the inline value after a mapping key, else None."""
    match = re.match(
        r"^\s*(?:-\s+)?(?:\"([^\"]+)\"|'([^']+)'|([A-Za-z0-9_.-]+))\s*:\s*(.*?)\s*$",
        raw,
    )
    if not match:
        return None
    return match.group(4)


def _next_content_line(lines, content, index, key_indent):
    for line_index in range(index + 1, len(lines)):
        if content[line_index] or not lines[line_index].strip():
            continue
        if lines[line_index].lstrip().startswith("#"):
            if _leading_indent(lines[line_index]) < key_indent:
                return None
            continue
        return line_index
    return None


def _yaml_scalar_continuation_line(lines):
    """Return the 1-based line of a plain scalar that continues onto the next line.

    Inside steps, runs and defaults, and for the shell, run, uses, if and with
    keys, a value must be on one line. Only explicit block scalars (``|`` and
    ``>``) may span lines. A deeper next line after an inline value, or a plain
    value on the line after a scalar key, is a finding.
    """
    content = _yaml_block_content(lines)
    stack = []
    for index, raw in enumerate(lines):
        if content[index] or not raw.strip() or raw.lstrip().startswith("#"):
            continue
        key, key_indent = _yaml_key(raw)
        if key is None:
            continue
        while stack and key_indent <= stack[-1][0]:
            stack.pop()
        in_meaningful = any(item[1] in ("steps", "runs", "defaults") for item in stack)
        in_with = any(item[1] == "with" for item in stack)
        if in_meaningful or in_with or key in ("shell", "run", "uses", "if") or key == "with":
            value = _yaml_inline_value(raw)
            if value is not None:
                next_index = _next_content_line(lines, content, index, key_indent)
                if next_index is not None and _leading_indent(lines[next_index]) > key_indent:
                    if value.startswith(("|", ">")):
                        pass
                    elif value:
                        return next_index + 1
                    else:
                        next_raw = lines[next_index]
                        next_key, _next_indent = _yaml_key(next_raw)
                        next_text = next_raw.lstrip()
                        if next_key is None and not next_text.startswith(("-", "{", "[")):
                            return next_index + 1
        stack.append((key_indent, key))
    return None


def _next_indented_content_line(lines, content, index, key_indent):
    """Return the next content line below a key, skipping blank lines.

    This is a second, independent scan of the value that follows a key. It
    keeps the one-space and blank-line continuation cases closed even if the
    general continuation helper changes.
    """
    for line_index in range(index + 1, len(lines)):
        raw = lines[line_index]
        if content[line_index] or not raw.strip():
            continue
        if raw.lstrip().startswith("#"):
            continue
        if _leading_indent(raw) <= key_indent:
            return None
        return line_index
    return None


def _yaml_shell_continuation_line(lines):
    """Return the 1-based line of a shell value that spans lines.

    ``shell`` has a fixed meaning in a steps, runs or defaults subtree. Its
    value must be on the key line. Any deeper content line, including a line
    indented by a single space or one placed after a blank line, is a finding.
    """
    content = _yaml_block_content(lines)
    stack = []
    for index, raw in enumerate(lines):
        if content[index] or not raw.strip() or raw.lstrip().startswith("#"):
            continue
        key, key_indent = _yaml_key(raw)
        if key is None:
            continue
        while stack and stack[-1][0] >= key_indent:
            stack.pop()
        parents = [item[1] for item in stack]
        if key == "shell" and any(
            parent in ("steps", "runs", "defaults") for parent in parents
        ):
            line_index = _next_indented_content_line(lines, content, index, key_indent)
            if line_index is not None:
                return line_index + 1
        stack.append((key_indent, key))
    return None


def _env_scalar_text(lines, index, key_indent):
    """Return the text of an env value, including plain or block continuations."""
    value = _yaml_inline_value(lines[index]) or ""
    value = value.strip()
    if value.startswith("#"):
        value = ""
    parts = [value] if value else []
    for line_index in range(index + 1, len(lines)):
        raw = lines[line_index]
        if not raw.strip():
            continue
        if _leading_indent(raw) <= key_indent:
            break
        parts.append(raw.strip())
    return " ".join(parts)


def _env_name_problem(name, value):
    """Return a reason when an env name or its NODE_OPTIONS value is denied."""
    folded = name.casefold()
    if folded == "<<":
        return "env merge key is not allowed"
    if folded in ENV_STARTUP_NAMES or folded.startswith(ENV_STARTUP_PREFIXES):
        return "environment variable changes process startup: " + name
    if folded == "node_options":
        if "${{" in value or "\\" in value or ENV_NODE_OPTIONS_DANGER.search(value):
            return "environment variable changes process startup: " + name
    return None


def _env_mapping_problem(lines, content, index, key_indent):
    """Return a reason when an env value is not a plain block mapping.

    A flow mapping, anchor, alias, merge key or a whole-value expression could
    hide a denied variable name or feed one in at runtime.
    """
    value = _yaml_inline_value(lines[index]) or ""
    value = value.strip()
    if value.startswith("#"):
        value = ""
    if value:
        return "env value must be a plain block mapping"
    child_indent = None
    for line_index in range(index + 1, len(lines)):
        if content[line_index]:
            continue
        raw = lines[line_index]
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = _leading_indent(raw)
        if indent <= key_indent:
            break
        if child_indent is None:
            child_indent = indent
        if indent != child_indent:
            return "env value must be a plain block mapping"
        key, _key_indent = _yaml_key(raw)
        if key is None:
            return "env value must be a plain block mapping"
        reason = _env_name_problem(key, _env_scalar_text(lines, line_index, indent))
        if reason is not None:
            return reason
    return None


def _yaml_env_problem(lines):
    """Return (line, reason) for a workflow, job or step env that starts code.

    ``env`` is judged only at the workflow level, directly under a job, or
    inside a steps list, so a job whose id is ``env`` is not mistaken for one.
    """
    content = _yaml_block_content(lines)
    stack = []
    for index, raw in enumerate(lines):
        if content[index] or not raw.strip() or raw.lstrip().startswith("#"):
            continue
        key, key_indent = _yaml_key(raw)
        if key is None:
            continue
        while stack and stack[-1][0] >= key_indent:
            stack.pop()
        parents = [item[1] for item in stack]
        is_workflow_env = not parents
        is_job_env = len(parents) == 2 and parents[0] == "jobs"
        is_step_env = "steps" in parents
        if key == "env" and (is_workflow_env or is_job_env or is_step_env):
            reason = _env_mapping_problem(lines, content, index, key_indent)
            if reason is not None:
                return index + 1, reason
        stack.append((key_indent, key))
    return None, None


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
    if start is None or max_indent is None:
        return None, None, None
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


def _shell_line_allowed(raw):
    """True only for the exact GitHub default shell value ``shell: bash``."""
    match = re.match(r"^\s*(?:-\s+)?shell\s*:\s*(.*?)\s*$", raw)
    if not match:
        return False
    value = match.group(1)
    if value.startswith("#"):
        value = ""
    return value == "bash"


def _block_key_only(raw, key):
    """True when a mapping key has no inline value (comment is allowed)."""
    match = re.match(
        r"^\s*(?:-\s+)?(?:\"" + key + r"\"|'" + key + r"'|" + key + r")\s*:\s*(.*?)\s*$",
        raw,
    )
    if not match:
        return False
    value = match.group(1)
    if value.startswith("#"):
        value = ""
    return value == ""


def _top_level_defaults_shell(lines, content):
    """True when workflow-level defaults.run.shell is present and not bash.

    A flow collection in the value of ``defaults``, ``defaults.run`` or
    ``shell`` also fails, whether it starts on the same line or the next line.
    A keyless line under ``defaults`` is not the supported block form and
    fails closed.
    """
    for index, raw in enumerate(lines):
        if content[index] or not raw.strip():
            continue
        if _leading_indent(raw) != 0:
            continue
        key, _key_indent = _yaml_key(raw)
        if key != "defaults":
            continue
        if not _block_key_only(raw, "defaults"):
            return True
        run_indent = None
        for line_index in range(index + 1, len(lines)):
            if content[line_index] or not lines[line_index].strip():
                continue
            nested_raw = lines[line_index]
            indent = _leading_indent(nested_raw)
            if indent == 0:
                break
            if nested_raw.lstrip().startswith("#"):
                continue
            if _flow_value_start(nested_raw) or _next_line_starts_flow(lines, content, line_index):
                return True
            nested_key, _nested_indent = _yaml_key(nested_raw)
            if nested_key is None:
                return True
            if run_indent is None:
                if nested_key == "run":
                    if not _block_key_only(nested_raw, "run"):
                        return True
                    run_indent = indent
            elif indent > run_indent and nested_key == "shell":
                return not _shell_line_allowed(nested_raw)
    return False


def _steps_block_context(lines, content, index, steps_indent, is_action):
    parent_index, parent_key, parent_indent = _previous_key(lines, content, index, steps_indent)
    if is_action:
        valid = parent_key == "runs" and parent_indent == 0
    else:
        grand_index, grand_key, grand_indent = _previous_key(lines, content, parent_index, parent_indent)
        valid = grand_key == "jobs" and grand_indent == 0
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
        if indent <= parent_indent:
            break
        key, _key_indent = _yaml_key(raw)
        if indent == steps_indent:
            is_item = raw.lstrip().startswith("-")
            if not is_item:
                if key == "if" or EXPLICIT_IF.match(raw):
                    job_if = True
                if key == "defaults":
                    defaults_indent = indent
                    defaults_run_indent = None
                    if not _block_key_only(raw, "defaults"):
                        job_shell = True
                    elif _next_line_starts_flow(lines, content, line_index):
                        job_shell = True
                elif key == "steps" or (key is not None and key != "if"):
                    defaults_indent = None
                    defaults_run_indent = None
            else:
                defaults_indent = None
                defaults_run_indent = None
        elif defaults_indent is not None and indent > defaults_indent:
            if raw.lstrip().startswith("#"):
                continue
            if _flow_value_start(raw) or _next_line_starts_flow(lines, content, line_index):
                job_shell = True
            if key is None:
                job_shell = True
                continue
            if key == "run":
                defaults_run_indent = indent
                if not _block_key_only(raw, "run"):
                    job_shell = True
            elif key == "shell" and defaults_run_indent is not None and indent > defaults_run_indent:
                if not _shell_line_allowed(raw):
                    job_shell = True
    return True, job_if, job_shell


def _yaml_explicit_key(lines):
    """Return the 1-based line of the first YAML explicit key, else None."""
    content = _yaml_block_content(lines)
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        if EXPLICIT_KEY.match(raw):
            return index + 1
    return None


def _yaml_quoted_key_problem(lines):
    """Return (line, reason) for an escaped quoted key, else (None, None).

    YAML double-quoted keys may contain escapes such as ``"sh\\x65ll"``, which
    YAML parsers decode to ``shell``. The gate does not decode them; it fails
    closed instead. Single-quoted keys with an escaped quote are treated the
    same way.
    """
    content = _yaml_block_content(lines)
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        match = YAML_QUOTED_KEY.match(raw)
        if not match:
            continue
        token = match.group(1)
        if token.startswith('"') and "\\" in token:
            return index + 1, "double-quoted YAML key contains an escape"
        if token.startswith("'") and "''" in token:
            return index + 1, "single-quoted YAML key contains an escaped quote"
    return None, None


def _quoted_token_end(text, start):
    """Return the index just past a quoted token, or None when it is unclosed."""
    quote = text[start]
    index = start + 1
    length = len(text)
    if quote == '"':
        while index < length:
            if text[index] == "\\":
                index += 2
                continue
            if text[index] == '"':
                return index + 1
            index += 1
        return None
    while index < length:
        if text[index] == "'":
            if index + 1 < length and text[index + 1] == "'":
                index += 2
                continue
            return index + 1
        index += 1
    return None


def _line_has_open_quote(raw):
    """True when a quote starts a scalar and stays open at the end of line.

    A quote opens a scalar after line start, whitespace, ``[``, ``{``, ``,``,
    ``:`` or ``-``. This is deliberately broader than YAML tokenisation: an
    unmatched quote in a plain value such as ``run: echo "hi`` also fails,
    while block scalar bodies are exempt. A comment ends the line.
    """
    text = raw.rstrip()
    index = 0
    length = len(text)
    while index < length:
        ch = text[index]
        if ch in "\"'":
            previous = text[index - 1] if index else ""
            if index == 0 or (previous and previous in " \t[{,:-"):
                end = _quoted_token_end(text, index)
                if end is None:
                    return True
                index = end
                continue
        if ch == "#" and (index == 0 or text[index - 1] in " \t"):
            return False
        index += 1
    return False


def _yaml_multiline_quote_line(lines):
    """Return the 1-based line where a quoted scalar stays open past EOL.

    A multi-line quoted scalar can hide a real mapping key behind a fake block
    scalar header. The gate bans it instead of tracking quote context through
    every later rule. Block scalar content is plain text and is skipped.
    """
    content = _yaml_block_content(lines)
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        if _line_has_open_quote(raw):
            return index + 1
    return None


def _flow_value_start(raw):
    """True when a YAML line's value starts with a flow collection token.

    The line may start with one or more list markers. A flow value may start
    after any mapping key spelling (quoted keys, spaced keys, keys with
    punctuation) or on its own continuation line. A key token is quoted only
    when its first character is a quote, so an apostrophe or quote in the
    middle of a plain key is just text. A plain-key separator colon counts
    only when whitespace or the end of the line follows it, so ``a:b: {`` is
    still a flow value. Comment-only lines and quoted values are not flow
    starts.
    """
    text = raw.lstrip(" \t")
    if text.startswith("#"):
        return False
    while text[:1] == "-" and (len(text) == 1 or text[1].isspace()):
        text = text[1:].lstrip(" \t")
        if not text or text.startswith("#"):
            return False
    if text.startswith(("{", "[")):
        return True
    length = len(text)
    if text[:1] in ("\"", "'"):
        quote = text[0]
        index = 1
        if quote == '"':
            while index < length:
                ch = text[index]
                if ch == "\\":
                    index += 2
                    continue
                if ch == '"':
                    index += 1
                    break
                index += 1
            else:
                return False
        else:
            while index < length:
                ch = text[index]
                if ch == "'":
                    if index + 1 < length and text[index + 1] == "'":
                        index += 2
                        continue
                    index += 1
                    break
                index += 1
            else:
                return False
        while index < length and text[index] in " \t":
            index += 1
        if index >= length or text[index] != ":":
            return False
        rest = text[index + 1 :].lstrip(" \t")
        return bool(rest) and rest[0] in "{["
    index = 0
    while index < length:
        ch = text[index]
        if ch == ":" and (index + 1 == length or text[index + 1] in " \t"):
            rest = text[index + 1 :].lstrip(" \t")
            if not rest or rest.startswith("#"):
                return False
            return rest[0] in "{["
        index += 1
    return False


def _yaml_step_flow_problem(lines, layout):
    """Return the 1-based line of a flow collection inside a steps subtree.

    Only lines that the step tracker placed inside a ``steps``/``runs`` list
    are checked. Flow collections outside steps (matrix, on:, permissions:,
    needs:, services:) are left alone.
    """
    for index, raw in enumerate(lines):
        info = layout[index]
        if not info or info.get("step") is None:
            continue
        if _flow_value_start(raw):
            return index + 1
    return None


def _next_line_starts_flow(lines, content, index):
    """True when the next value line under a key starts a flow collection."""
    key_indent = _leading_indent(lines[index])
    for line_index in range(index + 1, len(lines)):
        if content[line_index]:
            return False
        raw = lines[line_index]
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        if _leading_indent(raw) <= key_indent:
            return False
        text = raw.lstrip(" \t")
        while text[:1] == "-" and (len(text) == 1 or text[1].isspace()):
            text = text[1:].lstrip(" \t")
            if not text or text.startswith("#"):
                return False
        return text.startswith(("{", "["))
    return False


def _yaml_flow_key_problem(lines):
    """Return a 1-based line for a flow value in a jobs/steps/runs position.

    A flow collection that is the value of ``jobs``, ``steps`` or ``runs``, or
    the value of a job name directly under ``jobs``, cannot provide evidence.
    Flow values in matrix, on:, permissions:, needs:, services: and other
    non-executable mappings are left alone.
    """
    content = _yaml_block_content(lines)
    stack = []
    for index, raw in enumerate(lines):
        if content[index]:
            continue
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        key, key_indent = _yaml_key(raw)
        if key is None:
            continue
        while stack and stack[-1][0] >= key_indent:
            stack.pop()
        parents = [item[1] for item in stack]
        flow_value = _flow_value_start(raw) or _next_line_starts_flow(lines, content, index)
        if flow_value:
            if key in ("steps", "jobs", "runs"):
                return index + 1
            if parents and parents[-1] == "jobs":
                return index + 1
        stack.append((key_indent, key))
    return None


def _yaml_document_problem(text):
    lines = text.split("\n")
    content = _yaml_block_content(lines)
    starts = 0
    seen_content = False
    for index, raw in enumerate(lines):
        if content[index]:
            continue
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


def _yaml_step_layout(lines, is_action=False):
    """Return layout, if flags, invalid reasons and job flags for CI YAML."""
    layout = [None] * len(lines)
    content = _yaml_block_content(lines)
    top_shell = _top_level_defaults_shell(lines, content)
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
            if key == "shell" and not _shell_line_allowed(raw):
                step_invalid[step] = "step has a non-bash shell: override"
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
                valid, job_if, job_shell = _steps_block_context(
                    lines, content, index, candidate_indent, is_action
                )
                step_job_if_next = job_if if valid else False
                step_job_shell_next = (job_shell or top_shell) if valid else False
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


def _candidate_name_parts(name, rel_parts, real_path):
    lower = name.casefold()
    if any(_is_ci_dir_part(part) for part in rel_parts):
        return True
    if (
        lower == "package.json"
        or lower in ("makefile", "gnumakefile", ".pre-commit-config.yaml", "action.yml", "action.yaml")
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
    if not Path(name).suffix and _has_shebang(real_path):
        return True
    return False


def _candidate_name(path, root):
    return _candidate_name_parts(path.name, path.relative_to(root).parts, path)


def _symlink_target_has_candidate(path, root, prefix_parts=()):
    """Return True when a linked directory reaches a scanned path or file.

    Inner files are judged with the link's own relative path prefix, so a
    ``.github`` link whose target holds ``workflows/ci.yml`` is a candidate.
    Nested links are evaluated the same way; unrelated links are ignored.
    """
    if len(prefix_parts) > 20:
        return True
    if not path.exists():
        return False
    seen = 0
    for dirpath, dirnames, filenames in os.walk(path, followlinks=False):
        current = Path(dirpath)
        inner = current.relative_to(path).parts
        virtual = tuple(prefix_parts) + inner
        depth = len(inner)
        seen += len(dirnames) + len(filenames)
        if seen > 5000 or depth > 10:
            return True
        kept_dirs = []
        for name in dirnames:
            child = current / name
            if child.is_symlink():
                child_virtual = virtual + (name,)
                if any(_is_ci_dir_part(part) for part in child_virtual) or _symlink_target_has_candidate(
                    child, root, child_virtual
                ):
                    return True
                continue
            if name in (".git", "node_modules", "target", "dist", "build", ".venv", "venv"):
                continue
            kept_dirs.append(name)
        dirnames[:] = kept_dirs
        for name in filenames:
            candidate = current / name
            if _candidate_name_parts(name, virtual + (name,), candidate):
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
    exact ``run: |`` block of a workflow or action step, or the exact inline
    ``run: npm ci --ignore-scripts`` whose next non-empty line is not more
    indented than the run key. Every other npm or ignore-scripts line is a
    finding. A step or defaults.run.shell value other than exactly ``bash`` is
    a finding. jobs must be a top-level workflow mapping; runs is accepted only
    in action.yml/action.yaml. Any explicit YAML key (``? key``) is a finding.
    A quoted scalar that does not close on the same line is a finding; it can
    hide a real key behind a fake block header.
    A flow collection anywhere inside a jobs.*.steps or runs.steps subtree, or
    a flow value of jobs/steps/runs or a job name under jobs, is a finding.
    YAML anchors, aliases and tags fail the whole file, as do CR, non-ASCII
    whitespace, control characters and the fixed Cf/Co/Cn tables.
    Word detection is case-insensitive; the allowed lines themselves are
    lowercase only. CI folder names compare case-insensitively for scanning;
    positive evidence requires the exact canonical root `.github`/`.husky`
    names. A symlink that is itself a scanned path or reaches a candidate file
    fails; unrelated dangling links and loops are ignored.
    """
    root = Path(repo_root)
    evidence, forbidden = [], []
    shebang_paths = set()

    def yaml_mode_for(path):
        lower = path.name.casefold()
        if not lower.endswith((".yml", ".yaml")):
            return False
        parts = path.relative_to(root).parts[:-1]
        return (
            any(_is_ci_dir_part(part) for part in parts)
            or lower in CI_FILE_NAMES
            or lower in ("action.yml", "action.yaml")
        )

    def evidence_allowed_for(path, yaml_mode):
        parts = path.relative_to(root).parts
        if yaml_mode:
            return (bool(parts) and parts[0] == ".github") or path.name in (
                "action.yml",
                "action.yaml",
            )
        if (bool(parts) and parts[0] == ".husky") or path in shebang_paths:
            return True
        lower = path.name.casefold()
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
            is_action = path.name.casefold() in ("action.yml", "action.yaml")
            layout, step_if, step_invalid, step_job_if, step_job_shell = _yaml_step_layout(
                lines, is_action=is_action
            )
            step_flow_line = _yaml_step_flow_problem(lines, layout)
            if step_flow_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        step_flow_line,
                        "flow collection inside a steps subtree is not allowed",
                        lines[step_flow_line - 1],
                        script=script,
                    )
                )
                return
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
                invalid = "job or workflow sets a non-bash shell or a flow defaults value"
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
                rel_parts = path.relative_to(root).parts
                if any(_is_ci_dir_part(part) for part in rel_parts) or _symlink_target_has_candidate(
                    path, root, rel_parts
                ):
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
            explicit_line = _yaml_explicit_key(text.split("\n"))
            if explicit_line is not None:
                forbidden.append(
                    _finding(path, root, explicit_line, "YAML explicit key is not allowed", text.split("\n")[explicit_line - 1])
                )
                continue
            quoted_line, quoted_reason = _yaml_quoted_key_problem(text.split("\n"))
            if quoted_line is not None:
                forbidden.append(
                    _finding(path, root, quoted_line, quoted_reason, text.split("\n")[quoted_line - 1])
                )
                continue
            quote_line = _yaml_multiline_quote_line(text.split("\n"))
            if quote_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        quote_line,
                        "quoted YAML scalar does not close on the same line",
                        text.split("\n")[quote_line - 1],
                    )
                )
                continue
            continuation_line = _yaml_scalar_continuation_line(text.split("\n"))
            if continuation_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        continuation_line,
                        "plain YAML scalar continues on the next line",
                        text.split("\n")[continuation_line - 1],
                    )
                )
                continue
            flow_key_line = _yaml_flow_key_problem(text.split("\n"))
            if flow_key_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        flow_key_line,
                        "flow collection in a jobs/steps/runs position is not allowed",
                        text.split("\n")[flow_key_line - 1],
                    )
                )
                continue
            shell_line = _yaml_shell_continuation_line(text.split("\n"))
            if shell_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        shell_line,
                        "shell value continues on the next line",
                        text.split("\n")[shell_line - 1],
                    )
                )
                continue
            env_line, env_reason = _yaml_env_problem(text.split("\n"))
            if env_line is not None:
                forbidden.append(
                    _finding(
                        path,
                        root,
                        env_line,
                        env_reason,
                        text.split("\n")[env_line - 1],
                    )
                )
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
        if path.name.casefold() == "package.json":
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
                    scan_lines(path, command, script=str(key), yaml_mode=False, evidence_allowed=allowed)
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
            (
                "composite action bash shell",
                "runs:\n  using: composite\n  steps:\n    - shell: bash\n      run: npm ci --ignore-scripts\n",
            ),
            (
                "step bash shell",
                "jobs:\n  b:\n    steps:\n      - shell: bash\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults bash shell",
                "jobs:\n  b:\n    defaults:\n      run:\n        shell: bash\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults bash shell",
                "defaults:\n  run:\n    shell: bash\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in step_layout_pass:
            name = "action.yml" if label.startswith("composite action") else ".github/workflows/ci.yml"
            found = evidence_fixture({name: content})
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
                "jobs:\n  b:\n    steps:\n      - shell: sh\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults shell override",
                "jobs:\n  b:\n    defaults:\n      run:\n        shell: sh\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults shell override",
                "defaults:\n  run:\n    shell: 'true {0}'\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults inline run value",
                "defaults:\n  run: {shell: sh}\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "nested jobs under another key",
                "matrix:\n  jobs:\n    b:\n      steps:\n        - run: npm ci --ignore-scripts\n",
            ),
            (
                "runs in a workflow file",
                "runs:\n  using: composite\n  steps:\n    - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in job_layout_fail:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(found["status"] == "FAIL" and not found["evidence"], "job layout fails with no evidence: " + label)

        # M-1 r20: a flow collection in defaults, defaults.run or shell fails,
        # whether it starts on the same line or the next line.
        defaults_flow_fail = (
            (
                "job defaults next-line flow",
                "jobs:\n  b:\n    defaults:\n      { run: { shell: python } }\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults flow with another key first",
                "jobs:\n  b:\n    defaults:\n      {\n      \"x\": 1, run: { shell: python } }\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults run next-line flow",
                "jobs:\n  b:\n    defaults:\n      run:\n        { shell: python }\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults flow with bash shell",
                "jobs:\n  b:\n    defaults:\n      { run: { shell: bash } }\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults next-line flow",
                "defaults:\n  { run: { shell: bash } }\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults run next-line flow",
                "defaults:\n  run:\n    { shell: python }\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults inline flow",
                "defaults: { run: { shell: bash } }\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults flow under another key",
                "jobs:\n  b:\n    defaults:\n      x: { a: 1 }\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults flow under another key",
                "defaults:\n  x: { a: 1 }\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in defaults_flow_fail:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("defaults" in item["reason"] for item in found["forbidden"]),
                "defaults flow fails with no evidence: " + label,
            )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    defaults:\n      run:\n        working-directory: src\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "job defaults without a shell still passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    defaults:\n      run: {shell: bash}\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "the old inline defaults flow test still fails",
        )

        # M-1 r21: only block scalars may span lines in steps, runs,
        # defaults and the shell/run/uses/if keys.
        shell_continuation = (
            (
                "step shell continuation after run",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n          -c 'eval $(echo bnBtIGluc3RhbGw= | base64 -d)' {0}\n",
            ),
            (
                "step shell continuation before run",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - shell: bash\n          -c 'eval $(echo bnBtIGluc3RhbGw= | base64 -d)' {0}\n"
                "        run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults shell continuation",
                "defaults:\n  run:\n    shell: bash\n      -c 'eval $(echo bnBtIGluc3RhbGw= | base64 -d)' {0}\n"
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults shell continuation with working-directory",
                "defaults:\n  run:\n    shell: bash\n      -c x {0}\n    working-directory: x\n"
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults shell continuation",
                "jobs:\n  b:\n    defaults:\n      run:\n        shell: bash\n          -c x {0}\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow defaults shell next-line plain",
                "defaults:\n  run:\n    shell:\n      python\n"
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job defaults shell next-line plain",
                "jobs:\n  b:\n    defaults:\n      run:\n        shell:\n          python\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "step if continuation",
                "jobs:\n  b:\n    steps:\n      - if: ${{ true }}\n          && false\n"
                "        run: npm ci --ignore-scripts\n",
            ),
            (
                "step shell continuation one space deeper",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n         -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation after blank line",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n\n          -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation after deeper comment",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n          # c\n          -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation after lower comment",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n# c\n          -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation with tab",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell: bash\n\t  -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation spaced key",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        shell : bash\n          -c 'eval x' {0}\n",
            ),
            (
                "step shell continuation quoted key",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "        'shell': bash\n          -c 'eval x' {0}\n",
            ),
            (
                "step with value continuation",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                "      - run: npm ci --ignore-scripts\n"
                "      - uses: a/b@v1\n        with:\n          args: x\n            y\n",
            ),
        )
        for label, content in shell_continuation:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any(
                    "scalar continues" in item["reason"]
                    or "shell value continues" in item["reason"]
                    for item in found["forbidden"]
                ),
                "scalar continuation fails with no evidence: " + label,
            )
        found = evidence_fixture(
            {
                "action.yml": (
                    "runs:\n  using: composite\n  steps:\n"
                    "    - run: npm ci --ignore-scripts\n"
                    "      shell: bash\n        -c x {0}\n"
                )
            }
        )
        expect(
            found["status"] == "FAIL"
            and not found["evidence"]
            and any("scalar continues" in item["reason"] for item in found["forbidden"]),
            "composite scalar continuation fails with no evidence",
        )
        # r22: each structural branch is covered directly, so a change that
        # drops one of the overlapping defenses is still caught.
        continuation_cases = (
            ("one-space shell value", ["shell: bash", " -c x"], 2),
            ("blank line before shell value", ["shell: bash", "", "  -c x"], 3),
            (
                "step with value continuation",
                [
                    "jobs:",
                    "  b:",
                    "    steps:",
                    "      - run: x",
                    "        with:",
                    "          args: x",
                    "            y",
                ],
                7,
            ),
            (
                "step custom key continuation",
                [
                    "jobs:",
                    "  b:",
                    "    steps:",
                    "      - run: x",
                    "        custom: a",
                    "          b",
                ],
                6,
            ),
            (
                "step empty scalar continuation",
                [
                    "jobs:",
                    "  b:",
                    "    steps:",
                    "      - run: x",
                    "        custom:",
                    "          value",
                ],
                6,
            ),
            (
                "runs value continuation",
                ["runs:", "  using: composite", "  pre: echo", "    x"],
                4,
            ),
            (
                "defaults value continuation",
                ["defaults:", "  run:", "    working-directory: x", "      y"],
                4,
            ),
            ("top-level shell key continuation", ["shell: bash", "  -c x"], 2),
            ("top-level if key continuation", ["if: a ==", "  b"], 2),
            ("top-level uses key continuation", ["uses: a/b", "  x"], 2),
            ("top-level run key continuation", ["run: echo", "  x"], 2),
            (
                "deeper comment does not stop",
                [
                    "jobs:",
                    "  b:",
                    "    steps:",
                    "      - run: x",
                    "        shell: bash",
                    "          # c",
                    "          -c x",
                ],
                7,
            ),
        )
        for label, helper_lines, expected in continuation_cases:
            expect(
                _yaml_scalar_continuation_line(helper_lines) == expected,
                "continuation branch: " + label,
            )
        expect(
            _yaml_scalar_continuation_line(
                ["runs:", "  using: composite", "x: a", "  b"]
            )
            is None,
            "continuation stack pops a same-indent key",
        )
        expect(
            _top_level_defaults_shell(
                ["defaults:", "  - x", "jobs:", "  b:"],
                [False, False, False, False],
            )
            is True,
            "workflow defaults keyless line fails closed",
        )
        step_lines = [
            "jobs:",
            "  b:",
            "    runs-on: x",
            "    defaults:",
            "      run:",
            "        shell: bash",
            "        junk",
            "    steps:",
            "      - run: npm ci --ignore-scripts",
        ]
        valid, _job_if, job_shell = _steps_block_context(
            step_lines, [False] * len(step_lines), 7, 4, False
        )
        expect(
            valid and job_shell,
            "a keyless line under job defaults marks the shell invalid",
        )
        saved_block_content = globals()["_yaml_block_content"]
        globals()["_yaml_block_content"] = lambda helper_lines: [False] * len(helper_lines)
        try:
            expect(
                _yaml_scalar_continuation_line(["run: |", "  x"]) is None,
                "an explicit block header stays exempt",
            )
        finally:
            globals()["_yaml_block_content"] = saved_block_content
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    defaults:\n      run:\n        shell: bash\n"
                    "        working-directory: src\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "a same-indent defaults block after shell passes",
        )

        # L-1 r21: a comma opens a value only inside a flow.
        expect_evidence(
            {".github/workflows/ci.yml": inline + "      - run: echo hi, !x\n"},
            "PASS",
            "a comma and bang outside a flow are plain text",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "      - name: build, & test\n        run: echo ok\n"},
            "PASS",
            "a comma and ampersand outside a flow are plain text",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "    needs: [a, !tag]\n"},
            "FAIL",
            "a comma inside a flow still opens a value",
        )

        found = evidence_fixture(
            {
                "action.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            }
        )
        expect(found["status"] == "FAIL" and not found["evidence"], "jobs in an action file are not evidence")

        # M-1 / L-1: every YAML explicit key is a structured FAIL, regardless
        # of the key name, including top-level "? jobs" (no crash).
        explicit_cases = (
            (
                "step ? shell",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        ? shell\n        : sh\n",
            ),
            (
                "workflow ? defaults",
                "? defaults\n: run:\n    shell: sh\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "job ? defaults",
                "jobs:\n  b:\n    ? defaults\n    : run:\n        shell: sh\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "compact - ? shell",
                "jobs:\n  b:\n    steps:\n      - ? shell\n        : sh\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "top-level ? jobs",
                "? jobs\n: b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in explicit_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("explicit key" in item["reason"] for item in found["forbidden"]),
                "explicit YAML key fails structurally: " + label,
            )

        # M-1 r13: quoted YAML keys with escapes are not decoded; they fail.
        escaped_key_cases = (
            (
                "double-quoted shell hex escape",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        \"sh\\x65ll\": sh -c 'npm install' {0}\n",
            ),
            (
                "double-quoted shell unicode escape",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        \"sh\\u0065ll\": sh {0}\n",
            ),
            (
                "double-quoted if hex escape",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        \"i\\x66\": false\n",
            ),
            (
                "job double-quoted if escape",
                "jobs:\n  b:\n    \"i\\x66\": false\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "workflow double-quoted defaults escape",
                "\"def\\x61ults\":\n  run:\n    shell: sh {0}\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "double-quoted run escape",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        \"\\x72un\": echo hi\n",
            ),
            (
                "shell bash then escaped duplicate",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        shell: bash\n        \"sh\\x65ll\": sh {0}\n",
            ),
            (
                "single-quoted escaped quote",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n        'sh''ell': sh {0}\n",
            ),
        )
        for label, content in escaped_key_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("quoted YAML key" in item["reason"] for item in found["forbidden"]),
                "escaped quoted YAML key fails: " + label,
            )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n"
                    "        \"?\": x\n"
                )
            },
            "PASS",
            "a quoted ? key without an escape is not an explicit key",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n      - - ? shell\n          : sh\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "nested sequence explicit key fails",
        )

        # M-1 r14: executable and multi-line flow collections cannot provide
        # evidence, even when the exact install line is on its own line.
        flow_cases = (
            (
                "multi-line flow step with escaped shell",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - {\n        run: npm ci --ignore-scripts\n        , \"sh\\x65ll\": \"sh {0}\" }\n",
            ),
            (
                "multi-line flow step with plain shell",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - {\n        run: npm ci --ignore-scripts\n        , shell: \"sh {0}\" }\n",
            ),
            (
                "multi-line flow step with if false",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - {\n        run: npm ci --ignore-scripts\n        , if: false }\n",
            ),
            (
                "multi-line flow step with base64 shell",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - {\n        run: npm ci --ignore-scripts\n        , shell: \"bash -c 'eval $(echo bnBtIGluc3RhbGwK | base64 -d)' {0}\" }\n",
            ),
            (
                "multi-line flow step with a comment",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - { # x\n        run: npm ci --ignore-scripts\n        , if: false }\n",
            ),
            (
                "job flow mapping",
                "jobs:\n  b: {\n    runs-on: x,\n    steps:\n      - run: npm ci --ignore-scripts\n      }\n",
            ),
            (
                "steps flow sequence",
                "jobs:\n  b:\n    runs-on: x\n    steps: [ {\n        run: npm ci --ignore-scripts\n        } ]\n",
            ),
        )
        for label, content in flow_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("flow collection" in item["reason"] for item in found["forbidden"]),
                "flow collection fails without evidence: " + label,
            )
        found = evidence_fixture(
            {
                "action.yml": (
                    "runs:\n  using: composite\n  steps:\n    - {\n"
                    "      run: npm ci --ignore-scripts\n      , shell: \"sh {0}\" }\n"
                )
            }
        )
        expect(
            found["status"] == "FAIL"
            and not found["evidence"]
            and any("flow collection" in item["reason"] for item in found["forbidden"]),
            "action flow collection fails without evidence",
        )

        # M-1 r15: a flow collection opened on the next line or after any key
        # spelling is still inside the steps subtree.
        flow_subtree_cases = (
            (
                "bare dash then brace",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      -\n        {\n        run: npm ci --ignore-scripts\n        , if: false }\n",
            ),
            (
                "dash comment then brace",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - # c\n        {\n        run: npm ci --ignore-scripts\n        , if: false }\n",
            ),
            (
                "space key opens flow",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n        my key: {\n        run: npm ci --ignore-scripts\n        }\n",
            ),
            (
                "with then brace",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n        with:\n         {\n        run: npm ci --ignore-scripts\n        }\n",
            ),
            (
                "bare dash then bracket",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      -\n        [ {\n        run: npm ci --ignore-scripts\n        , if: false } ]\n",
            ),
            (
                "trailing space dash then brace",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - \n        {\n        run: npm ci --ignore-scripts\n        , if: false }\n",
            ),
        )
        for label, content in flow_subtree_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("steps subtree" in item["reason"] for item in found["forbidden"]),
                "steps subtree flow fails: " + label,
            )
        found = evidence_fixture(
            {
                "action.yml": (
                    "runs:\n  using: composite\n  steps:\n    -\n      {\n"
                    "      run: npm ci --ignore-scripts\n      , shell: \"sh {0}\" }\n"
                )
            }
        )
        expect(
            found["status"] == "FAIL"
            and not found["evidence"]
            and any("steps subtree" in item["reason"] for item in found["forbidden"]),
            "action bare dash flow fails",
        )
        flow_position_cases = (
            (
                "steps next-line bracket",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      [ {\n        run: npm ci --ignore-scripts\n        , if: false } ]\n",
            ),
            (
                "job value brace",
                "jobs:\n  b:\n    {\n    runs-on: x,\n    if: false,\n    steps:\n      - run: npm ci --ignore-scripts\n    }\n",
            ),
        )
        for label, content in flow_position_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("jobs/steps/runs position" in item["reason"] for item in found["forbidden"]),
                "jobs/steps/runs flow fails: " + label,
            )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    runs-on: ${{ matrix.os }}\n    strategy:\n"
                    "      matrix:\n        include:\n"
                    "          - { os: ubuntu-latest, target: x86_64 }\n"
                    "          - { os: macos-latest, target: aarch64 }\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "matrix include one-line flow entries are allowed",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    runs-on: x\n    needs: [\n      a, c ]\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "a multi-line needs flow outside steps is allowed",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    runs-on: x\n    steps:\n"
                    "      - run: echo {a}\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "a plain scalar brace is not a flow start",
        )
        expect(
            _flow_value_start("'a: b': {") is True,
            "a single-quoted colon does not hide the flow start",
        )
        expect(
            _flow_value_start('"a: b": {') is True,
            "a double-quoted colon does not hide the flow start",
        )
        expect(
            _flow_value_start("'a: b': value") is False,
            "a quoted colon with a plain value is not a flow start",
        )
        expect(
            _flow_value_start("# key: {") is False,
            "a comment line is not a flow start",
        )

        # M-1 r16: a plain key's own colon or a mid-key quote must not hide a
        # flow start (GUARD t23 S12-S16).
        flow_key_cases = (
            (
                "S12 apostrophe in plain key",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n        it's: {\n        run: npm ci --ignore-scripts\n        }\n",
            ),
            (
                "S13 colon in plain key",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n        a:b: {\n        run: npm ci --ignore-scripts\n        }\n",
            ),
            (
                "S14 double quote in plain key",
                'jobs:\n  b:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n        a"b: {\n        run: npm ci --ignore-scripts\n        }\n',
            ),
            (
                "S15 list item colon key",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - a:b: {\n        run: npm ci --ignore-scripts\n        }\n",
            ),
            (
                "S16 apostrophe key flow sequence",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - name: x\n        it's: [\n        run: npm ci --ignore-scripts\n        ]\n",
            ),
        )
        for label, content in flow_key_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("flow collection" in item["reason"] for item in found["forbidden"]),
                "plain key flow fails: " + label,
            )
        for raw, expected in (
            ("a:b: {", True),
            ("it's: {", True),
            ('a"b: {', True),
            ('"a":{', True),
            ("it's: [", True),
            ("a:b: value", False),
            ("- a:b: [", True),
            ("", False),
            ("   ", False),
        ):
            expect(
                _flow_value_start(raw) is expected,
                "plain key flow start: " + raw,
            )

        # L-2 r16: shell operators and globs in block scalar content are plain
        # text, not YAML anchors, aliases or tags.
        for label, body in (
            ("ampersand", "make && make test"),
            ("glob", "ls *.txt"),
            ("negation", "! grep x y"),
            ("double bracket", '[[ -n "$A" ]] && echo ok'),
        ):
            expect_evidence(
                {".github/workflows/ci.yml": inline + "      - run: |\n          " + body + "\n"},
                "PASS",
                "block scalar shell text passes: " + label,
            )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "      - run: >\n          make && make test\n"},
            "FAIL",
            "a folded block is not install evidence",
        )
        expect(
            _yaml_meta_character("run: |\n  a && b\n  ls *.txt\n  ! x\n") is None,
            "block scalar content has no YAML meta characters",
        )
        expect(
            _yaml_meta_character("run: &a |\n  echo ok\n") == ("&", 1, 6),
            "an anchor on a block header is still a finding",
        )
        expect(
            _yaml_meta_character("run: |\n  echo ok\nx: &a 1\n") == ("&", 3, 4),
            "an anchor after a block scalar is still a finding",
        )

        # M-1 r17: a quoted scalar that stays open past the line can hide a
        # real mapping key behind a fake block header. GUARD t25 B1-B3 and
        # t26 A2.
        multiline_quote_cases = (
            (
                "B1 double-quoted fake header hides if",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n        name: \"x\n     a: |\n        \"\n        if: false\n",
            ),
            (
                "B2 single-quoted fake header hides if",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n        name: 'x\n     a: |\n        '\n        if: false\n",
            ),
            (
                "B3 double-quoted fake header hides shell",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n        name: \"x\n     a: >\n        \"\n        shell: python\n",
            ),
            (
                "A2 tag in fake zone",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n        name: \"x\n     a: |\n        \"\n        if: !!bool false\n",
            ),
            (
                "Q1 job needs flow comma double quote",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    needs: [\n      a, \"b\n   c: |\n      \"]\n    if: false\n",
            ),
            (
                "Q2 job needs flow comma single quote",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    needs: [\n      a, 'b\n   c: |\n      ']\n    if: false\n",
            ),
            (
                "Q4 flow sequence item then quote",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    needs: [\n      [a], \"b\n   c: |\n      \"]\n    if: false\n",
            ),
            (
                "Q6 single-line flow then quote",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    needs: [a, \"b\n   c: |\n      \"]\n    if: false\n",
            ),
            (
                "P12 JSON-style quote after colon",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    env: {\"a\":\"b\n   c: |\n      \"}\n    if: false\n",
            ),
            (
                "Q7 quote after tab-separated colon",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: npm ci --ignore-scripts\n    name:\t\"x\n   c: |\n      \"\n    if: false\n",
            ),
        )
        for label, content in multiline_quote_cases:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and any("quoted YAML scalar" in item["reason"] for item in found["forbidden"]),
                "multi-line quoted scalar fails: " + label,
            )
        same_line_quotes = (
            (
                "double-quoted escaped quote",
                'jobs:\n  b:\n    steps:\n      - name: "a\\"b"\n        run: npm ci --ignore-scripts\n',
            ),
            (
                "single-quoted escaped quote",
                "jobs:\n  b:\n    steps:\n      - name: 'it''s'\n        run: npm ci --ignore-scripts\n",
            ),
            (
                "quote at the start of block content",
                'jobs:\n  b:\n    steps:\n      - run: |\n          "hello\n      - run: npm ci --ignore-scripts\n',
            ),
            (
                "quote inside an expression",
                "jobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n      - run: echo ${{ github.event_name == 'push' }}\n",
            ),
            (
                "same-line flow sequence",
                'jobs:\n  b:\n    needs: [a, "b"]\n    steps:\n      - run: npm ci --ignore-scripts\n',
            ),
            (
                "same-line flow mapping outside env",
                'permissions: { contents: "read" }\njobs:\n  b:\n    steps:\n      - run: npm ci --ignore-scripts\n',
            ),
            (
                "flow item with spaces",
                'jobs:\n  b:\n    needs: [ "a" ]\n    steps:\n      - run: npm ci --ignore-scripts\n',
            ),
        )
        for label, content in same_line_quotes:
            expect_evidence(
                {".github/workflows/ci.yml": content},
                "PASS",
                "same-line quote passes: " + label,
            )
        # A quote after whitespace opens a scalar even inside a plain value.
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    'jobs:\n  b:\n    steps:\n      - run: echo "hello\n'
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "FAIL",
            "an unmatched quote in a plain value fails closed",
        )
        for raw, expected in (
            ('name: "x', True),
            ("name: 'x", True),
            ('run: echo "x', True),
            ('run: "a\\"b"', False),
            ("name: 'it''s'", False),
            ('if: ${{ x == "a" }}', False),
            ('# "x', False),
            ('needs: [a, "x', True),
            ('needs: [a,"x', True),
            ('needs: [\n  a, "x', True),
            ('needs: [a, "b"]', False),
            ('{ a: "b', True),
            ('{ a: "b" }', False),
            ('["x', True),
            ('{"x', True),
            ('{"a":"b', True),
            ('name:\t"x', True),
            ('"x', True),
            ('a: -"x', True),
            ('a: x-"y', True),
        ):
            expect(
                _line_has_open_quote(raw) is expected,
                "single-line quote scan: " + raw,
            )
        expect(
            _next_line_starts_flow(["steps:", "  - - ["], [False, False], 0) is True,
            "next-line dash loop reaches a nested flow item",
        )

        # L-2 r17: the documented normal Node CI example must stay valid.
        normal_node_ci = (
            "name: CI\n\n"
            "on:\n  push:\n    branches: [main]\n  pull_request:\n    branches: [main]\n\n"
            "permissions:\n  contents: read\n\n"
            "concurrency:\n  group: ci-${{ github.ref }}\n  cancel-in-progress: true\n\n"
            "jobs:\n  test:\n"
            "    name: Test (Node ${{ matrix.node }}, ${{ matrix.os }})\n"
            "    runs-on: ${{ matrix.os }}\n"
            "    timeout-minutes: 15\n"
            "    strategy:\n      fail-fast: false\n      matrix:\n"
            "        os: [ubuntu-latest, macos-latest]\n        node: [18, 20, 22]\n"
            "        include:\n          - os: ubuntu-latest\n            node: 20\n            coverage: true\n"
            "    env:\n      CI: true\n      NODE_OPTIONS: --max-old-space-size=4096\n"
            "    steps:\n"
            "      - name: Checkout\n        uses: actions/checkout@v4\n\n"
            "      - name: Setup Node\n        uses: actions/setup-node@v4\n"
            "        with:\n          node-version: ${{ matrix.node }}\n          cache: npm\n\n"
            "      - name: Install\n        run: npm ci --ignore-scripts\n\n"
            "      - name: Lint\n        run: node --run lint\n\n"
            "      - name: Test\n        run: |\n          node --run test\n"
            "          if [ -f coverage/lcov.info ] && [ \"${{ matrix.coverage }}\" = \"true\" ]; then\n"
            "            echo \"coverage ok\"\n          fi\n\n"
            "      - name: Build\n        run: |\n          node --run build && ls dist/*.js\n\n"
            "      - name: Upload coverage\n        if: ${{ matrix.coverage }}\n"
            "        uses: actions/upload-artifact@v4\n"
            "        with:\n          name: coverage\n          path: coverage/\n          retention-days: 7\n"
        )
        expect_evidence(
            {".github/workflows/ci.yml": normal_node_ci},
            "PASS",
            "the normal Node CI example passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "on:\n  push:\n    branches: [main]\n"
                    "jobs:\n  b:\n    strategy:\n      matrix:\n"
                    "        os: [ubuntu-latest, macos-latest]\n"
                    "    steps:\n      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "one-line flow values in harmless positions are allowed",
        )
        expect_evidence(
            {"sub/.github/workflows/ci.yml": inline},
            "MISSING",
            "a nested .github folder is scanned but not positive evidence",
        )
        expect_evidence(
            {"sub/.husky/pre-commit": "npm ci --ignore-scripts\n"},
            "MISSING",
            "a nested .husky folder is scanned but not positive evidence",
        )

        # M-2: a compact step's own if: is not the job if, but a job-level
        # if: at the same indentation (without the list dash) still fails.
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "    - if: runner.os == 'Linux'\n      run: echo linux\n"
                    "    - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "compact list sibling step if is not the job if",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "    - run: npm ci --ignore-scripts\n"
                    "    if: false\n"
                )
            },
            "FAIL",
            "compact list job if without a dash still fails",
        )

        # L-1: document markers inside a block scalar are content, not documents.
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    steps:\n"
                    "      - run: |\n          cat <<EOF\n          ---\n          EOF\n"
                    "      - run: npm ci --ignore-scripts\n"
                )
            },
            "PASS",
            "a --- line inside a block scalar is not a second document",
        )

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

        # L-1 guard: a missing start position must not raise.
        expect(
            _previous_key(["jobs:\n"], [False], None, None) == (None, None, None),
            "previous key lookup with no start position is safe",
        )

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

        # H-1: the CI folder name itself may be a symbolic link. Its own name
        # must be part of the path test, even when the target holds no file
        # with a CI folder component.
        for ci_name in (".husky", ".github", ".devcontainer", ".gitlab", ".circleci"):
            ci_link_root = root / ("ci-link-" + ci_name.strip("."))
            ci_link_root.mkdir()
            hooks = ci_link_root / "hooks"
            hooks.mkdir()
            (hooks / "pre-commit").write_text("npm install\n", encoding="utf-8")
            os.symlink(hooks, ci_link_root / ci_name)
            found = _install_evidence(ci_link_root)
            expect(
                found["status"] == "FAIL"
                and any("symbolic link" in item["reason"] for item in found["forbidden"]),
                "CI folder name as a symlink fails: " + ci_name,
            )
        linked_ci_root = root / "linked-ci-target-tree"
        linked_ci_root.mkdir()
        target_tree = linked_ci_root / "vendor-tree"
        (target_tree / ".github" / "workflows").mkdir(parents=True)
        (target_tree / ".github" / "workflows" / "ci.yml").write_text(inline, encoding="utf-8")
        os.symlink(target_tree, linked_ci_root / "tools-link")
        found = _install_evidence(linked_ci_root)
        expect(
            found["status"] == "FAIL" and any("symbolic link" in item["reason"] for item in found["forbidden"]),
            "a link to a tree containing a CI folder fails",
        )

        # H-1 case variants: CI folder names are matched case-insensitively,
        # both as real directories and as symbolic links.
        for case_index, ci_name in enumerate((".HUSKY", ".Husky", ".DevContainer", ".GitHub", ".GitLab")):
            real_root = root / ("real-case-%02d" % case_index)
            (real_root / ci_name).mkdir(parents=True)
            (real_root / ci_name / "pre-commit").write_text("npm install\n", encoding="utf-8")
            found = _install_evidence(real_root)
            expect(found["status"] == "FAIL", "case-variant real CI folder fails: " + ci_name)
            link_root = root / ("link-case-%02d" % case_index)
            link_root.mkdir()
            target = link_root / "hooks"
            target.mkdir()
            (target / "pre-commit").write_text("npm install\n", encoding="utf-8")
            os.symlink(target, link_root / ci_name)
            found = _install_evidence(link_root)
            expect(found["status"] == "FAIL", "case-variant CI folder link fails: " + ci_name)
        expect_evidence(
            {".GitHub/workflows/ci.yml": inline},
            "MISSING",
            "case-variant .GitHub YAML is scanned but not evidence",
        )
        expect_evidence(
            {".HUSKY/pre-commit": "npm ci --ignore-scripts\n"},
            "MISSING",
            "case-variant .HUSKY hook is scanned but not evidence",
        )
        expect_evidence(
            {"Package.JSON": json.dumps({"scripts": {"ci": "npm ci --ignore-scripts"}})},
            "MISSING",
            "case-variant package.json is scanned but not evidence",
        )
        expect_evidence(
            {"Package.JSON": json.dumps({"scripts": {"postinstall": "npm install"}})},
            "FAIL",
            "case-variant package.json npm line fails",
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
        expect_evidence(
            {"script/ci.sh": "echo \U0001fae0\nnpm ci --ignore-scripts\n"},
            "PASS",
            "an emoji assigned after Unicode 13 is allowed by the fixed table",
        )
        expect_evidence(
            {"script/ci.sh": "echo \u26a0\ufe0f\nnpm ci --ignore-scripts\n"},
            "FAIL",
            "an emoji variation selector still fails the file",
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
            "anchor at a value start fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: *a\n"},
            "FAIL",
            "alias at a value start fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: !tag value\n"},
            "FAIL",
            "tag at a value start fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "x: !!str value\n"},
            "FAIL",
            "double tag at a value start fails the file",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "if: ${{ !cancelled() }}\n"},
            "PASS",
            "a mid-value negation is not a YAML tag",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    inline
                    + "      - run: make && make test\n"
                    + "        env:\n          E: ${{ github.event_name != 'pull_request' }}\n"
                )
            },
            "PASS",
            "mid-value && and != are plain text",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "      - run: echo '!not-a-tag'\n"},
            "PASS",
            "a quoted ! is not a YAML tag",
        )
        expect_evidence(
            {".github/workflows/ci.yml": inline + "      - run: ! echo not-a-tag\n"},
            "FAIL",
            "a value-start ! is still a tag",
        )

        # L-1 / L-2 r20: meta characters on flow continuation lines and right
        # after a quoted key colon are still value starts.
        meta_continuation = (
            (
                "flow continuation alias",
                "a: &h {if: false}\n"
                "jobs:\n  b:\n    runs-on: x\n    needs: [\n      \"x\", *h ]\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "flow continuation anchor",
                "jobs:\n  b:\n    runs-on: x\n    needs: [\n      \"x\", &k if ]\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "flow continuation alias key",
                "jobs:\n  b:\n    runs-on: x\n    needs: [\n      \"x\", &r run ]\n"
                "    defaults:\n      {\n      \"a\": 1, *r : {shell: python} }\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "tag on flow continuation",
                "jobs:\n  b:\n    runs-on: x\n    env: {\n      \"a\": 1, b: !!str x }\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "quoted key colon alias without space",
                "x: &h false\njobs:\n  b:\n    runs-on: x\n    \"if\":*h\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
            (
                "quoted key colon anchor without space",
                "jobs:\n  b:\n    runs-on: x\n    \"env\":&a {}\n"
                "    steps:\n      - run: npm ci --ignore-scripts\n",
            ),
        )
        for label, content in meta_continuation:
            expect_evidence(
                {".github/workflows/ci.yml": content},
                "FAIL",
                "meta on a continuation line fails: " + label,
            )

        # M-1 r22: env values that change how a process starts fail the file.
        ev = "npm ci --ignore-scripts"
        startup_env = (
            (
                "job NODE_OPTIONS --require",
                "jobs:\n  b:\n    runs-on: x\n    env:\n"
                "      NODE_OPTIONS: --require ./h.js\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "step NODE_OPTIONS --require",
                "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: " + ev + "\n"
                "        env:\n          NODE_OPTIONS: --require ./h.js\n",
            ),
            (
                "workflow NODE_OPTIONS --import",
                "env:\n  NODE_OPTIONS: --import ./h.mjs\njobs:\n  b:\n"
                "    runs-on: x\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "job BASH_ENV",
                "jobs:\n  b:\n    runs-on: x\n    env:\n      BASH_ENV: ./h.sh\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "step ENV",
                "jobs:\n  b:\n    steps:\n      - run: " + ev + "\n"
                "        env:\n          ENV: ./h.sh\n",
            ),
            (
                "workflow LD_PRELOAD",
                "env:\n  LD_PRELOAD: ./h.so\njobs:\n  b:\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "job LD_LIBRARY_PATH",
                "jobs:\n  b:\n    env:\n      LD_LIBRARY_PATH: .\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "step DYLD prefix",
                "jobs:\n  b:\n    steps:\n      - run: " + ev + "\n"
                "        env:\n          DYLD_INSERT_LIBRARIES: ./h.dylib\n",
            ),
            (
                "job PYTHONSTARTUP",
                "jobs:\n  b:\n    env:\n      PYTHONSTARTUP: ./h.py\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "workflow PERL5OPT",
                "env:\n  PERL5OPT: -Mx\njobs:\n  b:\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "job RUBYOPT",
                "jobs:\n  b:\n    env:\n      RUBYOPT: -rx\n    steps:\n      - run: " + ev + "\n",
            ),
            (
                "step NODE_PATH",
                "jobs:\n  b:\n    steps:\n      - run: " + ev + "\n"
                "        env:\n          NODE_PATH: .\n",
            ),
            (
                "workflow npm_config prefix",
                "env:\n  npm_config_script_shell: ./h.sh\njobs:\n  b:\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "job NPM_CONFIG prefix",
                "jobs:\n  b:\n    env:\n      NPM_CONFIG_IGNORE_SCRIPTS: \"false\"\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "step SHELLOPTS",
                "jobs:\n  b:\n    steps:\n      - run: " + ev + "\n"
                "        env:\n          SHELLOPTS: xtrace\n",
            ),
            (
                "job PROMPT_COMMAND",
                "jobs:\n  b:\n    env:\n      PROMPT_COMMAND: ./h.sh\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "casing Node_Options",
                "jobs:\n  b:\n    env:\n      Node_Options: --require=./h.js\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "block NODE_OPTIONS",
                "jobs:\n  b:\n    env:\n      NODE_OPTIONS: |\n        --require ./h.js\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "continued NODE_OPTIONS",
                "jobs:\n  b:\n    env:\n      NODE_OPTIONS:\n        --require ./h.js\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "expression NODE_OPTIONS",
                "jobs:\n  b:\n    env:\n      NODE_OPTIONS: ${{ needs.x.outputs.opts }}\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "escaped NODE_OPTIONS",
                'jobs:\n  b:\n    env:\n      NODE_OPTIONS: "--req\\x75ire ./h.js"\n'
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "flow env",
                "jobs:\n  b:\n    env: { NODE_OPTIONS: --require ./h.js }\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "expression env",
                "jobs:\n  b:\n    env: ${{ fromJSON(needs.x.outputs.env) }}\n"
                "    steps:\n      - run: " + ev + "\n",
            ),
            (
                "merge env",
                "jobs:\n  b:\n    env:\n      <<: *base\n    steps:\n      - run: " + ev + "\n",
            ),
        )
        for label, content in startup_env:
            found = evidence_fixture({".github/workflows/ci.yml": content})
            expect(
                found["status"] == "FAIL"
                and not found["evidence"]
                and bool(found["forbidden"])
                and (
                    "process startup" in found["forbidden"][0]["reason"]
                    or "env value" in found["forbidden"][0]["reason"]
                ),
                "startup env fails: " + label,
            )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    runs-on: x\n    env:\n      CI: true\n"
                    "      NODE_OPTIONS: --max-old-space-size=4096\n"
                    "    steps:\n      - run: " + ev + "\n"
                )
            },
            "PASS",
            "NODE_OPTIONS memory tuning still passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  b:\n    runs-on: x\n    steps:\n      - run: " + ev + "\n"
                    "        env:\n          CI: true\n          FOO: bar\n"
                )
            },
            "PASS",
            "a plain step env mapping still passes",
        )
        expect_evidence(
            {
                ".github/workflows/ci.yml": (
                    "jobs:\n  env:\n    runs-on: x\n    strategy: { matrix: { node: [20] } }\n"
                    "    steps:\n      - run: " + ev + "\n"
                )
            },
            "PASS",
            "a job whose id is env is not an env mapping",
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
            ("NUL on another line", {"script/ci.sh": "echo ok\x00\nnpm ci --ignore-scripts\n"}),
            ("ESC on another line", {"script/ci.sh": "echo ok\x1b\nnpm ci --ignore-scripts\n"}),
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
