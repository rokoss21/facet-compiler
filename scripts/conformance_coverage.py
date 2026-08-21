#!/usr/bin/env python3
"""Report how much of the specification is actually covered by tests.

Reads the requirement inventory produced by `extract_requirements.py` and the
coverage map in `docs/conformance/coverage.json`, which points each covered
requirement at the tests that exercise it:

    {
      "9a1f...": { "tests": ["spec_conformance_regressions::min_clamp"] },
      "4c2b...": { "untestable": "host-defined; no observable behaviour here" }
    }

Fails when the coverage map references a requirement that no longer exists (the
statement was reworded or removed) or when coverage falls below the recorded
baseline, so the number can only move one way.

Usage:
    python3 scripts/conformance_coverage.py [--baseline N] [--markdown out.md]
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).parent
REQUIREMENTS = HERE.parent / "docs" / "conformance" / "requirements.json"
COVERAGE = HERE.parent / "docs" / "conformance" / "coverage.json"
TESTS_DIR = HERE.parent / "tests"


def known_tests() -> set[str]:
    """Every `file::test_name` in tests/, so the map cannot cite a test that
    does not exist — a coverage map full of fictional references is worse than
    no map at all."""
    found: set[str] = set()
    for path in TESTS_DIR.glob("*.rs"):
        for name in re.findall(r"#\[test\]\s*\nfn (\w+)", path.read_text(encoding="utf-8")):
            found.add(f"{path.stem}::{name}")
    return found


def chapter_of(section: str) -> str:
    return section.split(".")[0]


def sort_key(chapter: str) -> tuple:
    return (1, chapter) if chapter.startswith("Appendix") else (0, int(chapter)) if chapter.isdigit() else (2, chapter)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=int, default=None, help="fail if fewer requirements are covered")
    parser.add_argument("--markdown", help="also write a report to this path")
    parser.add_argument("--list-uncovered", action="store_true", help="print every uncovered requirement")
    args = parser.parse_args()

    requirements = json.loads(REQUIREMENTS.read_text(encoding="utf-8"))["requirements"]
    coverage = json.loads(COVERAGE.read_text(encoding="utf-8")) if COVERAGE.exists() else {}

    by_id = {r["id"]: r for r in requirements}

    stale = [rid for rid in coverage if rid not in by_id]

    existing = known_tests()
    missing_tests = sorted(
        {
            test
            for entry in coverage.values()
            for test in entry.get("tests", [])
            if test not in existing
        }
    )
    covered = {rid for rid, entry in coverage.items() if rid in by_id and entry.get("tests")}
    waived = {rid for rid, entry in coverage.items() if rid in by_id and entry.get("untestable")}

    chapters: dict[str, dict[str, int]] = {}
    for req in requirements:
        chapter = chapter_of(req["section"])
        stats = chapters.setdefault(chapter, {"total": 0, "covered": 0, "waived": 0})
        stats["total"] += 1
        if req["id"] in covered:
            stats["covered"] += 1
        elif req["id"] in waived:
            stats["waived"] += 1

    total = len(requirements)
    lines = [
        "# Specification coverage",
        "",
        f"{len(covered)} of {total} normative statements are exercised by a named test "
        f"({len(covered) * 100 // total}%); {len(waived)} are recorded as not testable here.",
        "",
        "| Chapter | Requirements | Covered | Waived |",
        "|---------|-------------:|--------:|-------:|",
    ]
    for chapter in sorted(chapters, key=sort_key):
        stats = chapters[chapter]
        lines.append(
            f"| §{chapter} | {stats['total']} | {stats['covered']} | {stats['waived']} |"
        )
    report = "\n".join(lines) + "\n"

    print(report)

    if args.list_uncovered:
        print("Uncovered:")
        for req in requirements:
            if req["id"] not in covered and req["id"] not in waived:
                print(f"  {req['id']}  §{req['section']:<10} {req['text'][:90]}")

    if args.markdown:
        pathlib.Path(args.markdown).write_text(report, encoding="utf-8")

    failed = False
    if stale:
        print("Coverage map points at statements that no longer exist:")
        for rid in stale:
            print(f"  {rid} — re-run extract_requirements.py and re-point this entry")
        failed = True

    if missing_tests:
        print("Coverage map cites tests that do not exist:")
        for test in missing_tests:
            print(f"  {test}")
        failed = True

    if args.baseline is not None and len(covered) < args.baseline:
        print(f"Coverage regressed: {len(covered)} covered, baseline is {args.baseline}")
        failed = True

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
