---
permalink: /06-cli.html
title: CLI Reference
---

# 06. CLI Reference (`facet-fct`)

Review build from `review/provider-turn-safety`: **fct 0.2.0-alpha.12**. The default language is **FACET 2.1.3**.
The [2.2.0-alpha.12 preview](04-type-system.html#preview-constrained-interfaces)
is selected in the entry document, not with a CLI flag. The tracked-call (§13.7) and native ledger (§§13.8–13.9) APIs are for Rust hosts. Selecting the edition does not give separate CLI invocations a shared operation store.

## Install the review build

For prebuilt binaries, see [v0.1.4](https://github.com/rokoss21/facet-compiler/releases/tag/v0.1.4).
The Git command below installs the development compiler.

```bash
cargo install --locked --git https://github.com/rokoss21/facet-compiler --branch review/provider-turn-safety --bin facet-fct
facet-fct --version
```

Optional alias:

```bash
alias fct=facet-fct
```

## Install alongside a released binary

```bash
cargo install --locked --git https://github.com/rokoss21/facet-compiler \
  --branch review/provider-turn-safety --root "$HOME/.facet-preview" --bin facet-fct
"$HOME/.facet-preview/bin/facet-fct" --version
# fct 0.2.0-alpha.12
```

Use the full path above instead of `facet-fct` to test the preview without
replacing a release binary. The preview rejects constrained SDK generation
with `F452` rather than dropping rules the generator cannot preserve.

## Top-level help

```bash
facet-fct --help
```

Commands:

- `build` — parse/resolve/validate
- `inspect` — export AST/DAG/layout/policy views
- [`core`](#portable-core) renders literal messages without execution (review build only)
- `run` — full pipeline
- `test` — run `@test` blocks
- [`agent`](19-agent-loop.md) replays recorded turns with synthetic handlers, including [optional Chat SSE](20-adapters.md#recorded-chat-streaming)
- [`report`](#run-journals) recovers a verified journal prefix without invoking handlers
- `verify` checks a recorded artifact offline (review build only)
- [`replay`](#offline-replay) reads one anchored attempt without dispatch (review build only)
- `codegen` — generate SDK from interfaces

## Reference commands

The review build accepts the positional forms in §20. Use `facet-fct`
directly or the `fct` shell alias above. The original explicit options
still work. Use a separate working directory for artifacts.

| Operation | Positional source | Explicit source |
|---|---|---|
| Validate | `facet-fct build file.facet` | `facet-fct build --input file.facet` |
| Render | `facet-fct run file.facet --input data.json --pure` | `facet-fct run --input file.facet --runtime-input data.json --pure` |
| Run tests | `facet-fct test file.facet` | `facet-fct test --input file.facet` |
| Inspect | `facet-fct inspect file.facet --ast ast.json` | `facet-fct inspect --input file.facet --ast ast.json` |
| Generate | `facet-fct codegen api.facet --lang ts` | `facet-fct codegen --input api.facet --language ts --output sdk` |

Only `run` gives `--input` two roles. With a positional source it names
runtime JSON; without one it names the contract. Do not mix positional
input with `--runtime-input`. Use `--pure` or `--exec`, never both.

## Code generation

For unconstrained interfaces, `--lang python` creates
`facet-sdk-python/__init__.py`; `--lang ts` writes the type and client
files under `facet-sdk-typescript/`. These directories are relative to
the current working directory. An existing implicit directory causes an
error. Use `--output` to explicitly choose a directory; matching files
there can be overwritten. The generated methods are stubs, not authorized
tool handlers. Constrained interface types are rejected with F452.

## Portable Core

With fct 0.2.0-alpha.12, put this in `hello.facet`:

```facet
@meta
  facet_version: "2.2.0-alpha.12"
@vars
  settings: {
    show: true,
    greeting: "Hello"
  }
@user(when=$settings.show)
  content: $settings.greeting
```

```bash
facet-fct core --input hello.facet --budget 3
```

The result contains `{"content":"Hello","role":"user"}`, even though five
UTF-8 bytes exceed the reported budget of three. Core reports the budget;
`run --pure` enforces it and rejects this critical overflow with F901.
A document's `@context.budget` takes precedence over the host default.
Use `core` with an explicit alpha.10, alpha.11 or alpha.12 selector. It resolves imports, validates,
looks up literal variables and emits compact canonical JSON on stdout
(profile `core`, mode `pure`). No execution graph, tools, guard or
`execution.json`. The default `run` command still uses Hypervisor.

For byte comparisons use `core` or `run --format json`. Both print a UTF-8
[canonical JSON](https://www.rfc-editor.org/rfc/rfc8785.html#section-3.2)
request followed by one LF. The LF frames the CLI output; it is not part
of the canonical value. `--format pretty` is for reading, not byte comparison.
The document hash covers resolved source, not either output format.

Quoted `"$name"` stays text. Missing names and fields give F401 and F405;
a numeric index gives F452. Gates require booleans and text requires a
string (F451). Computed variables, pipelines and multimodal messages are
outside Core (F801). A rejected document exits 1 without a request.

Inside inline lists and maps a comma or physical newline separates entries.
Use two-space indentation levels. Whole comment lines are allowed. A final
comma, missing separator or mismatched delimiter gives F003.

## `build`

```bash
facet-fct build --input file.facet
```

Use when you need Phase 1 + Phase 2 validation only.

## `run`

```bash
facet-fct run --input file.facet --format pretty
```

Important options:

- `--runtime-input <json-file>`: values for `@input(...)`
- `--budget <int>`: layout budget
- `--context-budget <int>`: shared compute gas limit (default 10000)
- `--pure` / `--exec`: execution mode

The gas limit is separate from the layout budget in FACET Units. In the
review build, `run` and initial `agent` compilation use one meter for the
R-DAG, message pipelines and layout strategies. Each `test` case has a
fresh meter set by `--gas-limit`. Assert its usage with `telemetry.gas_used`
(or the existing `telemetry.gas` alias). Each computed variable costs one unit
and each invoked lens costs its registered amount, including nested
arguments. Skipped messages and unused strategies cost no lens gas.
The [alpha.11 and alpha.12 strategy check](08-lenses.html#choosing-a-layout-strategy)
still applies before evaluation, even if all content fits.
Exceeding the limit returns `F902` before that lens executes. A contract
that depended on unmetered local calls may now require a larger limit.

Example:

```bash
facet-fct run \
  --input examples/basic_prompt.facet \
  --runtime-input examples/basic_prompt.input.json \
  --format pretty \
  --pure
```

For alpha.12, inspect `metadata.policy_version` (string `"2"`) and
`tools` together. A missing exposure grant produces a denied event in
`execution.json`, not a failed render. See [explicit tool exposure](11-security.html#explicit-tool-exposure).

## `inspect`

```bash
facet-fct inspect --input file.facet --ast ast.json --dag dag.json --layout layout.json --policy policy.json
```

Read the `--ast` file directly, or the `ast` object on stdout when no output
files are requested. It has two complementary views:

| Field | Question it answers |
|---|---|
| `syntax.blocks` | Where did each occurrence come from? Imports are expanded in place; earlier values are still visible. |
| `blocks` | Which blocks and values survived the merge? This is the existing compact execution view. |

For example, if an import defines `z` before `a` and the entry file overrides
`z`, look for both definitions in `syntax.blocks`. In the merged `@vars` body,
`z` still comes first and has the later value. Use **syntax** spans to slice
the normalized (NFC, LF), import-expanded UTF-8 source: `start` is a zero-based
byte offset and `end` is exclusive. Lines and character columns start at one.
Do not index the entry file or a UTF-16 string with these byte offsets.

The review compiler uses the same message evaluation and section defaults
as `run`, including `when`, nested local lenses and layout strategies.
For the same preview size, pass the contract's effective layout budget to
`inspect --budget` (default 4096). Inspection does not accept runtime input
files and uses a fixed 10000 gas limit. It does not execute external tools.
Treat exported views as private: they can include overridden values as well as active contract data.

## `test`

```bash
facet-fct test --input file.facet
```

Options:

- `--filter <name-pattern>`
- `--output summary|verbose|json`
- `--budget <int>`
- `--gas-limit <int>`
- `--pure` / `--exec`

Test mocks are recorded values, not shell commands or host callbacks. The
report leaves `metadata.environment` null even if the process has `FACET_ENV`.
Use synthetic inputs: rendered content and assertion details can appear in
the report. Keep credentials outside FACET documents, mocks and fixtures.

In the review build, `--output json` writes a single suite report to stdout,
including an empty test list if nothing matches. Each test's `execution`
field is a JSON **string**. Decode it once to inspect the same metadata,
ordered decisions and hash chain that `@test` assertions see (Appendix F.6):

```bash
facet-fct test --input examples/spec/08_test_suite.facet --output json --exec |
  jq '.tests[] | {name, status, evidence: (.execution | fromjson)}'
```

Section 20 recommends `execution.json` for an individual artifact. The
`run` command writes it beside the source. A test suite can have several
independent chains, so `test` leaves that file untouched. To check a case,
extract its `execution` string from the JSON report, not the entire suite.
For example, for the first case of an Exec report in a private directory:

```bash
jq -er '.tests[0].execution | strings' report.json > case-0.json &&
  facet-fct verify --artifact case-0.json --profile hypervisor --mode exec
```

Use the original mode, even if the operation was denied. A consistent
chain does not imply a successful call or a verified signature.

The CLI binds the resolved source, not the test overrides, to the document
hash. Assertions see the allocated, policy-filtered messages and visible
tools, not the source blocks. With the same configuration and no overrides
or mocks, compare the canonical object and decisions to `run`, not the
suite timestamp or durations.

Each test records its own operations. Explicit interface mocks simulate
independent `tool_call` attempts before rendering; they are not proposals
from a provider. A call grant is separate from schema visibility. A denied
mock stops the test with its decision. Otherwise, message and tool visibility
decisions follow the earlier events in sequence, including denials. A failed
assertion still has a report and a nonzero exit code.

An AST-only `TestRunner::run_test` sees the same filters and events but
has neither resolved source hash nor chain. Use `run_resolved_test` with
the resolved source digest for full evidence. A hash chain does not attest
to downstream effects.

## Private evidence

**Migration since fct 0.2.0-alpha.8 (§13.12).** These host defaults apply even
when processing an older source or recording. They change what is printed
or retained, not the bytes checked by the verifier.

| Command | Default output | Private data |
| --- | --- | --- |
| `agent` | Stop category, counts, typed diagnostics, `has_final_text` and `outcome_hash` | No files unless you supply a fresh `--artifact` path. No final text or chain head on stdout. |
| `report` | Verified progress, return statuses and stop if present | `--private` adds the reconstructed Appendix F object and journal head. |
| `verify` | Consistency, optional reference and signature checks | The checked head is not echoed. |
| `replay` | Recorded decision, state and event count | Success requires a matching separate result; it is not printed by default. |

`outcome_hash` identifies a **category**, not a particular execution.
Two runs with different inputs can have the same value. Never pass it as
`--expected-head`. Keep independent reference heads outside public logs.

`run` still prints the actual request and replaces the adjacent
`execution.json`. Treat both as private. Source, scripts, `inspect` and
full test output can contain application data. Use a restricted local
directory. Files persist until their owner removes them; there is no
automatic cleanup of user evidence or durable operation claims.

## `verify` (review build)

Build from this checkout. The published binary does not include this
command. To check the artifact produced by a specific run:

```bash
cargo build --locked --bin facet-fct
bin=./target/debug/facet-fct
"$bin" run --input examples/spec/06_interfaces_policy.facet --exec --format json
"$bin" verify --artifact examples/spec/execution.json --profile hypervisor --mode exec
```

Appendix F stores guard decisions, not handler outcomes. Supply the **original**
profile and mode: both are inputs to the chain, even for an empty event list.
Use `--mode pure` for a Pure run. For assurance against a separately retained
head, add `--expected-head "$TRUSTED_HEAD"` with a trusted `sha256:...` value.
Reading the head from the file being checked is not an independent comparison.

The command reads bounded JSON and checks version, fields, event sequence,
JCS hash chain and optional reference. It does not run the contract, call
tools or write files. A failure exits nonzero with a diagnostic on stderr.
On success, stdout is one JSON object: `hash_consistent: true`,
`matches_expected_head: true` (or `null` without a reference). By default only the signature
**format** is checked when present: `signature_verified` stays false.
`execution_attested` is always false, including for a valid signed head.

The same command accepts a [draft RFC 0005](https://github.com/rokoss21/facet-standard/tree/d11cebeda9e7837722d7057a230551e646ab4ed8/rfcs/0005-operation-evidence)
`facet.evidence/2` receipt without external profile or mode. It checks the
embedded guard and lifecycle as well. `recorded_state: "unknown"` is a
valid report of an uncertain outcome, not permission to retry. Legacy
artifacts return `recorded_state: null`. The reviewed agent still emits
Appendix F only. Run `cargo test --test artifact_verify_tests` for golden
and negative examples of both formats.

### Verify an Appendix F signature

Native review build only. From the repository root, check the synthetic
[artifact](https://github.com/rokoss21/facet-compiler/blob/master/tests/fixtures/attestation/signed.json)
with its [public test policy](https://github.com/rokoss21/facet-compiler/blob/master/tests/fixtures/attestation/trust.json):

```bash
./target/debug/facet-fct verify \
  --artifact tests/fixtures/attestation/signed.json \
  --profile hypervisor --mode exec \
  --trust-policy tests/fixtures/attestation/trust.json
```

Expect `hash_consistent: true`, `signature_verified: true` and
`execution_attested: false`. Change the key, revoke it, or provide an
unsigned file and the command fails without a success report. Supply
`--expected-head` as well to require **both** checks. A signature does not
establish freshness, completeness, handler entry, or a downstream outcome.

**Key discovery (F.5).** The operator obtains the issuer's public keys
through an authenticated channel outside the agent, pins them in a local
file protected against modification, and passes that file explicitly.
The verifier matches `key_id` exactly in that file only. No network lookup,
embedded key, default trust store or model input is used. Do not trust the
test file for real evidence or a policy delivered alongside untrusted data.

- Use the closed local format `fct.appendix-f-trust/1`. Pin `facet_version`
  and `host_profile_id` to the expected issuer context. Set `not_before`
  (inclusive) and `expires_at` (exclusive) in Unix seconds. The host clock
  is checked at verification time, not a claimed signing time.
- `keys` contains 1 to 128 objects, each with a unique nonblank `key_id`,
  a unique 32-byte Ed25519 `public_key` in unpadded base64url and a required
  boolean `revoked`. Rotate with a new ID and new key. Mark the old key
  revoked or remove it. Distribute updates out of band and prevent rollback:
  verification is offline and cannot detect a stale but unexpired policy.
- Use a dedicated signing key for this domain only. An external signer
  signs the exact UTF-8 `sha256:...` head, including its prefix, without
  a newline. It sets `attestation` to an object with `algo: "ed25519"`,
  `key_id` and the 64-byte signature in unpadded base64url as `sig`.
  Neither the key ID nor the trust file is signed by F.5. Do not share
  keys with human approvals or another protocol. The CLI never needs a
  private key and does not sign artifacts.

This option requires a standalone Appendix F artifact. It rejects
`facet.evidence/2` and `/3` rather than treating a nested guard as a
signature over the entire receipt.

## Offline replay

The review build reads **one** `facet.evidence/3` receipt (FACET 2.2.0-alpha.6 through alpha.12, §13.10).
Use `verify` to check its structure and chain. Use `replay` to recover the recorded
decision and state, and to check the supplied result on success.
Unlike `agent`, neither command executes handlers. Neither command recovers a live store.

From the review repository root, try the sanitized stock reservation:

```bash
cargo build --locked --release --bin facet-fct
bin=./target/release/facet-fct
"$bin" verify --artifact examples/replay/attempt.json
"$bin" replay --artifact examples/replay/attempt.json \
  --expected-head sha256:27785d0be8b91fa5c59417ff46c8639afd4eb5923e1d8b894283e9c8d37e74c6 \
  --expected-snapshot sha256:d4ee5cc99591b36423afe51bf9243f28d208c0dce949f36c33a888f17b67061e \
  --result examples/replay/result.json
```

Expect `"decision":"allowed"`, `"recorded_state":"succeeded"` and
`"result_verified":true`. The result file contains one JSON value, not an envelope.
For **this bundled synthetic fixture only**, add `--show-fixture-result` to
display `"result":"reserved"`. The binary checks the pinned example head as
well as the result. Supplying different anchors does not enable raw output.

- In your own system, retain the head and expected snapshot digest separately.
  The public example values are test expectations, not trust anchors for real calls.
  Copying the head from an untrusted receipt does not authenticate it.
- Supply `--result` **only** for `succeeded`, including a file containing
  JSON `null` if that was the actual result. Missing, extra and mismatched
  results fail before emitting a report. The ledger does not retain raw results.
- `reserved` and `dispatching` are incomplete prefixes. `unknown` is an
  uncertain effect. `reconciled` describes the receipt, not a reconstructed
  response. None authorizes a retry.
- See the [native recording API](https://github.com/rokoss21/facet-compiler/blob/master/docs/conformance/offline-review.md#attempt-evidence).
  This command does not accept a conversation, a database or legacy guard-only artifacts.

## Recorded Responses

```bash
facet-fct agent --input examples/spec/06_interfaces_policy.facet \
  --script examples/agent/responses.json --provider openai-responses \
  --model fixture-model --exec
```

This [offline Responses profile](20-adapters.html#recorded-openai-responses)
uses a synthetic weather tool. It requires an explicit model, not an API
key. Expect two turns, one dispatch and a completed stop. Do not use
`openai-compat` for this recording: that profile expects Chat Completions.

## Run journals

In an **alpha.7 through alpha.12 Hypervisor exec** document, `agent --journal` saves the
guard prefix before dispatch. Use new paths for both files. Given a contract
and a recorded script (see [working example](19-agent-loop.html#run-checkpoints)):

```bash
facet-fct agent --input contract.facet --script turns.json --exec \
  --journal run.jsonl --artifact execution.json
facet-fct report --journal run.jsonl
```

`report` reads one journal, including an interrupted run. It does not
re-execute the contract. Check `incomplete`, `truncated` and `stop` even on
exit code zero. Pass `--expected-head sha256:...` with an independently
retained **journal** head to reject a different prefix. This is not the
`verify` command's Appendix F head or the `replay` command's attempt head.

## Common workflows

### Validate before run

```bash
facet-fct build --input contract.facet
facet-fct run --input contract.facet --format pretty
```

### Run with runtime input

```bash
facet-fct run --input contract.facet --runtime-input runtime.json --format pretty
```

### CI check

```bash
facet-fct build --input contract.facet
facet-fct test --input contract.facet --output summary --pure
```

## Notes on command naming

The spec names the reference CLI as `fct`; this implementation ships binary `facet-fct`.
Using `alias fct=facet-fct` gives spec-style command names locally.
