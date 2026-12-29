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
(§16.5), and the provenance record (Appendix F). None of it is observable in a
single compile-and-stop invocation, which is why the loop lives here.

## The model is behind a trait

```rust
pub trait ModelClient {
    fn complete(&mut self, turn: usize, request: &CanonicalPayload) -> Result<ModelTurn, ClientError>;
}
```

This keeps the compiler a runtime rather than a vendor wrapper. `ScriptedClient`
replays canonical turns. `RecordedProviderClient` renders the request and
parses recorded responses through a provider adapter. Both clients run offline.

## Running a scripted conversation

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

1. the client returns an answer for the current canonical payload
2. no tool calls → the run completes with that text
3. check the entire call list for nonblank, unique IDs, exposed tools and
   available mock handlers before invoking the first one
4. in recorded order, evaluate policy using each declared effect immediately
   before the corresponding call; put the result in the next turn's context

Only tools in the rendered request are registered. Supplying a result for
a hidden name cannot expose it. A missing handler stops the run with
`missing_handler`. An unknown or hidden call stops it with `provider_rejected`.
Neither reaches a handler for that turn. A later policy denial, in contrast,
does not undo calls already authorized and executed.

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

The run stops with `F454` and the tool never executes — **and the artifact is
still written**. A refused run is exactly the case where the provenance record
matters, so the denial is recorded before the error is reported (§18.1.3).

If the next recorded turn is missing, the CLI exits nonzero with
`stop: recording_exhausted`. The attempted turn counts toward `turns`.
Earlier decisions remain in the artifact. The CLI summary counts entries
into mock handlers separately as `dispatch_count`. A guard decision is not
a receipt: the same chain can accompany different terminal outcomes. Keep
the summary and exit status alongside the artifact.

## Replay

The same contract and the same script reproduce the same chain head byte for
byte. That is the property that makes an artifact worth signing: an attestation
over `hash_chain.head` is only meaningful if the head is reproducible.

## Current limits

- `F455` (undecidable guard state) is not yet reachable from the loop; it needs
  a condition that fails at evaluation time rather than a policy that says no.
- Tool results are appended to the rendered payload as messages. A turn is
  therefore a patched payload rather than a recompiled contract — acceptable for
  provenance, but the next step is to feed results back through the document so
  every turn is a compiled artifact in its own right.
- `ScriptedClient` and `RecordedProviderClient` are offline clients. The latter
  supports OpenAI-compatible and native Anthropic Messages recordings, but
  neither makes network calls. See [Provider adapters](20-adapters.md).
