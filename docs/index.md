---
permalink: /
title: FACET v2.1.3 Documentation
---

# FACET v2.1.3 Documentation

FACET is a deterministic NADL compiler/runtime contract language.
The guides use **FACET 2.1.3** by default. The review build **fct 0.2.0-alpha.1**
also supports [preview interface constraints](04-type-system.html#preview-constrained-interfaces).
That syntax requires an explicit [FACET 2.2.0-alpha.1](https://github.com/rokoss21/facet-standard/blob/1fdda2c90d71d2817f674c079a0491be3053ed74/SPECIFICATION.md) selector.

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
- [Lenses](08-lenses.html)
- [Testing](09-testing.html)
- [Security](11-security.html)
- [Error Codes](12-errors.html)
- [Import System](13-import-system.html)
- [API Reference](07-api-reference.html)
- [FAQ](faq.html)

## Normative References

- [FACET v2.1.3 Production Language Specification](https://github.com/rokoss21/facet-compiler/blob/master/FACET-v2.1.3-Production-Language-Specification.md)
- [v2.1.3 Migration Checklist](14-v2.1.3-migration-checklist.html)
- [MIGRATION Summary](https://github.com/rokoss21/facet-compiler/blob/master/MIGRATION.md)
