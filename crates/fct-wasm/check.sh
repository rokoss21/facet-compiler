#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
bash crates/fct-wasm/build.sh
cargo build --locked --release --bin facet-fct
node crates/fct-wasm/tests/parity.mjs "${CARGO_TARGET_DIR:-target}/release/facet-fct"
