---
permalink: /20-adapters.html
title: Provider Adapters
---

# 20. Provider adapters

Canonical JSON exists so that FACET stops at a boundary and a vendor's shape
starts after it. An adapter is that boundary made explicit.

Adapters live in `crates/fct-adapter` and perform no I/O. Translation is pure,
so "does this preserve canonical semantics" is a question tests can answer.

## Obligations

An adapter is not a convenience layer; it carries obligations.

**Preserve message order and roles.** §18.1.2 fixes canonical order: all
`@system` blocks, then `@user`, then `@assistant`, each in Resolved Source Form
order. An adapter may not reorder, merge, or drop messages.

**Preserve tool identity.** Canonical tool names are `Interface.fn` (§16.2.6) —
the same string policy rules match on. Most providers restrict tool names to
`[A-Za-z0-9_-]`, so the adapter must mangle the name, and **the mangling must
reverse**: the guard decides on the canonical name, so a call coming back from
the provider has to resolve to exactly one canonical tool. If two canonical
names would share a provider name, that is an error, never a guess.

**Preserve schemas.** Parameter schemas come from the FTS → JSON Schema mapping
in Appendix D and cross the boundary unchanged.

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
  --provider openai-compat --model deepseek-chat \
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

## Native Anthropic Messages adapter

`AnthropicMessagesAdapter::new(model, max_tokens)` targets native Messages,
with a separate top-level `system` text-block list, ordered conversation
messages, and `tools[].input_schema` preserving each canonical schema.
It uses the same reversible tool-name mapping. The CLI's recorded replay
uses `--provider anthropic-messages --model claude-test` (4096 output tokens).

Both adapters are **fail closed on terminal status**, before processing any
call: OpenAI-compatible responses must have exactly one choice and a terminal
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

The review build implements [RFC 0004, facet.turn/1](https://github.com/rokoss21/facet-standard/tree/b441efc658baa7be19d9c215bf088476a51e19de/rfcs/0004-turn-envelope).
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
| Messages | Ordered text, `tool_use`, signed `thinking` and `redacted_thinking` blocks | One user container with only `tool_result` blocks, each with `tool_use_id` and `is_error` |

For the weather recording, the reply content is the JSON text
`{"kind":"tool_result","value":"Rain, 11C"}`. The ID travels in the native
field. A host may explicitly mark an error recoverable, for example
`{"kind":"tool_error","code":"unavailable"}`. Use only safe labels of
1-64 lowercase ASCII letters, digits or underscores. The CLI does not
turn denials, invalid returns or handler failures into recoverable errors.
Protected blocks are retained unchanged, not authenticated by FACET.

Run `cargo test --test turn_envelope_tests` to compare both next requests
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
message, including role, IDs, arguments, protected blocks and tagged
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
to check both wire formats and the journal boundary.

## What is not here yet

- **No HTTP or streaming.** The adapter translates; carrying bytes and
  assembling complete responses are host responsibilities.
- The Anthropic system list preserves text-block order, not the boundaries
  between multiple system messages. This mapping is experimental, not a
  claim of one-to-one message equivalence.
- Both profiles cover offline client tools only. Canonical media, server
  tools and unsupported assistant blocks are rejected. There is no lossy
  history compression or cross-model conversion.
- JSON-object parsing is not full Appendix D argument or result validation.
  The host must enforce the declared schema and side-effect policy at dispatch.
- `target_provider_id` does not enter the provenance hash chain: Appendix F.4
  enumerates the seed, and the target is not in it. The chain is about guarded
  operations, not about where the request was sent.
