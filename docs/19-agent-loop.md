---
permalink: /19-agent-loop.html
title: Agent Loop
---

# 19. The agent loop

`run` compiles one request and stops. An agent is the loop around it: the model
answers, asks for tools, the guard decides, tools execute, and their results
enter the next turn.

FACET does not standardize that loop — the host owns it. What FACET standardizes
is what must hold *while* it runs: the Runtime Guard (§16.6), effect classes
(§16.5), and the provenance record (Appendix F). A single `run` can record message and tool exposure
decisions; it does not execute a model turn or invoke a tool.

## Native read session

The review branch also exposes the Rust library `facet_compiler`. This is a
host API, not new FACET syntax or a live provider. The [local Python wheel](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/python)
wraps the read and tracked write APIs. It is not published.

Before binding, `Runtime::verify_tool_schema(name, input_bytes, optional_output_bytes)`
compares an export against the closed schemas of an exposed alpha.12 tool.
The [Python preflight example](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/python#check-a-tool-schema-before-binding)
shows the supported subset. The returned §13.7 hash identifies the compiled
descriptor, not the export. This optional host check neither grants permission
nor replaces §13.5 argument and result validation.

Run the [offline integration test](https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/tests/runtime_facade_tests.rs)
from the compiler checkout:

```bash
cargo test --locked --test runtime_facade_tests
```

1. `compile(path, CompileOptions)` uses the same Hypervisor pipeline as
   `run`. Select the mode explicitly for comparisons: the library defaults to
   Pure, the CLI to Exec. `request_bytes()` returns compact Canonical JSON
   without the CLI newline. No artifact file is written.
2. For the current alpha.12 preview, `bind_read` consumes the compiled
   snapshot and binds one **exposed** observational callback, host limits
   and a trusted scope, actor and intent. The host authenticates those
   commitments and must ensure that the callback really is read-only.
   A digest alone does not authenticate its source.
3. `guarded_invoke` consumes the attempt, even on rejection. It checks the
   bound name, bounded JSON arguments and FTS contract before a decision.
   The recorder must acknowledge the event before dispatch. Pure mode
   prohibits the call (F801); policy denial (F454) or recording failure
   (F455) also means zero callback entries. A callback result must pass
   the contract before it is returned.
4. Inspect `execution_bytes()` even on denial. An allow event is permission,
   not proof of execution. A timeout stops waiting, not necessarily the worker.
   A read session cannot dispatch mutations or retry. For a complete turn
   of reads to one registered tool, use `guarded_batch` **instead of**
   `guarded_invoke`. The host sets `ActionLimits.max_calls_per_turn`
   (Python: `max_reads`, default 1). A bad ID, name or argument anywhere
   stops the turn before entry. After validation each call is separately
   authorized in order; there is no rollback.

`verify` requires an expected head and the correct context for Appendix F.
`replay` checks an offline attempt against the head and snapshot supplied by
the host, plus the recorded result for success. Neither dispatches tools.
Keep the anchors independently of the untrusted artifact.

## Native tracked write

`Runtime::bind_keyed_write` consumes a fresh alpha.12 exec contract for
one exposed `write` and a key-aware service. This host API uses the
[ledger path](conformance/offline-review.md#durable-operation-ledger),
not the optional snapshot or human approval profiles. Only accept
single-operation turns. Provision the private ledger once. Bind its path,
scope, budget, charge, service and dispatch cap outside the tool arguments.

`WriteSession::guarded_invoke` requires a decision recorder and a separate
trusted confirmation function. Permission, committed dispatch and a typed
return are **not** success receipts. A confirmed absence of effect can allow
one explicit retry against that failed attempt under the original limit.
On uncertainty keep the charge and stop. Quiescent recovery does not call
a handler. See the [Python examples and failure cases](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/python#track-one-write).

For optional §13.10 evidence use `WriteSession::guarded_invoke_recorded`
instead. The host supplies the complete correlated turn and a verified
snapshot; Rust derives the canonical request. Export the recorded attempt
with `OperationLedger::attempt_evidence_bytes` and retain independent anchors
for [offline replay](06-cli.md#offline-replay). The
[optional Pydantic AI adapter](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/pydantic-ai)
registers a single keyed write through this SDK. Its
[offline example](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/examples/pydantic-ai)
checks direct SDK parity and replay without the agent.

## The model is behind a trait

```rust
pub trait ModelClient {
    fn complete(&mut self, turn: usize, request: &CanonicalPayload, limits: &ActionLimits) -> Result<ModelTurn, ClientError>;
    fn finish(&mut self, replies: &[ToolReply]) -> Result<(), AdapterError>;
}
```

This trait is internal to the host loop, not a public provider API. `ScriptedClient`
replays canonical turns. `RecordedProviderClient` renders the request and
parses recorded responses through a provider adapter. Both clients run offline.
The [optional Rust HTTP host](20-adapters.md#optional-native-http-transport)
uses the same `ProviderClient` and `ToolSession` as recorded responses.
Only the transport changes. It does not add a network mode to the CLI.

An [initial HTTP retry](20-adapters.md#retrying-the-initial-request) happens
before the session accepts a proposal. It cannot restart the agent loop or
authorize a tool retry. A provider call ID correlates a reply, not a business
operation. With the same trusted scope and intent, a new provider ID does
not change the operation key. If a write acknowledgement is lost, follow
[ledger recovery](conformance/offline-review.md#retry-safety) rather than
asking the model to try again.

## Running a scripted conversation

By default the review CLI keeps decisions in memory and prints a
[redacted summary](06-cli.md#private-evidence). It reports `has_final_text`
rather than the model text. To retain Appendix F as in the example below,
choose a **new** `--artifact` path for every run, including reruns.
Omit this option to avoid writing a file.

```bash
facet-fct agent --input contract.facet --script turns.json --artifact execution.json --exec
```

`turns.json` records what the model returns and what the tools produce:

```json
{
  "turns": [
    { "tool_calls": [ { "id": "c1", "name": "WeatherAPI.get_current", "arguments": { "city": "Minsk" } } ] },
    { "text": "It is raining in Minsk." }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
```

Each turn:

1. read the next answer for the original request and any completed exchanges
2. no tool calls → the run completes with that text
3. check the entire call list for nonblank, session-unique IDs, exposed tools,
   FTS argument types and available mock handlers before invoking the first one
4. in recorded order, evaluate policy using each declared effect and append
   the decision to the in-memory log before dispatch. Check the return type
   before using the result
5. only after all calls succeed, pass the typed replies to `finish` in call
   order. The provider client creates a native continuation. The scripted
   client already has a fixed next answer and sends nothing.

Only tools in the rendered request are registered. Supplying a result for
a hidden name cannot expose it. A missing handler stops the run with
`missing_handler`. An unknown or hidden call stops it with `provider_rejected`.
Neither reaches a handler for that turn. A later policy denial, in contrast,
does not undo calls already authorized and executed.

In `--pure`, even a tool with effect `read` and a matching allow rule stops
the run with `io_prohibited` (F801), a denied event and zero handler entries.
Use `--exec` for offline tool replays. This does not enable a live provider.
An in-memory decision is not a durable receipt: the CLI writes a requested artifact
after the loop, not transactionally with each handler.

## Run bounds

These are review host settings, not FACET syntax. For example, limit the
script above to one call per turn and a 1 KiB result:

```bash
facet-fct agent --input contract.facet --script turns.json --exec \
  --max-calls-per-turn 1 --max-result-bytes 1024
```

| Option | Default | What it bounds |
| --- | ---: | --- |
| `--max-turns` | 8 | Loop iterations. An unfinished run stops at `max_turns`. |
| `--context-budget` | 10000 | Reactive compute gas, not context length. |
| `--budget` | 4096 | FACET Units for layout unless the source sets the budget. |
| `--max-calls-per-turn` | 32 | Entire call list, checked before the first tool guard. |
| `--max-payload-bytes` | 1048576 | Each compact JSON request (canonical for scripts, native for adapters), raw provider response and normalized answer separately. |
| `--max-result-bytes` | 262144 | Each compact JSON result including quotes and escapes. |
| `--action-timeout-ms` | 30000 | Wait per handler. Zero prevents dispatch. |
| `--cancel-after-calls` | off | Offline cancellation before the next step after N entries. Zero cancels before the first turn. |

A host limit stops the run without a retry. The summary's `limit_error`
identifies `calls_per_turn`, `payload_bytes`, `result_bytes`, `action_timeout`,
`cancelled` or `handler_busy`. Before authorization the journal stops at
`host_failure`. After an allowed dispatch an uncertain return is recorded
as `unknown`, then `handler_failed`. Prior validated results remain recorded.
Compile errors such as gas exhaustion (F902) precede the run journal.
These limits do not change provider token counts or the on-disk script cap.

## Interface checks in the review build

The recorded host reads at most 1 MiB of JSON per document, with at most
32 nested containers, 4,096 items per container and 65,536 values including
the root. It rejects duplicate keys after unescaping, trailing data, numeric
overflow and nonzero numbers rounded to zero. These are host limits.
Supply an explicit argument object, even `{}` for a parameterless call.
Rust hosts should call `fct_adapter::decode_json` on the original bytes
before passing a value to an adapter: an ordinary map loses duplicate keys.

Invalid runtime input fails with F453. A malformed outer recording fails
before compilation, without an execution artifact. Invalid JSON inside
encoded provider arguments stops the turn with `provider_rejected`, without
dispatching any call in that turn. Earlier turns' decisions are retained.

The offline agent uses the resolved function signature for all three recording
formats. All parameters and struct fields must be present, even for a nullable
field. A `string | null` accepts an explicit null, not an absent key. Extra
fields in a struct or argument object are rejected. Maps have variable keys.
The host checks list elements, map values and embedding lengths. It requires
one matching FTS union member, does not coerce strings to numbers and rejects
non-finite numbers and magnitudes above 9007199254740991. This numeric limit is
a host restriction for 2.1.3 and normative for the [2.2 preview](04-type-system.html#preview-constrained-interfaces).
The [host descriptor](conformance/offline-review.md) preserves the declared input
and result types. With 2.1.3, `run` can render a `oneOf` that the recorded agent
rejects at registration. In the preview, overlapping JSON kinds (such as
`int | float` or two list branches) fail with F452 during interface validation.
This restriction does not apply to ordinary variable declarations.

| Stop | What happened |
| --- | --- |
| `invalid_arguments` | No handler or tool-call decision for this turn. |
| `invalid_result` | The handler ran. Keep its allow decision, stop before another call or turn, and do not treat the result as valid. |
| `handler_failed` | Execution failed. A failed handler is not a successful nullable result. |

## Tool outcomes

For the offline example above, replace the `tool_results` member with
`"tool_errors": ["WeatherAPI.get_current"]` to simulate a handler failure.
This is a recording option, not FACET syntax. Each error name must be unique,
exposed and absent from `tool_results`. It cannot override a guard denial.
Omitting both recordings means there is no handler. An explicit JSON `null`
is a result only if the return type accepts it. An object with an `error`
field is ordinary result data, subject to the same type check.

The JSON summary lists actual `handler_entries` in dispatch order. A
`validated_result` passed its contract; it does not certify the external
effect. An invalid return or handler failure leaves that entry `unknown`.
Earlier entries remain visible, but the agent stops before another call,
retry or continuation. These entries are not a durable ledger or Appendix F
guard events. The summary does not imply rollback.

For invalid arguments and results, `contract_error` includes the tool, expected
and observed kinds, and a path relative to the arguments or result. The empty
path denotes the root. Untrusted keys are omitted: errors in maps or extra
fields point to the containing object. The first failure follows declared field
order, list index order and ascending UTF-8 key order for maps. The
`constraint` field names the failed keyword, or is null. No values, constraint
literals, call IDs or raw handler errors are included. For `handler_failed`,
only the category and tool are reported (§13.6 of FACET 2.2.0-alpha.2).

## What lands in the artifact

One hash chain covers the whole run, with `seq` contiguous across turns
(Appendix F.3–F.4):

```
seq=1 message_emit  system#1                 allowed
seq=2 message_emit  user#1                   allowed
seq=3 tool_expose   WeatherAPI.get_current   allowed  rule=expose-weather
seq=4 tool_call     WeatherAPI.get_current   allowed  rule=call-weather
```

Remove the `tool_call` rule from `@policy` and the same script produces:

```
seq=4 tool_call     WeatherAPI.get_current   denied
```

The run stops with `F454` before the handler runs. If requested, the artifact
is still written. A refused run is exactly the case where the provenance record
matters, so the denial is recorded before the error is reported (§18.1.3).

If the next recorded turn is missing, the CLI exits nonzero with
`stop: recording_exhausted`. The attempted turn counts toward `turns`.
Earlier decisions remain in the artifact. The CLI summary counts entries
into mock handlers separately as `dispatch_count`. A guard decision is not
a receipt: the same chain can accompany different terminal outcomes. Keep
the summary and exit status alongside the artifact.

### Diagnose a rejected turn

A provider failure ends the offline loop with a nonzero exit. For example,
a cancelled second response after one validated tool result produces these
summary fields:

```json
{
  "turns": 2,
  "dispatch_count": 1,
  "stop": "provider_rejected",
  "provider_error": "cancelled",
  "provider_failure": { "stage": "response", "kind": "cancelled" }
}
```

`stage` identifies request rendering, simulated transport, response parsing,
call preflight or continuation rendering (`request`, `transport`, `response`,
`preflight`, `continuation`). The fixed kinds are `refused`, `incomplete`,
`schema_failed`, `transport_failed`, `cancelled`, `provider_failed`,
`malformed`, `context_budget` and `unsupported`. Unknown status text is never echoed. No
contract repair, implicit retries or third turn follow a failure. A scripted
answer with neither calls nor nonempty text is malformed, not completion.

To simulate transport loss before reading response two, add
`"transport_failure_at": 2` to the root of a provider recording. This
one-based turn must fit the run limit. It is not a FACET field, a live
transport or an interruption of a running tool. Provider cancellation means
a recorded terminal status, not rollback.

`provider_failure` is null for non-provider stops such as contract errors,
handler failures and exhausted recordings. A run journal, when requested,
keeps the prior decisions, observed return statuses and the original stop
category. It does not store the finer diagnostic, private result or provider
body. The outcome hash still uses the stop category alone. Invalid source
or configuration can fail before a run starts, with no journal.

## Replay

With a fixed build, configuration, contract, inputs and recording, the
offline examples reproduce the same chain head. Use the review build's
[`verify` command](06-cli.md) to check the artifact without running the
handlers again. Consistency alone does not authenticate who recorded it.

## Run checkpoints

**Review build, FACET 2.2.0-alpha.7 through alpha.12, Hypervisor exec only (§13.11).**
Use this when a process can exit before writing its final artifact. From
the repository root with the review binary built and the `turns.json`
above, try the weather example in a fresh directory. The contract has
separate grants for exposure and invocation, so the recorded call still
works under policy version `"2"`:

```bash
run=$(mktemp -d)
sed 's/version: "2.1.3"/facet_version: "2.2.0-alpha.12"/' \
  examples/spec/06_interfaces_policy.facet > "$run/contract.facet"
bin=./target/release/facet-fct
"$bin" agent --exec --input "$run/contract.facet" --script turns.json \
  --journal "$run/run.jsonl" --artifact "$run/execution.json"
"$bin" report --journal "$run/run.jsonl"
```

Both output paths must be new. A journal requires `--artifact`. A journal is limited to 8 MiB, with at most 1 MiB
per canonical JSON line including LF. Setup failures before a complete
start have no recoverable artifact. A checkpoint failure stops the run;
do not dispatch a later call or treat a partially written artifact as final.

| Last verified record | What you know |
| --- | --- |
| Initial guards or allowed call | The decision was recorded. Permission is not evidence of entry. |
| Return | The handler produced a validated result or an unknown outcome. Neither proves a downstream effect. |
| Stop | The agent synced the artifact before recording this outcome. Only `completed` is normal completion. |

`report` verifies the sequence, transitions and chain and reconstructs
Appendix F from the recorded guards, including denials. For a **private**
inspection, add `--private` to the last command. The default report omits
the artifact and journal head. A missing stop
sets `incomplete: true`; only an unterminated final fragment before stop
can be ignored, with `truncated: true`. Malformed complete lines or bytes
after stop fail verification. The reader never resumes work or edits files.

The journal records no prompts, arguments, result bodies or provider errors.
Protect metadata and rule names nevertheless. A chain alone cannot prove
authenticity or detect a removed suffix. Check an independent anchor with
[`report --expected-head`](06-cli.md#run-journals). Never use a
journal as a retry permit or a substitute for the operation ledger.

## Current limits

- `F455` means the guard could not decide or record the decision. A known
  policy denial is `F454`. Neither grants permission to call the handler.
- The original Canonical JSON is unchanged. Recorded provider sessions
  [rebuild each request within budget](20-adapters.md#continuation-budget)
  without rerunning handlers. Scripted turns do not generate native history.
  Appendix F records guard decisions, not tool results or delivery.
- `ScriptedClient` and `RecordedProviderClient` are offline clients. The latter
  supports Chat Completions, OpenAI Responses and Anthropic Messages recordings, but
  neither makes network calls. See [Provider adapters](20-adapters.md).
