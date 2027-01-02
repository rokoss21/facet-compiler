# FACET v2.1.3 Examples

This directory contains runnable FACET examples aligned with the v2.1.3 production spec.

Primary suite: `examples/spec/` (ordered from simple to complex).

[Guarded read](agent/stock-read.facet) is a synthetic alpha.12 contract shared
by the Rust and [Python wheel](../bindings/python/README.md) guard tests.

[Pydantic AI reservation](pydantic-ai/README.md) compares one agent before and
after a permission check and a guarded write. This offline alpha.12 example
uses the local review wheel and replays its own receipts with the CLI.

Separate preview fixture: [attempt receipt](replay/attempt.json) and
[sanitized result](replay/result.json) for the [offline replay walkthrough](../docs/06-cli.md#offline-replay).
These are not FACET 2.1.3 language examples.

For the 2.2.0-alpha.9 **native preview**, run [guarded procurement](guarded-procurement/README.md)
offline against two recorded provider formats. It is separate from the stable suite.

[Recorded Responses exchange](agent/responses.json): a synthetic weather call,
protected continuation and final text. Run the [offline example](../docs/20-adapters.md#recorded-openai-responses)
with the default build. No API key required.

[Recorded Chat stream](agent/chat-sse.json): two tool calls and a text turn, using the
[optional streaming adapter](../docs/20-adapters.md#recorded-chat-streaming). No network required.

## Quick Start

```bash
# Build release binary once
cargo build --release --bin facet-fct

# Run full suite smoke checks
./scripts/smoke_examples_spec.sh
```

## Ordered Spec Suite

### 01. `examples/spec/01_minimal.facet`
- Minimal canonical document: `@meta`, `@context`, `@system`, `@user`.

### 02. `examples/spec/02_vars_types_pipelines.facet`
- `@vars` + `@var_types` + string pipelines (`trim`, `lowercase`) + list/map literals.

### 03. `examples/spec/03_input_runtime.facet`
- Runtime `@input(...)` materialization with types/defaults.
- Runtime values file: `examples/spec/03_input_runtime.input.json`.

### 04. `examples/spec/04_when_gating.facet`
- Boolean `when` gating on message facets.
- Runtime values file: `examples/spec/04_when_gating.input.json`.

### 05. `examples/spec/05_imports_merge.facet`
- Deterministic `@import` resolution and merge.
- Imported modules: `examples/spec/imports/05_base.facet`, `examples/spec/imports/05_override.facet`.

### 06. `examples/spec/06_interfaces_policy.facet`
- `@interface`, `@system.tools`, and `@policy` allow rules for `tool_expose`/`tool_call`.

### 07. `examples/spec/07_policy_conditions.facet`
- `PolicyCond` with `all/any/not` and runtime-controlled policy behavior.
- Runtime values file: `examples/spec/07_policy_conditions.input.json`.

### 08. `examples/spec/08_test_suite.facet`
- Spec-style tests: `@test "name"`, `mock`, `assert`.
- Includes assertion over execution provenance (`execution.provenance.events[...]`).

### 09. `examples/spec/09_multimodal_content.facet`
- Canonical multimodal content items (`text`, `image`, `audio`) and canonical asset shape.

### 10. `examples/spec/10_layout_budget.facet`
- Token Box controls: `priority`, `min`, `shrink`, deterministic layout under budget.

### 11. `examples/spec/11_pure_mode_expected_f803.facet`
- Expected failure case in Pure mode: Level-1 lens cache miss -> `F803`.

### 12. `examples/spec/12_exec_mode_expected_f454.facet`
- Expected failure case in Exec mode: policy deny on guarded `lens_call` -> `F454`.

Cases 11 and 12 use this host's historical `llm_call` fixture with the default
edition. For the review compiler's alpha.11 or alpha.12 selector, use `x.fct.llm_call`
in both the call and the policy. See [host extension names](../docs/08-lenses.md#host-extension-names).

## Manual Commands

```bash
BIN=./target/release/facet-fct

# Build any example
$BIN build --input examples/spec/01_minimal.facet

# Run with runtime input
$BIN run --input examples/spec/03_input_runtime.facet \
  --runtime-input examples/spec/03_input_runtime.input.json \
  --format json

# Run tests
$BIN test --input examples/spec/08_test_suite.facet --output summary

# Inspect AST/DAG/Layout/Policy views
$BIN inspect --input examples/spec/02_vars_types_pipelines.facet \
  --ast /tmp/ast.json --dag /tmp/dag.json --layout /tmp/layout.json --policy /tmp/policy.json
```

## Legacy Top-Level Examples

These files are kept for compatibility and quick demos:
- `examples/basic_prompt.facet`
- `examples/rag_pipeline.facet`
- `examples/advanced_features.facet`
- `examples/policy_guard_test.facet`

New feature-complete coverage should be added under `examples/spec/`.
