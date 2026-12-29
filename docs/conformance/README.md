# Specification coverage

## What this measures

`requirements.json` is an automated inventory of paragraphs and list entries
containing normative keywords. The extractor skips code examples, change
history and Appendix E. An extracted statement may contain several obligations
or only introduce a list. `coverage.json` maps statement IDs to test functions.

**"Covered" means "attributed to a named test", not "implemented".** See the
[generated report](coverage-report.md) for current counts. This is not line
coverage, a completeness proof, or the historical migration checklist.

The number exists because the alternative was worse: CI was fully green while
`@input` rejected every composite type and while the `@context` schema printed
in §12.2 did not parse. A suite that green-lights that is not measuring
conformance, and without a per-requirement map there is no way to see it.

## Workflow

See the [offline review](offline-review.md) for the trust boundary,
version decision, behavior changes and binary comparison procedure.

The [baseline manifest](baseline.json) records the first locked review build,
not a released version or a moving HEAD. Its compiler SHA refers to the
source commit before the manifest was added. The spec SHA identifies
`rokoss21/facet-standard:SPECIFICATION.md`, not a compiler commit.

```bash
# From the compiler root, without a network connection:
python3 scripts/check_spec_sync.py
python3 scripts/test_spec_sync.py
# Also compare the bytes at the pinned revision, if the clone is available:
python3 scripts/check_spec_sync.py --standard ../facet-standard
```

CI fetches the exact standard revision, not the tip of its default branch.
The local gate checks the digest and compares newly generated files in a
temporary directory. It never updates the tracked files.

Re-extract after editing the specification:

```bash
python3 scripts/extract_requirements.py \
  FACET-v2.1.3-Production-Language-Specification.md \
  --out docs/conformance/requirements.json
```

Report coverage, and list what is still unattributed:

```bash
python3 scripts/conformance_coverage.py --baseline 69 --list-uncovered \
  --markdown docs/conformance/coverage-report.md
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

The sync tests use temporary copies to check drift and invalid mappings.

## Priority

Start with guard timing and decisions (§16.6), I/O and import boundaries
(§17), and event integrity (Appendix F). Include negative cases and actual
handler counts. No safety-critical waiver is acceptable. Continue with syntax,
types, layout and cross-implementation interoperability.
