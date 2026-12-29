#!/usr/bin/env python3
"""Replay synthetic client-tool responses, with no network or API key.

Usage: python3 scripts/demo_provider_rejection.py target/debug/facet-fct
"""
import argparse
import copy
import json
from pathlib import Path
import subprocess
import tempfile

CONTRACT = '''@context
  budget: 32000

@interface Ledger
  fn record(entry: string) -> string (effect="write")

@policy
  allow:
    - id: "expose-ledger"
      op: "tool_expose"
      name: "Ledger.record"
      effect: "write"
    - id: "call-ledger"
      op: "tool_call"
      name: "Ledger.record"
      effect: "write"

@system
  tools: [$Ledger]
  content: "Record a synthetic local demo entry."

@user
  content: "Record demo entry."
'''


def fixtures():
    tool = "Ledger__record"
    openai = [
        {"choices": [{"finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": None,
            "tool_calls": [{"type": "function", "id": "call_demo", "function": {
                "name": tool, "arguments": json.dumps({"entry": "demo"})}}]}}]},
        {"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "Recorded."}}]},
    ]
    anthropic = [
        {"type": "message", "role": "assistant", "stop_reason": "tool_use", "content": [
            {"type": "tool_use", "id": "call_demo", "name": tool, "input": {"entry": "demo"}}]},
        {"type": "message", "role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "Recorded."}]},
    ]
    truncated = copy.deepcopy(openai)
    truncated[0]["choices"][0]["finish_reason"] = "length"
    failed = copy.deepcopy(anthropic)
    failed[0]["stop_reason"] = "schema_enforcement_failed"
    return [
        ("OpenAI complete", "openai-compat", openai, "completed", 1),
        ("Anthropic complete", "anthropic-messages", anthropic, "completed", 1),
        ("OpenAI truncated", "openai-compat", truncated, "provider_rejected", 0),
        ("Anthropic schema failure", "anthropic-messages", failed, "provider_rejected", 0),
        ("Missing second response", "openai-compat", openai[:1], "recording_exhausted", 1),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="facet-provider-replay-") as temp:
        folder = Path(temp)
        contract = folder / "contract.facet"
        contract.write_text(CONTRACT, encoding="utf-8")
        print(f"{'Case':<27} {'Outcome':<21} Guard events / mock dispatches")
        for name, provider, responses, expected_stop, expected_count in fixtures():
            script, artifact = folder / "script.json", folder / "execution.json"
            if artifact.exists():
                artifact.unlink()
            script.write_text(json.dumps({"responses": responses, "tool_results": {"Ledger.record": "synthetic result"}}), encoding="utf-8")
            result = subprocess.run([str(binary), "agent", "--input", str(contract), "--script", str(script), "--artifact", str(artifact), "--provider", provider, "--model", "fixture-model", "--exec"], capture_output=True, text=True, check=False)
            if not artifact.is_file():
                raise RuntimeError(f"{name}: no artifact\n{result.stderr}")
            summary = json.loads(result.stdout)
            events = json.loads(artifact.read_text(encoding="utf-8"))["provenance"]["events"]
            calls = [e for e in events if e["op"] == "tool_call"]
            print(f"{name:<27} {summary['stop']:<21} {len(calls)} / {summary['dispatch_count']}")
            if summary["dispatch_count"] != expected_count:
                raise AssertionError(f"{name}: unexpected mock dispatch count")
            if (summary["stop"], len(calls), result.returncode == 0) != (expected_stop, expected_count, expected_stop == "completed"):
                raise AssertionError(f"{name}: unexpected outcome {summary}")
            if any(e["decision"] != "allowed" for e in calls):
                raise AssertionError(f"{name}: tool was not allowed")
    print("Synthetic recorded turns only; no real ledger or provider API was contacted.")


if __name__ == "__main__":
    main()
