---
permalink: /11-security.html
title: Security
---

# 11. Security Model

The baseline is FACET 2.1.3, §§16–18. The alpha.12 change is marked separately.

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

While evaluating a FACET contract, §17.3 permits runtime I/O only through:

- `@input`
- registered Level-1/2 lenses under mode/policy/guard rules

Anything else during that evaluation must raise `F801`.

Provider communication is a separate host action after request construction
(§1). The [opt-in HTTP host](20-adapters.md#optional-native-http-transport)
requires explicit Exec mode. A contract cannot select its endpoint, supply
its authentication header or use it as a lens. Sending a request discloses
its contents to the selected server, even when tool calls are later denied.
The host must decide what data may leave the process before sending it.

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

### Explicit tool exposure

**Opt-in FACET 2.2.0-alpha.12, policy version `"2"`.** The same document
without a selector uses 2.1.3 and policy version `"1"`. This compiler
historically exposed candidate schemas by default through alpha.11.
The migration changes visibility, not call permissions.

```facet
@meta
  facet_version: "2.2.0-alpha.12"
@interface Tasks
  fn get() -> string (effect="read")
@system
  content: "Check the task."
  tools: [$Tasks]
@policy
  allow: [{id: "show", op: "tool_expose", name: "Tasks.get"}]
```

Run `facet-fct run --input tasks.facet --pure --format json` with the
[review build](06-cli.html#install-alongside-a-released-binary). Compare
`tools` with the `tool_expose` event in `execution.json`:

| Policy in alpha.12 | Request | Exposure event |
|---|---|---|
| As above | One schema | Allowed by `show` |
| Remove the entire policy, or change the operation to `tool_call` | `tools: []` | Denied, no matching grant |
| Add a matching active deny | `tools: []` | Denied by the first matching deny |

A permissive default cannot replace the grant. An exposure denial leaves
the system message intact. Core does not support interface declarations.
When upgrading, regenerate hashes and approvals from the selected edition;
never rewrite the version field on an old record.

## 5) Fail-closed error split

- `F454`: deterministic policy deny
- `F455`: guard undecidable/evaluation failure

`F455` must not replace `F454` when deterministic deny is available.

## 6) Effect classes

Standard effects: `read`, `write`, `external`, `payment`, `filesystem`, `network`.

Key rules:

- `read` is non-mutating by contract. The host must enforce this, for example by passing a read-only handle. A declaration cannot sandbox arbitrary host code.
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
