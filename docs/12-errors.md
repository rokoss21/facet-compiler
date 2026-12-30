---
permalink: /12-errors.html
title: Error Codes
---

# 12. Error Codes

FACET reserves `F000–F999` for standard diagnostics (§19).
Host extensions must use `X.<host>.<code>` (§2.2). Read the primary
identifier, not a code quoted later in a path, argument or error detail.

## Parse / syntax

- `F001` invalid indentation (must be 2 spaces)
- `F002` tabs forbidden
- `F003` malformed syntax / invalid token / invalid escape / unclosed structure
- `F402` attribute interpolation forbidden (`{{` or `}}`)

## Semantic / type

- `F401` variable not found
- `F405` invalid variable path (missing field)
- `F451` type mismatch
- `F452` constraint violation / unsupported construct / invalid placement / invalid signature
- `F453` runtime input validation failed (`@input`)
- `F454` policy deny (deterministic)
- `F455` guard undecidable (fail-closed)
- `F456` missing/invalid effect declaration

## Graph / imports

- `F505` cyclic dependency in R-DAG
- `F601` import not found / disallowed path
- `F602` import cycle

## Runtime / mode / layout / gas

- `F801` prohibited I/O or construct disallowed by profile/mode
- `F802` unknown lens
- `F803` pure-mode cache miss for Level-1 lens
- `F901` critical overflow in Token Box Model
- `F902` gas exhausted

## Host diagnostics in the review build

| Example | Meaning | What to check |
|---|---|---|
| `X.resolver.SUSPICIOUS_ENCODING` | Additional host path restriction | Inspect the relative import spelling. |
| `X.validator.TYPE_INFERENCE` | Host type inference failed | Inspect the variable declarations. |
| `X.engine.EXECUTION` | Host execution or registry failure | Check registered tools, handlers and mocks. This is not a Pure cache miss. |
| `X.engine.ACTION_LIMIT` | A native host limit stopped the action | Check the typed limit before deciding how to recover. |
| `X.render.CONVERSION` | A native value could not be rendered | Check the value passed to the renderer. |
| `X.adapter.MALFORMED_RESPONSE` | An adapter could not decode a recorded response | Check the provider fixture. |

For example, a missing argument to `split()` gives `F452`, not a mode
error. In native Rust, match `EngineError::PureCacheMiss` for `F803`;
`EngineError::ExecutionError` now identifies a host failure instead.
The recorded `agent` CLI reports only known compile-time identifiers and
omits private details. It does not forward arbitrary extension strings.
Typed stop reasons such as `handler_failed` and guard decisions are separate
from human-readable diagnostics.

## Fast troubleshooting map

- Parse issues first (`F001/F002/F003`)
- Then placement/schema (`F452`)
- Then types (`F451/F453`)
- Then dependency graph (`F401/F405/F505`)
- Then runtime mode/policy (`F801/F803/F454/F455/F902`)
