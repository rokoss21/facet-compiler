---
permalink: /13-import-system.html
title: Import System
---

# 13. `@import` Resolution and Merge

This page covers FACET v2.1.3 import and merge semantics.

## Basic import

```facet
@import "relative/path/module.facet"
```

Rules:

1. resolved relative to importing file
2. constrained by allowlisted roots
3. deterministic source-order expansion (in-place)

## Security constraints (`F601`)

The following must be rejected:

- absolute paths
- `..` traversal
- URL imports
- paths outside allowlisted roots

Missing file also raises `F601`.
Import cycle raises `F602`.

In the review build, URL, absolute-path and traversal violations take
precedence over additional host spelling checks. For example, a traversal
containing `%` still reports `F601`; a relative name rejected only by the
host's encoding check reports `X.resolver.SUSPICIOUS_ENCODING`.

## Standard facet cardinality

Singleton-map facets (deep-merged):

- `@meta`, `@context`, `@vars`, `@var_types`, `@policy`

Repeatable-block facets (concatenated):

- `@interface`, `@system`, `@user`, `@assistant`, `@test`

## Singleton merge behavior

- first appearance inserts key position
- later override changes value but **keeps first position**
- nested map values deep-merge recursively
- lists are not deep-merged unless keyed-list merge is explicitly enabled or facet-specific rule applies (`@policy.allow/deny`)

## Repeatable merge behavior

Repeatable blocks are appended in resolved encounter order.

## Example: override with stable key order

`a.facet`:

```facet
@vars
  x: "a"
  y: "a"
```

`b.facet`:

```facet
@vars
  y: "b"
  z: "b"
```

`main.facet`:

```facet
@import "a.facet"
@import "b.facet"
```

Effective `@vars` values:

- `x="a"`, `y="b"`, `z="b"`

Effective key order remains first-insertion order: `x, y, z`.

## Policy list merge (`allow`/`deny`)

Inside `@policy`:

- rules with string `id` merge by keyed id
- rules without `id` append in encounter order
- invalid non-string `id` raises `F452`

Use identifiers for keys, including inside a rule or condition. For example,
`{op: "message_emit", when: {not: false}}` is valid. Writing `"op"` or
`"not"` as a key raises `F452` even if a later rule replaces that value.
Fix the original module as well as the entry file. Keep string **values**
quoted. Only `@meta` accepts quoted keys (§§12.1, 16.2.1).

## Determinism implications

Phase 1 output must be deterministic:

- Resolved Source Form
- Resolved AST ordering

These order guarantees are later used by Phase 3 tie-break and canonical rendering.
