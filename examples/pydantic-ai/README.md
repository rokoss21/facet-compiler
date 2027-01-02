# Guard a Pydantic AI stock reservation

Keep the agent and the warehouse method. Change **which tool is registered**.
This offline prototype runs one Pydantic AI `Agent` configuration with three
different dispatch paths. It uses a real tool loop, a local `FunctionModel`,
a synthetic warehouse and, for FACET, a private SQLite ledger.

**Tested here:** CPython 3.14.7 (GIL), macOS arm64, `pydantic-ai-slim==2.85.0`,
a local `facet-runtime` 0.2.0a12 wheel and the matching `facet-fct` review build.
Use this checkout, not a released binary or an index package named facet-runtime.

## Run it

From the repository root, follow [Check the wheel](../../bindings/python/README.md#check-the-wheel)
through the **retained wheel** example. Keep the same shell with `$py` set
to the new consumer interpreter. Only this example needs Pydantic AI.
Installing it requires package access. The agent and tests need no API key.

```bash
"$py" -I -m pip install --only-binary=:all: 'pydantic-ai-slim==2.85.0'
"$py" -I -m pip check
cargo build --offline --locked --release --bin facet-fct
"$py" -B examples/pydantic-ai/demo.py
"$py" -B examples/pydantic-ai/test_agent.py -v
```

The demo prints 15 JSON lines. Each row starts with a fresh synthetic order.
`entries` counts calls into the business method and `writes` counts distinct
committed orders. A denial must prevent **entry**, not just hide a response.

| Scenario | Plain agent | Native validation + permission hook | FACET status / receipt | FACET entries |
|---|---|---|---|---:|
| Allowed | reserved | reserved | reserved / succeeded | 1 |
| Missing permission | reserved | PermissionError | F454 / denied | 0 |
| Number instead of a string SKU | ToolRetriesExceeded | ToolRetriesExceeded | invalid_arguments / rejected | 0 |
| Response lost after write | TimeoutError | TimeoutError | outcome_unknown / unknown | 1 |
| Number returned after write | 42 reaches model | TypeError | outcome_unknown / unknown | 1 |

The plain path already gets Pydantic AI's argument validation. The native
hook also enforces the same permission flag and checks return type. Neither
example implements a persistent attempt log in Python. On lost response,
the order **exists**. Reopening the ledger with the same intent and a new
model call ID does not authorize another entry. Reconcile with the service;
do not generate a new intent to force a retry.

## Where the check runs

Here is the registration change in [demo.py](demo.py). Choose one path,
not both. The `tools` factory owns the host configuration; the model sees
only `reserve(sku)`.

```diff
-tool = tools("plain", service, permitted, ledger, run_id, decisions)
+tool = tools("facet", service, permitted, ledger, run_id, decisions)
 agent = Agent(FunctionModel(respond), tools=[tool], retries=0)
 return agent.run_sync("A1").output
```

1. [demo.py](demo.py) selects one tool before constructing the agent.
   The FACET path compiles [stock.facet](stock.facet) with a host-supplied
   boolean (default deny). The agent receives only the guarded tool.
2. [dispatch.py](dispatch.py) checks the original tool schema against
   `Stock.reserve` and registers a synchronous `Tool.from_schema`. This
   registration delegates argument validation to Rust. The wrapper reads
   the complete model response from `RunContext`, not just decoded kwargs.
   It rejects extra calls or text before dispatch. If the framework supplies
   a JSON string, duplicate keys remain visible to the Rust decoder.
   A dictionary cannot recover duplicates dropped upstream.
3. Only `guarded_invoke` can enter the bound callback on this path. Rust
   validates arguments, records the guard decision and commits a reservation
   before forwarding validated arguments and a service key to the warehouse.
   A typed result still needs independent confirmation against the order.
4. The attempt receipt records the outcome separately from the permission
   log. [test_agent.py](test_agent.py) replays all five receipts with a
   separate CLI process after the case ledgers are gone.

## Replay one case yourself

```bash
out=$(mktemp -d)
"$py" -B examples/pydantic-ai/demo.py --export "$out/receipts" > "$out/anchors.jsonl"
read -r head snapshot < <("$py" -I -c '
import json, sys
row = next(r for r in map(json.loads, sys.stdin)
           if r["mode"] == "facet" and r["case"] == "allowed")
print(row["head"], row["snapshot"])
' < "$out/anchors.jsonl")
./target/release/facet-fct replay --artifact "$out/receipts/allowed.json" \
  --expected-head "$head" --expected-snapshot "$snapshot" \
  --result "$out/receipts/allowed.result.json"
```

Use Bash for the snippet. Keep the exported anchors separate from the
receipt being checked. The host computes the expected snapshot from its
own input and retains the head at export. In production that channel must
be independently protected. Replay verifies the recorded result, not a
real-world effect. It never calls the model or the warehouse.

**Boundary:** one initial prompt and one non-streamed write proposal, no
history, retries, other tools or parallel dispatch. The offline provider
profile commits to the prompt, tool name and schema, and to the returned
call ID, name and arguments, not to an HTTP exchange. This is not a
general framework adapter, an approval flow or a sandbox against host
code that has direct service access. Never provision a fresh ledger per
request in a real deployment. See [SDK trust requirements](../../bindings/python/README.md#track-one-write).
