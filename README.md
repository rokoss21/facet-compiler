# FACET Compiler (`facet-fct`)

[![CI](https://github.com/rokoss21/facet-compiler/actions/workflows/ci.yml/badge.svg)](https://github.com/rokoss21/facet-compiler/actions/workflows/ci.yml)
[![Release](https://github.com/rokoss21/facet-compiler/actions/workflows/release.yml/badge.svg)](https://github.com/rokoss21/facet-compiler/actions/workflows/release.yml)
[![Latest Release](https://img.shields.io/github/v/release/rokoss21/facet-compiler?sort=semver)](https://github.com/rokoss21/facet-compiler/releases)
[![FACET Spec](https://img.shields.io/badge/spec-FACET%20v2.1.3-0A66C2)](./FACET-v2.1.3-Production-Language-Specification.md)
[![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](./LICENSE-MIT)

**Default language: FACET 2.1.3.** This review branch builds **fct 0.2.0-alpha.11**.
The [FACET 2.2.0-alpha.11 specification](./FACET-v2.2.0-alpha.11-Language-Specification.md) adds
[constrained tool signatures](./docs/04-type-system.md#preview-constrained-interfaces)
with [typed outcomes](./docs/19-agent-loop.md#tool-outcomes),
[logical operation identity](./docs/conformance/offline-review.md#logical-operation-identity)
and an opt-in [SQLite ledger for native Rust hosts](./docs/conformance/offline-review.md#durable-operation-ledger).
Native hosts can [require signed one-use human approval](./docs/conformance/offline-review.md#one-use-human-approval)
before a protected call. A model cannot supply this permission.
[Verify a signed guard log](./docs/06-cli.md#verify-an-appendix-f-signature) with a separate
local trust policy. A valid signature does not prove a tool ran.
[Retry safety](./docs/conformance/offline-review.md#retry-safety) adds a shared budget
and a fresh authorization check for each bounded retry. A lost reply is not a retry signal.
[Replay a recorded attempt](./docs/06-cli.md#offline-replay) without a model, tool credentials or a running database.
For a whole scripted run, [save checkpoints before dispatch](./docs/19-agent-loop.md#run-checkpoints)
and inspect a partial journal with `facet-fct report`. The journal never authorizes retries.
Native Rust hosts can [bind a call to verified state](./docs/conformance/offline-review.md#trusted-dispatch)
and reserve the validated amount against a shared budget. This requires explicit
host setup; a document or model response cannot enable it.
[Render Core messages](./docs/06-cli.md#portable-core) with literal variables and no execution graph.
The review compiler still accepts all ten earlier preview selectors.
[Offline summaries](./docs/06-cli.md#private-evidence) omit result bodies and private hashes.
Use `agent --artifact <new-file>` to retain evidence. Without it the agent writes no files.
Upgrading does not change your source or create a database.

`facet-fct` compiles `.facet` contracts into canonical, policy-aware AI request context with explicit failure semantics (`F*` codes), deterministic ordering, and bounded execution behavior.

## What You Get

- Deterministic pipeline: normalization -> resolution -> type check -> compute -> layout -> render
- Strict type and placement checks (FTS)
- Policy and guard fail-closed behavior (`F454`, `F455`)
- Canonical JSON output + stable document and policy hashes
- Spec-oriented examples and conformance suites in CI

## Install from the default branch

```bash
cargo install --git https://github.com/rokoss21/facet-compiler --bin facet-fct
facet-fct --version
```

Optional short alias:

```bash
alias fct=facet-fct
```

## Quick Start (2 Minutes)

### 1) Ensure compiler is installed

```bash
facet-fct --version
# fct 0.1.4 on master; fct 0.2.0-alpha.11 on this review branch
```

### 2) Create a minimal contract

```facet
@meta
  name: "hello"

@context
  budget: 32000

@vars
  query: @input(type="string")

@system
  content: "You are a helpful assistant."

@user
  content: $query
```

Save as `hello.facet` and create runtime input:

```json
{ "query": "Hello FACET" }
```

Save as `hello.input.json`.

### 3) Validate and run

```bash
facet-fct build --input hello.facet
facet-fct run --input hello.facet --runtime-input hello.input.json --exec --format pretty
```

## Installation

### Option A: Try the preview alongside your existing binary

```bash
cargo install --locked --git https://github.com/rokoss21/facet-compiler \
  --branch review/provider-turn-safety --root "$HOME/.facet-preview" --bin facet-fct
"$HOME/.facet-preview/bin/facet-fct" --version
# fct 0.2.0-alpha.11
```

Set `facet_version: "2.2.0-alpha.11"` in the entry file's `@meta` only.
See [compatibility and verification](./docs/conformance/offline-review.md#version-decision).
Before switching, check [how `replace()` handles patterns](./docs/08-lenses.md#replacement-in-the-review-compiler):
the built-in lens uses literal search through alpha.10 and a restricted regex in alpha.11.

### Option B: Download release binary

From [Releases](https://github.com/rokoss21/facet-compiler/releases/latest):

- Linux: `facet-fct-linux-x86_64.tar.gz`
- macOS (Apple Silicon): `facet-fct-macos-arm64.tar.gz`
- macOS (Intel): `facet-fct-macos-x86_64.tar.gz`
- Windows: `facet-fct-windows-x86_64.zip`

Example (Linux/macOS):

```bash
tar -xzf facet-fct-*.tar.gz
chmod +x facet-fct
./facet-fct --version
```

### Option C: Build from source (compile locally)

```bash
git clone https://github.com/rokoss21/facet-compiler
cd facet-compiler
cargo build --release --bin facet-fct
./target/release/facet-fct --version
```

### Option D: Install from local source with Cargo

```bash
cargo install --path . --bin facet-fct
facet-fct --version
```

### Homebrew

Official Homebrew formula is not published yet. Use `cargo install` or release binaries.

## CLI Cheatsheet

```bash
# Parse + resolve + type check
facet-fct build --input file.facet

# Full execution (default mode: --exec)
facet-fct run --input file.facet --exec
facet-fct run --input file.facet --pure

# Provide runtime @input values
facet-fct run --input file.facet --runtime-input input.json --exec

# Run @test blocks
facet-fct test --input file.facet --exec

# Dump internals
facet-fct inspect --input file.facet \
  --ast ast.json --dag dag.json --layout layout.json --policy policy.json

# Help
facet-fct --help
facet-fct run --help
```

## Docs Map

- Documentation portal: [rokoss21.github.io/facet-compiler](https://rokoss21.github.io/facet-compiler/)
- Quick Start: [docs/01-quickstart.md](./docs/01-quickstart.md)
- [Lenses and replacement patterns](./docs/08-lenses.md)
- [Testing contracts](./docs/09-testing.md)
- Execution Model: [docs/15-execution-model.md](./docs/15-execution-model.md)
- Production Failure Scenario: [docs/16-production-scenario.md](./docs/16-production-scenario.md)
- Integration Guide: [docs/18-integration-guide.md](./docs/18-integration-guide.md)
- Historical 2.1.3 migration checklist: [docs/14-v2.1.3-migration-checklist.md](./docs/14-v2.1.3-migration-checklist.md)
- [Preview requirements and named tests](./docs/conformance/coverage-report.md)
- Production specification: [FACET-v2.1.3-Production-Language-Specification.md](./FACET-v2.1.3-Production-Language-Specification.md)

## Common Workflows

### Validate contracts in CI

```bash
facet-fct build --input examples/spec/01_minimal.facet
```

### Run deterministic example suites

```bash
./scripts/smoke_examples_spec.sh ./target/release/facet-fct
./scripts/spec_matrix_examples.sh ./target/release/facet-fct
```

### Local quality gate

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test -q --workspace
```

## Integration Pattern (Brownfield)

Minimal-risk adoption path:

1. Keep your current provider SDK and business logic.
2. Replace prompt assembly with `facet-fct run`.
3. Keep strict response schema validation in host code.
4. Add bounded retry/fallback policy in host runtime.

Detailed guide: [docs/18-integration-guide.md](./docs/18-integration-guide.md)

## Project Scope

FACET **does** guarantee deterministic contract compilation/execution boundaries.

FACET **does not** guarantee deterministic model generation output or correctness of external APIs.

## Repository Structure

- `src/commands/*` - CLI commands (`build`, `run`, `test`, `inspect`, `codegen`)
- `crates/fct-parser` - parser and normalization
- `crates/fct-resolver` - import resolution and deterministic merge
- `crates/fct-validator` - type/semantic/policy checks
- `crates/fct-engine` - compute/layout and guard-aware runtime behavior
- `crates/fct-render` - canonical JSON and provenance output
- `crates/fct-std` - standard lens registry
- `docs/` - documentation and conformance evidence
- `examples/spec/` - ordered specification scenarios

## Ecosystem

- FACET Standard: [github.com/rokoss21/facet-standard](https://github.com/rokoss21/facet-standard)
- IOSM Methodology: [github.com/rokoss21/IOSM](https://github.com/rokoss21/IOSM)
- IOSM CLI: [github.com/rokoss21/iosm-cli](https://github.com/rokoss21/iosm-cli)

## Contributing

- Contribution guide: [CONTRIBUTING.md](./CONTRIBUTING.md)
- Issues: [github.com/rokoss21/facet-compiler/issues](https://github.com/rokoss21/facet-compiler/issues)

## Author

**Emil Rokossovskiy**

- GitHub: [github.com/rokoss21](https://github.com/rokoss21)
- Email: [ecsiar@gmail.com](mailto:ecsiar@gmail.com)
- Site: [facetcore.dev](https://facetcore.dev/)

## License

Dual-licensed under [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE).
