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

`OpenAiCompatAdapter` covers OpenAI itself and everything speaking the same wire
format — DeepSeek, Together, vLLM, llama.cpp's server, LM Studio.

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
    { "choices": [ { "message": { "role": "assistant", "content": null,
      "tool_calls": [ { "id": "call_1", "type": "function",
        "function": { "name": "WeatherAPI__get_current", "arguments": "{\"city\":\"Minsk\"}" } } ] } } ] },
    { "choices": [ { "message": { "role": "assistant", "content": "It is raining in Minsk." } } ] }
  ],
  "tool_results": { "WeatherAPI.get_current": "Rain, 11C" }
}
```

The provider calls `WeatherAPI__get_current`; the artifact records
`WeatherAPI.get_current`, because that is what the guard decided on.

Rendering runs even though the response is recorded — a request the adapter
cannot render is a failure worth surfacing, not something to skip because the
answer is already known.

## What is not here yet

- **No HTTP.** The adapter translates; carrying bytes is the host's job. A
  transport belongs behind a feature flag so that neither CI nor a
  contract-compilation workflow needs a network stack.
- **One adapter.** Anthropic's format differs enough — `system` is a top-level
  field rather than a message, tool results have their own content block type —
  that it is a real second implementation of these obligations, and the first
  honest test of whether they are the right ones.
- `target_provider_id` does not enter the provenance hash chain: Appendix F.4
  enumerates the seed, and the target is not in it. The chain is about guarded
  operations, not about where the request was sent.
