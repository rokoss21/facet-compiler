"""Offline gates for the local wheel builder; no import of the installed SDK."""
import base64
import csv
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import audit_builder
import build_wheel as wheel


def fixture():
    def crate(name, version):
        return {"name": name, "version": version, "bom-ref": f"path+file:///home/dev/{name}",
                "purl": f"pkg:cargo/{name}@{version}?download_url=file://../{name}"}

    root = crate("facet-runtime", "0.2.0-alpha.12")
    compiler = crate("facet-compiler", root["version"])
    pyo3 = {"name": "pyo3", "version": "0.29.3", "bom-ref": "registry+pyo3"}
    return {
        "bomFormat": "CycloneDX", "specVersion": "1.5",
        "metadata": {"component": root}, "components": [compiler, pyo3],
        "dependencies": [{"ref": root["bom-ref"], "dependsOn": [compiler["bom-ref"], pyo3["bom-ref"]]},
                         {"ref": compiler["bom-ref"]}, {"ref": pyo3["bom-ref"]}],
    }


class Packaging(unittest.TestCase):
    def test_graph_keeps_registry_ids_edges_and_versions(self):
        bom = json.loads(wheel.portable_bom(fixture()))
        root = bom["metadata"]["component"]
        compiler, pyo3 = bom["components"]
        self.assertEqual(root["bom-ref"], "workspace:facet-runtime@0.2.0-alpha.12")
        self.assertEqual(compiler["purl"], "pkg:cargo/facet-compiler@0.2.0-alpha.12")
        self.assertEqual(pyo3, fixture()["components"][1])
        self.assertEqual(bom["dependencies"][0], {
            "ref": root["bom-ref"], "dependsOn": [compiler["bom-ref"], "registry+pyo3"]})

    def test_graph_rejects_drift_missing_or_ambiguous_refs(self):
        for change in (
            lambda b: b.update(specVersion="1.4"),
            lambda b: b["components"][0].update(version="1.2.3"),
            lambda b: b["components"].append(b["components"][0].copy()),
            lambda b: b["dependencies"].pop(),
            lambda b: b["dependencies"][0]["dependsOn"].append("unknown"),
        ):
            bom = fixture()
            change(bom)
            with self.assertRaises((ValueError, KeyError)):
                wheel.portable_bom(bom)

    def test_record_and_leaks(self):
        with tempfile.TemporaryDirectory() as work:
            raw = Path(work) / "raw.whl"
            out = Path(work) / "result.whl"
            index = "demo.dist-info/RECORD"
            for data in (b"/home/user/secret", b"/Users/user", b"/build/demo", b"tampered", b"ok"):
                files = {"demo.so": data, "demo" + wheel.SBOM: json.dumps(fixture()).encode()}
                with ZipFile(raw, "w") as archive:
                    for name, value in files.items():
                        archive.writestr(name, value)
                    archive.writestr(index, b"" if data == b"tampered" else wheel.record(files, index))
                if data != b"ok":
                    message = "invalid input RECORD" if data == b"tampered" else "wheel extension"
                    with self.assertRaisesRegex(ValueError, message) as error:
                        wheel.package(raw, out, ["/build/demo"])
                    self.assertNotIn(data.decode(), str(error.exception))
                    self.assertFalse(out.exists())
            wheel.package(raw, out, ["/build/demo"])
            with ZipFile(out) as archive:
                rows = list(csv.reader(io.StringIO(archive.read(index).decode())))
                self.assertEqual([r[0] for r in rows], archive.namelist())
                self.assertEqual(rows[-1], [index, "", ""])
                for path, digest, size in rows[:-1]:
                    payload = archive.read(path)
                    self.assertNotIn(b"file://", payload)
                    encoded = base64.urlsafe_b64encode(hashlib.sha256(payload).digest())
                    self.assertEqual(digest, "sha256=" + encoded.decode().rstrip("="))
                    self.assertEqual(int(size), len(payload))

    def test_only_apple_linker_omits_debug_map(self):
        for system, machine in [("Darwin", "arm64"), ("Linux", "x86_64")]:
            with tempfile.TemporaryDirectory() as work, patch("platform.system", return_value=system), \
                    patch("platform.machine", return_value=machine), \
                    patch("subprocess.check_output", return_value="maturin 1.17.3"), \
                    patch("subprocess.run", side_effect=InterruptedError) as run:
                with self.assertRaises(InterruptedError):
                    wheel.build(Path(work))
                args = run.call_args.args[0]
                self.assertEqual("-Clink-arg=-Wl,-S" in args, system == "Darwin")

    def test_unsupported_machine_stops_before_build(self):
        with patch("platform.machine", return_value="unknown"), patch("subprocess.run") as run:
            with self.assertRaisesRegex(SystemExit, "CPython 3.14 .*macOS arm64 or Linux x86_64"):
                wheel.build(Path("."))
            run.assert_not_called()

    def test_advisories_yanks_and_hash_drift_block_ci(self):
        info = {"name": "maturin", "version": "1", "yanked": False}
        dist = {"packagetype": "bdist_wheel", "yanked": False, "digests": {"sha256": "a"}}
        good = {"info": info, "urls": [dist], "vulnerabilities": []}
        with patch("builtins.print"):
            audit_builder.check_release("maturin", "1", good, {"a"})
        for change in ({"vulnerabilities": [{"id": "test"}]}, {"vulnerabilities": None},
                       {"info": info | {"yanked": True}}, {"urls": [dist | {"yanked": True}]},
                       {"info": info | {"version": "2"}}, {"urls": []}):
            with self.assertRaises(ValueError):
                audit_builder.check_release("maturin", "1", good | change, {"a"})
        with self.assertRaises(ValueError):
            audit_builder.check_release("maturin", "1", good, {"b"})
