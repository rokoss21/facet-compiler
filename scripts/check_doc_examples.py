#!/usr/bin/env python3
"""Compile every ```facet block in the documentation.

Documentation that teaches invalid syntax is worse than no documentation: it is
what LLM assistants and newcomers copy first. This script builds every fenced
`facet` block with the reference compiler and fails when one does not compile.
It also checks rendered onboarding output in Pure mode, then runs local
@test examples in both modes with no provider or live tool handlers.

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
import shutil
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


def compiles(fct: str, block: str, base: str | None = None) -> tuple[bool, str]:
    with tempfile.TemporaryDirectory() as tmp:
        snippet = pathlib.Path(tmp) / "snippet.facet"
        snippet.write_text(block, encoding="utf-8")
        if base is not None:
            (snippet.parent / "base.facet").write_text(base, encoding="utf-8")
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


def snippet(page: str, heading: str, language: str = "facet") -> str:
    root = ALLOWLIST.parent.parent
    text = (root / "docs" / page).read_text(encoding="utf-8")
    section = text.split(heading, 1)[-1].split("\n## ", 1)[0]
    match = re.search(r"```" + language + r"\n(.*?)```", section, re.S)
    if heading not in text or not match:
        raise ValueError(f"Missing {language} example: {page}: {heading}")
    return match.group(1)


def check_outputs(fct: str) -> None:
    """Check rendered values, not just successful parsing of the examples."""
    def run(source: str, inputs=None, base=None, failure=None, field="messages"):
        with tempfile.TemporaryDirectory() as tmp:
            work = pathlib.Path(tmp)
            (work / "entry.facet").write_text(source, encoding="utf-8")
            if base is not None:
                (work / "base.facet").write_text(base, encoding="utf-8")
            args = [fct, "run", "--input", "entry.facet", "--pure"]
            if inputs is not None:
                (work / "input.json").write_text(json.dumps(inputs), encoding="utf-8")
                args.extend(["--runtime-input", "input.json"])
            result = subprocess.run(args, cwd=work, capture_output=True, text=True, timeout=30)
            if failure:
                if not result.returncode or failure not in result.stderr or result.stdout:
                    raise ValueError(f"Expected {failure} with no canonical output")
                return
            if result.returncode:
                raise ValueError(result.stderr)
            return json.loads(result.stdout)[field]

    def expect(label, actual, expected):
        if actual != expected:
            raise ValueError(f"{label}: expected {expected!r}, got {actual!r}")

    quick = "01-quickstart.md"
    tutorial = "02-tutorial.md"
    scenario = "16-production-scenario.md"
    start = run(snippet(quick, "## 2)"))
    expect("Quick Start", start, json.loads(snippet(quick, "## 3)", "json"))["messages"])
    expect("Transform", run(snippet(quick, "## 4)"))[-1]["content"], "what is facet?")
    source = snippet(quick, "## 5)")
    inputs = json.loads(snippet(quick, "## 5)", "json"))
    expect("Input", run(source, inputs)[-1]["content"], "Explain R-DAG in FACET")
    run(source, {"query": 42}, failure="F453")
    forward = run(snippet(tutorial, "## 2)"), json.loads(snippet(tutorial, "## 2)", "json")))
    expect("Forward references", json.loads(forward[-1]["content"]),
           {"label": "Question", "text": "What is FACET?"})
    merged = run(snippet(tutorial, "`main.facet`:"), base=snippet(tutorial, "`base.facet`:"))
    expect("Imported message", merged[0], {"role": "system", "content": "Base system message."})
    expect("Merged variables", json.loads(merged[1]["content"]), ["override", "new"])
    tools = run(snippet(tutorial, "## 8)"), field="tools")
    expect("Exposed tools", [tool["name"] for tool in tools], ["WeatherAPI.get_current"])
    compression = snippet("08-lenses.md", "### Choosing a layout strategy")
    expect("Compressed", run(compression)[0]["content"], "é")
    expect("Fits", run(compression.replace("budget: 2", "budget: 6"))[0]["content"], "1 é 2")
    run(compression.replace("[0-9]+", "ab"), failure="F452")
    label = run(snippet("08-lenses.md", "### Replacement in the review compiler"))
    expect("Preview replace", label[-1]["content"], "AX / BX")
    joined = snippet("08-lenses.md", "## Host extension names")
    expect("Preview join", run(joined)[0]["content"], "ONE TWO")
    run(joined.replace("x.fct.join", "join"), failure="F802")
    run(joined.replace('"two"', '2'), failure="F451")
    source = snippet(scenario, "# 16.")
    inputs = json.loads(snippet(scenario, "# 16.", "json"))
    expect("Support", json.loads(run(source, inputs)[-1]["content"]),
           {"tenant": "demo", "query": "where is order 42?"})
    expect("Default tenant", json.loads(run(source, {"query": " HELP "})[-1]["content"]),
           {"tenant": "default", "query": "help"})
    run(source, {"query": 42}, failure="F453")
    run(source, {"query": "a" * 12001}, failure="F901")
    examples = ALLOWLIST.parent.parent / "examples"
    rag = run((examples / "rag_pipeline.facet").read_text(encoding="utf-8"),
              json.loads((examples / "rag_pipeline.input.json").read_text(encoding="utf-8")))
    payload = json.loads(rag[-1]["content"])
    expect("RAG question", payload["query"], "how does policy guard work?")
    expect("RAG snippets", payload["snippets"], [
        "FACET compiles deterministic request context.",
        "R-DAG computes typed variables in topological order.",
        "Policy guard decisions are fail-closed in hypervisor mode.",
    ])


def check_tests(fct: str) -> None:
    """Exercise the documented mock and standalone tests with the CLI test runner."""
    weather = ALLOWLIST.parent.parent / "examples" / "policy_guard_test.facet"
    for name, source in (
        ("tutorial-test", snippet("02-tutorial.md", "## 9)")),
        ("test_example", snippet("09-testing.md", "## Example file")),
        ("policy_guard_test", weather.read_text(encoding="utf-8")),
    ):
        for mode in ("--pure", "--exec"):
            with tempfile.TemporaryDirectory() as tmp:
                entry = pathlib.Path(tmp) / f"{name}.facet"
                entry.write_text(source, encoding="utf-8")
                result = subprocess.run(
                    [fct, "test", "--input", entry.name, mode, "--output", "json"],
                    cwd=tmp, capture_output=True, text=True, timeout=30,
                )
            report = json.loads(result.stdout)
            test = report["tests"][0]
            denied = name == "policy_guard_test" and mode == "--pure"
            if denied:
                if not result.returncode or not (test["error"] or "").startswith("F801:"):
                    raise ValueError(f"{name} {mode}: expected F801")
            elif result.returncode or report["summary"]["passed"] != 1:
                raise ValueError(f"{name} {mode}: expected one passing test")
            if name == "policy_guard_test":
                events = json.loads(test["execution"])["provenance"]["events"]
                calls = [(e["name"], e["decision"]) for e in events if e["op"] == "tool_call"]
                if calls != [("WeatherAPI.get_current", "denied" if denied else "allowed")]:
                    raise ValueError(f"{name} {mode}: unexpected guard decisions {calls}")


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2

    fct = str(pathlib.Path(shutil.which(sys.argv[1]) or sys.argv[1]).resolve())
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
            base = None
            if path.name == "02-tutorial.md" and block.startswith('@import "base.facet"'):
                base = snippet("02-tutorial.md", "`base.facet`:")
            ok, err = compiles(fct, block, base)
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

    try:
        check_outputs(fct)
        check_tests(fct)
    except (ValueError, OSError, KeyError, IndexError, TypeError, subprocess.TimeoutExpired) as exc:
        print(f"FAIL rendered documentation example: {exc}")
        return 1
    print("verified Pure output, expected failures and local @test examples in both modes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
