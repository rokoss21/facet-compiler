"""Verify the vendored spec and generated conformance files without rewriting them."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs/conformance"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--standard", type=Path, help="local facet-standard Git checkout")
    args = parser.parse_args()
    legacy = json.loads((DOCS / "baseline.json").read_text(encoding="utf-8"))
    pin = json.loads((DOCS / "edition.json").read_text(encoding="utf-8"))
    if not re.fullmatch(r"[0-9a-f]{40}", pin["spec_sha"]):
        sys.exit("Invalid spec_sha in edition.json")
    cargo = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if cargo["package"]["version"] != pin["compiler_version"]:
        sys.exit("compiler_version differs from Cargo.toml")
    for crate in ("fct-ast", "fct-engine", "fct-validator"):
        path = ROOT / "crates" / crate / "Cargo.toml"
        if tomllib.loads(path.read_text(encoding="utf-8"))["package"]["version"] != pin["compiler_version"]:
            sys.exit(f"compiler_version differs from {crate}")
    ast = (ROOT / "crates/fct-ast/src/lib.rs").read_text(encoding="utf-8")
    for constant, manifest, field in [
        ("FACET_VERSION", legacy, "spec_version"),
        ("ALPHA1_VERSION", pin["alpha1"], "spec_version"),
        ("ALPHA2_VERSION", pin["alpha2"], "spec_version"),
        ("ALPHA3_VERSION", pin["alpha3"], "spec_version"),
        ("ALPHA4_VERSION", pin["alpha4"], "spec_version"),
        ("ALPHA5_VERSION", pin["alpha5"], "spec_version"),
        ("ALPHA6_VERSION", pin["alpha6"], "spec_version"),
        ("ALPHA7_VERSION", pin["alpha7"], "spec_version"),
        ("ALPHA8_VERSION", pin["alpha8"], "spec_version"),
        ("ALPHA9_VERSION", pin["alpha9"], "spec_version"),
        ("ALPHA10_VERSION", pin["alpha10"], "spec_version"),
        ("ALPHA11_VERSION", pin["alpha11"], "spec_version"),
        ("PREVIEW_VERSION", pin, "spec_version"),
        ("POLICY_VERSION", pin["alpha11"], "policy_version"),
        ("PREVIEW_POLICY_VERSION", pin, "policy_version"),
    ]:
        if f'pub const {constant}: &str = "{manifest[field]}";' not in ast.splitlines():
            sys.exit(f"{field} differs from {constant} in fct-ast")

    spec = ROOT / f"FACET-v{pin['spec_version']}-Language-Specification.md"
    archives = [pin[key] for key in ("alpha1", "alpha2", "alpha3", "alpha4", "alpha5", "alpha6", "alpha7", "alpha8", "alpha9", "alpha10", "alpha11")]
    stable = ROOT / f"FACET-v{legacy['spec_version']}-Production-Language-Specification.md"
    vectors = ROOT / "tests/fixtures/interface_constraints.json"
    for file, digest, upstream in [
        (spec, pin["spec_sha256"], "SPECIFICATION.md"),
        *((ROOT / f"FACET-v{edition['spec_version']}-Language-Specification.md",
           edition["spec_sha256"], f"archive/facet-v{edition['spec_version']}.md")
          for edition in archives),
        (ROOT / "tests/fixtures/operation_ledger.json", pin["ledger_sha256"], "rfcs/0010-operation-ledger/vectors.json"),
        (ROOT / "tests/fixtures/operation_retry.json", pin["retry_sha256"], "rfcs/0011-retry-safety/vectors.json"),
        (ROOT / "tests/fixtures/attempt_replay.json", pin["replay_sha256"], "rfcs/0012-offline-replay/vectors.json"),
        (ROOT / "tests/fixtures/run_checkpoints.json", pin["checkpoints_sha256"], "rfcs/0013-run-checkpoints/vectors.json"),
        (ROOT / "tests/fixtures/public_outcomes.json", pin["outcomes_public_sha256"], "rfcs/0014-private-evidence/vectors.json"),
        (ROOT / "tests/fixtures/guard_context.json", pin["guard_context_sha256"], "rfcs/0003-trusted-guard/vectors.json"),
        (ROOT / "tests/fixtures/tool_exposure.json", pin["exposure_sha256"], "rfcs/0018-tool-exposure/vectors.json"),
        (ROOT / "tests/fixtures/human_approval.json", pin["approval_sha256"], "rfcs/0017-human-approval/vectors.json"),
        (ROOT / "tests/fixtures/portable_core.json", pin["portable_core_sha256"], "rfcs/0016-portable-core/vectors.json"),
        (ROOT / "tests/fixtures/guarded_dispatch.json", pin["guarded_dispatch_sha256"], "rfcs/0015-guarded-dispatch/vectors.json"),
        (ROOT / "tests/fixtures/operation_identity.json", pin["identity_sha256"], "rfcs/0009-operation-identity/vectors.json"),
        (ROOT / "tests/fixtures/tool_outcomes.json", pin["outcomes_sha256"], "rfcs/0008-tool-outcomes/vectors.json"),
        (stable, legacy["spec_sha256"], f"archive/facet-v{legacy['spec_version']}.md"),
        (vectors, pin["vectors_sha256"], "rfcs/0007-interface-constraints/vectors.json"),
    ]:
        source = file.read_bytes()
        if hashlib.sha256(source).hexdigest() != digest:
            sys.exit(f"{file.name}: SHA-256 differs from pinned digest")
        if args.standard:
            original = subprocess.check_output([
                "git", "-C", str(args.standard), "show", f"{pin['spec_sha']}:{upstream}",
            ])
            if original != source:
                sys.exit(f"{file.name} differs from facet-standard at {pin['spec_sha']}")
    if f"**Version:** {pin['spec_version']}" not in spec.read_text(encoding="utf-8").splitlines():
        sys.exit("spec_version differs from normative text")

    with TemporaryDirectory() as tmp:
        for name, command in [
            ("requirements.json", ["scripts/extract_requirements.py", str(spec), "--out"]),
            ("coverage-report.md", ["scripts/conformance_coverage.py", "--markdown"]),
        ]:
            generated = Path(tmp) / name
            result = subprocess.run([sys.executable, *command, str(generated)], cwd=ROOT)
            if result.returncode:
                return result.returncode
            if generated.read_bytes() != (DOCS / name).read_bytes():
                sys.exit(f"Stale {name}: regenerate with {' '.join(command)} docs/conformance/{name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
