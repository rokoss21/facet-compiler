#!/usr/bin/env python3
"""Check examples/spec against both Core implementations and Hypervisor Pure.

Run: python3 conformance/second_impl/cross_check.py ./target/release/facet-fct examples/spec
"""
from __future__ import annotations

import json
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory

from check_portable_core import compare_core
from facet_core import ALPHA10_VERSION, ALPHA11_VERSION, FACET_VERSION, PREVIEW_VERSION, FacetError, compile_file

# SHA-256 over the original resolved 2.1.3 sources, including imported lines.
HASHES = {
    "01_minimal": "311ee309418f833f82f002d30a87155f8f46a789948744da22d4ffacf217c15e",
    "05_imports_merge": "3bd041eeca7734ded988b83da42d49ef08d405241a2923ec0ab79e6ed3b91a00",
    "10_layout_budget": "0ff53f88d278d8769f180e2fc8bec387a4723ae6d58424a88b2588d0b49de778",
}
HYPERVISOR_ONLY = {
    "02_vars_types_pipelines", "03_input_runtime", "04_when_gating",
    "06_interfaces_policy", "07_policy_conditions", "08_test_suite",
    "09_multimodal_content", "11_pure_mode_expected_f803", "12_exec_mode_expected_f454",
}


def expected_messages(name, profile):
    if name == "01_minimal":
        return [
            {"role": "system", "content": "You are a helpful assistant."},
            {"role": "user", "content": "Hello from FACET spec example 01."},
        ]
    if name == "05_imports_merge":
        return [
            {"role": "system", "content": "System from base import"},
            {"role": "system", "content": "System from override import"},
            {"role": "user", "content": "override value"},
        ]
    if name != "10_layout_budget":
        raise ValueError(f"missing example expectation: {name}")
    # §11: only Hypervisor packs. The lower-priority system text shrinks first.
    system = "This is a long system section that can be compressed or truncated if required by the layout budget."
    user = "Critical user section"
    assistant = "Flexible assistant section that may be truncated or dropped first."
    if profile == "hypervisor":
        system = system[:120 - len(user) - len(assistant)]  # All three strings are ASCII.
    return [
        {"role": "system", "content": system},
        {"role": "user", "content": user},
        {"role": "assistant", "content": assistant},
    ]


def check_profiles(binary, path, edition, core):
    proc = subprocess.run([binary, "run", "--input", path, "--pure", "--format", "json"],
                          cwd=path.parent, capture_output=True, check=True, timeout=10)
    hypervisor = json.loads(proc.stdout)
    digest = core["metadata"]["document_hash"]
    if edition == FACET_VERSION:
        digest = "sha256:" + HASHES[path.stem]
    for profile, actual in (("core", core), ("hypervisor", hypervisor)):
        expected = {
            "metadata": {
                "facet_version": edition, "profile": profile, "mode": "pure",
                "host_profile_id": "local.default.v1", "target_provider_id": "unknown-provider",
                "document_hash": digest, "policy_hash": None, "policy_version": "2" if edition == PREVIEW_VERSION else "1",
                "budget_units": 120 if path.stem == "10_layout_budget" else 32000,
            },
            "messages": expected_messages(path.stem, profile),
            "tools": [],
        }
        if actual != expected:
            raise ValueError(f"{path.name} {edition} {profile}: expected {expected}, got {actual}")


def check_corpus(binary, corpus, edition):
    sources = {p.stem: p for p in corpus.glob("*.facet")}
    unclassified = sources.keys() ^ (HASHES.keys() | HYPERVISOR_ONLY)
    if unclassified:
        raise ValueError(f"missing or unclassified examples: {sorted(unclassified)}")
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        copytree(corpus / "imports", root / "imports")
        for name, source in sorted(sources.items()):
            path = root / source.name
            if edition == FACET_VERSION:
                path.write_bytes(source.read_bytes())
                try:
                    core = compile_file(path)
                except FacetError as error:
                    if name in HYPERVISOR_ONLY and error.code == "F801":
                        continue
                    raise
                if name in HYPERVISOR_ONLY:
                    raise ValueError(f"{name}: expected Python Core to reject with F801")
            else:
                prefix = f'@meta\n  facet_version: "{edition}"\n'
                path.write_bytes(prefix.encode() + source.read_bytes())
                error = "F801" if name in HYPERVISOR_ONLY else None
                core = compare_core(binary, path, name, error)
                if error:
                    continue
            check_profiles(binary, path, edition, core)
            path.with_name("execution.json").unlink()
    if edition == FACET_VERSION:
        print(f"{edition}: {len(HASHES)} profile checks passed, {len(HYPERVISOR_ONLY)} Python Core F801")
    else:
        print(f"{edition}: {len(HASHES)} identical Core requests, {len(HYPERVISOR_ONLY)} matching F801")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    for version in (FACET_VERSION, ALPHA10_VERSION, ALPHA11_VERSION, PREVIEW_VERSION):
        check_corpus(Path(sys.argv[1]).resolve(), Path(sys.argv[2]), version)
