#!/usr/bin/env python3
"""Extract the normative statements of the specification into an inventory.

A requirement is a paragraph or bullet containing MUST / MUST NOT / SHOULD /
SHOULD NOT. Each entry records the chapter it belongs to and a content hash;
the hash is the identity, so renumbering a chapter or moving a paragraph does
not invalidate the coverage mapping that points at it.

Usage:
    python3 scripts/extract_requirements.py SPEC.md --out docs/conformance/requirements.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys

KEYWORDS = re.compile(r"\b(MUST NOT|MUST|SHOULD NOT|SHOULD)\b")
# Chapters that restate requirements rather than stating them: the change log is
# history, and Appendix E is a checklist derived from the body.
EXCLUDED_SECTIONS = ("21", "Appendix E")
HEADING = re.compile(r"^(#{2,4})\s+(.*)$")
# "## 11. Token Box Model", "### 16.2.6 Canonical identifier form"
SECTION_NUMBER = re.compile(r"^((?:\d+\.)*\d+|Appendix [A-Z])\.?\s+(.*)$")
FENCE = re.compile(r"^```")


def normalize(text: str) -> str:
    """Collapse whitespace so trivial re-wrapping does not change identity."""
    return " ".join(text.split())


# This sentence defines notation. Keep its ID for auditing, but it imposes
# no prohibition. Never match a prefix: appended obligations must count.
KEYWORD_LEGEND = "This document uses RFC 2119 keywords (**MUST**, **MUST NOT**, **SHOULD**, **MAY**)."


def strength(text: str) -> str:
    if "MUST NOT" in text:
        return "MUST NOT"
    if "MUST" in text:
        return "MUST"
    if "SHOULD NOT" in text:
        return "SHOULD NOT"
    return "SHOULD"


def extract(spec: str) -> list[dict]:
    """Walk the specification and emit one entry per normative statement.

    A statement ending in ":" is a lead-in: the list indented under it completes
    the requirement, so the two are recorded together rather than as a stub and
    a set of orphaned bullets.
    """
    section = "front-matter"
    title = ""
    in_fence = False
    requirements: list[dict] = []

    buffer: list[str] = []          # statement being assembled
    lead_indent: int | None = None  # indent of an open lead-in, if any

    def emit() -> None:
        nonlocal lead_indent
        lead_indent = None
        if not buffer:
            return
        text = normalize(" ".join(buffer))
        buffer.clear()
        if section.startswith(EXCLUDED_SECTIONS):
            return
        if not KEYWORDS.search(text):
            return
        requirements.append(
            {
                "id": hashlib.sha256(text.encode("utf-8")).hexdigest()[:16],
                "section": section,
                "section_title": title,
                "strength": "notation" if section == "2" and text == KEYWORD_LEGEND else strength(text),
                "text": text,
            }
        )

    for line in spec.splitlines():
        if FENCE.match(line.strip()):
            in_fence = not in_fence
            continue
        if in_fence:
            continue

        heading = HEADING.match(line)
        if heading:
            emit()
            numbered = SECTION_NUMBER.match(heading.group(2).strip())
            if numbered:
                section, title = numbered.group(1), numbered.group(2).strip()
            else:
                title = heading.group(2).strip()
            continue

        stripped = line.strip()
        indent = len(line) - len(line.lstrip())

        if not stripped:
            # A blank line ends a plain paragraph, but a lead-in may still be
            # followed by its list.
            if lead_indent is None:
                emit()
            continue

        is_bullet = stripped.startswith(("-", "*", "|"))
        content = stripped.lstrip("-*| ").strip() if is_bullet else stripped

        if is_bullet:
            if lead_indent is not None and indent > lead_indent:
                buffer.append(content)  # completes the open lead-in
                continue
            emit()
            buffer.append(content)
            if content.endswith(":") and KEYWORDS.search(content):
                lead_indent = indent  # this bullet opens a nested list
            else:
                emit()
            continue

        # A plain line closes any open lead-in and starts its own statement.
        if lead_indent is not None:
            emit()
        buffer.append(content)
        if content.endswith(":") and KEYWORDS.search(content):
            lead_indent = indent

    emit()
    return requirements


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("spec", help="path to the specification markdown")
    parser.add_argument("--out", required=True, help="path of the JSON inventory to write")
    args = parser.parse_args()

    spec = pathlib.Path(args.spec).read_text(encoding="utf-8")
    requirements = extract(spec)

    by_id: dict[str, dict] = {}
    duplicates = 0
    for req in requirements:
        if req["id"] in by_id:
            duplicates += 1
            continue
        by_id[req["id"]] = req

    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(
        json.dumps({"requirements": list(by_id.values())}, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )

    chapters: dict[str, int] = {}
    for req in by_id.values():
        chapter = req["section"].split(".")[0]
        chapters[chapter] = chapters.get(chapter, 0) + 1

    notation = sum(req["strength"] == "notation" for req in by_id.values())
    print(f"{len(by_id)} inventory entries: {len(by_id) - notation} requirements, "
          f"{notation} notation ({duplicates} duplicate statements collapsed) -> {out}")
    for chapter, count in sorted(chapters.items(), key=lambda kv: (len(kv[0]), kv[0])):
        print(f"  §{chapter:<12} {count:>3}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
