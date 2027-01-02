#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
version=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock)
if [[ "$(wasm-bindgen --version)" != "wasm-bindgen $version" ]]; then
  echo "Install wasm-bindgen-cli $version to match Cargo.lock" >&2
  exit 1
fi

# Keep the target_features section for wasm-bindgen.
CARGO_PROFILE_RELEASE_STRIP=debuginfo cargo build --locked --release --target wasm32-unknown-unknown -p fct-wasm
module="${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/fct_wasm.wasm"
wasm-bindgen --target web --out-dir crates/fct-wasm/pkg "$module"
wasm-bindgen --target nodejs --out-dir crates/fct-wasm/pkg-node "$module"
printf '%s\n' '{"type":"commonjs"}' > crates/fct-wasm/pkg-node/package.json
