"""Verify the vendored spec and generated conformance files without rewriting them."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs/conformance"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--standard", type=Path, help="local facet-standard Git checkout")
    args = parser.parse_args()
    pin = json.loads((DOCS / "baseline.json").read_text(encoding="utf-8"))
    if not re.fullmatch(r"[0-9a-f]{40}", pin["spec_sha"]):
        sys.exit("Invalid spec_sha in baseline.json")
    spec = ROOT / f"FACET-v{pin['spec_version']}-Production-Language-Specification.md"
    source = spec.read_bytes()
    if hashlib.sha256(source).hexdigest() != pin["spec_sha256"]:
        sys.exit(f"{spec.name}: SHA-256 differs from baseline.json")
    if args.standard:
        original = subprocess.check_output([
            "git", "-C", str(args.standard), "show", pin["spec_sha"] + ":SPECIFICATION.md",
        ])
        if original != source:
            sys.exit(f"{spec.name} differs from facet-standard at {pin['spec_sha']}")

    with TemporaryDirectory() as tmp:
        for name, command in [
            ("requirements.json", ["scripts/extract_requirements.py", str(spec), "--out"]),
            ("coverage-report.md", ["scripts/conformance_coverage.py", "--baseline", "69", "--markdown"]),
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
