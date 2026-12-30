"""Independent §11 string-layout checks. Not a second Hypervisor implementation."""
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unicodedata


def units(text):
    nfc = unicodedata.normalize("NFC", text)
    return len(nfc.replace("\r\n", "\n").replace("\r", "\n").encode("utf-8"))


def check(binary, directory, edition, text, floor, remaining):
    # One critical byte and one flexible section. Enumerate legal prefixes
    # independently of Rust's allocation and truncation code.
    budget = 1 + remaining
    prefix = f'@meta\n  facet_version: "{edition}"\n' if edition else ""
    source = (prefix + f'@context\n  budget: {budget}\n@system\n  content: "!"\n'
              f'@user\n  content: {json.dumps(text, ensure_ascii=False)}\n  min: {floor}\n  shrink: 1\n')
    (directory / "entry.facet").write_text(source, encoding="utf-8")
    result = subprocess.run([binary, "run", "--input", "entry.facet", "--pure"],
                            cwd=directory, check=True, capture_output=True, timeout=10)
    out = json.loads(result.stdout)
    expected = [{"role": "system", "content": "!"}]
    minimum = min(floor, units(text))
    for end in range(len(text), -1, -1):
        if minimum <= units(text[:end]) <= remaining:
            expected.append({"role": "user", "content": text[:end]})
            break
    if out["messages"] != expected or out["metadata"]["budget_units"] != budget:
        raise ValueError((edition, text, floor, remaining, expected, out["messages"]))


if __name__ == "__main__":
    executable = Path(sys.argv[1]).resolve()
    cases = [("ab", 1, 1), ("ab", 3, 1), ("", 0, 0), ("\u00e9", 0, 1),
             ("\u00e9", 1, 1), ("a\u20acb", 1, 3), ("\U00010348x", 1, 4),
             ("x\r\ny", 0, 2), ("x\r\ny", 0, 3)]
    for version in (None, "2.2.0-alpha.11", "2.2.0-alpha.12"):
        for case in cases:
            with TemporaryDirectory() as tmp:
                check(executable, Path(tmp), version, *case)
        print(f"{version or 'default'}: {len(cases)} UTF-8 layout checks passed")
