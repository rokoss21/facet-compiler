"""Exercise RFC 0016 on the same edition and profile, without network access."""
from hashlib import sha256
import json
import os
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory

from facet_core import enforce_core_profile, merged_singleton, parse_document

ROOT = Path(__file__).resolve().parents[2]
SUITE = json.loads((ROOT / "tests/fixtures/portable_core.json").read_text(encoding="utf-8"))


def policy_version(edition):
    return "2" if edition == "2.2.0-alpha.12" else "1"


def compare_core(binary, path, case_id, error=None):
    outputs = []
    for command in ([binary, "core", "--input", path],
                    [sys.executable, Path(__file__).with_name("facet_core.py"), path]):
        proc = subprocess.run(command, cwd=path.parent, capture_output=True, timeout=30)
        if error:
            diagnostic = proc.stderr.removeprefix(b"Error: ")
            if proc.returncode != 1 or proc.stdout or not diagnostic.startswith(error.encode() + b":"):
                raise ValueError(f'{case_id}: expected {error}, got {proc}')
        else:
            if proc.returncode != 0:
                raise ValueError(f'{case_id}: {proc}')
            outputs.append(proc.stdout)
    if path.with_name("execution.json").exists():
        raise ValueError("Core wrote an execution artifact")
    if not outputs:
        return
    if outputs[0] != outputs[1]:
        raise ValueError(f'{case_id}: unequal canonical bytes {outputs}')
    return json.loads(outputs[0])


def check(binary, path, edition, case):
    prefix = f'@meta\n  facet_version: "{edition}"\n'
    source = prefix + case["source"]
    # Preserve intentional CRLF fixtures; text-mode writes on Windows add a second CR.
    path.write_bytes(source.encode("utf-8"))
    out = compare_core(binary, path, case["id"], case.get("error"))
    if "error" in case:
        return
    assert out["messages"] == case["messages"] and out["tools"] == [], case
    meta = out["metadata"]
    assert meta["profile"] == "core" and meta["mode"] == "pure"
    assert meta["facet_version"] == edition and meta["budget_units"] == case["budget"]
    assert meta["policy_version"] == policy_version(edition)
    if "policy_hash" in case:
        assert meta["policy_hash"] == case["policy_hash"], case["id"]
    if "resolved" in case or "@import" not in source:
        resolved = prefix + case.get("resolved", case["source"])
        assert meta["document_hash"] == "sha256:" + sha256(resolved.encode()).hexdigest(), case["id"]


def source_cases(binary, path, edition):
    # Compare each implementation to literal expected bytes, not only to its peer.
    message = {"role": "user", "content": "Caf\u00e9"}
    expected = '@user\n  content: "Caf\u00e9"\n'
    raw = '@user\r\n  content: "Cafe\u0301"'
    path.with_name("outer.facet").write_bytes(b'@import "leaf.facet"\r\n\r\n')
    for i, ending in enumerate(("", "\n", "\r\n\r\n")):
        path.with_name("leaf.facet").write_bytes((raw + ending).encode())
        for target in ("leaf.facet", "outer.facet"):
            check(binary, path, edition, {"id": f"import-{target}-{i}", "budget": 4096,
                  "source": f'@import "{target}"', "resolved": expected, "messages": [message]})
    for ending in ("\n", "\r\n", "\r"):
        check(binary, path, edition, {"id": f"normalized-{ending!r}", "budget": 4096,
              "messages": [message], "source": raw + ending, "resolved": expected})
        if not path.read_bytes().endswith((raw + ending).encode("utf-8")):
            raise ValueError("test fixture changed before normalization")
    check(binary, path, edition, {"id": "escaped-import", "budget": 4096, "messages": [message],
          "source": '@import "le\\u0061f.facet"\n', "resolved": expected})
    # Lists cannot be indexed by a Core message. Inspect the independent merge.
    keyed = ('@vars(key="id")\n  rows: [{id: "z", cfg: {n: 0, keep: true}}, {id: "b"}]\n'
             '@vars\n  rows: [{id: "z", cfg: {n: 1}}, {id: "a"}]\n')
    blocks, _ = parse_document(keyed, path.parent)
    enforce_core_profile(blocks)
    assert merged_singleton(blocks, "vars")["rows"] == [
        {"id": "z", "cfg": {"n": 1, "keep": True}}, {"id": "b"}, {"id": "a"}]
    check(binary, path, edition, {"id": "keyed", "source": keyed, "budget": 4096, "messages": []})
    for source, code in [
        ('@vars\n  name: 1\n@vars\n  "name": 2\n', "F452"),
        ('@vars\n  "name": 1\n@vars\n  name: 2\n', "F452"),
        ('@vars\n  invalid-key: 1\n', "F003"),
        ('@vars\n  a: 1.0e9999\n', "F003"),
        ('@user\n  content: "\\u0zz0"\n', "F003"),
        ('@user(when=@input(type="bool"))\n  content: "no"\n', "F003"),
        ('@user(when=[true])\n  content: "no"\n', "F003"),
        ('@vars\n  cfg: {a: [1,]}\n', "F003"),
        ('@user(id="\\u007b\\u007bx")\n  content: "no"\n', "F402"),
        ('@x_demo_log\n  title: "unsupported"\n', "F452"),
        ('@x.demo.log\n  title: "unsupported"\n', "F452"),
        ('@vars(key="id")\n  rows: [{other: "x"}]\n', "F452"),
    ]:
        check(binary, path, edition, {"id": source, "source": source, "error": code})


def policy_cases(binary, path, edition):
    # The expected envelope is literal, not generated from either merged AST.
    base = ('@policy\n  allow: [{id: "x", op: "message_emit", when: {all: [false]}}, '
            '{op: "message_emit", when: false}]\n  deny: [{id: "x", op: "message_emit", unless: false}]\n')
    path.with_name("rules.facet").write_bytes(base.encode("utf-8"))
    overlay = ('@policy\n  allow: [{id: "x", when: {all: [$flags.ready]}}, '
               '{op: "message_emit", when: false}, {id: "y", op: "message_emit"}]\n'
               '  deny: [{op: "message_emit", when: false}, {id: "x", unless: true}]\n')
    envelope = (b'{"policy":{"allow":[{"id":"x","op":"message_emit","when":{"all":["$flags.ready"]}},'
                b'{"op":"message_emit","when":false},{"op":"message_emit","when":false},'
                b'{"id":"y","op":"message_emit"}],"deny":[{"id":"x","op":"message_emit","unless":true},'
                b'{"op":"message_emit","when":false}]},"policy_version":"' + policy_version(edition).encode() + b'"}')
    for flag in ("true", "false"):
        variables = '@vars\n  flags: {ready: ' + flag + '}\n'
        check(binary, path, edition, {"id": "effective-policy-" + flag, "messages": [], "budget": 4096,
              "source": variables + '@import "rules.facet"\n' + overlay,
              "resolved": variables + base + overlay, "policy_hash": "sha256:" + sha256(envelope).hexdigest()})
    preview = edition in ("2.2.0-alpha.11", "2.2.0-alpha.12")
    cases = [
        ('{op: "lens_call", name: "llm_call"}', "F452" if preview else None),
        ('{op: "lens_call", name: "x.fct.llm_call"}', None if preview else "F452"),
        ('{op: "lens_call", name: "x.fct.*"}', None if preview else "F452"),
        ('{op: "lens_call", name: "x.fc.*"}', "F452"),
        ('{op: "lens_call", name: "x.Fct.join"}', "F452"),
        ('{op: "message_emit", when: {any: [true, $missing]}}', None),
        ('{op: "message_emit", unless: {all: [false, $flags.absent]}}', None),
        ('{op: "message_emit", when: $flags.absent}', "F405"),
        ('{op: "message_emit", when: {any: [false, $missing]}}', "F401"),
        ('{op: "message_emit", unless: $flags.name}', "F451"),
        ('{op: "message_emit", when: "yes"}', "F451"),
        ('{op: "message_emit", when: {all: []}}', "F452"),
        ('{op: "message_emit", unless: @input(type="bool")}', "F452"),
        ('{op: "message_emit", invalid: true}', "F452"),
        ('{op: "message_emit", id: null}', "F452"),
        ('{op: "message_emit", effect: ".*"}', "F452"),
        ('{op: "message_emit", effect: "x.*.*"}', "F452"),
    ]
    for rule, code in cases:
        source = '@vars\n  flags: {name: "Ada"}\n@policy\n  deny: [' + rule + ']\n'
        expected = {"error": code} if code else {"messages": [], "budget": 4096}
        check(binary, path, edition, {"id": rule, "source": source, **expected})
    bad = '@policy\n  deny: [{id: "x", op: "message_emit", when: {"not": false}}]\n'
    path.with_name("quoted.facet").write_bytes(bad.encode("utf-8"))
    invalid = [
        '@policy\n  defaults: {"message_emit": true}\n',
        '@policy\n  defaults:\n    "message_emit": true\n',
        '@policy\n  allow: [{"\\u006fp": "message_emit", op: "message_emit"}]\n',
        '@policy\n  allow:\n    - "op": "message_emit"\n',
        '@policy\n  deny:\n    - op: "message_emit"\n      "when": false\n',
        '@policy\n  deny: [{op: "message_emit", when: {any: [true, {"not": false}]}}]\n',
        '@import "quoted.facet"\n@policy\n  deny: [{id: "x", when: true}]\n',
        '@import "rules.facet"\n' + bad,
        '@vars\n  rows: [{"id": 1}]\n@vars\n  rows: []\n',
    ]
    for source in invalid:
        check(binary, path, edition, {"id": source, "source": source, "error": "F452"})
    check(binary, path, edition, {"id": "quoted-data", "budget": 4096,
          "source": '@meta\n  "op": "when"\n@vars\n  rows:\n    - "op: example"\n@user\n  content: "op: example"\n',
          "messages": [{"role": "user", "content": "op: example"}]})
    check(binary, path, edition, {"id": "bad-delimiter", "error": "F003",
          "source": '@vars\n  rows: {"id": 1,}\n'})
    return 4 + len(cases) + len(invalid)


def profile_cases(binary, path, edition):
    # §2.1.1: parse the full expression before applying the Core restriction.
    errors = [
        ('@import "../F803%private.facet"\n', "F601"),
        ('@import "https://invalid/%private"\n', "F601"),
        ('@vars\n  root: true\n  cfg: {nested: [$root]}\n', "F801"),
        ('@vars\n  cfg: {nested: ["x" |> trim() |> uppercase()]}\n', "F801"),
        ('@vars\n  cfg: {nested: ["x" |> x._Acme2.trim() |> trim()]}\n', "F801"),
        ('@vars\n  cfg: "x" |> x.demo()\n', "F003"),
        ('@vars\n  cfg: "x" |> a.b.trim()\n', "F003"),
        ('@vars\n  cfg: "x" |> x.demo.trim.extra()\n', "F003"),
        ('@x.demo\n  title: "bad"\n', "F003"),
        ('@x.demo.log.extra\n  title: "bad"\n', "F003"),
        ('@vars\n  cfg: ["x" |> replace(pattern=")", replacement="(")]\n', "F801"),
        ('@vars\n  cfg: {x: null |> default("x" |> trim())}\n', "F801"),
        ('@vars\n  cfg: @input(type="string", default=")") |> trim()\n', "F801"),
        ('@vars\n  value: "x" |>\n', "F003"),
        ('@vars\n  value: ["x" |> trim(]\n', "F003"),
        ('@vars\n  value: "x" |> trim\n', "F003"),
        ('@vars\n  cfg: {names: ["Ada"]}\n@user\n  content: $cfg.names.0\n', "F452"),
        ('@meta\n  "x.\\u0000": null\n', "F452"),
        ('@meta\n  "x.\\u001f": true\n', "F452"),
        ('@meta\n  "x.\\u007f": 1\n', "F452"),
        ('@meta\n  tags: ["x"]\n', "F452"),
        ('@vars\n  x: true\n@meta\n  tag: $x\n', "F452"),
        ('@context\n  budget: true\n', "F452"),
        ('@context\n  budget: -1\n', "F452"),
        ('@context\n  budget: 1' + '0' * 320 + '\n', "F003"),
        ('@context\n  budget: "2"\n', "F452"),
        ('@context\n  defaults: {priority: 1}\n', "F452"),
        ('@context\n  budget: 1\n  defaults: {shrink: false}\n', "F452"),
        ('@context\n  budget: 1\n  defaults: {min: 0.5}\n', "F452"),
        ('@context\n  budget: 1\n  documents: []\n', "F452"),
        ('@policy\n  deny: [{op: "lens_call", name: "trim", when: 1}]\n', "F451"),
    ]
    for source, code in errors:
        check(binary, path, edition, {"id": source, "source": source, "error": code})
    check(binary, path, edition, {"id": "literal-gate", "budget": 0,
          "source": ('@meta\n  "x.host.\\u00e9": 2\n@context\n  budget: 0\n'
                     '  defaults: {priority: 10, min: 0, grow: 0.0, shrink: 0}\n'
                     '@vars\n  flags: {show: false}\n@system(when=$flags.show)\n  content: "skip"\n'
                     '@user\n  content: ""\n@assistant\n  content: "ok"\n'),
          "messages": [{"role": "user", "content": ""}, {"role": "assistant", "content": "ok"}]})
    envelope = b'{"policy":{"deny":[{"name":"trim","op":"lens_call"},{"op":"message_emit"}]},"policy_version":"' + policy_version(edition).encode() + b'"}'
    check(binary, path, edition, {"id": "policy-without-runtime", "budget": 4096,
          "source": ('@policy\n  deny: [{op: "lens_call", name: "trim"}, {op: "message_emit"}]\n'
                     '@user\n  content: "ok"\n'),
          "messages": [{"role": "user", "content": "ok"}],
          "policy_hash": "sha256:" + sha256(envelope).hexdigest()})
    return len(errors) + 2


def canonical_stdout(binary, path, edition):
    # Adjacent integer IDs must not collapse when converted to binary64 for JCS.
    keyed = ('@vars(key="id")\n  rows: [{id: 9007199254740992}]\n'
             '@vars\n  rows: [{id: 9007199254740993}]\n')
    blocks, _ = parse_document(keyed, path.parent)
    rows = merged_singleton(blocks, "vars")["rows"]
    if [row["id"] for row in rows] != [9007199254740992, 9007199254740993]:
        raise ValueError("serialized number used as a keyed merge identity")
    source = (f'@meta\n  facet_version: "{edition}"\n@context\n  budget: 100\n'
              '@user\n  content: "Caf\u00e9\\n\\u000f"\n')
    path.write_bytes(source.encode("utf-8"))
    digest = sha256(source.encode("utf-8")).hexdigest()
    for profile, command in [
        ("core", [binary, "core", "--input", path]),
        ("core", [sys.executable, Path(__file__).with_name("facet_core.py"), path]),
        ("hypervisor", [binary, "run", "--input", path, "--pure", "--format", "json"]),
    ]:
        expected = ('{"messages":[{"content":"Caf\u00e9\\n\\u000f","role":"user"}],'
                    '"metadata":{"budget_units":100,"document_hash":"sha256:' + digest +
                    '","facet_version":"' + edition + '","host_profile_id":"local.default.v1",'
                    '"mode":"pure","policy_hash":null,"policy_version":"' + policy_version(edition) + '","profile":"' + profile +
                    '","target_provider_id":"unknown-provider"},"tools":[]}\n')
        result = subprocess.run(command, cwd=path.parent, capture_output=True, timeout=10,
                                env={**os.environ, "PYTHONIOENCODING": "ascii"})
        if result.returncode or result.stdout != expected.encode("utf-8"):
            raise ValueError(f"unexpected canonical request: {result!r}")


def main(binary, edition):
    binary = Path(binary).resolve()
    with TemporaryDirectory() as temp:
        path = Path(temp) / "entry.facet"
        for case in SUITE["cases"]:
            check(binary, path, edition, case)
        for path_ref, error in [("cfg.missing", "F405"), ("cfg.text", "F451"), ("cfg.0", "F452")]:
            check(binary, path, edition, {"id": path_ref, "error": error, "source":
                  '@vars\n  cfg: {text: "ok"}\n@user(when=$' + path_ref + ')\n  content: "ok"\n'})
        source_cases(binary, path, edition)
        policy_count = policy_cases(binary, path, edition)
        profile_count = profile_cases(binary, path, edition)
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
        canonical_stdout(binary, path, edition)
    print(f'{edition}: {len(SUITE["cases"])} Core vectors, 3 path checks, 23 source cases, {policy_count} policy cases, {profile_count} profile cases, 3 examples and exact UTF-8 output agreed')


if __name__ == "__main__":
    for version in (SUITE["edition"], "2.2.0-alpha.11", "2.2.0-alpha.12"):
        main(sys.argv[1], version)
