# Python read sessions (review only)

Run one trusted, synchronous Python callback behind the same Rust guard as
the [native read session](../../docs/19-agent-loop.md#native-read-session).
This build targets standard CPython 3.14 (GIL) on macOS arm64 and Linux x86_64.
Check the **Offline Python wheel** job for your platform and commit. No wheel is
published. Do not install a similarly named project from an index.

## Check the wheel

From the compiler checkout with Python 3.14 and the pinned Rust toolchain:

```bash
python3 -m venv target/wheel-builder
source target/wheel-builder/bin/activate
python -m pip install --require-hashes --only-binary=:all: --no-deps -r bindings/python/build-requirements.txt
cargo fetch --locked
bash bindings/python/check-wheel.sh
```

The script builds locally, installs the exact wheel into a fresh consumer
environment without an index or dependencies, runs `pip check`, and exercises
callbacks and evidence with no Rust tools on PATH. It discards the temporary
wheel. For an interactive local check in the builder environment instead:

```bash
maturin develop --release --locked --offline
python -I bindings/python/example.py
```

[The example](example.py) compiles [Stock.lookup](../../examples/agent/stock-read.facet)
twice. The first call is denied with F454 and zero callback entries. The second
returns `"available"` after a single entry. No model or remote tool is involved.

## Trust boundary

- `facet_runtime.compile(path, *, runtime_input=None, mode="pure")` compiles
  from trusted file paths. Inspect `request_bytes()` and `execution_bytes()`
  before binding. No file is written for you. Select `mode="exec"` explicitly
  to allow a guarded callback. The contract must opt into alpha.12 for binding.
- `bind_read` consumes the contract. Only the trusted host supplies the
  callback, recorder and authenticated scope, actor and intent commitments.
  The example uses synthetic hashes, not credentials. Do not take authority
  from model arguments or pass untrusted code the unbound contract.
- `session.guarded_invoke(name, raw_json_bytes)` consumes one attempt even
  on denial. Keep the **original bytes** until Rust checks the JSON and FTS
  types. The recorder receives the decision as JSON bytes and must return
  exactly `True`. A recorder failure stops the call (F455). The callback
  receives validated, reserialized JSON bytes on a native worker and returns
  JSON bytes. Its result is validated before return. Catch `FacetError` and
  inspect `exc.args[0]` for the stable category, not an untrusted exception.
- Retain `token = session.cancellation` before calling. `token.cancel()` can
  stop waiting but cannot roll back work already entered. An allow event in
  `session.execution_bytes()` is not evidence of callback completion.
- `verify(path, expected_head=..., context=("hypervisor", "exec"))` checks
  an Appendix F recording. `replay(path, expected_head=..., snapshot=..., result=...)`
  checks an offline attempt; supply a result file only for success. Keep
  anchors independently. Both return JSON bytes. See [tested cases](test_wheel.py).

This is not process isolation. A host that retains a function can call it
outside the wrapper. No mutation, recovery, automatic retry, batching, async
callback, MCP transport or schema conversion is provided by this binding.

## Packaging decision

The distribution is `facet-runtime`; the import is `facet_runtime`. On
2026-12-30 UTC, the [PyPI project lookup](https://pypi.org/pypi/facet-runtime/json)
returned 404. This is **not** a reservation. [facet](https://pypi.org/project/facet/)
is unrelated, and [facet-lang](https://pypi.org/project/facet-lang/) owns the
legacy `facet_lang` namespace and `facet` CLI. No console script is installed here.

[PyO3](https://pyo3.rs/v0.29.0/parallelism.html) and
[maturin](https://www.maturin.rs/bindings.html) let Rust keep the one-use
session, perform the checks and invoke the bound function without returning
a transferable permit to Python. Bundling only the CLI would require a
separate callback protocol or a second enforcement layer. The tradeoff is
a native wheel for each interpreter and platform. Python reports `0.2.0a12`
for compiler `0.2.0-alpha.12`; neither is the language version.

Review wheels are local test artifacts. The generated CycloneDX inventory
and native binary can include build paths. Do not redistribute them; release
builds need a clean build environment and a separate provenance review.
