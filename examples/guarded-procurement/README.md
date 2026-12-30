# Guarded procurement, offline

FACET 2.2.0-alpha.9 preview, native Rust host only. No account, API key, HTTP
request or real payment. Run from the compiler checkout with the locked
dependencies already cached. Choose a **new** directory for the output:

```sh
cargo run --quiet --locked --offline --example guarded-procurement -- target/procurement
```

Omit `-- target/procurement` to run without retaining artifacts. The command
checks 16 rows **twice**, using [Chat](chat.json) and [Messages](messages.json)
synthetic recordings. A mismatch fails the command. See the complete
[expected table](expected.json): case, outcome, mock handler entries, available
USD minor units, guard decisions. Each row starts with an independent 75000
budget. The two restart cases close and reopen the same SQLite file within
the row.

| Case | Outcome | Entries | Available | Why |
|---|---|---:|---:|---|
| allow | succeeded | 1 | 25000 | The approved amount is 50000. |
| hidden_tool | unknown_tool_call | 0 | 75000 | The provider cannot select the hidden refund function. |
| invalid_tail | invalid_arguments | 0 | 75000 | A string amount on call two blocks the whole turn. |
| changed_amount | F455 | 0 | 75000 | 49999 does not match the host approval for 50000. |
| over_limit | F454 | 0 | 75000 | The bound 50001 exceeds the host ceiling. |
| aggregate | insufficient_budget | 1 | 25000 | Both decisions allow, but the second reservation fails. |
| retry_unknown | duplicate_operation | 1 | 25000 | A new call ID cannot clear an unconfirmed operation. |

[order.facet](order.facet) grants exposure and invocation separately.
[host.json](host.json) supplies independent fixture approvals, state types,
a fixed snapshot and the host predicate. The [host](main.rs) registers only
the exposed descriptor with a local counting handler. It renders the two
literal messages in this contract, not arbitrary input files. It injects
the same faults into each recording and compares handler entries to ledger
dispatches. In the aggregate case, two distinct intents use the same observed
balance; the ledger is authoritative. The restart cases reuse one intent.
A handler error or invalid return does not prove that nothing happened.

## Read the local counters

When you request an output directory, `metrics.json` aggregates **both**
dialects. Nothing is sent over the network. There are no per-user,
per-tool or prompt labels. The counters describe the synthetic run,
not production reliability, money saved or a comparison with retries.

| Counter | Expected | Measurement |
| --- | ---: | --- |
| `attempted` | 40 | Proposed wire calls, including hidden tools, malformed arguments and repeated proposals. |
| `validated` | 32 | Calls reaching host preparation after whole-turn checks. An invalid tail excludes the whole turn. |
| `allowed` / `denied` / `undecidable` | 20 / 8 / 4 | Recorded decisions: ALLOW, F454 and F455. An ALLOW can still fail reservation. |
| `dispatch_count` | 14 | Actual synthetic handler entries, checked against each final ledger history. |
| `unknown` / `reconciled` | 8 / 0 | Transitions counted once, not current balances. Reconciliation does not erase an earlier unknown. |
| `succeeded` | 6 | Confirmed successes only, including any reconciled success. |

`compile_us` measures the fixture compile and render function. `guard_us`
runs from preparation of a bound call to the decision callback, excluding
the ledger write and handler. Both are cumulative histograms in microseconds
with inclusive bounds of 100, 1000 and 10000; `count` includes slower calls.
These local timings vary. The file is **not** evidence, is not hashed into
any receipt and must not be used for replay. Run
`cargo test --locked --offline --test guarded_procurement_tests` to check
counts, bucket boundaries and both outcomes of a separate reconciliation.

## Inspect a single attempt

```sh
cargo run --quiet --locked --offline --bin facet-fct -- verify --artifact target/procurement/chat-allow.json
cargo run --quiet --locked --offline --bin facet-fct -- replay \
  --artifact target/procurement/chat-allow.json \
  --result target/procurement/chat-result.json \
  --expected-head sha256:2853827fa11f89bca0939f4de87b9182ce73274ab6498511173c0e8a55714a08 \
  --expected-snapshot sha256:0cdd84937eadb67534a69accede05bfb096d491adc67f86654c3e0d65ab8c5cc
```

The output directory contains the checked table (`summary.json`), the first
recorded attempt per dialect and case, and the successful `allow` result
sidecars. No attempt is invented for invalid arguments, an invalid tail or a
hidden tool. In multi-call and restart cases the receipt covers the first
attempt, **not** the whole row. The temporary ledger is gone before replay.

[Fixture anchors](anchors.json) pin different heads for the same operation
under the two wire formats. They are regression values, not proof of origin.
Verification checks consistency; replay neither dispatches nor confirms an
external effect. Do not use fixture approvals, snapshots or synthetic
acknowledgements as a live authorization service.

Run `cargo test --locked --offline --test guarded_procurement_tests` to check
both dialects, rejected cross-dialect anchors, outcome states and the
no-overwrite rule. See [trusted dispatch](../../docs/conformance/offline-review.md#trusted-dispatch)
for host responsibilities.
