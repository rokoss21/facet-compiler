"""Exercise §2.3 on the common subset, not the Hypervisor tool runtime."""

from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

from facet_core import FacetError, compile_file

MESSAGE = '@user\n  content: "stock"\n'
PREVIEW = '@meta\n  facet_version: "2.2.0-alpha.1"\n'
IMPORT = '@import "module.facet"\n'


def check(binary, path, source, module, expected):
    path.write_text(source, encoding="utf-8")
    path.with_name("module.facet").write_text(module, encoding="utf-8")
    try:
        second = compile_file(path)
    except FacetError as error:
        if error.code != expected:
            raise
        second = None
    proc = subprocess.run(
        [binary, "run", "--input", path, "--pure", "--format", "json"],
        cwd=path.parent, capture_output=True, text=True, check=False,
    )
    if expected == "F452":
        primary = re.search(r"^Error: (?:(?:Parse|Resolution|Validation) error: )?(F[0-9]{3}):",
                            proc.stderr, re.MULTILINE)
        if (proc.returncode != 1 or proc.stdout or second is not None
                or not primary or primary.group(1) != expected):
            raise ValueError(f"expected rejection: {source!r}: {proc}")
        return
    proc.check_returncode()
    rust = json.loads(proc.stdout)
    expanded = source.replace(IMPORT, module)
    document_hash = "sha256:" + sha256(expanded.encode("utf-8")).hexdigest()
    for request in [rust, second]:
        meta = request["metadata"]
        if (meta["facet_version"], meta["policy_version"], meta["document_hash"]) != (
            expected, "2" if expected == "2.2.0-alpha.12" else "1", document_hash
        ):
            raise ValueError(f"wrong edition or source identity for {source!r}: {meta}")
    # These text-only cases fit the budget, so only the profile differs.
    if rust["metadata"]["profile"] != "hypervisor" or second["metadata"]["profile"] != "core":
        raise ValueError("unexpected profile")
    if rust != {**second, "metadata": {**second["metadata"], "profile": "hypervisor"}}:
        raise ValueError(f"edition mismatch: {rust!r} vs {second!r}")


def main(binary):
    cases = [
        (MESSAGE, "", "2.1.3"),
        ('@meta\n  version: "2.2.0-alpha.1"\n' + MESSAGE, "", "2.1.3"),
        ('@meta\n  facet_version: "2.1.3"\n' + MESSAGE, "", "2.1.3"),
        (PREVIEW + MESSAGE, "", "2.2.0-alpha.1"),
        (PREVIEW.replace("alpha.1", "alpha.2") + MESSAGE, "", "2.2.0-alpha.2"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.2"), MESSAGE, "2.2.0-alpha.2"),
        (PREVIEW.replace("alpha.1", "alpha.2") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.3") + MESSAGE, "", "2.2.0-alpha.3"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.3"), MESSAGE, "2.2.0-alpha.3"),
        (PREVIEW.replace("alpha.1", "alpha.3") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.4") + MESSAGE, "", "2.2.0-alpha.4"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.4"), MESSAGE, "2.2.0-alpha.4"),
        (PREVIEW.replace("alpha.1", "alpha.4") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.5") + MESSAGE, "", "2.2.0-alpha.5"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.5"), MESSAGE, "2.2.0-alpha.5"),
        (PREVIEW.replace("alpha.1", "alpha.5") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.6") + MESSAGE, "", "2.2.0-alpha.6"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.6"), MESSAGE, "2.2.0-alpha.6"),
        (PREVIEW.replace("alpha.1", "alpha.6") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.7") + MESSAGE, "", "2.2.0-alpha.7"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.7"), MESSAGE, "2.2.0-alpha.7"),
        (PREVIEW.replace("alpha.1", "alpha.7") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.8") + MESSAGE, "", "2.2.0-alpha.8"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.8"), MESSAGE, "2.2.0-alpha.8"),
        (PREVIEW.replace("alpha.1", "alpha.8") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.9") + MESSAGE, "", "2.2.0-alpha.9"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.9"), MESSAGE, "2.2.0-alpha.9"),
        (PREVIEW.replace("alpha.1", "alpha.9") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.10") + MESSAGE, "", "2.2.0-alpha.10"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.10"), MESSAGE, "2.2.0-alpha.10"),
        (PREVIEW.replace("alpha.1", "alpha.10") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.11") + MESSAGE, "", "2.2.0-alpha.11"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.11"), MESSAGE, "2.2.0-alpha.11"),
        (PREVIEW.replace("alpha.1", "alpha.11") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW.replace("alpha.1", "alpha.12") + MESSAGE, "", "2.2.0-alpha.12"),
        (IMPORT + PREVIEW.replace("alpha.1", "alpha.12"), MESSAGE, "2.2.0-alpha.12"),
        (PREVIEW.replace("alpha.1", "alpha.12") + IMPORT, PREVIEW + MESSAGE, "F452"),
        (IMPORT + PREVIEW, MESSAGE, "2.2.0-alpha.1"),
        (IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW + IMPORT, PREVIEW + MESSAGE, "F452"),
        (PREVIEW + PREVIEW, "", "F452"),
        (PREVIEW + '  "facet_version": "2.1.3"\n', "", "F452"),
        ("@meta\n  facet_version: true\n", "", "F452"),
        ('@meta\n  facet_version: "next"\n', "", "F452"),
    ]
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "entry.facet"
        for case in cases:
            check(binary, path, *case)
        vectors = Path(__file__).resolve().parents[2] / "tests/fixtures/interface_constraints.json"
        path.write_text(json.loads(vectors.read_text(encoding="utf-8"))["source"], encoding="utf-8")
        try:
            compile_file(path)
        except FacetError as error:
            if error.code != "F801":
                raise
        else:
            raise ValueError("Core accepted the Hypervisor-only RFC 0007 signature")
    print(f"{len(cases)} edition cases agreed; RFC 0007 rejected by Core (F801)")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
