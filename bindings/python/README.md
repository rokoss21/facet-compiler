# Guarded Python sessions (review only)

Bind a trusted synchronous Python callback for one turn. The
[native Rust API](../../docs/19-agent-loop.md#native-read-session)
checks the contract, authorizes each invocation and records decisions. Use
`bind_read` for observational tools and `bind_keyed_write` only for a service
that honors a stable operation key. A session cannot change roles.
This build targets standard CPython 3.14 (GIL) on macOS arm64 and Linux x86_64.
Check the **Offline Python wheel** job for your platform and commit. No wheel is
published. Do not install a similarly named project from an index.

## Check the wheel

From the compiler checkout with Python 3.14 and the pinned Rust toolchain:

```bash
python3 -m venv target/wheel-builder
source target/wheel-builder/bin/activate
python -m pip install --require-hashes --only-binary=:all: --no-deps -r bindings/python/build-requirements.txt
python -I bindings/python/audit_builder.py
cargo fetch --locked
bash bindings/python/check-wheel.sh
```

Installing the builder, querying PyPI and fetching crates require network access. The [builder audit](audit_builder.py)
checks the pinned maturin wheel hashes, pip in the builder and pip bundled
with Python against [PyPI release metadata](https://docs.pypi.org/api/json/).
Missing data, yanked versions and reported advisories fail the check. The SDK
has no Python runtime dependencies. CI checks the Rust lock separately with
`cargo audit`. These checks do not certify the release.

`check-wheel.sh` runs offline with cached dependencies. It builds and checks
one local wheel, installs it in a fresh consumer without an index, runs
`pip check`, and tests guarded calls with no compilers on PATH. It discards
the temporary wheel. To keep a local test build instead, start with a fresh
directory in the same builder environment:

```bash
work=$(mktemp -d)
python -I bindings/python/build_wheel.py "$work"
python -I -m venv "$work/consumer"
py="$work/consumer/bin/python"
"$py" -I -m pip --isolated install --no-index --no-deps "$work"/facet_runtime-*.whl
"$py" -I -m pip --isolated check
"$py" -I bindings/python/example.py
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
outside the wrapper. The host must bound and trust the recorder and confirmation
functions. They run synchronously, outside the worker timeout. No async
callbacks, provider transport or generation of FACET source are provided.

## Check a tool schema before binding

Have a Pydantic v2 model or an existing JSON Schema? Check it against a
**specific exposed tool** in a compiled alpha.12 contract. Run this from
the compiler checkout with the local wheel and your own Pydantic v2.
For an existing JSON Schema, pass the original bytes instead of exporting a
model. The wheel does not depend on Pydantic.

```python
import json
from pydantic import BaseModel
import facet_runtime as facet


class Lookup(BaseModel, extra="forbid"):
    sku: str


contract = facet.compile("examples/agent/stock-read.facet")
schema = Lookup.model_json_schema(mode="validation")
report = json.loads(contract.verify_tool_schema(
    "Stock.lookup", json.dumps(schema).encode(), output_schema=b'{"type":"string"}'
))
assert report["output_checked"]
print(report["descriptor"]["name"], report["schema_hash"])
```

The check returns JSON bytes. `descriptor` and `schema_hash` come from the
compiler, **not** from the export. The §13.7 digest covers the tool name,
effect, profile, edition and both schemas. Omit `output_schema` to check only
arguments: the digest still covers both sides but `output_checked` is false.
Use the same contract for binding. Verification does not consume it, register
a callback, authorize a call or change the execution record.

This is a narrow host profile, not a general JSON Schema equivalence test:

- Match the closed argument object and nested structs exactly, including
  `additionalProperties: false`, every required field in declaration order
  and explicit null branches. A nullable field is not an omitted field.
  Typed maps use a schema for `additionalProperties`. Arrays use `items`.
- Primitive types, bounds, patterns, enum values and array lengths must match
  the compiled Appendix D schema. Preserve enum and union order. Pydantic
  `anyOf` may match `oneOf` only because §13.5 already requires disjoint
  JSON kinds. Only string `title` and `description` annotations are ignored.
- Local `#/$defs/Identifier` references may point directly to concrete root
  definitions. All definitions must be used. No remote, recursive or chained
  references, defaults, format hints or extra validation keywords.
- The strict JSON decoder rejects duplicate keys and oversized inputs
  (1 MiB per schema, nesting limit 32). Malformed, unsupported or mismatched
  schemas raise `FacetError("invalid_schema")`. A hidden, unknown or
  wrong-edition tool raises `FacetError("unavailable_tool")`. Stop before
  binding on either error.

Only the exported schema is checked. Python coercions, custom validators
and callback behavior are not inferred. Keep runtime checks on the original
arguments and results: JSON Schema alone cannot enforce FTS numeric token kinds.

## Read a whole turn

For a single read, use the default `max_reads=1`. To authorize up to two
calls to the **same** exposed read tool, set the limit while binding. The
host supplies the compiled contract, callbacks and scope as in [example.py](example.py):

```python
session = contract.bind_read("Stock.lookup", lookup, record=record, max_reads=2, **scope)
results = session.guarded_batch(
    b'[{"id":"a","name":"Stock.lookup","arguments":{"sku":"A1"}},'
    b'{"id":"b","name":"Stock.lookup","arguments":{"sku":"B2"}}]'
)
```

Pass the complete turn as a nonempty JSON array of objects with exactly
`id` (unique nonblank string), `name` and `arguments`. This is a host API,
not a provider wire format. The binding allows at most 32 reads, 1 MiB
of input per turn and 256 KiB per callback result. The default worker wait
is 30 seconds per call. A malformed last call prevents **all** entries.
After preflight each call needs a fresh decision and acknowledgement.
Success returns a JSON array of results in order. An error stops the turn
without undoing previous calls or returning partial results. Either method
consumes the session, including rejected attempts.

## Track one write

Use a separate exposed `effect="write"` contract in exec mode. The
[offline tests](test_wheel.py) use a synthetic warehouse and a real SQLite
store. Do not split a mixed or multi-write turn into one-call sessions.
The host must validate the whole turn and reject unsupported combinations.

```python
# Provision once, never as a fallback after an open error.
facet.create_ledger(path, scope_hash=scope["scope_hash"], budget=10)
session = contract.bind_keyed_write(
    "Stock.reserve", reserve, record=record, confirm=confirm, **scope,
    ledger=path, service="warehouse", budget=10, charge=7, max_calls=2,
)
result = session.guarded_invoke("Stock.reserve", b'{"sku":"A1"}')
```

- Authenticate the actor and bind one intent independently of the model.
  Keep one authoritative private ledger per scope across workers and
  restarts. Budget and charge are host integers in the same unit. Losing
  or rolling back the file requires trusted recovery, not a new store.
- Only after acknowledgement, reservation and the committed dispatch
  transition does Rust call `reserve(validated_bytes, operation_id)`.
  The service must honor that key. It is not a provider call ID.
- Only a typed reply reaches the separate host confirmation step.
  `confirm(operation_id, attempt_id)` must check independent evidence.
  Return `"succeeded"` to accept the result or `"failed_confirmed"` only
  for verified absence of effect. The latter refunds the charge and raises
  `FacetError("failed_confirmed")`. No other value confirms either outcome.
- The default `max_calls=1` forbids retry. With a larger fixed cap,
  recompile and bind again with the **same** inputs and
  `retry_of=<latest failed attempt ID>` from the trusted host. Each retry
  needs a fresh permission and reservation. There is no automatic retry.
- Lost acknowledgement, callback failure, invalid output or cancellation
  after entry can leave `outcome_unknown`. Stop; do not change the intent
  to work around a duplicate. An unknown attempt retains its claim and
  charge. External status checks and reconciliation are not Python APIs.
- After a crash, **stop all workers first**. Call
  `facet.recover_quiescent(path, scope_hash=..., budget=...)`. It cancels
  abandoned reservations and marks interrupted dispatches unknown, without
  calling the service. Inspect private JSON bytes from
  `facet.ledger_attempts(path, scope_hash=..., budget=..., operation_id=...)`.
  This history is separate from the Appendix F decision log.

This binding uses the base policy and durable lifecycle (§§13.5–13.9).
It does not implement the optional snapshot or human approval profiles.
Never register a handler that requires those profiles through this API.

## Record a portable write attempt

The [optional Pydantic AI adapter](../pydantic-ai/README.md) is a separate
package. Its [example](../../examples/pydantic-ai/README.md) compares three
dispatch paths and replays five outcomes using a separate CLI. For §13.10
recording pass the **host's** bounded JSON bytes as
`session.guarded_invoke(name, args, recording=raw)`. Omitting the keyword
keeps the existing unrecorded path. A malformed recording consumes the
session and fails before dispatch; it never falls back to that path.

The closed object contains `run_id`, `turn`, `call_id`, `provider_id`,
`provider_version`, `provider_request`, `provider_response` and
`verified_snapshot`. Use opaque nonblank labels (at most 256 UTF-8 bytes
each in this binding), a one-based safe integer turn and a fresh correlation
triple for every attempt. The envelope is limited to 1 MiB. The host must
verify the snapshot and bind the actual complete turn to these JSON values;
the SDK cannot authenticate the provider or recover discarded input.
Rust derives the canonical request, schema, policy and operation identity.

Read a recorded prefix with
`facet.attempt_evidence(path, scope_hash=..., budget=..., run_id=..., turn=..., call_id=...)`.
These JCS bytes are distinct from `session.execution_bytes()`. A typed
argument rejection can have a receipt with no guard. Malformed JSON or
failed recording may leave no receipt. Never substitute another attempt.
For [offline replay](../../docs/06-cli.md#offline-replay) keep the head and
expected snapshot hash independently, and retain a separate validated JSON
result **only** on success. A verified chain is not execution attestation.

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

## What the archive checks cover

Use [the review builder](build_wheel.py), not raw `maturin build` or
`maturin develop`, for these checks. It remaps Rust source prefixes and
disables native debug paths during compilation. On macOS, the linker omits
the debug map so prebuilt rustup objects do not leak local paths. The builder
does not patch the linked extension. The CycloneDX 1.5 inventory is checked against
`Cargo.lock`. Workspace references and edges use path-independent IDs;
local download URLs are removed. The builder checks the original wheel
`RECORD`, updates it for the changed SBOM and rejects known local path markers.
Installed tests check the extension and SBOM hashes and both license texts.

This is a review build, not a byte-reproducibility guarantee or permission
to redistribute. Repeat the matrix and provenance review on the release
candidate. Other Python versions, free-threaded builds, Windows and other
architectures are outside this wheel matrix; CLI support is separate.
