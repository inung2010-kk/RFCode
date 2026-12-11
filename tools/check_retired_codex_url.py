#!/usr/bin/env python3
"""Read-only integration gate for CLI amendment r3 §5.3-12 (stdlib only).

Usage: python3 tools/check_retired_codex_url.py [REPO] [--self-test]
REPO defaults to this script's checkout root, independent of the working directory.
No git history or baseline commit is needed, including in shallow/source checkouts.

Source-checking aid only, not standalone evidence of security behavior.
Keep the v2 protocol-incompatible/browser-zero E2E tests: arbitrary renamed
openers and dynamic behavior are outside this structural check's coverage.
"""
import argparse
import json
from pathlib import Path
import re
import tempfile

APP = Path("apps/desktop/crates/rf-code-app/src")
FORBIDDEN = re.compile(
    r"\b(?:OpenSignInPage|open_sign_in_page|open_reduced_sign_in_page_with|"
    r"decide_chatgpt_open_url|open_chatgpt_url_with|allowed_authorize_url)\b"
    r"|\bmod\s+open_url\s*;"
)


def violations(repo):
    src = repo / APP
    if not (src / "main.rs").is_file() or not (src / "app_view.rs").is_file():
        return ["required app source missing"]
    found = []
    if (src / "open_url.rs").exists():
        found.append("retired src/open_url.rs restored")
    for path in sorted(src.rglob("*.rs")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if FORBIDDEN.search(line):
                # Report location only; never echo source lines or URL values.
                found.append(f"retired opener reference: {path.relative_to(repo)}:{number}")
    return found


def self_test():
    # Synthetic inert source only. No historical git object or executable opener
    # is loaded, compiled or called. Explicit checks also work under python -O.
    def expect(condition, message):
        if not condition:
            raise RuntimeError(message)

    with tempfile.TemporaryDirectory(prefix="rf-retired-url-") as directory:
        fixture = Path(directory)
        src = fixture / APP
        src.mkdir(parents=True)
        main = src / "main.rs"
        main.write_text("fn main() {}\n", encoding="utf-8")
        view = src / "app_view.rs"
        ordinary = 'fn help(cx: &App) { cx.open_url("https://example.invalid/help"); }\n'
        view.write_text(ordinary, encoding="utf-8")
        expect(not violations(fixture), "unrelated URL opener must pass")
        retired = src / "open_url.rs"
        retired.write_text(
            "pub(crate) fn open_reduced_sign_in_page_with() {}\n", encoding="utf-8"
        )
        main.write_text("mod open_url;\nfn main() {}\n", encoding="utf-8")
        view.write_text(
            ordinary + "fn login() { open_reduced_sign_in_page_with(); }\n",
            encoding="utf-8",
        )
        expect(violations(fixture), "restored opener/reconnection must fail")
        retired.unlink()
        main.write_text("fn main() {}\n", encoding="utf-8")
        expect(violations(fixture), "inline reconnection without retired file must fail")
        view.write_text(ordinary, encoding="utf-8")
        expect(not violations(fixture), "clean fixture must recover")
        main.write_text("mod open_url;\nfn main() {}\n", encoding="utf-8")
        expect(violations(fixture), "module declaration alone must fail")
        main.write_text("fn main() {}\n", encoding="utf-8")
        retired.write_text("// retired module restored\n", encoding="utf-8")
        expect(violations(fixture), "retired file alone must fail")
    return {"self_tests": 6, "passed": 6,
            "old_url_opener_reconnection_mutation": "KILLED",
            "inline_reconnection_mutation": "KILLED",
            "scope": "synthetic source fixture; not integrated app execution"}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path, nargs="?", default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        print(json.dumps(self_test(), indent=2))
    else:
        failures = violations(args.repo.resolve())
        print(json.dumps({"status": "FAIL" if failures else "PASS", "violations": failures}, indent=2))
        raise SystemExit(bool(failures))
