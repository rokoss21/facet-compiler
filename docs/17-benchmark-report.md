---
permalink: /17-benchmark-report.html
title: Native guard latency
---

# 17. Native guard latency

**What does one policy decision cost?** In one local release build, p95 was
**98.958 microseconds for allow** and **100.750 microseconds for deny**.
The model, tool handler, network and durable store were outside that timer.
These are measurements of request control, not of an agent's response time,
safety rate or task success.

## Reference run

2027-01-02 16:36 UTC. Apple M5 Max (18 CPU cores), 128 GiB, arm64,
macOS 27.2.1, Rust 1.97.1, locked release build of fct 0.2.0-alpha.12.
The [protocol](https://github.com/rokoss21/facet-compiler/blob/45710985c4bd8d312e75e3b1978834391dc76691/docs/benchmarks/guard-latency.md)
predates the run. The [harness](https://github.com/rokoss21/facet-compiler/blob/1a43ddcf128e4b1530ec80ef99b8b1b9a7df0212/tests/guard_latency.rs)
ran at `1a43ddcf128e4b1530ec80ef99b8b1b9a7df0212`. No concurrent benchmark, live
provider, inference, paid request or tool dispatch. No samples discarded
after the specified warm-ups.

| Stage | Samples | p50 (us) | p95 (us) | Max (us) |
| --- | ---: | ---: | ---: | ---: |
| `guard_allow` | 3000 | 52.708 | 98.958 | 325.792 |
| `guard_deny` | 3000 | 53.167 | 100.750 | 311.667 |
| `fresh_compile` | 90 | 894.000 | 1642.792 | 2423.291 |
| `sqlite_cancel` | 150 | 255.208 | 687.416 | 1060.625 |
| `offline_replay` | 300 | 50.375 | 76.417 | 265.208 |
| `loopback_rtt` | 300 | 50.584 | 106.250 | 294.542 |

The table pools three blocks, using nearest-rank percentiles. Times are
microseconds, not milliseconds. The three block p95s were 101.458, 97.375
and 97.417 us for allow; 112.375, 100.750 and 87.666 us for deny. Both
pooled p95s met the predeclared 5 ms internal target on this fixture.
Repeated measurements on one machine do not establish an SLA or an
independent multi-host confidence interval.

## What was measured

- **Guard:** FACET 2.2.0-alpha.12, policy 2. One exposure rule, 98 inactive
  call rules and a final conditional grant for `Stock.reserve`. Both paths
  scan 100 rules on the same 20,000-byte canonical arguments. Checks cover
  last-rule allow and default deny (`F454`), including input hashing and
  decision creation. This is a local computation on an **exec** descriptor.
  FACET Pure mode would reject a tool call before this policy scan.
- **Fresh compile:** read the allow file and compile a new Pure runtime in
  the same process, without reusing a compiled instance. Does not include
  process startup, flushing filesystem caches or encoding request bytes.
- **SQLite:** commit one cancellation after reservation, including the event
  trigger with synchronous FULL. Reservation and balance checks are untimed.
  Not the full operation lifecycle or an external warehouse write.
- **Replay:** read and verify the bundled alpha.6 success recording and
  result with pinned head and snapshot. This verifies the record, not
  the correctness of an external action.
- **Transport:** 20,000 bytes out and back over an established local TCP
  connection. No TLS, Internet round trip, model queue or inference.
  These stages are independent experiments; their times are not additive.

## Reproduce and inspect

Use the [commands and warm-up schedule](https://github.com/rokoss21/facet-compiler/blob/1a43ddcf128e4b1530ec80ef99b8b1b9a7df0212/docs/benchmarks/guard-latency.md)
at the harness revision. The [raw JSON](./benchmarks/guard-m5-max.json)
contains all 6,840 measured durations in nanoseconds, fixture digests, lockfile
hash and summaries. SHA-256:
`fb9925386804255f5c8e4f7d88256d6036b5f03b1011bc8e5c1f85e469765360`.

Run `cargo test --locked --test guard_latency published_samples` from the
checkout containing this report to verify the sample counts, digest, summary
and table. This check compares the stored measurements, not your CPU speed.
