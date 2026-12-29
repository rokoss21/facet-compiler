"""Regression tests for the offline spec gate. Never mutate the checkout."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class SpecSyncTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.docs = self.root / "docs/conformance"
        shutil.copytree(ROOT / "docs/conformance", self.docs)
        shutil.copytree(ROOT / "tests", self.root / "tests")
        shutil.copytree(ROOT / "scripts", self.root / "scripts")
        self.spec = shutil.copy(next(ROOT.glob("FACET-v*-Production-Language-Specification.md")), self.root)

    def gate(self):
        return subprocess.run(
            [sys.executable, "scripts/check_spec_sync.py"],
            cwd=self.root, text=True, capture_output=True, check=False,
        )

    def test_current_snapshot_passes(self):
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_single_byte_drift_fails_before_extraction(self):
        with open(self.spec, "ab") as spec:
            spec.write(b"\n")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256", result.stderr)

    def test_stale_outputs_fail_without_overwriting(self):
        for name in ["requirements.json", "coverage-report.md"]:
            with self.subTest(name=name):
                path = self.docs / name
                original = path.read_bytes()
                path.write_bytes(b"stale")
                result = self.gate()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(name, result.stderr)
                self.assertEqual(path.read_bytes(), b"stale")
                path.write_bytes(original)

    def test_missing_test_function_is_not_coverage(self):
        path = self.docs / "coverage.json"
        mapping = json.loads(path.read_text(encoding="utf-8"))
        next(entry for entry in mapping.values() if entry.get("tests"))["tests"] = ["fake::absent"]
        path.write_text(json.dumps(mapping), encoding="utf-8")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("fake::absent", result.stdout)


if __name__ == "__main__":
    unittest.main()
