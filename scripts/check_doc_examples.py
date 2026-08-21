#!/usr/bin/env python3
"""Compile every ```facet block in the documentation.

Documentation that teaches invalid syntax is worse than no documentation: it is
what LLM assistants and newcomers copy first. This script builds every fenced
`facet` block with the reference compiler and fails when one does not compile.

Blocks that are *meant* not to compile — deliberate negative examples, syntax
fragments, imports of files that do not exist — are listed in
`scripts/doc_examples_allowlist.json`, keyed by the SHA-256 of the block so the
entry survives the block moving within a file. A stale entry (an allowlisted
block that now compiles) is also an error, so the list cannot rot.

Usage:
    python3 scripts/check_doc_examples.py ./target/release/facet-fct [root ...]
"""

from __future__ import annotations

import hashlib
import json
import pathlib
import re
import subprocess
import sys
import tempfile

BLOCK_RE = re.compile(r"```facet\n(.*?)```", re.S)
SKIP_DIRS = {"target", "node_modules", ".git", "archive"}
ALLOWLIST = pathlib.Path(__file__).with_name("doc_examples_allowlist.json")


def digest(block: str) -> str:
    return hashlib.sha256(block.encode("utf-8")).hexdigest()


def markdown_files(roots: list[str]):
    for root in roots:
        for path in sorted(pathlib.Path(root).rglob("*.md")):
            if SKIP_DIRS & set(path.parts):
                continue
            yield path


def compiles(fct: str, block: str) -> tuple[bool, str]:
    with tempfile.TemporaryDirectory() as tmp:
        snippet = pathlib.Path(tmp) / "snippet.facet"
        snippet.write_text(block, encoding="utf-8")
        proc = subprocess.run(
            [fct, "build", "--input", str(snippet)],
            capture_output=True,
            text=True,
        )
    if proc.returncode == 0:
        return True, ""
    output = (proc.stderr or "") + (proc.stdout or "")
    code = re.search(r"F\d{3}", output)
    return False, code.group(0) if code else output.strip().splitlines()[-1][:120]


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2

    fct = sys.argv[1]
    roots = sys.argv[2:] or ["."]
    allowed = json.loads(ALLOWLIST.read_text(encoding="utf-8")) if ALLOWLIST.exists() else {}

    unexpected_failures: list[str] = []
    stale_entries: list[str] = []
    checked = 0

    for path in markdown_files(roots):
        text = path.read_text(encoding="utf-8", errors="replace")
        for match in BLOCK_RE.finditer(text):
            block = match.group(1)
            line = text[: match.start()].count("\n") + 1
            checked += 1
            ok, err = compiles(fct, block)
            key = digest(block)
            if ok and key in allowed:
                stale_entries.append(f"{path}:{line} now compiles — drop it from the allowlist ({key[:12]})")
            elif not ok and key not in allowed:
                first = next((l for l in block.splitlines() if l.strip()), "")
                unexpected_failures.append(
                    f"{path}:{line} fails with {err}\n    first line: {first.strip()[:70]}\n    sha256: {key}"
                )

    print(f"checked {checked} facet block(s); {len(allowed)} allowlisted")

    for problem in unexpected_failures:
        print(f"\nFAIL {problem}")
    for problem in stale_entries:
        print(f"\nSTALE {problem}")

    if unexpected_failures or stale_entries:
        print(
            "\nEvery documented example must compile. If a block is intentionally "
            "invalid (a negative example or a fragment), add its sha256 to "
            f"{ALLOWLIST.name} with a reason."
        )
        return 1

    print("all documented examples behave as expected")
    return 0


if __name__ == "__main__":
    sys.exit(main())
