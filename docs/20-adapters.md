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
The CLI writes prior guard events and returns a nonzero exit with
`stop: provider_rejected` and `provider_error` in its JSON summary; it records
no tool_call event for a rejected turn. The CLI reports a fixed reason label,
not the raw provider error. The summary is not a provenance event.

Run `python3 scripts/demo_provider_rejection.py target/debug/facet-fct` after
`cargo build --bin facet-fct` to compare guard events with mock dispatches.

## What is not here yet

- **No HTTP or streaming.** The adapter translates; carrying bytes and
  assembling complete responses are host responsibilities.
- The Anthropic system list preserves text-block order, not the boundaries
  between multiple system messages. This mapping is experimental, not a
  claim of one-to-one message equivalence.
- The Anthropic implementation is an offline **client-tool** adapter for
  text and text blocks. Canonical media, server tools and thinking-block
  replay require additional mappings and are rejected rather than silently
  dropped. In the recorded CLI, results remain host-generated canonical text;
  it is not a live vendor-native tool-result continuation protocol.
- JSON-object parsing is not full Appendix D argument or result validation.
  The host must enforce the declared schema and side-effect policy at dispatch.
- `target_provider_id` does not enter the provenance hash chain: Appendix F.4
  enumerates the seed, and the target is not in it. The chain is about guarded
  operations, not about where the request was sent.
