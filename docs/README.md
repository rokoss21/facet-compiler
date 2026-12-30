---
permalink: /README.html
title: Documentation Hub
---

# FACET Documentation (Spec-First)

**fct 0.2.0-alpha.10** targets FACET 2.1.3 by default and [FACET 2.2.0-alpha.10](https://github.com/rokoss21/facet-standard/blob/565e5231749e123561ca7f96781df28ae663c151/SPECIFICATION.md) by opt-in.
If any page conflicts with the spec, the spec is authoritative.

## Source of Truth

- [FACET v2.1.3 Production Language Specification](https://github.com/rokoss21/facet-compiler/blob/master/FACET-v2.1.3-Production-Language-Specification.md)
- [Migration & conformance checklist](14-v2.1.3-migration-checklist.html)
- [Project README](https://github.com/rokoss21/facet-compiler/blob/master/README.md)

## Recommended Order

1. [Quick Start](01-quickstart.html)
2. [Tutorial](02-tutorial.html)
3. [Examples Guide](05-examples-guide.html)
4. [CLI Reference](06-cli.html)
5. [Architecture](03-architecture.html)
6. [Execution Model](15-execution-model.html)
7. [Type System](04-type-system.html)
8. [Lenses](08-lenses.html)
9. [Testing](09-testing.html)
10. [Security](11-security.html)
11. [Errors](12-errors.html)
12. [Import System](13-import-system.html)
13. [FAQ](faq.html)

## Scope Guarantee

Examples use the default edition unless marked [preview](04-type-system.html#preview-constrained-interfaces).
No legacy `@system.role/model/instructions/temperature` or `@context.documents` patterns are used as valid syntax.
