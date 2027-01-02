# Specification coverage

## What this measures

`requirements.json` is an automated inventory of paragraphs and list entries
containing normative keywords. The extractor skips code examples, change
history and Appendix E. Of the 264 entries in alpha.12, 263 introduce
requirements or recommendations. The remaining entry, `7c71e8d17f990635`,
defines the RFC 2119 vocabulary in §2. It stays in the inventory as
`notation`, not a prohibition, test or waiver. Only that exact normalized
sentence in §2 qualifies. An entry may introduce an entire list; a mapping
of its ID in `coverage.json` is not proof of every subcase.

**"Covered" means "attributed to a named test", not "implemented".** See the
[generated report](coverage-report.md) for current counts. This is not line
coverage, a completeness proof, or the historical migration checklist.

The number exists because the alternative was worse: CI was fully green while
`@input` rejected every composite type and while the `@context` schema printed
in §12.2 did not parse. A suite that green-lights that is not measuring
conformance, and without a per-requirement map there is no way to see it.

## Profiles and evidence

[Profile and command tests](../../tests/reference_cli_tests.rs) run the same
imported literal contract with a seven-byte budget. Core keeps all nine
bytes of content without emitting an execution artifact. Hypervisor packs
the same request to seven bytes. The document and policy hashes agree.

| Profile in the review CLI | What is exercised | Boundary |
|---|---|---|
| Core, Pure (alpha.10–12) | Phases 1, 2 and 5; literal lookups, imports, ordering, gates and policy hashes | No DAG, layout, tool dispatch or execution artifact. Hypervisor-only expressions fail with F801 after parsing. |
| Hypervisor, Pure | Five phases, isolated tests, multimodal digests, tool exposure, gas and evidence | Level 1 cache miss: F803. Level 2: F801. No live dispatch tested. |
| Hypervisor, Exec | Runtime input, guarded operations and recorded outcomes, including denials | Synthetic handlers and recorded turns do not establish third-party behavior. |

These are language profiles, not the [integration levels](https://github.com/rokoss21/facet-standard/blob/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/docs/compliance-levels.md)
defined separately for FACET 2.1.3, or the §9 lens trust levels 0–2.

| Integration level | Evidence and limits |
|---|---|
| L0: conceptual | Examples and descriptions alone establish no implementation guarantee. |
| L1: structural | Canonical request and schema comparisons cover the named fixtures, not every consumer. |
| L2: deterministic | Fixed inputs, host configuration and caches in Pure mode. Not a guarantee about live providers or volatile effects. |
| L3: reference | Not claimed. The preview inventory is not an independent certification or the full golden suite for 2.1.3. |

## Exposure and policy identity

[RFC 0018 vectors](../../tests/fixtures/tool_exposure.json) compare six
policies in alpha.11 and alpha.12, in both execution modes. The tests check
the actual tool list, rule ID, policy hash and event chain. A second set
checks that a recomputed chain cannot hide a mismatched edition in either
Appendix F or an attempt receipt. Core compares policy hashes, not calls.
The read-effect test uses a host-owned read-only handle and compares the
external file before and after execution. It does not certify other handlers.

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

The [current edition manifest](edition.json) pins [FACET 2.2.0-alpha.12](https://github.com/rokoss21/facet-standard/blob/2efbc240191cb9d9c5acbbbbe76abfc3dc1d656c/SPECIFICATION.md),
the compiler and policy versions, all eleven prior previews and the RFC 0003 and 0007 through 0018 vectors.
CI fetches that exact revision. It compares the current specification,
the frozen 2.1.3 and alpha.1 through alpha.11 archives and all thirteen fixtures against that checkout.
The initial baseline stays immutable. Run these checks with Python 3.11 or newer.
The local gate checks the digest and compares newly generated files in a
temporary directory. It never updates the tracked files.

For RFC 0016, run `python3 conformance/second_impl/check_portable_core.py ./target/release/facet-fct`.
This compares exact Core bytes and exit statuses for alpha.10 through alpha.12 on the shared portable
subset. Run `python3 conformance/second_impl/cross_check.py ./target/release/facet-fct examples/spec`
for the full example corpus. For each portable edition the three Core requests
must match byte for byte; the other nine must be rejected by both implementations
with primary F801, no stdout and no artifact. The original 2.1.3 examples retain
their pinned source hashes. [Profile expectations](../../conformance/second_impl/DIVERGENCES.md)
check Core's full text and Hypervisor's packed text separately, without waivers.

Re-extract after editing the specification:

```bash
python3 scripts/extract_requirements.py \
  FACET-v2.2.0-alpha.12-Language-Specification.md \
  --out docs/conformance/requirements.json
```

## Source and resolution checks

[Source form regressions](../../tests/source_form_tests.rs) exercise §§3–7 in
Rust. They check normalized byte ranges, strings and scalar kinds, attribute
atoms, ordered AST entries, repeated blocks and keyed overlays.

[Located AST tests](../../tests/located_ast_tests.rs) check §6 against normalized
source slices, including repeated literals, nested key kinds, policy lists,
variable path segments, input defaults and individual lens arguments. The
Rust API `fct_parser::parse_document_located` keeps import directives in a
single module. [Inspect](../06-cli.md#inspect) uses that same parser on the
expanded source for `ast.syntax`; the existing `ast.blocks` remains the
merged execution view. The two views are tested in 2.1.3 and alpha.12.
This is not a file-to-file source map or a record of runtime input values.

The [Core comparison](../../conformance/second_impl/check_portable_core.py)
checks the Rust CLI and independent Python Core on the same alpha.10, alpha.11 and
alpha.12 documents. For imports, the test fixes the expected normalized
bytes separately from both implementations. The resolved source includes
exactly one LF after each substitution, even for an import at EOF. Existing
hashes from builds that retained extra module newlines or omitted this LF
can differ. Rebuild affected contracts; do not rewrite historical evidence.

The named-test count describes this workspace, not certification of every
profile. In particular, the Python Core checks do not test Hypervisor
dispatch or imply equivalent coverage in WASM, the SDK or MCP.
The [standalone WASM check](../../crates/fct-wasm/README.md#verify-the-boundary)
separately compares Node and Chromium with native Pure request bytes;
it does not test tool execution.

## Policy and effect checks

The [policy contract tests](../../tests/policy_contract_tests.rs) compare the
resolved policy, R-DAG digest and rendered digest against an independently
constructed version-1 envelope. Rules without IDs append even if identical;
IDs in different lists do not collide. Changing a referenced input changes
the decision, not the policy text. The [CLI test](../../tests/evidence_tests.rs)
checks both decisions, their rule IDs and the resulting chains in Pure and Exec.

The [portable suite](../../conformance/second_impl/check_portable_core.py)
also checks imported rule overlays and expected errors in both Core
implementations. Core checks conditions but does not dispatch. The validator
skips reference resolution after a statically decisive `all` or `any` operand
while still enforcing the syntax of every branch. Runtime-dependent
conditions still require guard evaluation.

[Effect tests](../../tests/guard_defaults_tests.rs) require valid effects
before the first external lens invocation. [Operation tests](../../tests/operation_retry_tests.rs)
reject non-read effects on the read route, even with a matching grant. They
cannot prove that a host handler declaring `read` does not mutate external
state. An explicit exposure grant in alpha.12 makes a tool visible but
does not permit its invocation.

[Policy source tests](../../tests/policy_source_tests.rs) check quoted keys
in inline and block rules, including escaped identifiers, skipped conditions
and both sides of import overrides. Rust checks nested entries before reducing
them to plain ordered maps. Source spans apply to FACET syntax only:
decoded maps supplied directly by a host carry no source spelling.

The same suite changes locale settings, time zone, home, working directory,
an environment flag and a local file. The request objects and Appendix F
bytes agree for fixed inputs within each mode. The shared
[decision function](../../crates/fct-engine/src/call_guard.rs) evaluates the
provided data. This is not a sandbox test or a proof about external handlers.
Interleaved imports also check canonical order within all three roles, with
and without a drop and truncation. Core keeps all nine messages at both budgets.

## Profiles, inputs and empty sections

The [CLI tests](../../tests/profile_input_tests.rs) exercise Core's literal-only
variables and policy hash without an execution artifact. The
[portable checks](../../conformance/second_impl/check_portable_core.py) compare
both Core implementations on alpha.10 through alpha.12, including nested pipelines
(`F801`), malformed calls (`F003`), metadata keys and layout configuration.

In Hypervisor, a missing input can select a default; an explicit null must
satisfy its declared type. Gates use the type of the selected field, not the
parent struct. A false gate excludes the message before layout and guard
recording. A retained empty string is still a message, even at zero budget;
only a dropped section is skipped by the renderer on account of layout.
These fixes can change the message list and guard chain for affected inputs
on both the default and preview editions. Rebuild affected requests rather
than treating previous evidence as evidence for a new run.

Host identity and budget tests cover the local CLI configuration, not changes
to a host's asset codecs or a certification of all host profiles.

## Layout boundaries

The [layout tests](../../tests/layout_boundary_tests.rs) check the default
critical state, normalized UTF-8 size rather than estimated tokens, and 175
combinations of text, minimum and budget. [CLI evidence](../../tests/profile_input_tests.rs)
checks role numbering across a drop. The [independent prefix search](../../conformance/second_impl/check_layout.py)
compares a critical byte and one flexible string against Pure Hypervisor on
the default and preview editions. It does not implement the full Hypervisor,
multimodal packing or arbitrary strategies.

A byte floor can land inside a character. For example, a flexible `é` with
`min: 1` cannot fit in one byte: keeping half the character is invalid and
retaining an empty string violates the minimum. If another flexible section
can absorb the deficit, fct keeps the first one. If a deficit remains after
the ordinary pass, fct drops whole remaining flexible sections in packing
order until the layout fits. This is a local recovery for previously
over-budget layouts, not an extra ordering guarantee for other hosts.
Critical overflow remains `F901`; Core never packs. Rebuild affected
requests and retain previous guard evidence separately.

## Lens registry and compute limits

[Gas boundary tests](../../tests/gas_boundary_tests.rs) check registration
and Level 0 classification of all 13 Appendix A lenses, metadata and sampled
costs of built-ins. They do not certify all possible lens inputs or prove
that every behavioral change increments the lens version.

The native CLI and test runner share a gas meter across variables, message
content and layout. A custom lens checks both kinds of nested arguments.
With two one-unit arguments and a seven-unit outer step, a limit of eight
charges two, returns `F902` and never enters the outer handler. A limit of
nine permits one entry. No charge is made for unused strategies. The meter
rejects arithmetic overflow rather than wrapping the counter.

Callers composing phases directly should pass the same `GasContext` to
`resolve_message_value_with_gas` and `TokenBoxModel::allocate_with_gas`.
The standalone convenience methods create a fresh default meter (10000)
per call. They do not share a request-wide budget across independent calls.

[Replacement regressions](../../tests/replace_boundary_tests.rs) pair a
behavior change with a lens version change (§9.1) and exercise the host's
§9.9 regex boundary. The built-in `replace` uses literal v1 for 2.1.3 and
alpha.1 through alpha.10, restricted v2 for alpha.11 and alpha.12. See the
[limits and migration example](../08-lenses.md). The selected registry is
shared by reactive compute, message evaluation and layout. Native hosts
that bypass the R-DAG should select the edition explicitly; host-registered
implementations are not certified by testing built-ins.

The version tests cover this migration, not automatic detection of future
behavior changes.

## Strategy and phase checks

The [strategy cases](../../tests/strategy_boundary_tests.rs) exercise the
[alpha.11 and alpha.12 host restriction](../08-lenses.md#choosing-a-layout-strategy)
in both modes, including skipped sections and the native API. Deletion of
single-character matches cannot create another match, has zero positive
replacement growth, and preserves UTF-8. Trimming last is idempotent.
The built-ins use neither host state nor I/O. Totality here is about the
string transformation, not immunity to gas or resource limits. The host
rejects custom handlers even under built-in names. Native embedders must
select the preview edition before using layout directly. No such coverage
is claimed for historical paths or for a multimodal transformation.

The [phase cases](../../tests/phase_transition_tests.rs) compare actual
lens order with the inspected plan after an import and an override. They
also compare the validated AST before and after success, failed compute
and isolated test overrides. This checks engine behavior, not whether a
Rust owner can mutate its own data. A staged CLI fixture removes one
error at a time: missing import, unsupported strategy, missing input,
then critical overflow. Only a successful render writes the request and
artifact in a fresh directory. [Evidence tests](../../tests/evidence_tests.rs)
recompute the Appendix F head across editions and verify report parity.
See [request and evidence boundaries](#request-and-evidence-boundaries)
for the separate provider-payload checks in §10.5.

## Diagnostic boundaries

The [error matrix](../../tests/error_catalog_matrix_tests.rs) checks the
primary identifier for all 20 standard codes, not a substring of the message.
It also covers native host failures, standard errors taking precedence over
host checks, and redaction by the recorded agent. The tests do not assert
that arbitrary third-party extensions follow the naming rules.

## Extension boundaries

The [source cases](../../tests/source_form_tests.rs) and independent Core
check both extension facet spellings, unknown cardinality and qualified
lens syntax before profile enforcement. The [registry and guard cases](../../tests/guard_defaults_tests.rs)
check registration collisions, exact and dotted-prefix policy matching,
typed dispatch, edition isolation and the RFC 0006 materialized digests.
The [CLI checks](../../tests/replace_boundary_tests.rs) distinguish invalid
syntax, unknown names, cache misses and denials. This §2.2 mapping covers
the preview host and the [documented compatibility boundary](../08-lenses.md#host-extension-names),
not custom facet handlers, third-party providers or retroactive compliance
of historical unqualified names.

## Media cache and profile boundaries

The [native regressions](../../tests/media_cache_tests.rs) fill a Level-1
cache in Exec and reuse it in a fresh Pure context. JPEG and WAV cases
compare the [cache projection](../08-lenses.md#media-cache-identity) with
independent RFC 0006 digests and unchanged F.3 events. A counting lens
checks handler entry and gas inputs. The versioned profile fixture tests
§12.5 with both coincident and changed digests, not actual codec upgrades:
the host must detect changes to its own processing pipeline. This does
not test provider traffic, a persistent cache or media decoding.

## Risk and paired cases

[Risk inventory](risk.json) assigns each extracted ID to exactly one group:

- **Safety:** a failure can change authorization, permit I/O, bypass a resource
  limit or make an operation or its evidence misleading.
- **Interoperability:** implementations may disagree on the document, values,
  order, representation or diagnostics.
- **Other:** general introductions, broad feature lists and recommendations
  that need more precise assertions before attribution.

Where the categories overlap, safety takes priority. They describe risk, not
severity of a known bug. Classifications are review inputs, not generated
from the presence of tests.

The **blocking subset** is the applicable MUST and MUST NOT statements of
§13.13, §13.14, §16.6, §17 and Appendix F in the pinned offline build. Each requires two
distinct names in its `tests` list. The `positive` case exercises the
permitted path or a valid artifact. The `negative` case challenges the
boundary, for example with a missing grant or altered evidence. A test
can provide evidence for multiple statements. For example, for default
denial of Level 1/2 lens calls in Exec:

```json
{
  "2955b348b8de1b20": {
    "tests": [
      "guard_defaults_tests::guarded_lens_defaults_never_replace_an_explicit_allow",
      "guard_defaults_tests::guarded_arguments_use_materialized_values_for_hash_cache_and_gas",
      "guard_defaults_tests::nested_calls_have_independent_permissions_and_pure_mode_checks"
    ],
    "positive": "guard_defaults_tests::guarded_arguments_use_materialized_values_for_hash_cache_and_gas",
    "negative": "guard_defaults_tests::guarded_lens_defaults_never_replace_an_explicit_allow"
  }
}
```

[Guard fixtures](../../tests/guard_defaults_tests.rs) count actual handler
entries. [Evidence fixtures](../../tests/evidence_tests.rs) replay the chain,
exercise denials and check the head seen by a failing assertion. They also
pin `attestation` to explicit JSON null. The [offline verifier tests](../../tests/artifact_verify_tests.rs)
also compare legacy bytes, require an external execution context and
check altered records against a retained head. Accepting the format of a
signature is not authenticating it. Draft RFC 0005 lifecycle behavior does
not count toward the language coverage report. Both F.5 requirements are blocking
for [standalone signed artifacts](../06-cli.md#verify-an-appendix-f-signature).
The verifier checks an independent Ed25519 vector and operator-supplied
key discovery, not private signing or external key distribution. The §16.6.3
default-deny requirement is tested on alpha.12, not retroactively claimed
for production or earlier previews.

The tests cover recorded inputs and synthetic handlers. The import fixture
does not prove process isolation. The [source-level lens cases](../../tests/guard_defaults_tests.rs)
check argument evaluation, gas, cache identity and zero dispatch on denial.
The input-hash fixtures include UTF-16 key ordering, number formatting and
rejection of non-finite values. The [canonical output tests](../../tests/cross_implementation_tests.rs)
check recursive key ordering and numeric boundaries below the grammar layer.
The [portable check](../../conformance/second_impl/check_portable_core.py)
compares stdout with literal UTF-8 requests, including under an ASCII Python
stream encoding. These are focused regressions, not a full JCS suite.
Review the assertions as well as the IDs: a mapping alone
cannot tell whether a test checks every clause.

## Request and evidence boundaries

The [adapter checks](../../tests/adapter_profile_tests.rs) start with a real
`run` result. They compare the included messages, tool order and parameter
constraints against three offline request formats (§10.5). Unsupported base
roles and out-of-order groups must fail, not be repaired. The target host
retains the canonical request; provider JSON is not a substitute for it.

The [CLI evidence checks](../../tests/evidence_tests.rs) verify §20 separately.
They compare the bytes of a run and an equivalent test, replay the chain for
each test including a denied mock, and call `verify` on each extracted record.
The suite report itself is not an Appendix F artifact.

## Verify and update

```bash
# Read-only: full text and stable IDs, highest risk first.
python3 scripts/conformance_coverage.py --list-uncovered

# After cargo fetch --locked, no network is needed for this step.
python3 scripts/conformance_coverage.py --require-complete --run-mapped

# Regenerate only after reviewing changes to the inventory or mappings.
python3 scripts/conformance_coverage.py --markdown docs/conformance/coverage-report.md
python3 scripts/check_spec_sync.py --standard ../facet-standard
```

CI requires each mapped Rust integration test to report an explicit pass,
not just a successful Cargo exit. The offline sync gate separately rejects
stale files, duplicate or missing risk assignments, missing tests, incomplete
or identical critical pairs and fewer than **263** mapped statements. `--baseline`
can raise this floor but cannot lower it. Raise `BASELINE` when accepting a
new high-water mark.

CI and release builds also use `--require-complete`: every requirement ID
must be mapped, including any new entry above the baseline. The diagnostic
report can describe non-safety waivers with an owner and reason, but neither
gate accepts waivers. Safety waivers are invalid even in diagnostic mode.
The compliance artifact contains both the historical migration summary and
the pinned edition's coverage report.
