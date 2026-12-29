# Completeness roadmap

FACET compiles request contracts. The host execution loop currently replays
recorded responses and invokes synthetic handlers. Live transports and durable
operation recovery are separate work.

Status legend: `[ ]` not started · `[~]` in progress · `[x]` done

---

## 1. Make conformance measurable

Use the [generated report](docs/conformance/coverage-report.md) for current
counts. It measures named test mappings, not implementation completeness.

- [x] Extract normative statements from the pinned specification into a
      machine-readable inventory, keyed by content hash so entries survive
      renumbering (`scripts/extract_requirements.py`)
- [x] Report coverage per specification chapter; fail CI when it regresses
      (`scripts/conformance_coverage.py`, `Spec Coverage` job). The map cannot
      cite a test that does not exist, and cannot point at a statement that no
      longer exists
- [x] Establish an initial baseline of named test mappings
- [ ] Prioritize §16.6 guard enforcement, §17 boundaries and Appendix F
- [x] Fail CI if the specification, inventory or checked-in report drifts
      (`scripts/check_spec_sync.py`)

**Done when** every `MUST` is either covered by a named test or explicitly
recorded as untestable-here with a reason.

## 2. Close the execution loop

`run` builds one canonical request and stops. `agent` replays multiple turns
and reports guard decisions separately from mock handler dispatches.

- [x] Host runtime: canonical JSON → model → parse tool calls → guard →
      `ToolExecutor` → next turn (`facet-fct agent`, `src/commands/agent.rs`).
      The model sits behind a `ModelClient` trait so this stays a runtime, not a
      vendor wrapper; `ScriptedClient` replays recorded turns
- [x] Multi-turn Execution Artifact: one hash chain across the whole run, with
      contiguous `seq` over every turn
- [x] Replay: the same script reproduces the chain head byte for byte
- [x] `F454` raised from a real denied call, and the denied decision is still
      written to the artifact — a refused run is exactly when provenance matters
- [ ] `F455` from a genuinely undecidable guard state (needs a condition that
      fails at evaluation time, not a policy that says no)
- [ ] Feed tool results back through the contract rather than as appended
      messages, so a turn is a compiled artifact rather than a patched payload

**Done when** an agent run that calls a tool produces a verifiable provenance
chain, and replaying it reproduces the chain head byte for byte. *(Reached for
the scripted client; a real provider arrives with item 3.)*

## 3. Provider adapters and end-to-end conformance

Canonical JSON is provider independent. Test that vendor-specific wire
formats preserve its semantics without having to make a live model call.

- [x] Make the canonical form actually provider-agnostic first: canonical tools
      carry no vendor envelope and keep the `Interface.fn` identity policy
      matches on. An adapter cannot be written honestly against a canonical form
      that is already one vendor's shape and has dropped the guard's identity
- [x] OpenAI-compatible Chat Completions recordings in `OpenAiCompatAdapter`.
      Name mangling is reversible and refuses collisions
- [x] Recorded-response tests proving Canonical JSON semantics survive the
      translation, at unit level and through `facet-fct agent --provider`
- [x] `target_provider_id` reflects the real target. It does *not* enter the
      provenance chain: Appendix F.4 enumerates the seed and the target is not
      in it — the chain is about guarded operations, not about where the request
      went
- [x] Document what an adapter must preserve (`docs/20-adapters.md`)
- [ ] HTTP transport behind a feature flag, so neither CI nor a
      contract-compilation workflow needs a network stack
- [x] Second recorded-response adapter (Anthropic Messages), including ordered
      system blocks, native client tool input and terminal-status rejection
- [ ] Native multi-turn provider continuation with tool-result content blocks
      and preserved assistant blocks; currently the CLI appends canonical text
- [ ] Full input and output schema validation at the dispatch boundary

**Done when** the same contract runs against two providers and differs only
where the providers genuinely differ. *(Two recorded-response adapters are implemented; live transport and native
continuation remain.)*

## 4. Second implementation

A standard with one implementation is a design. Nothing has yet tested that a
second implementer, reading only the specification, reaches the same bytes.

- [x] Minimal second implementation: `conformance/second_impl`, Core profile,
      Python, written from the specification text rather than from this source
- [x] Cross-implementation check over the example corpus, gated in CI; a new
      divergence fails, a documented one does not
- [~] Fold every divergence back into the specification. Four were found:
      §7.2 import splicing is **fixed** (it decided `document_hash`, so two
      implementations disagreed on a contract's identity); three remain open in
      `conformance/second_impl/DIVERGENCES.md` — Core's handling of `$`
      references in messages, Core reporting a budget it does not enforce, and
      multi-line inline literals that Appendix B's grammar cannot derive
- [ ] An implementation written by someone else. This one shares an author with
      the reference, so it tests whether the text is *sufficient*, not whether
      it is *unambiguous to a stranger*

**Done when** two independent implementations agree on hashes for the whole
example corpus. *(They agree on every Core-profile document, including across
imports, once §7.2 was pinned.)*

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
