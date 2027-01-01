#!/usr/bin/env bash
# Local review builds only. Never resolve the SDK by name from an index.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/facet-wheel.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
python3 -I bindings/python/build_wheel.py "$work"
python3 -I -B -m unittest discover -s bindings/python -p test_packaging.py -v
python3 -I -m venv "$work/consumer"
(
    export PATH="$work/consumer/bin"
    python -I -m pip --isolated install --no-index --no-deps "$work"/facet_runtime-*.whl
    python -I -m pip --isolated check
    python -I bindings/python/test_wheel.py -v
    python -I bindings/python/example.py
)
