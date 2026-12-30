#!/usr/bin/env python3
"""Compare the reference compiler with the second implementation.

Two implementations agreeing on `document_hash` is the claim the specification
has to support: that a second implementer, reading only the text, reaches the
same bytes. Where they disagree, the interesting question is not which one is
wrong but whether the specification said enough to decide.

Fields that legitimately differ are excluded: `profile` (core vs hypervisor) and
`mode`, which are properties of the running implementation rather than of the
document.

Usage:
    python3 conformance/second_impl/cross_check.py ./target/release/facet-fct examples/spec
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys
from shutil import copytree
from tempfile import TemporaryDirectory

sys.path.insert(0, str(pathlib.Path(__file__).parent))

from facet_core import FacetError, compile_file  # noqa: E402

# Properties of the implementation, not of the document.
EXCLUDED_METADATA = {"profile", "mode"}

EXPECTED = pathlib.Path(__file__).with_name("expected_divergences.json")


def reference_output(binary: str, path: pathlib.Path) -> tuple[bool, dict | str]:
    proc = subprocess.run(
        [binary, "run", "--input", str(path), "--pure", "--format", "json"],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        return False, (proc.stderr or proc.stdout).strip().splitlines()[-1][:120]
    line = next(l for l in reversed(proc.stdout.splitlines()) if l.startswith("{"))
    return True, json.loads(line)


def compare(reference: dict, second: dict) -> list[str]:
    problems: list[str] = []

    for key, value in reference["metadata"].items():
        if key in EXCLUDED_METADATA:
            continue
        other = second["metadata"].get(key)
        if other != value:
            problems.append(f"metadata.{key}: reference {value!r} vs second {other!r}")

    if reference["messages"] != second["messages"]:
        problems.append(
            "messages differ:\n"
            f"    reference: {json.dumps(reference['messages'], ensure_ascii=False)}\n"
            f"    second:    {json.dumps(second['messages'], ensure_ascii=False)}"
        )

    return problems


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__)
        return 2

    with TemporaryDirectory() as tmp:
        corpus = copytree(sys.argv[2], pathlib.Path(tmp) / "corpus", symlinks=True)
        return compare_corpus(sys.argv[1], corpus)


def compare_corpus(binary, corpus):
    observed = set()
    expected = json.loads(EXPECTED.read_text(encoding="utf-8")) if EXPECTED.exists() else {}
    agreed = 0
    out_of_profile = 0
    divergences: list[tuple[str, list[str]]] = []

    for path in sorted(corpus.glob("*.facet")):
        try:
            second = compile_file(path)
        except FacetError as error:
            # A document using Hypervisor features is not a divergence: Core is
            # required to refuse it.
            if error.code == "F801":
                out_of_profile += 1
                print(f"  {path.name:<34} out of Core profile ({error.code})")
                continue
            divergences.append((path.name, [f"second implementation: {error}"]))
            print(f"  {path.name:<34} ERROR {error}")
            continue

        ok, reference = reference_output(binary, path)
        if not ok:
            divergences.append((path.name, [f"reference: {reference}"]))
            print(f"  {path.name:<34} reference failed: {reference}")
            continue

        legacy = expected.get(path.name)
        matched = False
        if legacy and reference["metadata"]["facet_version"] == "2.1.3":
            index = legacy["index"]
            if all(len(output["messages"]) > index and output["messages"][index] ==
                   {"role": legacy["role"], "content": legacy[profile]}
                   for profile, output in [("hypervisor", reference), ("core", second)]):
                second["messages"][index] = reference["messages"][index]
                matched = True
                observed.add(path.name)
        problems = compare(reference, second)
        if matched and not problems:
            print(f"  {path.name:<34} matches the historical profile difference")
        elif problems:
            divergences.append((path.name, problems))
            print(f"  {path.name:<34} DIVERGES")
            for problem in problems:
                print(f"      {problem}")
        else:
            agreed += 1
            print(f"  {path.name:<34} agrees (document_hash + messages)")

    for name in sorted(expected.keys() - observed):
        if (corpus / name).exists():
            divergences.append((name, ["historical difference not reproduced"]))
            print(f"  {name}: historical difference not reproduced")
    print(
        f"\n{agreed} agreed, {len(divergences)} undocumented divergence(s), "
        f"{len(observed)} documented, {out_of_profile} out of Core profile"
    )
    if divergences:
        print(
            "\nA new divergence means the two implementations read the same text "
            "differently. Either one is wrong, or — more usefully — the "
            "specification did not say enough. Record it in DIVERGENCES.md and in "
            f"{EXPECTED.name}."
        )
    return 1 if divergences else 0


if __name__ == "__main__":
    sys.exit(main())
