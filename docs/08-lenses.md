---
permalink: /08-lenses.html
title: Lenses
---

# 08. Lenses

Appendix A defines the standard Level-0 lenses. The host extensions below
are separate from that library. The default edition is FACET 2.1.3.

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

## Media cache identity

In the review compiler, a native host can share a Level-1 cache between
an authorized Exec run and a Pure run. The CLI does not persist this
in-memory cache between invocations. For an image declared as
`@input(type="image(format=jpeg, max_dim=128)")`, consider a 64 by 48
JPEG whose semantic digest the host has supplied:

| Change on the next Pure lookup | Result with only the original entry |
|---|---|
| Reorder the same FTS constraints | Hit; no handler call |
| Raise `max_dim` to 256 or omit the format constraint | `F803`; same bytes, different declaration |
| Lower `max_dim` to 32 | `F453`; rejected before lookup |
| Change the digest or host profile | `F803`; different identity |
| Remove the typed asset's semantic digest | `F452`; no reusable key |

The same distinction applies to audio `max_duration`. Appendix C binds
the media declaration to its position, whether the asset is the pipeline
input or inside a list, map or argument. The host supplies canonical assets.
It must change `host_profile_id` when a codec or normalization change could
alter digests, even for inputs that happen to produce the same bytes.
Use the same ID for execution and rendering.

The [fct host convention](https://github.com/rokoss21/facet-standard/tree/a231ac7d7dea61730c846c563b186dd7fc298c48/rfcs/0006-lens-inputs)
uses a cache-only `x.fct.media/1` map inside the canonical named arguments.
It is not FACET source syntax. It never appears in handler arguments,
Canonical JSON or the Appendix F.3 event input. An event hash can therefore
stay the same after a limit change. Refill old typed-media entries under
the corrected keys; never fall back to the earlier key. This correction
also applies when selecting an older edition. Text-only keys are unchanged.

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

## Host extension names

Use `x.<host>.<lens>` for a host lens (§2.2). The two components are
case-sensitive ASCII identifiers (§4.1). An extension facet may use
`@x.<host>.<name>` or `@x_<host>_<name>`; the underscore form does **not**
declare a lens namespace. Unknown facet cardinality is `F452`.

In the **review compiler** with **alpha.11 or alpha.12** selected, this Hypervisor
example joins two strings locally. The user message is `ONE TWO`.

```facet
@meta
  facet_version: "2.2.0-alpha.11"
@vars
  words: ["one", "two"]
  message: $words |> x.fct.join(" ") |> uppercase()
@user
  content: $message
```

The CLI's preview extensions are `x.fct.join`, `x.fct.filter` and the
bounded fixtures `x.fct.llm_call`, `x.fct.embedding`, `x.fct.rag_search`.
The fixtures are **not** live provider integrations. The native registry
contains additional helpers; their presence does not enable them in the CLI.
The 13 Appendix A names stay unqualified.

**Migrating from 2.1.3 or alpha.1 through alpha.10:** those documents
retain the old bare spellings in this host for compatibility. When opting
into alpha.11 or alpha.12, change both the call and `lens_call` policy matcher. For
example, change `llm_call()` to `x.fct.llm_call()` and the exact matcher
to `"x.fct.llm_call"`. Do not grant `"x.fct.*"` just to migrate one operation.
Old and new names are not aliases. Rebuild caches and evidence rather
than editing recorded names (§9.7, Appendices C and F).

Malformed dotted syntax is `F003`. A valid but unregistered call is
`F802` in Hypervisor; Core rejects a pipeline in `@vars` with `F801`
before registry lookup. A policy matcher for an unknown name or a
nonexistent dotted prefix is `F452` in this compiler.

**Native hosts:** supply matching full names to
`LensSignatureRegistry::register` and `LensRegistry::register`. Handle
the returned `Result`: malformed names, duplicates and this compiler's
reserved `x.fct` namespace return `X.fct.LENS_NAME`. Build and freeze the
registry before validation. `override_builtin` is a separate trusted Rust
hook for instrumentation of `trim` or `replace`, not extension syntax.
Overridden handlers are ineligible for preview layout strategies.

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
Use the [review binary](06-cli.html#install-alongside-a-released-binary)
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
| 2.2.0-alpha.11 and 2.2.0-alpha.12 | 2 (restricted regex) | `id=X` |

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
