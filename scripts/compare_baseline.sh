#!/usr/bin/env bash
# Compare the v2.1.3 request fixtures without touching a user's execution.json.
set -euo pipefail
if [[ $# -ne 2 || ! -x "$1" || ! -x "$2" ]]; then
  echo "usage: bash scripts/compare_baseline.sh BASE_BINARY CANDIDATE_BINARY" >&2
  exit 2
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cp -R "$root/examples/spec" "$tmp/spec"
rm -f "$tmp/spec/execution.json"

count=0
for source in "$tmp"/spec/{01,02,03,04,05,06,07,08,09,10}_*.facet; do
  for mode in --pure --exec; do
    args=(run --input "$source" "$mode" --format json)
    input="${source%.facet}.input.json"
    if [[ -f "$input" ]]; then
      args+=(--runtime-input "$input")
    fi
    echo "compare $(basename "$source") $mode"
    "$1" "${args[@]}" > "$tmp/base.json"
    mv "$tmp/spec/execution.json" "$tmp/base.execution.json"
    "$2" "${args[@]}" > "$tmp/candidate.json"
    cmp "$tmp/base.json" "$tmp/candidate.json"
    cmp "$tmp/base.execution.json" "$tmp/spec/execution.json"
    rm "$tmp/spec/execution.json"
    count=$((count + 1))
  done
done
[[ $count == 20 ]]

expect_failure() {
  local binary="$1" source="$2" mode="$3" code="$4"
  if "$binary" run --input "$source" "$mode" --format json >"$tmp/out" 2>"$tmp/error" ||
     [[ -s "$tmp/out" ]] || ! grep -q "$code" "$tmp/error"; then
    echo "expected $code and no request from $binary on $(basename "$source")" >&2
    exit 1
  fi
}
for binary in "$@"; do
  expect_failure "$binary" "$tmp/spec/11_pure_mode_expected_f803.facet" --pure F803
  expect_failure "$binary" "$tmp/spec/12_exec_mode_expected_f454.facet" --exec F454
done
echo "$count requests and $count execution artifacts identical; F803 and F454 preserved."
