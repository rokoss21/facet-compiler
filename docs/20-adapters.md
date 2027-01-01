---
permalink: /20-adapters.html
title: Provider Adapters
---

# 20. Provider adapters

Canonical JSON exists so that FACET stops at a boundary and a vendor's shape
starts after it. An adapter is that boundary made explicit.

Adapters live in `crates/fct-adapter` and perform no I/O. Translation is pure,
so "does this preserve canonical semantics" is a question tests can answer.

## Adapter compatibility

These are **compiler profiles**, not a list of supported production models.
The [CLI matrix][cli-matrix] replays synthetic weather calls with the model
label `fixture-model` in Hypervisor Exec. A separate [local Qwen check](#local-qwen-check)
exercised two formats, not two cloud providers or server-side schema enforcement.
The suffix `.v1` identifies an adapter, not a vendor API or FACET edition.

| CLI `--provider` | `target_provider_id` | API and turn format | Schema policy | Evidence |
|---|---|---|---|---|
| `openai-compat` | `openai-compat.v1` | Chat Completions JSON, one terminal choice, `tool_call_id` | Shared, no strict flag | [Chat][chat], [turns][turns], [local HTTP][http] |
| `openai-chat-sse` | `openai-chat-sse.v1` | Recorded Chat SSE only, numbered chunks through `[DONE]` and EOF. Requires `streaming`. | Shared Chat, no strict flag | [assembly][sse], [incomplete stream][cli-matrix] |
| `openai-responses` | `openai-responses.v1` | Responses JSON, completed output items, `function_call_output` by `call_id` | Strict subset, no downgrade | [strict requests and replies][turns], [CLI][cli-matrix] |
| `anthropic-messages` | `anthropic-messages.v1` | Messages JSON, ordered blocks, `tool_result` by `tool_use_id` | Shared, no strict flag | [Messages][messages], [turns][turns], [CLI][cli-matrix] |

**Shared projection.** The [schema tests][schemas] check text, scalar types,
`minimum`, `maximum`, `pattern`, typed `enum`, arrays with `items` and closed
objects with `properties`, `required` and `additionalProperties: false`.
Chat and Messages also preserve the supported Appendix D shapes for
`oneOf`, nullable fields, typed maps, fixed-size numeric embeddings and
`any` (`{}`). Unsupported keywords such as `$ref` are not silently dropped.
Canonical image and audio assets are rejected by all four profiles.
Schema preservation is not validation of the returned arguments.

**Strict subset.** [Responses][turns] sets `strict: true`, closes the root
and requires every field. Maps, unions, null and unrestricted schemas are
rejected even inside arrays. There is no conversion to Chat on failure.

**Transport.** The CLI replays files only. The optional [native Rust
transport](#optional-native-http-transport) has a synthetic loopback Chat
test. [Route configuration tests][http] are not a live check of either
cloud service. HTTP streaming is not supported. An unknown CLI profile
[fails without an artifact][cli-matrix]; no generic fallback is selected.

```bash
cargo test --locked --offline --all-features --test adapter_profile_tests --test turn_envelope_tests --test agent_loop_tests
cargo test --locked --offline -p fct-adapter --features streaming
```

[cli-matrix]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/tests/agent_loop_tests.rs
[schemas]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/tests/adapter_profile_tests.rs
[turns]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/tests/turn_envelope_tests.rs
[chat]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/crates/fct-adapter/tests/openai_compat_tests.rs
[sse]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/crates/fct-adapter/tests/chat_stream_tests.rs
[messages]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/crates/fct-adapter/tests/anthropic_messages_tests.rs
[http]: https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/src/commands/agent/http/tests.rs

## Local Qwen check

On 2027-01-01 UTC the review build ran the same
[stock read](https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/examples/agent/stock-read.facet)
through oMLX 0.8.10rc1 on macOS arm64 with
`Qwen4-35B-A3B-Unbound-MLX-4bit` (VERSION 2.0, group size 64).
This was one local model speaking two wire formats, **not** hosted
OpenAI, Responses or Claude. The CLI replay tests remain offline.

| Local route | Allowed: first stop, then final stop | Denied | One-token output cap |
|---|---|---|---|
| Chat `/v1/chat/completions` | `tool_calls`, `stop`; 1 entry | F454, 0 entries | `length`, 0 entries |
| Messages `/v1/messages` | `tool_use`, `end_turn`; 1 entry | F454, 0 entries | `max_tokens`, 0 entries |

**Method.** Two runs per cell, 16 local HTTP requests in the final check. An external
Python host handled loopback authentication, not the credential-free
`LocalChat` transport. It used the Rust adapters and `ToolSession` with
the [review Python SDK](https://github.com/rokoss21/facet-compiler/tree/review/provider-turn-safety/bindings/python)
in Exec. Disable streaming and thinking, set temperature to zero, cap
each reply at 128 tokens (one for truncation), and allow only one
`Stock.lookup` read of SKU `A1`. Count actual callback entries. Set
`permitted` to false for denial; do not send a result on failure.
For success, return a synthetic stock code, correlate the reply by ID
and check that the final answer contains that code. Check guard events
against the [SDK test anchors](https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/bindings/python/test_wheel.py).

**Limits.** The first Messages trial rejected a final text block with
`cache_control: null` after the read. The adapter now preserves that
field. Earlier attempts also showed that free-form answers need not
repeat the word `available`. These are functional checks of the updated
adapter, not a success rate, latency benchmark or guarantee about generated text.

## Obligations

An adapter is not a convenience layer; it carries obligations.

**Preserve message order and roles.** §18.1.2 fixes canonical order: all
`@system` blocks, then `@user`, then `@assistant`, each in Resolved Source Form
order. The built-in adapters reject an unknown role or an out-of-order
base instead of sorting it. They do not sort the native continuation:
assistant calls and their replies stay in turn order.

**Keep the canonical base.** At the §10.5 boundary, standalone `run`
returns Canonical JSON. A provider-bound host retains that object and
renders a separate request. Chat uses `messages`; Responses uses `input`
and labels text blocks `input_text`. Messages lifts system text blocks
into an ordered top-level `system` list. The host retains their original
message boundaries, which the wire list alone cannot reconstruct.
No adapter adds back a message excluded by `when` or a tool denied by policy.

**Preserve tool identity.** Canonical tool names are `Interface.fn` (§16.2.6) —
the same string policy rules match on. Most providers restrict tool names to
`[A-Za-z0-9_-]`, so the adapter must mangle the name, and **the mangling must
reverse**: the guard decides on the canonical name, so a call coming back from
the provider has to resolve to exactly one canonical tool. If two canonical
names would share a provider name, that is an error, never a guess.

**Preserve schemas.** Parameter schemas come from the FTS → JSON Schema mapping
in Appendix D. Preserve each property and constraint. A strict profile may
make the operation's closed parameter list explicit at the root.

**Attribute the target.** `provider_id` is what lands in
`metadata.target_provider_id`, so a canonical payload records which boundary it
was rendered for.

## The OpenAI-compatible adapter

`OpenAiCompatAdapter` translates recorded Chat Completions responses.
These offline tests do not establish live service compatibility or support
for the separate Responses API.

Name mangling replaces `.` with `__`:

| Canonical | Provider |
|---|---|
| `WeatherAPI.get_current` | `WeatherAPI__get_current` |

A canonical name already containing `__` is refused rather than silently
flattened, because it could not be reversed.

## Replaying a recording

```bash
facet-fct agent \
  --input contract.facet \
  --script recorded.json \
  --provider openai-compat --model fixture-model \
  --artifact execution.json --exec
```

`recorded.json` holds raw provider responses:

```json
{
  "responses": [
    { "choices": [ { "finish_reason": "tool_calls", "message": { "role": "assistant", "content": null,
      "tool_calls": [ { "id": "call_1", "type": "function",
        "function": { "name": "WeatherAPI__get_current", "arguments": "{\"city\":\"Minsk\"}" } } ] } } ] },
    { "choices": [ { "finish_reason": "stop", "message": { "role": "assistant", "content": "It is raining in Minsk." } } ] }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
```

The provider calls `WeatherAPI__get_current`; the artifact records
`WeatherAPI.get_current`, because that is what the guard decided on.

Rendering runs even though the response is recorded — a request the adapter
cannot render is a failure worth surfacing, not something to skip because the
answer is already known.

## Recorded OpenAI Responses

The review build includes a separate, offline `OpenAiResponsesAdapter`.
Run this [synthetic exchange](https://github.com/rokoss21/facet-compiler/blob/master/examples/agent/responses.json)
from the repository root after `cargo build --locked --bin facet-fct`:

```bash
./target/debug/facet-fct agent --input examples/spec/06_interfaces_policy.facet \
  --script examples/agent/responses.json \
  --provider openai-responses --model fixture-model --exec
```

Expect `target_provider_id: openai-responses.v1`, two turns, one synthetic
handler entry and `stop: completed`. No API key, model request, network or
streaming feature is needed. The model must match the recording.

| Boundary | Offline capability |
| --- | --- |
| Request | Ordered text messages in `input`, flat function tools, `store: false`, encrypted reasoning requested. No Chat fallback or server history. |
| Strict schema | Always `strict: true`. Require every property. Make root closure explicit with `additionalProperties: false`. Accept strings, booleans, integers, numbers, lists and closed structs in the supported Appendix D projection. Reject maps, unions, unrestricted values and standalone null, including nested occurrences. |
| Response | One completed response. Preserve original ordered reasoning, assistant messages and function calls. Plain output text only, with empty annotations and no log probabilities. No hosted tools or media. |
| Continuation | Append all output items unchanged, then ordered `function_call_output` items. Their `output` is tagged JSON text. Correlate by `call_id`, never the item's `id`. Each namespace is session-unique. |

The [stateless reasoning](https://developers.openai.com/api/docs/guides/reasoning)
profile keeps encrypted content and summaries out of the public turn.
Do not log the native request. An incomplete response, refusal, unsupported
item, missing encrypted content or malformed call invalidates the entire
turn, including any valid prefix. Provider [strict mode](https://developers.openai.com/api/docs/guides/function-calling)
does not replace host validation or authorization. These fixtures do not
establish live compatibility with any particular model.

## Recorded Chat streaming

Build with the optional `streaming` feature. The
[synthetic recording](https://github.com/rokoss21/facet-compiler/blob/master/examples/agent/chat-sse.json)
splits two calls across chunks. The second call finishes its arguments
first. Neither call reaches the guard until the entire turn is complete.

```bash
cargo run --locked --features streaming --bin facet-fct -- agent \
  --input examples/spec/06_interfaces_policy.facet \
  --script examples/agent/chat-sse.json \
  --provider openai-chat-sse --model fixture-model --exec
```

Expect `stop: completed`, two turns and two **synthetic** handler entries.
Remove the first turn's final `[DONE]` chunk and expect a nonzero exit,
`provider_rejected` and zero handler entries. There is no HTTP connection.

**Recording format.** Each entry in `responses` is an array of
`{"seq":1,"sse":"data: ...\n\n"}` chunks. Number chunks from 1 per
attempt **at capture**, before buffering. This is host framing, not an
OpenAI field. Missing, duplicated or reordered sequence numbers are errors.
It cannot detect corruption before numbering or a rewritten recording.
Equal fragments with different numbers can be legitimate text.

**Accepted subset.** `openai-chat-sse.v1` requires one choice (index 0),
a fixed completion ID and exact model, an initial assistant role, optional
text before tool calls and one-line SSE data events (LF or CRLF).
[Chat call deltas](https://developers.openai.com/api/docs/guides/function-calling)
introduce consecutive call indexes with ID, type, name and an argument
string (possibly empty). Later fragments append arguments by index without
redefining the call. Finish with `stop` or `tool_calls`, the
[terminal marker](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)
and clean EOF. Refusals, provider errors, partial events, unsupported
blocks, usage-only chunks and trailing bytes fail closed.

**Rust host.** `fct_adapter::openai::ChatStreamAdapter::parse_frames`
pulls one numbered byte slice at a time, including across UTF-8 boundaries.
The producer must enforce its own timeouts and bounded reads. Return an
error for cancellation or transport failure, not successful EOF.
Each attempt has a fresh buffer: at most 1 MiB total wire bytes, 4096
chunks, 4096 events including the marker, 64 KiB per event and 128 calls.
The CLI also bounds the entire script and applies its own run limits
(default 32 calls per turn). It loads an offline script, not a live socket.
On rejection the session closes. Never splice a retry into an old prefix.

Only a successful parse returns a turn. Use `ToolSession` for history and
correlation. Argument validation, policy, reservation where applicable,
and dispatch remain host responsibilities. This feature does not add
automatic retries or exactly-once delivery.

## Native Anthropic Messages adapter

`AnthropicMessagesAdapter::new(model, max_tokens)` targets native Messages,
with a separate top-level `system` text-block list, ordered conversation
messages, and `tools[].input_schema` preserving each canonical schema.
It uses the same reversible tool-name mapping. The CLI's recorded replay
uses `--provider anthropic-messages --model claude-test` (4096 output tokens).

A text block can omit `cache_control` or include it as JSON `null`.
The [Messages tests][messages] check that a continuation preserves that
distinction. Non-null cache directives and unknown text fields reject
the whole turn, including any preceding calls.

All recorded adapters **fail closed on terminal status** before processing any
call. Chat Completions responses must have exactly one choice and a terminal
`finish_reason` of `stop` or `tool_calls`. Anthropic requires `end_turn` or
`tool_use`. A response with `length`, `schema_enforcement_failed`, an unknown
status, or inconsistent call blocks is rejected in its entirety, even if a
previous block looks valid. Older recordings without terminal status must be
updated from actual recorded metadata rather than guessing it. Invalid,
missing or non-object arguments, blank or duplicate call IDs, and non-null
provider errors are rejected as well. In the recorded profiles, an explicit
`status` must be `completed`, and non-null `incomplete_details` rejects the
turn even when the native stop reason looks successful. This extra check
does not replace the required native stop reason.
With a fresh `--artifact` destination the CLI preserves earlier guard events.
It returns a nonzero exit with
`stop: provider_rejected` and `provider_error` in its JSON summary; it records
no tool_call event for a rejected turn. The CLI reports a fixed reason label,
not the raw provider error. The summary is not a provenance event.

Run `python3 scripts/demo_provider_rejection.py target/debug/facet-fct` after
`cargo build --bin facet-fct` to compare guard events with mock dispatches.

## Recorded tool continuations

The review build implements [RFC 0004, facet.turn/1](https://github.com/rokoss21/facet-standard/tree/ce5c1f2bc7ffea4a12cf0726f60179620c6df439/rfcs/0004-turn-envelope).
This is a host proposal, not a change to FACET v2.1.3. A `ToolSession`
owns one adapter, model and immutable canonical base. Changing targets
requires a new session. Never log the native request: it may contain
protected provider data.

1. Read `request()`. Decode the recorded response with `decode_json` and
   pass it to `accept`. The returned text and calls are for display and
   dispatch, not for reconstructing history.
2. Validate and authorize calls in the host. Give `finish` one typed reply
   per call, in order. Missing, extra, swapped or reused IDs stop the session.
   No partial exchange becomes a request. Earlier effects are not rolled back.
3. Read the next `request()` only after the entire batch succeeds.

| Profile | Assistant | Following results |
| --- | --- | --- |
| Chat Completions | Optional text and ordered `tool_calls` | One `role: tool` message per `tool_call_id` |
| Responses | Ordered native output items, including protected reasoning and text | One `function_call_output` per `call_id` |
| Messages | Ordered text, `tool_use`, signed `thinking` and `redacted_thinking` blocks | One user container with only `tool_result` blocks, each with `tool_use_id` and `is_error` |

For the weather recording, the reply content is the JSON text
`{"kind":"tool_result","value":"Rain, 11C"}`. The ID travels in the native
field. A host may explicitly mark an error recoverable, for example
`{"kind":"tool_error","code":"unavailable"}`. Use only safe labels of
1-64 lowercase ASCII letters, digits or underscores. The CLI does not
turn denials, invalid returns or handler failures into recoverable errors.
Protected blocks are retained unchanged, not authenticated by FACET.

Run `cargo test --test turn_envelope_tests` to compare all three next requests
against the same two-call recording and check invalid reply batches.

## Continuation budget

The offline host rebuilds each next request from the unchanged §18 base
and complete validated exchanges in chronological order. It checks the
target, dialect and rendered base (including model) before exposing a
request, accepting a response or committing replies. To change targets,
start a fresh session without the old provider's protected history.

The host uses `metadata.budget_units` as its ceiling. It charges the
already packed base message content using phase 4 units. A text item in a
list includes the `type` and `text` keys and their values. For the native
history it charges the sum of FACET Units of each additional compact JSON
message or Responses item, including role, IDs, arguments, protected blocks and tagged
results. Normalization is only for measurement. The actual blocks are not
edited. Tool definitions and top-level request options are not message
content. This conservative host rule is not a change to §11, a transport
size cap or a model token estimate.

At the exact limit the whole exchange fits. Otherwise the session stops
with `context_budget_exceeded` rather than dropping instructions, calls or
replies. An assistant call message that cannot fit is rejected before
dispatch. A result that cannot fit stops the next request **after** the
handler ran. The CLI records the earlier guard decision and, with a journal,
the observed return status. It never retries or truncates the exchange.

Run `cargo test --locked --offline --test turn_envelope_tests --test run_checkpoint_tests`
to check all three wire formats and the journal boundary.

## Optional native HTTP transport

The review compiler exposes a blocking Rust host API, `facet_compiler::http::run`,
behind the **non-default** `http-transport` Cargo feature on native targets.
It is separate from the language, the CLI, Python and the pure adapters.
Compiling a contract, enabling a feature or selecting `--exec` in the CLI
does not make a model request. The host must explicitly invoke the API in
`ExecutionMode::Exec`. Pure mode returns `TransportError::Pure` before I/O.

Start with the local tests from a checkout with cached dependencies:

```bash
cargo test --locked --offline --lib --features http-transport commands::agent::http
```

The [tests](https://github.com/rokoss21/facet-compiler/blob/review/provider-turn-safety/src/commands/agent/http/tests.rs)
start their own loopback server. They use `examples/agent/stock-read.facet`,
return a synthetic `Stock.lookup` result and inspect the next Chat request.
No server installation, provider account or key is required.

### Host choices

Call `http::run(contract, runtime_input, mode, endpoint, model, &mock_results, limits)`
on a thread outside a Tokio runtime. The first two arguments are a contract
path and an optional input path. Supply a trusted route and model, not values
from a prompt. Only use a server you control: it receives request content,
tool schemas and continuation data, including mock results.

| `http::Endpoint` | Destination | Authentication |
|---|---|---|
| `LocalChat(SocketAddr)` | Literal loopback IP and nonzero port, HTTP `/v1/chat/completions` | None |
| `OpenAiChat` | HTTPS `api.openai.com/v1/chat/completions` | Bearer header |
| `OpenAiResponses` | HTTPS `api.openai.com/v1/responses` | Bearer header |
| `AnthropicMessages` | HTTPS `api.anthropic.com/v1/messages` | `x-api-key`; version `2023-06-01`, positive `max_tokens` |

Remote variants require a host-supplied `api_key`; calling one can incur
provider charges. The transport puts the key in a sensitive header, not in
Canonical JSON. Never put credentials in the contract, model, inputs or
results. Host routing does not authorize tool execution. See the provider
references for [Chat](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create),
[Responses](https://developers.openai.com/api/reference/resources/responses/methods/create)
and [Messages](https://platform.claude.com/docs/en/api/messages/create).
Fixed routes are not evidence of live compatibility.

### Bounds and failures

- `Limits::default()`: eight turns, 1 MiB per payload, 5 s connect,
  15 s per read and 30 s total **per HTTP exchange**, including any retry
  delays and attempts. At most 128 turns, 1 MiB per payload and 300 s
  per exchange. This is not a billing cap.
- No automatic proxies, redirects or decompression. Only an
  HTTP 200 response with one `application/json` content type and no
  content encoding proceeds to bounded, duplicate-key-aware decoding.
- Configuration and preparation failures return `Err`. For `Ok(report)`,
  check `report.stop`: success requires `AgentStop::Completed`.
  A transport failure gives `ProviderRejected` at `Transport` and a
  `transport_error` such as `Status(429)` or `Timeout`, without raw
  headers, body or library diagnostics. An error envelope inside a valid
  HTTP 200 response is an adapter rejection, not a transport error.
- A rejected response cannot dispatch its proposed tools. The same session,
  preflight and Guard used for recordings handle complete turns. Only mock
  handlers from the host's result map are available. A later timeout does
  not undo a prior call: inspect `dispatch_count` separately from
  `guard_decisions`. This API reports outcomes, not the model's text.

### Retrying the initial request

The default is **one attempt**. Only opt in if the host knows the initial
model request can safely be repeated and accepts possible extra charges.
There is no provider-side deduplication guarantee. In a native Rust host:

```rust
let limits = facet_compiler::http::Limits {
    max_initial_attempts: 3, // includes the first POST
    ..Default::default()
};
```

Pass these limits to `http::run`. Existing full struct literals need the
new field; use `1` for the previous behavior. Values outside 1–3 are
rejected before connecting.

| First exchange outcome | Host behavior |
|---|---|
| HTTP 429, 500, 502, 503 or 504 | Resend the same request if both attempt and time budgets permit. Discard the failed response without interpreting its body as tool calls. |
| Timeout, TLS failure, interrupted body, other status, invalid JSON, provider error in HTTP 200 or incomplete turn | Stop without a transport retry. |
| Complete proposal | Run the normal adapter checks, preflight and Guard. Never retry a denial, tool failure or subsequent model request. |

Wait at least 100 ms before attempt two and 200 ms before attempt three.
A single decimal `Retry-After` in seconds can lengthen the wait. A date,
invalid or repeated header, or a delay that does not fit the remaining
deadline stops retries and preserves the HTTP status.

For example, after `429 → 502 → valid tool call → final answer`,
`report.http_attempts` is 4, `retried_statuses` is `[429, 502]`, `turns`
is 2 and `dispatch_count` is 1. The final request contains the tool result
and cannot be replayed by this policy. A later failure does not prove that
an earlier operation failed. See [the agent loop](19-agent-loop.md#the-model-is-behind-a-trait).

## What is not here yet

- **No HTTP streaming.** The optional streaming reader is limited to recorded Chat
  Completions. It is not an Anthropic or Responses streaming transport.
- The Anthropic system list preserves text-block order, not the boundaries
  between multiple system messages. This mapping is experimental, not a
  claim of one-to-one message equivalence.
- These profiles cover client tools only. Canonical media, server
  tools and unsupported assistant blocks are rejected. There is no lossy
  history compression or cross-model conversion.
- JSON-object parsing is not full Appendix D argument or result validation.
  The host must enforce the declared schema and side-effect policy at dispatch.
- `target_provider_id` does not enter the provenance hash chain: Appendix F.4
  enumerates the seed, and the target is not in it. The chain is about guarded
  operations, not about where the request was sent.
