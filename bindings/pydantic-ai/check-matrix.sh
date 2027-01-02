#!/usr/bin/env bash
# Run from a prepared native wheel builder. Only fetch public dependencies.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/facet-pydantic.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
versions=(2.84.0 2.85.0)

python3 -I -m venv "$work/builder"
builder="$work/builder/bin/python"
"$builder" -I -m pip --isolated --disable-pip-version-check install \
    --only-binary=:all: --require-hashes --no-deps -r bindings/pydantic-ai/build-requirements.txt
for v in "${versions[@]}"; do
    python3 -I -m venv "$work/$v"
    "$work/$v/bin/python" -I -m pip --isolated --disable-pip-version-check install \
        --only-binary=:all: "pydantic-ai-slim==$v" pydantic==2.14.4
done

python3 -I bindings/python/build_wheel.py "$work"
"$builder" -I -m pip --isolated wheel --no-build-isolation --no-index --no-deps \
    ./bindings/pydantic-ai -w "$work"
cargo build --offline --locked --release --bin facet-fct

for v in "${versions[@]}"; do
    py="$work/$v/bin/python"
    "$py" -I -m pip --isolated install --no-index --no-deps \
        "$work"/facet_runtime-*.whl "$work"/facet_pydantic_ai-*.whl
    "$py" -I -m pip --isolated check
    "$py" -I -c 'from importlib.metadata import version; import sys
assert version("pydantic-ai-slim") == sys.argv[1]
print("Pydantic AI", sys.argv[1], "adapter", version("facet-pydantic-ai"), "SDK", version("facet-runtime"))' "$v"
    "$py" -B examples/pydantic-ai/test_agent.py -v
    "$py" -B examples/pydantic-ai/demo.py > "$work/$v.jsonl"
done
diff -u "$work/${versions[0]}.jsonl" "$work/${versions[1]}.jsonl"
