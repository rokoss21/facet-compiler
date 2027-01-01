"""Build the local review wheel, keeping the raw maturin output private."""
import base64
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import sysconfig
import tempfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
SBOM = ".dist-info/sboms/facet-runtime.cyclonedx.json"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def build_environment():
    env = os.environ.copy()
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    cargo = Path(env.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    prefixes = [(sysroot, "rust-toolchain"), (cargo, "cargo"), (ROOT, "facet-workspace")]
    if "CARGO_TARGET_DIR" in env:
        prefixes.append((Path(env["CARGO_TARGET_DIR"]).resolve(), "facet-target"))
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    if flags is None:
        flags = "\x1f".join(env.get("RUSTFLAGS", "").split())
    remap = [f"--remap-path-prefix={src}={dest}" for src, dest in prefixes]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(filter(None, [flags, *remap]))
    # Avoid native debug paths without stripping the linked Mach-O extension.
    for key in ("CFLAGS", "CXXFLAGS"):
        env[key] = (env.get(key, "") + " -g0").strip()
    paths = [str(src) for src, _ in prefixes]
    if sys.prefix != sys.base_prefix:
        paths.append(sys.prefix)
    return env, paths


def portable_bom(bom):
    import tomllib

    require((bom["bomFormat"], bom["specVersion"]) == ("CycloneDX", "1.5"),
            "unexpected SBOM format")
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    packages = {(p["name"], p["version"]) for p in lock["package"]}
    root = bom["metadata"]["component"]
    crates = [root, *bom["components"]]
    require(root["name"] == "facet-runtime" and
            {c["name"] for c in crates} >= {"facet-compiler", "pyo3"}, "missing SDK crates")
    require(all((c["name"], c["version"]) in packages for c in crates),
            "SBOM package not pinned in Cargo.lock")

    # Relabel only workspace crates and their build targets. Keep all graph edges.
    refs = {}
    for component in [*crates, *root.get("components", [])]:
        old = component["bom-ref"]
        require(old not in refs, "duplicate SBOM reference")
        if old.startswith("path+file:"):
            component["bom-ref"] = f'workspace:{component["name"]}@{component["version"]}'
            purl, sep, local = component["purl"].partition("?download_url=file:")
            require(sep and local, "unexpected workspace PURL")
            component["purl"] = purl
        refs[old] = component["bom-ref"]
    require(len(set(refs.values())) == len(refs), "SBOM reference collision")
    for dep in bom["dependencies"]:
        dep["ref"] = refs[dep["ref"]]
        if "dependsOn" in dep:
            dep["dependsOn"] = [refs[ref] for ref in dep["dependsOn"]]
    nodes = {dep["ref"] for dep in bom["dependencies"]}
    require(len(nodes) == len(bom["dependencies"]) and
            nodes == {c["bom-ref"] for c in crates}, "incomplete SBOM graph")
    return json.dumps(bom, separators=(",", ":"), ensure_ascii=False).encode()


def record(files, name):
    buf = io.StringIO(newline="")
    writer = csv.writer(buf, lineterminator="\n")
    for path, data in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=")
        writer.writerow((path, "sha256=" + digest.decode(), len(data)))
    writer.writerow((name, "", ""))
    return buf.getvalue().encode()


def package(raw, destination, prefixes):
    with ZipFile(raw) as source:
        infos = source.infolist()
        files = {info.filename: source.read(info) for info in infos}
    require(len(infos) == len(files), "duplicate wheel member")
    sbom, = [name for name in files if name.endswith(SBOM)]
    index, = [name for name in files if name.endswith(".dist-info/RECORD")]
    require(files.pop(index).splitlines() == record(files, index).splitlines(),
            "invalid input RECORD")
    files[sbom] = portable_bom(json.loads(files[sbom]))
    files[index] = record(files, index)
    markers = ["/Users/", "/home/", "/private/tmp/", "/private/var/folders/",
               "/opt/homebrew/", "/.cargo/", "/.rustup/", "file://", *prefixes]
    for name, data in files.items():
        for marker in sorted(markers, key=len, reverse=True):
            if marker.encode() in data or marker in name:
                member = "extension" if name.endswith(".so") else "SBOM" if name == sbom else "metadata"
                source = "build prefix" if marker in prefixes else "local path marker"
                raise ValueError(f"{source} in wheel {member}")
    with ZipFile(destination, "x") as output:
        for info in infos:
            output.writestr(info, files[info.filename])


def build(output):
    target = platform.system(), platform.machine()
    if (sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14)
            or sysconfig.get_config_var("Py_GIL_DISABLED")
            or target not in {("Darwin", "arm64"), ("Linux", "x86_64")}):
        sys.exit("Wheel checks require CPython 3.14 (GIL), macOS arm64 or Linux x86_64.")
    version = subprocess.check_output(["maturin", "--version"], text=True).strip()
    require(version == "maturin 1.17.3", "install the pinned maturin builder")
    env, prefixes = build_environment()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as work:
        command = ["maturin", "build", "--release", "--locked", "--offline",
                   "--interpreter", sys.executable, "--out", work]
        if target[0] == "Darwin":
            # Apple ld otherwise emits OSO paths even for prebuilt rustup objects.
            command.extend(["--", "-Clink-arg=-Wl,-S"])
        subprocess.run(command, check=True, env=env, cwd=ROOT)
        raw, = Path(work).glob("facet_runtime-*.whl")
        ready = Path(work) / "checked.whl"
        package(raw, ready, [*prefixes, work])
        os.link(ready, output / raw.name)
    print("Checked review wheel:", raw.name)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 -I bindings/python/build_wheel.py OUTPUT_DIRECTORY")
    build(Path(sys.argv[1]).resolve())
