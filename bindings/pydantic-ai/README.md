# FACET for Pydantic AI

Register a guarded **write tool** in an existing Pydantic AI agent. The model
proposes arguments. The installed Rust SDK checks the compiled contract,
authorizes a single invocation, reserves its charge and validates the reply.
The adapter does not implement policy, retries or its own ledger.

This is an optional **review package**, not a PyPI release. Start with the
[offline stock demo](../../examples/pydantic-ai/README.md) to compare plain
Pydantic AI, a native Python permission hook and FACET on the same agent.

## Compatibility

| Adapter | Native SDK | Python | pydantic-ai-slim | Pydantic | Tested path |
|---|---|---|---|---|---|
| 0.1.0a1 | 0.2.0a12 | CPython 3.14.7 GIL | 2.84.0 | 2.14.4 | One synchronous keyed write |
| 0.1.0a1 | 0.2.0a12 | CPython 3.14.7 GIL | 2.85.0 | 2.14.4 | Same |

Use **the matching checkout** of the native wheel with §13.10 recording,
not an older build with the same preview version. The native SDK sets the
platform limits (macOS arm64, Linux x86-64). The contract must use FACET
2.2.0-alpha.12, Hypervisor exec, an exposed `effect="write"` function and
a downstream service honoring operation keys. The stable language edition
does not enable this API. See the [CI jobs](../../.github/workflows/ci.yml)
for each platform; the table is not a claim about other releases.

## Install from this checkout

From the repository root, follow [the native wheel instructions](../python/README.md#check-the-wheel)
through the retained wheel example. Keep the builder activated, with `$work`
and `$py` still pointing at the temporary directory and its clean SDK consumer.
Only public build and framework dependencies need index access. Do **not**
install either FACET package from an index.

```bash
python -I -m pip install --only-binary=:all: --require-hashes --no-deps -r bindings/pydantic-ai/build-requirements.txt
python -I -m pip wheel --no-build-isolation --no-index --no-deps ./bindings/pydantic-ai -w "$work"
"$py" -I -m pip install --only-binary=:all: pydantic-ai-slim==2.85.0 pydantic==2.14.4
"$py" -I -m pip install --no-index --no-deps "$work"/facet_pydantic_ai-*.whl
"$py" -I -m pip check
"$py" -I -c 'from facet_pydantic_ai import guarded_write'
```

## Register the tool

Replace the raw registration, not the agent loop. In this excerpt the host
already compiled the contract, verified the snapshot and provisioned an
authoritative ledger. The [complete host setup](../../examples/pydantic-ai/demo.py)
uses synthetic values. Never expose the raw callback or service as a second tool.

```python
from facet_pydantic_ai import guarded_write
from pydantic_ai import Agent, Tool

tool = guarded_write(
    contract,
    "Stock.reserve",
    schema=Tool(reserve).tool_def.parameters_json_schema,
    output_schema={"type": "string"},
    description="Reserve one unit.",
    handler=dispatch,
    options=write_options,
    run_id=run_id,
    snapshot=verified_snapshot,
)
agent = Agent(model, tools=[tool], retries=0)
```

- The model sees only the function suffix (`reserve`). The fixed qualified
  name is used for both Rust schema preflight and binding. The preflight
  checks both schemas; a mismatch is not a permission grant.
- `handler(validated_json_bytes, operation_id)` returns JSON bytes.
  `options` are the host-only [keyed write settings](../python/README.md#track-one-write),
  including `record` and `confirm`. Confirm against independent service
  evidence, not the returned value. The model cannot select these settings.
- This profile uses [Tool.from_schema](https://pydantic.dev/docs/ai/api/pydantic-ai/tools/)
  with validation delegated to the SDK. It accepts a single text prompt
  followed by **one** complete correlated call. Mixed parts, batches, prior
  history, interrupted responses and truncated output are not supported.
  A string argument payload reaches the strict decoder as supplied. A
  dictionary cannot reveal keys dropped by an earlier parser.
- Use one fresh contract and tool per attempt, not a fresh ledger.
  Stop on `UnsupportedTurn`, framework rejection or `FacetError`. After
  `outcome_unknown` do not issue a replacement intent: the service may
  already have committed. Host code with direct service access is not sandboxed.
- The [recording](../python/README.md#record-a-portable-write-attempt)
  identifies the Pydantic AI boundary and installed framework version. It
  commits to prompt, exposed name, schema, call ID and supplied arguments,
  not to provider HTTP traffic. Save independent anchors and a separate
  success result. Replay does not call the service.

## Verify the matrix

From a prepared native builder with cached Rust dependencies, run
`bash bindings/pydantic-ai/check-matrix.sh`. This creates two disposable
consumers, builds both wheels locally, runs the same tests for each version
and diffs the 15 demo rows. No API credentials, inference or external writes
are involved. [The tests](../../examples/pydantic-ai/test_agent.py) compare
the adapter and direct SDK on distinct SQLite stores, including matching
decisions, handler entries, committed orders, history and receipt bytes for
the same recording inputs. Across versions the framework identifier differs;
receipt hashes are **not** expected to match across versions.
