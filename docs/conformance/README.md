# Specification coverage

## What this measures

`requirements.json` is every normative statement in the specification — each
paragraph or list carrying `MUST`, `MUST NOT`, `SHOULD` or `SHOULD NOT` —
extracted automatically and keyed by a hash of its text. `coverage.json` points
each covered statement at the tests that exercise it.

**"Covered" means "attributed to a named test", not "implemented".** The
compiler has ~200 tests, most of which exercise requirements nobody has yet
written down as a mapping. A low percentage here is a statement about the map,
not about the compiler.

The number exists because the alternative was worse: CI was fully green while
`@input` rejected every composite type and while the `@context` schema printed
in §12.2 did not parse. A suite that green-lights that is not measuring
conformance, and without a per-requirement map there is no way to see it.

## Workflow

Re-extract after editing the specification:

```bash
python3 scripts/extract_requirements.py \
  FACET-v2.1.3-Production-Language-Specification.md \
  --out docs/conformance/requirements.json
```

Report coverage, and list what is still unattributed:

```bash
python3 scripts/conformance_coverage.py --list-uncovered
```

Add a mapping when a test pins a requirement:

```json
"667e77f193b55504": {
  "tests": ["spec_conformance_regressions::input_accepts_list_type"],
  "note": "§14.3 runtime input validation against the declared FTS type"
}
```

Record a statement that genuinely cannot be tested here — a host obligation, or
a requirement on a different layer — with a reason instead of a test list:

```json
"4c2b...": { "untestable": "host profile obligation; no observable behaviour in this implementation" }
```

## Guardrails

The report fails when:

- a mapping points at a statement that no longer exists (the text was reworded,
  so the mapping has to be re-pointed rather than silently drifting)
- a mapping cites a test that does not exist — a coverage map full of fictional
  references is worse than no map
- coverage falls below the baseline recorded in CI

Both failure modes are verified by deliberately breaking the map and checking
that the tool reports it.

## Priority

Fill gaps by risk, in this order:

1. **§5 syntax** — every parse rule; this is where two of the five 0.1.3 defects lived
2. **§8 / §14 types** — FTS assignability and runtime input validation
3. **§11 layout** — the Token Box Model is the guarantee people buy
4. **§16 policy** — 65 statements, the largest chapter, currently exercised only
   through mocks (see ROADMAP item 2)
