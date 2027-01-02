# Guard latency protocol v1

BENCH-06 / R-15. Register this protocol in Git **before** collecting timings.
This is a native component benchmark, not the paired model experiment. It
measures neither model quality nor which agent framework is faster.

## Fixed design

- Reference: Apple M5 Max, 18 CPU cores, 128 GiB, macOS 27.2.1, arm64.
  Rust 1.97.1, Cargo.lock, release profile, default features, one benchmark
  worker. No parallel suite, live provider, paid inference, real handler or
  external traffic. No affinity, power or thermal controls. Keep all samples.
- FACET 2.2.0-alpha.12, policy 2. The synthetic Stock.reserve(sku: string)
  write is never dispatched. One exposure grant, 98 inactive tool_call
  grants and one final tool_call grant switched by a boolean. Same exact
  name and effect. No imports, tools from discovery, prompt tuning or RNG.
- Three successive blocks in one process. In each block measure the stages
  below in order. Discard only the specified warm-ups. Reverse the order of
  allow/deny in the middle block. Use monotonic wall time in nanoseconds.
  Keep the ordered raw samples for each block. Compute pooled p50 and p95
  by nearest rank (ceil(p*n), 1-based), no trimming, interpolation or timer
  subtraction. Treat repeated timings as dependent, not independent hosts.
- The prospective target is **p95 < 5 ms for each warm decision series** on
  this fixture. Report misses as well as passes; no CI timing threshold.
  Any incorrect outcome, missing sample or setup failure invalidates a run.
  Record failed attempts and changes to this protocol, never drop outliers.

| Stage | Warm-ups + measured per block | Included |
| --- | ---: | --- |
| Fresh compile | 0 + 30 | New SDK compile from the allow file per sample, default Pure options, no reused runtime. Includes file reads, not process startup or serialization to bytes. No OS page-cache flush. |
| Warm allow, warm deny | 100 + 1,000 each | ToolExecutor::evaluate_tool_call_guard on preloaded typed contract and policy. Exactly 20,000 canonical UTF-8 argument bytes. Includes input digest and decision event. Last match vs default F454. |
| SQLite cancellation | 5 + 50 | One reserved-to-cancelled transition including its autocommit and event trigger, file-backed FACET ledger, synchronous FULL. Unique intents. Reservation, setup and state checks outside timer. |
| Offline replay | 10 + 100 | SDK replay of the existing examples/replay alpha.6 success recording, fixed independent head and snapshot, result file included. Reads and verification, not callback execution. |
| Loopback RTT | 10 + 100 | One 20,000-byte request and identical echo over persistent IPv4 TCP on 127.0.0.1 with TCP_NODELAY. Local echo worker only. Connection setup and payload check outside timer. |

The guard is computationally pure but uses an **exec** operation descriptor:
a tool call in FACET Pure mode would short-circuit with F801. No dispatch,
schema validation, recorder, ledger, IPC or inference is in this interval.
Do not add the independent stages to estimate end-to-end latency. A local
echo is not Internet transport or provider wait time. A cancellation is not a
full write lifecycle. The legacy replay fixture is not alpha.12 dispatch.
Do not infer a production SLA or a uniform bound for all policies.

## Reproduction contract

The harness and raw results land separately. Run from a clean compiler
checkout at the harness revision with the pinned toolchain. Record its SHA,
lockfile SHA-256, command, fixture hashes and sample counts. The ordinary
workspace suite must exercise invariants without exporting measurements or
contacting a provider. The full run is explicit, uses temporary synthetic
data and refuses to overwrite an existing report. No credentials required.

## Run locally

From the compiler root with dependencies already cached and a clean checkout:

```bash
git rev-parse HEAD
rustc -Vv
cargo test --locked --offline -p facet-compiler --test guard_latency
cargo test --locked --offline --release -p facet-compiler --test guard_latency --no-run
out=$(mktemp -d)
FACET_BENCH_OUTPUT="$out/samples.json" cargo test --locked --offline --release -p facet-compiler --test guard_latency collect_guard_latency -- --exact --nocapture --test-threads=1
echo "$out/samples.json"
```

The [test harness](../../tests/guard_latency.rs) runs a short correctness
check without `FACET_BENCH_OUTPUT`; leave it unset in normal test runs.
Only accept JSON from a successful full process. If interrupted, retain
the failed attempt separately and use a new output file. The report
contains `inputs`, three arrays per stage in `blocks_ns` (warm-ups excluded)
and `summary` in nanoseconds. Compare like-for-like release configurations.
Use a private local temporary directory on disk, not a RAM disk, for SQLite.
Never add secrets, private paths or real operation records to a report.
