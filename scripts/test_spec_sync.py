"""Regression tests for the offline spec gate. Never mutate the checkout."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from conformance_coverage import run_mapped, split_notation
from extract_requirements import KEYWORD_LEGEND, extract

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
        for path in ROOT.glob("FACET-v*-Language-Specification.md"):
            shutil.copy(path, self.root)
        for name in [
            "Cargo.toml", "crates/fct-ast/src/lib.rs",
            "crates/fct-ast/Cargo.toml", "crates/fct-engine/Cargo.toml",
            "crates/fct-validator/Cargo.toml",
        ]:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.root / name)
        pin = json.loads((self.docs / "edition.json").read_text(encoding="utf-8"))
        self.spec = self.root / f"FACET-v{pin['spec_version']}-Language-Specification.md"

    def gate(self):
        return subprocess.run(
            [sys.executable, "scripts/check_spec_sync.py"],
            cwd=self.root, text=True, capture_output=True, check=False,
        )

    def test_current_snapshot_passes(self):
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        inventory = json.loads((self.docs / "requirements.json").read_text(encoding="utf-8"))
        total = len(inventory["requirements"])
        self.assertIn(f"{total} inventory entries: {total - 1} requirements, 1 notation", result.stdout)
        self.assertIn(f"{total - 1} of {total - 1} requirement entries", result.stdout)

    def test_single_byte_drift_fails_before_extraction(self):
        with open(self.spec, "ab") as spec:
            spec.write(b"\n")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256", result.stderr)

    def test_archived_specs_and_vectors_are_pinned(self):
        legacy = next(self.root.glob("FACET-v*-Production-Language-Specification.md"))
        prior = next(self.root.glob("FACET-v*-alpha.1-Language-Specification.md"))
        for file in [
            legacy, prior, next(self.root.glob("FACET-v*-alpha.2-Language-Specification.md")),
            self.root / "tests/fixtures/interface_constraints.json",
            next(self.root.glob("FACET-v*-alpha.3-Language-Specification.md")),
            self.root / "tests/fixtures/operation_ledger.json",
            next(self.root.glob("FACET-v*-alpha.4-Language-Specification.md")),
            self.root / "tests/fixtures/operation_retry.json",
            next(self.root.glob("FACET-v*-alpha.5-Language-Specification.md")),
            self.root / "tests/fixtures/attempt_replay.json",
            next(self.root.glob("FACET-v*-alpha.6-Language-Specification.md")),
            self.root / "tests/fixtures/run_checkpoints.json",
            next(self.root.glob("FACET-v*-alpha.7-Language-Specification.md")),
            self.root / "tests/fixtures/public_outcomes.json",
            next(self.root.glob("FACET-v*-alpha.8-Language-Specification.md")),
            self.root / "tests/fixtures/guard_context.json",
            self.root / "tests/fixtures/guarded_dispatch.json",
            next(self.root.glob("FACET-v*-alpha.9-Language-Specification.md")),
            self.root / "tests/fixtures/portable_core.json",
            next(self.root.glob("FACET-v*-alpha.10-Language-Specification.md")),
            next(self.root.glob("FACET-v*-alpha.11-Language-Specification.md")),
            self.root / "tests/fixtures/tool_exposure.json",
            self.root / "tests/fixtures/human_approval.json",
            self.root / "tests/fixtures/operation_identity.json",
            self.root / "tests/fixtures/tool_outcomes.json",
        ]:
            with self.subTest(file=file):
                original = file.read_bytes()
                file.write_bytes(original + b" ")
                result = self.gate()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(file.name, result.stderr)
                file.write_bytes(original)

    def test_crate_version_drift_fails(self):
        path = self.root / "crates/fct-engine/Cargo.toml"
        path.write_text('[package]\nversion = "9.9.9"\n', encoding="utf-8")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("compiler_version differs from fct-engine", result.stderr)

    def test_runtime_and_compiler_versions_cannot_drift(self):
        path = self.docs / "edition.json"
        original = json.loads(path.read_text(encoding="utf-8"))
        for key in ["compiler_version", "policy_version", "spec_version"]:
            with self.subTest(key=key):
                path.write_text(json.dumps({**original, key: "9.9.9"}), encoding="utf-8")
                result = self.gate()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(key, result.stderr)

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

    def check_mapping(self, mutate, error):
        path = self.docs / "coverage.json"
        mapping = json.loads(path.read_text(encoding="utf-8"))
        mutate(mapping)
        path.write_text(json.dumps(mapping), encoding="utf-8")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(error, result.stdout + result.stderr)

    def test_no_waiver_for_safety_even_with_an_owner(self):
        self.check_mapping(lambda m: m.update({
            "316cae5a787dd2dc": {"untestable": "host", "owner": "team"}
        }), "Safety waiver prohibited")

    def test_waiver_needs_owner_and_reason(self):
        self.check_mapping(lambda m: m.update({
            "9326eb5865c36a71": {"untestable": "reference only"}
        }), "Waiver needs an owner and reason")

    def test_critical_negative_case_must_be_a_mapped_test(self):
        self.check_mapping(lambda m: m["316cae5a787dd2dc"].update(
            negative="fake::absent"), "Missing negative case")

    def test_critical_positive_case_is_required(self):
        self.check_mapping(lambda m: m["316cae5a787dd2dc"].pop("positive"),
                           "Missing positive case")

    def test_critical_positive_case_must_be_a_mapped_test(self):
        self.check_mapping(lambda m: m["316cae5a787dd2dc"].update(
            positive="fake::absent"), "Missing positive case")

    def test_a_single_test_cannot_fill_both_roles(self):
        rid = "316cae5a787dd2dc"
        self.check_mapping(lambda m: m[rid].update(positive=m[rid]["negative"]),
                           "Distinct positive and negative tests required")

    def test_deleting_a_critical_mapping_fails_even_without_baseline(self):
        path = self.docs / "coverage.json"
        mapping = json.loads(path.read_text(encoding="utf-8"))
        del mapping["316cae5a787dd2dc"]
        path.write_text(json.dumps(mapping), encoding="utf-8")
        result = self.coverage()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing negative case", result.stdout)

    def coverage(self, *args):
        return subprocess.run(
            [sys.executable, "scripts/conformance_coverage.py", *args],
            cwd=self.root, text=True, capture_output=True, check=False,
        )

    def test_risk_review_is_exhaustive_and_unique(self):
        path = self.docs / "risk.json"
        snapshot = path.read_text(encoding="utf-8")

        def downgrade(groups):
            groups["safety"].remove("316cae5a787dd2dc")
            groups["other"].append("316cae5a787dd2dc")

        for fault, change in [
            ("missing", lambda groups: groups["other"].pop()),
            ("duplicate", lambda groups: groups["safety"].append(groups["safety"][0])),
            ("stale", lambda groups: groups["interoperability"].append("stale")),
            ("downgrade", downgrade),
        ]:
            with self.subTest(fault=fault):
                original = json.loads(snapshot)
                change(original)
                path.write_text(json.dumps(original), encoding="utf-8")
                result = self.coverage()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Invalid risk inventory", result.stdout)

    def test_only_the_exact_keyword_legend_is_notation(self):
        extra = KEYWORD_LEGEND + " Hosts MUST NOT skip validation."
        entries = extract(f"## 2. Conformance\n{KEYWORD_LEGEND}\n\n{extra}\n")
        self.assertEqual([r["strength"] for r in entries], ["notation", "MUST NOT"])
        self.assertEqual(entries[0]["id"], "7c71e8d17f990635")
        entries[1]["strength"] = "notation"
        with self.assertRaisesRegex(ValueError, "Invalid notation"):
            split_notation({r["id"]: r for r in entries})

    def test_release_gate_catches_new_unmapped_entries_even_above_floor(self):
        ok = self.coverage("--require-complete")
        self.assertEqual(ok.returncode, 0, ok.stdout)
        path = self.docs / "requirements.json"
        inventory = json.loads(path.read_text(encoding="utf-8"))
        future = extract("## 20. CLI\nA new CLI SHOULD render the result.")[0]
        inventory["requirements"].append(future)
        path.write_text(json.dumps(inventory), encoding="utf-8")
        path = self.docs / "risk.json"
        risk = json.loads(path.read_text(encoding="utf-8"))
        risk["other"].append(future["id"])
        path.write_text(json.dumps(risk), encoding="utf-8")
        backlog = self.coverage("--list-uncovered")
        self.assertEqual(backlog.returncode, 0, backlog.stdout)
        self.assertIn(f"[other] {future['id']}  20 (SHOULD) {future['text']}", backlog.stdout)
        for waiver in (False, True):
            if waiver:
                path = self.docs / "coverage.json"
                mapping = json.loads(path.read_text(encoding="utf-8"))
                mapping[future["id"]] = {"untestable": "not implemented", "owner": "test"}
                path.write_text(json.dumps(mapping), encoding="utf-8")
            fail = self.coverage("--require-complete")
            self.assertNotEqual(fail.returncode, 0)
            self.assertIn("Incomplete release inventory", fail.stdout)
            self.assertIn(future["id"], fail.stdout)

    def test_notation_cannot_be_counted_as_a_test_or_waiver(self):
        self.check_mapping(lambda m: m.update({
            "7c71e8d17f990635": {"owner": "team", "untestable": "legend"}
        }), "Stale or invalid coverage entry")

    def test_backlog_has_stable_ids_categories_and_full_text(self):
        result = self.coverage("--list-uncovered")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertNotIn("[other] 9326eb5865c36a71", result.stdout)
        self.assertIn("Notation only", result.stdout)
        self.assertIn("7c71e8d17f990635", result.stdout)
        self.assertNotIn("685ed2fcf30f7396", result.stdout)
        self.assertNotIn("33695f3dfae67133", result.stdout)
        self.assertNotIn("560efd3b725b6046", result.stdout)
        self.assertNotIn("2782554ab62437f5", result.stdout)
        self.assertIn("interoperability", result.stdout)
        self.assertIn("not covered", result.stdout)
        self.assertNotIn("316cae5a787dd2dc", result.stdout)
        path = self.docs / "coverage.json"
        mapping = json.loads(path.read_text(encoding="utf-8"))
        del mapping["9326eb5865c36a71"]
        path.write_text(json.dumps(mapping), encoding="utf-8")
        result = self.coverage("--list-uncovered")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Coverage regressed", result.stdout)

    def test_explicit_exposure_requires_a_negative_case(self):
        self.check_mapping(lambda m: m["33695f3dfae67133"].pop("negative"), "Missing negative case")

    def test_signed_artifact_discovery_requires_a_negative_case(self):
        self.check_mapping(lambda m: m["2782554ab62437f5"].pop("negative"), "Missing negative case")

    def test_floor_cannot_be_disabled_by_a_lower_argument(self):
        self.check_mapping(lambda m: m.pop("065b6b45f0c48598"), "Coverage regressed")
        result = self.coverage("--baseline", "1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Coverage regressed", result.stdout)

    def test_successful_cargo_exit_cannot_hide_a_skipped_case(self):
        for stdout in ["running 0 tests", "test denied ... ignored", "test denied_extra ... ok"]:
            with self.subTest(stdout=stdout), patch("subprocess.run") as run:
                run.return_value = subprocess.CompletedProcess([], 0, stdout, "")
                with self.assertRaisesRegex(ValueError, "did not pass: .*denied"):
                    run_mapped({"guard::denied"})
                self.assertIn("--exact", run.call_args.args[0])
                self.assertIn("--offline", run.call_args.args[0])

    def test_one_passing_case_cannot_hide_an_ignored_partner(self):
        with patch("subprocess.run") as run:
            stdout = "test allowed ... ignored\ntest denied ... ok\n"
            run.return_value = subprocess.CompletedProcess([], 0, stdout, "")
            with self.assertRaisesRegex(ValueError, "did not pass: .*allowed"):
                run_mapped({"guard::allowed", "guard::denied"})

    def test_invalid_mapping_does_not_write_a_report(self):
        target = self.root / "report.md"
        target.write_bytes(b"preserve")
        result = self.coverage("--baseline", "1000", "--markdown", str(target))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Coverage regressed", result.stdout)
        self.assertEqual(target.read_bytes(), b"preserve")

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
