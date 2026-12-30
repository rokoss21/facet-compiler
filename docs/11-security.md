---
permalink: /11-security.html
title: Security
---

# 11. Security Model (Spec v2.1.3)

This page mirrors normative security behavior from §§16–17.

## 1) Hermetic compilation boundary

Phases 1–2 must be hermetic:

- no network access
- no filesystem access outside import roots
- no environment leakage
- deterministic behavior

## 2) Import sandbox

`@import` must be constrained to allowlisted roots.
Disallowed import patterns must raise `F601`:

- absolute paths
- `..` traversal
- URL imports
- outside allowlisted roots

Import cycle must raise `F602`.

## 3) Runtime I/O restrictions

Runtime I/O is allowed only through:

- `@input`
- registered Level-1/2 lenses under mode/policy/guard rules

Anything else must raise `F801`.

## 4) Policy and runtime guard

Hypervisor must enforce fail-closed runtime guard for guarded operations:

- `tool_call`
- `lens_call` (Level-2 always; Level-1 in exec mode)
- `tool_expose` before emitting schemas: omit denied tools and record the decision (§18.1.3)
- `message_emit` if enabled by the host

Guard decision must happen **before** prohibited external initiation.

**Decision context (§16.4.2).** Each decision uses the operation, its canonical
name, effect class, execution mode (`pure` or `exec`) and FACET profile
(`core` or `hypervisor`). For example, exposing `Orders.reserve` and calling
it have the same name and declared effect but different operations. A message
uses its section ID and a null effect, not an implicit `read`.

The Rust renderer rejects an unknown mode or profile with `F455` when deciding
visibility. A host identifier such as `local.default.v1` belongs in
`host_profile_id`, not `profile`. The profile is bound in the Appendix F.4
chain seed, not repeated on each event. Core does not dispatch calls.

**Compiler behavior (§16.6.3).** The reference host has no implicit read
allowlist. Without a matching active `allow` rule, guarded tool and lens calls
are denied, even if the document sets the operation default to `true` or
`"allow"`. Exposure alone never authorizes execution. A matching active
`deny` rule takes precedence.

## 5) Fail-closed error split

- `F454`: deterministic policy deny
- `F455`: guard undecidable/evaluation failure

`F455` must not replace `F454` when deterministic deny is available.

## 6) Effect classes

Standard effects: `read`, `write`, `external`, `payment`, `filesystem`, `network`.

Key rules:

- `read` is non-mutating by contract
- classes are not interchangeable
- Level-1/2 lenses require declared `effect_class` (`F456` if missing/invalid)

## 7) Provenance artifact

Hypervisor run/test may emit Execution Artifact with:

- guard decisions sequence
- per-event input hash
- hash-chain head seeded with document/policy/profile/mode/policy_version
- optional attestation envelope

For signed Appendix F heads, [configure out-of-band key discovery](06-cli.md#verify-an-appendix-f-signature).
Without `--trust-policy`, `verify` does not authenticate signatures. Even a
trusted signature is not proof of a tool's effect or authorization to retry.

Artifacts are private. A hash of a short input may reveal its value by
comparison. Do not publish the original chain or input digests as telemetry.
Use [redacted summaries](06-cli.md#private-evidence) for offline reporting.
Only trusted contract names belong in diagnostics; keep credentials out of
source, fixtures and identifiers. Local files are not encrypted by the CLI.
