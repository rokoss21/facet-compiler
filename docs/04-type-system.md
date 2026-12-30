---
permalink: /04-type-system.html
title: Type System
---

# 04. FACET Type System (FTS)

This page covers FACET 2.1.3 first. The last section requires the 2.2 preview.

## Primitive types

- `string`
- `int`
- `float`
- `bool`
- `null`
- `any`

Constraint violations:

- type mismatch → `F451`
- invalid constraint/placement/unsupported construct → `F452`

## Composite types

- `struct { field: T, ... }`
- `list<T>`
- `map<string, T>`
- union: `T1 | T2 | ...`

Optional fields are expressed as `T | null`.

## Multimodal types

- `image` with constraints: `format ∈ {png,jpeg,webp}`, `max_dim`
- `audio` with constraints: `format ∈ {mp3,wav,ogg}`, `max_duration`
- `embedding<size=N>` where `N > 0`

## Assignability rules

`T1` assignable to `T2` iff one of:

1. `T2 == any`
2. same primitive + constraints satisfied
3. union target contains assignable member
4. list/map element assignability
5. struct target required fields exist and are assignable

## `@var_types` and `@vars`

`@var_types` is an ordered singleton map from variable name to FTS expression.

```facet
@var_types
  username: "string"
  age: "int"
  score: "float"
  status: "string | null"

@vars
  username: "alice"
  age: 30
  score: 97.5
  status: null
```

If a declared type exists, computed value must satisfy it.

## Input typing with `@input`

```facet
@vars
  query: @input(type="string") |> trim()
  n: @input(type="int", default=3)
```

- `type` is required and must parse as FTS type.
- supplied/defaulted runtime value must satisfy `type`, else `F453`.

## Pipeline typing

Each pipeline step must accept previous step output type.

```facet
@vars
  raw: "  HELLO  "
  clean: $raw |> trim() |> lowercase()
```

Invalid:

```facet
@vars
  bad: 42 |> trim()
```

This must fail with `F451` (wrong input type for lens).

## JSON Schema mapping

`@interface` signatures must map to JSON Schema (Appendix D):

- primitive mappings (`string/int/float/bool/null/any`)
- struct → object with `required`
- list/map/union mapping
- `embedding<size=N>` mapped to fixed-length numeric array

Unmappable type usage must raise `F452`.

## Preview: constrained interfaces

Requires [fct 0.2.0-alpha.12](06-cli.html#install-alongside-a-released-binary).
Adapted from [FACET 2.2.0-alpha.12](https://github.com/rokoss21/facet-standard/blob/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/SPECIFICATION.md) §§2.3, 13.4–13.5 and Appendix D.
All earlier preview selectors still support constrained interfaces.
Alpha.2 adds [tool outcomes and public diagnostics](19-agent-loop.html#tool-outcomes) (§13.6).

```facet
@meta
  facet_version: "2.2.0-alpha.12"
@interface Stock
  fn reserve(sku: string<pattern="^[A-Z]{2}[0-9]+$">, units: int<min=1, max=8>, lane: string<enum=["normal", "rush"]> | null) -> int<min=0> (effect="write")
```

`{"sku":"AB1","units":2,"lane":null}` is a valid proposal, **not** a grant
to reserve stock. The host must separately authorize the call. With
`units: 9`, a missing `lane` or a lowercase SKU, no handler in that turn
starts. If a handler returns `-1`, the result is rejected before continuing;
a write that already happened is not undone.

- Put the selector once in the entry file. Imports inherit it. Omit it or
  select `"2.1.3"` to use the default grammar. `@meta.version` is application
  metadata. Duplicate, unsupported or imported selectors fail with `F452`.
  Core still rejects `@interface` with `F801`.
- Apply inclusive `min` and `max` to numeric types. Values must be finite
  and have magnitude at most 9007199254740991, even under `any`. Integer and
  floating tokens are distinct; embeddings accept either numeric kind.
- `enum` members must be distinct literals of the declared primitive type.
  String `pattern` uses the portable ASCII subset in §13.4, not arbitrary
  regular expressions. Unsupported constraints fail with `F452`, malformed
  syntax with `F003`.
- Constraints also apply inside lists, maps, structs, unions and return types.
  Objects are closed except for declared maps. Union members must have
  disjoint JSON kinds: `int | float` cannot be registered. Nullable fields
  still require a key. The provider schema alone cannot enforce all FTS rules.

The request, typed descriptor, cache keys and evidence carry or bind the
selected edition. Declaring `Stock.reserve` does not make its schema visible
in alpha.12. Add a [tool exposure rule](11-security.html#explicit-tool-exposure)
to include it. Earlier editions keep policy version `"1"`.
Keep evidence and caches from different editions separate.
