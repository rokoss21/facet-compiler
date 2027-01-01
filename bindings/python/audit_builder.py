"""Network-only review gate. Never look up the private wheel or upload its SBOM."""
import ensurepip
from importlib.metadata import version
import json
from pathlib import Path
import re
import tomllib
from urllib.request import urlopen


def check_release(name, pin, release, hashes):
    info = release["info"]
    if info["name"] != name or info["version"] != pin or info["yanked"] is not False:
        raise ValueError(f"{name} {pin}: wrong or yanked release")
    if release["vulnerabilities"] != []:
        raise ValueError(f"{name} {pin}: review PyPI advisories before building")
    published = {entry["digests"]["sha256"] for entry in release["urls"]
                 if not entry["yanked"] and entry["packagetype"] == "bdist_wheel"}
    if not published or not hashes <= published:
        raise ValueError(f"{name} {pin}: missing or yanked wheel")
    print(f"{name} {pin}: no advisories reported by PyPI")


def main():
    directory = Path(__file__).resolve().parent
    project = tomllib.loads((directory.parents[1] / "pyproject.toml").read_text())
    pin = version("maturin")
    requirements = (directory / "build-requirements.txt").read_text()
    hashes = set(re.findall(r"--hash=sha256:([a-f0-9]{64})\b", requirements))
    pins = [line.strip() for line in requirements.replace("\\\n", "").splitlines()
            if line.strip() and not line.lstrip().startswith("#")]
    if (project["build-system"]["requires"] != ["maturin==" + pin]
            or len(hashes) != 2 or len(pins) != 1
            or pins[0].split()[0] != "maturin==" + pin):
        raise ValueError("review the Python builder pins and both platform hashes")
    # Include the pip bootstrapped by venv, not just the one in the builder.
    for package, pins in (("pip", {version("pip"), ensurepip.version()}), ("maturin", {pin})):
        for release in sorted(pins):
            with urlopen(f"https://pypi.org/pypi/{package}/{release}/json", timeout=20) as response:
                check_release(package, release, json.load(response),
                              hashes if package == "maturin" else set())


if __name__ == "__main__":
    main()
