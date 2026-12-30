"""Exercise RFC 0016 on the same edition and profile, without network access."""
from hashlib import sha256
import json
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
SUITE = json.loads((ROOT / "tests/fixtures/portable_core.json").read_text(encoding="utf-8"))



def check(binary, path, edition, case):
    source = f'@meta\n  facet_version: "{edition}"\n' + case["source"]
    path.write_text(source, encoding="utf-8")
    outputs = []
    for command in ([binary, "core", "--input", path],
                    [sys.executable, Path(__file__).with_name("facet_core.py"), path]):
        proc = subprocess.run(command, cwd=path.parent, capture_output=True, timeout=10)
        if "error" in case:
            if proc.returncode != 1 or proc.stdout or case["error"].encode() not in proc.stderr:
                raise ValueError(f'{case["id"]}: expected {case["error"]}, got {proc}')
        else:
            if proc.returncode != 0:
                raise ValueError(f'{case["id"]}: {proc}')
            outputs.append(proc.stdout)
    if path.with_name("execution.json").exists():
        raise ValueError("Core wrote an execution artifact")
    if not outputs:
        return
    if outputs[0] != outputs[1]:
        raise ValueError(f'{case["id"]}: unequal canonical bytes {outputs}')
    out = json.loads(outputs[0])
    assert out["messages"] == case["messages"] and out["tools"] == [], case
    meta = out["metadata"]
    assert meta["profile"] == "core" and meta["mode"] == "pure"
    assert meta["facet_version"] == edition and meta["budget_units"] == case["budget"]
    if "@import" not in source:
        assert meta["document_hash"] == "sha256:" + sha256(source.encode()).hexdigest()


def main(binary, edition):
    binary = Path(binary).resolve()
    with TemporaryDirectory() as temp:
        path = Path(temp) / "entry.facet"
        for case in SUITE["cases"]:
            check(binary, path, edition, case)
        for path_ref, error in [("cfg.missing", "F405"), ("cfg.text", "F451"), ("cfg.0", "F452")]:
            check(binary, path, edition, {"id": path_ref, "error": error, "source":
                  '@vars\n  cfg: {text: "ok"}\n@user(when=$' + path_ref + ')\n  content: "ok"\n'})
        examples = ROOT / "examples/spec"
        copytree(examples / "imports", path.with_name("imports"))
        for name, expected in [
            ("05_imports_merge", {"budget": 32000, "messages": [
                {"role": "system", "content": "System from base import"},
                {"role": "system", "content": "System from override import"},
                {"role": "user", "content": "override value"},
            ]}),
            ("10_layout_budget", {"budget": 120, "messages": []}),
            ("09_multimodal_content", {"error": "F801"}),
        ]:
            source = (examples / f"{name}.facet").read_text(encoding="utf-8")
            if name == "10_layout_budget":
                texts = [json.loads(line.split(": ", 1)[1]) for line in source.splitlines()
                         if line.startswith("  content: ")]
                expected["messages"] = [{"role": role, "content": text}
                                        for role, text in zip(("system", "user", "assistant"), texts, strict=True)]
            check(binary, path, edition, {"id": name, "source": source, **expected})
            if name != "05_imports_merge":
                hyper = subprocess.run([binary, "run", "--input", path, "--pure"],
                                       cwd=temp, check=True, capture_output=True, timeout=10)
                out = json.loads(hyper.stdout)
                assert out["metadata"]["profile"] == "hypervisor"
                if name == "10_layout_budget":
                    assert out["metadata"]["budget_units"] == 120
                    assert sum(len(m["content"].encode()) for m in out["messages"]) <= 120
                    assert out["messages"] != expected["messages"]
                else:
                    assert [m["content"][1]["type"] for m in out["messages"]] == ["image", "audio"]
                path.with_name("execution.json").unlink()
    print(f'{edition}: {len(SUITE["cases"])} Core vectors, 3 path checks and 3 examples agreed')


if __name__ == "__main__":
    for version in (SUITE["edition"], "2.2.0-alpha.11"):
        main(sys.argv[1], version)
