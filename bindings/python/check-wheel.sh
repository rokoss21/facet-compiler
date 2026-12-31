#!/usr/bin/env bash
# Local review builds only. Never resolve the SDK by name from an index.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I -c '
import platform, sys, sysconfig
target = platform.system(), platform.machine()
if (sys.implementation.name != "cpython" or sys.version_info[:2] != (3,14)
        or sysconfig.get_config_var("Py_GIL_DISABLED")
        or target not in {("Darwin", "arm64"), ("Linux", "x86_64")}):
    sys.exit("Wheel checks require CPython 3.14 (GIL), macOS arm64 or Linux x86_64.")
'
work=$(mktemp -d "${TMPDIR:-/tmp}/facet-wheel.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
maturin build --release --locked --offline --interpreter "$(command -v python3)" --out "$work"
python3 -I -m venv "$work/consumer"
(
    export PATH="$work/consumer/bin"
    python -I -m pip --isolated install --no-index --no-deps "$work"/facet_runtime-*.whl
    python -I -m pip --isolated check
    python -I bindings/python/test_wheel.py -v
    python -I bindings/python/example.py
)
