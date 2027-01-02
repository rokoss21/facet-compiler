---
permalink: /
title: fct 0.2.0-alpha.12
---

# FACET Compiler: fct 0.2.0-alpha.12

Build a request from a contract and typed inputs, inspect the messages and
tools, then test failure cases offline. [Start here](01-quickstart.html).

The [released binary](https://github.com/rokoss21/facet-compiler/releases/tag/v0.1.4)
is v0.1.4. These guides also cover the review compiler on `review/provider-turn-safety`.
The guides use **FACET 2.1.3** by default. The development build **fct 0.2.0-alpha.12**
also supports [preview interface constraints](04-type-system.html#preview-constrained-interfaces).
Alpha.12 requires [explicit exposure](11-security.html#explicit-tool-exposure) before a tool schema appears in the request.
All twelve preview editions support constrained signatures. For [recorded attempt replay](06-cli.html#offline-replay) with the native Rust operation ledger, use the explicit [FACET 2.2.0-alpha.12](https://github.com/rokoss21/facet-standard/blob/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/SPECIFICATION.md) selector.

To inspect a stopped agent without replaying a tool, use [run checkpoints](19-agent-loop.html#run-checkpoints).

[Private evidence](06-cli.html#private-evidence) explains which outputs are safe to log and how to retain a local artifact.

## Core Position

- FACET standardizes contract syntax, type checks, merge/resolution, and canonical JSON rendering.
- FACET constrains runtime behavior with budget, gas, profile/mode rules, and policy guardrails.
- FACET does **not** standardize model inference internals.

## Quick Path

1. [Quick Start](01-quickstart.html)
2. [Tutorial](02-tutorial.html)
3. [Examples Guide](05-examples-guide.html)
4. [CLI Reference](06-cli.html)

## Deep Dives

- [Architecture](03-architecture.html)
- [Execution Model](15-execution-model.html)
- [Type System](04-type-system.html)
- [Lenses](08-lenses.html), including [literal vs. regex replacement](08-lenses.html#replacement-in-the-review-compiler)
- [Testing](09-testing.html)
- [Native guard latency: protocol, samples and limits](17-benchmark-report.html)
- [Build a support request](16-production-scenario.html)
- [Security](11-security.html)
- [Error Codes](12-errors.html)
- [Import System](13-import-system.html)
- [API Reference](07-api-reference.html)
- [FAQ](faq.html)

## Specification and migration history

- [FACET v2.1.3 Production Language Specification](https://github.com/rokoss21/facet-compiler/blob/master/FACET-v2.1.3-Production-Language-Specification.md)
- [Historical v2.1.3 Migration Checklist](14-v2.1.3-migration-checklist.html)
- [MIGRATION Summary](https://github.com/rokoss21/facet-compiler/blob/master/MIGRATION.md)
