---
permalink: /01-quickstart.html
title: Quick Start
---

# 01. FACET v2.1.3 Quick Start

The `review/provider-turn-safety` branch builds **fct 0.2.0-alpha.12**. This example uses the
default language, **FACET 2.1.3**, and also works with the
[released v0.1.4 binary](https://github.com/rokoss21/facet-compiler/releases/tag/v0.1.4).
For the opt-in language preview, see [Portable Core](06-cli.html#portable-core).

## 1) Install

```bash
cargo install --locked --git https://github.com/rokoss21/facet-compiler --branch review/provider-turn-safety --bin facet-fct
facet-fct --version
```

Optional alias:

```bash
alias fct=facet-fct
```

## 2) Create a minimal file

Create `hello.facet`:

```facet
@meta
  version: "1.0"
  author: "Quick Start"

@context
  budget: 32000

@vars
  greeting: "Hello, World!"

@system
  content: "You are a helpful assistant."

@user
  content: $greeting
```

Use `$greeting` as a value. Quoting it would send the literal text
`$greeting`, not the value of the variable. `@meta.version` is application
metadata, not a language selector. This example uses the default language (2.1.3).

## 3) Validate and run

```bash
facet-fct build --input hello.facet
facet-fct run --input hello.facet --format pretty
```

The result is a request, not a model reply. The messages below are exact;
host identifiers and the source hash are abbreviated.

```json
{
  "metadata": {
    "facet_version": "2.1.3",
    "profile": "hypervisor",
    "mode": "exec",
    "host_profile_id": "...",
    "document_hash": "sha256:...",
    "policy_hash": null,
    "policy_version": "1",
    "budget_units": 32000,
    "target_provider_id": "..."
  },
  "tools": [],
  "messages": [
    { "role": "system", "content": "You are a helpful assistant." },
    { "role": "user", "content": "Hello, World!" }
  ]
}
```

## 4) Add pipeline transforms

Try this as a separate file, `transform.facet`:

```facet
@vars
  raw_query: "  What is FACET?  "
  query: $raw_query |> trim() |> lowercase()

@system
  content: "Answer briefly and clearly."

@user
  content: $query
```

Run `facet-fct run --input transform.facet --pure`. The user message is
`what is facet?`: the pipeline (`|>`) trims the input before converting
it to lowercase. See [standard lenses](08-lenses.html).

## 5) Add runtime input (`@input`)

Use this contract as `input.facet`:

```facet
@vars
  query: @input(type="string") |> trim()

@system
  content: "You are a helpful assistant."

@user
  content: $query
```

Create `runtime.json`:

```json
{ "query": "  Explain R-DAG in FACET  " }
```

Run:

```bash
facet-fct run --input input.facet --runtime-input runtime.json --format pretty
```

The user message is `Explain R-DAG in FACET`. Passing a number instead
of a string for `query` fails with `F453`.

## 6) Common invalid patterns (spec violations)

The following are **not valid FACET v2.1.3 message fields** and should fail with `F452`:

```facet
@system
  role: "assistant"
  model: "vendor-model"
  instructions: "..."
```

`@context` is for layout budget/defaults, not RAG documents. This is invalid:

```facet
@context
  documents: ["..."]
```

## 7) Next pages

1. [Tutorial](02-tutorial.html)
2. [Examples Guide](05-examples-guide.html)
3. [CLI Reference](06-cli.html)
4. [Error Codes](12-errors.html)
