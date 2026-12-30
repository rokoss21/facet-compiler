---
permalink: /05-examples-guide.html
title: Examples
---

# 05. Examples Guide (Spec-Aligned)

This page documents repository examples that follow FACET v2.1.3.

## Run any example

```bash
facet-fct build --input examples/basic_prompt.facet
facet-fct run --input examples/basic_prompt.facet --runtime-input examples/basic_prompt.input.json --format pretty
```

## 1) `examples/basic_prompt.facet`

Purpose:

- minimal `@meta/@context/@vars/@system/@user`
- runtime input via `@input(type="string")`
- Level-0 lenses: `trim`, `uppercase`

Key points:

- valid `@system` uses only `content`
- canonical output contains `metadata`, `tools`, `messages`

## 2) `examples/rag_pipeline.facet`

Purpose:

- deterministic pre-processing of query and corpus
- list/map handling in `@vars`
- no non-spec `@context.documents` pattern

This is the **assembly step** of a retrieval workflow. The example on this review branch uses
three fixed excerpts, not a search engine or an external database. Run:

```bash
facet-fct run --input examples/rag_pipeline.facet --runtime-input examples/rag_pipeline.input.json --pure
```

The user message is JSON text containing the normalized `query` and all
three `snippets`. Computing a variable does not include it in the request
unless a message references it. `@context` configures layout only.

## 3) `examples/advanced_features.facet`

Purpose:

- typed variables via `@var_types`
- inline list/map literals
- transformations via pipeline operator `|>`

## 4) `examples/policy_guard_test.facet`

Purpose:

- interface declaration with mandatory `effect`
- policy allow rules for `tool_expose` and `tool_call`
- `@test` with a local mock, not a live weather service

```bash
facet-fct test --input examples/policy_guard_test.facet --exec --output json
```

In the review compiler's default **2.1.3** path, this mock exercises the
tool guard. The test passes in Exec. With `--pure` the simulated call is
denied with `F801`, even though the policy permits it. This describes
this runner and fixture, not a requirement that every mock perform I/O.

## 5) `examples/spec/*`

The `examples/spec` directory contains focused conformance snippets for parser/validator/runtime behavior.

## Valid syntax checklist for examples

- Message facets require `content` and may include layout fields and `when`. Only `@system` can reference tools.
- `@system.tools` references interfaces as `$InterfaceName`.
- `@context` includes only `budget` and optional `defaults` map.
- `@input(...)` appears only as base expression in `@vars` values (optionally piped).
- String-keyed maps are used only in `@meta`.

## Quick matrix

| File | Build | Run | Test |
|---|---|---|---|
| `examples/basic_prompt.facet` | ✅ | ✅ | n/a |
| `examples/rag_pipeline.facet` | ✅ | ✅ | n/a |
| `examples/advanced_features.facet` | ✅ | ✅ | n/a |
| `examples/policy_guard_test.facet` | ✅ | n/a | Exec: pass; Pure: `F801` |

## Notes on legacy syntax

The following patterns are intentionally **not** used as valid examples:

- `@system.role`, `@system.model`, `@system.instructions`, `@system.temperature`
- `@context.documents`
- custom conditional directives not defined by v2.1.3
