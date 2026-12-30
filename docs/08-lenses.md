---
permalink: /08-lenses.html
title: Lenses
---

# 08. Lenses (FACET v2.1.3)

This page lists **normative standard Level-0 lenses** from Appendix A and key runtime rules from §9.

## Lens model

Each registered lens has:

- `name`, `version`
- `input_type`, `output_type` (FTS)
- `trust_level` (`0|1|2`)
- gas function
- determinism class (`pure|bounded|volatile`)
- `effect_class` (required for trust levels 1/2)

Unknown lens → `F802`.
Missing/invalid `effect_class` for Level-1/2 → `F456`.

## Trust levels

- Level 0: deterministic, no I/O
- Level 1: bounded external behavior with cache contract
- Level 2: volatile external/nondeterministic behavior

Mode rules:

- Pure mode: Level 2 forbidden (`F801`); Level 1 cache-only (`F803` on miss)
- Exec mode: Level 1/2 allowed only if host + policy/guard allow

## Standard Level-0 text lenses (Appendix A.1)

- `trim() -> string`
- `lowercase() -> string` (locale-independent)
- `uppercase() -> string` (locale-independent)
- `split(separator: string) -> list<string>`
- `replace(pattern: string, replacement: string) -> string` (safe regex subset)
- `indent(level: int) -> string` (2 spaces × level)

## Standard Level-0 data lenses (Appendix A.2)

- `json(indent: int = 0) -> string`
- `keys() -> list<string>`
- `values() -> list<any>`
- `map(field: string) -> list<any>`
- `sort_by(field: string, desc: bool = false) -> list<any>`
- `default(value: any) -> any`
- `ensure_list() -> list<any>`

## Pipeline typing

Each pipeline step must accept previous output type.
Type mismatch → `F451`.

Valid:

```facet
@vars
  clean: "  FACET  " |> trim() |> lowercase()
  arr: { a: 1, b: 2 } |> keys()
```

Invalid:

```facet
@vars
  bad: 42 |> trim()
```

## Layout strategy constraints

When a lens pipeline is used as a section `strategy`:

- Pure mode requires Level-0 only (else `F801`)
- strategy must be deterministic, idempotent, total for valid NFC+LF strings
- strategy must not depend on locale/time/env/filesystem/network

### Choosing a layout strategy

A strategy runs on the section text **only when the flexible section
needs shrinking**. The base `""` below is a placeholder for that text.
Use the [review binary](06-cli.html#try-the-review-build-separately)
to run this file as `strategy.facet`:

```facet
@meta
  facet_version: "2.2.0-alpha.11"
@context
  budget: 2
@user
  content: "1 é 2"
  shrink: 1
  strategy: "" |> replace("[0-9]+", "") |> trim()
```

```bash
facet-fct run --input strategy.facet --pure
```

The result is `é` (two UTF-8 bytes). With a budget of six, the original
`1 é 2` fits and neither step runs. A strategy is **not** a redaction
mechanism. If removal must always happen, transform the value in
`@vars` or `content` before layout.

This host accepts a nonempty sequence of built-in character deletions
followed by zero or more `trim()` steps, or just one or more `trim()`
steps. A deletion is `replace` with a literal single regex atom (optionally
followed by `+`) and a literal empty replacement. See the pattern limits
below. These steps cannot reintroduce removed characters; trimming last
prevents a later deletion from exposing more whitespace. Repeating the
whole transformation gives the same string.

The compiler checks the entire strategy even if it would be skipped.
Unknown lenses give `F802`; nonlocal steps give `F801` in both modes.
Unsupported forms give `F452`, including computed replacement arguments,
`trim() |> replace("X", "")` and `replace("ab", "")` (try it twice on
`aabb`). This is a conservative implementation of §9.8 for strings,
not an exhaustive list of all mathematically valid strategies.
The 2.1.3 and earlier preview paths retain their historical checks.

## Regex safety

Any regex-capable lens must use linear-time safe regex behavior (RE2-class or proven subset) to qualify as Level-0.

### Replacement in the review compiler

The built-in lens is selected by the entry document, not by Pure vs Exec.
These are **fct implementation choices** for Appendix A, not a new language
edition or a change to interface constraints.

| Entry edition | Lens version | `"id=123" \|> replace("[0-9]+", "X")` |
|---|---|---|
| Unversioned, 2.1.3 or alpha.1 through alpha.10 | 1 (literal search) | `id=123` |
| 2.2.0-alpha.11 | 2 (restricted regex) | `id=X` |

```facet
@meta
  facet_version: "2.2.0-alpha.11"
@vars
  label: "A12 / B34" |> replace(pattern="[0-9]+", replacement="X")
@user
  content: $label
```

The message is `AX / BX`. Matches are case-sensitive, left-to-right and non-overlapping.
Replacement text is literal, including `$1`. For a literal dot use
`replace("\\.", "-")` in FACET source: the string escape supplies one
backslash to the pattern. A bare dot matches one character except LF.

Version 2 accepts a nonempty sequence of ordinary characters, escaped
regex punctuation, dots and simple positive ASCII classes (letters, digits,
spaces, underscores, hyphens and ascending ranges). Only the last atom
may have a `+` quantifier. No groups, flags, anchors, alternation, lookaround,
backreferences, class subtraction or empty matches. This is not the
`@interface` constraint grammar.

The pattern is limited to 256 UTF-8 bytes and the Rust regex builder has
a 256 KiB size limit. Each call permits up to 1 MiB of cumulative positive
growth across matches, not a 1 MiB input cap. Invalid patterns, malformed
arguments or excessive growth return `F452`; no fallback to literal search.
Literal patterns are checked at build time and computed patterns at use.
The limits are local to this lens, not a request-wide memory or time bound.

When upgrading an existing alpha.11 contract, check for literal punctuation,
compare the resulting messages and rebuild dependent requests. Retain
historical evidence separately. The compatibility path does not provide
regex matching.
