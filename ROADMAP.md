# Completeness roadmap

FACET today is a working deterministic **request-construction** compiler and a
written-but-not-yet-executed standard for **agent execution**. This file tracks
what separates the second half from the first. Ordered by leverage.

Status legend: `[ ]` not started · `[~]` in progress · `[x]` done

---

## 1. Make conformance measurable

The specification carries 235 `MUST` and 38 `MUST NOT` statements. The
conformance suite is 8 fixture files. The gap is not theoretical: CI was fully
green while `@input` rejected every composite FTS type, and while the minimal
`@context` schema printed in §12.2 did not parse. A suite that cannot catch
that is a smoke test, not a conformance suite.

- [x] Extract every normative statement from the specification into a
      machine-readable inventory, keyed by content hash so entries survive
      renumbering (`scripts/extract_requirements.py`) — 206 statements
- [x] Report coverage per specification chapter; fail CI when it regresses
      (`scripts/conformance_coverage.py`, `Spec Coverage` job). The map cannot
      cite a test that does not exist, and cannot point at a statement that no
      longer exists
- [~] Map existing tests to the requirements they cover — 6 of 206 mapped;
      ~200 tests exist, so most of the gap is unattributed coverage rather than
      missing coverage
- [ ] Fill gaps by risk order: §5 syntax → §8 FTS → §11 layout → §16 policy
- [ ] Publish the coverage report next to the compliance report

**Done when** every `MUST` is either covered by a named test or explicitly
recorded as untestable-here with a reason.

## 2. Close the execution loop

`run` builds one canonical request and stops. `ToolExecutor` exists but only
`test_runner` calls it, through mocks. So the whole of §16 — Runtime Guard,
effect classes, fail-closed denial — and Appendix F's hash chain are exercised
only in simulation. Deterministic agent execution is specified, not executed.

- [ ] Host runtime: canonical JSON → provider → parse tool calls → guard →
      `ToolExecutor` → next turn
- [ ] Multi-turn Execution Artifact: one hash chain across the whole run
- [ ] Replay: re-run a recorded artifact and assert an identical chain head
- [ ] `F454` / `F455` raised from a real denied call, not a mock

**Done when** an agent run that calls a tool produces a verifiable provenance
chain, and replaying it reproduces the chain head byte for byte.

## 3. Ship one real adapter

`target_provider_id` is hardcoded to `"unknown-provider"` in
`src/commands/run.rs`, and there is no `adapters/` directory. The
cross-vendor promise — the reason Canonical JSON exists — has no
implementation and no test.

- [ ] One adapter end to end (Anthropic or OpenAI), including tool schema
      rendering and turn sequencing
- [ ] Recorded-response tests proving Canonical JSON semantics survive the
      translation
- [ ] `target_provider_id` reflects the real target and enters the hashes
- [ ] Document what an adapter must preserve, as a conformance obligation

**Done when** the same contract runs against two providers and differs only
where the providers genuinely differ.

## 4. Second implementation

A standard with one implementation is a design. Nothing has yet tested that a
second implementer, reading only the specification, reaches the same bytes.

- [ ] Minimal second implementation (Core profile is enough) in another
      language
- [ ] Cross-implementation test: identical input → identical
      `document_hash` and Canonical JSON
- [ ] Fold every divergence back into the specification as a clarification

**Done when** two independent implementations agree on hashes for the whole
example corpus.

---

## Closed

- [x] Five spec-conformance defects in the parser, `@input` validation, Token
      Box Model, `json()` lens and CLI output (0.1.3, #9)
- [x] Block-form nested maps and lists; unquoted `@test` assertions (0.1.4, #10)
- [x] §11.3 clarified: `effective_min = min(min, size)` — a `min` larger than a
      section can no longer break the budget
- [x] Every documented `facet` example is compiled in CI
      (`scripts/check_doc_examples.py`)
- [x] Apple Silicon release binaries
