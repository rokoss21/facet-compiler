#!/usr/bin/env python3
"""Validate the risk inventory and named regression tests for the pinned spec."""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import subprocess
import sys

from extract_requirements import KEYWORD_LEGEND

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs" / "conformance"
BASELINE = 263
CATEGORIES = ("safety", "interoperability", "other")


def known_tests() -> set[str]:
    found = set()
    for path in (ROOT / "tests").glob("*.rs"):
        for name in re.findall(r"^#\[test\]\s*\nfn (\w+)\(", path.read_text(encoding="utf-8"), re.M):
            found.add(f"{path.stem}::{name}")
    return found


def classify(requirements, inventory):
    if not isinstance(inventory, dict) or set(inventory) != set(CATEGORIES):
        raise ValueError("Invalid risk inventory: expected safety, interoperability, other")
    risk = {}
    for category, ids in inventory.items():
        if not isinstance(ids, list):
            raise ValueError(f"Invalid risk inventory: {category} must list statement IDs")
        for rid in ids:
            if not isinstance(rid, str) or rid in risk:
                raise ValueError(f"Invalid risk inventory: duplicate or invalid ID {rid!r}")
            risk[rid] = category

    mismatch = risk.keys() ^ requirements.keys()
    if mismatch:
        raise ValueError(f"Invalid risk inventory: missing or stale IDs {sorted(mismatch)}")
    guard_scope = {
        rid for rid, req in requirements.items()
        if req["section"] in ("13.13", "13.14", "Appendix F") or req["section"].startswith(("16.6.", "17."))
    }
    misplaced = sorted(rid for rid in guard_scope if risk[rid] != "safety")
    if misplaced:
        raise ValueError(f"Invalid risk inventory: safety IDs reclassified {misplaced}")
    critical = {
        rid for rid in guard_scope
        if requirements[rid]["strength"].startswith("MUST")
    }
    return risk, critical


def validate(coverage, risk, critical, baseline):
    if not isinstance(coverage, dict):
        raise ValueError("Invalid coverage map")
    known = known_tests()
    covered, waived, mapped = set(), set(), set()
    for rid, entry in coverage.items():
        if rid not in risk or not isinstance(entry, dict):
            raise ValueError(f"Stale or invalid coverage entry: {rid}")
        if "untestable" in entry:
            if risk[rid] == "safety":
                raise ValueError(f"Safety waiver prohibited: {rid}")
            if {"tests", "negative", "positive"}.intersection(entry) or not all(
                isinstance(entry.get(key), str) and entry[key].strip() for key in ("owner", "untestable")
            ):
                raise ValueError(f"Waiver needs an owner and reason instead of tests: {rid}")
            waived.add(rid)
            continue

        tests = entry.get("tests")
        if not isinstance(tests, list) or not tests or not all(isinstance(t, str) for t in tests):
            raise ValueError(f"Expected a nonempty test list: {rid}")
        if len(tests) != len(set(tests)):
            raise ValueError(f"Duplicate tests: {rid}")
        missing = set(tests) - known
        if missing:
            raise ValueError(f"Unknown tests for {rid}: {sorted(missing)}")
        for case in ("negative", "positive"):
            if case in entry and entry[case] not in tests:
                raise ValueError(f"Missing {case} case: {rid} {entry[case]}")
        if "positive" in entry and entry["positive"] == entry.get("negative"):
            raise ValueError(f"Distinct positive and negative tests required: {rid}")
        mapped.update(tests)
        covered.add(rid)

    for case in ("negative", "positive"):
        missing = sorted(rid for rid in critical if not coverage.get(rid, {}).get(case))
        if missing:
            raise ValueError(f"Missing {case} case: {missing}")
    if len(covered) < baseline:
        raise ValueError(f"Coverage regressed: {len(covered)} mapped, baseline is {baseline}")
    return covered, waived, mapped


def run_mapped(mapped):
    """Require an explicit passing libtest result, not just a zero Cargo exit."""
    suites = defaultdict(list)
    for test in sorted(mapped):
        suite, name = test.split("::")
        suites[suite].append(name)
    for suite, names in suites.items():
        result = subprocess.run(
            ["cargo", "test", "--locked", "--offline", "-q", "--test", suite,
             "--", "--format", "pretty", "--color", "never", "--exact", *names],
            cwd=ROOT, text=True, capture_output=True,
        )
        passed = set(re.findall(r"^test (\w+) \.\.\. ok$", result.stdout, re.M))
        missing = set(names) - passed
        if result.returncode or missing:
            raise ValueError(f"{result.stdout}{result.stderr}\n{suite}: did not pass: {sorted(missing)}")
        print(f"{suite}: {len(names)} mapped tests passed")
    print(f"{len(mapped)} mapped tests passed in {len(suites)} suites.")


def split_notation(requirements):
    notation = {}
    for rid, req in requirements.items():
        if req["strength"] == "notation":
            if req["section"] != "2" or req["text"] != KEYWORD_LEGEND:
                raise ValueError(f"Invalid notation entry: {rid}")
            notation[rid] = req
    return {rid: r for rid, r in requirements.items() if rid not in notation}, notation


def render(requirements, risk, critical, covered, waived, edition, notation):
    total = len(requirements)
    lines = [
        "# Specification coverage",
        "",
        f"FACET {edition} ([pinned edition](edition.json)).",
        "",
        f"{len(covered)} of {total} requirement entries map to named tests "
        f"({len(covered) * 100 // total}%); {len(waived)} waived.",
        "Mapping is not a conformance verdict. See [scope and verification](README.md).",
        "",
        f"All {len(critical)} applicable guard, I/O and evidence MUST / MUST NOT statements "
        "in §13.13, §13.14, §16.6, §17 and Appendix F have distinct named positive and negative cases. "
        "F.5 covers external Ed25519 signatures and local key discovery, not signing or key distribution.",
        "",
    ]
    for rid, req in notation.items():
        lines.extend([f"Notation only (not a waiver or test): §{req['section']} `{rid}`. "
                      "The RFC 2119 keyword legend is retained in the source inventory.", ""])
    chapters = defaultdict(set)
    for rid, req in requirements.items():
        chapters[req["section"].split(".")[0]].add(rid)
    groups = {category: {rid for rid in risk if risk[rid] == category} for category in CATEGORIES}
    for column, table in [("Risk class", groups), ("Chapter", chapters)]:
        lines.extend([f"| {column} | Total | Mapped | Waived | Unmapped |", "|---|---:|---:|---:|---:|"])
        for label, ids in table.items():
            if label.isdigit():
                label = f"§{label}"
            lines.append(f"| {label} | {len(ids)} | {len(ids & covered)} | {len(ids & waived)} "
                         f"| {len(ids - covered - waived)} |")
        lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=int, default=BASELINE, help="optionally raise the coverage floor")
    parser.add_argument("--markdown", type=Path, help="write the verified report to this path")
    parser.add_argument("--list-uncovered", action="store_true", help="print the risk-ordered backlog")
    parser.add_argument("--require-complete", action="store_true",
                        help="reject unmapped entries and any waiver for this release gate")
    parser.add_argument("--run-mapped", action="store_true", help="execute all mapped tests offline")
    args = parser.parse_args()

    def read(name):
        return json.loads((DOCS / name).read_text(encoding="utf-8"))

    try:
        edition = read("edition.json")["spec_version"]
        statements = read("requirements.json")["requirements"]
        requirements = {r["id"]: r for r in statements}
        if len(statements) != len(requirements):
            raise ValueError("Duplicate statement IDs")
        requirements, notation = split_notation(requirements)
        risk, critical = classify(requirements, read("risk.json"))
        covered, waived, mapped = validate(read("coverage.json"), risk, critical, max(BASELINE, args.baseline))
        if args.require_complete:
            missing = sorted(requirements.keys() - covered - waived)
            if missing or waived:
                raise ValueError(f"Incomplete release inventory: unmapped={missing}, waived={sorted(waived)}")
        if args.run_mapped:
            run_mapped(mapped)
    except (ValueError, OSError) as err:
        print(err)
        return 1

    report = render(requirements, risk, critical, covered, waived, edition, notation)
    print(report)
    if args.list_uncovered:
        print("Statements not covered by a named test or waiver:")
        for category in CATEGORIES:
            for rid, req in requirements.items():
                if risk[rid] == category and rid not in covered and rid not in waived:
                    section = req["section"]
                    print(f"[{category}] {rid}  {section} ({req['strength']}) {req['text']}")
    if args.markdown:
        args.markdown.write_text(report, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
