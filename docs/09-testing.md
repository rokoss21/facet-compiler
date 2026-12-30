---
permalink: /09-testing.html
title: Testing
---

# 09. Testing with `@test` (Hypervisor)

`@test` is required for Hypervisor profile conformance.

## Minimal syntax

This section 15 fragment illustrates the four test sections. It assumes a contract
with variables, messages and `WeatherAPI.get_current`. For a standalone
example, use the [example file](#example-file) below.

```facet
@test "basic"
  vars:
    username: "TestUser"
  input:
    query: "hello"
  mock:
    WeatherAPI.get_current: { temp: 10, condition: "Rain" }
  assert:
    - canonical.messages[0].role == "system"
    - canonical contains "hello"
    - telemetry.gas_used < 5000
```

## Semantics

- each test runs in isolation
- `vars` overrides variables in test environment (still type-checked)
- `input` supplies runtime values for `@input`
- `mock` intercepts interface calls by fully-qualified name
- assertions run against:
  - `canonical`
  - `telemetry`
  - `execution` (recommended, if artifact exposed)

## Example file

```facet
@vars
  query: @input(type="string")

@system
  content: "You are helpful."

@user
  content: $query

@test "query-roundtrip"
  input:
    query: "hello"
  assert:
    - canonical.messages[1].role == "user"
    - canonical contains "hello"
```

Run:

```bash
facet-fct test --input test_example.facet
```

## Pure mode expectations

In pure mode tests:

- Level-1 cache miss → `F803`
- disallowed I/O → `F801`
- policy/guard deny/undecidable → `F454` / `F455`

The [weather mock](05-examples-guide.html)
exercises the guard in the review compiler's default 2.1.3 runner.
A policy allow does not override Pure mode. For the standalone example
above, both `--pure` and `--exec` pass without a tool call.

## Practical tips

- keep tests deterministic (fixed inputs/mocks)
- assert on canonical structure and key values
- add policy tests for allow/deny behavior
- `facet-fct inspect` shows the base document, not a test's input or overrides.
  For per-test results use `facet-fct test --input test_example.facet --output json`.
  Treat the report as private.
