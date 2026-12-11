#!/usr/bin/env python3
"""Behavioral tests for the Free proof checker; no third-party test dependency."""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("free_checker", Path(__file__).with_name("check-vendor-provenance.py"))
CHECKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CHECKER)
SOURCE = Path(__file__).resolve().parents[1] / "apps/desktop/ui/src/vendor/chatcn"


class FreeProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="rf-free-proof-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / "vendor"
        shutil.copytree(SOURCE, self.root)
        self.path = self.root / "source-manifest.json"
        self.manifest = json.loads(self.path.read_text())

    def reject(self):
        self.path.write_text(json.dumps(self.manifest))
        with self.assertRaises(ValueError):
            CHECKER.verify(self.root)

    def test_valid_free_proof_reconstructs_every_original(self):
        self.assertEqual(CHECKER.verify(self.root), 53)

    def test_final_digest_tampering_is_rejected(self):
        self.manifest["files"][0]["finalSha256"] = "0" * 64
        self.reject()

    def test_upstream_digest_tampering_is_rejected(self):
        free = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        free["upstreamSha256"] = "0" * 64
        self.reject()

    def test_patch_digest_tampering_is_rejected(self):
        free = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        free["patchSha256"] = "0" * 64
        self.reject()

    def test_unknown_tier_is_not_a_free_proof(self):
        self.manifest["files"][0]["tier"] = "Unverified"
        self.reject()

    def test_duplicate_source_is_rejected(self):
        self.manifest["files"].append(self.manifest["files"][0].copy())
        self.reject()

    def test_unmanifested_source_is_rejected(self):
        (self.root / "ui/extra.tsx").write_text("export const unused = 1;\n")
        self.reject()

    def test_unreviewed_rf_owned_source_is_rejected(self):
        name = "lib/unreviewed.ts"
        data = b"export const unused = 1;\n"
        (self.root / name).write_bytes(data)
        self.manifest["files"].append({"path": name, "tier": "RF-owned", "finalSha256": CHECKER.digest(data)})
        self.reject()

    def test_escaping_path_is_rejected_before_read(self):
        self.manifest["files"][0]["path"] = "../outside.ts"
        self.reject()

    def test_symlink_source_is_rejected(self):
        entry = self.manifest["files"][0]
        file = self.root / entry["path"]
        other = Path(self.temp.name) / "outside.ts"
        file.rename(other)
        file.symlink_to(other)
        self.reject()


if __name__ == "__main__":
    unittest.main()
