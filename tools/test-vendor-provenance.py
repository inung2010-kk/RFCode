#!/usr/bin/env python3
"""Behavioral tests for the Free proof checker; no third-party test dependency."""
import importlib.util
import copy
import difflib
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

    def repatch(self, entry, original, final):
        patch = "".join(difflib.unified_diff(
            original.decode().splitlines(keepends=True), final.decode().splitlines(keepends=True),
            fromfile="a/" + entry["path"], tofile="b/" + entry["path"])).encode()
        (self.root / entry["path"]).write_bytes(final)
        (self.root / entry["patchPath"]).write_bytes(patch)
        entry.update(upstreamSha256=CHECKER.digest(original), patchSha256=CHECKER.digest(patch),
                     finalSha256=CHECKER.digest(final))
        self.assertEqual(CHECKER.reverse_patch(final, patch), original)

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

    def test_recomputed_manifest_and_patch_cannot_forge_an_origin(self):
        entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        final = (self.root / entry["path"]).read_bytes()
        self.repatch(entry, b"synthetic origin\nnot the acquisition\n", final)
        self.reject()

    def test_every_acquisition_identity_field_is_fixed(self):
        saved = copy.deepcopy(self.manifest)
        keys = ("item", "snapshot", "upstreamPath", "upstreamSha256", "upstreamUrl",
                "registrySha256", "acquiredAt")
        for key in keys:
            with self.subTest(key=key):
                self.manifest = copy.deepcopy(saved)
                entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
                entry[key] = "forged"
                self.reject()

    def test_license_url_and_snapshot_are_fixed(self):
        saved = copy.deepcopy(self.manifest)
        for key in ("licenseUrl", "licenseSnapshotSha256"):
            with self.subTest(key=key):
                self.manifest = copy.deepcopy(saved)
                self.manifest[key] = "forged"
                self.reject()

    def test_candidate_root_cannot_override_trusted_pins(self):
        pins = CHECKER.load_approved_pins(CHECKER.APPROVED_PINS_PATH)
        pins["files"][0]["upstreamSha256"] = "0" * 64
        (self.root / CHECKER.APPROVED_PINS_PATH.name).write_text(json.dumps(pins))
        entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        self.repatch(entry, b"synthetic origin\n", (self.root / entry["path"]).read_bytes())
        self.reject()

    def test_rehashed_pin_file_is_rejected_even_with_matching_candidate(self):
        pins = CHECKER.load_approved_pins(CHECKER.APPROVED_PINS_PATH)
        pins["licenseSnapshotSha256"] = "0" * 64
        self.manifest["licenseSnapshotSha256"] = pins["licenseSnapshotSha256"]
        self.path.write_text(json.dumps(self.manifest))
        fake_pins = Path(self.temp.name) / "forged-pins.json"
        fake_pins.write_text(json.dumps(pins))
        with self.assertRaisesRegex(ValueError, "approved acquisition pin digest mismatch"):
            CHECKER.verify(self.root, fake_pins)

    def test_missing_or_symlinked_approved_pins_fail_closed(self):
        missing = Path(self.temp.name) / "missing.json"
        with self.assertRaises(ValueError):
            CHECKER.verify(self.root, missing)
        missing.symlink_to(CHECKER.APPROVED_PINS_PATH)
        with self.assertRaises(ValueError):
            CHECKER.verify(self.root, missing)

    def test_free_file_cannot_be_reclassified_as_rf_owned(self):
        entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        entry["tier"] = "RF-owned"
        self.reject()

    def test_pinned_file_cannot_be_removed_and_unlisted(self):
        entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        self.manifest["files"].remove(entry)
        (self.root / entry["path"]).unlink()
        (self.root / entry["patchPath"]).unlink()
        self.reject()

    def test_ambiguous_duplicate_manifest_keys_are_rejected(self):
        self.path.write_text(json.dumps(self.manifest)[:-1] +
                             ', "licenseUrl": "https://chatcn.dev/docs/license"}')
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            CHECKER.verify(self.root)

    def test_legitimate_patch_refresh_keeps_the_approved_origin(self):
        entry = next(row for row in self.manifest["files"] if row["tier"] == "Free")
        final = (self.root / entry["path"]).read_bytes()
        original = CHECKER.reverse_patch(final, (self.root / entry["patchPath"]).read_bytes())
        self.repatch(entry, original, final + b"// RF-only patch refresh\n")
        self.path.write_text(json.dumps(self.manifest))
        self.assertEqual(CHECKER.verify(self.root), 53)


if __name__ == "__main__":
    unittest.main()
